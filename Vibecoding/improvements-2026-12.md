# sqail: 10 improvements

Review of 2026-12-22, based on GitHub `main` at `4334f61` (2026-11-11), the
open issues and the open pull requests. Line numbers refer to that commit.

**The goal used to pick these:** a very lean, fast and useful SQL editor for
PostgreSQL and SQL Server. An item is on the list if it makes the daily loop
(write, run, read the result, fix, repeat) faster or safer, without adding a
new subsystem.

**Overall:** the foundation is good. Results stream at 1.4–2 million rows/s,
scrolling a million rows takes about 1 ms per frame, and the packages are
14–18 MB. What lags behind is typing comfort, error feedback and working with
a result once it is on screen. The biggest quick win is already written: it
has not been merged or released.

| # | Improvement | Why | Size | Issue |
|---|---|---|---|---|
| 1 | Unblock CI and release what is finished | Fixes for lost text and wrong edits are waiting | S–M | – |
| 2 | Ask before dangerous statements | One missing `WHERE` on production | S | new |
| 3 | Make Stop always stop | Queries keep running on the server | M | #80, #60 |
| 4 | Jump to the error | Shortens every failed run | M | #75 |
| 5 | Finish the core editing keys | Used all day | M | #74 |
| 6 | Make typing cost independent of file size | Large scripts feel heavy | M | #73 |
| 7 | Filter and "copy as" in the result grid | Avoids the trip to Excel | M | #85, #83, #84 |
| 8 | Navigate by name: go to definition, follow keys | Avoids digging in the tree | M | #72, new |
| 9 | Behave well with `.sql` files | Can overwrite someone else's changes | S–M | new |
| 10 | Guard "lean" with budgets and a smaller repo | Keeps the goal measurable | M | #86, new |

Size: S = a small, contained change; M = several files plus tests.

---

## 1. Unblock CI and release what is finished

**Now**

- `main` has 35 commits since v1.4.1 (2026-11-03) that are in no stable
  release. They include fixes for Tab deleting the selected lines, grid edits
  going to the wrong table, and a lost session silently auto-committing.
- 19 feature and fix pull requests have been open since 2026-11-11: 15 that
  GitHub reports as mergeable and 4 with conflicts (#222, #245, #246, #247).
- **CI is now red for reasons outside the code.** New RustSec advisories make
  `cargo deny` fail on `main` itself: `serde_json` 1.0.154 (three advisories),
  `url` 2.5.8 (one), and `chrono` (unmaintained, no replacement version).
  `supply-chain` is a required check, so new or updated pull requests can't
  merge. `release.yml` runs the same job, so a release would fail too. The
  nightly still looks green only because it skips when `main` hasn't moved.

**Do**

1. `cargo update -p serde_json` and `cargo update -p url --precise 2.5.9`.
   (A plain update of `url` stayed on 2.5.8.) Add a reasoned `ignore` for
   `chrono` in `deny.toml`; replacing it is a separate decision, because
   tiberius and tokio-postgres use it too.
2. Merge the 15 pull requests in stack order. In a trial merge, 13 went in
   without conflicts and the result compiled. #240 and #244 conflicted
   (`assistant/mod.rs` and the user guide). The tests were not run on that
   combination.
3. Run `scripts/check.sh --it` and release **1.5.0**. Then rebase the other 4.

**Done when** 1.5.0 is out and no fix pull request is older than two weeks.

## 2. Ask before dangerous statements

**Now:** a connection can be tagged with an environment and a colour, but that
is only a label and a dot. `UPDATE orders SET status = 'x'` runs at once on
production, exactly as on a test database. On SQL Server even *read-only*
does not block writes on a plain server (the user guide says so).

**Do**

- Before running, check the statements with the existing lexer. Ask for
  confirmation on `UPDATE` or `DELETE` without `WHERE`, and on `TRUNCATE` and
  `DROP`. Show the statement and the connection name.
- Per connection, a *Confirm writes* option that asks before any write.
- On connections with that option, tint the editor toolbar in the connection
  colour, so production is visible without reading the status bar.
- One setting to switch the check off. Never ask for a plain `SELECT`.

**Done when** a `DELETE` without `WHERE` asks first on all three engines, and
a `WHERE` inside a comment or a subquery doesn't fool it.

## 3. Make Stop always stop

**Now**

- Stop and Esc do nothing until the service has reported a query id
  (`app.rs`, `cancel_run_of_ref`). During a slow Azure or Entra sign-in the
  button looks broken.
- *Explain analyze* never gets a query id, so it can't be stopped at all.
- When the editor disconnects mid-query, the service doesn't cancel it:
  `run_controlled` (`api/query.rs`) treats "client gone" as "finished".

**Do:** create the query id in the editor before sending (`query_with_id`
already exists in the client), use it for explain and export as well, and call
the canceller when the client is gone.

**Done when** Esc directly after F5 works, and a closed editor leaves no
running query in `pg_stat_activity` or `sys.dm_exec_requests` after a few
seconds.

## 4. Jump to the error

**Now:** the error event has a code and a message but no position field.
PostgreSQL's position is only printed inside the message text. In a
300-line script you search for the mistake yourself.

**Do:** add optional `line` and `position` fields to `QueryEvent::Error`
(older clients ignore them). In the editor, mark the line in the gutter,
underline it, and put the cursor there when the user clicks the message or
presses F8.

**Done when** a typo on line 200 is one key press away on PostgreSQL and SQL
Server, also when only a selection was run.

## 5. Finish the core editing keys

**Now:** Ctrl+/ and indenting a selection are done on `main`. Still missing
are the keys people expect from SSMS, DataGrip or VS Code.

**Do**, in this order:

1. Keep the indentation on Enter.
2. Subtly highlight the statement that Ctrl+Enter will run. This also
   prevents running the wrong one.
3. Duplicate line (Ctrl+D), move line up/down (Alt+↑/↓), go to line (Ctrl+G).
4. Auto-close brackets and quotes, with a setting to turn it off.

Build them as plain text transforms, like the existing `edit_lines`, so each
has a unit test and one undo step. Leave out multi-cursor: it needs a custom
editor widget.

**Done when** all of these are in the command palette and can be remapped.

## 6. Make typing cost independent of file size

**Now:** each key press tokenizes and lays out the whole text again. The
highlight cache key also hashes the full text every frame, and an open
completion popup splits the whole script once more. The benchmark
shows about 9 ms per key press for 5,000 lines on a Ryzen 9 7950X. On an
ordinary laptop that can pass the 16 ms a 60 fps frame allows.

**Do**

- Give each tab a revision number and use it as the cache key.
- Tokenize once per revision, and share the tokens between highlighting,
  bracket matching, the statement splitter and completion.
- Only if that isn't enough: re-tokenize from the changed line onwards.

**Done when** a key press in the 5,000-line script costs under 4 ms on the
benchmark machine, and a test fails if it gets much slower.

## 7. Filter and "copy as" in the result grid

**Now:** you can sort and copy as tab-separated text. There is no way to find
or filter rows. Sorting runs on the UI thread. *Export shown result* copies
all cells on the UI thread and ignores the sort order. The value viewer
parses and formats the whole value again every frame, which hurts with large
JSON or XML.

**Do**

- A filter box above the grid (Ctrl+F while the grid has focus) that shows
  only matching rows.
- *Copy as*: CSV, JSON, Markdown, `INSERT`, and an `IN (…)` list. The `IN`
  list is the most useful one: copy ids from one result into the next query.
- Move sorting, filtering and export off the UI thread, and prepare the value
  viewer's text once when it opens.

Merge #228 (keyboard use and paste) and #218 (exact exports) first; they touch
the same code.

**Done when** filtering a million rows never blocks a frame, and an export
has the same rows and order as the screen.

## 8. Navigate by name: go to definition, follow keys

**Now:** Ctrl+P finds tables and snippets, but not procedures or functions,
and only in schemas that have been loaded. Completion offers no routines after
`EXEC` or `CALL`, and no `@variables` or `#temp` tables. To see a view's source
you look it up in the tree.

**Do**

- **F12 or Ctrl+click** on a name in the editor: open the definition of a
  view, procedure or function, or the columns of a table.
- **Follow a foreign key:** right-click a value in a key column for *Open
  referenced row*. Foreign keys are already loaded for `JOIN` suggestions.
- Add routines to Ctrl+P and to completion, and complete `@variables` and
  `#temp` tables from the current script (#72).

**Done when** you can go from a procedure call to its source, and from an
order row to its customer, without touching the sidebar.

## 9. Behave well with `.sql` files

**Now**

- `sqail query.sql` opens an empty window: the command line is only checked
  for `mcp`. The Linux launcher has no file association either.
- Saving writes straight over the file, with no check whether it changed on
  disk since it was opened. After a `git pull`, saving the old tab silently
  undoes the pulled changes.
- There is no list of recent files, and dropping a file on the window does
  nothing.

**Do**

- Remember the file's time and size. If it changed, reload a clean tab, and
  ask *Reload / Keep mine* for an edited one. Always check before saving.
- Write files atomically, as settings already are.
- Open files given on the command line, in the running window if there is one
  (only one sqail runs per settings folder). Add the `.sql` association.
- Add recent files to Ctrl+P, and accept dropped files.

**Done when** no save can overwrite an outside change without asking.

## 10. Guard "lean" with budgets and a smaller repo

**Now:** lean is a goal, but not a test. The benchmarks have no start-up time
or idle memory, and nothing fails when the program grows. `app.rs` (2,930
lines) and `dialogs.rs` (2,501) keep growing: `app.rs` had 2,364 lines at
v1.4.1. `sqail-legacy/` (8 MB) still attracts dependency pull requests (#134,
#135) and old security issues that don't apply to today's app.

**Do**

- Measure and record: start to usable window, idle memory, package size and
  key-press time. Suggested first budgets: 500 ms, 150 MB and 20 MB; adjust
  them after the first measurement. Check package size in the release
  workflow and timings in the nightly.
- Split `app.rs` and `dialogs.rs` into modules (#86), after the open pull
  requests are merged. Doing it earlier would put them all in conflict.
- Move `sqail-legacy/` to a tag or archive branch and close its issues (check
  #17–#21 and #24–#26 one by one first) and pull requests (#40, #43, #134,
  #135).

**Done when** a release fails if it exceeds the size budget.

---

## Suggested order

1. **Release 1.5.0:** item 1 only. Don't add new work to it.
2. **Release 1.6, "safe and direct":** items 2, 3, 4 and the file check from 9.
3. **Release 1.7, "fast hands":** items 5, 6 and 7.
4. **After that:** item 8 and the rest of 9. Item 10 can run alongside, with
   the module split first.

## What to leave out for now

- **MySQL / MariaDB (#63).** It touches every layer (driver, catalog, plans,
  splitter, completion, forms, tests), and every later feature then has to
  work on four engines. Do it when someone really needs it.
- **Charts, ER diagrams, a plugin system, more AI providers.** Each is a
  subsystem to maintain, and none makes the write-run-read loop faster.
- **A new UI toolkit or a custom editor widget.** egui meets the speed goals.
  Look at it again only if item 6 falls short.

## How this was checked

Read: the changelog, user guide, benchmarks, open issues and pull requests,
and the relevant code in `sqail-ui`, `sqail-service` and `sqail-proto`. Run in
a separate clone: `cargo deny`, `cargo audit`, the dependency updates, and the
trial merge with `cargo check`. Not done: using the app by hand, the test
suite, and new speed measurements. The speed figures come from
`docs/benchmarks.md` (September 2026).
