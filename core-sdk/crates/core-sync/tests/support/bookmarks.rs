use uuid::Uuid;
use vanta_core::{BookmarkDelta, BookmarkNodeDto, BookmarkPatchOp, NodeType, RootKind};

pub fn id(number: u128) -> Uuid {
    Uuid::from_u128(0x70000000_0000_4000_8000_000000000000 + number)
}

pub fn rank(number: u64) -> String {
    format!("{number:016}")
}

pub fn root(number: u128, kind: RootKind) -> BookmarkNodeDto {
    BookmarkNodeDto {
        node_uuid: id(number).to_string(),
        parent_uuid: None,
        title: match kind {
            RootKind::BookmarkBar => "bar",
            RootKind::Other => "other",
        }
        .into(),
        rank_key: rank(number as u64),
        root_kind: Some(kind),
        node_type: NodeType::Folder,
        url: None,
        is_deleted: false,
        version: 1,
        created_at_ms: 1_700_000_000_000,
        updated_at_ms: 1_700_000_000_000,
    }
}

pub fn node(
    number: u128,
    parent: u128,
    order: u64,
    title: &str,
    kind: NodeType,
) -> BookmarkNodeDto {
    BookmarkNodeDto {
        node_uuid: id(number).to_string(),
        parent_uuid: Some(id(parent).to_string()),
        root_kind: None,
        url: (kind == NodeType::Url).then(|| "https://example.test/".to_owned()),
        node_type: kind,
        title: title.into(),
        rank_key: rank(order),
        is_deleted: false,
        version: 1,
        created_at_ms: 1_700_000_000_000,
        updated_at_ms: 1_700_000_000_000,
    }
}

pub fn roots() -> Vec<BookmarkNodeDto> {
    vec![root(1, RootKind::BookmarkBar), root(2, RootKind::Other)]
}

pub fn full(version: i64, extras: impl IntoIterator<Item = BookmarkNodeDto>) -> BookmarkDelta {
    let mut nodes = roots();
    nodes.extend(extras);
    BookmarkDelta {
        full: true,
        version,
        nodes,
    }
}

pub fn update(number: u128, title: &str) -> BookmarkPatchOp {
    BookmarkPatchOp::Update {
        node_uuid: id(number).to_string(),
        title: title.into(),
        url: Some("https://example.test/".into()),
    }
}

pub fn move_to(number: u128, parent: u128, order: u64) -> BookmarkPatchOp {
    BookmarkPatchOp::Move {
        node_uuid: id(number).to_string(),
        new_parent_uuid: id(parent).to_string(),
        new_rank_key: rank(order),
    }
}
