//! What each route and program does and what it reaches, for the page that
//! lists them: the first sentence written over the function it starts in, and
//! the ends of the paths from there. Read on a thread, the first time the
//! page is looked at after the index has changed. Nothing is asked of the model.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use recon_core::about;
use recon_core::project::EntryKind;
use recon_core::query::{self, EntryPoint, Start};
use recon_core::store::Store;

use crate::guide::{MAX_FLOWS, ends_said, varied};

/// An entry point by its name and its file, since the index gives out new ids.
pub type Key = (String, String);

/// So many are handed over at a time, so that the page fills in as they are read.
const EACH: usize = 24;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Entered {
    /// What is written of it.
    pub does: String,
    /// What it reaches, and how much of that, from its start, is what it writes.
    pub touch: String,
    pub wrote: usize,
}

#[derive(Default)]
pub struct Reading {
    due: Option<Receiver<Vec<(Key, Entered)>>>,
    asked: bool,
}

impl Reading {
    /// The index has changed, so all of it is to be read again. What was
    /// being read is of the index as it was, and its thread stops.
    pub fn again(&mut self) {
        *self = Reading::default();
    }

    /// Has the entry points read, unless they have been.
    pub fn ask(&mut self, root: PathBuf, db: PathBuf, entries: &[EntryPoint]) {
        if std::mem::replace(&mut self.asked, true) {
            return;
        }
        let entries = entries.to_vec();
        let (tx, rx) = channel();
        self.due = Some(rx);
        std::thread::spawn(move || {
            let Ok(store) = Store::open_reader(&db) else { return };
            let mut open: (String, String) = Default::default();
            for some in entries.chunks(EACH) {
                let read = some.iter().map(|e| ((e.name.clone(), e.path.clone()), read(&store, &root, e, &mut open))).collect();
                // Nobody is waiting for it any more.
                if tx.send(read).is_err() {
                    return;
                }
            }
        });
    }

    /// Takes what has been read since. Returns whether anything was.
    pub fn take(&mut self, into: &mut HashMap<Key, Entered>) -> bool {
        let mut any = false;
        while let Some(due) = &self.due {
            match due.try_recv() {
                Ok(read) => {
                    into.extend(read);
                    any = true;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => self.due = None,
            }
        }
        any
    }
}

/// `open` is the file read last: routes of one file come one after another.
fn read(store: &Store, root: &std::path::Path, e: &EntryPoint, open: &mut (String, String)) -> Entered {
    let mut of_code = || {
        if open.0 != e.path {
            *open = (e.path.clone(), std::fs::read_to_string(root.join(&e.path)).unwrap_or_default());
        }
        about::of_symbol(&e.path, &open.1, e.line)
    };
    // A program is what its file says it is; a route is one function of many.
    let does = match e.kind {
        EntryKind::Route => e.sym.and_then(|_| of_code()),
        _ => about::of_file(root, &e.path).or_else(|| about::of_dir(root, e.path.strip_suffix("/src/main.rs").or(e.path.strip_suffix("/src/lib.rs"))?)),
    };
    let start = e.sym.map_or(Start::File(e.file), Start::Function);
    let flows = if e.kind == EntryKind::Library { Vec::new() } else { query::flows(store, start, MAX_FLOWS * 4).unwrap_or_default() };
    let (touch, wrote) = ends_said(&varied(flows, MAX_FLOWS));
    Entered { does: does.unwrap_or_default(), touch, wrote }
}
