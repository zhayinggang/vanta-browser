use crate::{rank, BookmarkNodeDto, BookmarkPatchOp, NodeType, RootKind, SdkError};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

pub(crate) fn uuid(value: &str) -> Result<Uuid, SdkError> {
    Uuid::parse_str(value).map_err(|_| SdkError::InvalidArgument)
}

fn normalize_id(id: &mut String) -> Result<(), SdkError> {
    let parsed = uuid(id)?;
    if parsed.is_nil() {
        return Err(SdkError::InvalidArgument);
    }
    *id = parsed.to_string();
    Ok(())
}

fn normalize_optional(id: &mut Option<String>) -> Result<(), SdkError> {
    if let Some(id) = id {
        normalize_id(id)?;
    }
    Ok(())
}

fn content_valid(kind: &NodeType, title: &str, url: Option<&str>) -> bool {
    title.chars().count() <= 4096
        && !title.contains('\0')
        && match kind {
            NodeType::Folder => url.is_none(),
            NodeType::Url => url.is_some_and(|url| !url.is_empty() && !url.contains('\0')),
        }
}

fn validate_node(node: &mut BookmarkNodeDto) -> Result<(), SdkError> {
    normalize_id(&mut node.node_uuid)?;
    normalize_optional(&mut node.parent_uuid)?;
    rank::decode(node.rank_key.as_bytes())?;
    if !content_valid(&node.node_type, &node.title, node.url.as_deref()) {
        return Err(SdkError::InvalidArgument);
    }
    Ok(())
}

impl BookmarkPatchOp {
    pub(crate) fn target(&self) -> &str {
        match self {
            Self::Create { node } => &node.node_uuid,
            Self::Update { node_uuid, .. }
            | Self::Move { node_uuid, .. }
            | Self::Delete { node_uuid }
            | Self::MoveBetween { node_uuid, .. } => node_uuid,
        }
    }

    pub(crate) fn destination(&self) -> Option<&str> {
        match self {
            Self::Create { node } => node.parent_uuid.as_deref(),
            Self::Move {
                new_parent_uuid, ..
            }
            | Self::MoveBetween {
                new_parent_uuid, ..
            } => Some(new_parent_uuid),
            _ => None,
        }
    }

    pub(crate) fn normalize(&mut self) -> Result<(), SdkError> {
        match self {
            Self::Create { node } => {
                validate_node(node)?;
                if node.parent_uuid.is_none() || node.root_kind.is_some() || node.is_deleted {
                    return Err(SdkError::InvalidArgument);
                }
            }
            Self::Update {
                node_uuid,
                title,
                url,
            } => {
                normalize_id(node_uuid)?;
                if title.chars().count() > 4096
                    || title.contains('\0')
                    || url
                        .as_ref()
                        .is_some_and(|url| url.is_empty() || url.contains('\0'))
                {
                    return Err(SdkError::InvalidArgument);
                }
            }
            Self::Move {
                node_uuid,
                new_parent_uuid,
                new_rank_key,
            } => {
                normalize_id(node_uuid)?;
                normalize_id(new_parent_uuid)?;
                rank::decode(new_rank_key.as_bytes())?;
            }
            Self::Delete { node_uuid } => normalize_id(node_uuid)?,
            Self::MoveBetween {
                node_uuid,
                new_parent_uuid,
                left_uuid,
                right_uuid,
            } => {
                normalize_id(node_uuid)?;
                normalize_id(new_parent_uuid)?;
                normalize_optional(left_uuid)?;
                normalize_optional(right_uuid)?;
                if left_uuid.as_ref() == Some(node_uuid)
                    || right_uuid.as_ref() == Some(node_uuid)
                    || (left_uuid.is_some() && left_uuid == right_uuid)
                {
                    return Err(SdkError::InvalidArgument);
                }
            }
        }
        Ok(())
    }
}

#[derive(Default)]
pub(crate) struct Tree(pub BTreeMap<String, BookmarkNodeDto>);

impl Tree {
    pub fn validated(nodes: &[BookmarkNodeDto]) -> Result<Self, SdkError> {
        let mut tree = Self::default();
        for mut node in nodes.iter().cloned() {
            validate_node(&mut node)?;
            if tree.0.insert(node.node_uuid.clone(), node).is_some() {
                return Err(SdkError::InvalidTree);
            }
        }
        Ok(tree)
    }

    pub fn sorted(mut nodes: Vec<BookmarkNodeDto>) -> Vec<BookmarkNodeDto> {
        nodes.sort_unstable_by(|a, b| {
            (&a.parent_uuid, &a.rank_key, &a.node_uuid).cmp(&(
                &b.parent_uuid,
                &b.rank_key,
                &b.node_uuid,
            ))
        });
        nodes
    }

    pub fn roots(&self) -> Result<[&BookmarkNodeDto; 2], SdkError> {
        let mut roots = [None, None];
        for node in self.0.values() {
            if let Some(kind) = &node.root_kind {
                let index = match kind {
                    RootKind::BookmarkBar => 0,
                    RootKind::Other => 1,
                };
                if node.is_deleted
                    || node.parent_uuid.is_some()
                    || node.node_type != NodeType::Folder
                    || roots[index].replace(node).is_some()
                {
                    return Err(SdkError::InvalidTree);
                }
            }
        }
        match roots {
            [Some(bar), Some(other)] => Ok([bar, other]),
            _ => Err(SdkError::InvalidTree),
        }
    }

    fn children(&self) -> HashMap<&str, Vec<&str>> {
        let mut children: HashMap<&str, Vec<&str>> = HashMap::new();
        for node in self.0.values().filter(|node| !node.is_deleted) {
            if let Some(parent) = &node.parent_uuid {
                children
                    .entry(parent.as_str())
                    .or_default()
                    .push(&node.node_uuid);
            }
        }
        children
    }

    pub fn validate_structure(&self) -> Result<(), SdkError> {
        let roots = self.roots()?;
        let children = self.children();
        let mut stack = vec![roots[0].node_uuid.as_str(), roots[1].node_uuid.as_str()];
        let mut reached = 0;
        while let Some(id) = stack.pop() {
            reached += 1;
            if let Some(nodes) = children.get(id) {
                if self.0[id].node_type != NodeType::Folder {
                    return Err(SdkError::InvalidTree);
                }
                stack.extend(nodes);
            }
        }
        if reached != self.0.values().filter(|node| !node.is_deleted).count() {
            return Err(SdkError::InvalidTree);
        }
        Ok(())
    }

    fn parent(&self, id: Option<&str>) -> Result<&BookmarkNodeDto, SdkError> {
        id.and_then(|id| self.0.get(id))
            .filter(|node| !node.is_deleted && node.node_type == NodeType::Folder)
            .ok_or(SdkError::InvalidTree)
    }

    /// Resolve an anchored move against the current siblings. When the gap is
    /// exhausted the provisional move is only for display until a rebalance.
    pub fn resolve(&self, op: &BookmarkPatchOp) -> Result<(BookmarkPatchOp, bool), SdkError> {
        let BookmarkPatchOp::MoveBetween {
            node_uuid,
            new_parent_uuid,
            left_uuid,
            right_uuid,
        } = op
        else {
            return Ok((op.clone(), false));
        };
        self.parent(Some(new_parent_uuid))?;
        let mut siblings: Vec<_> = self
            .0
            .values()
            .filter(|node| {
                !node.is_deleted
                    && &node.node_uuid != node_uuid
                    && node.parent_uuid.as_ref() == Some(new_parent_uuid)
            })
            .collect();
        siblings.sort_unstable_by_key(|node| (&node.rank_key, &node.node_uuid));
        let index = |anchor: &Option<String>| {
            anchor
                .as_ref()
                .and_then(|id| siblings.iter().position(|node| &node.node_uuid == id))
        };
        let position = match (index(left_uuid), index(right_uuid)) {
            (Some(left), _) => left + 1,
            (None, Some(right)) => right,
            (None, None) if left_uuid.is_none() && right_uuid.is_some() => 0,
            (None, None) => siblings.len(),
        };
        let left = position
            .checked_sub(1)
            .map(|i| siblings[i].rank_key.as_str());
        let right = siblings.get(position).map(|node| node.rank_key.as_str());
        let (new_rank_key, rebalance) =
            match rank::between(left.map(str::as_bytes), right.map(str::as_bytes)) {
                Ok(key) => (
                    String::from_utf8(key.to_vec()).map_err(|_| SdkError::Internal)?,
                    false,
                ),
                Err(SdkError::VersionConflict) => {
                    (left.or(right).ok_or(SdkError::Internal)?.to_owned(), true)
                }
                Err(error) => return Err(error),
            };
        Ok((
            BookmarkPatchOp::Move {
                node_uuid: node_uuid.clone(),
                new_parent_uuid: new_parent_uuid.clone(),
                new_rank_key,
            },
            rebalance,
        ))
    }

    pub fn apply(&mut self, op: &BookmarkPatchOp) -> Result<(), SdkError> {
        if let BookmarkPatchOp::Create { node } = op {
            self.parent(node.parent_uuid.as_deref())?;
            if self.0.contains_key(&node.node_uuid) {
                return Err(SdkError::InvalidTree);
            }
            self.0.insert(node.node_uuid.clone(), node.clone());
            return Ok(());
        }
        let id = op.target();
        let mut node = self
            .0
            .get(id)
            .filter(|node| node.root_kind.is_none())
            .cloned()
            .ok_or(SdkError::InvalidTree)?;
        match op {
            BookmarkPatchOp::Update { title, url, .. } => {
                self.parent(node.parent_uuid.as_deref())?;
                if !content_valid(&node.node_type, title, url.as_deref()) {
                    return Err(SdkError::InvalidTree);
                }
                node.title.clone_from(title);
                node.url.clone_from(url);
            }
            BookmarkPatchOp::Move {
                new_parent_uuid,
                new_rank_key,
                ..
            } => {
                let mut ancestor = Some(self.parent(Some(new_parent_uuid))?);
                while let Some(next) = ancestor {
                    if next.node_uuid == id {
                        return Err(SdkError::InvalidTree);
                    }
                    ancestor = next
                        .parent_uuid
                        .as_ref()
                        .and_then(|parent| self.0.get(parent));
                }
                node.parent_uuid = Some(new_parent_uuid.clone());
                node.rank_key.clone_from(new_rank_key);
            }
            BookmarkPatchOp::Delete { .. } => {
                if !node.is_deleted {
                    let children = self.children();
                    let mut stack = vec![id];
                    let mut deleted = Vec::new();
                    while let Some(id) = stack.pop() {
                        deleted.push(id.to_owned());
                        if let Some(nodes) = children.get(id) {
                            stack.extend(nodes);
                        }
                    }
                    for id in deleted {
                        self.0.get_mut(&id).ok_or(SdkError::InvalidTree)?.is_deleted = true;
                    }
                }
                return Ok(());
            }
            _ => return Err(SdkError::InvalidArgument),
        }
        node.is_deleted = false;
        self.0.insert(id.to_owned(), node);
        Ok(())
    }
}

pub(crate) fn replay_one(
    tree: &mut Tree,
    blocked: &mut HashSet<String>,
    op: &BookmarkPatchOp,
) -> Result<(BookmarkPatchOp, bool), SdkError> {
    let allowed =
        !blocked.contains(op.target()) && op.destination().is_none_or(|id| !blocked.contains(id));
    let result = if allowed {
        tree.resolve(op).and_then(|(resolved, rebalance)| {
            tree.apply(&resolved)?;
            Ok((resolved, rebalance))
        })
    } else {
        Err(SdkError::InvalidTree)
    };
    if result.is_err() {
        blocked.insert(op.target().to_owned());
    }
    result
}

/// POST creates carry only the writable draft. Other variants already match OpenAPI.
pub(crate) fn push_request(
    scope_id: Uuid,
    batch_id: Uuid,
    base_version: i64,
    ops: &[BookmarkPatchOp],
) -> Result<Vec<u8>, SdkError> {
    #[derive(Serialize)]
    struct Draft<'a> {
        node_uuid: &'a str,
        parent_uuid: &'a Option<String>,
        node_type: &'a NodeType,
        title: &'a str,
        url: &'a Option<String>,
        rank_key: &'a str,
    }
    #[derive(Serialize)]
    #[serde(untagged)]
    enum Operation<'a> {
        Create { op: &'static str, node: Draft<'a> },
        Patch(&'a BookmarkPatchOp),
    }
    #[derive(Serialize)]
    struct Push<'a> {
        scope_id: Uuid,
        batch_id: Uuid,
        base_version: i64,
        ops: Vec<Operation<'a>>,
    }
    let ops = ops
        .iter()
        .map(|op| match op {
            BookmarkPatchOp::Create { node } => Operation::Create {
                op: "create",
                node: Draft {
                    node_uuid: &node.node_uuid,
                    parent_uuid: &node.parent_uuid,
                    node_type: &node.node_type,
                    title: &node.title,
                    url: &node.url,
                    rank_key: &node.rank_key,
                },
            },
            _ => Operation::Patch(op),
        })
        .collect();
    serde_json::to_vec(&Push {
        scope_id,
        batch_id,
        base_version,
        ops,
    })
    .map_err(|_| SdkError::InvalidArgument)
}
