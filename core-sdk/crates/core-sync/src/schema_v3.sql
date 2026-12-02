CREATE TABLE profile_cache (
    origin TEXT NOT NULL, account TEXT NOT NULL, summaries TEXT NOT NULL,
    PRIMARY KEY (origin, account)
);
CREATE TABLE crx_cache (
    origin TEXT NOT NULL, account TEXT NOT NULL,
    crx_id TEXT NOT NULL, version TEXT NOT NULL, digest TEXT NOT NULL,
    PRIMARY KEY (origin, account, crx_id, version)
);
PRAGMA user_version = 3;
