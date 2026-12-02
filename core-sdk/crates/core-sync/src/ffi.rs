mod host;
mod request;

use crate::{
    client::runtime, init, init_with_root_certificate, rank, CoreClient, SdkConfig, SdkError,
    SdkLifecycle,
};
use futures_util::FutureExt;
use host::{Host, VantaHostV1};
use request::Request;
use serde::Deserialize;
use std::{
    collections::HashMap,
    ffi::c_void,
    panic::{catch_unwind, AssertUnwindSafe},
    ptr, slice,
    sync::{Arc, Mutex, MutexGuard},
};
use tokio::sync::{oneshot, Notify};

const ABI_VERSION: u32 = 1;
const CANCELLED: i32 = 18;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VantaView {
    ptr: *const u8,
    len: usize,
}

impl VantaView {
    const EMPTY: Self = Self {
        ptr: ptr::null(),
        len: 0,
    };

    fn new(bytes: &[u8]) -> Self {
        Self {
            ptr: bytes.as_ptr(),
            len: bytes.len(),
        }
    }

    // The caller owns the storage and must keep it readable for the returned
    // borrow. Null is valid only for an empty view.
    unsafe fn bytes<'a>(self) -> Result<&'a [u8], SdkError> {
        if self.len == 0 {
            return Ok(&[]);
        }
        if self.ptr.is_null() || self.len > isize::MAX as usize {
            return Err(SdkError::InvalidArgument);
        }
        Ok(unsafe { slice::from_raw_parts(self.ptr, self.len) })
    }
}

#[repr(C)]
pub struct VantaBuffer {
    ptr: *mut u8,
    len: usize,
}

type Done = extern "C" fn(*mut c_void, i32, VantaView);
type Opened = extern "C" fn(*mut c_void, i32, *mut VantaClient);

#[derive(Clone, Copy)]
struct Context(*mut c_void);

// A context is opaque to Rust. Its owner guarantees its lifetime and thread
// safety until the corresponding callback returns.
unsafe impl Send for Context {}

impl Context {
    fn done(self, callback: Done, result: Result<Vec<u8>, i32>) {
        match result {
            Ok(bytes) => callback(self.0, 0, VantaView::new(&bytes)),
            Err(code) => callback(self.0, code, VantaView::EMPTY),
        }
    }

    fn opened(self, callback: Opened, result: Result<Box<VantaClient>, SdkError>) {
        match result {
            Ok(client) => callback(self.0, 0, Box::into_raw(client)),
            Err(error) => callback(self.0, error as i32, ptr::null_mut()),
        }
    }
}

pub struct VantaClient {
    client: Arc<Client>,
}

struct Client {
    core: Arc<CoreClient>,
    host: Arc<Host>,
    pending: Mutex<Pending>,
    completed: Notify,
}

#[derive(Default)]
struct Pending {
    last_id: u64,
    closing: bool,
    requests: HashMap<u64, Completion>,
}

enum Completion {
    Running(oneshot::Sender<()>),
    Interrupted(i32),
    Delivering,
}

impl Completion {
    fn interrupt(&mut self, code: i32) -> bool {
        match std::mem::replace(self, Self::Interrupted(code)) {
            Self::Running(sender) => {
                let _ = sender.send(());
                true
            }
            state => {
                *self = state;
                false
            }
        }
    }
}

impl Client {
    fn pending(&self) -> MutexGuard<'_, Pending> {
        self.pending.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn register(&self) -> Result<(u64, oneshot::Receiver<()>), SdkError> {
        let mut pending = self.pending();
        if pending.closing {
            return Err(SdkError::Closed);
        }
        let id = pending.last_id.checked_add(1).ok_or(SdkError::Internal)?;
        let (sender, receiver) = oneshot::channel();
        pending.requests.insert(id, Completion::Running(sender));
        pending.last_id = id;
        Ok((id, receiver))
    }

    fn cancel(&self, id: u64) -> Result<(), SdkError> {
        let mut pending = self.pending();
        if pending.closing {
            return Err(SdkError::Closed);
        }
        if pending
            .requests
            .get_mut(&id)
            .is_some_and(|entry| entry.interrupt(CANCELLED))
        {
            Ok(())
        } else {
            Err(SdkError::NotFound)
        }
    }

    fn begin_close(&self) -> Result<(), SdkError> {
        let mut pending = self.pending();
        if pending.closing {
            return Err(SdkError::Closed);
        }
        pending.closing = true;
        self.host.stop_events();
        for entry in pending.requests.values_mut() {
            entry.interrupt(SdkError::Closed as i32);
        }
        Ok(())
    }

    fn settle(&self, id: u64, outcome: Result<Vec<u8>, i32>) -> Result<Vec<u8>, i32> {
        let mut pending = self.pending();
        let entry = pending
            .requests
            .get_mut(&id)
            .ok_or(SdkError::Internal as i32)?;
        match std::mem::replace(entry, Completion::Delivering) {
            Completion::Running(_) => outcome,
            Completion::Interrupted(code) => Err(code),
            Completion::Delivering => Err(SdkError::Internal as i32),
        }
    }

    async fn run(
        self: Arc<Self>,
        id: u64,
        mut interrupt: oneshot::Receiver<()>,
        request: Request,
        done: Done,
        ctx: Context,
    ) {
        let outcome = tokio::select! {
            biased;
            _ = &mut interrupt => Err(SdkError::Closed as i32),
            result = AssertUnwindSafe(request.run(&self.core)).catch_unwind() => {
                result.unwrap_or(Err(SdkError::Internal)).map_err(|error| error as i32)
            }
        };
        let outcome = self.settle(id, outcome);
        let _ = tokio::task::spawn_blocking(move || ctx.done(done, outcome)).await;
        let mut pending = self.pending();
        pending.requests.remove(&id);
        if pending.closing && pending.requests.is_empty() {
            self.completed.notify_one();
        }
    }

    async fn drain(&self) -> Result<(), SdkError> {
        let closed = AssertUnwindSafe(self.core.shutdown())
            .catch_unwind()
            .await
            .unwrap_or(Err(SdkError::Internal));
        // Close is the only waiter, and notify_one retains a permit even if
        // the last completion returns just before we start awaiting.
        while !self.pending().requests.is_empty() {
            self.completed.notified().await;
        }
        let host = self.host.clone();
        tokio::task::spawn_blocking(move || host.drain())
            .await
            .map_err(|_| SdkError::Internal)?;
        closed
    }
}

#[derive(Deserialize)]
struct Config {
    #[serde(flatten)]
    sdk: SdkConfig,
    root_certificate_pem: Option<String>,
}

fn entry(call: impl FnOnce() -> Result<(), SdkError>) -> i32 {
    catch_unwind(AssertUnwindSafe(call))
        .unwrap_or(Err(SdkError::Internal))
        .map_or_else(|error| error as i32, |()| 0)
}

/// # Safety
/// The config view and host v1 table must be readable for the call. The
/// callbacks and their contexts must obey the lifetimes in vanta_core.h.
#[no_mangle]
pub unsafe extern "C" fn vanta_open(
    config_json: VantaView,
    host: *const VantaHostV1,
    opened: Option<Opened>,
    ctx: *mut c_void,
) -> i32 {
    entry(|| {
        let opened = opened.ok_or(SdkError::InvalidArgument)?;
        let config: Config = serde_json::from_slice(unsafe { config_json.bytes() }?)
            .map_err(|_| SdkError::InvalidArgument)?;
        let host = Arc::new(unsafe { Host::copy_from(host) }?);
        let ctx = Context(ctx);
        runtime()?.spawn(async move {
            let start = async {
                let storage = host.clone();
                let listener = host.clone();
                let network = host.clone();
                match config.root_certificate_pem {
                    Some(pem) => {
                        init_with_root_certificate(
                            config.sdk,
                            storage,
                            listener,
                            network,
                            pem.into_bytes(),
                        )
                        .await
                    }
                    None => init(config.sdk, storage, listener, network).await,
                }
            };
            let result = AssertUnwindSafe(start)
                .catch_unwind()
                .await
                .unwrap_or(Err(SdkError::Internal));
            tokio::task::spawn_blocking(move || match result {
                Ok(core) => {
                    let client = Box::new(VantaClient {
                        client: Arc::new(Client {
                            core,
                            host: host.clone(),
                            pending: Mutex::new(Pending::default()),
                            completed: Notify::new(),
                        }),
                    });
                    host.during_opened(|| ctx.opened(opened, Ok(client)));
                }
                Err(error) => {
                    host.drain();
                    ctx.opened(opened, Err(error));
                }
            });
        });
        Ok(())
    })
}

unsafe fn submit(
    client: *mut VantaClient,
    request_json: VantaView,
    done: Option<Done>,
    ctx: *mut c_void,
    request_id: Option<*mut u64>,
) -> Result<(), SdkError> {
    let done = done.ok_or(SdkError::InvalidArgument)?;
    let client = unsafe { client.as_ref() }
        .ok_or(SdkError::InvalidArgument)?
        .client
        .clone();
    let request: Request = serde_json::from_slice(unsafe { request_json.bytes() }?)
        .map_err(|_| SdkError::InvalidArgument)?;
    let executor = runtime()?;
    let (id, interrupt) = client.register()?;
    if let Some(out) = request_id {
        unsafe { out.write(id) };
    }
    executor.spawn(client.run(id, interrupt, request, done, Context(ctx)));
    Ok(())
}

/// # Safety
/// Use a live client and a readable request view. Keep the callback context
/// valid through the completion callback, even after a cancel or close.
#[no_mangle]
pub unsafe extern "C" fn vanta_submit(
    client: *mut VantaClient,
    request_json: VantaView,
    done: Option<Done>,
    ctx: *mut c_void,
) -> i32 {
    entry(|| unsafe { submit(client, request_json, done, ctx, None) })
}

/// # Safety
/// Same as vanta_submit. request_id must point to a writable uint64_t.
#[no_mangle]
pub unsafe extern "C" fn vanta_submit_cancellable(
    client: *mut VantaClient,
    request_json: VantaView,
    done: Option<Done>,
    ctx: *mut c_void,
    request_id: *mut u64,
) -> i32 {
    entry(|| {
        if request_id.is_null() {
            return Err(SdkError::InvalidArgument);
        }
        unsafe { submit(client, request_json, done, ctx, Some(request_id)) }
    })
}

/// # Safety
/// Use a live client and serialize use of the handle with vanta_close.
#[no_mangle]
pub unsafe extern "C" fn vanta_cancel(client: *mut VantaClient, request_id: u64) -> i32 {
    entry(|| {
        unsafe { client.as_ref() }
            .ok_or(SdkError::InvalidArgument)?
            .client
            .cancel(request_id)
    })
}

/// # Safety
/// Pass the unique open handle and serialize its use with close. On success,
/// the caller relinquishes it and keeps the contexts valid through drained.
#[no_mangle]
pub unsafe extern "C" fn vanta_close(
    client: *mut VantaClient,
    drained: Option<Done>,
    ctx: *mut c_void,
) -> i32 {
    entry(|| {
        let drained = drained.ok_or(SdkError::InvalidArgument)?;
        let handle = unsafe { client.as_ref() }.ok_or(SdkError::InvalidArgument)?;
        let executor = runtime()?;
        handle.client.begin_close()?;
        let handle = unsafe { Box::from_raw(client) };
        let ctx = Context(ctx);
        executor.spawn(async move {
            let result = handle
                .client
                .drain()
                .await
                .map(|()| b"null".to_vec())
                .map_err(|error| error as i32);
            drop(handle);
            tokio::task::spawn_blocking(move || ctx.done(drained, result));
        });
        Ok(())
    })
}

/// # Safety
/// out points to an initialized empty buffer. source is readable for len.
#[no_mangle]
pub unsafe extern "C" fn vanta_buffer_copy(source: VantaView, out: *mut VantaBuffer) -> i32 {
    entry(|| {
        if out.is_null() {
            return Err(SdkError::InvalidArgument);
        }
        let current = unsafe { out.read() };
        if !current.ptr.is_null() || current.len != 0 {
            return Err(SdkError::InvalidArgument);
        }
        let source = unsafe { source.bytes() }?;
        if !source.is_empty() {
            let buffer = VantaBuffer {
                ptr: Box::into_raw(source.to_vec().into_boxed_slice()).cast::<u8>(),
                len: source.len(),
            };
            unsafe { out.write(buffer) };
        }
        Ok(())
    })
}

/// # Safety
/// buffer is null, initialized empty, or the unmodified output of one copy.
#[no_mangle]
pub unsafe extern "C" fn vanta_buffer_free(buffer: *mut VantaBuffer) {
    if let Some(buffer) = unsafe { buffer.as_mut() } {
        let data = std::mem::replace(&mut buffer.ptr, ptr::null_mut());
        let len = std::mem::take(&mut buffer.len);
        if !data.is_null() {
            drop(unsafe { Box::from_raw(ptr::slice_from_raw_parts_mut(data, len)) });
        }
    }
}

#[no_mangle]
pub extern "C" fn vanta_core_abi_version() -> u32 {
    ABI_VERSION
}

/// # Safety
/// Each non-null input must be readable for 16 bytes. Output must be writable for 16 bytes.
#[no_mangle]
pub unsafe extern "C" fn vanta_core_rank_between(
    left: *const u8,
    right: *const u8,
    out: *mut u8,
) -> i32 {
    if out.is_null() {
        return SdkError::InvalidArgument as i32;
    }
    let input = |p: *const u8| {
        if p.is_null() {
            None
        } else {
            Some(unsafe { slice::from_raw_parts(p, rank::WIDTH) })
        }
    };
    match rank::between(input(left), input(right)) {
        Ok(value) => {
            unsafe { ptr::copy_nonoverlapping(value.as_ptr(), out, rank::WIDTH) };
            0
        }
        Err(err) => err as i32,
    }
}
