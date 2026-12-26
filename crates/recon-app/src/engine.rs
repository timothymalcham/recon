//! The index, kept up to date on its own thread. The window never waits for
//! it: it reads the progress counters while a run is going and is handed a
//! fresh map whenever the index changes.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};

use anyhow::{Context, Result};
use recon_core::atlas::Atlas;
use recon_core::index::{IndexOptions, IndexReport, Indexer, Progress, default_db_path};
use recon_core::store::Store;
use recon_core::watch::{WatchOptions, watch};

pub enum Event {
    /// The map as the index now has it.
    Map(Arc<Atlas>),
    /// A run finished.
    Indexed,
    Failed(String),
}

pub struct Engine {
    pub root: PathBuf,
    pub db: PathBuf,
    pub progress: Arc<Progress>,
    events: Receiver<Event>,
    stop: Arc<AtomicBool>,
}

impl Engine {
    /// Starts indexing and then watching `root`. An index from an earlier run
    /// is shown at once, before it has been checked against the files.
    pub fn start(root: &Path, db: Option<PathBuf>) -> Result<Engine> {
        let root = root.canonicalize().with_context(|| format!("cannot open {}", root.display()))?;
        let db = db.unwrap_or_else(|| default_db_path(&root));
        let progress: Arc<Progress> = Arc::default();
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, events) = channel();
        let worker = Worker { root: root.clone(), db: db.clone(), progress: progress.clone(), stop: stop.clone(), tx };
        std::thread::Builder::new().name("recon-index".into()).spawn(move || {
            let tx = worker.tx.clone();
            if let Err(e) = worker.run() {
                let _ = tx.send(Event::Failed(format!("{e:#}")));
            }
        })?;
        Ok(Engine { root, db, progress, events, stop })
    }

    /// What has happened since the last call. Never waits.
    pub fn poll(&self) -> Vec<Event> {
        self.events.try_iter().collect()
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

struct Worker {
    root: PathBuf,
    db: PathBuf,
    progress: Arc<Progress>,
    stop: Arc<AtomicBool>,
    tx: Sender<Event>,
}

impl Worker {
    fn run(self) -> Result<()> {
        let mut indexer = Indexer::open(&self.root, &self.db, IndexOptions::default())?;
        indexer.progress = self.progress.clone();
        // A second connection for reading the map, so building it does not
        // depend on what the indexer is in the middle of.
        let reader = Store::open_reader(&self.db)?;
        if reader.count("files")? > 0 {
            self.send_map(&reader)?;
        }
        let report = indexer.sync()?;
        self.report(&reader, &report)?;
        watch(&mut indexer, &WatchOptions::default(), &self.stop, |report| {
            // The watcher carries on whatever happens to one update's map.
            let _ = self.report(&reader, report);
        })
    }

    fn send_map(&self, reader: &Store) -> Result<()> {
        let _ = self.tx.send(Event::Map(Arc::new(Atlas::load(reader)?)));
        Ok(())
    }

    fn report(&self, reader: &Store, report: &IndexReport) -> Result<()> {
        if report.files_parsed + report.files_removed + report.files_resolved > 0 {
            self.send_map(reader)?;
        }
        let _ = self.tx.send(Event::Indexed);
        Ok(())
    }
}
