//! Scan → hash → parse → write → resolve, with every phase timed.

use std::path::{Path, PathBuf};
use std::sync::mpsc::sync_channel;
use std::time::{Instant, UNIX_EPOCH};

use anyhow::{Context, Result};
use rayon::prelude::*;

use crate::lang;
use crate::model::*;
use crate::resolve::{self, ResolveStats};
use crate::store::{NewFile, Store};

/// Files larger than this are almost always generated or vendored.
const MAX_FILE_BYTES: u64 = 1_500_000;
/// Directories skipped even when no ignore file lists them.
const SKIP_DIRS: &[&str] = &[
    "node_modules", "target", "dist", "build", "out", "vendor", "__pycache__", "venv",
    "site-packages", "third_party", "coverage",
];

pub struct IndexOptions {
    /// Worker threads. Zero means half the available cores.
    pub threads: usize,
}

#[derive(Debug, Default)]
pub struct IndexReport {
    pub files_seen: usize,
    pub files_parsed: usize,
    pub files_removed: usize,
    pub files_skipped: usize,
    pub source_bytes: u64,
    pub loc: i64,
    pub symbols: i64,
    pub imports: i64,
    pub refs: i64,
    pub edges: i64,
    pub file_deps: i64,
    pub threads: usize,
    pub scan_ms: u128,
    pub parse_ms: u128,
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
    Changed { idx: usize, hash: [u8; 16], flags: u8, extract: FileExtract },
    Skipped,
}

pub fn index(root: &Path, db_path: &Path, opts: &IndexOptions) -> Result<IndexReport> {
    let started = Instant::now();
    let root = root.canonicalize().with_context(|| format!("cannot open {}", root.display()))?;
    let store = Store::open(db_path)?;
    let mut report = IndexReport::default();

    // 1. Scan. Size and mtime decide which files need to be read at all.
    let t = Instant::now();
    let candidates = scan(&root, &mut report);
    let existing = store.existing_files()?;
    let seen: std::collections::HashSet<&str> = candidates.iter().map(|c| c.rel.as_str()).collect();
    let removed: Vec<i64> =
        existing.iter().filter(|(p, _)| !seen.contains(p.as_str())).map(|(_, r)| r.id).collect();
    let work: Vec<usize> = candidates
        .iter()
        .enumerate()
        .filter(|(_, c)| match existing.get(&c.rel) {
            Some(row) => row.size != c.size || row.mtime != c.mtime,
            None => true,
        })
        .map(|(i, _)| i)
        .collect();
    report.files_seen = candidates.len();
    report.files_removed = removed.len();
    report.source_bytes = candidates.iter().map(|c| c.size as u64).sum();
    report.scan_ms = t.elapsed().as_millis();

    // 2. Parse in parallel, write on this thread. The channel is bounded so
    //    parsed-but-unwritten files cannot pile up in memory.
    let t = Instant::now();
    let threads = if opts.threads == 0 {
        (std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2) / 2).max(1)
    } else {
        opts.threads
    };
    report.threads = threads;
    let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build()?;
    let (tx, rx) = sync_channel::<Parsed>(128);
    let mut changed = !removed.is_empty();

    std::thread::scope(|scope| -> Result<()> {
        let candidates = &candidates;
        let existing = &existing;
        let work = &work;
        scope.spawn(move || {
            pool.install(|| {
                work.par_iter().for_each_with(tx, |tx, &idx| {
                    let _ = tx.send(parse_one(idx, &candidates[idx], existing.get(&candidates[idx].rel)));
                });
            });
        });

        let tx_db = store.conn.unchecked_transaction()?;
        for id in &removed {
            store.clear_file(*id, true)?;
        }
        let mut next_sym = store.next_symbol_id()?;
        for parsed in rx {
            match parsed {
                Parsed::Unchanged { file_id, size, mtime } => store.touch(file_id, size, mtime)?,
                Parsed::Skipped => report.files_skipped += 1,
                Parsed::Changed { idx, hash, flags, extract } => {
                    let c = &candidates[idx];
                    let new = NewFile { path: &c.rel, lang: c.lang, size: c.size, mtime: c.mtime, hash, flags };
                    store.write_file(existing.get(&c.rel).map(|r| r.id), &new, &extract, &mut next_sym)?;
                    report.files_parsed += 1;
                    changed = true;
                }
            }
        }
        tx_db.commit()?;
        Ok(())
    })?;
    report.parse_ms = t.elapsed().as_millis();
    report.parse_rss_bytes = peak_rss();

    // 3. Resolve. Cross-file edges depend on the whole symbol table, so any
    //    change re-derives them. This is the phase to make incremental later.
    let t = Instant::now();
    if changed || store.count("edges")? == 0 {
        report.resolve = Some(resolve::resolve(&store, &root)?);
    }
    report.resolve_ms = t.elapsed().as_millis();

    store.conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
    report.loc = store.conn.query_row("SELECT COALESCE(SUM(loc), 0) FROM files", [], |r| r.get(0))?;
    report.symbols = store.count("symbols")?;
    report.imports = store.count("imports")?;
    report.refs = store.count("refs")?;
    report.edges = store.count("edges")?;
    report.file_deps = store.count("file_deps")?;
    report.db_bytes = std::fs::metadata(db_path).map(|m| m.len()).unwrap_or(0);
    report.peak_rss_bytes = peak_rss();
    report.total_ms = started.elapsed().as_millis();
    Ok(report)
}

fn scan(root: &Path, report: &mut IndexReport) -> Vec<Candidate> {
    let mut out = Vec::new();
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
        let Some(lang) = Lang::from_path(entry.path()) else { continue };
        let Ok(meta) = entry.metadata() else { continue };
        if meta.len() > MAX_FILE_BYTES {
            report.files_skipped += 1;
            continue;
        }
        let mtime = meta
            .modified()
            .ok()
            .and_then(|m| m.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        let Ok(rel) = entry.path().strip_prefix(root) else { continue };
        let rel = rel.to_string_lossy().replace('\\', "/");
        out.push(Candidate { abs: entry.path().to_path_buf(), rel, lang, size: meta.len() as i64, mtime });
    }
    out
}

fn parse_one(idx: usize, c: &Candidate, existing: Option<&crate::store::FileRow>) -> Parsed {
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
    Parsed::Changed { idx, hash, flags, extract: lang::extract(c.lang, &src) }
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
    lower.split('/').any(|seg| {
        matches!(seg, "test" | "tests" | "__tests__" | "testing" | "e2e" | "benches" | "fixtures")
            || seg.starts_with("test_")
            || seg.contains(".test.")
            || seg.contains(".spec.")
            || seg.ends_with("_test.py")
            || seg.ends_with("_test.rs")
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

/// Default index location: the app data folder, never inside the repository.
pub fn default_db_path(root: &Path) -> PathBuf {
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let name = root.file_name().and_then(|n| n.to_str()).unwrap_or("repo");
    let tag = &blake3::hash(root.to_string_lossy().as_bytes()).to_hex()[..10];
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    let base = if cfg!(target_os = "macos") {
        home.join("Library/Application Support/recon")
    } else {
        home.join(".local/share/recon")
    };
    base.join("indexes").join(format!("{name}-{tag}.db"))
}
