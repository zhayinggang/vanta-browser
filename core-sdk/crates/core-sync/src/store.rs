use crate::{
    bookmark::{push_request, replay_one, uuid, Tree},
    BookmarkDelta, BookmarkNodeDto, BookmarkPatchOp, InitialBookmarkChoice, PendingBookmarkIssue,
    SdkError,
};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension, TransactionBehavior};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Mutex,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

const MAX_BATCH: usize = 256;

pub(crate) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(i64::MAX as u128) as i64
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct BookmarkScope {
    pub account: Uuid,
    pub scope: Uuid,
}

impl BookmarkScope {
    fn sql(self) -> [String; 2] {
        [self.account.to_string(), self.scope.to_string()]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BatchKind {
    Push,
    Rebalance,
}

impl BatchKind {
    fn sql(self) -> &'static str {
        match self {
            Self::Push => "push",
            Self::Rebalance => "rebalance",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrozenBatch {
    pub id: Uuid,
    pub base_version: i64,
    pub kind: BatchKind,
    pub request: Vec<u8>,
    pub members: Vec<i64>,
    pub acknowledged_version: Option<i64>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ScopeState {
    pub version: i64,
    pub success_ms: Option<i64>,
    pub pending_count: u32,
    pub ready_at_ms: Option<i64>,
    pub initial: Option<Option<InitialBookmarkChoice>>,
}

struct Queued {
    seq: i64,
    op: BookmarkPatchOp,
    rejected: bool,
    acknowledged: bool,
}

enum QueueFilter {
    All,
    Unconfirmed,
    Unfrozen,
}

/// File-backed stores use short WAL read transactions and one serialized writer.
/// SDK callers run this blocking API on the runtime's blocking workers.
pub struct BookmarkStore {
    writer: Mutex<Connection>,
    readers: Vec<Mutex<Connection>>,
    next_reader: AtomicUsize,
}

impl BookmarkStore {
    pub fn open(path: &Path) -> Result<Self, SdkError> {
        let mut writer = Connection::open(path)?;
        writer.busy_timeout(Duration::from_secs(5))?;
        writer.pragma_update(None, "synchronous", "FULL")?;
        writer.pragma_update(None, "foreign_keys", true)?;
        let in_memory = path == Path::new(":memory:") || path.as_os_str().is_empty();
        if !in_memory {
            let mode: String = writer.query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0))?;
            if mode != "wal" {
                return Err(SdkError::StorageIoError);
            }
        }
        let tx = writer.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let schema = tx.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))?;
        match schema {
            0 => {
                tx.execute_batch(include_str!("schema.sql"))?;
                tx.execute_batch(include_str!("schema_v2.sql"))?;
            }
            1 => {
                tx.execute_batch(include_str!("schema_v2.sql"))?;
                let scopes = {
                    let mut stmt = tx.prepare("SELECT account, scope FROM sync_state")?;
                    let rows =
                        stmt.query_map([], |row| Ok([row.get::<_, String>(0)?, row.get(1)?]))?;
                    rows.collect::<Result<Vec<_>, _>>()?
                };
                for scope in scopes {
                    rebuild_overlay(&tx, &[&scope[0], &scope[1]])?;
                }
            }
            2 | 3 => {}
            _ => return Err(SdkError::StorageIoError),
        }
        if schema < 3 {
            tx.execute_batch(include_str!("schema_v3.sql"))?;
        }
        tx.commit()?;
        let mut readers = Vec::new();
        if !in_memory {
            for _ in 0..2 {
                let reader = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
                reader.busy_timeout(Duration::from_secs(5))?;
                readers.push(Mutex::new(reader));
            }
        }
        Ok(Self {
            writer: Mutex::new(writer),
            readers,
            next_reader: AtomicUsize::new(0),
        })
    }

    pub(crate) fn read<T>(
        &self,
        op: impl FnOnce(&Connection) -> Result<T, SdkError>,
    ) -> Result<T, SdkError> {
        let connection = if self.readers.is_empty() {
            &self.writer
        } else {
            &self.readers[self.next_reader.fetch_add(1, Ordering::Relaxed) % self.readers.len()]
        };
        let mut connection = connection.lock().map_err(|_| SdkError::StorageIoError)?;
        let tx = connection.transaction()?;
        let result = op(&tx)?;
        tx.commit()?;
        Ok(result)
    }

    pub(crate) fn write<T>(
        &self,
        op: impl FnOnce(&Connection) -> Result<T, SdkError>,
    ) -> Result<T, SdkError> {
        let mut connection = self.writer.lock().map_err(|_| SdkError::StorageIoError)?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let result = op(&tx)?;
        tx.commit()?;
        Ok(result)
    }

    pub(crate) fn clear_account(&self, account: Uuid) -> Result<(), SdkError> {
        self.write(|tx| {
            let account = account.to_string();
            tx.execute("DELETE FROM outbox WHERE account=?1", [&account])?;
            tx.execute("DELETE FROM sync_state WHERE account=?1", [&account])?;
            tx.execute("DELETE FROM profile_cache WHERE account=?1", [&account])?;
            tx.execute("DELETE FROM crx_cache WHERE account=?1", [&account])?;
            Ok(())
        })
    }

    pub fn enqueue(
        &self,
        account: Uuid,
        scope: Uuid,
        ops: &[BookmarkPatchOp],
    ) -> Result<(), SdkError> {
        self.enqueue_at(BookmarkScope { account, scope }, ops, now_ms())
            .map(|_| ())
    }

    pub fn enqueue_at(
        &self,
        scope: BookmarkScope,
        ops: &[BookmarkPatchOp],
        queued_at: i64,
    ) -> Result<BookmarkDelta, SdkError> {
        let [account, scope] = scope.sql();
        let key = [account.as_str(), scope.as_str()];
        let mut ops = ops.to_vec();
        for op in &mut ops {
            op.normalize()?;
        }
        self.write(|tx| {
            ensure_scope(tx, &key)?;
            let version = version(tx, &key)?;
            let previous = visible(tx, &key)?;
            if let Some((nodes, _)) = initial(tx, &key)? {
                let mut tree = Tree::validated(&nodes)?;
                for op in &ops {
                    let (resolved, _) = tree.resolve(op)?;
                    tree.apply(&resolved)?;
                }
                let live = visible_tree(tree);
                tx.execute(
                    "UPDATE bookmark_imports SET tree_json=?3 WHERE account=?1 AND scope=?2",
                    params![key[0], key[1], encode(&live)?],
                )?;
                return Ok(view_delta(previous, live, version, false));
            }
            insert_ops(tx, &key, &ops, queued_at.max(0))?;
            let current = visible_tree(rebuild_overlay(tx, &key)?);
            Ok(view_delta(previous, current, version, false))
        })
    }

    pub fn pending(
        &self,
        account: Uuid,
        scope: Uuid,
    ) -> Result<Vec<(i64, BookmarkPatchOp)>, SdkError> {
        let [account, scope] = (BookmarkScope { account, scope }).sql();
        self.read(|tx| {
            Ok(queue(tx, &[&account, &scope], QueueFilter::Unconfirmed)?
                .into_iter()
                .map(|row| (row.seq, row.op))
                .collect())
        })
    }

    pub fn tree(&self, scope: BookmarkScope) -> Result<Vec<BookmarkNodeDto>, SdkError> {
        let [account, scope] = scope.sql();
        self.read(|tx| visible(tx, &[&account, &scope]))
    }

    pub fn applied_version(&self, scope: BookmarkScope) -> Result<i64, SdkError> {
        let [account, scope] = scope.sql();
        self.read(|tx| version(tx, &[&account, &scope]))
    }

    pub(crate) fn state(&self, scope: BookmarkScope) -> Result<ScopeState, SdkError> {
        let [account, scope] = scope.sql();
        self.read(|tx| {
            let key = [&*account, &*scope];
            let state = tx.query_row("SELECT applied_version,last_success_ms FROM sync_state WHERE account=?1 AND scope=?2",
                key, |row| Ok((row.get(0)?, row.get(1)?))).optional()?.unwrap_or((0, None));
            let pending_count = tx.query_row(
                "SELECT count(*) FROM outbox o WHERE account=?1 AND scope=?2 AND NOT EXISTS (
                    SELECT 1 FROM bookmark_batches b WHERE b.account=o.account AND b.scope=o.scope
                    AND b.batch_id=o.batch_id AND b.acknowledged_version IS NOT NULL)",
                key, |row| row.get::<_, u32>(0))?;
            Ok(ScopeState { version: state.0, success_ms: state.1, pending_count,
                ready_at_ms: deadline(tx, &key)?, initial: initial_choice(tx, &key)? })
        })
    }

    pub(crate) fn scopes(&self, account: Uuid) -> Result<Vec<Uuid>, SdkError> {
        self.read(|tx| {
            let mut query =
                tx.prepare("SELECT scope FROM sync_state WHERE account=?1 ORDER BY scope")?;
            let rows = query.query_map([account.to_string()], |row| row.get::<_, String>(0))?;
            rows.map(|scope| uuid(&scope?).map_err(|_| SdkError::StorageIoError))
                .collect()
        })
    }

    pub fn frozen(&self, scope: BookmarkScope) -> Result<Option<FrozenBatch>, SdkError> {
        let [account, scope] = scope.sql();
        self.read(|tx| frozen(tx, &[&account, &scope]))
    }

    pub fn freeze(
        &self,
        scope: BookmarkScope,
        now: i64,
        force: bool,
    ) -> Result<Option<FrozenBatch>, SdkError> {
        let [account, scope_id] = scope.sql();
        let key = [&*account, &*scope_id];
        self.write(|tx| {
            if let Some(batch) = frozen(tx, &key)? {
                return Ok(Some(batch));
            }
            if initial_choice(tx, &key)?.is_some() {
                return Ok(None);
            }
            let Some(ready) = deadline(tx, &key)? else {
                return Ok(None);
            };
            if !force && now < ready {
                return Ok(None);
            }
            let base_version = version(tx, &key)?;
            if base_version == 0 {
                return Ok(None);
            }
            let batch_id = Uuid::new_v4();
            let mut tree = load_tree(tx, &key)?;
            let mut blocked = HashSet::new();
            let mut ops = Vec::new();
            let mut members = Vec::new();
            let mut previous_foldable = false;
            for queued in queue(tx, &key, QueueFilter::Unfrozen)? {
                if queued.rejected {
                    blocked.insert(queued.op.target().to_owned());
                    previous_foldable = false;
                    continue;
                }
                let previous_parent = tree
                    .0
                    .get(queued.op.target())
                    .and_then(|node| node.parent_uuid.clone());
                let Ok((resolved, needs_rebalance)) =
                    replay_one(&mut tree, &mut blocked, &queued.op)
                else {
                    previous_foldable = false;
                    continue;
                };
                if needs_rebalance {
                    if members.is_empty() {
                        let parent = queued.op.destination().ok_or(SdkError::Internal)?;
                        return save_rebalance(
                            tx,
                            &key,
                            scope.scope,
                            batch_id,
                            base_version,
                            parent,
                        )
                        .map(Some);
                    }
                    break;
                }
                let foldable = matches!(resolved, BookmarkPatchOp::Update { .. })
                    || matches!(resolved, BookmarkPatchOp::Move { .. })
                        && resolved.destination() == previous_parent.as_deref();
                if previous_foldable
                    && foldable
                    && ops.last().is_some_and(|previous: &BookmarkPatchOp| {
                        std::mem::discriminant(previous) == std::mem::discriminant(&resolved)
                            && previous.target() == resolved.target()
                            && previous.destination() == resolved.destination()
                    })
                {
                    *ops.last_mut().ok_or(SdkError::Internal)? = resolved;
                } else {
                    ops.push(resolved);
                }
                previous_foldable = foldable;
                members.push(queued.seq);
                if members.len() == MAX_BATCH {
                    break;
                }
            }
            if members.is_empty() {
                return Err(SdkError::InvalidTree);
            }
            let request = push_request(scope.scope, batch_id, base_version, &ops)?;
            let batch = FrozenBatch {
                id: batch_id,
                base_version,
                kind: BatchKind::Push,
                request,
                members,
                acknowledged_version: None,
            };
            save_batch(tx, &key, &batch)?;
            Ok(Some(batch))
        })
    }

    /// Record the receipt; UI projection and the pull cursor are finalized by apply_pull.
    pub fn acknowledge(
        &self,
        scope: BookmarkScope,
        id: Uuid,
        new_version: i64,
    ) -> Result<bool, SdkError> {
        let [account, scope] = scope.sql();
        self.write(|tx| {
            let Some(batch) = frozen(tx, &[&account, &scope])?.filter(|batch| batch.id == id) else { return Ok(false) };
            if new_version < batch.base_version || new_version > batch.base_version.saturating_add(1)
                || batch.acknowledged_version.is_some_and(|ack| ack != new_version) {
                return Err(SdkError::InvalidArgument);
            }
            if batch.acknowledged_version.is_some() { return Ok(false); }
            tx.execute("UPDATE bookmark_batches SET acknowledged_version=?4 WHERE account=?1 AND scope=?2 AND batch_id=?3",
                params![account, scope, id.to_string(), new_version])?;
            Ok(true)
        })
    }

    /// Release only a definitively rejected request, preserving its original operations.
    pub fn release(&self, scope: BookmarkScope, id: Uuid) -> Result<bool, SdkError> {
        self.release_batch(scope, id, false)
    }

    pub(crate) fn reject_tree(&self, scope: BookmarkScope, id: Uuid) -> Result<bool, SdkError> {
        self.release_batch(scope, id, true)
    }

    fn release_batch(
        &self,
        scope: BookmarkScope,
        id: Uuid,
        rejected: bool,
    ) -> Result<bool, SdkError> {
        let [account, scope] = scope.sql();
        self.write(|tx| {
            if tx.execute("DELETE FROM bookmark_batches WHERE account=?1 AND scope=?2 AND batch_id=?3 AND acknowledged_version IS NULL",
                params![account, scope, id.to_string()])? == 0 { return Ok(false); }
            tx.execute("UPDATE outbox SET batch_id=NULL,server_rejected=?4 WHERE account=?1 AND scope=?2 AND batch_id=?3",
                params![account, scope, id.to_string(), rejected])?;
            Ok(true)
        })
    }

    /// Apply a complete response against the local cursor observed before issuing the request.
    pub fn apply_pull(
        &self,
        scope: BookmarkScope,
        previous_version: i64,
        delta: &BookmarkDelta,
        fetched_at: i64,
    ) -> Result<BookmarkDelta, SdkError> {
        let [account, scope] = scope.sql();
        let key = [&*account, &*scope];
        if delta.version <= 0
            || (!delta.full && (previous_version <= 0 || delta.version < previous_version))
        {
            return Err(SdkError::InvalidTree);
        }
        let supplied = Tree::validated(&delta.nodes)?;
        if supplied.0.values().any(|node| {
            node.version <= 0
                || node.version > delta.version
                || if delta.full {
                    node.is_deleted
                } else {
                    node.version <= previous_version
                }
        }) {
            return Err(SdkError::InvalidTree);
        }
        self.write(|tx| {
            ensure_scope(tx, &key)?;
            if version(tx, &key)? != previous_version { return Err(SdkError::VersionConflict); }
            let import = initial(tx, &key)?;
            if import.as_ref().is_some_and(|(_, choice)| choice.is_none() || !delta.full) {
                return Err(SdkError::NotReady);
            }
            let previous = visible(tx, &key)?;
            let old_base = load_tree(tx, &key)?;
            if delta.full {
                supplied.validate_structure()?;
                tx.execute("DELETE FROM bookmark_nodes WHERE account=?1 AND scope=?2", key)?;
            }
            {
                let mut insert = tx.prepare("INSERT INTO bookmark_nodes(account,scope,node_uuid,parent_uuid,rank_key,node_json)
                    VALUES (?1,?2,?3,?4,?5,?6) ON CONFLICT(account,scope,node_uuid) DO UPDATE
                    SET parent_uuid=excluded.parent_uuid,rank_key=excluded.rank_key,node_json=excluded.node_json")?;
                for node in supplied.0.values() {
                    insert.execute(params![account, scope, node.node_uuid, node.parent_uuid, node.rank_key, encode(node)?])?;
                }
            }
            let base = load_tree(tx, &key)?;
            base.validate_structure()?;
            if !old_base.0.is_empty() && old_base.roots()?.map(|node| &node.node_uuid) != base.roots()?.map(|node| &node.node_uuid) {
                return Err(SdkError::InvalidTree);
            }
            if let Some((nodes, Some(choice))) = import {
                if choice == InitialBookmarkChoice::Merge {
                    let ops = import_operations(nodes, &base)?;
                    insert_ops(tx, &key, &ops, fetched_at)?;
                }
                tx.execute("DELETE FROM bookmark_imports WHERE account=?1 AND scope=?2", key)?;
            }
            tx.execute("UPDATE sync_state SET applied_version=?3, last_success_ms=?4 WHERE account=?1 AND scope=?2",
                params![account, scope, delta.version, fetched_at])?;
            tx.execute("DELETE FROM outbox WHERE account=?1 AND scope=?2 AND batch_id IN (
                    SELECT batch_id FROM bookmark_batches WHERE account=?1 AND scope=?2 AND acknowledged_version<=?3)",
                params![account, scope, delta.version])?;
            tx.execute("DELETE FROM bookmark_batches WHERE account=?1 AND scope=?2 AND acknowledged_version<=?3",
                params![account, scope, delta.version])?;
            let current = visible_tree(write_overlay(tx, &key, base)?);
            Ok(view_delta(previous, current, delta.version, delta.full))
        })
    }

    pub(crate) fn stage_initial(
        &self,
        scope: BookmarkScope,
        nodes: &[BookmarkNodeDto],
    ) -> Result<bool, SdkError> {
        let [account, scope] = scope.sql();
        let key = [&*account, &*scope];
        self.write(|tx| {
            if initial_choice(tx, &key)?.is_some() {
                return Ok(true);
            }
            if nodes.is_empty() || version(tx, &key)? != 0 {
                return Ok(false);
            }
            let tree = Tree::validated(nodes)?;
            tree.validate_structure()?;
            if tree
                .0
                .values()
                .all(|node| node.is_deleted || node.root_kind.is_some())
            {
                return Ok(false);
            }
            ensure_scope(tx, &key)?;
            tx.execute(
                "INSERT INTO bookmark_imports(account,scope,tree_json) VALUES (?1,?2,?3)",
                params![account, scope, encode(&visible_tree(tree))?],
            )?;
            Ok(true)
        })
    }

    pub(crate) fn choose_initial(
        &self,
        scope: BookmarkScope,
        choice: InitialBookmarkChoice,
    ) -> Result<(), SdkError> {
        let [account, scope] = scope.sql();
        self.write(|tx| {
            let choice = match choice {
                InitialBookmarkChoice::Merge => "merge",
                InitialBookmarkChoice::ReplaceWithCloud => "replace",
            };
            if tx.execute(
                "UPDATE bookmark_imports SET choice=?3 WHERE account=?1 AND scope=?2",
                params![account, scope, choice],
            )? == 0
            {
                return Err(SdkError::NotReady);
            }
            Ok(())
        })
    }

    pub(crate) fn issues(
        &self,
        scope: BookmarkScope,
    ) -> Result<Vec<PendingBookmarkIssue>, SdkError> {
        let [account, scope] = scope.sql();
        self.read(|tx| {
            let key = [&*account, &*scope];
            if version(tx, &key)? == 0 {
                return Ok(Vec::new());
            }
            let mut base = load_tree(tx, &key)?;
            let mut blocked = HashSet::new();
            Ok(queue(tx, &key, QueueFilter::All)?
                .into_iter()
                .filter_map(|queued| {
                    let invalid = if queued.rejected {
                        blocked.insert(queued.op.target().to_owned());
                        true
                    } else {
                        replay_one(&mut base, &mut blocked, &queued.op).is_err()
                    };
                    (invalid && !queued.acknowledged).then_some(PendingBookmarkIssue {
                        sequence: queued.seq,
                        operation: queued.op,
                    })
                })
                .collect())
        })
    }

    pub(crate) fn resolve_issue(
        &self,
        scope: BookmarkScope,
        seq: i64,
        mut replacement: Option<BookmarkPatchOp>,
    ) -> Result<BookmarkDelta, SdkError> {
        let [account, scope] = scope.sql();
        let key = [&*account, &*scope];
        if let Some(op) = &mut replacement {
            op.normalize()?;
        }
        self.write(|tx| {
            if frozen(tx, &key)?.is_some() { return Err(SdkError::NotReady); }
            let previous = visible(tx, &key)?;
            let changed = match replacement {
                Some(op) => tx.execute("UPDATE outbox SET payload=?4 WHERE account=?1 AND scope=?2 AND seq=?3 AND batch_id IS NULL",
                    params![account, scope, seq, encode(&op)?])?,
                None => tx.execute("DELETE FROM outbox WHERE account=?1 AND scope=?2 AND seq=?3 AND batch_id IS NULL",
                    params![account, scope, seq])?,
            };
            if changed == 0 { return Err(SdkError::NotFound); }
            tx.execute("UPDATE outbox SET server_rejected=0 WHERE account=?1 AND scope=?2 AND server_rejected=1", key)?;
            let current = visible_tree(rebuild_overlay(tx, &key)?);
            Ok(view_delta(previous, current, version(tx, &key)?, false))
        })
    }
}

fn ensure_scope(tx: &Connection, key: &[&str; 2]) -> Result<(), SdkError> {
    tx.execute(
        "INSERT OR IGNORE INTO sync_state(account,scope) VALUES (?1,?2)",
        *key,
    )?;
    Ok(())
}

fn version(tx: &Connection, key: &[&str; 2]) -> Result<i64, SdkError> {
    Ok(tx
        .query_row(
            "SELECT applied_version FROM sync_state WHERE account=?1 AND scope=?2",
            *key,
            |row| row.get(0),
        )
        .optional()?
        .unwrap_or(0))
}

fn encode(value: &impl serde::Serialize) -> Result<String, SdkError> {
    serde_json::to_string(value).map_err(|_| SdkError::StorageIoError)
}

fn decode<T: serde::de::DeserializeOwned>(value: &str) -> Result<T, SdkError> {
    serde_json::from_str(value).map_err(|_| SdkError::StorageIoError)
}

fn insert_ops(
    tx: &Connection,
    key: &[&str; 2],
    ops: &[BookmarkPatchOp],
    at: i64,
) -> Result<(), SdkError> {
    let mut insert =
        tx.prepare("INSERT INTO outbox(account,scope,payload,queued_at_ms) VALUES (?1,?2,?3,?4)")?;
    for op in ops {
        insert.execute(params![key[0], key[1], encode(op)?, at])?;
    }
    Ok(())
}

fn queue(tx: &Connection, key: &[&str; 2], filter: QueueFilter) -> Result<Vec<Queued>, SdkError> {
    let filter = match filter {
        QueueFilter::All => "",
        QueueFilter::Unfrozen => " AND o.batch_id IS NULL ",
        QueueFilter::Unconfirmed => " AND b.acknowledged_version IS NULL ",
    };
    let query = format!(
        "SELECT o.seq,o.payload,o.server_rejected,b.acknowledged_version IS NOT NULL
        FROM outbox o LEFT JOIN bookmark_batches b
        ON b.account=o.account AND b.scope=o.scope AND b.batch_id=o.batch_id
        WHERE o.account=?1 AND o.scope=?2{filter} ORDER BY o.seq"
    );
    let mut stmt = tx.prepare(&query)?;
    let rows = stmt.query_map(*key, |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, bool>(2)?,
            row.get::<_, bool>(3)?,
        ))
    })?;
    rows.map(|row| {
        let (seq, payload, rejected, acknowledged) = row?;
        Ok(Queued {
            seq,
            op: decode(&payload)?,
            rejected,
            acknowledged,
        })
    })
    .collect()
}

fn deadline(tx: &Connection, key: &[&str; 2]) -> Result<Option<i64>, SdkError> {
    let times = tx.query_row(
        "SELECT min(queued_at_ms),max(queued_at_ms) FROM outbox
        WHERE account=?1 AND scope=?2 AND batch_id IS NULL",
        *key,
        |row| Ok((row.get::<_, Option<i64>>(0)?, row.get::<_, Option<i64>>(1)?)),
    )?;
    Ok(times
        .0
        .zip(times.1)
        .map(|(first, last)| first.saturating_add(1000).min(last.saturating_add(500))))
}

fn load_tree(tx: &Connection, key: &[&str; 2]) -> Result<Tree, SdkError> {
    let mut stmt =
        tx.prepare("SELECT node_json FROM bookmark_nodes WHERE account=?1 AND scope=?2")?;
    let nodes = stmt
        .query_map(*key, |row| row.get::<_, String>(0))?
        .map(|row| decode::<BookmarkNodeDto>(&row?))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Tree(
        nodes
            .into_iter()
            .map(|node| (node.node_uuid.clone(), node))
            .collect(),
    ))
}

fn initial_choice(
    tx: &Connection,
    key: &[&str; 2],
) -> Result<Option<Option<InitialBookmarkChoice>>, SdkError> {
    tx.query_row(
        "SELECT choice FROM bookmark_imports WHERE account=?1 AND scope=?2",
        *key,
        |row| row.get::<_, Option<String>>(0),
    )
    .optional()?
    .map(choice_from_sql)
    .transpose()
}

type InitialTree = (Vec<BookmarkNodeDto>, Option<InitialBookmarkChoice>);

fn initial(tx: &Connection, key: &[&str; 2]) -> Result<Option<InitialTree>, SdkError> {
    tx.query_row(
        "SELECT tree_json,choice FROM bookmark_imports WHERE account=?1 AND scope=?2",
        *key,
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)),
    )
    .optional()?
    .map(|(tree, choice)| Ok((decode(&tree)?, choice_from_sql(choice)?)))
    .transpose()
}

fn choice_from_sql(choice: Option<String>) -> Result<Option<InitialBookmarkChoice>, SdkError> {
    match choice.as_deref() {
        None => Ok(None),
        Some("merge") => Ok(Some(InitialBookmarkChoice::Merge)),
        Some("replace") => Ok(Some(InitialBookmarkChoice::ReplaceWithCloud)),
        _ => Err(SdkError::StorageIoError),
    }
}

fn visible_tree(tree: Tree) -> Vec<BookmarkNodeDto> {
    Tree::sorted(
        tree.0
            .into_values()
            .filter(|node| !node.is_deleted)
            .collect(),
    )
}

fn visible(tx: &Connection, key: &[&str; 2]) -> Result<Vec<BookmarkNodeDto>, SdkError> {
    if let Some((nodes, _)) = initial(tx, key)? {
        return Ok(nodes);
    }
    let mut tree = load_tree(tx, key)?;
    let mut stmt =
        tx.prepare("SELECT node_json FROM bookmark_overlay WHERE account=?1 AND scope=?2")?;
    for row in stmt.query_map(*key, |row| row.get::<_, String>(0))? {
        let node: BookmarkNodeDto = decode(&row?)?;
        tree.0.insert(node.node_uuid.clone(), node);
    }
    Ok(visible_tree(tree))
}

fn rebuild_overlay(tx: &Connection, key: &[&str; 2]) -> Result<Tree, SdkError> {
    write_overlay(tx, key, load_tree(tx, key)?)
}

fn write_overlay(tx: &Connection, key: &[&str; 2], base: Tree) -> Result<Tree, SdkError> {
    let mut tree = Tree(base.0.clone());
    let mut blocked = HashSet::new();
    for queued in queue(tx, key, QueueFilter::All)? {
        let _ = replay_one(&mut tree, &mut blocked, &queued.op);
    }
    tx.execute(
        "DELETE FROM bookmark_overlay WHERE account=?1 AND scope=?2",
        *key,
    )?;
    let mut insert = tx.prepare(
        "INSERT INTO bookmark_overlay(account,scope,node_uuid,node_json) VALUES (?1,?2,?3,?4)",
    )?;
    for node in tree
        .0
        .values()
        .filter(|node| base.0.get(&node.node_uuid) != Some(node))
    {
        insert.execute(params![key[0], key[1], node.node_uuid, encode(node)?])?;
    }
    Ok(tree)
}

fn view_delta(
    previous: Vec<BookmarkNodeDto>,
    current: Vec<BookmarkNodeDto>,
    version: i64,
    full: bool,
) -> BookmarkDelta {
    if full {
        return BookmarkDelta {
            full,
            version,
            nodes: current,
        };
    }
    let mut previous: HashMap<_, _> = previous
        .into_iter()
        .map(|node| (node.node_uuid.clone(), node))
        .collect();
    let mut nodes = Vec::new();
    for node in current {
        if previous.remove(&node.node_uuid).as_ref() != Some(&node) {
            nodes.push(node);
        }
    }
    for mut removed in previous.into_values() {
        removed.is_deleted = true;
        nodes.push(removed);
    }
    BookmarkDelta {
        full,
        version,
        nodes: Tree::sorted(nodes),
    }
}

fn frozen(tx: &Connection, key: &[&str; 2]) -> Result<Option<FrozenBatch>, SdkError> {
    let record = tx
        .query_row(
            "SELECT batch_id,base_version,kind,request,acknowledged_version
        FROM bookmark_batches WHERE account=?1 AND scope=?2",
            *key,
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get(1)?,
                    row.get::<_, String>(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .optional()?;
    let Some((id, base_version, kind, request, acknowledged_version)) = record else {
        return Ok(None);
    };
    let mut stmt = tx.prepare(
        "SELECT seq FROM outbox WHERE account=?1 AND scope=?2 AND batch_id=?3 ORDER BY seq",
    )?;
    let members = stmt
        .query_map(params![key[0], key[1], id], |row| row.get(0))?
        .collect::<Result<Vec<_>, _>>()?;
    let kind = match kind.as_str() {
        "push" => BatchKind::Push,
        "rebalance" => BatchKind::Rebalance,
        _ => return Err(SdkError::StorageIoError),
    };
    Ok(Some(FrozenBatch {
        id: uuid(&id).map_err(|_| SdkError::StorageIoError)?,
        base_version,
        kind,
        request,
        members,
        acknowledged_version,
    }))
}

fn save_batch(tx: &Connection, key: &[&str; 2], batch: &FrozenBatch) -> Result<(), SdkError> {
    let id = batch.id.to_string();
    tx.execute("INSERT INTO bookmark_batches(account,scope,batch_id,base_version,kind,request) VALUES (?1,?2,?3,?4,?5,?6)",
        params![key[0], key[1], id, batch.base_version, batch.kind.sql(), batch.request])?;
    let mut mark = tx.prepare("UPDATE outbox SET batch_id=?4 WHERE account=?1 AND scope=?2 AND seq=?3 AND batch_id IS NULL")?;
    for seq in &batch.members {
        if mark.execute(params![key[0], key[1], seq, id])? != 1 {
            return Err(SdkError::StorageIoError);
        }
    }
    Ok(())
}

fn save_rebalance(
    tx: &Connection,
    key: &[&str; 2],
    scope_id: Uuid,
    batch_id: Uuid,
    base_version: i64,
    parent_uuid: &str,
) -> Result<FrozenBatch, SdkError> {
    #[derive(serde::Serialize)]
    struct Request<'a> {
        scope_id: Uuid,
        batch_id: Uuid,
        base_version: i64,
        parent_uuid: &'a str,
    }
    let request = serde_json::to_vec(&Request {
        scope_id,
        batch_id,
        base_version,
        parent_uuid,
    })
    .map_err(|_| SdkError::Internal)?;
    let batch = FrozenBatch {
        id: batch_id,
        base_version,
        kind: BatchKind::Rebalance,
        request,
        members: Vec::new(),
        acknowledged_version: None,
    };
    save_batch(tx, key, &batch)?;
    Ok(batch)
}

fn import_operations(
    nodes: Vec<BookmarkNodeDto>,
    cloud: &Tree,
) -> Result<Vec<BookmarkPatchOp>, SdkError> {
    let local = Tree::validated(&nodes)?;
    let mut occupied: HashSet<String> = cloud.0.keys().chain(local.0.keys()).cloned().collect();
    let mut mapping: HashMap<_, _> = local
        .roots()?
        .into_iter()
        .zip(cloud.roots()?)
        .map(|(local, cloud)| (local.node_uuid.clone(), cloud.node_uuid.clone()))
        .collect();
    let mut children: HashMap<String, Vec<BookmarkNodeDto>> = HashMap::new();
    for node in nodes
        .into_iter()
        .filter(|node| node.root_kind.is_none() && !node.is_deleted)
    {
        let parent = node
            .parent_uuid
            .as_ref()
            .ok_or(SdkError::InvalidTree)?
            .clone();
        if cloud.0.contains_key(&node.node_uuid) {
            let mut fresh = Uuid::new_v4().to_string();
            while !occupied.insert(fresh.clone()) {
                fresh = Uuid::new_v4().to_string();
            }
            mapping.insert(node.node_uuid.clone(), fresh);
        }
        children.entry(parent).or_default().push(node);
    }
    let roots = local.roots()?;
    let mut parents = vec![roots[1].node_uuid.clone(), roots[0].node_uuid.clone()];
    let mut ops = Vec::new();
    while let Some(parent) = parents.pop() {
        for mut node in children.remove(&parent).unwrap_or_default() {
            parents.push(node.node_uuid.clone());
            if let Some(mapped) = mapping.get(&node.node_uuid) {
                node.node_uuid.clone_from(mapped);
            }
            if let Some(mapped) = mapping.get(&parent) {
                node.parent_uuid = Some(mapped.clone());
            }
            node.version = 0;
            ops.push(BookmarkPatchOp::Create { node });
        }
    }
    if !children.is_empty() {
        return Err(SdkError::InvalidTree);
    }
    Ok(ops)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newer_database_version_is_preserved() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("future.sqlite");
        let db = Connection::open(&path).unwrap();
        db.pragma_update(None, "user_version", 4).unwrap();
        assert!(matches!(
            BookmarkStore::open(&path),
            Err(SdkError::StorageIoError)
        ));
        assert_eq!(
            db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
                .unwrap(),
            4
        );
    }
}
