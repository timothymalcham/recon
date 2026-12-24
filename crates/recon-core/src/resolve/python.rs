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
    module_cache: RefCell<HashMap<(String, String), Option<i64>>>,
    name_cache: RefCell<HashMap<(i64, String), Option<Bind>>>,
    visible_cache: RefCell<HashMap<i64, Rc<HashSet<i64>>>>,
}

impl<'a> PyWorld<'a> {
    pub fn build(w: &'a World) -> PyWorld<'a> {
        let mut by_mod = HashMap::new();
        for (&id, f) in &w.files {
            if f.lang != Lang::Python {
                continue;
            }
            let stem = f.path.strip_suffix(".py").unwrap_or(&f.path);
            let key = stem.strip_suffix("/__init__").unwrap_or(if stem == "__init__" { "" } else { stem });
            by_mod.insert(key.to_string(), id);
        }
        PyWorld {
            w,
            by_mod,
            module_cache: RefCell::new(HashMap::new()),
            name_cache: RefCell::new(HashMap::new()),
            visible_cache: RefCell::new(HashMap::new()),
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
    fn lookup(&self, file: i64, name: &str, depth: u8) -> Option<Bind> {
        if depth > 6 {
            return None;
        }
        let key = (file, name.to_string());
        if let Some(hit) = self.name_cache.borrow().get(&key) {
            return *hit;
        }
        self.name_cache.borrow_mut().insert(key.clone(), None);
        let res = self.lookup_uncached(file, name, depth);
        self.name_cache.borrow_mut().insert(key, res);
        res
    }

    fn lookup_uncached(&self, file: i64, name: &str, depth: u8) -> Option<Bind> {
        if let Some(id) = self.w.top_sym(file, name) {
            return Some(Bind::Sym(id));
        }
        let imports = self.w.imports.get(&file)?;
        for imp in imports.iter().filter(|i| i.alias == name) {
            if imp.name.is_empty() {
                if let Some(f) = self.resolve_module(file, &imp.module) {
                    return Some(Bind::Module(f));
                }
                continue;
            }
            if let Some(b) = self.from_import(file, &imp.module, &imp.name, depth) {
                return Some(b);
            }
        }
        for imp in imports.iter().filter(|i| i.name == "*") {
            if let Some(f) = self.resolve_module(file, &imp.module) {
                if let Some(b) = self.lookup(f, name, depth + 1) {
                    return Some(b);
                }
            }
        }
        None
    }

    /// `from module import name`: a definition, a submodule, or a re-export.
    fn from_import(&self, file: i64, module: &str, name: &str, depth: u8) -> Option<Bind> {
        let sub = if module.ends_with('.') { format!("{module}{name}") } else { format!("{module}.{name}") };
        match self.resolve_module(file, module) {
            Some(f) => {
                if let Some(id) = self.w.top_sym(f, name) {
                    return Some(Bind::Sym(id));
                }
                if let Some(m) = self.resolve_module(file, &sub) {
                    return Some(Bind::Module(m));
                }
                self.lookup(f, name, depth + 1)
            }
            None => self.resolve_module(file, &sub).map(Bind::Module),
        }
    }

    pub fn import_file(&self, file: i64, imp: &ImportRow) -> Option<i64> {
        if imp.name.is_empty() || imp.name == "*" {
            return self.resolve_module(file, &imp.module);
        }
        match self.from_import(file, &imp.module, &imp.name, 0)? {
            Bind::Module(f) => Some(f),
            Bind::Sym(id) => Some(self.w.syms[&id].file),
        }
    }

    /// Follows a dotted receiver such as `pkg.mod.Class` from `file`.
    fn walk(&self, file: i64, dotted: &str) -> Option<Bind> {
        if let Some(b) = self.lookup(file, dotted, 0) {
            return Some(b);
        }
        let mut segs = dotted.split('.');
        let mut cur = self.lookup(file, segs.next()?, 0)?;
        for seg in segs {
            cur = match cur {
                Bind::Module(f) => self.lookup(f, seg, 0).or_else(|| {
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
        let file = self.w.syms[&class].file;
        let Some(list) = self.w.extends.get(&class) else { return Vec::new() };
        list.iter()
            .filter_map(|(qual, name)| {
                let path = if qual.is_empty() { name.clone() } else { format!("{qual}.{name}") };
                match self.walk(file, &path)? {
                    Bind::Sym(id) if id != class && self.w.syms[&id].kind == SymKind::Class => Some(id),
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
        if let Some(top) = self.w.top.get(&file) {
            set.extend(top.values().flatten().copied());
        }
        for imp in self.w.imports.get(&file).map(|v| v.as_slice()).unwrap_or(&[]) {
            if let Some(Bind::Sym(id)) = self.lookup(file, &imp.alias, 0) {
                set.insert(id);
            }
        }
        let set = Rc::new(set);
        self.visible_cache.borrow_mut().insert(file, set.clone());
        set
    }

    fn by_name(&self, r: &RefRow) -> Outcome {
        let visible = self.visible(r.file);
        let owner_of = |m: i64| self.w.syms[&m].parent.unwrap_or(m);
        self.w.by_name(Family::Python, &r.name, &|_| true, &owner_of, &|o| visible.contains(&o))
    }

    pub fn resolve_ref(&self, r: &RefRow) -> Outcome {
        if r.qual.is_empty() {
            if r.kind == RefKind::Method {
                return self.by_name(r);
            }
            if let Some(id) = self.w.nested(r.from, &r.name) {
                return Outcome::Edge(id, Prov::Resolved);
            }
            return match self.lookup(r.file, &r.name, 0) {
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
            qual => match self.walk(r.file, qual) {
                Some(Bind::Module(f)) => match self.lookup(f, &r.name, 0) {
                    Some(Bind::Sym(id)) => Outcome::Edge(id, Prov::Resolved),
                    _ => Outcome::External,
                },
                Some(Bind::Sym(id)) if self.w.syms[&id].kind == SymKind::Class => {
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
