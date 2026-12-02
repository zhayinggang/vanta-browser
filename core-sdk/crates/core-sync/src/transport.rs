use crate::{
    auth::Auth,
    lifecycle::{AppState, Binding},
    SdkError,
};
use reqwest::{redirect::Policy, Client, RequestBuilder, Response, StatusCode};
use serde::de::DeserializeOwned;
use std::{future::Future, time::Duration};
use time::{format_description::well_known::Rfc3339, OffsetDateTime};
use tokio::sync::watch;
use url::Url;

pub(crate) fn https_client(root_pem: Option<&[u8]>) -> Result<Client, SdkError> {
    let mut builder = Client::builder()
        .https_only(true)
        .min_tls_version(reqwest::tls::Version::TLS_1_3)
        .redirect(Policy::none())
        .retry(reqwest::retry::never())
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(15));
    if let Some(pem) = root_pem {
        let root = reqwest::Certificate::from_pem(pem).map_err(|_| SdkError::InvalidArgument)?;
        builder = builder.add_root_certificate(root);
    }
    builder.build().map_err(|_| SdkError::Internal)
}

pub(crate) fn network_error(error: reqwest::Error) -> SdkError {
    if error.is_timeout() {
        SdkError::HttpTimeout
    } else if error.is_connect() {
        SdkError::NetworkOffline
    } else if error.is_decode() {
        SdkError::Internal
    } else {
        SdkError::Unavailable
    }
}

pub(crate) async fn api_error(response: Response) -> SdkError {
    #[derive(serde::Deserialize)]
    struct Fault {
        code: String,
    }
    match response.status() {
        StatusCode::UNAUTHORIZED => {
            if response
                .json::<Fault>()
                .await
                .is_ok_and(|fault| fault.code == "refresh_token_revoked")
            {
                SdkError::RefreshTokenRevoked
            } else {
                SdkError::Unauthorized
            }
        }
        StatusCode::BAD_REQUEST => SdkError::InvalidArgument,
        StatusCode::FORBIDDEN => SdkError::Forbidden,
        StatusCode::NOT_FOUND => SdkError::NotFound,
        StatusCode::CONFLICT => SdkError::AlreadyExists,
        StatusCode::NOT_IMPLEMENTED => SdkError::NotReady,
        StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE => SdkError::Unavailable,
        _ => SdkError::Internal,
    }
}

pub(crate) fn rfc3339_ms(value: &str) -> Result<i64, SdkError> {
    let time = OffsetDateTime::parse(value, &Rfc3339).map_err(|_| SdkError::Internal)?;
    i64::try_from(time.unix_timestamp_nanos().div_euclid(1_000_000)).map_err(|_| SdkError::Internal)
}

#[derive(Clone)]
pub(crate) struct AccountTransport {
    auth: Auth,
    app: watch::Receiver<AppState>,
    pub client: Client,
    origin: Url,
}

impl AccountTransport {
    pub fn new(auth: Auth, app: watch::Receiver<AppState>, client: Client, origin: Url) -> Self {
        Self {
            auth,
            app,
            client,
            origin,
        }
    }

    pub fn origin_key(&self) -> String {
        self.origin.origin().ascii_serialization()
    }

    pub fn endpoint(&self, path: &str) -> Result<Url, SdkError> {
        self.origin.join(path).map_err(|_| SdkError::Internal)
    }

    pub async fn bind(&self) -> Result<Binding, SdkError> {
        let state = *self.app.borrow();
        if state.closed {
            return Err(SdkError::Closed);
        }
        let binding = Binding::new(state, self.auth.session().await?);
        self.check(binding)?;
        Ok(binding)
    }

    pub fn check(&self, binding: Binding) -> Result<(), SdkError> {
        self.app.borrow().check(binding)?;
        if *self.auth.sessions().borrow() != Some(binding.session) {
            return Err(SdkError::Unauthorized);
        }
        Ok(())
    }

    pub async fn network<T>(
        &self,
        binding: Binding,
        work: impl Future<Output = Result<T, SdkError>>,
    ) -> Result<T, SdkError> {
        let mut app = self.app.clone();
        let state = *app.borrow();
        state.check(binding)?;
        if !state.online {
            return Err(SdkError::NetworkOffline);
        }
        let mut identities = self.auth.sessions();
        tokio::select! {
            biased;
            changed = app.wait_for(|current| current.revision != state.revision) => {
                changed.map_err(|_| SdkError::Closed)?.check(binding)?;
                Err(SdkError::NetworkOffline)
            }
            _ = identities.wait_for(|identity| *identity != Some(binding.session)) => Err(SdkError::Unauthorized),
            result = work => {
                self.check(binding)?;
                result
            }
        }
    }

    pub async fn json<T: DeserializeOwned>(
        &self,
        binding: Binding,
        request: RequestBuilder,
        expected: StatusCode,
    ) -> Result<T, SdkError> {
        self.network(
            binding,
            self.auth.authorized_for(Some(binding.session), |token| {
                let request = request.try_clone();
                async move {
                    let response = request
                        .ok_or(SdkError::Internal)?
                        .bearer_auth(token)
                        .send()
                        .await
                        .map_err(network_error)?;
                    if response.status() != expected {
                        return Err(api_error(response).await);
                    }
                    response.json().await.map_err(network_error)
                }
            }),
        )
        .await
    }

    pub async fn blocking<T: Send + 'static>(
        &self,
        binding: Binding,
        work: impl FnOnce() -> Result<T, SdkError> + Send + 'static,
    ) -> Result<T, SdkError> {
        self.check(binding)?;
        let result = tokio::task::spawn_blocking(work)
            .await
            .map_err(|_| SdkError::Internal)?;
        self.check(binding)?;
        result
    }

    /// Queue a short publication step with logout and account changes.
    pub async fn commit<T: Send + 'static>(
        &self,
        binding: Binding,
        work: impl FnOnce() -> Result<T, SdkError> + Send + 'static,
    ) -> Result<T, SdkError> {
        self.check(binding)?;
        let app = self.app.clone();
        self.auth
            .for_session(binding.session, move || {
                app.borrow().check(binding)?;
                work()
            })
            .await
    }
}

pub(crate) fn transient(error: SdkError) -> bool {
    matches!(
        error,
        SdkError::NetworkOffline | SdkError::HttpTimeout | SdkError::Unavailable
    )
}
