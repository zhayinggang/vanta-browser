mod crx;

use crate::{
    bookmark::uuid,
    lifecycle::Binding,
    store::{now_ms, BookmarkStore},
    transport::{api_error, network_error, rfc3339_ms, transient, AccountTransport},
    ExtensionItem, ExtensionScope, SdkError,
};
use reqwest::{header, StatusCode};
use ring::digest;
use rusqlite::{params, OptionalExtension};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, HashMap},
    fs::{self, File},
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tempfile::{NamedTempFile, TempPath};
use tokio::{io::AsyncWriteExt, sync::watch};
use url::Url;
use uuid::Uuid;

const EXTENSIONS: &str = "/api/v1/extensions";

type PackageResult = Result<String, SdkError>;
type RequestKey = (Binding, String, String);

pub(crate) struct Extensions {
    api: AccountTransport,
    store: Arc<BookmarkStore>,
    root: PathBuf,
    origin_directory: PathBuf,
    in_flight: Mutex<HashMap<RequestKey, watch::Receiver<Option<PackageResult>>>>,
}

#[derive(Deserialize)]
struct Item {
    id: Uuid,
    assignment: Assignment,
    download: Download,
}

#[derive(Deserialize)]
struct Assignment {
    crx_id: String,
    version: String,
    scope: ExtensionScope,
    target_profile_id: Option<Uuid>,
    enabled: bool,
    auto_update: bool,
}

#[derive(Deserialize)]
struct Download {
    download_url: String,
    expires_at: String,
    sha256: String,
}

impl Download {
    fn url(&self) -> Result<Url, SdkError> {
        let url = Url::parse(&self.download_url).map_err(|_| SdkError::CryptoError)?;
        if url.scheme() != "https"
            || url.host().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
        {
            return Err(SdkError::CryptoError);
        }
        Ok(url)
    }

    fn validate(&self) -> Result<i64, SdkError> {
        self.url()?;
        if !crx::valid_digest(&self.sha256) {
            return Err(SdkError::CryptoError);
        }
        rfc3339_ms(&self.expires_at)
    }
}

impl Item {
    fn validate(&self) -> Result<(), SdkError> {
        let assignment = &self.assignment;
        if self.id.is_nil()
            || !crx::valid_id(&assignment.crx_id)
            || !crx::valid_version(&assignment.version)
            || match assignment.scope {
                ExtensionScope::Global => assignment.target_profile_id.is_some(),
                ExtensionScope::Profile => {
                    assignment.target_profile_id.is_none_or(|id| id.is_nil())
                }
            }
        {
            return Err(SdkError::CryptoError);
        }
        self.download.validate()?;
        Ok(())
    }

    fn into_dto(self) -> Result<ExtensionItem, SdkError> {
        Ok(ExtensionItem {
            id: self.id.to_string(),
            crx_id: self.assignment.crx_id,
            version: self.assignment.version,
            sha256: self.download.sha256,
            scope: self.assignment.scope,
            target_profile_id: self.assignment.target_profile_id.map(|id| id.to_string()),
            enabled: self.assignment.enabled,
            auto_update: self.assignment.auto_update,
            download_url: self.download.download_url,
            expires_at_ms: rfc3339_ms(&self.download.expires_at)?,
        })
    }
}

impl Extensions {
    pub(crate) fn new(api: AccountTransport, store: Arc<BookmarkStore>, database: PathBuf) -> Self {
        let mut name = database.into_os_string();
        name.push(".crx-cache");
        let root = PathBuf::from(name);
        let origin_hash = digest::digest(&digest::SHA256, api.origin_key().as_bytes());
        let origin_directory = root.join(crx::hex(origin_hash.as_ref()));
        Self {
            api,
            store,
            root,
            origin_directory,
            in_flight: Mutex::new(HashMap::new()),
        }
    }

    async fn items(&self, binding: Binding, profile: Option<Uuid>) -> Result<Vec<Item>, SdkError> {
        let mut url = self.api.endpoint(EXTENSIONS)?;
        if let Some(id) = profile {
            url.query_pairs_mut()
                .append_pair("profile_id", &id.to_string());
        }
        let request = self
            .api
            .client
            .get(url)
            .header(header::CACHE_CONTROL, "no-store");
        let items: Vec<Item> = self.api.json(binding, request, StatusCode::OK).await?;
        for item in &items {
            item.validate()?;
        }
        Ok(items)
    }

    pub(crate) async fn list(
        &self,
        binding: Binding,
        profile_id: String,
    ) -> Result<Vec<ExtensionItem>, SdkError> {
        let profile = uuid(&profile_id)?;
        if profile.is_nil() {
            return Err(SdkError::InvalidArgument);
        }
        let mut effective: BTreeMap<String, Item> = BTreeMap::new();
        for item in self.items(binding, Some(profile)).await? {
            let assignment = &item.assignment;
            if assignment.scope == ExtensionScope::Profile
                && assignment.target_profile_id != Some(profile)
            {
                continue;
            }
            let existing = effective.get(&assignment.crx_id);
            if let Some(existing) = existing {
                if existing.assignment.scope == assignment.scope {
                    return Err(SdkError::Internal);
                }
                if assignment.scope == ExtensionScope::Global {
                    continue;
                }
            }
            effective.insert(assignment.crx_id.clone(), item);
        }
        effective
            .into_values()
            .filter(|item| item.assignment.enabled)
            .map(Item::into_dto)
            .collect()
    }

    pub(crate) async fn ensure(
        self: &Arc<Self>,
        binding: Binding,
        id: String,
        version: String,
    ) -> PackageResult {
        if !crx::valid_id(&id) || !crx::valid_version(&version) {
            return Err(SdkError::InvalidArgument);
        }
        self.api.check(binding)?;
        let key = (binding, id, version);
        let mut receiver = {
            let mut flights = self.in_flight.lock().map_err(|_| SdkError::Internal)?;
            if let Some(receiver) = flights.get(&key) {
                receiver.clone()
            } else {
                let (reply, receiver) = watch::channel(None);
                flights.insert(key.clone(), receiver.clone());
                let cache = self.clone();
                tokio::spawn(async move {
                    let result = cache.fetch(binding, &key.1, &key.2).await;
                    if let Ok(mut flights) = cache.in_flight.lock() {
                        flights.remove(&key);
                    }
                    reply.send_replace(Some(result));
                });
                receiver
            }
        };
        let result = receiver
            .wait_for(Option::is_some)
            .await
            .map_err(|_| SdkError::Internal)?;
        self.api.check(binding)?;
        result.as_ref().cloned().ok_or(SdkError::Internal)?
    }

    async fn fetch(&self, binding: Binding, id: &str, version: &str) -> PackageResult {
        let items = match self.items(binding, None).await {
            Ok(items) => items,
            Err(error) if transient(error) => {
                return self.cached(binding, id, version, error).await
            }
            Err(error) => return Err(error),
        };
        let mut matching = items.iter().filter(|item| {
            item.assignment.enabled
                && item.assignment.crx_id == id
                && item.assignment.version == version
        });
        let item = matching.next().ok_or(SdkError::NotFound)?;
        let hash = &item.download.sha256;
        if matching.any(|item| item.download.sha256 != *hash) {
            return Err(SdkError::CryptoError);
        }
        let target = self.path(binding, hash)?;
        match self
            .inspect(binding, id, version, hash, target.clone())
            .await
        {
            Ok(true) => return self.publish(binding, id, version, hash, target, None).await,
            Ok(false) | Err(SdkError::CryptoError) => {}
            Err(error) => return Err(error),
        }

        let url = self
            .api
            .endpoint(&format!("{EXTENSIONS}/{}/download", item.id))?;
        let request = self
            .api
            .client
            .get(url)
            .header(header::CACHE_CONTROL, "no-store");
        let download: Download = self.api.json(binding, request, StatusCode::OK).await?;
        if download.validate()? <= now_ms() {
            return Err(SdkError::Unavailable);
        }
        // An assignment can change between listing and signing the download.
        if download.sha256 != *hash {
            return Err(SdkError::VersionConflict);
        }
        let staged = self
            .download(binding, download.url()?, id, version, hash)
            .await?;
        self.publish(binding, id, version, hash, target, Some(staged))
            .await
    }

    fn path(&self, binding: Binding, hash: &str) -> Result<PathBuf, SdkError> {
        if !crx::valid_digest(hash) {
            return Err(SdkError::CryptoError);
        }
        Ok(self
            .origin_directory
            .join(binding.session.user_id.to_string())
            .join(format!("{hash}.crx")))
    }

    async fn cached(
        &self,
        binding: Binding,
        id: &str,
        version: &str,
        unavailable: SdkError,
    ) -> PackageResult {
        let store = self.store.clone();
        let origin = self.api.origin_key();
        let account = binding.session.user_id.to_string();
        let keys = (id.to_owned(), version.to_owned());
        let hash: String = self.api.blocking(binding, move || {
            store.read(|tx| {
                tx.query_row("SELECT digest FROM crx_cache WHERE origin=?1 AND account=?2 AND crx_id=?3 AND version=?4",
                    params![origin, account, keys.0, keys.1], |row| row.get(0)).optional()?.ok_or(unavailable)
            })
        }).await?;
        let path = self.path(binding, &hash)?;
        if !self
            .inspect(binding, id, version, &hash, path.clone())
            .await?
        {
            return Err(unavailable);
        }
        path_string(path)
    }

    async fn inspect(
        &self,
        binding: Binding,
        id: &str,
        version: &str,
        hash: &str,
        path: PathBuf,
    ) -> Result<bool, SdkError> {
        let root = self.root.clone();
        let origin = self.origin_directory.clone();
        let (id, version, hash) = (id.to_owned(), version.to_owned(), hash.to_owned());
        self.api
            .blocking(binding, move || {
                let directory = path.parent().ok_or(SdkError::StorageIoError)?;
                for component in [&*root, &*origin, directory] {
                    if !safe_directory(component)? {
                        return Ok(false);
                    }
                }
                match fs::symlink_metadata(&path) {
                    Ok(meta) if !meta.is_file() => return Err(SdkError::CryptoError),
                    Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
                    Err(_) => return Err(SdkError::StorageIoError),
                    Ok(_) => {}
                }
                crx::verify(
                    &mut File::open(path).map_err(|_| SdkError::StorageIoError)?,
                    &id,
                    &version,
                    &hash,
                )?;
                Ok(true)
            })
            .await
    }

    async fn download(
        &self,
        binding: Binding,
        url: Url,
        id: &str,
        version: &str,
        hash: &str,
    ) -> Result<TempPath, SdkError> {
        let root = self.root.clone();
        let origin = self.origin_directory.clone();
        let account = origin.join(binding.session.user_id.to_string());
        let temporary = self
            .api
            .blocking(binding, move || {
                for dir in [&*root, &*origin, &*account] {
                    create_directory(dir)?;
                }
                NamedTempFile::new_in(account).map_err(|_| SdkError::StorageIoError)
            })
            .await?;
        let (file, temp) = temporary.into_parts();
        let mut file = tokio::fs::File::from_std(file);
        self.api
            .network(binding, async {
                // The signed URL carries all CDN authorization. Keep the API bearer scoped to the API.
                let mut response = self
                    .api
                    .client
                    .get(url)
                    .timeout(Duration::from_secs(120))
                    .header(header::CACHE_CONTROL, "no-store")
                    .send()
                    .await
                    .map_err(network_error)?;
                if response.status() != StatusCode::OK {
                    let error = api_error(response).await;
                    return Err(
                        if error == SdkError::Unauthorized || error == SdkError::RefreshTokenRevoked
                        {
                            SdkError::Forbidden
                        } else {
                            error
                        },
                    );
                }
                if response
                    .content_length()
                    .is_some_and(|length| length > crx::MAX_PACKAGE)
                {
                    return Err(SdkError::CryptoError);
                }
                let mut size = 0_u64;
                while let Some(part) = response.chunk().await.map_err(network_error)? {
                    size += part.len() as u64;
                    if size > crx::MAX_PACKAGE {
                        return Err(SdkError::CryptoError);
                    }
                    file.write_all(&part)
                        .await
                        .map_err(|_| SdkError::StorageIoError)?;
                }
                file.flush().await.map_err(|_| SdkError::StorageIoError)?;
                file.sync_all().await.map_err(|_| SdkError::StorageIoError)
            })
            .await?;
        let mut file = file.into_std().await;
        let (id, version, hash) = (id.to_owned(), version.to_owned(), hash.to_owned());
        self.api
            .blocking(binding, move || {
                crx::verify(&mut file, &id, &version, &hash)?;
                drop(file);
                Ok(temp)
            })
            .await
    }

    async fn publish(
        &self,
        binding: Binding,
        id: &str,
        version: &str,
        hash: &str,
        target: PathBuf,
        staged: Option<TempPath>,
    ) -> PackageResult {
        let store = self.store.clone();
        let origin = self.api.origin_key();
        let account = binding.session.user_id.to_string();
        let (id, version, hash) = (id.to_owned(), version.to_owned(), hash.to_owned());
        self.api.commit(binding, move || {
            if let Some(staged) = staged {
                staged.persist(&target).map_err(|_| SdkError::StorageIoError)?;
                #[cfg(unix)]
                File::open(target.parent().ok_or(SdkError::StorageIoError)?)
                    .and_then(|dir| dir.sync_all()).map_err(|_| SdkError::StorageIoError)?;
            }
            store.write(|tx| {
                tx.execute("INSERT INTO crx_cache(origin,account,crx_id,version,digest) VALUES (?1,?2,?3,?4,?5)
                    ON CONFLICT(origin,account,crx_id,version) DO UPDATE SET digest=excluded.digest",
                    params![origin, account, id, version, hash])?;
                Ok(())
            })?;
            path_string(target)
        }).await
    }
}

fn path_string(path: PathBuf) -> PackageResult {
    path.into_os_string()
        .into_string()
        .map_err(|_| SdkError::StorageIoError)
}

fn safe_directory(path: &Path) -> Result<bool, SdkError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => Ok(true),
        Ok(_) => Err(SdkError::StorageIoError),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(_) => Err(SdkError::StorageIoError),
    }
}

fn create_directory(path: &Path) -> Result<(), SdkError> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    match builder.create(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::AlreadyExists && safe_directory(path)? => Ok(()),
        Err(_) => Err(SdkError::StorageIoError),
    }
}
