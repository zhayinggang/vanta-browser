use super::VantaView;
use crate::{
    AuthState, BookmarkDelta, NetworkStateProvider, SdkError, SecureStorageProvider,
    SyncEventListener, SyncStatus,
};
use serde::Serialize;
use std::{
    ffi::c_void,
    mem::size_of,
    sync::{
        atomic::{AtomicBool, Ordering},
        RwLock,
    },
};

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VantaHostV1 {
    abi_version: u32,
    struct_size: u32,
    ctx: *mut c_void,
    get_secret: Option<extern "C" fn(*mut c_void, VantaView, *mut VantaView) -> i32>,
    release_secret: Option<extern "C" fn(*mut c_void, VantaView)>,
    set_secret: Option<extern "C" fn(*mut c_void, VantaView, VantaView) -> i32>,
    delete_secret: Option<extern "C" fn(*mut c_void, VantaView) -> i32>,
    is_online: Option<extern "C" fn(*mut c_void) -> u8>,
    on_event: Option<extern "C" fn(*mut c_void, VantaView)>,
}

// The host keeps the context valid and supports calls from arbitrary SDK
// threads. The callback gate prevents calls after that context is released.
unsafe impl Send for VantaHostV1 {}
unsafe impl Sync for VantaHostV1 {}

pub(super) struct Host {
    callbacks: RwLock<Option<VantaHostV1>>,
    events_enabled: AtomicBool,
}

impl Host {
    pub unsafe fn copy_from(table: *const VantaHostV1) -> Result<Self, SdkError> {
        if table.is_null() {
            return Err(SdkError::InvalidArgument);
        }
        // Read only the fixed header until we know the rest of v1 is present.
        let header = unsafe { table.cast::<[u32; 2]>().read() };
        if header[0] != super::ABI_VERSION || (header[1] as usize) < size_of::<VantaHostV1>() {
            return Err(SdkError::InvalidArgument);
        }
        let table = unsafe { table.read() };
        if table.get_secret.is_none()
            || table.release_secret.is_none()
            || table.set_secret.is_none()
            || table.delete_secret.is_none()
            || table.is_online.is_none()
        {
            return Err(SdkError::InvalidArgument);
        }
        Ok(Self {
            callbacks: RwLock::new(Some(table)),
            events_enabled: AtomicBool::new(true),
        })
    }

    pub fn stop_events(&self) {
        self.events_enabled.store(false, Ordering::Release);
    }

    // Run on a blocking thread. A write lock waits for every entered hook,
    // including the opened callback, and prevents any subsequent hook.
    pub fn drain(&self) {
        *self.callbacks.write().unwrap_or_else(|e| e.into_inner()) = None;
    }

    pub fn during_opened(&self, opened: impl FnOnce()) {
        let _gate = self.callbacks.read().unwrap_or_else(|e| e.into_inner());
        opened();
    }

    fn with_callbacks<T>(&self, use_table: impl FnOnce(&VantaHostV1) -> T) -> Option<T> {
        self.callbacks
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(use_table)
    }

    fn event(&self, event: Event) {
        self.with_callbacks(|table| {
            if self.events_enabled.load(Ordering::Acquire) {
                if let (Some(callback), Ok(bytes)) = (table.on_event, serde_json::to_vec(&event)) {
                    callback(table.ctx, VantaView::new(&bytes));
                }
            }
        });
    }
}

fn secret_status(code: i32) -> Result<(), SdkError> {
    if code == 0 {
        Ok(())
    } else {
        Err(SdkError::CryptoError)
    }
}

impl SecureStorageProvider for Host {
    fn get_secret(&self, key: String) -> Result<Option<Vec<u8>>, SdkError> {
        self.with_callbacks(|table| {
            let mut value = VantaView::EMPTY;
            let key = VantaView::new(key.as_bytes());
            secret_status(table.get_secret.unwrap()(table.ctx, key, &mut value))?;
            if value.ptr.is_null() {
                return if value.len == 0 {
                    Ok(None)
                } else {
                    Err(SdkError::CryptoError)
                };
            }
            // Even a malformed view returned as owned needs to be released.
            let copy = unsafe { value.bytes() }
                .map(|bytes| Some(bytes.to_vec()))
                .map_err(|_| SdkError::CryptoError);
            table.release_secret.unwrap()(table.ctx, value);
            copy
        })
        .ok_or(SdkError::Closed)?
    }

    fn set_secret(&self, key: String, val: Vec<u8>) -> Result<(), SdkError> {
        self.with_callbacks(|table| {
            secret_status(table.set_secret.unwrap()(
                table.ctx,
                VantaView::new(key.as_bytes()),
                VantaView::new(&val),
            ))
        })
        .ok_or(SdkError::Closed)?
    }

    fn delete_secret(&self, key: String) -> Result<(), SdkError> {
        self.with_callbacks(|table| {
            secret_status(table.delete_secret.unwrap()(
                table.ctx,
                VantaView::new(key.as_bytes()),
            ))
        })
        .ok_or(SdkError::Closed)?
    }
}

impl NetworkStateProvider for Host {
    fn is_online(&self) -> bool {
        self.with_callbacks(|table| table.is_online.unwrap()(table.ctx) == 1)
            .unwrap_or(false)
    }
}

#[derive(Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum Event {
    AuthStateChanged {
        state: AuthState,
    },
    BookmarksApplied {
        scope_id: String,
        delta: BookmarkDelta,
    },
    SyncStatusChanged {
        status: SyncStatus,
    },
}

impl SyncEventListener for Host {
    fn on_auth_state_changed(&self, state: AuthState) {
        self.event(Event::AuthStateChanged { state });
    }

    fn on_bookmarks_applied(&self, scope_id: String, delta: BookmarkDelta) {
        self.event(Event::BookmarksApplied { scope_id, delta });
    }

    fn on_sync_status_changed(&self, status: SyncStatus) {
        self.event(Event::SyncStatusChanged { status });
    }
}
