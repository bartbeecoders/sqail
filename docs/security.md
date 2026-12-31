# sqail security: threat model and checklist

This covers **sqail-service**, the only component that talks to databases, and
the **sqail** desktop client. Each mitigation below names the test that checks
it.

## What we protect

| Asset | Where it lives |
|---|---|
| Database credentials | `service.db` (encrypted, AES-256-GCM); in memory while a pool is open. Entra client secrets, the refresh tokens of Entra browser sign-ins and PostgreSQL client keys are stored the same way; Entra access tokens (Azure SQL, and Resource Manager for discovery) only in memory |
| Master key | `<data-dir>/master.key` (mode 0600) or `SQAIL_MASTER_KEY` |
| API tokens | Client: OS credential store (fallback: `tokens.toml`, created with mode 0600 and written atomically, so it is never readable by others, not even briefly). Service: only a SHA-256 hash |
| Query results | In transit (TLS); never logged; kept in UI memory only |
| Audit log | `service.db`: who ran what, where, and how long it took. Never row values |

## Trust boundaries

```
sqail ──TLS 1.3 + bearer token (+ optional client cert)──▶ sqail-service ──driver TLS──▶ databases
   │                                                               │
   └─ config dir (settings, history, tokens.toml)                 └─ data dir (service.db, master.key, certs)
```

* The **network** between sqail and the service is untrusted. It is always
  HTTPS, and plain HTTP is refused.
* The **service host** is trusted. Anyone who can read the data dir can read
  both `master.key` and `service.db`. Encryption at rest protects copies and
  backups of `service.db` on their own, not a compromised host.
* **Databases** are trusted to be what the profile says they are. For
  Postgres, `verify-full` checks the certificate chain and the host name,
  and `verify-ca` checks the chain only. A CA certificate in the profile
  replaces the system trust store for those two modes. `prefer` and
  `require` only encrypt the link. A client certificate is presented when
  the profile has one.

## Threats and mitigations

| Threat | Mitigation | Checked by |
|---|---|---|
| Eavesdropping or tampering between client and service | TLS 1.3 only (1.2 opt-in); rustls/aws-lc-rs; no plain HTTP listener | `health_needs_no_token…` (it only speaks HTTPS); `smoke.sh` |
| A man-in-the-middle with a self-signed certificate | The client pins the SHA-256 fingerprint on first use, after the user confirms it | `pinning_rejects_other_certificates` |
| Stolen or guessed API token | 256-bit random tokens; only SHA-256 hashes stored; constant-time compare; revocation; per-token rate limit; `last_used_at` tracking | `token_lifecycle`, `scopes_and_revocation`, `rate_limit_applies_per_token` |
| Unauthorised use of the service | Every route except `/v1/health` and the OpenAPI doc needs a token; scopes `read` < `query` < `admin`; `read` can only query read-only profiles | `scopes_and_revocation`, `read_scope_only_queries_read_only_profiles` |
| Stronger client authentication | Optional mutual TLS (`tls.client_ca`), on top of tokens | `mutual_tls_requires_a_client_certificate` |
| Theft or misuse of an Entra browser sign-in | sqail signs in with PKCE and a random `state` over a loopback redirect. The refresh token goes to the service only, is write-only there, and is dropped when a profile changes to another method, so it never reaches a database server | `signs_in_with_pkce_over_the_loopback_redirect`, `browser_sign_ins_never_become_passwords` |
| Credential disclosure through the API | Passwords and PostgreSQL client keys are write-only: never returned; `has_password` and `has_ssl_client_key` only. Entra sign-in errors carry only Entra's own message | `passwords_are_write_only`, `pg_ssl_certs_are_stored_and_the_key_is_write_only`, `rejected_credentials_explain_without_leaking` |
| Credential disclosure at rest | AES-256-GCM with a random nonce per value; tampering detected | `round_trip`, `tampering_is_detected`, `wrong_key_fails` |
| Secrets or row values in logs | Authorization is a sensitive header; values are never logged; audit stores SQL text only (can be disabled) | `logs_contain_no_secrets_or_row_values` |
| SQL injection through catalog browsing | All names travel as bind parameters; the one exception (SQLite schema) must match an attached database first | `introspect.rs` review; engine matrix tests |
| Reading or writing arbitrary files through SQLite profiles | Profile paths must be absolute, inside `sqlite.allowed_dirs` after resolving `..` and symlinks, and outside the service's data dir; empty list = SQLite off. Connections open without URI file names and run with an authorizer: `ATTACH` and `VACUUM INTO` may only name files that pass the same check (none at all on read-only profiles); `file:` URIs and computed or bound file names are refused, as are `PRAGMA temp_store_directory`/`data_store_directory` | `path_must_be_inside_allowed_dirs`, `path_must_be_outside_the_data_dir`, `attach_and_vacuum_into_stay_inside_the_policy`, `sqlite_outside_allowed_dirs_is_rejected`, `sqlite_profiles_cannot_open_the_service_data_dir`, `sqlite_attach_and_vacuum_into_cannot_leave_the_allowed_dirs` |
| Writes through a "read-only" profile | Postgres: `default_transaction_read_only = on` in the startup packet (so every reset restores it), plus a lexical check that refuses statements switching the transaction mode (`SET`/`RESET` of `transaction_read_only` or `default_transaction_read_only`, `READ WRITE`, `SET SESSION CHARACTERISTICS`, `RESET ALL`, `set_config()`, `DO`) on queries, sessions and explain; SQLite: opened read-only; the `read` scope is limited to read-only profiles. See the limitation below | `engine_postgres`/`engine_sqlite` (read-only part), `postgres_read_only_profiles_stay_read_only`, `pg_guard` tests |
| One request's session state reaching another through the pool | A connection returns to the pool only when explicitly released. After user SQL, Postgres connections are reset (`DISCARD ALL` minus the driver's own prepared statements, user `PREPARE`s deallocated) and SQL Server connections are closed; a failed reset closes the connection | `postgres_pooled_connections_are_reset`, `mssql_connections_that_ran_scripts_are_not_reused`, `engine::tests` |
| A request cut off by the request timeout leaving its query running on a pooled connection | Catalog and explain calls have their own deadline below `request_timeout_secs` and cancel their query; a connection dropped without being released is cancelled and closed, never pooled | `postgres_explain_past_the_request_timeout`, `mssql_explain_past_the_request_timeout`, `abandoned_connections_are_cancelled_and_closed` |
| Resource exhaustion | Body limit (`limits.body_limit_bytes`, 8 MiB); request timeout; per-query row cap and timeout; row batches capped at about 1 MiB and rows at 64 MiB; pool size per profile; sessions capped per token and reaped when idle; the client caps NDJSON line length | `max_rows_truncates`, `timeout_stops_a_running_query`, `NdjsonDecoder` |
| Crashes on hostile input | Lexers, splitters, completer, formatter and the NDJSON decoder are fuzzed | `cargo run --profile fuzz -p sqail-fuzz -- <secs>` (10 min: 13.2M inputs, 0 crashes; one real bug found and fixed; 2 min in every nightly and release build) |
| Abandoned transactions holding locks | A transaction left open outside a session is rolled back and reported; idle sessions close (rollback); the UI asks before closing a tab or quitting with one open | `open_transaction_outside_session_is_rolled_back`, UI test |
| EXPLAIN ANALYZE changing data | Runs inside a transaction that is always rolled back | engine matrix (`sum(price)` unchanged) |
| The AI assistant changing data, or doing more than read | An Azure Foundry model is offered only sqail's tools, run in-process through the same checks. The CLIs run with no built-in tools (Claude Code `--tools ""` + `--strict-mcp-config` + `--setting-sources ""`; Grok `--tools search_tool,use_tool` + `--permission-mode dontAsk` + an allow list of sqail's tools, which also denies the user's other MCP servers). `run_query` accepts one `SELECT`/`WITH`/`VALUES` statement without writing, transaction-control, DDL or admin keywords, side-effect functions (bare, quoted or schema-qualified; `U&"…"` names are refused) or unterminated strings/comments; the service then refuses anything but a single statement (`single_statement`: Postgres parses it as a prepared statement, SQLite checks the prepared statement's tail, SQL Server is best effort); on Postgres every function the query calls must be non-volatile in the catalog (resolved by the server through a temporary view); and it runs in a transaction that is always rolled back (read-only on Postgres; lock timeout and no shared locks on SQL Server). `explain_query` passes the same check and asks the service for the estimated plan only (no `ANALYZE`), on Postgres inside a read-only transaction that is rolled back. The service token reaches `sqail mcp` through the environment, never arguments or files | `assistant::guard` tests (adversarial inputs per engine), `adversarial_queries_on_*_change_nothing`, `single_statement_check`, `mcp_tools_on_sql_server` (a forced `INSERT` is rolled back), `postgres_assistant_transactions_are_read_only`, `postgres_assistant_queries_call_only_non_volatile_functions`, `sql_server_assistant_queries_neither_block_nor_wait`, `explain_query_on_every_engine`, `assistant_panel_streams_an_answer_and_inserts_sql`, `a_deployment_without_the_responses_api_gets_chat_completions` (a `DELETE` is refused) |
| Vulnerable or non-permissive dependencies | `cargo audit` and `cargo deny` (advisories, licences, sources) in the gate | `scripts/check.sh` |
| Tampered or swapped downloads | Every release and nightly carries one `SHA256SUMS`, a GitHub build provenance attestation per file (signed through Sigstore by the workflow that built it) and CycloneDX SBOMs; the portal's `current.json` lists the same hashes | `gh attestation verify`, `sha256sum -c SHA256SUMS` (see below) |

## Verifying a download

Each GitHub release (and the `nightly` prerelease) has, next to the packages:

* `SHA256SUMS`: the SHA-256 of every package and SBOM. The same file is on
  the download server, and `current.json` there (`nightly/nightly.json` for
  nightlies) has the hashes too, under `sha256`.
* `sqail-<version>-sqail-ui.cdx.json` and `sqail-<version>-sqail-service.cdx.json`:
  CycloneDX SBOMs of the editor's and the service's dependencies (all
  platforms).
* A build provenance attestation for each of those files, recorded by GitHub
  and signed through Sigstore. It proves the file was built by this
  repository's `release.yml` (or `nightly.yml`) from the tag or commit it
  names, not uploaded by hand. Release attestations are made only for `v*`
  tags.

To check a download (from GitHub or from the download server), with the
[GitHub CLI](https://cli.github.com/):

```bash
gh attestation verify sqail-<version>-linux-x86_64.tar.gz --repo bartbeecoders/sqail
# stricter: only accept what release.yml built from a v* tag
gh attestation verify sqail-<version>-linux-x86_64.tar.gz --repo bartbeecoders/sqail \
  --signer-workflow bartbeecoders/sqail/.github/workflows/release.yml \
  --source-ref refs/tags/v<version>
```

and, in the folder with the downloads and `SHA256SUMS`:

```bash
sha256sum -c --ignore-missing SHA256SUMS
```

On Windows, compare `(Get-FileHash sqail-<version>-windows-x64.msi).Hash` with
the line in `SHA256SUMS` (the case differs), or run `gh attestation verify`
the same way. The per-file `.sha256` files are still there, but they come
from the same build as the file itself, so they only catch broken downloads;
the attestation is what catches a swapped one.

## Known limitations (accepted for 1.0)

* **The AI assistant sends data to its provider.** Questions, schema details
  and up to `assistant.max_rows` rows per assistant query go to Anthropic
  (Claude Code) or xAI (Grok) under the user's own account, or to the user's
  own Azure Foundry resource. It uses the
  user's service token, so it sees exactly what the user may see. On SQL
  Server a rolled-back transaction undoes writes but can't stop every side
  effect of a procedure; the statement check refuses `EXEC` for that reason,
  and also `NEXT VALUE FOR` (a sequence step survives the rollback) and
  locking table hints (`TABLOCKX`, `HOLDLOCK`, `UPDLOCK`, `XLOCK`,
  `SERIALIZABLE` and the like). Assistant transactions on SQL Server start
  with `SET LOCK_TIMEOUT 5000` and the `SNAPSHOT` isolation level where the
  database allows it, else `READ UNCOMMITTED`: they take no shared locks
  and give up on a lock after five seconds, so they neither block other
  sessions nor wait on them for long. Under `READ UNCOMMITTED` the
  assistant may see changes another session has not committed yet.
  The statement check and the rollback are defence in depth, not a
  permission system: give the connection the assistant uses a **low-privilege
  login** that can only read (Postgres: a role with `SELECT` grants only, or
  `default_transaction_read_only`; SQL Server: `db_datareader` and nothing
  else; SQLite: a read-only profile). SQL Server's single-statement check is
  best effort, because T-SQL needs no separator between statements. The
  side-effect function check starts with a denylist (quoted and
  schema-qualified names included, `U&"…"` names refused) of the known
  families (backend signals, advisory locks, `dblink`, sleeps, statistics
  resets, replication slots and origins, server file and directory
  functions, backups, WAL replay). On SQL Server and SQLite that denylist is
  all there is: an extension's or a user's function it doesn't know passes
  it.

  On PostgreSQL the assistant also asks the server which functions a query
  calls, and refuses any the catalog marks `VOLATILE` (apart from a short
  list of built-in readers such as `random()`, `clock_timestamp()` and
  `pg_relation_size()`). The server resolves the names itself (search path,
  overloads, quoted and schema-qualified names, and the functions behind
  operators): the query is wrapped in a temporary view inside the
  assistant's transaction, which parses it without running it, and the
  view's dependencies list what it calls; the view goes with the rollback,
  and the transaction is made read-only before the query runs. The view is
  created while the transaction is still read-write, and parsing runs the
  input functions of typed literals. Where the transaction can't be
  read-write (a standby, or a login with `default_transaction_read_only`),
  the check falls back to the names written as calls in the query and
  refuses a name if any function of that name in any schema is volatile
  (operators are then not checked). A login without the `TEMPORARY`
  privilege can't create the view, and its queries are refused. Limits:
  `VOLATILE` is the function author's declaration, and a stable function
  may still call a volatile one; functions used inside a view, a default
  or a row-level security policy the query reads aren't visible to the
  check (querying `pg_stat_activity`, a view over volatile functions, stays
  possible); nor are the support functions of aggregates and the input and
  output functions of types. A read-only transaction doesn't stop
  non-transactional effects. The low-privilege login is what closes that
  gap.

* **What the assistant's CLI sees and keeps.** The question and the editor
  SQL never go on the command line: Claude Code reads them from stdin, Grok
  from `prompt.txt` (mode 0600) in the conversation's folder, removed after
  the turn. The instructions (engine and connection name) are an argument
  (`--append-system-prompt` / `--rules`). Each conversation has a private
  folder `<config dir>/assistant/<uuid>` (mode 0700 on Linux). Claude Code
  runs with `--setting-sources ""` and `CLAUDE_CODE_DISABLE_AUTO_MEMORY=1`:
  none of the user's settings, hooks, plugins, skills, CLAUDE.md files or
  auto-memory; sign-in, admin-managed policy settings and Claude Code's
  built-in skills still apply. Grok still reads the user's own Grok
  configuration; its `dontAsk` mode and allow list keep it to sqail's tools.
  The CLIs store each conversation, including the query results they saw,
  in their own data folder: `~/.claude/projects/<path of the folder>`
  (or under `CLAUDE_CONFIG_DIR`) and `~/.grok/sessions/<path of the folder>`.
  sqail removes that folder and its own on **New chat** and on exit, and at
  start removes conversations not used for 24 hours (left by a crash). What
  stays: a transcript left by a crash until the next start a day later, any
  history the CLI keeps elsewhere (e.g. its own logs), and a transcript
  written in the moment between **New chat** during a running turn and the
  CLI stopping. A conversation folder older sqail versions left behind is
  removed, but their CLI transcripts are not: on Linux, delete
  `~/.claude/projects/*-sqail-assistant-*` and
  `~/.grok/sessions/*sqail%2Fassistant%2F*` to clear those. On Windows,
  **Stop** and **New chat** end the CLI's whole process tree with
  `taskkill /T`, and an npm `claude.cmd` shim is started as `node cli.js`
  (not `cmd.exe`); quitting sqail mid-turn may end only the CLI process
  itself. The Windows behaviour is untested.

* **Azure Foundry models** are called by sqail itself, over HTTPS only (plain
  HTTP is accepted for a loopback address), without following redirects. The
  API key is in the OS credential store, or `tokens.toml` (mode 0600 on
  Linux) where there is none, under the endpoint it was entered for, so
  changing the endpoint never sends it elsewhere. The one exception is a
  Claude deployment entered with a `*.openai.azure.com` or
  `*.cognitiveservices.azure.com` endpoint: it is called on the same
  resource's `*.services.ai.azure.com` name. The model gets the same tools
  and checks as the CLIs, run inside sqail. The conversation is in memory
  only, and requests to the Responses API say `store: false`; what Azure
  logs or keeps for abuse monitoring is up to the resource's settings.

* **SQL Server read-only profiles** use `ApplicationIntent=ReadOnly`, which is
  only enforced on availability-group secondaries. Use a login with read-only
  rights.
* **PostgreSQL read-only profiles** are a session setting plus a statement
  check, not a permission. A function or procedure the role may call can
  still change the setting or write. Real enforcement needs a database role
  without write rights; use one wherever read-only matters.
* **SQL Server cancel** sends a TDS Attention. Only when the server does not
  acknowledge it and sends nothing for 3 s (or for a minute in all), or when
  a request is abandoned, does the service
  use `KILL`, which needs `ALTER ANY CONNECTION`. Without it the service drops
  the connection, and the server finishes the batch in the background.
* **Database driver logs at debug level** echo SQL text, which can contain
  literals. The default filter keeps them at warn; do not raise it in
  production.
* **The audit log stores SQL text** (`audit.log_sql = true`, truncated to 4 KiB).
  Turn it off where queries embed sensitive literals.
* **Unauthenticated requests are not rate limited per IP.** Tokens cannot be
  guessed (256 bits), but a flood of requests with bad tokens still costs a
  hash and a lookup each. Put a reverse proxy in front when exposing the
  service beyond a trusted network.
* **An admin token can change the service's settings** through the admin
  page (`/v1/admin`): which address it listens on, its certificate, and
  which folders SQLite profiles may open. That last one means an admin
  token can read any SQLite file the service account can reach. Treat admin
  tokens like credentials for the service host, give everyone else `query`
  or `read`, and set `admin_ui = false` where settings should only change
  on the host itself.
* **mTLS and fingerprint probing:** the first-run fingerprint check cannot
  complete against a service that requires client certificates. Configure
  such services in `settings.toml` (see docs/operations.md).
* `RUSTSEC-2026-0097` (`rand` 0.7, unsound with a custom logger) is ignored.
  It reaches us only through tiberius' Windows-only integrated-auth
  dependency, and sqail installs no such logger.

## Reporting a vulnerability

Please report privately through
[GitHub's private vulnerability reporting](https://github.com/bartbeecoders/sqail/security/advisories/new)
rather than opening a public issue; see [SECURITY.md](../SECURITY.md).
