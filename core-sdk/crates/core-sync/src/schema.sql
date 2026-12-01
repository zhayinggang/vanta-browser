CREATE TABLE sync_state (
    account TEXT NOT NULL, scope TEXT NOT NULL,
    applied_version INTEGER NOT NULL DEFAULT 0 CHECK (applied_version >= 0),
    PRIMARY KEY (account, scope)
);
CREATE TABLE bookmark_nodes (
    account TEXT NOT NULL, scope TEXT NOT NULL, node_uuid TEXT NOT NULL,
    parent_uuid TEXT, rank_key TEXT NOT NULL COLLATE BINARY, node_json TEXT NOT NULL,
    PRIMARY KEY (account, scope, node_uuid),
    FOREIGN KEY (account, scope) REFERENCES sync_state ON DELETE CASCADE
);
CREATE INDEX children ON bookmark_nodes(account, scope, parent_uuid, rank_key, node_uuid);
CREATE TABLE outbox (
    seq INTEGER PRIMARY KEY AUTOINCREMENT, account TEXT NOT NULL, scope TEXT NOT NULL,
    payload TEXT NOT NULL, batch_id TEXT
);
CREATE INDEX outbox_fifo ON outbox(account, scope, seq);
PRAGMA user_version = 1;
