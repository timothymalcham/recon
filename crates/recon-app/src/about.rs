//! What the map says of each part besides its name and size: what it is for,
//! in its own words, or failing that what is in it. The files are read on a
//! thread, for what is on the map and no more, and nothing is asked of the model.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use gpui::{SharedString, Window};
use recon_core::store::Store;
use recon_core::{about, atlas};

use crate::canvas::MapView;
use crate::geom::ease;
use crate::pen::{BODY, Face, Pen, SMALL};
use crate::scene::{Kind, Part};
use crate::treemap::Cell;

/// How long a line takes to appear once it has been read.
const FADE: Duration = Duration::from_millis(200);
/// How many names are read of what is in a part that says nothing of itself.
const NAMES: usize = 12;
/// A cell has to be this wide and tall to be given more than its name and size.
const ROOM: (f32, f32) = (84.0, 62.0);
/// Lines longer than this are hard to read, however wide the cell is.
const MEASURE: f32 = 340.0;
/// Under the name and the size.
const TOP: f32 = 42.0;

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

/// Text in a cell, each line with its place from the cell's top left.
#[derive(Clone, Default)]
pub(crate) struct Blurb {
    pub lines: Vec<(f32, f32, SharedString)>,
    /// For a block with parts in it: said after its name, in the room there is.
    pub headline: Option<SharedString>,
    since: Option<Instant>,
}

impl Blurb {
    /// How far it has appeared.
    pub fn seen(&self, now: Instant) -> f32 {
        self.since.map_or(1.0, |at| ease(now.saturating_duration_since(at).as_secs_f32() / FADE.as_secs_f32()))
    }
}

#[derive(Default)]
pub(crate) struct Abouts {
    /// The keys of what has been asked for since the index last changed.
    asked: HashSet<String>,
    known: HashMap<String, (Said, Instant)>,
    due: Vec<Receiver<Vec<(String, Said)>>>,
    /// For each block, the names of those it uses.
    uses: HashMap<Part, Vec<String>>,
    pub blurbs: HashMap<Part, Blurb>,
    pub stale: bool,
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
        out.push((key, Said { about: said.map(Into::into), names }));
    }
    out
}

impl MapView {
    /// Has what is on the map read, where it has not been.
    pub(crate) fn ask_abouts(&mut self, moved: bool) {
        let (Some(scene), Some(engine)) = (&self.scene, &self.engine) else { return };
        self.abouts.stale = true;
        if moved {
            self.abouts.uses = scene.uses(&self.shown);
        }
        let mut wants = Vec::new();
        for part in self.plan.cells.iter().map(|c| c.part).chain(self.selected).filter(|p| !p.rest && p.item != 0) {
            let item = &scene.items[part.item];
            if !self.abouts.asked.insert(item.key.clone()) {
                continue;
            }
            let (want, names) = match item.kind {
                Kind::Sym(_) => (Want::Symbol(item.line), scene.largest(part.item, NAMES)),
                Kind::File if scene.needs_file(part.item).is_some() => (Want::File(item.file), Vec::new()),
                Kind::File => (Want::File(None), scene.largest(part.item, NAMES)),
                _ => (Want::Dir, scene.largest(part.item, NAMES)),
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
            abouts.stale = true;
            abouts.fresh_until = Some(now + FADE);
        }
        any
    }

    /// Fits what is known into the cells of the map as it is laid out now.
    pub(crate) fn write_blurbs(&mut self, window: &mut Window) {
        if !std::mem::take(&mut self.abouts.stale) {
            return;
        }
        let Some(scene) = &self.scene else { return };
        let (pen, abouts) = (&self.pen, &self.abouts);
        let drawn: HashSet<Part> = self.plan.cells.iter().map(|c| c.part).collect();
        let mut blurbs = HashMap::new();
        for cell in &self.plan.cells {
            let left = if cell.block.is_some() { 7.0 } else { 10.0 };
            if cell.part.rest {
                // What is left over is told by name, as far as there is room.
                let Some(block) = self.shown.block(cell.block.unwrap_or(cell.part)).filter(|_| !cell.open) else { continue };
                let names: Vec<&str> = block.kids.iter().filter(|k| !drawn.contains(&Part::of(k.item))).map(|k| k.name.as_str()).filter(|n| telling(n)).collect();
                blurbs.insert(cell.part, Blurb { lines: listed(pen, &names, cell, left, window), ..Blurb::default() });
                continue;
            }
            let known = abouts.known.get(&scene.items[cell.part.item].key);
            let (about, names) = known.map(|(said, _)| (said.about.clone(), said.names.as_slice())).unwrap_or_default();
            let since = known.map(|k| k.1);
            if cell.block.is_none() && cell.open {
                let uses = abouts.uses.get(&cell.part).map(|names| {
                    let few = names.len().min(3);
                    let more = if names.len() > few { format!(" and {} more", names.len() - few) } else { String::new() };
                    format!("Uses {}{more}", names[..few].join(", ")).into()
                });
                // Not both at once: until it has been read, neither is said.
                let headline = about.or(uses).filter(|_| known.is_some());
                blurbs.insert(cell.part, Blurb { headline, since, ..Blurb::default() });
                continue;
            }
            let (w, h) = (cell.rect.w, cell.rect.h);
            if w < ROOM.0 || h < ROOM.1 {
                continue;
            }
            let top = if cell.block.is_some() { TOP } else { 30.0 };
            let most = ((h - top - 4.0) / SMALL.line).floor().max(0.0) as usize;
            let room = (w - left * 2.0).min(MEASURE);
            let lines = match about {
                // A narrow cell needs more lines to say the same.
                Some(about) => cut(pen, &about, room, most.min(if w < 130.0 { 7 } else { 4 }), window),
                None => cut(pen, &names.iter().filter(|n| telling(n)).map(|n| n.as_str()).collect::<Vec<_>>().join(", "), room, most.min(if w < 130.0 { 4 } else { 3 }), window),
            };
            let lines = lines.into_iter().enumerate().map(|(n, line)| (left, top + n as f32 * SMALL.line, line)).collect();
            blurbs.insert(cell.part, Blurb { lines, since, headline: None });
        }
        self.abouts.blurbs = blurbs;
    }
}

/// Whether a name says anything: every Python package has one of these.
fn telling(name: &str) -> bool {
    name != "__init__.py" && !name.ends_with("/__init__.py")
}

/// Text on so many lines at most, with an ellipsis where it goes on.
fn cut(pen: &Pen, text: &str, room: f32, most: usize, window: &mut Window) -> Vec<SharedString> {
    let mut lines = pen.wrap(text, Face::Plain, SMALL, room, window);
    if lines.len() > most {
        let rest = lines[most.saturating_sub(1)..].join(" ");
        lines.truncate(most);
        if let Some(last) = lines.last_mut() {
            *last = pen.fit(&rest, Face::Plain, SMALL, room, window);
        }
    }
    // One word can be wider than the cell.
    lines.iter().map(|l| pen.fit(l, Face::Plain, SMALL, room, window)).collect()
}

/// Names in as many columns as there is room for, or after the cell's own
/// name where it is only a strip.
fn listed(pen: &Pen, names: &[&str], cell: &Cell, left: f32, window: &mut Window) -> Vec<(f32, f32, SharedString)> {
    let (w, h) = (cell.rect.w, cell.rect.h);
    if names.is_empty() || w < 80.0 {
        return Vec::new();
    }
    const ROW: f32 = 17.0;
    let rows = ((h - TOP - 4.0) / ROW).floor().max(0.0) as usize;
    if rows == 0 {
        let from = left + pen.width(&format!("{} more", cell.count).into(), Face::Plain, if h > TOP { BODY } else { SMALL }, window) + 14.0;
        let room = w - from - left;
        if h > TOP || h < 20.0 || room < 90.0 || cell.block.is_none() {
            return Vec::new();
        }
        return vec![(from, 1.0, pen.fit(&names.join(", "), Face::Plain, SMALL, room, window))];
    }
    let widest = names.iter().take(40).map(|n| pen.width(&n.to_string().into(), Face::Plain, SMALL, window)).fold(60.0, f32::max);
    let room = w - left * 2.0;
    // Columns of one or two names waste a shallow box: they run on instead.
    if rows <= 2 {
        let some = names.iter().take(40).copied().collect::<Vec<_>>().join(", ");
        return cut(pen, &some, room, rows, window).into_iter().enumerate().map(|(n, line)| (left, TOP + n as f32 * SMALL.line, line)).collect();
    }
    // Two columns with a long name cut are better than one column.
    let across = ((room + 14.0) / (widest.min(100.0) + 14.0)).floor().max(1.0);
    let each = ((room + 14.0) / across - 14.0).min(widest);
    names
        .iter()
        .take(rows * across as usize)
        .enumerate()
        .map(|(n, name)| (left + (n / rows) as f32 * (each + 14.0), TOP + (n % rows) as f32 * ROW, pen.fit(name, Face::Plain, SMALL, each, window)))
        .collect()
}
