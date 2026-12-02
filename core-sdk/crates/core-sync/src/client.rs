use crate::{
    auth::{Auth, LoginMethod},
    bookmark::uuid,
    extensions::Extensions,
    lifecycle::{AppState, Binding, Lifecycle},
    modules::*,
    profile::Profiles,
    store::BookmarkStore,
    sync::BookmarkSync,
    transport::{https_client, AccountTransport},
    types::*,
    SdkError,
};
use std::{
    future::Future,
    path::PathBuf,
    sync::{Arc, Mutex, OnceLock},
};
use tokio::{runtime::Runtime, sync::watch};
use uuid::Uuid;

pub(crate) fn runtime() -> Result<&'static Runtime, SdkError> {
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
    lifecycle: Lifecycle,
    cloud: AccountTransport,
    profiles: Arc<Profiles>,
    extensions: Arc<Extensions>,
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
            let database = path.clone();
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
            let (app, subscription) = watch::channel(AppState::new(online));
            let cloud = AccountTransport::new(
                auth.clone(),
                subscription.clone(),
                client.clone(),
                origin.clone(),
            );
            let profiles = Arc::new(Profiles::new(cloud.clone(), store.clone()));
            let extensions = Arc::new(Extensions::new(cloud.clone(), store.clone(), database));
            let bookmarks = BookmarkSync::new(
                auth.clone(),
                store,
                listener,
                client.clone(),
                &origin,
                subscription,
            )?;
            let lifecycle =
                Lifecycle::start(app, auth.clone(), bookmarks.clone(), client, &origin)?;
            let state = ClientState {
                bookmarks,
                auth,
                lifecycle,
                cloud,
                profiles,
                extensions,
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
        F: FnOnce(Arc<BookmarkSync>, Binding, Uuid) -> Fut + Send + 'static,
        Fut: Future<Output = Result<T, SdkError>> + Send + 'static,
    {
        let bookmarks = self.with_state(|state| state.bookmarks.clone())?;
        let scope = uuid(&scope)?;
        let session = bookmarks.bind(scope).await?;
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
    async fn account_job<T, M, F, Fut>(
        &self,
        module: impl FnOnce(&ClientState) -> Arc<M>,
        job: F,
    ) -> Result<T, SdkError>
    where
        T: Send + 'static,
        M: Send + Sync + 'static,
        F: FnOnce(Arc<M>, Binding) -> Fut + Send + 'static,
        Fut: Future<Output = Result<T, SdkError>> + Send + 'static,
    {
        let (api, module) = self.with_state(|state| (state.cloud.clone(), module(state)))?;
        let binding = api.bind().await?;
        runtime()?
            .spawn(async move {
                let result = job(module, binding).await?;
                api.check(binding)?;
                Ok(result)
            })
            .await
            .map_err(|_| SdkError::Internal)?
    }
}

#[async_trait::async_trait]
impl SdkLifecycle for CoreClient {
    fn set_app_foreground(&self, foreground: bool) -> Result<(), SdkError> {
        self.with_state(|state| state.lifecycle.foreground(foreground))
    }
    fn notify_network_changed(&self, online: bool) -> Result<(), SdkError> {
        self.with_state(|state| {
            state.auth.notify_network_changed(online)?;
            state.lifecycle.network(online);
            Ok(())
        })?
    }
    fn set_bookmark_scope(&self, scope_id: Option<String>) -> Result<(), SdkError> {
        let scope = scope_id.as_deref().map(uuid).transpose()?;
        self.with_state(|state| state.lifecycle.bind(scope))
    }
    async fn shutdown(&self) -> Result<(), SdkError> {
        // The worker owns the permit even if the caller cancels its shutdown future.
        let permit = Arc::clone(&self.drain).lock_owned().await;
        let Some(mut state) = self.state.lock().map_err(|_| SdkError::Internal)?.take() else {
            return Ok(());
        };
        state.lifecycle.close();
        runtime()?
            .spawn(async move {
                let _permit = permit;
                let socket = state.lifecycle.join().await;
                let result = state.auth.shutdown().await;
                tokio::task::spawn_blocking(move || drop(state))
                    .await
                    .map_err(|_| SdkError::Internal)?;
                socket.and(result)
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
        self.auth_handle()?
            .login(LoginMethod::Password { account, password }, device_info)
            .await
    }
    async fn login_otp(
        &self,
        target: String,
        code: String,
        device_info: DeviceInfo,
    ) -> Result<AuthSession, SdkError> {
        self.auth_handle()?
            .login(LoginMethod::Otp { target, code }, device_info)
            .await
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
        self.account_job(
            |state| state.profiles.clone(),
            |profiles, binding| async move { profiles.list(binding).await },
        )
        .await
    }
    async fn get_profile_payload(
        &self,
        profile_id: String,
    ) -> Result<ProfileRuntimeConfig, SdkError> {
        self.account_job(
            |state| state.profiles.clone(),
            move |profiles, binding| async move { profiles.runtime(binding, profile_id).await },
        )
        .await
    }
    async fn save_profile(&self, req: UpsertProfileReq) -> Result<ProfileSummary, SdkError> {
        self.account_job(
            |state| state.profiles.clone(),
            move |profiles, binding| async move { profiles.save(binding, req).await },
        )
        .await
    }
}

#[async_trait::async_trait]
impl ExtensionModule for CoreClient {
    async fn list_assigned_extensions(
        &self,
        profile_id: String,
    ) -> Result<Vec<ExtensionItem>, SdkError> {
        self.account_job(
            |state| state.extensions.clone(),
            move |extensions, binding| async move { extensions.list(binding, profile_id).await },
        )
        .await
    }
    async fn ensure_crx_cached(&self, crx_id: String, version: String) -> Result<String, SdkError> {
        self.account_job(|state| state.extensions.clone(), move |extensions, binding| async move {
            extensions.ensure(binding, crx_id, version).await
        }).await
    }
}
