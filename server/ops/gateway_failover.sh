#!/usr/bin/env bash
set -Eeuo pipefail
cd "$(dirname "$0")/.."

work=$(mktemp -d "${TMPDIR:-/tmp}/vanta-gateway.XXXXXXXX")
tag="vanta-gateway-$(openssl rand -hex 8)"
primary=
redis=

cleanup() {
    local result=$? id
    if [[ -n "$redis" ]]; then docker unpause "$redis" >/dev/null 2>&1 || true; fi
    for id in "$redis" "$primary"; do
        if [[ -n "$id" ]]; then docker rm -fv "$id" >/dev/null || result=1; fi
    done
    rm -rf -- "$work" || result=1
    if (( result == 0 )); then printf 'Gateway drill containers, volumes and temporary files removed\n'; fi
    exit "$result"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM

POSTGRES_PASSWORD=$(openssl rand -hex 24)
REDISCLI_AUTH=$(openssl rand -hex 24)
export POSTGRES_PASSWORD REDISCLI_AUTH
primary=$(docker run -d --label "vanta.drill=$tag" -p 127.0.0.1::5432 -e POSTGRES_PASSWORD \
    -e POSTGRES_DB=vanta_gateway_test postgres:16-alpine)
redis=$(docker run -d --label "vanta.drill=$tag" -p 127.0.0.1::6379 -e REDISCLI_AUTH redis:7-alpine sh -c \
    'exec docker-entrypoint.sh redis-server --save "" --appendonly no --requirepass "$REDISCLI_AUTH"')
attempt=0
until docker exec "$primary" pg_isready -q -h 127.0.0.1 -U postgres -d vanta_gateway_test &&
    [[ "$(docker exec "$redis" redis-cli ping)" == PONG ]]; do
    attempt=$((attempt+1))
    if (( attempt >= 60 )); then printf 'Gateway drill dependencies did not start\n' >&2; exit 1; fi
    sleep 1
done
docker exec -i "$primary" psql -Xq -v ON_ERROR_STOP=1 -U postgres -d vanta_gateway_test < migrations/0001_init.sql

openssl req -newkey rsa:2048 -nodes -x509 -days 1 -config dev-tls.cnf \
    -keyout "$work/server.key" -out "$work/server.crt" >/dev/null 2>&1
go build -o "$work/vanta-api" ./cmd/api
pg_addr=$(docker port "$primary" 5432/tcp)
redis_addr=$(docker port "$redis" 6379/tcp)

VANTA_DRILL_WORK="$work" VANTA_DRILL_REDIS="$redis" VANTA_DRILL_TAG="$tag" \
VANTA_DRILL_PG_URL="postgres://postgres:$POSTGRES_PASSWORD@$pg_addr/vanta_gateway_test?sslmode=disable" \
VANTA_DRILL_REDIS_URL="redis://:$REDISCLI_AUTH@$redis_addr?read_timeout=1s&write_timeout=1s&dial_timeout=1s" \
    go test -tags=rehearsal -race -v -count=1 -timeout=2m ./ops -run '^TestGatewayFailover$'
