//! Python resolution: dotted imports to files, names through import bindings
//! and package re-exports, `self` through the class and its bases.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use super::*;

#[derive(Clone, Copy)]
enum Bind {
    Module(i64),
    Sym(i64),
}

pub struct PyWorld<'a> {
    w: &'a World,
    /// `a/b/c` for `a/b/c.py`, `a/b` for `a/b/__init__.py` → file id.
    by_mod: HashMap<String, i64>,
    /// Every directory that holds Python files, directly or further down.
    local_dirs: HashSet<String>,
    module_cache: RefCell<HashMap<(String, String), Option<i64>>>,
    names: Memo<(i64, String), Bind>,
    visible_cache: RefCell<HashMap<i64, Rc<HashSet<i64>>>>,
    owners: OwnerCache,
}

impl<'a> PyWorld<'a> {
    pub fn build(w: &'a World) -> PyWorld<'a> {
        let mut by_mod = HashMap::new();
        let loaded = w.loaded.contains(&Family::Python);
        // In path order `a.py` comes before `a/__init__.py`, so where both
        // exist the package wins, as it does in Python.
        for (id, path) in w.files_by_path(|f| loaded && f.lang == Lang::Python) {
            let stem = path.strip_suffix(".py").unwrap_or(path);
            let key = stem.strip_suffix("/__init__").unwrap_or(if stem == "__init__" { "" } else { stem });
            by_mod.insert(key.to_string(), id);
        }
        let mut local_dirs: HashSet<String> = HashSet::new();
        for key in by_mod.keys() {
            let mut dir = dir_of(key);
            while !dir.is_empty() && local_dirs.insert(dir.to_string()) {
                dir = dir_of(dir);
            }
        }
        PyWorld {
            w,
            by_mod,
            local_dirs,
            module_cache: RefCell::new(HashMap::new()),
            names: Memo::new(),
            visible_cache: RefCell::new(HashMap::new()),
            owners: RefCell::new(HashMap::new()),
        }
    }

    fn resolve_module(&self, from_file: i64, dotted: &str) -> Option<i64> {
        let dir = dir_of(&self.w.files[&from_file].path);
        let key = (dir.to_string(), dotted.to_string());
        if let Some(hit) = self.module_cache.borrow().get(&key) {
            return *hit;
        }
        let res = self.resolve_module_uncached(dir, dotted);
        self.module_cache.borrow_mut().insert(key, res);
        res
    }

    /// Called between files, so the caches stay within their limits.
    pub fn trim(&self) {
        super::trim(&self.module_cache, super::PATH_CAP);
        super::trim(&self.visible_cache, super::VISIBLE_CAP);
        self.names.trim(super::MEMO_CAP);
    }

    fn resolve_module_uncached(&self, dir: &str, dotted: &str) -> Option<i64> {
        let dots = dotted.bytes().take_while(|b| *b == b'.').count();
        let rest = dotted[dots..].replace('.', "/");
        if dots > 0 {
            let mut base = dir;
            for _ in 1..dots {
                base = dir_of(base);
            }
            return self.by_mod.get(&join_path(base, &rest)).copied();
        }
        // Absolute import: try each ancestor directory as an import root,
        // outermost first, the way `sys.path` usually points at the repo or `src`.
        let mut roots: Vec<&str> = vec![dir];
        let mut cur = dir;
        while !cur.is_empty() {
            cur = dir_of(cur);
            roots.push(cur);
        }
        for root in roots.iter().rev() {
            for sub in ["", "src", "lib"] {
                if let Some(&f) = self.by_mod.get(&join_path(&join_path(root, sub), &rest)) {
                    return Some(f);
                }
            }
        }
        None
    }

    /// What `name` means at module level in `file`.
    fn lookup(&self, file: i64, name: &str) -> Option<Bind> {
        self.names.get((file, name.to_string()), || self.lookup_uncached(file, name))
    }

    fn lookup_uncached(&self, file: i64, name: &str) -> Option<Bind> {
        if let Some(id) = self.w.top_sym(file, name) {
            return Some(Bind::Sym(id));
        }
        let imports = self.w.imports_of(file);
        for imp in imports.clone().filter(|i| i.alias == name) {
            if imp.name.is_empty() {
                if let Some(f) = self.resolve_module(file, &imp.module) {
                    return Some(Bind::Module(f));
                }
                continue;
            }
            if let Some(b) = self.from_import(file, &imp.module, &imp.name) {
                return Some(b);
            }
        }
        for imp in imports.filter(|i| i.name == "*") {
            if let Some(f) = self.resolve_module(file, &imp.module) {
                if let Some(b) = self.lookup(f, name) {
                    return Some(b);
                }
            }
        }
        None
    }

    /// `from module import name`: a definition, a submodule, or a re-export.
    fn from_import(&self, file: i64, module: &str, name: &str) -> Option<Bind> {
        let sub = if module.ends_with('.') { format!("{module}{name}") } else { format!("{module}.{name}") };
        match self.resolve_module(file, module) {
            Some(f) => {
                if let Some(id) = self.w.top_sym(f, name) {
                    return Some(Bind::Sym(id));
                }
                if let Some(m) = self.resolve_module(file, &sub) {
                    return Some(Bind::Module(m));
                }
                self.lookup(f, name)
            }
            None => self.resolve_module(file, &sub).map(Bind::Module),
        }
    }

    /// True when an import that did not resolve names a package outside the
    /// repository: an absolute import whose first name is neither a module nor
    /// a directory of Python files at any place `file` could import from.
    pub fn is_outside(&self, file: i64, imp: &ImportRow) -> bool {
        if imp.module.starts_with('.') {
            return false;
        }
        let first = imp.module.split('.').next().unwrap_or("");
        if first.is_empty() {
            return false;
        }
        let mut root = dir_of(&self.w.files[&file].path);
        loop {
            for sub in ["", "src", "lib"] {
                let at = join_path(&join_path(root, sub), first);
                if self.by_mod.contains_key(&at) || self.local_dirs.contains(&at) {
                    return false;
                }
            }
            if root.is_empty() {
                return true;
            }
            root = dir_of(root);
        }
    }

    pub fn import_file(&self, file: i64, imp: &ImportRow) -> Option<i64> {
        if imp.name.is_empty() || imp.name == "*" {
            return self.resolve_module(file, &imp.module);
        }
        match self.from_import(file, &imp.module, &imp.name)? {
            Bind::Module(f) => Some(f),
            Bind::Sym(id) => Some(self.w.sym(id).file),
        }
    }

    /// Follows a dotted receiver such as `pkg.mod.Class` from `file`.
    fn walk(&self, file: i64, dotted: &str) -> Option<Bind> {
        if let Some(b) = self.lookup(file, dotted) {
            return Some(b);
        }
        let mut segs = dotted.split('.');
        let mut cur = self.lookup(file, segs.next()?)?;
        for seg in segs {
            cur = match cur {
                Bind::Module(f) => self.lookup(f, seg).or_else(|| {
                    let stem = self.w.files[&f].path.strip_suffix(".py")?;
                    let base = stem.strip_suffix("/__init__")?;
                    self.by_mod.get(&join_path(base, seg)).map(|m| Bind::Module(*m))
                })?,
                Bind::Sym(id) => Bind::Sym(self.w.child(id, seg)?),
            };
        }
        Some(cur)
    }

    fn bases(&self, class: i64) -> Vec<i64> {
        let file = self.w.sym(class).file;
        let Some(list) = self.w.extends.get(&class) else { return Vec::new() };
        list.iter()
            .filter_map(|(qual, name)| {
                let path = if qual.is_empty() { name.clone() } else { format!("{qual}.{name}") };
                match self.walk(file, &path)? {
                    Bind::Sym(id) if id != class && self.w.sym(id).kind == SymKind::Class => Some(id),
                    _ => None,
                }
            })
            .collect()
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
            if let Some(Bind::Sym(id)) = self.lookup(file, &imp.alias) {
                set.insert(id);
            }
        }
        let set = Rc::new(set);
        self.visible_cache.borrow_mut().insert(file, set.clone());
        set
    }

    fn by_name(&self, r: &RefRow) -> Outcome {
        let visible = self.visible(r.file);
        let owner_of = |m: i64| self.w.sym(m).parent.unwrap_or(m);
        self.w.by_name(Family::Python, &r.name, None, &owner_of, &visible, &self.owners)
    }

    pub fn resolve_ref(&self, r: &RefRow) -> Outcome {
        if r.qual.is_empty() {
            if r.kind == RefKind::Method {
                return self.by_name(r);
            }
            if let Some(id) = self.w.nested(r.from, &r.name) {
                return Outcome::Edge(id, Prov::Resolved);
            }
            return match self.lookup(r.file, &r.name) {
                Some(Bind::Sym(id)) => Outcome::Edge(id, Prov::Resolved),
                Some(Bind::Module(_)) => Outcome::Skip,
                None => Outcome::External,
            };
        }
        let class = self.w.enclosing(r.from, |k| k == SymKind::Class);
        match r.qual.as_str() {
            "self" | "cls" => {
                if let Some(m) = class.and_then(|c| self.find_member(c, &r.name, 0)) {
                    return Outcome::Edge(m, Prov::SelfType);
                }
                self.by_name(r)
            }
            "super()" => {
                let hit = class.and_then(|c| self.bases(c).into_iter().find_map(|b| self.find_member(b, &r.name, 0)));
                match hit {
                    Some(m) => Outcome::Edge(m, Prov::SelfType),
                    None => self.by_name(r),
                }
            }
            // A local made by calling something: `x = Thing(); x.go()`. If
            // what was called is a class, the method is looked for on it.
            made if made.ends_with("()") => match self.walk(r.file, &made[..made.len() - 2]) {
                Some(Bind::Sym(id)) if self.w.sym(id).kind == SymKind::Class => match self.find_member(id, &r.name, 0) {
                    Some(m) => Outcome::Edge(m, Prov::SelfType),
                    None => Outcome::Edge(id, Prov::TypeLevel),
                },
                _ => self.by_name(r),
            },
            qual => match self.walk(r.file, qual) {
                Some(Bind::Module(f)) => match self.lookup(f, &r.name) {
                    Some(Bind::Sym(id)) => Outcome::Edge(id, Prov::Resolved),
                    _ => Outcome::External,
                },
                Some(Bind::Sym(id)) if self.w.sym(id).kind == SymKind::Class => {
                    match self.find_member(id, &r.name, 0) {
                        Some(m) => Outcome::Edge(m, Prov::Resolved),
                        None => Outcome::Edge(id, Prov::TypeLevel),
                    }
                }
                _ => self.by_name(r),
            },
        }
    }
}
