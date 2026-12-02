use crate::{
    store::{BatchKind, FrozenBatch},
    BookmarkDelta, BookmarkNodeDto, NodeType, RootKind, SdkError,
};
use reqwest::{Client, Response, StatusCode};
use serde::Deserialize;
use time::{format_description::well_known::Rfc3339, OffsetDateTime};
use url::Url;
use uuid::Uuid;

#[derive(Clone)]
pub(super) struct BookmarkHttp {
    client: Client,
    sync_url: Url,
    rebalance_url: Url,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Mode {
    Full,
    Delta,
}

#[derive(Deserialize)]
struct Pull {
    scope_id: Uuid,
    mode: Mode,
    sync_version: i64,
    nodes: Vec<WireNode>,
}

#[derive(Deserialize)]
struct WireNode {
    node_uuid: String,
    parent_uuid: Option<String>,
    root_kind: Option<RootKind>,
    node_type: NodeType,
    title: String,
    url: Option<String>,
    rank_key: String,
    is_deleted: bool,
    version: i64,
    created_at: String,
    updated_at: String,
}

impl TryFrom<WireNode> for BookmarkNodeDto {
    type Error = SdkError;

    fn try_from(node: WireNode) -> Result<Self, SdkError> {
        fn millis(timestamp: &str) -> Result<i64, SdkError> {
            let time =
                OffsetDateTime::parse(timestamp, &Rfc3339).map_err(|_| SdkError::Internal)?;
            i64::try_from(time.unix_timestamp_nanos().div_euclid(1_000_000))
                .map_err(|_| SdkError::Internal)
        }
        Ok(Self {
            node_uuid: node.node_uuid,
            parent_uuid: node.parent_uuid,
            root_kind: node.root_kind,
            node_type: node.node_type,
            title: node.title,
            url: node.url,
            rank_key: node.rank_key,
            is_deleted: node.is_deleted,
            version: node.version,
            created_at_ms: millis(&node.created_at)?,
            updated_at_ms: millis(&node.updated_at)?,
        })
    }
}

#[derive(Deserialize)]
pub(super) struct Ack {
    pub batch_id: Uuid,
    pub new_version: i64,
    pub applied_count: u32,
    pub conflicts_resolved: u32,
}

pub(super) enum Mutation {
    Accepted(Ack),
    InvalidTree,
}

#[derive(Deserialize)]
struct Fault {
    code: String,
}

fn network_error(error: reqwest::Error) -> SdkError {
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

async fn fault(response: Response) -> (SdkError, bool) {
    let status = response.status();
    // Only explicit protocol errors prove that a previously frozen request
    // was rejected. An unexpected response must leave its journal intact.
    let code = match status {
        StatusCode::UNAUTHORIZED | StatusCode::CONFLICT | StatusCode::GONE => {
            response.json::<Fault>().await.ok().map(|fault| fault.code)
        }
        _ => None,
    };
    let error = match (status, code.as_deref()) {
        (StatusCode::UNAUTHORIZED, Some("refresh_token_revoked")) => SdkError::RefreshTokenRevoked,
        (StatusCode::UNAUTHORIZED, _) => SdkError::Unauthorized,
        (StatusCode::CONFLICT, Some("version_conflict")) => SdkError::VersionConflict,
        (StatusCode::GONE, Some("snapshot_required")) => SdkError::SnapshotRequired,
        (StatusCode::CONFLICT, Some("invalid_tree" | "batch_id_reused")) => SdkError::InvalidTree,
        (StatusCode::BAD_REQUEST, _) => SdkError::InvalidArgument,
        (StatusCode::FORBIDDEN, _) => SdkError::Forbidden,
        (StatusCode::NOT_FOUND, _) => SdkError::NotFound,
        (StatusCode::NOT_IMPLEMENTED, _) => SdkError::NotReady,
        (StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE, _) => {
            SdkError::Unavailable
        }
        _ => SdkError::Internal,
    };
    (
        error,
        status == StatusCode::CONFLICT && code.as_deref() == Some("invalid_tree"),
    )
}

impl BookmarkHttp {
    pub fn new(client: Client, origin: &Url) -> Result<Self, SdkError> {
        Ok(Self {
            client,
            sync_url: origin
                .join("/api/v1/bookmarks/sync")
                .map_err(|_| SdkError::Internal)?,
            rebalance_url: origin
                .join("/api/v1/bookmarks/rebalance")
                .map_err(|_| SdkError::Internal)?,
        })
    }

    pub async fn pull(
        &self,
        token: String,
        scope: Uuid,
        since: i64,
    ) -> Result<BookmarkDelta, SdkError> {
        let mut url = self.sync_url.clone();
        url.query_pairs_mut()
            .append_pair("scope_id", &scope.to_string())
            .append_pair("since_version", &since.to_string());
        let response = self
            .client
            .get(url)
            .bearer_auth(token)
            .send()
            .await
            .map_err(network_error)?;
        if response.status() != StatusCode::OK {
            return Err(fault(response).await.0);
        }
        let pull: Pull = response.json().await.map_err(network_error)?;
        let full = matches!(pull.mode, Mode::Full);
        if pull.scope_id != scope || full != (since == 0) {
            return Err(SdkError::Internal);
        }
        Ok(BookmarkDelta {
            full,
            version: pull.sync_version,
            nodes: pull
                .nodes
                .into_iter()
                .map(BookmarkNodeDto::try_from)
                .collect::<Result<_, _>>()?,
        })
    }

    pub async fn post(&self, token: String, batch: &FrozenBatch) -> Result<Mutation, SdkError> {
        let url = match batch.kind {
            BatchKind::Push => &self.sync_url,
            BatchKind::Rebalance => &self.rebalance_url,
        };
        let response = self
            .client
            .post(url.clone())
            .bearer_auth(token)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(batch.request.clone())
            .send()
            .await
            .map_err(network_error)?;
        if response.status() != StatusCode::OK {
            let (error, invalid_tree) = fault(response).await;
            return if invalid_tree {
                Ok(Mutation::InvalidTree)
            } else {
                Err(error)
            };
        }
        let ack: Ack = response.json().await.map_err(network_error)?;
        if ack.batch_id != batch.id
            || ack.new_version < batch.base_version
            || ack.new_version > batch.base_version.saturating_add(1)
        {
            return Err(SdkError::Internal);
        }
        Ok(Mutation::Accepted(ack))
    }
}
