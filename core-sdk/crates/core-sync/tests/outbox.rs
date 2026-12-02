#[path = "support/bookmarks.rs"]
mod bookmarks;

use bookmarks::*;
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::sync::{Arc, Barrier};
use uuid::Uuid;
use vanta_core::{
    store::{BatchKind, BookmarkScope, BookmarkStore},
    BookmarkDelta, BookmarkPatchOp, NodeType, SdkError,
};

fn delete(number: u128) -> BookmarkPatchOp {
    BookmarkPatchOp::Delete {
        node_uuid: id(number).to_string(),
    }
}

fn key() -> BookmarkScope {
    BookmarkScope {
        account: id(900_001),
        scope: Uuid::nil(),
    }
}

fn initialized(store: &BookmarkStore, key: BookmarkScope) {
    store
        .apply_pull(
            key,
            0,
            &full(1, [node(10, 1, 100, "original", NodeType::Url)]),
            100,
        )
        .unwrap();
}

fn body(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes).unwrap()
}

#[test]
fn commits_raw_and_local_projection_atomically_and_preserves_scope_on_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sync.db");
    let a = key();
    let b = BookmarkScope {
        account: id(900_002),
        ..a
    };
    let c = BookmarkScope {
        scope: id(950_000),
        ..a
    };
    let store = BookmarkStore::open(&path).unwrap();
    for scope in [a, b, c] {
        initialized(&store, scope);
    }
    store.enqueue_at(a, &[update(10, "local")], 1000).unwrap();
    assert_eq!(store.tree(a).unwrap()[2].title, "local");
    assert_eq!(store.tree(b).unwrap()[2].title, "original");
    assert_eq!(store.tree(c).unwrap()[2].title, "original");
    assert_eq!(store.applied_version(a).unwrap(), 1);

    let inspection = Connection::open(&path).unwrap();
    assert_eq!(
        inspection
            .query_row("PRAGMA journal_mode", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "wal"
    );
    inspection
        .execute_batch(
            "CREATE TRIGGER fail_second BEFORE INSERT ON outbox
        WHEN (SELECT count(*) FROM outbox) >= 2 BEGIN SELECT RAISE(ABORT, 'test'); END;",
        )
        .unwrap();
    assert_eq!(
        store.enqueue_at(a, &[update(10, "lost"), delete(10)], 1010),
        Err(SdkError::StorageIoError)
    );
    assert_eq!(store.tree(a).unwrap()[2].title, "local");
    drop(store);

    let store = BookmarkStore::open(&path).unwrap();
    assert_eq!(
        store
            .pending(a.account, a.scope)
            .unwrap()
            .into_iter()
            .map(|(_, op)| op)
            .collect::<Vec<_>>(),
        [update(10, "local")]
    );
    assert!(store.pending(b.account, b.scope).unwrap().is_empty());
    assert!(store.pending(c.account, c.scope).unwrap().is_empty());
    assert_eq!(store.tree(a).unwrap()[2].title, "local");
}

#[test]
fn wal_readers_keep_a_snapshot_during_a_write_and_parallel_enqueues_remain_fifo() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sync.db");
    let scope = key();
    let store = Arc::new(BookmarkStore::open(&path).unwrap());
    initialized(&store, scope);
    let writer = Connection::open(&path).unwrap();
    writer
        .execute_batch("BEGIN IMMEDIATE; UPDATE sync_state SET applied_version=2;")
        .unwrap();
    assert_eq!(store.applied_version(scope).unwrap(), 1);
    assert_eq!(store.tree(scope).unwrap().len(), 3);
    writer.execute_batch("ROLLBACK;").unwrap();

    let ready = Arc::new(Barrier::new(9));
    std::thread::scope(|threads| {
        for i in 0..8 {
            let (store, ready) = (store.clone(), ready.clone());
            threads.spawn(move || {
                ready.wait();
                store
                    .enqueue_at(
                        scope,
                        &[update(10, &format!("a{i}")), update(10, &format!("b{i}"))],
                        1000,
                    )
                    .unwrap();
            });
        }
        ready.wait();
    });
    let raw = store.pending(scope.account, scope.scope).unwrap();
    assert_eq!(raw.len(), 16);
    for pair in raw.chunks_exact(2) {
        assert_eq!(pair[1].0, pair[0].0 + 1);
        let [(_, BookmarkPatchOp::Update { title: first, .. }), (_, BookmarkPatchOp::Update { title: second, .. })] =
            pair
        else {
            panic!("expected adjacent updates")
        };
        assert!(first.starts_with('a') && second.starts_with('b'));
        assert_eq!(first[1..], second[1..]);
    }
}

#[test]
fn debounce_uses_last_edit_and_caps_a_continuous_stream_at_one_second() {
    let store = BookmarkStore::open(std::path::Path::new(":memory:")).unwrap();
    let scope = key();
    initialized(&store, scope);
    store.enqueue_at(scope, &[update(10, "one")], 1000).unwrap();
    assert!(store.freeze(scope, 1499, false).unwrap().is_none());
    store.enqueue_at(scope, &[update(10, "two")], 1400).unwrap();
    assert!(store.freeze(scope, 1500, false).unwrap().is_none());
    store
        .enqueue_at(scope, &[update(10, "three")], 1800)
        .unwrap();
    assert!(store.freeze(scope, 1999, false).unwrap().is_none());
    let batch = store.freeze(scope, 2000, false).unwrap().unwrap();
    assert_eq!(batch.members.len(), 3);
    assert_eq!(body(&batch.request)["ops"].as_array().unwrap().len(), 1);
    assert_eq!(body(&batch.request)["ops"][0]["title"], "three");
}

#[test]
fn durable_bytes_members_and_base_survive_restart_until_pull_covers_the_ack() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sync.db");
    let scope = key();
    let store = BookmarkStore::open(&path).unwrap();
    initialized(&store, scope);
    let folder = node(20, 1, 200, "folder", NodeType::Folder);
    let child = node(21, 20, 100, "child", NodeType::Url);
    let ops = [
        BookmarkPatchOp::Create { node: folder },
        BookmarkPatchOp::Create { node: child },
        move_to(21, 20, 200),
        move_to(21, 20, 300),
        move_to(21, 2, 500),
        move_to(21, 2, 600),
        update(21, "edited"),
        update(21, "final"),
    ];
    store.enqueue_at(scope, &ops, 1000).unwrap();
    drop(store);

    let store = BookmarkStore::open(&path).unwrap();
    let frozen = store.freeze(scope, 1499, true).unwrap().unwrap();
    let wire = body(&frozen.request);
    let outgoing = wire["ops"].as_array().unwrap();
    assert_eq!(outgoing.len(), 6);
    assert_eq!(
        outgoing[0]["node"],
        json!({
            "node_uuid":id(20), "parent_uuid":id(1), "node_type":"folder", "title":"folder",
            "url":null, "rank_key":rank(200)
        })
    );
    assert_eq!(outgoing[1]["node"]["parent_uuid"], id(20).to_string());
    assert_eq!(outgoing[2]["new_rank_key"], rank(300));
    assert_eq!(outgoing[3]["new_parent_uuid"], id(2).to_string());
    assert_eq!(outgoing[4]["new_rank_key"], rank(600));
    assert_eq!(outgoing[5]["title"], "final");
    assert_eq!(frozen.base_version, 1);
    assert_eq!(frozen.members.len(), ops.len());
    store
        .enqueue_at(scope, &[update(21, "later")], 2000)
        .unwrap();
    drop(store);

    let store = BookmarkStore::open(&path).unwrap();
    assert_eq!(
        store.freeze(scope, 5000, false).unwrap(),
        Some(frozen.clone())
    );
    assert!(store.acknowledge(scope, frozen.id, 2).unwrap());
    assert!(!store.acknowledge(scope, frozen.id, 2).unwrap());
    assert!(!store.release(scope, frozen.id).unwrap());
    assert_eq!(store.applied_version(scope).unwrap(), 1);
    assert_eq!(
        store
            .tree(scope)
            .unwrap()
            .iter()
            .find(|n| n.node_uuid == id(21).to_string())
            .unwrap()
            .title,
        "later"
    );
    drop(store);

    let store = BookmarkStore::open(&path).unwrap();
    assert_eq!(
        store.frozen(scope).unwrap().unwrap().acknowledged_version,
        Some(2)
    );
    let mut committed_folder = node(20, 1, 200, "folder", NodeType::Folder);
    let mut committed_child = node(21, 2, 600, "final", NodeType::Url);
    committed_folder.version = 2;
    committed_child.version = 2;
    store
        .apply_pull(
            scope,
            1,
            &BookmarkDelta {
                full: false,
                version: 2,
                nodes: vec![committed_folder, committed_child],
            },
            2900,
        )
        .unwrap();
    assert!(store.frozen(scope).unwrap().is_none());
    let next = store.freeze(scope, 5000, false).unwrap().unwrap();
    assert_eq!(next.base_version, 2);
    assert_eq!(next.members.len(), 1);
    assert_ne!(next.id, frozen.id);
    assert_eq!(body(&next.request)["ops"][0]["title"], "later");
}

#[test]
fn a_batch_has_at_most_256_members_and_release_keeps_the_raw_queue() {
    let store = BookmarkStore::open(std::path::Path::new(":memory:")).unwrap();
    let scope = key();
    initialized(&store, scope);
    let ops: Vec<_> = (100..400)
        .map(|i| BookmarkPatchOp::Create {
            node: node(i, 1, i as u64, "bookmark", NodeType::Url),
        })
        .collect();
    store.enqueue_at(scope, &ops, 1000).unwrap();
    let first = store.freeze(scope, 2000, false).unwrap().unwrap();
    assert_eq!(first.kind, BatchKind::Push);
    assert_eq!(first.members.len(), 256);
    assert!(first.members.windows(2).all(|pair| pair[0] < pair[1]));
    assert_eq!(body(&first.request)["ops"].as_array().unwrap().len(), 256);
    assert!(!store.release(scope, Uuid::new_v4()).unwrap());
    assert!(store.release(scope, first.id).unwrap());
    assert_eq!(
        store.pending(scope.account, scope.scope).unwrap().len(),
        300
    );
    let second = store.freeze(scope, 2000, false).unwrap().unwrap();
    assert_ne!(second.id, first.id);
    assert_eq!(second.members, first.members);
}

#[test]
fn migration_recovers_old_operations_and_wire_bytes_are_frozen_only_after_commit() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sync.db");
    let scope = key();
    {
        let v1 = Connection::open(&path).unwrap();
        v1.execute_batch(include_str!("../src/schema.sql")).unwrap();
        v1.execute(
            "INSERT INTO outbox(account,scope,payload,batch_id) VALUES (?1,?2,?3,'legacy')",
            params![
                scope.account.to_string(),
                scope.scope.to_string(),
                serde_json::to_string(&update(10, "v1")).unwrap()
            ],
        )
        .unwrap();
    }
    let store = BookmarkStore::open(&path).unwrap();
    assert_eq!(
        store.pending(scope.account, scope.scope).unwrap()[0].1,
        update(10, "v1")
    );
    assert_eq!(store.applied_version(scope).unwrap(), 0);
    initialized(&store, scope);
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch("CREATE TRIGGER fail_mark BEFORE UPDATE OF batch_id ON outbox BEGIN SELECT RAISE(ABORT,'test'); END;").unwrap();
    assert_eq!(
        store.freeze(scope, 2000, false),
        Err(SdkError::StorageIoError)
    );
    assert!(store.frozen(scope).unwrap().is_none());
    conn.execute_batch("DROP TRIGGER fail_mark;").unwrap();
    let batch = store.freeze(scope, 2000, false).unwrap().unwrap();
    assert_eq!(body(&batch.request)["ops"][0]["title"], "v1");
    assert_eq!(store.tree(scope).unwrap()[2].title, "v1");
}

#[test]
fn pull_rejects_a_stale_cursor_and_rolls_back_a_broken_parent() {
    let store = BookmarkStore::open(std::path::Path::new(":memory:")).unwrap();
    let scope = key();
    initialized(&store, scope);
    let broken = BookmarkDelta {
        full: false,
        version: 2,
        nodes: vec![{
            let mut n = node(10, 90, 100, "broken", NodeType::Url);
            n.version = 2;
            n
        }],
    };
    assert_eq!(
        store.apply_pull(scope, 1, &broken, 1000),
        Err(SdkError::InvalidTree)
    );
    assert_eq!(store.applied_version(scope).unwrap(), 1);
    assert_eq!(store.tree(scope).unwrap()[2].title, "original");
    assert_eq!(
        store.apply_pull(scope, 9, &full(10, []), 1000),
        Err(SdkError::VersionConflict)
    );
}
