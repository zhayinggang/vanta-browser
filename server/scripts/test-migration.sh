#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
# Disposable dependencies on random loopback ports, separate from development data.
cid=
rid=
cleanup() {
    result=$?
    if [ -n "$rid" ]; then docker stop "$rid" >/dev/null || result=1; fi
    if [ -n "$cid" ]; then docker stop "$cid" >/dev/null || result=1; fi
    exit "$result"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM
POSTGRES_PASSWORD=$(openssl rand -hex 24)
REDISCLI_AUTH=$(openssl rand -hex 24)
export POSTGRES_PASSWORD REDISCLI_AUTH
cid=$(docker run --rm -d -p 127.0.0.1::5432 -e POSTGRES_PASSWORD -e POSTGRES_DB=vanta_registration_test postgres:16-alpine)
rid=$(docker run --rm -d -p 127.0.0.1::6379 -e REDISCLI_AUTH redis:7-alpine sh -c \
    'exec docker-entrypoint.sh redis-server --save "" --appendonly no --requirepass "$REDISCLI_AUTH"')
attempt=0
until docker exec "$cid" pg_isready -h 127.0.0.1 -U postgres >/dev/null 2>&1 &&
    [ "$(docker exec "$rid" redis-cli ping)" = PONG ]; do
    attempt=$((attempt + 1))
    [ "$attempt" -lt 60 ] || exit 1
    sleep 1
done
docker exec -i "$cid" psql -X -v ON_ERROR_STOP=1 -U postgres -d vanta_registration_test < migrations/0001_init.sql
docker exec -i "$cid" psql -X -v ON_ERROR_STOP=1 -U postgres -d vanta_registration_test < scripts/schema-smoke.sql
pg_addr=$(docker port "$cid" 5432/tcp)
redis_addr=$(docker port "$rid" 6379/tcp)
VANTA_TEST_DATABASE_URL="postgres://postgres:$POSTGRES_PASSWORD@$pg_addr/vanta_registration_test?sslmode=disable" \
VANTA_TEST_REDIS_ADDR="$redis_addr" go test -tags=integration -race -count=1 ./internal/auth/... ./internal/profile/... ./internal/bookmark/... ./internal/realtime/... ./internal/extension/...
