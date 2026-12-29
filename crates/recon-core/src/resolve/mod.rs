//! Turns per-file references into cross-file edges.
//!
//! Each language follows its own scoping rules first (module paths, import
//! bindings, `self`). Only when those give no answer does a reference fall back
//! to matching by name, and that fallback is recorded as `Prov::Heuristic` so it
//! is never presented as fact.

pub mod boundary;
mod js;
mod python;
mod rust;
mod world;

pub use world::{FileInfo, ImportRow, SymInfo, World};

use boundary::{Boundary, Door, Origin};

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;

use anyhow::Result;
use rusqlite::params;

use crate::model::*;
use crate::store::Store;

pub struct RefRow {
    pub file: i64,
    pub from: Option<i64>,
    pub kind: RefKind,
    pub name: String,
    pub qual: String,
    pub line: u32,
    pub count: u32,
}

pub enum Outcome {
    Edge(i64, Prov),
    /// No definition with this name exists in the repository.
    External,
    /// A name so common (`get`, `len`, `map`) that a name match means nothing.
    Common,
    /// Several definitions match and nothing narrows them to one.
    Ambiguous,
    Skip,
}

#[derive(Debug, Default, Clone)]
pub struct Buckets {
    pub refs: u64,
    pub resolved: u64,
    pub self_type: u64,
    pub type_level: u64,
    pub heuristic: u64,
    pub ambiguous: u64,
    pub common: u64,
    pub external: u64,
    pub imports: u64,
    pub imports_internal: u64,
}

impl Buckets {
    /// References that point somewhere inside the repository, as far as the
    /// index can tell.
    pub fn internal(&self) -> u64 {
        self.resolved + self.self_type + self.type_level + self.heuristic + self.ambiguous
    }

    /// Share of internal references tied to a definition by scoping rules
    /// rather than by name.
    pub fn exact_share(&self) -> f64 {
        let n = self.internal();
        if n == 0 { 0.0 } else { (self.resolved + self.self_type + self.type_level) as f64 / n as f64 }
    }
}

impl Buckets {
    fn fields(&mut self) -> [&mut u64; 10] {
        [
            &mut self.refs, &mut self.resolved, &mut self.self_type, &mut self.type_level, &mut self.heuristic,
            &mut self.ambiguous, &mut self.common, &mut self.external, &mut self.imports, &mut self.imports_internal,
        ]
    }

    /// The counts as ten varints.
    fn to_blob(&mut self) -> Vec<u8> {
        let mut out = Vec::with_capacity(16);
        for f in self.fields() {
            let mut v = *f;
            while v >= 0x80 {
                out.push(v as u8 | 0x80);
                v >>= 7;
            }
            out.push(v as u8);
        }
        out
    }

    fn add_blob(&mut self, blob: &[u8]) {
        let mut pos = 0;
        for f in self.fields() {
            let (mut v, mut shift) = (0u64, 0);
            while let Some(&b) = blob.get(pos) {
                pos += 1;
                v |= ((b & 0x7f) as u64) << shift;
                shift += 7;
                if b & 0x80 == 0 || shift > 56 {
                    break;
                }
            }
            *f += v;
        }
    }
}

#[derive(Debug, Default, Clone)]
pub struct ResolveStats {
    pub by_family: BTreeMap<Family, Buckets>,
}

/// How every reference in the index was placed, summed from the per-file
/// counts each resolve pass leaves behind.
pub fn stats(store: &Store) -> Result<ResolveStats> {
    let mut out = ResolveStats::default();
    let mut stmt = store.conn.prepare("SELECT lang, stats FROM files WHERE stats IS NOT NULL")?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        let fam = Lang::from_u8(r.get(0)?).family();
        out.by_family.entry(fam).or_default().add_blob(r.get_ref(1)?.as_blob()?);
    }
    Ok(out)
}

/// Memo for lookups that can come back to themselves through re-exports and
/// glob imports. A lookup that meets one still being worked out gets nothing
/// from it, and an answer that leaned on such a cut is not kept. If it were,
/// what the memo holds would depend on which question came first, and an
/// update that resolves a few files would disagree with a build that
/// resolves all of them.
pub struct Memo<K, V> {
    done: RefCell<HashMap<K, Option<V>>>,
    /// Lookups in progress and how deep each one started.
    open: RefCell<HashMap<K, usize>>,
    /// Shallowest in-progress lookup the current one was cut short by.
    lowest: Cell<usize>,
    spent: Cell<u32>,
}

impl<K: std::hash::Hash + Eq + Clone, V: Clone> Memo<K, V> {
    /// Far beyond any chain of re-exports seen in real code. Past these the
    /// lookup gives up rather than risk the stack or the clock.
    const MAX_DEPTH: usize = 48;
    const MAX_STEPS: u32 = 20_000;

    pub fn new() -> Self {
        Memo {
            done: RefCell::new(HashMap::new()),
            open: RefCell::new(HashMap::new()),
            lowest: Cell::new(usize::MAX),
            spent: Cell::new(0),
        }
    }

    pub fn clear(&self) {
        self.done.borrow_mut().clear();
    }

    /// Forgets everything once more than `cap` answers are held. Only between
    /// lookups, never during one.
    pub fn trim(&self, cap: usize) {
        if self.open.borrow().is_empty() {
            trim(&self.done, cap);
        }
    }

    pub fn get(&self, key: K, compute: impl FnOnce() -> Option<V>) -> Option<V> {
        if let Some(hit) = self.done.borrow().get(&key) {
            return hit.clone();
        }
        if let Some(&at) = self.open.borrow().get(&key) {
            self.lowest.set(self.lowest.get().min(at));
            return None;
        }
        let depth = self.open.borrow().len();
        self.spent.set(if depth == 0 { 1 } else { self.spent.get() + 1 });
        if depth >= Self::MAX_DEPTH || self.spent.get() > Self::MAX_STEPS {
            self.lowest.set(0);
            return None;
        }
        self.open.borrow_mut().insert(key.clone(), depth);
        let before = self.lowest.replace(usize::MAX);
        let res = compute();
        self.open.borrow_mut().remove(&key);
        let cut_by = self.lowest.get();
        if cut_by >= depth {
            // Leaned on nothing still in progress: the answer is final.
            self.done.borrow_mut().insert(key, res.clone());
            self.lowest.set(before);
        } else {
            self.lowest.set(before.min(cut_by));
        }
        res
    }
}

impl<K: std::hash::Hash + Eq + Clone, V: Clone> Default for Memo<K, V> {
    fn default() -> Self {
        Self::new()
    }
}

/// Limits on the resolvers' caches, in entries. Without them the caches grow
/// with the repository, and on a large one they outweigh the symbols. A full
/// cache is emptied rather than thinned: what one file looks up is mostly of
/// use to that file and its neighbours, and refilling is cheap.
pub const MEMO_CAP: usize = 65_536;
pub const PATH_CAP: usize = 16_384;
pub const VISIBLE_CAP: usize = 64;

/// Empties a cache that has outgrown its limit. The table keeps its size, so
/// the limit bounds its memory.
pub fn trim<K, V>(cache: &RefCell<HashMap<K, V>>, cap: usize) {
    let mut cache = cache.borrow_mut();
    if cache.len() > cap {
        cache.clear();
    }
}

/// Distinct owners of the methods sharing one name: (owning type, method).
pub type Owners = Rc<Vec<(i64, i64)>>;
pub type OwnerCache = RefCell<HashMap<(String, bool), Owners>>;

/// Method names found on standard-library and built-in types in every
/// supported language. A repository method with one of these names is far more
/// likely to be a coincidence than the target of an untyped call.
fn is_common(name: &str) -> bool {
    const COMMON: &[&str] = &[
        "new", "default", "clone", "len", "is_empty", "get", "get_mut", "set", "iter", "iter_mut",
        "into_iter", "next", "push", "pop", "insert", "remove", "contains", "contains_key", "map",
        "filter", "and_then", "unwrap", "unwrap_or", "expect", "to_string", "as_str", "as_ref",
        "as_mut", "into", "from", "eq", "cmp", "hash", "fmt", "drop", "deref", "borrow", "lock",
        "read", "write", "send", "recv", "poll", "first", "last", "extend", "clear", "take",
        "replace", "ok", "err", "collect", "fold", "join", "split", "trim", "parse", "to_owned",
        "to_vec", "keys", "values", "entry", "flush", "close", "open", "start", "stop", "run",
        "build", "add", "sub", "update", "delete", "has", "items", "append", "copy", "format",
        "strip", "encode", "decode", "then", "catch", "finally", "forEach", "find", "reduce",
        "includes", "indexOf", "slice", "splice", "concat", "toString", "valueOf", "call", "apply",
        "bind", "on", "off", "emit", "log", "error", "warn", "info", "debug", "push_str", "count",
        "index", "sort", "reverse", "some", "every", "entries", "size", "length", "name", "id",
        "init", "reset", "is_some", "is_none", "as_slice", "as_bytes", "to_lowercase", "lower",
        "upper", "startswith", "endswith", "render", "create", "save", "load", "handle", "execute",
        "test", "match", "exec", "end", "begin", "connect",
    ];
    static SET: std::sync::OnceLock<HashSet<&'static str>> = std::sync::OnceLock::new();
    SET.get_or_init(|| COMMON.iter().copied().collect()).contains(name)
}

pub fn dir_of(path: &str) -> &str {
    path.rfind('/').map(|i| &path[..i]).unwrap_or("")
}

pub fn join_path(dir: &str, rest: &str) -> String {
    if dir.is_empty() {
        rest.to_string()
    } else if rest.is_empty() {
        dir.to_string()
    } else {
        format!("{dir}/{rest}")
    }
}

/// Resolves `.` and `..` components. Returns None when the path escapes the root.
pub fn norm_path(path: &str) -> Option<String> {
    let mut out: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                out.pop()?;
            }
            s => out.push(s),
        }
    }
    Some(out.join("/"))
}


/// Resolves the references of `only` (or of every file in the loaded
/// families) and replaces those files' edges, dependencies and boundary marks.
/// Returns the number of files resolved.
pub fn resolve_files(store: &Store, root: &Path, w: &World, only: Option<&[i64]>) -> Result<usize> {
    let rust = rust::RustWorld::build(w, root);
    let py = python::PyWorld::build(w);
    let js = js::JsWorld::build(w, root);

    let mut targets: Vec<i64> = match only {
        Some(list) => list.iter().copied().filter(|f| w.ranges.contains_key(f)).collect(),
        None => w.ranges.keys().copied().collect(),
    };
    targets.sort_unstable();
    targets.dedup();

    let c = &store.conn;
    let tx = c.unchecked_transaction()?;
    if only.is_none() && w.loaded.len() == Family::ALL.len() {
        c.execute_batch("DELETE FROM edges; DELETE FROM file_deps; DELETE FROM boundaries; DELETE FROM tables;")?;
    } else {
        let mut del_deps = c.prepare_cached("DELETE FROM file_deps WHERE src_file = ?1")?;
        for f in &targets {
            let (base, count) = w.ranges[f];
            store.clear_edges(*f, base, count)?;
            del_deps.execute([f])?;
        }
    }
    let mut ins_edge = c.prepare_cached(
        "INSERT INTO edges(src_sym, dst_sym, kind, prov, line, count) VALUES(?1,?2,?3,?4,?5,?6)",
    )?;
    let mut ins_dep = c.prepare_cached("INSERT INTO file_deps(src_file, dst_file, weight, guess) VALUES(?1,?2,?3,?4)")?;
    let mut ins_bound = c.prepare_cached("INSERT INTO boundaries(src_sym, kind, lib, line) VALUES(?1,?2,?3,?4)")?;
    let mut ins_table = c.prepare_cached("INSERT INTO tables(src_sym, name, access, line) VALUES(?1,?2,?3,?4)")?;
    let mut set_stats = c.prepare_cached("UPDATE files SET stats = ?2 WHERE id = ?1")?;

    for &file in &targets {
        rust.trim();
        py.trim();
        js.trim();
        let info = &w.files[&file];
        let fam = info.lang.family();
        let in_test = crate::index::is_test_path(&info.path);
        let base = w.ranges[&file].0;
        let mut b = Buckets::default();
        // Destination file → (uses that are established, uses matched by name alone).
        let mut deps: HashMap<i64, (i64, i64)> = HashMap::new();
        // Import bindings that lead outside the repository: local name → path.
        let mut outside: HashMap<&str, String> = HashMap::new();

        for imp in w.imports_of(file) {
            let imp = &imp;
            b.imports += 1;
            let target = match fam {
                Family::Rust => rust.import_file(file, imp),
                Family::Python => py.import_file(file, imp),
                Family::Js => js.import_file(file, imp),
            };
            match target {
                Some(t) => {
                    b.imports_internal += 1;
                    if t != file {
                        deps.entry(t).or_default().0 += 1;
                    }
                }
                None => {
                    let external = match fam {
                        Family::Rust => rust.is_outside(file, imp),
                        Family::Python => py.is_outside(file, imp),
                        Family::Js => js.is_outside(imp),
                    };
                    if external && !imp.alias.is_empty() {
                        outside.entry(&imp.alias).or_insert_with(|| boundary::import_path(fam, imp));
                    }
                }
            }
        }

        // (source symbol, or the negated file id at file level; destination; kind)
        // → (provenance, first line, count)
        let mut edges: HashMap<(i64, i64, u8), (Prov, u32, u32)> = HashMap::new();
        let mut bounds: HashMap<(i64, u8), (&'static str, u32)> = HashMap::new();
        // (source symbol, table) → (what is done to it, first line)
        let mut tables: BTreeMap<(i64, String), (u8, u32)> = BTreeMap::new();
        let mut touch = |src: i64, name: String, access: u8, line: u32| {
            let t = tables.entry((src, name)).or_insert((0, line));
            t.0 |= access;
            t.1 = t.1.min(line);
        };
        for r in store.refs(file)? {
            let rf = RefRow {
                file,
                from: r.from.map(|i| base + i as i64),
                kind: r.kind,
                name: r.name,
                qual: r.qual,
                line: r.line,
                count: r.count,
            };
            let mut outcome = match fam {
                Family::Rust => rust.resolve_ref(&rf),
                Family::Python => py.resolve_ref(&rf),
                Family::Js => js.resolve_ref(&rf),
            };
            // Shipping code does not call into tests. A name-only match that says
            // it does is a coincidence of names, so it is not drawn.
            if let Outcome::Edge(dst, Prov::Heuristic) = outcome {
                if !in_test && crate::index::is_test_path(&w.files[&w.sym(dst).file].path) {
                    outcome = Outcome::Ambiguous;
                }
            }
            let solid = matches!(outcome, Outcome::Edge(_, Prov::Resolved | Prov::SelfType | Prov::TypeLevel));
            let mut marked = false;
            if !solid && !matches!(outcome, Outcome::Skip) {
                let (head, rest) = boundary::split_ref(&rf);
                let bound = outside.get(head);
                // A call on something imported from outside the repository is
                // external, whatever same-named methods the repository has.
                if bound.is_some() && fam != Family::Rust {
                    outcome = Outcome::External;
                }
                let path = match bound {
                    Some(p) => boundary::bound_path(fam, p, &rest),
                    None => boundary::free_path(fam, head, &rest),
                };
                if bound.is_some() || matches!(outcome, Outcome::External) {
                    if let Some((kind, lib)) = boundary::classify(fam, &path) {
                        bounds.entry((rf.from.unwrap_or(-file), kind as u8)).or_insert((lib, rf.line));
                        marked = true;
                    }
                }
            }
            // The call did not go through an import. It may still go through
            // something made from one: a model class, a shared object, a
            // typed parameter, a handler's reply.
            if !marked && !matches!(outcome, Outcome::Skip | Outcome::Edge(_, Prov::Resolved | Prov::SelfType)) {
                let matched = matches!(outcome, Outcome::Edge(_, Prov::Heuristic));
                let door = match fam {
                    Family::Rust => None,
                    Family::Python => py.door(&rf),
                    Family::Js => js.door(&rf, matched),
                };
                if let Some(d) = door {
                    bounds.entry((rf.from.unwrap_or(-file), d.kind as u8)).or_insert((d.lib, rf.line));
                    if let Some((name, access)) = d.table {
                        touch(rf.from.unwrap_or(-file), name, access, rf.line);
                    }
                    if d.outside && !matches!(outcome, Outcome::Edge(_, Prov::TypeLevel)) {
                        outcome = Outcome::External;
                    }
                }
            }
            b.refs += 1;
            match outcome {
                Outcome::Edge(dst, prov) => {
                    match prov {
                        Prov::Resolved => b.resolved += 1,
                        Prov::SelfType => b.self_type += 1,
                        Prov::TypeLevel => b.type_level += 1,
                        Prov::Heuristic => b.heuristic += 1,
                    }
                    let e = edges.entry((rf.from.unwrap_or(-file), dst, rf.kind as u8)).or_insert((prov, rf.line, 0));
                    e.2 += rf.count;
                    if (prov as u8) < (e.0 as u8) {
                        e.0 = prov;
                    }
                }
                Outcome::External => b.external += 1,
                Outcome::Common => b.common += 1,
                Outcome::Ambiguous => b.ambiguous += 1,
                Outcome::Skip => b.refs -= 1,
            }
        }

        for ask in store.asks(file)? {
            let from = ask.from.map(|i| base + i as i64);
            let found = match ask.how {
                AskHow::Table => Some((ask.name.clone(), if ask.verb == "kysely" { "kysely" } else { "sql" })),
                _ if fam == Family::Python => py.table(file, from, &ask),
                _ => None,
            };
            if let Some((name, lib)) = found {
                let src = from.unwrap_or(-file);
                touch(src, name, ask.access, ask.line);
                // Naming a table is reaching the database, also where the
                // connection could not be followed to a library.
                bounds.entry((src, Boundary::Database as u8)).or_insert((lib, ask.line));
            }
        }

        let mut rows: Vec<_> = edges.into_iter().collect();
        rows.sort_unstable_by_key(|(k, _)| *k);
        for ((src, dst, kind), (prov, line, count)) in rows {
            ins_edge.execute(params![src, dst, kind, prov as u8, line, count])?;
            let dst_file = w.sym(dst).file;
            if dst_file != file {
                let dep = deps.entry(dst_file).or_default();
                match prov {
                    Prov::Heuristic => dep.1 += count as i64,
                    _ => dep.0 += count as i64,
                }
            }
        }
        for (dst, (weight, guess)) in deps {
            ins_dep.execute(params![file, dst, weight, guess])?;
        }
        for ((src, kind), (lib, line)) in bounds {
            ins_bound.execute(params![src, kind, lib, line])?;
        }
        for ((src, name), (access, line)) in tables {
            ins_table.execute(params![src, name, access, line])?;
        }
        set_stats.execute(params![file, b.to_blob()])?;
    }
    drop((ins_edge, ins_dep, ins_bound, ins_table, set_stats));
    tx.commit()?;
    Ok(targets.len())
}
