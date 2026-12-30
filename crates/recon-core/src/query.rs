//! Read-side queries. Each renders a compact, budgeted text view: these are the
//! shapes a model will be shown, so every one reports its approximate token cost
//! and truncates with an explicit "+N more" instead of growing without bound.

use anyhow::{Result, anyhow};
use rusqlite::params;

use crate::model::*;
use crate::resolve::boundary::Boundary;
use crate::store::{Store, TextCache};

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
        "SELECT s.id, s.kind, s.name, f.path, s.start_line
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
            sig: String::new(),
        })
    })?;
    let mut hits: Vec<Hit> = rows.collect::<rusqlite::Result<_>>()?;
    let mut text = TextCache::default();
    for h in &mut hits {
        h.sig = text.get(store, h.id)?.0.to_string();
    }
    Ok(hits)
}

/// Something in the code that is called what was looked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Called {
    pub id: i64,
    pub name: String,
    /// The type it belongs to, if it does.
    pub owner: String,
    pub path: String,
    pub line: u32,
}

impl Called {
    /// Its name with that of what it belongs to.
    pub fn full(&self) -> String {
        if self.owner.is_empty() { self.name.clone() } else { format!("{}::{}", self.owner, self.name) }
    }
}

/// The functions, or with `types` the types, whose names hold every word of
/// `wanted`, and how many there are in all. What is called just that comes
/// first, then what starts with it, and test code last.
pub fn called(store: &Store, wanted: &str, types: bool, most: usize) -> Result<(Vec<Called>, usize)> {
    let words: Vec<String> = wanted.split_whitespace().map(|w| w.to_lowercase()).collect();
    if words.is_empty() {
        return Ok((Vec::new(), 0));
    }
    let like = |w: &str| w.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_");
    let kinds = if types { "4, 5, 6, 8, 9, 10" } else { "2, 3" };
    let holds: Vec<String> = (0..words.len()).map(|n| format!("AND s.name LIKE ?{} ESCAPE '\\'", n + 3)).collect();
    let mut stmt = store.conn.prepare_cached(&format!(
        "SELECT s.id, s.name, COALESCE(CASE WHEN p.kind IN (4, 5, 6, 7, 8, 9, 10) THEN p.name END, ''), f.path, s.start_line, COUNT(*) OVER ()
         FROM symbols s JOIN files f ON f.id = s.file_id LEFT JOIN symbols p ON p.id = s.parent_id
         WHERE s.kind IN ({kinds}) {}
         ORDER BY (f.flags | s.flags | COALESCE(p.flags, 0)) & 2, s.name LIKE ?1 ESCAPE '\\' DESC, s.name LIKE ?1 || '%' ESCAPE '\\' DESC, LENGTH(s.name), s.name, f.path, s.start_line
         LIMIT ?2",
        holds.join(" ")
    ))?;
    let mut given: Vec<rusqlite::types::Value> = vec![like(&words[0]).into(), (most as i64).into()];
    given.extend(words.iter().map(|w| format!("%{}%", like(w)).into()));
    let mut all = 0;
    let rows = stmt.query_map(rusqlite::params_from_iter(given), |r| {
        all = r.get::<_, i64>(5)? as usize;
        Ok(Called { id: r.get(0)?, name: r.get(1)?, owner: r.get(2)?, path: r.get(3)?, line: r.get(4)? })
    })?;
    let found = rows.collect::<rusqlite::Result<_>>()?;
    Ok((found, all))
}

/// A file's symbols as an indented outline. Doc comments are dropped first, then
/// private items, when the outline would exceed `budget` tokens.
pub fn outline(store: &Store, path: &str, budget: usize) -> Result<String> {
    let c = &store.conn;
    let (file_id, loc, base, count): (i64, i64, i64, i64) = c
        .query_row("SELECT id, loc, sym_base, sym_count FROM files WHERE path = ?1", [path], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })
        .map_err(|_| anyhow!("no indexed file at {path}"))?;
    struct Row {
        id: i64,
        parent: Option<i64>,
        sig: String,
        doc: String,
        line: u32,
        flags: u8,
    }
    let mut text = store.text(file_id)?.into_iter();
    let mut stmt = c.prepare_cached(
        "SELECT id, parent_id, start_line, flags FROM symbols WHERE id >= ?1 AND id < ?2 ORDER BY id",
    )?;
    let rows: Vec<Row> = stmt
        .query_map([base, base + count], |r| {
            let (sig, doc) = text.next().unwrap_or_default();
            Ok(Row { id: r.get(0)?, parent: r.get(1)?, sig, doc, line: r.get(2)?, flags: r.get(3)? })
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

struct Named {
    id: i64,
    owner: String,
    path: String,
    start: u32,
    end: u32,
}

/// Symbols called `target` (`name`, `Type::method` or `Type.method`), code
/// that ships before tests. Impl blocks are never returned. When nothing is
/// owned by the first part, it is taken as a module: `flags::parse` finds
/// the free `parse` in a file or folder called `flags`.
fn named(store: &Store, target: &str, functions_only: bool) -> Result<Vec<Named>> {
    let (owner, member) = match target.rsplit_once("::").or_else(|| target.rsplit_once('.')) {
        Some((o, m)) => (Some(o), m),
        None => (None, target),
    };
    let mut stmt = store.conn.prepare_cached(
        "SELECT COALESCE(p.name, ''), f.path, s.start_line, s.end_line, s.kind, f.flags & 2
         FROM symbols s JOIN files f ON f.id = s.file_id LEFT JOIN symbols p ON p.id = s.parent_id
         WHERE s.id = ?1",
    )?;
    let mut out: Vec<(bool, Named)> = Vec::new();
    let mut in_module: Vec<(bool, Named)> = Vec::new();
    let module = owner.map(|o| o.rsplit("::").next().unwrap_or(o));
    for id in store.ids_named(member)? {
        let (n, kind, test) = stmt.query_row([id], |r| {
            let n = Named { id, owner: r.get(0)?, path: r.get(1)?, start: r.get(2)?, end: r.get(3)? };
            Ok((n, r.get::<_, u8>(4)?, r.get::<_, i64>(5)? != 0))
        })?;
        let wanted = if functions_only { matches!(kind, 2 | 3) } else { kind != SymKind::Impl as u8 };
        if wanted && owner.is_none_or(|o| n.owner == o) {
            out.push((test, n));
        } else if wanted
            && n.owner.is_empty()
            && module.is_some_and(|m| n.path.split('/').any(|part| part == m || part.split('.').next() == Some(m)))
        {
            in_module.push((test, n));
        }
    }
    if out.is_empty() {
        out = in_module;
    }
    out.sort_by(|a, b| (a.0, &a.1.path, a.1.start).cmp(&(b.0, &b.1.path, b.1.start)));
    Ok(out.into_iter().map(|(_, n)| n).collect())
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
    let matches = named(store, name, false)?;
    let Some(sym) = matches.first() else { return Err(anyhow!("no symbol named {name}")) };

    let mut text = TextCache::default();
    let (sig, doc) = text.get(store, sym.id)?;
    let mut out = format!("{sig}  {}:{}-{}\n", sym.path, sym.start, sym.end);
    if !doc.is_empty() {
        out.push_str(&format!("  {doc}\n"));
    }
    if matches.len() > 1 {
        out.push_str(&format!("  ({} other symbols share this name)\n", matches.len() - 1));
    }
    let mut side = |title: &str, sql: &str| -> Result<()> {
        let mut stmt = c.prepare_cached(sql)?;
        let rows: Vec<(String, String, String, u32, u8)> = stmt
            .query_map([sym.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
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
         FROM edges e LEFT JOIN symbols s ON s.id = e.src_sym
         JOIN files f ON f.id = COALESCE(s.file_id, -e.src_sym)
         LEFT JOIN symbols p ON p.id = s.parent_id
         WHERE e.dst_sym = ?1 ORDER BY e.prov, f.path, e.line",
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
            let Some(hit) = named(store, target, false)?.into_iter().next() else {
                return Err(anyhow!("no symbol named {target}"));
            };
            (hit.path, hit.start as usize, hit.end as usize)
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
///
/// Each function shows its first eight callees and then names the rest,
/// since a function that does everything calls far more than eight and the
/// one that matters may be the sixtieth. Those names are outside `budget`:
/// at most `ALSO_CHARS` more, spent on the traced function first.
pub fn trace(store: &Store, name: &str, max_depth: usize, budget: usize) -> Result<String> {
    const PER_NODE: usize = 8;
    const ALSO_CHARS: usize = 2_400;
    let c = &store.conn;
    let Some(root) = named(store, name, true)?.into_iter().next() else {
        return Err(anyhow!("no function named {name}"));
    };
    let member = name.rsplit_once("::").or_else(|| name.rsplit_once('.')).map(|x| x.1).unwrap_or(name);

    // What a function does to the database, after its name: `[reads User]`.
    let asks = |id: i64| -> Result<String> {
        let said = tables_said(&touched_by(store, id)?, 3);
        Ok(if said.is_empty() { said } else { format!("  [{said}]") })
    };
    // Callees of one function, in call order, each once.
    let callees = |id: i64| -> Result<Vec<(i64, String, u8)>> {
        let mut stmt = c.prepare_cached(
            "SELECT d.id, COALESCE(p.name, ''), d.name, f.path, d.start_line, MIN(e.prov)
             FROM edges e JOIN symbols d ON d.id = e.dst_sym JOIN files f ON f.id = d.file_id
             LEFT JOIN symbols p ON p.id = d.parent_id
             WHERE e.src_sym = ?1 AND e.kind IN (1, 2, 4) AND (d.kind IN (2, 3) OR (d.kind = 12 AND e.kind IN (1, 4))) AND d.id != ?1
             GROUP BY d.id ORDER BY MIN(e.line)",
        )?;
        let rows = stmt.query_map([id], |r| {
            let (owner, name, path, line): (String, String, String, u32) = (r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?);
            let full = if owner.is_empty() { name } else { format!("{owner}::{name}") };
            Ok((r.get(0)?, format!("{full}  {path}:{line}"), r.get(5)?))
        })?;
        let mut found: Vec<(i64, String, u8)> = rows.collect::<rusqlite::Result<_>>()?;
        for (id, label, _) in found.iter_mut().take(PER_NODE) {
            label.push_str(&asks(*id)?);
        }
        Ok(found)
    };

    /// How many characters of names may still be spent on callees past the
    /// eighth: the traced function's own first, then the ones below it.
    struct Also {
        on: bool,
        root: usize,
        deep: usize,
    }

    fn walk(
        id: i64,
        indent: usize,
        depth_left: usize,
        callees: &dyn Fn(i64) -> Result<Vec<(i64, String, u8)>>,
        seen: &mut std::collections::HashSet<i64>,
        also: &mut Also,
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
                walk(*kid, indent + 1, depth_left - 1, callees, seen, also, out)?;
            }
        }
        if kids.len() > PER_NODE {
            let mut names = String::new();
            let mut listed = 0;
            if also.on {
                let room = if indent == 1 { &mut also.root } else { &mut also.deep };
                // Methods of one type that follow one another share its
                // name: `Builder::{with_a, with_b}`.
                let mut groups: Vec<(&str, Vec<&str>)> = Vec::new();
                for (_, label, _) in kids.iter().skip(PER_NODE) {
                    let name = label.split("  ").next().unwrap_or(label);
                    let (owner, member) = name.rsplit_once("::").unwrap_or(("", name));
                    let joins = !owner.is_empty() && groups.last().is_some_and(|g| g.0 == owner);
                    let cost = if joins { member.len() + 2 } else { name.len() + 4 };
                    if cost > *room {
                        break;
                    }
                    match groups.last_mut() {
                        Some(group) if joins => group.1.push(member),
                        _ => groups.push((owner, vec![member])),
                    }
                    *room -= cost;
                    listed += 1;
                }
                let parts: Vec<String> = groups
                    .iter()
                    .map(|(owner, members)| match (owner.is_empty(), members.len()) {
                        (true, _) => members[0].to_string(),
                        (false, 1) => format!("{owner}::{}", members[0]),
                        _ => format!("{owner}::{{{}}}", members.join(", ")),
                    })
                    .collect();
                names = parts.join(", ");
            }
            let left = kids.len() - PER_NODE - listed;
            let pad = "  ".repeat(indent);
            match (listed, left) {
                (0, _) => out.push_str(&format!("{pad}(+{left} more)\n")),
                (_, 0) => out.push_str(&format!("{pad}(then calls, in order: {names})\n")),
                _ => out.push_str(&format!("{pad}(then calls, in order: {names}, +{left} more)\n")),
            }
        }
        Ok(())
    }

    let head = {
        let full = if root.owner.is_empty() { member.to_string() } else { format!("{}::{member}", root.owner) };
        format!("{full}  {}:{}{}\n", root.path, root.start, asks(root.id)?)
    };
    // How deep to go is settled with the remainders as bare counts, so that
    // naming them never costs a level of the tree.
    let mut best = head.clone();
    let mut shown = 0;
    for depth in 1..=max_depth {
        let mut out = head.clone();
        let mut seen = std::collections::HashSet::from([root.id]);
        walk(root.id, 1, depth, &callees, &mut seen, &mut Also { on: false, root: 0, deep: 0 }, &mut out)?;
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
    if best != head {
        let own: usize = callees(root.id)?.iter().skip(PER_NODE).map(|k| k.1.split("  ").next().unwrap_or("").len() + 4).sum();
        let root_room = own.min(ALSO_CHARS);
        let mut also = Also { on: true, root: root_room, deep: ALSO_CHARS - root_room };
        let mut out = head.clone();
        let mut seen = std::collections::HashSet::from([root.id]);
        walk(root.id, 1, shown, &callees, &mut seen, &mut also, &mut out)?;
        best = out;
    }
    if best == head {
        best.push_str("  (calls nothing the index could place)\n");
    } else {
        best.push_str(&format!("-- {shown} levels shown; trace a deeper function to continue\n"));
    }
    Ok(best)
}

/// Where execution starts or a library is entered.
#[derive(Clone)]
pub struct EntryPoint {
    pub kind: crate::project::EntryKind,
    pub name: String,
    pub path: String,
    pub file: i64,
    /// The function execution starts in, when the index has one.
    pub sym: Option<i64>,
    pub line: u32,
    pub detail: String,
}

/// Entry points, programs first, and routes in the order of their URLs.
/// Test files never appear here.
pub fn entries(store: &Store) -> Result<Vec<EntryPoint>> {
    let mut stmt = store.conn.prepare_cached(
        "SELECT e.kind, e.name, f.path, e.file_id, e.sym_id, COALESCE(s.start_line, 1), e.detail
         FROM entrypoints e JOIN files f ON f.id = e.file_id LEFT JOIN symbols s ON s.id = e.sym_id
         WHERE f.flags & 2 = 0
         ORDER BY e.kind, CASE WHEN e.kind = 4 THEN substr(e.name, instr(e.name, '/')) ELSE f.path END, f.path, e.name",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(EntryPoint {
            kind: crate::project::EntryKind::from_u8(r.get(0)?),
            name: r.get(1)?,
            path: r.get(2)?,
            file: r.get(3)?,
            sym: r.get(4)?,
            line: r.get(5)?,
            detail: r.get(6)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// One step of a flow.
#[derive(Clone)]
pub struct Hop {
    /// The function reached, or None for the file-level code of a script.
    pub sym: Option<i64>,
    pub name: String,
    pub path: String,
    pub line: u32,
    /// How the step into this function was derived (a `Prov` value); 0 for the start.
    pub prov: u8,
    /// The line in the hop before where this one is called; 0 for the start.
    pub via_line: u32,
    /// The hop before does not call this one but renders it, as `<Form />` does.
    pub rendered: bool,
}

/// A database table and what one function does to it.
#[derive(Clone, Debug, PartialEq)]
pub struct Touch {
    /// The model's name, or the table's where only SQL names it.
    pub name: String,
    /// [`READS`], [`WRITES`], both, or neither when what is asked is not known.
    pub access: u8,
    pub line: u32,
}

/// Tables in words: "reads User, Team; writes Item". At most `each` names of
/// a kind, then how many more.
pub fn tables_said(tables: &[Touch], each: usize) -> String {
    let kinds = [(READS, "reads"), (WRITES, "writes"), (READS | WRITES, "reads and writes"), (0, "uses")];
    let mut parts = Vec::new();
    for (access, verb) in kinds {
        let names: Vec<&str> = tables.iter().filter(|t| t.access == access).map(|t| t.name.as_str()).collect();
        if !names.is_empty() {
            let more = if names.len() > each { format!(" and {} more", names.len() - each) } else { String::new() };
            parts.push(format!("{verb} {}{more}", names[..names.len().min(each)].join(", ")));
        }
    }
    parts.join("; ")
}

/// The tables one function, or a file's own code (a negated file id), touches.
pub fn touched_by(store: &Store, node: i64) -> Result<Vec<Touch>> {
    let mut stmt = store.conn.prepare_cached("SELECT name, access, line FROM tables WHERE src_sym = ?1 ORDER BY line, name")?;
    let rows = stmt.query_map([node], |r| Ok(Touch { name: r.get(0)?, access: r.get(1)?, line: r.get(2)? }))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// A function that touches a table.
#[derive(Clone)]
pub struct Toucher {
    /// The function, or a negated file id for a file's own code.
    pub node: i64,
    pub name: String,
    pub path: String,
    pub line: u32,
    pub access: u8,
}

/// A table and how many functions outside the tests read it, change it, and
/// touch it at all.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Table {
    pub name: String,
    pub readers: usize,
    pub writers: usize,
    pub users: usize,
}

/// Every table that code outside the tests touches, most used first. Names
/// that differ only in case are one table: a model is `Item` where the SQL
/// that made its table says `item`, and the model's spelling is the one kept.
pub fn tables(store: &Store) -> Result<Vec<Table>> {
    let mut stmt = store.conn.prepare_cached(
        "SELECT MIN(t.name), COUNT(DISTINCT CASE WHEN t.access & 1 THEN t.src_sym END),
                COUNT(DISTINCT CASE WHEN t.access & 2 THEN t.src_sym END), COUNT(DISTINCT t.src_sym)
         FROM tables t LEFT JOIN symbols s ON s.id = t.src_sym JOIN files f ON f.id = COALESCE(s.file_id, -t.src_sym)
         WHERE f.flags & 2 = 0 GROUP BY t.name COLLATE NOCASE ORDER BY 4 DESC, 1",
    )?;
    let count = |r: &rusqlite::Row, at: usize| r.get::<_, i64>(at).map(|n| n as usize);
    let rows = stmt.query_map([], |r| Ok(Table { name: r.get(0)?, readers: count(r, 1)?, writers: count(r, 2)?, users: count(r, 3)? }))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The functions outside the tests that touch a table, those that change it
/// first. A name that differs only in case is taken for the same table.
pub fn touchers(store: &Store, table: &str) -> Result<Vec<Toucher>> {
    let mut stmt = store.conn.prepare_cached(
        "SELECT t.src_sym, COALESCE(p.name, ''), COALESCE(s.name, '(file scope)'), f.path, t.line, t.access
         FROM tables t LEFT JOIN symbols s ON s.id = t.src_sym LEFT JOIN symbols p ON p.id = s.parent_id
         JOIN files f ON f.id = COALESCE(s.file_id, -t.src_sym)
         WHERE t.name = ?1 COLLATE NOCASE AND f.flags & 2 = 0
         ORDER BY t.access & 2 = 0, f.path, t.line",
    )?;
    let rows = stmt.query_map([table], |r| {
        let (owner, name): (String, String) = (r.get(1)?, r.get(2)?);
        let name = if owner.is_empty() { name } else { format!("{owner}::{name}") };
        Ok(Toucher { node: r.get(0)?, name, path: r.get(3)?, line: r.get(4)?, access: r.get(5)? })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// An entry point from which a table is come to, and what is done to it on
/// the way: the bits of [`READS`] and [`WRITES`], or neither when that is
/// not known.
#[derive(Clone)]
pub struct TableWay {
    pub access: u8,
    /// To the nearest code that changes the table where some does, else to
    /// the nearest that reads it.
    pub way: Way,
}

/// What touches a table, and the entry points that come to it.
#[derive(Clone, Default)]
pub struct TableReach {
    pub touchers: Vec<Toucher>,
    /// Those that change it first, and of those the routes before the
    /// programs, each by the shortest ways first.
    pub ways: Vec<TableWay>,
    /// Entry points that come to it only by way of a name match. They are
    /// counted and not listed: over many calls, one coincidence is enough to
    /// lead anywhere.
    pub maybe: usize,
}

impl TableReach {
    /// "40 routes and 2 programs", or nothing when none comes to it.
    pub fn said(&self) -> String {
        use crate::project::EntryKind;
        let kinds = [EntryKind::Route, EntryKind::Binary, EntryKind::Script];
        let counted = kinds.iter().map(|k| (k, self.ways.iter().filter(|w| w.way.entry.kind == *k).count())).filter(|c| c.1 > 0);
        let parts: Vec<String> = counted.map(|(k, n)| format!("{n} {}{}", k.label(), if n == 1 { "" } else { "s" })).collect();
        match parts.as_slice() {
            [first, middle, last] => format!("{first}, {middle} and {last}"),
            _ => parts.join(" and "),
        }
    }
}

/// Works out who touches a table and which entry points come to it.
pub fn reach_table(store: &Store, table: &str) -> Result<TableReach> {
    let touchers = touchers(store, table)?;
    let mut ways: Vec<TableWay> = Vec::new();
    let mut at: std::collections::HashMap<(i64, i64, String), usize> = std::collections::HashMap::new();
    let key = |e: &EntryPoint| (e.file, e.sym.unwrap_or(0), e.name.clone());
    // Each is asked about on its own: the nearest function an entry point
    // comes to may only read, with one that writes a step further on.
    for access in [WRITES, READS, 0] {
        let these: Vec<i64> = touchers.iter().filter(|t| if access == 0 { t.access == 0 } else { t.access & access != 0 }).map(|t| t.node).collect();
        for way in walk_back(store, &these, true)? {
            match at.get(&key(&way.entry)) {
                Some(&n) => ways[n].access |= access,
                None => {
                    at.insert(key(&way.entry), ways.len());
                    ways.push(TableWay { access, way });
                }
            }
        }
    }
    let all: Vec<i64> = touchers.iter().map(|t| t.node).collect();
    let maybe = walk_back(store, &all, false)?.iter().filter(|w| !at.contains_key(&key(&w.entry))).count();
    ways.sort_by_key(|w| (w.access & WRITES == 0, w.way.entry.kind != crate::project::EntryKind::Route, w.way.hops.len()));
    Ok(TableReach { touchers, ways, maybe })
}

/// A way as a flow, with what the function at its end reaches.
pub fn flow_of_way(store: &Store, way: &Way) -> Result<Flow> {
    let mut marks = store.conn.prepare_cached("SELECT kind, lib, line FROM boundaries WHERE src_sym = ?1 ORDER BY kind")?;
    let boundaries = marks
        .query_map([way.target], |r| Ok((Boundary::from_u8(r.get(0)?), r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(Flow { hops: way.hops.clone(), boundaries, tables: touched_by(store, way.target)?, name_matched: way.name_matched })
}

/// Every table as text, or with a name, what touches that one and which
/// entry points come to it.
pub fn tables_text(store: &Store, table: Option<&str>, limit: usize) -> Result<String> {
    let mut out = String::new();
    let Some(table) = table else {
        let found = tables(store)?;
        for t in found.iter().take(limit) {
            out.push_str(&format!("{}  touched by {} functions: {} read, {} write\n", t.name, t.users, t.readers, t.writers));
        }
        if found.len() > limit {
            out.push_str(&format!("(+{} more)\n", found.len() - limit));
        }
        return Ok(if out.is_empty() { "no tables were found\n".to_string() } else { out });
    };
    let TableReach { touchers: found, ways, maybe } = reach_table(store, table)?;
    if found.is_empty() {
        return Ok(format!("nothing was found that touches a table called {table}\n"));
    }
    for (what, access) in [("written by", WRITES), ("read by", READS), ("used by", 0)] {
        let of: Vec<&Toucher> = found.iter().filter(|t| if access == 0 { t.access == 0 } else { t.access & access != 0 }).collect();
        if of.is_empty() {
            continue;
        }
        out.push_str(&format!("{what}:\n"));
        for t in of.iter().take(limit) {
            out.push_str(&format!("  {}  {}:{}\n", t.name, t.path, t.line));
        }
        if of.len() > limit {
            out.push_str(&format!("  (+{} more)\n", of.len() - limit));
        }
    }
    let (writing, other): (Vec<&TableWay>, Vec<&TableWay>) = ways.iter().partition(|w| w.access & WRITES != 0);
    for (what, ways) in [("entry points that write it", writing), ("entry points that read or use it and do not write it", other)] {
        if ways.is_empty() {
            continue;
        }
        out.push_str(&format!("{what}: {}\n", ways.len()));
        for TableWay { way, .. } in ways.iter().take(limit) {
            let hops: Vec<&str> = way.hops.iter().map(|h| h.name.as_str()).collect();
            out.push_str(&format!("  {}  {}\n", way.entry.name, hops.join(" > ")));
        }
        if ways.len() > limit {
            out.push_str(&format!("  (+{} more)\n", ways.len() - limit));
        }
    }
    if maybe > 0 {
        out.push_str(&format!("(and {maybe} more that may come to it, by a name match only)\n"));
    }
    Ok(out)
}

/// A path through the call graph from a starting point to code that leaves
/// the process.
#[derive(Clone)]
pub struct Flow {
    pub hops: Vec<Hop>,
    /// What the last hop touches: (kind, library, line).
    pub boundaries: Vec<(Boundary, String, u32)>,
    /// The database tables the last hop touches, where the code names them.
    pub tables: Vec<Touch>,
    /// Hops that rest on a name match rather than a resolved call.
    pub name_matched: usize,
}

pub enum Start {
    Function(i64),
    /// The file-level code of a script.
    File(i64),
}

/// Paths from `start` to the boundaries it can reach, most trustworthy first.
/// The walk is bounded in depth and size, prefers resolved calls over name
/// matches, never enters test code, and reports each boundary function once,
/// by its cheapest path. A component that is rendered is entered as a
/// function that is called is: `<Form />` runs `Form`. So is a name that
/// holds one, `const Form = forwardRef(...)`, when the name itself is what
/// is called or rendered: the calls made where it is set up are its calls.
pub fn flows(store: &Store, start: Start, limit: usize) -> Result<Vec<Flow>> {
    use std::cmp::Reverse;
    use std::collections::{BinaryHeap, HashMap};
    const MAX_COST: u32 = 14;
    const MAX_VISITED: usize = 4000;
    /// A name-matched hop costs this many resolved ones.
    const GUESS_COST: u32 = 3;

    let c = &store.conn;
    // A node is a function's symbol id, or a negated file id for file-level code.
    let origin = match start {
        Start::Function(id) => id,
        Start::File(file) => -file,
    };
    let mut callees = c.prepare_cached(
        "SELECT e.dst_sym, MIN(e.prov), MIN(e.line), MIN(e.kind) = 4
         FROM edges e JOIN symbols d ON d.id = e.dst_sym JOIN files f ON f.id = d.file_id
         WHERE e.src_sym = ?1 AND e.kind IN (1, 2, 4) AND (d.kind IN (2, 3) OR (d.kind = 12 AND e.kind IN (1, 4))) AND f.flags & 2 = 0
         GROUP BY e.dst_sym",
    )?;
    let mut marks = c.prepare_cached("SELECT kind, lib, line FROM boundaries WHERE src_sym = ?1 ORDER BY kind")?;
    // A class has no calls of its own. A walk that starts at one, as a
    // route answered by a class-based view does, goes on through its methods
    // and through the classes it extends. The last column says which of the
    // two a row is.
    let mut members = c.prepare_cached(
        "SELECT s.id, 2, s.start_line, 0, 0 FROM symbols k JOIN files f ON f.id = k.file_id
         JOIN symbols s ON s.id BETWEEN f.sym_base AND f.sym_base + f.sym_count - 1
         WHERE k.id = ?1 AND s.parent_id = k.id AND s.kind = 3 AND f.flags & 2 = 0
         UNION ALL
         SELECT e.dst_sym, MIN(e.prov), MIN(e.line), 1, 0
         FROM edges e JOIN symbols d ON d.id = e.dst_sym JOIN files f ON f.id = d.file_id
         WHERE e.src_sym = ?1 AND e.kind = 5 AND d.kind = 8 AND f.flags & 2 = 0
         GROUP BY e.dst_sym",
    )?;
    let mut classes: std::collections::HashSet<i64> = std::collections::HashSet::new();
    if origin > 0 && c.query_row("SELECT kind FROM symbols WHERE id = ?1", [origin], |r| r.get::<_, u8>(0)).ok() == Some(SymKind::Class as u8) {
        classes.insert(origin);
    }

    // Cheapest-first walk. node → (cost, came from, provenance and line of
    // that step, whether it is a render).
    let mut best: HashMap<i64, (u32, Option<i64>, u8, u32, bool)> = HashMap::new();
    let mut heap = BinaryHeap::new();
    best.insert(origin, (0, None, 0, 0, false));
    heap.push(Reverse((0u32, origin)));
    let mut ends: Vec<(u32, i64, Vec<(Boundary, String, u32)>)> = Vec::new();
    let mut visited = 0;
    while let Some(Reverse((cost, node))) = heap.pop() {
        if best.get(&node).is_some_and(|b| b.0 < cost) {
            continue;
        }
        visited += 1;
        let found: Vec<(Boundary, String, u32)> = marks
            .query_map([node], |r| Ok((Boundary::from_u8(r.get(0)?), r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        if !found.is_empty() {
            // A flow stops where it leaves the process. Sending the reply is
            // not that: what a handler read to build it is further on.
            let leaves = found.iter().any(|b| b.0 != Boundary::Response);
            ends.push((cost, node, found));
            if cost > 0 && leaves {
                continue;
            }
        }
        if cost >= MAX_COST || visited >= MAX_VISITED {
            continue;
        }
        let next: Vec<(i64, u8, u32, bool)> = if classes.contains(&node) {
            let found: Vec<(i64, u8, u32, bool)> =
                members.query_map([node], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect::<rusqlite::Result<_>>()?;
            classes.extend(found.iter().filter(|f| f.3).map(|f| f.0));
            found.into_iter().map(|f| (f.0, f.1, f.2, false)).collect()
        } else {
            callees.query_map([node], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect::<rusqlite::Result<_>>()?
        };
        for (dst, prov, line, rendered) in next {
            // A step up to a base class costs one more, so that a class's own
            // method is the path taken when both lead to the same place.
            let step = if prov >= Prov::Heuristic as u8 { GUESS_COST } else { 1 } + classes.contains(&dst) as u32;
            let total = cost + step;
            let slot = best.entry(dst).or_insert((u32::MAX, None, 0, 0, false));
            if total < slot.0 {
                *slot = (total, Some(node), prov, line, rendered);
                heap.push(Reverse((total, dst)));
            }
        }
    }

    let mut label = c.prepare_cached(
        "SELECT COALESCE(p.name, ''), s.name, f.path, s.start_line
         FROM symbols s JOIN files f ON f.id = s.file_id LEFT JOIN symbols p ON p.id = s.parent_id WHERE s.id = ?1",
    )?;
    // Nearest first, but a path that only sends the reply comes after every
    // path that reaches something.
    ends.sort_by_key(|(cost, node, found)| (found.iter().all(|b| b.0 == Boundary::Response), *cost, *node));
    let mut out = Vec::new();
    for (_, end, boundaries) in ends.into_iter().take(limit) {
        let mut hops = Vec::new();
        let mut cur = Some(end);
        while let Some(node) = cur {
            let (_, from, prov, via_line, rendered) = best[&node];
            let hop = if node < 0 {
                let path: String = c.query_row("SELECT path FROM files WHERE id = ?1", [-node], |r| r.get(0))?;
                Hop { sym: None, name: "(file scope)".into(), path, line: 1, prov, via_line, rendered }
            } else {
                label.query_row([node], |r| {
                    let (owner, name): (String, String) = (r.get(0)?, r.get(1)?);
                    let name = if owner.is_empty() { name } else { format!("{owner}::{name}") };
                    Ok(Hop { sym: Some(node), name, path: r.get(2)?, line: r.get(3)?, prov, via_line, rendered })
                })?
            };
            hops.push(hop);
            cur = from;
        }
        hops.reverse();
        let name_matched = hops.iter().filter(|h| h.prov >= Prov::Heuristic as u8).count();
        let tables = if boundaries.iter().any(|b| b.0 == Boundary::Database) { touched_by(store, end)? } else { Vec::new() };
        out.push(Flow { hops, boundaries, tables, name_matched });
    }
    Ok(out)
}

/// An entry point and the cheapest way from it to one of a set of functions.
#[derive(Clone)]
pub struct Way {
    pub entry: EntryPoint,
    /// From where the entry point starts to the function reached.
    pub hops: Vec<Hop>,
    /// The function reached: the nearest of those asked about.
    pub target: i64,
    /// Hops that rest on a name match rather than a resolved call.
    pub name_matched: usize,
}

/// The entry points from which any of `targets` is reached, each with its
/// cheapest way there. `targets` are functions, methods, classes, or
/// variables that hold something called or rendered.
///
/// This is the walk of `flows` run backwards from all the targets at once,
/// with the same steps at the same costs. It differs in one thing. A walk
/// forward stops where the code leaves the process, because that is where a
/// flow ends; here a function that leaves the process is passed through,
/// since what it calls afterwards still runs. Libraries are not listed: a
/// library is entered wherever its callers choose.
pub fn ways_to(store: &Store, targets: &[i64]) -> Result<Vec<Way>> {
    walk_back(store, targets, false)
}

/// The entry points from which code that changes a database table is reached
/// by steps that are sure, each by its name and file.
pub fn writers(store: &Store) -> Result<Vec<EntryPoint>> {
    let mut stmt = store.conn.prepare_cached(
        "SELECT DISTINCT t.src_sym FROM tables t LEFT JOIN symbols s ON s.id = t.src_sym JOIN files f ON f.id = COALESCE(s.file_id, -t.src_sym)
         WHERE t.access & 2 AND f.flags & 2 = 0",
    )?;
    let nodes = stmt.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<Vec<i64>>>()?;
    Ok(walk_back(store, &nodes, true)?.into_iter().map(|w| w.entry).collect())
}

/// The walk of [`ways_to`]. A target may also be a negated file id, for a
/// file's own code. When `sure`, no step that rests on a name match is taken.
fn walk_back(store: &Store, targets: &[i64], sure: bool) -> Result<Vec<Way>> {
    use std::cmp::Reverse;
    use std::collections::{BinaryHeap, HashMap, HashSet};
    const MAX_COST: u32 = 14;
    const MAX_VISITED: usize = 40_000;
    const GUESS_COST: u32 = 3;

    if targets.is_empty() {
        return Ok(Vec::new());
    }
    let c = &store.conn;
    // Who calls a function: other functions, or the file-level code of a
    // script, which is a negated file id. Test code is never entered.
    let mut callers = c.prepare_cached(
        "SELECT e.src_sym, MIN(e.prov), MIN(e.line), MIN(e.kind)
         FROM edges e LEFT JOIN symbols s ON s.id = e.src_sym
         JOIN files f ON f.id = COALESCE(s.file_id, -e.src_sym)
         JOIN symbols d ON d.id = e.dst_sym
         WHERE e.dst_sym = ?1 AND e.kind IN (1, 2, 4) AND (d.kind != 12 OR e.kind IN (1, 4))
           AND (s.id IS NULL OR s.kind IN (2, 3, 12)) AND f.flags & 2 = 0
         GROUP BY e.src_sym",
    )?;
    // A method is reached from its class when a walk starts at the class,
    // and a class from the classes that extend it.
    let mut owner = c.prepare_cached(
        "SELECT k.id, s.start_line FROM symbols s JOIN symbols k ON k.id = s.parent_id JOIN files f ON f.id = k.file_id
         WHERE s.id = ?1 AND s.kind = 3 AND k.kind = 8 AND f.flags & 2 = 0",
    )?;
    let mut extenders = c.prepare_cached(
        "SELECT e.src_sym, MIN(e.prov), MIN(e.line)
         FROM edges e JOIN symbols s ON s.id = e.src_sym JOIN files f ON f.id = s.file_id
         WHERE e.dst_sym = ?1 AND e.kind = 5 AND s.kind = 8 AND f.flags & 2 = 0
         GROUP BY e.src_sym",
    )?;
    let mut kind_of = c.prepare_cached("SELECT kind FROM symbols WHERE id = ?1")?;

    /// The cheapest way known from a node to a target.
    #[derive(Clone, Copy)]
    struct Best {
        cost: u32,
        /// The next node on the way there.
        next: Option<i64>,
        /// How the step to it was derived, and on which line.
        prov: u8,
        line: u32,
        target: i64,
        /// The step is a render and not a call.
        rendered: bool,
    }
    let mut best: HashMap<i64, Best> = HashMap::new();
    let mut classes: HashSet<i64> = HashSet::new();
    let mut heap = BinaryHeap::new();
    for &target in targets {
        if target < 0 {
            best.insert(target, Best { cost: 0, next: None, prov: 0, line: 0, target, rendered: false });
            heap.push(Reverse((0u32, target)));
            continue;
        }
        let Ok(kind) = kind_of.query_row([target], |r| r.get::<_, u8>(0)) else { continue };
        if kind == SymKind::Class as u8 {
            classes.insert(target);
        } else if kind != SymKind::Function as u8 && kind != SymKind::Method as u8 && kind != SymKind::Variable as u8 {
            continue;
        }
        best.insert(target, Best { cost: 0, next: None, prov: 0, line: 0, target, rendered: false });
        heap.push(Reverse((0u32, target)));
    }
    let mut visited = 0;
    while let Some(Reverse((cost, node))) = heap.pop() {
        if best.get(&node).is_some_and(|b| b.cost < cost) {
            continue;
        }
        visited += 1;
        if cost >= MAX_COST || visited >= MAX_VISITED {
            continue;
        }
        let target = best[&node].target;
        // (the node a step back, how that step was derived, its line, whether it is a class, what it costs, whether it renders)
        let mut back: Vec<(i64, u8, u32, bool, u32, bool)> = Vec::new();
        if classes.contains(&node) {
            // A step up to a base class costs one more going forward.
            for row in extenders.query_map([node], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, u8>(1)?, r.get::<_, u32>(2)?)))? {
                let (src, prov, line) = row?;
                back.push((src, prov, line, true, if prov >= Prov::Heuristic as u8 { GUESS_COST } else { 1 } + 1, false));
            }
        } else if node > 0 {
            for row in callers.query_map([node], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, u8>(1)?, r.get::<_, u32>(2)?, r.get::<_, u8>(3)?)))? {
                let (src, prov, line, kind) = row?;
                back.push((src, prov, line, false, if prov >= Prov::Heuristic as u8 { GUESS_COST } else { 1 }, kind == RefKind::Jsx as u8));
            }
            if let Ok((class, line)) = owner.query_row([node], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, u32>(1)?))) {
                back.push((class, Prov::SelfType as u8, line, true, 1, false));
            }
        }
        for (src, prov, line, class, step, rendered) in back {
            if sure && prov >= Prov::Heuristic as u8 {
                continue;
            }
            let total = cost + step;
            let slot = best.entry(src).or_insert(Best { cost: u32::MAX, next: None, prov: 0, line: 0, target, rendered: false });
            if total < slot.cost {
                *slot = Best { cost: total, next: Some(node), prov, line, target, rendered };
                if class {
                    classes.insert(src);
                }
                heap.push(Reverse((total, src)));
            }
        }
    }

    let mut label = c.prepare_cached(
        "SELECT COALESCE(p.name, ''), s.name, f.path, s.start_line
         FROM symbols s JOIN files f ON f.id = s.file_id LEFT JOIN symbols p ON p.id = s.parent_id WHERE s.id = ?1",
    )?;
    let mut out = Vec::new();
    for entry in entries(store)? {
        if entry.kind == crate::project::EntryKind::Library {
            continue;
        }
        let start = entry.sym.unwrap_or(-entry.file);
        let Some(target) = best.get(&start).map(|b| b.target) else { continue };
        let mut hops = Vec::new();
        let (mut cur, mut prov, mut via_line, mut rendered) = (Some(start), 0u8, 0u32, false);
        while let Some(node) = cur {
            let hop = if node < 0 {
                Hop { sym: None, name: "(file scope)".into(), path: entry.path.clone(), line: 1, prov, via_line, rendered }
            } else {
                label.query_row([node], |r| {
                    let (owner, name): (String, String) = (r.get(0)?, r.get(1)?);
                    let name = if owner.is_empty() { name } else { format!("{owner}::{name}") };
                    Ok(Hop { sym: Some(node), name, path: r.get(2)?, line: r.get(3)?, prov, via_line, rendered })
                })?
            };
            hops.push(hop);
            let step = best[&node];
            (cur, prov, via_line, rendered) = (step.next, step.prov, step.line, step.rendered);
        }
        let name_matched = hops.iter().filter(|h| h.prov >= Prov::Heuristic as u8).count();
        out.push(Way { entry, hops, target, name_matched });
    }
    Ok(out)
}

/// Finds where a flow should start from what a person typed: an entry point's
/// name, a file path, or a function (`name` or `Type::method`).
pub fn find_start(store: &Store, what: &str) -> Result<Start> {
    for e in entries(store)? {
        if e.name == what || e.path == what {
            return Ok(e.sym.map(Start::Function).unwrap_or(Start::File(e.file)));
        }
    }
    named(store, what, true)?
        .into_iter()
        .next()
        .map(|f| Start::Function(f.id))
        .ok_or_else(|| anyhow!("no entry point or function named {what}"))
}

/// Flows as text, one per paragraph, each hop on its own line.
pub fn flows_text(store: &Store, what: &str, limit: usize) -> Result<String> {
    let found = flows(store, find_start(store, what)?, limit)?;
    if found.is_empty() {
        return Ok(format!("{what}: no path to a database, network, filesystem, queue or process call was found\n"));
    }
    let mut out = String::new();
    for f in &found {
        let touches: Vec<String> = f.boundaries.iter().map(|(k, lib, _)| format!("{} ({lib})", k.label())).collect();
        let tables = tables_said(&f.tables, 6);
        out.push_str(&format!("→ {}{}{tables}\n", touches.join(", "), if tables.is_empty() { "" } else { ": " }));
        for (i, h) in f.hops.iter().enumerate() {
            let how = if h.rendered { "  (rendered)" } else { "" };
            out.push_str(&format!("{}{}  {}:{}{}{how}\n", "  ".repeat(i + 1), h.name, h.path, h.line, prov_mark(h.prov.max(1))));
        }
    }
    Ok(out)
}

/// The text of one function, or the top of a file, for showing beside the map.
pub struct Source {
    pub path: String,
    /// The line number of the first line in `lines`.
    pub start: u32,
    pub lines: Vec<String>,
    /// How many of the symbol's lines were left out to stay within the limit.
    pub cut: u32,
}

/// Reads a symbol's lines from the file as it is on disk now, or the first
/// `max_lines` of a file when no symbol is given. Only files the index knows
/// can be read, which keeps the path inside the repository.
pub fn source(store: &Store, root: &std::path::Path, file: i64, sym: Option<i64>, max_lines: usize) -> Result<Source> {
    let c = &store.conn;
    let path: String = c.query_row("SELECT path FROM files WHERE id = ?1", [file], |r| r.get(0))?;
    let span: Option<(u32, u32)> = match sym {
        Some(id) => Some(c.query_row(
            "SELECT start_line, end_line FROM symbols WHERE id = ?1 AND file_id = ?2",
            params![id, file],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?),
        None => None,
    };
    let text = std::fs::read_to_string(root.join(&path))?;
    let (start, end) = span.unwrap_or((1, text.lines().count() as u32));
    let start = start.max(1);
    let lines: Vec<String> =
        text.lines().skip(start as usize - 1).take((end + 1).saturating_sub(start) as usize).take(max_lines).map(str::to_string).collect();
    let cut = (end + 1).saturating_sub(start).saturating_sub(lines.len() as u32);
    Ok(Source { path, start, lines, cut })
}

/// Where something named in words is: what a model's answer cites, or what
/// it asks the map to point at.
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    /// Repository-relative path of the file, or of a directory.
    pub path: String,
    /// None for a directory.
    pub file: Option<i64>,
    pub sym: Option<i64>,
    /// The symbol's name with its owner, or the path's last part.
    pub name: String,
    /// 0 when no line is meant.
    pub line: u32,
}

/// Finds a symbol (`name`, `Type::method`), an indexed file (`path`), a line
/// in one (`path:120` or `path:120-140`), or a directory that holds indexed
/// files. A line is placed in the innermost symbol that contains it.
pub fn place(store: &Store, what: &str) -> Result<Place> {
    let c = &store.conn;
    let what = what.trim().trim_matches('`');
    let file_id = |path: &str| -> Option<i64> { c.query_row("SELECT id FROM files WHERE path = ?1", [path], |r| r.get(0)).ok() };
    let last = |path: &str| path.rsplit('/').next().unwrap_or(path).to_string();
    if let Some((path, range)) = what.rsplit_once(':')
        && let Some(line) = range.split('-').next().and_then(|n| n.parse::<u32>().ok())
        && let Some(file) = file_id(path)
    {
        let inside: Option<(i64, String, String)> = c
            .query_row(
                "SELECT s.id, COALESCE(p.name, ''), s.name FROM symbols s LEFT JOIN symbols p ON p.id = s.parent_id
                 WHERE s.file_id = ?1 AND s.start_line <= ?2 AND s.end_line >= ?2 AND s.kind != ?3
                 ORDER BY s.end_line - s.start_line LIMIT 1",
                params![file, line, SymKind::Impl as u8],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .ok();
        let (sym, name) = match inside {
            Some((id, owner, name)) => (Some(id), if owner.is_empty() { name } else { format!("{owner}::{name}") }),
            None => (None, last(path)),
        };
        return Ok(Place { path: path.to_string(), file: Some(file), sym, name, line });
    }
    let path = what.trim_matches('/');
    if let Some(file) = file_id(path) {
        return Ok(Place { path: path.to_string(), file: Some(file), sym: None, name: last(path), line: 0 });
    }
    if let Some(hit) = named(store, what, false)?.into_iter().next() {
        let file = file_id(&hit.path);
        let member = what.rsplit_once("::").or_else(|| what.rsplit_once('.')).map(|x| x.1).unwrap_or(what);
        let name = if hit.owner.is_empty() { member.to_string() } else { format!("{}::{member}", hit.owner) };
        return Ok(Place { path: hit.path, file, sym: Some(hit.id), name, line: hit.start });
    }
    let holds: bool = !path.is_empty()
        && c.query_row("SELECT 1 FROM files WHERE path >= ?1 AND path < ?2 LIMIT 1", params![format!("{path}/"), format!("{path}0")], |_| Ok(true))
            .unwrap_or(false);
    if holds {
        return Ok(Place { path: path.to_string(), file: None, sym: None, name: last(path), line: 0 });
    }
    Err(anyhow!("nothing indexed is called {what}"))
}

pub use crate::atlas::NodeKind;

/// One box on the map: a package, a directory or a file.
pub struct MapNode {
    /// Repository-relative path. Pass it back to `map` to look inside.
    pub path: String,
    pub name: String,
    pub kind: NodeKind,
    pub files: u32,
    pub loc: u64,
    pub symbols: u64,
    /// The language most of its lines are written in.
    pub lang: Family,
    /// Everything inside is test code.
    pub tests: bool,
}

pub struct MapEdge {
    pub from: usize,
    pub to: usize,
    /// Imports and calls from one node into the other, summed.
    pub weight: u64,
    /// Further uses matched by name alone, which may be coincidence.
    pub guess: u64,
}

pub struct MapView {
    pub at: String,
    pub nodes: Vec<MapNode>,
    pub edges: Vec<MapEdge>,
}

/// What the canvas shows one level below `at` (empty for the repository
/// root), with the dependencies between the nodes there. One level of the
/// tree in `atlas`, which says what a level holds.
pub fn map(store: &Store, at: &str) -> Result<MapView> {
    let atlas = crate::atlas::Atlas::load(store)?;
    let at = at.trim_matches('/');
    let Some(container) = atlas.locate(at) else {
        return Ok(MapView { at: at.to_string(), nodes: Vec::new(), edges: Vec::new() });
    };
    let children = &atlas.nodes[container as usize].children;
    let place = |node: u32| children.iter().position(|c| *c == node).expect("links join children");
    let nodes = children
        .iter()
        .map(|&c| {
            let n = &atlas.nodes[c as usize];
            MapNode {
                path: n.path.clone(),
                name: n.name.clone(),
                kind: n.kind,
                files: n.files,
                loc: n.loc,
                symbols: n.symbols,
                lang: n.lang,
                tests: n.tests,
            }
        })
        .collect();
    let mut edges: Vec<MapEdge> =
        atlas.links_inside(container).iter().map(|l| MapEdge { from: place(l.from), to: place(l.to), weight: l.weight, guess: l.guess }).collect();
    edges.sort_by_key(|e| (std::cmp::Reverse(e.weight), e.from, e.to));
    Ok(MapView { at: atlas.nodes[container as usize].path.clone(), nodes, edges })
}

/// Everything the resolver derived, as sorted text lines that do not depend
/// on row ids. Two indexes of the same tree must produce the same lines
/// however they were built, which is how incremental updates are checked
/// against a fresh index.
pub fn snapshot(store: &Store) -> Result<Vec<String>> {
    let c = &store.conn;
    let mut out = Vec::new();
    let mut stmt = c.prepare(
        "SELECT COALESCE(sf.path, ff.path, '<gone>'), COALESCE(sp.name, ''), COALESCE(s.name, '(file)'),
                COALESCE(s.start_line, 0), COALESCE(df.path, '<gone>'), COALESCE(dp.name, ''),
                COALESCE(d.name, '<gone>'), COALESCE(d.start_line, 0), e.kind, e.prov, e.line, e.count
         FROM edges e
         LEFT JOIN symbols s ON s.id = e.src_sym LEFT JOIN files sf ON sf.id = s.file_id
         LEFT JOIN files ff ON ff.id = -e.src_sym LEFT JOIN symbols sp ON sp.id = s.parent_id
         LEFT JOIN symbols d ON d.id = e.dst_sym LEFT JOIN files df ON df.id = d.file_id
         LEFT JOIN symbols dp ON dp.id = d.parent_id",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        out.push(format!(
            "edge {}:{} {}::{} -> {}:{} {}::{} kind={} prov={} line={} x{}",
            r.get::<_, String>(0)?,
            r.get::<_, i64>(3)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(4)?,
            r.get::<_, i64>(7)?,
            r.get::<_, String>(5)?,
            r.get::<_, String>(6)?,
            r.get::<_, i64>(8)?,
            r.get::<_, i64>(9)?,
            r.get::<_, i64>(10)?,
            r.get::<_, i64>(11)?
        ));
    }
    let mut stmt = c.prepare(
        "SELECT COALESCE(a.path, '<gone>'), COALESCE(b.path, '<gone>'), d.weight, d.guess
         FROM file_deps d LEFT JOIN files a ON a.id = d.src_file LEFT JOIN files b ON b.id = d.dst_file",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        out.push(format!(
            "dep {} -> {} x{} ~{}",
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, i64>(2)?,
            r.get::<_, i64>(3)?
        ));
    }
    let mut stmt = c.prepare(
        "SELECT COALESCE(sf.path, ff.path, '<gone>'), COALESCE(s.name, '(file)'), COALESCE(s.start_line, 0),
                b.kind, b.lib, b.line
         FROM boundaries b LEFT JOIN symbols s ON s.id = b.src_sym LEFT JOIN files sf ON sf.id = s.file_id
         LEFT JOIN files ff ON ff.id = -b.src_sym",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        out.push(format!(
            "boundary {}:{} {} kind={} {} line={}",
            r.get::<_, String>(0)?,
            r.get::<_, i64>(2)?,
            r.get::<_, String>(1)?,
            r.get::<_, i64>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, i64>(5)?
        ));
    }
    let mut stmt = c.prepare(
        "SELECT COALESCE(sf.path, ff.path, '<gone>'), COALESCE(s.name, '(file)'), COALESCE(s.start_line, 0), t.name, t.access, t.line
         FROM tables t LEFT JOIN symbols s ON s.id = t.src_sym LEFT JOIN files sf ON sf.id = s.file_id
         LEFT JOIN files ff ON ff.id = -t.src_sym",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        out.push(format!(
            "table {}:{} {} {} access={} line={}",
            r.get::<_, String>(0)?,
            r.get::<_, i64>(2)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(3)?,
            r.get::<_, i64>(4)?,
            r.get::<_, i64>(5)?
        ));
    }
    for (fam, b) in crate::resolve::stats(store)?.by_family {
        out.push(format!("stats {} {b:?}", fam.label()));
    }
    for e in entries(store)? {
        out.push(format!("entry {} {} {}:{} {}", e.kind.label(), e.name, e.path, e.line, e.detail));
    }
    let mut stmt = c.prepare("SELECT dir, name, kind FROM packages")?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        out.push(format!("package {} {} {}", r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?));
    }
    out.sort_unstable();
    Ok(out)
}
