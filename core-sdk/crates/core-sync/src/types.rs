use serde::{Deserialize, Serialize};

#[derive(Clone, Deserialize, uniffi::Record)]
pub struct SdkConfig {
    pub api_origin: String,
    pub database_path: String,
    pub device_id: String,
}
#[derive(Clone, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "snake_case")]
pub enum Platform {
    Windows,
    Macos,
    Android,
    Ios,
}
#[derive(Clone, Serialize, Deserialize, uniffi::Record)]
pub struct DeviceInfo {
    pub device_id: String,
    pub platform: Platform,
}
#[derive(Clone, Serialize, uniffi::Record)]
pub struct AuthSession {
    pub user_id: String,
    pub session_id: String,
    pub expires_at_ms: i64,
}
#[derive(Clone, Serialize, uniffi::Enum)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AuthState {
    SignedOut,
    Active { session: AuthSession },
    Revoked,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(rename_all = "snake_case")]
pub enum NodeType {
    Folder,
    Url,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(rename_all = "snake_case")]
pub enum RootKind {
    BookmarkBar,
    Other,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
pub struct BookmarkNodeDto {
    pub node_uuid: String,
    pub parent_uuid: Option<String>,
    pub root_kind: Option<RootKind>,
    pub node_type: NodeType,
    pub title: String,
    pub url: Option<String>,
    pub rank_key: String,
    pub is_deleted: bool,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum BookmarkPatchOp {
    Create {
        node: BookmarkNodeDto,
    },
    Update {
        node_uuid: String,
        title: String,
        url: Option<String>,
    },
    Move {
        node_uuid: String,
        new_parent_uuid: String,
        new_rank_key: String,
    },
    Delete {
        node_uuid: String,
    },
    /// Durable placement intent. Anchors identify the neighbors in the destination folder.
    MoveBetween {
        node_uuid: String,
        new_parent_uuid: String,
        left_uuid: Option<String>,
        right_uuid: Option<String>,
    },
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, uniffi::Record)]
pub struct BookmarkDelta {
    pub full: bool,
    pub version: i64,
    pub nodes: Vec<BookmarkNodeDto>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, uniffi::Enum)]
#[serde(rename_all = "snake_case")]
pub enum InitialBookmarkChoice {
    Merge,
    ReplaceWithCloud,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, uniffi::Record)]
pub struct PendingBookmarkIssue {
    pub sequence: i64,
    pub operation: BookmarkPatchOp,
}

#[derive(Clone, Serialize, uniffi::Enum)]
#[serde(rename_all = "snake_case")]
pub enum SyncPhase {
    Synced,
    Syncing,
    OfflinePending,
    Failed,
    AwaitingInitialChoice,
}
#[derive(Clone, Serialize, uniffi::Record)]
pub struct SyncStatus {
    pub scope_id: String,
    pub phase: SyncPhase,
    pub pending_count: u32,
    pub last_success_ms: Option<i64>,
    pub error_code: Option<i32>,
}
#[derive(Clone, Serialize, uniffi::Record)]
pub struct SyncResult {
    pub pulled_count: u32,
    pub pushed_count: u32,
    pub conflicts_resolved: u32,
    pub new_version: i64,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "snake_case")]
pub enum BookmarkSyncMode {
    AccountShared,
    ProfileIsolated,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ProfileSummary {
    pub id: String,
    pub name: String,
    pub bookmark_sync_mode: BookmarkSyncMode,
}
#[derive(Clone, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "snake_case")]
pub enum ProxyScheme {
    Http,
    Https,
    Socks5,
}
#[derive(Clone, Serialize, Deserialize, uniffi::Record)]
pub struct ProxyConfig {
    pub scheme: ProxyScheme,
    pub host: String,
    pub port: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
}
#[derive(Clone, Serialize, uniffi::Record)]
pub struct ProfileRuntimeConfig {
    pub profile: ProfileSummary,
    pub fingerprint_json: String,
    pub proxy: Option<ProxyConfig>,
}
#[derive(Clone, Deserialize, uniffi::Record)]
pub struct UpsertProfileReq {
    pub id: Option<String>,
    pub name: String,
    pub bookmark_sync_mode: BookmarkSyncMode,
    pub fingerprint_json: String,
    pub proxy: Option<ProxyConfig>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "snake_case")]
pub enum ExtensionScope {
    Global,
    Profile,
}
#[derive(Clone, Serialize, uniffi::Record)]
pub struct ExtensionItem {
    pub id: String,
    pub crx_id: String,
    pub version: String,
    pub sha256: String,
    pub scope: ExtensionScope,
    pub target_profile_id: Option<String>,
    pub enabled: bool,
    pub auto_update: bool,
    pub download_url: String,
    pub expires_at_ms: i64,
}
