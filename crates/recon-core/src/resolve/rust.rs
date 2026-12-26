//! Rust resolution: crates and modules by path convention, then `use`
//! bindings, re-exports and globs. No type inference: a method call on anything
//! but `self` falls back to a name match.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;

use super::*;

#[derive(Default)]
struct ModInfo {
    items: HashMap<String, Vec<i64>>,
    /// Local name → path as written in the `use` declaration.
    uses: HashMap<String, String>,
    globs: Vec<String>,
    file: Option<i64>,
}

#[derive(Clone)]
enum Res {
    Sym(i64),
    /// The type resolved; the associated item after it did not.
    TypeOnly(i64),
    Mod(String),
}

struct Crate {
    dir: String,
    ident: String,
    lib: String,
    /// Entry files declared with `[[bin]] path = ..`, relative to the crate.
    bins: Vec<String>,
    /// What the manifest says each dependency is, by the name code uses for it.
    deps: Vec<(String, Dep)>,
}

/// Where a manifest says a dependency comes from.
#[derive(Clone)]
enum Dep {
    /// A directory in the repository.
    Path(String),
    /// Whatever the workspace's manifest says about this key.
    Workspace(String),
    /// A registry, a git repository, or a path that leaves the repository.
    Outside,
}

/// The dependency tables of the manifest in `dir`: `[dependencies]` and its
/// dev, build and per-target forms, or `[workspace.dependencies]`.
fn declared_deps(text: &str, dir: &str, workspace: bool) -> Vec<(String, Dep)> {
    let Ok(doc) = text.parse::<toml::Table>() else { return Vec::new() };
    let mut out = Vec::new();
    let mut read = |table: &toml::Table| {
        for (key, value) in table {
            let spec = value.as_table();
            let dep = if let Some(path) = spec.and_then(|t| t.get("path")).and_then(|p| p.as_str()) {
                norm_path(&join_path(dir, path.trim_end_matches('/'))).map_or(Dep::Outside, Dep::Path)
            } else if spec.and_then(|t| t.get("workspace")).and_then(|w| w.as_bool()) == Some(true) {
                Dep::Workspace(key.clone())
            } else {
                Dep::Outside
            };
            out.push((key.replace('-', "_"), dep));
        }
    };
    let tables = |holder: &toml::Table, read: &mut dyn FnMut(&toml::Table)| {
        for name in ["dependencies", "dev-dependencies", "build-dependencies"] {
            if let Some(t) = holder.get(name).and_then(|t| t.as_table()) {
                read(t);
            }
        }
    };
    if workspace {
        if let Some(t) = doc.get("workspace").and_then(|w| w.get("dependencies")).and_then(|t| t.as_table()) {
            read(t);
        }
    } else {
        tables(&doc, &mut read);
        for target in doc.get("target").and_then(|t| t.as_table()).into_iter().flat_map(|t| t.values()) {
            if let Some(t) = target.as_table() {
                tables(t, &mut read);
            }
        }
    }
    out
}

pub struct RustWorld<'a> {
    w: &'a World,
    mods: HashMap<String, ModInfo>,
    file_mod: HashMap<i64, String>,
    /// Module path of each inline `mod name { .. }` symbol.
    sym_mod: HashMap<i64, String>,
    crate_roots: HashMap<String, String>,
    /// Per crate, the names its manifest declares as dependencies, and the
    /// crate in the repository each one is, if any. A name is not enough to
    /// go on: a repository can hold a stand-in for a crate it gets elsewhere.
    declared: HashMap<String, HashMap<String, Option<String>>>,
    impl_target: HashMap<i64, i64>,
    impl_trait: HashMap<i64, i64>,
    type_methods: HashMap<i64, HashMap<String, i64>>,
    /// Names of every type defined in the repository's Rust code.
    type_names: HashSet<String>,
    members: Memo<(String, String), Res>,
    visible_cache: RefCell<HashMap<String, Rc<HashSet<i64>>>>,
    fields_cache: RefCell<HashMap<i64, Rc<HashMap<String, String>>>>,
    owners: OwnerCache,
}

/// Methods that return the value they were called on, or the value inside it.
const IDENTITY: &[&str] = &[
    "unwrap", "expect", "clone", "as_ref", "as_mut", "borrow", "borrow_mut", "lock", "to_owned",
    "as_deref", "as_deref_mut", "unwrap_or_default", "cloned", "deref", "deref_mut", "unwrap_or_else",
    "unwrap_or", "get_mut", "into_inner", "upgrade", "downgrade",
];

/// Outcome of following a receiver's declared type.
enum Typed {
    Method(i64),
    /// The receiver's type is defined outside the repository.
    ExternalType,
    Unknown,
}

fn parse_cargo(text: &str) -> (Option<String>, Option<String>, Option<String>, Vec<String>) {
    let (mut name, mut lib_path, mut lib_name) = (None, None, None);
    let mut bins = Vec::new();
    let mut section = String::new();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            section = line.trim_matches(|c| c == '[' || c == ']').trim().to_string();
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        let v = v.split('#').next().unwrap_or("").trim().trim_matches('"').to_string();
        match (section.as_str(), k.trim()) {
            ("package", "name") => name = Some(v),
            ("lib", "path") => lib_path = Some(v),
            ("lib", "name") => lib_name = Some(v),
            ("bin", "path") => bins.push(v),
            _ => {}
        }
    }
    (name, lib_path, lib_name, bins)
}

/// `a/b/c.rs` → `[a, b, c]`; `a/mod.rs` and `a/main.rs` → `[a]`.
fn mod_components(rel: &str) -> Vec<&str> {
    let mut comps: Vec<&str> = rel.split('/').collect();
    if let Some(last) = comps.pop() {
        let stem = last.strip_suffix(".rs").unwrap_or(last);
        if !matches!(stem, "mod" | "main" | "lib") {
            comps.push(stem);
        }
    }
    comps
}

fn module_for(rel: &str, cr: &Crate, has_lib: bool) -> String {
    let n = &cr.ident;
    if rel == cr.lib {
        return n.clone();
    }
    if rel == "src/main.rs" {
        return if has_lib { format!("{n}#main") } else { n.clone() };
    }
    if rel == "build.rs" {
        return format!("{n}#build");
    }
    // A binary rooted outside `src/bin`: its sibling files are its modules.
    let custom = cr
        .bins
        .iter()
        .filter(|b| !b.starts_with("src/") && !dir_of(b).is_empty())
        .filter(|b| rel.starts_with(&format!("{}/", dir_of(b))))
        .max_by_key(|b| dir_of(b).len());
    if let Some(bin) = custom {
        let mut out = format!("{n}#bin_{}", dir_of(bin).replace('/', "_"));
        if rel != bin {
            for c in mod_components(&rel[dir_of(bin).len() + 1..]) {
                out.push_str("::");
                out.push_str(c);
            }
        }
        return out;
    }
    for (dir, tag) in [("tests", "tests"), ("examples", "examples"), ("benches", "benches"), ("src/bin", "bin")] {
        if let Some(rest) = rel.strip_prefix(dir).and_then(|r| r.strip_prefix('/')) {
            let comps = mod_components(rest);
            let Some((first, tail)) = comps.split_first() else { return format!("{n}#{tag}") };
            let mut out = format!("{n}#{tag}_{first}");
            for c in tail {
                out.push_str("::");
                out.push_str(c);
            }
            return out;
        }
    }
    let src_dir = dir_of(&cr.lib);
    let rest = rel.strip_prefix(src_dir).map(|r| r.trim_start_matches('/')).unwrap_or(rel);
    let mut out = n.clone();
    for c in mod_components(rest) {
        out.push_str("::");
        out.push_str(c);
    }
    out
}

fn root_of(m: &str) -> &str {
    m.split("::").next().unwrap_or(m)
}

fn parent_of(m: &str) -> Option<&str> {
    m.rsplit_once("::").map(|x| x.0)
}

impl<'a> RustWorld<'a> {
    pub fn build(w: &'a World, root: &Path) -> RustWorld<'a> {
        let mut rw = RustWorld {
            w,
            mods: HashMap::new(),
            file_mod: HashMap::new(),
            sym_mod: HashMap::new(),
            crate_roots: HashMap::new(),
            declared: HashMap::new(),
            impl_target: HashMap::new(),
            impl_trait: HashMap::new(),
            type_methods: HashMap::new(),
            type_names: HashSet::new(),
            members: Memo::new(),
            visible_cache: RefCell::new(HashMap::new()),
            fields_cache: RefCell::new(HashMap::new()),
            owners: RefCell::new(HashMap::new()),
        };
        let rust_files = w.files_by_path(|f| f.lang == Lang::Rust);
        if rust_files.is_empty() || !w.loaded.contains(&Family::Rust) {
            return rw;
        }

        // Crates: the nearest ancestor directory holding a Cargo.toml.
        let mut crates: Vec<Crate> = Vec::new();
        let mut dir_crate: HashMap<String, Option<usize>> = HashMap::new();
        let mut crate_for = |dir: &str, crates: &mut Vec<Crate>| -> Option<usize> {
            let mut chain: Vec<String> = Vec::new();
            let mut cur = dir.to_string();
            let found = loop {
                if let Some(hit) = dir_crate.get(&cur) {
                    break *hit;
                }
                chain.push(cur.clone());
                if let Ok(text) = std::fs::read_to_string(root.join(&cur).join("Cargo.toml")) {
                    let (name, lib_path, lib_name, bins) = parse_cargo(&text);
                    if let Some(name) = name {
                        crates.push(Crate {
                            dir: cur.clone(),
                            ident: lib_name.unwrap_or(name).replace('-', "_"),
                            lib: lib_path.unwrap_or_else(|| "src/lib.rs".to_string()),
                            bins,
                            deps: declared_deps(&text, &cur, false),
                        });
                        break Some(crates.len() - 1);
                    }
                }
                if cur.is_empty() {
                    break None;
                }
                cur = dir_of(&cur).to_string();
            };
            for d in chain {
                dir_crate.insert(d, found);
            }
            found
        };

        let owner: Vec<Option<usize>> =
            rust_files.iter().map(|(_, path)| crate_for(dir_of(path), &mut crates)).collect();
        // Two crates can carry one name, typically a test fixture standing in
        // for a real crate. The one nearest the repository root keeps the name;
        // the others are filed apart, so their modules cannot mix with its.
        let depth = |dir: &str| if dir.is_empty() { 0 } else { 1 + dir.matches('/').count() };
        let mut order: Vec<usize> = (0..crates.len()).collect();
        order.sort_by(|a, b| {
            let (a, b) = (crates[*a].dir.as_str(), crates[*b].dir.as_str());
            (depth(a), a).cmp(&(depth(b), b))
        });
        let mut taken: HashSet<String> = HashSet::new();
        for i in order {
            if !taken.insert(crates[i].ident.clone()) {
                crates[i].ident = format!("{}~{}", crates[i].ident, crates[i].dir);
            }
        }

        // What each crate's manifest says its dependencies are. Workspace
        // manifests are read once each, nearest one above the crate first.
        let by_dir: HashMap<&str, &str> = crates.iter().map(|c| (c.dir.as_str(), c.ident.as_str())).collect();
        let mut workspaces: HashMap<String, Option<Rc<HashMap<String, Dep>>>> = HashMap::new();
        let mut workspace_above = |dir: &str| -> Option<Rc<HashMap<String, Dep>>> {
            let mut cur = dir.to_string();
            loop {
                let found = workspaces.entry(cur.clone()).or_insert_with(|| {
                    let text = std::fs::read_to_string(root.join(&cur).join("Cargo.toml")).ok()?;
                    text.contains("[workspace").then(|| Rc::new(declared_deps(&text, &cur, true).into_iter().collect()))
                });
                if let Some(found) = found {
                    return Some(found.clone());
                }
                if cur.is_empty() {
                    return None;
                }
                cur = dir_of(&cur).to_string();
            }
        };
        for cr in &crates {
            let mut names: HashMap<String, Option<String>> = HashMap::new();
            for (name, dep) in &cr.deps {
                let dep = match dep {
                    Dep::Workspace(key) => match workspace_above(&cr.dir).and_then(|w| w.get(key).cloned()) {
                        Some(dep) => dep,
                        // Not found in a workspace manifest: leave the name to the general rule.
                        None => continue,
                    },
                    other => other.clone(),
                };
                let target = match dep {
                    Dep::Path(dir) => by_dir.get(dir.as_str()).map(|ident| ident.to_string()),
                    _ => None,
                };
                // Declared twice (say, per target), one in the repository wins.
                let slot = names.entry(name.clone()).or_insert(None);
                *slot = slot.take().or(target);
            }
            // Its own tests, examples and binaries know it by its name.
            let own = cr.ident.split('~').next().unwrap_or(&cr.ident).to_string();
            names.insert(own, Some(cr.ident.clone()));
            rw.declared.insert(cr.ident.clone(), names);
        }

        let fallback = Crate {
            dir: String::new(),
            ident: "crate_root".into(),
            lib: "src/lib.rs".into(),
            bins: Vec::new(),
            deps: Vec::new(),
        };
        for (&(id, path), cr) in rust_files.iter().zip(&owner) {
            let cr = cr.map(|i| &crates[i]).unwrap_or(&fallback);
            let rel = path.strip_prefix(&cr.dir).map(|r| r.trim_start_matches('/')).unwrap_or(path);
            let has_lib = w.by_path.contains_key(&join_path(&cr.dir, &cr.lib));
            let module = module_for(rel, cr, has_lib);
            // Two files can claim one module (`a.rs` and `a/mod.rs`): first by path keeps it.
            rw.mods.entry(module.clone()).or_default().file.get_or_insert(id);
            let mut anc = module.as_str();
            while let Some(p) = parent_of(anc) {
                rw.mods.entry(p.to_string()).or_default();
                anc = p;
            }
            rw.file_mod.insert(id, module);
        }
        for cr in &crates {
            rw.crate_roots.insert(cr.ident.clone(), cr.ident.clone());
        }

        // Module-level items, including those inside inline modules. Files in
        // path order and symbols in declaration order, so that where two
        // definitions compete the same one wins however the index was built.
        let ids: Vec<i64> = rust_files
            .iter()
            .filter_map(|(file, _)| w.ranges.get(file))
            .flat_map(|&(base, count)| base..base + count)
            .collect();
        for &id in &ids {
            let s = &w.sym(id);
            if s.kind == SymKind::Impl {
                continue;
            }
            if s.kind.is_type() {
                rw.type_names.insert(s.name.to_string());
            }
            let module = match s.parent {
                None => rw.file_mod[&s.file].clone(),
                Some(p) if w.sym(p).kind == SymKind::Module => match rw.sym_mod.get(&p) {
                    Some(m) => m.clone(),
                    None => continue,
                },
                Some(_) => continue,
            };
            if s.kind == SymKind::Module {
                let own = format!("{module}::{}", s.name);
                rw.mods.entry(own.clone()).or_default().file.get_or_insert(s.file);
                rw.sym_mod.insert(id, own);
            }
            rw.mods.entry(module).or_default().items.entry(s.name.to_string()).or_default().push(id);
        }

        // `use` declarations, attributed to the file's module.
        for &(file, _) in &rust_files {
            let Some(module) = rw.file_mod.get(&file) else { continue };
            let info = rw.mods.entry(module.clone()).or_default();
            for imp in w.imports_of(file) {
                if imp.name == "*" {
                    info.globs.push(imp.module.to_string());
                } else if !imp.alias.is_empty() {
                    let path =
                        if imp.module.is_empty() { imp.name.to_string() } else { format!("{}::{}", imp.module, imp.name) };
                    info.uses.entry(imp.alias.to_string()).or_insert(path);
                }
            }
        }

        // Impl blocks: which type they extend, and the methods they add to it.
        let mut targets: Vec<(i64, Option<i64>, Option<i64>)> = Vec::new();
        for &id in &ids {
            let s = &w.sym(id);
            if s.kind != SymKind::Impl {
                continue;
            }
            let scopes = rw.scopes(s.parent, s.file);
            let (ty, tr) = s.extra.split_once('|').unwrap_or((&s.extra, ""));
            let find = |path: &str| -> Option<i64> {
                let segs: Vec<&str> = path.split("::").filter(|x| !x.is_empty()).collect();
                scopes.iter().find_map(|m| match rw.resolve_path(m, &segs) {
                    Some(Res::Sym(t)) if w.sym(t).kind.is_type() => Some(t),
                    _ => None,
                })
            };
            targets.push((id, find(ty), if tr.is_empty() { None } else { find(tr) }));
        }
        for &id in &ids {
            if w.sym(id).kind == SymKind::Trait {
                let m = rw.type_methods.entry(id).or_default();
                for (name, kid) in w.children_of(id) {
                    m.entry(name.to_string()).or_insert(kid);
                }
            }
        }
        for &(id, ty, tr) in &targets {
            if let Some(t) = ty {
                rw.impl_target.insert(id, t);
                let m = rw.type_methods.entry(t).or_default();
                for (name, kid) in w.children_of(id) {
                    m.entry(name.to_string()).or_insert(kid);
                }
            }
            if let Some(tr) = tr {
                rw.impl_trait.insert(id, tr);
            }
        }
        // Trait default methods are callable on every implementing type.
        for &(_, ty, tr) in &targets {
            if let (Some(t), Some(tr)) = (ty, tr) {
                let defaults: Vec<(String, i64)> =
                    rw.type_methods.get(&tr).map(|m| m.iter().map(|(k, v)| (k.clone(), *v)).collect()).unwrap_or_default();
                let m = rw.type_methods.entry(t).or_default();
                for (name, id) in defaults {
                    m.entry(name).or_insert(id);
                }
            }
        }
        rw.members.clear();
        rw
    }

    /// Modules to search from a reference: enclosing inline modules, then the file.
    fn scopes(&self, from: Option<i64>, file: i64) -> Vec<String> {
        let mut out: Vec<String> = self
            .w
            .ancestors(from)
            .filter(|(_, s)| s.kind == SymKind::Module)
            .filter_map(|(id, _)| self.sym_mod.get(&id).cloned())
            .collect();
        if let Some(m) = self.file_mod.get(&file) {
            out.push(m.clone());
        }
        out
    }

    /// A binary's `crate::x` usually names a module that this index filed under
    /// the library crate; fall back to it.
    fn canon(&self, path: &str) -> Option<String> {
        if self.mods.contains_key(path) {
            return Some(path.to_string());
        }
        let root = root_of(path);
        let (base, _) = root.split_once('#')?;
        let alt = format!("{base}{}", &path[root.len()..]);
        self.mods.contains_key(&alt).then_some(alt)
    }

    fn resolve_path(&self, from: &str, segs: &[&str]) -> Option<Res> {
        if segs.is_empty() {
            return None;
        }
        let mut cur = match segs[0] {
            "crate" => Res::Mod(root_of(from).to_string()),
            "self" => Res::Mod(from.to_string()),
            "super" => Res::Mod(parent_of(from)?.to_string()),
            first => {
                self.member(from, first).or_else(|| self.crate_named(from, first).map(|r| Res::Mod(r.clone())))?
            }
        };
        for seg in &segs[1..] {
            cur = match cur {
                Res::Mod(m) => match *seg {
                    "super" => Res::Mod(parent_of(&m)?.to_string()),
                    "self" => Res::Mod(m),
                    s => self.member(&m, s)?,
                },
                Res::Sym(id) => match self.type_methods.get(&id).and_then(|t| t.get(*seg)) {
                    Some(&m) => Res::Sym(m),
                    None if self.w.sym(id).kind.is_type() => Res::TypeOnly(id),
                    None => return None,
                },
                Res::TypeOnly(id) => Res::TypeOnly(id),
            };
        }
        Some(cur)
    }

    fn member(&self, module: &str, name: &str) -> Option<Res> {
        let m = self.canon(module)?;
        self.members.get((m.clone(), name.to_string()), || self.member_uncached(&m, name))
    }

    /// Called between files, so the caches stay within their limits.
    pub fn trim(&self) {
        super::trim(&self.visible_cache, super::VISIBLE_CAP);
        super::trim(&self.fields_cache, super::PATH_CAP);
        self.members.trim(super::MEMO_CAP);
    }

    fn member_uncached(&self, m: &str, name: &str) -> Option<Res> {
        let info = &self.mods[m];
        if let Some(ids) = info.items.get(name) {
            let id = ids[0];
            return Some(match self.sym_mod.get(&id) {
                Some(path) => Res::Mod(path.clone()),
                None => Res::Sym(id),
            });
        }
        if let Some(child) = self.canon(&format!("{m}::{name}")) {
            return Some(Res::Mod(child));
        }
        if let Some(path) = info.uses.get(name) {
            let segs: Vec<&str> = path.split("::").collect();
            // A binding that names itself (`use foo::foo`) is not a re-export loop.
            if let Some(r) = self.resolve_path(m, &segs) {
                return Some(r);
            }
        }
        for g in &info.globs {
            let mut segs: Vec<&str> = g.split("::").filter(|s| !s.is_empty()).collect();
            segs.push(name);
            if let Some(r @ (Res::Sym(_) | Res::Mod(_))) = self.resolve_path(m, &segs) {
                return Some(r);
            }
        }
        None
    }

    pub fn import_file(&self, file: i64, imp: &ImportRow) -> Option<i64> {
        let module = self.file_mod.get(&file)?;
        let mut segs: Vec<&str> = imp.module.split("::").filter(|s| !s.is_empty()).collect();
        if imp.name != "*" && !imp.name.is_empty() {
            segs.push(&imp.name);
        }
        match self.resolve_path(module, &segs)? {
            Res::Sym(id) | Res::TypeOnly(id) => Some(self.w.sym(id).file),
            Res::Mod(m) => self.mods.get(&m)?.file,
        }
    }

    /// True when an import that did not resolve names a crate outside the repository.
    pub fn is_outside(&self, file: i64, imp: &ImportRow) -> bool {
        let path = if imp.module.is_empty() { &imp.name } else { &imp.module };
        let first = path.split("::").find(|s| !s.is_empty()).unwrap_or("");
        let from = self.file_mod.get(&file).map(|m| m.as_str()).unwrap_or("");
        !matches!(first, "crate" | "self" | "super" | "") && self.crate_named(from, first).is_none()
    }

    /// The crate that `name` at the head of a path stands for, seen from the
    /// module `from`. The manifest of the crate `from` is in decides where it
    /// speaks of the name; otherwise a crate of that name in the repository.
    fn crate_named(&self, from: &str, name: &str) -> Option<&String> {
        let me = root_of(from).split('#').next().unwrap_or("");
        match self.declared.get(me).and_then(|names| names.get(name)) {
            Some(target) => target.as_ref(),
            None => self.crate_roots.get(name),
        }
    }

    /// A method reachable through `self` or `Self` from inside an impl or trait.
    fn self_member(&self, from: Option<i64>, name: &str) -> Option<i64> {
        let enc = self.w.enclosing(from, |k| matches!(k, SymKind::Impl | SymKind::Trait))?;
        if let Some(m) = self.w.child(enc, name) {
            return Some(m);
        }
        let on = |t: &i64| self.type_methods.get(t).and_then(|m| m.get(name)).copied();
        self.impl_target.get(&enc).and_then(on).or_else(|| self.impl_trait.get(&enc).and_then(on))
    }

    /// Types a file can name: those it defines and those it imports.
    fn visible(&self, file: i64) -> Rc<HashSet<i64>> {
        let Some(module) = self.file_mod.get(&file) else { return Rc::new(HashSet::new()) };
        if let Some(hit) = self.visible_cache.borrow().get(module) {
            return hit.clone();
        }
        let mut set = HashSet::new();
        if let Some(info) = self.mods.get(module) {
            for path in info.uses.values() {
                let segs: Vec<&str> = path.split("::").collect();
                if let Some(Res::Sym(id) | Res::TypeOnly(id)) = self.resolve_path(module, &segs) {
                    set.insert(id);
                }
            }
            for ids in info.items.values() {
                set.extend(ids.iter().copied());
            }
        }
        let set = Rc::new(set);
        self.visible_cache.borrow_mut().insert(module.clone(), set.clone());
        set
    }

    fn resolve_type(&self, scopes: &[String], path: &str) -> Option<i64> {
        let segs: Vec<&str> = path.split("::").filter(|s| !s.is_empty()).collect();
        scopes.iter().find_map(|m| match self.resolve_path(m, &segs) {
            Some(Res::Sym(t)) if self.w.sym(t).kind.is_type() => Some(t),
            _ => None,
        })
    }

    fn fields(&self, ty: i64) -> Rc<HashMap<String, String>> {
        if let Some(hit) = self.fields_cache.borrow().get(&ty) {
            return hit.clone();
        }
        let map: HashMap<String, String> = self.w.sym(ty)
            .extra
            .split(';')
            .filter_map(|f| f.split_once(':'))
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let map = Rc::new(map);
        self.fields_cache.borrow_mut().insert(ty, map.clone());
        map
    }

    fn unresolved(&self, path: &str) -> Typed {
        let last = path.rsplit("::").next().unwrap_or(path);
        if self.type_names.contains(last) { Typed::Unknown } else { Typed::ExternalType }
    }

    fn self_type(&self, from: Option<i64>) -> Option<i64> {
        let enc = self.w.enclosing(from, |k| matches!(k, SymKind::Impl | SymKind::Trait))?;
        match self.impl_target.get(&enc) {
            Some(&t) => Some(t),
            None => (self.w.sym(enc).kind == SymKind::Trait).then_some(enc),
        }
    }

    /// The declared return type of a function or method, as a type symbol.
    fn return_type(&self, func: i64) -> Result<i64, Typed> {
        let f = &self.w.sym(func);
        let Some(path) = f.extra.strip_prefix("->") else { return Err(Typed::Unknown) };
        if path == "Self" {
            return self.self_type(Some(func)).ok_or(Typed::Unknown);
        }
        self.resolve_type(&self.scopes(f.parent, f.file), path).ok_or_else(|| self.unresolved(path))
    }

    /// Types a chain (`self.a.b()`, `@Type.field`, `!Type::new`) by following
    /// declared field and return types. Ok is the type the chain evaluates to.
    fn eval_chain(&self, from: Option<i64>, file: i64, chain: &str) -> Result<i64, Typed> {
        let mut parts = chain.split('.');
        let base = parts.next().unwrap_or("");
        let steps: Vec<&str> = parts.collect();
        // "This type is external" only settles the question when it is the
        // receiver itself. Mid-chain, an external generic (`Vec<T>`, a handle
        // type) can still hand back a repository type, so the result is unknown.
        let at_end = |i: usize, e: Typed| if i == steps.len() { e } else { Typed::Unknown };
        let scopes = self.scopes(from, file);
        let mut ty = self.eval_base(from, &scopes, base).map_err(|e| at_end(0, e))?;
        for (i, step) in steps.iter().enumerate() {
            ty = self.eval_step(ty, step).map_err(|e| at_end(i + 1, e))?;
        }
        Ok(ty)
    }

    fn eval_step(&self, ty: i64, step: &str) -> Result<i64, Typed> {
        if let Some(method) = step.strip_suffix("()") {
            return match self.type_methods.get(&ty).and_then(|m| m.get(method)) {
                Some(&m) => self.return_type(m),
                // Calls that hand back the value they were called on.
                None if IDENTITY.contains(&method) => Ok(ty),
                None => Err(Typed::Unknown),
            };
        }
        let fields = self.fields(ty);
        let Some(path) = fields.get(step) else { return Err(Typed::Unknown) };
        // A field's type is written in the struct's file, so resolve it there.
        let decl = &self.w.sym(ty);
        self.resolve_type(&self.scopes(decl.parent, decl.file), path).ok_or_else(|| self.unresolved(path))
    }

    fn eval_base(&self, from: Option<i64>, scopes: &[String], base: &str) -> Result<i64, Typed> {
        let ty = if base == "self" || base == "@Self" {
            self.self_type(from).ok_or(Typed::Unknown)?
        } else if let Some(path) = base.strip_prefix('@') {
            self.resolve_type(scopes, path).ok_or_else(|| self.unresolved(path))?
        } else if let Some(path) = base.strip_prefix('!') {
            let segs: Vec<&str> = path.split("::").filter(|s| !s.is_empty()).collect();
            if segs.first() == Some(&"Self") {
                match segs.len() {
                    1 => self.self_type(from).ok_or(Typed::Unknown)?,
                    2 => match self.self_member(from, segs[1]) {
                        Some(m) => self.return_type(m)?,
                        // `Self::default()` and friends come from derives.
                        None => self.self_type(from).ok_or(Typed::Unknown)?,
                    },
                    _ => return Err(Typed::Unknown),
                }
            } else {
                let hit = if segs.len() == 1 { self.w.nested(from, segs[0]).map(Res::Sym) } else { None }
                    .or_else(|| scopes.iter().find_map(|m| self.resolve_path(m, &segs)));
                match hit {
                    Some(Res::Sym(id)) if self.w.sym(id).kind.is_type() => id,
                    Some(Res::Sym(id)) => self.return_type(id)?,
                    Some(Res::TypeOnly(t)) => t,
                    _ => return Err(Typed::Unknown),
                }
            }
        } else {
            return Err(Typed::Unknown);
        };
        Ok(ty)
    }

    fn typed_receiver(&self, r: &RefRow) -> Typed {
        match self.eval_chain(r.from, r.file, &r.qual) {
            Ok(ty) => match self.type_methods.get(&ty).and_then(|m| m.get(&r.name)) {
                Some(&m) => Typed::Method(m),
                None => Typed::Unknown,
            },
            Err(t) => t,
        }
    }

    pub fn resolve_ref(&self, r: &RefRow) -> Outcome {
        if r.kind == RefKind::Method {
            if r.qual == "self" {
                if let Some(m) = self.self_member(r.from, &r.name) {
                    return Outcome::Edge(m, Prov::SelfType);
                }
            } else if !r.qual.is_empty() {
                match self.typed_receiver(r) {
                    Typed::Method(m) => return Outcome::Edge(m, Prov::Resolved),
                    // The receiver's type lives outside the repository, so only a
                    // trait the repository implements for outside types can apply.
                    Typed::ExternalType => {
                        let extension = |m: i64| {
                            let parent = self.w.sym(m).parent.unwrap_or(m);
                            !self.impl_target.contains_key(&parent)
                        };
                        return self.by_name(&r.name, Some(&extension), &self.visible(r.file));
                    }
                    Typed::Unknown => {}
                }
            }
            return self.by_name(&r.name, None, &self.visible(r.file));
        }

        let mut segs: Vec<&str> = r.qual.split("::").filter(|s| !s.is_empty()).collect();
        segs.push(&r.name);
        if segs[0] == "Self" {
            if segs.len() == 1 {
                return Outcome::Skip;
            }
            if segs.len() == 2 {
                if let Some(m) = self.self_member(r.from, segs[1]) {
                    return Outcome::Edge(m, Prov::SelfType);
                }
            }
            let enc = self.w.enclosing(r.from, |k| matches!(k, SymKind::Impl | SymKind::Trait));
            return match enc.and_then(|e| self.impl_target.get(&e)) {
                Some(&t) => Outcome::Edge(t, Prov::TypeLevel),
                None => Outcome::External,
            };
        }
        if r.qual.is_empty() {
            if let Some(id) = self.w.nested(r.from, &r.name) {
                return Outcome::Edge(id, Prov::Resolved);
            }
        }
        for m in self.scopes(r.from, r.file) {
            match self.resolve_path(&m, &segs) {
                Some(Res::Sym(id)) => return Outcome::Edge(id, Prov::Resolved),
                Some(Res::TypeOnly(t)) => return Outcome::Edge(t, Prov::TypeLevel),
                Some(Res::Mod(_)) => return Outcome::Skip,
                None => {}
            }
        }
        Outcome::External
    }

    fn by_name(&self, name: &str, only: Option<&dyn Fn(i64) -> bool>, visible: &HashSet<i64>) -> Outcome {
        // A method's owner is the type its impl block extends, when known.
        let owner_of = |m: i64| -> i64 {
            let parent = self.w.sym(m).parent.unwrap_or(m);
            self.impl_target.get(&parent).copied().unwrap_or(parent)
        };
        self.w.by_name(Family::Rust, name, only, &owner_of, visible, &self.owners)
    }
}
