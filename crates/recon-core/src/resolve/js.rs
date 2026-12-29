//! TypeScript / JavaScript resolution: module specifiers to files (relative
//! paths, tsconfig `paths`, workspace packages), then names through import
//! bindings and re-exports.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use super::*;

const EXTS: &[&str] = &["ts", "tsx", "js", "jsx", "mts", "cts", "mjs", "cjs"];

#[derive(Clone, Copy)]
enum Bind {
    /// `import * as ns` or a CommonJS module object.
    Namespace(i64),
    Sym(i64),
}

#[derive(Default)]
struct TsConfig {
    /// (prefix, suffix, targets) for each `paths` pattern; targets are repo-relative.
    paths: Vec<(String, String, Vec<String>)>,
    base_url: Option<String>,
}

struct Package {
    dir: String,
    entries: Vec<String>,
}

pub struct JsWorld<'a> {
    w: &'a World,
    root: PathBuf,
    packages: HashMap<String, Package>,
    tsconfig_cache: RefCell<HashMap<String, Option<Rc<TsConfig>>>>,
    spec_cache: RefCell<HashMap<(String, String), Option<i64>>>,
    exports: Memo<(i64, String), i64>,
    /// What a file-level name leads to outside the repository, per file.
    origins: Memo<(i64, String), Origin>,
    /// Some package.json in the repository depends on Prisma.
    prisma: bool,
    visible_cache: RefCell<HashMap<i64, Rc<HashSet<i64>>>>,
    owners: OwnerCache,
}

/// Removes `//` and `/* */` comments and trailing commas so tsconfig files parse
/// as plain JSON.
fn strip_jsonc(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    let mut in_str = false;
    while i < b.len() {
        let c = b[i];
        if in_str {
            out.push(c as char);
            if c == b'\\' && i + 1 < b.len() {
                out.push(b[i + 1] as char);
                i += 1;
            } else if c == b'"' {
                in_str = false;
            }
        } else if c == b'"' {
            in_str = true;
            out.push('"');
        } else if c == b'/' && b.get(i + 1) == Some(&b'/') {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            continue;
        } else if c == b'/' && b.get(i + 1) == Some(&b'*') {
            i += 2;
            while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                i += 1;
            }
            i += 2;
            continue;
        } else if c == b',' {
            let next = b[i + 1..].iter().find(|x| !x.is_ascii_whitespace());
            if !matches!(next, Some(b'}') | Some(b']')) {
                out.push(',');
            }
        } else if c.is_ascii() {
            out.push(c as char);
        } else {
            // Non-ASCII outside strings does not occur in valid JSON; skip it.
        }
        i += 1;
    }
    out
}

fn read_json(path: &Path) -> Option<serde_json::Value> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok().or_else(|| serde_json::from_str(&strip_jsonc(&text)).ok())
}

impl<'a> JsWorld<'a> {
    pub fn build(w: &'a World, root: &Path) -> JsWorld<'a> {
        // Workspace packages: every ancestor directory of a JS file that has a
        // package.json with a name.
        let mut dirs: HashSet<&str> = HashSet::new();
        let loaded = w.loaded.contains(&Family::Js);
        for f in w.files.values().filter(|f| loaded && f.lang.family() == Family::Js) {
            let mut d = dir_of(&f.path);
            while dirs.insert(d) && !d.is_empty() {
                d = dir_of(d);
            }
        }
        // Where two packages carry one name, the one nearest the root keeps it.
        let mut dirs: Vec<&str> = dirs.into_iter().collect();
        dirs.sort_unstable_by_key(|d| (if d.is_empty() { 0 } else { 1 + d.matches('/').count() }, *d));
        let mut packages: HashMap<String, Package> = HashMap::new();
        let mut prisma = false;
        for dir in dirs {
            let Some(json) = read_json(&root.join(dir).join("package.json")) else { continue };
            prisma |= ["dependencies", "devDependencies", "peerDependencies"]
                .iter()
                .filter_map(|k| json.get(k)?.as_object())
                .any(|deps| deps.contains_key("@prisma/client") || deps.contains_key("prisma"));
            let Some(name) = json.get("name").and_then(|n| n.as_str()) else { continue };
            let mut entries = Vec::new();
            for key in ["source", "types", "module", "main"] {
                if let Some(v) = json.get(key).and_then(|v| v.as_str()) {
                    entries.push(v.trim_start_matches("./").to_string());
                }
            }
            packages.entry(name.to_string()).or_insert(Package { dir: dir.to_string(), entries });
        }
        JsWorld {
            w,
            root: root.to_path_buf(),
            packages,
            tsconfig_cache: RefCell::new(HashMap::new()),
            spec_cache: RefCell::new(HashMap::new()),
            exports: Memo::new(),
            origins: Memo::new(),
            prisma,
            visible_cache: RefCell::new(HashMap::new()),
            owners: RefCell::new(HashMap::new()),
        }
    }

    /// A repo-relative path with or without an extension → an indexed file.
    fn try_file(&self, base: &str) -> Option<i64> {
        let base = norm_path(base)?;
        if let Some(&f) = self.w.by_path.get(&base) {
            return Some(f);
        }
        // TypeScript sources are imported with the extension of their output.
        let stem = [".js", ".jsx", ".mjs", ".cjs"].iter().find_map(|e| base.strip_suffix(e)).unwrap_or(&base);
        for ext in EXTS {
            if let Some(&f) = self.w.by_path.get(&format!("{stem}.{ext}")) {
                return Some(f);
            }
        }
        for ext in EXTS {
            if let Some(&f) = self.w.by_path.get(&format!("{base}/index.{ext}")) {
                return Some(f);
            }
        }
        None
    }

    /// The nearest tsconfig.json or jsconfig.json at or above `dir`.
    fn tsconfig(&self, dir: &str) -> Option<Rc<TsConfig>> {
        if let Some(hit) = self.tsconfig_cache.borrow().get(dir) {
            return hit.clone();
        }
        let mut found = None;
        for name in ["tsconfig.json", "jsconfig.json"] {
            if let Some(cfg) = self.load_tsconfig(&join_path(dir, name), 0) {
                found = Some(Rc::new(cfg));
                break;
            }
        }
        if found.is_none() && !dir.is_empty() {
            found = self.tsconfig(dir_of(dir));
        }
        self.tsconfig_cache.borrow_mut().insert(dir.to_string(), found.clone());
        found
    }

    fn load_tsconfig(&self, rel: &str, depth: u8) -> Option<TsConfig> {
        let json = read_json(&self.root.join(rel))?;
        let dir = dir_of(rel);
        let mut cfg = TsConfig::default();
        if depth < 4 {
            if let Some(ext) = json.get("extends").and_then(|e| e.as_str()) {
                if ext.starts_with('.') {
                    let mut target = join_path(dir, ext);
                    if !target.ends_with(".json") {
                        target.push_str(".json");
                    }
                    if let Some(parent) = norm_path(&target).and_then(|t| self.load_tsconfig(&t, depth + 1)) {
                        cfg = parent;
                    }
                }
            }
        }
        let opts = json.get("compilerOptions");
        let base = opts.and_then(|o| o.get("baseUrl")).and_then(|b| b.as_str());
        if let Some(b) = base {
            cfg.base_url = norm_path(&join_path(dir, b));
        }
        if let Some(paths) = opts.and_then(|o| o.get("paths")).and_then(|p| p.as_object()) {
            let anchor = base.and_then(|b| norm_path(&join_path(dir, b))).unwrap_or_else(|| dir.to_string());
            cfg.paths.clear();
            for (pattern, targets) in paths {
                let (prefix, suffix) = pattern.split_once('*').unwrap_or((pattern, "\0"));
                let targets = targets
                    .as_array()
                    .map(|a| a.iter().filter_map(|t| t.as_str()).map(|t| join_path(&anchor, t)).collect())
                    .unwrap_or_default();
                cfg.paths.push((prefix.to_string(), suffix.to_string(), targets));
            }
            // Longest prefix wins, as in TypeScript.
            cfg.paths.sort_by_key(|p| std::cmp::Reverse(p.0.len()));
        }
        Some(cfg)
    }

    fn resolve_spec(&self, from_file: i64, spec: &str) -> Option<i64> {
        let dir = dir_of(&self.w.files[&from_file].path);
        let key = (dir.to_string(), spec.to_string());
        if let Some(hit) = self.spec_cache.borrow().get(&key) {
            return *hit;
        }
        let res = self.resolve_spec_uncached(dir, spec);
        self.spec_cache.borrow_mut().insert(key, res);
        res
    }

    /// Called between files, so the caches stay within their limits.
    pub fn trim(&self) {
        super::trim(&self.spec_cache, super::PATH_CAP);
        super::trim(&self.visible_cache, super::VISIBLE_CAP);
        self.exports.trim(super::MEMO_CAP);
        self.origins.trim(super::MEMO_CAP);
    }

    fn resolve_spec_uncached(&self, dir: &str, spec: &str) -> Option<i64> {
        if spec.starts_with('.') {
            return self.try_file(&join_path(dir, spec));
        }
        if let Some(cfg) = self.tsconfig(dir) {
            for (prefix, suffix, targets) in &cfg.paths {
                let star = if suffix == "\0" {
                    if spec == prefix { Some("") } else { None }
                } else {
                    spec.strip_prefix(prefix.as_str()).and_then(|r| r.strip_suffix(suffix.as_str()))
                };
                let Some(star) = star else { continue };
                for t in targets {
                    if let Some(f) = self.try_file(&t.replace('*', star)) {
                        return Some(f);
                    }
                }
            }
            if let Some(base) = &cfg.base_url {
                if let Some(f) = self.try_file(&join_path(base, spec)) {
                    return Some(f);
                }
            }
        }
        // Workspace package: longest package name that prefixes the specifier.
        let mut name = spec;
        loop {
            if let Some(pkg) = self.packages.get(name) {
                let sub = spec[name.len()..].trim_start_matches('/');
                if sub.is_empty() {
                    for e in &pkg.entries {
                        let src = e.replacen("dist/", "src/", 1).replacen("lib/", "src/", 1).replacen("build/", "src/", 1);
                        for cand in [src.as_str(), e.as_str()] {
                            if let Some(f) = self.try_file(&join_path(&pkg.dir, cand)) {
                                return Some(f);
                            }
                        }
                    }
                    for cand in ["src/index", "index", "src/main", "lib/index"] {
                        if let Some(f) = self.try_file(&join_path(&pkg.dir, cand)) {
                            return Some(f);
                        }
                    }
                } else {
                    for base in ["", "src"] {
                        if let Some(f) = self.try_file(&join_path(&join_path(&pkg.dir, base), sub)) {
                            return Some(f);
                        }
                    }
                }
                return None;
            }
            match name.rfind('/') {
                Some(i) => name = &name[..i],
                None => break,
            }
        }
        // Conventional root aliases when no tsconfig declares them.
        if let Some(rest) = spec.strip_prefix("@/").or_else(|| spec.strip_prefix("~/")) {
            let mut d = dir;
            loop {
                for base in ["src", ""] {
                    if let Some(f) = self.try_file(&join_path(&join_path(d, base), rest)) {
                        return Some(f);
                    }
                }
                if d.is_empty() {
                    break;
                }
                d = dir_of(d);
            }
        }
        None
    }

    /// The symbol a file exports under `name`, following re-exports.
    fn resolve_export(&self, file: i64, name: &str) -> Option<i64> {
        self.exports.get((file, name.to_string()), || self.resolve_export_uncached(file, name))
    }

    fn resolve_export_uncached(&self, file: i64, name: &str) -> Option<i64> {
        let w = self.w;
        if name == "default" {
            if let Some(id) = w.top_ids(file).filter(|id| w.sym(*id).flags & F_DEFAULT != 0).min() {
                return Some(id);
            }
        } else if let Some(id) = w.top_named(file, name).find(|id| w.sym(*id).flags & F_EXPORTED != 0) {
            return Some(id);
        }
        for imp in w.imports_of(file).filter(|i| i.flags & I_REEXPORT != 0) {
            if imp.module.is_empty() {
                // `export { local as name }` or `export default local`.
                if imp.alias == name {
                    if let Some(id) = w.top_sym(file, &imp.name) {
                        return Some(id);
                    }
                    if let Some(Bind::Sym(id)) = self.binding(file, &imp.name) {
                        return Some(id);
                    }
                }
                continue;
            }
            if imp.name == "*" {
                if imp.alias.is_empty() && name != "default" {
                    if let Some(f) = self.resolve_spec(file, &imp.module) {
                        if let Some(id) = self.resolve_export(f, name) {
                            return Some(id);
                        }
                    }
                }
            } else if imp.alias == name {
                if let Some(f) = self.resolve_spec(file, &imp.module) {
                    if let Some(id) = self.resolve_export(f, &imp.name) {
                        return Some(id);
                    }
                }
            }
        }
        // CommonJS and loosely-exported files: accept an unexported top-level name.
        if name != "default" { w.top_sym(file, name) } else { None }
    }

    /// What a locally bound import name refers to.
    fn binding(&self, file: i64, local: &str) -> Option<Bind> {
        for imp in self.w.imports_of(file).filter(|i| i.alias == local && i.flags & I_REEXPORT == 0 && !i.module.is_empty()) {
            let Some(f) = self.resolve_spec(file, &imp.module) else { continue };
            return match imp.name {
                "*" => Some(Bind::Namespace(f)),
                "default" => Some(self.resolve_export(f, "default").map(Bind::Sym).unwrap_or(Bind::Namespace(f))),
                n => self.resolve_export(f, n).map(Bind::Sym),
            };
        }
        None
    }

    /// True when a specifier that did not resolve names a package outside the
    /// repository rather than a relative path, an alias, or a workspace package.
    pub fn is_outside(&self, imp: &ImportRow) -> bool {
        let spec = imp.module;
        if spec.is_empty() || spec.starts_with(['.', '/', '#', '~']) || spec.starts_with("@/") {
            return false;
        }
        let mut name = spec;
        loop {
            if self.packages.contains_key(name) {
                return false;
            }
            match name.rfind('/') {
                Some(i) => name = &name[..i],
                None => return true,
            }
        }
    }

    pub fn import_file(&self, file: i64, imp: &ImportRow) -> Option<i64> {
        if imp.module.is_empty() { None } else { self.resolve_spec(file, &imp.module) }
    }

    /// A bare name: nested declaration, file-level declaration, or import.
    fn in_scope(&self, from: Option<i64>, file: i64, name: &str) -> Option<Bind> {
        self.w
            .nested(from, name)
            .or_else(|| self.w.top_sym(file, name))
            .map(Bind::Sym)
            .or_else(|| self.binding(file, name))
    }

    /// What a symbol of the repository leads to outside it: a value made from
    /// a library's class or function, or a class that extends a library's.
    fn sym_origin(&self, id: i64) -> Option<Origin> {
        let s = self.w.sym(id);
        match s.kind {
            SymKind::Variable if !s.extra.is_empty() => {
                let head = s.extra.split('.').next().unwrap_or("");
                self.origin(s.file, None, head).or_else(|| {
                    // Prisma writes its client into the repository when it is
                    // set up, and a checkout does not have it: the import of
                    // `PrismaClient` then leads nowhere.
                    let missing = head == "PrismaClient"
                        && self.w.imports_of(s.file).any(|i| i.alias == head && self.resolve_spec(s.file, i.module).is_none());
                    missing.then(|| Origin::Lib("@prisma/client".to_string()))
                })
            }
            SymKind::Class => self.w.extends.get(&id)?.iter().filter(|(qual, _)| qual.is_empty()).find_map(|(_, name)| {
                match self.origin(s.file, s.parent, name)? {
                    Origin::Lib(m) | Origin::Model(m) => Some(Origin::Model(m)),
                }
            }),
            _ => None,
        }
    }

    /// What a bare name leads to outside the repository.
    fn origin(&self, file: i64, from: Option<i64>, name: &str) -> Option<Origin> {
        if let Some(id) = self.w.nested(from, name) {
            return self.sym_origin(id);
        }
        self.origins.get((file, name.to_string()), || {
            match self.w.top_sym(file, name).map(Bind::Sym).or_else(|| self.binding(file, name)) {
                Some(Bind::Sym(id)) => self.sym_origin(id),
                Some(Bind::Namespace(_)) => None,
                None => self
                    .w
                    .imports_of(file)
                    .filter(|i| i.alias == name && i.flags & I_REEXPORT == 0 && !i.module.is_empty())
                    .find(|i| self.resolve_spec(file, i.module).is_none() && self.is_outside(i))
                    .map(|i| Origin::Lib(i.module.to_string())),
            }
        })
    }

    /// A boundary reached through something made from a library elsewhere, a
    /// handler's reply, or a Prisma query. `matched` says the call was already
    /// matched by name to a method of the repository.
    pub fn door(&self, r: &RefRow, matched: bool) -> Option<Door> {
        if !matches!(r.kind, RefKind::Call | RefKind::Method | RefKind::New) || r.qual.is_empty() {
            return None;
        }
        let name = r.name.as_str();
        if r.qual == "$reply()" {
            return boundary::REPLIES.contains(&name).then_some(Door { kind: Boundary::Response, lib: "http", outside: true, table: None });
        }
        let toks: Vec<&str> = r.qual.split('.').map(|t| t.trim_end_matches('?').trim_end_matches("()")).collect();
        let deep = toks.len() >= if toks[0] == "this" { 3 } else { 2 };
        // `prisma.booking.findMany()` asks for `Booking`: the client names
        // each model as the schema does, with a small first letter.
        let model = toks.last().filter(|m| deep && !m.starts_with('$') && !m.to_ascii_lowercase().contains("prisma"));
        let asks = boundary::PRISMA_ONLY.contains(&name) || (boundary::PRISMA_SHARED.contains(&name) && !name.starts_with('$'));
        let of_prisma = || {
            let mut letters = model.filter(|_| asks)?.chars();
            let first = letters.next()?.to_ascii_uppercase();
            Some((format!("{first}{}", letters.as_str()), boundary::js_access(name)))
        };
        // `User.findAll()`, on a class that is a model or a name that holds one.
        let of_class = || {
            let named = toks.len() == 1 && toks[0].starts_with(|c: char| c.is_ascii_uppercase()) && boundary::JS_MODEL_VERBS.contains(&name);
            let ours = named && !self.w.imports_of(r.file).any(|i| i.alias == toks[0] && self.resolve_spec(r.file, i.module).is_none());
            ours.then(|| (toks[0].to_string(), boundary::js_access(name)))
        };
        let found = |module: &str, outside: bool| {
            boundary::classify(Family::Js, module).map(|(kind, lib)| {
                let table = match kind {
                    Boundary::Database if lib == "@prisma/client" || lib == "prisma" => of_prisma(),
                    Boundary::Database => of_class(),
                    _ => None,
                };
                Door { kind, lib, outside, table }
            })
        };
        if !matches!(toks[0], "this" | "super") {
            match self.origin(r.file, r.from, toks[0]) {
                // A library that is not a boundary is still not Prisma.
                Some(Origin::Lib(module)) => return found(&module, true),
                Some(Origin::Model(module)) => {
                    return if toks.len() == 1 && boundary::JS_MODEL_VERBS.contains(&name) { found(&module, false) } else { None };
                }
                None => {}
            }
        }
        // Prisma is reached through whatever the client was stored in, so
        // its queries are known by their shape, `<client>.<model>.<query>()`,
        // in a repository that depends on Prisma.
        if !self.prisma || r.kind != RefKind::Method || !deep {
            return None;
        }
        // A transaction hands its work a client of its own, always called `tx`.
        let named = toks.iter().any(|t| t.to_ascii_lowercase().contains("prisma")) || toks[toks.len() - 2] == "tx";
        let query = boundary::PRISMA_ONLY.contains(&name) || name.starts_with("$queryRaw") || name.starts_with("$executeRaw");
        let door = Door { kind: Boundary::Database, lib: "prisma", outside: named, table: of_prisma() };
        if named && (query || boundary::PRISMA_SHARED.contains(&name)) {
            return Some(door);
        }
        // `this.deps.bookingRepository.findMany()` has the shape of a query and
        // is the repository's own code, one step before the query.
        let last = toks[toks.len() - 1].to_ascii_lowercase();
        let wrapper = ["repository", "repo", "service", "store", "dao"].iter().any(|w| last.ends_with(w));
        // Without the client's name in sight, a method of the repository
        // that matched is taken at its word.
        (query && !matched && !wrapper).then_some(door)
    }

    fn bases(&self, class: i64) -> Vec<i64> {
        let s = &self.w.sym(class);
        let Some(list) = self.w.extends.get(&class) else { return Vec::new() };
        list.iter()
            .filter(|(qual, _)| qual.is_empty())
            .filter_map(|(_, name)| match self.in_scope(s.parent, s.file, name)? {
                Bind::Sym(id) if id != class => Some(id),
                _ => None,
            })
            .collect()
    }

    /// The class of the repository kept in `this.<field>`, from the type
    /// written for the field in the class or in one it extends.
    fn field_class(&self, class: i64, field: &str, depth: u8) -> Option<i64> {
        let s = self.w.sym(class);
        let written = s.extra.split(';').filter_map(|p| p.split_once(':')).find(|(name, _)| *name == field);
        if let Some((_, ty)) = written {
            return match self.in_scope(s.parent, s.file, ty)? {
                Bind::Sym(id) if self.w.sym(id).kind == SymKind::Class => Some(id),
                _ => None,
            };
        }
        if depth >= 4 {
            return None;
        }
        self.bases(class).into_iter().find_map(|b| self.field_class(b, field, depth + 1))
    }

    fn find_member(&self, class: i64, name: &str, depth: u8) -> Option<i64> {
        if depth > 8 {
            return None;
        }
        self.w.child(class, name).or_else(|| self.bases(class).into_iter().find_map(|b| self.find_member(b, name, depth + 1)))
    }

    fn visible(&self, file: i64) -> Rc<HashSet<i64>> {
        if let Some(hit) = self.visible_cache.borrow().get(&file) {
            return hit.clone();
        }
        let mut set = HashSet::new();
        set.extend(self.w.top_ids(file));
        for imp in self.w.imports_of(file) {
            if let Some(Bind::Sym(id)) = self.binding(file, &imp.alias) {
                set.insert(id);
            }
        }
        let set = Rc::new(set);
        self.visible_cache.borrow_mut().insert(file, set.clone());
        set
    }

    fn by_name(&self, r: &RefRow) -> Outcome {
        if r.kind != RefKind::Method {
            return Outcome::External;
        }
        let visible = self.visible(r.file);
        let owner_of = |m: i64| self.w.sym(m).parent.unwrap_or(m);
        self.w.by_name(Family::Js, &r.name, None, &owner_of, &visible, &self.owners)
    }

    pub fn resolve_ref(&self, r: &RefRow) -> Outcome {
        let w = self.w;
        if r.qual.is_empty() {
            if r.kind == RefKind::Method {
                return self.by_name(r);
            }
            return match self.in_scope(r.from, r.file, &r.name) {
                Some(Bind::Sym(id)) => Outcome::Edge(id, Prov::Resolved),
                Some(Bind::Namespace(_)) => Outcome::Skip,
                None => Outcome::External,
            };
        }
        let class = w.enclosing(r.from, |k| k == SymKind::Class);
        let qual = r.qual.trim_end_matches('?');
        match qual {
            "this" => match class.and_then(|c| self.find_member(c, &r.name, 0)) {
                Some(m) => Outcome::Edge(m, Prov::SelfType),
                None => self.by_name(r),
            },
            "super" => {
                let hit = class.and_then(|c| self.bases(c).into_iter().find_map(|b| self.find_member(b, &r.name, 0)));
                match hit {
                    Some(m) => Outcome::Edge(m, Prov::SelfType),
                    None => self.by_name(r),
                }
            }
            // A local made with `new`: `const x = new Thing(); x.go()`.
            made if made.ends_with("()") => match self.in_scope(r.from, r.file, &made[..made.len() - 2]) {
                Some(Bind::Sym(id)) if w.sym(id).kind == SymKind::Class => match self.find_member(id, &r.name, 0) {
                    Some(m) => Outcome::Edge(m, Prov::SelfType),
                    None => Outcome::Edge(id, Prov::TypeLevel),
                },
                _ => self.by_name(r),
            },
            // A method of what the class was given: `this.users.create()`,
            // where the constructor says `private users: UsersService`.
            q if q.strip_prefix("this.").is_some_and(|f| !f.contains('.')) => {
                match class.and_then(|c| self.field_class(c, &q[5..], 0)) {
                    Some(held) => match self.find_member(held, &r.name, 0) {
                        Some(m) => Outcome::Edge(m, Prov::SelfType),
                        None => Outcome::Edge(held, Prov::TypeLevel),
                    },
                    None => self.by_name(r),
                }
            }
            q if !q.contains('.') => match self.in_scope(r.from, r.file, q) {
                Some(Bind::Namespace(f)) => match self.resolve_export(f, &r.name) {
                    Some(id) => Outcome::Edge(id, Prov::Resolved),
                    None => Outcome::External,
                },
                Some(Bind::Sym(id)) => {
                    let s = &w.sym(id);
                    // A name that holds an instance: `export const users =
                    // new UserService()`, then `users.create()` elsewhere.
                    let held = (s.kind == SymKind::Variable && !s.extra.is_empty() && !s.extra.contains('.'))
                        .then(|| self.in_scope(s.parent, s.file, s.extra))
                        .flatten();
                    if let Some(Bind::Sym(class)) = held
                        && w.sym(class).kind == SymKind::Class
                        && let Some(m) = self.find_member(class, &r.name, 0)
                    {
                        return Outcome::Edge(m, Prov::SelfType);
                    }
                    if matches!(s.kind, SymKind::Class | SymKind::Module | SymKind::Enum) {
                        match self.find_member(id, &r.name, 0) {
                            Some(m) => Outcome::Edge(m, Prov::Resolved),
                            None => Outcome::Edge(id, Prov::TypeLevel),
                        }
                    } else if s.file != r.file {
                        // A member of an imported value (`api.fetchUser()`): the
                        // dependency on the value is certain, the member is not.
                        Outcome::Edge(id, Prov::TypeLevel)
                    } else {
                        self.by_name(r)
                    }
                }
                None => self.by_name(r),
            },
            _ => self.by_name(r),
        }
    }
}
