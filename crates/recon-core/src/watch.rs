//! Keeps an index in step with the files as they change on disk.
//!
//! File events are gathered until the repository has been quiet for a moment,
//! then applied as one batch. A batch that touches only source files updates
//! just those files; anything broader (a manifest, an ignore file, a moved
//! directory, a branch switch) falls back to a full walk, which is cheap
//! because unchanged files are skipped by size and modified time.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use anyhow::Result;
use ignore::gitignore::Gitignore;
use notify::{RecursiveMode, Watcher};

use crate::index::{IndexReport, Indexer, SKIP_DIRS};
use crate::model::Lang;
use crate::project;

pub struct WatchOptions {
    /// How long the repository must be quiet before a batch is applied.
    pub quiet: Duration,
    /// A batch is applied at the latest this long after its first event.
    pub max_wait: Duration,
    /// Symbols are kept in memory between updates, and freed after this long
    /// without one.
    pub release_after: Duration,
    /// Past this many paths a full walk is simpler than naming them.
    pub max_batch: usize,
}

impl Default for WatchOptions {
    fn default() -> Self {
        WatchOptions {
            quiet: Duration::from_millis(150),
            max_wait: Duration::from_millis(1500),
            release_after: Duration::from_secs(45),
            max_batch: 400,
        }
    }
}

/// True for a path the full walk would never index: inside a hidden, build or
/// vendored directory, or matched by an ignore file.
pub fn is_ignored(root: &Path, rel: &str) -> bool {
    let mut parts: Vec<&str> = rel.split('/').collect();
    let file = parts.pop().unwrap_or("");
    if file.starts_with('.') || parts.iter().any(|p| p.starts_with('.') || SKIP_DIRS.contains(p)) {
        return true;
    }
    // Ignore files, nearest directory first: the deepest one that has an
    // opinion about the path wins, as in git.
    let abs = root.join(rel);
    let mut dir = abs.parent();
    while let Some(d) = dir {
        for name in [".ignore", ".gitignore"] {
            let file = d.join(name);
            if !file.is_file() {
                continue;
            }
            let (rules, _) = Gitignore::new(&file);
            match rules.matched_path_or_any_parents(&abs, false) {
                ignore::Match::Ignore(_) => return true,
                ignore::Match::Whitelist(_) => return false,
                ignore::Match::None => {}
            }
        }
        if d == root {
            break;
        }
        dir = d.parent();
    }
    false
}

/// Could a change at this path alter the index?
fn relevant(root: &Path, path: &Path) -> bool {
    let Ok(rel) = path.strip_prefix(root) else { return false };
    let mut comps: Vec<&str> = rel.iter().filter_map(|c| c.to_str()).collect();
    let Some(name) = comps.pop() else { return false };
    if comps.iter().any(|c| c.starts_with('.') || SKIP_DIRS.contains(c)) {
        return false;
    }
    if name == ".gitignore" || name == ".ignore" || project::is_manifest(name) {
        return true;
    }
    if name.starts_with('.') || SKIP_DIRS.contains(&name) {
        return false;
    }
    // A name without an extension may be a directory that moved.
    Lang::from_path(path).is_some() || !name.contains('.')
}

/// Watches the indexer's repository until `stop` is set, calling `on_update`
/// after every batch that changed the index.
pub fn watch(
    indexer: &mut Indexer,
    opts: &WatchOptions,
    stop: &AtomicBool,
    mut on_update: impl FnMut(&IndexReport),
) -> Result<()> {
    let root = indexer.root().to_path_buf();
    let (tx, rx) = channel::<notify::Result<notify::Event>>();
    let mut watcher = notify::recommended_watcher(tx)?;
    watcher.watch(&root, RecursiveMode::Recursive)?;
    indexer.keep_world = true;

    let mut pending: HashSet<PathBuf> = HashSet::new();
    let mut overflow = false;
    let mut first_event: Option<Instant> = None;
    let mut last_event = Instant::now();
    let mut last_update = Instant::now();
    let tick = Duration::from_millis(50);

    while !stop.load(Ordering::Relaxed) {
        match rx.recv_timeout(tick) {
            Ok(Ok(event)) => {
                if event.need_rescan() {
                    overflow = true;
                }
                if matches!(event.kind, notify::EventKind::Access(_)) {
                    continue;
                }
                for p in event.paths {
                    if relevant(&root, &p) {
                        pending.insert(p);
                        first_event.get_or_insert_with(Instant::now);
                        last_event = Instant::now();
                    }
                }
                continue;
            }
            Ok(Err(_)) => {
                // The watcher lost track; only a full walk is trustworthy now.
                overflow = true;
                first_event.get_or_insert_with(Instant::now);
                continue;
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }

        let due = first_event.is_some_and(|t| last_event.elapsed() >= opts.quiet || t.elapsed() >= opts.max_wait);
        if due {
            let paths: Vec<PathBuf> = pending.drain().collect();
            let full = std::mem::take(&mut overflow) || paths.len() > opts.max_batch;
            first_event = None;
            let report = match if full { None } else { indexer.update(&paths)? } {
                Some(r) => r,
                None => indexer.sync()?,
            };
            last_update = Instant::now();
            if report.files_parsed + report.files_removed + report.files_resolved > 0 {
                on_update(&report);
            }
        } else if indexer.holds_world() && last_update.elapsed() >= opts.release_after {
            indexer.release();
        }
    }
    indexer.keep_world = false;
    indexer.release();
    Ok(())
}
