use crate::extensions::{valid_version, verify_crx, version_components, MAX_CRX};
use crate::platform::open_regular_file;
use bytes::Bytes;
use reqwest::{header, Client, Method, RequestBuilder, Response, StatusCode, Url};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{io::Read, path::Path, time::Duration};
use uuid::Uuid;
use vanta_core::{BookmarkSyncMode, SdkError};

const PROFILES: &str = "/api/v1/profiles";
const TEMPLATES: &str = "/api/v1/profile-templates";
const EXTENSIONS: &str = "/api/v1/extensions";
const PACKAGES: &str = "/api/v1/extensions/packages";
const MAX_JSON: usize = 8 << 20;
const PUBLISH_TIMEOUT: Duration = Duration::from_secs(40);

#[derive(Clone)]
pub struct Catalog {
    client: Client,
    origin: Url,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GeneratePlatform {
    Windows,
    Macos,
    Android,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum LocaleSource {
    Template,
    ProxyRegion,
    Manual,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum WebrtcPolicy {
    Default,
    ProxyOnly,
    Disabled,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum MediaKind {
    AudioInput,
    AudioOutput,
    VideoInput,
}

#[derive(Serialize, Deserialize)]
struct MediaDevice {
    kind: MediaKind,
    device_id: String,
}

#[derive(Serialize, Deserialize)]
struct Brand {
    brand: String,
    version: String,
}

#[derive(Serialize, Deserialize)]
struct ClientHints {
    #[serde(skip_serializing_if = "Option::is_none")]
    architecture: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    brands: Option<Vec<Brand>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    mobile: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    platform: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    platform_version: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Graphics {
    #[serde(skip_serializing_if = "Option::is_none")]
    canvas_template: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    webgl_renderer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    webgl_vendor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    webgpu_template: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Hardware {
    #[serde(skip_serializing_if = "Option::is_none")]
    device_memory_gib: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    logical_cores: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_touch_points: Option<u64>,
}

#[derive(Serialize, Deserialize)]
struct Location {
    latitude: f64,
    longitude: f64,
}

#[derive(Serialize, Deserialize)]
struct Screen {
    #[serde(skip_serializing_if = "Option::is_none")]
    available_height: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    available_width: Option<u64>,
    device_pixel_ratio: f64,
    height: u64,
    width: u64,
}

// This is the cloud fingerprint-v1 schema, which differs from local ProfilePreferences.
// Re-encoding known fields keeps unsupported metadata out of renderer replies.
#[derive(Serialize, Deserialize)]
struct Fingerprint {
    schema_version: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    audio_template: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    client_hints: Option<ClientHints>,
    #[serde(skip_serializing_if = "Option::is_none")]
    font_families: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    graphics: Option<Graphics>,
    #[serde(skip_serializing_if = "Option::is_none")]
    hardware: Option<Hardware>,
    #[serde(skip_serializing_if = "Option::is_none")]
    languages: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    locale_source: Option<LocaleSource>,
    #[serde(skip_serializing_if = "Option::is_none")]
    location: Option<Location>,
    #[serde(skip_serializing_if = "Option::is_none")]
    media_devices: Option<Vec<MediaDevice>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    platform: Option<GeneratePlatform>,
    #[serde(skip_serializing_if = "Option::is_none")]
    profile_seed: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    screen: Option<Screen>,
    #[serde(skip_serializing_if = "Option::is_none")]
    template_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    timezone: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    user_agent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    webrtc_policy: Option<WebrtcPolicy>,
}

pub(crate) fn fingerprint_projection(value: Value) -> Result<Value, SdkError> {
    let fingerprint: Fingerprint = serde_json::from_value(value).map_err(|_| SdkError::Internal)?;
    if fingerprint.schema_version != 1 {
        return Err(SdkError::Internal);
    }
    serde_json::to_value(fingerprint).map_err(|_| SdkError::Internal)
}

fn read_fingerprint<'de, D: serde::Deserializer<'de>>(source: D) -> Result<Value, D::Error> {
    fingerprint_projection(Value::deserialize(source)?)
        .map_err(|_| serde::de::Error::custom("invalid cloud fingerprint"))
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all(serialize = "camelCase"))]
pub struct CloudProfile {
    pub id: Uuid,
    pub name: String,
    #[serde(
        deserialize_with = "read_fingerprint",
        rename(deserialize = "fingerprint_json")
    )]
    pub fingerprint: Value,
    #[serde(rename(deserialize = "bookmark_sync_mode"))]
    pub bookmark_mode: BookmarkSyncMode,
    pub has_proxy: bool,
    pub updated_at: String,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TemplateInput {
    pub name: String,
    pub fingerprint: Value,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all(serialize = "camelCase"))]
pub struct Template {
    pub id: Uuid,
    pub name: String,
    #[serde(
        deserialize_with = "read_fingerprint",
        rename(deserialize = "fingerprint_json")
    )]
    pub fingerprint: Value,
    pub created_at: String,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all(serialize = "camelCase"))]
pub struct Package {
    pub crx_id: String,
    pub version: String,
    pub sha256: String,
}

impl Package {
    fn validate(self) -> Result<Self, SdkError> {
        if valid_crx_id(&self.crx_id) && valid_version(&self.version) && valid_digest(&self.sha256)
        {
            Ok(self)
        } else {
            Err(SdkError::Internal)
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Global,
    Profile,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Assignment {
    crx_id: String,
    version: String,
    scope: Scope,
    #[serde(deserialize_with = "required_target")]
    target_profile_id: Option<Uuid>,
    enabled: bool,
    auto_update: bool,
}

fn required_target<'de, D: serde::Deserializer<'de>>(source: D) -> Result<Option<Uuid>, D::Error> {
    Option::<Uuid>::deserialize(source)
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AssignmentInput {
    pub crx_id: String,
    pub version: String,
    pub scope: Scope,
    #[serde(deserialize_with = "required_target")]
    pub target_profile_id: Option<Uuid>,
    pub enabled: bool,
    pub auto_update: bool,
}

impl From<AssignmentInput> for Assignment {
    fn from(input: AssignmentInput) -> Self {
        Self {
            crx_id: input.crx_id,
            version: input.version,
            scope: input.scope,
            target_profile_id: input.target_profile_id,
            enabled: input.enabled,
            auto_update: input.auto_update,
        }
    }
}

impl Assignment {
    fn valid(&self) -> bool {
        let valid_scope = match (self.scope, self.target_profile_id) {
            (Scope::Global, None) => true,
            (Scope::Profile, Some(id)) => !id.is_nil(),
            _ => false,
        };
        valid_scope && valid_crx_id(&self.crx_id) && valid_version(&self.version)
    }

    fn matches_request(&self, requested: &Self) -> bool {
        let version_matches = self.version == requested.version
            || (requested.auto_update
                && version_components(&self.version) >= version_components(&requested.version));
        self.crx_id == requested.crx_id
            && self.scope == requested.scope
            && self.target_profile_id == requested.target_profile_id
            && self.enabled == requested.enabled
            && self.auto_update == requested.auto_update
            && version_matches
    }
}

#[derive(Deserialize)]
struct DownloadDigest {
    sha256: String,
}

#[derive(Deserialize)]
struct ItemResponse {
    id: Uuid,
    assignment: Assignment,
    download: DownloadDigest,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AssignmentItem {
    pub id: Uuid,
    pub crx_id: String,
    pub version: String,
    pub scope: Scope,
    pub target_profile_id: Option<Uuid>,
    pub enabled: bool,
    pub auto_update: bool,
    pub sha256: String,
}

impl TryFrom<ItemResponse> for AssignmentItem {
    type Error = SdkError;

    fn try_from(response: ItemResponse) -> Result<Self, Self::Error> {
        let ItemResponse {
            id,
            assignment,
            download,
        } = response;
        if id.is_nil() || !assignment.valid() || !valid_digest(&download.sha256) {
            return Err(SdkError::Internal);
        }
        Ok(Self {
            id,
            crx_id: assignment.crx_id,
            version: assignment.version,
            scope: assignment.scope,
            target_profile_id: assignment.target_profile_id,
            enabled: assignment.enabled,
            auto_update: assignment.auto_update,
            sha256: download.sha256,
        })
    }
}

fn valid_crx_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|byte| (b'a'..=b'p').contains(&byte))
}

fn valid_digest(digest: &str) -> bool {
    digest.len() == 64
        && digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn valid_id(id: Uuid) -> Result<Uuid, SdkError> {
    if id.is_nil() {
        Err(SdkError::InvalidArgument)
    } else {
        Ok(id)
    }
}

fn valid_name(name: &str) -> bool {
    !name.trim().is_empty() && name.chars().count() <= 128 && !name.contains('\0')
}

pub struct PreparedUpload {
    // Bytes-backed bodies can be reused if the SDK renews a rejected access token.
    body: Bytes,
    content_type: String,
    expected: Package,
}

impl PreparedUpload {
    pub fn read(path: &Path) -> Result<Self, SdkError> {
        if !path.is_absolute()
            || !path
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| extension.eq_ignore_ascii_case("crx"))
        {
            return Err(SdkError::InvalidArgument);
        }
        let file = open_regular_file(path).map_err(|_| SdkError::InvalidArgument)?;
        let size = file.metadata().map_err(|_| SdkError::StorageIoError)?.len();
        if size == 0 || size > MAX_CRX {
            return Err(SdkError::InvalidArgument);
        }

        let mut nonce = [0u8; 24];
        getrandom::fill(&mut nonce).map_err(|_| SdkError::CryptoError)?;
        let boundary = hex::encode(nonce);
        let prefix = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"extension.crx\"\r\nContent-Type: application/x-chrome-extension\r\n\r\n"
        );
        let suffix = format!("\r\n--{boundary}--\r\n");
        let mut bytes = Vec::with_capacity(prefix.len() + size as usize + suffix.len());
        bytes.extend_from_slice(prefix.as_bytes());
        file.take(size + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| SdkError::StorageIoError)?;
        let crx = &bytes[prefix.len()..];
        if crx.len() as u64 != size {
            return Err(SdkError::InvalidArgument);
        }
        let (crx_id, version) = verify_crx(crx).map_err(|_| SdkError::InvalidArgument)?;
        let expected = Package {
            crx_id,
            version,
            sha256: hex::encode(Sha256::digest(crx)),
        };
        bytes.extend_from_slice(suffix.as_bytes());
        Ok(Self {
            body: bytes.into(),
            content_type: format!("multipart/form-data; boundary={boundary}"),
            expected,
        })
    }
}

impl Catalog {
    async fn health(&self) -> Option<reqwest::Response> {
        let url = self.origin.join("/healthz").ok()?;
        self.client
            .get(url)
            .timeout(Duration::from_secs(3))
            .send()
            .await
            .ok()
            .filter(|reply| reply.status() == StatusCode::OK)
    }

    pub(crate) async fn api_reachable(&self) -> bool {
        self.health().await.is_some()
    }

    pub(crate) async fn check_server(&self) -> bool {
        let Some(mut reply) = self.health().await else {
            return false;
        };
        let mut body = Vec::new();
        loop {
            match reply.chunk().await {
                Ok(Some(chunk)) if body.len() + chunk.len() <= 4096 => {
                    body.extend_from_slice(&chunk)
                }
                Ok(None) => {
                    return serde_json::from_slice::<Value>(&body)
                        .is_ok_and(|value| value["status"] == "ok")
                }
                _ => return false,
            }
        }
    }

    pub fn new(origin: &str, root_pem: Option<&[u8]>) -> Result<Self, SdkError> {
        let origin = Url::parse(origin).map_err(|_| SdkError::InvalidArgument)?;
        if origin.scheme() != "https"
            || origin.host_str().is_none()
            || !origin.username().is_empty()
            || origin.password().is_some()
            || origin.path() != "/"
            || origin.query().is_some()
            || origin.fragment().is_some()
        {
            return Err(SdkError::InvalidArgument);
        }
        let mut builder = Client::builder()
            .https_only(true)
            .min_tls_version(reqwest::tls::Version::TLS_1_3)
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(15));
        if let Some(pem) = root_pem {
            let root =
                reqwest::Certificate::from_pem(pem).map_err(|_| SdkError::InvalidArgument)?;
            builder = builder.add_root_certificate(root);
        }
        let client = builder.build().map_err(|_| SdkError::Internal)?;
        Ok(Self { client, origin })
    }

    fn request(
        &self,
        method: Method,
        path: &str,
        access: Option<&str>,
    ) -> Result<RequestBuilder, SdkError> {
        let url = self.origin.join(path).map_err(|_| SdkError::Internal)?;
        let request = self
            .client
            .request(method, url)
            .header(header::CACHE_CONTROL, "no-store");
        Ok(match access {
            Some(token) => request.bearer_auth(token),
            None => request,
        })
    }

    pub async fn request_otp(&self, target: &str) -> Result<(), SdkError> {
        if target.trim().is_empty() || target.len() > 320 || target.contains('\0') {
            return Err(SdkError::InvalidArgument);
        }
        let request = self
            .request(Method::POST, "/api/v1/auth/otp", None)?
            .json(&json!({"target": target, "purpose": "login"}));
        expected(request, StatusCode::ACCEPTED).await?;
        Ok(())
    }

    pub async fn get_profile(&self, token: &str, id: Uuid) -> Result<CloudProfile, SdkError> {
        let path = format!("{PROFILES}/{}", valid_id(id)?);
        let profile: CloudProfile = response_json(
            self.request(Method::GET, &path, Some(token))?,
            StatusCode::OK,
        )
        .await?;
        if profile.id != id || !valid_name(&profile.name) {
            return Err(SdkError::Internal);
        }
        Ok(profile)
    }

    pub async fn delete_profile(&self, token: &str, id: Uuid) -> Result<(), SdkError> {
        let path = format!("{PROFILES}/{}", valid_id(id)?);
        expected(
            self.request(Method::DELETE, &path, Some(token))?,
            StatusCode::NO_CONTENT,
        )
        .await?;
        Ok(())
    }

    pub async fn list_templates(&self, token: &str) -> Result<Vec<Template>, SdkError> {
        let templates: Vec<Template> = response_json(
            self.request(Method::GET, TEMPLATES, Some(token))?,
            StatusCode::OK,
        )
        .await?;
        if templates
            .iter()
            .any(|template| template.id.is_nil() || !valid_name(&template.name))
        {
            return Err(SdkError::Internal);
        }
        Ok(templates)
    }

    pub async fn save_template(
        &self,
        token: &str,
        input: TemplateInput,
    ) -> Result<Template, SdkError> {
        if !valid_name(input.name.trim()) {
            return Err(SdkError::InvalidArgument);
        }
        let fingerprint =
            fingerprint_projection(input.fingerprint).map_err(|_| SdkError::InvalidArgument)?;
        let request = self
            .request(Method::POST, TEMPLATES, Some(token))?
            .json(&json!({"name": input.name, "fingerprint_json": fingerprint}));
        let template: Template = response_json(request, StatusCode::CREATED).await?;
        if template.id.is_nil() || !valid_name(&template.name) {
            return Err(SdkError::Internal);
        }
        Ok(template)
    }

    pub async fn generate_profile(
        &self,
        token: &str,
        platform: GeneratePlatform,
        template_id: Option<Uuid>,
    ) -> Result<Value, SdkError> {
        #[derive(Serialize)]
        struct Input {
            platform: GeneratePlatform,
            #[serde(skip_serializing_if = "Option::is_none")]
            template_id: Option<Uuid>,
        }
        let request = self
            .request(Method::POST, "/api/v1/profiles/generate", Some(token))?
            .json(&Input {
                platform,
                template_id: template_id.map(valid_id).transpose()?,
            });
        fingerprint_projection(response_json(request, StatusCode::OK).await?)
    }

    pub async fn list_packages(&self, token: &str) -> Result<Vec<Package>, SdkError> {
        let list: Vec<Package> = response_json(
            self.request(Method::GET, PACKAGES, Some(token))?,
            StatusCode::OK,
        )
        .await?;
        list.into_iter().map(Package::validate).collect()
    }

    pub async fn upload_package(
        &self,
        token: &str,
        upload: &PreparedUpload,
    ) -> Result<Package, SdkError> {
        let request = self
            .request(Method::POST, PACKAGES, Some(token))?
            .timeout(PUBLISH_TIMEOUT)
            .header(header::CONTENT_TYPE, &upload.content_type)
            .body(upload.body.clone());
        let package: Package = response_json(request, StatusCode::CREATED).await?;
        if package != upload.expected {
            return Err(SdkError::CryptoError);
        }
        Ok(package)
    }

    pub async fn favorite_extension(&self, token: &str, crx_id: &str) -> Result<Package, SdkError> {
        if !valid_crx_id(crx_id) {
            return Err(SdkError::InvalidArgument);
        }
        let request = self
            .request(Method::POST, "/api/v1/extensions/favorites", Some(token))?
            .timeout(PUBLISH_TIMEOUT)
            .json(&json!({"crx_id": crx_id}));
        let package: Package = response_json(request, StatusCode::CREATED).await?;
        if package.crx_id != crx_id {
            return Err(SdkError::Internal);
        }
        package.validate()
    }

    pub async fn list_extensions(
        &self,
        token: &str,
        profile_id: Option<Uuid>,
    ) -> Result<Vec<AssignmentItem>, SdkError> {
        let mut request = self.request(Method::GET, EXTENSIONS, Some(token))?;
        if let Some(id) = profile_id {
            request = request.query(&[("profile_id", valid_id(id)?)]);
        }
        let list: Vec<ItemResponse> = response_json(request, StatusCode::OK).await?;
        if let Some(profile) = profile_id {
            if list.iter().any(|item| {
                let assignment = &item.assignment;
                !assignment.enabled
                    || (assignment.scope == Scope::Profile
                        && assignment.target_profile_id != Some(profile))
            }) {
                return Err(SdkError::Internal);
            }
        }
        list.into_iter().map(AssignmentItem::try_from).collect()
    }

    pub async fn save_assignment(
        &self,
        token: &str,
        id: Option<Uuid>,
        input: AssignmentInput,
    ) -> Result<AssignmentItem, SdkError> {
        let assignment: Assignment = input.into();
        if !assignment.valid() {
            return Err(SdkError::InvalidArgument);
        }
        let (request, status) = match id {
            Some(id) => {
                let path = format!("{EXTENSIONS}/{}", valid_id(id)?);
                (
                    self.request(Method::PUT, &path, Some(token))?,
                    StatusCode::OK,
                )
            }
            None => (
                self.request(Method::POST, EXTENSIONS, Some(token))?,
                StatusCode::CREATED,
            ),
        };
        let response: ItemResponse = response_json(request.json(&assignment), status).await?;
        if id.is_some_and(|id| id != response.id)
            || !response.assignment.matches_request(&assignment)
        {
            return Err(SdkError::Internal);
        }
        response.try_into()
    }

    pub async fn delete_assignment(&self, token: &str, id: Uuid) -> Result<(), SdkError> {
        let path = format!("{EXTENSIONS}/{}", valid_id(id)?);
        expected(
            self.request(Method::DELETE, &path, Some(token))?,
            StatusCode::NO_CONTENT,
        )
        .await?;
        Ok(())
    }
}

fn network_error(error: reqwest::Error) -> SdkError {
    if error.is_timeout() {
        SdkError::HttpTimeout
    } else if error.is_connect() {
        SdkError::NetworkOffline
    } else {
        SdkError::Unavailable
    }
}

async fn body(mut response: Response, limit: usize) -> Result<Vec<u8>, SdkError> {
    if response
        .content_length()
        .is_some_and(|length| length > limit as u64)
    {
        return Err(SdkError::Internal);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(network_error)? {
        if chunk.len() > limit - bytes.len() {
            return Err(SdkError::Internal);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

async fn expected(request: RequestBuilder, status: StatusCode) -> Result<Response, SdkError> {
    let response = request.send().await.map_err(network_error)?;
    let received = response.status();
    if received == status {
        return Ok(response);
    }
    let error = match received {
        StatusCode::UNAUTHORIZED => {
            #[derive(Deserialize)]
            struct Fault {
                code: String,
            }
            let fault = body(response, 16 << 10)
                .await
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Fault>(&bytes).ok());
            if fault.is_some_and(|fault| fault.code == "refresh_token_revoked") {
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
    };
    Err(error)
}

async fn response_json<T: DeserializeOwned>(
    request: RequestBuilder,
    status: StatusCode,
) -> Result<T, SdkError> {
    let bytes = body(expected(request, status).await?, MAX_JSON).await?;
    serde_json::from_slice(&bytes).map_err(|_| SdkError::Internal)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cloud_profile_reply_projects_known_fields_even_when_server_sends_extras() {
        let id = Uuid::new_v4();
        let profile: CloudProfile = serde_json::from_value(json!({
            "id": id,
            "name": "Workspace",
            "bookmark_sync_mode": "account_shared",
            "has_proxy": true,
            "updated_at": "2026-12-02T12:00:00Z",
            "proxy": {"password": "secret"},
            "fingerprint_json": {
                "schema_version": 1,
                "platform": "macos",
                "user_agent": "Browser",
                "refresh_token": "secret",
                "graphics": {"webgl_vendor": "Vendor", "secret": "secret"},
                "client_hints": {"brands": [{"brand": "Browser", "version": "1", "token": "secret"}]}
            }
        })).unwrap();
        assert_eq!(
            serde_json::to_value(profile).unwrap(),
            json!({
                "id": id,
                "name": "Workspace",
                "bookmarkMode": "account_shared",
                "hasProxy": true,
                "updatedAt": "2026-12-02T12:00:00Z",
                "fingerprint": {
                    "schema_version": 1,
                    "platform": "macos",
                    "user_agent": "Browser",
                    "graphics": {"webgl_vendor": "Vendor"},
                    "client_hints": {"brands": [{"brand": "Browser", "version": "1"}]}
                }
            })
        );
        assert!(fingerprint_projection(json!({"schema_version": 2})).is_err());
        assert!(fingerprint_projection(json!({"schema_version": 1, "user_agent": {}})).is_err());
    }

    #[test]
    fn assignment_reply_never_contains_signed_download_or_other_fields() {
        let id = Uuid::new_v4();
        let profile = Uuid::new_v4();
        let crx = "a".repeat(32);
        let sha256 = "f".repeat(64);
        let response = serde_json::from_value::<ItemResponse>(json!({
            "id": id,
            "assignment": {
                "crx_id": crx,
                "version": "1.2",
                "scope": "profile",
                "target_profile_id": profile,
                "enabled": false,
                "auto_update": true,
                "account_secret": "secret"
            },
            "download": {
                "sha256": sha256,
                "download_url": "https://storage.invalid/object?Signature=secret",
                "expires_at": "2026-12-02T12:00:00Z"
            }
        }))
        .unwrap()
        .try_into();
        let assignment: AssignmentItem = response.unwrap();
        assert_eq!(
            serde_json::to_value(assignment).unwrap(),
            json!({
                "id": id,
                "crxId": crx,
                "version": "1.2",
                "scope": "profile",
                "targetProfileId": profile,
                "enabled": false,
                "autoUpdate": true,
                "sha256": sha256
            })
        );
    }

    #[test]
    fn assignment_input_requires_explicit_scope_and_target() {
        let mut input = json!({
            "crxId": "a".repeat(32), "version": "1", "scope": "global",
            "targetProfileId": null, "enabled": true, "autoUpdate": false
        });
        let assignment =
            |input| serde_json::from_value::<AssignmentInput>(input).map(Assignment::from);
        assert!(assignment(input.clone()).unwrap().valid());
        input["scope"] = json!("profile");
        assert!(!assignment(input.clone()).unwrap().valid());
        input["targetProfileId"] = json!(Uuid::new_v4());
        assert!(assignment(input.clone()).unwrap().valid());
        input.as_object_mut().unwrap().remove("targetProfileId");
        assert!(assignment(input).is_err());
    }

    #[test]
    fn assignment_accepts_resolved_package_upgrade_only_when_opted_in() {
        let mut requested = Assignment {
            crx_id: "a".repeat(32),
            version: "1.9".to_owned(),
            scope: Scope::Global,
            target_profile_id: None,
            enabled: true,
            auto_update: false,
        };
        let mut actual = requested.clone();
        actual.version = "1.10".to_owned();
        assert!(!actual.matches_request(&requested));
        requested.auto_update = true;
        actual.auto_update = true;
        assert!(actual.matches_request(&requested));
        actual.version = "1.8.999".to_owned();
        assert!(!actual.matches_request(&requested));
    }

    #[test]
    fn origin_rejects_cleartext_credentials_path_query_and_fragment() {
        for invalid in [
            "http://localhost:8080",
            "https://example.invalid/path",
            "https://user:secret@example.invalid",
            "https://example.invalid/?secret=1",
            "https://example.invalid/#secret",
        ] {
            assert!(matches!(
                Catalog::new(invalid, None),
                Err(SdkError::InvalidArgument)
            ));
        }
        assert!(Catalog::new("https://localhost:8443", None).is_ok());
    }
}
