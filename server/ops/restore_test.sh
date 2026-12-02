#!/usr/bin/env bash
set -Eeuo pipefail
cd "$(dirname "$0")/.."

image=postgres:16-alpine
tag="vanta-pitr-$(openssl rand -hex 8)"
primary=
restored=
volumes=()
stage=provision

cleanup() {
    local result=$? id volume
    if (( result != 0 )); then printf 'PITR failed during %s\n' "$stage" >&2; fi
    for id in "$restored" "$primary"; do
        if [[ -n "$id" ]]; then docker rm -fv "$id" >/dev/null || result=1; fi
    done
    for volume in "${volumes[@]}"; do
        docker volume rm "$volume" >/dev/null || result=1
    done
    if (( result == 0 )); then printf 'PITR containers and volumes removed\n'; fi
    exit "$result"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM

primary_data="$tag-primary"
base="$tag-base"
archive="$tag-wal"
restored_data="$tag-restored"
for volume in "$primary_data" "$base" "$archive" "$restored_data"; do
    docker volume create --label "vanta.drill=$tag" "$volume" >/dev/null
    volumes+=("$volume")
done

docker run --rm --network none \
    --mount "type=volume,src=$base,dst=/backup" \
    --mount "type=volume,src=$archive,dst=/archive" \
    --mount "type=volume,src=$restored_data,dst=/restored" \
    --entrypoint sh "$image" -ec 'chown postgres:postgres /backup /archive /restored && chmod 700 /backup /archive /restored'

# The drill uses disposable data and never exposes the server outside its container.
primary=$(docker run -d --network none --label "vanta.drill=$tag" \
    -e POSTGRES_HOST_AUTH_METHOD=trust -e POSTGRES_DB=vanta_restore_test \
    --mount "type=volume,src=$primary_data,dst=/var/lib/postgresql/data" \
    --mount "type=volume,src=$base,dst=/backup" \
    --mount "type=volume,src=$archive,dst=/archive" "$image" \
    -c shared_buffers=32MB -c wal_level=replica -c archive_mode=on \
    -c 'archive_command=if test -f /archive/%f; then cmp -s "%p" /archive/%f; else cp "%p" /archive/%f.tmp && mv /archive/%f.tmp /archive/%f; fi')

db() {
    local id=$1
    shift
    docker exec -i --user postgres -e PGTZ=UTC "$id" \
        psql -XqAt -v ON_ERROR_STOP=1 -d vanta_restore_test "$@"
}

wait_for() {
    local attempt
    for (( attempt=0; attempt<60; attempt++ )); do
        if "$@"; then return 0; fi
        sleep 1
    done
    return 1
}

snapshot() {
    db "$1" <<'SQL'
SELECT jsonb_build_object(
    'state', (SELECT jsonb_agg(to_jsonb(s) ORDER BY user_id, scope_id) FROM bookmark_sync_state s),
    'nodes', (SELECT jsonb_agg(to_jsonb(n) ORDER BY node_uuid) FROM bookmark_nodes n),
    'history', (SELECT jsonb_agg(to_jsonb(r) ORDER BY user_id, scope_id, version, node_uuid) FROM bookmark_revisions r),
    'sessions', (SELECT jsonb_agg(to_jsonb(s) ORDER BY id) FROM user_sessions s),
    'refresh_history', (SELECT jsonb_agg(to_jsonb(h) ORDER BY token_hash) FROM session_refresh_history h),
    'receipts', (SELECT jsonb_agg(to_jsonb(r) ORDER BY user_id, scope_id, batch_id) FROM bookmark_receipts r)
);
SQL
}

stage=initialize
wait_for docker exec "$primary" pg_isready -q -h 127.0.0.1 -U postgres -d vanta_restore_test
db "$primary" < migrations/0001_init.sql
db "$primary" -v phase=base < ops/pitr_fixture.sql
base_state=$(snapshot "$primary")

stage=backup
docker exec --user postgres "$primary" pg_basebackup -w -h /var/run/postgresql -U postgres \
    -D /backup --format=plain --wal-method=stream --checkpoint=fast
docker exec --user postgres "$primary" pg_verifybackup /backup >/dev/null
printf 'Verified PostgreSQL 16 physical base backup\n'

stage=archive
db "$primary" -v phase=target < ops/pitr_fixture.sql
target=$(db "$primary" -c 'SELECT clock_timestamp()')
expected=$(snapshot "$primary")
db "$primary" -v phase=later < ops/pitr_fixture.sql
after=$(snapshot "$primary")
[[ -n "$expected" && "$expected" != "$base_state" && "$expected" != "$after" ]]
wal=$(db "$primary" -c 'SELECT pg_walfile_name(pg_current_wal_insert_lsn())')
[[ "$wal" =~ ^[[:xdigit:]]{24}$ ]]
db "$primary" -c 'SELECT pg_switch_wal()' >/dev/null
wait_for docker exec "$primary" test -s "/archive/$wal"
docker stop --time 10 "$primary" >/dev/null

stage=recover
docker run --rm --network none \
    --mount "type=volume,src=$base,dst=/backup,readonly" \
    --mount "type=volume,src=$restored_data,dst=/restored" \
    --entrypoint sh "$image" -ec '
        cp -a /backup/. /restored/
        touch /restored/recovery.signal
        chown postgres:postgres /restored/recovery.signal
    '
restored=$(docker run -d --network none --label "vanta.drill=$tag" \
    --mount "type=volume,src=$restored_data,dst=/var/lib/postgresql/data" \
    --mount "type=volume,src=$archive,dst=/archive,readonly" "$image" \
    -c shared_buffers=32MB -c archive_mode=off \
    -c 'restore_command=test -f /archive/%f && cp /archive/%f "%p"' \
    -c "recovery_target_time=$target" -c recovery_target_action=promote)

promoted() {
    [[ "$(db "$restored" -c 'SELECT NOT pg_is_in_recovery()' 2>/dev/null)" == t ]]
}
wait_for promoted

stage=compare
actual=$(snapshot "$restored")
[[ "$actual" == "$expected" ]]
printf 'PITR passed: matched target watermark, nodes, revisions, sessions and idempotency receipts\n'
