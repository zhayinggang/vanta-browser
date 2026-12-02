#[path = "support/https.rs"]
mod https;

use https::{Peer, Request, WAIT};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::{
    sync::{Barrier, Notify},
    task::{self, JoinHandle as Task},
    time::{sleep, timeout},
};
use uuid::Uuid;
use vanta_core::{store::BookmarkStore, *};

const LOGIN: &str = "/api/v1/auth/login";
const REFRESH: &str = "/api/v1/auth/refresh";
const LOGOUT: &str = "/api/v1/auth/logout";
const A: &str = "30000000-0000-4000-8000-000000000001";
const B: &str = "30000000-0000-4000-8000-000000000002";
const SID_A: &str = "40000000-0000-4000-8000-000000000001";
const SID_B: &str = "40000000-0000-4000-8000-000000000002";

fn pair(user: &str, session: &str, access: &str, refresh: &str) -> Value {
    json!({
        "user_id": user, "session_id": session, "token_type": "Bearer",
        "access_token": access, "refresh_token": refresh,
        "expires_in": 7200, "refresh_expires_in": 2592000,
    })
}

impl Request {
    fn revoked(self) {
        self.respond(
            401,
            json!({"code": "refresh_token_revoked", "message": "Device session revoked"}),
        );
    }
}

impl Peer {
    async fn refresh(&mut self, token: &str) -> Request {
        let request = self.expect(REFRESH).await;
        assert_eq!(request.authorization, None);
        assert_eq!(request.body, json!({"refresh_token": token}));
        request
    }

    async fn logout(&mut self, token: &str) -> Request {
        let request = self.expect(LOGOUT).await;
        assert_eq!(
            request.authorization.as_deref(),
            Some(format!("Bearer {token}").as_str())
        );
        assert_eq!(request.body, Value::Null);
        request
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Event {
    Active(String, String),
    SignedOut,
    Revoked,
}

#[derive(Default)]
struct Host {
    secrets: Mutex<HashMap<String, Vec<u8>>>,
    events: Mutex<Vec<Event>>,
    online: AtomicBool,
    fail_delete: AtomicBool,
    fail_write_containing: Mutex<Option<String>>,
}

impl SecureStorageProvider for Host {
    fn get_secret(&self, key: String) -> Result<Option<Vec<u8>>, SdkError> {
        Ok(self.secrets.lock().unwrap().get(&key).cloned())
    }

    fn set_secret(&self, key: String, val: Vec<u8>) -> Result<(), SdkError> {
        if let Some(marker) = self.fail_write_containing.lock().unwrap().as_ref() {
            if val
                .windows(marker.len())
                .any(|bytes| bytes == marker.as_bytes())
            {
                return Err(SdkError::CryptoError);
            }
        }
        self.secrets.lock().unwrap().insert(key, val);
        Ok(())
    }

    fn delete_secret(&self, key: String) -> Result<(), SdkError> {
        if self.fail_delete.load(Ordering::Relaxed) {
            return Err(SdkError::CryptoError);
        }
        self.secrets.lock().unwrap().remove(&key);
        Ok(())
    }
}

impl SyncEventListener for Host {
    fn on_auth_state_changed(&self, state: AuthState) {
        let mut events = self.events.lock().unwrap();
        events.push(match state {
            AuthState::Active { session } => Event::Active(session.user_id, session.session_id),
            AuthState::SignedOut => Event::SignedOut,
            AuthState::Revoked => Event::Revoked,
        });
    }

    fn on_bookmarks_applied(&self, _: String, _: BookmarkDelta) {}

    fn on_sync_status_changed(&self, _: SyncStatus) {}
}

impl NetworkStateProvider for Host {
    fn is_online(&self) -> bool {
        self.online.load(Ordering::Relaxed)
    }
}

struct Fixture {
    peer: Peer,
    host: Arc<Host>,
    config: SdkConfig,
    directory: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let peer = Peer::new();
        let directory = tempfile::tempdir().unwrap();
        let config = SdkConfig {
            api_origin: peer.origin.clone(),
            database_path: directory
                .path()
                .join("sync.sqlite")
                .to_str()
                .unwrap()
                .to_owned(),
            device_id: Uuid::new_v4().to_string(),
        };
        Self {
            peer,
            host: Arc::new(Host::default()),
            config,
            directory,
        }
    }

    fn device(&self) -> DeviceInfo {
        DeviceInfo {
            device_id: self.config.device_id.clone(),
            platform: Platform::Macos,
        }
    }

    async fn open_config(
        &self,
        config: SdkConfig,
        online: bool,
    ) -> Result<Arc<CoreClient>, SdkError> {
        self.host.online.store(online, Ordering::Relaxed);
        init_with_root_certificate(
            config,
            self.host.clone(),
            self.host.clone(),
            self.host.clone(),
            self.peer.certificate.clone(),
        )
        .await
    }

    async fn open(&self, online: bool) -> Arc<CoreClient> {
        self.open_config(self.config.clone(), online).await.unwrap()
    }

    fn password(&self, client: &Arc<CoreClient>) -> Task<Result<AuthSession, SdkError>> {
        let auth = client.clone().auth();
        let device = self.device();
        task::spawn(async move {
            auth.login_password(
                "reader@example.test".into(),
                "password-test-only".into(),
                device,
            )
            .await
        })
    }

    async fn login(&mut self, client: &Arc<CoreClient>, tokens: Value) -> AuthSession {
        let login = self.password(client);
        self.peer.expect(LOGIN).await.respond(200, tokens);
        joined(login).await.unwrap()
    }

    fn namespace(&self) -> String {
        format!(
            "vanta.auth.v1/{}/{}",
            self.config.api_origin, self.config.device_id
        )
    }

    fn key(&self, user: &str, session: &str) -> String {
        format!("{}/{user}/{session}", self.namespace())
    }

    fn credential(&self, user: &str, session: &str) -> Option<Value> {
        self.host
            .secrets
            .lock()
            .unwrap()
            .get(&self.key(user, session))
            .map(|bytes| serde_json::from_slice(bytes).unwrap())
    }

    fn index(&self) -> Value {
        let secrets = self.host.secrets.lock().unwrap();
        serde_json::from_slice(&secrets[&format!("{}/index", self.namespace())]).unwrap()
    }

    fn modify_credentials(&self, user: &str, session: &str, edit: impl FnOnce(&mut Value)) {
        let mut secret = self.credential(user, session).unwrap();
        edit(&mut secret);
        self.host
            .set_secret(
                self.key(user, session),
                serde_json::to_vec(&secret).unwrap(),
            )
            .unwrap();
    }

    fn events(&self, expected: &[Event]) {
        assert_eq!(*self.host.events.lock().unwrap(), expected);
    }
}

fn active(user: &str, session: &str) -> Event {
    Event::Active(user.into(), session.into())
}

async fn joined<T>(task: Task<T>) -> T {
    timeout(WAIT, task)
        .await
        .expect("SDK task still running")
        .unwrap()
}

async fn eventually(mut predicate: impl FnMut() -> bool) {
    timeout(WAIT, async {
        while !predicate() {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("expected state transition");
}

fn token(client: &Arc<CoreClient>) -> Task<Result<String, SdkError>> {
    let auth = client.clone().auth();
    task::spawn(async move { auth.get_valid_access_token().await })
}

fn rejected_access(
    client: &Arc<CoreClient>,
    rejected: &'static str,
) -> Task<Result<String, SdkError>> {
    let client = client.clone();
    task::spawn(async move {
        client
            .with_access_token(|access| async move {
                if access == rejected {
                    Err(SdkError::Unauthorized)
                } else {
                    Ok(access)
                }
            })
            .await
    })
}

#[tokio::test]
async fn password_otp_and_online_logout_use_the_https_and_vault_contracts() {
    let mut f = Fixture::new();
    let client = f.open(true).await;
    let auth = client.clone().auth();
    assert_eq!(
        auth.get_valid_access_token().await,
        Err(SdkError::Unauthorized)
    );
    assert!(matches!(
        auth.login_otp("reader@example.test".into(), "12346".into(), f.device())
            .await,
        Err(SdkError::InvalidArgument)
    ));
    let mut wrong_device = f.device();
    wrong_device.device_id = Uuid::new_v4().to_string();
    assert!(matches!(
        auth.login_password(
            "reader@example.test".into(),
            "test-only".into(),
            wrong_device
        )
        .await,
        Err(SdkError::InvalidArgument)
    ));

    let login = f.password(&client);
    let request = f.peer.expect(LOGIN).await;
    assert_eq!(request.authorization, None);
    assert_eq!(
        request.body,
        json!({"method": "password", "account": "reader@example.test",
        "password": "password-test-only", "device": {"device_id": f.config.device_id, "platform": "macos"}})
    );
    request.respond(200, pair(A, SID_A, "access-a0", "refresh-a0"));
    let session = joined(login).await.unwrap();
    assert_eq!((&*session.user_id, &*session.session_id), (A, SID_A));
    assert!(session.expires_at_ms > 0);
    assert_eq!(auth.get_valid_access_token().await.unwrap(), "access-a0");
    assert_eq!(
        f.credential(A, SID_A).unwrap()["refresh_token"],
        "refresh-a0"
    );
    f.events(&[active(A, SID_A)]);

    let logout = task::spawn(async move { auth.logout(false).await });
    let request = f.peer.logout("access-a0").await;
    f.events(&[active(A, SID_A), Event::SignedOut]);
    assert_eq!(
        client.clone().auth().get_valid_access_token().await,
        Err(SdkError::Unauthorized)
    );
    request.respond(204, Value::Null);
    joined(logout).await.unwrap();
    assert!(f.credential(A, SID_A).is_none());

    let (auth, device) = (client.clone().auth(), f.device());
    let otp = task::spawn(async move {
        auth.login_otp("+8613800000000".into(), "015987".into(), device)
            .await
    });
    let request = f.peer.expect(LOGIN).await;
    assert_eq!(request.authorization, None);
    assert_eq!(
        request.body,
        json!({"method": "otp", "target": "+8613800000000", "code": "015987",
        "device": {"device_id": f.config.device_id, "platform": "macos"}})
    );
    request.respond(200, pair(B, SID_B, "access-b0", "refresh-b0"));
    assert_eq!(joined(otp).await.unwrap().user_id, B);
    for file in std::fs::read_dir(f.directory.path()).unwrap() {
        let bytes = std::fs::read(file.unwrap().path()).unwrap();
        for secret in ["password-test-only", "015987", "access-b0", "refresh-b0"] {
            assert!(!bytes
                .windows(secret.len())
                .any(|window| window == secret.as_bytes()));
        }
    }
    client.shutdown().await.unwrap();
    let reopened = f.open(true).await;
    assert_eq!(
        reopened
            .clone()
            .auth()
            .get_valid_access_token()
            .await
            .unwrap(),
        "access-b0"
    );
    reopened.shutdown().await.unwrap();
    f.peer.idle();
}

#[tokio::test]
async fn expired_access_renews_once_even_if_the_initiator_is_canceled() {
    let mut f = Fixture::new();
    let client = f.open(true).await;
    f.login(&client, pair(A, SID_A, "access-a0", "refresh-a0"))
        .await;
    client.shutdown().await.unwrap();
    f.modify_credentials(A, SID_A, |secret| secret["expires_at_ms"] = json!(0));
    let client = f.open(true).await;

    let initiator = token(&client);
    let refresh = f.peer.refresh("refresh-a0").await;
    assert_eq!(f.credential(A, SID_A).unwrap()["rotating"], true);
    initiator.abort();
    assert!(initiator.await.unwrap_err().is_cancelled());
    let followers: Vec<_> = (0..12).map(|_| token(&client)).collect();
    refresh.respond(200, pair(A, SID_A, "access-a1", "refresh-a1"));
    for follower in followers {
        assert_eq!(joined(follower).await.unwrap(), "access-a1");
    }
    assert_eq!(
        f.credential(A, SID_A).unwrap()["refresh_token"],
        "refresh-a1"
    );
    f.events(&[active(A, SID_A), active(A, SID_A), active(A, SID_A)]);
    client.shutdown().await.unwrap();
    f.peer.idle();
}

#[tokio::test]
async fn canceling_shutdown_still_drains_the_rotation_without_late_callbacks() {
    let mut f = Fixture::new();
    let client = f.open(true).await;
    f.login(&client, pair(A, SID_A, "access-a0", "refresh-a0"))
        .await;
    let access = rejected_access(&client, "access-a0");
    let refresh = f.peer.refresh("refresh-a0").await;

    let closing = client.clone();
    let shutdown = task::spawn(async move { closing.shutdown().await });
    assert_eq!(joined(access).await, Err(SdkError::Closed));
    shutdown.abort();
    assert!(shutdown.await.unwrap_err().is_cancelled());
    refresh.respond(200, pair(A, SID_A, "access-a1", "refresh-a1"));
    client.shutdown().await.unwrap();
    assert_eq!(
        f.credential(A, SID_A).unwrap()["refresh_token"],
        "refresh-a1"
    );
    f.events(&[active(A, SID_A)]);

    let client = f.open(true).await;
    assert_eq!(
        client
            .clone()
            .auth()
            .get_valid_access_token()
            .await
            .unwrap(),
        "access-a1"
    );
    client.shutdown().await.unwrap();
    f.peer.idle();
}

#[tokio::test]
async fn rate_limit_can_retry_but_losing_a_refresh_response_requires_sign_in() {
    let mut f = Fixture::new();
    let client = f.open(true).await;
    f.login(&client, pair(A, SID_A, "access-a0", "refresh-a0"))
        .await;

    let access = rejected_access(&client, "access-a0");
    f.peer
        .refresh("refresh-a0")
        .await
        .respond(429, json!({"code": "rate_limited"}));
    assert_eq!(joined(access).await, Err(SdkError::Unavailable));
    assert_eq!(f.credential(A, SID_A).unwrap()["rotating"], false);
    f.events(&[active(A, SID_A)]);

    let retry = token(&client);
    drop(f.peer.refresh("refresh-a0").await);
    assert_eq!(joined(retry).await, Err(SdkError::Unavailable));
    assert_eq!(
        client.clone().auth().get_valid_access_token().await,
        Err(SdkError::Unauthorized)
    );
    f.peer.logout("access-a0").await.respond(204, Value::Null);
    f.events(&[active(A, SID_A), Event::Revoked]);
    client.shutdown().await.unwrap();
    f.peer.idle();
}

#[tokio::test]
async fn concurrent_and_late_401s_reuse_the_same_rotation() {
    let mut f = Fixture::new();
    let client = f.open(true).await;
    f.login(&client, pair(A, SID_A, "access-a0", "refresh-a0"))
        .await;
    let together = Arc::new(Barrier::new(8));
    let release_late_401 = Arc::new(Notify::new());
    let mut calls = Vec::new();
    for index in 0..8 {
        let (client, together, late) = (client.clone(), together.clone(), release_late_401.clone());
        calls.push(task::spawn(async move {
            client
                .with_access_token(|access| {
                    let (together, late) = (together.clone(), late.clone());
                    async move {
                        if access == "access-a0" {
                            together.wait().await;
                            if index == 0 {
                                late.notified().await;
                            }
                            Err(SdkError::Unauthorized)
                        } else {
                            Ok(access)
                        }
                    }
                })
                .await
        }));
    }
    f.peer
        .refresh("refresh-a0")
        .await
        .respond(200, pair(A, SID_A, "access-a1", "refresh-a1"));
    let late = calls.remove(0);
    for call in calls {
        assert_eq!(joined(call).await.unwrap(), "access-a1");
    }
    release_late_401.notify_one();
    assert_eq!(joined(late).await.unwrap(), "access-a1");
    client.shutdown().await.unwrap();
    f.peer.idle();
}

#[tokio::test]
async fn replay_revocation_clears_the_active_slot_and_emits_one_revocation() {
    let mut f = Fixture::new();
    let client = f.open(true).await;
    f.login(&client, pair(A, SID_A, "access-a0", "refresh-a0"))
        .await;
    let request = rejected_access(&client, "access-a0");
    f.peer
        .refresh("refresh-a0")
        .await
        .respond(200, pair(A, SID_A, "access-a1", "refresh-a1"));
    assert_eq!(joined(request).await.unwrap(), "access-a1");

    let request = rejected_access(&client, "access-a1");
    // The service rejects the current refresh token after a replay revoked its chain.
    f.peer.refresh("refresh-a1").await.revoked();
    assert_eq!(joined(request).await, Err(SdkError::RefreshTokenRevoked));
    assert!(f.credential(A, SID_A).is_none());
    assert_eq!(f.index()["active"], Value::Null);
    assert_eq!(
        client.clone().auth().get_valid_access_token().await,
        Err(SdkError::Unauthorized)
    );
    f.events(&[active(A, SID_A), active(A, SID_A), Event::Revoked]);
    client.shutdown().await.unwrap();
    let client = f.open(true).await;
    assert_eq!(
        client.clone().auth().get_valid_access_token().await,
        Err(SdkError::Unauthorized)
    );
    client.shutdown().await.unwrap();
    f.peer.idle();
}

#[tokio::test]
async fn a_second_401_revokes_and_an_explicit_revocation_needs_no_refresh() {
    let mut f = Fixture::new();
    let client = f.open(true).await;
    f.login(&client, pair(A, SID_A, "access-a0", "refresh-a0"))
        .await;
    let core = client.clone();
    let request = task::spawn(async move {
        core.with_access_token(|_| async { Err::<(), _>(SdkError::Unauthorized) })
            .await
    });
    f.peer
        .refresh("refresh-a0")
        .await
        .respond(200, pair(A, SID_A, "access-a1", "refresh-a1"));
    assert_eq!(joined(request).await, Err(SdkError::Unauthorized));
    assert!(f.credential(A, SID_A).is_none());

    f.login(&client, pair(B, SID_B, "access-b0", "refresh-b0"))
        .await;
    assert_eq!(
        client
            .with_access_token(|_| async { Err::<(), _>(SdkError::RefreshTokenRevoked) })
            .await,
        Err(SdkError::RefreshTokenRevoked)
    );
    assert!(f.credential(B, SID_B).is_none());
    f.events(&[
        active(A, SID_A),
        active(A, SID_A),
        Event::Revoked,
        active(B, SID_B),
        Event::Revoked,
    ]);
    client.shutdown().await.unwrap();
    f.peer.idle();
}

#[tokio::test]
async fn offline_logout_clears_only_its_account_and_reconnect_revokes() {
    let mut f = Fixture::new();
    let client = f.open(true).await;
    f.login(&client, pair(A, SID_A, "access-a0", "refresh-a0"))
        .await;
    let path = std::path::Path::new(&f.config.database_path);
    let store = BookmarkStore::open(path).unwrap();
    let (a, b, scope) = (A.parse().unwrap(), B.parse().unwrap(), Uuid::nil());
    let op = BookmarkPatchOp::Delete {
        node_uuid: Uuid::new_v4().to_string(),
    };
    store.enqueue(a, scope, std::slice::from_ref(&op)).unwrap();
    store.enqueue(b, scope, &[op]).unwrap();

    client.notify_network_changed(false).unwrap();
    client.clone().auth().logout(true).await.unwrap();
    assert_eq!(
        client.clone().auth().get_valid_access_token().await,
        Err(SdkError::Unauthorized)
    );
    assert_eq!(f.index()["active"], Value::Null);
    assert_eq!(f.index()["pending"][0]["session_id"], SID_A);
    assert!(store.pending(a, scope).unwrap().is_empty());
    assert_eq!(store.pending(b, scope).unwrap().len(), 1);
    f.peer.idle();
    client.notify_network_changed(true).unwrap();
    f.peer.logout("access-a0").await.respond(204, Value::Null);
    eventually(|| f.index()["pending"].as_array().unwrap().is_empty()).await;
    // erase() persists the pending-cleared index before the blocking secret
    // delete completes, so wait for the erasure instead of racing it.
    eventually(|| f.credential(A, SID_A).is_none()).await;
    f.events(&[active(A, SID_A), Event::SignedOut]);
    client.shutdown().await.unwrap();
    f.peer.idle();
}

#[tokio::test]
async fn restart_recovers_expired_logout_independently_of_new_account_and_retries_after_failure() {
    let mut f = Fixture::new();
    let client = f.open(true).await;
    f.login(&client, pair(A, SID_A, "access-a0", "refresh-a0"))
        .await;
    client.shutdown().await.unwrap();
    f.modify_credentials(A, SID_A, |secret| secret["expires_at_ms"] = json!(0));
    let client = f.open(false).await;
    client.clone().auth().logout(false).await.unwrap();
    client.shutdown().await.unwrap();
    f.peer.idle();

    let client = f.open(true).await;
    let pending = f.peer.refresh("refresh-a0").await;
    assert_eq!(
        client.clone().auth().get_valid_access_token().await,
        Err(SdkError::Unauthorized)
    );
    f.login(&client, pair(B, SID_B, "access-b0", "refresh-b0"))
        .await;
    pending.respond(200, pair(A, SID_A, "access-a1", "refresh-a1"));
    f.peer
        .logout("access-a1")
        .await
        .respond(503, json!({"code":"unavailable"}));
    client.shutdown().await.unwrap();
    assert_eq!(
        f.credential(A, SID_A).unwrap()["refresh_token"],
        "refresh-a1"
    );

    let client = f.open(true).await;
    f.peer.logout("access-a1").await.revoked();
    eventually(|| f.index()["pending"].as_array().unwrap().is_empty()).await;
    assert!(f.credential(A, SID_A).is_none());
    assert_eq!(
        client
            .clone()
            .auth()
            .get_valid_access_token()
            .await
            .unwrap(),
        "access-b0"
    );
    f.events(&[
        active(A, SID_A),
        active(A, SID_A),
        Event::SignedOut,
        active(B, SID_B),
        active(B, SID_B),
    ]);
    client.shutdown().await.unwrap();
    f.peer.idle();
}

#[tokio::test]
async fn logout_during_refresh_cancels_waiters_and_preserves_new_pair_only_for_revocation() {
    let mut f = Fixture::new();
    let client = f.open(true).await;
    f.login(&client, pair(A, SID_A, "access-a0", "refresh-a0"))
        .await;
    let old = rejected_access(&client, "access-a0");
    let refresh = f.peer.refresh("refresh-a0").await;
    client.notify_network_changed(false).unwrap();
    client.clone().auth().logout(false).await.unwrap();
    assert_eq!(joined(old).await, Err(SdkError::Unauthorized));
    assert_eq!(
        client.clone().auth().get_valid_access_token().await,
        Err(SdkError::Unauthorized)
    );

    client.notify_network_changed(true).unwrap();
    f.login(&client, pair(B, SID_B, "access-b0", "refresh-b0"))
        .await;
    refresh.respond(200, pair(A, SID_A, "access-a1", "refresh-a1"));
    f.peer.logout("access-a1").await.respond(204, Value::Null);
    eventually(|| f.index()["pending"].as_array().unwrap().is_empty()).await;
    assert_eq!(
        client
            .clone()
            .auth()
            .get_valid_access_token()
            .await
            .unwrap(),
        "access-b0"
    );
    f.events(&[active(A, SID_A), Event::SignedOut, active(B, SID_B)]);
    client.shutdown().await.unwrap();
    f.peer.idle();
}

#[tokio::test]
async fn old_requests_cannot_deliver_data_retry_or_revoke_a_new_account() {
    let mut f = Fixture::new();
    let client = f.open(true).await;
    f.login(&client, pair(A, SID_A, "access-a0", "refresh-a0"))
        .await;
    let entered = Arc::new(Barrier::new(4));
    let release = Arc::new(Barrier::new(4));
    let mut tasks = Vec::new();
    for outcome in [
        Ok("old account data"),
        Err(SdkError::Unauthorized),
        Err(SdkError::RefreshTokenRevoked),
    ] {
        let (core, entered, release) = (client.clone(), entered.clone(), release.clone());
        tasks.push(task::spawn(async move {
            core.with_access_token(|access| {
                let (entered, release) = (entered.clone(), release.clone());
                async move {
                    assert_eq!(access, "access-a0");
                    entered.wait().await;
                    release.wait().await;
                    outcome
                }
            })
            .await
        }));
    }
    timeout(WAIT, entered.wait()).await.unwrap();
    f.login(&client, pair(B, SID_B, "access-b0", "refresh-b0"))
        .await;
    f.peer.logout("access-a0").await.respond(204, Value::Null);
    timeout(WAIT, release.wait()).await.unwrap();
    for old in tasks {
        assert_eq!(joined(old).await, Err(SdkError::Unauthorized));
    }
    assert_eq!(
        client
            .clone()
            .auth()
            .get_valid_access_token()
            .await
            .unwrap(),
        "access-b0"
    );
    f.events(&[active(A, SID_A), active(B, SID_B)]);
    client.shutdown().await.unwrap();
    f.peer.idle();
}

#[tokio::test]
async fn canceled_login_is_quarantined_even_after_a_new_login_commits() {
    let mut f = Fixture::new();
    let client = f.open(true).await;
    let canceled = f.password(&client);
    let old_login = f.peer.expect(LOGIN).await;
    canceled.abort();
    assert!(canceled.await.err().unwrap().is_cancelled());
    f.login(&client, pair(B, SID_B, "access-b0", "refresh-b0"))
        .await;
    old_login.respond(200, pair(A, SID_A, "access-a0", "refresh-a0"));
    f.peer.logout("access-a0").await.respond(204, Value::Null);
    assert_eq!(
        client
            .clone()
            .auth()
            .get_valid_access_token()
            .await
            .unwrap(),
        "access-b0"
    );
    f.events(&[active(B, SID_B)]);
    client.shutdown().await.unwrap();
    assert!(f.credential(A, SID_A).is_none());
    f.peer.idle();
}

#[tokio::test]
async fn rotation_rejects_a_response_for_a_different_session() {
    let mut f = Fixture::new();
    let client = f.open(true).await;
    f.login(&client, pair(A, SID_A, "access-a0", "refresh-a0"))
        .await;
    let request = rejected_access(&client, "access-a0");
    f.peer
        .refresh("refresh-a0")
        .await
        .respond(200, pair(A, SID_B, "bystander-access", "bystander-refresh"));
    assert_eq!(joined(request).await, Err(SdkError::Internal));
    assert!(f.credential(A, SID_B).is_none());
    f.peer.logout("access-a0").await.respond(204, Value::Null);
    assert_eq!(
        client.clone().auth().get_valid_access_token().await,
        Err(SdkError::Unauthorized)
    );
    f.events(&[active(A, SID_A), Event::Revoked]);
    client.shutdown().await.unwrap();
    f.peer.idle();
}

#[tokio::test]
async fn failed_rotation_persistence_cannot_restore_the_previous_token_on_restart() {
    let mut f = Fixture::new();
    let client = f.open(true).await;
    f.login(&client, pair(A, SID_A, "access-a0", "refresh-a0"))
        .await;
    let old = rejected_access(&client, "access-a0");
    let refresh = f.peer.refresh("refresh-a0").await;
    *f.host.fail_write_containing.lock().unwrap() = Some("refresh-a1".into());
    client.notify_network_changed(false).unwrap();
    assert!(matches!(
        joined(f.password(&client)).await,
        Err(SdkError::NetworkOffline)
    ));
    refresh.respond(200, pair(A, SID_A, "access-a1", "refresh-a1"));
    assert_eq!(joined(old).await, Err(SdkError::CryptoError));
    assert_eq!(f.credential(A, SID_A).unwrap()["rotating"], true);
    client.shutdown().await.unwrap();

    let client = f.open(false).await;
    assert_eq!(
        client.clone().auth().get_valid_access_token().await,
        Err(SdkError::Unauthorized)
    );
    f.events(&[active(A, SID_A), Event::Revoked]);
    client.notify_network_changed(true).unwrap();
    f.peer.logout("access-a0").await.respond(204, Value::Null);
    client.shutdown().await.unwrap();
    f.peer.idle();
}

#[tokio::test]
async fn interrupted_rotation_can_only_be_recovered_for_logout() {
    let mut f = Fixture::new();
    let client = f.open(true).await;
    f.login(&client, pair(A, SID_A, "access-a0", "refresh-a0"))
        .await;
    client.shutdown().await.unwrap();
    f.modify_credentials(A, SID_A, |secret| {
        secret["rotating"] = json!(true);
        secret["expires_at_ms"] = json!(0);
    });
    let client = f.open(true).await;
    assert_eq!(
        client.clone().auth().get_valid_access_token().await,
        Err(SdkError::Unauthorized)
    );
    f.peer.refresh("refresh-a0").await.revoked();
    eventually(|| f.credential(A, SID_A).is_none()).await;
    f.events(&[active(A, SID_A), Event::Revoked]);
    client.shutdown().await.unwrap();
    f.peer.idle();
}

#[tokio::test]
async fn failed_secure_delete_never_restores_a_revoked_session_and_retries_on_open() {
    let mut f = Fixture::new();
    let client = f.open(true).await;
    f.login(&client, pair(A, SID_A, "access-a0", "refresh-a0"))
        .await;
    f.host.fail_delete.store(true, Ordering::Relaxed);
    assert_eq!(
        client
            .with_access_token(|_| async { Err::<(), _>(SdkError::RefreshTokenRevoked) })
            .await,
        Err(SdkError::CryptoError)
    );
    assert!(f.credential(A, SID_A).is_some());
    assert_eq!(f.index()["active"], Value::Null);
    f.events(&[active(A, SID_A), Event::Revoked]);
    client.shutdown().await.unwrap();

    f.host.fail_delete.store(false, Ordering::Relaxed);
    let client = f.open(false).await;
    assert!(f.credential(A, SID_A).is_none());
    assert_eq!(
        client.clone().auth().get_valid_access_token().await,
        Err(SdkError::Unauthorized)
    );
    client.shutdown().await.unwrap();
    f.peer.idle();
}

#[tokio::test]
async fn certificates_redirects_and_device_credentials_stay_scoped() {
    let mut f = Fixture::new();
    f.host.online.store(true, Ordering::Relaxed);
    let untrusted = init(
        f.config.clone(),
        f.host.clone(),
        f.host.clone(),
        f.host.clone(),
    )
    .await
    .unwrap();
    assert!(matches!(
        joined(f.password(&untrusted)).await,
        Err(SdkError::NetworkOffline)
    ));
    untrusted.shutdown().await.unwrap();
    f.peer.idle();

    let trusted = f.open(true).await;
    let login = f.password(&trusted);
    let request = f.peer.expect(LOGIN).await;
    request.respond_raw(format!("HTTP/1.1 307 Test\r\nLocation: {}{LOGIN}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n", f.peer.origin));
    assert!(matches!(joined(login).await, Err(SdkError::Internal)));
    f.login(&trusted, pair(A, SID_A, "access-a0", "refresh-a0"))
        .await;
    trusted.shutdown().await.unwrap();

    let mut other_device = f.config.clone();
    other_device.device_id = Uuid::new_v4().to_string();
    let other_device = f.open_config(other_device, false).await.unwrap();
    assert_eq!(
        other_device.clone().auth().get_valid_access_token().await,
        Err(SdkError::Unauthorized)
    );
    other_device.shutdown().await.unwrap();
    let mut other_origin = f.config.clone();
    other_origin.api_origin = "https://other.example.test".into();
    let other_origin = f.open_config(other_origin, false).await.unwrap();
    assert_eq!(
        other_origin.clone().auth().get_valid_access_token().await,
        Err(SdkError::Unauthorized)
    );
    other_origin.shutdown().await.unwrap();
    f.peer.idle();
}
