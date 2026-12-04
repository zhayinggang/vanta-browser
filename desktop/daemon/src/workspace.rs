use crate::{
    catalog::Catalog,
    credentials::Vault,
    ipc::Host,
    mcp::{Access, Grant, SharedProfile},
    platform,
    profiles::{Mode, Profiles},
    sdk::{api_origin, Sdk},
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    env, fs, io,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};
use tokio::sync::{RwLock, Semaphore};
use uuid::Uuid;

#[derive(Clone, Serialize, Deserialize)]
pub struct Sources {
    legacy: Option<String>,
    selected: Option<String>,
    user_selected: bool,
}

fn deployment() -> io::Result<Option<String>> {
    for key in ["VANTA_API_BASE_URL", "VANTA_API_ORIGIN"] {
        match env::var(key) {
            Ok(value) => return api_origin(&value).map(Some),
            Err(env::VarError::NotPresent) => (),
            Err(_) => return Err(io::ErrorKind::InvalidInput.into()),
        }
    }
    Ok(None)
}

impl Sources {
    pub fn load(root: &Path) -> io::Result<Self> {
        match fs::read(root.join("servers.json")) {
            Ok(bytes) => {
                let mut saved: Self = serde_json::from_slice(&bytes)?;
                if !saved.user_selected {
                    saved.selected = deployment()?.or(saved.legacy.clone());
                }
                Ok(saved)
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                // Keep the physical path (and Keychain service) of an existing installation.
                let legacy = deployment()?.or_else(|| {
                    root.join("sync.sqlite3")
                        .exists()
                        .then(|| "https://localhost:8443".to_owned())
                });
                Ok(Self {
                    selected: legacy.clone(),
                    legacy,
                    user_selected: false,
                })
            }
            Err(e) => Err(e),
        }
    }

    fn save(&self, root: &Path) -> io::Result<()> {
        platform::atomic_write(&root.join("servers.json"), &serde_json::to_vec(self)?)
    }

    fn storage_key(&self) -> String {
        if self.selected == self.legacy {
            return "legacy".into();
        }
        self.selected.as_deref().map_or_else(
            || "local".into(),
            |s| hex::encode(Sha256::digest(s.as_bytes())),
        )
    }

    pub fn data_root(&self, root: &Path) -> io::Result<PathBuf> {
        if self.selected == self.legacy {
            return Ok(root.to_owned());
        }
        let servers = root.join("servers");
        platform::private_dir(&servers)?;
        let path = servers.join(self.storage_key());
        platform::private_dir(&path)?;
        Ok(path)
    }
}

pub type Outcome = Result<Value, &'static str>;

pub struct Workspace {
    pub(crate) host: Host,
    sources: Sources,
    id: Uuid,
    grant: Option<Grant>,
    reachable: AtomicBool,
}

impl Workspace {
    async fn open(root: &Path, binary: &Path, mode: Mode, sources: Sources) -> io::Result<Self> {
        let data = sources.data_root(root)?;
        let vault = Arc::new(Vault::new(&data)?);
        let sdk = Sdk::open(&data, vault.clone(), sources.selected.as_deref()).await?;
        let setup = || -> io::Result<_> {
            let catalog = Catalog::new(sdk.api_origin(), sdk.api_ca()).map_err(io::Error::other)?;
            let profiles = Profiles::new(
                data.join("local-profiles"),
                binary.to_owned(),
                mode,
                env::current_exe()?,
            )?
            .with_bookmarks(sdk.bookmarks());
            Ok((catalog, Arc::new(profiles)))
        };
        let (catalog, profiles) = match setup() {
            Ok(result) => result,
            Err(e) => {
                sdk.close().await;
                return Err(e);
            }
        };
        Ok(Self {
            host: Host {
                sdk,
                vault,
                catalog,
                profiles,
            },
            sources,
            id: Uuid::new_v4(),
            grant: None,
            reachable: AtomicBool::new(true),
        })
    }

    pub(crate) fn grant(&self) -> Option<&Grant> {
        self.grant
            .as_ref()
            .filter(|g| g.auth_generation == self.host.sdk.auth_generation())
    }

    fn check(&self, expected: Option<&str>) -> Result<(), &'static str> {
        if expected.is_some_and(|v| Uuid::parse_str(v).ok() != Some(self.id)) {
            return Err("stale_workspace");
        }
        Ok(())
    }

    fn settings(&self) -> Value {
        json!({"ok":true,"state":self.host.sdk.snapshot(),"settings":{
            "authGeneration":self.host.sdk.auth_generation(), "origin":self.sources.selected, "storageKey":self.sources.storage_key(), "workspace":self.id,
            "access":self.grant().map(|g|g.access), "profileIds":self.grant().map(|g|g.ids()).unwrap_or_default()
        }})
    }

    async fn probe(&self, raw: &str) -> Result<String, &'static str> {
        let origin = api_origin(raw).map_err(|_| "invalid_argument")?;
        let catalog = Catalog::new(&origin, self.host.sdk.api_ca()).map_err(|_| "unavailable")?;
        if !catalog.check_server().await {
            return Err("connection_failed");
        }
        Ok(origin)
    }
}

#[derive(Deserialize)]
#[serde(
    tag = "method",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum SettingsRequest {
    GetDesktopSettings,
    ExportDiagnostics {},
    TestServer {
        origin: String,
    },
    SetServer {
        #[serde(deserialize_with = "Option::deserialize")]
        origin: Option<String>,
    },
    SetMcpAccess {
        #[serde(deserialize_with = "Option::deserialize")]
        access: Option<Access>,
        profiles: Vec<SharedProfile>,
        auth_generation: u64,
    },
}

pub struct Desktop {
    root: PathBuf,
    binary: PathBuf,
    mode: Mode,
    pub(crate) current: RwLock<Workspace>,
    pub(crate) mcp_slots: Semaphore,
}

impl Desktop {
    pub async fn open(root: PathBuf, binary: PathBuf, mode: Mode) -> io::Result<Self> {
        let sources = Sources::load(&root)?;
        sources.save(&root)?;
        let current = Workspace::open(&root, &binary, mode, sources).await?;
        Ok(Self {
            root,
            binary,
            mode,
            current: RwLock::new(current),
            mcp_slots: Semaphore::new(8),
        })
    }

    pub(crate) async fn workspace_id(&self) -> Uuid {
        self.current.read().await.id
    }

    pub async fn dispatch(&self, raw: Value, expected: Option<&str>) -> Outcome {
        let name = raw["method"].as_str().ok_or("invalid_argument")?;
        if matches!(
            name,
            "getDesktopSettings"
                | "exportDiagnostics"
                | "testServer"
                | "setServer"
                | "setMcpAccess"
        ) {
            let request: SettingsRequest =
                serde_json::from_value(raw).map_err(|_| "invalid_argument")?;
            return self.configure(request, expected).await;
        }
        if matches!(name, "login" | "logout") {
            let mut current = self.current.write().await;
            current.check(expected)?;
            if name == "login" && current.sources.selected.is_none() {
                return Err("server_required");
            }
            let result = current.host.dispatch(raw).await;
            if result.is_ok() {
                current.grant = None;
            }
            return result;
        }
        let current = self.current.read().await;
        current.check(expected)?;
        if name == "requestOtp" && current.sources.selected.is_none() {
            return Err("server_required");
        }
        current.host.dispatch(raw).await
    }

    async fn configure(&self, request: SettingsRequest, expected: Option<&str>) -> Outcome {
        if matches!(request, SettingsRequest::ExportDiagnostics { .. }) {
            let current = self.current.read().await;
            current.check(expected)?;
            let root = self.root.clone();
            let profiles = current.host.profiles.clone();
            let generation = current.host.sdk.auth_generation();
            let account = current.host.current_account();
            let export = tokio::task::spawn_blocking(move || {
                profiles.diagnostic_summary(account)?.export(&root)
            })
            .await
            .map_err(|_| "unavailable")?
            .map_err(|_| "unavailable")?;
            if current.host.sdk.auth_generation() != generation {
                let _ = fs::remove_file(self.root.join(&export.path_summary));
                return Err("unauthorized");
            }
            return Ok(json!({"ok": true, "diagnostics": export}));
        }
        if matches!(
            request,
            SettingsRequest::GetDesktopSettings | SettingsRequest::TestServer { .. }
        ) {
            let current = self.current.read().await;
            current.check(expected)?;
            if let SettingsRequest::TestServer { origin } = request {
                current.probe(&origin).await?;
            }
            return Ok(current.settings());
        }
        let mut current = self.current.write().await;
        current.check(Some(expected.ok_or("stale_workspace")?))?;
        match request {
            SettingsRequest::SetServer { origin } => {
                let next = match origin {
                    Some(s) => Some(current.probe(&s).await?),
                    None => None,
                };
                let mut sources = current.sources.clone();
                sources.selected = next;
                sources.user_selected = true;
                if sources.selected == current.sources.selected {
                    sources.save(&self.root).map_err(|_| "unavailable")?;
                    current.sources = sources;
                } else {
                    let next = Workspace::open(&self.root, &self.binary, self.mode, sources)
                        .await
                        .map_err(|_| "unavailable")?;
                    if next.sources.save(&self.root).is_err() {
                        next.host.sdk.close().await;
                        return Err("unavailable");
                    }
                    let old = std::mem::replace(&mut *current, next);
                    drop(old.host.profiles);
                    old.host.sdk.close().await;
                }
            }
            SettingsRequest::SetMcpAccess {
                access,
                profiles,
                auth_generation,
            } => {
                if auth_generation != current.host.sdk.auth_generation() {
                    return Err("unauthorized");
                }
                if let Some(access) = access {
                    let (grant, token) = Grant::issue(access, profiles, auth_generation)?;
                    let owner = current.host.current_account();
                    for id in grant.ids() {
                        current
                            .host
                            .profiles
                            .allow_profile(id, owner, current.host.sdk.is_cloud_profile(id))
                            .map_err(|_| "unauthorized")?;
                    }
                    if auth_generation != current.host.sdk.auth_generation() {
                        return Err("unauthorized");
                    }
                    let command = env::current_exe().map_err(|_| "unavailable")?;
                    current.grant = Some(grant);
                    let mut reply = current.settings();
                    reply["mcpConfig"] = json!({"mcpServers":{"vanta":{"command":command,"args":["mcp"],
                        "env":{"VANTA_IPC_DIR":self.root,"VANTA_MCP_TOKEN":token}}}});
                    return Ok(reply);
                }
                current.grant = None;
            }
            _ => unreachable!(),
        }
        Ok(current.settings())
    }

    pub async fn monitor_network(&self) {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(10));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            interval.tick().await;
            let current = self.current.read().await;
            if current.sources.selected.is_some() {
                let online = current.host.catalog.api_reachable().await;
                if current.reachable.swap(online, Ordering::Relaxed) != online {
                    current.host.sdk.network_changed(online);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vanta_core::{store::BookmarkStore, BookmarkPatchOp};

    #[test]
    fn diagnostic_requests_accept_only_the_method() {
        assert!(matches!(
            serde_json::from_value(json!({"method":"exportDiagnostics"})),
            Ok(SettingsRequest::ExportDiagnostics {})
        ));
        for field in ["path", "database", "output", "profileId"] {
            let mut request = json!({"method":"exportDiagnostics"});
            request[field] = Value::Null;
            assert!(serde_json::from_value::<SettingsRequest>(request).is_err());
        }
    }

    #[test]
    fn original_queue_reopens_only_under_its_original_server() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let origin = Some("https://original.example".to_owned());
        let original = Sources {
            legacy: origin.clone(),
            selected: origin,
            user_selected: true,
        };
        let scope = Uuid::new_v4();
        let account = Uuid::new_v4();
        let open = |sources: &Sources| {
            BookmarkStore::open(&sources.data_root(root).unwrap().join("sync.sqlite3")).unwrap()
        };
        let op = BookmarkPatchOp::Delete {
            node_uuid: Uuid::new_v4().to_string(),
        };
        open(&original).enqueue(account, scope, &[op]).unwrap();
        let mut other = original.clone();
        other.selected = Some("https://other.example".to_owned());
        other.save(root).unwrap();
        let loaded = Sources::load(root).unwrap();
        assert_eq!(loaded.selected, other.selected);
        assert!(open(&loaded).pending(account, scope).unwrap().is_empty());
        assert_eq!(open(&original).pending(account, scope).unwrap().len(), 1);
        other.selected = None;
        assert_ne!(
            other.data_root(root).unwrap(),
            original.data_root(root).unwrap()
        );
        assert_ne!(other.storage_key(), loaded.storage_key());
    }
}
