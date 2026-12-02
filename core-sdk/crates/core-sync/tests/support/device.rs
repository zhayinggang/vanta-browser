#![allow(dead_code)] // Used by the convergence, lifecycle, and cache fixtures.

use crate::{
    bookmarks::id,
    https::{Peer, WAIT},
};
use serde_json::json;
use std::{
    collections::HashMap,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};
use tokio::task;
use uuid::Uuid;
use vanta_core::{
    store::{BookmarkScope, BookmarkStore},
    *,
};

pub struct CallbackBarrier {
    pub entered: tokio::sync::oneshot::Sender<()>,
    pub release: std::sync::mpsc::Receiver<()>,
}

const LOGIN: &str = "/api/v1/auth/login";
pub const SCOPE: &str = "00000000-0000-0000-0000-000000000000";
pub const ACCOUNT: u128 = 98_001;

#[derive(Default)]
pub struct Host {
    vault: Mutex<HashMap<String, Vec<u8>>>,
    online: AtomicBool,
    pub auth_states: Mutex<Vec<AuthState>>,
    pub blocked_callback: Mutex<Option<CallbackBarrier>>,
    pub applied: Mutex<Vec<(String, BookmarkDelta)>>,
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
    fn on_auth_state_changed(&self, state: AuthState) {
        self.auth_states.lock().unwrap().push(state);
    }
    fn on_bookmarks_applied(&self, scope: String, delta: BookmarkDelta) {
        self.applied.lock().unwrap().push((scope, delta));
        let barrier = self.blocked_callback.lock().unwrap().take();
        if let Some(barrier) = barrier {
            let _ = barrier.entered.send(());
            let _ = barrier.release.recv_timeout(WAIT);
        }
    }
    fn on_sync_status_changed(&self, _: SyncStatus) {}
}

pub struct Device {
    _dir: tempfile::TempDir,
    pub config: SdkConfig,
    pub host: Arc<Host>,
}
impl Device {
    pub fn new(peer: &Peer) -> Self {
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

    pub async fn open(&self, peer: &Peer, online: bool) -> Arc<CoreClient> {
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

    pub async fn login(
        &self,
        peer: &mut Peer,
        client: &Arc<CoreClient>,
        account: u128,
        access: &str,
    ) -> AuthSession {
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
        let session = tokio::time::timeout(WAIT, login)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(session.user_id, id(account).to_string());
        session
    }

    pub fn store(&self) -> BookmarkStore {
        BookmarkStore::open(Path::new(&self.config.database_path)).unwrap()
    }

    pub fn version(&self) -> i64 {
        self.store().applied_version(key(ACCOUNT)).unwrap()
    }
}

pub fn key(account: u128) -> BookmarkScope {
    BookmarkScope {
        account: id(account),
        scope: Uuid::nil(),
    }
}
