BEGIN;
DO $check$
DECLARE
    alice uuid := gen_random_uuid();
    bob uuid := gen_random_uuid();
    profile uuid := gen_random_uuid();
    shared uuid := '00000000-0000-0000-0000-000000000000';
    folder uuid := gen_random_uuid();
    ext text := repeat('a',32);
    digest bytea := decode(repeat('aa',32),'hex');
BEGIN
    IF current_setting('server_version_num')::int / 10000 <> 16 THEN RAISE EXCEPTION 'expected PostgreSQL 16'; END IF;
    INSERT INTO users (id,email) VALUES (alice,'Alice@example.test'),(bob,'bob@example.test');
    BEGIN
        INSERT INTO users (email) VALUES ('alice@example.test');
        RAISE EXCEPTION 'case folded duplicate accepted';
    EXCEPTION WHEN unique_violation THEN NULL;
    END;
    INSERT INTO extension_packages(user_id,crx_id,version,object_key,sha256)
        VALUES (alice,ext,'1.0','private/test.crx',digest);
    INSERT INTO account_extensions(user_id,crx_id,scope,version,download_url,sha256)
        VALUES (alice,ext,'global','1.0','private/test.crx',digest);
    BEGIN
        INSERT INTO account_extensions(user_id,crx_id,scope,version,download_url,sha256)
            VALUES (bob,ext,'global','1.0','private/test.crx',digest);
        RAISE EXCEPTION 'cross-account package accepted';
    EXCEPTION WHEN foreign_key_violation THEN NULL;
    END;
    INSERT INTO browser_profiles(id,user_id,name,fingerprint_json) VALUES (profile,alice,'Demo','{"schema_version":1}');
    INSERT INTO bookmark_sync_state(user_id,scope_id,profile_id) VALUES (alice,shared,NULL),(alice,profile,profile),(bob,shared,NULL);
    BEGIN
        INSERT INTO bookmark_sync_state(user_id,scope_id,profile_id) VALUES (bob,profile,profile);
        RAISE EXCEPTION 'cross-account scope accepted';
    EXCEPTION WHEN foreign_key_violation THEN NULL;
    END;
    INSERT INTO bookmark_nodes(node_uuid,user_id,scope_id,root_kind,node_type,title,rank_key,version)
        VALUES (folder,alice,shared,'bookmark_bar','folder','Toolbar','V000000000000000',1);
    SET CONSTRAINTS ALL IMMEDIATE;
    BEGIN
        INSERT INTO bookmark_nodes(node_uuid,user_id,scope_id,parent_uuid,node_type,title,url,rank_key,version)
            VALUES (gen_random_uuid(),bob,shared,folder,'url','x','https://example.test','V000000000000000',1);
        RAISE EXCEPTION 'cross-account parent accepted';
    EXCEPTION WHEN foreign_key_violation THEN NULL;
    END;
    IF EXISTS (SELECT FROM pg_attribute a JOIN pg_class c ON c.oid=a.attrelid
               WHERE c.relnamespace='public'::regnamespace AND c.relkind='r'
               AND a.attnum>0 AND NOT a.attisdropped AND col_description(c.oid,a.attnum) IS NULL)
        THEN RAISE EXCEPTION 'missing column comment'; END IF;
END $check$;
ROLLBACK;
