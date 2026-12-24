//! Turns per-file references into cross-file edges.
//!
//! Each language follows its own scoping rules first (module paths, import
//! bindings, `self`). Only when those give no answer does a reference fall back
//! to matching by name, and that fallback is recorded as `Prov::Heuristic` so it
//! is never presented as fact.

mod js;
mod python;
mod rust;

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use anyhow::Result;
use rusqlite::params;

use crate::model::*;
use crate::store::Store;

pub struct FileInfo {
    pub path: String,
    pub lang: Lang,
}

pub struct SymInfo {
    pub file: i64,
    pub parent: Option<i64>,
    pub kind: SymKind,
    pub name: String,
    pub flags: u8,
    pub extra: String,
}

pub struct ImportRow {
    pub module: String,
    pub name: String,
    pub alias: String,
    pub flags: u8,
}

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

#[derive(Debug, Default, Clone)]
pub struct ResolveStats {
    pub by_family: BTreeMap<Family, Buckets>,
}

pub struct World {
    pub files: HashMap<i64, FileInfo>,
    pub by_path: HashMap<String, i64>,
    pub syms: HashMap<i64, SymInfo>,
    /// Symbols with no enclosing symbol, per file.
    pub top: HashMap<i64, HashMap<String, Vec<i64>>>,
    pub children: HashMap<i64, HashMap<String, Vec<i64>>>,
    /// Method symbols by language family and name.
    pub methods: HashMap<(Family, String), Vec<i64>>,
    pub imports: HashMap<i64, Vec<ImportRow>>,
    /// Base-class references per class symbol: (qualifier, name).
    pub extends: HashMap<i64, Vec<(String, String)>>,
}

impl World {
    fn load(store: &Store) -> Result<World> {
        let c = &store.conn;
        let mut w = World {
            files: HashMap::new(),
            by_path: HashMap::new(),
            syms: HashMap::new(),
            top: HashMap::new(),
            children: HashMap::new(),
            methods: HashMap::new(),
            imports: HashMap::new(),
            extends: HashMap::new(),
        };
        let mut stmt = c.prepare("SELECT id, path, lang FROM files")?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let id: i64 = r.get(0)?;
            let path: String = r.get(1)?;
            w.by_path.insert(path.clone(), id);
            w.files.insert(id, FileInfo { path, lang: Lang::from_u8(r.get(2)?) });
        }
        let mut stmt =
            c.prepare("SELECT id, file_id, parent_id, kind, name, flags, extra FROM symbols ORDER BY id")?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let id: i64 = r.get(0)?;
            let s = SymInfo {
                file: r.get(1)?,
                parent: r.get(2)?,
                kind: SymKind::from_u8(r.get(3)?),
                name: r.get(4)?,
                flags: r.get(5)?,
                extra: r.get(6)?,
            };
            match s.parent {
                Some(p) => w.children.entry(p).or_default().entry(s.name.clone()).or_default().push(id),
                None => w.top.entry(s.file).or_default().entry(s.name.clone()).or_default().push(id),
            }
            if s.kind == SymKind::Method {
                let fam = w.files[&s.file].lang.family();
                w.methods.entry((fam, s.name.clone())).or_default().push(id);
            }
            w.syms.insert(id, s);
        }
        let mut stmt = c.prepare("SELECT file_id, module, name, alias, flags FROM imports")?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            w.imports.entry(r.get(0)?).or_default().push(ImportRow {
                module: r.get(1)?,
                name: r.get(2)?,
                alias: r.get(3)?,
                flags: r.get(4)?,
            });
        }
        let mut stmt =
            c.prepare("SELECT from_sym, qual, name FROM refs WHERE kind IN (5, 6) AND from_sym IS NOT NULL")?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            w.extends.entry(r.get(0)?).or_default().push((r.get(1)?, r.get(2)?));
        }
        Ok(w)
    }

    pub fn top_sym(&self, file: i64, name: &str) -> Option<i64> {
        self.top.get(&file)?.get(name)?.first().copied()
    }

    pub fn child(&self, parent: i64, name: &str) -> Option<i64> {
        self.children.get(&parent)?.get(name)?.first().copied()
    }

    /// Enclosing symbols, innermost first, starting with `from` itself.
    pub fn ancestors(&self, from: Option<i64>) -> impl Iterator<Item = (i64, &SymInfo)> {
        let mut cur = from;
        std::iter::from_fn(move || {
            let id = cur?;
            let s = self.syms.get(&id)?;
            cur = s.parent;
            Some((id, s))
        })
    }

    pub fn enclosing(&self, from: Option<i64>, pred: impl Fn(SymKind) -> bool) -> Option<i64> {
        self.ancestors(from).find(|(_, s)| pred(s.kind)).map(|(id, _)| id)
    }

    /// A name visible from a nested scope: an item declared inside an enclosing
    /// function. Class bodies do not put their members in scope.
    pub fn nested(&self, from: Option<i64>, name: &str) -> Option<i64> {
        self.ancestors(from)
            .filter(|(_, s)| {
                !matches!(s.kind, SymKind::Class | SymKind::Interface | SymKind::Impl | SymKind::Trait | SymKind::Module)
            })
            .find_map(|(id, _)| self.child(id, name))
    }

    /// Last-resort lookup of a method by name alone.
    pub fn by_name(
        &self,
        fam: Family,
        name: &str,
        allow: &dyn Fn(i64) -> bool,
        owner_of: &dyn Fn(i64) -> i64,
        visible: &dyn Fn(i64) -> bool,
    ) -> Outcome {
        let Some(cands) = self.methods.get(&(fam, name.to_string())) else { return Outcome::External };
        let cands: Vec<i64> = cands.iter().copied().filter(|m| allow(*m)).collect();
        if cands.is_empty() {
            return Outcome::External;
        }
        if is_common(name) {
            return Outcome::Common;
        }
        // Several impls of one type may each define the method; count owners once.
        let mut owners: Vec<(i64, i64)> = Vec::new();
        for &m in &cands {
            let o = owner_of(m);
            if !owners.iter().any(|(x, _)| *x == o) {
                owners.push((o, m));
            }
        }
        if owners.len() == 1 {
            return Outcome::Edge(owners[0].1, Prov::Heuristic);
        }
        let narrowed: Vec<i64> = owners.iter().filter(|(o, _)| visible(*o)).map(|(_, m)| *m).collect();
        if narrowed.len() == 1 { Outcome::Edge(narrowed[0], Prov::Heuristic) } else { Outcome::Ambiguous }
    }
}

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
    COMMON.contains(&name)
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

type Pending = HashMap<(Option<i64>, i64, u8), (Prov, u32, u32)>;

pub fn resolve(store: &Store, root: &Path) -> Result<ResolveStats> {
    let w = World::load(store)?;
    let rust = rust::RustWorld::build(&w, root);
    let py = python::PyWorld::build(&w);
    let js = js::JsWorld::build(&w, root);

    let mut stats = ResolveStats::default();
    let mut deps: HashMap<(i64, i64), i64> = HashMap::new();

    // File-level dependencies from imports.
    for (&file, imports) in &w.imports {
        let fam = w.files[&file].lang.family();
        let b = stats.by_family.entry(fam).or_default();
        for imp in imports {
            b.imports += 1;
            let target = match fam {
                Family::Rust => rust.import_file(file, imp),
                Family::Python => py.import_file(file, imp),
                Family::Js => js.import_file(file, imp),
            };
            if let Some(t) = target {
                b.imports_internal += 1;
                if t != file {
                    *deps.entry((file, t)).or_default() += 1;
                }
            }
        }
    }

    let c = &store.conn;
    let tx = c.unchecked_transaction()?;
    c.execute_batch("DELETE FROM edges; DELETE FROM file_deps;")?;
    {
        let mut ins = c.prepare(
            "INSERT INTO edges(src_file, src_sym, dst_sym, kind, prov, line, count) VALUES(?1,?2,?3,?4,?5,?6,?7)",
        )?;
        let mut stmt =
            c.prepare("SELECT file_id, from_sym, kind, name, qual, line, count FROM refs ORDER BY file_id")?;
        let mut rows = stmt.query([])?;
        // Edges are de-duplicated per source file, then written at each file boundary.
        let mut cur_file = -1i64;
        let mut pending: Pending = HashMap::new();
        let mut flush = |file: i64, pending: &mut Pending, deps: &mut HashMap<(i64, i64), i64>| -> Result<()> {
            for ((src, dst, kind), (prov, line, count)) in pending.drain() {
                ins.execute(params![file, src, dst, kind, prov as u8, line, count])?;
                let dst_file = w.syms[&dst].file;
                if dst_file != file {
                    *deps.entry((file, dst_file)).or_default() += count as i64;
                }
            }
            Ok(())
        };
        while let Some(r) = rows.next()? {
            let rf = RefRow {
                file: r.get(0)?,
                from: r.get(1)?,
                kind: RefKind::from_u8(r.get(2)?),
                name: r.get(3)?,
                qual: r.get(4)?,
                line: r.get(5)?,
                count: r.get(6)?,
            };
            if rf.file != cur_file {
                flush(cur_file, &mut pending, &mut deps)?;
                cur_file = rf.file;
            }
            let fam = w.files[&rf.file].lang.family();
            let outcome = match fam {
                Family::Rust => rust.resolve_ref(&rf),
                Family::Python => py.resolve_ref(&rf),
                Family::Js => js.resolve_ref(&rf),
            };
            // Shipping code does not call into tests. A name-only match that says
            // it does is a coincidence of names, so it is not drawn.
            let outcome = match outcome {
                Outcome::Edge(dst, Prov::Heuristic)
                    if crate::index::is_test_path(&w.files[&w.syms[&dst].file].path)
                        && !crate::index::is_test_path(&w.files[&rf.file].path) =>
                {
                    Outcome::Ambiguous
                }
                other => other,
            };
            let b = stats.by_family.entry(fam).or_default();
            b.refs += 1;
            match outcome {
                Outcome::Edge(dst, prov) => {
                    match prov {
                        Prov::Resolved => b.resolved += 1,
                        Prov::SelfType => b.self_type += 1,
                        Prov::TypeLevel => b.type_level += 1,
                        Prov::Heuristic => b.heuristic += 1,
                    }
                    let e = pending.entry((rf.from, dst, rf.kind as u8)).or_insert((prov, rf.line, 0));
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
        flush(cur_file, &mut pending, &mut deps)?;
    }
    {
        let mut ins = c.prepare("INSERT INTO file_deps(src_file, dst_file, weight) VALUES(?1,?2,?3)")?;
        for ((s, d), wgt) in &deps {
            ins.execute(params![s, d, wgt])?;
        }
    }
    tx.commit()?;
    Ok(stats)
}
