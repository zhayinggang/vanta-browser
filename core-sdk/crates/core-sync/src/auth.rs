mod http;
mod vault;

use crate::{
    store::BookmarkStore, AuthSession, AuthState, DeviceInfo, SdkError, SecureStorageProvider,
    SyncEventListener,
};
use http::{AuthHttp, WireError};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    future::Future,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::{
    sync::{mpsc, oneshot, watch},
    task::JoinSet,
};
use url::Url;
use uuid::Uuid;
use vault::{SessionIndex, Vault};

const RENEW_BEFORE_EXPIRY_MS: i64 = 30_000;

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(i64::MAX as u128) as i64
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(crate) struct SessionKey {
    pub(crate) user_id: Uuid,
    pub(crate) session_id: Uuid,
}

#[derive(Serialize, Deserialize)]
struct Credentials {
    access_token: String,
    refresh_token: String,
    expires_at_ms: i64,
    // Written before sending a rotation. After a crash this pair can only be
    // used for revocation, since the server may have consumed the refresh token.
    rotating: bool,
}

impl Credentials {
    fn access(&self, key: SessionKey) -> Access {
        Access {
            key,
            token: Arc::from(self.access_token.as_str()),
            expires_at_ms: self.expires_at_ms,
        }
    }
}

struct Issued {
    key: SessionKey,
    credentials: Credentials,
}

#[derive(Clone)]
pub(crate) struct Access {
    key: SessionKey,
    token: Arc<str>,
    expires_at_ms: i64,
}

impl Access {
    fn session(&self) -> AuthSession {
        AuthSession {
            user_id: self.key.user_id.to_string(),
            session_id: self.key.session_id.to_string(),
            expires_at_ms: self.expires_at_ms,
        }
    }
}

struct Active {
    access: Access,
    rejected: bool,
}

#[derive(Serialize)]
#[serde(tag = "method", rename_all = "snake_case")]
pub(crate) enum LoginMethod {
    Password { account: String, password: String },
    Otp { target: String, code: String },
}

#[derive(Serialize)]
struct Login {
    #[serde(flatten)]
    method: LoginMethod,
    device: DeviceInfo,
}

type Reply<T> = oneshot::Sender<Result<T, SdkError>>;
type SessionWork = Box<dyn FnOnce(Result<(), SdkError>) + Send>;

enum Command {
    Login(Login, Reply<AuthSession>),
    Session(Reply<SessionKey>),
    ForSession(SessionKey, SessionWork),
    Access(Option<SessionKey>, Option<Access>, Reply<Access>),
    Check(Access, Option<SdkError>, Reply<()>),
    Revoked(SessionKey, Reply<()>),
    Logout(bool, Reply<()>),
    NetworkChanged(bool),
    Shutdown(Reply<()>),
}

enum Job {
    Login(u64, Result<Issued, WireError>, Reply<AuthSession>),
    Refresh(SessionKey, Credentials, Result<Issued, WireError>),
    Revoke(SessionKey, Result<(), SdkError>),
}

#[derive(Clone)]
pub(crate) struct Auth {
    commands: mpsc::UnboundedSender<Command>,
    device: Uuid,
    sessions: watch::Receiver<Option<SessionKey>>,
}

impl Auth {
    pub(crate) async fn open(
        origin: Url,
        device: Uuid,
        client: reqwest::Client,
        storage: Arc<dyn SecureStorageProvider>,
        listener: Arc<dyn SyncEventListener>,
        store: Arc<BookmarkStore>,
        online: bool,
    ) -> Result<Self, SdkError> {
        let vault = Vault::new(storage, &origin, device);
        let http = AuthHttp::new(origin, client);
        let index = vault.index().await?;
        let (identity, sessions) = watch::channel(None);
        let mut worker = Worker {
            vault,
            http,
            listener,
            store,
            index,
            active: None,
            identity,
            online,
            closing: false,
            login_generation: 0,
            refreshes: HashMap::new(),
            revocation_in_flight: None,
            attempted_revocations: HashSet::new(),
            logout_waiters: HashMap::new(),
            jobs: JoinSet::new(),
        };
        let restored_state = worker.restore().await?;
        let (commands, receiver) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            if let Some(state) = restored_state {
                worker.emit(state).await;
            }
            worker.run(receiver).await;
        });
        Ok(Self {
            commands,
            device,
            sessions,
        })
    }

    async fn request<T>(&self, command: impl FnOnce(Reply<T>) -> Command) -> Result<T, SdkError> {
        let (send, recv) = oneshot::channel();
        self.send(command(send))?;
        recv.await.map_err(|_| SdkError::Closed)?
    }

    fn send(&self, command: Command) -> Result<(), SdkError> {
        self.commands.send(command).map_err(|_| SdkError::Closed)
    }

    pub(crate) async fn login(
        &self,
        method: LoginMethod,
        mut device: DeviceInfo,
    ) -> Result<AuthSession, SdkError> {
        let fields_valid = match &method {
            LoginMethod::Password { account, password } => {
                !account.trim().is_empty() && !password.is_empty()
            }
            LoginMethod::Otp { target, code } => {
                !target.trim().is_empty()
                    && code.len() == 6
                    && code.bytes().all(|b| b.is_ascii_digit())
            }
        };
        if !fields_valid || Uuid::parse_str(&device.device_id).ok() != Some(self.device) {
            return Err(SdkError::InvalidArgument);
        }
        device.device_id = self.device.to_string();
        self.request(|reply| Command::Login(Login { method, device }, reply))
            .await
    }

    pub(crate) async fn access_token(&self) -> Result<String, SdkError> {
        Ok(self
            .request(|reply| Command::Access(None, None, reply))
            .await?
            .token
            .to_string())
    }

    pub(crate) async fn authorized<T, F, Fut>(&self, request: F) -> Result<T, SdkError>
    where
        F: Fn(String) -> Fut,
        Fut: Future<Output = Result<T, SdkError>>,
    {
        self.authorized_for(None, request).await
    }

    pub(crate) async fn authorized_for<T, F, Fut>(
        &self,
        session: Option<SessionKey>,
        request: F,
    ) -> Result<T, SdkError>
    where
        F: Fn(String) -> Fut,
        Fut: Future<Output = Result<T, SdkError>>,
    {
        self.authorized_access(session, request)
            .await
            .map(|(result, _)| result)
    }

    pub(crate) async fn authorized_access<T, F, Fut>(
        &self,
        session: Option<SessionKey>,
        request: F,
    ) -> Result<(T, Access), SdkError>
    where
        F: Fn(String) -> Fut,
        Fut: Future<Output = Result<T, SdkError>>,
    {
        let mut access = self
            .request(|reply| Command::Access(session, None, reply))
            .await?;
        let mut result = request(access.token.to_string()).await;
        if matches!(result, Err(SdkError::Unauthorized)) {
            access = self
                .request(|reply| Command::Access(session, Some(access), reply))
                .await?;
            result = request(access.token.to_string()).await;
        }
        let error = result.as_ref().err().copied();
        self.request(|reply| Command::Check(access.clone(), error, reply))
            .await?;
        result.map(|result| (result, access))
    }

    pub(crate) fn sessions(&self) -> watch::Receiver<Option<SessionKey>> {
        self.sessions.clone()
    }

    pub(crate) async fn renew_rejected(&self, access: Access) -> Result<(), SdkError> {
        self.request(|reply| Command::Access(Some(access.key), Some(access), reply))
            .await
            .map(|_| ())
    }

    pub(crate) async fn session_revoked(&self, session: SessionKey) -> Result<(), SdkError> {
        self.request(|reply| Command::Revoked(session, reply)).await
    }

    pub(crate) async fn session(&self) -> Result<SessionKey, SdkError> {
        self.request(Command::Session).await
    }

    /// Serialize durable mutations and callbacks with account changes and logout.
    pub(crate) async fn for_session<T: Send + 'static>(
        &self,
        session: SessionKey,
        work: impl FnOnce() -> Result<T, SdkError> + Send + 'static,
    ) -> Result<T, SdkError> {
        self.request(|reply| {
            Command::ForSession(
                session,
                Box::new(move |current| {
                    let _ = reply.send(current.and_then(|()| work()));
                }),
            )
        })
        .await
    }

    pub(crate) async fn logout(&self, clear_local_data: bool) -> Result<(), SdkError> {
        self.request(|reply| Command::Logout(clear_local_data, reply))
            .await
    }

    pub(crate) fn notify_network_changed(&self, online: bool) -> Result<(), SdkError> {
        self.send(Command::NetworkChanged(online))
    }

    pub(crate) async fn shutdown(&self) -> Result<(), SdkError> {
        self.request(Command::Shutdown).await
    }
}

// The worker serializes credential transitions and event delivery. Network jobs
// run independently, allowing logout or a newer login to supersede a request.
struct Worker {
    vault: Vault,
    http: AuthHttp,
    listener: Arc<dyn SyncEventListener>,
    store: Arc<BookmarkStore>,
    index: SessionIndex,
    active: Option<Active>,
    identity: watch::Sender<Option<SessionKey>>,
    online: bool,
    closing: bool,
    login_generation: u64,
    refreshes: HashMap<SessionKey, Vec<Reply<Access>>>,
    revocation_in_flight: Option<SessionKey>,
    attempted_revocations: HashSet<SessionKey>,
    logout_waiters: HashMap<SessionKey, Reply<()>>,
    jobs: JoinSet<Job>,
}

impl Worker {
    async fn restore(&mut self) -> Result<Option<AuthState>, SdkError> {
        self.retry_erasing().await;
        let Some(key) = self.index.active else {
            return Ok(None);
        };
        let state = match self.vault.credentials(key).await? {
            Some(credentials) if !credentials.rotating => {
                let access = credentials.access(key);
                let session = access.session();
                self.active = Some(Active {
                    access,
                    rejected: false,
                });
                self.identity.send_replace(Some(key));
                AuthState::Active { session }
            }
            Some(_) => {
                self.index.queue_revocation(key);
                self.vault.save_index(&self.index).await?;
                AuthState::Revoked
            }
            None => {
                self.index.active = None;
                self.vault.save_index(&self.index).await?;
                AuthState::Revoked
            }
        };
        Ok(Some(state))
    }

    async fn run(mut self, mut commands: mpsc::UnboundedReceiver<Command>) {
        let mut shutdown = None;
        loop {
            if self.closing && self.jobs.is_empty() {
                break;
            }
            self.start_revocation();
            tokio::select! {
                command = commands.recv(), if !self.closing => {
                    match command {
                        Some(Command::Shutdown(reply)) => {
                            self.closing = true;
                            self.identity.send_replace(None);
                            shutdown = Some(reply);
                            commands.close();
                            while commands.try_recv().is_ok() {}
                            for waiters in self.refreshes.values_mut() {
                                Self::reply_to_refreshes(waiters.drain(..), Err(SdkError::Closed));
                            }
                            self.release_logout_waiters();
                        }
                        Some(command) => self.command(command).await,
                        None => self.closing = true,
                    }
                }
                job = self.jobs.join_next(), if !self.jobs.is_empty() => {
                    match job {
                        Some(Ok(job)) => self.finish(job).await,
                        _ => {
                            if let Some(reply) = shutdown {
                                let _ = reply.send(Err(SdkError::Internal));
                            }
                            return;
                        }
                    }
                }
            }
        }
        drop(self);
        if let Some(reply) = shutdown {
            let _ = reply.send(Ok(()));
        }
    }

    async fn command(&mut self, command: Command) {
        match command {
            Command::Login(login, reply) => self.start_login(login, reply),
            Command::Session(reply) => {
                let _ = reply.send(
                    self.active
                        .as_ref()
                        .map(|active| active.access.key)
                        .ok_or(SdkError::Unauthorized),
                );
            }
            Command::ForSession(session, work) => {
                let active = self
                    .active
                    .as_ref()
                    .is_some_and(|active| active.access.key == session);
                let result = if active {
                    Ok(())
                } else {
                    Err(SdkError::Unauthorized)
                };
                let _ = tokio::task::spawn_blocking(move || work(result)).await;
            }
            Command::Access(session, rejected, reply) => {
                self.access(session, rejected, reply).await
            }
            Command::Check(access, error, reply) => {
                let result = self.check_access(access, error).await;
                let _ = reply.send(result);
            }
            Command::Revoked(session, reply) => {
                let result = if self.index.active == Some(session) {
                    self.revoke(session, SdkError::RefreshTokenRevoked).await
                } else {
                    Err(SdkError::Unauthorized)
                };
                let _ = reply.send(result);
            }
            Command::Logout(clear, reply) => self.logout(clear, reply).await,
            Command::NetworkChanged(online) => {
                self.online = online;
                if online {
                    self.attempted_revocations.clear();
                    self.retry_erasing().await;
                } else {
                    self.release_logout_waiters();
                }
            }
            Command::Shutdown(_) => unreachable!(),
        }
    }

    async fn emit(&self, state: AuthState) {
        if !self.closing {
            let listener = self.listener.clone();
            let _ =
                tokio::task::spawn_blocking(move || listener.on_auth_state_changed(state)).await;
        }
    }

    fn start_login(&mut self, login: Login, reply: Reply<AuthSession>) {
        if reply.is_closed() {
            return;
        }
        if !self.online {
            let _ = reply.send(Err(SdkError::NetworkOffline));
            return;
        }
        self.login_generation = self.login_generation.wrapping_add(1);
        let generation = self.login_generation;
        let http = self.http.clone();
        self.jobs
            .spawn(async move { Job::Login(generation, http.login(&login).await, reply) });
    }

    async fn save_login(
        &mut self,
        issued: Issued,
        generation: u64,
        reply: &Reply<AuthSession>,
    ) -> Result<AuthSession, SdkError> {
        let key = issued.key;
        if self.index.active == Some(key)
            || self.index.pending.contains(&key)
            || self.index.erasing.contains(&key)
        {
            return Err(SdkError::Internal);
        }
        // Stage as pending so a crash before publication still leaves a session
        // that can be revoked on startup.
        let mut staged = self.index.clone();
        staged.pending.push(key);
        self.vault.save_index(&staged).await?;
        self.index = staged;
        self.vault
            .save_credentials(key, &issued.credentials)
            .await?;

        if self.closing || generation != self.login_generation || reply.is_closed() {
            return Err(if self.closing {
                SdkError::Closed
            } else {
                SdkError::Unauthorized
            });
        }
        let mut next = self.index.clone();
        let old = next.active;
        if let Some(old) = old {
            next.queue_revocation(old);
        }
        next.pending.retain(|pending| *pending != key);
        next.active = Some(key);
        self.vault.save_index(&next).await?;
        self.index = next;
        if let Some(old) = old {
            self.cancel_refresh_waiters(old, SdkError::Unauthorized);
        }
        let access = issued.credentials.access(key);
        let session = access.session();
        self.active = Some(Active {
            access,
            rejected: false,
        });
        self.identity.send_replace(Some(key));
        self.emit(AuthState::Active {
            session: session.clone(),
        })
        .await;
        Ok(session)
    }

    async fn access(
        &mut self,
        session: Option<SessionKey>,
        rejected: Option<Access>,
        reply: Reply<Access>,
    ) {
        if reply.is_closed() {
            return;
        }
        let Some(current) = &mut self.active else {
            let _ = reply.send(Err(SdkError::Unauthorized));
            return;
        };
        let key = current.access.key;
        if session.is_some_and(|session| session != key) {
            let _ = reply.send(Err(SdkError::Unauthorized));
            return;
        }
        if let Some(rejected) = rejected {
            if key != rejected.key {
                let _ = reply.send(Err(SdkError::Unauthorized));
                return;
            }
            current.rejected |= Arc::ptr_eq(&current.access.token, &rejected.token);
        }
        if let Some(waiters) = self.refreshes.get_mut(&key) {
            waiters.push(reply);
            return;
        }
        let renew_before_ms = if self.online {
            RENEW_BEFORE_EXPIRY_MS
        } else {
            0
        };
        if !current.rejected && current.access.expires_at_ms > now_ms() + renew_before_ms {
            let _ = reply.send(Ok(current.access.clone()));
            return;
        }
        if !self.online {
            let _ = reply.send(Err(SdkError::NetworkOffline));
            return;
        }
        if let Err(error) = self.start_refresh(key).await {
            let _ = reply.send(Err(error));
            return;
        }
        self.refreshes.insert(key, vec![reply]);
    }

    async fn start_refresh(&mut self, key: SessionKey) -> Result<(), SdkError> {
        let Some(mut previous) = self.vault.credentials(key).await? else {
            self.revoke(key, SdkError::Unauthorized).await?;
            return Err(SdkError::Unauthorized);
        };
        if previous.rotating {
            self.quarantine(key).await?;
            return Err(SdkError::Unauthorized);
        }
        previous.rotating = true;
        self.vault.save_credentials(key, &previous).await?;
        let http = self.http.clone();
        self.jobs.spawn(async move {
            let result = rotate(&http, key, &previous).await;
            Job::Refresh(key, previous, result)
        });
        Ok(())
    }

    async fn finish_refresh(
        &mut self,
        key: SessionKey,
        mut previous: Credentials,
        rotation: Result<Issued, WireError>,
    ) -> Result<Access, SdkError> {
        if self.index.active != Some(key) && !self.index.pending.contains(&key) {
            return Err(SdkError::Unauthorized);
        }
        match rotation {
            Ok(issued) => {
                if let Err(error) = self.vault.save_credentials(key, &issued.credentials).await {
                    self.quarantine(key).await?;
                    return Err(error);
                }
                let access = issued.credentials.access(key);
                if self.index.active == Some(key) {
                    self.active = Some(Active {
                        access: access.clone(),
                        rejected: false,
                    });
                    self.emit(AuthState::Active {
                        session: access.session(),
                    })
                    .await;
                }
                Ok(access)
            }
            Err(failure) => {
                match failure.error {
                    error @ (SdkError::RefreshTokenRevoked | SdkError::Unauthorized) => {
                        self.revoke(key, error).await?;
                    }
                    _ if failure.safe_to_retry_rotation => {
                        previous.rotating = false;
                        if let Err(error) = self.vault.save_credentials(key, &previous).await {
                            self.quarantine(key).await?;
                            return Err(error);
                        }
                    }
                    _ => self.quarantine(key).await?,
                }
                Err(failure.error)
            }
        }
    }

    async fn check_access(
        &mut self,
        access: Access,
        error: Option<SdkError>,
    ) -> Result<(), SdkError> {
        let Some(current) = &self.active else {
            return Err(SdkError::Unauthorized);
        };
        if current.access.key != access.key {
            return Err(SdkError::Unauthorized);
        }
        match error {
            Some(error @ SdkError::RefreshTokenRevoked) => self.revoke(access.key, error).await,
            Some(error @ SdkError::Unauthorized)
                if Arc::ptr_eq(&current.access.token, &access.token) =>
            {
                self.revoke(access.key, error).await
            }
            _ => Ok(()),
        }
    }

    fn reply_to_refreshes(
        waiters: impl IntoIterator<Item = Reply<Access>>,
        result: Result<Access, SdkError>,
    ) {
        for waiter in waiters {
            let _ = waiter.send(result.clone());
        }
    }

    fn cancel_refresh_waiters(&mut self, key: SessionKey, error: SdkError) {
        if let Some(waiters) = self.refreshes.get_mut(&key) {
            Self::reply_to_refreshes(waiters.drain(..), Err(error));
        }
    }

    async fn detach(&mut self, key: SessionKey) -> Result<(), SdkError> {
        self.active = None;
        self.identity.send_replace(None);
        self.index.queue_revocation(key);
        if let Err(error) = self.vault.save_index(&self.index).await {
            // If the index could not be replaced, also try to prevent restore
            // through the per-session credential entry.
            if let Ok(Some(mut credentials)) = self.vault.credentials(key).await {
                credentials.rotating = true;
                let _ = self.vault.save_credentials(key, &credentials).await;
            }
            return Err(error);
        }
        Ok(())
    }

    async fn quarantine(&mut self, key: SessionKey) -> Result<(), SdkError> {
        if self.index.active == Some(key) {
            let result = self.detach(key).await;
            self.emit(AuthState::Revoked).await;
            result?;
        }
        Ok(())
    }

    async fn revoke(&mut self, key: SessionKey, error: SdkError) -> Result<(), SdkError> {
        let was_active = self.index.active == Some(key);
        if was_active {
            self.active = None;
            self.identity.send_replace(None);
        }
        let result = self.erase(key).await;
        if was_active {
            self.emit(AuthState::Revoked).await;
        }
        self.cancel_refresh_waiters(key, error);
        if let Some(reply) = self.logout_waiters.remove(&key) {
            let _ = reply.send(result);
        }
        result
    }

    async fn erase(&mut self, key: SessionKey) -> Result<(), SdkError> {
        if self.index.active == Some(key) {
            self.index.active = None;
        }
        self.index.pending.retain(|pending| *pending != key);
        if !self.index.erasing.contains(&key) {
            self.index.erasing.push(key);
        }
        self.attempted_revocations.remove(&key);
        // Persist the erasure before deleting the secret. If the index write
        // fails, deleting the credential can still prevent a stale restore.
        let indexed = self.vault.save_index(&self.index).await;
        self.vault.delete_credentials(key).await?;
        self.index.erasing.retain(|pending| *pending != key);
        let cleared = self.vault.save_index(&self.index).await;
        cleared.or(indexed)
    }

    async fn retry_erasing(&mut self) {
        for key in self.index.erasing.clone() {
            let _ = self.erase(key).await;
        }
    }

    async fn logout(&mut self, clear: bool, reply: Reply<()>) {
        self.login_generation = self.login_generation.wrapping_add(1);
        let Some(key) = self.index.active else {
            let _ = reply.send(Ok(()));
            return;
        };
        let mut result = self.detach(key).await;
        self.emit(AuthState::SignedOut).await;
        self.cancel_refresh_waiters(key, SdkError::Unauthorized);
        if clear {
            let store = self.store.clone();
            let cleared = tokio::task::spawn_blocking(move || store.clear_account(key.user_id))
                .await
                .unwrap_or(Err(SdkError::StorageIoError));
            result = result.and(cleared);
        }
        if self.online && result.is_ok() {
            self.logout_waiters.insert(key, reply);
        } else {
            let _ = reply.send(result);
        }
    }

    fn release_logout_waiters(&mut self) {
        for (_, reply) in self.logout_waiters.drain() {
            let _ = reply.send(Ok(()));
        }
    }

    fn start_revocation(&mut self) {
        if self.closing || !self.online || self.revocation_in_flight.is_some() {
            return;
        }
        let Some(key) = self.index.pending.iter().copied().find(|key| {
            !self.refreshes.contains_key(key) && !self.attempted_revocations.contains(key)
        }) else {
            return;
        };
        self.revocation_in_flight = Some(key);
        self.attempted_revocations.insert(key);
        let vault = self.vault.clone();
        let http = self.http.clone();
        self.jobs
            .spawn(async move { Job::Revoke(key, revoke_pending(&vault, &http, key).await) });
    }

    async fn finish(&mut self, job: Job) {
        match job {
            Job::Login(generation, result, reply) => {
                let result = match result {
                    Ok(issued) => self.save_login(issued, generation, &reply).await,
                    Err(failure) => Err(failure.error),
                };
                let _ = reply.send(result);
            }
            Job::Refresh(key, previous, result) => {
                // Keep the flight visible through the vault commit and callback.
                let result = self.finish_refresh(key, previous, result).await;
                if let Some(waiters) = self.refreshes.remove(&key) {
                    Self::reply_to_refreshes(waiters, result);
                }
            }
            Job::Revoke(key, result) => {
                self.revocation_in_flight = None;
                let result = if result.is_ok() {
                    self.erase(key).await
                } else {
                    Ok(())
                };
                if let Some(reply) = self.logout_waiters.remove(&key) {
                    let _ = reply.send(result);
                }
            }
        }
    }
}

async fn rotate(
    http: &AuthHttp,
    key: SessionKey,
    previous: &Credentials,
) -> Result<Issued, WireError> {
    let issued = http.refresh(&previous.refresh_token).await?;
    if issued.key != key || issued.credentials.refresh_token == previous.refresh_token {
        return Err(SdkError::Internal.into());
    }
    Ok(issued)
}

async fn revoke_pending(vault: &Vault, http: &AuthHttp, key: SessionKey) -> Result<(), SdkError> {
    let Some(credentials) = vault.credentials(key).await? else {
        return Ok(());
    };
    if credentials.expires_at_ms > now_ms() {
        match http
            .logout(&credentials.access_token)
            .await
            .map_err(|failure| failure.error)
        {
            Ok(()) | Err(SdkError::RefreshTokenRevoked) => return Ok(()),
            Err(SdkError::Unauthorized) => {}
            Err(error) => return Err(error),
        }
    }
    // Logout requires a bearer. Refresh only this pending session and never
    // publish the result as active. A consumed refresh token revokes the chain.
    let issued = match rotate(http, key, &credentials)
        .await
        .map_err(|failure| failure.error)
    {
        Ok(issued) => issued,
        Err(SdkError::Unauthorized | SdkError::RefreshTokenRevoked) => return Ok(()),
        Err(error) => return Err(error),
    };
    vault.save_credentials(key, &issued.credentials).await?;
    match http
        .logout(&issued.credentials.access_token)
        .await
        .map_err(|failure| failure.error)
    {
        Err(SdkError::RefreshTokenRevoked) => Ok(()),
        result => result,
    }
}
