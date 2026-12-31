//! Which statements the editor asks about before it runs them: `UPDATE` and
//! `DELETE` without a `WHERE`, `TRUNCATE`, `DROP`, and on connections with
//! *Confirm writes* everything that may write.
//!
//! This is a safety net against slips, not a security boundary. It works on
//! the lexer's tokens, so strings, comments and quoted names never count, and
//! a `WHERE` only counts at the parenthesis depth of its own `UPDATE` or
//! `DELETE`. Unlike [`super::statements`], which guesses what the user means
//! by "the statement at the cursor", it cuts the text where the *server*
//! does: a blank line ends nothing, and T-SQL needs no `;` between
//! statements. SQL inside strings (`EXEC('…')`, `DO $$…$$`) and the bodies of
//! routines and triggers that are only being defined are not looked into.

use std::ops::Range;

use sqail_client::proto::Engine;

use super::lex::{Kind, tokenize};
use super::statements::is_go_line;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Risk {
    UpdateAll,
    DeleteAll,
    Truncate,
    Drop,
    DropColumn,
    /// Anything else that is not known to only read (*Confirm writes*).
    Write,
}

impl Risk {
    pub fn describe(self) -> &'static str {
        match self {
            Risk::UpdateAll => "UPDATE without WHERE: changes every row",
            Risk::DeleteAll => "DELETE without WHERE: deletes every row",
            Risk::Truncate => "TRUNCATE: deletes every row",
            Risk::Drop => "DROP: removes the object and what it holds",
            Risk::DropColumn => "DROP COLUMN: removes the column and its data",
            Risk::Write => "May write to the database",
        }
    }
}

/// A statement to ask about: its byte range in the checked text, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub range: Range<usize>,
    pub risk: Risk,
}

/// The statements of `sql` to ask about, in order. With `all_writes` also
/// every other statement that may write.
pub fn check(sql: &str, engine: Engine, all_writes: bool) -> Vec<Finding> {
    let batches = batches(sql, engine);
    let mut out = Vec::new();
    for batch in &batches {
        let statements = match engine {
            Engine::Mssql => split_mssql(batch),
            _ => split_standard(batch, engine),
        };
        for r in statements {
            let s = Statement::new(&batch[r], engine);
            let risk = s
                .danger()
                .or_else(|| (all_writes && s.may_write()).then_some(Risk::Write));
            if let (Some(risk), Some(first), Some(last)) = (risk, s.toks.first(), s.toks.last()) {
                out.push(Finding {
                    range: first.range.start..last.range.end,
                    risk,
                });
            }
        }
    }
    out
}

/// A token that is not space or a comment.
struct Tok {
    kind: Kind,
    range: Range<usize>,
    /// The text of words (uppercased) and punctuation; empty for the rest,
    /// so that a string or quoted name never looks like a keyword.
    text: String,
    /// Parentheses open around it; a parenthesis itself is outside.
    depth: usize,
    /// The first character is `#` or `@` (a T-SQL temp table or variable).
    temp: bool,
}

/// The tokens of `sql`, cut at SQL Server's `GO` lines.
fn batches(sql: &str, engine: Engine) -> Vec<Vec<Tok>> {
    let mut out = vec![Vec::new()];
    let mut depth = 0usize;
    // The rest of a `GO` line (a count) belongs to no statement.
    let mut skip_until = 0;
    for t in tokenize(sql, Some(engine)) {
        if matches!(t.kind, Kind::Space | Kind::Comment) || t.range.start < skip_until {
            continue;
        }
        let raw = &sql[t.range.clone()];
        if engine == Engine::Mssql && t.kind == Kind::Word && is_go_line(sql, &t.range) {
            skip_until = sql[t.range.end..]
                .find('\n')
                .map_or(sql.len(), |p| t.range.end + p);
            depth = 0;
            out.push(Vec::new());
            continue;
        }
        if t.kind == Kind::Close {
            depth = depth.saturating_sub(1);
        }
        let name = raw.trim_start_matches(['[', '"']);
        let tok = Tok {
            kind: t.kind,
            text: match t.kind {
                Kind::Word | Kind::Punct => raw.to_ascii_uppercase(),
                _ => String::new(),
            },
            depth,
            temp: engine == Engine::Mssql && name.starts_with(['#', '@']),
            range: t.range,
        };
        if t.kind == Kind::Open {
            depth += 1;
        }
        if let Some(batch) = out.last_mut() {
            batch.push(tok);
        }
    }
    out
}

/// The text of token `i`, `""` when there is none.
fn text(toks: &[Tok], i: Option<usize>) -> &str {
    i.and_then(|i| toks.get(i)).map_or("", |t| &t.text)
}

fn is_name(t: &Tok) -> bool {
    matches!(t.kind, Kind::Word | Kind::QuotedIdent | Kind::Variable)
}

/// PostgreSQL and SQLite: statements end at `;`. A SQLite trigger body and a
/// PostgreSQL `BEGIN ATOMIC … END` body belong to their `CREATE`.
fn split_standard(toks: &[Tok], engine: Engine) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut body = false;
    let mut cases = 0usize;
    for (i, t) in toks.iter().enumerate() {
        match t.text.as_str() {
            "BEGIN" if !body && toks[start].text == "CREATE" => {
                let head = &toks[start..toks.len().min(start + 4)];
                body = text(toks, Some(i + 1)) == "ATOMIC"
                    || (engine == Engine::Sqlite && head.iter().any(|t| t.text == "TRIGGER"));
                cases = 0;
            }
            "CASE" if body => cases += 1,
            "END" if body && cases > 0 => cases -= 1,
            "END" if body => body = false,
            _ => {}
        }
        if t.kind == Kind::Semicolon && t.depth == 0 && !body {
            out.push(start..i);
            start = i + 1;
        }
    }
    out.push(start..toks.len());
    out.retain(|r| !r.is_empty());
    out
}

/// Reserved T-SQL words that start a statement, also without a `;` before
/// them. [`starts_mssql`] knows where they don't.
const STARTERS_MSSQL: &[&str] = &[
    "ALTER",
    "BACKUP",
    "BEGIN",
    "BREAK",
    "BULK",
    "CHECKPOINT",
    "CLOSE",
    "COMMIT",
    "CONTINUE",
    "CREATE",
    "DBCC",
    "DEALLOCATE",
    "DECLARE",
    "DELETE",
    "DENY",
    "DROP",
    "ELSE",
    "END",
    "EXEC",
    "EXECUTE",
    "FETCH",
    "GOTO",
    "GRANT",
    "IF",
    "INSERT",
    "KILL",
    "MERGE",
    "OPEN",
    "PRINT",
    "RAISERROR",
    "READTEXT",
    "RECONFIGURE",
    "RESTORE",
    "RETURN",
    "REVERT",
    "REVOKE",
    "ROLLBACK",
    "SAVE",
    "SELECT",
    "SET",
    "SHUTDOWN",
    "TRUNCATE",
    "UPDATE",
    "UPDATETEXT",
    "USE",
    "WAITFOR",
    "WHILE",
    "WRITETEXT",
];

/// What `DROP` can be followed by when it is a statement of its own rather
/// than a clause of `ALTER` (`ALTER TABLE … DROP COLUMN`, `ALTER ROLE … DROP
/// MEMBER`).
const DROP_OBJECTS_MSSQL: &[&str] = &[
    "DATABASE",
    "FUNCTION",
    "INDEX",
    "PROC",
    "PROCEDURE",
    "SCHEMA",
    "SEQUENCE",
    "SYNONYM",
    "TABLE",
    "TRIGGER",
    "TYPE",
    "USER",
    "VIEW",
];

/// The T-SQL statement being read by [`split_mssql`].
#[derive(Default)]
struct Current {
    start: usize,
    /// Its verb; for `WITH … DELETE` that is `WITH` until the `DELETE`.
    verb: String,
    /// `INSERT`: the `SELECT` or `EXEC` with its rows may still come.
    needs_rows: bool,
    /// `UPDATE`: its `SET` was seen. `GRANT` and the like: the list of
    /// permissions, which are named like statements, is over.
    past_head: bool,
    cases: usize,
    /// `CREATE PROCEDURE` and the like: runs to the end of the batch.
    module: bool,
}

impl Current {
    fn at(toks: &[Tok], start: usize) -> Self {
        let mut c = Self {
            start,
            ..Self::default()
        };
        c.set_verb(text(toks, Some(start)));
        if matches!(c.verb.as_str(), "CREATE" | "ALTER") {
            let mut i = start + 1;
            if text(toks, Some(i)) == "OR" {
                i += 2;
            }
            c.module = matches!(
                text(toks, Some(i)),
                "PROC" | "PROCEDURE" | "FUNCTION" | "TRIGGER" | "VIEW"
            );
        }
        c
    }

    fn set_verb(&mut self, verb: &str) {
        self.verb = verb.to_string();
        self.needs_rows = verb == "INSERT";
    }
}

/// T-SQL: statements end at `;` and wherever the next one starts.
fn split_mssql(toks: &[Tok]) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut cur = Current::at(toks, 0);
    for (i, t) in toks.iter().enumerate() {
        if cur.module {
            break;
        }
        if t.depth > 0 || i == cur.start {
            continue;
        }
        if t.kind == Kind::Semicolon {
            out.push(cur.start..i);
            cur = Current::at(toks, i + 1);
        } else if t.kind == Kind::Word && starts_mssql(toks, i, &mut cur) {
            out.push(cur.start..i);
            cur = Current::at(toks, i);
        }
    }
    out.push(cur.start..toks.len());
    out.retain(|r| !r.is_empty());
    out
}

/// Whether the word at `i` starts a new statement after `cur`.
fn starts_mssql(toks: &[Tok], i: usize, cur: &mut Current) -> bool {
    let prev = text(toks, i.checked_sub(1));
    let next = text(toks, Some(i + 1));
    let next_opens = |n: usize| toks.get(i + n).is_some_and(|t| t.kind == Kind::Open);
    let word = toks[i].text.as_str();
    if matches!(prev, "." | ",") {
        return false;
    }
    if matches!(cur.verb.as_str(), "GRANT" | "DENY" | "REVOKE") && !cur.past_head {
        cur.past_head = matches!(word, "ON" | "TO" | "FROM");
        return false;
    }
    match word {
        "CASE" => cur.cases += 1,
        "END" if cur.cases > 0 => {
            cur.cases -= 1;
            return false;
        }
        "ELSE" if cur.cases > 0 => return false,
        "VALUES" | "DEFAULT" => cur.needs_rows = false,
        _ => {}
    }
    if !STARTERS_MSSQL.contains(&word) {
        return false;
    }
    if cur.verb == "WITH" && matches!(word, "SELECT" | "INSERT" | "UPDATE" | "DELETE" | "MERGE") {
        cur.set_verb(word);
        return false;
    }
    if cur.needs_rows && matches!(word, "SELECT" | "EXEC" | "EXECUTE") {
        cur.needs_rows = false;
        return false;
    }
    // `MERGE … WHEN MATCHED THEN UPDATE SET …`.
    if cur.verb == "MERGE" && (prev == "THEN" || (word == "SET" && prev == "UPDATE")) {
        return false;
    }
    match word {
        "SELECT" => !matches!(
            prev,
            "UNION" | "ALL" | "EXCEPT" | "INTERSECT" | "FOR" | "AS"
        ),
        "INSERT" => prev != "BULK",
        "UPDATE" | "DELETE" => {
            // `ON DELETE CASCADE`, but `SET NOCOUNT ON DELETE FROM t`.
            let key_action = prev == "ON"
                && (matches!(next, "CASCADE" | "SET")
                    || (next == "NO" && text(toks, Some(i + 2)) == "ACTION"));
            !(key_action || prev == "FOR" || (word == "UPDATE" && next_opens(1)))
        }
        "MERGE" => next != "JOIN",
        "SET" if cur.verb == "UPDATE" && !cur.past_head => {
            cur.past_head = true;
            false
        }
        "SET" => cur.verb != "ALTER" && !matches!(prev, "UPDATE" | "DELETE"),
        // `DROP TABLE IF EXISTS t`, not `IF EXISTS (SELECT …)`.
        "IF" => next != "EXISTS" || next_opens(2),
        "FETCH" => !matches!(prev, "ROW" | "ROWS"),
        "DROP" => cur.verb != "ALTER" || DROP_OBJECTS_MSSQL.contains(&next),
        "ALTER" => cur.verb != "ALTER" || next != "COLUMN",
        "EXEC" | "EXECUTE" | "GRANT" => prev != "WITH",
        _ => true,
    }
}

/// Statements that only read, or only steer the session, the transaction or
/// the script. Everything else may write.
const READS: &[&str] = &[
    "ABORT",
    "BEGIN",
    "CLOSE",
    "COMMIT",
    "DEALLOCATE",
    "DECLARE",
    "DISCARD",
    "END",
    "FETCH",
    "LISTEN",
    "MOVE",
    "RELEASE",
    "RESET",
    "ROLLBACK",
    "SAVEPOINT",
    "SELECT",
    "SET",
    "SHOW",
    "START",
    "TABLE",
    "UNLISTEN",
    "VALUES",
];

const READS_MSSQL: &[&str] = &[
    "BEGIN",
    "BREAK",
    "CLOSE",
    "COMMIT",
    "CONTINUE",
    "DEALLOCATE",
    "DECLARE",
    "ELSE",
    "END",
    "FETCH",
    "GOTO",
    "IF",
    "OPEN",
    "PRINT",
    "RAISERROR",
    "READTEXT",
    "RETURN",
    "REVERT",
    "ROLLBACK",
    "SAVE",
    "SELECT",
    "SET",
    "THROW",
    "USE",
    "WAITFOR",
    "WHILE",
];

/// SQLite pragmas that take an argument in parentheses and only report.
const READ_PRAGMAS: &[&str] = &[
    "FOREIGN_KEY_CHECK",
    "FOREIGN_KEY_LIST",
    "INDEX_INFO",
    "INDEX_LIST",
    "INDEX_XINFO",
    "INTEGRITY_CHECK",
    "QUICK_CHECK",
    "TABLE_INFO",
    "TABLE_LIST",
    "TABLE_XINFO",
];

struct Statement<'a> {
    toks: &'a [Tok],
    engine: Engine,
    /// The token that says what the statement does: its first word, or the
    /// one that `WITH …`, `EXPLAIN ANALYZE` or `PREPARE … AS` leads up to.
    /// `None` when it does nothing (`EXPLAIN`) or doesn't start with a word.
    verb: Option<usize>,
}

impl<'a> Statement<'a> {
    fn new(toks: &'a [Tok], engine: Engine) -> Self {
        let first = toks.iter().position(|t| t.kind != Kind::Open);
        let verb = first.filter(|&i| toks[i].kind == Kind::Word).and_then(|i| {
            let lead = toks[i].text.as_str();
            let leads = lead == "WITH"
                || (engine != Engine::Mssql && matches!(lead, "EXPLAIN" | "PREPARE"));
            if !leads {
                return Some(i);
            }
            let verb = (i + 1..toks.len()).find(|&j| {
                toks[j].depth == toks[i].depth
                    && matches!(
                        toks[j].text.as_str(),
                        "SELECT" | "INSERT" | "UPDATE" | "DELETE" | "MERGE" | "REPLACE" | "VALUES"
                    )
                    // A CTE can be called `update` in PostgreSQL.
                    && !matches!(toks[j - 1].text.as_str(), "WITH" | "RECURSIVE" | ",")
            });
            if lead == "EXPLAIN" {
                // Only PostgreSQL's `EXPLAIN ANALYZE` runs the statement.
                let runs = toks[i + 1..verb.unwrap_or(toks.len())]
                    .iter()
                    .any(|t| matches!(t.text.as_str(), "ANALYZE" | "ANALYSE"));
                return verb.filter(|_| runs);
            }
            verb.or(Some(i))
        });
        Self { toks, engine, verb }
    }

    fn word(&self, i: usize) -> &str {
        text(self.toks, Some(i))
    }

    fn danger(&self) -> Option<Risk> {
        let v = self.verb?;
        let own = match self.word(v) {
            // Defines something; what its body does, it does later.
            "CREATE" => return None,
            "UPDATE" | "DELETE" => self.unfiltered(v),
            "TRUNCATE" => (!self.only_temp_tables(v)).then_some(Risk::Truncate),
            "DROP" => (!self.only_temp_tables(v)).then_some(Risk::Drop),
            "ALTER" => self.drops_column(v).then_some(Risk::DropColumn),
            _ => None,
        };
        own.or_else(|| self.nested_writes().find_map(|i| self.unfiltered(i)))
    }

    fn may_write(&self) -> bool {
        let Some(v) = self.verb else {
            // `[dbo].[proc]`: SQL Server runs it without `EXEC`.
            return self.engine == Engine::Mssql
                && self
                    .toks
                    .first()
                    .is_some_and(|t| t.kind == Kind::QuotedIdent);
        };
        if self.nested_writes().next().is_some() {
            return true;
        }
        let mut rest = (v + 1..self.toks.len()).filter(|&i| self.toks[i].depth == 0);
        let mssql = self.engine == Engine::Mssql;
        match self.word(v) {
            "SELECT" => rest.any(|i| match self.word(i) {
                // `SELECT … INTO new_table`; SQLite has none.
                "INTO" => self.engine != Engine::Sqlite && self.is_keyword(i),
                // These need no `;` before them and are not reserved.
                "ENABLE" | "DISABLE" => mssql && self.word(i + 1) == "TRIGGER",
                _ => false,
            }),
            "PRAGMA" => {
                self.toks[v..].iter().any(|t| t.text == "=")
                    || (self.toks[v..].iter().any(|t| t.kind == Kind::Open)
                        && !rest.any(|i| READ_PRAGMAS.contains(&self.word(i))))
            }
            "COPY" => {
                rest.clone().any(|i| self.word(i) == "FROM")
                    || !rest.any(|i| self.word(i) == "STDOUT")
            }
            // `label:`, the target of a `GOTO`.
            _ if mssql && self.word(v + 1) == ":" => false,
            w if mssql => !READS_MSSQL.contains(&w),
            w => !READS.contains(&w),
        }
    }

    /// `i` is not a name after all (`t.where`, `AS where`).
    fn is_keyword(&self, i: usize) -> bool {
        !matches!(text(self.toks, i.checked_sub(1)), "." | "AS")
    }

    /// Writes in parentheses: PostgreSQL's `WITH x AS (DELETE …)` and
    /// `COPY (DELETE …)`, T-SQL's `FROM (DELETE … OUTPUT …)`.
    fn nested_writes(&self) -> impl Iterator<Item = usize> {
        (1..self.toks.len()).filter(|&i| {
            let next = self.word(i + 1);
            self.toks[i - 1].kind == Kind::Open
                && self.engine != Engine::Sqlite
                && match self.word(i) {
                    // These are ordinary names in PostgreSQL.
                    "INSERT" | "MERGE" => next == "INTO" || self.engine == Engine::Mssql,
                    "DELETE" => next == "FROM" || self.engine == Engine::Mssql,
                    "UPDATE" => self.clause(i, "SET"),
                    _ => false,
                }
        })
    }

    /// Whether the `UPDATE` or `DELETE` at `v` has the clause `word`: not one
    /// in a subquery, nor one of a query around it.
    fn clause(&self, v: usize, word: &str) -> bool {
        let depth = self.toks[v].depth;
        (v + 1..self.toks.len())
            .take_while(|&i| self.toks[i].depth >= depth)
            .any(|i| self.toks[i].depth == depth && self.word(i) == word && self.is_keyword(i))
    }

    /// The `UPDATE` or `DELETE` at `v`, when it has no `WHERE`.
    fn unfiltered(&self, v: usize) -> Option<Risk> {
        let risk = match self.word(v) {
            "DELETE" => Risk::DeleteAll,
            // T-SQL's `UPDATE STATISTICS t` changes no rows.
            "UPDATE" if self.engine == Engine::Mssql && self.word(v + 1) == "STATISTICS" => {
                return None;
            }
            "UPDATE" if self.clause(v, "SET") => Risk::UpdateAll,
            _ => return None,
        };
        (!self.clause(v, "WHERE") && !self.changes_temp_table(v)).then_some(risk)
    }

    /// T-SQL: the `UPDATE` or `DELETE` at `v` names a `#temp` table or
    /// `@table` variable, which nobody else has.
    fn changes_temp_table(&self, v: usize) -> bool {
        let depth = self.toks[v].depth;
        (v + 1..self.toks.len())
            .filter(|&i| self.toks[i].depth == depth)
            // `DELETE TOP (10) PERCENT FROM #t`.
            .find(|&i| {
                is_name(&self.toks[i]) && !matches!(self.word(i), "TOP" | "PERCENT" | "FROM")
            })
            .is_some_and(|i| self.toks[i].temp)
    }

    /// T-SQL: the `TRUNCATE TABLE` or `DROP TABLE` at `v` names only `#temp`
    /// tables.
    fn only_temp_tables(&self, v: usize) -> bool {
        let mut names = self.toks[v + 1..]
            .iter()
            .filter(|t| is_name(t) && !matches!(t.text.as_str(), "TABLE" | "IF" | "EXISTS"))
            .peekable();
        self.word(v + 1) == "TABLE" && names.peek().is_some() && names.all(|t| t.temp)
    }

    /// `ALTER TABLE … DROP [COLUMN] c`, but not a dropped constraint, default
    /// or other property, which holds no data.
    fn drops_column(&self, v: usize) -> bool {
        self.word(v + 1) == "TABLE"
            && (v + 2..self.toks.len()).any(|i| {
                let next = self.word(i + 1);
                match self.word(i) {
                    "COLUMN" => {
                        self.engine == Engine::Mssql && matches!(self.word(i - 1), "DROP" | ",")
                    }
                    "DROP" => {
                        self.engine != Engine::Mssql
                            && self.is_keyword(i)
                            && self.toks.get(i + 1).is_some_and(is_name)
                            && !matches!(
                                next,
                                "CONSTRAINT" | "NOT" | "DEFAULT" | "EXPRESSION" | "IDENTITY"
                            )
                    }
                    _ => false,
                }
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Engine::{Mssql, Postgres, Sqlite};

    const ENGINES: [Engine; 3] = [Postgres, Mssql, Sqlite];

    /// The findings as (risk, statement text).
    fn found(sql: &str, engine: Engine, all: bool) -> Vec<(Risk, &str)> {
        check(sql, engine, all)
            .into_iter()
            .map(|f| (f.risk, &sql[f.range]))
            .collect()
    }

    fn risks(sql: &str, engine: Engine) -> Vec<Risk> {
        found(sql, engine, false).into_iter().map(|f| f.0).collect()
    }

    fn asks(sql: &str, engine: Engine, risk: Risk) {
        assert_eq!(risks(sql, engine), [risk], "{engine:?}: {sql}");
    }

    fn quiet(sql: &str, engine: Engine) {
        assert_eq!(risks(sql, engine), [], "{engine:?}: {sql}");
    }

    #[test]
    fn unfiltered_changes_ask_on_every_engine() {
        for e in ENGINES {
            for sql in [
                "DELETE FROM orders",
                "delete from orders;",
                "DELETE FROM orders -- WHERE id = 1",
                "DELETE FROM orders /* WHERE id = 1 */;",
                "DELETE FROM \"where\"",
                "/* tidy up */ DELETE\n\nFROM orders",
            ] {
                asks(sql, e, Risk::DeleteAll);
            }
            for sql in [
                "UPDATE orders SET status = 'x'",
                "UPDATE orders SET note = 'WHERE id = 1'",
                "UPDATE orders SET total = (SELECT sum(x) FROM lines WHERE lines.id = orders.id)",
                "UPDATE orders SET a = CASE WHEN b = 1 THEN 2 ELSE 3 END",
            ] {
                asks(sql, e, Risk::UpdateAll);
            }
            asks("DROP TABLE orders", e, Risk::Drop);
            asks("DROP TABLE IF EXISTS sales.orders;", e, Risk::Drop);
            asks("DROP VIEW v", e, Risk::Drop);
            asks("TRUNCATE TABLE orders", e, Risk::Truncate);
            asks("ALTER TABLE orders DROP COLUMN note", e, Risk::DropColumn);
        }
    }

    #[test]
    fn filtered_changes_and_reads_do_not_ask() {
        for e in ENGINES {
            for sql in [
                "",
                "-- DELETE FROM orders",
                "SELECT * FROM orders",
                "SELECT 'DELETE FROM orders', \"drop\" FROM t -- TRUNCATE TABLE x",
                "WITH x AS (SELECT 1 AS a) SELECT a FROM x",
                "DELETE FROM orders WHERE id = 1",
                // The server doesn't end a statement at a blank line.
                "DELETE FROM orders\n\n-- just the one\n\nWHERE id = 1",
                "DELETE FROM orders WHERE id IN (SELECT id FROM old)",
                "UPDATE orders SET a = (SELECT 1) WHERE id = 1",
                "UPDATE orders SET a = CASE WHEN b = 1 THEN 2 ELSE 3 END WHERE id = 1",
                "INSERT INTO orders (id) VALUES (1)",
                "CREATE TABLE a (b INT REFERENCES c (d) ON DELETE CASCADE ON UPDATE SET NULL)",
                "ALTER TABLE orders DROP CONSTRAINT c",
            ] {
                quiet(sql, e);
            }
        }
    }

    #[test]
    fn a_where_elsewhere_in_the_script_does_not_count() {
        for e in ENGINES {
            let sql = "SELECT 1 FROM a WHERE b = 1; DELETE FROM a; SELECT 1 FROM a WHERE b = 1";
            assert_eq!(
                found(sql, e, false),
                [(Risk::DeleteAll, "DELETE FROM a")],
                "{e:?}"
            );
        }
        let sql = "UPDATE a SET b = 1; DELETE FROM a WHERE b = 1; DROP TABLE a";
        for e in ENGINES {
            assert_eq!(risks(sql, e), [Risk::UpdateAll, Risk::Drop], "{e:?}");
        }
    }

    #[test]
    fn postgres_forms() {
        for sql in [
            "DELETE FROM a USING (SELECT id FROM b WHERE id > 1) b",
            "WITH gone AS (DELETE FROM a RETURNING *) SELECT * FROM gone WHERE id = 1",
            "WITH x AS (SELECT 1 WHERE true) DELETE FROM a",
            "WITH x AS MATERIALIZED (DELETE FROM a) INSERT INTO b SELECT * FROM x",
            "EXPLAIN ANALYZE DELETE FROM a",
            "EXPLAIN (ANALYZE, BUFFERS) DELETE FROM a",
            "DELETE FROM a RETURNING a.where",
            "DELETE FROM a RETURNING $$ WHERE $$",
            "DELETE FROM a RETURNING E'\\' WHERE '",
            "/* /* nested */ */ DELETE FROM a",
        ] {
            asks(sql, Postgres, Risk::DeleteAll);
        }
        asks("TRUNCATE a, b CASCADE", Postgres, Risk::Truncate);
        asks("ALTER TABLE a DROP b", Postgres, Risk::DropColumn);
        for sql in [
            "EXPLAIN DELETE FROM a",
            "SELECT * FROM a FOR UPDATE",
            "SELECT update, delete FROM a WHERE (update IS NULL OR delete > 1)",
            "INSERT INTO a VALUES (1) ON CONFLICT (id) DO UPDATE SET b = 1",
            "MERGE INTO a USING b ON a.id = b.id WHEN MATCHED THEN DELETE",
            "WITH gone AS (DELETE FROM a WHERE id = 1 RETURNING *) SELECT * FROM gone",
            "CREATE TRIGGER t AFTER DELETE OR UPDATE ON a FOR EACH ROW EXECUTE FUNCTION f()",
            "CREATE FUNCTION f() RETURNS void LANGUAGE sql BEGIN ATOMIC DELETE FROM a; END",
            "ALTER TABLE a ALTER COLUMN b DROP NOT NULL, ALTER c DROP DEFAULT",
            "GRANT SELECT, UPDATE, DELETE, TRUNCATE ON a TO b",
        ] {
            quiet(sql, Postgres);
        }
    }

    #[test]
    fn sql_server_statements_need_no_separator() {
        for sql in [
            "SELECT 1 FROM a WHERE b = 1 DELETE FROM a SELECT 1 FROM a WHERE b = 1",
            "SET NOCOUNT ON\nDELETE FROM a",
            "SET NOCOUNT ON DELETE a",
            "IF EXISTS (SELECT 1 FROM a WHERE b = 1) DELETE FROM a",
            "BEGIN TRAN DELETE TOP (10) FROM a COMMIT",
            "BEGIN TRY DELETE FROM a END TRY BEGIN CATCH THROW END CATCH",
            "DECLARE @x int = 1 DELETE FROM a",
            "DELETE x FROM a x JOIN #t t ON t.id = x.id",
            "WITH c AS (SELECT TOP 5 * FROM a WHERE b = 1) DELETE FROM c",
            "INSERT INTO log SELECT id FROM (DELETE FROM a OUTPUT deleted.id) d WHERE id > 1",
            "INSERT INTO a SELECT 1 DELETE FROM a",
            "CREATE TABLE b (c int) DELETE FROM a",
            "GRANT SELECT ON a TO b DELETE FROM a",
            "DELETE FROM a\nGO 5\nSELECT 1 FROM a WHERE b = 1",
            "DELETE FROM [a where]",
            "CREATE PROC p AS DELETE FROM b;\nGO\nDELETE FROM a",
        ] {
            asks(sql, Mssql, Risk::DeleteAll);
        }
        for sql in [
            "UPDATE a SET b = 1 SET NOCOUNT OFF SELECT 1 FROM a WHERE b = 1",
            "UPDATE x SET b = 1 FROM a x JOIN c ON c.id = x.id",
            "WHILE 1 = 1 UPDATE TOP (5) a SET b = 1",
        ] {
            asks(sql, Mssql, Risk::UpdateAll);
        }
        asks("SELECT 1 DROP TABLE a", Mssql, Risk::Drop);
        asks("ALTER TABLE a ADD b int DROP TABLE c", Mssql, Risk::Drop);
        asks("SELECT 1 TRUNCATE TABLE a", Mssql, Risk::Truncate);
        asks(
            "ALTER TABLE a DROP CONSTRAINT c, COLUMN b",
            Mssql,
            Risk::DropColumn,
        );
        for sql in [
            "UPDATE a WITH (ROWLOCK) SET b = 1 WHERE c = 1 SELECT 1",
            "UPDATE STATISTICS a SET NOCOUNT ON",
            "MERGE a USING b ON a.id = b.id WHEN MATCHED THEN UPDATE SET x = 1 \
             WHEN NOT MATCHED BY SOURCE THEN DELETE;",
            "CREATE OR ALTER TRIGGER t ON a FOR UPDATE, DELETE AS IF UPDATE(b) DELETE FROM c; DELETE FROM d",
            "GRANT SELECT, UPDATE, DELETE ON a TO b",
            "GRANT DELETE ON a TO b WITH GRANT OPTION",
            "DECLARE c CURSOR FOR SELECT a FROM b FOR UPDATE OF a",
            "ALTER ROLE r DROP MEMBER m",
            "SELECT a FROM b ORDER BY a OFFSET 5 ROWS FETCH NEXT 5 ROWS ONLY",
        ] {
            quiet(sql, Mssql);
        }
    }

    #[test]
    fn sql_server_temp_tables_do_not_ask() {
        for sql in [
            "DROP TABLE #t",
            "DROP TABLE IF EXISTS #a, #b",
            "TRUNCATE TABLE #t",
            "DELETE FROM #t",
            "DELETE TOP (5) FROM #t",
            "DELETE @rows",
            "UPDATE #t SET a = 1",
        ] {
            quiet(sql, Mssql);
        }
        asks("DROP TABLE #t, orders", Mssql, Risk::Drop);
    }

    #[test]
    fn sqlite_triggers_are_only_defined() {
        let sql = "CREATE TEMP TRIGGER x AFTER DELETE ON a BEGIN \
                   UPDATE b SET c = CASE WHEN d THEN 1 ELSE 2 END; DELETE FROM e; END; \
                   DELETE FROM a";
        assert_eq!(
            found(sql, Sqlite, false),
            [(Risk::DeleteAll, "DELETE FROM a")]
        );
        // SQLite comments don't nest.
        asks("/* /* */ DELETE FROM a /* */", Sqlite, Risk::DeleteAll);
        quiet("EXPLAIN QUERY PLAN DELETE FROM a", Sqlite);
    }

    #[test]
    fn confirm_writes_asks_for_everything_that_may_write() {
        let write = |sql: &str, e: Engine| {
            assert_eq!(found(sql, e, true), [(Risk::Write, sql)], "{e:?}: {sql}");
        };
        let read = |sql: &str, e: Engine| assert_eq!(found(sql, e, true), [], "{e:?}: {sql}");
        for e in ENGINES {
            write("INSERT INTO a VALUES (1)", e);
            write("INSERT INTO a SELECT * FROM b", e);
            write("UPDATE a SET b = 1 WHERE c = 1", e);
            write("DELETE FROM a WHERE b = 1", e);
            write("CREATE TABLE a (b INT)", e);
            write("ALTER TABLE a ADD b INT", e);
            read("SELECT * FROM a WHERE b = 'INSERT INTO c'", e);
            read("(SELECT 1) UNION ALL (SELECT 2)", e);
            read("WITH x AS (SELECT 1 AS a) SELECT a FROM x", e);
            read("COMMIT", e);
            read("ROLLBACK", e);
            // The graver reason wins.
            assert_eq!(found("DELETE FROM a", e, true)[0].0, Risk::DeleteAll);
        }
        write("SELECT * INTO b FROM a", Postgres);
        write(
            "WITH x AS (INSERT INTO a VALUES (1) RETURNING *) SELECT * FROM x",
            Postgres,
        );
        write("DO $$ BEGIN DELETE FROM a; END $$", Postgres);
        write("CALL p()", Postgres);
        write("COPY a FROM '/tmp/x'", Postgres);
        write("EXPLAIN ANALYZE UPDATE a SET b = 1 WHERE c = 1", Postgres);
        read("COPY a TO STDOUT", Postgres);
        read("EXPLAIN UPDATE a SET b = 1", Postgres);
        read("EXPLAIN ANALYZE SELECT 1", Postgres);
        read("SHOW search_path", Postgres);
        read("SELECT * FROM a FOR UPDATE", Postgres);

        write("SELECT * INTO b FROM a", Mssql);
        write("EXEC p @x = 1", Mssql);
        write("sales.p 1", Mssql);
        write("[sales].[p]", Mssql);
        write("BULK INSERT a FROM 'x'", Mssql);
        write("GRANT SELECT ON a TO b", Mssql);
        read(
            "DECLARE @x int; SET @x = 1; IF @x = 1 PRINT 'x' ELSE SELECT @x",
            Mssql,
        );
        read("USE db\nGO 2\nSELECT 1", Mssql);
        read("FETCH NEXT FROM c INTO @x", Mssql);
        read("again: SELECT 1 GOTO again", Mssql);
        assert_eq!(
            found("SELECT 1 INSERT INTO a VALUES (1) SELECT 2", Mssql, true),
            [(Risk::Write, "INSERT INTO a VALUES (1)")]
        );

        write("REPLACE INTO a VALUES (1)", Sqlite);
        write("PRAGMA user_version = 3", Sqlite);
        write("PRAGMA journal_mode(wal)", Sqlite);
        write("VACUUM", Sqlite);
        read("PRAGMA table_info(a)", Sqlite);
        read("PRAGMA user_version", Sqlite);
    }

    #[test]
    fn unfinished_text_is_harmless() {
        for e in ENGINES {
            for sql in [
                "(",
                ")",
                ";;",
                "DELETE",
                "UPDATE",
                "DROP",
                "ALTER TABLE",
                "WITH",
                "EXPLAIN",
                "CREATE OR",
                "CREATE TRIGGER x BEGIN",
                "TRUNCATE",
                "é",
                "'",
                "DROP TABLE",
            ] {
                check(sql, e, true);
            }
        }
    }
}
