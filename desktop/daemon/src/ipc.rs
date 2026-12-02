use crate::{
    credentials::Vault,
    platform,
    profiles::{ProfilePreferences, Profiles, Proxy, Runtime},
    sdk::{Login, Sdk},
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
use vanta_core::{SdkError, SecureStorageProvider};

type Hmac256 = Hmac<Sha256>;
fn mac(key: &[u8], message: &str) -> Hmac256 {
    let mut h = Hmac256::new_from_slice(key).expect("HMAC accepts any key size");
    h.update(message.as_bytes());
    h
}
fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid IPC frame")
}
async fn frame<S: AsyncRead + Unpin>(s: &mut BufReader<S>) -> io::Result<Value> {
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
    SyncNow,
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
}

impl Host {
    async fn dispatch(&self, v: Value) -> Result<Value, &'static str> {
        let req: Request = serde_json::from_value(v).map_err(|_| "invalid_argument")?;
        let mut process = None;
        if matches!(req, Request::PollAccount) {
            return Ok(
                json!({"ok":true,"state":self.sdk.snapshot(),"openAccount":self.profiles.take_account_request()}),
            );
        }
        let result = match req {
            Request::State | Request::PollAccount => Ok(()),
            Request::Login { input } => self.sdk.login(input).await,
            Request::Logout { clear_local_data } => self.sdk.logout(clear_local_data).await,
            Request::SyncNow => self.sdk.sync().await,
            Request::RequestOtp { target } => {
                if target.trim().is_empty() {
                    Err(SdkError::InvalidArgument)
                } else {
                    Err(SdkError::NotReady)
                }
            }
            Request::SetProfileRuntime { profile_id, input } => {
                if profile_id.is_nil() {
                    return Err("invalid_argument");
                }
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
            Request::StartProfile { profile_id }
            | Request::StopProfile { profile_id }
            | Request::ProfileStatus { profile_id } => {
                if profile_id.is_nil() {
                    return Err("invalid_argument");
                }
                let profiles = self.profiles.clone();
                let vault = self.vault.clone();
                process = Some(
                    tokio::task::spawn_blocking(move || match req {
                        Request::StartProfile { .. } => {
                            let runtime =
                                read_runtime(&vault, &format!("local-profile/{profile_id}"))?;
                            profiles.start(profile_id, runtime).map_err(|e| {
                                if e.kind() == io::ErrorKind::InvalidInput {
                                    "invalid_argument"
                                } else {
                                    "unavailable"
                                }
                            })
                        }
                        Request::StopProfile { .. } => Ok(profiles.stop(profile_id)),
                        _ => Ok(profiles.status(profile_id)),
                    })
                    .await
                    .map_err(|_| "unavailable")??,
                );
                Ok(())
            }
        };
        result.map_err(|e| match e {
            SdkError::Unauthorized | SdkError::RefreshTokenRevoked | SdkError::Forbidden => {
                "unauthorized"
            }
            SdkError::InvalidArgument => "invalid_argument",
            _ => "unavailable",
        })?;
        let mut reply = json!({"ok":true,"state":self.sdk.snapshot()});
        if let Some(p) = process {
            reply["process"] = json!(p);
        }
        Ok(reply)
    }
}

async fn connection<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    key: [u8; 32],
    host: Arc<Host>,
) -> io::Result<()> {
    let mut s = BufReader::new(stream);
    let hello = frame(&mut s).await?;
    let nonce = hello["nonce"].as_str().ok_or_else(invalid)?;
    if hello["hello"] != 1 || nonce.len() != 64 || !nonce.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid());
    }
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
    {
        return Err(platform::denied());
    }
    let mut reply = host
        .dispatch(envelope["request"].take())
        .await
        .unwrap_or_else(|code| json!({"ok":false,"error":code}));
    reply["id"] = json!(nonce);
    send(s.get_mut(), &reply).await
}

pub async fn serve(
    root: PathBuf,
    key: [u8; 32],
    host: Arc<Host>,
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
            _ = tick.tick() => host.profiles.reap(),
            Some(_) = tasks.join_next() => (),
            incoming = accept => {
                let stream = match incoming {
                    Ok(stream) => stream,
                    Err(e) if e.kind() == io::ErrorKind::PermissionDenied => continue,
                    Err(e) => return Err(e),
                };
                if let Ok(permit) = slots.clone().try_acquire_owned() {
                    let host = host.clone();
                    tasks.spawn(async move {
                        let _permit = permit;
                        let _ = connection(stream, key, host).await;
                    });
                }
            }
        }
    }
    drop(listener);
    while tasks.join_next().await.is_some() {}
    host.sdk.close().await;
    #[cfg(unix)]
    fs::remove_file(root.join("daemon.sock"))?;
    Ok(())
}
