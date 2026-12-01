use crate::{types::*, SdkError};

#[uniffi::export(with_foreign)]
pub trait SecureStorageProvider: Send + Sync {
    fn get_secret(&self, key: String) -> Result<Option<Vec<u8>>, SdkError>;
    fn set_secret(&self, key: String, val: Vec<u8>) -> Result<(), SdkError>;
    fn delete_secret(&self, key: String) -> Result<(), SdkError>;
}
#[uniffi::export(with_foreign)]
pub trait SyncEventListener: Send + Sync {
    fn on_auth_state_changed(&self, state: AuthState);
    fn on_bookmarks_applied(&self, scope_id: String, delta: BookmarkDelta);
    fn on_sync_status_changed(&self, status: SyncStatus);
}
#[uniffi::export(with_foreign)]
pub trait NetworkStateProvider: Send + Sync {
    fn is_online(&self) -> bool;
}

#[uniffi::export]
#[async_trait::async_trait]
pub trait SdkLifecycle: Send + Sync {
    fn set_app_foreground(&self, foreground: bool) -> Result<(), SdkError>;
    fn notify_network_changed(&self, online: bool) -> Result<(), SdkError>;
    async fn shutdown(&self) -> Result<(), SdkError>;
}
#[uniffi::export]
#[async_trait::async_trait]
pub trait AuthModule: Send + Sync {
    async fn login_password(
        &self,
        account: String,
        password: String,
        device_info: DeviceInfo,
    ) -> Result<AuthSession, SdkError>;
    async fn login_otp(
        &self,
        target: String,
        code: String,
        device_info: DeviceInfo,
    ) -> Result<AuthSession, SdkError>;
    async fn get_valid_access_token(&self) -> Result<String, SdkError>;
    async fn logout(&self, clear_local_data: bool) -> Result<(), SdkError>;
}
#[uniffi::export]
#[async_trait::async_trait]
pub trait BookmarkSyncModule: Send + Sync {
    async fn get_bookmark_tree(&self, scope_id: String) -> Result<Vec<BookmarkNodeDto>, SdkError>;
    async fn enqueue_local_ops(
        &self,
        scope_id: String,
        ops: Vec<BookmarkPatchOp>,
    ) -> Result<(), SdkError>;
    async fn trigger_sync_now(&self, scope_id: String) -> Result<SyncResult, SdkError>;
    async fn get_sync_status(&self, scope_id: String) -> Result<SyncStatus, SdkError>;
}
#[uniffi::export]
#[async_trait::async_trait]
pub trait ProfileModule: Send + Sync {
    async fn list_profiles(&self) -> Result<Vec<ProfileSummary>, SdkError>;
    async fn get_profile_payload(
        &self,
        profile_id: String,
    ) -> Result<ProfileRuntimeConfig, SdkError>;
    async fn save_profile(&self, req: UpsertProfileReq) -> Result<ProfileSummary, SdkError>;
}
#[uniffi::export]
#[async_trait::async_trait]
pub trait ExtensionModule: Send + Sync {
    async fn list_assigned_extensions(
        &self,
        profile_id: String,
    ) -> Result<Vec<ExtensionItem>, SdkError>;
    async fn ensure_crx_cached(&self, crx_id: String, version: String) -> Result<String, SdkError>;
}
