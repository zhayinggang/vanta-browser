use crate::platform::atomic_write;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, VecDeque},
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Arc,
    thread,
};
use tokio::{
    runtime::Handle,
    sync::{broadcast, mpsc, watch, RwLock},
};
use uuid::Uuid;
use vanta_core::{
    rank, BookmarkNodeDto as Node, BookmarkPatchOp as Op, BookmarkSyncMode, BookmarkSyncModule,
    CoreClient, InitialBookmarkChoice, NodeType, ProfileModule, RootKind, SdkError, SyncPhase,
    SyncStatus,
};

pub const MAX_FRAME: usize = 16 * 1024 * 1024;
const MAX_PENDING: usize = 64;
const MAX_EDITS: usize = 256;
const DIGITS: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    pub user: String,
    pub session: String,
}

#[derive(Clone)]
pub enum Notice {
    Projection(String),
    Status(SyncStatus),
}

pub struct Events {
    pub identity: watch::Sender<Option<Identity>>,
    pub notices: broadcast::Sender<(Identity, Notice)>,
    // A browser frame must not start an SDK job under a replacement account.
    pub account_change: RwLock<()>,
}

impl Default for Events {
    fn default() -> Self {
        Self {
            identity: watch::channel(None).0,
            notices: broadcast::channel(128).0,
            account_change: RwLock::new(()),
        }
    }
}

impl Events {
    pub fn notify(&self, notice: Notice) {
        if let Some(identity) = self.identity.borrow().clone() {
            let _ = self.notices.send((identity, notice));
        }
    }
}

#[derive(Clone)]
pub struct BookmarkHost {
    core: Arc<CoreClient>,
    events: Arc<Events>,
    runtime: Handle,
}

impl BookmarkHost {
    pub fn new(core: Arc<CoreClient>, events: Arc<Events>) -> Self {
        Self {
            core,
            events,
            runtime: Handle::current(),
        }
    }

    async fn scope(&self, profile: Uuid) -> Result<String, SdkError> {
        let profiles = self.core.list_profiles().await?;
        Ok(if profiles.iter().any(|p| {
            Uuid::parse_str(&p.id) == Ok(profile)
                && p.bookmark_sync_mode == BookmarkSyncMode::ProfileIsolated
        }) {
            profile
        } else {
            Uuid::nil()
        }
        .to_string())
    }

    pub async fn resolve_initial(
        &self,
        profile: Uuid,
        choice: InitialBookmarkChoice,
    ) -> Result<(), SdkError> {
        let _account = self.events.account_change.read().await;
        let scope = self.scope(profile).await?;
        self.core
            .resolve_initial_bookmarks(scope, choice)
            .await
            .map(|_| ())
    }

    pub fn connect(
        &self,
        profile: Uuid,
        directory: PathBuf,
        mut input: impl Write + Send + 'static,
    ) -> mpsc::Sender<BrowserFrame> {
        let (event_tx, event_rx) = mpsc::channel(16);
        let (command_tx, mut command_rx) = mpsc::channel::<Value>(16);
        thread::spawn(move || {
            while let Some(command) = command_rx.blocking_recv() {
                let Ok(mut bytes) = serde_json::to_vec(&command) else {
                    break;
                };
                if bytes.len() >= MAX_FRAME {
                    break;
                }
                bytes.push(b'\n');
                if input.write_all(&bytes).and_then(|_| input.flush()).is_err() {
                    break;
                }
            }
        });
        self.runtime
            .spawn(self.clone().serve(profile, directory, event_rx, command_tx));
        event_tx
    }

    async fn serve(
        self,
        profile: Uuid,
        directory: PathBuf,
        mut messages: mpsc::Receiver<BrowserFrame>,
        commands: mpsc::Sender<Value>,
    ) {
        let mut changes = self.events.identity.subscribe();
        let mut notices = self.events.notices.subscribe();
        let mut connection = None;
        let mut rebind = true;
        // A failed binding lookup must not guess the shared space. Retry when
        // transport recovers, even if no browser edit arrived in the meantime.
        let mut retry = tokio::time::interval(std::time::Duration::from_secs(2));
        loop {
            if rebind {
                rebind = false;
                connection = None;
                let identity = changes.borrow_and_update().clone();
                if let Some(identity) = identity {
                    if let Ok(scope) = self.scope(profile).await {
                        if changes.borrow().as_ref() != Some(&identity) {
                            rebind = true;
                            continue;
                        }
                        let allow_import = match bind_owner(&directory, &identity.user, &scope) {
                            Ok(allow) => Some(allow),
                            Err(_) => None,
                        };
                        let binding = Uuid::new_v4().to_string();
                        if commands
                            .send(json!({"kind":"prepare", "binding":binding}))
                            .await
                            .is_err()
                        {
                            break;
                        }
                        let mut next = Session::new(&self, identity, scope, binding, &commands);
                        next.allow_import = allow_import;
                        if allow_import.is_none() {
                            let _ = next.phase("failed").await;
                        }
                        connection = Some(next);
                    }
                }
                if connection.is_none()
                    && commands
                        .send(json!({"kind":"prepare","binding":""}))
                        .await
                        .is_err()
                {
                    break;
                }
            }

            tokio::select! {
                biased;
                changed = changes.changed() => {
                    if changed.is_err() { break; }
                    rebind = true;
                }
                _ = commands.closed() => break,
                event = messages.recv() => {
                    let Some(event) = event else { break };
                    if let Some(session) = connection.as_mut() {
                        if event.binding == session.binding && session.active() {
                            if let Err(error) = session.handle(event.kind).await {
                                let _ = session.phase(error_phase(error)).await;
                            }
                        }
                    }
                }
                event = notices.recv() => {
                    if let Some(session) = connection.as_mut() {
                        if !session.active() || session.allow_import.is_none() {
                            continue;
                        }
                        match event {
                            Ok((identity, Notice::Projection(scope)))
                                if session.initialized && session.identity == identity && session.scope == scope => {
                                    let _ = session.refresh(false).await;
                                }
                            Ok((identity, Notice::Status(status)))
                                if session.initialized && session.identity == identity && session.scope == status.scope_id => {
                                    if matches!(status.phase, SyncPhase::Synced) && !session.pending.is_empty() {
                                        let _ = session.refresh(false).await;
                                    }
                                    let _ = session.phase(status_phase(&status.phase)).await;
                                }
                            Err(broadcast::error::RecvError::Lagged(_)) if session.initialized => {
                                let _ = session.refresh(true).await;
                            }
                            Err(broadcast::error::RecvError::Closed) => break,
                            _ => (),
                        }
                    }
                }
                _ = retry.tick(), if connection.is_none() => {
                    rebind = changes.borrow().is_some();
                }
            }
        }
    }
}

fn status_phase(phase: &SyncPhase) -> &'static str {
    match phase {
        SyncPhase::Synced => "synced",
        SyncPhase::Syncing => "syncing",
        SyncPhase::OfflinePending => "offline_pending",
        SyncPhase::Failed => "failed",
        SyncPhase::AwaitingInitialChoice => "choice",
    }
}

fn error_phase(error: SdkError) -> &'static str {
    match error {
        SdkError::NetworkOffline | SdkError::HttpTimeout | SdkError::Unavailable => {
            "offline_pending"
        }
        _ => "failed",
    }
}

#[derive(Serialize, Deserialize)]
struct Owner {
    user: String,
    scope: String,
    #[serde(default)]
    switched: bool,
}

fn bind_owner(directory: &Path, user: &str, scope: &str) -> io::Result<bool> {
    let path = directory.join("vanta-bookmark-owner");
    let switched = match fs::read(&path) {
        Ok(bytes) => {
            let old: Owner = serde_json::from_slice(&bytes)?;
            if old.user != user {
                return Err(crate::platform::denied());
            }
            if old.scope == scope {
                return Ok(!old.switched);
            }
            true
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => return Err(error),
    };
    atomic_write(
        &path,
        &serde_json::to_vec(&Owner {
            user: user.to_owned(),
            scope: scope.to_owned(),
            switched,
        })?,
    )?;
    Ok(!switched)
}

#[derive(Deserialize)]
pub struct BrowserFrame {
    pub binding: String,
    #[serde(flatten)]
    kind: BrowserEvent,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum BrowserEvent {
    Snapshot { nodes: Vec<NativeNode> },
    Edit { sequence: i32, ops: Vec<NativeOp> },
    Retry,
}

#[derive(Deserialize)]
struct NativeNode {
    uuid: String,
    parent: Option<String>,
    root: Option<RootKind>,
    title: String,
    url: Option<String>,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum NativeOp {
    Create {
        uuid: String,
        parent: String,
        title: String,
        url: Option<String>,
        left: Option<String>,
        right: Option<String>,
    },
    Update {
        uuid: String,
        title: String,
        url: Option<String>,
    },
    Move {
        uuid: String,
        parent: String,
        left: Option<String>,
        right: Option<String>,
    },
    Delete {
        uuid: String,
    },
    Reorder {
        parent: String,
        children: Vec<String>,
    },
}

fn native_node(
    id: String,
    parent: Option<String>,
    root: Option<RootKind>,
    title: String,
    url: Option<String>,
    rank_key: String,
) -> Node {
    Node {
        node_uuid: id,
        parent_uuid: parent,
        root_kind: root,
        node_type: if url.is_some() {
            NodeType::Url
        } else {
            NodeType::Folder
        },
        title,
        url,
        rank_key,
        is_deleted: false,
        version: 0,
        created_at_ms: 0,
        updated_at_ms: 0,
    }
}

fn initial_tree(nodes: Vec<NativeNode>) -> Result<(Vec<Node>, [String; 2]), SdkError> {
    let stride = (62u128.pow(rank::WIDTH as u32) - 1) / (nodes.len() as u128 + 1);
    let mut roots = [String::new(), String::new()];
    let mut tree = Vec::with_capacity(nodes.len());
    for (index, node) in nodes.into_iter().enumerate() {
        if let Some(root) = &node.root {
            let slot = usize::from(*root == RootKind::Other);
            if node.parent.is_some() || node.url.is_some() || !roots[slot].is_empty() {
                return Err(SdkError::InvalidTree);
            }
            roots[slot] = node.uuid.clone();
        }
        let mut n = stride * (index as u128 + 1);
        let mut key = [b'0'; rank::WIDTH];
        for ch in key.iter_mut().rev() {
            *ch = DIGITS[(n % 62) as usize];
            n /= 62;
        }
        tree.push(native_node(
            node.uuid,
            node.parent,
            node.root,
            node.title,
            node.url,
            String::from_utf8(key.to_vec()).expect("base62"),
        ));
    }
    if roots[0].is_empty() || roots[1].is_empty() || roots[0] == roots[1] {
        return Err(SdkError::InvalidTree);
    }
    Ok((tree, roots))
}

fn cloud_roots(nodes: &[Node]) -> Option<[String; 2]> {
    let find = |kind| {
        nodes
            .iter()
            .find(|n| !n.is_deleted && n.root_kind.as_ref() == Some(&kind))
            .map(|n| n.node_uuid.clone())
    };
    Some([find(RootKind::BookmarkBar)?, find(RootKind::Other)?])
}

fn materialize(
    edits: &[NativeOp],
    roots: &[(String, String); 2],
    tree: &[Node],
) -> Result<Vec<Op>, SdkError> {
    let parent_id = |id: &str| {
        roots
            .iter()
            .find(|(native, _)| native == id)
            .map_or_else(|| id.to_owned(), |(_, cloud)| cloud.clone())
    };
    let mut ranks: HashMap<&str, String> = tree
        .iter()
        .map(|node| (node.node_uuid.as_str(), node.rank_key.clone()))
        .collect();
    let mut collected = Vec::with_capacity(edits.len());
    for edit in edits {
        match edit {
            NativeOp::Create {
                uuid,
                parent,
                title,
                url,
                left,
                right,
            } => {
                let new_parent = parent_id(parent);
                let left_key = left.as_deref().and_then(|id| ranks.get(id));
                let right_key = right.as_deref().and_then(|id| ranks.get(id));
                let key = rank::between(
                    left_key.map(|key| key.as_bytes()),
                    right_key.map(|key| key.as_bytes()),
                );
                let reposition = key.is_err();
                let rank = key.or_else(|_| rank::between(None, None))?;
                let rank = String::from_utf8(rank.to_vec()).map_err(|_| SdkError::Internal)?;
                ranks.insert(uuid, rank.clone());
                collected.push(Op::Create {
                    node: native_node(
                        uuid.clone(),
                        Some(new_parent.clone()),
                        None,
                        title.clone(),
                        url.clone(),
                        rank,
                    ),
                });
                if reposition {
                    // The SDK freezes the create before resolving this anchored
                    // move and performs a server rebalance if there is no gap.
                    collected.push(Op::MoveBetween {
                        node_uuid: uuid.clone(),
                        new_parent_uuid: new_parent,
                        left_uuid: left.clone(),
                        right_uuid: right.clone(),
                    });
                }
            }
            NativeOp::Update { uuid, title, url } => collected.push(Op::Update {
                node_uuid: uuid.clone(),
                title: title.clone(),
                url: url.clone(),
            }),
            NativeOp::Move {
                uuid,
                parent,
                left,
                right,
            } => collected.push(Op::MoveBetween {
                node_uuid: uuid.clone(),
                new_parent_uuid: parent_id(parent),
                left_uuid: left.clone(),
                right_uuid: right.clone(),
            }),
            NativeOp::Delete { uuid } => collected.push(Op::Delete {
                node_uuid: uuid.clone(),
            }),
            NativeOp::Reorder { parent, children } => {
                let parent = parent_id(parent);
                for (index, uuid) in children.iter().enumerate() {
                    collected.push(Op::MoveBetween {
                        node_uuid: uuid.clone(),
                        new_parent_uuid: parent.clone(),
                        left_uuid: index.checked_sub(1).map(|i| children[i].clone()),
                        right_uuid: children.get(index + 1).cloned(),
                    });
                }
            }
        }
    }
    Ok(collected)
}

struct Session<'a> {
    host: &'a BookmarkHost,
    identity: Identity,
    scope: String,
    binding: String,
    commands: &'a mpsc::Sender<Value>,
    allow_import: Option<bool>,
    native_roots: Option<[String; 2]>,
    initialized: bool,
    sent_tree: HashMap<String, Node>,
    ack: i32,
    pending: VecDeque<(i32, Vec<NativeOp>)>,
}

impl<'a> Session<'a> {
    fn new(
        host: &'a BookmarkHost,
        identity: Identity,
        scope: String,
        binding: String,
        commands: &'a mpsc::Sender<Value>,
    ) -> Self {
        Self {
            host,
            identity,
            scope,
            binding,
            commands,
            allow_import: None,
            native_roots: None,
            initialized: false,
            sent_tree: HashMap::new(),
            ack: 0,
            pending: VecDeque::new(),
        }
    }

    fn active(&self) -> bool {
        self.host.events.identity.borrow().as_ref() == Some(&self.identity)
    }

    async fn send(&self, mut message: Value) -> Result<(), SdkError> {
        if !self.active() {
            return Err(SdkError::Unauthorized);
        }
        message["binding"] = json!(self.binding);
        self.commands
            .send(message)
            .await
            .map_err(|_| SdkError::Closed)
    }

    async fn phase(&self, phase: &'static str) -> Result<(), SdkError> {
        self.send(json!({"kind":"status","phase":phase})).await
    }

    async fn report(&self) -> Result<(), SdkError> {
        let status = self.host.core.get_sync_status(self.scope.clone()).await?;
        self.phase(status_phase(&status.phase)).await
    }

    async fn handle(&mut self, event: BrowserEvent) -> Result<(), SdkError> {
        let allow_import = self.allow_import.ok_or(SdkError::Forbidden)?;
        match event {
            BrowserEvent::Snapshot { nodes } => {
                if self.initialized {
                    return Err(SdkError::InvalidArgument);
                }
                let (tree, roots) = initial_tree(nodes)?;
                self.native_roots = Some(roots);
                self.initialized = true;
                if allow_import {
                    let _account = self.host.events.account_change.read().await;
                    if !self.active() {
                        return Err(SdkError::Unauthorized);
                    }
                    if self
                        .host
                        .core
                        .stage_initial_bookmarks(self.scope.clone(), tree)
                        .await?
                    {
                        return self.phase("choice").await;
                    }
                }
                self.refresh(true).await?;
                self.synchronize(false).await
            }
            BrowserEvent::Edit { sequence, ops } => {
                if !self.initialized
                    || sequence <= 0
                    || ops.is_empty()
                    || ops.len() > MAX_EDITS
                    || self.pending.len() >= MAX_PENDING
                    || sequence != self.pending.back().map_or(self.ack, |(id, _)| *id) + 1
                {
                    return Err(SdkError::InvalidArgument);
                }
                self.pending.push_back((sequence, ops));
                self.refresh(false).await
            }
            BrowserEvent::Retry => {
                if !self.initialized {
                    return Err(SdkError::NotReady);
                }
                self.synchronize(true).await
            }
        }
    }

    async fn synchronize(&mut self, full: bool) -> Result<(), SdkError> {
        let result = {
            let _account = self.host.events.account_change.read().await;
            if !self.active() {
                return Err(SdkError::Unauthorized);
            }
            self.phase("syncing").await?;
            self.host.core.trigger_sync_now(self.scope.clone()).await
        };
        self.refresh(full).await?;
        self.report().await?;
        result.map(|_| ())
    }

    async fn refresh(&mut self, full: bool) -> Result<(), SdkError> {
        let _account = self.host.events.account_change.read().await;
        if !self.active() {
            return Err(SdkError::Unauthorized);
        }
        let mut tree = self.host.core.get_bookmark_tree(self.scope.clone()).await?;
        let Some(cloud) = cloud_roots(&tree) else {
            return Ok(());
        };
        let native = self.native_roots.clone().ok_or(SdkError::NotReady)?;
        let aliases = [
            (native[0].clone(), cloud[0].clone()),
            (native[1].clone(), cloud[1].clone()),
        ];
        let status = self.host.core.get_sync_status(self.scope.clone()).await?;
        if matches!(status.phase, SyncPhase::AwaitingInitialChoice) {
            return self.phase("choice").await;
        }
        let last_ack = self.ack;
        while let Some((sequence, edits)) = self.pending.front() {
            if !self.active() {
                return Err(SdkError::Unauthorized);
            }
            let edits = materialize(edits, &aliases, &tree)?;
            self.host
                .core
                .enqueue_local_ops(self.scope.clone(), edits)
                .await?;
            self.ack = *sequence;
            self.pending.pop_front();
            tree = self.host.core.get_bookmark_tree(self.scope.clone()).await?;
        }

        let full = full || self.sent_tree.is_empty();
        let current: HashMap<_, _> = tree
            .into_iter()
            .filter(|n| !n.is_deleted)
            .map(|node| (node.node_uuid.clone(), node))
            .collect();
        let mut changed = current
            .values()
            .filter(|node| full || self.sent_tree.get(&node.node_uuid) != Some(*node))
            .cloned()
            .collect::<Vec<_>>();
        if !full {
            changed.extend(
                self.sent_tree
                    .values()
                    .filter(|node| !current.contains_key(&node.node_uuid))
                    .cloned()
                    .map(|mut node| {
                        node.is_deleted = true;
                        node
                    }),
            );
        }
        if full || !changed.is_empty() || self.ack != last_ack {
            self.send(json!({"kind":"apply","ack":self.ack,"full":full,"nodes":changed}))
                .await?;
            self.sent_tree = current;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_values_deserialize_without_a_scope_or_account() {
        let frame: BrowserFrame = serde_json::from_value(json!({
            "binding":"opaque","kind":"edit","sequence":1,
            "ops":[{"op":"create","uuid":"a","parent":"b","title":"test","url":"https://example.test"}]
        })).unwrap();
        assert!(matches!(frame.kind, BrowserEvent::Edit { sequence: 1, .. }));
    }

    #[test]
    fn owner_reattach_and_scope_switch_do_not_import_another_accounts_tree() {
        let profile = tempfile::tempdir().unwrap();
        assert!(bind_owner(profile.path(), "first", "scope-a").unwrap());
        assert!(bind_owner(profile.path(), "first", "scope-a").unwrap());
        assert!(!bind_owner(profile.path(), "first", "scope-b").unwrap());
        assert!(!bind_owner(profile.path(), "first", "scope-a").unwrap());
        assert!(bind_owner(profile.path(), "second", "scope-b").is_err());
    }

    #[test]
    fn creates_use_cloud_roots_and_keep_an_anchor_when_the_rank_is_exhausted() {
        let roots = [
            ("native".into(), "cloud".into()),
            ("other".into(), "cloud-other".into()),
        ];
        let tree = [native_node(
            "last".into(),
            Some("cloud".into()),
            None,
            String::new(),
            None,
            "zzzzzzzzzzzzzzzy".into(),
        )];
        let edits = [NativeOp::Create {
            uuid: "new".into(),
            parent: "native".into(),
            title: String::new(),
            url: None,
            left: Some("last".into()),
            right: None,
        }];
        let ops = materialize(&edits, &roots, &tree).unwrap();
        assert!(
            matches!(&ops[0], Op::Create {node} if node.parent_uuid.as_deref() == Some("cloud"))
        );
        assert!(matches!(&ops[1], Op::MoveBetween { left_uuid: Some(id), .. } if id == "last"));
    }
}
