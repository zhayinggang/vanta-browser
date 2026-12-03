.PHONY: dev-infra stop-infra check-infra dev-cert dev-server test-server test-db test-sdk bindings test-desktop test-desktop-mcp test-patches test-contracts check

dev-infra:
	docker compose -f server/docker-compose.yml up -d --wait

stop-infra:
	docker compose -f server/docker-compose.yml stop

check-infra:
	VANTA_PG_PASSWORD=compose-validation-only docker compose -f server/docker-compose.yml config --quiet

dev-cert:
	@mkdir -p .local/tls
	@if [ ! -s .local/tls/server.crt ] || [ ! -s .local/tls/server.key ]; then \
	  umask 077 && openssl req -newkey rsa:2048 -nodes -x509 -days 30 -config server/dev-tls.cnf \
	    -keyout .local/tls/server.key -out .local/tls/server.crt; \
	fi

dev-server: dev-cert
	cd server && VANTA_TLS_CERT=../.local/tls/server.crt VANTA_TLS_KEY=../.local/tls/server.key go run ./cmd/api

test-server:
	cd server && go vet ./... && go test ./...

test-db:
	sh server/scripts/test-migration.sh

test-sdk:
	cd core-sdk && cargo check --workspace --all-targets --locked && cargo test --workspace --locked
	sh core-sdk/scripts/test-ffi.sh

bindings:
	sh core-sdk/scripts/bindings.sh

test-desktop:
	cd desktop && pnpm typecheck && pnpm build && pnpm test

test-desktop-mcp: test-desktop
	cargo test --locked --manifest-path desktop/daemon/Cargo.toml
	cargo build --locked --manifest-path desktop/daemon/Cargo.toml
	node --test desktop/electron/tests/process.test.cjs
	python3 -B -u desktop/daemon/tests/server_mcp.py
	cd desktop && pnpm exec playwright test tests/server-mcp.spec.ts

test-patches:
	python3 -m unittest discover -s chromium-patches/tests -p 'test_*.py' -v

test-contracts:
	cmp docs/design/database-schema.sql server/migrations/0001_init.sql
	cd server && go test ./internal/router -run '^TestOpenAPIContract$$' -count=1

check: check-infra test-contracts test-server test-sdk test-desktop test-patches
