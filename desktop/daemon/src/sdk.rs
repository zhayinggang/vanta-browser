use crate::{
    bookmarks::{BookmarkHost, Events, Identity, Notice},
    credentials::Vault,
    extensions::ExtensionSource,
};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    future::Future,
    io::{self, Read},
    path::Path,
    sync::{Arc, Mutex},
};
use uuid::Uuid;
use vanta_core::*;

#[derive(Deserialize)]
#[serde(tag = "method", rename_all = "camelCase", deny_unknown_fields)]
pub enum Login {
    Password { account: String, password: String },
    Otp { target: String, code: String },
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum AuthStatus {
    #[default]
    SignedOut,
    Active,
    Revoked,
}

#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct SyncView {
    phase: &'static str,
    pending: u32,
    last_success_ms: Option<i64>,
    #[serde(skip_serializing_if = "is_false")]
    awaiting_initial_choice: bool,
}

fn is_false(value: &bool) -> bool {
    !value
}

impl From<&SyncStatus> for SyncView {
    fn from(status: &SyncStatus) -> Self {
        Self {
            phase: match status.phase {
                SyncPhase::Synced => "synced",
                SyncPhase::Syncing | SyncPhase::AwaitingInitialChoice => "syncing",
                SyncPhase::OfflinePending => "offline_pending",
                SyncPhase::Failed => "failed",
            },
            pending: status.pending_count,
            last_success_ms: status.last_success_ms,
            awaiting_initial_choice: matches!(status.phase, SyncPhase::AwaitingInitialChoice),
        }
    }
}

#[derive(Default)]
struct Projection {
    auth: AuthStatus,
    auth_generation: u64,
    identity: Option<Identity>,
    profiles: Vec<ProfileSummary>,
    revision: u64,
    statuses: BTreeMap<Uuid, (u64, SyncView)>,
}

impl Projection {
    fn require(&self, identity: &Identity) -> Result<(), SdkError> {
        if self.identity.as_ref() == Some(identity) {
            Ok(())
        } else {
            Err(SdkError::Unauthorized)
        }
    }

    fn record_status(&mut self, scope: Uuid, view: SyncView) {
        if self
            .statuses
            .get(&scope)
            .is_some_and(|(_, last)| *last == view)
        {
            return;
        }
        self.revision += 1;
        self.statuses.insert(scope, (self.revision, view));
    }

    fn state(&self) -> Value {
        let profiles: Vec<_> = self.profiles.iter().map(|profile| {
            json!({"id": profile.id, "name": profile.name, "bookmarkMode": profile.bookmark_sync_mode})
        }).collect();
        let mut state = json!({
            "account": self.identity.as_ref().map(|identity| &identity.user),
            "profiles": profiles,
            "sync": self.statuses.get(&Uuid::nil()).map(|(_, status)| status),
        });
        if self.auth != AuthStatus::SignedOut {
            state["authStatus"] = json!(self.auth);
        }
        state
    }

    fn sync_events(&self) -> Value {
        Value::Array(
            self.statuses
                .iter()
                .map(|(scope, (revision, status))| {
                    let mut event =
                        json!({"scopeId": scope, "state": status, "revision": revision});
                    if status.awaiting_initial_choice {
                        event["awaitingInitialChoice"] = json!(true);
                    }
                    event
                })
                .collect(),
        )
    }
}

#[derive(Default)]
struct SdkEvents {
    browser: Arc<Events>,
    projection: Mutex<Projection>,
}

impl SyncEventListener for SdkEvents {
    fn on_auth_state_changed(&self, state: AuthState) {
        let (auth, identity) = match state {
            AuthState::Active { session } => (
                AuthStatus::Active,
                Some(Identity {
                    user: session.user_id,
                    session: session.session_id,
                }),
            ),
            AuthState::SignedOut => (AuthStatus::SignedOut, None),
            AuthState::Revoked => (AuthStatus::Revoked, None),
        };
        let mut view = self.projection.lock().unwrap();
        if view.auth == auth && view.identity == identity {
            return;
        }
        view.auth = auth;
        view.auth_generation += 1;
        view.profiles.clear();
        view.statuses.clear();
        view.identity.clone_from(&identity);
        self.browser.identity.send_replace(identity);
    }

    fn on_bookmarks_applied(&self, scope: String, _: BookmarkDelta) {
        self.browser.notify(Notice::Projection(scope));
    }

    fn on_sync_status_changed(&self, status: SyncStatus) {
        if let Ok(scope) = Uuid::parse_str(&status.scope_id) {
            let mut view = self.projection.lock().unwrap();
            if view.identity.is_some() {
                view.record_status(scope, SyncView::from(&status));
            }
        }
        self.browser.notify(Notice::Status(status));
    }
}

struct Network(bool);
impl NetworkStateProvider for Network {
    fn is_online(&self) -> bool {
        self.0
    }
}

pub fn api_origin(value: &str) -> io::Result<String> {
    let value = value.trim();
    if value.len() > 2048 || value.contains('\\') || value.chars().any(char::is_whitespace) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let url = Url::parse(value).map_err(|_| io::ErrorKind::InvalidInput)?;
    if url.scheme() != "https"
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port() == Some(0)
        || url.query().is_some()
        || url.fragment().is_some()
        || !matches!(url.path(), "/" | "/api/v1" | "/api/v1/")
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(url.origin().ascii_serialization())
}

pub struct Sdk {
    core: Arc<CoreClient>,
    events: Arc<SdkEvents>,
    device: DeviceInfo,
    origin: String,
    ca: Option<Vec<u8>>,
    profile_change: tokio::sync::Mutex<()>,
}

impl Sdk {
    pub async fn open(root: &Path, vault: Arc<Vault>, server: Option<&str>) -> io::Result<Self> {
        let device_path = root.join("device.id");
        let id = match std::fs::read_to_string(&device_path) {
            Ok(s) => Uuid::parse_str(&s).map_err(io::Error::other)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let id = Uuid::new_v4();
                crate::platform::atomic_write(&device_path, id.to_string().as_bytes())?;
                id
            }
            Err(e) => return Err(e),
        };
        // The SDK needs an origin as a credential namespace even when network I/O is disabled.
        let origin = server.unwrap_or("https://local.invalid").to_owned();
        let network = Arc::new(Network(server.is_some()));
        let events = Arc::new(SdkEvents::default());
        let config = SdkConfig {
            api_origin: origin.clone(),
            database_path: root.join("sync.sqlite3").to_string_lossy().into_owned(),
            device_id: id.to_string(),
        };
        let ca = if let Some(path) = std::env::var_os("VANTA_API_CA_CERT") {
            let mut pem = Vec::new();
            std::fs::File::open(path)?
                .take(65537)
                .read_to_end(&mut pem)?;
            if pem.len() > 65536 {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            Some(pem)
        } else {
            None
        };
        let core = match &ca {
            Some(pem) => {
                init_with_root_certificate(config, vault, events.clone(), network, pem.clone())
                    .await
            }
            None => init(config, vault, events.clone(), network).await,
        }
        .map_err(io::Error::other)?;
        // A read on the local projection waits for the auth actor's restore callback
        // before the IPC listener publishes its first state.
        let identity = events.browser.identity.borrow().clone();
        if let Ok(status) = core.get_sync_status(Uuid::nil().to_string()).await {
            let mut view = events.projection.lock().unwrap();
            if view.identity.is_some()
                && (identity.is_none() || view.identity == identity)
                && !view.statuses.contains_key(&Uuid::nil())
            {
                view.record_status(Uuid::nil(), SyncView::from(&status));
            }
        }
        Ok(Self {
            core,
            events,
            origin,
            ca,
            profile_change: tokio::sync::Mutex::new(()),
            device: DeviceInfo {
                device_id: id.to_string(),
                platform: if cfg!(windows) {
                    Platform::Windows
                } else {
                    Platform::Macos
                },
            },
        })
    }

    pub fn api_origin(&self) -> &str {
        &self.origin
    }

    pub fn api_ca(&self) -> Option<&[u8]> {
        self.ca.as_deref()
    }

    pub fn snapshot(&self) -> Value {
        self.events.projection.lock().unwrap().state()
    }

    pub fn snapshot_with_sync_events(&self) -> (Value, Value) {
        let view = self.events.projection.lock().unwrap();
        (view.state(), view.sync_events())
    }

    pub fn bookmarks(&self) -> BookmarkHost {
        BookmarkHost::new(self.core.clone(), self.events.browser.clone())
    }

    fn identity(&self) -> Result<Identity, SdkError> {
        self.events
            .browser
            .identity
            .borrow()
            .clone()
            .ok_or(SdkError::Unauthorized)
    }

    pub fn current_account(&self) -> Option<String> {
        self.events
            .browser
            .identity
            .borrow()
            .as_ref()
            .map(|identity| identity.user.clone())
    }

    pub(crate) fn auth_generation(&self) -> u64 {
        self.events.projection.lock().unwrap().auth_generation
    }

    pub(crate) fn is_cloud_profile(&self, id: Uuid) -> bool {
        let id = id.to_string();
        self.events
            .projection
            .lock()
            .unwrap()
            .profiles
            .iter()
            .any(|profile| profile.id == id)
    }

    pub(crate) fn identity_changes(&self) -> tokio::sync::watch::Receiver<Option<Identity>> {
        self.events.browser.identity.subscribe()
    }

    pub(crate) async fn profile_sync_view(&self, profile: Uuid) -> Result<Value, SdkError> {
        if self.current_account().is_none() {
            return Ok(Value::Null);
        }
        let scope = self.bookmark_scope(Some(profile)).await?;
        let status = self.core.get_sync_status(scope.to_string()).await?;
        Ok(json!(SyncView::from(&status)))
    }

    fn require_identity(&self, identity: &Identity) -> Result<(), SdkError> {
        self.events.projection.lock().unwrap().require(identity)
    }

    pub async fn login(&self, input: Login) -> Result<(), SdkError> {
        let _account = self.events.browser.account_change.write().await;
        let auth = self.core.clone().auth();
        match input {
            Login::Password { account, password } => {
                auth.login_password(account, password, self.device.clone())
                    .await?;
            }
            Login::Otp { target, code } => {
                auth.login_otp(target, code, self.device.clone()).await?;
            }
        };
        Ok(())
    }

    pub async fn logout(&self, clear: bool) -> Result<(), SdkError> {
        let _account = self.events.browser.account_change.write().await;
        self.core.logout(clear).await?;
        // The SDK emits SignedOut for an active session. Explicit logout can
        // also dismiss an already-revoked session's UI notice.
        self.events.on_auth_state_changed(AuthState::SignedOut);
        Ok(())
    }

    pub async fn authorized<T, F, Fut>(&self, request: F) -> Result<T, SdkError>
    where
        F: Fn(String) -> Fut,
        Fut: Future<Output = Result<T, SdkError>>,
    {
        self.authorized_for(None, request).await
    }

    pub async fn authorized_for<T, F, Fut>(
        &self,
        expected_account: Option<&str>,
        request: F,
    ) -> Result<T, SdkError>
    where
        F: Fn(String) -> Fut,
        Fut: Future<Output = Result<T, SdkError>>,
    {
        let _account = self.events.browser.account_change.read().await;
        let identity = self.identity()?;
        if expected_account.is_some_and(|expected| identity.user != expected) {
            return Err(SdkError::Unauthorized);
        }
        let result = self.core.with_access_token(request).await?;
        self.require_identity(&identity)?;
        Ok(result)
    }

    async fn refresh_profiles(&self, identity: &Identity) -> Result<Vec<ProfileSummary>, SdkError> {
        let profiles = self.core.list_profiles().await?;
        let mut view = self.events.projection.lock().unwrap();
        view.require(identity)?;
        view.profiles.clone_from(&profiles);
        Ok(profiles)
    }

    pub async fn list_profiles(&self) -> Result<Vec<ProfileSummary>, SdkError> {
        let _account = self.events.browser.account_change.read().await;
        let _update = self.profile_change.lock().await;
        let identity = self.identity()?;
        self.refresh_profiles(&identity).await
    }

    pub async fn with_cloud_profile<T, F, Fut>(
        &self,
        profile: Uuid,
        use_profile: F,
    ) -> Result<Option<T>, SdkError>
    where
        F: FnOnce(ProfileRuntimeConfig, String) -> Fut,
        Fut: Future<Output = Result<T, SdkError>>,
    {
        let _account = self.events.browser.account_change.read().await;
        let Ok(identity) = self.identity() else {
            return Ok(None);
        };
        let runtime = match self.core.get_profile_payload(profile.to_string()).await {
            Ok(runtime) => runtime,
            Err(SdkError::NotFound) => {
                self.require_identity(&identity)?;
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        self.require_identity(&identity)?;
        let result = use_profile(runtime, identity.user.clone()).await?;
        self.require_identity(&identity)?;
        Ok(Some(result))
    }

    pub async fn save_profile(&self, input: UpsertProfileReq) -> Result<ProfileSummary, SdkError> {
        let _account = self.events.browser.account_change.read().await;
        let _update = self.profile_change.lock().await;
        let identity = self.identity()?;
        let saved = self.core.save_profile(input).await?;
        let mut view = self.events.projection.lock().unwrap();
        view.require(&identity)?;
        if let Some(existing) = view.profiles.iter_mut().find(|p| p.id == saved.id) {
            existing.clone_from(&saved);
        } else {
            view.profiles.push(saved.clone());
        }
        Ok(saved)
    }

    pub async fn delete_profile<T, F, Fut>(&self, id: Uuid, request: F) -> Result<T, SdkError>
    where
        F: Fn(String) -> Fut,
        Fut: Future<Output = Result<T, SdkError>>,
    {
        let _account = self.events.browser.account_change.read().await;
        let _update = self.profile_change.lock().await;
        let identity = self.identity()?;
        let result = self.core.with_access_token(request).await?;
        let mut view = self.events.projection.lock().unwrap();
        view.require(&identity)?;
        view.profiles.retain(|p| Uuid::parse_str(&p.id) != Ok(id));
        view.statuses.remove(&id);
        Ok(result)
    }

    async fn resolve_scope(
        &self,
        profile: Option<Uuid>,
        identity: &Identity,
    ) -> Result<Uuid, SdkError> {
        let Some(id) = profile else {
            return Ok(Uuid::nil());
        };
        if id.is_nil() {
            return Err(SdkError::InvalidArgument);
        }
        let _update = self.profile_change.lock().await;
        let profiles = self.refresh_profiles(identity).await?;
        let profile = profiles
            .iter()
            .find(|profile| Uuid::parse_str(&profile.id) == Ok(id))
            .ok_or(SdkError::NotFound)?;
        Ok(match profile.bookmark_sync_mode {
            BookmarkSyncMode::AccountShared => Uuid::nil(),
            BookmarkSyncMode::ProfileIsolated => id,
        })
    }

    pub async fn bookmark_scope(&self, profile: Option<Uuid>) -> Result<Uuid, SdkError> {
        let _account = self.events.browser.account_change.read().await;
        let identity = self.identity()?;
        self.resolve_scope(profile, &identity).await
    }

    pub async fn bookmark_tree(
        &self,
        profile: Option<Uuid>,
    ) -> Result<Vec<BookmarkNodeDto>, SdkError> {
        let _account = self.events.browser.account_change.read().await;
        let identity = self.identity()?;
        let scope = self.resolve_scope(profile, &identity).await?.to_string();
        let nodes = self.core.get_bookmark_tree(scope).await?;
        self.require_identity(&identity)?;
        Ok(nodes)
    }

    pub async fn resolve_initial_bookmarks(
        &self,
        profile: Option<Uuid>,
        choice: InitialBookmarkChoice,
    ) -> Result<SyncResult, SdkError> {
        let _account = self.events.browser.account_change.read().await;
        let identity = self.identity()?;
        let scope = self.resolve_scope(profile, &identity).await?;
        let result = self
            .core
            .resolve_initial_bookmarks(scope.to_string(), choice)
            .await?;
        self.require_identity(&identity)?;
        Ok(result)
    }

    pub async fn sync_for_profile(&self, profile: Option<Uuid>) -> Result<(), SdkError> {
        let _account = self.events.browser.account_change.read().await;
        let identity = self.identity()?;
        let scope = self.resolve_scope(profile, &identity).await?;
        self.core.trigger_sync_now(scope.to_string()).await?;
        self.require_identity(&identity)
    }

    pub async fn sync(&self) -> Result<(), SdkError> {
        self.sync_for_profile(None).await
    }

    pub async fn with_extension_source<T, F, Fut>(
        &self,
        profile: Uuid,
        assignment: Uuid,
        use_source: F,
    ) -> Result<T, SdkError>
    where
        F: FnOnce(ExtensionSource, String) -> Fut,
        Fut: Future<Output = Result<T, SdkError>>,
    {
        let _account = self.events.browser.account_change.read().await;
        let identity = self.identity()?;
        self.resolve_scope(Some(profile), &identity).await?;
        let lookup = || async {
            self.core
                .list_assigned_extensions(profile.to_string())
                .await?
                .into_iter()
                .find(|item| {
                    item.enabled
                        && Uuid::parse_str(&item.id) == Ok(assignment)
                        && match item.scope {
                            ExtensionScope::Global => item.target_profile_id.is_none(),
                            ExtensionScope::Profile => item
                                .target_profile_id
                                .as_deref()
                                .is_some_and(|id| Uuid::parse_str(id) == Ok(profile)),
                        }
                })
                .ok_or(SdkError::NotFound)
        };
        let item = lookup().await?;
        let path = self
            .core
            .ensure_crx_cached(item.crx_id.clone(), item.version.clone())
            .await?;
        let current = lookup().await?;
        if (item.crx_id, item.version, &item.sha256)
            != (current.crx_id, current.version, &current.sha256)
        {
            return Err(SdkError::VersionConflict);
        }
        self.require_identity(&identity)?;
        let result = use_source(
            ExtensionSource::Crx {
                path: path.into(),
                sha256: Some(item.sha256),
            },
            identity.user.clone(),
        )
        .await?;
        self.require_identity(&identity)?;
        Ok(result)
    }

    pub async fn close(&self) {
        let _ = self.core.clone().lifecycle().shutdown().await;
    }

    pub(crate) fn network_changed(&self, reachable: bool) {
        let _ = self.core.notify_network_changed(reachable);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn active(user: Uuid, session: Uuid, expires_at_ms: i64) -> AuthState {
        AuthState::Active {
            session: AuthSession {
                user_id: user.to_string(),
                session_id: session.to_string(),
                expires_at_ms,
            },
        }
    }

    #[test]
    fn scoped_status_is_redacted_and_survives_refresh_until_revocation() {
        let events = SdkEvents::default();
        let user = Uuid::new_v4();
        let session = Uuid::new_v4();
        assert_eq!(
            events.projection.lock().unwrap().state(),
            json!({"account":null,"profiles":[],"sync":null})
        );
        events.on_auth_state_changed(active(user, session, 1));
        let status = SyncStatus {
            scope_id: Uuid::nil().to_string(),
            phase: SyncPhase::AwaitingInitialChoice,
            pending_count: 2,
            last_success_ms: None,
            error_code: Some(99),
        };
        events.on_sync_status_changed(status.clone());
        events.on_sync_status_changed(status);
        events.on_auth_state_changed(active(user, session, 2));
        let view = events.projection.lock().unwrap();
        let sync = json!({"phase":"syncing","pending":2,"lastSuccessMs":null,"awaitingInitialChoice":true});
        assert_eq!(
            view.state(),
            json!({"account":user,"profiles":[],"sync":sync,"authStatus":"active"})
        );
        assert_eq!(
            view.sync_events(),
            json!([{"scopeId":Uuid::nil(),"state":sync,"awaitingInitialChoice":true,"revision":1}])
        );
        let previous = view.identity.clone().unwrap();
        drop(view);

        events.on_auth_state_changed(AuthState::Revoked);
        let view = events.projection.lock().unwrap();
        assert_eq!(
            view.state(),
            json!({"account":null,"profiles":[],"sync":null,"authStatus":"revoked"})
        );
        assert_eq!(view.sync_events(), json!([]));
        assert_eq!(view.require(&previous), Err(SdkError::Unauthorized));
        assert!(events.browser.identity.borrow().is_none());
    }

    #[test]
    fn api_base_url_restricts_configured_origin_to_https() {
        assert_eq!(
            api_origin("https://127.0.0.1:8443/api/v1/").unwrap(),
            "https://127.0.0.1:8443"
        );
        for value in [
            "http://localhost:8443",
            "https://user:password@localhost/",
            "https://localhost/elsewhere",
            "https://localhost/?query",
            "https://localhost/#hash",
        ] {
            assert!(api_origin(value).is_err());
        }
    }
}
