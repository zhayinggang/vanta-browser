#[path = "support/bookmarks.rs"]
mod bookmarks;
#[path = "support/https.rs"]
mod https;

use bookmarks::*;
use https::{Peer, Request, WAIT};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::{
    task::{self, JoinHandle},
    time::{sleep, timeout},
};
use uuid::Uuid;
use vanta_core::{
    store::{BookmarkScope, BookmarkStore},
    *,
};

const LOGIN: &str = "/api/v1/auth/login";
const LOGOUT: &str = "/api/v1/auth/logout";
const SYNC: &str = "/api/v1/bookmarks/sync";
const REBALANCE: &str = "/api/v1/bookmarks/rebalance";
const SCOPE: &str = "00000000-0000-0000-0000-000000000000";
const ACCOUNT: u128 = 98_001;

#[derive(Default)]
struct Host {
    vault: Mutex<HashMap<String, Vec<u8>>>,
    online: AtomicBool,
    applied: Mutex<Vec<(String, BookmarkDelta)>>,
}
impl SecureStorageProvider for Host {
    fn get_secret(&self, key: String) -> Result<Option<Vec<u8>>, SdkError> {
        Ok(self.vault.lock().unwrap().get(&key).cloned())
    }
    fn set_secret(&self, key: String, value: Vec<u8>) -> Result<(), SdkError> {
        self.vault.lock().unwrap().insert(key, value);
        Ok(())
    }
    fn delete_secret(&self, key: String) -> Result<(), SdkError> {
        self.vault.lock().unwrap().remove(&key);
        Ok(())
    }
}
impl NetworkStateProvider for Host {
    fn is_online(&self) -> bool {
        self.online.load(Ordering::Relaxed)
    }
}
impl SyncEventListener for Host {
    fn on_auth_state_changed(&self, _: AuthState) {}
    fn on_bookmarks_applied(&self, scope: String, delta: BookmarkDelta) {
        self.applied.lock().unwrap().push((scope, delta));
    }
    fn on_sync_status_changed(&self, _: SyncStatus) {}
}

struct Device {
    _dir: tempfile::TempDir,
    config: SdkConfig,
    host: Arc<Host>,
}
impl Device {
    fn new(peer: &Peer) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let config = SdkConfig {
            api_origin: peer.origin.clone(),
            database_path: dir.path().join("sync.db").to_string_lossy().into_owned(),
            device_id: Uuid::new_v4().to_string(),
        };
        Self {
            _dir: dir,
            config,
            host: Arc::new(Host::default()),
        }
    }

    async fn open(&self, peer: &Peer, online: bool) -> Arc<CoreClient> {
        self.host.online.store(online, Ordering::Relaxed);
        init_with_root_certificate(
            self.config.clone(),
            self.host.clone(),
            self.host.clone(),
            self.host.clone(),
            peer.certificate.clone(),
        )
        .await
        .unwrap()
    }

    async fn login(&self, peer: &mut Peer, client: &Arc<CoreClient>, account: u128, access: &str) {
        let auth = client.clone().auth();
        let device_id = self.config.device_id.clone();
        let login = task::spawn(async move {
            auth.login_password(
                "reader@example.test".into(),
                "fixture-password".into(),
                DeviceInfo {
                    device_id,
                    platform: Platform::Macos,
                },
            )
            .await
        });
        peer.expect(LOGIN).await.respond(200, json!({
            "user_id": id(account), "session_id": Uuid::new_v4(),
            "token_type":"Bearer", "access_token":access, "refresh_token":format!("refresh-{access}"),
            "expires_in":7200, "refresh_expires_in":2592000
        }));
        assert_eq!(join(login).await.unwrap().user_id, id(account).to_string());
    }

    fn store(&self) -> BookmarkStore {
        BookmarkStore::open(Path::new(&self.config.database_path)).unwrap()
    }

    fn version(&self) -> i64 {
        self.store().applied_version(key(ACCOUNT)).unwrap()
    }
}

fn key(account: u128) -> BookmarkScope {
    BookmarkScope {
        account: id(account),
        scope: Uuid::nil(),
    }
}

fn start(client: &Arc<CoreClient>) -> JoinHandle<Result<SyncResult, SdkError>> {
    let sync = client.clone().bookmarks();
    task::spawn(async move { sync.trigger_sync_now(SCOPE.into()).await })
}

async fn joined_tree(client: &Arc<CoreClient>) -> Vec<BookmarkNodeDto> {
    client
        .clone()
        .bookmarks()
        .get_bookmark_tree(SCOPE.into())
        .await
        .unwrap()
}

async fn status(client: &Arc<CoreClient>) -> SyncStatus {
    client
        .clone()
        .bookmarks()
        .get_sync_status(SCOPE.into())
        .await
        .unwrap()
}

async fn join<T>(task: JoinHandle<T>) -> T {
    timeout(WAIT, task)
        .await
        .expect("SDK job did not finish")
        .unwrap()
}

async fn wait_for_version(device: &Device, version: i64) {
    timeout(WAIT, async {
        let store = device.store();
        while store.applied_version(key(ACCOUNT)).unwrap() != version {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("expected version");
}

fn checked(request: Request, token: &str) -> Request {
    assert_eq!(
        request.authorization.as_deref(),
        Some(format!("Bearer {token}").as_str())
    );
    request
}

async fn get(peer: &mut Peer, token: &str, since: i64) -> Request {
    checked(
        peer.request(
            "GET",
            &format!("{SYNC}?scope_id={SCOPE}&since_version={since}"),
        )
        .await,
        token,
    )
}

async fn post(peer: &mut Peer, token: &str, version: i64) -> Request {
    let request = checked(peer.expect(SYNC).await, token);
    assert_eq!(request.body["base_version"], version);
    assert_eq!(request.body["scope_id"], SCOPE);
    assert_eq!(request.body.as_object().unwrap().len(), 4);
    request
}

fn reject(request: Request, status: u16, code: &str, latest: i64) {
    request.respond(
        status,
        json!({"code":code, "message":"test", "latest_version":latest}),
    );
}

fn ack(request: Request, version: i64, applied: u32, restored: u32) {
    let id = request.body["batch_id"].clone();
    request.respond(200, json!({"batch_id":id, "new_version":version, "applied_count":applied, "conflicts_resolved":restored}));
}

fn respond_pull(request: Request, delta: BookmarkDelta) {
    let nodes: Vec<_> = delta
        .nodes
        .into_iter()
        .map(|node| {
            let mut wire = serde_json::to_value(node).unwrap();
            let object = wire.as_object_mut().unwrap();
            object.remove("created_at_ms");
            object.remove("updated_at_ms");
            object.insert("created_at".into(), json!("2023-11-14T22:13:20.123456789Z"));
            object.insert("updated_at".into(), json!("2023-11-15T00:13:20.234+02:00"));
            wire
        })
        .collect();
    request.respond(200, json!({"scope_id":SCOPE, "mode":if delta.full {"full"} else {"delta"}, "sync_version":delta.version, "nodes":nodes}));
}

fn versioned(mut node: BookmarkNodeDto, version: i64) -> BookmarkNodeDto {
    node.version = version;
    node
}

fn delta(version: i64, nodes: Vec<BookmarkNodeDto>) -> BookmarkDelta {
    BookmarkDelta {
        version,
        full: false,
        nodes: nodes
            .into_iter()
            .map(|node| versioned(node, version))
            .collect(),
    }
}

fn revision(number: u128, parent: u128, title: &str, version: i64) -> BookmarkNodeDto {
    versioned(node(number, parent, 100, title, NodeType::Url), version)
}

fn temporary() -> Vec<BookmarkNodeDto> {
    vec![
        root(801, RootKind::BookmarkBar),
        root(802, RootKind::Other),
        node(10, 801, 100, "local folder", NodeType::Folder),
        node(11, 10, 100, "local child", NodeType::Url),
        node(12, 802, 200, "local other", NodeType::Url),
    ]
}

async fn initial_cloud(
    peer: &mut Peer,
    device: &Device,
    token: &str,
    cloud: BookmarkDelta,
) -> Arc<CoreClient> {
    let client = device.open(peer, true).await;
    device.login(peer, &client, ACCOUNT, token).await;
    let run = start(&client);
    let version = cloud.version;
    respond_pull(get(peer, token, 0).await, cloud);
    assert_eq!(join(run).await.unwrap().new_version, version);
    client
}

#[tokio::test]
async fn initial_choice_preserves_the_temporary_tree_until_an_explicit_replace() {
    let mut peer = Peer::new();
    let d = Device::new(&peer);
    let client = d.open(&peer, true).await;
    d.login(&mut peer, &client, ACCOUNT, "a").await;
    let sync = client.clone().bookmarks();
    assert!(sync
        .stage_initial_bookmarks(SCOPE.into(), temporary())
        .await
        .unwrap());
    assert!(sync
        .stage_initial_bookmarks(SCOPE.into(), Vec::new())
        .await
        .unwrap());
    assert!(matches!(
        status(&client).await.phase,
        SyncPhase::AwaitingInitialChoice
    ));
    sync.enqueue_local_ops(SCOPE.into(), vec![update(11, "edited while choosing")])
        .await
        .unwrap();
    assert!(matches!(
        sync.trigger_sync_now(SCOPE.into()).await,
        Err(SdkError::NotReady)
    ));
    assert!(joined_tree(&client)
        .await
        .iter()
        .any(|node| node.title == "edited while choosing"));
    assert_eq!(d.version(), 0);
    peer.idle();
    client.shutdown().await.unwrap();

    let client = d.open(&peer, false).await;
    let sync = client.clone().bookmarks();
    assert!(matches!(
        sync.resolve_initial_bookmarks(SCOPE.into(), InitialBookmarkChoice::ReplaceWithCloud)
            .await,
        Err(SdkError::NetworkOffline)
    ));
    assert!(joined_tree(&client)
        .await
        .iter()
        .any(|node| node.node_uuid == id(801).to_string()));
    client.shutdown().await.unwrap();
    let client = d.open(&peer, true).await;
    respond_pull(
        get(&mut peer, "a", 0).await,
        full(2, [revision(44, 1, "from cloud", 2)]),
    );
    wait_for_version(&d, 2).await;
    let tree = joined_tree(&client).await;
    assert_eq!(tree.len(), 3);
    assert!(tree.iter().any(|node| node.title == "from cloud"));
    assert!(tree
        .iter()
        .all(|node| node.node_uuid != id(801).to_string()));
    client.shutdown().await.unwrap();
    peer.idle();
}

#[tokio::test]
async fn initial_merge_maps_permanent_roots_and_preserves_children_of_a_uuid_collision() {
    let mut peer = Peer::new();
    let d = Device::new(&peer);
    let client = d.open(&peer, true).await;
    d.login(&mut peer, &client, ACCOUNT, "a").await;
    let sync = client.clone().bookmarks();
    assert!(sync
        .stage_initial_bookmarks(SCOPE.into(), temporary())
        .await
        .unwrap());
    let merge = task::spawn(async move {
        sync.resolve_initial_bookmarks(SCOPE.into(), InitialBookmarkChoice::Merge)
            .await
    });
    let cloud = versioned(node(10, 1, 100, "cloud folder", NodeType::Folder), 2);
    let full_request = get(&mut peer, "a", 0).await;
    assert!(joined_tree(&client)
        .await
        .iter()
        .any(|node| node.title == "local folder"));
    respond_pull(full_request, full(2, [cloud.clone()]));

    let push = post(&mut peer, "a", 2).await;
    let ops = push.body["ops"].as_array().unwrap();
    assert_eq!(ops.len(), 3);
    assert_eq!(ops[0]["node"]["title"], "local folder");
    let mapped = ops[0]["node"]["node_uuid"].as_str().unwrap().to_owned();
    assert_ne!(mapped, id(10).to_string());
    assert_eq!(ops[0]["node"]["parent_uuid"], id(1).to_string());
    let child = ops
        .iter()
        .find(|op| op["node"]["node_uuid"] == id(11).to_string())
        .unwrap();
    assert_eq!(child["node"]["parent_uuid"], mapped);
    let other = ops
        .iter()
        .find(|op| op["node"]["node_uuid"] == id(12).to_string())
        .unwrap();
    assert_eq!(other["node"]["parent_uuid"], id(2).to_string());
    let mut imported = node(10, 1, 100, "local folder", NodeType::Folder);
    imported.node_uuid = mapped.clone();
    let mut child = node(11, 10, 100, "local child", NodeType::Url);
    child.parent_uuid = Some(mapped);
    ack(push, 3, 3, 0);
    respond_pull(
        get(&mut peer, "a", 2).await,
        delta(
            3,
            vec![
                imported,
                child,
                node(12, 2, 200, "local other", NodeType::Url),
            ],
        ),
    );
    assert_eq!(join(merge).await.unwrap().new_version, 3);
    let tree = joined_tree(&client).await;
    assert_eq!(tree.len(), 6);
    assert!(tree.iter().any(|node| node.title == cloud.title));
    assert!(d
        .host
        .applied
        .lock()
        .unwrap()
        .iter()
        .any(|(_, delta)| delta.full && delta.version == 2));
    client.shutdown().await.unwrap();
    peer.idle();
}

#[tokio::test]
async fn two_devices_converge_after_offline_edits_lost_ack_and_conflicting_base() {
    let mut peer = Peer::new();
    let a = Device::new(&peer);
    let b = Device::new(&peer);
    let base = full(2, [revision(10, 1, "original", 2)]);
    let one = initial_cloud(&mut peer, &a, "a", base.clone()).await;
    let two = initial_cloud(&mut peer, &b, "b", base).await;
    one.notify_network_changed(false).unwrap();
    two.notify_network_changed(false).unwrap();
    let edit_a = one.clone().bookmarks();
    let edit_b = two.clone().bookmarks();
    let (a_ok, b_ok) = tokio::join!(
        edit_a.enqueue_local_ops(SCOPE.into(), vec![update(10, "from A")]),
        edit_b.enqueue_local_ops(SCOPE.into(), vec![move_to(10, 2, 200)])
    );
    a_ok.unwrap();
    b_ok.unwrap();
    assert!(matches!(
        status(&one).await.phase,
        SyncPhase::OfflinePending
    ));
    assert_eq!(status(&two).await.pending_count, 1);
    peer.idle();

    one.notify_network_changed(true).unwrap();
    let lost = post(&mut peer, "a", 2).await;
    assert_eq!(lost.body["ops"][0]["title"], "from A");
    let frozen_bytes = lost.bytes.clone();
    let frozen_id = lost.body["batch_id"].clone();
    drop(lost);
    timeout(WAIT, async {
        while !matches!(status(&one).await.phase, SyncPhase::OfflinePending) {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(a.version(), 2);

    two.notify_network_changed(true).unwrap();
    let stale = post(&mut peer, "b", 2).await;
    let stale_id = stale.body["batch_id"].clone();
    assert_eq!(stale.body["ops"][0]["op"], "move");
    reject(stale, 409, "version_conflict", 3);
    respond_pull(
        get(&mut peer, "b", 2).await,
        delta(3, vec![revision(10, 1, "from A", 3)]),
    );
    let moved = post(&mut peer, "b", 3).await;
    assert_ne!(moved.body["batch_id"], stale_id);
    assert_eq!(moved.body["ops"][0]["new_parent_uuid"], id(2).to_string());
    ack(moved, 4, 1, 0);
    let final_node = node(10, 2, 200, "from A", NodeType::Url);
    respond_pull(
        get(&mut peer, "b", 3).await,
        delta(4, vec![final_node.clone()]),
    );
    wait_for_version(&b, 4).await;

    one.shutdown().await.unwrap();
    let one = a.open(&peer, true).await;
    let replay = post(&mut peer, "a", 2).await;
    assert_eq!(replay.body["batch_id"], frozen_id);
    assert_eq!(replay.bytes, frozen_bytes);
    ack(replay, 3, 1, 0);
    respond_pull(get(&mut peer, "a", 2).await, delta(4, vec![final_node]));
    wait_for_version(&a, 4).await;
    assert_eq!(a.version(), b.version());
    assert_eq!(joined_tree(&one).await, joined_tree(&two).await);
    assert_eq!(status(&one).await.pending_count, 0);
    assert_eq!(status(&two).await.pending_count, 0);
    one.shutdown().await.unwrap();
    two.shutdown().await.unwrap();
    peer.idle();
}

#[tokio::test]
async fn exactly_three_version_conflicts_pause_background_retry_until_explicit_retry() {
    let mut peer = Peer::new();
    let d = Device::new(&peer);
    let client = initial_cloud(
        &mut peer,
        &d,
        "a",
        full(2, [revision(10, 1, "original", 2)]),
    )
    .await;
    client
        .clone()
        .bookmarks()
        .enqueue_local_ops(SCOPE.into(), vec![update(10, "chosen title")])
        .await
        .unwrap();
    let attempt = start(&client);
    let mut ids = HashSet::new();
    for version in 2..5 {
        let push = post(&mut peer, "a", version).await;
        assert!(ids.insert(push.body["batch_id"].as_str().unwrap().to_owned()));
        assert_eq!(push.body["ops"][0]["title"], "chosen title");
        reject(push, 409, "version_conflict", version + 1);
        respond_pull(
            get(&mut peer, "a", version).await,
            delta(
                version + 1,
                vec![revision(10, 1, "other writer", version + 1)],
            ),
        );
    }
    assert!(matches!(
        join(attempt).await,
        Err(SdkError::VersionConflict)
    ));
    assert_eq!(d.version(), 5);
    let last = status(&client).await;
    assert!(matches!(last.phase, SyncPhase::Failed));
    assert_eq!(last.error_code, Some(SdkError::VersionConflict as i32));
    assert_eq!(last.pending_count, 1);
    assert!(joined_tree(&client)
        .await
        .iter()
        .any(|node| node.title == "chosen title"));
    assert!(timeout(Duration::from_millis(600), peer.next())
        .await
        .is_err());

    let retry = start(&client);
    let post = post(&mut peer, "a", 5).await;
    assert!(ids.insert(post.body["batch_id"].as_str().unwrap().to_owned()));
    ack(post, 6, 1, 0);
    respond_pull(
        get(&mut peer, "a", 5).await,
        delta(6, vec![revision(10, 1, "chosen title", 6)]),
    );
    assert_eq!(join(retry).await.unwrap().new_version, 6);
    assert!(matches!(status(&client).await.phase, SyncPhase::Synced));
    client.shutdown().await.unwrap();
    peer.idle();
}

#[tokio::test]
async fn snapshot_required_rebases_valid_ops_and_surfaces_archived_nodes_for_manual_recovery() {
    let mut peer = Peer::new();
    let d = Device::new(&peer);
    let client = initial_cloud(&mut peer, &d, "a", full(3, [revision(10, 1, "old", 3)])).await;
    let sync = client.clone().bookmarks();
    let independent = node(90, 2, 300, "still valid", NodeType::Url);
    sync.enqueue_local_ops(
        SCOPE.into(),
        vec![
            update(10, "cannot revive"),
            BookmarkPatchOp::Create {
                node: independent.clone(),
            },
        ],
    )
    .await
    .unwrap();
    let run = start(&client);
    let stale = post(&mut peer, "a", 3).await;
    assert_eq!(stale.body["ops"].as_array().unwrap().len(), 2);
    reject(stale, 410, "snapshot_required", 8);
    respond_pull(get(&mut peer, "a", 0).await, full(8, []));
    let valid = post(&mut peer, "a", 8).await;
    assert_eq!(valid.body["ops"].as_array().unwrap().len(), 1);
    assert_eq!(
        valid.body["ops"][0]["node"]["node_uuid"],
        id(90).to_string()
    );
    ack(valid, 9, 1, 0);
    respond_pull(get(&mut peer, "a", 8).await, delta(9, vec![independent]));
    assert!(matches!(join(run).await, Err(SdkError::InvalidTree)));
    let issues = sync
        .get_pending_bookmark_issues(SCOPE.into())
        .await
        .unwrap();
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0].operation, update(10, "cannot revive"));
    assert_eq!(status(&client).await.pending_count, 1);
    let replacement = node(91, 1, 100, "restored manually", NodeType::Url);
    sync.resolve_pending_bookmark_issue(
        SCOPE.into(),
        issues[0].sequence,
        Some(BookmarkPatchOp::Create {
            node: replacement.clone(),
        }),
    )
    .await
    .unwrap();
    let run = start(&client);
    let post = post(&mut peer, "a", 9).await;
    assert_eq!(post.body["ops"][0]["node"]["node_uuid"], id(91).to_string());
    ack(post, 10, 1, 0);
    respond_pull(get(&mut peer, "a", 9).await, delta(10, vec![replacement]));
    assert_eq!(join(run).await.unwrap().new_version, 10);
    assert!(sync
        .get_pending_bookmark_issues(SCOPE.into())
        .await
        .unwrap()
        .is_empty());
    client.shutdown().await.unwrap();
    peer.idle();
}

#[tokio::test]
async fn move_revives_a_child_after_a_parent_delete_while_other_descendants_remain_deleted() {
    let mut peer = Peer::new();
    let d = Device::new(&peer);
    let folder = versioned(node(20, 1, 100, "folder", NodeType::Folder), 2);
    let child = revision(21, 20, "child", 2);
    let sibling = revision(22, 20, "sibling", 2);
    let client = initial_cloud(
        &mut peer,
        &d,
        "a",
        full(2, [folder.clone(), child.clone(), sibling.clone()]),
    )
    .await;
    let sync = client.clone().bookmarks();
    sync.enqueue_local_ops(SCOPE.into(), vec![move_to(21, 2, 500)])
        .await
        .unwrap();
    let run = start(&client);
    reject(post(&mut peer, "a", 2).await, 409, "version_conflict", 3);
    let tombstones = [folder, child, sibling]
        .into_iter()
        .map(|mut node| {
            node.is_deleted = true;
            node
        })
        .collect();
    respond_pull(get(&mut peer, "a", 2).await, delta(3, tombstones));
    let push = post(&mut peer, "a", 3).await;
    assert_eq!(push.body["ops"][0]["node_uuid"], id(21).to_string());
    assert_eq!(push.body["ops"][0]["new_parent_uuid"], id(2).to_string());
    let projected = joined_tree(&client).await;
    assert!(projected
        .iter()
        .any(|n| n.node_uuid == id(21).to_string() && n.parent_uuid == Some(id(2).to_string())));
    assert!(!projected
        .iter()
        .any(|n| n.node_uuid == id(20).to_string() || n.node_uuid == id(22).to_string()));
    ack(push, 4, 1, 1);
    respond_pull(
        get(&mut peer, "a", 3).await,
        delta(4, vec![node(21, 2, 500, "child", NodeType::Url)]),
    );
    let result = join(run).await.unwrap();
    assert_eq!(result.conflicts_resolved, 1);
    assert_eq!(result.new_version, 4);
    client.shutdown().await.unwrap();
    peer.idle();
}

#[tokio::test]
async fn equal_rank_neighbors_freeze_rebalance_then_recompute_original_move() {
    let mut peer = Peer::new();
    let d = Device::new(&peer);
    let before = [
        node(10, 1, 100, "left", NodeType::Url),
        node(11, 1, 100, "right", NodeType::Url),
        node(12, 2, 200, "dragged", NodeType::Url),
    ]
    .map(|node| versioned(node, 2));
    let client = initial_cloud(&mut peer, &d, "a", full(2, before)).await;
    let sync = client.clone().bookmarks();
    sync.enqueue_local_ops(
        SCOPE.into(),
        vec![BookmarkPatchOp::MoveBetween {
            node_uuid: id(12).to_string(),
            new_parent_uuid: id(1).to_string(),
            left_uuid: Some(id(10).to_string()),
            right_uuid: Some(id(11).to_string()),
        }],
    )
    .await
    .unwrap();
    let run = start(&client);
    let balance = checked(peer.expect(REBALANCE).await, "a");
    assert_eq!(balance.body["scope_id"], SCOPE);
    assert_eq!(balance.body["parent_uuid"], id(1).to_string());
    assert_eq!(balance.body["base_version"], 2);
    let rebalance_id = balance.body["batch_id"].clone();
    let rebalance_wire = balance.bytes.clone();
    drop(balance);
    assert!(matches!(join(run).await, Err(SdkError::Unavailable)));
    client.shutdown().await.unwrap();

    let client = d.open(&peer, true).await;
    let balance = checked(peer.expect(REBALANCE).await, "a");
    assert_eq!(balance.body["batch_id"], rebalance_id);
    assert_eq!(balance.bytes, rebalance_wire);
    ack(balance, 3, 2, 0);
    respond_pull(
        get(&mut peer, "a", 2).await,
        delta(
            3,
            vec![
                node(10, 1, 100, "left", NodeType::Url),
                node(11, 1, 300, "right", NodeType::Url),
            ],
        ),
    );
    let move_request = post(&mut peer, "a", 3).await;
    let expected = rank::between(Some(rank(100).as_bytes()), Some(rank(300).as_bytes())).unwrap();
    let expected = String::from_utf8(expected.to_vec()).unwrap();
    assert_eq!(move_request.body["ops"][0]["op"], "move");
    assert_eq!(move_request.body["ops"][0]["new_rank_key"], expected);
    assert_ne!(move_request.body["batch_id"], rebalance_id);
    ack(move_request, 4, 1, 0);
    let mut moved = node(12, 1, 200, "dragged", NodeType::Url);
    moved.rank_key = expected;
    respond_pull(get(&mut peer, "a", 3).await, delta(4, vec![moved]));
    wait_for_version(&d, 4).await;
    let titles: Vec<_> = joined_tree(&client)
        .await
        .into_iter()
        .filter(|node| node.parent_uuid == Some(id(1).to_string()))
        .map(|n| n.title)
        .collect();
    assert_eq!(titles, ["left", "dragged", "right"]);
    client.shutdown().await.unwrap();
    peer.idle();
}

#[tokio::test]
async fn persisted_ack_is_followed_by_a_pull_after_restart_and_never_advances_cursor_itself() {
    let mut peer = Peer::new();
    let d = Device::new(&peer);
    let client = initial_cloud(
        &mut peer,
        &d,
        "a",
        full(2, [revision(10, 1, "original", 2)]),
    )
    .await;
    let sync = client.clone().bookmarks();
    let created = node(11, 1, 100, "acked", NodeType::Url);
    sync.enqueue_local_ops(
        SCOPE.into(),
        vec![BookmarkPatchOp::Create {
            node: created.clone(),
        }],
    )
    .await
    .unwrap();
    let run = start(&client);
    ack(post(&mut peer, "a", 2).await, 3, 1, 0);
    let pull = get(&mut peer, "a", 2).await;
    assert_eq!(d.version(), 2);
    assert_eq!(status(&client).await.pending_count, 0);
    assert!(joined_tree(&client)
        .await
        .iter()
        .any(|node| node.title == "acked"));
    sync.enqueue_local_ops(SCOPE.into(), vec![update(11, "after ack")])
        .await
        .unwrap();
    assert_eq!(status(&client).await.pending_count, 1);
    assert!(sync
        .get_pending_bookmark_issues(SCOPE.into())
        .await
        .unwrap()
        .is_empty());
    reject(pull, 503, "unavailable", 3);
    assert!(matches!(join(run).await, Err(SdkError::Unavailable)));
    client.shutdown().await.unwrap();

    let client = d.open(&peer, true).await;
    respond_pull(get(&mut peer, "a", 2).await, delta(3, vec![created]));
    let dependent = post(&mut peer, "a", 3).await;
    assert_eq!(dependent.body["ops"][0]["node_uuid"], id(11).to_string());
    assert_eq!(dependent.body["ops"][0]["title"], "after ack");
    ack(dependent, 4, 1, 0);
    respond_pull(
        get(&mut peer, "a", 3).await,
        delta(4, vec![revision(11, 1, "after ack", 4)]),
    );
    wait_for_version(&d, 4).await;
    assert!(d.store().frozen(key(ACCOUNT)).unwrap().is_none());
    client.shutdown().await.unwrap();
    peer.idle();
}

#[tokio::test]
async fn account_switch_discards_in_flight_projection_and_clear_logout_cannot_be_undone() {
    let mut peer = Peer::new();
    let d = Device::new(&peer);
    let client = initial_cloud(
        &mut peer,
        &d,
        "a",
        full(2, [revision(10, 1, "private A", 2)]),
    )
    .await;
    let old = start(&client);
    let old_pull = get(&mut peer, "a", 2).await;
    let auth = client.clone().auth();
    let logout = task::spawn(async move { auth.logout(true).await });
    checked(peer.expect(LOGOUT).await, "a").respond(204, Value::Null);
    join(logout).await.unwrap();

    d.login(&mut peer, &client, ACCOUNT + 1, "b").await;
    let new = start(&client);
    respond_pull(
        get(&mut peer, "b", 0).await,
        full(3, [revision(10, 2, "private B", 3)]),
    );
    assert_eq!(join(new).await.unwrap().new_version, 3);
    respond_pull(old_pull, delta(3, vec![revision(10, 1, "late A", 3)]));
    assert!(matches!(join(old).await, Err(SdkError::Unauthorized)));
    assert!(d.store().tree(key(ACCOUNT)).unwrap().is_empty());
    let tree = joined_tree(&client).await;
    assert!(tree.iter().any(|node| node.title == "private B"));
    assert!(tree.iter().all(|node| node.title != "late A"));
    assert!(!d
        .host
        .applied
        .lock()
        .unwrap()
        .iter()
        .any(|(_, delta)| delta.nodes.iter().any(|node| node.title == "late A")));
    client.shutdown().await.unwrap();
    peer.idle();
}

#[tokio::test]
async fn first_snapshot_applies_5000_nodes_and_auto_debounces_the_next_local_edit() {
    let mut peer = Peer::new();
    let d = Device::new(&peer);
    let nodes =
        (100..5100).map(|i| versioned(node(i, 1, i as u64, "large fixture", NodeType::Url), 2));
    let client = initial_cloud(&mut peer, &d, "a", full(2, nodes)).await;
    let tree = joined_tree(&client).await;
    assert_eq!(tree.len(), 5002);
    let by_id: BTreeMap<_, _> = tree.iter().map(|n| (&n.node_uuid, n)).collect();
    let first = by_id[&id(100).to_string()];
    assert_eq!(first.created_at_ms, 1_700_000_000_123);
    assert_eq!(first.updated_at_ms, 1_700_000_000_234);
    client
        .clone()
        .bookmarks()
        .enqueue_local_ops(SCOPE.into(), vec![update(100, "debounced")])
        .await
        .unwrap();
    assert!(timeout(Duration::from_millis(300), peer.next())
        .await
        .is_err());
    let push = post(&mut peer, "a", 2).await;
    assert_eq!(push.body["ops"][0]["title"], "debounced");
    ack(push, 3, 1, 0);
    respond_pull(
        get(&mut peer, "a", 2).await,
        delta(3, vec![revision(100, 1, "debounced", 3)]),
    );
    wait_for_version(&d, 3).await;
    client.shutdown().await.unwrap();
    peer.idle();
}

#[tokio::test]
async fn pull_side_410_retains_concurrent_local_edits_even_if_the_caller_cancels() {
    let mut peer = Peer::new();
    let d = Device::new(&peer);
    let client = initial_cloud(
        &mut peer,
        &d,
        "a",
        full(2, [revision(10, 1, "original", 2)]),
    )
    .await;
    let run = start(&client);
    reject(get(&mut peer, "a", 2).await, 410, "snapshot_required", 4);
    let replacement = get(&mut peer, "a", 0).await;
    client
        .clone()
        .bookmarks()
        .enqueue_local_ops(SCOPE.into(), vec![update(10, "local while pulling")])
        .await
        .unwrap();
    respond_pull(replacement, full(4, [revision(10, 2, "moved remotely", 4)]));
    let push = post(&mut peer, "a", 4).await;
    assert_eq!(push.body["ops"][0]["title"], "local while pulling");
    assert_eq!(push.body["ops"][0]["op"], "update");
    run.abort();
    assert!(run.await.err().unwrap().is_cancelled());
    ack(push, 5, 1, 0);
    respond_pull(
        get(&mut peer, "a", 4).await,
        delta(5, vec![revision(10, 2, "local while pulling", 5)]),
    );
    wait_for_version(&d, 5).await;
    assert_eq!(status(&client).await.pending_count, 0);
    assert!(joined_tree(&client)
        .await
        .iter()
        .any(|node| node.title == "local while pulling"
            && node.parent_uuid == Some(id(2).to_string())));
    client.shutdown().await.unwrap();
    peer.idle();
}

#[tokio::test]
async fn definitive_invalid_tree_keeps_the_rejected_ops_for_explicit_resolution() {
    let mut peer = Peer::new();
    let d = Device::new(&peer);
    let client = initial_cloud(&mut peer, &d, "a", full(2, [revision(10, 1, "cloud", 2)])).await;
    let sync = client.clone().bookmarks();
    sync.enqueue_local_ops(SCOPE.into(), vec![update(10, "local")])
        .await
        .unwrap();
    let run = start(&client);
    reject(post(&mut peer, "a", 2).await, 409, "invalid_tree", 2);
    assert!(matches!(join(run).await, Err(SdkError::InvalidTree)));
    let pending = sync
        .get_pending_bookmark_issues(SCOPE.into())
        .await
        .unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].operation, update(10, "local"));
    assert!(d.store().frozen(key(ACCOUNT)).unwrap().is_none());
    assert_eq!(d.version(), 2);
    sync.resolve_pending_bookmark_issue(SCOPE.into(), pending[0].sequence, None)
        .await
        .unwrap();
    assert_eq!(status(&client).await.pending_count, 0);
    assert!(joined_tree(&client)
        .await
        .iter()
        .any(|node| node.title == "cloud"));
    client.shutdown().await.unwrap();
    peer.idle();
}

#[tokio::test]
async fn concurrent_offline_edits_publish_the_committed_projection_in_order() {
    let mut peer = Peer::new();
    let d = Device::new(&peer);
    let client = initial_cloud(&mut peer, &d, "a", full(2, [revision(10, 1, "cloud", 2)])).await;
    client.notify_network_changed(false).unwrap();
    let first = client.clone().bookmarks();
    let second = client.clone().bookmarks();
    let (one, two) = tokio::join!(
        first.enqueue_local_ops(SCOPE.into(), vec![update(10, "one")]),
        second.enqueue_local_ops(SCOPE.into(), vec![update(10, "two")]),
    );
    one.unwrap();
    two.unwrap();
    let tree = joined_tree(&client).await;
    let current = tree
        .iter()
        .find(|node| node.node_uuid == id(10).to_string())
        .unwrap();
    let raw = d.store().pending(id(ACCOUNT), Uuid::nil()).unwrap();
    assert_eq!(raw.len(), 2);
    assert_eq!(update(10, &current.title), raw[1].1);
    {
        let callbacks = d.host.applied.lock().unwrap();
        assert_eq!(callbacks.len(), 3);
        assert_eq!(callbacks[2].1.nodes[0], *current);
    }
    client.shutdown().await.unwrap();
    peer.idle();
}
