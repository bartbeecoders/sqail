#!/usr/bin/env bash
# Manage the test databases, in Kiri when it is installed, else in podman.
# SQAIL_CONTAINER_ENGINE=kiri|podman overrides that.
#   scripts/db.sh up       start + seed Postgres, SQL Server and the SQLite file
#   scripts/db.sh down     stop containers (data kept)
#   scripts/db.sh reset    destroy containers + data, then `up` again
#   scripts/db.sh destroy  remove containers, volumes and the sqlite file
#   scripts/db.sh status   show containers and connection strings
#   scripts/db.sh logs     follow container logs
#   scripts/db.sh psql     open psql on the test Postgres
#   scripts/db.sh sqlcmd   open sqlcmd on the test SQL Server
source "$(dirname "${BASH_SOURCE[0]}")/common.sh"

if [[ -z "${SQAIL_CONTAINER_ENGINE:-}" ]]; then
    if command -v kiri >/dev/null; then SQAIL_CONTAINER_ENGINE=kiri; else SQAIL_CONTAINER_ENGINE=podman; fi
fi
ENGINE=$SQAIL_CONTAINER_ENGINE
CONTAINERS=(sqail-postgres sqail-mssql)

exists() { "$ENGINE" container inspect "$1" >/dev/null 2>&1; }

wait_for() {  # name, command...
    local name=$1; shift
    printf '    waiting for %s ' "$name"
    for _ in $(seq 1 90); do
        if "$@" >/dev/null 2>&1; then echo; ok "$name ready"; return 0; fi
        printf '.'; sleep 2
    done
    echo; die "$name did not become ready (scripts/db.sh logs)"
}

sqlcmd_in() { "$ENGINE" exec sqail-mssql /opt/mssql-tools18/bin/sqlcmd -C -S localhost -U sa -P "$MSSQL_SA_PASSWORD" -b "$@"; }

mssql_has() { [[ "$(sqlcmd_in -h -1 -W -Q "SET NOCOUNT ON; SELECT CASE WHEN OBJECT_ID('sqail_test.$1') IS NULL THEN 0 ELSE 1 END")" == "1" ]]; }

seed_mssql() {
    if mssql_has sales.type_zoo; then
        ok "mssql already seeded"
    else
        info "seeding SQL Server"
        for f in "$ROOT"/dev/seed/mssql/*.sql; do
            sqlcmd_in -i "/seed/$(basename "$f")" >/dev/null \
                || die "seeding $(basename "$f") failed — fix it, then: scripts/db.sh reset"
        done
        ok "mssql seeded"
    fi
    # Added after the first seed: bring older dev databases up to date.
    if ! mssql_has sales.big_orders; then
        info "adding sales.big_orders (1,000,000 rows)"
        sqlcmd_in -i /seed/10_big_orders.sql >/dev/null || die "seeding 10_big_orders.sql failed"
        ok "sales.big_orders added"
    fi
}

seed_sqlite() {
    local db="$DATA_DIR/sqail_test.db"
    mkdir -p "$DATA_DIR"
    if [[ -f "$db" ]]; then ok "sqlite already seeded ($db)"; return; fi
    info "building SQLite test database"
    if command -v sqlite3 >/dev/null; then
        sqlite3 "$db" < "$ROOT/dev/seed/sqlite/seed.sql"
    else  # fall back to a throwaway container
        "$ENGINE" run --rm -v "$DATA_DIR:/data" -v "$ROOT/dev/seed/sqlite:/seed:ro" docker.io/library/alpine:3 \
            sh -c 'apk add -q sqlite && sqlite3 /data/sqail_test.db < /seed/seed.sql'
    fi
    ok "sqlite seeded ($db)"
}

status() {
    "$ENGINE" ps -a --filter name=sqail- --format 'table {{.Names}}\t{{.Status}}\t{{.Ports}}'
    cat <<INFO

  postgres  postgres://sqail:sqail_dev_pw@127.0.0.1:55432/sqail_test
  mssql     server=127.0.0.1,51433  db=sqail_test  user=sqail|sa  pw=$MSSQL_SA_PASSWORD
  sqlite    $DATA_DIR/sqail_test.db
INFO
}

# Containers are defined here with plain `run` commands that Kiri and podman
# both take — no compose provider needed, and the same definitions work on
# Windows (db.ps1).
# DEV ONLY: these credentials are throwaway. Ports bind to 127.0.0.1 only and
# are non-standard so they never clash with a real local server.
start_postgres() {
    if exists sqail-postgres; then "$ENGINE" start sqail-postgres >/dev/null; return; fi
    "$ENGINE" run -d --name sqail-postgres \
        -e POSTGRES_USER=sqail -e POSTGRES_PASSWORD=sqail_dev_pw -e POSTGRES_DB=sqail_test \
        -p 127.0.0.1:55432:5432 \
        -v sqail-pgdata:/var/lib/postgresql/data \
        -v "$ROOT/dev/seed/postgres:/docker-entrypoint-initdb.d:ro" \
        docker.io/library/postgres:17-alpine >/dev/null
}

start_mssql() {
    if exists sqail-mssql; then "$ENGINE" start sqail-mssql >/dev/null; return; fi
    "$ENGINE" run -d --name sqail-mssql \
        -e ACCEPT_EULA=Y -e MSSQL_PID=Developer -e "MSSQL_SA_PASSWORD=$MSSQL_SA_PASSWORD" \
        -p 127.0.0.1:51433:1433 \
        -v sqail-mssqldata:/var/opt/mssql \
        -v "$ROOT/dev/seed/mssql:/seed:ro" \
        mcr.microsoft.com/mssql/server:2022-latest >/dev/null
}

down() {
    # The image's launcher script ignores SIGTERM, so ask SQL Server itself to stop.
    sqlcmd_in -Q SHUTDOWN >/dev/null 2>&1 || true
    for c in "${CONTAINERS[@]}"; do
        if exists "$c"; then "$ENGINE" stop -t 30 "$c" >/dev/null; fi
    done
    ok "stopped"
}

destroy() {
    for c in "${CONTAINERS[@]}"; do
        if exists "$c"; then "$ENGINE" rm -f "$c" >/dev/null; fi
    done
    "$ENGINE" volume rm -f sqail-pgdata sqail-mssqldata >/dev/null 2>&1 || true
    rm -rf "$DATA_DIR"
    ok "containers, volumes and sqlite file removed"
}

# Older checkouts ran the databases in podman; those copies hold the same ports.
# Stop them; their containers and volumes are kept.
stop_podman_leftovers() {
    [[ "$ENGINE" != podman ]] && command -v podman >/dev/null || return 0
    local running
    running=$(podman ps --filter 'name=^sqail-(postgres|mssql)$' --format '{{.Names}}' 2>/dev/null | xargs) || return 0
    [[ -n "$running" ]] || return 0
    info "stopping the old podman copies ($running; data kept)"
    # shellcheck disable=SC2086  # one word per container
    podman stop -t 30 $running >/dev/null || die "could not stop them — try: podman stop $running"
}

up() {
    need "$ENGINE" "install Kiri (https://runkiri.com) or podman (omarchy: sudo pacman -S podman)"
    "$ENGINE" ps >/dev/null || die "$ENGINE is not answering (kiri: try 'kiri engine start')"
    stop_podman_leftovers
    info "starting test databases in $ENGINE"
    start_postgres
    start_mssql
    wait_for postgres "$ENGINE" exec sqail-postgres psql -U sqail -d sqail_test -tAc "SELECT 1 FROM sales.type_zoo LIMIT 1"
    # After a restart the server answers before sqail_test is recovered; USE fails until then.
    wait_for mssql sqlcmd_in -Q "IF DB_ID('sqail_test') IS NOT NULL EXEC('USE sqail_test')"
    seed_mssql
    seed_sqlite
    status
}

case "${1:-status}" in
    up)     up ;;
    down)   down ;;
    reset)  destroy; up ;;
    destroy) destroy ;;
    status) status ;;
    logs)
        trap 'kill $(jobs -p) 2>/dev/null || true' EXIT
        for c in "${CONTAINERS[@]}"; do "$ENGINE" logs -f "$c" > >(sed -u "s/^/$c | /") 2>&1 & done
        wait ;;
    psql)   "$ENGINE" exec -it sqail-postgres psql -U sqail -d sqail_test ;;
    sqlcmd) "$ENGINE" exec -it sqail-mssql /opt/mssql-tools18/bin/sqlcmd -C -S localhost -U sa -P "$MSSQL_SA_PASSWORD" -d sqail_test ;;
    *)      sed -n '2,11p' "$0"; exit 1 ;;
esac
