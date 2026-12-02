mod http;

use crate::{
    auth::{Auth, SessionKey},
    store::{now_ms, BatchKind, BookmarkScope, BookmarkStore, ScopeState},
    BookmarkDelta, BookmarkNodeDto, BookmarkPatchOp, InitialBookmarkChoice, PendingBookmarkIssue,
    SdkError, SyncEventListener, SyncPhase, SyncResult, SyncStatus,
};
use http::{BookmarkHttp, Mutation};
use std::{
    collections::HashMap,
    future::Future,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    runtime::Handle,
    sync::{watch, Semaphore},
};
use url::Url;
use uuid::Uuid;

const MAX_CONFLICT_RETRIES: u8 = 3;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Connection {
    Online,
    Offline,
    Closed,
}

impl Connection {
    fn online(self) -> Result<(), SdkError> {
        match self {
            Self::Online => Ok(()),
            Self::Offline => Err(SdkError::NetworkOffline),
            Self::Closed => Err(SdkError::Closed),
        }
    }
}

async fn disconnected(connection: &mut watch::Receiver<Connection>) -> SdkError {
    match connection
        .wait_for(|state| *state != Connection::Online)
        .await
    {
        Ok(state) if *state == Connection::Offline => SdkError::NetworkOffline,
        _ => SdkError::Closed,
    }
}

#[derive(Clone, Copy)]
enum Activity {
    Syncing,
    Failed(SdkError),
}

#[derive(Default)]
struct Background {
    running: bool,
    next: Option<(SessionKey, bool)>,
}

struct ScopeWork {
    // A permit gives each scope one executor while store transactions stay short.
    run: Semaphore,
    background: Mutex<Background>,
    activity: Mutex<Option<(SessionKey, Activity)>>,
}

impl Default for ScopeWork {
    fn default() -> Self {
        Self {
            run: Semaphore::new(1),
            background: Mutex::default(),
            activity: Mutex::default(),
        }
    }
}

pub(crate) struct BookmarkSync {
    auth: Auth,
    store: Arc<BookmarkStore>,
    listener: Arc<dyn SyncEventListener>,
    wire: BookmarkHttp,
    runtime: Handle,
    connection: watch::Sender<Connection>,
    scopes: Mutex<HashMap<BookmarkScope, Arc<ScopeWork>>>,
}

impl BookmarkSync {
    pub(crate) fn new(
        auth: Auth,
        store: Arc<BookmarkStore>,
        listener: Arc<dyn SyncEventListener>,
        client: reqwest::Client,
        origin: &Url,
        online: bool,
    ) -> Result<Arc<Self>, SdkError> {
        Ok(Arc::new(Self {
            auth,
            store,
            listener,
            wire: BookmarkHttp::new(client, origin)?,
            runtime: Handle::current(),
            connection: watch::channel(if online {
                Connection::Online
            } else {
                Connection::Offline
            })
            .0,
            scopes: Mutex::new(HashMap::new()),
        }))
    }

    fn scope(&self, session: SessionKey, scope: Uuid) -> BookmarkScope {
        BookmarkScope {
            account: session.user_id,
            scope,
        }
    }

    fn work(&self, key: BookmarkScope) -> Result<Arc<ScopeWork>, SdkError> {
        Ok(self
            .scopes
            .lock()
            .map_err(|_| SdkError::Internal)?
            .entry(key)
            .or_default()
            .clone())
    }

    fn check_open(&self) -> Result<(), SdkError> {
        if *self.connection.borrow() == Connection::Closed {
            Err(SdkError::Closed)
        } else {
            Ok(())
        }
    }

    pub(crate) async fn session(&self) -> Result<SessionKey, SdkError> {
        self.check_open()?;
        self.auth.session().await
    }

    async fn read<T: Send + 'static>(
        &self,
        session: SessionKey,
        read: impl FnOnce(&BookmarkStore) -> Result<T, SdkError> + Send + 'static,
    ) -> Result<T, SdkError> {
        self.check_open()?;
        let store = self.store.clone();
        let result = tokio::task::spawn_blocking(move || read(&store))
            .await
            .map_err(|_| SdkError::Internal)??;
        if self.session().await? != session {
            return Err(SdkError::Unauthorized);
        }
        Ok(result)
    }

    async fn write<T: Send + 'static>(
        &self,
        session: SessionKey,
        write: impl FnOnce(&BookmarkStore) -> Result<T, SdkError> + Send + 'static,
    ) -> Result<T, SdkError> {
        self.check_open()?;
        let store = self.store.clone();
        let closed = self.connection.subscribe();
        self.auth
            .for_session(session, move || {
                if *closed.borrow() == Connection::Closed {
                    return Err(SdkError::Closed);
                }
                write(&store)
            })
            .await
    }

    async fn commit_projection(
        &self,
        session: SessionKey,
        key: BookmarkScope,
        update: impl FnOnce(&BookmarkStore) -> Result<BookmarkDelta, SdkError> + Send + 'static,
    ) -> Result<(), SdkError> {
        let listener = self.listener.clone();
        let connection = self.connection.subscribe();
        self.write(session, move |store| {
            // Auth serializes this work with other commits and account changes.
            // The store has committed and released SQLite before the callback.
            let delta = update(store)?;
            if *connection.borrow() != Connection::Closed && (delta.full || !delta.nodes.is_empty())
            {
                listener.on_bookmarks_applied(key.scope.to_string(), delta);
            }
            Ok(())
        })
        .await
    }

    pub(crate) async fn tree(
        &self,
        session: SessionKey,
        scope: Uuid,
    ) -> Result<Vec<BookmarkNodeDto>, SdkError> {
        let key = self.scope(session, scope);
        self.read(session, move |store| store.tree(key)).await
    }

    pub(crate) async fn enqueue(
        self: &Arc<Self>,
        session: SessionKey,
        scope: Uuid,
        ops: Vec<BookmarkPatchOp>,
    ) -> Result<(), SdkError> {
        if ops.is_empty() {
            return Ok(());
        }
        let key = self.scope(session, scope);
        self.commit_projection(session, key, move |store| {
            store.enqueue_at(key, &ops, now_ms())
        })
        .await?;
        if let Err(error) = self.schedule(session, key, false) {
            if error != SdkError::Closed {
                return Err(error);
            }
        }
        match self.publish(session, key).await {
            Err(SdkError::Closed | SdkError::Unauthorized) => Ok(()),
            result => result,
        }
    }

    pub(crate) async fn stage_initial(
        &self,
        session: SessionKey,
        scope: Uuid,
        nodes: Vec<BookmarkNodeDto>,
    ) -> Result<bool, SdkError> {
        let key = self.scope(session, scope);
        let work = self.work(key)?;
        let _run = work.run.acquire().await.map_err(|_| SdkError::Closed)?;
        let pending = self
            .write(session, move |store| store.stage_initial(key, &nodes))
            .await?;
        if pending {
            self.publish(session, key).await?;
        }
        Ok(pending)
    }

    pub(crate) async fn choose_initial(
        &self,
        session: SessionKey,
        scope: Uuid,
        choice: InitialBookmarkChoice,
    ) -> Result<SyncResult, SdkError> {
        let key = self.scope(session, scope);
        let work = self.work(key)?;
        let _run = work.run.acquire().await.map_err(|_| SdkError::Closed)?;
        self.write(session, move |store| store.choose_initial(key, choice))
            .await?;
        self.run_cycle(session, key, &work, true).await
    }

    pub(crate) async fn issues(
        &self,
        session: SessionKey,
        scope: Uuid,
    ) -> Result<Vec<PendingBookmarkIssue>, SdkError> {
        let key = self.scope(session, scope);
        self.read(session, move |store| store.issues(key)).await
    }

    pub(crate) async fn resolve_issue(
        self: &Arc<Self>,
        session: SessionKey,
        scope: Uuid,
        seq: i64,
        replacement: Option<BookmarkPatchOp>,
    ) -> Result<(), SdkError> {
        let key = self.scope(session, scope);
        let work = self.work(key)?;
        self.commit_projection(session, key, move |store| {
            store.resolve_issue(key, seq, replacement)
        })
        .await?;
        self.set_activity(&work, session, None)?;
        self.schedule(session, key, false)?;
        self.publish(session, key).await
    }

    pub(crate) async fn run_now(
        &self,
        session: SessionKey,
        scope: Uuid,
    ) -> Result<SyncResult, SdkError> {
        let key = self.scope(session, scope);
        let work = self.work(key)?;
        let _run = work.run.acquire().await.map_err(|_| SdkError::Closed)?;
        self.run_cycle(session, key, &work, true).await
    }

    pub(crate) async fn status(
        &self,
        session: SessionKey,
        scope: Uuid,
    ) -> Result<SyncStatus, SdkError> {
        let key = self.scope(session, scope);
        let state = self.read(session, move |store| store.state(key)).await?;
        let work = self.work(key)?;
        self.status_for(session, key, &work, state)
    }

    fn status_for(
        &self,
        session: SessionKey,
        key: BookmarkScope,
        work: &ScopeWork,
        state: ScopeState,
    ) -> Result<SyncStatus, SdkError> {
        let activity = *work.activity.lock().map_err(|_| SdkError::Internal)?;
        let (phase, error_code) = if state.initial == Some(None) {
            (SyncPhase::AwaitingInitialChoice, None)
        } else if *self.connection.borrow() == Connection::Offline {
            (SyncPhase::OfflinePending, None)
        } else {
            match activity
                .filter(|(owner, _)| *owner == session)
                .map(|(_, activity)| activity)
            {
                Some(Activity::Syncing) => (SyncPhase::Syncing, None),
                Some(Activity::Failed(
                    SdkError::NetworkOffline | SdkError::HttpTimeout | SdkError::Unavailable,
                )) => (SyncPhase::OfflinePending, None),
                Some(Activity::Failed(error)) => (SyncPhase::Failed, Some(error as i32)),
                None if state.pending_count > 0 => (SyncPhase::Syncing, None),
                None => (SyncPhase::Synced, None),
            }
        };
        Ok(SyncStatus {
            scope_id: key.scope.to_string(),
            phase,
            pending_count: state.pending_count,
            last_success_ms: state.success_ms,
            error_code,
        })
    }

    fn set_activity(
        &self,
        work: &ScopeWork,
        session: SessionKey,
        activity: Option<Activity>,
    ) -> Result<(), SdkError> {
        *work.activity.lock().map_err(|_| SdkError::Internal)? =
            activity.map(|activity| (session, activity));
        Ok(())
    }

    async fn publish(&self, session: SessionKey, key: BookmarkScope) -> Result<(), SdkError> {
        let status = self.status(session, key.scope).await?;
        let listener = self.listener.clone();
        let connection = self.connection.subscribe();
        self.auth
            .for_session(session, move || {
                if *connection.borrow() == Connection::Closed {
                    return Err(SdkError::Closed);
                }
                listener.on_sync_status_changed(status);
                Ok(())
            })
            .await
    }

    pub(crate) fn close(&self) {
        self.connection.send_replace(Connection::Closed);
    }

    pub(crate) fn notify_network_changed(self: &Arc<Self>, online: bool) {
        let state = if online {
            Connection::Online
        } else {
            Connection::Offline
        };
        let changed = self.connection.send_if_modified(|current| {
            if *current == Connection::Closed {
                return false;
            }
            *current = state;
            true
        });
        if changed {
            self.resume(true);
        }
    }

    pub(crate) fn resume(self: &Arc<Self>, refresh_known_scopes: bool) {
        let sync = self.clone();
        self.runtime.spawn(async move {
            let Ok(session) = sync.session().await else {
                return;
            };
            let Ok(scopes) = sync
                .read(session, move |store| store.scopes(session.user_id))
                .await
            else {
                return;
            };
            for scope in scopes {
                let key = sync.scope(session, scope);
                if *sync.connection.borrow() == Connection::Offline {
                    let _ = sync.publish(session, key).await;
                } else if refresh_known_scopes {
                    let _ = sync.schedule(session, key, true);
                } else {
                    let Ok(state) = sync.read(session, move |store| store.state(key)).await else {
                        continue;
                    };
                    let has_frozen = matches!(
                        sync.read(session, move |store| store.frozen(key)).await,
                        Ok(Some(_))
                    );
                    if state.pending_count > 0 || state.initial.flatten().is_some() || has_frozen {
                        let _ = sync.schedule(session, key, true);
                    }
                }
            }
        });
    }

    fn schedule(
        self: &Arc<Self>,
        session: SessionKey,
        key: BookmarkScope,
        pull: bool,
    ) -> Result<(), SdkError> {
        self.check_open()?;
        if *self.connection.borrow() != Connection::Online {
            return Ok(());
        }
        let work = self.work(key)?;
        {
            let mut task = work.background.lock().map_err(|_| SdkError::Internal)?;
            let pull = pull
                || task
                    .next
                    .is_some_and(|(owner, pull)| owner == session && pull);
            task.next = Some((session, pull));
            if task.running {
                return Ok(());
            }
            task.running = true;
        }
        let sync = self.clone();
        self.runtime.spawn(async move {
            loop {
                let next = match work.background.lock() {
                    Ok(mut task) => {
                        let next = task.next.take();
                        if next.is_none() {
                            task.running = false;
                        }
                        next
                    }
                    Err(_) => return,
                };
                let Some((session, pull)) = next else { return };
                let _ = sync.background(session, key, &work, pull).await;
            }
        });
        Ok(())
    }

    async fn background(
        &self,
        session: SessionKey,
        key: BookmarkScope,
        work: &ScopeWork,
        mut pull: bool,
    ) -> Result<(), SdkError> {
        loop {
            let mut connection = self.connection.subscribe();
            connection.borrow().online()?;
            let state = self.read(session, move |store| store.state(key)).await?;
            if state.initial == Some(None) {
                return Ok(());
            }
            if !pull {
                let Some(due) = state.ready_at_ms else {
                    return Ok(());
                };
                let delay = due.saturating_sub(now_ms());
                if delay > 0 {
                    tokio::select! {
                        _ = tokio::time::sleep(Duration::from_millis(delay.min(1000) as u64)) => {},
                        error = disconnected(&mut connection) => return Err(error),
                    }
                    continue;
                }
            }
            {
                let _run = work.run.acquire().await.map_err(|_| SdkError::Closed)?;
                let activity = *work.activity.lock().map_err(|_| SdkError::Internal)?;
                if activity.is_some_and(|(owner, activity)| {
                    owner == session
                        && matches!(
                            activity,
                            Activity::Failed(
                                SdkError::VersionConflict
                                    | SdkError::SnapshotRequired
                                    | SdkError::InvalidTree
                            )
                        )
                }) {
                    return Ok(());
                }
                // A manual sync may have drained the queue while this worker waited.
                if !pull {
                    let state = self.read(session, move |store| store.state(key)).await?;
                    if state.ready_at_ms.is_none() {
                        return Ok(());
                    }
                }
                self.run_cycle(session, key, work, pull).await?;
            }
            pull = false;
        }
    }

    async fn network<T, F, Fut>(&self, session: SessionKey, request: F) -> Result<T, SdkError>
    where
        F: Fn(String) -> Fut,
        Fut: Future<Output = Result<T, SdkError>>,
    {
        let mut connection = self.connection.subscribe();
        connection.borrow().online()?;
        tokio::select! {
            result = self.auth.authorized_for(Some(session), request) => result,
            error = disconnected(&mut connection) => Err(error),
        }
    }

    async fn run_cycle(
        &self,
        session: SessionKey,
        key: BookmarkScope,
        work: &ScopeWork,
        force: bool,
    ) -> Result<SyncResult, SdkError> {
        self.set_activity(work, session, Some(Activity::Syncing))?;
        self.publish(session, key).await?;
        let result = self.synchronize(session, key, force).await;
        self.set_activity(
            work,
            session,
            result.as_ref().err().copied().map(Activity::Failed),
        )?;
        let publication = self.publish(session, key).await;
        result.and_then(|result| publication.map(|()| result))
    }

    async fn synchronize(
        &self,
        session: SessionKey,
        key: BookmarkScope,
        force: bool,
    ) -> Result<SyncResult, SdkError> {
        let state = self.read(session, move |store| store.state(key)).await?;
        if state.initial == Some(None) {
            return Err(SdkError::NotReady);
        }
        self.connection.borrow().online()?;
        let mut result = SyncResult {
            pulled_count: 0,
            pushed_count: 0,
            conflicts_resolved: 0,
            new_version: state.version,
        };
        let mut pulled = false;
        let mut rejections = 0;
        let mut rebalances = 0;
        loop {
            self.connection.borrow().online()?;
            if result.new_version == 0 {
                self.pull(session, key, &mut result, true, None).await?;
                pulled = true;
            }
            let batch = self
                .write(session, move |store| store.freeze(key, now_ms(), force))
                .await;
            let batch = match batch {
                Ok(Some(batch)) => batch,
                Ok(None) | Err(SdkError::InvalidTree) if !pulled => {
                    self.pull(session, key, &mut result, false, None).await?;
                    pulled = true;
                    continue;
                }
                Ok(None) => return Ok(result),
                Err(error) => return Err(error),
            };
            if let Some(version) = batch.acknowledged_version {
                self.pull(session, key, &mut result, false, Some(version))
                    .await?;
                pulled = true;
                if batch.kind == BatchKind::Rebalance {
                    rebalances += 1;
                }
                continue;
            }
            if batch.kind == BatchKind::Rebalance && rebalances >= MAX_CONFLICT_RETRIES {
                return Err(SdkError::VersionConflict);
            }
            match self
                .network(session, |token| self.wire.post(token, &batch))
                .await
            {
                Ok(Mutation::Accepted(ack)) => {
                    if !self
                        .write(session, move |store| {
                            store.acknowledge(key, ack.batch_id, ack.new_version)
                        })
                        .await?
                    {
                        return Err(SdkError::VersionConflict);
                    }
                    result.pushed_count = result.pushed_count.saturating_add(ack.applied_count);
                    result.conflicts_resolved = result
                        .conflicts_resolved
                        .saturating_add(ack.conflicts_resolved);
                    self.pull(session, key, &mut result, false, Some(ack.new_version))
                        .await?;
                    pulled = true;
                    rejections = 0;
                    match batch.kind {
                        BatchKind::Push => rebalances = 0,
                        BatchKind::Rebalance => rebalances += 1,
                    }
                }
                Ok(Mutation::InvalidTree) => {
                    self.write(session, move |store| store.reject_tree(key, batch.id))
                        .await?;
                    return Err(SdkError::InvalidTree);
                }
                Err(error @ (SdkError::VersionConflict | SdkError::SnapshotRequired)) => {
                    self.write(session, move |store| store.release(key, batch.id))
                        .await?;
                    self.pull(
                        session,
                        key,
                        &mut result,
                        error == SdkError::SnapshotRequired,
                        None,
                    )
                    .await?;
                    pulled = true;
                    rejections += 1;
                    if rejections >= MAX_CONFLICT_RETRIES {
                        return Err(error);
                    }
                }
                Err(error) => return Err(error),
            }
        }
    }

    async fn pull(
        &self,
        session: SessionKey,
        key: BookmarkScope,
        result: &mut SyncResult,
        full: bool,
        minimum: Option<i64>,
    ) -> Result<(), SdkError> {
        let previous = result.new_version;
        let since = if full { 0 } else { previous };
        let delta = match self
            .network(session, |token| self.wire.pull(token, key.scope, since))
            .await
        {
            Err(SdkError::SnapshotRequired | SdkError::VersionConflict) if since != 0 => {
                self.network(session, |token| self.wire.pull(token, key.scope, 0))
                    .await?
            }
            result => result?,
        };
        if minimum.is_some_and(|minimum| delta.version < minimum) {
            return Err(SdkError::Unavailable);
        }
        let count = u32::try_from(delta.nodes.len()).map_err(|_| SdkError::Internal)?;
        let version = delta.version;
        self.commit_projection(session, key, move |store| {
            store.apply_pull(key, previous, &delta, now_ms())
        })
        .await?;
        result.pulled_count = result.pulled_count.saturating_add(count);
        result.new_version = version;
        self.publish(session, key).await
    }
}
