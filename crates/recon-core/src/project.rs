//! What the repository's manifests say: which packages it holds and where
//! execution starts. Read from `Cargo.toml`, `package.json` and Python project
//! files, plus the files that mark themselves as runnable. No model involved.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use anyhow::Result;
use rusqlite::params;

use crate::model::*;
use crate::store::Store;

const MANIFESTS: &[&str] =
    &["Cargo.toml", "package.json", "pyproject.toml", "setup.py", "setup.cfg", "tsconfig.json", "jsconfig.json"];

pub struct Manifest {
    pub path: String,
    pub size: u64,
    pub mtime: i64,
}

pub fn is_manifest(name: &str) -> bool {
    MANIFESTS.contains(&name)
}

/// Changes whenever a manifest is added, removed or edited.
pub fn fingerprint(manifests: &[Manifest]) -> String {
    let mut h = blake3::Hasher::new();
    for m in manifests {
        h.update(m.path.as_bytes());
        h.update(&m.size.to_le_bytes());
        h.update(&m.mtime.to_le_bytes());
    }
    h.finalize().to_hex()[..16].to_string()
}

pub fn save_manifests(store: &Store, manifests: &[Manifest], print: &str) -> Result<()> {
    let paths: Vec<&str> = manifests.iter().map(|m| m.path.as_str()).collect();
    store.set_meta("manifest_paths", &paths.join("\n"))?;
    store.set_meta("manifests", print)
}

#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PackageKind {
    Cargo = 1,
    Npm = 2,
    Python = 3,
}

impl PackageKind {
    pub fn from_u8(v: u8) -> PackageKind {
        match v {
            1 => PackageKind::Cargo,
            2 => PackageKind::Npm,
            _ => PackageKind::Python,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            PackageKind::Cargo => "crate",
            PackageKind::Npm => "npm package",
            PackageKind::Python => "python package",
        }
    }
}

#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EntryKind {
    /// A program: `fn main`, a `bin`, a runnable script file.
    Binary = 1,
    /// The public root of a library.
    Library = 2,
    /// A command a manifest declares (`[project.scripts]`, npm `scripts`).
    Script = 3,
    /// A URL the program answers, and the function that answers it.
    Route = 4,
}

impl EntryKind {
    pub fn from_u8(v: u8) -> EntryKind {
        match v {
            1 => EntryKind::Binary,
            2 => EntryKind::Library,
            4 => EntryKind::Route,
            _ => EntryKind::Script,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            EntryKind::Binary => "program",
            EntryKind::Library => "library",
            EntryKind::Script => "command",
            EntryKind::Route => "route",
        }
    }
}

struct Entry {
    kind: EntryKind,
    name: String,
    file: i64,
    sym: Option<i64>,
    detail: String,
}

pub(crate) struct Files {
    pub(crate) by_path: HashMap<String, (i64, u8, Lang)>,
}

pub(crate) fn dir_of(path: &str) -> &str {
    path.rfind('/').map(|i| &path[..i]).unwrap_or("")
}

pub(crate) fn join(dir: &str, rest: &str) -> String {
    let rest = rest.trim_start_matches("./");
    if dir.is_empty() { rest.to_string() } else { format!("{dir}/{rest}") }
}

impl Files {
    pub(crate) fn id(&self, path: &str) -> Option<i64> {
        self.by_path.get(path).map(|f| f.0)
    }

    /// A JavaScript path as a manifest writes it → the source file behind it.
    /// Manifests point at build output; the source usually sits beside it.
    pub(crate) fn js(&self, dir: &str, p: &str) -> Option<i64> {
        const EXTS: &[&str] = &["ts", "tsx", "js", "jsx", "mts", "cts", "mjs", "cjs"];
        let p = p.trim_start_matches("./");
        let mut bases = vec![p.to_string()];
        for out in ["dist/", "lib/", "build/", "out/"] {
            if let Some(rest) = p.strip_prefix(out) {
                bases.push(format!("src/{rest}"));
                bases.push(rest.to_string());
            }
        }
        for base in bases {
            let full = join(dir, &base);
            if let Some(id) = self.id(&full) {
                return Some(id);
            }
            let stem = [".js", ".mjs", ".cjs", ".d.ts"].iter().find_map(|e| full.strip_suffix(e)).unwrap_or(&full);
            for ext in EXTS {
                if let Some(id) = self.id(&format!("{stem}.{ext}")).or_else(|| self.id(&format!("{full}/index.{ext}"))) {
                    return Some(id);
                }
            }
        }
        None
    }

    /// `pkg.mod` as a Python entry point writes it → the module's file.
    fn python(&self, dir: &str, dotted: &str) -> Option<i64> {
        let rel = dotted.replace('.', "/");
        ["", "src", "lib"].iter().find_map(|sub| {
            let base = join(&join(dir, sub), &rel);
            self.id(&format!("{base}.py")).or_else(|| self.id(&format!("{base}/__init__.py")))
        })
    }
}

fn top_fn(store: &Store, file: i64, name: &str) -> Option<i64> {
    store
        .conn
        .prepare_cached(
            "SELECT s.id FROM files f JOIN symbols s ON s.id >= f.sym_base AND s.id < f.sym_base + f.sym_count
             WHERE f.id = ?1 AND s.name = ?2 AND s.parent_id IS NULL AND s.kind = 2",
        )
        .ok()?
        .query_row(params![file, name], |r| r.get(0))
        .ok()
}

/// Rebuilds the package and entry-point lists from the manifests the last full
/// walk saw and the files now in the index.
pub fn refresh(store: &Store, root: &Path) -> Result<()> {
    let mut files = Files { by_path: HashMap::new() };
    {
        let mut stmt = store.conn.prepare("SELECT path, id, flags, lang FROM files")?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            files.by_path.insert(r.get(0)?, (r.get(1)?, r.get(2)?, Lang::from_u8(r.get(3)?)));
        }
    }
    // Directories that hold at least one indexed file, directly or below.
    let mut live_dirs: HashSet<&str> = HashSet::new();
    for path in files.by_path.keys() {
        let mut d = dir_of(path);
        while live_dirs.insert(d) && !d.is_empty() {
            d = dir_of(d);
        }
    }

    let mut packages: HashMap<String, (String, PackageKind)> = HashMap::new();
    let mut entries: Vec<Entry> = Vec::new();
    // Folders whose `package.json` depends on Next.js: their routes are their files.
    let mut next_roots: Vec<String> = Vec::new();
    let listed = store.meta("manifest_paths").unwrap_or_default();
    for path in listed.lines() {
        let dir = dir_of(path);
        if !live_dirs.contains(dir) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(root.join(path)) else { continue };
        match path.rsplit('/').next().unwrap_or(path) {
            "Cargo.toml" => cargo(store, &files, dir, &text, &mut packages, &mut entries),
            "package.json" => {
                if crate::routes::uses_next(&text) {
                    next_roots.push(dir.to_string());
                }
                npm(&files, dir, &text, &mut packages, &mut entries)
            }
            "pyproject.toml" => pyproject(store, &files, dir, &text, &mut packages, &mut entries),
            "setup.py" | "setup.cfg" => {
                let name = dir.rsplit('/').next().filter(|n| !n.is_empty()).unwrap_or("python package");
                packages.entry(dir.to_string()).or_insert((name.to_string(), PackageKind::Python));
                for line in text.lines() {
                    if let Some((name, target)) = line.split_once('=') {
                        let clean = |s: &str| s.trim().trim_matches(|c| matches!(c, '"' | '\'' | ',' | ' ')).to_string();
                        python_script(store, &files, dir, &clean(name), &clean(target), "console_scripts", &mut entries);
                    }
                }
            }
            _ => {}
        }
    }

    // Files that mark themselves as runnable.
    let mut flagged: Vec<(&String, &(i64, u8, Lang))> = files
        .by_path
        .iter()
        .filter(|(p, f)| f.1 & F_TEST == 0 && (f.1 & F_ENTRY != 0 || p.ends_with("__main__.py")))
        .collect();
    flagged.sort_by_key(|(p, _)| p.as_str());
    for (path, (id, flags, lang)) in flagged {
        let detail = match lang {
            Lang::Python if path.ends_with("__main__.py") => "python -m",
            Lang::Python if flags & F_ENTRY != 0 => "runs as a script",
            Lang::Rust => continue,
            _ => "#! line",
        };
        entries.push(Entry {
            kind: EntryKind::Binary,
            name: path.clone(),
            file: *id,
            sym: top_fn(store, *id, "main"),
            detail: detail.to_string(),
        });
    }

    // The URLs the program answers: those its code declares, and those a
    // Next.js app has by where its files are.
    for found in crate::routes::declared(store, &files)?.into_iter().chain(crate::routes::next(store, &files, &next_roots)?) {
        entries.push(Entry { kind: EntryKind::Route, name: found.name, file: found.file, sym: found.sym, detail: found.detail });
    }

    let c = &store.conn;
    let tx = c.unchecked_transaction()?;
    c.execute_batch("DELETE FROM packages; DELETE FROM entrypoints;")?;
    {
        let mut ins = c.prepare("INSERT INTO packages(dir, name, kind) VALUES(?1,?2,?3)")?;
        for (dir, (name, kind)) in &packages {
            ins.execute(params![dir, name, *kind as u8])?;
        }
        let mut ins = c.prepare("INSERT INTO entrypoints(kind, name, file_id, sym_id, detail) VALUES(?1,?2,?3,?4,?5)")?;
        let mut seen: HashSet<(i64, Option<i64>, &str)> = HashSet::new();
        entries.sort_by(|a, b| (a.kind as u8, &a.name).cmp(&(b.kind as u8, &b.name)));
        for e in &entries {
            // One file can be named by several manifests; keep the first. One
            // function can answer several routes, and each of those is kept.
            if seen.insert((e.file, e.sym, if e.kind == EntryKind::Route { e.name.as_str() } else { "" })) {
                ins.execute(params![e.kind as u8, e.name, e.file, e.sym, e.detail])?;
            }
        }
    }
    tx.commit()?;
    Ok(())
}

fn cargo(
    store: &Store,
    files: &Files,
    dir: &str,
    text: &str,
    packages: &mut HashMap<String, (String, PackageKind)>,
    entries: &mut Vec<Entry>,
) {
    let Ok(doc) = text.parse::<toml::Table>() else { return };
    let Some(name) = doc.get("package").and_then(|p| p.get("name")).and_then(|n| n.as_str()) else { return };
    packages.insert(dir.to_string(), (name.to_string(), PackageKind::Cargo));

    let bin = |name: &str, rel: &str, entries: &mut Vec<Entry>| {
        if let Some(file) = files.id(&join(dir, rel)) {
            entries.push(Entry {
                kind: EntryKind::Binary,
                name: name.to_string(),
                file,
                sym: top_fn(store, file, "main"),
                detail: join(dir, rel),
            });
        }
    };
    bin(name, "src/main.rs", entries);
    for b in doc.get("bin").and_then(|b| b.as_array()).map(|a| a.as_slice()).unwrap_or(&[]) {
        let bname = b.get("name").and_then(|n| n.as_str()).unwrap_or(name);
        match b.get("path").and_then(|p| p.as_str()) {
            Some(p) => bin(bname, p, entries),
            None => bin(bname, &format!("src/bin/{bname}.rs"), entries),
        }
    }
    // Binaries Cargo discovers by convention.
    let prefix = join(dir, "src/bin/");
    for path in files.by_path.keys().filter(|p| p.starts_with(&prefix)) {
        let rest = &path[prefix.len()..];
        let found = match rest.split_once('/') {
            None => rest.strip_suffix(".rs"),
            Some((sub, "main.rs")) => Some(sub),
            _ => None,
        };
        if let Some(bname) = found {
            bin(bname, &path[dir.len()..].trim_start_matches('/').to_string(), entries);
        }
    }
    let lib = doc.get("lib");
    let lib_path = lib.and_then(|l| l.get("path")).and_then(|p| p.as_str()).unwrap_or("src/lib.rs");
    if let Some(file) = files.id(&join(dir, lib_path)) {
        let lib_name = lib.and_then(|l| l.get("name")).and_then(|n| n.as_str()).unwrap_or(name);
        entries.push(Entry {
            kind: EntryKind::Library,
            name: lib_name.to_string(),
            file,
            sym: None,
            detail: join(dir, lib_path),
        });
    }
}

fn npm(
    files: &Files,
    dir: &str,
    text: &str,
    packages: &mut HashMap<String, (String, PackageKind)>,
    entries: &mut Vec<Entry>,
) {
    let Ok(doc) = serde_json::from_str::<serde_json::Value>(text) else { return };
    let name = doc.get("name").and_then(|n| n.as_str());
    if let Some(name) = name {
        packages.insert(dir.to_string(), (name.to_string(), PackageKind::Npm));
    }
    let label = name.map(str::to_string).unwrap_or_else(|| if dir.is_empty() { "package.json".into() } else { dir.to_string() });

    match doc.get("bin") {
        Some(serde_json::Value::String(p)) => {
            if let Some(file) = files.js(dir, p) {
                entries.push(Entry { kind: EntryKind::Binary, name: label.clone(), file, sym: None, detail: "bin".into() });
            }
        }
        Some(serde_json::Value::Object(map)) => {
            for (bname, p) in map {
                if let Some(file) = p.as_str().and_then(|p| files.js(dir, p)) {
                    entries.push(Entry { kind: EntryKind::Binary, name: bname.clone(), file, sym: None, detail: "bin".into() });
                }
            }
        }
        _ => {}
    }
    if let Some(scripts) = doc.get("scripts").and_then(|s| s.as_object()) {
        for (sname, cmd) in scripts {
            let Some(cmd) = cmd.as_str() else { continue };
            // Only commands that run a file of this repository are entry points.
            let target = cmd
                .split_whitespace()
                .filter(|t| !t.starts_with('-'))
                .filter(|t| [".js", ".ts", ".mjs", ".cjs", ".tsx", ".mts"].iter().any(|e| t.ends_with(e)))
                .find_map(|t| files.js(dir, t));
            if let Some(file) = target {
                entries.push(Entry {
                    kind: EntryKind::Script,
                    name: format!("{label}: {sname}"),
                    file,
                    sym: None,
                    detail: cmd.to_string(),
                });
            }
        }
    }
    let export_root = doc.get("exports").and_then(|e| match e {
        serde_json::Value::String(s) => Some(s.as_str()),
        other => {
            let dot = other.get(".").unwrap_or(other);
            dot.as_str().or_else(|| ["import", "default", "require"].iter().find_map(|k| dot.get(k)?.as_str()))
        }
    });
    let lib = ["source", "module", "main"]
        .iter()
        .filter_map(|k| doc.get(k)?.as_str())
        .chain(export_root)
        .find_map(|p| files.js(dir, p));
    if let (Some(file), Some(name)) = (lib, name) {
        entries.push(Entry { kind: EntryKind::Library, name: name.to_string(), file, sym: None, detail: "main".into() });
    }
}

fn pyproject(
    store: &Store,
    files: &Files,
    dir: &str,
    text: &str,
    packages: &mut HashMap<String, (String, PackageKind)>,
    entries: &mut Vec<Entry>,
) {
    let Ok(doc) = text.parse::<toml::Table>() else { return };
    let project = doc.get("project");
    let poetry = doc.get("tool").and_then(|t| t.get("poetry"));
    let name = [project, poetry].iter().flatten().find_map(|t| t.get("name")?.as_str());
    if let Some(name) = name {
        packages.insert(dir.to_string(), (name.to_string(), PackageKind::Python));
    }
    for (table, origin) in [(project, "[project.scripts]"), (poetry, "[tool.poetry.scripts]")] {
        let Some(scripts) = table.and_then(|t| t.get("scripts")).and_then(|s| s.as_table()) else { continue };
        for (sname, target) in scripts {
            if let Some(target) = target.as_str() {
                python_script(store, files, dir, sname, target, origin, entries);
            }
        }
    }
}

/// `name = "pkg.mod:func"`.
fn python_script(store: &Store, files: &Files, dir: &str, name: &str, target: &str, origin: &str, entries: &mut Vec<Entry>) {
    let Some((module, func)) = target.split_once(':') else { return };
    let ident = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '.');
    if name.is_empty() || name.contains(' ') || !ident(module) || !ident(func) {
        return;
    }
    let Some(file) = files.python(dir, module) else { return };
    let func = func.split('.').next().unwrap_or(func);
    entries.push(Entry {
        kind: EntryKind::Script,
        name: name.to_string(),
        file,
        sym: top_fn(store, file, func),
        detail: format!("{origin} {target}"),
    });
}
