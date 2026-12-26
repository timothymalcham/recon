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
/// that ships before tests. Impl blocks are never returned.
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
    for id in store.ids_named(member)? {
        let (n, kind, test) = stmt.query_row([id], |r| {
            let n = Named { id, owner: r.get(0)?, path: r.get(1)?, start: r.get(2)?, end: r.get(3)? };
            Ok((n, r.get::<_, u8>(4)?, r.get::<_, i64>(5)? != 0))
        })?;
        let wanted = if functions_only { matches!(kind, 2 | 3) } else { kind != SymKind::Impl as u8 };
        if wanted && owner.is_none_or(|o| n.owner == o) {
            out.push((test, n));
        }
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
pub fn trace(store: &Store, name: &str, max_depth: usize, budget: usize) -> Result<String> {
    const PER_NODE: usize = 8;
    let c = &store.conn;
    let Some(root) = named(store, name, true)?.into_iter().next() else {
        return Err(anyhow!("no function named {name}"));
    };
    let member = name.rsplit_once("::").or_else(|| name.rsplit_once('.')).map(|x| x.1).unwrap_or(name);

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
        let full = if root.owner.is_empty() { member.to_string() } else { format!("{}::{member}", root.owner) };
        format!("{full}  {}:{}\n", root.path, root.start)
    };
    let mut best = head.clone();
    let mut shown = 0;
    for depth in 1..=max_depth {
        let mut out = head.clone();
        let mut seen = std::collections::HashSet::from([root.id]);
        walk(root.id, 1, depth, &callees, &mut seen, &mut out)?;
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

/// Where execution starts or a library is entered.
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

/// Entry points, programs first. Test files never appear here.
pub fn entries(store: &Store) -> Result<Vec<EntryPoint>> {
    let mut stmt = store.conn.prepare_cached(
        "SELECT e.kind, e.name, f.path, e.file_id, e.sym_id, COALESCE(s.start_line, 1), e.detail
         FROM entrypoints e JOIN files f ON f.id = e.file_id LEFT JOIN symbols s ON s.id = e.sym_id
         WHERE f.flags & 2 = 0 ORDER BY e.kind, f.path, e.name",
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
pub struct Hop {
    /// The function reached, or None for the file-level code of a script.
    pub sym: Option<i64>,
    pub name: String,
    pub path: String,
    pub line: u32,
    /// How the step into this function was derived (a `Prov` value); 0 for the start.
    pub prov: u8,
}

/// A path through the call graph from a starting point to code that leaves
/// the process.
pub struct Flow {
    pub hops: Vec<Hop>,
    /// What the last hop touches: (kind, library, line).
    pub boundaries: Vec<(Boundary, String, u32)>,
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
/// by its cheapest path.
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
        "SELECT e.dst_sym, MIN(e.prov)
         FROM edges e JOIN symbols d ON d.id = e.dst_sym JOIN files f ON f.id = d.file_id
         WHERE e.src_sym = ?1 AND e.kind IN (1, 2) AND d.kind IN (2, 3) AND f.flags & 2 = 0
         GROUP BY e.dst_sym",
    )?;
    let mut marks = c.prepare_cached("SELECT kind, lib, line FROM boundaries WHERE src_sym = ?1 ORDER BY kind")?;

    // Cheapest-first walk. node → (cost, came from, provenance of that step).
    let mut best: HashMap<i64, (u32, Option<i64>, u8)> = HashMap::new();
    let mut heap = BinaryHeap::new();
    best.insert(origin, (0, None, 0));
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
            ends.push((cost, node, found));
            // A flow stops where it leaves the process.
            if cost > 0 {
                continue;
            }
        }
        if cost >= MAX_COST || visited >= MAX_VISITED {
            continue;
        }
        let next: Vec<(i64, u8)> =
            callees.query_map([node], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        for (dst, prov) in next {
            let step = if prov >= Prov::Heuristic as u8 { GUESS_COST } else { 1 };
            let total = cost + step;
            let slot = best.entry(dst).or_insert((u32::MAX, None, 0));
            if total < slot.0 {
                *slot = (total, Some(node), prov);
                heap.push(Reverse((total, dst)));
            }
        }
    }

    let mut label = c.prepare_cached(
        "SELECT COALESCE(p.name, ''), s.name, f.path, s.start_line
         FROM symbols s JOIN files f ON f.id = s.file_id LEFT JOIN symbols p ON p.id = s.parent_id WHERE s.id = ?1",
    )?;
    ends.sort_by_key(|(cost, node, _)| (*cost, *node));
    let mut out = Vec::new();
    for (_, end, boundaries) in ends.into_iter().take(limit) {
        let mut hops = Vec::new();
        let mut cur = Some(end);
        while let Some(node) = cur {
            let (_, from, prov) = best[&node];
            let hop = if node < 0 {
                let path: String = c.query_row("SELECT path FROM files WHERE id = ?1", [-node], |r| r.get(0))?;
                Hop { sym: None, name: "(file scope)".into(), path, line: 1, prov }
            } else {
                label.query_row([node], |r| {
                    let (owner, name): (String, String) = (r.get(0)?, r.get(1)?);
                    let name = if owner.is_empty() { name } else { format!("{owner}::{name}") };
                    Ok(Hop { sym: Some(node), name, path: r.get(2)?, line: r.get(3)?, prov })
                })?
            };
            hops.push(hop);
            cur = from;
        }
        hops.reverse();
        let name_matched = hops.iter().filter(|h| h.prov >= Prov::Heuristic as u8).count();
        out.push(Flow { hops, boundaries, name_matched });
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
        out.push_str(&format!("→ {}\n", touches.join(", ")));
        for (i, h) in f.hops.iter().enumerate() {
            out.push_str(&format!("{}{}  {}:{}{}\n", "  ".repeat(i + 1), h.name, h.path, h.line, prov_mark(h.prov.max(1))));
        }
    }
    Ok(out)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NodeKind {
    Package(crate::project::PackageKind),
    Dir,
    File,
}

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
}

pub struct MapView {
    pub at: String,
    pub nodes: Vec<MapNode>,
    pub edges: Vec<MapEdge>,
}

/// What the canvas shows one level below `at` (empty for the repository
/// root): the packages there, or where there are none, directories and files,
/// with the dependencies between them. A directory holding a single
/// directory is shown as one node.
pub fn map(store: &Store, at: &str) -> Result<MapView> {
    use std::collections::HashMap;
    let c = &store.conn;
    let at = at.trim_matches('/');
    let prefix = if at.is_empty() { String::new() } else { format!("{at}/") };

    let mut packages: Vec<(String, String, crate::project::PackageKind)> = c
        .prepare_cached("SELECT dir, name, kind FROM packages")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, crate::project::PackageKind::from_u8(r.get(2)?))))?
        .collect::<rusqlite::Result<_>>()?;
    // Only packages strictly inside `at`, outermost first.
    packages.retain(|(dir, _, _)| dir.starts_with(&prefix) && dir.as_str() != at);
    packages.sort_by_key(|(dir, _, _)| dir.len());

    struct F {
        id: i64,
        path: String,
        loc: u64,
        syms: u64,
        test: bool,
        lang: Family,
    }
    let mut stmt = c.prepare_cached("SELECT id, path, loc, sym_count, flags, lang FROM files")?;
    let files: Vec<F> = stmt
        .query_map([], |r| {
            Ok(F {
                id: r.get(0)?,
                path: r.get(1)?,
                loc: r.get::<_, i64>(2)? as u64,
                syms: r.get::<_, i64>(3)? as u64,
                test: r.get::<_, u8>(4)? & F_TEST != 0,
                lang: Lang::from_u8(r.get(5)?).family(),
            })
        })?
        .filter_map(|f| f.ok())
        .filter(|f| f.path.starts_with(&prefix))
        .collect();

    // First cut: each file goes to the outermost package below `at` that
    // holds it, else to its first directory, else stands alone.
    let mut owner: Vec<(String, NodeKind)> = Vec::with_capacity(files.len());
    for f in &files {
        let in_pkg = packages
            .iter()
            .find(|(dir, _, _)| f.path.len() > dir.len() && f.path.starts_with(dir.as_str()) && f.path.as_bytes()[dir.len()] == b'/');
        owner.push(match in_pkg {
            Some((dir, _, kind)) => (dir.clone(), NodeKind::Package(*kind)),
            None => match f.path[prefix.len()..].split_once('/') {
                Some((seg, _)) => (format!("{prefix}{seg}"), NodeKind::Dir),
                None => (f.path.clone(), NodeKind::File),
            },
        });
    }
    // A directory whose files all sit under one subdirectory is that subdirectory.
    let mut dirs: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, (path, kind)) in owner.iter().enumerate() {
        if *kind == NodeKind::Dir {
            dirs.entry(path.clone()).or_default().push(i);
        }
    }
    for (dir, members) in dirs {
        let mut cur = dir;
        loop {
            let mut next: Option<&str> = None;
            let single = members.iter().all(|&i| {
                let rest = &files[i].path[cur.len() + 1..];
                match rest.split_once('/') {
                    Some((seg, _)) => *next.get_or_insert(seg) == seg,
                    None => false,
                }
            });
            match next {
                Some(seg) if single => cur = format!("{cur}/{seg}"),
                _ => break,
            }
        }
        for i in members {
            owner[i].0 = cur.clone();
        }
    }

    let mut index: HashMap<String, usize> = HashMap::new();
    let mut nodes: Vec<MapNode> = Vec::new();
    let mut loc_by_lang: Vec<[u64; 3]> = Vec::new();
    let mut node_of: HashMap<i64, usize> = HashMap::new();
    for (f, (path, kind)) in files.iter().zip(&owner) {
        let i = *index.entry(path.clone()).or_insert_with(|| {
            let name = match kind {
                NodeKind::Package(_) => {
                    packages.iter().find(|(d, _, _)| d == path).map(|(_, n, _)| n.clone()).unwrap_or_default()
                }
                _ => path[prefix.len()..].to_string(),
            };
            nodes.push(MapNode { path: path.clone(), name, kind: *kind, files: 0, loc: 0, symbols: 0, lang: f.lang, tests: true });
            loc_by_lang.push([0; 3]);
            nodes.len() - 1
        });
        let n = &mut nodes[i];
        n.files += 1;
        n.loc += f.loc;
        n.symbols += f.syms;
        n.tests &= f.test;
        loc_by_lang[i][f.lang as usize] += f.loc;
        node_of.insert(f.id, i);
    }
    for (n, by) in nodes.iter_mut().zip(&loc_by_lang) {
        n.lang = Family::ALL[(0..3).max_by_key(|i| by[*i]).unwrap_or(0)];
    }

    let mut weights: HashMap<(usize, usize), u64> = HashMap::new();
    let mut stmt = c.prepare_cached("SELECT src_file, dst_file, weight FROM file_deps")?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        let (Some(&a), Some(&b)) = (node_of.get(&r.get(0)?), node_of.get(&r.get(1)?)) else { continue };
        if a != b {
            *weights.entry((a, b)).or_default() += r.get::<_, i64>(2)? as u64;
        }
    }
    let mut edges: Vec<MapEdge> = weights.into_iter().map(|((from, to), weight)| MapEdge { from, to, weight }).collect();
    edges.sort_by_key(|e| (std::cmp::Reverse(e.weight), e.from, e.to));

    // Largest first, tests last: the order the eye should meet them in.
    let mut order: Vec<usize> = (0..nodes.len()).collect();
    order.sort_by_key(|&i| (nodes[i].tests, std::cmp::Reverse(nodes[i].loc), nodes[i].path.clone()));
    let mut rank = vec![0; nodes.len()];
    for (new, &old) in order.iter().enumerate() {
        rank[old] = new;
    }
    for e in &mut edges {
        e.from = rank[e.from];
        e.to = rank[e.to];
    }
    let mut sorted: Vec<Option<MapNode>> = nodes.into_iter().map(Some).collect();
    let nodes = order.iter().map(|&i| sorted[i].take().expect("each node placed once")).collect();
    Ok(MapView { at: at.to_string(), nodes, edges })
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
        "SELECT COALESCE(a.path, '<gone>'), COALESCE(b.path, '<gone>'), d.weight
         FROM file_deps d LEFT JOIN files a ON a.id = d.src_file LEFT JOIN files b ON b.id = d.dst_file",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        out.push(format!("dep {} -> {} x{}", r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?));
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
