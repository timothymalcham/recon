//! Which tables a piece of SQL names, and whether it reads or changes them.
//!
//! This is not an SQL parser. It looks at the word after FROM, JOIN, INTO and
//! UPDATE, which is where every dialect puts a table, and leaves out what it
//! cannot be sure of: a subquery, a function, a name filled in at run time.

use crate::model::{READS, WRITES};

/// Functions whose first argument is SQL when it is text at all.
const TAKES_SQL: &[&str] = &[
    "execute", "executemany", "executescript", "execute_batch", "exec", "query", "query_as", "query_scalar", "query_row", "query_map", "query_one",
    "query_opt", "prepare", "prepare_cached", "raw", "text", "sql", "unsafe", "run", "all", "get", "fetch", "fetchall", "fetchrow", "fetchval",
    "$queryRaw", "$executeRaw", "$queryRawUnsafe", "$executeRawUnsafe", "read_sql", "read_sql_query",
];

pub fn takes_sql(function: &str) -> bool {
    TAKES_SQL.contains(&function)
}

#[derive(PartialEq, Debug)]
enum Tok<'a> {
    Word(&'a str),
    /// `"Booking"`, `` `users` ``, `[orders]`: a name, whatever it spells.
    Quoted(&'a str),
    Mark(u8),
}

fn tokens(sql: &str) -> Vec<Tok<'_>> {
    let b = sql.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        // A quoted string or name, up to its closing mark.
        let close = match c {
            b'\'' | b'"' | b'`' => Some(c),
            b'[' => Some(b']'),
            _ => None,
        };
        if c == b'-' && b.get(i + 1) == Some(&b'-') {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
        } else if c == b'/' && b.get(i + 1) == Some(&b'*') {
            i = sql[i..].find("*/").map(|n| i + n + 2).unwrap_or(b.len());
        } else if c == b'\\' {
            // `\"` in source text is a quote, `\n` a space.
            i += if matches!(b.get(i + 1), Some(b'"' | b'\'' | b'`')) { 1 } else { 2 };
        } else if let Some(close) = close {
            let start = i + 1;
            let mut end = start;
            while end < b.len() && b[end] != close {
                end += 1;
            }
            let text = sql[start..end].trim_end_matches('\\');
            out.push(if c == b'\'' { Tok::Mark(c) } else { Tok::Quoted(text) });
            i = end + 1;
        } else if c.is_ascii_alphabetic() || c == b'_' {
            let start = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            out.push(Tok::Word(&sql[start..i]));
        } else {
            if !c.is_ascii_whitespace() {
                out.push(Tok::Mark(c));
            }
            i += 1;
        }
    }
    out
}

/// The tables `sql` names, each with [`READS`], [`WRITES`] or both. Empty
/// when it is not a statement that reads or changes rows.
pub fn tables(sql: &str) -> Vec<(String, u8)> {
    const MOST: usize = 12;
    let toks = tokens(sql);
    let is = |i: usize, word: &str| matches!(toks.get(i), Some(Tok::Word(w)) if w.eq_ignore_ascii_case(word));
    let any = |i: usize, words: &[&str]| words.iter().any(|w| is(i, w));
    if !any(0, &["select", "insert", "update", "delete", "replace", "with"]) {
        return Vec::new();
    }
    // Names a WITH clause makes up: `WITH recent AS (...)`.
    let made: Vec<&str> = (0..toks.len())
        .filter(|&i| is(i + 1, "as") && toks.get(i + 2) == Some(&Tok::Mark(b'(')))
        .filter(|&i| i > 0 && (any(i - 1, &["with", "recursive"]) || toks[i - 1] == Tok::Mark(b',')))
        .filter_map(|i| if let Tok::Word(w) | Tok::Quoted(w) = toks[i] { Some(w) } else { None })
        .collect();
    // The table named at `i`, past any schema: `public.users` is `users`.
    let name_at = |mut i: usize| -> Option<&str> {
        while any(i, &["only", "lateral"]) {
            i += 1;
        }
        let first = i;
        let name = loop {
            let name = match toks.get(i) {
                Some(Tok::Word(w)) if !["select", "set", "values", "where", "unnest"].iter().any(|k| w.eq_ignore_ascii_case(k)) => *w,
                Some(Tok::Quoted(w)) => *w,
                _ => return None,
            };
            if toks.get(i + 1) != Some(&Tok::Mark(b'.')) {
                break name;
            }
            i += 2;
        };
        // `FROM generate_series(1, 9)` is a function. After INTO, a bracket
        // opens the list of columns.
        let call = toks.get(i + 1) == Some(&Tok::Mark(b'('));
        let plain = !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
        let into = first > 0 && is(first - 1, "into");
        (plain && (into || !call) && !made.contains(&name)).then_some(name)
    };
    let mut out: Vec<(String, u8)> = Vec::new();
    let mut add = |name: Option<&str>, access: u8| {
        let Some(name) = name else { return };
        match out.iter().position(|t| t.0 == name) {
            Some(at) => out[at].1 |= access,
            None if out.len() < MOST => out.push((name.to_string(), access)),
            None => {}
        }
    };
    for i in 0..toks.len() {
        if is(i, "from") {
            // `IS DISTINCT FROM x` and `EXTRACT(year FROM x)` name no table.
            let inside = i > 2 && toks[i - 2] == Tok::Mark(b'(') && !any(i - 1, &["delete"]) && !is(i - 2, "select") && matches!(toks[i - 3], Tok::Word(_))
                && any(i - 3, &["extract", "substring", "trim", "overlay"]);
            if i == 0 || is(i - 1, "distinct") || inside {
                continue;
            }
            add(name_at(i + 1), if is(i - 1, "delete") { WRITES } else { READS });
        } else if is(i, "join") {
            add(name_at(i + 1), READS);
        } else if is(i, "into") {
            add(name_at(i + 1), WRITES);
        } else if is(i, "update") {
            // Not `ON CONFLICT DO UPDATE SET`, `ON DELETE` or `FOR UPDATE`.
            let clause = i > 0 && any(i - 1, &["do", "for", "on", "key"]);
            if !clause && (i + 1..toks.len()).any(|j| is(j, "set")) {
                add(name_at(i + 1), WRITES);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(sql: &str) -> String {
        let one = |(name, access): &(String, u8)| format!("{}{name}", ["", "r:", "w:", "rw:"][*access as usize]);
        tables(sql).iter().map(one).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn a_statement_names_its_tables() {
        assert_eq!(said("SELECT id FROM users WHERE id = ?1"), "r:users");
        assert_eq!(said("select u.id from public.users u left join \"Team\" t on t.id = u.team"), "r:users r:Team");
        assert_eq!(said("INSERT INTO posts(title, body) VALUES (?, ?) ON CONFLICT(id) DO UPDATE SET title = ?"), "w:posts");
        assert_eq!(said("INSERT INTO archive SELECT * FROM posts"), "w:archive r:posts");
        assert_eq!(said("UPDATE posts SET title = ? WHERE id IN (SELECT id FROM posts)"), "rw:posts");
        assert_eq!(said("DELETE FROM `posts` WHERE id = 1"), "w:posts");
        assert_eq!(said("SELECT * FROM \\\"Booking\\\" -- from nowhere\n WHERE 1"), "r:Booking");
    }

    #[test]
    fn what_is_not_a_table_is_left_out() {
        assert_eq!(said("WITH recent AS (SELECT * FROM posts), old AS (SELECT 1) SELECT * FROM recent JOIN old"), "r:posts");
        assert_eq!(said("SELECT * FROM (SELECT * FROM a) x, generate_series(1, 9)"), "r:a");
        assert_eq!(said("SELECT * FROM generate_series(1, 9)"), "");
        assert_eq!(said("SELECT EXTRACT(year FROM created) FROM posts WHERE a IS DISTINCT FROM b"), "r:posts");
        assert_eq!(said("SELECT 'from users' FROM posts FOR UPDATE"), "r:posts");
        assert_eq!(said("SELECT * FROM {table}"), "");
        assert_eq!(said("SELECT * FROM ${table}"), "");
        assert_eq!(said("CREATE TABLE users(id INTEGER)"), "");
        assert_eq!(said("the user came from users"), "");
        assert_eq!(said("update your settings"), "");
    }
}
