//! What there is to put on the map: every package, directory, file and symbol
//! as an item, what the whole of it divides into, and what is listed on each
//! card on the way down to whatever is open. No GPUI types: `tree` lays out
//! what `columns` returns.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use recon_core::atlas::{Atlas, FileView, NodeKind};
use recon_core::model::{F_EXPORTED, F_TEST, Prov, SymKind};
use recon_core::project::PackageKind;

/// How many blocks the whole repository has at most, and how many parts one
/// is given. The layout draws fewer of the parts where there is no room.
const BLOCKS: usize = 26;
const PARTS: usize = 90;
/// What constants and the like are listed under, the last of a file.
pub const VALUES: &str = "Values";
/// How many things on one card are put in the order they use each other. The
/// smaller ones come after them, by size.
const ORDERED: usize = 60;
/// A child with this share of its parent's code is stepped through: a map
/// that is one box called `src` says nothing.
const MOST: f64 = 0.7;
/// A block with less than this share of the whole goes in with the other smaller ones.
const SMALL: f64 = 0.0045;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Root,
    Package(PackageKind),
    Dir,
    File,
    Sym(SymKind),
}

pub struct Item {
    /// Stable between runs: the path, or path#symbol for a symbol.
    pub key: String,
    pub kind: Kind,
    pub parent: Option<usize>,
    pub children: Vec<usize>,
    pub title: String,
    /// Every line in it, and the lines that are not test code.
    pub loc: u64,
    pub code: u64,
    /// The files in it, test files among them.
    pub files: u32,
    pub test_files: u32,
    pub file: Option<i64>,
    /// A symbol's first line.
    pub line: u32,
    /// A symbol's id in the index.
    pub sym: Option<i64>,
    /// A file whose symbols have been read.
    loaded: bool,
    has_symbols: bool,
}

/// Something drawn on the map: an item, or what is left of an item once the
/// parts of it there is room for have been drawn.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct Part {
    pub item: usize,
    pub rest: bool,
}

impl Part {
    pub fn of(item: usize) -> Part {
        Part { item, rest: false }
    }
    pub fn rest(item: usize) -> Part {
        Part { item, rest: true }
    }
}

/// A block inside a block.
#[derive(Clone, Debug, PartialEq)]
pub struct Kid {
    pub item: usize,
    pub name: String,
    pub size: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    pub part: Part,
    pub name: String,
    pub size: u64,
    /// Its own parts, largest first.
    pub kids: Vec<Kid>,
    /// For a block of small things, what they are.
    pub holds: Vec<usize>,
}

/// Blocks under one heading.
#[derive(Clone, Debug, PartialEq)]
pub struct Band {
    pub name: &'static str,
    pub blocks: Vec<Block>,
}

/// What the whole repository divides into.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct View {
    pub bands: Vec<Band>,
}

impl View {
    pub fn blocks(&self) -> impl Iterator<Item = &Block> {
        self.bands.iter().flat_map(|b| &b.blocks)
    }
    pub fn block(&self, part: Part) -> Option<&Block> {
        self.blocks().find(|b| b.part == part)
    }
}

/// One thing listed on a card.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub item: usize,
    pub name: String,
    pub size: u64,
    /// Test code: listed only because it has been gone to, and no part of
    /// what its card is drawn to the size of.
    pub test: bool,
    /// Too small beside the others to be listed until it is asked for.
    pub small: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Section {
    /// Empty where there is only one.
    pub name: &'static str,
    pub rows: Vec<Entry>,
}

/// What is listed of one thing on the way down to what is open: the whole
/// repository first, then what is open in it, and so on.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Column {
    pub of: usize,
    pub title: String,
    pub size: u64,
    /// What it is for is known, and is said under its name.
    pub said: bool,
    pub sections: Vec<Section>,
    /// Which of them is open, or picked.
    pub open: Option<usize>,
    /// The parts of each, for the whole repository while nothing in it is open.
    pub inside: HashMap<usize, Vec<Entry>>,
}

impl Column {
    pub fn rows(&self) -> impl Iterator<Item = &Entry> {
        self.sections.iter().flat_map(|s| &s.rows)
    }
}

/// What the picked thing uses and is used by, among all that is listed, with
/// how many times: established uses only.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Near {
    /// By item: how often it is used by the picked one, and how often it uses it.
    pub rows: HashMap<usize, (u64, u64)>,
    /// By name, strongest first.
    pub uses_named: Vec<String>,
    pub used_by_named: Vec<String>,
}

/// The symbols of a loaded file: which item stands for each, and the
/// references between them.
struct FileSyms {
    /// The id of the file's first symbol; the rest follow in order.
    base: i64,
    item_of: Vec<Option<usize>>,
    /// From, to and how many times, without those matched by name alone.
    links: Vec<(usize, usize, u32)>,
}

pub struct Scene {
    pub items: Vec<Item>,
    atlas: Arc<Atlas>,
    file_syms: HashMap<usize, FileSyms>,
    /// Files something is entered in: a program or a route.
    entered: HashSet<usize>,
}

/// Lines of code as they are written on the map.
pub fn compact(n: u64) -> String {
    match n {
        0..=999 => n.to_string(),
        1_000..=9_949 => format!("{:.1}k", n as f64 / 1000.0),
        9_950..=999_499 => format!("{}k", (n as f64 / 1000.0).round()),
        _ => format!("{:.1}M", n as f64 / 1_000_000.0),
    }
}

/// So many lines, the number already written out.
pub fn lines(n: String) -> String {
    if n == "1" { "1 line".into() } else { format!("{n} lines") }
}

/// A number in full, with commas.
pub fn commas(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Takes the scope off the names of packages, as in `@acme/web`, where the
/// rest of the name is no other package's.
fn shorten(items: &mut [Item]) {
    let bare = |title: &str| title.strip_prefix('@').and_then(|t| t.split_once('/')).map(|(_, name)| name.to_string());
    let mut scopes: HashMap<String, usize> = HashMap::new();
    for i in items.iter() {
        if let Some((scope, _)) = i.title.split_once('/').filter(|t| t.0.starts_with('@')) {
            *scopes.entry(scope.to_string()).or_default() += 1;
        }
    }
    // Only the one most of them have: the others are told apart by theirs.
    let Some(own) = scopes.into_iter().max_by(|a, b| (a.1, &b.0).cmp(&(b.1, &a.0))).map(|s| s.0) else { return };
    let taken: HashSet<String> = items.iter().filter(|i| matches!(i.kind, Kind::Package(_)) && !i.title.starts_with('@')).map(|i| i.title.clone()).collect();
    for i in items.iter_mut().filter(|i| i.title.starts_with(&format!("{own}/"))) {
        if let Some(name) = bare(&i.title).filter(|n| !taken.contains(n)) {
            i.title = name;
        }
    }
}

impl Scene {
    pub fn new(atlas: Arc<Atlas>) -> Scene {
        let mut items: Vec<Item> = atlas
            .nodes
            .iter()
            .map(|n| {
                let leaf = n.kind == NodeKind::File;
                Item {
                    key: n.path.clone(),
                    kind: match n.kind {
                        NodeKind::Root => Kind::Root,
                        NodeKind::Package(k) => Kind::Package(k),
                        NodeKind::Dir => Kind::Dir,
                        NodeKind::File => Kind::File,
                    },
                    parent: n.parent.map(|p| p as usize),
                    children: n.children.iter().map(|c| *c as usize).collect(),
                    title: n.name.clone(),
                    loc: n.loc,
                    code: if leaf && !n.tests { n.loc } else { 0 },
                    files: n.files,
                    test_files: (leaf && n.tests) as u32,
                    file: n.file,
                    line: 0,
                    sym: None,
                    loaded: !leaf,
                    has_symbols: n.symbols > 0,
                }
            })
            .collect();
        // Parents come before their children, so summed from the end each is
        // complete by the time it is added to its own parent.
        for i in (1..items.len()).rev() {
            let Some(p) = items[i].parent else { continue };
            let (code, tests) = (items[i].code, items[i].test_files);
            items[p].code += code;
            items[p].test_files += tests;
        }
        shorten(&mut items);
        Scene { items, atlas, file_syms: HashMap::new(), entered: HashSet::new() }
    }

    /// Takes the files in which a program starts or a route is answered.
    pub fn set_entered<'a>(&mut self, paths: impl Iterator<Item = &'a str>) {
        self.entered = paths.filter_map(|p| self.atlas.find(p)).map(|n| n as usize).collect();
    }

    /// Whether there is anything to see inside it.
    pub fn openable(&self, i: usize) -> bool {
        let item = &self.items[i];
        if item.kind == Kind::File && !item.loaded { item.has_symbols } else { !item.children.is_empty() }
    }

    /// The file to read before this item can be looked into, if it has not been read.
    pub fn needs_file(&self, i: usize) -> Option<i64> {
        let item = &self.items[i];
        (item.kind == Kind::File && !item.loaded).then_some(item.file).flatten()
    }

    pub fn find(&self, key: &str) -> Option<usize> {
        self.items.iter().position(|i| i.key == key)
    }

    /// The item for a file, by its path.
    pub fn file_item(&self, path: &str) -> Option<usize> {
        self.atlas.find(path).map(|n| n as usize)
    }

    /// The item for a symbol, if its file's symbols have been read.
    pub fn sym_item(&self, file_item: usize, sym: i64) -> Option<usize> {
        let syms = self.file_syms.get(&file_item)?;
        *syms.item_of.get(usize::try_from(sym - syms.base).ok()?)?
    }

    /// Whether `item` is `above` or inside it.
    pub fn within(&self, item: usize, above: usize) -> bool {
        let mut at = Some(item);
        while let Some(i) = at {
            if i == above {
                return true;
            }
            at = self.items[i].parent;
        }
        false
    }

    /// The file an item is, or is in.
    pub fn file_of(&self, item: usize) -> Option<usize> {
        let mut at = item;
        while self.items[at].kind != Kind::File {
            at = self.items[at].parent?;
        }
        Some(at)
    }

    /// Adds a file's symbols as its children.
    pub fn set_file(&mut self, file_item: usize, view: &FileView) {
        if self.items[file_item].loaded {
            return;
        }
        let path = self.items[file_item].key.clone();
        let mut item_of: Vec<Option<usize>> = vec![None; view.syms.len()];
        // Whether a symbol got an item of its own, or is stood for by what encloses it.
        let mut own = vec![false; view.syms.len()];
        let mut names: HashMap<String, u32> = HashMap::new();
        for (s, sym) in view.syms.iter().enumerate() {
            use SymKind::*;
            let holds_members = |k: SymKind| k.is_type() || matches!(k, Impl | Module);
            // Members of a type or module are shown; what a function declares inside itself is not.
            let parent_item = match sym.parent {
                None => Some(file_item),
                Some(p) => item_of[p].filter(|_| own[p] && holds_members(view.syms[p].kind)),
            };
            // What a type can do is listed with the type, where the file has it.
            if sym.kind == Impl
                && let Some(of) = parent_item
                && let Some(ty) = (0..s).find(|&t| own[t] && view.syms[t].kind.is_type() && view.syms[t].name == sym.name && view.syms[t].parent == sym.parent).and_then(|t| item_of[t])
            {
                let lines = (sym.end_line.saturating_sub(sym.line) + 1) as u64;
                let test = sym.flags & F_TEST != 0 || self.items[of].code == 0;
                self.items[ty].loc += lines;
                self.items[ty].code += if test { 0 } else { lines };
                (own[s], item_of[s]) = (true, Some(ty));
                continue;
            }
            let worth = match sym.kind {
                Const | Variable => sym.flags & F_EXPORTED != 0 && sym.parent.is_none_or(|p| view.syms[p].kind == Module),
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
            // Rust keeps the tests of a file in it, in a module of their own.
            let test = path.ends_with(".rs") && (sym.flags & F_TEST != 0 || self.items[parent].code == 0);
            let item = self.items.len();
            self.items.push(Item {
                key,
                kind: Kind::Sym(sym.kind),
                parent: Some(parent),
                children: Vec::new(),
                title: sym.name.clone(),
                loc: lines,
                code: if test { 0 } else { lines },
                files: 0,
                test_files: 0,
                file: self.items[file_item].file,
                line: sym.line,
                sym: Some(sym.id),
                loaded: true,
                has_symbols: false,
            });
            self.items[parent].children.push(item);
            item_of[s] = Some(item);
        }
        self.items[file_item].loaded = true;
        let links = view.links.iter().filter(|l| l.prov < Prov::Heuristic as u8).map(|l| (l.from, l.to, l.count)).collect();
        let base = view.syms.first().map(|s| s.id).unwrap_or(0);
        self.file_syms.insert(file_item, FileSyms { base, item_of, links });
    }

    // ---- what each part divides into ---------------------------------------------------

    /// How large an item is drawn as a part of `focus`: by its lines that are
    /// not test code, unless test code is what is looked into.
    fn size(&self, i: usize, focus: usize) -> u64 {
        let item = &self.items[i];
        if self.items[focus].code == 0 { item.loc } else { item.code }
    }

    /// The packages there are under an item, outermost only, with the
    /// directories that hold none; loose files stay as they are.
    fn packages(&self, i: usize, out: &mut Vec<usize>) {
        for &c in &self.items[i].children {
            if self.items[c].kind == Kind::Dir && self.holds_package(c) { self.packages(c, out) } else { out.push(c) }
        }
    }

    fn holds_package(&self, i: usize) -> bool {
        self.items[i].children.iter().any(|&c| matches!(self.items[c].kind, Kind::Package(_)) || (self.items[c].kind == Kind::Dir && self.holds_package(c)))
    }

    /// What an item divides into, largest first, stepping through any one
    /// part that holds most of it.
    fn parts(&self, i: usize, focus: usize) -> Vec<usize> {
        let mut parts = Vec::new();
        if self.items[i].kind == Kind::Root { self.packages(i, &mut parts) } else { parts.clone_from(&self.items[i].children) }
        for _ in 0..4 {
            let total: u64 = parts.iter().map(|&p| self.size(p, focus)).sum();
            let main = parts.iter().position(|&p| {
                matches!(self.items[p].kind, Kind::Dir | Kind::Package(_)) && self.items[p].children.len() > 1 && self.size(p, focus) as f64 >= total as f64 * MOST
            });
            let Some(main) = main else { break };
            let main = parts.swap_remove(main);
            parts.extend(&self.items[main].children);
        }
        parts.retain(|&p| self.size(p, focus) > 0);
        parts.sort_by_key(|&p| (std::cmp::Reverse(self.size(p, focus)), self.items[p].key.clone()));
        parts
    }

    /// A name for each of these that tells it from the others: with the
    /// directory it is in where two are called the same.
    fn names(&self, of: &[usize]) -> Vec<String> {
        let mut times: HashMap<&str, usize> = HashMap::new();
        for &i in of {
            *times.entry(self.items[i].title.as_str()).or_default() += 1;
        }
        of.iter()
            .map(|&i| {
                let item = &self.items[i];
                // What a type can do is not the type.
                if item.kind == Kind::Sym(SymKind::Impl) {
                    return format!("impl {}", item.title);
                }
                if matches!(item.kind, Kind::Sym(_)) && item.parent.is_some_and(|p| self.items[p].kind == Kind::File) {
                    return item.title.clone();
                }
                match item.parent.filter(|&p| times[item.title.as_str()] > 1 && p != 0) {
                    Some(p) => format!("{}/{}", self.items[p].title, item.title),
                    None => item.title.clone(),
                }
            })
            .collect()
    }

    fn block(&self, i: usize, name: String, focus: usize) -> Block {
        let mut parts = self.parts(i, focus);
        parts.truncate(PARTS);
        let names = self.names(&parts);
        let kids = parts.iter().zip(names).map(|(&p, name)| Kid { item: p, name, size: self.size(p, focus) }).collect();
        Block { part: Part::of(i), name, size: self.size(i, focus), kids, holds: Vec::new() }
    }

    /// The names of the largest things in an item, as far as they are known.
    pub fn largest(&self, i: usize, most: usize) -> Vec<String> {
        let mut parts = self.parts(i, i);
        parts.truncate(most);
        self.names(&parts)
    }

    /// What the whole repository divides into.
    pub fn whole(&self) -> View {
        let mut parts = self.parts(0, 0);
        let total: u64 = parts.iter().map(|&p| self.size(p, 0)).sum();
        let mut keep = parts.iter().take_while(|&&p| self.size(p, 0) as f64 >= total as f64 * SMALL).count().min(BLOCKS);
        if parts.len() - keep < 3 {
            keep = parts.len();
        }
        let rest = parts.split_off(keep);
        let names = self.names(&parts);
        let blocks: Vec<Block> = parts.iter().zip(names).map(|(&p, name)| self.block(p, name, 0)).collect();
        let small = (!rest.is_empty()).then(|| {
            let what = if rest.iter().all(|&p| matches!(self.items[p].kind, Kind::Package(_))) { "smaller packages" } else { "smaller parts" };
            Block {
                part: Part::rest(0),
                name: format!("{} {what}", rest.len()),
                size: rest.iter().map(|&p| self.size(p, 0)).sum(),
                kids: rest.iter().zip(self.names(&rest)).map(|(&p, name)| Kid { item: p, name, size: self.size(p, 0) }).collect(),
                holds: rest,
            }
        });
        let packages = blocks.iter().filter(|b| matches!(self.items[b.part.item].kind, Kind::Package(_))).count();
        if packages < 3 {
            let blocks = blocks.into_iter().chain(small).collect();
            return View { bands: vec![Band { name: "", blocks }] };
        }
        View { bands: self.bands(blocks, small) }
    }

    /// Sorts packages into those nothing else uses, those more use than they
    /// use themselves, and the rest between.
    fn bands(&self, blocks: Vec<Block>, small: Option<Block>) -> Vec<Band> {
        let mut rep: Vec<u32> = (0..self.atlas.nodes.len() as u32).collect();
        for b in &blocks {
            self.stand_for(b.part.item, b.part.item, &mut rep);
        }
        let mut users: HashMap<usize, u64> = HashMap::new();
        let mut used: HashMap<usize, u64> = HashMap::new();
        for l in self.atlas.lift(&rep) {
            // Small things that nobody would call part of the design do not count.
            if blocks.iter().any(|b| b.part.item == l.from as usize) {
                *users.entry(l.to as usize).or_default() += l.weight;
                *used.entry(l.from as usize).or_default() += l.weight;
            }
        }
        let count = |of: &HashMap<usize, u64>, b: &Block| of.get(&b.part.item).copied().unwrap_or(0);
        let starts = |b: &Block| self.entered.iter().any(|&f| self.within(f, b.part.item));
        let (mut top, mut middle, mut bottom) = (Vec::new(), Vec::new(), Vec::new());
        for b in blocks {
            match (count(&users, &b), count(&used, &b)) {
                (0, _) => top.push(b),
                // A type or two borrowed from an app does not make it a library.
                (by, uses) if by * 8 < uses && starts(&b) => top.push(b),
                (by, uses) if by > uses * 2 => bottom.push(b),
                _ => middle.push(b),
            }
        }
        let entered = top.iter().any(starts);
        if bottom.is_empty() && !middle.is_empty() { middle.extend(small) } else { bottom.extend(small) }
        [
            // Short enough to be whole over the narrowest column.
            (if entered { "Entry points" } else { "Top level" }, top),
            ("Supporting code", middle),
            ("Used by everything", bottom),
        ]
        .into_iter()
        .filter(|b| !b.1.is_empty())
        .map(|(name, blocks)| Band { name, blocks })
        .collect()
    }

    /// Makes `by` stand for `i` and everything inside it.
    fn stand_for(&self, i: usize, by: usize, rep: &mut [u32]) {
        if let Some(r) = rep.get_mut(i) {
            *r = by as u32;
            for &c in &self.items[i].children {
                self.stand_for(c, by, rep);
            }
        }
    }

    /// The block of the whole repository an item is in.
    pub fn block_in<'a>(&self, item: usize, map: &'a View) -> Option<&'a Block> {
        map.blocks().find(|b| if b.part.rest { b.holds.iter().any(|&h| self.within(item, h)) } else { self.within(item, b.part.item) })
    }

    /// The outermost block of the whole repository an item is in, and its name.
    pub fn area_of(&self, item: usize, map: &View) -> Option<(Part, String)> {
        let block = self.block_in(item, map)?;
        if !block.part.rest {
            return Some((block.part, block.name.clone()));
        }
        // One of the smaller ones: named for itself.
        let held = block.holds.iter().copied().find(|&h| self.within(item, h))?;
        Some((Part::of(held), self.items[held].title.clone()))
    }

    // ---- the way down to one part ------------------------------------------------------

    /// What has to be opened, one after the other, to come to an item, which
    /// is the last of them. Nothing for one that is stepped through at the
    /// top: what it holds is listed there already.
    pub fn path_to(&self, item: usize, map: &View) -> Vec<usize> {
        let (mut path, mut at) = (Vec::new(), 0);
        while at != item {
            let Some(next) = self.row_with(item, at, map) else { break };
            path.push(next);
            at = next;
        }
        path
    }

    /// Which of the parts of `of` an item is in.
    fn row_with(&self, item: usize, of: usize, map: &View) -> Option<usize> {
        let listed = if of == 0 { map.blocks().flat_map(|b| if b.part.rest { b.holds.clone() } else { vec![b.part.item] }).collect() } else { self.parts(of, of) };
        if let Some(&row) = listed.iter().find(|&&r| self.within(item, r)) {
            return Some(row);
        }
        // Test code is not among them. What is stepped through is passed by.
        let mut at = of;
        loop {
            at = self.items[at].children.iter().copied().find(|&c| self.within(item, c))?;
            if !listed.iter().any(|&l| self.within(l, at)) {
                return Some(at);
            }
        }
    }

    /// Whether there is anything to list of an item, once its file has been read.
    pub fn holds_any(&self, i: usize) -> bool {
        !self.parts(i, i).is_empty()
    }

    /// What is listed on each card on the way down: the whole repository,
    /// then the parts of each thing on the path. The last on the path has a
    /// card of its own unless there is nothing in it.
    pub fn columns(&self, path: &[usize], map: &View) -> Vec<Column> {
        let mut out = vec![self.first_column(path.first().copied(), map)];
        for (n, &of) in path.iter().enumerate() {
            if self.holds_any(of) {
                out.push(self.column(of, path.get(n + 1).copied()));
            }
        }
        out
    }

    fn entry(&self, item: usize, name: String, focus: usize) -> Entry {
        Entry { item, name, size: self.size(item, focus), test: false, small: false }
    }

    fn first_column(&self, open: Option<usize>, map: &View) -> Column {
        let mut sections: Vec<Section> = map
            .bands
            .iter()
            .map(|band| Section {
                name: band.name,
                rows: band
                    .blocks
                    .iter()
                    .flat_map(|b| {
                        let of = |item, name: &str, size| Entry { item, name: name.to_string(), size, test: false, small: b.part.rest };
                        if b.part.rest { b.kids.iter().map(|k| of(k.item, &k.name, k.size)).collect() } else { vec![of(b.part.item, &b.name, b.size)] }
                    })
                    .collect(),
            })
            .collect();
        self.add_test(open, 0, &mut sections);
        let mut inside = HashMap::new();
        if open.is_none() {
            // Worked out for all of them at once, since each time goes
            // through every use there is.
            let blocks: Vec<&Block> = map.blocks().filter(|b| !b.part.rest && !b.kids.is_empty()).collect();
            let all: Vec<usize> = blocks.iter().flat_map(|b| b.kids.iter().map(|k| k.item)).collect();
            let links = self.links_between(&all);
            for b in blocks {
                let kids: Vec<usize> = b.kids.iter().map(|k| k.item).collect();
                let names: HashMap<usize, &str> = b.kids.iter().map(|k| (k.item, k.name.as_str())).collect();
                let kids = if self.items[b.part.item].kind == Kind::File { kids } else { self.arranged(kids, &links) };
                inside.insert(b.part.item, kids.into_iter().map(|k| self.entry(k, names[&k].to_string(), 0)).collect());
            }
        }
        Column { of: 0, title: String::new(), size: self.items[0].code, said: false, sections, open, inside }
    }

    fn column(&self, of: usize, open: Option<usize>) -> Column {
        let parts = self.parts(of, of);
        let item = &self.items[of];
        let order = match item.kind {
            Kind::File | Kind::Sym(_) => parts,
            _ => {
                let links = self.links_between(&parts[..parts.len().min(ORDERED)]);
                self.arranged(parts, &links)
            }
        };
        let names = self.names(&order);
        let rows = order.iter().zip(names).map(|(&p, name)| self.entry(p, name, of));
        let mut sections: Vec<Section> = Vec::new();
        if item.kind == Kind::File {
            let mut kinds = [("Types", Vec::new()), ("Functions", Vec::new()), (VALUES, Vec::new())];
            for row in rows {
                use SymKind::*;
                let n = match self.items[row.item].kind {
                    Kind::Sym(Function | Method | Macro) => 1,
                    Kind::Sym(Const | Variable) => 2,
                    _ => 0,
                };
                kinds[n].1.push(row);
            }
            sections.extend(kinds.into_iter().filter(|k| !k.1.is_empty()).map(|(name, rows)| Section { name, rows }));
            if let [only] = &mut sections[..] {
                only.name = "";
            }
        } else {
            sections.push(Section { name: "", rows: rows.collect() });
        }
        self.add_test(open, of, &mut sections);
        let title = self.names(&[of]).remove(0);
        let size = if item.code > 0 { item.code } else { item.loc };
        Column { of, title, size, said: false, sections, open, inside: HashMap::new() }
    }

    /// Lists test code that has been gone to, which is otherwise left out.
    fn add_test(&self, open: Option<usize>, of: usize, sections: &mut Vec<Section>) {
        let Some(open) = open.filter(|&o| !sections.iter().any(|s| s.rows.iter().any(|r| r.item == o))) else { return };
        let row = Entry { size: self.items[open].loc, test: true, ..self.entry(open, self.items[open].title.clone(), of) };
        match sections.last_mut() {
            Some(last) => last.rows.push(row),
            None => sections.push(Section { name: "", rows: vec![row] }),
        }
    }

    /// How often each of these uses each of the others, by its files.
    fn links_between(&self, of: &[usize]) -> Vec<(usize, usize, u64)> {
        // Everything else stands for nothing.
        let mut rep: Vec<u32> = vec![0; self.atlas.nodes.len()];
        for &i in of {
            self.stand_for(i, i, &mut rep);
        }
        self.atlas.lift(&rep).into_iter().filter(|l| l.from != 0 && l.to != 0).map(|l| (l.from as usize, l.to as usize, l.weight)).collect()
    }

    /// Puts parts in the order they use each other, those that use the most
    /// of the others first. They come largest first, and beyond the first
    /// [`ORDERED`] stay so.
    fn arranged(&self, mut parts: Vec<usize>, links: &[(usize, usize, u64)]) -> Vec<usize> {
        let after = parts.split_off(parts.len().min(ORDERED));
        // Where a program starts comes before all it holds, whatever is known
        // to use it: a crate's `lib.rs` is named by every file in it.
        let starts = |&i: &usize| matches!(self.items[i].title.as_str(), "main.rs" | "lib.rs" | "main.py" | "__main__.py" | "main.ts" | "main.js");
        let (mut out, parts): (Vec<usize>, Vec<usize>) = parts.into_iter().partition(starts);
        let at: HashMap<usize, usize> = parts.iter().enumerate().map(|(n, &p)| (p, n)).collect();
        let links: Vec<(usize, usize, u64)> = links.iter().filter_map(|l| Some((*at.get(&l.0)?, *at.get(&l.1)?, l.2))).collect();
        out.extend(crate::order::users_first(parts.len(), &links).into_iter().map(|n| parts[n]));
        out.extend(after);
        out
    }

    /// What a picked item uses and what uses it, among everything listed.
    /// Inside a file these are functions and types; on the cards before that,
    /// what has to do with the file.
    pub fn near(&self, picked: usize, columns: &[Column]) -> Near {
        let mut near = Near::default();
        let nodes = self.atlas.nodes.len();
        let outer = self.file_of(picked).unwrap_or(picked);
        // Two rows never hold each other, but for those the picked one is in.
        let apart = |row: usize, of: usize| !self.within(row, of) && !self.within(of, row);
        let mut rep: Vec<u32> = vec![0; nodes];
        for row in columns.iter().flat_map(Column::rows).filter(|r| r.item < nodes && apart(r.item, outer)) {
            self.stand_for(row.item, row.item, &mut rep);
        }
        self.stand_for(outer, outer, &mut rep);
        let mut sums: HashMap<usize, (u64, u64)> = HashMap::new();
        for l in self.atlas.lift(&rep) {
            match (l.from as usize, l.to as usize) {
                (0, _) | (_, 0) => {}
                (from, to) if from == outer => sums.entry(to).or_default().0 += l.weight,
                (from, to) if to == outer => sums.entry(from).or_default().1 += l.weight,
                _ => {}
            }
        }
        // Most of what one thing uses is a handful of others; what follows
        // from a use or two is not worth marking half of them for.
        let floor = |of: fn(&(u64, u64)) -> u64| sums.values().map(of).max().unwrap_or(0) / 200;
        let (out, back) = (floor(|s| s.0), floor(|s| s.1));
        for s in sums.values_mut() {
            *s = (if s.0 > out { s.0 } else { 0 }, if s.1 > back { s.1 } else { 0 });
        }
        sums.retain(|_, s| *s != (0, 0));
        if outer != picked {
            let mut own: HashMap<usize, (u64, u64)> = HashMap::new();
            let rows: HashSet<usize> = columns.iter().flat_map(Column::rows).map(|r| r.item).filter(|&r| r >= nodes && apart(r, picked)).collect();
            let row_of = |mut i: usize| loop {
                if rows.contains(&i) {
                    return Some(i);
                }
                i = self.items[i].parent?;
            };
            for &(from, to, count) in self.file_syms.get(&outer).map_or(&[][..], |s| &s.links) {
                let Some(syms) = self.file_syms.get(&outer) else { break };
                let (Some(from), Some(to)) = (syms.item_of[from], syms.item_of[to]) else { continue };
                match (self.within(from, picked), self.within(to, picked)) {
                    (true, false) => row_of(to).into_iter().for_each(|r| own.entry(r).or_default().0 += count as u64),
                    (false, true) => row_of(from).into_iter().for_each(|r| own.entry(r).or_default().1 += count as u64),
                    _ => {}
                }
            }
            (near.uses_named, near.used_by_named) = self.by_name(&own);
            near.rows = own;
        } else {
            (near.uses_named, near.used_by_named) = self.by_name(&sums);
        }
        near.rows.extend(sums);
        near
    }

    /// The names of what is used, and of what uses, strongest first.
    fn by_name(&self, sums: &HashMap<usize, (u64, u64)>) -> (Vec<String>, Vec<String>) {
        let list = |of: fn(&(u64, u64)) -> u64| {
            let mut rows: Vec<(u64, usize)> = sums.iter().map(|(&i, s)| (of(s), i)).filter(|r| r.0 > 0).collect();
            rows.sort_by_key(|r| (std::cmp::Reverse(r.0), r.1));
            rows.into_iter().map(|r| self.items[r.1].title.clone()).collect()
        };
        (list(|s| s.0), list(|s| s.1))
    }
}

#[cfg(test)]
mod tests {
    use recon_core::index::{self, IndexOptions};
    use recon_core::store::Store;

    use super::*;

    /// A repository written out for a test and read back as a map.
    fn made(name: &str, files: &[(&str, String)]) -> (Scene, Store, std::path::PathBuf) {
        let root = std::env::temp_dir().join(format!("recon-app-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for (path, text) in files {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let db = root.join("index.db");
        index::index(&root, &db, &IndexOptions { threads: 1, ..Default::default() }).unwrap();
        let store = Store::open(&db).unwrap();
        let atlas = Arc::new(Atlas::load(&store).unwrap());
        (Scene::new(atlas), store, root)
    }

    fn lines(n: usize) -> String {
        "x = 1\n".repeat(n)
    }

    fn named(view: &View) -> Vec<&str> {
        view.blocks().map(|b| b.name.as_str()).collect()
    }

    fn listed(column: &Column) -> Vec<&str> {
        column.rows().map(|r| r.name.as_str()).collect()
    }

    #[test]
    fn one_large_folder_is_stepped_through_and_tests_take_no_room() {
        let (scene, store, root) = made(
            "step",
            &[
                ("src/api/a.py", lines(300)),
                ("src/api/b.py", lines(100)),
                ("src/core/a.py", lines(200)),
                ("src/core/model/m.py", lines(90)),
                ("tools/run.py", lines(60)),
                ("tests/test_all.py", lines(5000)),
            ],
        );
        let map = scene.whole();
        assert_eq!(named(&map), ["api", "core", "tools"]);
        let api = map.blocks().next().unwrap();
        assert_eq!(api.kids.iter().map(|k| (k.name.as_str(), k.size)).collect::<Vec<_>>(), [("a.py", 301), ("b.py", 101)]);
        // The way down to a file, which starts below what is stepped through.
        let m = scene.file_item("src/core/model/m.py").unwrap();
        let path = scene.path_to(m, &map);
        assert_eq!(path.iter().map(|&i| scene.items[i].key.as_str()).collect::<Vec<_>>(), ["src/core", "src/core/model", "src/core/model/m.py"]);
        assert!(scene.path_to(scene.find("src").unwrap(), &map).is_empty());
        let columns = scene.columns(&path[..2], &map);
        assert_eq!(columns.iter().map(listed).collect::<Vec<_>>(), [vec!["api", "core", "tools"], vec!["a.py", "model"], vec!["m.py"]]);
        assert_eq!((columns[0].open, columns[1].open, columns[2].open), (Some(path[0]), Some(path[1]), None));
        // Tests are listed once they are gone to, and take up nothing.
        let tests = scene.path_to(scene.file_item("tests/test_all.py").unwrap(), &map);
        assert_eq!(tests.len(), 2);
        let columns = scene.columns(&tests[..1], &map);
        let last = columns[0].rows().last().unwrap();
        assert_eq!((last.name.as_str(), last.test, last.size), ("tests", true, 5001));
        assert_eq!(columns[1].rows().map(|r| (r.size, r.test)).collect::<Vec<_>>(), [(5001, false)]);
        drop(store);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn small_things_are_listed_last_and_said_to_be_small() {
        let mut files: Vec<(String, String)> = (0..30).map(|n| (format!("d{n:02}/a.py"), lines(2 + n))).collect();
        files.push(("big/a.py".into(), lines(9000)));
        files.push(("other/a.py".into(), lines(8000)));
        let files: Vec<(&str, String)> = files.iter().map(|(p, t)| (p.as_str(), t.clone())).collect();
        let (scene, store, root) = made("small", &files);
        let map = scene.whole();
        assert_eq!(named(&map), ["big", "other", "30 smaller parts"]);
        let columns = scene.columns(&[], &map);
        assert_eq!(columns.len(), 1);
        assert_eq!(columns[0].rows().map(|r| r.small).collect::<Vec<_>>(), [vec![false; 2], vec![true; 30]].concat());
        assert_eq!(columns[0].inside.len(), 2);
        let d03 = scene.file_item("d03/a.py").unwrap();
        assert_eq!(scene.path_to(d03, &map).len(), 2);
        assert_eq!(scene.block_in(d03, &map).map(|b| b.part), Some(Part::rest(0)));
        drop(store);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_picked_part_marks_what_it_uses_and_what_uses_it() {
        let call = |from: &str| format!("from {from} import thing\n\ndef thing():\n    pass\n\ndef go():\n    thing()\n{}", lines(80));
        let (mut scene, store, root) = made(
            "near",
            &[
                ("web/__init__.py", String::new()),
                ("lib/__init__.py", String::new()),
                ("db/__init__.py", String::new()),
                ("web/a.py", "from lib.a import thing\n\ndef page():\n    thing()\n".to_string() + &lines(100)),
                ("lib/a.py", "from db.a import run\nfrom lib.b import low\n\ndef thing():\n    run()\n    low()\n\ndef other():\n    thing()\n".to_string() + &lines(100)),
                ("lib/b.py", "def low():\n    pass\n".to_string() + &lines(300)),
                ("db/a.py", "def run():\n    pass\n".to_string() + &lines(100)),
                ("alone/a.py", call("nowhere")),
            ],
        );
        let map = scene.whole();
        let lib = scene.find("lib").unwrap();
        let near = scene.near(lib, &scene.columns(&[lib], &map));
        assert_eq!((near.uses_named, near.used_by_named), (vec!["db".to_string()], vec!["web".to_string()]));
        assert_eq!(scene.largest(lib, 5)[0], "b.py");
        // What uses the other comes first, though it is the smaller.
        let file = scene.file_item("lib/a.py").unwrap();
        let read = recon_core::atlas::file_view(&store, scene.items[file].file.unwrap()).unwrap();
        assert!(scene.needs_file(file).is_some());
        scene.set_file(file, &read);
        assert!(scene.needs_file(file).is_none());
        let columns = scene.columns(&[lib, file], &map);
        assert_eq!(listed(&columns[1])[..2], ["a.py", "b.py"]);
        // A file marks what it has to do with on every card, packages too.
        let near = scene.near(file, &columns);
        let mut said: Vec<(&str, bool, bool)> = near.rows.iter().map(|(&i, s)| (scene.items[i].key.as_str(), s.0 > 0, s.1 > 0)).collect();
        said.sort();
        assert_eq!(said, [("db", true, false), ("lib/b.py", true, false), ("web", false, true)]);
        // Inside a file, one function marks the others.
        let thing = read.syms.iter().find(|s| s.name == "thing").unwrap().id;
        let near = scene.near(scene.sym_item(file, thing).unwrap(), &columns);
        assert_eq!((near.uses_named.len(), near.used_by_named), (0, vec!["other".to_string()]));
        assert!(near.rows.contains_key(&scene.find("db").unwrap()));
        drop(store);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_type_is_listed_with_what_it_can_do_and_apart_from_functions() {
        let code = "pub struct Map {\n    a: u32,\n}\n\nimpl Map {\n    pub fn new() -> Map {\n        Map { a: 0 }\n    }\n}\n\npub fn go() -> Map {\n    Map::new()\n}\n";
        let (mut scene, store, root) = made("types", &[("src/lib.rs", code.to_string()), ("Cargo.toml", "[package]\nname = \"t\"\nversion = \"0.1.0\"\n".into())]);
        let file = scene.file_item("src/lib.rs").unwrap();
        let read = recon_core::atlas::file_view(&store, scene.items[file].file.unwrap()).unwrap();
        scene.set_file(file, &read);
        let map = scene.whole();
        let columns = scene.columns(&scene.path_to(file, &map), &map);
        let last = columns.last().unwrap();
        assert_eq!(last.sections.iter().map(|s| (s.name, s.rows.iter().map(|r| (r.name.as_str(), r.size)).collect())).collect::<Vec<(_, Vec<_>)>>(), [("Types", vec![("Map", 8)]), ("Functions", vec![("go", 3)])]);
        // Its functions are on its own card, and going to one goes through it.
        let new = scene.sym_item(file, read.syms.iter().find(|s| s.name == "new").unwrap().id).unwrap();
        let path = scene.path_to(new, &map);
        assert_eq!(scene.items[path[path.len() - 2]].title, "Map");
        assert_eq!(listed(scene.columns(&path, &map).last().unwrap()), ["new"]);
        drop(store);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn numbers_are_said_the_way_the_map_says_them() {
        assert_eq!([999, 1000, 9949, 9950, 77400, 554_000, 1_200_000].map(compact), ["999", "1.0k", "9.9k", "10k", "77k", "554k", "1.2M"]);
        assert_eq!([12, 1883, 1_234_567].map(commas), ["12", "1,883", "1,234,567"]);
    }
}
