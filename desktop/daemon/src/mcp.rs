//! The stdio helper can enter only the MCP branch of the private IPC protocol.
use crate::{
    platform,
    workspace::{Desktop, Outcome},
};
use ring::hmac;
use rmcp::{
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
        ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
    },
    service::RequestContext,
    ErrorData, RoleServer, ServerHandler, ServiceExt,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::BTreeMap, io, path::Path, sync::Arc};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use uuid::Uuid;

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Access {
    Read,
    Control,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SharedProfile {
    id: Uuid,
    name: String,
}

pub(crate) struct Grant {
    id: Uuid,
    verifier: hmac::Tag,
    revoked: tokio::sync::watch::Sender<()>,
    pub access: Access,
    pub auth_generation: u64,
    profiles: BTreeMap<Uuid, SharedProfile>,
}

const LABEL: &[u8] = b"vanta-desktop-mcp-v1";

impl Grant {
    pub fn issue(
        access: Access,
        profiles: Vec<SharedProfile>,
        auth_generation: u64,
    ) -> Result<(Self, String), &'static str> {
        if profiles.is_empty() || profiles.len() > 128 {
            return Err("invalid_argument");
        }
        let mut selected = BTreeMap::new();
        for p in profiles {
            if p.id.is_nil()
                || p.name.trim().is_empty()
                || p.name.len() > 512
                || p.name.chars().any(char::is_control)
                || selected.insert(p.id, p).is_some()
            {
                return Err("invalid_argument");
            }
        }
        let mut secret = [0u8; 32];
        getrandom::fill(&mut secret).map_err(|_| "unavailable")?;
        let verifier = hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, &secret), LABEL);
        Ok((
            Self {
                id: Uuid::new_v4(),
                verifier,
                revoked: tokio::sync::watch::channel(()).0,
                access,
                auth_generation,
                profiles: selected,
            },
            hex::encode(secret),
        ))
    }

    fn accepts(&self, token: &str) -> bool {
        let mut secret = [0; 32];
        hex::decode_to_slice(token, &mut secret).is_ok()
            && hmac::verify(
                &hmac::Key::new(hmac::HMAC_SHA256, &secret),
                LABEL,
                self.verifier.as_ref(),
            )
            .is_ok()
    }

    pub fn ids(&self) -> Vec<Uuid> {
        self.profiles.keys().copied().collect()
    }
}

const TOOLS: &[(&str, &str, Access)] = &[
    (
        "list_profiles",
        "List the browser environments explicitly shared with this client.",
        Access::Read,
    ),
    (
        "profile_status",
        "Read the running state of a shared browser environment.",
        Access::Read,
    ),
    (
        "sync_status",
        "Read the bookmark sync status of a shared environment. Local mode returns null.",
        Access::Read,
    ),
    (
        "start_profile",
        "Start a shared browser environment.",
        Access::Control,
    ),
    (
        "stop_profile",
        "Close a shared browser environment.",
        Access::Control,
    ),
    (
        "sync_now",
        "Synchronize bookmarks in a shared environment.",
        Access::Control,
    ),
];

struct Mcp {
    desktop: Arc<Desktop>,
    grant_id: Uuid,
}

impl Mcp {
    async fn invoke(&self, request: CallToolRequestParams) -> Outcome {
        let current = self.desktop.current.read().await;
        let grant = current
            .grant()
            .filter(|g| g.id == self.grant_id)
            .ok_or("unauthorized")?;
        let host = &current.host;
        let name = request.name.as_ref();
        let (_, _, access) = TOOLS
            .iter()
            .find(|(n, _, _)| *n == name)
            .ok_or("unknown_tool")?;
        if *access == Access::Control && grant.access != Access::Control {
            return Err("unauthorized");
        }
        let args = request.arguments.unwrap_or_default();
        let owner = host.current_account();
        if name == "list_profiles" {
            if !args.is_empty() {
                return Err("invalid_argument");
            }
            let profiles: Vec<_> = grant
                .profiles
                .values()
                .filter(|p| host.profiles.allow_profile(p.id, owner, false).is_ok())
                .collect();
            if current.grant().is_none() {
                return Err("unauthorized");
            }
            return Ok(json!({ "profiles": profiles }));
        }
        let id = args
            .get("profileId")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok())
            .filter(|_| args.len() == 1)
            .ok_or("invalid_argument")?;
        if !grant.profiles.contains_key(&id)
            || host.profiles.allow_profile(id, owner, false).is_err()
        {
            return Err("unauthorized");
        }
        let value = match name {
            "sync_status" => {
                json!({"sync":host.sdk.profile_sync_view(id).await.map_err(crate::ipc::map_error)?})
            }
            "sync_now" => {
                host.sdk
                    .sync_for_profile(Some(id))
                    .await
                    .map_err(crate::ipc::map_error)?;
                json!({"synced":true})
            }
            _ => {
                let method = match name {
                    "profile_status" => "profileStatus",
                    "start_profile" => "startProfile",
                    "stop_profile" => "stopProfile",
                    _ => return Err("unknown_tool"),
                };
                let reply = host
                    .dispatch(json!({"method":method,"profileId":id}))
                    .await?;
                json!({"profileId":id,"status":reply["process"]["status"]})
            }
        };
        if current.grant().is_none() {
            return Err("unauthorized");
        }
        Ok(value)
    }
}

impl ServerHandler for Mcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("vanta-mcp", env!("CARGO_PKG_VERSION")))
    }
    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let current = self.desktop.current.read().await;
        let mut tools = Vec::new();
        if let Some(grant) = current.grant().filter(|g| g.id == self.grant_id) {
            for &(name, description, access) in TOOLS {
                if access == Access::Control && grant.access != Access::Control {
                    continue;
                }
                let schema = if name == "list_profiles" {
                    json!({"type":"object","properties":{},"additionalProperties":false})
                } else {
                    json!({"type":"object","properties":{"profileId":{"type":"string","format":"uuid"}},
                        "required":["profileId"],"additionalProperties":false})
                };
                tools.push(Tool::new(
                    name,
                    description,
                    schema.as_object().unwrap().clone(),
                ));
            }
        }
        Ok(ListToolsResult::with_all_items(tools))
    }
    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let result = match self.invoke(request).await {
            Ok(value) => CallToolResult::structured(value),
            Err(code) => CallToolResult::error(vec![ContentBlock::text(code)]),
        };
        Ok(result.into())
    }
}

pub(crate) async fn serve<S: AsyncRead + AsyncWrite + Send + Unpin + 'static>(
    mut stream: BufReader<S>,
    desktop: Arc<Desktop>,
    token: &str,
    mut stop: tokio::sync::watch::Receiver<()>,
) -> io::Result<()> {
    let _slot = desktop
        .mcp_slots
        .try_acquire()
        .map_err(|_| platform::denied())?;
    let session = {
        let current = desktop.current.read().await;
        let identity = current.host.sdk.identity_changes();
        current
            .grant()
            .filter(|grant| grant.accepts(token))
            .map(|grant| (grant.id, grant.revoked.subscribe(), identity))
    };
    let Some((id, mut revoked, mut identity)) = session else {
        stream.write_all(b"{\"accepted\":false}\n").await?;
        return Err(platform::denied());
    };
    stream.write_all(b"{\"accepted\":true}\n").await?;
    let service = Mcp {
        desktop: desktop.clone(),
        grant_id: id,
    };
    tokio::select! {
        _ = stop.changed() => Ok(()),
        _ = revoked.changed() => Ok(()),
        _ = identity.changed() => Ok(()),
        result = async {
            let server = service.serve(tokio::io::split(stream)).await.map_err(io::Error::other)?;
            server.waiting().await.map_err(io::Error::other)?;
            Ok(())
        } => result,
    }
}

pub async fn stdio(root: &Path) -> io::Result<()> {
    let token = std::env::var("VANTA_MCP_TOKEN").map_err(|_| platform::denied())?;
    if token.len() != 64 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(platform::denied());
    }
    #[cfg(unix)]
    let mut socket = tokio::net::UnixStream::connect(root.join("daemon.sock")).await?;
    #[cfg(windows)]
    let mut socket = {
        use sha2::{Digest, Sha256};
        let hash = hex::encode(Sha256::digest(root.to_string_lossy().as_bytes()));
        tokio::net::windows::named_pipe::ClientOptions::new()
            .open(format!(r"\\.\pipe\vanta-{}", &hash[..24]))?
    };
    let mut hello = serde_json::to_vec(&json!({"mcp":1,"token":token}))?;
    hello.push(b'\n');
    socket.write_all(&hello).await?;
    let mut stream = BufReader::new(socket);
    if crate::ipc::frame(&mut stream).await?["accepted"] != true {
        return Err(platform::denied());
    }
    let (mut read, mut write) = tokio::io::split(stream);
    // Reading stdin on a dedicated thread allows the helper to exit on socket EOF even
    // when a host keeps its stdin pipe open after Vanta quits.
    let (mut tx, mut rx) = tokio::io::duplex(8192);
    let handle = tokio::runtime::Handle::current();
    std::thread::spawn(move || {
        use std::io::Read;
        let mut input = std::io::stdin().lock();
        let mut buf = [0u8; 8192];
        while let Ok(n) = input.read(&mut buf) {
            if n == 0 || handle.block_on(tx.write_all(&buf[..n])).is_err() {
                break;
            }
        }
    });
    let send = async {
        tokio::io::copy(&mut rx, &mut write).await?;
        write.shutdown().await
    };
    let receive = async {
        let mut out = tokio::io::stdout();
        tokio::io::copy(&mut read, &mut out).await?;
        out.flush().await
    };
    tokio::pin!(receive);
    tokio::select! { result = &mut receive => result, result = send => { result?; receive.await } }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tickets_are_distinct_and_only_accept_bounded_unique_profile_selections() {
        let profile = SharedProfile {
            id: Uuid::new_v4(),
            name: "Local browser".into(),
        };
        let (first, token) = Grant::issue(Access::Read, vec![profile.clone()], 1).unwrap();
        let (second, new_token) = Grant::issue(Access::Control, vec![profile.clone()], 2).unwrap();
        assert!(first.accepts(&token));
        assert!(!first.accepts(&new_token) && !second.accepts(&token));
        assert!(!first.accepts("") && !first.accepts("invalid"));
        assert!(Grant::issue(Access::Read, vec![profile.clone(), profile], 0).is_err());
        assert!(Grant::issue(Access::Control, vec![], 0).is_err());
    }
}
