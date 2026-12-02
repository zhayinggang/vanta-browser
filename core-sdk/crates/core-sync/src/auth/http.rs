use super::{now_ms, Credentials, Issued, Login, SessionKey};
use crate::SdkError;
use reqwest::{header::HeaderValue, Client, Response, StatusCode};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use url::Url;

const MAX_RESPONSE_BYTES: usize = 16 * 1024;

#[derive(Clone)]
pub(super) struct AuthHttp {
    client: Client,
    origin: Url,
}

pub(super) struct WireError {
    pub error: SdkError,
    pub safe_to_retry_rotation: bool,
}

impl From<SdkError> for WireError {
    fn from(error: SdkError) -> Self {
        Self {
            error,
            safe_to_retry_rotation: false,
        }
    }
}

fn network_error(error: reqwest::Error) -> WireError {
    let is_connect = error.is_connect();
    let kind = if error.is_timeout() {
        SdkError::HttpTimeout
    } else if is_connect {
        SdkError::NetworkOffline
    } else {
        SdkError::Unavailable
    };
    WireError {
        error: kind,
        safe_to_retry_rotation: is_connect,
    }
}

#[derive(Deserialize)]
struct TokenPair {
    #[serde(flatten)]
    key: SessionKey,
    token_type: String,
    access_token: String,
    refresh_token: String,
    expires_in: i64,
    refresh_expires_in: i64,
}

impl TokenPair {
    fn issued(self, started_ms: i64) -> Result<Issued, SdkError> {
        if self.token_type != "Bearer"
            || self.key.user_id.is_nil()
            || self.key.session_id.is_nil()
            || self.access_token.is_empty()
            || self.refresh_token.is_empty()
            || HeaderValue::from_str(&self.access_token).is_err()
            || self.expires_in <= 0
            || self.refresh_expires_in <= 0
        {
            return Err(SdkError::Internal);
        }
        let expires_at_ms = self
            .expires_in
            .checked_mul(1000)
            .and_then(|ttl| started_ms.checked_add(ttl))
            .ok_or(SdkError::Internal)?;
        Ok(Issued {
            key: self.key,
            credentials: Credentials {
                access_token: self.access_token,
                refresh_token: self.refresh_token,
                expires_at_ms,
                rotating: false,
            },
        })
    }
}

#[derive(Deserialize)]
struct ErrorCode {
    code: String,
}

async fn json<T: DeserializeOwned>(mut response: Response) -> Result<T, WireError> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(network_error)? {
        if chunk.len() > MAX_RESPONSE_BYTES - bytes.len() {
            return Err(SdkError::Internal.into());
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| SdkError::Internal.into())
}

async fn status_error(response: Response) -> WireError {
    let status = response.status();
    let error = match status {
        StatusCode::UNAUTHORIZED => {
            if json::<ErrorCode>(response)
                .await
                .is_ok_and(|body| body.code == "refresh_token_revoked")
            {
                SdkError::RefreshTokenRevoked
            } else {
                SdkError::Unauthorized
            }
        }
        StatusCode::BAD_REQUEST => SdkError::InvalidArgument,
        StatusCode::FORBIDDEN => SdkError::Forbidden,
        StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE => SdkError::Unavailable,
        StatusCode::NOT_IMPLEMENTED => SdkError::NotReady,
        _ => SdkError::Internal,
    };
    WireError {
        error,
        safe_to_retry_rotation: status == StatusCode::TOO_MANY_REQUESTS,
    }
}

impl AuthHttp {
    pub(super) fn new(origin: Url, client: Client) -> Self {
        Self { client, origin }
    }

    async fn exchange(&self, path: &str, body: &impl Serialize) -> Result<Issued, WireError> {
        let started_ms = now_ms();
        let url = self.origin.join(path).map_err(|_| SdkError::Internal)?;
        let response = self
            .client
            .post(url)
            .json(body)
            .send()
            .await
            .map_err(network_error)?;
        if response.status() != StatusCode::OK {
            return Err(status_error(response).await);
        }
        Ok(json::<TokenPair>(response).await?.issued(started_ms)?)
    }

    pub(super) async fn login(&self, login: &Login) -> Result<Issued, WireError> {
        self.exchange("/api/v1/auth/login", login).await
    }

    pub(super) async fn refresh(&self, refresh_token: &str) -> Result<Issued, WireError> {
        #[derive(Serialize)]
        struct Refresh<'a> {
            refresh_token: &'a str,
        }
        self.exchange("/api/v1/auth/refresh", &Refresh { refresh_token })
            .await
    }

    pub(super) async fn logout(&self, access_token: &str) -> Result<(), WireError> {
        let url = self
            .origin
            .join("/api/v1/auth/logout")
            .map_err(|_| SdkError::Internal)?;
        let response = self
            .client
            .post(url)
            .bearer_auth(access_token)
            .send()
            .await
            .map_err(network_error)?;
        if response.status() != StatusCode::NO_CONTENT {
            return Err(status_error(response).await);
        }
        Ok(())
    }
}
