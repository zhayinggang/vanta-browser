#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
# Disposable database, no published ports and no persistent development volume.
cid=$(docker run --rm -d -e POSTGRES_HOST_AUTH_METHOD=trust postgres:16-alpine)
trap 'docker stop "$cid" >/dev/null' EXIT
attempt=0
until docker exec "$cid" pg_isready -h 127.0.0.1 -U postgres >/dev/null 2>&1; do
    attempt=$((attempt + 1))
    [ "$attempt" -lt 60 ] || exit 1
    sleep 1
done
docker exec -i "$cid" psql -X -v ON_ERROR_STOP=1 -U postgres < migrations/0001_init.sql
docker exec -i "$cid" psql -X -v ON_ERROR_STOP=1 -U postgres < scripts/schema-smoke.sql
