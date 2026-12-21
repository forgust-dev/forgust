# shellcheck shell=bash disable=SC2034  # sets variables for the script that sources it
# Sourced by bench/run.sh and bench/runners.sh: a release server on a scratch database.
#
# The caller sets ADMIN_URL (an admin URL of a Postgres it may create databases in),
# DB (the scratch database), WORK (a scratch folder), PORT and BIN (target/release).
# `bench_db` creates the database; `bench_server` starts the server on it, with an
# admin `bench`, and sets SERVER (its pid), API, and TOKEN (a personal access token);
# `bench_stop` stops the server and drops the database. `call` is an API call with
# the admin's session, `json KEY` reads a key of the JSON on stdin.

# psql, else the one in the Postgres image
pg() { if command -v psql >/dev/null; then psql "$@"; else docker run --rm --network host "${PG_IMAGE:-postgres:17}" psql "$@"; fi; }

json() { python3 -c "import sys,json; print(json.load(sys.stdin)[\"$1\"])"; }

call() { curl -sf -b "$WORK/jar" -H "x-csrf-token: $CSRF" -H 'content-type: application/json' "$@"; }

bench_db() { pg "$ADMIN_URL" -qc "CREATE DATABASE $DB"; }

bench_server() {
  export FORGUST_DATABASE__URL="${ADMIN_URL%/*}/$DB" FORGUST_SERVER__DATA_DIR="$WORK/data" \
    FORGUST_SERVER__LISTEN="127.0.0.1:$PORT" FORGUST_SERVER__EXTERNAL_URL="http://127.0.0.1:$PORT" \
    FORGUST_SERVER__SSH_LISTEN='' FORGUST_SERVER__RELEASE_CHECK_URL='' FORGUST_TELEMETRY__LOG_FILTER=warn
  "$BIN/forgust" admin create-user --username bench --email bench@example.com --password benchpassword --admin >/dev/null
  "$BIN/forgust" serve > "$WORK/server.log" 2>&1 &
  SERVER=$!
  for _ in $(seq 1 60); do curl -sf "127.0.0.1:$PORT/health" >/dev/null && break; sleep 0.5; done
  API="http://127.0.0.1:$PORT/api/v1"
  CSRF=$(curl -s -c "$WORK/jar" -X POST "$API/auth/login" -H 'content-type: application/json' \
    -d '{"login":"bench","password":"benchpassword"}' | python3 -c 'import sys,json; print(json.load(sys.stdin)["session"]["csrf_token"])')
  TOKEN=$(call -X POST "$API/user/tokens" -d '{"name":"bench","scopes":["api","read_repository","write_repository"]}' | json token)
}

bench_stop() {
  kill "${SERVER:-0}" 2>/dev/null || true
  pg "$ADMIN_URL" -qc "DROP DATABASE IF EXISTS $DB WITH (FORCE)" || true
}
