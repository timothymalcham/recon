//! What the map says of each part besides its name and size: what it is for,
//! in its own words, or failing that what is in it by name. The files are read
//! on a thread, for what is on the map and no more, and nothing is asked of
//! the model.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use gpui::SharedString;
use recon_core::store::Store;
use recon_core::{about, atlas};

use crate::canvas::MapView;
use crate::geom::ease;
use crate::scene::Kind;

/// How long a line takes to appear once it has been read.
const FADE: Duration = Duration::from_millis(200);
/// How many names are read of what is in a part that says nothing of itself.
const NAMES: usize = 12;

#[derive(Clone, Default, PartialEq)]
struct Said {
    about: Option<SharedString>,
    names: Vec<String>,
}

/// What has to be read to know it.
enum Want {
    Dir,
    /// A file, with its id in the index if the names in it are not known yet.
    File(Option<i64>),
    Symbol(u32),
}

#[derive(Default)]
pub(crate) struct Abouts {
    /// The keys of what has been asked for since the index last changed.
    asked: HashSet<String>,
    known: HashMap<String, (Said, Instant)>,
    due: Vec<Receiver<Vec<(String, Said)>>>,
    fresh_until: Option<Instant>,
}

impl Abouts {
    /// The index has changed, so what is known may not be so any more. It is
    /// shown until it has been read again.
    pub fn again(&mut self) {
        self.asked.clear();
    }

    pub fn fading(&self, now: Instant) -> bool {
        self.fresh_until.is_some_and(|at| now < at)
    }

    /// What a part says it is for, if that is known.
    pub fn of(&self, key: &str) -> Option<&SharedString> {
        self.known.get(key)?.0.about.as_ref()
    }

    /// How much of that is to be seen yet.
    pub fn seen(&self, key: &str, now: Instant) -> f32 {
        self.known.get(key).map_or(0.0, |k| ease(now.saturating_duration_since(k.1).as_secs_f32() / FADE.as_secs_f32()))
    }

    /// The largest things in a part, by name.
    pub fn names(&self, key: &str) -> &[String] {
        self.known.get(key).map_or(&[], |k| &k.0.names)
    }
}

fn read(root: PathBuf, db: PathBuf, wants: Vec<(String, Want, Vec<String>)>) -> Vec<(String, Said)> {
    let mut store: Option<Store> = None;
    // The functions on a map are mostly those of one file.
    let mut open: (String, String) = Default::default();
    let mut out = Vec::with_capacity(wants.len());
    for (key, want, mut names) in wants {
        let said = match want {
            Want::Dir => about::of_dir(&root, &key),
            Want::File(id) => {
                let said = about::of_file(&root, &key);
                if let Some(id) = id.filter(|_| said.is_none()) {
                    if store.is_none() {
                        store = Store::open_reader(&db).ok();
                    }
                    names = store.as_ref().and_then(|s| atlas::largest_in(s, id, NAMES).ok()).unwrap_or_default();
                }
                said
            }
            Want::Symbol(line) => {
                let path = key.split('#').next().unwrap_or("");
                if open.0 != path {
                    open = (path.to_string(), std::fs::read_to_string(root.join(path)).unwrap_or_default());
                }
                about::of_symbol(path, &open.1, line)
            }
        };
        names.retain(|n| telling(n));
        out.push((key, Said { about: said.map(Into::into), names }));
    }
    out
}

impl MapView {
    /// Has what is on the map read, where it has not been.
    pub(crate) fn ask_abouts(&mut self) {
        let (Some(scene), Some(engine)) = (&self.scene, &self.engine) else { return };
        let mut wants = Vec::new();
        // A long list is read as it is scrolled through.
        let rows = self.plan.cards.iter().flat_map(|c| c.rows.iter().filter(|r| !r.part.rest && r.rect.intersects(&c.body)).map(|r| r.part.item));
        let boxes = self.plan.cards.iter().filter(|c| c.kind == crate::tree::Kind::Home).flat_map(|c| &c.slabs).filter(|s| !s.part.rest).map(|s| s.part.item);
        for at in rows.chain(boxes).chain(self.path.iter().copied()) {
            let item = &scene.items[at];
            if !self.abouts.asked.insert(item.key.clone()) {
                continue;
            }
            let (want, names) = match item.kind {
                Kind::Sym(_) => (Want::Symbol(item.line), scene.largest(at, NAMES)),
                Kind::File if scene.needs_file(at).is_some() => (Want::File(item.file), Vec::new()),
                Kind::File => (Want::File(None), scene.largest(at, NAMES)),
                _ => (Want::Dir, scene.largest(at, NAMES)),
            };
            wants.push((item.key.clone(), want, names));
        }
        if wants.is_empty() {
            return;
        }
        let (tx, rx) = channel();
        let (root, db) = (engine.root.clone(), engine.db.clone());
        std::thread::spawn(move || {
            let _ = tx.send(read(root, db, wants));
        });
        self.abouts.due.push(rx);
    }

    /// Takes what has been read. Returns whether anything has.
    pub(crate) fn drain_abouts(&mut self) -> bool {
        let now = Instant::now();
        let abouts = &mut self.abouts;
        let mut any = false;
        abouts.due.retain(|due| match due.try_recv() {
            Ok(read) => {
                for (key, said) in read {
                    if abouts.known.get(&key).is_none_or(|k| k.0 != said) {
                        abouts.known.insert(key, (said, now));
                    }
                }
                any = true;
                false
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => true,
            Err(_) => false,
        });
        if any {
            abouts.fresh_until = Some(now + FADE);
        }
        any
    }
}

/// Whether a name says anything of what it is in: every Python package has
/// one of these, everything has tests, and a letter is a type's own.
fn telling(name: &str) -> bool {
    let last = name.rsplit('/').next().unwrap_or(name);
    let bare = last.strip_prefix("impl ").unwrap_or(last);
    bare.chars().count() > 2 && !["__init__.py", "tests", "test", "__tests__", "tests.rs", "tests.py"].contains(&last)
}
