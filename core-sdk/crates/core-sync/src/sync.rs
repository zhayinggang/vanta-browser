mod http;

use crate::{
    auth::Auth,
    lifecycle::{AppState, Binding},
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

#[derive(Clone, Copy)]
enum Activity {
    Syncing,
    Failed(SdkError),
}

#[derive(Clone, Copy)]
enum Wake {
    Local,
    CatchUp,
    Version(i64),
}

impl Wake {
    fn merge(self, other: Self) -> Self {
        match (self, other) {
            (Self::CatchUp, _) | (_, Self::CatchUp) => Self::CatchUp,
            (Self::Version(a), Self::Version(b)) => Self::Version(a.max(b)),
            (Self::Local, wake) | (wake, Self::Local) => wake,
        }
    }
}

#[derive(Default)]
struct Background {
    running: bool,
    next: Option<(Binding, Wake)>,
    hinted: Option<(Binding, i64)>,
}

struct ScopeWork {
    // A permit gives each scope one executor while store transactions stay short.
    run: Semaphore,
    background: Mutex<Background>,
    activity: Mutex<Option<(Binding, Activity)>>,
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
    app: watch::Receiver<AppState>,
    scopes: Mutex<HashMap<BookmarkScope, Arc<ScopeWork>>>,
}

impl BookmarkSync {
    pub(crate) fn new(
        auth: Auth,
        store: Arc<BookmarkStore>,
        listener: Arc<dyn SyncEventListener>,
        client: reqwest::Client,
        origin: &Url,
        app: watch::Receiver<AppState>,
    ) -> Result<Arc<Self>, SdkError> {
        Ok(Arc::new(Self {
            auth,
            store,
            listener,
            wire: BookmarkHttp::new(client, origin)?,
            runtime: Handle::current(),
            app,
            scopes: Mutex::new(HashMap::new()),
        }))
    }

    fn scope(&self, session: Binding, scope: Uuid) -> BookmarkScope {
        BookmarkScope {
            account: session.session.user_id,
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

    pub(crate) async fn bind(&self, scope: Uuid) -> Result<Binding, SdkError> {
        let state = *self.app.borrow();
        if state.closed {
            return Err(SdkError::Closed);
        }
        if !state.permits(scope) {
            return Err(SdkError::InvalidArgument);
        }
        let session = Binding::new(state, self.auth.session().await?);
        self.app.borrow().check(session)?;
        Ok(session)
    }

    async fn read<T: Send + 'static>(
        &self,
        session: Binding,
        read: impl FnOnce(&BookmarkStore) -> Result<T, SdkError> + Send + 'static,
    ) -> Result<T, SdkError> {
        self.app.borrow().check(session)?;
        let store = self.store.clone();
        let result = tokio::task::spawn_blocking(move || read(&store))
            .await
            .map_err(|_| SdkError::Internal)??;
        let identity = self.auth.session().await?;
        self.app.borrow().check(session)?;
        if identity != session.session {
            return Err(SdkError::Unauthorized);
        }
        Ok(result)
    }

    async fn write<T: Send + 'static>(
        &self,
        session: Binding,
        write: impl FnOnce(&BookmarkStore) -> Result<T, SdkError> + Send + 'static,
    ) -> Result<T, SdkError> {
        self.app.borrow().check(session)?;
        let store = self.store.clone();
        let app = self.app.clone();
        self.auth
            .for_session(session.session, move || {
                app.borrow().check(session)?;
                write(&store)
            })
            .await
    }

    async fn commit_projection(
        &self,
        session: Binding,
        key: BookmarkScope,
        update: impl FnOnce(&BookmarkStore) -> Result<BookmarkDelta, SdkError> + Send + 'static,
    ) -> Result<(), SdkError> {
        let listener = self.listener.clone();
        let app = self.app.clone();
        self.write(session, move |store| {
            // Auth serializes this work with other commits and account changes.
            // The store has committed and released SQLite before the callback.
            let delta = update(store)?;
            let state = *app.borrow();
            if state.foreground
                && state.check(session).is_ok()
                && (delta.full || !delta.nodes.is_empty())
            {
                listener.on_bookmarks_applied(key.scope.to_string(), delta);
            }
            Ok(())
        })
        .await
    }

    pub(crate) async fn tree(
        &self,
        session: Binding,
        scope: Uuid,
    ) -> Result<Vec<BookmarkNodeDto>, SdkError> {
        let key = self.scope(session, scope);
        self.read(session, move |store| store.tree(key)).await
    }

    pub(crate) async fn enqueue(
        self: &Arc<Self>,
        session: Binding,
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
        if let Err(error) = self.schedule(session, key, Wake::Local) {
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
        session: Binding,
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
        session: Binding,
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
        session: Binding,
        scope: Uuid,
    ) -> Result<Vec<PendingBookmarkIssue>, SdkError> {
        let key = self.scope(session, scope);
        self.read(session, move |store| store.issues(key)).await
    }

    pub(crate) async fn resolve_issue(
        self: &Arc<Self>,
        session: Binding,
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
        self.schedule(session, key, Wake::Local)?;
        self.publish(session, key).await
    }

    pub(crate) async fn run_now(
        &self,
        session: Binding,
        scope: Uuid,
    ) -> Result<SyncResult, SdkError> {
        let key = self.scope(session, scope);
        let work = self.work(key)?;
        let _run = work.run.acquire().await.map_err(|_| SdkError::Closed)?;
        self.run_cycle(session, key, &work, true).await
    }

    pub(crate) async fn status(
        &self,
        session: Binding,
        scope: Uuid,
    ) -> Result<SyncStatus, SdkError> {
        let key = self.scope(session, scope);
        let state = self.read(session, move |store| store.state(key)).await?;
        let work = self.work(key)?;
        self.status_for(session, key, &work, state)
    }

    fn status_for(
        &self,
        session: Binding,
        key: BookmarkScope,
        work: &ScopeWork,
        state: ScopeState,
    ) -> Result<SyncStatus, SdkError> {
        let activity = *work.activity.lock().map_err(|_| SdkError::Internal)?;
        let (phase, error_code) = if state.initial == Some(None) {
            (SyncPhase::AwaitingInitialChoice, None)
        } else if !self.app.borrow().connected() {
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
        session: Binding,
        activity: Option<Activity>,
    ) -> Result<(), SdkError> {
        *work.activity.lock().map_err(|_| SdkError::Internal)? =
            activity.map(|activity| (session, activity));
        Ok(())
    }

    async fn publish(&self, session: Binding, key: BookmarkScope) -> Result<(), SdkError> {
        let status = self.status(session, key.scope).await?;
        let listener = self.listener.clone();
        let app = self.app.clone();
        self.auth
            .for_session(session.session, move || {
                let state = *app.borrow();
                state.check(session)?;
                if state.foreground {
                    listener.on_sync_status_changed(status);
                }
                Ok(())
            })
            .await
    }

    pub(crate) fn compensate(self: &Arc<Self>, session: Binding, refresh_known: bool) {
        let sync = self.clone();
        self.runtime.spawn(async move {
            let Ok(scopes) = sync
                .read(session, move |store| store.scopes(session.session.user_id))
                .await
            else {
                return;
            };
            for scope in scopes {
                if !sync.app.borrow().permits(scope) {
                    continue;
                }
                let key = sync.scope(session, scope);
                if !refresh_known {
                    let Ok(state) = sync.read(session, move |store| store.state(key)).await else {
                        continue;
                    };
                    let has_frozen = matches!(
                        sync.read(session, move |store| store.frozen(key)).await,
                        Ok(Some(_))
                    );
                    if state.pending_count == 0 && state.initial.flatten().is_none() && !has_frozen
                    {
                        continue;
                    }
                }
                let _ = sync.schedule(session, key, Wake::CatchUp);
            }
        });
    }

    pub(crate) fn push_hint(self: &Arc<Self>, session: Binding, scope: Uuid, version: i64) {
        if !self.app.borrow().permits(scope) {
            return;
        }
        let key = self.scope(session, scope);
        let _ = self.schedule(session, key, Wake::Version(version));
    }

    fn schedule(
        self: &Arc<Self>,
        session: Binding,
        key: BookmarkScope,
        wake: Wake,
    ) -> Result<(), SdkError> {
        self.app.borrow().check(session)?;
        if !self.app.borrow().connected() || !self.app.borrow().permits(key.scope) {
            return Ok(());
        }
        let work = self.work(key)?;
        {
            let mut task = work.background.lock().map_err(|_| SdkError::Internal)?;
            if let Wake::Version(version) = wake {
                if task
                    .hinted
                    .is_some_and(|(owner, maximum)| owner == session && maximum >= version)
                {
                    return Ok(());
                }
                task.hinted = Some((session, version));
            }
            let wake = task
                .next
                .filter(|(owner, _)| *owner == session)
                .map_or(wake, |(_, pending)| pending.merge(wake));
            task.next = Some((session, wake));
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
                let Some((session, wake)) = next else { return };
                let _ = sync.background(session, key, &work, wake).await;
            }
        });
        Ok(())
    }

    async fn background(
        &self,
        session: Binding,
        key: BookmarkScope,
        work: &ScopeWork,
        mut wake: Wake,
    ) -> Result<(), SdkError> {
        loop {
            let mut app = self.app.clone();
            let state = *app.borrow();
            state.check(session)?;
            state.network()?;
            let scope = self.read(session, move |store| store.state(key)).await?;
            if scope.initial == Some(None) {
                return Ok(());
            }
            if matches!(wake, Wake::Local) {
                let Some(due) = scope.ready_at_ms else {
                    return Ok(());
                };
                let delay = due.saturating_sub(now_ms());
                if delay > 0 {
                    tokio::select! {
                        _ = tokio::time::sleep(Duration::from_millis(delay.min(1000) as u64)) => {},
                        _ = app.wait_for(|current| current.revision != state.revision) => return Ok(()),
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
                let scope = self.read(session, move |store| store.state(key)).await?;
                match wake {
                    Wake::Local if scope.ready_at_ms.is_none() => return Ok(()),
                    Wake::Version(target)
                        if scope.version >= target
                            || scope.version == 0
                                && scope.pending_count == 0
                                && scope.initial.flatten().is_none() =>
                    {
                        return Ok(())
                    }
                    _ => {}
                }
                self.run_cycle(session, key, work, !matches!(wake, Wake::Local))
                    .await?;
            }
            wake = Wake::Local;
        }
    }

    async fn network<T, F, Fut>(&self, session: Binding, request: F) -> Result<T, SdkError>
    where
        F: Fn(String) -> Fut,
        Fut: Future<Output = Result<T, SdkError>>,
    {
        let mut app = self.app.clone();
        let state = *app.borrow();
        state.check(session)?;
        state.network()?;
        let mut identities = self.auth.sessions();
        tokio::select! {
            biased;
            changed = app.wait_for(|current| current.revision != state.revision) => {
                let current = *changed.map_err(|_| SdkError::Closed)?;
                current.check(session)?;
                Err(SdkError::NetworkOffline)
            }
            _ = identities.wait_for(|identity| *identity != Some(session.session)) => Err(SdkError::Unauthorized),
            result = self.auth.authorized_for(Some(session.session), request) => result,
        }
    }

    async fn run_cycle(
        &self,
        session: Binding,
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
        session: Binding,
        key: BookmarkScope,
        force: bool,
    ) -> Result<SyncResult, SdkError> {
        let state = self.read(session, move |store| store.state(key)).await?;
        if state.initial == Some(None) {
            return Err(SdkError::NotReady);
        }
        self.app.borrow().check(session)?;
        self.app.borrow().network()?;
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
            self.app.borrow().check(session)?;
            self.app.borrow().network()?;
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
        session: Binding,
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
