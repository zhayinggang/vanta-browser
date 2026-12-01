use crate::{modules::*, store::BookmarkStore, types::*, SdkError};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex, OnceLock},
};
use tokio::runtime::Runtime;
use uuid::Uuid;

fn runtime() -> Result<&'static Runtime, SdkError> {
    static RUNTIME: OnceLock<Result<Runtime, SdkError>> = OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_name("vanta-sync")
                .enable_all()
                .build()
                .map_err(|_| SdkError::Internal)
        })
        .as_ref()
        .map_err(|e| *e)
}

struct ClientState {
    _store: BookmarkStore,
    _credentials: Arc<dyn SecureStorageProvider>,
    _listener: Arc<dyn SyncEventListener>,
    online: bool,
    foreground: bool,
}
#[derive(uniffi::Object)]
pub struct CoreClient {
    state: Mutex<Option<ClientState>>,
    drain: Arc<tokio::sync::Mutex<()>>,
}

#[uniffi::export]
pub async fn init(
    config: SdkConfig,
    storage: Arc<dyn SecureStorageProvider>,
    listener: Arc<dyn SyncEventListener>,
    network: Arc<dyn NetworkStateProvider>,
) -> Result<Arc<CoreClient>, SdkError> {
    let origin = url::Url::parse(&config.api_origin).map_err(|_| SdkError::InvalidArgument)?;
    let path = PathBuf::from(config.database_path);
    if origin.scheme() != "https"
        || origin.host().is_none()
        || !origin.username().is_empty()
        || origin.password().is_some()
        || origin.query().is_some()
        || origin.fragment().is_some()
        || origin.path() != "/"
        || !path.is_absolute()
        || Uuid::parse_str(&config.device_id).is_err()
    {
        return Err(SdkError::InvalidArgument);
    }
    runtime()?
        .spawn_blocking(move || {
            let state = ClientState {
                _store: BookmarkStore::open(&path)?,
                _credentials: storage,
                _listener: listener,
                online: network.is_online(),
                foreground: true,
            };
            Ok(Arc::new(CoreClient {
                state: Mutex::new(Some(state)),
                drain: Arc::new(tokio::sync::Mutex::new(())),
            }))
        })
        .await
        .map_err(|_| SdkError::Internal)?
}

#[uniffi::export]
impl CoreClient {
    pub fn lifecycle(self: Arc<Self>) -> Arc<dyn SdkLifecycle> {
        self
    }
    pub fn auth(self: Arc<Self>) -> Arc<dyn AuthModule> {
        self
    }
    pub fn bookmarks(self: Arc<Self>) -> Arc<dyn BookmarkSyncModule> {
        self
    }
    pub fn profiles(self: Arc<Self>) -> Arc<dyn ProfileModule> {
        self
    }
    pub fn extensions(self: Arc<Self>) -> Arc<dyn ExtensionModule> {
        self
    }
}

impl CoreClient {
    fn with_state<T>(&self, f: impl FnOnce(&mut ClientState) -> T) -> Result<T, SdkError> {
        let mut state = self.state.lock().map_err(|_| SdkError::Internal)?;
        Ok(f(state.as_mut().ok_or(SdkError::Closed)?))
    }
    // Remote modules are wired in Phase 2. Never acknowledge an unpersisted operation.
    fn pending_module<T>(&self) -> Result<T, SdkError> {
        self.with_state(|_| ())?;
        Err(SdkError::NotReady)
    }
}

#[async_trait::async_trait]
impl SdkLifecycle for CoreClient {
    fn set_app_foreground(&self, foreground: bool) -> Result<(), SdkError> {
        self.with_state(|s| s.foreground = foreground)
    }
    fn notify_network_changed(&self, online: bool) -> Result<(), SdkError> {
        self.with_state(|s| s.online = online)
    }
    async fn shutdown(&self) -> Result<(), SdkError> {
        // The worker owns the permit even if the caller cancels its shutdown future.
        let permit = Arc::clone(&self.drain).lock_owned().await;
        let Some(state) = self.state.lock().map_err(|_| SdkError::Internal)?.take() else {
            return Ok(());
        };
        runtime()?
            .spawn_blocking(move || {
                let _permit = permit;
                drop(state);
            })
            .await
            .map_err(|_| SdkError::Internal)
    }
}

#[async_trait::async_trait]
impl AuthModule for CoreClient {
    async fn login_password(
        &self,
        _account: String,
        _password: String,
        _device_info: DeviceInfo,
    ) -> Result<AuthSession, SdkError> {
        self.pending_module()
    }
    async fn login_otp(
        &self,
        _target: String,
        _code: String,
        _device_info: DeviceInfo,
    ) -> Result<AuthSession, SdkError> {
        self.pending_module()
    }
    async fn get_valid_access_token(&self) -> Result<String, SdkError> {
        self.pending_module()
    }
    async fn logout(&self, _clear_local_data: bool) -> Result<(), SdkError> {
        self.pending_module()
    }
}

#[async_trait::async_trait]
impl BookmarkSyncModule for CoreClient {
    async fn get_bookmark_tree(&self, _scope_id: String) -> Result<Vec<BookmarkNodeDto>, SdkError> {
        self.pending_module()
    }
    async fn enqueue_local_ops(
        &self,
        _scope_id: String,
        _ops: Vec<BookmarkPatchOp>,
    ) -> Result<(), SdkError> {
        self.pending_module()
    }
    async fn trigger_sync_now(&self, _scope_id: String) -> Result<SyncResult, SdkError> {
        self.pending_module()
    }
    async fn get_sync_status(&self, _scope_id: String) -> Result<SyncStatus, SdkError> {
        self.pending_module()
    }
}

#[async_trait::async_trait]
impl ProfileModule for CoreClient {
    async fn list_profiles(&self) -> Result<Vec<ProfileSummary>, SdkError> {
        self.pending_module()
    }
    async fn get_profile_payload(
        &self,
        _profile_id: String,
    ) -> Result<ProfileRuntimeConfig, SdkError> {
        self.pending_module()
    }
    async fn save_profile(&self, _req: UpsertProfileReq) -> Result<ProfileSummary, SdkError> {
        self.pending_module()
    }
}

#[async_trait::async_trait]
impl ExtensionModule for CoreClient {
    async fn list_assigned_extensions(
        &self,
        _profile_id: String,
    ) -> Result<Vec<ExtensionItem>, SdkError> {
        self.pending_module()
    }
    async fn ensure_crx_cached(
        &self,
        _crx_id: String,
        _version: String,
    ) -> Result<String, SdkError> {
        self.pending_module()
    }
}
