\set owner '00000000-0000-4000-8000-000000000101'
\set session '00000000-0000-4000-8000-000000000102'
\set device '00000000-0000-4000-8000-000000000103'
\set shared '00000000-0000-0000-0000-000000000000'
\set bar '00000000-0000-4000-8000-000000000104'
\set node '00000000-0000-4000-8000-000000000106'
\set target_batch '00000000-0000-4000-8000-000000000107'
\set later_batch '00000000-0000-4000-8000-000000000108'
SELECT :'phase'='base' AS base, :'phase'='target' AS target, :'phase'='later' AS later \gset

BEGIN;
\if :base
INSERT INTO users (id,email) VALUES (:'owner','restore-fixture@example.invalid');
INSERT INTO user_sessions (id,user_id,device_id,refresh_token_hash,expires_at)
VALUES (:'session',:'owner',:'device',decode(repeat('11',32),'hex'),now()+interval '30 days');
INSERT INTO bookmark_sync_state (user_id,scope_id,latest_version) VALUES (:'owner',:'shared',1);
INSERT INTO bookmark_nodes
    (node_uuid,user_id,scope_id,root_kind,node_type,title,rank_key,version)
VALUES
    (:'bar',:'owner',:'shared','bookmark_bar','folder','Bookmarks','F000000000000000',1),
    ('00000000-0000-4000-8000-000000000105',:'owner',:'shared','other','folder','Other','V000000000000000',1);
\elif :target
INSERT INTO session_refresh_history (token_hash,session_id)
VALUES (decode(repeat('11',32),'hex'),:'session');
UPDATE user_sessions SET refresh_token_hash=decode(repeat('22',32),'hex') WHERE id=:'session';
INSERT INTO bookmark_nodes
    (node_uuid,user_id,scope_id,parent_uuid,node_type,title,url,rank_key,version)
VALUES
    (:'node',:'owner',:'shared',:'bar','url','Target checkpoint','https://restore-fixture.example.invalid/','H000000000000000',2);
UPDATE bookmark_sync_state SET latest_version=2,updated_at=now()
WHERE user_id=:'owner' AND scope_id=:'shared';
INSERT INTO bookmark_receipts (user_id,scope_id,batch_id,request_hash,response_json)
VALUES (:'owner',:'shared',:'target_batch',decode(repeat('aa',32),'hex'),
    jsonb_build_object('batch_id',:'target_batch'::text,'new_version',2,'applied_count',1,'conflicts_resolved',0));
\elif :later
UPDATE user_sessions SET revoked_at=now() WHERE id=:'session';
UPDATE bookmark_nodes SET is_deleted=true,version=3,updated_at=now() WHERE node_uuid=:'node';
UPDATE bookmark_sync_state SET latest_version=3,updated_at=now()
WHERE user_id=:'owner' AND scope_id=:'shared';
DELETE FROM bookmark_receipts WHERE user_id=:'owner' AND scope_id=:'shared' AND batch_id=:'target_batch';
INSERT INTO bookmark_receipts (user_id,scope_id,batch_id,request_hash,response_json)
VALUES (:'owner',:'shared',:'later_batch',decode(repeat('bb',32),'hex'),
    jsonb_build_object('batch_id',:'later_batch'::text,'new_version',3,'applied_count',1,'conflicts_resolved',0));
\endif

INSERT INTO bookmark_revisions (user_id,scope_id,version,node_uuid,node_image)
SELECT n.user_id,n.scope_id,n.version,n.node_uuid,to_jsonb(n)-'user_id'-'scope_id'
FROM bookmark_nodes n
WHERE n.user_id=:'owner' AND n.scope_id=:'shared'
ON CONFLICT (user_id,scope_id,version,node_uuid) DO NOTHING;
COMMIT;
