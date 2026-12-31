//! "Script definition" as a script that changes the object in place.

use sqail_client::proto::Engine;

use super::lex::{Kind, tokenize};

/// The `CREATE` source of a routine, as a script that alters it.
///
/// SQL Server keeps the source as it was typed, so its `CREATE` (or `CREATE
/// OR ALTER`) becomes `ALTER`. `sp_rename` doesn't update that source, and a
/// name without a schema means the current user's: a name other than
/// `schema.name` is replaced, or the script would alter another object.
///
/// PostgreSQL scripts `CREATE OR REPLACE`, which is how a body is changed
/// there (its `ALTER FUNCTION` can't), so that is left as it is. So is
/// anything not recognised.
pub fn alter_routine(engine: Engine, source: &str, schema: &str, name: &str) -> String {
    if engine != Engine::Mssql {
        return source.to_string();
    }
    ms_alter(source, schema, name).unwrap_or_else(|| source.to_string())
}

fn ms_alter(source: &str, schema: &str, name: &str) -> Option<String> {
    let tokens = tokenize(source, Some(Engine::Mssql));
    let mut tokens = tokens
        .iter()
        .filter(|t| !matches!(t.kind, Kind::Space | Kind::Comment));
    let mut word = || {
        let t = tokens.next().filter(|t| t.kind == Kind::Word)?;
        Some((
            t.range.clone(),
            source[t.range.clone()].to_ascii_uppercase(),
        ))
    };
    let (create, w) = word()?;
    if w != "CREATE" {
        return None;
    }
    let mut verb_end = create.end;
    let (_, mut kind) = word()?;
    if kind == "OR" {
        let (alter, w) = word()?;
        if w != "ALTER" {
            return None;
        }
        verb_end = alter.end;
        kind = word()?.1;
    }
    if !matches!(kind.as_str(), "PROC" | "PROCEDURE" | "FUNCTION") {
        return None;
    }
    let at = tokens.next()?.range.start;
    let (parts, len) = name_parts(&source[at..])?;
    let same = matches!(parts.as_slice(), [.., s, n] if s == schema && n == name);
    let written = if same {
        source[at..at + len].to_string()
    } else {
        super::qualified_name(Engine::Mssql, Some(schema), name)
    };
    Some(format!(
        "{}ALTER{}{written}{}",
        &source[..create.start],
        &source[verb_end..at],
        &source[at + len..]
    ))
}

/// The unquoted parts of the (dotted) T-SQL name `s` starts with, and its
/// length in bytes.
fn name_parts(s: &str) -> Option<(Vec<String>, usize)> {
    let mut parts = Vec::new();
    let mut at = 0;
    loop {
        let rest = &s[at..];
        let close = match rest.chars().next()? {
            '[' => Some(']'),
            '"' => Some('"'),
            _ => None,
        };
        if let Some(close) = close {
            let mut part = String::new();
            let mut chars = rest.char_indices().skip(1).peekable();
            let end = loop {
                let (i, c) = chars.next()?;
                if c != close {
                    part.push(c);
                } else if chars.next_if(|&(_, c)| c == close).is_some() {
                    part.push(close);
                } else {
                    break i + 1;
                }
            };
            parts.push(part);
            at += end;
        } else {
            let end = rest
                .find(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '$' | '#' | '@')))
                .unwrap_or(rest.len());
            if end == 0 {
                return None;
            }
            parts.push(rest[..end].to_string());
            at += end;
        }
        let after = s[at..].trim_start();
        let Some(next) = after.strip_prefix('.') else {
            return Some((parts, at));
        };
        at = s.len() - next.trim_start().len();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(source: &str, name: &str) -> String {
        alter_routine(Engine::Mssql, source, "dbo", name)
    }

    #[test]
    fn create_becomes_alter() {
        assert_eq!(
            ms(
                "-- CREATE PROC x\r\n/* why */ create  procedure [dbo].[my p] @a int AS\nCREATE TABLE #t (i int)",
                "my p"
            ),
            "-- CREATE PROC x\r\n/* why */ ALTER  procedure [dbo].[my p] @a int AS\nCREATE TABLE #t (i int)"
        );
        assert_eq!(
            ms(
                "CREATE OR ALTER FUNCTION dbo.f() RETURNS int AS BEGIN RETURN 1 END",
                "f"
            ),
            "ALTER FUNCTION dbo.f() RETURNS int AS BEGIN RETURN 1 END"
        );
        assert_eq!(
            ms("CREATE PROC \"dbo\" . [a]]b] AS SELECT 1", "a]b"),
            "ALTER PROC \"dbo\" . [a]]b] AS SELECT 1"
        );
    }

    #[test]
    fn a_stale_or_unqualified_name_is_replaced() {
        // Renamed with sp_rename: the source still has the old name, which
        // may be another procedure by now.
        assert_eq!(
            ms("CREATE PROC dbo.p AS SELECT 1", "p_old"),
            "ALTER PROC [dbo].[p_old] AS SELECT 1"
        );
        assert_eq!(
            ms("CREATE PROC p$1#a@b\nAS SELECT 1", "p$1#a@b"),
            "ALTER PROC [dbo].[p$1#a@b]\nAS SELECT 1"
        );
        assert_eq!(
            ms("CREATE FUNCTION é(@x int) RETURNS int", "é"),
            "ALTER FUNCTION [dbo].[é](@x int) RETURNS int"
        );
    }

    #[test]
    fn the_rest_is_left_alone() {
        for s in ["", "CREATE", "CREATE PROC", "CREATE TABLE dbo.t (i int)"] {
            assert_eq!(ms(s, "t"), s);
        }
        let pg = "CREATE OR REPLACE FUNCTION app.f()\n RETURNS integer";
        assert_eq!(alter_routine(Engine::Postgres, pg, "app", "f"), pg);
    }
}
