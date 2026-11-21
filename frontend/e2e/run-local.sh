#!/usr/bin/env bash
# Run the Playwright smoke tests against a fresh local site.
#
#   PG_URL=postgres://postgres:postgres@127.0.0.1:5432 frontend/e2e/run-local.sh
#
# Creates database loom_e2e, installs the demo app, builds the frontend,
# starts `loom serve` on port 8800, runs the tests and stops the server.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
repo="$(cd "$here/../.." && pwd)"
pg="${PG_URL:-postgres://postgres:postgres@127.0.0.1:5432}"
site="$(mktemp -d)"
trap 'kill ${server:-0} 2>/dev/null || true; rm -rf "$site"' EXIT

psql "$pg/postgres" -qc 'DROP DATABASE IF EXISTS loom_e2e' -c 'CREATE DATABASE loom_e2e'
export DATABASE_URL="$pg/loom_e2e"

(cd "$repo" && cargo build -q -p loom_cli)
(cd "$repo/frontend" && npm run -s build)

mkdir -p "$site/apps" "$site/sites/e2e"
cp -r "$here/demo-app" "$site/apps/demo"
# The assistant replays the recorded gym transcript (no model calls).
cat > "$site/sites/e2e/site_config.json" <<JSON
{ "assistant": { "provider": "replay", "transcript": "$repo/crates/loom_tests/fixtures/gym_transcript.json" } }
JSON
ln -s "$repo/core_doctypes" "$site/core_doctypes"
cd "$site"
"$repo/target/debug/loom_cli" install-app demo >/dev/null
"$repo/target/debug/loom_cli" serve --port 8800 --host 127.0.0.1 --frontend-dir "$repo/frontend/dist" >"$site/serve.log" 2>&1 &
server=$!
for _ in $(seq 1 30); do curl -fs http://127.0.0.1:8800/api/health >/dev/null && break; sleep 1; done

cd "$repo/frontend" && LOOM_E2E_URL=http://127.0.0.1:8800 npx playwright test "$@"
