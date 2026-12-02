use std::sync::Arc;
use vanta_core::*;

struct Host;
impl SecureStorageProvider for Host {
    fn get_secret(&self, _: String) -> Result<Option<Vec<u8>>, SdkError> {
        Ok(None)
    }
    fn set_secret(&self, _: String, _: Vec<u8>) -> Result<(), SdkError> {
        Ok(())
    }
    fn delete_secret(&self, _: String) -> Result<(), SdkError> {
        Ok(())
    }
}
impl SyncEventListener for Host {
    fn on_auth_state_changed(&self, _: AuthState) {}
    fn on_bookmarks_applied(&self, _: String, _: BookmarkDelta) {}
    fn on_sync_status_changed(&self, _: SyncStatus) {}
}
impl NetworkStateProvider for Host {
    fn is_online(&self) -> bool {
        true
    }
}

#[test]
fn lifecycle_rejects_cleartext_and_closes_module_handles() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = SdkConfig {
        api_origin: "http://localhost".into(),
        device_id: uuid::Uuid::new_v4().to_string(),
        database_path: dir.path().join("state.db").to_str().unwrap().into(),
    };
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(async {
            let host = Arc::new(Host);
            assert!(matches!(
                init(cfg.clone(), host.clone(), host.clone(), host.clone()).await,
                Err(SdkError::InvalidArgument)
            ));
            cfg.api_origin = "https://localhost:8443".into();
            let client = init(cfg, host.clone(), host.clone(), host).await.unwrap();
            let auth = client.clone().auth();
            client.set_app_foreground(false).unwrap();
            client.notify_network_changed(false).unwrap();
            assert_eq!(
                auth.get_valid_access_token().await,
                Err(SdkError::Unauthorized)
            );
            client.shutdown().await.unwrap();
            client.shutdown().await.unwrap();
            assert_eq!(auth.get_valid_access_token().await, Err(SdkError::Closed));
        });
}
