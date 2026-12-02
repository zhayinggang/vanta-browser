use crate::{
    bookmark::uuid,
    lifecycle::Binding,
    store::BookmarkStore,
    transport::{transient, AccountTransport},
    BookmarkSyncMode, ProfileRuntimeConfig, ProfileSummary, ProxyConfig, SdkError,
    UpsertProfileReq,
};
use reqwest::{header, StatusCode};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::HashSet, sync::Arc};
use tokio::sync::Mutex;
use uuid::Uuid;

const PROFILES: &str = "/api/v1/profiles";

pub(crate) struct Profiles {
    api: AccountTransport,
    store: Arc<BookmarkStore>,
    catalogue: Mutex<()>,
}

#[derive(Deserialize)]
struct Summary {
    id: Uuid,
    name: String,
    bookmark_sync_mode: BookmarkSyncMode,
}

impl Summary {
    fn into_dto(self) -> Result<ProfileSummary, SdkError> {
        if self.id.is_nil() || !valid_name(&self.name) {
            return Err(SdkError::Internal);
        }
        Ok(ProfileSummary {
            id: self.id.to_string(),
            name: self.name,
            bookmark_sync_mode: self.bookmark_sync_mode,
        })
    }
}

#[derive(Deserialize)]
struct Runtime {
    profile: RuntimeProfile,
    proxy: Option<ProxyConfig>,
}

#[derive(Deserialize)]
struct RuntimeProfile {
    #[serde(flatten)]
    summary: Summary,
    fingerprint_json: Value,
    has_proxy: bool,
}

#[derive(Serialize)]
struct Write<'a> {
    name: &'a str,
    fingerprint_json: Value,
    bookmark_sync_mode: &'a BookmarkSyncMode,
    proxy: &'a Option<ProxyConfig>,
}

impl Profiles {
    pub(crate) fn new(api: AccountTransport, store: Arc<BookmarkStore>) -> Self {
        Self {
            api,
            store,
            catalogue: Mutex::new(()),
        }
    }

    pub(crate) async fn list(&self, binding: Binding) -> Result<Vec<ProfileSummary>, SdkError> {
        let _catalogue = self.catalogue.lock().await;
        let request = self.api.client.get(self.api.endpoint(PROFILES)?);
        let remote: Result<Vec<Summary>, SdkError> =
            self.api.json(binding, request, StatusCode::OK).await;
        let store = self.store.clone();
        let origin = self.api.origin_key();
        let account = binding.session.user_id.to_string();
        match remote {
            Ok(items) => {
                let profiles: Vec<_> = items
                    .into_iter()
                    .map(Summary::into_dto)
                    .collect::<Result<_, _>>()?;
                let mut ids = HashSet::new();
                if !profiles
                    .iter()
                    .all(|summary| ids.insert(summary.id.as_str()))
                {
                    return Err(SdkError::Internal);
                }
                self.api
                    .commit(binding, move || {
                        store.write(|tx| put(tx, &origin, &account, &profiles))?;
                        Ok(profiles)
                    })
                    .await
            }
            Err(error) if transient(error) => {
                self.api
                    .blocking(binding, move || {
                        store.read(|tx| cached(tx, &origin, &account))?.ok_or(error)
                    })
                    .await
            }
            Err(error) => Err(error),
        }
    }

    pub(crate) async fn runtime(
        &self,
        binding: Binding,
        profile_id: String,
    ) -> Result<ProfileRuntimeConfig, SdkError> {
        let id = uuid(&profile_id)?;
        if id.is_nil() {
            return Err(SdkError::InvalidArgument);
        }
        let url = self.api.endpoint(&format!("{PROFILES}/{id}/runtime"))?;
        let request = self
            .api
            .client
            .get(url)
            .header(header::CACHE_CONTROL, "no-store");
        let result: Runtime = self.api.json(binding, request, StatusCode::OK).await?;
        if result.profile.summary.id != id
            || !result.profile.fingerprint_json.is_object()
            || result.profile.has_proxy != result.proxy.is_some()
            || result
                .proxy
                .as_ref()
                .is_some_and(|proxy| !valid_proxy(proxy))
        {
            return Err(SdkError::Internal);
        }
        Ok(ProfileRuntimeConfig {
            profile: result.profile.summary.into_dto()?,
            fingerprint_json: result.profile.fingerprint_json.to_string(),
            proxy: result.proxy,
        })
    }

    pub(crate) async fn save(
        &self,
        binding: Binding,
        req: UpsertProfileReq,
    ) -> Result<ProfileSummary, SdkError> {
        let id = req.id.as_deref().map(uuid).transpose()?;
        let fingerprint = serde_json::from_str::<Value>(&req.fingerprint_json)
            .map_err(|_| SdkError::InvalidArgument)?;
        if id.is_some_and(|id| id.is_nil())
            || !valid_name(&req.name)
            || !fingerprint.is_object()
            || req.proxy.as_ref().is_some_and(|proxy| !valid_proxy(proxy))
        {
            return Err(SdkError::InvalidArgument);
        }
        let _catalogue = self.catalogue.lock().await;
        let (request, expected) = if let Some(id) = id {
            (
                self.api
                    .client
                    .put(self.api.endpoint(&format!("{PROFILES}/{id}"))?),
                StatusCode::OK,
            )
        } else {
            (
                self.api.client.post(self.api.endpoint(PROFILES)?),
                StatusCode::CREATED,
            )
        };
        let request = request
            .header(header::CACHE_CONTROL, "no-store")
            .json(&Write {
                name: &req.name,
                fingerprint_json: fingerprint,
                bookmark_sync_mode: &req.bookmark_sync_mode,
                proxy: &req.proxy,
            });
        let summary: Summary = self.api.json(binding, request, expected).await?;
        if id.is_some_and(|id| id != summary.id) {
            return Err(SdkError::Internal);
        }
        let summary = summary.into_dto()?;
        let store = self.store.clone();
        let origin = self.api.origin_key();
        let account = binding.session.user_id.to_string();
        self.api
            .commit(binding, move || {
                store.write(|tx| {
                    let mut profiles = cached(tx, &origin, &account)?.unwrap_or_default();
                    if let Some(existing) = profiles.iter_mut().find(|item| item.id == summary.id) {
                        existing.clone_from(&summary);
                    } else {
                        profiles.push(summary.clone());
                    }
                    put(tx, &origin, &account, &profiles)
                })?;
                Ok(summary)
            })
            .await
    }
}

fn valid_name(name: &str) -> bool {
    !name.trim().is_empty() && name.chars().count() <= 128 && !name.contains('\0')
}

fn valid_proxy(proxy: &ProxyConfig) -> bool {
    proxy.port != 0
        && !proxy.host.is_empty()
        && !proxy
            .host
            .chars()
            .any(|c| c.is_control() || c.is_whitespace())
}

fn cached(
    tx: &Connection,
    origin: &str,
    account: &str,
) -> Result<Option<Vec<ProfileSummary>>, SdkError> {
    tx.query_row(
        "SELECT summaries FROM profile_cache WHERE origin=?1 AND account=?2",
        params![origin, account],
        |row| row.get::<_, String>(0),
    )
    .optional()?
    .map(|json| serde_json::from_str(&json).map_err(|_| SdkError::StorageIoError))
    .transpose()
}

fn put(
    tx: &Connection,
    origin: &str,
    account: &str,
    profiles: &[ProfileSummary],
) -> Result<(), SdkError> {
    let json = serde_json::to_string(profiles).map_err(|_| SdkError::StorageIoError)?;
    tx.execute(
        "INSERT INTO profile_cache(origin,account,summaries) VALUES (?1,?2,?3)
        ON CONFLICT(origin,account) DO UPDATE SET summaries=excluded.summaries",
        params![origin, account, json],
    )?;
    Ok(())
}
