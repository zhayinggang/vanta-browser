#[path = "support/bookmarks.rs"]
#[allow(dead_code)]
mod bookmarks;
#[path = "support/device.rs"]
mod device;
#[path = "support/https.rs"]
mod https;

use bookmarks::{full, id, node, update};
use device::{key, CallbackBarrier, Device, ACCOUNT, SCOPE};
use https::{Peer, Request, WAIT};
use serde_json::{json, Value};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    sync::oneshot,
    task,
    time::{sleep, timeout},
};
use tokio_tungstenite::tungstenite::{
    protocol::{frame::coding::CloseCode, CloseFrame},
    Message,
};
use uuid::Uuid;
use vanta_core::{store::BookmarkScope, *};

const WS: &str = "/api/v1/ws";
const SYNC: &str = "/api/v1/bookmarks/sync";

fn cloud_node(title: &str, version: i64) -> BookmarkNodeDto {
    let mut node = node(10, 1, 100, title, NodeType::Url);
    node.version = version;
    node
}

fn seed(device: &Device, account: u128, scope: Uuid) {
    device
        .store()
        .apply_pull(
            BookmarkScope {
                account: id(account),
                scope,
            },
            0,
            &full(1, [cloud_node("base", 1)]),
            1,
        )
        .unwrap();
}

fn delta(request: Request, scope: Uuid, version: i64, title: &str) {
    let mut node = serde_json::to_value(cloud_node(title, version)).unwrap();
    let fields = node.as_object_mut().unwrap();
    fields.remove("created_at_ms");
    fields.remove("updated_at_ms");
    fields.insert("created_at".into(), json!("2026-12-02T05:06:07Z"));
    fields.insert("updated_at".into(), json!("2026-12-02T05:06:07Z"));
    request.respond(
        200,
        json!({"scope_id": scope, "mode": "delta", "sync_version": version, "nodes": [node]}),
    );
}

async fn upgrade(peer: &mut Peer, bearer: &str) -> Request {
    let request = peer.request("GET", WS).await;
    assert_eq!(
        request.authorization.as_deref(),
        Some(format!("Bearer {bearer}").as_str())
    );
    request
}

async fn pull(peer: &mut Peer, scope: Uuid, since: i64, bearer: &str) -> Request {
    let request = peer
        .request(
            "GET",
            &format!("{SYNC}?scope_id={scope}&since_version={since}"),
        )
        .await;
    assert_eq!(
        request.authorization.as_deref(),
        Some(format!("Bearer {bearer}").as_str())
    );
    request
}

fn hint(scope: Uuid, version: i64) -> Message {
    Message::Text(
        json!({"event":"bookmark_changed", "scope_id":scope, "version":version})
            .to_string()
            .into(),
    )
}

async fn reached(device: &Device, scope: BookmarkScope, version: i64) {
    timeout(WAIT, async {
        let store = device.store();
        while store.applied_version(scope).unwrap() != version {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("expected durable version");
}

async fn quiet(peer: &mut Peer, time: Duration) {
    assert!(timeout(time, peer.next()).await.is_err());
}

async fn online(peer: &mut Peer, device: &Device) -> Arc<CoreClient> {
    let client = device.open(peer, true).await;
    device.login(peer, &client, ACCOUNT, "a").await;
    client
}

#[tokio::test]
async fn connects_before_catch_up_and_merges_hints_without_applying_hint_versions() {
    let mut peer = Peer::with_websocket();
    let device = Device::new(&peer);
    let scope = Uuid::nil();
    seed(&device, ACCOUNT, scope);
    let client = online(&mut peer, &device).await;
    let handshake = upgrade(&mut peer, "a").await;
    quiet(&mut peer, Duration::from_millis(70)).await;
    let mut socket = handshake.upgrade();
    delta(pull(&mut peer, scope, 1, "a").await, scope, 2, "catch-up");
    reached(&device, key(ACCOUNT), 2).await;

    for version in [5, 5, 4] {
        socket.send(hint(scope, version));
    }
    let pending = pull(&mut peer, scope, 2, "a").await;
    for version in [6, 6, 5] {
        socket.send(hint(scope, version));
    }
    socket.send(Message::Ping(vec![9, 3].into()));
    assert_eq!(socket.next().await, Message::Pong(vec![9, 3].into()));
    assert_eq!(device.version(), 2);
    delta(pending, scope, 6, "latest");
    reached(&device, key(ACCOUNT), 6).await;
    quiet(&mut peer, Duration::from_millis(130)).await;

    socket.send(hint(scope, 9));
    let pending = pull(&mut peer, scope, 6, "a").await;
    assert_eq!(device.version(), 6);
    delta(pending, scope, 7, "HTTP cursor");
    reached(&device, key(ACCOUNT), 7).await;
    client.shutdown().await.unwrap();
    assert!(
        matches!(socket.next().await, Message::Close(Some(frame)) if frame.code == CloseCode::Normal)
    );
}

#[tokio::test]
async fn background_closes_the_socket_and_foreground_reconnects_before_replaying_durable_work() {
    let mut peer = Peer::with_websocket();
    let device = Device::new(&peer);
    let scope = Uuid::nil();
    seed(&device, ACCOUNT, scope);
    let client = online(&mut peer, &device).await;
    let mut socket = upgrade(&mut peer, "a").await.upgrade();
    delta(
        pull(&mut peer, scope, 1, "a").await,
        scope,
        2,
        "before background",
    );
    reached(&device, key(ACCOUNT), 2).await;

    client.set_app_foreground(false).unwrap();
    assert!(
        matches!(socket.next().await, Message::Close(Some(frame)) if frame.code == CloseCode::Normal)
    );
    client
        .clone()
        .bookmarks()
        .enqueue_local_ops(SCOPE.into(), vec![update(10, "offline edit")])
        .await
        .unwrap();
    assert_eq!(device.store().pending(id(ACCOUNT), scope).unwrap().len(), 1);
    assert_eq!(device.version(), 2);
    quiet(&mut peer, Duration::from_millis(220)).await;

    client.set_app_foreground(true).unwrap();
    let handshake = upgrade(&mut peer, "a").await;
    quiet(&mut peer, Duration::from_millis(80)).await;
    let _socket = handshake.upgrade();
    let push = peer.expect(SYNC).await;
    assert_eq!(push.body["base_version"], 2);
    assert_eq!(push.body["ops"][0]["title"], "offline edit");
    let batch_id = push.body["batch_id"].clone();
    push.respond(
        200,
        json!({"batch_id":batch_id, "new_version":3, "applied_count":1, "conflicts_resolved":0}),
    );
    delta(
        pull(&mut peer, scope, 2, "a").await,
        scope,
        3,
        "offline edit",
    );
    reached(&device, key(ACCOUNT), 3).await;
    client.shutdown().await.unwrap();
}

#[tokio::test]
async fn environment_and_account_changes_invalidate_old_in_flight_work() {
    let mut peer = Peer::with_websocket();
    let device = Device::new(&peer);
    let shared = Uuid::nil();
    let isolated = id(92);
    seed(&device, ACCOUNT, shared);
    seed(&device, ACCOUNT, isolated);
    seed(&device, ACCOUNT + 1, isolated);
    let client = device.open(&peer, true).await;
    client.set_bookmark_scope(Some(SCOPE.into())).unwrap();
    device.login(&mut peer, &client, ACCOUNT, "a").await;
    let mut socket = upgrade(&mut peer, "a").await.upgrade();
    let old = pull(&mut peer, shared, 1, "a").await;

    client
        .set_bookmark_scope(Some(isolated.to_string()))
        .unwrap();
    assert!(socket.next().await.is_close());
    delta(old, shared, 2, "stale environment");
    let mut socket = upgrade(&mut peer, "a").await.upgrade();
    let isolated_pull = pull(&mut peer, isolated, 1, "a").await;
    let auth = client.clone().auth();
    let logout = task::spawn(async move { auth.logout(true).await });
    let request = peer.expect("/api/v1/auth/logout").await;
    assert_eq!(request.authorization.as_deref(), Some("Bearer a"));
    request.respond(204, Value::Null);
    timeout(WAIT, logout).await.unwrap().unwrap().unwrap();
    assert!(socket.next().await.is_close());
    delta(isolated_pull, isolated, 2, "stale account");

    device.login(&mut peer, &client, ACCOUNT + 1, "b").await;
    let socket = upgrade(&mut peer, "b").await.upgrade();
    delta(
        pull(&mut peer, isolated, 1, "b").await,
        isolated,
        2,
        "current account",
    );
    reached(
        &device,
        BookmarkScope {
            account: id(ACCOUNT + 1),
            scope: isolated,
        },
        2,
    )
    .await;
    socket.send(hint(shared, 10));
    quiet(&mut peer, Duration::from_millis(120)).await;
    assert_eq!(device.version(), 0);
    let tree = client
        .clone()
        .bookmarks()
        .get_bookmark_tree(isolated.to_string())
        .await
        .unwrap();
    assert!(tree.iter().any(|node| node.title == "current account"));
    assert!(matches!(
        client
            .clone()
            .bookmarks()
            .get_bookmark_tree(SCOPE.into())
            .await,
        Err(SdkError::InvalidArgument)
    ));
    assert!(device
        .host
        .applied
        .lock()
        .unwrap()
        .iter()
        .all(|(_, delta)| delta
            .nodes
            .iter()
            .all(|node| !node.title.starts_with("stale"))));
    client.shutdown().await.unwrap();
}

#[tokio::test]
async fn reconnect_backs_off_then_compensates_and_honors_only_its_revocation() {
    let mut peer = Peer::with_websocket();
    let device = Device::new(&peer);
    let scope = Uuid::nil();
    seed(&device, ACCOUNT, scope);
    let client = device.open(&peer, true).await;
    let session = device.login(&mut peer, &client, ACCOUNT, "a").await;
    let socket = upgrade(&mut peer, "a").await.upgrade();
    delta(
        pull(&mut peer, scope, 1, "a").await,
        scope,
        2,
        "before outage",
    );
    reached(&device, key(ACCOUNT), 2).await;
    let dropped = Instant::now();
    drop(socket);
    let blocked = upgrade(&mut peer, "a").await;
    assert!(dropped.elapsed() >= Duration::from_millis(990));
    let failed = Instant::now();
    blocked.respond(503, json!({"code":"unavailable"}));
    let resumed = upgrade(&mut peer, "a").await;
    assert!(failed.elapsed() >= Duration::from_millis(1990));
    let mut socket = resumed.upgrade();
    delta(
        pull(&mut peer, scope, 2, "a").await,
        scope,
        4,
        "missed during outage",
    );
    reached(&device, key(ACCOUNT), 4).await;

    socket.send(Message::Text(
        json!({"event":"session_revoked","session_id":id(95)})
            .to_string()
            .into(),
    ));
    socket.send(Message::Ping(vec![1].into()));
    assert_eq!(socket.next().await, Message::Pong(vec![1].into()));
    socket.send(Message::Text(
        json!({"event":"session_revoked","session_id":session.session_id})
            .to_string()
            .into(),
    ));
    timeout(WAIT, async {
        loop {
            if device
                .host
                .auth_states
                .lock()
                .unwrap()
                .iter()
                .any(|s| matches!(s, AuthState::Revoked))
            {
                break;
            }
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        client.clone().auth().get_valid_access_token().await,
        Err(SdkError::Unauthorized)
    );
    quiet(&mut peer, Duration::from_millis(120)).await;
    client.shutdown().await.unwrap();
}

#[tokio::test]
async fn expiry_renews_the_bearer_before_the_next_upgrade() {
    let mut peer = Peer::with_websocket();
    let device = Device::new(&peer);
    let client = device.open(&peer, true).await;
    let session = device.login(&mut peer, &client, ACCOUNT, "a").await;
    let socket = upgrade(&mut peer, "a").await.upgrade();
    socket.send(Message::Close(Some(CloseFrame {
        code: CloseCode::Policy,
        reason: "access token expired".into(),
    })));
    let refresh = peer.expect("/api/v1/auth/refresh").await;
    assert_eq!(refresh.body, json!({"refresh_token":"refresh-a"}));
    refresh.respond(200, json!({
        "user_id":id(ACCOUNT),"session_id":session.session_id,"token_type":"Bearer",
        "access_token":"renewed","refresh_token":"refresh-next","expires_in":7200,"refresh_expires_in":2592000
    }));
    let _socket = upgrade(&mut peer, "renewed").await.upgrade();
    client.shutdown().await.unwrap();
}

#[tokio::test]
async fn shutdown_waits_for_a_started_callback_and_cancels_the_subscription() {
    let mut peer = Peer::with_websocket();
    let device = Device::new(&peer);
    let scope = Uuid::nil();
    seed(&device, ACCOUNT, scope);
    let client = online(&mut peer, &device).await;
    let mut socket = upgrade(&mut peer, "a").await.upgrade();
    let (entered, entry) = oneshot::channel();
    let (release, blocked) = std::sync::mpsc::channel();
    *device.host.blocked_callback.lock().unwrap() = Some(CallbackBarrier {
        entered,
        release: blocked,
    });
    delta(
        pull(&mut peer, scope, 1, "a").await,
        scope,
        2,
        "running callback",
    );
    timeout(WAIT, entry).await.unwrap().unwrap();

    let closing = client.clone();
    let mut shutdown = task::spawn(async move { closing.shutdown().await });
    assert!(socket.next().await.is_close());
    assert!(timeout(Duration::from_millis(80), &mut shutdown)
        .await
        .is_err());
    release.send(()).unwrap();
    timeout(WAIT, shutdown).await.unwrap().unwrap().unwrap();
    assert!(matches!(
        client
            .clone()
            .bookmarks()
            .trigger_sync_now(SCOPE.into())
            .await,
        Err(SdkError::Closed)
    ));
    assert_eq!(device.host.applied.lock().unwrap().len(), 1);
    peer.idle();
}
