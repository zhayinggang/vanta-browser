use crate::credentials::Vault;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    io,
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

#[derive(Default)]
struct Events(Mutex<Option<String>>);
impl SyncEventListener for Events {
    fn on_auth_state_changed(&self, state: AuthState) {
        *self.0.lock().unwrap() = match state {
            AuthState::Active { session } => Some(session.user_id),
            _ => None,
        };
    }
    fn on_bookmarks_applied(&self, _: String, _: BookmarkDelta) {}
    fn on_sync_status_changed(&self, _: SyncStatus) {}
}
struct Network;
impl NetworkStateProvider for Network {
    fn is_online(&self) -> bool {
        true
    }
}

pub struct Sdk {
    core: Arc<CoreClient>,
    events: Arc<Events>,
    device: DeviceInfo,
}
impl Sdk {
    pub async fn open(root: &Path, vault: Arc<Vault>) -> io::Result<Self> {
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
        let events = Arc::new(Events::default());
        let core = init(
            SdkConfig {
                api_origin: std::env::var("VANTA_API_ORIGIN")
                    .unwrap_or_else(|_| "https://localhost:8443".into()),
                database_path: root.join("sync.sqlite3").to_string_lossy().into_owned(),
                device_id: id.to_string(),
            },
            vault,
            events.clone(),
            Arc::new(Network),
        )
        .await
        .map_err(io::Error::other)?;
        Ok(Self {
            core,
            events,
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
    pub fn snapshot(&self) -> Value {
        json!({"account":*self.events.0.lock().unwrap(),"profiles":[],"sync":null})
    }
    pub async fn login(&self, input: Login) -> Result<(), SdkError> {
        let auth = self.core.clone().auth();
        let session = match input {
            Login::Password { account, password } => {
                auth.login_password(account, password, self.device.clone())
                    .await?
            }
            Login::Otp { target, code } => {
                auth.login_otp(target, code, self.device.clone()).await?
            }
        };
        self.events
            .on_auth_state_changed(AuthState::Active { session });
        Ok(())
    }
    pub async fn logout(&self, clear: bool) -> Result<(), SdkError> {
        self.core.clone().auth().logout(clear).await?;
        self.events.on_auth_state_changed(AuthState::SignedOut);
        Ok(())
    }
    pub async fn sync(&self) -> Result<(), SdkError> {
        if self.events.0.lock().unwrap().is_none() {
            return Err(SdkError::Unauthorized);
        }
        self.core
            .clone()
            .bookmarks()
            .trigger_sync_now(Uuid::nil().to_string())
            .await?;
        Ok(())
    }
    pub async fn close(&self) {
        let _ = self.core.clone().lifecycle().shutdown().await;
    }
}
