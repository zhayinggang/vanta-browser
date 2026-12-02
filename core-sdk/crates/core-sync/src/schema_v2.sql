ALTER TABLE sync_state ADD COLUMN last_success_ms INTEGER;
ALTER TABLE outbox ADD COLUMN queued_at_ms INTEGER NOT NULL DEFAULT 0;
ALTER TABLE outbox ADD COLUMN server_rejected INTEGER NOT NULL DEFAULT 0 CHECK (server_rejected IN (0, 1));

-- v1 had a nullable batch marker but no persisted request or sender.
UPDATE outbox SET batch_id = NULL WHERE batch_id IS NOT NULL;
INSERT OR IGNORE INTO sync_state(account, scope) SELECT DISTINCT account, scope FROM outbox;

CREATE TABLE bookmark_batches (
    account TEXT NOT NULL, scope TEXT NOT NULL, batch_id TEXT NOT NULL,
    base_version INTEGER NOT NULL CHECK (base_version >= 0),
    kind TEXT NOT NULL CHECK (kind IN ('push', 'rebalance')),
    request BLOB NOT NULL,
    acknowledged_version INTEGER CHECK (acknowledged_version >= base_version),
    PRIMARY KEY (account, scope),
    FOREIGN KEY (account, scope) REFERENCES sync_state ON DELETE CASCADE
);
CREATE INDEX outbox_batch ON outbox(account, scope, batch_id, seq);

CREATE TABLE bookmark_overlay (
    account TEXT NOT NULL, scope TEXT NOT NULL, node_uuid TEXT NOT NULL,
    node_json TEXT NOT NULL,
    PRIMARY KEY (account, scope, node_uuid),
    FOREIGN KEY (account, scope) REFERENCES sync_state ON DELETE CASCADE
);

CREATE TABLE bookmark_imports (
    account TEXT NOT NULL, scope TEXT NOT NULL, tree_json TEXT NOT NULL,
    choice TEXT CHECK (choice IN ('merge', 'replace')),
    PRIMARY KEY (account, scope),
    FOREIGN KEY (account, scope) REFERENCES sync_state ON DELETE CASCADE
);
PRAGMA user_version = 2;
