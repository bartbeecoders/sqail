# sqail-service REST API

The complete, machine-readable reference is [`openapi.json`](openapi.json).
It is the document the service serves at `GET /v1/openapi.json`, and a test
keeps the checked-in copy in sync. Debug builds, or `docs_ui = true`, also
serve interactive docs at `/docs`. This page covers the parts a schema can't
express. Rust clients can use `crates/sqail-client`, which adds certificate
pinning and a typed event stream.

## Basics

* HTTPS only, HTTP/1.1 or HTTP/2. JSON bodies (`content-type:
  application/json`).
* Every route except `GET /v1/health` and `GET /v1/openapi.json` needs
  `Authorization: Bearer sq2_…`.
* Every response carries an `x-request-id`. Send your own to correlate logs.
* Errors are RFC 9457 problem documents (`application/problem+json`):

  ```json
  {"title": "Forbidden", "status": 403, "code": "forbidden", "detail": "requires the 'query' scope"}
  ```

  Status codes: 400 invalid request, 401
  missing or unknown token, 403 insufficient scope, 404 not found, 409
  conflict (for example a session that is already running a query), 413 body
  larger than `limits.body_limit_bytes` (8 MiB by default; code
  `payload_too_large`), 429 rate limited, 502 database unreachable, 504 timeout.

```bash
URL=https://127.0.0.1:7443
TOKEN=sq2_...                       # sqail-service token create --name me --scope admin
api() { curl -sk -H "Authorization: Bearer $TOKEN" -H 'content-type: application/json' "$@"; }
api $URL/v1/info
```

(`-k` is for the self-signed dev certificate. Against a real deployment, pin
the certificate with `--pinnedpubkey` or use a trusted certificate.)

## Connection profiles

```bash
api $URL/v1/connections -d '{
  "name": "shop (dev)",
  "params": {"engine": "postgres", "host": "db.internal", "port": 5432,
             "database": "shop", "user": "app", "ssl_mode": "verify-full"},
  "password": "…",
  "read_only": false, "confirm_writes": false, "color": "#2e86de", "environment": "dev"
}'
```

`params` by engine:

| `engine` | Fields |
|---|---|
| `postgres` | `host`, `port` (5432), `database`, `user`, `ssl_mode` (`disable` · `prefer` · `require` · `verify-ca` · `verify-full`), `ssl_root_cert`, `ssl_client_cert` |
| `mssql` | `host`, `port` (1433), `instance`, `database`, `auth` (see below), `encrypt` (`off` · `on` · `required` · `strict`, which ignores `trust_server_certificate`), `trust_server_certificate` |
| `sqlite` | `path` (inside `sqlite.allowed_dirs`), `create` |

SQL Server `auth`:

| `method` | Fields | `password` holds |
|---|---|---|
| `sql` | `user` | the login's password |
| `integrated` | none (the service's Windows account) | nothing |
| `entra_password` | `user`, optional `tenant` (default `organizations`), optional `client_id` (default: Microsoft's SqlClient app) | the Entra password |
| `entra_interactive` | optional `user` (for display), `tenant` (default `organizations`) and `client_id` (default: Microsoft's SqlClient app) | a refresh token for that app, from a browser sign-in with scope `https://database.windows.net/.default offline_access`; the service stores its successors |
| `entra_service_principal` | `tenant`, `client_id` | the client secret |
| `entra_managed_identity` | optional `client_id` (a user-assigned identity) | nothing |

`confirm_writes` is advice for clients: the editor asks before it runs anything
that may write. The service doesn't enforce it. On `PUT`, leaving it out keeps
the stored value.

`password` is write-only. On `PUT`, leaving it out keeps the stored password,
and `""` clears it. Responses report only `has_password`. A stored password
is not kept or copied when the method changes to or from `entra_interactive`.

`ssl_client_key` (PostgreSQL only) is write-only in the same way: leave it
out to keep the stored key, and `""` clears it. Responses report only
`has_ssl_client_key`. The key is an unencrypted PEM private key (PKCS#8,
PKCS#1 or SEC1). `ssl_root_cert` and `ssl_client_cert` are PEM and come back
with the profile. A CA certificate is used only with `ssl_mode` `verify-ca`
or `verify-full`, and then it replaces the system trust store. A client
certificate and its key are a pair. Certificates with `ssl_mode` `disable`
are rejected.

Two admin-only routes take an unsaved profile (the same body as `POST
/v1/connections`) for the connection form:
`POST /v1/connections/test` connects and reports the server version, and
`POST /v1/connections/databases` lists the databases the login can access
(`[{"name": "…"}]`; `name` may be empty; PostgreSQL connects to `postgres` when `database` is
empty). Add `?secret_from=<id>` to either route to use the password and
client key stored with profile `<id>` when the body omits them. A value in
the body, including `""`, is used instead. `POST /v1/connections` takes
`?secret_from=<id>` too, to copy those secrets into a new profile (the UI's
*Duplicate…*).

`POST /v1/connections/{id}/azure/discover` (admin) lists the databases in the
Azure subscriptions that a SQL Server profile's Microsoft Entra ID identity
can read: Azure SQL servers, SQL managed instances and PostgreSQL flexible
servers. The service gets an Azure Resource Manager token with the profile's
credentials (the Azure CLI's public client for `entra_password` without a
`client_id`). Other profiles, and `entra_interactive`, get `400`; a failed sign-in or subscription list
`502`. Servers or subscriptions that can't be listed are reported in
`warnings` instead of failing the request:

```json
{"subscriptions": [{"id": "…", "name": "Development"}],
 "databases": [{"kind": "sql_server", "subscription_id": "…", "resource_group": "rg-data",
   "server": "sql1", "host": "sql1.database.windows.net", "port": 1433,
   "database": "sales", "location": "westeurope", "admin_login": "sqladmin"}],
 "warnings": ["Production (Azure SQL): AuthorizationFailed: …"]}
```

`kind` is `sql_server`, `sql_managed_instance` or `postgres_flexible`.

## Running SQL

`POST /v1/connections/{id}/query` runs a script on a pooled connection. The
response is **NDJSON** (`application/x-ndjson`), one event per line, streamed
while the database produces rows:

```bash
api $URL/v1/connections/$ID/query -d '{"sql": "SELECT id, name FROM customers; UPDATE t SET x = 1", "max_rows": 1000}'
```

```
{"event":"started","query_id":"8c0…"}
{"event":"result_start","index":0,"columns":[{"name":"id","type_name":"int4","logical":"int"},{"name":"name","type_name":"text","logical":"text"}]}
{"event":"rows","index":0,"rows":[[1,"Ada"],[2,"Linus"]]}
{"event":"result_end","index":0,"row_count":2,"truncated":false}
{"event":"rows_affected","count":3}
{"event":"done","elapsed_ms":4,"cancelled":false}
```

* Order: `started`, then for each statement either `result_start` →
  `rows`\* → `result_end`, or `rows_affected`. `message` events (notices,
  `PRINT`) may appear anywhere, where the server sent them. The stream always
  ends with exactly one `done`, and an `error` stops the script but is still
  followed by `done`.
* **SQL Server** reports server errors where they happen, as SSMS does: the
  server decides whether the rest of the batch runs, and the next `GO` batch
  runs after a failed one, so a stream can hold several `error` events with
  results between them. Every statement reports its row count as
  `rows_affected` (not with `SET NOCOUNT ON`; a `SELECT`'s count is its
  `result_end`). `PRINT` and `RAISERROR` up to severity 10 are `message`
  events with severity `info`. The `Line` in an error message counts from the
  start of the script, or, with `Procedure <name>`, from the start of that
  procedure.
* Once the stream has started, the HTTP status is 200. Failures inside the
  script arrive as `error` events (`code`, `message` and `db_code`, which holds
  the SQLSTATE or SQL Server error number).
* Connections: a 502 `connect_failed` names `host:port` and the cause
  (refused, unknown host, timed out, no SSL on the server, the server's own
  message). A connection that dies after it was opened is
  `connection_lost` ("connection to the database was lost", with the
  server's reason when it gave one). A pooled connection the server closed
  while it was idle (restart, `pg_terminate_backend`, idle timeout) is
  replaced before use, and a pooled query whose connection turns out dead
  before anything was sent is retried once on a fresh one. A session's
  connection is never replaced silently: the query fails with
  `connection_lost` and the session is closed (open a new one).
* Cells: `null`; bools and ints (i64) as JSON bool and number; floats as
  numbers (`"NaN"`, `"Infinity"` and `"-Infinity"` as strings; a 4-byte
  `real`/`float4` with its own shortest digits, `3.14`); bytes as lowercase
  hex; everything else as a string. Decimals keep full precision and their
  scale (`"1.50"`, `"0"` for scale 0; SQL Server `money`/`smallmoney` with
  4 decimals). Temporal values are ISO-8601 with the column's own fraction
  digits (`time(7)` `"23:59:59.1234567"`, `datetime2(0)` none; SQL Server
  `datetime` 3, rounded as the server shows it, and `smalldatetime` none), so
  the text parses back to the same value. JSON columns are JSON text.
  `logical` says which applies.
* Rows come in `rows` events of up to 500 rows or about 1 MiB of JSON,
  whichever comes first, so a line stays small however wide the rows are.
  A row may take at most 64 MiB: longer values are cut to fit and end in
  `…`, and a `warning` message (once per result set) says so.
* `type_name` is the engine's type name. PostgreSQL enums and extension
  types (hstore, PostGIS, ...) have their own name (`format_type`), or
  `oid:<n>` if the service could not look it up. SQL Server CLR types
  (`hierarchyid`, `geometry`, `geography`) are `udt` with `logical: bytes`.
  A SQL Server column without a name is called `(No column name)`.
* `max_rows` caps each result set (the service clamps it to
  `limits.max_rows`), and `truncated: true` says the cap was hit.
  A script that is a single query stops on the database server once it has
  the rows (PostgreSQL and SQL Server, like SQLite); in a longer script the
  rows past the cap are still read, but not converted or sent. (On
  PostgreSQL such a query runs through the extended protocol, so
  `statement_timestamp()` no longer equals `now()` in it.)
  `timeout_ms` cancels the query server-side.
* **Parameters:** with `params`, the script must be exactly one statement,
  and placeholders are the engine's own (`$1`, `@P1`, `?1`):
  `{"sql": "SELECT * FROM t WHERE id = $1", "params": [42]}`.
* Scripts are split server-side, and SQL Server `GO` lines are honoured.
  Statements run in order and the first error stops the script; the
  statements before it keep their effect unless the script opened a
  transaction (autocommit, as in psql and SSMS). PostgreSQL scripts are
  split like psql splits them (on `;` outside quotes, comments, parentheses
  and `BEGIN ATOMIC … END` function bodies) and each statement is its own
  simple-query message, so statements that refuse transaction blocks
  (`VACUUM`, `CREATE DATABASE`, `CREATE INDEX CONCURRENTLY`) work in a script
  too, and an error's `POSITION:` counts from the start of the script. If
  the split depends on `standard_conforming_strings` (a backslash before a
  quote in a plain string), the script is sent as one message instead:
  PostgreSQL then runs it as one transaction, and the error message says
  that the statements before it were rolled back.
* **PostgreSQL `COPY`:** `COPY … TO STDOUT` in text or CSV format is a
  result set with one `text` column, `copy`, and a row per line the server
  sends (a CSV value with a line break stays in its row). `COPY … FROM
  STDIN` and binary `COPY … TO STDOUT` are refused with an `unsupported`
  error before any statement of the script runs, so a session keeps its
  connection, transaction and temp tables.
* **`single_statement: true`** refuses (with an `error` event, before running
  anything) a script that is more than one statement. Postgres parses it as a
  prepared statement and SQLite checks what follows the first statement, so
  both are exact. SQL Server is best effort: one batch, no `;` between
  statements and no statement-only keyword (`COMMIT`, `BEGIN`, `DROP`, `EXEC`,
  `IF`, …) after the first word. Older services ignore the field.

**Cancel:** send `x-query-id: <uuid>` with the query, or read `query_id` from
`started`, then call `DELETE /v1/queries/{query_id}`. The stream finishes with
`done` and `cancelled: true`. Only the running batch stops: a session keeps
its connection, open transaction and temp tables. SQL Server is sent a TDS
Attention (as SSMS does); only if it does not acknowledge that and the
connection receives nothing for 3 s does the service fall back to `KILL`,
which ends the session. Rows the server sent before the Attention reached it
are read (and dropped) on the way to the acknowledgement, which over a slow
link can take a while; the service waits for them, up to a minute. Rows still
queued for the client when the cancel arrives are left out, so a result's
`row_count` can be higher than the number of rows received. Closing the HTTP
connection stops the query too:
the service notices when it can no longer deliver events, and it discards a
connection that was interrupted instead of returning it to the pool.

## Sessions and transactions

Pooled queries may run on a different connection each time. For transactions,
temp tables or `SET` options, open a session: a dedicated connection that is
yours until you close it.

```bash
SID=$(api $URL/v1/sessions -d "{\"connection_id\":\"$ID\"}" | jq -r .id)
api $URL/v1/sessions/$SID/query -d '{"sql":"BEGIN; UPDATE t SET x = 2"}'
#   … {"event":"done",…,"in_transaction":true}
api $URL/v1/sessions/$SID/query -d '{"sql":"COMMIT"}'
api -X DELETE $URL/v1/sessions/$SID
```

A session runs one query at a time (a second one gets 409). `done` reports
whether a transaction is still open. Sessions idle for
`sessions.idle_timeout_secs` are closed, and closing a session rolls back any
open transaction.

## Plans

`POST /v1/connections/{id}/explain` (or `/v1/sessions/{id}/explain`) with
`{"sql": "…", "analyze": false}` returns a `Plan`: a tree of nodes with
`label`, `object`, `cost`, `rows` and, when analysed, `actual_rows` and
`actual_ms`, plus engine-specific `props`. `raw` holds the engine's own plan
(Postgres JSON, SQL Server showplan XML, SQLite rows). With `analyze: true`,
Postgres and SQL Server execute the statement and always roll it back: in a
transaction of its own or, on a session with a transaction open, to a
savepoint, so the rest of that transaction stays. A Postgres transaction that
already failed (or a SQL Server one that can no longer commit) gets 400.

## Schema

All schema routes are `GET`s under `/v1/connections/{id}/schema/`:
`databases`, `schemas`, `tables?schema=`, `routines?schema=`,
`objects?schema=` (sequences, user-defined types, SQL Server synonyms and
triggers, each with its `kind`, a trigger's `table` and a `detail` such as a
type's kind or a synonym's target; services before this route answer 404),
and
`columns`, `indexes`, `foreign-keys`, `referencing-keys`, `checks`,
`table-details` and `privileges`, each with `?schema=&name=` for a table
(`schema` defaults to the connection's current schema). `table-details`
has the table's `comment`; a column's comment is in its optional
`comment`. `referencing-keys` lists the foreign keys,
in any table, that reference the table, each with the table that holds it.
A foreign key's optional `on_delete` / `on_update` (`no_action`,
`restrict`, `cascade`, `set_null`, `set_default`) and `options` (`MATCH
FULL`, `DEFERRABLE`, `NOT FOR REPLICATION`, …) describe how it was
declared. `checks` lists CHECK constraints by name and expression (SQLite
keeps no names for unnamed ones). A column's optional `identity` (`always`, `seed`, `increment`)
and `generated` (`expression`, `stored`) describe identity and generated
(computed) columns; such a column has no `default`. A routine's `table_valued` flag (omitted when false) marks a
function that returns a table: a SQL Server inline or multi-statement
table-valued function, a PostgreSQL set-returning function. On PostgreSQL
a routine's `arguments` are its identity arguments (`a integer, b text`),
which tell overloads apart, and a table's `foreign`, `partitioned` and
`partition_of` (the parent's name, when it is in the same schema) flags mark
foreign tables, partitioned tables and partitions; all are omitted when
false or empty. An index's
`constraint` flag says it backs a `PRIMARY KEY` or
`UNIQUE` constraint. `privileges` lists the table's grants (owner excluded),
its owner (Postgres) and the roles and users that could be granted
privileges; `supported` is `false` on SQLite. `GET
/v1/connections/{id}/ddl?schema=&name=` returns a best-effort `CREATE`
script for a table, view or routine; on PostgreSQL `&arguments=` (as
`routines` lists them) picks one overload, otherwise every overload is
scripted. `read` tokens may browse every profile.

`GET /v1/sessions/{id}/schema/columns?schema=&name=` reads a table's columns
as a session sees it: its search path, current database and temp tables.
Without `schema`, the table is the one an unqualified name in a statement on
that session resolves to (an empty list when there is none).

## Administration

`/v1/tokens` (list, create, and revoke with `DELETE /v1/tokens/{id}`) and
`/v1/audit?limit=&before=` need the `admin` scope. The token secret is
returned only in the `POST /v1/tokens` response.
