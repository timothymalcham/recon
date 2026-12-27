//! Routes: the URLs a program answers, and the function behind each.
//!
//! Two sources. Code that declares routes (Django's `urlpatterns`, FastAPI
//! and Flask decorators, Express-style `app.get`) leaves facts in the index
//! as each file is parsed; here they are joined into whole paths, through
//! includes, mounts and router prefixes, and each handler is looked for among
//! the symbols. A Next.js app declares nothing: its routes are where its
//! files are.
//!
//! Everything here is read from what was written down. A route built at run
//! time, in a loop or from a variable, is not found, and none is invented.

use std::collections::HashMap;

use anyhow::Result;
use rusqlite::params;

use crate::model::*;
use crate::project::{Files, dir_of, join};
use crate::store::Store;

/// A route, ready to be listed as an entry point.
pub struct Found {
    /// `GET /users/{id}`, or the path alone when no method is known.
    pub name: String,
    /// The handler's file, or the file that declares the route when the
    /// handler could not be found.
    pub file: i64,
    pub sym: Option<i64>,
    /// Where the route is declared: `urls.py:12`, or the Next.js file that makes it.
    pub detail: String,
}

struct Fact {
    kind: RouteKind,
    method: String,
    path: String,
    target: String,
    owner: String,
    sym: Option<i64>,
    line: u32,
}

struct Source {
    path: String,
    lang: Lang,
    facts: Vec<Fact>,
    /// The prefix each router in the file was made with or mounted under here.
    prefixes: HashMap<String, String>,
}

/// The most ways one file's routes are listed when it is mounted in several places.
const MOST_MOUNTS: usize = 4;

/// Joins two pieces of a path without doubling or dropping the slash between them.
fn glue(a: &str, b: &str) -> String {
    match (a.ends_with('/'), b.starts_with('/')) {
        (true, true) => format!("{a}{}", &b[1..]),
        _ => format!("{a}{b}"),
    }
}

fn whole(path: &str) -> String {
    if path.starts_with('/') { path.to_string() } else { format!("/{path}") }
}

/// A relative JavaScript import → the file it names: `../controllers/users`
/// from `src/routes/users.ts` is `src/controllers/users.ts`.
fn js_file(files: &Files, from: &str, spec: &str) -> Option<i64> {
    let mut parts: Vec<&str> = dir_of(from).split('/').filter(|p| !p.is_empty()).collect();
    for seg in spec.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            s => parts.push(s),
        }
    }
    files.js("", &parts.join("/"))
}

/// A Python module as an import names it → its file. A relative module is
/// taken from the importing file's folder; an absolute one is tried from
/// that folder and each one above it, nearest first, since the index does
/// not know where the project's import root is.
fn py_file(files: &Files, from: &str, module: &str) -> Option<i64> {
    let dots = module.len() - module.trim_start_matches('.').len();
    let rel = module[dots..].replace('.', "/");
    let at = |base: &str| -> Option<i64> {
        if rel.is_empty() {
            return files.id(&join(base, "__init__.py"));
        }
        let stem = join(base, &rel);
        files.id(&format!("{stem}.py")).or_else(|| files.id(&format!("{stem}/__init__.py")))
    };
    let mut base = dir_of(from);
    if dots > 0 {
        for _ in 1..dots {
            base = dir_of(base);
        }
        return at(base);
    }
    loop {
        if let Some(found) = at(base).or_else(|| at(&join(base, "src"))) {
            return Some(found);
        }
        if base.is_empty() {
            return None;
        }
        base = dir_of(base);
    }
}

/// The file an import brings in, and whether the imported name is that
/// file itself (`from . import views`) or something inside it.
fn import_file(files: &Files, from: (&str, Lang), imp: &Import) -> Option<(i64, bool)> {
    let (path, lang) = from;
    match lang.family() {
        Family::Python => {
            let named = !imp.name.is_empty() && imp.name != "*";
            if named {
                let sep = if imp.module.ends_with('.') || imp.module.is_empty() { "" } else { "." };
                if let Some(file) = py_file(files, path, &format!("{}{sep}{}", imp.module, imp.name)) {
                    return Some((file, true));
                }
            }
            py_file(files, path, &imp.module).map(|file| (file, !named))
        }
        Family::Js => {
            let relative = imp.module.starts_with('.');
            let file = relative.then(|| js_file(files, path, &imp.module)).flatten()?;
            Some((file, matches!(imp.name.as_str(), "*" | "")))
        }
        Family::Rust => None,
    }
}

/// The import a dotted name starts with: `views` in `views.index`, or
/// `blog.views` when the file says `import blog.views`.
fn import_for<'a>(imports: &'a [Import], name: &str) -> Option<(&'a Import, usize)> {
    imports
        .iter()
        .filter(|i| !i.alias.is_empty() && i.flags & I_REEXPORT == 0)
        .filter(|i| name == i.alias || name.strip_prefix(i.alias.as_str()).is_some_and(|rest| rest.starts_with('.')))
        .max_by_key(|i| i.alias.len())
        .map(|i| (i, i.alias.split('.').count()))
}

/// A symbol of a file by name: one at the top of the file if there is one,
/// a function or class before anything else.
fn named(store: &Store, file: i64, name: &str) -> Option<i64> {
    store
        .conn
        .prepare_cached(
            "SELECT s.id FROM files f JOIN symbols s ON s.id BETWEEN f.sym_base AND f.sym_base + f.sym_count - 1
             WHERE f.id = ?1 AND s.name = ?2
             ORDER BY s.parent_id IS NOT NULL, s.kind NOT IN (2, 8), s.id LIMIT 1",
        )
        .ok()?
        .query_row(params![file, name], |r| r.get(0))
        .ok()
}

/// The file a handler is in: its symbol's own file, which is not always the
/// file the route named it through.
fn home(store: &Store, file: i64, sym: Option<i64>) -> i64 {
    let of_sym = |sym: i64| -> Option<i64> {
        store.conn.prepare_cached("SELECT file_id FROM symbols WHERE id = ?1").ok()?.query_row([sym], |r| r.get(0)).ok()
    };
    sym.and_then(of_sym).unwrap_or(file)
}

/// What a file exports by default, when that is a symbol of its own.
fn own_default(store: &Store, file: i64) -> Option<i64> {
    store
        .conn
        .prepare_cached(
            "SELECT s.id FROM files f JOIN symbols s ON s.id BETWEEN f.sym_base AND f.sym_base + f.sym_count - 1
             WHERE f.id = ?1 AND s.flags & 4 != 0 ORDER BY s.id LIMIT 1",
        )
        .ok()?
        .query_row([file], |r| r.get(0))
        .ok()
}

/// What is needed to follow a name from one file to another.
struct Lookup<'a> {
    store: &'a Store,
    files: &'a Files,
    /// file → its path and language.
    paths: HashMap<i64, (&'a str, Lang)>,
}

impl<'a> Lookup<'a> {
    fn new(store: &'a Store, files: &'a Files) -> Lookup<'a> {
        Lookup { store, files, paths: files.by_path.iter().map(|(path, f)| (f.0, (path.as_str(), f.2))).collect() }
    }

    /// What a file means by a name, or by `default`: a symbol of its own, or
    /// one it brings in or passes on from another file (`from .base import
    /// View` in an `__init__.py`, `export { handler as GET }`, `export *
    /// from './x'`, `export default Page` where `Page` was imported).
    fn find(&self, file: i64, name: &str, depth: u8) -> Option<i64> {
        let own = if name == "default" { own_default(self.store, file) } else { named(self.store, file, name) };
        if own.is_some() || depth >= 4 {
            return own;
        }
        let from = *self.paths.get(&file)?;
        let head = self.store.head(file).ok()?;
        let star = |i: &Import| i.name == "*" && (i.alias.is_empty() || i.alias == "*");
        for imp in head.imports.iter().filter(|i| i.alias == name || (star(i) && name != "default")) {
            let inner = if imp.module.is_empty() {
                // `export { local as name }`, `export default local`.
                if imp.name == name || star(imp) { None } else { self.find(file, &imp.name, depth + 1) }
            } else {
                match import_file(self.files, from, imp).filter(|to| to.0 != file) {
                    Some((to, _)) if star(imp) => self.find(to, name, depth + 1),
                    // The name is a whole module, which is no function.
                    Some((_, true)) | None => None,
                    Some((to, false)) => self.find(to, &imp.name, depth + 1),
                }
            };
            if inner.is_some() {
                return inner;
            }
        }
        None
    }
}

/// The function or class a route's handler is, from how the route names it.
fn handler(look: &Lookup, from: (i64, &Source), imports: &[Import], expr: &str) -> Option<(i64, Option<i64>)> {
    let (store, files) = (look.store, look.files);
    // `self.changelist_view`: a method of the class the routes are listed in.
    let expr = ["self.", "cls.", "this."].iter().find_map(|p| expr.strip_prefix(p)).unwrap_or(expr);
    let segs: Vec<&str> = expr.split('.').collect();
    if let Some(local) = named(store, from.0, segs[0]) {
        // `Views.list`: the class is here, and so may the method be.
        let inner = segs.get(1).and_then(|m| named(store, from.0, m));
        return Some((from.0, Some(inner.filter(|_| segs.len() > 1).unwrap_or(local))));
    }
    let (imp, used) = import_for(imports, expr)?;
    let (file, is_file) = import_file(files, (&from.1.path, from.1.lang), imp)?;
    let sym = match (segs.get(used), is_file) {
        // `views.index`, `controller.list`.
        (Some(member), true) => look.find(file, member, 0),
        // `UserViews.detail`: a class was imported, and the route names its method.
        (Some(member), false) => named(store, file, member).or_else(|| look.find(file, &imp.name, 0)),
        (None, false) => look.find(file, &imp.name, 0),
        (None, true) => look.find(file, "default", 0),
    };
    Some((file, sym))
}

/// The file a mount brings in: `include("blog.urls")`, `app.use('/api',
/// require('./api'))`, or a router another file made and this one imported.
fn mounted(files: &Files, from: &Source, imports: &[Import], target: &str) -> Option<i64> {
    // A module named in a string, which the extractors mark with `=`.
    if let Some(module) = target.strip_prefix('=') {
        return match from.lang.family() {
            Family::Python => py_file(files, &from.path, module),
            Family::Js if module.starts_with('.') => js_file(files, &from.path, module),
            _ => None,
        };
    }
    // Otherwise a name this file imported.
    let (imp, _) = import_for(imports, target)?;
    import_file(files, (&from.path, from.lang), imp).map(|f| f.0)
}

/// Every prefix a file's routes are reached under: one for each place it is
/// mounted, or none at all when nothing mounts it.
fn reached(file: i64, mounts: &HashMap<i64, Vec<(i64, String)>>, depth: u8) -> Vec<String> {
    let Some(into) = mounts.get(&file).filter(|_| depth < 8) else { return vec![String::new()] };
    let mut out: Vec<String> = Vec::new();
    for (src, prefix) in into {
        for above in reached(*src, mounts, depth + 1) {
            let full = glue(&above, prefix);
            if !out.contains(&full) && out.len() < MOST_MOUNTS {
                out.push(full);
            }
        }
    }
    out
}

/// The routes the indexed code declares.
pub(crate) fn declared(store: &Store, files: &Files) -> Result<Vec<Found>> {
    let mut sources: HashMap<i64, Source> = HashMap::new();
    let mut order: Vec<i64> = Vec::new();
    {
        let mut stmt = store.conn.prepare(
            "SELECT r.file_id, f.path, f.lang, r.kind, r.method, r.path, r.target, r.owner, f.sym_base + r.sym, r.line
             FROM routes r JOIN files f ON f.id = r.file_id WHERE f.flags & ?1 = 0 ORDER BY f.path, r.seq",
        )?;
        let mut rows = stmt.query([F_TEST])?;
        while let Some(r) = rows.next()? {
            let file: i64 = r.get(0)?;
            let source = sources.entry(file).or_insert_with(|| {
                order.push(file);
                Source { path: String::new(), lang: Lang::Python, facts: Vec::new(), prefixes: HashMap::new() }
            });
            source.path = r.get(1)?;
            source.lang = Lang::from_u8(r.get(2)?);
            source.facts.push(Fact {
                kind: RouteKind::from_u8(r.get(3)?),
                method: r.get(4)?,
                path: r.get(5)?,
                target: r.get(6)?,
                owner: r.get(7)?,
                sym: r.get(8)?,
                line: r.get(9)?,
            });
        }
    }
    let mut imports: HashMap<i64, Vec<Import>> = HashMap::new();
    for &file in &order {
        imports.insert(file, store.head(file)?.imports);
    }

    // Prefixes first, since a mount of a router made in the same file adds to its prefix.
    for source in sources.values_mut() {
        for fact in source.facts.iter().filter(|f| f.kind == RouteKind::Prefix) {
            source.prefixes.insert(fact.owner.clone(), fact.path.clone());
        }
    }
    // file mounted → (file that mounts it, the prefix it is given there).
    let mut mounts: HashMap<i64, Vec<(i64, String)>> = HashMap::new();
    for &file in &order {
        let mut local: Vec<(String, String)> = Vec::new();
        let source = &sources[&file];
        for fact in source.facts.iter().filter(|f| f.kind == RouteKind::Mount) {
            let above = source.prefixes.get(&fact.owner).map(String::as_str).unwrap_or("");
            let prefix = glue(above, &fact.path);
            match mounted(files, source, &imports[&file], &fact.target).filter(|to| *to != file) {
                Some(to) => mounts.entry(to).or_default().push((file, prefix)),
                // A router of this file, mounted on another of this file.
                None if source.facts.iter().any(|f| f.kind == RouteKind::Route && f.owner == fact.target) => {
                    local.push((fact.target.clone(), prefix));
                }
                None => {}
            }
        }
        if let Some(source) = sources.get_mut(&file) {
            for (owner, prefix) in local {
                let own = source.prefixes.remove(&owner).unwrap_or_default();
                source.prefixes.insert(owner, glue(&prefix, &own));
            }
        }
    }

    let look = Lookup::new(store, files);
    let mut out: Vec<Found> = Vec::new();
    for &file in &order {
        let source = &sources[&file];
        let above = reached(file, &mounts, 0);
        for fact in source.facts.iter().filter(|f| f.kind == RouteKind::Route) {
            let (to, sym) = match fact.sym {
                Some(sym) => (file, Some(sym)),
                None => handler(&look, (file, source), &imports[&file], &fact.target).unwrap_or((file, None)),
            };
            let own = source.prefixes.get(&fact.owner).map(String::as_str).unwrap_or("");
            for prefix in &above {
                let path = whole(&glue(&glue(prefix, own), &fact.path));
                let name = if fact.method.is_empty() { path } else { format!("{} {path}", fact.method) };
                out.push(Found { name, file: home(store, to, sym), sym, detail: format!("{}:{}", source.path, fact.line) });
            }
        }
    }
    Ok(out)
}

/// Whether a `package.json` depends on Next.js.
pub(crate) fn uses_next(manifest: &str) -> bool {
    let Ok(doc) = serde_json::from_str::<serde_json::Value>(manifest) else { return false };
    ["dependencies", "devDependencies", "peerDependencies"].iter().any(|k| doc.get(k).and_then(|d| d.get("next")).is_some())
}

/// The URL a file under a Next.js `app` or `pages` folder answers, and what
/// kind of file it is. `rel` is the path below that folder.
fn next_path(app_router: bool, rel: &str) -> Option<(String, NextFile)> {
    const EXTS: &[&str] = &[".tsx", ".ts", ".jsx", ".js"];
    let stem = EXTS.iter().find_map(|e| rel.strip_suffix(e))?;
    let mut segs: Vec<&str> = stem.split('/').collect();
    let last = segs.pop()?;
    let kind = if app_router {
        match last {
            "page" => NextFile::Page,
            "route" => NextFile::Handler,
            _ => return None,
        }
    } else {
        // `_app`, `_document` and their like are not pages.
        if last.starts_with('_') || segs.iter().any(|s| s.starts_with('_')) {
            return None;
        }
        if last != "index" {
            segs.push(last);
        }
        if segs.first() == Some(&"api") { NextFile::Api } else { NextFile::Page }
    };
    // Route groups `(shop)` and parallel slots `@modal` organise files and
    // are not part of the URL.
    let kept: Vec<&str> = segs.into_iter().filter(|s| !(app_router && (s.starts_with('(') && s.ends_with(')') || s.starts_with('@')))).collect();
    Some((format!("/{}", kept.join("/")), kind))
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum NextFile {
    Page,
    /// An App Router `route.ts`: one function per HTTP method.
    Handler,
    /// A Pages Router file under `api`: one default export for every method.
    Api,
}

/// The routes Next.js apps have by where their files are.
pub(crate) fn next(store: &Store, files: &Files, roots: &[String]) -> Result<Vec<Found>> {
    const METHODS: &[&str] = &["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];
    let mut out: Vec<Found> = Vec::new();
    if roots.is_empty() {
        return Ok(out);
    }
    let look = Lookup::new(store, files);
    let default = |file: i64| look.find(file, "default", 0);
    let mut paths: Vec<(&String, &(i64, u8, Lang))> = files.by_path.iter().filter(|(_, f)| f.1 & F_TEST == 0 && f.2.family() == Family::Js).collect();
    paths.sort_by_key(|(p, _)| p.as_str());
    for (path, (file, _, _)) in paths {
        // The app a file belongs to is the nearest folder above it that uses Next.js.
        let root = roots.iter().filter(|r| r.is_empty() || path.strip_prefix(r.as_str()).is_some_and(|rest| rest.starts_with('/'))).max_by_key(|r| r.len());
        let Some(root) = root else { continue };
        let below = if root.is_empty() { path.as_str() } else { &path[root.len() + 1..] };
        let below = below.strip_prefix("src/").unwrap_or(below);
        let found = match below.split_once('/') {
            Some(("app", rest)) => next_path(true, rest),
            Some(("pages", rest)) => next_path(false, rest),
            _ => None,
        };
        let Some((url, kind)) = found else { continue };
        // The file that makes the route, which the handler may only pass through.
        let mut add = |name: String, sym: Option<i64>| out.push(Found { name, file: home(store, *file, sym), sym, detail: path.clone() });
        match kind {
            NextFile::Page => add(url, default(*file)),
            NextFile::Api => add(format!("ANY {url}"), default(*file)),
            NextFile::Handler => {
                let mut any = false;
                for method in METHODS {
                    if let Some(sym) = look.find(*file, method, 0) {
                        any = true;
                        add(format!("{method} {url}"), Some(sym));
                    }
                }
                // Handlers exported from somewhere else: the file still answers the URL.
                if !any {
                    add(format!("ANY {url}"), None);
                }
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_glued_with_one_slash() {
        assert_eq!(whole(&glue("", "blog/")), "/blog/");
        assert_eq!(whole(&glue("blog/", "<int:id>/")), "/blog/<int:id>/");
        assert_eq!(whole(&glue("/api", "/users")), "/api/users");
        assert_eq!(whole(&glue("/api/", "/users")), "/api/users");
        assert_eq!(whole(&glue("/users", "")), "/users");
        assert_eq!(whole(""), "/");
    }

    #[test]
    fn a_next_file_answers_the_url_its_folders_spell() {
        let app = |rel: &str| next_path(true, rel);
        assert_eq!(app("page.tsx"), Some(("/".into(), NextFile::Page)));
        assert_eq!(app("(shop)/cart/page.tsx"), Some(("/cart".into(), NextFile::Page)));
        assert_eq!(app("blog/[slug]/page.jsx"), Some(("/blog/[slug]".into(), NextFile::Page)));
        assert_eq!(app("@modal/photo/page.tsx"), Some(("/photo".into(), NextFile::Page)));
        assert_eq!(app("api/users/[id]/route.ts"), Some(("/api/users/[id]".into(), NextFile::Handler)));
        assert_eq!(app("blog/layout.tsx"), None);
        assert_eq!(app("blog/page.module.css"), None);
        let pages = |rel: &str| next_path(false, rel);
        assert_eq!(pages("index.tsx"), Some(("/".into(), NextFile::Page)));
        assert_eq!(pages("blog/[...slug].tsx"), Some(("/blog/[...slug]".into(), NextFile::Page)));
        assert_eq!(pages("api/hello.ts"), Some(("/api/hello".into(), NextFile::Api)));
        assert_eq!(pages("api/users/index.ts"), Some(("/api/users".into(), NextFile::Api)));
        assert_eq!(pages("_app.tsx"), None);
    }

    #[test]
    fn a_manifest_says_whether_it_is_a_next_app() {
        assert!(uses_next(r#"{ "dependencies": { "next": "15.0.0", "react": "19" } }"#));
        assert!(!uses_next(r#"{ "dependencies": { "next-auth": "5" } }"#));
        assert!(!uses_next("not json"));
    }
}
