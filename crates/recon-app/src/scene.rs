//! What is on the map: every package, directory, file and symbol as an item
//! that is either a card or an open box showing its children, and where each
//! one sits right now. No GPUI types: the canvas draws what `place` returns.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use recon_core::atlas::{Atlas, FileView, NodeKind};
use recon_core::model::{F_EXPORTED, Family, Prov, SymKind};
use recon_core::project::PackageKind;

use crate::geom::{Rect, Tween, lerp};
use crate::layout;
use crate::saved::Saved;

/// A box shows at most this many children; the rest wait behind one card.
pub const LIMIT: usize = 60;

pub const PAD: f32 = 12.0;
/// Space between cards in a box, across and down. More down than across:
/// the lines between rows need room to be read.
const GAP: (f32, f32) = (12.0, 22.0);
const ROOT_GAP: (f32, f32) = (26.0, 34.0);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Root,
    Package(PackageKind),
    Dir,
    File,
    Sym(SymKind),
    /// Stands for the children a box is not showing.
    More,
}

/// The size of an item as a closed card, and where its text goes.
#[derive(Clone, Copy)]
pub struct Card {
    pub w: f32,
    pub h: f32,
    pub title_size: f32,
    pub title_y: f32,
    /// None for a one-line card.
    pub sub_y: Option<f32>,
}

pub const SUB_SIZE: f32 = 10.5;

pub fn card(kind: Kind) -> Card {
    match kind {
        Kind::Root => Card { w: 0.0, h: 0.0, title_size: 0.0, title_y: 0.0, sub_y: None },
        Kind::Package(_) | Kind::Dir => Card { w: 232.0, h: 58.0, title_size: 13.5, title_y: 9.0, sub_y: Some(31.0) },
        Kind::File => Card { w: 232.0, h: 50.0, title_size: 12.5, title_y: 7.0, sub_y: Some(27.0) },
        Kind::Sym(_) | Kind::More => Card { w: 190.0, h: 32.0, title_size: 12.0, title_y: 7.5, sub_y: None },
    }
}

pub struct Item {
    /// Stable between runs: the path, or path#symbol for a symbol.
    pub key: String,
    pub kind: Kind,
    pub parent: Option<usize>,
    pub children: Vec<usize>,
    /// The children a box shows when open: all of them, or the first few and
    /// a card for the rest.
    pub shown: Vec<usize>,
    more: Option<usize>,
    /// Not among its parent's shown children.
    hidden: bool,
    pub title: String,
    pub subtitle: String,
    /// A symbol's kind, drawn before its name.
    pub tag: &'static str,
    pub loc: u64,
    pub lang: Family,
    pub tests: bool,
    pub file: Option<i64>,
    /// A symbol's first line.
    pub line: u32,
    /// A symbol's id in the index.
    pub sym: Option<i64>,
    /// A file whose symbols have been read.
    loaded: bool,
    has_symbols: bool,
    /// 0 = card, 1 = open box.
    expand: Tween,
    /// Shown children by row, once the box has been opened.
    rows: Vec<Vec<usize>>,
    arranged: bool,
}

/// A dependency between two items on screen.
#[derive(Clone, Copy, Debug)]
pub struct Link {
    pub from: usize,
    pub to: usize,
    /// Uses the index has established.
    pub weight: u64,
    /// Further uses matched by name alone. With no weight beside them the
    /// link may be a coincidence, and is shown as such.
    pub guess: u64,
    /// Drawn when nothing is hovered. The rest appear for the item they touch.
    pub strong: bool,
}

/// Where one item is at one moment.
#[derive(Clone, Copy, Debug)]
pub struct Placed {
    pub item: usize,
    pub rect: Rect,
    /// World units per unit of the item's own measurements. Under 1 while the
    /// box it sits in is opening.
    pub scale: f32,
    pub alpha: f32,
    /// 0 = card, 1 = fully open.
    pub open: f32,
    pub depth: u8,
}

#[derive(Clone, Copy)]
pub enum When {
    At(Instant),
    /// When every animation has finished.
    Settled,
}

#[derive(Clone, Copy, Default)]
struct Geo {
    size: (f32, f32),
    open_size: (f32, f32),
    /// Top-left inside the parent's fully open box.
    offset: (f32, f32),
    t: f32,
}

/// The symbols of a loaded file: which item stands for each, and the
/// references between them.
struct FileSyms {
    /// The id of the file's first symbol; the rest follow in order.
    base: i64,
    item_of: Vec<Option<usize>>,
    /// From, to, how many times, and whether matched by name alone.
    links: Vec<(usize, usize, u32, bool)>,
}

pub struct Scene {
    pub items: Vec<Item>,
    pub links: Vec<Link>,
    atlas: Arc<Atlas>,
    file_syms: HashMap<usize, FileSyms>,
    saved_rows: HashMap<String, Vec<Vec<String>>>,
    /// Items the saved state had open that are not loaded yet.
    want_open: HashSet<String>,
    geo: Vec<Geo>,
    /// Something worth saving changed.
    pub dirty: bool,
}

pub fn compact(n: u64) -> String {
    match n {
        0..=999 => n.to_string(),
        1_000..=9_999 => format!("{:.1}k", n as f64 / 1000.0),
        10_000..=999_999 => format!("{}k", n / 1000),
        _ => format!("{:.1}M", n as f64 / 1_000_000.0),
    }
}

fn plural(n: u64, one: &str, many: &str) -> String {
    format!("{} {}", compact(n), if n == 1 { one } else { many })
}

impl Scene {
    pub fn new(atlas: Arc<Atlas>, saved: &Saved) -> Scene {
        let mut items: Vec<Item> = atlas
            .nodes
            .iter()
            .map(|n| {
                let kind = match n.kind {
                    NodeKind::Root => Kind::Root,
                    NodeKind::Package(k) => Kind::Package(k),
                    NodeKind::Dir => Kind::Dir,
                    NodeKind::File => Kind::File,
                };
                let subtitle = match n.kind {
                    NodeKind::File => plural(n.loc, "line", "lines"),
                    NodeKind::Package(k) => {
                        format!("{} \u{b7} {} \u{b7} {}", k.label(), plural(n.files as u64, "file", "files"), plural(n.loc, "line", "lines"))
                    }
                    _ => format!("{} \u{b7} {}", plural(n.files as u64, "file", "files"), plural(n.loc, "line", "lines")),
                };
                Item {
                    key: n.path.clone(),
                    kind,
                    parent: n.parent.map(|p| p as usize),
                    children: n.children.iter().map(|c| *c as usize).collect(),
                    shown: Vec::new(),
                    more: None,
                    hidden: false,
                    title: n.name.clone(),
                    subtitle,
                    tag: "",
                    loc: n.loc,
                    lang: n.lang,
                    tests: n.tests,
                    file: n.file,
                    line: 0,
                    sym: None,
                    loaded: n.kind != NodeKind::File,
                    has_symbols: n.symbols > 0,
                    expand: Tween::fixed(if n.kind == NodeKind::Root { 1.0 } else { 0.0 }),
                    rows: Vec::new(),
                    arranged: false,
                }
            })
            .collect();
        for i in 0..items.len() {
            Self::limit_children(&mut items, i);
        }
        let mut scene = Scene {
            geo: Vec::new(),
            items,
            links: Vec::new(),
            atlas,
            file_syms: HashMap::new(),
            saved_rows: saved.rows.clone(),
            want_open: saved.open.iter().cloned().collect(),
            dirty: false,
        };
        scene.arrange(0);
        if saved.open.is_empty() && saved.rows.is_empty() {
            scene.open_the_obvious();
        }
        // Open what was open, outermost first so each box is arranged before
        // the boxes inside it.
        let mut open: Vec<usize> =
            (1..scene.items.len()).filter(|&i| scene.items[i].loaded && scene.want_open.contains(&scene.items[i].key)).collect();
        open.sort_by_key(|&i| scene.items[i].key.len());
        for i in open {
            if scene.openable(i) {
                scene.arrange(i);
                scene.items[i].expand = Tween::fixed(1.0);
            }
        }
        scene.refresh_links();
        scene.dirty = false;
        scene
    }

    /// The first time a repository is seen: when one directory holds most of
    /// the code, the map starts with it open, so the first screen shows the
    /// parts of the program and not one box that says `src`.
    fn open_the_obvious(&mut self) {
        let mut at = 0;
        for _ in 0..3 {
            let code = |i: &Item| if i.tests { 0 } else { i.loc };
            let total: u64 = self.items[at].children.iter().map(|&c| code(&self.items[c])).sum();
            let main = self.items[at].children.iter().copied().find(|&c| {
                let child = &self.items[c];
                matches!(child.kind, Kind::Dir | Kind::Package(_)) && child.children.len() > 1 && code(child) * 10 >= total * 6
            });
            let Some(main) = main else { break };
            self.want_open.insert(self.items[main].key.clone());
            at = main;
        }
    }

    /// Splits a long list of children into the ones shown and a card for the rest.
    fn limit_children(items: &mut Vec<Item>, i: usize) {
        let count = items[i].children.len();
        if count <= LIMIT {
            items[i].shown = items[i].children.clone();
            return;
        }
        let keep = LIMIT - 1;
        let more = items.len();
        let rest = count - keep;
        items.push(Item {
            key: format!("{}#more", items[i].key),
            kind: Kind::More,
            parent: Some(i),
            children: Vec::new(),
            shown: Vec::new(),
            more: None,
            hidden: false,
            title: format!("+ {} more", compact(rest as u64)),
            subtitle: String::new(),
            tag: "",
            loc: 0,
            lang: items[i].lang,
            tests: false,
            file: None,
            line: 0,
            sym: None,
            loaded: true,
            has_symbols: false,
            expand: Tween::fixed(0.0),
            rows: Vec::new(),
            arranged: false,
        });
        let mut shown: Vec<usize> = items[i].children[..keep].to_vec();
        for at in keep..count {
            let c = items[i].children[at];
            items[c].hidden = true;
        }
        shown.push(more);
        items[i].shown = shown;
        items[i].more = Some(more);
    }

    pub fn is_open(&self, i: usize) -> bool {
        self.items[i].expand.target() > 0.5
    }

    /// Whether clicking the item does something: it has children to show.
    pub fn openable(&self, i: usize) -> bool {
        let item = &self.items[i];
        match item.kind {
            Kind::Root => false,
            Kind::More => true,
            Kind::File if !item.loaded => item.has_symbols,
            _ => !item.children.is_empty(),
        }
    }

    /// The file to read before this item can open, if it has not been read.
    pub fn needs_file(&self, i: usize) -> Option<i64> {
        let item = &self.items[i];
        (item.kind == Kind::File && !item.loaded).then_some(item.file).flatten()
    }

    /// Open files the saved state had open, whose symbols are still to be read.
    pub fn wanted_files(&self) -> Vec<(usize, i64)> {
        (0..self.items.len())
            .filter(|&i| self.want_open.contains(&self.items[i].key))
            .filter_map(|i| Some((i, self.needs_file(i)?)))
            .filter(|&(i, _)| self.on_screen(i))
            .collect()
    }

    /// Every box above the item is open.
    fn on_screen(&self, i: usize) -> bool {
        let mut cur = self.items[i].parent;
        while let Some(p) = cur {
            if !self.is_open(p) {
                return false;
            }
            cur = self.items[p].parent;
        }
        true
    }

    pub fn find(&self, key: &str) -> Option<usize> {
        self.items.iter().position(|i| i.key == key)
    }

    /// The item for a file, by its path.
    pub fn file_item(&self, path: &str) -> Option<usize> {
        self.atlas.find(path).map(|n| n as usize)
    }

    /// The card that stands for a symbol, if its file's symbols have been read.
    pub fn sym_item(&self, file_item: usize, sym: i64) -> Option<usize> {
        let syms = self.file_syms.get(&file_item)?;
        *syms.item_of.get(usize::try_from(sym - syms.base).ok()?)?
    }

    /// What is on the map in an item's place: the item if every box above it
    /// is open, otherwise the outermost closed box that holds it. An item its
    /// box is not showing is stood for by the box's "more" card.
    pub fn on_map(&self, item: usize) -> usize {
        let mut chain = vec![item];
        while let Some(p) = self.items[*chain.last().expect("starts with one")].parent {
            chain.push(p);
        }
        // From just under the root, down while the boxes are open.
        let mut at = chain.len().saturating_sub(2);
        loop {
            let here = chain[at];
            if self.items[here].hidden {
                return self.items[here].parent.and_then(|p| self.items[p].more).unwrap_or(here);
            }
            if at == 0 || !self.is_open(here) {
                return here;
            }
            at -= 1;
        }
    }

    /// Brings an item out from behind its box's "more" card, and whatever
    /// boxes above it are hidden the same way. True if the map changed.
    pub fn bring_out(&mut self, item: usize) -> bool {
        let mut chain = vec![item];
        while let Some(p) = self.items[*chain.last().expect("starts with one")].parent {
            chain.push(p);
        }
        let mut changed = false;
        for &here in chain.iter().rev() {
            changed |= self.promote(here);
            if !self.is_open(here) {
                break;
            }
        }
        if changed {
            self.refresh_links();
            self.dirty = true;
        }
        changed
    }

    fn promote(&mut self, item: usize) -> bool {
        if !self.items[item].hidden {
            return false;
        }
        let Some(parent) = self.items[item].parent else { return false };
        let Some(more) = self.items[parent].more else { return false };
        self.items[item].hidden = false;
        let p = &mut self.items[parent];
        let at = p.shown.iter().position(|&c| c == more).unwrap_or(p.shown.len());
        p.shown.insert(at, item);
        if p.arranged {
            match p.rows.iter_mut().find(|row| row.contains(&more)) {
                Some(row) => {
                    let at = row.iter().position(|&c| c == more).unwrap_or(row.len());
                    row.insert(at, item);
                }
                None => p.rows.push(vec![item]),
            }
        }
        let rest = p.children.len() + 1 - p.shown.len();
        if rest == 0 {
            p.shown.retain(|&c| c != more);
            for row in &mut p.rows {
                row.retain(|&c| c != more);
            }
            p.rows.retain(|row| !row.is_empty());
            p.more = None;
        } else {
            self.items[more].title = format!("+ {} more", compact(rest as u64));
        }
        true
    }

    /// Adds a file's symbols as its children.
    pub fn set_file(&mut self, file_item: usize, view: &FileView) {
        if self.items[file_item].loaded {
            return;
        }
        let path = self.items[file_item].key.clone();
        let mut item_of: Vec<Option<usize>> = vec![None; view.syms.len()];
        // Whether a symbol got a card of its own, or is stood for by what encloses it.
        let mut own = vec![false; view.syms.len()];
        let mut names: HashMap<String, u32> = HashMap::new();
        let mut created: Vec<usize> = Vec::new();
        for (s, sym) in view.syms.iter().enumerate() {
            use SymKind::*;
            let holds_members = |k: SymKind| k.is_type() || matches!(k, Impl | Module);
            // Members of a type or module are shown; what a function declares inside itself is not.
            let parent_item = match sym.parent {
                None => Some(file_item),
                Some(p) => item_of[p].filter(|_| own[p] && holds_members(view.syms[p].kind)),
            };
            let worth = match sym.kind {
                Const | Variable => {
                    sym.flags & F_EXPORTED != 0 && sym.parent.is_none_or(|p| view.syms[p].kind == Module)
                }
                _ => true,
            };
            let Some(parent) = parent_item.filter(|_| worth) else {
                // Stands for whatever encloses it, so its references are not lost.
                item_of[s] = sym.parent.and_then(|p| item_of[p]);
                continue;
            };
            own[s] = true;
            let qualified = match self.items[parent].kind {
                Kind::Sym(_) => format!("{}::{}", self.items[parent].key, sym.name),
                _ => format!("{path}#{}", sym.name),
            };
            let seen = names.entry(qualified.clone()).or_default();
            *seen += 1;
            let key = if *seen == 1 { qualified } else { format!("{qualified}~{seen}") };
            let lines = (sym.end_line.saturating_sub(sym.line) + 1) as u64;
            let item = self.items.len();
            self.items.push(Item {
                key,
                kind: Kind::Sym(sym.kind),
                parent: Some(parent),
                children: Vec::new(),
                shown: Vec::new(),
                more: None,
                hidden: false,
                title: sym.name.clone(),
                subtitle: String::new(),
                tag: sym.kind.label(),
                loc: lines,
                lang: self.items[file_item].lang,
                tests: self.items[file_item].tests,
                file: self.items[file_item].file,
                line: sym.line,
                sym: Some(sym.id),
                loaded: true,
                has_symbols: false,
                expand: Tween::fixed(0.0),
                rows: Vec::new(),
                arranged: false,
            });
            self.items[parent].children.push(item);
            item_of[s] = Some(item);
            created.push(item);
        }
        self.items[file_item].loaded = true;
        let mut owners: Vec<usize> = created.iter().filter_map(|&c| self.items[c].parent).collect();
        owners.sort_unstable();
        owners.dedup();
        for owner in owners {
            Self::limit_children(&mut self.items, owner);
        }
        let links = view.links.iter().map(|l| (l.from, l.to, l.count, l.prov >= Prov::Heuristic as u8)).collect();
        let base = view.syms.first().map(|s| s.id).unwrap_or(0);
        self.file_syms.insert(file_item, FileSyms { base, item_of, links });
        // Types the saved state had open.
        for &c in &created {
            if self.want_open.contains(&self.items[c].key) && self.openable(c) {
                self.arrange(c);
                self.items[c].expand = Tween::fixed(1.0);
            }
        }
    }

    /// Dependencies between the shown children of one box, as positions in `shown`.
    fn links_among(&self, i: usize) -> Vec<(usize, usize, u64)> {
        let shown = &self.items[i].shown;
        let place: HashMap<usize, usize> = shown.iter().enumerate().map(|(p, &c)| (c, p)).collect();
        let more = self.items[i].more.and_then(|m| place.get(&m).copied());
        let mut out = Vec::new();
        if i < self.atlas.nodes.len() && self.items[i].kind != Kind::File {
            for l in self.atlas.links_inside(i as u32) {
                let at = |n: u32| place.get(&(n as usize)).copied().or(more);
                if let (Some(a), Some(b)) = (at(l.from), at(l.to))
                    && l.weight > 0
                {
                    out.push((a, b, l.weight));
                }
            }
            return out;
        }
        // A file or a type: references between the symbols inside it.
        let mut file = i;
        while self.items[file].kind != Kind::File {
            let Some(p) = self.items[file].parent else { return out };
            file = p;
        }
        let Some(syms) = self.file_syms.get(&file) else { return out };
        let child_of = |mut item: usize| -> Option<usize> {
            loop {
                let parent = self.items[item].parent?;
                if parent == i {
                    return place.get(&item).copied().or(more);
                }
                item = parent;
            }
        };
        for &(from, to, count, guess) in &syms.links {
            let (Some(a), Some(b)) = (syms.item_of[from].and_then(child_of), syms.item_of[to].and_then(child_of)) else { continue };
            if a != b && !guess {
                out.push((a, b, count as u64));
            }
        }
        out
    }

    /// Decides where a box's shown children go: where they were last time if
    /// that is known, otherwise by what depends on what.
    fn arrange(&mut self, i: usize) {
        if self.items[i].arranged {
            return;
        }
        let shown = self.items[i].shown.clone();
        let positions = match self.saved_rows.get(&self.items[i].key) {
            Some(saved) => {
                let place: HashMap<&str, usize> = shown.iter().enumerate().map(|(p, &c)| (self.items[c].key.as_str(), p)).collect();
                let rows: Vec<Vec<usize>> =
                    saved.iter().map(|row| row.iter().filter_map(|key| place.get(key.as_str()).copied()).collect()).collect();
                layout::restore(&rows, shown.len())
            }
            None => {
                let last: Vec<bool> = shown.iter().map(|&c| self.items[c].tests || self.items[c].kind == Kind::More).collect();
                layout::arrange(shown.len(), &self.links_among(i), &last)
            }
        };
        self.items[i].rows = positions.iter().map(|row| row.iter().map(|&p| shown[p]).collect()).collect();
        self.items[i].arranged = true;
        self.dirty = true;
    }

    /// Opens or closes an item. A file must have been given its symbols first.
    pub fn set_open(&mut self, i: usize, open: bool, now: Instant, dur: Duration) {
        if !self.openable(i) || self.is_open(i) == open || self.items[i].kind == Kind::More {
            return;
        }
        if open {
            self.arrange(i);
            self.want_open.insert(self.items[i].key.clone());
        } else {
            self.want_open.remove(&self.items[i].key);
        }
        self.items[i].expand.retarget(if open { 1.0 } else { 0.0 }, dur, now);
        self.refresh_links();
        self.dirty = true;
    }

    /// Opens an item with no animation: for putting back what was open.
    pub fn open_now(&mut self, i: usize) {
        if self.openable(i) && self.items[i].loaded && self.items[i].kind != Kind::More {
            self.arrange(i);
            self.items[i].expand = Tween::fixed(1.0);
        }
    }

    /// The largest line count among each box's children, for drawing how big
    /// a child is beside its siblings.
    pub fn sibling_max(&self, i: usize) -> u64 {
        let Some(parent) = self.items[i].parent else { return 1 };
        self.items[parent].children.iter().map(|&c| self.items[c].loc).max().unwrap_or(1).max(1)
    }

    /// Shows every child of the box a "more" card belongs to.
    pub fn reveal(&mut self, more: usize) {
        let Some(parent) = self.items[more].parent else { return };
        if self.items[parent].more != Some(more) {
            return;
        }
        let children = self.items[parent].children.clone();
        for &c in &children {
            self.items[c].hidden = false;
        }
        let place: HashMap<usize, usize> = children.iter().enumerate().map(|(p, &c)| (c, p)).collect();
        let rows: Vec<Vec<usize>> =
            self.items[parent].rows.iter().map(|row| row.iter().filter_map(|c| place.get(c).copied()).collect()).collect();
        let positions = layout::restore(&rows, children.len());
        let item = &mut self.items[parent];
        item.rows = positions.iter().map(|row| row.iter().map(|&p| children[p]).collect()).collect();
        item.shown = children;
        item.more = None;
        self.refresh_links();
        self.dirty = true;
    }

    /// Works out the dependencies between the items now on screen.
    pub fn refresh_links(&mut self) {
        let tree = self.atlas.nodes.len();
        let shown = self.atlas.shown(|n| self.is_open(n as usize));
        // A child its box is not showing is stood for by the box's "more" card.
        let stand_in = |i: usize| -> usize {
            match (self.items[i].hidden, self.items[i].parent.and_then(|p| self.items[p].more)) {
                (true, Some(more)) => more,
                _ => i,
            }
        };
        let mut sums: HashMap<(usize, usize), (u64, u64)> = HashMap::new();
        for l in self.atlas.lift(&shown) {
            let (from, to) = (stand_in(l.from as usize), stand_in(l.to as usize));
            if from != to {
                let sum = sums.entry((from, to)).or_default();
                sum.0 += l.weight;
                sum.1 += l.guess;
            }
        }
        // Inside open files: references between the symbols on screen.
        for (&file, syms) in &self.file_syms {
            if file >= tree || !self.is_open(file) || shown[file] != file as u32 {
                continue;
            }
            let rep = |item: usize| -> usize {
                // The outermost closed symbol above it, or itself.
                let mut chain = vec![item];
                let mut cur = item;
                while let Some(p) = self.items[cur].parent.filter(|&p| p != file) {
                    chain.push(p);
                    cur = p;
                }
                let mut rep = *chain.last().expect("the item itself");
                for &c in chain.iter().rev().skip(1) {
                    if !self.is_open(rep) {
                        break;
                    }
                    rep = c;
                }
                stand_in(rep)
            };
            for &(from, to, count, guess) in &syms.links {
                let (Some(a), Some(b)) = (syms.item_of[from], syms.item_of[to]) else { continue };
                let (a, b) = (rep(a), rep(b));
                if a != b {
                    let sum = sums.entry((a, b)).or_default();
                    if guess { sum.1 += count as u64 } else { sum.0 += count as u64 }
                }
            }
        }
        let mut links: Vec<Link> =
            sums.into_iter().map(|((from, to), (weight, guess))| Link { from, to, weight, guess, strong: false }).collect();
        links.sort_unstable_by_key(|l| (std::cmp::Reverse(l.weight), std::cmp::Reverse(l.guess), l.from, l.to));
        // At rest: each item's two strongest uses, and no more than a screen can hold calmly.
        let mut per_source: HashMap<usize, u8> = HashMap::new();
        let mut strong = 0;
        for l in &mut links {
            let n = per_source.entry(l.from).or_default();
            if l.weight > 0 && *n < 2 && strong < 140 {
                *n += 1;
                strong += 1;
                l.strong = true;
            }
        }
        self.links = links;
    }

    fn open_amount(&self, i: usize, when: When) -> f32 {
        match when {
            When::At(now) => self.items[i].expand.value(now),
            When::Settled => self.items[i].expand.target(),
        }
    }

    pub fn animating(&self, now: Instant) -> bool {
        self.items.iter().any(|i| i.expand.active(now))
    }

    fn measure(&mut self, i: usize, when: When) -> (f32, f32) {
        let kind = self.items[i].kind;
        let c = card(kind);
        let t = self.open_amount(i, when);
        if t <= 0.0 || self.items[i].rows.is_empty() {
            self.geo[i] = Geo { size: (c.w, c.h), open_size: (c.w, c.h), offset: self.geo[i].offset, t: 0.0 };
            return (c.w, c.h);
        }
        let (pad, (gap, gap_y), header) = if kind == Kind::Root { (0.0, ROOT_GAP, 0.0) } else { (PAD, GAP, c.h) };
        let rows = std::mem::take(&mut self.items[i].rows);
        let (mut y, mut widest) = (header, 0.0f32);
        for row in &rows {
            let (mut x, mut tallest) = (pad, 0.0f32);
            for &child in row {
                let (w, h) = self.measure(child, when);
                self.geo[child].offset = (x, y);
                x += w + gap;
                tallest = tallest.max(h);
            }
            widest = widest.max(x - gap + pad);
            y += tallest + gap_y;
        }
        self.items[i].rows = rows;
        let open_size = (widest.max(c.w), y - gap_y + pad);
        let size = (lerp(c.w, open_size.0, t), lerp(c.h, open_size.1, t));
        self.geo[i] = Geo { size, open_size, offset: self.geo[i].offset, t };
        size
    }

    #[allow(clippy::too_many_arguments)]
    fn position(&self, i: usize, x: f32, y: f32, scale: f32, alpha: f32, depth: u8, out: &mut Vec<Placed>) {
        let g = self.geo[i];
        out.push(Placed { item: i, rect: Rect { x, y, w: g.size.0 * scale, h: g.size.1 * scale }, scale, alpha, open: g.t, depth });
        if g.t <= 0.0 {
            return;
        }
        // While the box opens, its children grow out of where they will end
        // up, scaled to the box as it is now.
        let (sx, sy) = (g.size.0 / g.open_size.0, g.size.1 / g.open_size.1);
        let k = lerp(0.4, 1.0, g.t);
        let child_alpha = alpha * ((g.t - 0.25) / 0.75).clamp(0.0, 1.0);
        for row in &self.items[i].rows {
            for &child in row {
                let cg = self.geo[child];
                let (cx, cy) = ((cg.offset.0 + cg.size.0 / 2.0) * sx, (cg.offset.1 + cg.size.1 / 2.0) * sy);
                let (w, h) = (cg.size.0 * k, cg.size.1 * k);
                self.position(child, x + (cx - w / 2.0) * scale, y + (cy - h / 2.0) * scale, scale * k, child_alpha, depth + 1, out);
            }
        }
    }

    /// Where everything on the map is, parents before their children. The
    /// root comes first and is not itself drawn.
    pub fn place(&mut self, when: When) -> Vec<Placed> {
        self.geo.resize(self.items.len(), Geo::default());
        self.measure(0, when);
        let mut out = Vec::new();
        self.position(0, 0.0, 0.0, 1.0, 1.0, 0, &mut out);
        out
    }

    /// What to write down so the map opens next time as it is now.
    pub fn export(&self) -> (Vec<String>, HashMap<String, Vec<Vec<String>>>) {
        // Forget what was open in files and directories that are gone.
        let known: HashSet<&str> = self.items.iter().map(|i| i.key.as_str()).collect();
        let mut open: Vec<String> = self
            .want_open
            .iter()
            .filter(|key| known.contains(key.split('#').next().unwrap_or(key)))
            .cloned()
            .collect();
        open.sort();
        let mut rows = self.saved_rows.clone();
        for item in self.items.iter().filter(|i| i.arranged) {
            let named = item.rows.iter().map(|row| row.iter().map(|&c| self.items[c].key.clone()).collect()).collect();
            rows.insert(item.key.clone(), named);
        }
        (open, rows)
    }
}

#[cfg(test)]
mod tests {
    use recon_core::index::{self, IndexOptions};
    use recon_core::store::Store;

    use super::*;

    /// A scene of one folder of seventy files, which is more than a box shows
    /// at once, and the index it was read from.
    fn crowded(name: &str) -> (Scene, Store, std::path::PathBuf) {
        let root = std::env::temp_dir().join(format!("recon-app-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("lib")).unwrap();
        for n in 0..70 {
            // Bigger files are listed first, so `f00.py` is the last of them.
            let body = format!("def work_{n}():\n    pass\n{}", "# more\n".repeat(n));
            std::fs::write(root.join(format!("lib/f{n:02}.py")), body).unwrap();
        }
        std::fs::write(root.join("main.py"), "from lib.f00 import work_0\n\nwork_0()\n").unwrap();
        let db = root.join("index.db");
        index::index(&root, &db, &IndexOptions { threads: 1, ..Default::default() }).unwrap();
        let store = Store::open(&db).unwrap();
        let atlas = Arc::new(Atlas::load(&store).unwrap());
        (Scene::new(atlas, &Saved::default()), store, root)
    }

    #[test]
    fn what_a_box_hides_is_stood_for_and_can_be_brought_out() {
        let (mut scene, store, root) = crowded("hidden");
        let file = scene.file_item("lib/f00.py").expect("the file is on the map");
        let dir = scene.items[file].parent.unwrap();
        assert!(scene.items[file].hidden, "seventy files do not fit in one box");
        let now = Instant::now();
        if dir != 0 {
            scene.set_open(dir, false, now, Duration::ZERO);
            assert_eq!(scene.on_map(file), dir, "inside a closed box, the box stands for it");
            scene.set_open(dir, true, now, Duration::ZERO);
        }
        let more = scene.items[dir].more.expect("a card for the rest");
        assert_eq!(scene.on_map(file), more);
        assert_eq!(scene.items[more].title, "+ 11 more");

        assert!(scene.bring_out(file));
        assert!(!scene.bring_out(file), "nothing to do the second time");
        assert_eq!(scene.on_map(file), file);
        assert_eq!(scene.items[more].title, "+ 10 more");
        assert_eq!(scene.items[dir].shown.iter().filter(|&&c| c == file).count(), 1);
        // The card for the rest stays last.
        assert_eq!(scene.items[dir].shown.last(), Some(&more));

        // A function is stood for by its file until the file is open.
        let id = scene.items[file].file.unwrap();
        let view = recon_core::atlas::file_view(&store, id).unwrap();
        let work = view.syms.iter().find(|s| s.name == "work_0").unwrap().id;
        assert_eq!(scene.sym_item(file, work), None, "the file has not been read yet");
        scene.set_file(file, &view);
        let card = scene.sym_item(file, work).expect("a card for the function");
        assert_eq!(scene.items[card].title, "work_0");
        assert_eq!(scene.on_map(card), file);
        scene.set_open(file, true, now, Duration::ZERO);
        assert_eq!(scene.on_map(card), card);
        drop(store);
        let _ = std::fs::remove_dir_all(root);
    }
}
