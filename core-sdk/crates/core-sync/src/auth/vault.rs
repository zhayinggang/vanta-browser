use super::{Credentials, SessionKey};
use crate::{SdkError, SecureStorageProvider};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::sync::Arc;
use url::Url;
use uuid::Uuid;

#[derive(Clone, Default, Deserialize, Serialize)]
pub(super) struct SessionIndex {
    pub active: Option<SessionKey>,
    pub pending: Vec<SessionKey>,
    pub erasing: Vec<SessionKey>,
}

impl SessionIndex {
    pub fn queue_revocation(&mut self, key: SessionKey) {
        if self.active == Some(key) {
            self.active = None;
        }
        self.pending.push(key);
    }
}

#[derive(Clone)]
pub(super) struct Vault {
    provider: Arc<dyn SecureStorageProvider>,
    namespace: String,
}

impl Vault {
    pub fn new(provider: Arc<dyn SecureStorageProvider>, origin: &Url, device: Uuid) -> Self {
        Self {
            provider,
            namespace: format!(
                "vanta.auth.v1/{}/{device}",
                origin.origin().ascii_serialization()
            ),
        }
    }

    fn index_key(&self) -> String {
        format!("{}/index", self.namespace)
    }

    fn session_key(&self, key: SessionKey) -> String {
        format!("{}/{}/{}", self.namespace, key.user_id, key.session_id)
    }

    async fn read<T: DeserializeOwned>(&self, key: String) -> Result<Option<T>, SdkError> {
        let provider = self.provider.clone();
        let stored = tokio::task::spawn_blocking(move || provider.get_secret(key))
            .await
            .map_err(|_| SdkError::CryptoError)?
            .map_err(|_| SdkError::CryptoError)?;
        stored
            .map(|bytes| serde_json::from_slice(&bytes).map_err(|_| SdkError::CryptoError))
            .transpose()
    }

    async fn write(&self, key: String, value: &impl Serialize) -> Result<(), SdkError> {
        let bytes = serde_json::to_vec(value).map_err(|_| SdkError::CryptoError)?;
        let provider = self.provider.clone();
        tokio::task::spawn_blocking(move || provider.set_secret(key, bytes))
            .await
            .map_err(|_| SdkError::CryptoError)?
            .map_err(|_| SdkError::CryptoError)
    }

    pub async fn index(&self) -> Result<SessionIndex, SdkError> {
        Ok(self.read(self.index_key()).await?.unwrap_or_default())
    }

    pub async fn save_index(&self, index: &SessionIndex) -> Result<(), SdkError> {
        self.write(self.index_key(), index).await
    }

    pub async fn credentials(&self, key: SessionKey) -> Result<Option<Credentials>, SdkError> {
        self.read(self.session_key(key)).await
    }

    pub async fn save_credentials(
        &self,
        key: SessionKey,
        credentials: &Credentials,
    ) -> Result<(), SdkError> {
        self.write(self.session_key(key), credentials).await
    }

    pub async fn delete_credentials(&self, key: SessionKey) -> Result<(), SdkError> {
        let provider = self.provider.clone();
        let key = self.session_key(key);
        tokio::task::spawn_blocking(move || provider.delete_secret(key))
            .await
            .map_err(|_| SdkError::CryptoError)?
            .map_err(|_| SdkError::CryptoError)
    }
}
