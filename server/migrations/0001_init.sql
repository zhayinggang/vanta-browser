-- PostgreSQL 16. 初始迁移在一个事务内生效。所有业务时间使用 timestamptz。
BEGIN;

CREATE TYPE user_status AS ENUM ('active', 'disabled');
CREATE TYPE bookmark_scope_mode AS ENUM ('account_shared', 'profile_isolated');
CREATE TYPE bookmark_type AS ENUM ('folder', 'url');
CREATE TYPE bookmark_root AS ENUM ('bookmark_bar', 'other');
CREATE TYPE extension_scope AS ENUM ('global', 'profile');

CREATE TABLE users (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    email text CHECK (email <> '' AND email = btrim(email)),
    phone text CHECK (phone ~ '^\+[1-9][0-9]{1,14}$'),
    password_hash text CHECK (password_hash LIKE '$argon2id$%'),
    status user_status NOT NULL DEFAULT 'active',
    created_at timestamptz NOT NULL DEFAULT now(),
    CHECK (email IS NOT NULL OR phone IS NOT NULL)
);
CREATE UNIQUE INDEX users_email_uq ON users (lower(email)) WHERE email IS NOT NULL;
CREATE UNIQUE INDEX users_phone_uq ON users (phone) WHERE phone IS NOT NULL;

CREATE TABLE user_sessions (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    device_id uuid NOT NULL,
    refresh_token_hash bytea NOT NULL UNIQUE CHECK (octet_length(refresh_token_hash) = 32),
    expires_at timestamptz NOT NULL,
    revoked_at timestamptz,
    created_at timestamptz NOT NULL DEFAULT now(),
    CHECK (expires_at > created_at)
);
CREATE INDEX sessions_revocation_idx ON user_sessions (user_id, revoked_at);
CREATE TABLE session_refresh_history (
    token_hash bytea PRIMARY KEY CHECK (octet_length(token_hash) = 32),
    session_id uuid NOT NULL REFERENCES user_sessions ON DELETE CASCADE,
    used_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX refresh_history_session_idx ON session_refresh_history (session_id);

CREATE TABLE browser_profiles (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid() CHECK (id <> '00000000-0000-0000-0000-000000000000'),
    user_id uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    name text NOT NULL CHECK (length(btrim(name)) BETWEEN 1 AND 128),
    fingerprint_json jsonb NOT NULL CHECK (jsonb_typeof(fingerprint_json) = 'object'
        AND fingerprint_json ? 'schema_version' AND fingerprint_json->'schema_version' = '1'::jsonb),
    proxy_cipher bytea,
    proxy_nonce bytea CHECK (octet_length(proxy_nonce) = 12),
    proxy_wrapped_dek bytea,
    proxy_key_id text,
    bookmark_sync_mode bookmark_scope_mode NOT NULL DEFAULT 'account_shared',
    updated_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (user_id, id),
    CHECK (num_nonnulls(proxy_cipher, proxy_nonce, proxy_wrapped_dek, proxy_key_id) IN (0, 4))
);
CREATE INDEX profiles_recent_idx ON browser_profiles (user_id, updated_at DESC, id);

CREATE TABLE profile_templates (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    name text NOT NULL CHECK (length(btrim(name)) BETWEEN 1 AND 128),
    fingerprint_json jsonb NOT NULL CHECK (jsonb_typeof(fingerprint_json) = 'object'
        AND fingerprint_json ? 'schema_version' AND fingerprint_json->'schema_version' = '1'::jsonb),
    created_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (user_id, name)
);

CREATE TABLE bookmark_sync_state (
    user_id uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    scope_id uuid NOT NULL,
    profile_id uuid,
    latest_version bigint NOT NULL DEFAULT 0 CHECK (latest_version >= 0),
    min_available_version bigint NOT NULL DEFAULT 0 CHECK (min_available_version BETWEEN 0 AND latest_version),
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (user_id, scope_id),
    FOREIGN KEY (user_id, profile_id) REFERENCES browser_profiles (user_id, id) ON DELETE CASCADE,
    CHECK ((profile_id IS NULL AND scope_id = '00000000-0000-0000-0000-000000000000')
        OR (profile_id IS NOT NULL AND scope_id = profile_id))
);

CREATE TABLE bookmark_nodes (
    node_uuid uuid PRIMARY KEY,
    user_id uuid NOT NULL,
    scope_id uuid NOT NULL,
    parent_uuid uuid,
    root_kind bookmark_root,
    node_type bookmark_type NOT NULL,
    title text NOT NULL CHECK (length(title) <= 4096),
    url text,
    rank_key varchar(16) COLLATE "C" NOT NULL CHECK (rank_key ~ '^[0-9A-Za-z]{16}$'
        AND rank_key NOT IN ('0000000000000000','zzzzzzzzzzzzzzzz')),
    is_deleted boolean NOT NULL DEFAULT false,
    version bigint NOT NULL CHECK (version > 0),
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (user_id, scope_id, node_uuid),
    UNIQUE (user_id, scope_id, root_kind),
    FOREIGN KEY (user_id, scope_id) REFERENCES bookmark_sync_state ON DELETE CASCADE,
    FOREIGN KEY (user_id, scope_id, parent_uuid) REFERENCES bookmark_nodes (user_id, scope_id, node_uuid)
        DEFERRABLE INITIALLY DEFERRED,
    CHECK (node_uuid <> parent_uuid),
    CHECK ((node_type = 'folder' AND url IS NULL) OR (node_type = 'url' AND url IS NOT NULL AND url <> '')),
    CHECK ((parent_uuid IS NULL) = (root_kind IS NOT NULL)),
    CHECK (root_kind IS NULL OR (node_type = 'folder' AND NOT is_deleted))
);
CREATE INDEX nodes_delta_idx ON bookmark_nodes (user_id, scope_id, version, node_uuid);
CREATE INDEX nodes_children_idx ON bookmark_nodes (user_id, scope_id, parent_uuid, rank_key, node_uuid)
    WHERE NOT is_deleted;
CREATE INDEX nodes_archive_idx ON bookmark_nodes (updated_at) WHERE is_deleted;

-- 完整后像 + 窗口前最后后像可重建 30 天内任意已提交版本。
CREATE TABLE bookmark_revisions (
    user_id uuid NOT NULL,
    scope_id uuid NOT NULL,
    version bigint NOT NULL CHECK (version > 0),
    node_uuid uuid NOT NULL,
    node_image jsonb NOT NULL CHECK (jsonb_typeof(node_image) = 'object'),
    recorded_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (user_id, scope_id, version, node_uuid),
    FOREIGN KEY (user_id, scope_id) REFERENCES bookmark_sync_state ON DELETE CASCADE
);
CREATE INDEX revisions_node_idx ON bookmark_revisions (user_id, scope_id, node_uuid, version DESC);

CREATE TABLE bookmark_receipts (
    user_id uuid NOT NULL,
    scope_id uuid NOT NULL,
    batch_id uuid NOT NULL,
    request_hash bytea NOT NULL CHECK (octet_length(request_hash) = 32),
    response_json jsonb NOT NULL CHECK (jsonb_typeof(response_json) = 'object'),
    committed_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (user_id, scope_id, batch_id),
    FOREIGN KEY (user_id, scope_id) REFERENCES bookmark_sync_state ON DELETE CASCADE
);

CREATE TABLE extension_packages (
    user_id uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    crx_id text NOT NULL CHECK (crx_id ~ '^[a-p]{32}$'),
    version text NOT NULL CHECK (version ~ '^[0-9]+(\.[0-9]+){0,3}$'),
    object_key text NOT NULL CHECK (length(object_key) > 0),
    sha256 bytea NOT NULL CHECK (octet_length(sha256) = 32),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (user_id, crx_id, version),
    UNIQUE (user_id, crx_id, version, object_key, sha256)
);
CREATE TABLE account_extensions (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    crx_id text NOT NULL CHECK (crx_id ~ '^[a-p]{32}$'),
    scope extension_scope NOT NULL,
    target_profile_id uuid,
    version text NOT NULL CHECK (version ~ '^[0-9]+(\.[0-9]+){0,3}$'),
    download_url text NOT NULL,
    sha256 bytea NOT NULL CHECK (octet_length(sha256) = 32),
    enabled boolean NOT NULL DEFAULT true,
    auto_update boolean NOT NULL DEFAULT false,
    updated_at timestamptz NOT NULL DEFAULT now(),
    FOREIGN KEY (user_id, target_profile_id) REFERENCES browser_profiles (user_id, id) ON DELETE CASCADE,
    FOREIGN KEY (user_id, crx_id, version, download_url, sha256)
        REFERENCES extension_packages (user_id, crx_id, version, object_key, sha256),
    CHECK ((scope = 'global') = (target_profile_id IS NULL)),
    UNIQUE NULLS NOT DISTINCT (user_id, scope, target_profile_id, crx_id)
);
CREATE INDEX extensions_scope_idx ON account_extensions (user_id, scope, enabled);

COMMENT ON COLUMN users.id IS '自建账号 UUID';
COMMENT ON COLUMN users.email IS '归一化邮箱，忽略大小写唯一';
COMMENT ON COLUMN users.phone IS 'E.164 手机号';
COMMENT ON COLUMN users.password_hash IS '含参数与盐的 Argon2id PHC 字符串，纯验证码账号可空';
COMMENT ON COLUMN users.status IS '账号可用状态';
COMMENT ON COLUMN users.created_at IS '服务端创建时间';

COMMENT ON COLUMN user_sessions.id IS '设备会话链 ID，也是 JWT 的 sid';
COMMENT ON COLUMN user_sessions.user_id IS '凭据所属账号';
COMMENT ON COLUMN user_sessions.device_id IS '安装时生成的设备标识';
COMMENT ON COLUMN user_sessions.refresh_token_hash IS '当前不透明令牌的 SHA-256，32 字节';
COMMENT ON COLUMN user_sessions.expires_at IS '当前刷新令牌截止时间';
COMMENT ON COLUMN user_sessions.revoked_at IS '吊销时间，NULL 表示未吊销';
COMMENT ON COLUMN user_sessions.created_at IS '会话链创建时间';

COMMENT ON COLUMN session_refresh_history.token_hash IS '已轮换的 SHA-256 摘要';
COMMENT ON COLUMN session_refresh_history.session_id IS '所属会话链，命中旧摘要时吊销整链';
COMMENT ON COLUMN session_refresh_history.used_at IS '首次轮换时间';

COMMENT ON COLUMN browser_profiles.id IS '隔离环境 UUID，排除共享作用域保留值';
COMMENT ON COLUMN browser_profiles.user_id IS '环境所有者';
COMMENT ON COLUMN browser_profiles.name IS '管理端显示名称';
COMMENT ON COLUMN browser_profiles.fingerprint_json IS '带 schema_version 的内核配置对象';
COMMENT ON COLUMN browser_profiles.proxy_cipher IS '代理配置的 AES-256-GCM 密文（含标签）';
COMMENT ON COLUMN browser_profiles.proxy_nonce IS '每次加密新生成的 96 位 IV';
COMMENT ON COLUMN browser_profiles.proxy_wrapped_dek IS '由 KMS 包裹的数据密钥';
COMMENT ON COLUMN browser_profiles.proxy_key_id IS 'KMS 密钥版本标识';
COMMENT ON COLUMN browser_profiles.bookmark_sync_mode IS '默认跟随账号，可切换独立命名空间';
COMMENT ON COLUMN browser_profiles.updated_at IS '最近修改时间';

COMMENT ON COLUMN bookmark_sync_state.user_id IS '命名空间所有者';
COMMENT ON COLUMN bookmark_sync_state.scope_id IS '共享空间为全零 UUID，独立空间为环境 ID';
COMMENT ON COLUMN bookmark_sync_state.profile_id IS '独立环境外键，共享空间为空';
COMMENT ON COLUMN bookmark_sync_state.latest_version IS '行锁保护的最后一次提交版本';
COMMENT ON COLUMN bookmark_sync_state.min_available_version IS '仍能增量拉取的最小基线，过旧客户端重取快照';
COMMENT ON COLUMN bookmark_sync_state.updated_at IS '最后提交时间';

COMMENT ON COLUMN bookmark_nodes.node_uuid IS '原生/客户端生成的稳定节点 UUID';
COMMENT ON COLUMN bookmark_nodes.user_id IS '节点所属账号';
COMMENT ON COLUMN bookmark_nodes.scope_id IS '书签命名空间';
COMMENT ON COLUMN bookmark_nodes.parent_uuid IS '同空间父文件夹，仅永久根为空';
COMMENT ON COLUMN bookmark_nodes.root_kind IS '永久书签栏根或其他书签根';
COMMENT ON COLUMN bookmark_nodes.node_type IS '文件夹或网址';
COMMENT ON COLUMN bookmark_nodes.title IS '书签标题';
COMMENT ON COLUMN bookmark_nodes.url IS '网址节点地址，文件夹为空';
COMMENT ON COLUMN bookmark_nodes.rank_key IS '按 C 排序的 base62 分数位置';
COMMENT ON COLUMN bookmark_nodes.is_deleted IS '逻辑删除标志，保留最后有效内容以供冲突处理';
COMMENT ON COLUMN bookmark_nodes.version IS '最后修改对应的空间提交版本';
COMMENT ON COLUMN bookmark_nodes.created_at IS '首次创建时间';
COMMENT ON COLUMN bookmark_nodes.updated_at IS '服务端仲裁时间（UTC）';

COMMENT ON COLUMN bookmark_revisions.user_id IS '账号外键的一部分';
COMMENT ON COLUMN bookmark_revisions.scope_id IS '作用域外键的一部分';
COMMENT ON COLUMN bookmark_revisions.version IS '提交序号';
COMMENT ON COLUMN bookmark_revisions.node_uuid IS '历史节点标识，归档后仍可查询';
COMMENT ON COLUMN bookmark_revisions.node_image IS '该版本完整的节点后像（含墓碑及 rank）';
COMMENT ON COLUMN bookmark_revisions.recorded_at IS '保留窗口的服务端时间';

COMMENT ON COLUMN bookmark_receipts.user_id IS '批次所属账号';
COMMENT ON COLUMN bookmark_receipts.scope_id IS '批次命名空间';
COMMENT ON COLUMN bookmark_receipts.batch_id IS '端上生成的幂等 UUID';
COMMENT ON COLUMN bookmark_receipts.request_hash IS '规范请求 SHA-256，包括 base_version 和有序操作';
COMMENT ON COLUMN bookmark_receipts.response_json IS '首次提交的 ACK，重试原样返回';
COMMENT ON COLUMN bookmark_receipts.committed_at IS '首次提交时间';

COMMENT ON COLUMN account_extensions.id IS '账号插件分配 ID';
COMMENT ON COLUMN account_extensions.user_id IS '插件拥有者';
COMMENT ON COLUMN account_extensions.crx_id IS 'Chromium 扩展 ID，来自签名公钥';
COMMENT ON COLUMN account_extensions.scope IS '账号全局或环境专属';
COMMENT ON COLUMN account_extensions.target_profile_id IS '环境分配时必填，归属同一账号';
COMMENT ON COLUMN account_extensions.version IS 'CRX manifest 版本';
COMMENT ON COLUMN account_extensions.download_url IS '私有对象的稳定定位符，由 Hub 签发短期下载链接';
COMMENT ON COLUMN account_extensions.sha256 IS '经签名及内容校验的 CRX SHA-256';
COMMENT ON COLUMN account_extensions.enabled IS '是否安装或启用';
COMMENT ON COLUMN account_extensions.auto_update IS '用户是否允许自动升级';
COMMENT ON COLUMN account_extensions.updated_at IS '当前分配更新时间';

COMMENT ON COLUMN profile_templates.id IS '用户保存的模板 UUID';
COMMENT ON COLUMN profile_templates.user_id IS '模板所属账号';
COMMENT ON COLUMN profile_templates.name IS '账号内唯一模板名';
COMMENT ON COLUMN profile_templates.fingerprint_json IS '可再次应用或手动编辑的带版本环境参数';
COMMENT ON COLUMN profile_templates.created_at IS '模板创建时间';
COMMENT ON COLUMN extension_packages.user_id IS '上传或收藏此私有包的账号';
COMMENT ON COLUMN extension_packages.crx_id IS '从签名公钥验证的扩展 ID';
COMMENT ON COLUMN extension_packages.version IS '不可覆盖的 manifest 版本';
COMMENT ON COLUMN extension_packages.object_key IS 'S3/OSS 稳定的私有对象定位符';
COMMENT ON COLUMN extension_packages.sha256 IS 'CRX 实际内容的 SHA-256';
COMMENT ON COLUMN extension_packages.created_at IS '上传或收藏完成时间';

COMMIT;
