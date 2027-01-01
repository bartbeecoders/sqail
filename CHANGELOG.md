# Changelog

All notable changes to sqail and sqail-service. Versions follow
[Semantic Versioning](https://semver.org/); releases are tagged
`v<version>`. Version 1.0.0 was released as sqail2 (tag `sqail2-v1.0.0`);
the Tauri app that came before it (0.x) lives in `sqail-legacy/`.

## Unreleased

## 1.5.5 — 2027-01-01

### sqail

- **Stop works at once on large results.** Rows that were still on their way
  kept loading after Stop, for many seconds on a slow connection, and nothing
  showed that Stop had been pressed. The grid now stays as it is and the tab
  shows *Stopping…* until the server has stopped the query. If that takes more
  than 3 seconds, **Stop now** ends the wait by closing the tab's session.
- **Stop and Esc work right after starting a query**, also while the
  connection is still being opened.
- Updated the Linux Secret Service client (zbus, RUSTSEC-2026-0752).

### sqail-service

- A cancelled query no longer sends the rows it still had queued, so its
  response ends sooner over a slow link.

## 1.5.4 — 2026-12-31

### sqail

- **Azure Foundry in the AI assistant.** Use a model you deployed in Azure
  Foundry with its endpoint, deployment name and API key: OpenAI models,
  Claude, and others that can call tools. The key is kept in the OS credential
  store. Set it up in Settings → AI assistant, which now shows only the chosen
  provider's settings.

## 1.5.3 — 2026-12-31

### sqail

- **Click anywhere on a tree row.** Selecting, opening, dragging and
  right-clicking work over the full width of the tree, not just on the text.
- **+ Query** above the tree, and **Ctrl+N**, open a new query tab on the
  connection selected in the tree. Ctrl+T still works.
- **Script definition writes an `ALTER` script** for SQL Server procedures and
  functions instead of the original `CREATE`, with the object's current name
  if it was renamed. PostgreSQL keeps `CREATE OR REPLACE`, its way to change
  an existing one.
- *Routines* in the tree is now called *Stored Procs*.
- Updated the Linux Secret Service client (zbus, RUSTSEC-2026-0740).
- **F5 and Ctrl+Enter swapped.** F5 now runs the selection, or the statement
  at the cursor when nothing is selected. Ctrl+Enter runs the whole script, as
  Ctrl+Shift+Enter still does. Shortcuts you set in `keybindings.toml` stay as
  they are and win over the new defaults.
- **Tabs wrap onto extra rows** instead of scrolling sideways when there are
  too many for one.
- **Rename tabs:** double-click a tab, or right-click → *Rename tab*.
- **Asks before dangerous statements.** `UPDATE` or `DELETE` without `WHERE`,
  `TRUNCATE` and `DROP` show the statement and the connection name before they
  run. A `WHERE` in a comment, string or subquery doesn't count. Settings →
  Queries switches it off.
- **Confirm writes**, a new option on a connection, asks before anything that
  may write and tints the toolbar in the connection's colour. It needs the new
  sqail-service.

### sqail-service

- `confirm_writes` on connection profiles, for the option above. The service
  stores it but doesn't enforce it. A `PUT` that leaves it out keeps the stored
  value.

## 1.5.2 — 2026-12-27

### sqail

- **Copy and paste work with other programs again.** 1.5.1 only copied and
  pasted within sqail itself.
- **Azure SQL with Microsoft Entra MFA.** *Microsoft Entra MFA (browser)* signs
  you in on Microsoft's own page, with whatever MFA your account needs. The
  connection then stays signed in.
- **Strict encryption** (TDS 8.0) for Azure SQL and SQL Server 2022 or later:
  TLS from the first byte, and the server certificate is always checked.
- Updated the Linux Secret Service client (zbus, RUSTSEC-2026-0724).

### sqail-service

- `auth` method `entra_interactive` (the password is a refresh token, renewed
  as it is used) and `encrypt` value `strict` for SQL Server profiles. An older
  sqail can't list the connections of a service that has one of these, so
  update sqail first.

## 1.5.1 — 2026-12-27

### sqail

- **Drag a table or view onto the tab bar** to open a `SELECT` of its columns
  in a new tab, on that table's connection. Procedures and functions open
  their call.
- **Foreign keys, checks and comments in the table designer.** New pages add,
  change, rename and drop foreign keys and `CHECK` constraints, and tables and
  columns can have comments on PostgreSQL and SQL Server (#175).
- **Identity and generated columns** are shown in the tree and the designer,
  and can be created there. *Edit data* leaves the columns the database fills
  alone, and says why (#174).
- **Designer changes handle what depends on a column.** Defaults that can't be
  cast, foreign keys of other tables and `CHECK` constraints are dropped and
  added back where that is safe; otherwise the change is refused before
  anything runs, naming the constraint. The SQLite table rebuild keeps
  `CHECK` constraints and foreign-key actions (#173).
- **The assistant keeps less behind.** Questions and SQL no longer show in the
  process list, your own Claude Code settings, hooks and memory are not loaded
  into its turns, and *New chat* and quitting remove the CLI's transcript too
  (#184).
- The *Edit data* button shows its pencil icon instead of an empty box, and
  the editor, connection picker and cell editor have names for screen readers.
- Updated to egui 0.37.

### sqail-service

- New routes `schema/referencing-keys`, `schema/checks` and
  `schema/table-details`; columns report `identity`, `generated` and `comment`
  (#173, #174, #175).
- Catalog reads that SQL Server picks as a deadlock victim are retried (#173).
- Updated dependencies, among them rustls 0.23.49.

## 1.5.0 — 2026-12-22

Edit query results like a spreadsheet, get exact copies and exports, and ask
an assistant that can read query plans. The schema tree finds and shows more,
and almost thirty fixes make transactions, SQL Server scripts and files
behave the way you expect.

### sqail

- **Keyboard and paste in the result grid.** Arrows, Page Up / Down, Home and
  End move the selected cell, and Shift extends the selection. While editing
  data, typing starts an edit, Enter and Tab commit and move on, and Ctrl+V
  pastes a block from a spreadsheet, adding rows where needed (#169).
- **Copy keeps values intact.** A single cell copies its exact value. In a
  range, values with tabs, line breaks or quotes are quoted the way Excel and
  LibreOffice expect, so they paste into the right cells (#166).
- **Exact exports.** Excel gets real dates, and numbers it can't hold exactly
  stay text; JSON columns are embedded as JSON; SQL `INSERT`s name the source
  table. New CSV settings: a UTF-8 BOM (on by default on Windows) and the text
  for NULL. A failed export no longer leaves a partial file (#167).
- **Export says when rows are missing** because a row limit was reached, and
  how to get them all (#165).
- **CSV import** lets you choose the delimiter and encoding, reports a row
  with too few or too many fields by its line number instead of filling in
  NULLs, and can be cancelled (#168).
- **Schema tree.** The filter opens every node with a match, also matches
  loaded column names, and stays fast with thousands of tables. The tree
  reloads after DDL run in a query tab, and one schema or table can be
  refreshed. New in the tree: sequences, user-defined types, synonyms and
  triggers; *Drop* for views and routines; PostgreSQL overloads one by one;
  partitions under their parent table. Table-valued functions drag as
  `SELECT * FROM f()` (#176).
- **The selected row in the connection tree is highlighted**, whether you
  click or right-click it (#263).
- **The status bar shows sqail's version** at the right (#263).
- **Assistant: plans and better context.** It can read a query's estimated
  plan, and gets your selection or the statement at the cursor plus the last
  error, instead of the whole tab. **Ask assistant** next to *Failed* asks why
  a query failed. Answers show headings, lists and tables (#181).
- **Assistant: stays on its connection.** SQL from a tab on another
  connection is not sent, and *Insert* is off there (#183).
- **Assistant: says why it failed.** A turn that fails or returns nothing
  shows the reason, and one that hangs is stopped (#180).
- **Assistant: bounded tool output.** Large results and table lists are cut
  with a note; the row setting is limited to 1–1,000 (#182).
- **Fix:** sorting a result column that mixes numbers and text (`9`, `10`,
  `5a`) no longer crashes the editor; numbers sort first, numerically, then
  the rest alphabetically (#161).
- **Fix:** when a manual-commit tab's session is lost (expired, service
  restart, dropped connection) while a transaction is open, sqail no longer
  runs the next statement in auto-commit on a new session. It reports that
  the transaction was rolled back and lets you re-run deliberately (#152).
- **Fix:** switching a tab's connection with an open transaction asks first
  and closes the old session; a "session busy" error no longer drops the
  tab's session, and runs wait for an export that uses it; quitting closes
  all sessions, so *Roll back and quit* really rolls back (#154).
- **Fix:** *Edit data* looks the table up and applies the edits on the tab's
  own session, so after `SET search_path`, `USE` or a same-named temp table
  it edits the table the result came from. With Auto-commit off or a
  transaction open, the edits join that transaction (all or nothing) and
  stay uncommitted until Commit; they no longer hang on the tab's own locks
  (#162, #81).
- **Fix:** editing a binary column (bytea, varbinary, BLOB) in the grid,
  editing a row keyed by one, or importing a CSV into one writes the real
  bytes from the `0x…` hex instead of the text `0x…`; invalid hex is refused
  before anything is sent (#163).
- **Fix:** Enter after a fully typed name or keyword (`id`, `AS`, `name`)
  inserts a new line instead of replacing it with a longer completion, and
  completion no longer opens at the end of a comment or an unclosed string
  (#140).
- **Fix:** Tab and Shift+Tab indent and outdent the selected lines instead
  of deleting them; Ctrl+K, Ctrl+U and Ctrl+W no longer delete text. New:
  Ctrl+/ comments or uncomments the selected lines, and Ctrl+H opens find
  and replace (#141).
- **Fix:** *Format SQL* no longer changes string literals, `0x…` numbers,
  `E'…'` / `B'…'` / `U&'…'` strings or operators. When the formatter would
  change more than layout and keyword case, the text is left alone with a
  notice. A `go` line inside a string or comment no longer splits a SQL
  Server batch (#142).
- **Fix:** generated SQL (drag-and-drop SELECT, completion, table designer)
  quotes every word PostgreSQL reserves, such as `"user"` and `"position"`,
  and the SQLite keywords that read as something else (`current_date`,
  `notnull`, …) (#170).
- **Fix:** the table designer keeps an index's sort order, INCLUDE columns,
  filter and (SQL Server) clustering when it changes or re-creates the
  index; dropping a column an index includes no longer fails on SQL Server,
  and the *Open in editor* script runs when several defaults change (#172).
- **Fix:** a damaged `workspace.json`, `settings.toml` or `snippets.json` is
  no longer silently replaced: sqail keeps it as `<name>.bad` and tells you.
  Settings, workspace, snippets, `tokens.toml` and history are written
  atomically, and out-of-range values in a hand-edited `settings.toml` are
  clamped on load (#155).
- **Changed:** only one sqail runs per settings folder. A second start says
  "sqail is already running" instead of overwriting the first window's tabs
  and settings; use separate `SQAIL_CONFIG_DIR`s to run two side by side
  (#155).
- **Security:** `tokens.toml` is created owner-only (0600) from the start
  instead of being chmodded after the token was written (#155).
- **Security:** the AI assistant's read-only check also refuses side-effect
  functions called by a quoted, schema-qualified or `U&"…"` name, and covers
  more admin functions that a read-only transaction doesn't stop (#178).
- Floats in the result grid print like psql: exponents for very large and
  very small values, `NaN` and `Infinity` (#151).
- **Fix:** the assistant and *Export whole result* no longer refuse queries
  that use names like `cluster`, `copy` or `backup` (#185).
- **Security:** on PostgreSQL the assistant can only call functions the
  database does not mark `VOLATILE`, apart from a short list of harmless
  built-ins. Your own functions are `VOLATILE` unless declared `STABLE` or
  `IMMUTABLE` (#201).
- **Security:** on SQL Server, assistant queries refuse locking hints and
  `NEXT VALUE FOR`, wait at most 5 seconds for a lock and don't block others.
  Without snapshot isolation they may see uncommitted changes (#179).
- **Fix:** opening and saving a `.sql` file keeps its encoding, byte order
  mark and line endings; UTF-16 and Windows-1252 files open (#143).
- **Fix:** *Run statement* runs a whole T-SQL `IF … ELSE`, includes the
  `DECLARE`s it depends on, and no longer takes in the rest of the script
  after an unclosed parenthesis (#144).
- **Fix:** Ctrl+Z undoes one edit at a time: a format, a completion or a few
  words of typing, not all of them together (#145).
- **Fix:** text typed while the save dialog is open is no longer marked as
  saved, and *Discard* can't close another tab (#156).
- **Fix:** a query whose connection to the service breaks no longer runs
  forever. The status bar shows when the service is unreachable, with
  **Reconnect**. A new tab only picks a connection by itself when there is
  exactly one (#157).
- **Fix:** a slow or locked OS keyring no longer freezes the window at start,
  and autosave and long histories no longer slow it down (#158).
- **Fix:** Ctrl+W and other editor shortcuts no longer act on the tab while
  you type in another field, AltGr no longer triggers shortcuts, and Esc
  closes the innermost thing first. A changed connection form and *History →
  Clear* ask before discarding (#159).
- **Fix:** *Edit data* finds PostgreSQL tables written with capitals
  (`FROM Customers`), and clicking away from a NULL cell no longer turns it
  into an empty string (#164).

### sqail-service

- **PostgreSQL `COPY … TO STDOUT`** shows its output as a result.
  `COPY … FROM STDIN` is refused with an explanation instead of breaking the
  session (#187).
- **New route** `GET /v1/connections/{id}/schema/objects` lists sequences,
  types, synonyms and triggers (#176).
- **Fix:** a query after `SET SHOWPLAN_XML ON` on SQL Server no longer
  crashes the service; the query returns its plan and a session keeps its
  connection (#147).
- **Fix:** on SQL Server, Stop / Esc and query timeouts abort only the
  running batch (TDS Attention, as in SSMS). The session keeps its open
  transaction, #temp tables and SET options, and no `ALTER ANY CONNECTION`
  permission is needed; `KILL` is only a fallback (#148).
- **Fix:** cancelling a large SQL Server result no longer ends the session
  when reading the rows already on their way takes more than a few seconds
  (slow link, busy service): the service waits while they still arrive
  instead of falling back to `KILL` or dropping the connection (#215).
- **Fix:** SQL Server `PRINT` and `RAISERROR` messages, per-statement row
  counts and errors arrive in the order the server sends them. A `GO` script
  continues after a failed batch, as in SSMS, and error line numbers count
  from the start of the script (#150).
- **Fix:** SQL Server `money`, `datetime`, `time` / `datetime2` /
  `datetimeoffset` and `decimal(p,0)` values come back exactly and parse
  back into SQL Server; `real` keeps its own digits; PostgreSQL enum and
  extension types show their names (#151).
- **Changed:** PostgreSQL scripts run statement by statement, as in psql.
  When a statement fails, the statements before it are kept unless the
  script opened a transaction, and `VACUUM` and similar statements work
  inside a script. `SET LOCAL` outside an explicit transaction now lasts
  only its own statement (#149).
- **Fix:** *Explain analyze* no longer discards the tab's open transaction:
  on PostgreSQL and SQL Server only the explained statement is rolled back,
  to a savepoint (#153).
- **Fix:** *Script CREATE* recreates the table: identity, generated and
  computed columns, serial sequences, collations, CHECK constraints, named
  defaults, foreign-key actions, partitioning, comments, and indexes with
  DESC, INCLUDE, filters and clustering (#171).
- **Security:** the bundled SQLite is updated to 3.54.1 (rusqlite 0.42),
  fixing RUSTSEC-2026-0459 (#198).
- **Security:** `serde_json` is updated to 1.0.157 and `url` to 2.5.9, fixing
  RUSTSEC-2026-0649, -0650, -0659 and -0592 (#259).
- **Fix:** PostgreSQL connection errors name the host and the cause, and the
  first query after a database restart no longer fails (#188).
- **Fix:** `limits.body_limit_bytes` applies to queries (it was stuck at
  2 MiB). Rows with very large values use far less memory, and a row over
  64 MiB is cut with a warning instead of breaking the result (#186).

## 1.4.1 — 2026-11-03

### sqail

- **Pinned tabs.** Right-click a tab to pin it. Pinned tabs get their own
  row above the other tabs (or, with *Pinned tabs on a separate row* off in
  the tab menu or Settings → Tabs, stay at the front of the one row). They
  are tinted and marked ⚑, have no close button, and are remembered with the
  workspace.
- **Fix:** completing a name after an opening `[`, `"` or `` ` `` replaces
  the quote (and a closer right after the cursor) instead of doubling it:
  `FROM [Or` gives `[sales].[orders]`, not `[[sales].[orders]`. A quoted
  qualifier works too: `[dbo].[Or` and `"sales"."or` offer that schema's
  tables, `[o].[st` the alias's columns (#71).
- **Fix:** completion offers tables, not columns, where only a table fits:
  after a comma in the `FROM` list following an alias or a table hint
  (`FROM orders AS o, …`, `FROM t WITH (NOLOCK), …`), after
  `CROSS`/`OUTER APPLY` and `MERGE … USING`, and after T-SQL `INSERT`,
  `DELETE` and `MERGE` without `INTO`/`FROM` (#1).
- **Script definition explains failures.** When the service can't script a
  view, procedure or function, the tab that opens shows its explanation as
  SQL comments instead of a status-bar notice that fades away.
- **Long values in the result grid.** Columns start wider: up to about
  80 characters (was 48), measured over the first 1 000 rows (was 50) and
  again as rows stream in. A cut-off value shows in full on hover. Double-click
  a column's right border, or right-click its name → *Auto-fit column* /
  *Auto-fit all columns*, to fit the column to its values. New **Multi-line
  rows** option (grid right-click menu or Settings → Queries, off by
  default) wraps values and shows their line breaks, with rows up to 10
  lines tall (#48).
- **Fix:** *Run statement* (Ctrl+Enter) no longer treats the rest of the
  file as one statement after SQLite `BEGIN IMMEDIATE|DEFERRED|EXCLUSIVE`
  or PostgreSQL `BEGIN READ ONLY|READ WRITE`, `BEGIN ISOLATION LEVEL …` or
  `BEGIN [NOT] DEFERRABLE` (#69).
- **Fix:** with Auto-commit off, the first run's `BEGIN` is sent as its own
  request instead of being prefixed to your SQL, so that query can be
  edited in the grid, and history and export hold just your SQL (#79).
- **Newer services don't break older editors.** A connection whose engine
  this sqail version doesn't know (added by a newer sqail-service) is listed
  as *not supported by this sqail version* instead of making the whole
  connection list fail to load; it can't be opened or picked for a tab, only
  deleted. Unknown query-stream events and column types are skipped or shown
  as plain values instead of failing the query. sqail-service answers
  `400 Bad Request` to a profile with an engine it doesn't know (#62).

- **Nightly builds.** Each night that `main` changed, its Linux tarball and
  Windows zip are published as the `nightly` prerelease on GitHub and under
  `/releases/nightly/` on sqail.io, after the full test suite passed.

### sqail-service

- **SQL Server: say why a definition is missing** (#44). Scripting a view,
  procedure, function or trigger with a login that may execute or read it
  but lacks `VIEW DEFINITION` used to fail with "no definition available
  (encrypted?)". The error now names the database user and the exact
  `GRANT VIEW DEFINITION ON SCHEMA::… TO …;` to run, and only mentions
  encryption for modules that really are `WITH ENCRYPTION`.
- **Big queries stop at the row limit** (#59). PostgreSQL and SQL Server
  used to read and convert every row of a result past `max_rows` and then
  drop it, so `SELECT * FROM big_table` scanned and transferred the whole
  table while holding a pooled connection. A script that is one query now
  stops on the server once it has the rows (PostgreSQL: a row-limited
  portal; SQL Server: a TDS Attention, except inside a transaction with
  `XACT_ABORT` on, which it would roll back); 4 million rows with
  `max_rows = 100` take milliseconds instead of seconds. In longer scripts
  the extra rows are skipped without being converted. tiberius is vendored
  with a fix for cancelling a query that is still sending rows.

### Packaging

- **Verifiable downloads.** Releases and nightlies now carry one
  `SHA256SUMS` file, a GitHub build provenance attestation for every package
  (`gh attestation verify <file> --repo bartbeecoders/sqail`) and CycloneDX
  SBOMs for the editor and the service. `current.json` and `nightly.json` on
  the download server list each file's SHA-256, and the portal shows it on
  the *sha256* link. See *Verifying a download* in docs/security.md (#91).

## 1.4.0 — 2026-10-30

### sqail

- **Assistant: stricter read-only check.** `run_query` also refuses
  transaction control, DDL and admin commands anywhere in the query, a second
  statement without `;` on SQL Server and unfinished strings or comments; the
  service now enforces a single statement for assistant queries (new
  `single_statement` field on `QueryRequest`); and the SQL lexer handles
  PostgreSQL `E'…'` escapes, `$` in names, SQLite's non-nesting comments and
  the rest of a `GO 5` line correctly.
- **Export of the whole result re-runs only that result's statement.** It
  used to run the entire tab script again on a separate connection, repeating
  any writes and exporting the first result. Now it runs just the read-only
  statement behind the shown result, in the tab's session, and refuses
  otherwise.
- **Fix:** the completion popup closes when you type a space, comma, `;` or
  other punctuation, so the next Enter or Tab no longer inserts a
  suggestion (#65).
- **Find bar fixes:** Enter in the find field goes to the next match and
  keeps the focus there (a second Enter no longer replaces the match);
  F3 / Shift+F3 (and Shift+Enter) find next / previous; Esc in the editor
  no longer closes the bar; case-insensitive search works in text whose
  lowercase has a different length (#66).
- **Fix:** *Edit data* follows the select list: an aliased column
  (`other_id AS id`) or a literal is no longer written to the table column
  of that name, which could update the wrong rows (#67).
- **Fix:** *Run statement* no longer truncates a SQL Server procedure,
  function, trigger or view whose body has no `BEGIN … END`: the definition
  runs to the next `GO` (#68).

### sqail-service

- **Pooled connections start clean.** After a query, PostgreSQL connections
  are reset (settings, role, temp tables, prepared statements, advisory
  locks) before the next request uses them, so a `SET search_path` or
  `SET ROLE` no longer leaks into other requests or catalog browsing. SQL
  Server connections that ran a script or an explain are closed instead of
  reused, because they cannot be reset.
- **Timeouts no longer return busy connections to the pool.** Catalog and
  explain calls cancel their query shortly before the request timeout, and a
  connection abandoned mid-query is cancelled and closed. A slow
  `EXPLAIN ANALYZE` no longer leaves a transaction or SHOWPLAN switched on
  for the next user.
- **PostgreSQL read-only profiles stay read-only.** Statements that would
  switch the session or transaction to read-write (`SET … transaction_read_only`,
  `BEGIN … READ WRITE`, `SET SESSION CHARACTERISTICS`, `RESET ALL`,
  `set_config()`, `DO` blocks) are refused with 403, and the setting is now
  part of the connection's startup parameters.
- **SQLite stays inside its folders.** `ATTACH DATABASE` and `VACUUM INTO`
  may only name files inside `sqlite.allowed_dirs`, and on read-only
  profiles no files at all. `file:` URIs and computed file names are
  refused. Profiles can no longer point into the service's own data folder,
  even when an allowed folder contains it.

### Packaging

- Dependencies updated for the October 2026 RustSec advisories, among them
  `rustls`, `rustls-webpki`, `tokio` and `zip` (via `rust_xlsxwriter`).
- The Arch `PKGBUILD` builds again: it downloads the source from GitHub,
  unpacks it into the right folder and replaces `sqail2`. Each GitHub release
  now carries a copy with the source tarball's checksum filled in.

## 1.3.0 — 2026-10-10

### sqail

- **Duplicate a connection.** Right-click a connection for *Duplicate…*: the
  form opens filled in from it, named “… (copy)”, and keeps its stored
  password and client key unless you type new ones.
- **Double-click a connection to edit it.** *New query tab* stays in the
  right-click menu.
- **Discover Azure databases.** Right-click a SQL Server connection that
  signs in with Microsoft Entra ID for *Discover Azure databases…*: it lists
  the Azure SQL, SQL Managed Instance and PostgreSQL flexible server
  databases in the subscriptions that identity can read, and adds the ones
  you tick as connections.
- **Connection tree toolbar and folders.** *+ Connection* and *+ Folder*
  buttons sit above the tree. Drag connections onto a folder (or *Move to
  folder* in the right-click menu), and rename connections and folders in
  place with *Rename*. Renaming a folder moves all of its connections.
- **Settings window.** *File → Settings…* (Ctrl+,) gathers every
  application-wide setting: theme, interface size, editor font size,
  completion and formatting, the row limit, starting the local service and
  the AI assistant's provider, models and programs.
- **Colour themes.** Besides sqail's light and dark: Nord, Tokyo Night,
  Gruvbox, Catppuccin Mocha, Catppuccin Latte, Solarized Light, and
  **Omarchy**, which uses the current Omarchy theme's colours and follows
  theme switches live. New installs on Omarchy start with it. The editor's
  syntax colours follow the theme.
- **Optional close prompt.** Turn off *Ask before closing a tab with unsaved
  changes* (Settings → Tabs) to close such tabs at once. Tabs with an open
  transaction still ask.
- **Interface size.** Scale the whole interface from 75 % to 200 %.
- **Fixed:** the × on a tab didn't close it (the click selected the tab
  instead), and *Save* in the “Unsaved changes” prompt saved the file but
  left the tab open.

### sqail-service

- `POST /v1/connections/{id}/azure/discover` lists the databases in the
  Azure subscriptions a Microsoft Entra ID profile can read (admin).
- `POST /v1/connections` takes `?secret_from=<id>` to copy a stored password
  and client key into the new profile.

## 1.2.0 — 2026-10-07

### sqail

- **Copy from the result grid.** Click a row number to select that row, a
  column name to select that column, or the # corner to select the whole
  table (Ctrl+A does the same). Shift+click extends the selection. Ctrl+C
  copies it as TSV; Ctrl+Shift+C includes the column names. The right-click
  menu copies the row, the column or the table. Sorting is the ▲▼ button on
  the column header.
- **PostgreSQL client certificates.** The connection form takes a CA
  certificate, a client certificate and its private key, and the SSL mode
  `verify-ca`. The key is stored on the service and is not shown again.
- **Table designer.** Right-click a table for *Design table…*, or *Tables*
  or a connection for *New table…*: edit columns (name, type, NULL, default),
  the primary key, indexes and grants in a window, review the generated
  DDL and apply it in one transaction. *Drop table…* is in the same menus.
  Works on PostgreSQL, SQL Server and SQLite (where changes SQLite cannot
  make in place rebuild the table).
- **Zoom the editor with the mouse wheel.** Ctrl+wheel over the editor, or
  the wheel while holding the middle button, makes the text larger or
  smaller (same setting as Ctrl+= / Ctrl+-).
- **Collapsible side panels.** The sidebar (Ctrl+Shift+B) and the AI
  assistant (Ctrl+Shift+A) collapse to a thin strip instead of disappearing;
  click the strip to expand. Their state is remembered.
- **Wide results scroll sideways.** The result grid now has a horizontal
  scrollbar when its columns don't fit.
- **Narrow windows.** The editor no longer spills over the AI assistant when
  the window is narrow: the toolbar wraps onto a second row and the side
  panels give up width so the editor keeps room.
- **Pick the database from a list.** In the connection form, ⏷ next to
  *Database* lists the databases the PostgreSQL or SQL Server login can
  access, using the settings typed so far. The admin page has the same list
  (*List*). New admin-only route `POST /v1/connections/databases`.

### sqail-service

- **PostgreSQL TLS material.** Profiles accept a CA certificate
  (`ssl_root_cert`) and a client certificate (`ssl_client_cert`). The client
  private key (`ssl_client_key`) is write-only and stored encrypted, like a
  password. `ssl_mode` adds `verify-ca`. `POST /v1/connections/test` takes
  `?secret_from=<id>`, as the database list does, so an unsaved edit can use
  the stored password and key.
- **Table privileges.** New route `GET
  /v1/connections/{id}/schema/privileges?schema=&name=` lists who holds which
  privilege on a table and which roles and users exist. Indexes from
  `schema/indexes` have a new `constraint` flag.
- **Azure SQL with Microsoft Entra ID.** SQL Server connections can sign in
  with an Entra user and password, a service principal (tenant, client ID
  and secret) or the managed identity of the Azure host the service runs on,
  besides a SQL login. The service fetches and caches the access tokens.
  Available in sqail's connection form, on the admin page and in the REST
  API (`auth.method` `entra_password`, `entra_service_principal`,
  `entra_managed_identity`).

### Development

- `scripts/dev.ps1` opens the service admin page already signed in. The token
  is kept in `.sqail/service/dev-admin-token.txt` and reused on the next run.

## 1.1.1 — 2026-09-27

### sqail

- **AI assistant** (Ctrl+Shift+A): a chat panel that asks Claude Code or Grok,
  through the CLI you already use, about the active connection. It can list
  schemas and tables, describe tables and run read-only queries (one
  `SELECT` at a time, up to 100 rows, always in a rolled-back transaction),
  and proposes SQL with Insert / New tab / Copy buttons. The CLI gets no
  other tools. New `sqail mcp` mode: the MCP server the CLI starts.

- Large results use about half the memory: a result's cells are kept in one
  buffer, and short text (dates, decimals, codes) is stored inside the cell.
  A million rows × 10 columns now takes ~250 MB instead of ~470 MB.
- Sorting a large result by a decimal column is 10× faster (0.1 s instead
  of 1 s for a million rows); numbers stored as text are parsed once per
  sort instead of on every comparison.

### Development

- The SQL Server test database has `sales.big_orders`, 1,000,000 rows for
  testing large results. `scripts/db.sh up` adds it to existing dev
  databases too. `crates/sqail-ui/tests/big_results.rs` measures streaming,
  memory, scrolling and sorting on it.

## 1.1.0 — 2026-09-27

### Renamed to sqail

- The editor is now called **sqail**: binary `sqail`/`sqail.exe`, packages
  `sqail-<ver>-linux-x86_64.tar.gz`, `sqail-<ver>-windows-x64.msi`/`.zip`,
  Arch package `sqail` (replaces `sqail2`). Releases are tagged `v<version>`.
- On first start sqail moves the sqail2 settings folder (`~/.config/sqail2`,
  `%APPDATA%\bartbeecoders\sqail2\config`), its window state and the tokens
  saved in the OS credential store to the new names.
- The MSI upgrades an installed sqail2 in place (same upgrade code) and now
  installs to `Program Files\sqail`. The Windows service keeps using
  `%ProgramData%\sqail2\service` when that is where its data already is.
- `install.sh` removes the old `sqail2` binary, desktop entry and icons.
- Environment variables: `SQAIL2_CONFIG_DIR` → `SQAIL_CONFIG_DIR`,
  `SQAIL2_TOKEN_STORE` → `SQAIL_TOKEN_STORE`, `SQAIL2_LOG` → `SQAIL_UI_LOG`
  (`SQAIL_LOG` stays the service's).
- Development: the repository root is now this workspace (it was `sqail2/`),
  dev data lives in `.sqail/`, and the test containers are `sqail-postgres`
  and `sqail-mssql`.

### sqail-service

- Admin page at `/admin/`, built into the binary: status and the details to
  hand to users, connections (with test), tokens, settings and the audit
  log. It signs in with an admin token; installers print a sign-in link
  (`/admin/#token=…`), and `sqail-service admin-link` makes a new one.
- Settings are changed on the admin page and applied by an in-process
  restart. They are checked first and saved only once the service runs with
  them; otherwise the previous settings stay and the page shows why. New
  `/v1/admin` API (status, settings, restart, certificate upload, backup).
- `admin_ui` setting (`SQAIL_ADMIN_UI`) switches the page and `/v1/admin` off.
- Windows: the service restarts itself after a crash.

### Installers

- `Install-SqailService.ps1` no longer takes configuration options
  (`-Network`, `-Port`, `-CertFile`/`-KeyFile`, `-SqliteFolder`, `-Force`
  are gone). It installs with safe defaults, adds a program-scoped firewall
  rule, and opens the admin page signed in. Set the network, certificate and
  SQLite folders there. Scripts that passed the old options must drop them.
- `install.sh` prints the admin page sign-in link after starting the
  systemd unit and removes the one-time token file.

### sqail

- Drag tables, views and routines from the sidebar into the editor. Dropped
  inside a statement, a table or view inserts its qualified name; on a
  blank line (or below the text) it becomes a formatted `SELECT` listing its
  columns. Procedures become `EXEC name` (SQL Server) or `CALL name()`.
- Completion after `alias.` also works for CTEs and subqueries, respects
  subquery scope when an alias is reused, and finds unqualified tables
  outside the default schema. Column names that appear in more than one
  table are offered qualified (`o.id`).

## 1.0.0 — 2026-09-26

First release of the Rust rewrite: a native editor (`sqail2`) and an HTTPS
gateway (`sqail-service`) that holds every database connection.

### sqail-service

- REST API over HTTPS only (rustls, TLS 1.3 by default, HTTP/2), described by
  OpenAPI at `/v1/openapi.json` ([docs/api.md](docs/api.md)).
- PostgreSQL (tokio-postgres), SQL Server (tiberius; SQL and Windows auth,
  `GO` batches) and SQLite (rusqlite, restricted to `sqlite.allowed_dirs`).
- Query results stream as NDJSON with flat memory at 1.4–2 M rows/s; round
  trip for `SELECT 1` ≈ 0.2 ms. Per-result row caps, timeouts, cancellation
  (explicit or on client disconnect).
- Sessions: dedicated connections for transactions, temp tables and `SET`
  options; idle sessions roll back and close.
- Explain / explain analyze for all three engines, normalised into one plan
  tree; analyze always runs inside a rolled-back transaction.
- Schema browsing (databases, schemas, tables, columns, indexes, foreign
  keys, routines) and best-effort DDL.
- Security: scoped API tokens (`read` < `query` < `admin`) stored as SHA-256
  hashes; database passwords encrypted with AES-256-GCM; audit log without
  row values; per-token rate limiting; optional mutual TLS; logs verified
  free of secrets at TRACE level ([docs/security.md](docs/security.md)).
- Runs as a systemd user unit (hardened) or a Windows service
  (`sqail-service service install`); first-start admin token is never logged
  ([docs/operations.md](docs/operations.md)).
- SQL Server named instances via SQL Browser; the host field accepts
  `SERVER\INSTANCE` and `SERVER,PORT` as in SSMS; certificate failures say
  what to change in the profile.
- `sqail-service backup <file|folder>`: consistent online backup of
  `service.db`.

### sqail2 (editor)

- egui/wgpu desktop app for Linux (Wayland/X11) and Windows.
- SQL editor with highlighting, statement-aware run (Ctrl+Enter), script run,
  schema-aware completion, formatter, find/replace, tabs restored on start,
  remappable shortcuts and a command palette.
- Virtualised result grid (millions of rows) with sorting, cell selection
  and copy, value viewer, truncation indicator; export to CSV, JSON, Excel
  and SQL, including streaming the whole query to a file.
- Inline data editing for single-table results, applied in one transaction;
  CSV import.
- Per-tab sessions, auto-commit toggle, commit/rollback, protection against
  closing a tab with an open transaction.
- Plan viewer with hot-spot highlighting and raw plan view.
- Schema tree, query history and snippets in the sidebar.
- Trust on first use with certificate pinning, or OS trust store; tokens in
  the OS credential store; one-click local service setup.

### Project

- Podman test databases (`scripts/db.sh`), check gate
  (`scripts/check.sh`: fmt, clippy, tests, cargo-deny, cargo-audit),
  curl smoke test, benchmarks, stable fuzzer (`sqail-fuzz`).
- Packages: Linux tarball with installer, Arch PKGBUILD, Windows zip and MSI.
  The Windows package carries a setup kit (`setup\`: install/uninstall the
  service, create tokens, register SQL Server databases) and a step-by-step
  guide, [docs/windows-setup.md](docs/windows-setup.md) (shipped as
  `SETUP.md`).
- CI on GitHub Actions: Linux + Windows checks, supply-chain audit,
  integration tests against real databases, fuzzing, release builds on tags.
