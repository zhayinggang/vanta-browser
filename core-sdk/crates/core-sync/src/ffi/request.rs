use crate::{
    AuthModule, BookmarkNodeDto, BookmarkPatchOp, BookmarkSyncModule, CoreClient, DeviceInfo,
    ExtensionModule, InitialBookmarkChoice, ProfileModule, SdkError, SdkLifecycle,
    UpsertProfileReq,
};
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
pub(super) struct Password {
    account: String,
    password: String,
    device_info: DeviceInfo,
}

#[derive(Deserialize)]
pub(super) struct Otp {
    target: String,
    code: String,
    device_info: DeviceInfo,
}

#[derive(Deserialize)]
pub(super) struct Logout {
    clear_local_data: bool,
}

#[derive(Deserialize)]
pub(super) struct Foreground {
    foreground: bool,
}

#[derive(Deserialize)]
pub(super) struct Network {
    online: bool,
}

#[derive(Deserialize)]
pub(super) struct Binding {
    scope_id: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct Scope {
    scope_id: String,
}

#[derive(Deserialize)]
pub(super) struct Operations {
    scope_id: String,
    ops: Vec<BookmarkPatchOp>,
}

#[derive(Deserialize)]
pub(super) struct InitialTree {
    scope_id: String,
    local_tree: Vec<BookmarkNodeDto>,
}

#[derive(Deserialize)]
pub(super) struct InitialChoice {
    scope_id: String,
    choice: InitialBookmarkChoice,
}

#[derive(Deserialize)]
pub(super) struct Issue {
    scope_id: String,
    sequence: i64,
    replacement: Option<BookmarkPatchOp>,
}

#[derive(Deserialize)]
pub(super) struct Profile {
    profile_id: String,
}

#[derive(Deserialize)]
pub(super) struct Save {
    req: UpsertProfileReq,
}

#[derive(Deserialize)]
pub(super) struct Extension {
    crx_id: String,
    version: String,
}

#[derive(Deserialize)]
#[serde(tag = "method", rename_all = "snake_case")]
pub(super) enum Request {
    LoginPassword { params: Password },
    LoginOtp { params: Otp },
    GetValidAccessToken,
    Logout { params: Logout },
    SetAppForeground { params: Foreground },
    NotifyNetworkChanged { params: Network },
    SetBookmarkScope { params: Binding },
    GetBookmarkTree { params: Scope },
    EnqueueLocalOps { params: Operations },
    TriggerSyncNow { params: Scope },
    GetSyncStatus { params: Scope },
    StageInitialBookmarks { params: InitialTree },
    ResolveInitialBookmarks { params: InitialChoice },
    GetPendingBookmarkIssues { params: Scope },
    ResolvePendingBookmarkIssue { params: Issue },
    ListProfiles,
    GetProfilePayload { params: Profile },
    SaveProfile { params: Save },
    ListAssignedExtensions { params: Profile },
    EnsureCrxCached { params: Extension },
}

impl Request {
    pub async fn run(self, client: &CoreClient) -> Result<Vec<u8>, SdkError> {
        match self {
            Self::LoginPassword { params } => encode(
                client
                    .login_password(params.account, params.password, params.device_info)
                    .await,
            ),
            Self::LoginOtp { params } => encode(
                client
                    .login_otp(params.target, params.code, params.device_info)
                    .await,
            ),
            Self::GetValidAccessToken => encode(client.get_valid_access_token().await),
            Self::Logout { params } => encode(client.logout(params.clear_local_data).await),
            Self::SetAppForeground { params } => {
                encode(client.set_app_foreground(params.foreground))
            }
            Self::NotifyNetworkChanged { params } => {
                encode(client.notify_network_changed(params.online))
            }
            Self::SetBookmarkScope { params } => encode(client.set_bookmark_scope(params.scope_id)),
            Self::GetBookmarkTree { params } => {
                encode(client.get_bookmark_tree(params.scope_id).await)
            }
            Self::EnqueueLocalOps { params } => {
                encode(client.enqueue_local_ops(params.scope_id, params.ops).await)
            }
            Self::TriggerSyncNow { params } => {
                encode(client.trigger_sync_now(params.scope_id).await)
            }
            Self::GetSyncStatus { params } => encode(client.get_sync_status(params.scope_id).await),
            Self::StageInitialBookmarks { params } => encode(
                client
                    .stage_initial_bookmarks(params.scope_id, params.local_tree)
                    .await,
            ),
            Self::ResolveInitialBookmarks { params } => encode(
                client
                    .resolve_initial_bookmarks(params.scope_id, params.choice)
                    .await,
            ),
            Self::GetPendingBookmarkIssues { params } => {
                encode(client.get_pending_bookmark_issues(params.scope_id).await)
            }
            Self::ResolvePendingBookmarkIssue { params } => encode(
                client
                    .resolve_pending_bookmark_issue(
                        params.scope_id,
                        params.sequence,
                        params.replacement,
                    )
                    .await,
            ),
            Self::ListProfiles => encode(client.list_profiles().await),
            Self::GetProfilePayload { params } => {
                encode(client.get_profile_payload(params.profile_id).await)
            }
            Self::SaveProfile { params } => encode(client.save_profile(params.req).await),
            Self::ListAssignedExtensions { params } => {
                encode(client.list_assigned_extensions(params.profile_id).await)
            }
            Self::EnsureCrxCached { params } => encode(
                client
                    .ensure_crx_cached(params.crx_id, params.version)
                    .await,
            ),
        }
    }
}

fn encode(value: Result<impl Serialize, SdkError>) -> Result<Vec<u8>, SdkError> {
    serde_json::to_vec(&value?).map_err(|_| SdkError::Internal)
}
