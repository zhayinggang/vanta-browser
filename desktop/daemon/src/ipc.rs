use crate::{
    catalog::{AssignmentInput, Catalog, GeneratePlatform, PreparedUpload, TemplateInput},
    credentials::Vault,
    extensions::ExtensionSource,
    platform,
    profiles::{ProfilePreferences, Profiles, Proxy, Runtime},
    sdk::{Login, Sdk},
    workspace::Desktop,
};
use hmac::{Hmac, Mac};
use serde::{de::DeserializeOwned, Deserialize};
use serde_json::{json, Value};
use sha2::Sha256;
#[cfg(unix)]
use std::fs;
use std::{io, path::PathBuf, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    sync::Semaphore,
    task::JoinSet,
    time::timeout,
};
use uuid::Uuid;
use vanta_core::{
    BookmarkSyncMode, InitialBookmarkChoice, ProfileRuntimeConfig, SdkError, SecureStorageProvider,
    UpsertProfileReq,
};

type Hmac256 = Hmac<Sha256>;
const MAX_REPLY: usize = 16 * 1024 * 1024;
fn mac(key: &[u8], message: &str) -> Hmac256 {
    let mut h = Hmac256::new_from_slice(key).expect("HMAC accepts any key size");
    h.update(message.as_bytes());
    h
}
fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid IPC frame")
}
pub(crate) async fn frame<S: AsyncRead + Unpin>(s: &mut BufReader<S>) -> io::Result<Value> {
    let mut bytes = Vec::new();
    timeout(
        Duration::from_secs(3),
        s.take(65537).read_until(b'\n', &mut bytes),
    )
    .await??;
    if bytes.len() > 65536 || bytes.last() != Some(&b'\n') {
        return Err(invalid());
    }
    Ok(serde_json::from_slice(&bytes)?)
}
async fn send<S: AsyncWrite + Unpin>(s: &mut S, v: &Value) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(v)?;
    if bytes.len() >= MAX_REPLY {
        bytes = serde_json::to_vec(&json!({"id":v["id"],"ok":false,"error":"unavailable"}))?;
    }
    bytes.push(b'\n');
    timeout(Duration::from_secs(2), s.write_all(&bytes)).await?
}

#[derive(Deserialize)]
#[serde(
    tag = "method",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum Request {
    State,
    PollAccount,
    Login {
        input: Login,
    },
    Logout {
        clear_local_data: bool,
    },
    RequestOtp {
        target: String,
    },
    SyncNow {
        profile_id: Option<Uuid>,
    },
    ListProfiles,
    GetProfile {
        profile_id: Uuid,
    },
    SaveProfile {
        input: ProfileInput,
    },
    DeleteProfile {
        profile_id: Uuid,
    },
    ListProfileTemplates,
    SaveProfileTemplate {
        input: TemplateInput,
    },
    GenerateProfile {
        platform: GeneratePlatform,
        template_id: Option<Uuid>,
    },
    GetBookmarkTree {
        profile_id: Option<Uuid>,
    },
    ResolveInitialBookmarks {
        profile_id: Option<Uuid>,
        choice: BookmarkChoice,
    },
    ListExtensionPackages,
    ListExtensions {
        profile_id: Option<Uuid>,
    },
    UploadExtension {
        path: PathBuf,
        expected_account: Option<Uuid>,
    },
    FavoriteExtension {
        crx_id: String,
    },
    SaveExtensionAssignment {
        input: AssignmentWrite,
    },
    DeleteExtensionAssignment {
        assignment_id: Uuid,
    },
    StartProfile {
        profile_id: Uuid,
    },
    StopProfile {
        profile_id: Uuid,
    },
    ProfileStatus {
        profile_id: Uuid,
    },
    SetProfileRuntime {
        profile_id: Uuid,
        input: RuntimeInput,
    },
    StageProfileExtension {
        profile_id: Uuid,
        source: Option<ExtensionSource>,
        assignment_id: Option<Uuid>,
    },
    ResolveBookmarkImport {
        profile_id: Uuid,
        choice: InitialBookmarkChoice,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ProfileInput {
    id: Option<Uuid>,
    name: String,
    bookmark_mode: BookmarkSyncMode,
    fingerprint: Value,
    proxy: Value,
}

// `id` selects an update. The assignment payload is separately decoded so
// explicit null and unknown-field handling stay the same for insert/update.
#[derive(Deserialize)]
struct AssignmentWrite {
    id: Option<Uuid>,
    #[serde(flatten)]
    fields: serde_json::Map<String, Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum BookmarkChoice {
    Merge,
    Overwrite,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RuntimeInput {
    fingerprint: Option<ProfilePreferences>,
    proxy: Option<Proxy>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredAccessToken {
    access_token: Option<String>,
}

fn read_runtime<T: Default + DeserializeOwned>(
    vault: &Vault,
    key: &str,
) -> Result<T, &'static str> {
    match vault
        .get_secret(key.to_owned())
        .map_err(|_| "unavailable")?
    {
        Some(bytes) => serde_json::from_slice(&bytes).map_err(|_| "invalid_argument"),
        None => Ok(T::default()),
    }
}
pub struct Host {
    pub sdk: Sdk,
    pub vault: Arc<Vault>,
    pub profiles: Arc<Profiles>,
    pub catalog: Catalog,
}

pub(crate) fn map_error(error: SdkError) -> &'static str {
    match error {
        SdkError::Unauthorized | SdkError::RefreshTokenRevoked | SdkError::Forbidden => {
            "unauthorized"
        }
        SdkError::InvalidArgument | SdkError::AlreadyExists | SdkError::NotFound => {
            "invalid_argument"
        }
        SdkError::InvalidTree | SdkError::VersionConflict | SdkError::SnapshotRequired => {
            "sync_failed"
        }
        _ => "unavailable",
    }
}

fn present(id: Uuid) -> Result<Uuid, &'static str> {
    if id.is_nil() {
        Err("invalid_argument")
    } else {
        Ok(id)
    }
}

fn local_error(error: io::Error) -> SdkError {
    match error.kind() {
        io::ErrorKind::PermissionDenied => SdkError::Forbidden,
        io::ErrorKind::InvalidInput | io::ErrorKind::InvalidData => SdkError::InvalidArgument,
        _ => SdkError::Unavailable,
    }
}

fn cloud_runtime(cloud: ProfileRuntimeConfig) -> Result<Runtime, SdkError> {
    let fingerprint: Value =
        serde_json::from_str(&cloud.fingerprint_json).map_err(|_| SdkError::InvalidArgument)?;
    let mut runtime = serde_json::Map::new();
    for name in [
        "schema_version",
        "languages",
        "timezone",
        "webrtc_policy",
        "user_agent",
        "font_families",
    ] {
        if let Some(value) = fingerprint.get(name) {
            // The API's optional UA string is unrelated to the versioned
            // custom browser identity accepted by the launch protocol.
            if name != "user_agent" || value.is_object() || value.is_null() {
                runtime.insert(name.to_owned(), value.clone());
            }
        }
    }
    let fingerprint = runtime
        .keys()
        .any(|key| key != "schema_version" && !runtime[key].is_null())
        .then(|| serde_json::from_value(Value::Object(runtime)))
        .transpose()
        .map_err(|_| SdkError::InvalidArgument)?;
    let proxy = serde_json::to_value(cloud.proxy)
        .and_then(serde_json::from_value)
        .map_err(|_| SdkError::InvalidArgument)?;
    Ok(Runtime {
        fingerprint,
        proxy,
        access_token: None,
    })
}

impl Host {
    pub(crate) fn current_account(&self) -> Option<Uuid> {
        self.sdk
            .current_account()
            .and_then(|id| Uuid::parse_str(&id).ok())
    }

    fn data(
        &self,
        account: Option<Uuid>,
        result: Result<impl serde::Serialize, SdkError>,
    ) -> Result<Value, &'static str> {
        let result = result.map_err(map_error)?;
        let state = self.sdk.snapshot();
        let owner = state["account"]
            .as_str()
            .and_then(|id| Uuid::parse_str(id).ok());
        if owner.is_none() || owner != account {
            return Err("unauthorized");
        }
        Ok(json!({"ok":true,"state":state,"data":result}))
    }

    pub(crate) async fn dispatch(&self, v: Value) -> Result<Value, &'static str> {
        let req: Request = serde_json::from_value(v).map_err(|_| "invalid_argument")?;
        let mut process = None;
        let catalog = &self.catalog;
        if matches!(req, Request::PollAccount) {
            let (state, sync_events) = self.sdk.snapshot_with_sync_events();
            return Ok(
                json!({"ok":true,"state":state,"openAccount":self.profiles.take_account_request(),"syncEvents":sync_events}),
            );
        }
        let request_account = self.current_account();
        let result = match req {
            Request::State | Request::PollAccount => Ok(()),
            Request::Login { input } => self.sdk.login(input).await,
            Request::Logout { clear_local_data } => {
                let result = self.sdk.logout(clear_local_data).await;
                self.profiles.stop_inactive_cloud(self.current_account());
                result
            }
            Request::SyncNow { profile_id } => self.sdk.sync_for_profile(profile_id).await,
            Request::ListProfiles => {
                let profiles = self.sdk.list_profiles().await.map(|rows| {
                    rows.into_iter().map(|row|
                    json!({"id":row.id,"name":row.name,"bookmarkMode":row.bookmark_sync_mode})
                ).collect::<Vec<_>>()
                });
                return self.data(request_account, profiles);
            }
            Request::GetProfile { profile_id } => {
                let id = present(profile_id)?;
                return self.data(
                    request_account,
                    self.sdk
                        .authorized(
                            move |token| async move { catalog.get_profile(&token, id).await },
                        )
                        .await,
                );
            }
            Request::SaveProfile { input } => {
                let id = input.id.map(present).transpose()?.map(|id| id.to_string());
                let proxy = serde_json::from_value::<Option<Proxy>>(input.proxy)
                    .map_err(|_| "invalid_argument")?;
                let proxy = serde_json::to_value(proxy)
                    .and_then(serde_json::from_value)
                    .map_err(|_| "invalid_argument")?;
                let fingerprint =
                    serde_json::to_string(&input.fingerprint).map_err(|_| "invalid_argument")?;
                let result = self.sdk.save_profile(UpsertProfileReq {
                    id, name: input.name, bookmark_sync_mode: input.bookmark_mode,
                    fingerprint_json: fingerprint, proxy,
                }).await.map(|row| json!({"id":row.id,"name":row.name,"bookmarkMode":row.bookmark_sync_mode}));
                return self.data(request_account, result);
            }
            Request::DeleteProfile { profile_id } => {
                let id = present(profile_id)?;
                let result = self
                    .sdk
                    .delete_profile(id, move |token| async move {
                        catalog.delete_profile(&token, id).await
                    })
                    .await;
                if result.is_ok() {
                    let profiles = self.profiles.clone();
                    tokio::task::spawn_blocking(move || profiles.stop(id))
                        .await
                        .map_err(|_| "unavailable")?;
                }
                result
            }
            Request::ListProfileTemplates => {
                return self.data(
                    request_account,
                    self.sdk
                        .authorized(
                            move |token| async move { catalog.list_templates(&token).await },
                        )
                        .await,
                );
            }
            Request::SaveProfileTemplate { input } => {
                return self.data(
                    request_account,
                    self.sdk
                        .authorized(move |token| {
                            let input = input.clone();
                            async move { catalog.save_template(&token, input).await }
                        })
                        .await,
                );
            }
            Request::GenerateProfile {
                platform,
                template_id,
            } => {
                return self.data(
                    request_account,
                    self.sdk
                        .authorized(move |token| async move {
                            catalog
                                .generate_profile(&token, platform, template_id)
                                .await
                        })
                        .await,
                );
            }
            Request::GetBookmarkTree { profile_id } => {
                let tree = self.sdk.bookmark_tree(profile_id).await.map(|rows| rows.into_iter()
                    .filter(|row| !row.is_deleted).map(|row| json!({
                        "id":row.node_uuid,"parentId":row.parent_uuid,"rootKind":row.root_kind,
                        "nodeType":row.node_type,"title":row.title,"url":row.url,"rankKey":row.rank_key,
                    })).collect::<Vec<_>>());
                return self.data(request_account, tree);
            }
            Request::ResolveInitialBookmarks { profile_id, choice } => {
                let choice = match choice {
                    BookmarkChoice::Merge => InitialBookmarkChoice::Merge,
                    BookmarkChoice::Overwrite => InitialBookmarkChoice::ReplaceWithCloud,
                };
                self.sdk
                    .resolve_initial_bookmarks(profile_id, choice)
                    .await
                    .map(|_| ())
            }
            Request::ListExtensionPackages => {
                return self.data(
                    request_account,
                    self.sdk
                        .authorized(move |token| async move { catalog.list_packages(&token).await })
                        .await,
                );
            }
            Request::ListExtensions { profile_id } => {
                return self.data(
                    request_account,
                    self.sdk
                        .authorized(move |token| async move {
                            catalog.list_extensions(&token, profile_id).await
                        })
                        .await,
                );
            }
            Request::UploadExtension {
                path,
                expected_account,
            } => {
                let current = self.current_account().ok_or("unauthorized")?;
                if expected_account.is_some_and(|expected| expected != current) {
                    return Err("unauthorized");
                }
                let prepared = Arc::new(
                    tokio::task::spawn_blocking(move || PreparedUpload::read(&path))
                        .await
                        .map_err(|_| "unavailable")?
                        .map_err(map_error)?,
                );
                return self.data(
                    request_account,
                    self.sdk
                        .authorized_for(Some(&current.to_string()), move |token| {
                            let prepared = prepared.clone();
                            async move { catalog.upload_package(&token, &prepared).await }
                        })
                        .await,
                );
            }
            Request::FavoriteExtension { crx_id } => {
                return self.data(
                    request_account,
                    self.sdk
                        .authorized(move |token| {
                            let crx_id = crx_id.clone();
                            async move { catalog.favorite_extension(&token, &crx_id).await }
                        })
                        .await,
                );
            }
            Request::SaveExtensionAssignment { input } => {
                let id = input.id.map(present).transpose()?;
                let input: AssignmentInput = serde_json::from_value(Value::Object(input.fields))
                    .map_err(|_| "invalid_argument")?;
                return self.data(
                    request_account,
                    self.sdk
                        .authorized(move |token| {
                            let input = input.clone();
                            async move { catalog.save_assignment(&token, id, input).await }
                        })
                        .await,
                );
            }
            Request::DeleteExtensionAssignment { assignment_id } => {
                let id = present(assignment_id)?;
                self.sdk
                    .authorized(
                        move |token| async move { catalog.delete_assignment(&token, id).await },
                    )
                    .await
            }
            Request::ResolveBookmarkImport { profile_id, choice } => {
                if profile_id.is_nil() {
                    return Err("invalid_argument");
                }
                self.sdk
                    .bookmarks()
                    .resolve_initial(profile_id, choice)
                    .await
            }
            Request::RequestOtp { target } => catalog.request_otp(&target).await,
            Request::StageProfileExtension {
                profile_id,
                source,
                assignment_id,
            } => {
                present(profile_id)?;
                let profiles = self.profiles.clone();
                match (source, assignment_id) {
                    (Some(source), None) => {
                        let account = self.current_account();
                        let staged = tokio::task::spawn_blocking(move || {
                            profiles.allow_profile(profile_id, account, false)?;
                            profiles.stage_extension(profile_id, &source)
                        })
                        .await
                        .map_err(|_| "unavailable")?
                        .map_err(|e| map_error(local_error(e)))?;
                        return Ok(
                            json!({"ok":true,"state":self.sdk.snapshot(),"extension":staged}),
                        );
                    }
                    (None, Some(id)) => {
                        let staged = self
                            .sdk
                            .with_extension_source(
                                profile_id,
                                present(id)?,
                                |source, owner| async move {
                                    let owner = Uuid::parse_str(&owner)
                                        .map_err(|_| SdkError::Unauthorized)?;
                                    tokio::task::spawn_blocking(move || {
                                        profiles.allow_profile(profile_id, Some(owner), true)?;
                                        profiles.stage_extension(profile_id, &source)
                                    })
                                    .await
                                    .map_err(|_| SdkError::Unavailable)?
                                    .map_err(local_error)
                                },
                            )
                            .await
                            .map(|staged| {
                                json!({"kind":staged.kind,"version":staged.version,
                            "extensionId":staged.extension_id,"sha256":staged.sha256})
                            });
                        return self.data(request_account, staged);
                    }
                    _ => return Err("invalid_argument"),
                }
            }
            Request::SetProfileRuntime { profile_id, input } => {
                if profile_id.is_nil() {
                    return Err("invalid_argument");
                }
                self.profiles
                    .allow_profile(
                        profile_id,
                        self.current_account(),
                        self.sdk.is_cloud_profile(profile_id),
                    )
                    .map_err(|e| map_error(local_error(e)))?;
                let vault = self.vault.clone();
                tokio::task::spawn_blocking(move || {
                    let key = format!("local-profile/{profile_id}");
                    let stored: StoredAccessToken = read_runtime(&vault, &key)?;
                    let runtime = Runtime {
                        fingerprint: input.fingerprint,
                        proxy: input.proxy,
                        access_token: stored.access_token,
                    };
                    runtime.validate().map_err(|_| "invalid_argument")?;
                    let bytes = serde_json::to_vec(&runtime).map_err(|_| "invalid_argument")?;
                    vault.set_secret(key, bytes).map_err(|_| "unavailable")
                })
                .await
                .map_err(|_| "unavailable")??;
                Ok(())
            }
            Request::StartProfile { profile_id } => {
                present(profile_id)?;
                let profiles = self.profiles.clone();
                let vault = self.vault.clone();
                let key = format!("local-profile/{profile_id}");
                let cloud_key = key.clone();
                let cloud = self
                    .sdk
                    .with_cloud_profile(profile_id, move |config, owner| async move {
                        let owner = Uuid::parse_str(&owner).map_err(|_| SdkError::Unauthorized)?;
                        tokio::task::spawn_blocking(move || {
                            profiles
                                .allow_profile(profile_id, Some(owner), true)
                                .map_err(local_error)?;
                            // An explicitly saved local runtime retains its established precedence.
                            let runtime = match vault.get_secret(cloud_key)? {
                                Some(bytes) => serde_json::from_slice(&bytes)
                                    .map_err(|_| SdkError::InvalidArgument)?,
                                None => cloud_runtime(config)?,
                            };
                            profiles.start(profile_id, runtime).map_err(local_error)
                        })
                        .await
                        .map_err(|_| SdkError::Unavailable)?
                    })
                    .await;
                let offline =
                    matches!(cloud, Err(SdkError::NetworkOffline | SdkError::HttpTimeout));
                let cloud = if offline {
                    None
                } else {
                    cloud.map_err(map_error)?
                };
                process = Some(match cloud {
                    Some(cloud) => cloud,
                    None => {
                        let profiles = self.profiles.clone();
                        let vault = self.vault.clone();
                        tokio::task::spawn_blocking(move || {
                            // A previously cloud-owned UUID must never be reopened as an
                            // unowned local profile after logout, account switch, or deletion.
                            profiles
                                .allow_profile(profile_id, None, false)
                                .map_err(|e| map_error(local_error(e)))?;
                            let stored = vault.get_secret(key).map_err(map_error)?;
                            if offline
                                && stored.is_none()
                                && !profiles.has_local_directory(profile_id)
                            {
                                return Err("unavailable");
                            }
                            let runtime = stored
                                .map(|bytes| serde_json::from_slice(&bytes))
                                .transpose()
                                .map_err(|_| "invalid_argument")?
                                .unwrap_or_default();
                            profiles
                                .start(profile_id, runtime)
                                .map_err(|e| map_error(local_error(e)))
                        })
                        .await
                        .map_err(|_| "unavailable")??
                    }
                });
                Ok(())
            }
            Request::StopProfile { profile_id } | Request::ProfileStatus { profile_id } => {
                present(profile_id)?;
                let profiles = self.profiles.clone();
                let account = self.current_account();
                process = Some(
                    tokio::task::spawn_blocking(move || -> Result<_, &'static str> {
                        profiles
                            .allow_profile(profile_id, account, false)
                            .map_err(|e| map_error(local_error(e)))?;
                        if matches!(req, Request::StopProfile { .. }) {
                            Ok(profiles.stop(profile_id))
                        } else {
                            Ok(profiles.status(profile_id))
                        }
                    })
                    .await
                    .map_err(|_| "unavailable")??,
                );
                Ok(())
            }
        };
        result.map_err(map_error)?;
        let mut reply = json!({"ok":true,"state":self.sdk.snapshot()});
        if let Some(p) = process {
            reply["process"] = json!(p);
        }
        Ok(reply)
    }
}

async fn connection<S: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
    stream: S,
    key: [u8; 32],
    desktop: Arc<Desktop>,
    stop: tokio::sync::watch::Receiver<()>,
) -> io::Result<()> {
    let mut s = BufReader::new(stream);
    let hello = frame(&mut s).await?;
    if hello["mcp"] == 1 {
        return crate::mcp::serve(s, desktop, hello["token"].as_str().unwrap_or(""), stop).await;
    }
    let nonce = hello["nonce"].as_str().ok_or_else(invalid)?;
    if hello["hello"] != 1 || nonce.len() != 64 || !nonce.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid());
    }
    let opened_workspace = desktop.workspace_id().await.to_string();
    let challenge = Uuid::new_v4().simple().to_string();
    let proof = hex::encode(
        mac(&key, &format!("vanta-daemon-v1:{nonce}"))
            .finalize()
            .into_bytes(),
    );
    send(s.get_mut(), &json!({"proof":proof,"challenge":challenge})).await?;
    let mut envelope = frame(&mut s).await?;
    if envelope["id"] != nonce {
        return Err(platform::denied());
    }
    if let Some(encoded) = envelope["clientProof"].as_str() {
        let proof = hex::decode(encoded).map_err(|_| invalid())?;
        mac(&key, &format!("vanta-client-v1:{nonce}:{challenge}"))
            .verify_slice(&proof)
            .map_err(|_| platform::denied())?;
    } else if hello["mutual"] == 1
        || !matches!(
            envelope["request"]["method"].as_str(),
            Some("state" | "syncNow" | "login" | "requestOtp" | "logout")
        )
        || (envelope["request"]["method"] == "syncNow"
            && !envelope["request"]["profileId"].is_null())
    {
        return Err(platform::denied());
    }
    let request = envelope["request"].take();
    let management_change = matches!(
        request["method"].as_str(),
        Some("setServer" | "setMcpAccess")
    );
    let expected = match envelope.get("workspace") {
        Some(value) => Some(value.as_str().ok_or_else(invalid)?),
        None if management_change => None,
        None => Some(opened_workspace.as_str()),
    };
    let mut reply = desktop
        .dispatch(request, expected)
        .await
        .unwrap_or_else(|code| json!({"ok":false,"error":code}));
    reply["id"] = json!(nonce);
    send(s.get_mut(), &reply).await
}

pub async fn serve(
    root: PathBuf,
    key: [u8; 32],
    desktop: Arc<Desktop>,
    shutdown: impl std::future::Future<Output = ()>,
) -> io::Result<()> {
    #[cfg(unix)]
    let listener = {
        use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
        let path = root.join("daemon.sock");
        if let Ok(m) = path.symlink_metadata() {
            if !m.file_type().is_socket() || m.uid() != unsafe { libc::geteuid() } {
                return Err(platform::denied());
            }
            fs::remove_file(&path)?;
        }
        let l = tokio::net::UnixListener::bind(&path)?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
        l
    };
    #[cfg(windows)]
    let name = {
        use sha2::Digest;
        let digest = hex::encode(Sha256::digest(root.to_string_lossy().as_bytes()));
        format!(r"\\.\pipe\vanta-{}", &digest[..24])
    };
    #[cfg(windows)]
    let mut listener = platform::win::pipe(&name, true)?;
    let slots = Arc::new(Semaphore::new(32));
    let mut tasks = JoinSet::new();
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    let (stop, stopped) = tokio::sync::watch::channel(());
    let monitor = desktop.clone();
    let network = tokio::spawn(async move { monitor.monitor_network().await });
    tokio::pin!(shutdown);
    loop {
        let accept = async {
            #[cfg(unix)]
            {
                let (s, _) = listener.accept().await?;
                if s.peer_cred()?.uid() != unsafe { libc::geteuid() } {
                    return Err(platform::denied());
                }
                Ok::<_, io::Error>(s)
            }
            #[cfg(windows)]
            {
                listener.connect().await?;
                let next = platform::win::pipe(&name, false)?;
                let s = std::mem::replace(&mut listener, next);
                platform::win::verify_peer(&s)?;
                Ok::<_, io::Error>(s)
            }
        };
        tokio::select! {
            _ = &mut shutdown => break,
            _ = tick.tick() => {
                if let Ok(current) = desktop.current.try_read() {
                    current.host.profiles.reap();
                    current.host.profiles.stop_inactive_cloud(current.host.current_account());
                }
            },
            Some(_) = tasks.join_next() => (),
            incoming = accept => {
                let stream = match incoming {
                    Ok(stream) => stream,
                    Err(e) if e.kind() == io::ErrorKind::PermissionDenied => continue,
                    Err(e) => return Err(e),
                };
                if let Ok(permit) = slots.clone().try_acquire_owned() {
                    let desktop = desktop.clone();
                    let stopped = stopped.clone();
                    tasks.spawn(async move {
                        let _permit = permit;
                        let _ = connection(stream, key, desktop, stopped).await;
                    });
                }
            }
        }
    }
    drop(listener);
    drop(stop);
    network.abort();
    let _ = network.await;
    while tasks.join_next().await.is_some() {}
    desktop.current.read().await.host.sdk.close().await;
    #[cfg(unix)]
    fs::remove_file(root.join("daemon.sock"))?;
    Ok(())
}
