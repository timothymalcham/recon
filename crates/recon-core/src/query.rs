//! Read-side queries. Each renders a compact, budgeted text view: these are the
//! shapes a model will be shown, so every one reports its approximate token cost
//! and truncates with an explicit "+N more" instead of growing without bound.

use anyhow::{Result, anyhow};
use rusqlite::params;

use crate::model::*;
use crate::store::Store;

/// Rough token estimate for code-like text. Good enough for budgeting; the real
/// count comes from the provider.
pub fn approx_tokens(s: &str) -> usize {
    s.len().div_ceil(4)
}

pub struct Hit {
    pub id: i64,
    pub kind: SymKind,
    pub name: String,
    pub path: String,
    pub line: u32,
    pub sig: String,
}

/// Symbol search over names, the words inside names, and doc comments.
pub fn search(store: &Store, query: &str, limit: usize) -> Result<Vec<Hit>> {
    let terms: Vec<String> = query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(|t| format!("\"{}\"*", t.to_lowercase()))
        .collect();
    if terms.is_empty() {
        return Ok(Vec::new());
    }
    let mut stmt = store.conn.prepare_cached(
        "SELECT s.id, s.kind, s.name, f.path, s.start_line, s.sig
         FROM symbols_fts JOIN symbols s ON s.id = symbols_fts.rowid JOIN files f ON f.id = s.file_id
         WHERE symbols_fts MATCH ?1
         ORDER BY bm25(symbols_fts, 10.0, 6.0, 1.0) - (s.flags & 1) * 0.5 + (f.flags & 2) * 2.0
         LIMIT ?2",
    )?;
    let rows = stmt.query_map(params![terms.join(" "), limit as i64], |r| {
        Ok(Hit {
            id: r.get(0)?,
            kind: SymKind::from_u8(r.get(1)?),
            name: r.get(2)?,
            path: r.get(3)?,
            line: r.get(4)?,
            sig: r.get(5)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// A file's symbols as an indented outline. Doc comments are dropped first, then
/// private items, when the outline would exceed `budget` tokens.
pub fn outline(store: &Store, path: &str, budget: usize) -> Result<String> {
    let c = &store.conn;
    let (file_id, loc): (i64, i64) = c
        .query_row("SELECT id, loc FROM files WHERE path = ?1", [path], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(|_| anyhow!("no indexed file at {path}"))?;
    struct Row {
        id: i64,
        parent: Option<i64>,
        sig: String,
        doc: String,
        line: u32,
        flags: u8,
    }
    let mut stmt = c.prepare_cached(
        "SELECT id, parent_id, sig, doc, start_line, flags FROM symbols WHERE file_id = ?1 ORDER BY start_byte",
    )?;
    let rows: Vec<Row> = stmt
        .query_map([file_id], |r| {
            Ok(Row { id: r.get(0)?, parent: r.get(1)?, sig: r.get(2)?, doc: r.get(3)?, line: r.get(4)?, flags: r.get(5)? })
        })?
        .collect::<rusqlite::Result<_>>()?;

    let depth_of = |row: &Row| -> usize {
        let mut d = 0;
        let mut cur = row.parent;
        while let Some(p) = cur {
            d += 1;
            cur = rows.iter().find(|r| r.id == p).and_then(|r| r.parent);
        }
        d
    };
    // Three levels of detail, tried in order until one fits.
    for level in 0..3 {
        let mut out = format!("{path} ({loc} lines)\n");
        let mut hidden = 0;
        for row in &rows {
            if level == 2 && row.flags & F_EXPORTED == 0 && row.parent.is_some() {
                hidden += 1;
                continue;
            }
            out.push_str(&"  ".repeat(depth_of(row)));
            out.push_str(&row.sig);
            out.push_str(&format!("  L{}", row.line));
            if level == 0 && !row.doc.is_empty() {
                out.push_str(" — ");
                out.push_str(&row.doc);
            }
            out.push('\n');
        }
        if hidden > 0 {
            out.push_str(&format!("(+{hidden} private members hidden)\n"));
        }
        if approx_tokens(&out) <= budget || level == 2 {
            if approx_tokens(&out) > budget {
                let mut cut = budget * 4;
                while !out.is_char_boundary(cut) {
                    cut -= 1;
                }
                out.truncate(cut);
                out.push_str("\n(truncated to budget)\n");
            }
            return Ok(out);
        }
    }
    unreachable!("the last level always returns")
}

fn prov_mark(p: u8) -> &'static str {
    match p {
        1 | 2 => "",
        3 => " (type)",
        _ => " (name match)",
    }
}

/// One symbol with what it calls and what calls it, capped at `cap` per side.
pub fn neighbors(store: &Store, name: &str, cap: usize) -> Result<String> {
    let c = &store.conn;
    let (owner, member) = match name.rsplit_once("::").or_else(|| name.rsplit_once('.')) {
        Some((o, m)) => (Some(o), m),
        None => (None, name),
    };
    let mut stmt = c.prepare_cached(
        "SELECT s.id, s.sig, f.path, s.start_line, s.end_line, s.doc, COALESCE(p.name, '')
         FROM symbols s JOIN files f ON f.id = s.file_id LEFT JOIN symbols p ON p.id = s.parent_id
         WHERE s.name = ?1 AND s.kind != 7 ORDER BY (f.flags & 2), s.id",
    )?;
    let found: Vec<(i64, String, String, u32, u32, String, String)> = stmt
        .query_map([member], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let matches: Vec<_> = found.iter().filter(|f| owner.is_none_or(|o| f.6 == o)).collect();
    let Some(sym) = matches.first() else { return Err(anyhow!("no symbol named {name}")) };

    let mut out = format!("{}  {}:{}-{}\n", sym.1, sym.2, sym.3, sym.4);
    if !sym.5.is_empty() {
        out.push_str(&format!("  {}\n", sym.5));
    }
    if matches.len() > 1 {
        out.push_str(&format!("  ({} other symbols share this name)\n", matches.len() - 1));
    }
    let mut side = |title: &str, sql: &str| -> Result<()> {
        let mut stmt = c.prepare_cached(sql)?;
        let rows: Vec<(String, String, String, u32, u8)> = stmt
            .query_map([sym.0], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
            .collect::<rusqlite::Result<_>>()?;
        out.push_str(&format!("{title} ({}):\n", rows.len()));
        for (owner, name, path, line, prov) in rows.iter().take(cap) {
            let full = if owner.is_empty() { name.clone() } else { format!("{owner}::{name}") };
            out.push_str(&format!("  {full}  {path}:{line}{}\n", prov_mark(*prov)));
        }
        if rows.len() > cap {
            out.push_str(&format!("  (+{} more)\n", rows.len() - cap));
        }
        Ok(())
    };
    side(
        "calls",
        "SELECT COALESCE(p.name, ''), s.name, f.path, s.start_line, e.prov
         FROM edges e JOIN symbols s ON s.id = e.dst_sym JOIN files f ON f.id = s.file_id
         LEFT JOIN symbols p ON p.id = s.parent_id
         WHERE e.src_sym = ?1 ORDER BY e.prov, e.line",
    )?;
    side(
        "called by",
        "SELECT COALESCE(p.name, ''), COALESCE(s.name, '(file scope)'), f.path, e.line, e.prov
         FROM edges e JOIN files f ON f.id = e.src_file LEFT JOIN symbols s ON s.id = e.src_sym
         LEFT JOIN symbols p ON p.id = s.parent_id
         WHERE e.dst_sym = ?1 ORDER BY e.prov, f.path",
    )?;
    Ok(out)
}

/// Source for one symbol (`name` or `Type::method`) or one span (`path:10-40`),
/// with line numbers, never more than `max_lines`. This is the only way source
/// text leaves the index, so the cap here bounds what a model can pull per call.
pub fn read(store: &Store, root: &std::path::Path, target: &str, max_lines: usize) -> Result<String> {
    let span = target.rsplit_once(':').and_then(|(path, range)| {
        let (a, b) = range.split_once('-').unwrap_or((range, range));
        Some((path.to_string(), a.parse::<usize>().ok()?, b.parse::<usize>().ok()?))
    });
    let (path, start, end) = match span {
        Some(s) => s,
        None => {
            let (owner, member) = match target.rsplit_once("::").or_else(|| target.rsplit_once('.')) {
                Some((o, m)) => (Some(o), m),
                None => (None, target),
            };
            let mut stmt = store.conn.prepare_cached(
                "SELECT f.path, s.start_line, s.end_line, COALESCE(p.name, '')
                 FROM symbols s JOIN files f ON f.id = s.file_id LEFT JOIN symbols p ON p.id = s.parent_id
                 WHERE s.name = ?1 AND s.kind != 7 ORDER BY (f.flags & 2), s.id",
            )?;
            let found: Vec<(String, u32, u32, String)> = stmt
                .query_map([member], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
                .collect::<rusqlite::Result<_>>()?;
            let hit = found.into_iter().find(|f| owner.is_none_or(|o| f.3 == o));
            let Some((path, a, b, _)) = hit else { return Err(anyhow!("no symbol named {target}")) };
            (path, a as usize, b as usize)
        }
    };
    // Only files the index knows about can be read, which keeps paths inside the repository.
    let known: bool = store.conn.query_row("SELECT 1 FROM files WHERE path = ?1", [&path], |_| Ok(true)).unwrap_or(false);
    if !known {
        return Err(anyhow!("no indexed file at {path}"));
    }
    let text = std::fs::read_to_string(root.join(&path))?;
    let start = start.max(1);
    let shown_end = end.min(start + max_lines.saturating_sub(1));
    let mut out = format!("{path}:{start}-{shown_end}\n");
    for (i, line) in text.lines().enumerate().skip(start - 1).take(shown_end + 1 - start) {
        out.push_str(&format!("{:>5}  {}\n", i + 1, line));
    }
    if end > shown_end {
        out.push_str(&format!("(+{} more lines; ask for {path}:{}-{end})\n", end - shown_end, shown_end + 1));
    }
    Ok(out)
}

/// The call tree below one symbol, as an indented list. Goes as deep as
/// `max_depth` allows while the text stays within `budget` tokens, so the answer
/// to "what happens after X is called" arrives in one piece.
pub fn trace(store: &Store, name: &str, max_depth: usize, budget: usize) -> Result<String> {
    const PER_NODE: usize = 8;
    let c = &store.conn;
    let (owner, member) = match name.rsplit_once("::").or_else(|| name.rsplit_once('.')) {
        Some((o, m)) => (Some(o), m),
        None => (None, name),
    };
    let mut stmt = c.prepare_cached(
        "SELECT s.id, COALESCE(p.name, ''), f.path, s.start_line
         FROM symbols s JOIN files f ON f.id = s.file_id LEFT JOIN symbols p ON p.id = s.parent_id
         WHERE s.name = ?1 AND s.kind IN (2, 3) ORDER BY (f.flags & 2), s.id",
    )?;
    let found: Vec<(i64, String, String, u32)> =
        stmt.query_map([member], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect::<rusqlite::Result<_>>()?;
    let Some(root) = found.into_iter().find(|f| owner.is_none_or(|o| f.1 == o)) else {
        return Err(anyhow!("no function named {name}"));
    };

    // Callees of one function, in call order, each once.
    let callees = |id: i64| -> Result<Vec<(i64, String, u8)>> {
        let mut stmt = c.prepare_cached(
            "SELECT d.id, COALESCE(p.name, ''), d.name, f.path, d.start_line, MIN(e.prov)
             FROM edges e JOIN symbols d ON d.id = e.dst_sym JOIN files f ON f.id = d.file_id
             LEFT JOIN symbols p ON p.id = d.parent_id
             WHERE e.src_sym = ?1 AND e.kind IN (1, 2) AND d.kind IN (2, 3) AND d.id != ?1
             GROUP BY d.id ORDER BY MIN(e.line)",
        )?;
        let rows = stmt.query_map([id], |r| {
            let (owner, name, path, line): (String, String, String, u32) = (r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?);
            let full = if owner.is_empty() { name } else { format!("{owner}::{name}") };
            Ok((r.get(0)?, format!("{full}  {path}:{line}"), r.get(5)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    };

    fn walk(
        id: i64,
        indent: usize,
        depth_left: usize,
        callees: &dyn Fn(i64) -> Result<Vec<(i64, String, u8)>>,
        seen: &mut std::collections::HashSet<i64>,
        out: &mut String,
    ) -> Result<()> {
        if depth_left == 0 {
            return Ok(());
        }
        let kids = callees(id)?;
        for (kid, label, prov) in kids.iter().take(PER_NODE) {
            let again = !seen.insert(*kid);
            let note = if again { " (shown above)" } else { "" };
            out.push_str(&format!("{}{label}{}{note}\n", "  ".repeat(indent), prov_mark(*prov)));
            if !again {
                walk(*kid, indent + 1, depth_left - 1, callees, seen, out)?;
            }
        }
        if kids.len() > PER_NODE {
            out.push_str(&format!("{}(+{} more)\n", "  ".repeat(indent), kids.len() - PER_NODE));
        }
        Ok(())
    }

    let head = {
        let full = if root.1.is_empty() { member.to_string() } else { format!("{}::{member}", root.1) };
        format!("{full}  {}:{}\n", root.2, root.3)
    };
    let mut best = head.clone();
    let mut shown = 0;
    for depth in 1..=max_depth {
        let mut out = head.clone();
        let mut seen = std::collections::HashSet::from([root.0]);
        walk(root.0, 1, depth, &callees, &mut seen, &mut out)?;
        if approx_tokens(&out) > budget && depth > 1 {
            break;
        }
        let grew = out.len() > best.len();
        best = out;
        shown = depth;
        if !grew && depth > 1 {
            break;
        }
    }
    if best == head {
        best.push_str("  (calls nothing the index could place)\n");
    } else {
        best.push_str(&format!("-- {shown} levels shown; trace a deeper function to continue\n"));
    }
    Ok(best)
}
