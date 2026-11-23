#!/usr/bin/env bash
# Run the Playwright smoke tests against a fresh local site.
#
#   PG_URL=postgres://postgres:postgres@127.0.0.1:5432 frontend/e2e/run-local.sh
#
# Creates database loom_e2e, installs the demo app, builds the frontend,
# starts `loom serve` on $PORT (8800), runs the tests and stops the server.
# The frontend is built into the temporary site, not frontend/dist.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
repo="$(cd "$here/../.." && pwd)"
pg="${PG_URL:-postgres://postgres:postgres@127.0.0.1:5432}"
port="${PORT:-8800}"
site="$(mktemp -d)"
# Only the server: a bare `kill 0` would end the whole process group.
trap 'if [ -n "${server:-}" ]; then kill "$server" 2>/dev/null || true; fi; rm -rf "$site"' EXIT

psql "$pg/postgres" -qc 'DROP DATABASE IF EXISTS loom_e2e' -c 'CREATE DATABASE loom_e2e'
export DATABASE_URL="$pg/loom_e2e"

(cd "$repo" && cargo build -q -p loom_cli)
(cd "$repo/frontend" && npx tsc -b && npx vite build --outDir "$site/dist" --emptyOutDir >/dev/null)

mkdir -p "$site/apps" "$site/sites/e2e"
cp -r "$here/demo-app" "$site/apps/demo"
# The shop the WhatsApp Assistant example answers about.
cp -r "$repo/examples/shop" "$site/apps/shop"
# The assistant replays the recorded gym transcript, and Plugin Studio's
# agent the overdue-reminders one (no model calls).
cat > "$site/sites/e2e/site_config.json" <<JSON
{
  "assistant": {
    "provider": "replay",
    "transcript": "$repo/crates/loom_tests/fixtures/gym_transcript.json",
    "studio_transcript": "$repo/crates/loom_tests/fixtures/studio_overdue_transcript.json"
  },
  "plugin_studio": { "dry_run_seconds": 15 }
}
JSON
ln -s "$repo/core_doctypes" "$site/core_doctypes"
cd "$site"
"$repo/target/debug/loom_cli" install-app demo >/dev/null
"$repo/target/debug/loom_cli" install-app shop >/dev/null
"$repo/target/debug/loom_cli" serve --port "$port" --host 127.0.0.1 --frontend-dir "$site/dist" >"$site/serve.log" 2>&1 &
server=$!
for _ in $(seq 1 30); do curl -fs "http://127.0.0.1:$port/api/health" >/dev/null && break; sleep 1; done

# The site's folder, for CLI commands that need its config (plugin secrets).
cd "$repo/frontend" && LOOM_E2E_URL="http://127.0.0.1:$port" LOOM_E2E_SITE_DIR="$site" npx playwright test "$@"
