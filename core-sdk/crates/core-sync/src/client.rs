use crate::{
    auth::{Auth, LoginMethod, SessionKey},
    bookmark::uuid,
    modules::*,
    store::BookmarkStore,
    sync::BookmarkSync,
    transport::https_client,
    types::*,
    SdkError,
};
use std::{
    future::Future,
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
    bookmarks: Arc<BookmarkSync>,
    auth: Auth,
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
    open(config, storage, listener, network, None).await
}

/// Open the SDK with an additional trusted PEM root for a private API deployment.
pub async fn init_with_root_certificate(
    config: SdkConfig,
    storage: Arc<dyn SecureStorageProvider>,
    listener: Arc<dyn SyncEventListener>,
    network: Arc<dyn NetworkStateProvider>,
    root_pem: Vec<u8>,
) -> Result<Arc<CoreClient>, SdkError> {
    open(config, storage, listener, network, Some(root_pem)).await
}

async fn open(
    config: SdkConfig,
    storage: Arc<dyn SecureStorageProvider>,
    listener: Arc<dyn SyncEventListener>,
    network: Arc<dyn NetworkStateProvider>,
    root_pem: Option<Vec<u8>>,
) -> Result<Arc<CoreClient>, SdkError> {
    let origin = url::Url::parse(&config.api_origin).map_err(|_| SdkError::InvalidArgument)?;
    let path = PathBuf::from(config.database_path);
    let device = Uuid::parse_str(&config.device_id).map_err(|_| SdkError::InvalidArgument)?;
    if origin.scheme() != "https"
        || origin.host().is_none()
        || !origin.username().is_empty()
        || origin.password().is_some()
        || origin.query().is_some()
        || origin.fragment().is_some()
        || origin.path() != "/"
        || !path.is_absolute()
    {
        return Err(SdkError::InvalidArgument);
    }
    runtime()?
        .spawn(async move {
            let (store, online) = tokio::task::spawn_blocking(move || {
                Ok::<_, SdkError>((BookmarkStore::open(&path)?, network.is_online()))
            })
            .await
            .map_err(|_| SdkError::Internal)??;
            let store = Arc::new(store);
            let client = https_client(root_pem.as_deref())?;
            let auth = Auth::open(
                origin.clone(),
                device,
                client.clone(),
                storage,
                listener.clone(),
                store.clone(),
                online,
            )
            .await?;
            let bookmarks =
                BookmarkSync::new(auth.clone(), store, listener, client, &origin, online)?;
            bookmarks.resume(false);
            let state = ClientState {
                bookmarks,
                auth,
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
    fn auth_handle(&self) -> Result<Auth, SdkError> {
        self.with_state(|state| state.auth.clone())
    }

    async fn bookmark_job<T, F, Fut>(&self, scope: String, job: F) -> Result<T, SdkError>
    where
        T: Send + 'static,
        F: FnOnce(Arc<BookmarkSync>, SessionKey, Uuid) -> Fut + Send + 'static,
        Fut: Future<Output = Result<T, SdkError>> + Send + 'static,
    {
        let bookmarks = self.with_state(|state| state.bookmarks.clone())?;
        let scope = uuid(&scope)?;
        let session = bookmarks.session().await?;
        runtime()?
            .spawn(async move { job(bookmarks, session, scope).await })
            .await
            .map_err(|_| SdkError::Internal)?
    }

    /// Run a protected request, renewing and retrying at most once on a 401.
    /// The request should map a revoked-chain response to RefreshTokenRevoked.
    /// Only use operations for which retry after an authentication rejection is safe.
    pub async fn with_access_token<T, F, Fut>(&self, request: F) -> Result<T, SdkError>
    where
        F: Fn(String) -> Fut,
        Fut: Future<Output = Result<T, SdkError>>,
    {
        self.auth_handle()?.authorized(request).await
    }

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
        let (auth, bookmarks) =
            self.with_state(|state| (state.auth.clone(), state.bookmarks.clone()))?;
        auth.notify_network_changed(online)?;
        bookmarks.notify_network_changed(online);
        Ok(())
    }
    async fn shutdown(&self) -> Result<(), SdkError> {
        // The worker owns the permit even if the caller cancels its shutdown future.
        let permit = Arc::clone(&self.drain).lock_owned().await;
        let Some(state) = self.state.lock().map_err(|_| SdkError::Internal)?.take() else {
            return Ok(());
        };
        state.bookmarks.close();
        runtime()?
            .spawn(async move {
                let _permit = permit;
                let result = state.auth.shutdown().await;
                tokio::task::spawn_blocking(move || drop(state))
                    .await
                    .map_err(|_| SdkError::Internal)?;
                result
            })
            .await
            .map_err(|_| SdkError::Internal)?
    }
}

#[async_trait::async_trait]
impl AuthModule for CoreClient {
    async fn login_password(
        &self,
        account: String,
        password: String,
        device_info: DeviceInfo,
    ) -> Result<AuthSession, SdkError> {
        let (auth, bookmarks) =
            self.with_state(|state| (state.auth.clone(), state.bookmarks.clone()))?;
        let session = auth
            .login(LoginMethod::Password { account, password }, device_info)
            .await?;
        bookmarks.resume(false);
        Ok(session)
    }
    async fn login_otp(
        &self,
        target: String,
        code: String,
        device_info: DeviceInfo,
    ) -> Result<AuthSession, SdkError> {
        let (auth, bookmarks) =
            self.with_state(|state| (state.auth.clone(), state.bookmarks.clone()))?;
        let session = auth
            .login(LoginMethod::Otp { target, code }, device_info)
            .await?;
        bookmarks.resume(false);
        Ok(session)
    }
    async fn get_valid_access_token(&self) -> Result<String, SdkError> {
        self.auth_handle()?.access_token().await
    }
    async fn logout(&self, clear_local_data: bool) -> Result<(), SdkError> {
        self.auth_handle()?.logout(clear_local_data).await
    }
}

#[async_trait::async_trait]
impl BookmarkSyncModule for CoreClient {
    async fn get_bookmark_tree(&self, scope_id: String) -> Result<Vec<BookmarkNodeDto>, SdkError> {
        self.bookmark_job(scope_id, |sdk, session, scope| async move {
            sdk.tree(session, scope).await
        })
        .await
    }
    async fn enqueue_local_ops(
        &self,
        scope_id: String,
        ops: Vec<BookmarkPatchOp>,
    ) -> Result<(), SdkError> {
        self.bookmark_job(scope_id, move |sdk, session, scope| async move {
            sdk.enqueue(session, scope, ops).await
        })
        .await
    }
    async fn trigger_sync_now(&self, scope_id: String) -> Result<SyncResult, SdkError> {
        self.bookmark_job(scope_id, |sdk, session, scope| async move {
            sdk.run_now(session, scope).await
        })
        .await
    }
    async fn get_sync_status(&self, scope_id: String) -> Result<SyncStatus, SdkError> {
        self.bookmark_job(scope_id, |sdk, session, scope| async move {
            sdk.status(session, scope).await
        })
        .await
    }
    async fn stage_initial_bookmarks(
        &self,
        scope_id: String,
        local_tree: Vec<BookmarkNodeDto>,
    ) -> Result<bool, SdkError> {
        self.bookmark_job(scope_id, move |sdk, session, scope| async move {
            sdk.stage_initial(session, scope, local_tree).await
        })
        .await
    }
    async fn resolve_initial_bookmarks(
        &self,
        scope_id: String,
        choice: InitialBookmarkChoice,
    ) -> Result<SyncResult, SdkError> {
        self.bookmark_job(scope_id, move |sdk, session, scope| async move {
            sdk.choose_initial(session, scope, choice).await
        })
        .await
    }
    async fn get_pending_bookmark_issues(
        &self,
        scope_id: String,
    ) -> Result<Vec<PendingBookmarkIssue>, SdkError> {
        self.bookmark_job(scope_id, |sdk, session, scope| async move {
            sdk.issues(session, scope).await
        })
        .await
    }
    async fn resolve_pending_bookmark_issue(
        &self,
        scope_id: String,
        sequence: i64,
        replacement: Option<BookmarkPatchOp>,
    ) -> Result<(), SdkError> {
        self.bookmark_job(scope_id, move |sdk, session, scope| async move {
            sdk.resolve_issue(session, scope, sequence, replacement)
                .await
        })
        .await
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
