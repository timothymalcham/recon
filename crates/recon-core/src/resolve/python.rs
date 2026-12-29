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
    /// What a dotted name leads to outside the repository, per file.
    origins: Memo<(i64, String), Origin>,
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
            origins: Memo::new(),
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
        self.origins.trim(super::MEMO_CAP);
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

    /// The class a name stands for: the class itself, or a module-level name
    /// that holds one (`service = Service()`, `Db = Annotated[Session, ...]`).
    fn class_of(&self, file: i64, dotted: &str, depth: u8) -> Option<i64> {
        let Bind::Sym(id) = self.walk(file, dotted)? else { return None };
        let s = self.w.sym(id);
        match s.kind {
            SymKind::Class => Some(id),
            SymKind::Variable if !s.extra.is_empty() && depth < 4 => self.class_of(s.file, s.extra, depth + 1),
            _ => None,
        }
    }

    /// The outside path a name imported into `file` stands for.
    fn outside_path(&self, file: i64, alias: &str) -> Option<String> {
        self.w
            .imports_of(file)
            .filter(|i| i.alias == alias)
            .find(|i| self.import_file(file, i).is_none() && self.is_outside(file, i))
            .map(|i| boundary::import_path(Family::Python, &i))
    }

    /// The library class a class of the repository descends from.
    fn class_origin(&self, class: i64) -> Option<String> {
        let file = self.w.sym(class).file;
        self.w.extends.get(&class)?.iter().find_map(|(qual, name)| {
            let path = if qual.is_empty() { name.clone() } else { format!("{qual}.{name}") };
            match self.origin(file, &path)? {
                Origin::Lib(p) | Origin::Model(p) => Some(p),
            }
        })
    }

    /// What a dotted name in `file` leads to outside the repository.
    fn origin(&self, file: i64, dotted: &str) -> Option<Origin> {
        self.origins.get((file, dotted.to_string()), || self.origin_uncached(file, dotted))
    }

    fn origin_uncached(&self, file: i64, dotted: &str) -> Option<Origin> {
        match self.walk(file, dotted) {
            Some(Bind::Sym(id)) => {
                let s = self.w.sym(id);
                return match s.kind {
                    SymKind::Class => self.class_origin(id).map(Origin::Model),
                    SymKind::Variable if !s.extra.is_empty() => self.origin(s.file, s.extra),
                    _ => None,
                };
            }
            Some(Bind::Module(_)) => return None,
            None => {}
        }
        let (head, rest) = dotted.split_once('.').unwrap_or((dotted, ""));
        // `db.Model`, where `db = SQLAlchemy()` is the repository's own name
        // for something of the library's.
        let held = match self.lookup(file, head) {
            Some(Bind::Sym(id)) if !rest.is_empty() => {
                let s = self.w.sym(id);
                if s.kind != SymKind::Variable || s.extra.is_empty() {
                    return None;
                }
                match self.origin(s.file, s.extra)? {
                    Origin::Lib(p) => Some(p),
                    Origin::Model(_) => return None,
                }
            }
            Some(_) => return None,
            None => None,
        };
        let base = held.or_else(|| self.outside_path(file, head))?;
        Some(Origin::Lib(if rest.is_empty() { base } else { format!("{base}.{rest}") }))
    }

    /// A boundary reached through something made from a library elsewhere:
    /// a model class, a shared object, a typed parameter.
    pub fn door(&self, r: &RefRow) -> Option<Door> {
        if !matches!(r.kind, RefKind::Call | RefKind::Method) || r.qual.is_empty() {
            return None;
        }
        let verb = boundary::PY_MODEL_VERBS.contains(&r.name.as_str());
        let found = |path: &str, outside: bool| {
            boundary::classify(Family::Python, path).map(|(kind, lib)| Door { kind, lib, outside, table: None })
        };
        if matches!(r.qual.as_str(), "self" | "cls" | "super()") {
            // Inside a model or one of its managers: `self.filter(...)`.
            let class = self.w.enclosing(r.from, |k| k == SymKind::Class)?;
            return if verb { found(&self.class_origin(class)?, false) } else { None };
        }
        // (name, whether it was called): `Feed.objects.get()` is three.
        let toks: Vec<(&str, bool)> =
            r.qual.split('.').map(|t| t.strip_suffix("()").map(|b| (b, true)).unwrap_or((t, false))).collect();
        for i in (1..=toks.len()).rev() {
            if toks[..i - 1].iter().any(|t| t.1) {
                continue;
            }
            let name = toks[..i].iter().map(|t| t.0).collect::<Vec<_>>().join(".");
            let Some(origin) = self.origin(r.file, &name) else { continue };
            let mid = &toks[i..];
            return match origin {
                Origin::Lib(mut path) => {
                    for m in mid.iter().map(|t| t.0).chain([r.name.as_str()]) {
                        path.push('.');
                        path.push_str(m);
                    }
                    found(&path, true)
                }
                // Through a manager (`Entry.objects.filter`), or the model
                // asked directly (`entry.save()`).
                Origin::Model(path) if verb || mid.iter().any(|t| !t.1) => found(&path, false),
                Origin::Model(_) => None,
            };
        }
        None
    }

    /// The table a place in the code asks something of, with the library that
    /// makes it one. None when the name does not lead to a model class.
    pub fn table(&self, file: i64, from: Option<i64>, ask: &Ask) -> Option<(String, &'static str)> {
        let database = |path: &str| {
            // A manager or a query set is a model's, and does not say whose.
            let last = path.rsplit('.').next().unwrap_or("");
            if ["Manager", "QuerySet", "Choices", "Field"].iter().any(|w| last.ends_with(w)) {
                return None;
            }
            boundary::classify(Family::Python, path).filter(|(kind, _)| *kind == boundary::Boundary::Database).map(|(_, lib)| lib)
        };
        let of_class = |id: i64| Some((self.w.sym(id).name.to_string(), database(&self.class_origin(id)?)?));
        // The model's own method: what it does is recorded where it does it.
        let own = |id: i64| self.find_member(id, &ask.verb, 0).is_some();
        let toks: Vec<&str> = ask.name.split('.').collect();
        if matches!(toks[0], "self" | "cls" | "super()") {
            let id = self.w.enclosing(from, |k| k == SymKind::Class)?;
            let own = match toks[0] {
                "super()" => self.bases(id).into_iter().any(own),
                _ => toks.len() == 1 && own(id),
            };
            return if own { None } else { of_class(id) };
        }
        for i in (1..=toks.len()).rev() {
            let name = toks[..i].join(".");
            if let Some(id) = self.class_of(file, &name, 0) {
                let direct = i == toks.len();
                let skip = match ask.how {
                    // `Release.STATUSES.items()` is a constant kept on the class.
                    AskHow::Chain if ask.access == 0 => direct || !toks[i].starts_with(|c: char| c.is_ascii_lowercase()),
                    AskHow::Chain => direct && own(id),
                    AskHow::Held => own(id),
                    _ => false,
                };
                return if skip { None } else { of_class(id) };
            }
        }
        // A model of the framework's own: `User.objects`, where `User` is
        // imported from Django or got from `get_user_model()`.
        let given = ask.how == AskHow::Passed;
        let at = toks.iter().position(|t| *t == "objects").or(given.then_some(toks.len())).filter(|&i| i > 0)?;
        match self.origin(file, &toks[..at].join("."))? {
            Origin::Lib(path) if path.starts_with("django.") && (!given || path.contains(".models.") || path.ends_with("get_user_model")) => Some((toks[at - 1].to_string(), "django.db")),
            _ => None,
        }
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
            made if made.ends_with("()") => match self.class_of(r.file, &made[..made.len() - 2], 0) {
                Some(id) => match self.find_member(id, &r.name, 0) {
                    Some(m) => Outcome::Edge(m, Prov::SelfType),
                    None => Outcome::Edge(id, Prov::TypeLevel),
                },
                None => self.by_name(r),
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
                // A module-level name that holds an instance: `service =
                // Service()`, then `service.run()` anywhere that imports it.
                Some(Bind::Sym(id)) if self.w.sym(id).kind == SymKind::Variable => {
                    let s = self.w.sym(id);
                    let class = (!s.extra.is_empty()).then(|| self.class_of(s.file, s.extra, 0)).flatten();
                    match class.and_then(|c| self.find_member(c, &r.name, 0)) {
                        Some(m) => Outcome::Edge(m, Prov::SelfType),
                        None => self.by_name(r),
                    }
                }
                _ => self.by_name(r),
            },
        }
    }
}
