use crate::{BookmarkPatchOp, SdkError};
use rusqlite::{params, Connection, TransactionBehavior};
use std::{path::Path, time::Duration};
use uuid::Uuid;

/// Blocking storage API. Callers on the SDK boundary use Tokio's blocking workers.
pub struct BookmarkStore {
    connection: Connection,
}

impl BookmarkStore {
    pub fn open(path: &Path) -> Result<Self, SdkError> {
        let mut connection = Connection::open(path)?;
        connection.busy_timeout(Duration::from_secs(5))?;
        connection.pragma_update(None, "journal_mode", "WAL")?;
        connection.pragma_update(None, "synchronous", "FULL")?;
        connection.pragma_update(None, "foreign_keys", true)?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        match tx.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))? {
            0 => tx.execute_batch(include_str!("schema.sql"))?,
            1 => {}
            _ => return Err(SdkError::StorageIoError),
        }
        tx.commit()?;
        Ok(Self { connection })
    }

    pub fn enqueue(
        &mut self,
        account: Uuid,
        scope: Uuid,
        ops: &[BookmarkPatchOp],
    ) -> Result<(), SdkError> {
        let tx = self.connection.transaction()?;
        {
            let mut insert =
                tx.prepare("INSERT INTO outbox(account, scope, payload) VALUES (?1, ?2, ?3)")?;
            for op in ops {
                let payload = serde_json::to_string(op).map_err(|_| SdkError::InvalidArgument)?;
                insert.execute(params![account.to_string(), scope.to_string(), payload])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn pending(
        &self,
        account: Uuid,
        scope: Uuid,
    ) -> Result<Vec<(i64, BookmarkPatchOp)>, SdkError> {
        let mut query = self.connection.prepare(
            "SELECT seq, payload FROM outbox WHERE account=?1 AND scope=?2 ORDER BY seq",
        )?;
        let mut rows = query.query(params![account.to_string(), scope.to_string()])?;
        let mut ops = Vec::new();
        while let Some(row) = rows.next()? {
            let payload: String = row.get(1)?;
            ops.push((
                row.get(0)?,
                serde_json::from_str(&payload).map_err(|_| SdkError::StorageIoError)?,
            ));
        }
        Ok(ops)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn durable_ops_keep_fifo_and_owner_after_reopen() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("sync.sqlite");
        let (a, b, scope) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::nil());
        let ops = [
            BookmarkPatchOp::Delete {
                node_uuid: Uuid::new_v4().to_string(),
            },
            BookmarkPatchOp::Delete {
                node_uuid: Uuid::new_v4().to_string(),
            },
        ];
        {
            let mut store = BookmarkStore::open(&path).unwrap();
            store.enqueue(a, scope, &ops).unwrap();
            store.enqueue(b, scope, &ops[..1]).unwrap();
        }
        let store = BookmarkStore::open(&path).unwrap();
        let entries = store.pending(a, scope).unwrap();
        assert!(entries[0].0 < entries[1].0);
        assert_eq!(entries.into_iter().map(|e| e.1).collect::<Vec<_>>(), ops);
        assert_eq!(store.pending(b, scope).unwrap().len(), 1);
        assert!(store.pending(a, Uuid::new_v4()).unwrap().is_empty());
    }

    #[test]
    fn failed_enqueue_rolls_back_the_entire_batch() {
        let dir = tempdir().unwrap();
        let mut store = BookmarkStore::open(&dir.path().join("state.sqlite")).unwrap();
        let mode: String = store
            .connection
            .pragma_query_value(None, "journal_mode", |r| r.get(0))
            .unwrap();
        assert_eq!(mode, "wal");
        store.connection.execute_batch(
            "CREATE TRIGGER fail_second BEFORE INSERT ON outbox WHEN (SELECT count(*) FROM outbox) > 0
             BEGIN SELECT RAISE(ABORT, 'injected failure'); END;"
        ).unwrap();
        let account = Uuid::new_v4();
        let op = BookmarkPatchOp::Delete {
            node_uuid: Uuid::new_v4().to_string(),
        };
        assert_eq!(
            store.enqueue(account, Uuid::nil(), &[op.clone(), op]),
            Err(SdkError::StorageIoError)
        );
        assert!(store.pending(account, Uuid::nil()).unwrap().is_empty());
    }

    #[test]
    fn newer_database_version_is_preserved() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("future.sqlite");
        let db = Connection::open(&path).unwrap();
        db.pragma_update(None, "user_version", 2).unwrap();
        assert!(matches!(
            BookmarkStore::open(&path),
            Err(SdkError::StorageIoError)
        ));
        assert_eq!(
            db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
                .unwrap(),
            2
        );
    }
}
