//! Schema-aware completion. Pure: the catalog is behind a trait, and anything
//! it has not loaded yet is simply missing from the suggestions (the caller
//! loads it and asks again).

use std::ops::Range;

use sqail_client::proto::{ColumnInfo, Engine, ForeignKeyInfo, TableInfo, TableKind};

use super::lex::{Kind, Token, is_keyword, keywords, tokenize, tokenize_checked};
use super::{quote_ident, statements};

/// What the completer may look up. `None` = not loaded (yet).
pub trait Catalog {
    fn schemas(&self) -> Option<Vec<String>>;
    fn tables(&self, schema: &str) -> Option<Vec<TableInfo>>;
    fn columns(&self, schema: &str, table: &str) -> Option<Vec<ColumnInfo>>;
    fn foreign_keys(&self, schema: &str, table: &str) -> Option<Vec<ForeignKeyInfo>>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum CandKind {
    Column,
    Join,
    Table,
    View,
    Schema,
    Keyword,
}

impl CandKind {
    pub fn tag(self) -> &'static str {
        match self {
            CandKind::Column => "col",
            CandKind::Join => "join",
            CandKind::Table => "table",
            CandKind::View => "view",
            CandKind::Schema => "schema",
            CandKind::Keyword => "kw",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub label: String,
    pub insert: String,
    pub kind: CandKind,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Completion {
    /// Byte range of `text` the chosen candidate replaces (the typed prefix).
    pub range: Range<usize>,
    pub items: Vec<Candidate>,
    /// Worth opening by itself while typing: the typed word is not already a
    /// whole name or keyword, and some candidate starts with it.
    pub auto_open: bool,
}

pub fn default_schema(engine: Engine) -> &'static str {
    match engine {
        Engine::Postgres => "public",
        Engine::Mssql => "dbo",
        Engine::Sqlite => "main",
        Engine::Unknown => "",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Source {
    /// A catalog table or view, or a CTE when unqualified and one has the name.
    Table {
        schema: Option<String>,
        table: String,
    },
    /// `(SELECT …) alias`: byte range of the subquery.
    Derived(Range<usize>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TableRef {
    source: Source,
    alias: Option<String>,
    /// The parenthesised group the reference sits in (the whole statement at
    /// top level); it is visible inside it. `depth` is how deeply nested.
    scope: Range<usize>,
    depth: usize,
}

impl TableRef {
    fn table(&self) -> Option<&str> {
        match &self.source {
            Source::Table { table, .. } => Some(table),
            Source::Derived(_) => None,
        }
    }

    /// How the query refers to it: the alias, else the table name.
    fn handle(&self) -> &str {
        self.alias.as_deref().or(self.table()).unwrap_or_default()
    }

    fn visible_at(&self, pos: usize) -> bool {
        self.scope.start <= pos && pos <= self.scope.end
    }
}

/// `WITH name [(columns)] AS (body)`.
struct Cte {
    name: String,
    columns: Vec<String>,
    body: Range<usize>,
}

fn unquote(s: &str) -> String {
    let t = s.trim();
    let inner = match (t.chars().next(), t.chars().last()) {
        (Some('"'), Some('"')) | (Some('['), Some(']')) | (Some('`'), Some('`'))
            if t.len() >= 2 =>
        {
            &t[1..t.len() - 1]
        }
        _ => t,
    };
    inner.replace("\"\"", "\"").replace("]]", "]")
}

fn is_ident(t: &Token) -> bool {
    matches!(t.kind, Kind::Word | Kind::QuotedIdent)
}

/// A column that exists only in the query (CTE or subquery output).
fn named_column(name: String) -> ColumnInfo {
    ColumnInfo {
        name,
        ordinal: 0,
        data_type: String::new(),
        nullable: true,
        default: None,
        primary_key: false,
        ..Default::default()
    }
}

/// One statement's table references and CTEs, with enough structure to
/// resolve an alias to its columns.
struct Query<'a> {
    sql: &'a str,
    /// Tokens without whitespace and comments.
    sig: Vec<&'a Token>,
    /// For each `(` / `)` in `sig`, the index of its partner.
    partner: Vec<Option<usize>>,
    refs: Vec<TableRef>,
    ctes: Vec<Cte>,
}

impl<'a> Query<'a> {
    fn new(sql: &'a str, toks: &'a [Token]) -> Self {
        let sig: Vec<&Token> = toks
            .iter()
            .filter(|t| !matches!(t.kind, Kind::Space | Kind::Comment))
            .collect();
        let mut partner = vec![None; sig.len()];
        let mut open = Vec::new();
        for (i, t) in sig.iter().enumerate() {
            match t.kind {
                Kind::Open => open.push(i),
                Kind::Close => {
                    if let Some(o) = open.pop() {
                        partner[o] = Some(i);
                        partner[i] = Some(o);
                    }
                }
                _ => {}
            }
        }
        let mut q = Self {
            sql,
            sig,
            partner,
            refs: Vec::new(),
            ctes: Vec::new(),
        };
        q.ctes = q.find_ctes();
        q.refs = q.find_refs();
        q
    }

    fn text(&self, i: usize) -> &'a str {
        self.sig.get(i).map_or("", |t| &self.sql[t.range.clone()])
    }

    fn is_word(&self, i: usize, w: &str) -> bool {
        self.sig.get(i).is_some_and(|t| t.kind == Kind::Word)
            && self.text(i).eq_ignore_ascii_case(w)
    }

    fn kind(&self, i: usize) -> Option<Kind> {
        self.sig.get(i).map(|t| t.kind)
    }

    /// An identifier usable as a name (not a keyword) at `i`.
    fn name_at(&self, i: usize) -> Option<String> {
        let t = self.sig.get(i)?;
        (is_ident(t) && (t.kind == Kind::QuotedIdent || !is_keyword(self.text(i))))
            .then(|| unquote(self.text(i)))
    }

    /// Bytes inside the parentheses opened at `open`.
    fn inside(&self, open: usize) -> Range<usize> {
        let start = self.sig[open].range.end;
        let end = self.partner[open].map_or(self.sql.len(), |c| self.sig[c].range.start);
        start..end
    }

    /// `WITH [RECURSIVE] a [(x, y)] AS [NOT] [MATERIALIZED] (…), b AS (…)`.
    fn find_ctes(&self) -> Vec<Cte> {
        let mut out = Vec::new();
        for i in 0..self.sig.len() {
            // `WITH (NOLOCK)` is a table hint, not a CTE.
            if !self.is_word(i, "WITH") || self.kind(i + 1) == Some(Kind::Open) {
                continue;
            }
            let mut j = i + 1;
            if self.is_word(j, "RECURSIVE") {
                j += 1;
            }
            while let Some(name) = self.name_at(j) {
                j += 1;
                let mut columns = Vec::new();
                if self.kind(j) == Some(Kind::Open) {
                    let Some(close) = self.partner[j] else { break };
                    columns = (j + 1..close).filter_map(|k| self.name_at(k)).collect();
                    j = close + 1;
                }
                if !self.is_word(j, "AS") {
                    break;
                }
                j += 1;
                if self.is_word(j, "NOT") {
                    j += 1;
                }
                if self.is_word(j, "MATERIALIZED") {
                    j += 1;
                }
                if self.kind(j) != Some(Kind::Open) {
                    break;
                }
                out.push(Cte {
                    name,
                    columns,
                    body: self.inside(j),
                });
                let Some(close) = self.partner[j] else { break };
                j = close + 1;
                if self.text(j) != "," {
                    break;
                }
                j += 1;
            }
        }
        out
    }

    /// `[AS] alias` at `j`: the alias and the index after it.
    fn alias_at(&self, mut j: usize) -> (Option<String>, usize) {
        if self.is_word(j, "AS") {
            j += 1;
        }
        match self.name_at(j) {
            Some(a) => (Some(a), j + 1),
            None => (None, j),
        }
    }

    /// Table references: `FROM a`, `JOIN s.b AS x`, `FROM (SELECT …) d`, …
    fn find_refs(&self) -> Vec<TableRef> {
        let n = self.sig.len();
        let mut out = Vec::new();
        let mut open: Vec<usize> = Vec::new();
        // Per nesting level: inside a FROM list (a `,` starts a new table).
        let mut in_from = vec![false];
        let mut i = 0;
        while i < n {
            match self.sig[i].kind {
                Kind::Open => {
                    open.push(i);
                    in_from.push(false);
                    i += 1;
                    continue;
                }
                Kind::Close => {
                    open.pop();
                    if in_from.len() > 1 {
                        in_from.pop();
                    }
                    i += 1;
                    continue;
                }
                _ => {}
            }
            let word = self.text(i).to_ascii_uppercase();
            let is_word = self.sig[i].kind == Kind::Word;
            let comma = self.sig[i].kind == Kind::Punct && word == ",";
            let from_list = in_from.last_mut().expect("never empty");
            if is_word
                && matches!(
                    word.as_str(),
                    "WHERE"
                        | "GROUP"
                        | "ORDER"
                        | "HAVING"
                        | "ON"
                        | "SET"
                        | "VALUES"
                        | "LIMIT"
                        | "UNION"
                        | "SELECT"
                )
            {
                *from_list = false;
            }
            let starts_ref = (is_word
                && matches!(
                    word.as_str(),
                    "FROM" | "JOIN" | "APPLY" | "UPDATE" | "INTO" | "TABLE"
                ))
                || (comma && *from_list);
            if !starts_ref {
                i += 1;
                continue;
            }
            *from_list = comma || matches!(word.as_str(), "FROM" | "JOIN" | "APPLY");
            let (scope, depth) = match open.last() {
                Some(&o) => (self.inside(o), open.len()),
                None => (0..self.sql.len(), 0),
            };
            let mut j = i + 1;
            if self.is_word(j, "LATERAL") {
                j += 1;
            }
            if self.kind(j) == Some(Kind::Open) {
                // Derived table; carry on inside it for its own references.
                if let Some(close) = self.partner[j]
                    && let (Some(alias), _) = self.alias_at(close + 1)
                {
                    out.push(TableRef {
                        source: Source::Derived(self.inside(j)),
                        alias: Some(alias),
                        scope,
                        depth,
                    });
                }
                i = j;
                continue;
            }
            // [schema .] table [AS] [alias]
            let Some(mut table) = self.name_at(j) else {
                i = j;
                continue;
            };
            let mut schema = None;
            if self.text(j + 1) == "." {
                match self.name_at(j + 2) {
                    Some(t) => {
                        schema = Some(table);
                        table = t;
                        j += 2;
                    }
                    None => {
                        // `FROM sales.` while typing: not a reference yet.
                        i = j + 2;
                        continue;
                    }
                }
            }
            let (alias, next) = self.alias_at(j + 1);
            out.push(TableRef {
                source: Source::Table { schema, table },
                alias,
                scope,
                depth,
            });
            i = next;
        }
        out
    }

    fn cte(&self, r: &TableRef) -> Option<&Cte> {
        match &r.source {
            Source::Table {
                schema: None,
                table,
            } => self
                .ctes
                .iter()
                .find(|c| c.name.eq_ignore_ascii_case(table)),
            _ => None,
        }
    }

    /// Visible references at `pos`, innermost scope first.
    fn visible(&self, pos: usize) -> Vec<&TableRef> {
        let mut v: Vec<&TableRef> = self.refs.iter().filter(|r| r.visible_at(pos)).collect();
        v.sort_by_key(|r| std::cmp::Reverse(r.depth));
        v
    }

    /// Columns of a reference: from the catalog, or what a CTE or subquery
    /// selects.
    fn columns(&self, r: &TableRef, cx: &Cx<'_>, level: u8) -> Vec<ColumnInfo> {
        if level > 4 {
            return Vec::new();
        }
        if let Some(c) = self.cte(r) {
            return if c.columns.is_empty() {
                self.select_columns(c.body.clone(), cx, level + 1)
            } else {
                c.columns.iter().cloned().map(named_column).collect()
            };
        }
        match &r.source {
            Source::Derived(body) => self.select_columns(body.clone(), cx, level + 1),
            Source::Table { schema, table } => cx
                .cat
                .columns(&cx.schema_of(schema.as_deref(), table), table)
                .unwrap_or_default(),
        }
    }

    /// Output columns of the `SELECT` in `body`, as far as they can be named.
    fn select_columns(&self, body: Range<usize>, cx: &Cx<'_>, level: u8) -> Vec<ColumnInfo> {
        let idx: Vec<usize> = (0..self.sig.len())
            .filter(|&i| {
                let r = &self.sig[i].range;
                body.start <= r.start && r.end <= body.end
            })
            .collect();
        // Top level of the body only.
        let mut depth = 0i32;
        let mut top = Vec::new();
        for &i in &idx {
            match self.sig[i].kind {
                Kind::Open => {
                    if depth == 0 {
                        top.push(i);
                    }
                    depth += 1;
                    continue;
                }
                Kind::Close => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                top.push(i);
            }
        }
        let Some(sel) = top.iter().position(|&i| self.is_word(i, "SELECT")) else {
            return Vec::new();
        };
        let mut k = sel + 1;
        while top
            .get(k)
            .is_some_and(|&i| self.is_word(i, "DISTINCT") || self.is_word(i, "ALL"))
        {
            k += 1;
        }
        if top.get(k).is_some_and(|&i| self.is_word(i, "TOP")) {
            // `TOP n` or `TOP (n)` (only the parentheses are top level).
            k += if top
                .get(k + 1)
                .is_some_and(|&i| self.sig[i].kind == Kind::Open)
            {
                3
            } else {
                2
            };
        }
        let end = top[k.min(top.len())..]
            .iter()
            .position(|&i| {
                ["FROM", "INTO", "WHERE", "UNION"]
                    .iter()
                    .any(|w| self.is_word(i, w))
            })
            .map_or(top.len(), |p| k + p);
        let items = top.get(k..end).unwrap_or_default();

        let here: Vec<&TableRef> = self.refs.iter().filter(|r| r.scope == body).collect();
        let mut out = Vec::new();
        for item in items.split(|&i| self.text(i) == ",") {
            let Some(&last) = item.last() else { continue };
            if self.text(last) == "*" {
                let qual = (item.len() == 3).then(|| unquote(self.text(item[0])));
                for r in &here {
                    if qual
                        .as_deref()
                        .is_none_or(|q| r.handle().eq_ignore_ascii_case(q))
                    {
                        out.extend(self.columns(r, cx, level));
                    }
                }
            } else if item.len() >= 3 && self.text(item[1]) == "=" {
                // T-SQL `name = expr`.
                out.extend(self.name_at(item[0]).map(named_column));
            } else if let Some(name) = self.name_at(last) {
                // `x`, `t.x`, `expr AS x`, `expr x`.
                out.push(named_column(name));
            }
        }
        out
    }
}

/// What resolving references needs besides the query text.
struct Cx<'a> {
    cat: &'a dyn Catalog,
    default: &'a str,
}

impl Cx<'_> {
    /// The schema of a table: as written, else the default schema, else the
    /// first loaded schema that has it.
    fn schema_of(&self, schema: Option<&str>, table: &str) -> String {
        if let Some(s) = schema {
            return s.to_string();
        }
        let has = |s: &str| {
            self.cat
                .tables(s)
                .is_some_and(|ts| ts.iter().any(|t| t.name.eq_ignore_ascii_case(table)))
        };
        // Not loaded yet: assume the default; it is asked for again on load.
        if self.cat.tables(self.default).is_none() || has(self.default) {
            return self.default.to_string();
        }
        self.cat
            .schemas()
            .unwrap_or_default()
            .into_iter()
            .find(|s| !s.eq_ignore_ascii_case(self.default) && has(s))
            .unwrap_or_else(|| self.default.to_string())
    }
}

/// Candidates for the cursor at byte `cursor` in `text`.
pub fn complete(
    text: &str,
    cursor: usize,
    engine: Engine,
    cat: &dyn Catalog,
) -> Option<Completion> {
    let cursor = cursor.min(text.len());
    // A name typed after an opening quote (`[Or`, `"Or`) is analysed as a
    // plain word: the quote and a closer right after the cursor are blanked
    // (same length, so offsets hold) and become part of the replaced range.
    let quote = open_quote(text, cursor, engine);
    let blanked;
    let text = match quote {
        Some((open, close)) => {
            let mut s = text.to_string();
            s.replace_range(open..open + 1, " ");
            if let Some(c) = close {
                s.replace_range(c..c + 1, " ");
            }
            blanked = s;
            blanked.as_str()
        }
        None => text,
    };
    // Where the name starts: the blanked quote may end the statement range.
    let anchor = quote.map_or(cursor, |(open, _)| open);
    let stmt = statements::split(text, Some(engine))
        .into_iter()
        .find(|r| r.start <= anchor && anchor <= r.end + 1)
        .unwrap_or(cursor..cursor);
    // The opening quote must be inside `sql` even when no statement holds it.
    let start = stmt.start.min(anchor);
    let end = stmt.end.max(cursor);
    let sql = &text[start..end];
    let rel = cursor - start;
    // No completion inside strings or comments. Checked on the whole text: a
    // trailing comment may belong to no statement.
    if in_literal(text, cursor, engine) {
        return None;
    }
    let toks = tokenize(sql, Some(engine));

    // The word being typed.
    let bytes = sql.as_bytes();
    let mut p = rel;
    while p > 0
        && (bytes[p - 1].is_ascii_alphanumeric() || bytes[p - 1] == b'_' || bytes[p - 1] >= 0x80)
    {
        p -= 1;
    }
    let prefix = &sql[p..rel];
    // The name with its opening quote, if any.
    let name_start = if quote.is_some() { p - 1 } else { p };
    // Qualifier: `x.` right before the name (`[dbo].[Or`, `"s"."or`).
    let qualifier = (name_start > 0 && bytes[name_start - 1] == b'.').then(|| {
        let q_end = name_start - 1;
        let tok = toks
            .iter()
            .rev()
            .find(|t| t.range.end == q_end && is_ident(t));
        tok.map(|t| unquote(&sql[t.range.clone()]))
    });
    let qualifier = qualifier.flatten();

    let query = Query::new(sql, &toks);
    let refs = query.visible(rel);
    let default = default_schema(engine);
    let cx = Cx { cat, default };
    let mut items = Vec::new();

    if let Some(q) = &qualifier {
        // Aliases win over schema names, which win over bare table names;
        // the innermost scope wins over outer ones.
        let by_alias = refs.iter().find(|r| {
            r.alias
                .as_deref()
                .is_some_and(|a| a.eq_ignore_ascii_case(q))
        });
        let is_schema = cat
            .schemas()
            .unwrap_or_default()
            .iter()
            .any(|s| s.eq_ignore_ascii_case(q));
        let by_table = refs
            .iter()
            .find(|r| r.table().is_some_and(|t| t.eq_ignore_ascii_case(q)));
        let hit = by_alias.or(if is_schema { None } else { by_table });
        if let Some(r) = hit {
            let source = r.table().unwrap_or(r.handle());
            for c in query.columns(r, &cx, 0) {
                items.push(column_cand(engine, &c, source));
            }
        } else if is_schema {
            for t in cat.tables(q).unwrap_or_default() {
                items.push(table_cand(engine, &t, None));
            }
        }
    } else {
        // Which clause are we in? The last keyword before the prefix decides.
        let before: Vec<&Token> = toks
            .iter()
            .filter(|t| t.range.end <= p && !matches!(t.kind, Kind::Space | Kind::Comment))
            .collect();
        let last = before
            .last()
            .map(|t| sql[t.range.clone()].to_ascii_uppercase());
        let table_position = is_table_position(sql, &before, engine);

        if table_position {
            let schemas = cat.schemas().unwrap_or_else(|| vec![default.to_string()]);
            for s in &schemas {
                let qualify = !s.eq_ignore_ascii_case(default);
                for t in cat.tables(s).unwrap_or_default() {
                    items.push(table_cand(engine, &t, qualify.then_some(s.as_str())));
                }
                if qualify && engine != Engine::Sqlite {
                    items.push(Candidate {
                        label: s.clone(),
                        insert: quote_ident(engine, s),
                        kind: CandKind::Schema,
                        detail: "schema".into(),
                    });
                }
            }
            for c in &query.ctes {
                items.push(Candidate {
                    label: c.name.clone(),
                    insert: quote_ident(engine, &c.name),
                    kind: CandKind::Table,
                    detail: "CTE".into(),
                });
            }
            if last.as_deref() == Some("JOIN") {
                items.extend(join_hints(engine, &query, &refs, &cx));
            }
        } else {
            let columns: Vec<(&TableRef, Vec<ColumnInfo>)> = refs
                .iter()
                .map(|r| (*r, query.columns(r, &cx, 0)))
                .collect();
            // A name in more than one table is offered qualified: `o.id`.
            let mut seen = std::collections::HashMap::<String, usize>::new();
            for (_, cols) in &columns {
                for c in cols {
                    *seen.entry(c.name.to_lowercase()).or_default() += 1;
                }
            }
            for (r, cols) in &columns {
                let source = r.table().unwrap_or(r.handle());
                for c in cols {
                    let mut cand = column_cand(engine, c, source);
                    if seen[&c.name.to_lowercase()] > 1 {
                        cand.label = format!("{}.{}", r.handle(), c.name);
                        cand.insert =
                            format!("{}.{}", quote_ident(engine, r.handle()), cand.insert);
                    }
                    items.push(cand);
                }
                if let Some(a) = &r.alias {
                    items.push(Candidate {
                        label: a.clone(),
                        insert: quote_ident(engine, a),
                        kind: CandKind::Table,
                        detail: format!("alias of {source}"),
                    });
                }
            }
            if refs.is_empty() {
                for t in cat.tables(default).unwrap_or_default() {
                    items.push(table_cand(engine, &t, None));
                }
            }
        }
        // After FROM/JOIN only names make sense, unless nothing matches.
        let names_match = items
            .iter()
            .any(|c| c.label.to_lowercase().contains(&prefix.to_lowercase()));
        // A quoted name is never a keyword.
        if !prefix.is_empty() && quote.is_none() && !(table_position && names_match) {
            for k in keywords() {
                items.push(Candidate {
                    label: k.to_string(),
                    insert: k.to_string(),
                    kind: CandKind::Keyword,
                    detail: String::new(),
                });
            }
        }
    }

    let lower = prefix.to_lowercase();
    let mut exact = false;
    let mut scored: Vec<(u8, Candidate)> = items
        .into_iter()
        .filter_map(|c| {
            let l = c.label.to_lowercase();
            // Qualified columns (`o.id`) match on the column part.
            let name = match c.kind {
                CandKind::Column => l.rsplit('.').next().unwrap_or(&l),
                _ => &l,
            };
            if !lower.is_empty() && name == lower {
                exact = true;
            }
            let rank = if lower.is_empty() || name.starts_with(&lower) {
                0
            } else if name.contains(&lower) {
                1
            } else {
                return None;
            };
            // Do not offer exactly what is already typed.
            (l != lower).then_some((rank, c))
        })
        .collect();
    let starts = scored.iter().any(|(rank, _)| *rank == 0);
    scored.sort_by(|a, b| (a.0, a.1.kind, &a.1.label).cmp(&(b.0, b.1.kind, &b.1.label)));
    scored.dedup_by(|a, b| a.1.label == b.1.label && a.1.kind == b.1.kind);
    let items: Vec<Candidate> = scored.into_iter().map(|(_, c)| c).take(60).collect();
    let end = quote.and_then(|(_, close)| close).map_or(cursor, |c| c + 1);
    (!items.is_empty()).then(|| Completion {
        range: start + name_start..end,
        items,
        auto_open: starts && !exact,
    })
}

/// Is byte `cursor` inside a string, comment or quoted name? Also at the very
/// end of one that is still open: a line comment (it runs to the newline) or
/// a string or block comment that is never closed.
fn in_literal(text: &str, cursor: usize, engine: Engine) -> bool {
    tokenize(text, Some(engine)).iter().any(|t| {
        let r = &t.range;
        if !matches!(t.kind, Kind::String | Kind::Comment | Kind::QuotedIdent)
            || r.start >= cursor
            || r.end < cursor
        {
            return false;
        }
        if cursor < r.end {
            return true;
        }
        let body = &text[r.clone()];
        body.starts_with("--") || tokenize_checked(body, Some(engine)).1
    })
}

/// The opening `[`, `"` or `` ` `` right before the name being typed at
/// `cursor`, and the matching closer when it directly follows the cursor
/// (`[Or|]`). `None` when the quote closes a name (`"a"|`) or sits in a
/// string or comment.
fn open_quote(text: &str, cursor: usize, engine: Engine) -> Option<(usize, Option<usize>)> {
    let b = text.as_bytes();
    let mut p = cursor;
    while p > 0 && (b[p - 1].is_ascii_alphanumeric() || b[p - 1] == b'_' || b[p - 1] >= 0x80) {
        p -= 1;
    }
    let open = p.checked_sub(1)?;
    let closer = match b[open] {
        b'[' if engine != Engine::Postgres => b']',
        q @ (b'"' | b'`') => q,
        _ => return None,
    };
    let tok = tokenize(text, Some(engine))
        .into_iter()
        .find(|t| t.range.start == open)?;
    if tok.kind != Kind::QuotedIdent {
        return None;
    }
    // The token closes right after the cursor: `[Or]`, `"Or"`, `[]`.
    let close = (tok.range.end == cursor + 1 && b.get(cursor) == Some(&closer)).then_some(cursor);
    Some((open, close))
}

/// Clause keywords: the nearest one before the cursor says what is expected
/// there. `AS`, table hints (`WITH (NOLOCK)`) and the like are not clauses.
const CLAUSES: &[&str] = &[
    "SELECT",
    "FROM",
    "JOIN",
    "APPLY",
    "USING",
    "WHERE",
    "ON",
    "SET",
    "GROUP",
    "ORDER",
    "HAVING",
    "VALUES",
    "INTO",
    "UPDATE",
    "INSERT",
    "DELETE",
    "MERGE",
    "RETURNING",
    "OUTPUT",
    "WINDOW",
    "LIMIT",
    "OFFSET",
    "UNION",
    "EXCEPT",
    "INTERSECT",
];

/// The nearest clause keyword at the same parenthesis depth as the end of
/// `before`, skipping parenthesised content. Stops at an unclosed `(`: the
/// cursor is inside it, and nothing outside says what belongs there.
fn clause_before(sql: &str, before: &[&Token]) -> Option<(usize, String)> {
    let mut depth = 0usize;
    for (i, t) in before.iter().enumerate().rev() {
        match t.kind {
            Kind::Close => depth += 1,
            Kind::Open if depth == 0 => return None,
            Kind::Open => depth -= 1,
            Kind::Word if depth == 0 => {
                let w = sql[t.range.clone()].to_ascii_uppercase();
                if CLAUSES.contains(&w.as_str()) {
                    return Some((i, w));
                }
            }
            _ => {}
        }
    }
    None
}

/// Whether only a table (or schema, or CTE) name belongs right after
/// `before`, the tokens before the word being typed.
fn is_table_position(sql: &str, before: &[&Token], engine: Engine) -> bool {
    let Some(last) = before.last() else {
        return false;
    };
    let last = sql[last.range.clone()].to_ascii_uppercase();
    match last.as_str() {
        "FROM" | "JOIN" | "APPLY" | "UPDATE" | "INTO" | "TABLE" => true,
        // `MERGE … USING src` and Postgres `DELETE FROM t USING other` take
        // a table; `JOIN t USING (col)` takes columns.
        "USING" => !matches!(
            clause_before(sql, &before[..before.len() - 1]),
            Some((_, c)) if c == "JOIN"
        ),
        // T-SQL may leave out INTO/FROM: `INSERT t`, `DELETE t`, `MERGE t`.
        "INSERT" | "DELETE" | "MERGE" => engine == Engine::Mssql,
        // A list of tables: `FROM a AS x, |`, `FROM t WITH (NOLOCK), |`.
        "," => match clause_before(sql, before) {
            Some((_, c)) if matches!(c.as_str(), "FROM" | "JOIN" | "APPLY") => true,
            Some((i, c)) if c == "USING" => !matches!(
                clause_before(sql, &before[..i]),
                Some((_, c)) if c == "JOIN"
            ),
            _ => false,
        },
        _ => false,
    }
}

fn column_cand(engine: Engine, c: &ColumnInfo, table: &str) -> Candidate {
    let ty = format!("{}{}", c.data_type, if c.primary_key { " PK" } else { "" });
    Candidate {
        label: c.name.clone(),
        insert: quote_ident(engine, &c.name),
        kind: CandKind::Column,
        detail: if ty.is_empty() {
            table.to_string()
        } else {
            format!("{ty} · {table}")
        },
    }
}

fn table_cand(engine: Engine, t: &TableInfo, schema: Option<&str>) -> Candidate {
    let insert = match schema {
        Some(s) => format!(
            "{}.{}",
            quote_ident(engine, s),
            quote_ident(engine, &t.name)
        ),
        None => quote_ident(engine, &t.name),
    };
    Candidate {
        label: match schema {
            Some(s) => format!("{s}.{}", t.name),
            None => t.name.clone(),
        },
        insert,
        kind: if t.kind == TableKind::Table {
            CandKind::Table
        } else {
            CandKind::View
        },
        detail: t.schema.clone().unwrap_or_default(),
    }
}

/// `JOIN` suggestions from foreign keys of the tables already in the query.
fn join_hints(
    engine: Engine,
    query: &Query<'_>,
    refs: &[&TableRef],
    cx: &Cx<'_>,
) -> Vec<Candidate> {
    let default = cx.default;
    let mut out = Vec::new();
    for r in refs {
        let Source::Table { schema, table } = &r.source else {
            continue;
        };
        if query.cte(r).is_some() {
            continue;
        }
        let schema = cx.schema_of(schema.as_deref(), table);
        for fk in cx.cat.foreign_keys(&schema, table).unwrap_or_default() {
            let target = &fk.ref_table;
            let alias = short_alias(target, refs);
            let conds: Vec<String> = fk
                .columns
                .iter()
                .zip(&fk.ref_columns)
                .map(|(c, rc)| {
                    format!(
                        "{alias}.{} = {}.{}",
                        quote_ident(engine, rc),
                        r.handle(),
                        quote_ident(engine, c)
                    )
                })
                .collect();
            if conds.is_empty() {
                continue;
            }
            let qualified_target = match fk.ref_schema.as_deref() {
                Some(s) if !s.eq_ignore_ascii_case(default) => {
                    format!("{}.{}", quote_ident(engine, s), quote_ident(engine, target))
                }
                _ => quote_ident(engine, target),
            };
            let text = format!("{qualified_target} {alias} ON {}", conds.join(" AND "));
            out.push(Candidate {
                label: text.clone(),
                insert: text,
                kind: CandKind::Join,
                detail: format!("via {}", fk.name),
            });
        }
    }
    out
}

/// First letter(s) of the table, not clashing with existing handles.
fn short_alias(table: &str, refs: &[&TableRef]) -> String {
    let base: String = table
        .chars()
        .filter(|c| c.is_ascii_alphabetic())
        .take(1)
        .collect::<String>()
        .to_lowercase();
    let base = if base.is_empty() {
        "t".to_string()
    } else {
        base
    };
    let taken = |a: &str| refs.iter().any(|r| r.handle().eq_ignore_ascii_case(a));
    if !taken(&base) {
        return base;
    }
    (2..)
        .map(|n| format!("{base}{n}"))
        .find(|a| !taken(a))
        .expect("infinite")
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqail_client::proto::{ColumnInfo, ForeignKeyInfo, TableInfo, TableKind};

    struct Fake;

    fn col(name: &str, pk: bool) -> ColumnInfo {
        ColumnInfo {
            name: name.into(),
            ordinal: 0,
            data_type: "int".into(),
            nullable: !pk,
            default: None,
            primary_key: pk,
            ..Default::default()
        }
    }

    impl Catalog for Fake {
        fn schemas(&self) -> Option<Vec<String>> {
            Some(vec!["public".into(), "sales".into()])
        }
        fn tables(&self, schema: &str) -> Option<Vec<TableInfo>> {
            let t = |n: &str| TableInfo {
                schema: Some(schema.into()),
                name: n.into(),
                kind: TableKind::Table,
                foreign: false,
                partitioned: false,
                partition_of: None,
            };
            Some(match schema {
                "sales" => vec![t("orders"), t("customers")],
                _ => vec![t("notes")],
            })
        }
        fn columns(&self, schema: &str, table: &str) -> Option<Vec<ColumnInfo>> {
            // Strict about the schema, like the real catalog.
            Some(match (schema, table) {
                ("sales", "orders") => vec![
                    col("id", true),
                    col("customer_id", false),
                    col("status", false),
                ],
                ("sales", "customers") => vec![col("id", true), col("name", false)],
                ("public", "notes") => vec![col("body", false)],
                _ => return None,
            })
        }
        fn foreign_keys(&self, _schema: &str, table: &str) -> Option<Vec<ForeignKeyInfo>> {
            Some(match table {
                "orders" => vec![ForeignKeyInfo {
                    name: "fk_cust".into(),
                    columns: vec!["customer_id".into()],
                    ref_schema: Some("sales".into()),
                    ref_table: "customers".into(),
                    ref_columns: vec!["id".into()],
                    ..Default::default()
                }],
                _ => vec![],
            })
        }
    }

    fn labels(text: &str) -> Vec<String> {
        labels_for(Engine::Postgres, text)
    }

    fn labels_for(engine: Engine, text: &str) -> Vec<String> {
        let cursor = text.find('|').expect("cursor marker");
        let t = text.replace('|', "");
        complete(&t, cursor, engine, &Fake)
            .map(|c| c.items.into_iter().map(|i| i.label).collect())
            .unwrap_or_default()
    }

    /// Tables and schemas, no columns: what a table position must offer.
    #[track_caller]
    fn assert_tables(engine: Engine, text: &str) {
        let l = labels_for(engine, text);
        // `public` is the default schema on Postgres only, so `notes` may be
        // qualified.
        for want in ["notes", "sales.orders", "sales"] {
            assert!(
                l.iter()
                    .any(|x| x == want || x.ends_with(&format!(".{want}"))),
                "{engine:?} {text}: {l:?}"
            );
        }
        for col in ["id", "status", "customer_id", "name", "body"] {
            assert!(!l.contains(&col.to_string()), "{engine:?} {text}: {l:?}");
        }
    }

    /// Columns, not a table list.
    #[track_caller]
    fn assert_columns(engine: Engine, text: &str) {
        let l = labels_for(engine, text);
        assert!(
            l.contains(&"status".to_string()),
            "{engine:?} {text}: {l:?}"
        );
        assert!(
            !l.contains(&"sales".to_string()),
            "{engine:?} {text}: {l:?}"
        );
    }

    #[test]
    fn after_from_offers_tables_not_columns() {
        for e in [Engine::Postgres, Engine::Mssql, Engine::Sqlite] {
            let l = labels_for(e, "SELECT * FROM |");
            assert!(l.iter().any(|x| x.ends_with("notes")), "{e:?}: {l:?}");
        }
        assert_tables(Engine::Mssql, "SELECT *\nFROM |");
        assert_tables(Engine::Mssql, "SELECT * FROM | WHERE status = 1");
        assert_tables(Engine::Postgres, "SELECT 1;\nSELECT * FROM |");
        let l = labels_for(Engine::Mssql, "SELECT * FROM n|");
        assert_eq!(l.first().map(String::as_str), Some("public.notes"), "{l:?}");
    }

    #[test]
    fn comma_after_aliased_table() {
        for e in [Engine::Postgres, Engine::Mssql] {
            assert_tables(e, "SELECT * FROM sales.orders AS o, |");
            assert_tables(e, "SELECT * FROM sales.orders o, |");
        }
    }

    #[test]
    fn comma_after_table_hint() {
        assert_tables(Engine::Mssql, "SELECT * FROM sales.orders WITH (NOLOCK), |");
        assert_tables(
            Engine::Mssql,
            "SELECT * FROM sales.orders o WITH (NOLOCK), |",
        );
    }

    #[test]
    fn cross_and_outer_apply() {
        assert_tables(Engine::Mssql, "SELECT * FROM sales.orders o CROSS APPLY |");
        assert_tables(Engine::Mssql, "SELECT * FROM sales.orders o OUTER APPLY |");
    }

    #[test]
    fn merge_using() {
        assert_tables(Engine::Mssql, "MERGE INTO sales.orders AS t USING |");
        assert_tables(Engine::Mssql, "MERGE sales.orders AS t USING |");
        assert_tables(Engine::Postgres, "MERGE INTO sales.orders t USING |");
        assert_tables(Engine::Mssql, "MERGE |");
    }

    #[test]
    fn delete_using_is_a_table_but_join_using_is_not() {
        assert_tables(Engine::Postgres, "DELETE FROM sales.orders o USING |");
        assert_tables(
            Engine::Postgres,
            "DELETE FROM sales.orders o USING sales.customers c, |",
        );
        let l = labels("SELECT * FROM sales.orders o JOIN sales.customers c USING |");
        assert!(!l.contains(&"sales".to_string()), "{l:?}");
    }

    #[test]
    fn tsql_insert_and_delete_without_into_or_from() {
        assert_tables(Engine::Mssql, "INSERT |");
        assert_tables(Engine::Mssql, "DELETE |");
        // Postgres needs INTO/FROM there: not a table position.
        assert!(!labels("INSERT |").contains(&"sales".to_string()));
        assert!(!labels("DELETE |").contains(&"sales".to_string()));
    }

    #[test]
    fn column_lists_stay_columns() {
        assert_columns(Engine::Postgres, "SELECT id, | FROM sales.orders");
        assert_columns(
            Engine::Mssql,
            "SELECT * FROM sales.orders o, sales.customers c WHERE o.id = 1 AND |",
        );
        assert_columns(Engine::Postgres, "UPDATE sales.orders SET id = 1, |");
        assert_columns(Engine::Mssql, "SELECT * FROM sales.orders ORDER BY id, |");
        assert_columns(
            Engine::Postgres,
            "SELECT * FROM sales.orders o JOIN sales.customers c ON c.id = o.customer_id, |",
        );
        assert_columns(
            Engine::Postgres,
            "SELECT * FROM sales.orders WHERE id IN (1, |",
        );
    }

    #[test]
    fn alias_dot_lists_columns() {
        let l = labels("SELECT o.| FROM sales.orders o");
        assert_eq!(l, ["customer_id", "id", "status"]);
        let l = labels("SELECT o.st| FROM sales.orders AS o");
        assert_eq!(
            l,
            ["status", "customer_id"],
            "prefix matches first, then substring"
        );
    }

    #[test]
    fn schema_dot_lists_tables() {
        let l = labels("SELECT * FROM sales.|");
        assert_eq!(l, ["customers", "orders"]);
    }

    #[test]
    fn table_position_offers_tables_and_schemas() {
        let l = labels("SELECT * FROM |");
        assert!(l.contains(&"notes".to_string()), "{l:?}");
        assert!(l.contains(&"sales.orders".to_string()), "{l:?}");
        assert!(l.contains(&"sales".to_string()), "{l:?}");
    }

    #[test]
    fn column_position_offers_columns_then_keywords() {
        let l = labels("SELECT na| FROM sales.customers c");
        assert_eq!(l.first().map(String::as_str), Some("name"));
        let l = labels("SELECT * FROM sales.orders WHERE sta|");
        assert_eq!(l.first().map(String::as_str), Some("status"));
    }

    #[test]
    fn join_hints_from_foreign_keys() {
        let l = labels("SELECT * FROM sales.orders o JOIN |");
        assert!(
            l.contains(&"sales.customers c ON c.id = o.customer_id".to_string()),
            "{l:?}"
        );
    }

    #[test]
    fn nothing_inside_strings() {
        assert!(labels("SELECT 'o.|' FROM sales.orders o").is_empty());
    }

    /// At the end of a line comment, or of a string or block comment that is
    /// not closed yet, the cursor is still inside it (#140).
    #[test]
    fn nothing_at_the_end_of_open_comments_and_strings() {
        for t in [
            "SELECT * FROM sales.orders -- get ord|",
            "SELECT * FROM sales.orders -- get ord|\nSELECT 1",
            "SELECT 1; -- ord|",
            "SELECT * FROM sales.orders WHERE status = 'cust|",
            "SELECT * FROM sales.orders /* cust|",
            "SELECT * FROM sales.orders WHERE status = E'a\\'cu|",
        ] {
            assert!(labels(t).is_empty(), "{t}");
        }
        // Right after a closed string or comment, completion works.
        assert!(!in_literal("SELECT 'a'", 10, Engine::Postgres));
        assert!(!in_literal("SELECT /* a */", 14, Engine::Postgres));
        assert!(in_literal("SELECT 'a''", 11, Engine::Postgres));
    }

    /// Typing must not open the popup for a word that is already whole, or
    /// that only matches inside other names (#140).
    #[test]
    fn auto_open_only_for_new_prefixes() {
        let auto = |text: &str| {
            let cursor = text.find('|').unwrap();
            let t = text.replace('|', "");
            complete(&t, cursor, Engine::Postgres, &Fake).map(|c| c.auto_open)
        };
        assert_eq!(auto("SELECT * FROM sales.orders ORDER BY id|"), Some(false));
        assert_eq!(auto("SELECT count(*) AS|"), Some(false));
        assert_ne!(
            auto("SELECT * FROM sales.customers WHERE name|"),
            Some(true)
        );
        assert_eq!(auto("SELECT * FROM sales.orders WHERE omer|"), Some(false));
        assert_eq!(auto("SELECT * FROM sales.orders WHERE cust|"), Some(true));
        assert_eq!(auto("SELECT o.| FROM sales.orders o"), Some(true));
    }

    #[test]
    fn replacement_range_is_the_prefix() {
        let t = "SELECT o.sta FROM sales.orders o";
        let c = complete(t, 12, Engine::Postgres, &Fake).unwrap();
        assert_eq!(&t[c.range.clone()], "sta");
    }

    #[test]
    fn unqualified_table_found_in_its_schema() {
        let l = labels("SELECT o.| FROM orders o");
        assert_eq!(l, ["customer_id", "id", "status"]);
    }

    #[test]
    fn alias_in_where_after_joins() {
        let l = labels(
            "SELECT * FROM sales.orders o JOIN sales.customers c ON c.id = o.customer_id WHERE c.|",
        );
        assert_eq!(l, ["id", "name"]);
    }

    #[test]
    fn innermost_alias_wins() {
        let l =
            labels("SELECT * FROM sales.orders c WHERE x IN (SELECT c.| FROM sales.customers c)");
        assert_eq!(l, ["id", "name"]);
        let l =
            labels("SELECT c.| FROM sales.orders c WHERE x IN (SELECT 1 FROM sales.customers c)");
        assert_eq!(
            l,
            ["customer_id", "id", "status"],
            "inner scope is not visible outside"
        );
    }

    #[test]
    fn cte_columns() {
        let l = labels("WITH x AS (SELECT id, name FROM sales.customers) SELECT x.| FROM x");
        assert_eq!(l, ["id", "name"]);
        let l = labels("WITH x (a, b) AS (SELECT 1, 2) SELECT y.| FROM x y");
        assert_eq!(l, ["a", "b"]);
        let l = labels("WITH x AS (SELECT c.* FROM sales.customers c) SELECT x.| FROM x");
        assert_eq!(l, ["id", "name"], "star expands to the table's columns");
        let l = labels("WITH x AS (SELECT 1 AS n) SELECT * FROM |");
        assert!(
            l.contains(&"x".to_string()),
            "CTEs are offered as tables: {l:?}"
        );
    }

    #[test]
    fn derived_table_columns() {
        let l = labels("SELECT s.| FROM (SELECT id, status AS st, count(*) n FROM sales.orders) s");
        assert_eq!(l, ["id", "n", "st"]);
        let t = "SELECT d. FROM (SELECT TOP (5) id FROM sales.orders) d";
        let c = complete(t, 9, Engine::Mssql, &Fake).unwrap();
        let l: Vec<_> = c.items.into_iter().map(|i| i.label).collect();
        assert_eq!(l, ["id"]);
    }

    #[test]
    fn table_hint_is_not_an_alias() {
        let t = "SELECT o. FROM sales.orders o WITH (NOLOCK)";
        let c = complete(t, 9, Engine::Mssql, &Fake).unwrap();
        assert_eq!(c.items.len(), 3);
    }

    #[test]
    fn shared_column_names_are_qualified() {
        let l = labels("SELECT i| FROM sales.orders o JOIN sales.customers c ON 1=1");
        assert!(
            l.contains(&"o.id".to_string()) && l.contains(&"c.id".to_string()),
            "{l:?}"
        );
        assert!(!l.contains(&"id".to_string()), "{l:?}");
        assert!(
            l.contains(&"customer_id".to_string()),
            "unique names stay bare: {l:?}"
        );
    }

    /// The text after taking the first candidate, and all labels.
    fn take_first(engine: Engine, text: &str) -> (String, Vec<String>) {
        let cursor = text.find('|').expect("cursor marker");
        let mut t = text.replace('|', "");
        let c = complete(&t, cursor, engine, &Fake).expect("candidates");
        t.replace_range(c.range.clone(), &c.items[0].insert);
        (t, c.items.into_iter().map(|i| i.label).collect())
    }

    #[test]
    fn mssql_bracketed_names() {
        let (t, l) = take_first(Engine::Mssql, "SELECT * FROM [sales].[or|");
        assert_eq!(l, ["orders"]);
        assert_eq!(t, "SELECT * FROM [sales].[orders]");
        let (t, _) = take_first(Engine::Mssql, "SELECT * FROM [sales].[or|] o");
        assert_eq!(
            t, "SELECT * FROM [sales].[orders] o",
            "the closer is replaced"
        );
        let (t, _) = take_first(Engine::Mssql, "SELECT * FROM sales.[or| WHERE 1 = 1");
        assert_eq!(t, "SELECT * FROM sales.[orders] WHERE 1 = 1");
        let (_, l) = take_first(Engine::Mssql, "SELECT * FROM [sales].[|]");
        assert_eq!(l, ["customers", "orders"]);

        let (t, l) = take_first(Engine::Mssql, "SELECT * FROM [Ord|");
        assert_eq!(l, ["sales.orders"], "tables only, no keywords");
        assert_eq!(t, "SELECT * FROM [sales].[orders]");
        let (t, _) = take_first(Engine::Mssql, "SELECT * FROM [|]");
        assert!(t.starts_with("SELECT * FROM [") && !t.contains("[["), "{t}");
    }

    #[test]
    fn quote_outside_any_statement() {
        // Found by sqail-fuzz: an opening quote that no statement range holds
        // (`"` then a name at the start of the text) indexed before an empty
        // slice.
        for s in [
            "\"ى JOIN\r\nTOPSELECT\"E'",
            "\"ODELETE#mp$$APPLY,; 3].X'X'?11e9",
            "\"THEN'[\nGO\nFME'WITHONé'*FROM⇃\"::`\0",
            "`UPDAE)UPDATET;WHENgo 3@@SPID⣞é *AS世界CASE.5.LATERALᅺWHEREGOaෳ$$::a\r\n)",
            "ਖ਼\"\"0⚶*/)SELECT",
            "\"or",
            "[or",
        ] {
            for e in [Engine::Postgres, Engine::Mssql, Engine::Sqlite] {
                for cursor in (0..=s.len()).filter(|&c| s.is_char_boundary(c)) {
                    if let Some(c) = complete(s, cursor, e, &Fake) {
                        assert!(
                            c.range.start <= cursor && c.range.end <= cursor + 1,
                            "{s:?} {cursor}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn mssql_bracketed_qualifiers() {
        let (t, l) = take_first(Engine::Mssql, "SELECT [o].[st| FROM sales.orders o");
        assert_eq!(l, ["status", "customer_id"]);
        assert_eq!(t, "SELECT [o].[status] FROM sales.orders o");
        let (t, _) = take_first(Engine::Mssql, "SELECT o.[st|] FROM sales.orders o");
        assert_eq!(t, "SELECT o.[status] FROM sales.orders o");
        let (_, l) = take_first(Engine::Mssql, "SELECT [o].| FROM sales.orders o");
        assert_eq!(l, ["customer_id", "id", "status"]);
    }

    #[test]
    fn postgres_double_quoted_names() {
        let (t, l) = take_first(Engine::Postgres, r#"SELECT * FROM "sales"."or|"#);
        assert_eq!(l, ["orders"]);
        assert_eq!(t, "SELECT * FROM \"sales\".orders");
        let (t, _) = take_first(Engine::Postgres, r#"SELECT * FROM "sales"."or|" o"#);
        assert_eq!(t, "SELECT * FROM \"sales\".orders o");
        let (t, _) = take_first(Engine::Postgres, r#"SELECT "o"."st|" FROM sales.orders o"#);
        assert_eq!(t, "SELECT \"o\".status FROM sales.orders o");
        let (t, l) = take_first(Engine::Postgres, r#"SELECT * FROM "no|"#);
        assert_eq!(l, ["notes"], "tables only, no keywords");
        assert_eq!(t, "SELECT * FROM notes");
        // A closing quote opens nothing: only what follows it is replaced.
        let t = r#"SELECT "o" FROM sales.orders o"#;
        let c = complete(t, 10, Engine::Postgres, &Fake).unwrap();
        assert_eq!(c.range, 10..10);
    }
}
