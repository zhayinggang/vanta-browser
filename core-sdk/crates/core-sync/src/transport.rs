use crate::SdkError;
use reqwest::{redirect::Policy, Client};
use std::time::Duration;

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
