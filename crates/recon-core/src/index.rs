//! Scan → hash → parse → write → resolve, with every phase timed.
//!
//! An update only re-resolves the files a change can affect. Which files those
//! are is worked out from three things kept per file: two fingerprints of what
//! it declares (see `pack::fingerprints`), the files that depend on it, and a
//! filter over the names it refers to.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::sync::mpsc::sync_channel;
use std::time::{Instant, UNIX_EPOCH};

use anyhow::{Context, Result};
use rayon::prelude::*;

use crate::lang;
use crate::model::*;
use crate::pack;
use crate::project;
use crate::resolve::{self, ResolveStats, World};
use crate::store::{FileRow, NewFile, Packed, Store};

/// Files larger than this are almost always generated or vendored.
const MAX_FILE_BYTES: u64 = 1_500_000;
/// Directories skipped even when no ignore file lists them.
pub const SKIP_DIRS: &[&str] = &[
    "node_modules", "target", "dist", "build", "out", "vendor", "__pycache__", "venv",
    "site-packages", "third_party", "coverage",
];
/// Past this share of a language's files, resolving them all is cheaper than
/// picking them out one by one.
const FULL_RESOLVE_SHARE: f64 = 0.6;

#[derive(Clone, Default)]
pub struct IndexOptions {
    /// Worker threads. Zero means half the available cores.
    pub threads: usize,
    /// Re-resolve every file even when little changed.
    pub full_resolve: bool,
}

#[derive(Debug, Default)]
pub struct IndexReport {
    pub files_seen: usize,
    pub files_parsed: usize,
    pub files_removed: usize,
    pub files_skipped: usize,
    /// Files whose references were resolved again in this run.
    pub files_resolved: usize,
    /// True when every file of at least one language was resolved again.
    pub full_resolve: bool,
    pub source_bytes: u64,
    pub loc: i64,
    pub symbols: i64,
    pub edges: i64,
    pub file_deps: i64,
    pub threads: usize,
    pub scan_ms: u128,
    pub parse_ms: u128,
    /// Time to read symbols into memory before resolving.
    pub load_ms: u128,
    pub resolve_ms: u128,
    pub total_ms: u128,
    pub db_bytes: u64,
    pub peak_rss_bytes: u64,
    /// Peak memory before resolution started.
    pub parse_rss_bytes: u64,
    pub resolve: Option<ResolveStats>,
}

struct Candidate {
    abs: PathBuf,
    rel: String,
    lang: Lang,
    size: i64,
    mtime: i64,
}

enum Parsed {
    Unchanged { file_id: i64, size: i64, mtime: i64 },
    Changed { idx: usize, hash: [u8; 16], flags: u8, extract: Box<FileExtract>, packed: Box<Packed> },
    Skipped,
}

/// What a batch of writes changed, in the terms the resolver needs.
#[derive(Default)]
struct Changes {
    /// Files written in this batch.
    written: Vec<i64>,
    removed: Vec<i64>,
    /// Files whose references must be resolved again.
    resolve: HashSet<i64>,
    /// Symbol-id ranges that no longer exist. Edges into them are stale.
    stale: Vec<(i64, i64)>,
    /// Files whose surface changed: everything depending on them is affected.
    surfaced: Vec<i64>,
    /// Names declared, removed or redefined, per language family.
    names: HashMap<Family, HashSet<String>>,
    /// Families where the change cannot be scoped.
    full: HashSet<Family>,
    /// Files, symbols or entry points appeared or disappeared.
    structure: bool,
}

/// What an indexer is doing right now.
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Stage {
    Idle = 0,
    Scanning = 1,
    Parsing = 2,
    Resolving = 3,
    Finishing = 4,
}

/// How far the current run has got. Shared, so another thread can show it.
#[derive(Default)]
pub struct Progress {
    stage: AtomicU8,
    /// Files this run has to look at, and how many it has been through.
    pub total: AtomicUsize,
    pub done: AtomicUsize,
}

impl Progress {
    pub fn stage(&self) -> Stage {
        match self.stage.load(Ordering::Relaxed) {
            1 => Stage::Scanning,
            2 => Stage::Parsing,
            3 => Stage::Resolving,
            4 => Stage::Finishing,
            _ => Stage::Idle,
        }
    }

    fn set(&self, stage: Stage) {
        self.stage.store(stage as u8, Ordering::Relaxed);
    }
}

/// One open repository: its index and, between updates, the symbols held in
/// memory so the next update does not have to load them again.
pub struct Indexer {
    root: PathBuf,
    db_path: PathBuf,
    pub store: Store,
    opts: IndexOptions,
    world: Option<World>,
    /// Keep symbols in memory after an update. Off for one-shot runs.
    pub keep_world: bool,
    pub progress: Arc<Progress>,
}

pub fn index(root: &Path, db_path: &Path, opts: &IndexOptions) -> Result<IndexReport> {
    Indexer::open(root, db_path, opts.clone())?.sync()
}

impl Indexer {
    pub fn open(root: &Path, db_path: &Path, opts: IndexOptions) -> Result<Indexer> {
        let root = root.canonicalize().with_context(|| format!("cannot open {}", root.display()))?;
        let store = Store::open(db_path)?;
        Ok(Indexer {
            root,
            db_path: db_path.to_path_buf(),
            store,
            opts,
            world: None,
            keep_world: false,
            progress: Arc::default(),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Frees the symbols held in memory. The next update loads them again.
    pub fn release(&mut self) {
        self.world = None;
    }

    pub fn holds_world(&self) -> bool {
        self.world.is_some()
    }

    /// Walks the whole repository and brings the index up to date with it.
    pub fn sync(&mut self) -> Result<IndexReport> {
        let started = Instant::now();
        let mut report = IndexReport::default();
        self.progress.set(Stage::Scanning);
        let (candidates, manifests) = scan(&self.root, &mut report);
        let existing = self.store.existing_files()?;
        let seen: HashSet<&str> = candidates.iter().map(|c| c.rel.as_str()).collect();
        let removed: Vec<FileRow> =
            existing.iter().filter(|(p, _)| !seen.contains(p.as_str())).map(|(_, r)| r.clone()).collect();
        report.files_seen = candidates.len();
        report.source_bytes = candidates.iter().map(|c| c.size as u64).sum();
        report.scan_ms = started.elapsed().as_millis();

        // Manifests decide how imports resolve, so a change to any of them
        // invalidates every edge.
        let print = project::fingerprint(&manifests);
        let manifests_changed = self.store.meta("manifests").as_deref() != Some(print.as_str());
        if manifests_changed {
            project::save_manifests(&self.store, &manifests, &print)?;
        }
        self.apply(candidates, removed, existing, manifests_changed, &mut report)?;
        self.finish(started, report)
    }

    /// Brings the index up to date for the given paths only. Paths that no
    /// longer exist are removed from the index. Returns None when the batch
    /// needs a full walk instead (a manifest or a directory changed).
    pub fn update(&mut self, paths: &[PathBuf]) -> Result<Option<IndexReport>> {
        let started = Instant::now();
        let mut report = IndexReport::default();
        let existing = self.store.existing_files()?;
        let mut candidates = Vec::new();
        let mut removed = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for p in paths {
            // The root is stored resolved, so a path that reaches it through a
            // symlink has to be resolved too. The file itself may be gone;
            // its directory is what gets resolved.
            let resolved;
            let rel = match p.strip_prefix(&self.root) {
                Ok(rel) => rel,
                Err(_) => {
                    let (Some(dir), Some(name)) = (p.parent(), p.file_name()) else { continue };
                    let Ok(dir) = dir.canonicalize() else { continue };
                    resolved = dir.join(name);
                    let Ok(rel) = resolved.strip_prefix(&self.root) else { continue };
                    rel
                }
            };
            let rel = rel.to_string_lossy().replace('\\', "/");
            if !seen.insert(rel.clone()) {
                continue;
            }
            let name = rel.rsplit('/').next().unwrap_or("");
            if project::is_manifest(name) || name == ".gitignore" || name == ".ignore" {
                return Ok(None);
            }
            match std::fs::metadata(p) {
                Ok(meta) if meta.is_dir() => return Ok(None),
                Ok(meta) => {
                    let Some(lang) = Lang::from_path(p) else { continue };
                    if meta.len() > MAX_FILE_BYTES {
                        continue;
                    }
                    // A file the index does not know yet must pass the same
                    // rules the full walk applies.
                    if !existing.contains_key(&rel) && crate::watch::is_ignored(&self.root, &rel) {
                        continue;
                    }
                    candidates.push(Candidate { abs: p.clone(), rel, lang, size: meta.len() as i64, mtime: mtime_of(&meta) });
                }
                Err(_) => match existing.get(&rel) {
                    Some(row) => removed.push(row.clone()),
                    // Not a file we knew. If files were indexed under it, a
                    // directory went away.
                    None => {
                        let prefix = format!("{rel}/");
                        if existing.keys().any(|k| k.starts_with(&prefix)) {
                            return Ok(None);
                        }
                    }
                },
            }
        }
        report.files_seen = candidates.len();
        report.scan_ms = started.elapsed().as_millis();
        self.apply(candidates, removed, existing, false, &mut report)?;
        self.finish(started, report).map(Some)
    }

    fn finish(&mut self, started: Instant, mut report: IndexReport) -> Result<IndexReport> {
        self.progress.set(Stage::Finishing);
        let c = &self.store.conn;
        c.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
        report.loc = c.query_row("SELECT COALESCE(SUM(loc), 0) FROM files", [], |r| r.get(0))?;
        report.symbols = self.store.count("symbols")?;
        report.edges = self.store.count("edges")?;
        report.file_deps = self.store.count("file_deps")?;
        report.resolve = Some(resolve::stats(&self.store)?);
        report.db_bytes = std::fs::metadata(&self.db_path).map(|m| m.len()).unwrap_or(0);
        report.peak_rss_bytes = peak_rss();
        // Give back the pages the database cached for this run. A watcher sits
        // idle far longer than it works, and the next run reads them again
        // from the system's file cache.
        c.execute_batch("PRAGMA shrink_memory;")?;
        report.total_ms = started.elapsed().as_millis();
        if !self.keep_world {
            self.world = None;
        }
        self.progress.set(Stage::Idle);
        Ok(report)
    }

    fn apply(
        &mut self,
        candidates: Vec<Candidate>,
        removed: Vec<FileRow>,
        existing: HashMap<String, FileRow>,
        manifests_changed: bool,
        report: &mut IndexReport,
    ) -> Result<()> {
        let store = &self.store;
        let work: Vec<usize> = candidates
            .iter()
            .enumerate()
            .filter(|(_, c)| match existing.get(&c.rel) {
                Some(row) => row.size != c.size || row.mtime != c.mtime,
                None => true,
            })
            .map(|(i, _)| i)
            .collect();
        report.files_removed = removed.len();
        let first_run = existing.is_empty();
        let progress = &*self.progress;
        progress.total.store(work.len(), Ordering::Relaxed);
        progress.done.store(0, Ordering::Relaxed);
        progress.set(Stage::Parsing);

        // Parse in parallel, write on this thread. The channel is bounded so
        // parsed-but-unwritten files cannot pile up in memory.
        let t = Instant::now();
        let threads = if self.opts.threads == 0 {
            (std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2) / 2).max(1)
        } else {
            self.opts.threads
        };
        report.threads = threads;
        let mut ch = Changes::default();
        let (tx, rx) = sync_channel::<Parsed>(128);

        std::thread::scope(|scope| -> Result<()> {
            let candidates = &candidates;
            let existing = &existing;
            let work = &work;
            if work.len() < 16 {
                // Too little to be worth a thread pool.
                for &idx in work {
                    let _ = tx.send(parse_one(idx, &candidates[idx], existing.get(&candidates[idx].rel)));
                }
                drop(tx);
            } else {
                let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build()?;
                scope.spawn(move || {
                    pool.install(|| {
                        work.par_iter().for_each_with(tx, |tx, &idx| {
                            let _ = tx.send(parse_one(idx, &candidates[idx], existing.get(&candidates[idx].rel)));
                        });
                    });
                });
            }

            let tx_db = store.conn.unchecked_transaction()?;
            // Set before the first change to a file and cleared once the edges
            // are back in step with the files, so a run that dies in between is
            // noticed by the next one. Files that turn out unchanged or
            // unreadable must not set it, or every reopen would resolve again.
            let mut marked = false;
            let mark = |marked: &mut bool| -> Result<()> {
                if !*marked {
                    store.set_meta("dirty", "1")?;
                    *marked = true;
                }
                Ok(())
            };
            if !removed.is_empty() {
                mark(&mut marked)?;
            }
            // Whoever depended on a removed file has to look again.
            let gone: HashSet<i64> = removed.iter().map(|r| r.id).collect();
            ch.resolve.extend(store.dependents(&gone)?);
            for row in &removed {
                note_removed(store, row, existing, &mut ch)?;
                store.remove_file(row)?;
                ch.removed.push(row.id);
            }
            let mut next_sym = store.next_symbol_id()?;
            for parsed in rx {
                progress.done.fetch_add(1, Ordering::Relaxed);
                match parsed {
                    Parsed::Unchanged { file_id, size, mtime } => store.touch(file_id, size, mtime)?,
                    Parsed::Skipped => report.files_skipped += 1,
                    Parsed::Changed { idx, hash, flags, extract, packed } => {
                        mark(&mut marked)?;
                        let c = &candidates[idx];
                        let old = existing.get(&c.rel);
                        note_written(store, c, old, &extract, &packed, &mut ch)?;
                        let new =
                            NewFile { path: &c.rel, lang: c.lang, size: c.size, mtime: c.mtime, hash, flags: flags | extract.flags };
                        let w = store.write_file(old, &new, &extract, &packed, &mut next_sym)?;
                        ch.written.push(w.file_id);
                        ch.resolve.insert(w.file_id);
                        report.files_parsed += 1;
                    }
                }
            }
            tx_db.commit()?;
            Ok(())
        })?;
        report.parse_ms = t.elapsed().as_millis();
        report.parse_rss_bytes = peak_rss();

        // Which files to resolve again.
        let interrupted = self.store.meta("dirty").is_some() && ch.written.is_empty() && ch.removed.is_empty();
        let everything = first_run || manifests_changed || self.opts.full_resolve || interrupted;
        if ch.written.is_empty() && ch.removed.is_empty() && !everything {
            return Ok(());
        }
        let t = Instant::now();
        progress.set(Stage::Resolving);
        let scope = if everything { None } else { Some(affected(store, &mut ch)?) };
        let families: Vec<Family> = match &scope {
            None => Family::ALL.to_vec(),
            Some((fams, _)) => fams.clone(),
        };

        // Symbols in memory: reuse what the last update left when it covers
        // the families needed, otherwise load.
        let reuse = self.world.as_ref().is_some_and(|w| families.iter().all(|f| w.loaded.contains(f)));
        if reuse {
            let w = self.world.as_mut().expect("checked above");
            for id in &ch.removed {
                w.drop_file(*id, true);
            }
            for id in &ch.written {
                w.reload_file(store, *id)?;
            }
        } else {
            self.world = Some(World::load(store, &families)?);
        }
        report.load_ms = t.elapsed().as_millis();
        let world = self.world.as_mut().expect("loaded above");
        world.settle();
        let world = &*world;

        let t = Instant::now();
        match &scope {
            None => {
                report.files_resolved = resolve::resolve_files(store, &self.root, world, None)?;
                report.full_resolve = true;
            }
            Some((_, plan)) => {
                // Whole families first, then the scattered files of the rest.
                let mut list: Vec<i64> = Vec::new();
                for (fam, files) in plan {
                    match files {
                        None => {
                            report.full_resolve = true;
                            list.extend(world.files.iter().filter(|(_, f)| f.lang.family() == *fam).map(|(id, _)| *id));
                        }
                        Some(files) => list.extend(files.iter().copied()),
                    }
                }
                report.files_resolved = resolve::resolve_files(store, &self.root, world, Some(&list))?;
            }
        }
        report.resolve_ms = t.elapsed().as_millis();
        store.conn.execute("DELETE FROM meta WHERE key = 'dirty'", [])?;

        if ch.structure || manifests_changed || first_run {
            project::refresh(store, &self.root)?;
        }
        if first_run {
            store.compact()?;
        }
        Ok(())
    }
}

/// Module names a file answers to in an import: its stem and its directory.
fn module_names(rel: &str, out: &mut HashSet<String>) {
    let mut segs = rel.rsplit('/');
    if let Some(file) = segs.next() {
        out.insert(file.split('.').next().unwrap_or(file).to_string());
    }
    if let Some(dir) = segs.next() {
        out.insert(dir.to_string());
    }
}

struct Decl {
    key: String,
    name: String,
    extra: String,
    flags: u8,
    kind: SymKind,
}

fn decls_of_extract(ex: &FileExtract) -> Vec<Decl> {
    let mut keys: Vec<String> = Vec::with_capacity(ex.syms.len());
    let mut out = Vec::with_capacity(ex.syms.len());
    for s in &ex.syms {
        // The enclosing symbol's declared detail is part of what a member is:
        // a method under `impl A` is not the same method under `impl B`.
        let (prefix, parent_extra) = match s.parent {
            Some(p) => (keys[p as usize].as_str(), ex.syms[p as usize].extra.as_str()),
            None => ("", ""),
        };
        let key = format!("{prefix}/{}:{}<{parent_extra}>", s.kind as u8, s.name);
        keys.push(key.clone());
        out.push(Decl { key, name: s.name.clone(), extra: s.extra.clone(), flags: s.flags, kind: s.kind });
    }
    out
}

fn decls_of_stored(store: &Store, row: &FileRow) -> Result<Vec<Decl>> {
    let mut stmt = store.conn.prepare_cached(
        "SELECT id, parent_id, kind, name, extra, flags FROM symbols WHERE id >= ?1 AND id < ?2 ORDER BY id",
    )?;
    let mut rows = stmt.query([row.sym_base, row.sym_base + row.sym_count])?;
    let mut keys: HashMap<i64, (String, String)> = HashMap::new();
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        let id: i64 = r.get(0)?;
        let parent: Option<i64> = r.get(1)?;
        let kind = SymKind::from_u8(r.get(2)?);
        let name: String = r.get(3)?;
        let extra: String = r.get(4)?;
        let (prefix, parent_extra) =
            parent.and_then(|p| keys.get(&p)).map(|(k, e)| (k.as_str(), e.as_str())).unwrap_or(("", ""));
        let key = format!("{prefix}/{}:{}<{parent_extra}>", kind as u8, name);
        keys.insert(id, (key.clone(), extra.clone()));
        out.push(Decl { key, name, extra, flags: r.get(5)?, kind });
    }
    Ok(out)
}

/// An import that brings in names without listing them.
fn is_glob(fam: Family, imp: &Import) -> bool {
    imp.name == "*" && (fam != Family::Js || imp.alias.is_empty())
}

fn note_removed(store: &Store, row: &FileRow, existing: &HashMap<String, FileRow>, ch: &mut Changes) -> Result<()> {
    let fam = row.lang.family();
    let names = ch.names.entry(fam).or_default();
    for d in decls_of_stored(store, row)? {
        names.insert(d.name);
    }
    if let Some((path, _)) = existing.iter().find(|(_, r)| r.id == row.id) {
        module_names(path, names);
    }
    ch.stale.push((row.sym_base, row.sym_count));
    ch.structure = true;
    Ok(())
}

fn note_written(
    store: &Store,
    c: &Candidate,
    old: Option<&FileRow>,
    ex: &FileExtract,
    packed: &Packed,
    ch: &mut Changes,
) -> Result<()> {
    let fam = c.lang.family();
    let Some(row) = old else {
        // A new file: everything it declares is new, and so is its module.
        let names = ch.names.entry(fam).or_default();
        names.extend(ex.syms.iter().map(|s| s.name.clone()));
        module_names(&c.rel, names);
        ch.structure = true;
        return Ok(());
    };
    if row.shape != packed.shape || row.sym_count != ex.syms.len() as i64 {
        ch.stale.push((row.sym_base, row.sym_count));
        ch.structure = true;
    }
    // A file that starts or stops being runnable changes the entry points,
    // and so does one that declares routes, now or before.
    if (row.flags ^ ex.flags) & F_ENTRY != 0 || !ex.routes.is_empty() || store.has_routes(row.id)? {
        ch.structure = true;
    }
    if row.surface == packed.surface {
        return Ok(());
    }
    // What a file brings in and passes on is how a route's handler is found
    // in another file, so the routes are worked out again.
    if !ch.structure && store.has_route_entries()? {
        ch.structure = true;
    }
    ch.surfaced.push(row.id);
    let names = ch.names.entry(fam).or_default();

    // Declarations present on one side only, or declared differently.
    let mut tally: HashMap<(String, String, u8), (i32, String, SymKind)> = HashMap::new();
    let stored = decls_of_stored(store, row)?;
    let fresh = decls_of_extract(ex);
    for (sign, decls) in [(1, &stored), (-1, &fresh)] {
        for d in decls {
            tally.entry((d.key.clone(), d.extra.clone(), d.flags)).or_insert((0, d.name.clone(), d.kind)).0 += sign;
        }
    }
    for ((_, extra, _), (n, name, kind)) in tally {
        if n == 0 {
            continue;
        }
        names.insert(name);
        names.extend(pack::tokens(&extra).map(str::to_string));
        // Implementing a trait hands the type the trait's default methods,
        // which are declared somewhere else entirely.
        if kind == SymKind::Impl {
            if let Some((_, tr)) = extra.split_once('|') {
                let tr = tr.rsplit("::").next().unwrap_or(tr);
                // A trait's methods are the symbols right after it in its file.
                let mut stmt = store.conn.prepare_cached(
                    "SELECT m.name FROM symbols t JOIN symbols m ON m.id > t.id AND m.id <= t.id + 4096
                     WHERE t.id = ?1 AND t.kind = 6 AND m.parent_id = t.id",
                )?;
                for id in store.ids_named(tr)? {
                    for m in stmt.query_map([id], |r| r.get::<_, String>(0))? {
                        names.insert(m?);
                    }
                }
            }
        }
    }

    let old_head = store.head(row.id)?;
    let mut imports: HashMap<(String, String, String, u8), i32> = HashMap::new();
    for i in &old_head.imports {
        *imports.entry((i.module.clone(), i.name.clone(), i.alias.clone(), i.flags)).or_default() += 1;
    }
    for i in &ex.imports {
        *imports.entry((i.module.clone(), i.name.clone(), i.alias.clone(), i.flags)).or_default() -= 1;
    }
    for ((module, name, alias, flags), n) in imports {
        if n == 0 {
            continue;
        }
        if is_glob(fam, &Import { module, name: name.clone(), alias: alias.clone(), flags, line: 0 }) {
            // The names a glob brings in are not written down anywhere.
            ch.full.insert(fam);
        }
        names.insert(alias);
        names.insert(name);
    }

    // Changing what a class inherits from re-routes every `self.x()` beneath
    // it, in files that never name the class that changed.
    let class_of = |idx: u32, decls: &[Decl]| decls.get(idx as usize).map(|d| d.name.clone()).unwrap_or_default();
    let mut old_bases: Vec<(String, String, String)> =
        old_head.extends.into_iter().map(|(idx, q, n)| (class_of(idx, &stored), q, n)).collect();
    let mut new_bases: Vec<(String, String, String)> = ex
        .refs
        .iter()
        .filter(|r| matches!(r.kind, RefKind::Extends | RefKind::Implements))
        .filter_map(|r| Some((ex.syms.get(r.from? as usize)?.name.clone(), r.qual.clone(), r.name.clone())))
        .collect();
    old_bases.sort();
    new_bases.sort();
    if old_bases != new_bases {
        ch.full.insert(fam);
    }
    Ok(())
}

/// Per family: None to resolve all of it, or the files to resolve.
type Plan = Vec<(Family, Option<Vec<i64>>)>;

/// Expands a batch of changes to every file whose edges may differ.
fn affected(store: &Store, ch: &mut Changes) -> Result<(Vec<Family>, Plan)> {
    let c = &store.conn;
    // Files with an edge into a symbol that no longer exists.
    {
        let mut stmt = c.prepare_cached(
            "SELECT DISTINCT COALESCE(s.file_id, -e.src_sym) FROM edges e LEFT JOIN symbols s ON s.id = e.src_sym
             WHERE e.dst_sym >= ?1 AND e.dst_sym < ?2",
        )?;
        for &(base, count) in &ch.stale {
            for src in stmt.query_map([base, base + count], |r| r.get::<_, i64>(0))? {
                ch.resolve.insert(src?);
            }
        }
    }
    // Files that depend on a file whose declarations changed.
    let surfaced: HashSet<i64> = ch.surfaced.iter().copied().collect();
    ch.resolve.extend(store.dependents(&surfaced)?);

    let mut lang_of: HashMap<i64, Family> = HashMap::new();
    let mut totals: HashMap<Family, usize> = HashMap::new();
    {
        let mut stmt = c.prepare("SELECT id, lang FROM files")?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let fam = Lang::from_u8(r.get(1)?).family();
            lang_of.insert(r.get(0)?, fam);
            *totals.entry(fam).or_default() += 1;
        }
    }

    // Files that refer to a name whose meaning changed.
    let hashes: HashMap<Family, Vec<u64>> = ch
        .names
        .iter()
        .filter(|(fam, names)| !names.is_empty() && !ch.full.contains(fam))
        .map(|(fam, names)| (*fam, names.iter().filter(|n| !n.is_empty()).map(|n| pack::name_hash(n)).collect()))
        .collect();
    if !hashes.is_empty() {
        let mut stmt = c.prepare("SELECT file_id, mentions FROM file_head")?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let id: i64 = r.get(0)?;
            let Some(h) = lang_of.get(&id).and_then(|fam| hashes.get(fam)) else { continue };
            if pack::mentions_any(r.get_ref(1)?.as_blob()?, h) {
                ch.resolve.insert(id);
            }
        }
    }

    let mut per: HashMap<Family, Vec<i64>> = HashMap::new();
    for id in &ch.resolve {
        // Removed files are still in the set when something depended on them.
        if let Some(fam) = lang_of.get(id) {
            per.entry(*fam).or_default().push(*id);
        }
    }
    for fam in &ch.full {
        per.entry(*fam).or_default();
    }
    let mut plan: Plan = Vec::new();
    for (fam, files) in per {
        let total = totals.get(&fam).copied().unwrap_or(0).max(1);
        let all = ch.full.contains(&fam) || files.len() as f64 > total as f64 * FULL_RESOLVE_SHARE;
        plan.push((fam, if all { None } else { Some(files) }));
    }
    plan.sort_by_key(|(fam, _)| *fam);
    Ok((plan.iter().map(|(f, _)| *f).collect(), plan))
}

fn mtime_of(meta: &std::fs::Metadata) -> i64 {
    meta.modified().ok().and_then(|m| m.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// Source files to index, and the manifests seen on the way.
fn scan(root: &Path, report: &mut IndexReport) -> (Vec<Candidate>, Vec<project::Manifest>) {
    let mut out = Vec::new();
    let mut manifests = Vec::new();
    let walker = ignore::WalkBuilder::new(root)
        .require_git(false)
        .filter_entry(|e| {
            let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
            !(is_dir && e.file_name().to_str().map(|n| SKIP_DIRS.contains(&n)).unwrap_or(false))
        })
        .build();
    for entry in walker.flatten() {
        if !entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
            continue;
        }
        let Ok(rel) = entry.path().strip_prefix(root) else { continue };
        let rel = rel.to_string_lossy().replace('\\', "/");
        let is_manifest = entry.file_name().to_str().is_some_and(project::is_manifest);
        let lang = Lang::from_path(entry.path());
        if !is_manifest && lang.is_none() {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        if is_manifest {
            manifests.push(project::Manifest { path: rel.clone(), size: meta.len(), mtime: mtime_of(&meta) });
        }
        let Some(lang) = lang else { continue };
        if meta.len() > MAX_FILE_BYTES {
            report.files_skipped += 1;
            continue;
        }
        out.push(Candidate { abs: entry.path().to_path_buf(), rel, lang, size: meta.len() as i64, mtime: mtime_of(&meta) });
    }
    manifests.sort_by(|a, b| a.path.cmp(&b.path));
    (out, manifests)
}

fn parse_one(idx: usize, c: &Candidate, existing: Option<&FileRow>) -> Parsed {
    let Ok(src) = std::fs::read(&c.abs) else { return Parsed::Skipped };
    let mut hash = [0u8; 16];
    hash.copy_from_slice(&blake3::hash(&src).as_bytes()[..16]);
    if let Some(row) = existing {
        if row.hash == hash {
            return Parsed::Unchanged { file_id: row.id, size: c.size, mtime: c.mtime };
        }
    }
    if looks_minified(&src) {
        return Parsed::Skipped;
    }
    let mut flags = 0u8;
    if is_test_path(&c.rel) {
        flags |= F_TEST;
    }
    let extract = lang::extract(c.lang, &src);
    let packed = Packed::new(&extract);
    Parsed::Changed { idx, hash, flags, extract: Box::new(extract), packed: Box::new(packed) }
}

fn looks_minified(src: &[u8]) -> bool {
    if src.len() < 20_000 {
        return false;
    }
    let lines = src.iter().filter(|b| **b == b'\n').count().max(1);
    src.len() / lines > 400
}

pub fn is_test_path(rel: &str) -> bool {
    let lower = rel.to_ascii_lowercase();
    let segs: Vec<&str> = lower.split('/').collect();
    // `flows.e2e.ts`, `api.e2e-spec.ts`, `flags.integration-test.ts`.
    let marked = |file: &str| {
        let parts: Vec<&str> = file.split('.').collect();
        parts.len() > 2 && parts[1..parts.len() - 1].iter().any(|p| matches!(*p, "e2e" | "cy") || p.ends_with("-test") || p.ends_with("-spec") || p.ends_with("-e2e"))
    };
    // The folder an app keeps its browser tests in is called after what runs
    // them; the package of that name is the thing itself.
    let runner = |n: usize| matches!(segs[n], "playwright" | "cypress") && n + 1 < segs.len() && (n == 0 || segs[n - 1] != "packages");
    marked(segs[segs.len() - 1]) || (0..segs.len()).any(runner) || segs.iter().any(|&seg| {
        matches!(seg, "test" | "tests" | "__tests__" | "__mocks__" | "__fixtures__" | "testing" | "e2e" | "benches" | "fixtures")
            || seg.starts_with("test_")
            || seg.contains(".test.")
            || seg.contains(".spec.")
            || seg.ends_with("_test.py")
            || seg.ends_with("_test.rs")
            // A file of tests beside the code it tests: Django's `tests.py`,
            // a Rust module's `tests.rs`, and what pytest shares between them.
            || seg.split_once('.').is_some_and(|(stem, _)| stem == "tests")
            || seg == "conftest.py"
    })
}

/// Peak resident memory of this process, in bytes.
pub fn peak_rss() -> u64 {
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    // SAFETY: `usage` is a valid, writable rusage struct for the duration of the call.
    if unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) } != 0 {
        return 0;
    }
    let max = usage.ru_maxrss as u64;
    // macOS reports bytes, Linux reports kilobytes.
    if cfg!(target_os = "macos") { max } else { max * 1024 }
}

/// Where Recon keeps what it writes: indexes, settings, what was open last.
pub fn data_dir() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    if cfg!(target_os = "macos") { home.join("Library/Application Support/recon") } else { home.join(".local/share/recon") }
}

/// Default index location: the app data folder, never inside the repository.
pub fn default_db_path(root: &Path) -> PathBuf {
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let name = root.file_name().and_then(|n| n.to_str()).unwrap_or("repo");
    let tag = &blake3::hash(root.to_string_lossy().as_bytes()).to_hex()[..10];
    data_dir().join("indexes").join(format!("{name}-{tag}.db"))
}

#[cfg(test)]
mod tests {
    use super::is_test_path;

    #[test]
    fn test_code_is_told_by_where_it_is_and_what_it_is_called() {
        for path in [
            "tests/unit/a.py",
            "src/__tests__/a.ts",
            "pkg/test_views.py",
            "src/a.test.ts",
            "src/a.spec.tsx",
            "pkg/views_test.py",
            "src/parse_test.rs",
            // A file of tests beside the code it tests.
            "blog/tests.py",
            "crates/watch/src/snapshot/tests.rs",
            "web/parts/tests.ts",
            "conftest.py",
            "app/conftest.py",
            "apps/web/playwright/login.e2e.ts",
            "apps/web/playwright/lib/users.ts",
            "cypress/support/commands.ts",
            "src/bookings.e2e-spec.ts",
            "features/flags/features.repository.integration-test.ts",
            "lib/__mocks__/prisma.ts",
        ] {
            assert!(is_test_path(path), "{path} is test code");
        }
        for path in [
            "blog/views.py",
            // The command that runs tests ships with the framework.
            "django/core/management/commands/test.py",
            "src/flask/testing.py",
            "tracdb/testutils.py",
            "src/contest.py",
            "src/latest.ts",
            "tooling/workflows/run_tests.rs",
            "vitest.config.mts",
            "packages/playwright/src/index.ts",
            "src/platform/playwright.ts",
            "src/latest-test.ts",
            "src/a.b.ts",
        ] {
            assert!(!is_test_path(path), "{path} is not test code");
        }
    }
}
