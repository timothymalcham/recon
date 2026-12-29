//! What there is to put on the map: every package, directory, file and symbol
//! as an item, and which of them are drawn for whatever the map is looking
//! into. No GPUI types: `treemap` lays out what `view` returns.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use recon_core::atlas::{Atlas, FileView, NodeKind};
use recon_core::model::{F_EXPORTED, Prov, SymKind};
use recon_core::project::PackageKind;

/// How many blocks a view has at most, and how many parts one block is given.
/// The layout draws fewer of the parts where there is no room for them.
const BLOCKS: usize = 26;
const PARTS: usize = 90;
/// How many of the smaller parts are drawn when they are looked into.
const LISTED: usize = 72;
/// A child with this share of its parent's code is stepped through: a map
/// that is one box called `src` says nothing.
const MOST: f64 = 0.7;
/// A block with less than this share of the view goes in with the other smaller ones.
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

/// Something drawn on the map: an item, or what is left of an item once its
/// larger parts have been drawn.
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
    /// How many parts it has in all, of which only the largest are listed.
    pub count: usize,
    /// For a block of small things, what they are.
    pub holds: Vec<usize>,
}

/// Blocks under one heading.
#[derive(Clone, Debug, PartialEq)]
pub struct Band {
    pub name: &'static str,
    pub blocks: Vec<Block>,
}

/// What the map shows of one part of the code.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct View {
    pub bands: Vec<Band>,
    /// Test files under it that are left out of the sizes.
    pub tests: u32,
}

impl View {
    pub fn blocks(&self) -> impl Iterator<Item = &Block> {
        self.bands.iter().flat_map(|b| &b.blocks)
    }
    pub fn block(&self, part: Part) -> Option<&Block> {
        self.blocks().find(|b| b.part == part)
    }
    /// The block a part of the map is in, itself if it is one.
    pub fn block_of(&self, part: Part) -> Option<&Block> {
        self.block(part).or_else(|| self.blocks().find(|b| (part.rest && b.part == Part::of(part.item)) || b.kids.iter().any(|k| !part.rest && k.item == part.item)))
    }
}

/// What a picked part uses and is used by, among the other parts drawn, with
/// how many times: established uses only.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Near {
    pub uses: HashMap<Part, u64>,
    pub used_by: HashMap<Part, u64>,
    /// The same for the parts inside each of those: used by it, and using it.
    pub within: HashMap<Part, (u64, u64)>,
    /// The same by name, strongest first, whether or not each has room on the map.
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
            let item = self.items.len();
            self.items.push(Item {
                key,
                kind: Kind::Sym(sym.kind),
                parent: Some(parent),
                children: Vec::new(),
                title: sym.name.clone(),
                loc: lines,
                code: lines,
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

    // ---- what a view of one part shows ---------------------------------------------

    /// How large an item is drawn when looking into `focus`: by its lines
    /// that are not test code, unless test code is what is looked into.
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
        let count = parts.len();
        parts.truncate(PARTS);
        let names = self.names(&parts);
        let kids = parts.iter().zip(names).map(|(&p, name)| Kid { item: p, name, size: self.size(p, focus) }).collect();
        Block { part: Part::of(i), name, size: self.size(i, focus), kids, count, holds: Vec::new() }
    }

    /// The names of the largest things in an item, as far as they are known.
    pub fn largest(&self, i: usize, most: usize) -> Vec<String> {
        let mut parts = self.parts(i, i);
        parts.truncate(most);
        self.names(&parts)
    }

    /// For each block of a view, the names of the others it uses, most used first.
    pub fn uses(&self, view: &View) -> HashMap<Part, Vec<String>> {
        let mut out: HashMap<Part, Vec<String>> = HashMap::new();
        let names: HashMap<usize, &str> = view.blocks().filter(|b| !b.part.rest && b.part.item < self.atlas.nodes.len()).map(|b| (b.part.item, b.name.as_str())).collect();
        if names.is_empty() {
            return out;
        }
        let mut rep: Vec<u32> = (0..self.atlas.nodes.len() as u32).collect();
        for &i in names.keys() {
            self.stand_for(i, i, &mut rep);
        }
        let mut links: Vec<(u64, usize, usize)> = self.atlas.lift(&rep).into_iter().map(|l| (l.weight, l.from as usize, l.to as usize)).filter(|l| l.1 != l.2 && names.contains_key(&l.1) && names.contains_key(&l.2)).collect();
        links.sort_by_key(|&(weight, from, to)| (std::cmp::Reverse(weight), from, to));
        for (_, from, to) in links {
            out.entry(Part::of(from)).or_default().push(names[&to].to_string());
        }
        out
    }

    /// What the map shows when looking into a part of the code.
    pub fn view(&self, focus: Part) -> View {
        let of = focus.item;
        let mut parts = self.parts(of, of);
        let total: u64 = parts.iter().map(|&p| self.size(p, of)).sum();
        let small = |p: &usize| (self.size(*p, of) as f64) < total as f64 * SMALL;
        let mut keep = parts.iter().take_while(|p| !small(p)).count().min(BLOCKS);
        if parts.len() - keep < 3 {
            keep = parts.len();
        }
        let mut rest = parts.split_off(keep);
        if focus.rest {
            // Looking into the small things: they are what there is.
            parts = std::mem::take(&mut rest);
            parts.truncate(LISTED);
        }
        let names = self.names(&parts);
        let blocks: Vec<Block> = parts.iter().zip(names).map(|(&p, name)| self.block(p, name, of)).collect();
        let small = (!rest.is_empty()).then(|| {
            let what = if rest.iter().all(|&p| matches!(self.items[p].kind, Kind::Package(_))) {
                "smaller packages"
            } else if self.items[of].kind == Kind::File {
                "smaller ones"
            } else {
                "smaller parts"
            };
            Block {
                part: Part::rest(of),
                name: format!("{} {what}", rest.len()),
                size: rest.iter().map(|&p| self.size(p, of)).sum(),
                kids: rest.iter().zip(self.names(&rest)).map(|(&p, name)| Kid { item: p, name, size: self.size(p, of) }).collect(),
                count: rest.len(),
                holds: rest,
            }
        });
        let tests = if self.items[of].code == 0 { 0 } else { self.items[of].test_files };
        let packages = blocks.iter().filter(|b| matches!(self.items[b.part.item].kind, Kind::Package(_))).count();
        if of != 0 || focus.rest || packages < 3 {
            let blocks = blocks.into_iter().chain(small).collect();
            return View { bands: vec![Band { name: "", blocks }], tests };
        }
        View { bands: self.bands(blocks, small), tests }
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
            (if entered { "Apps" } else { "Used by nothing else here" }, top),
            (if entered { "Used by the apps" } else { "Used by those above" }, middle),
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

    /// Where on a view an item is: the smallest part drawn that holds it. A
    /// part with no room of its own is in what is left of its block.
    pub fn place_in(&self, item: usize, view: &View) -> Option<Part> {
        for b in view.blocks() {
            if let Some(&held) = b.holds.iter().find(|&&h| self.within(item, h)) {
                return Some(if b.kids.iter().any(|k| k.item == held) { Part::of(held) } else { b.part });
            }
            if b.part.rest || !self.within(item, b.part.item) {
                continue;
            }
            return Some(match b.kids.iter().find(|k| self.within(item, k.item)) {
                Some(k) => Part::of(k.item),
                None if item == b.part.item => b.part,
                None => Part::rest(b.part.item),
            });
        }
        None
    }

    /// The outermost block of the whole map an item is in, and its name.
    pub fn area_of(&self, item: usize, map: &View) -> Option<(Part, String)> {
        let part = self.place_in(item, map)?;
        let block = map.block_of(part)?;
        if !block.part.rest {
            return Some((block.part, block.name.clone()));
        }
        // One of the smaller ones: named for itself.
        let held = block.holds.iter().copied().find(|&h| self.within(item, h))?;
        Some((Part::of(held), self.items[held].title.clone()))
    }

    /// What a picked part uses and what uses it. `map` is the view of the
    /// whole repository, which what is not on the current view is named by.
    pub fn near(&self, picked: Part, view: &View, map: &View) -> Near {
        let mut near = Near::default();
        if matches!(self.items[picked.item].kind, Kind::Sym(_)) {
            self.near_symbols(picked.item, view, &mut near);
            return near;
        }
        // Everything stands for the part drawn for it, or failing that for its
        // block on the whole map.
        let nodes = self.atlas.nodes.len();
        let mut rep: Vec<u32> = (0..nodes as u32).collect();
        for b in map.blocks().filter(|b| !b.part.rest) {
            self.stand_for(b.part.item, b.part.item, &mut rep);
        }
        for b in map.blocks() {
            b.holds.iter().for_each(|&h| self.stand_for(h, h, &mut rep));
        }
        for b in view.blocks() {
            b.holds.iter().chain((!b.part.rest).then_some(&b.part.item)).for_each(|&h| self.stand_for(h, h, &mut rep));
        }
        let home = view.block_of(picked).map(|b| b.part);
        let inside = home.is_some_and(|h| h != picked);
        if let Some(b) = home.and_then(|h| view.block(h)).filter(|_| inside) {
            b.kids.iter().for_each(|k| self.stand_for(k.item, k.item, &mut rep));
        }
        // In the other blocks each part answers for itself too, so that only
        // those that have to do with it are lit.
        let mut block_of: HashMap<usize, usize> = HashMap::new();
        for b in view.blocks().filter(|b| !b.part.rest && Some(b.part) != home) {
            for k in b.kids.iter().filter(|k| k.item < nodes) {
                self.stand_for(k.item, k.item, &mut rep);
                block_of.insert(k.item, b.part.item);
            }
        }
        let me = match view.block(picked) {
            Some(b) if b.part.rest => {
                let of = b.holds.clone();
                of.iter().for_each(|&h| self.stand_for(h, nodes.min(of[0]), &mut rep));
                of.first().copied().unwrap_or(0)
            }
            _ => picked.item,
        };
        // Whether it is used, the block or package at the other end, how many
        // times, and which parts of that block.
        type End = (bool, usize);
        let mut ends: HashMap<End, (u64, Vec<(usize, u64)>)> = HashMap::new();
        for l in self.atlas.lift(&rep) {
            let (out, at) = if l.from as usize == me { (true, l.to as usize) } else if l.to as usize == me { (false, l.from as usize) } else { continue };
            let end = ends.entry((out, block_of.get(&at).copied().unwrap_or(at))).or_default();
            end.0 += l.weight;
            end.1.push((at, l.weight));
        }
        let mut ends: Vec<(End, (u64, Vec<(usize, u64)>))> = ends.into_iter().collect();
        ends.sort_by_key(|(end, sum)| (std::cmp::Reverse(sum.0), *end));
        // Most of what one thing uses is a handful of others; what follows
        // from a use or two is not worth lighting half the map for.
        let most = |of: &mut dyn Iterator<Item = u64>| of.max().unwrap_or(0) / 200;
        let floor = |out: bool| most(&mut ends.iter().filter(|e| e.0.0 == out).map(|e| e.1.0));
        let (floor_out, floor_in) = (floor(true), floor(false));
        for ((out, other), (weight, inner)) in ends {
            if weight <= if out { floor_out } else { floor_in } || other == 0 {
                continue;
            }
            let (parts, named) = if out { (&mut near.uses, &mut near.uses_named) } else { (&mut near.used_by, &mut near.used_by_named) };
            // Test code is not on the map.
            if self.items[other].code > 0 || self.items[me].code == 0 {
                named.push(self.items[other].title.clone());
            }
            if let Some(part) = self.place_in(other, view) {
                let block = view.block_of(part).map(|b| b.part);
                let part = if block == home && inside { part } else { block.unwrap_or(part) };
                *parts.entry(part).or_default() += weight;
                for (at, times) in inner {
                    // What is in none of its parts is with what is left of it.
                    let cell = if at == part.item && !part.rest { Part::rest(at) } else { Part::of(at) };
                    let sums = near.within.entry(cell).or_default();
                    *if out { &mut sums.0 } else { &mut sums.1 } += times;
                }
            }
        }
        near
    }

    fn near_symbols(&self, picked: usize, view: &View, near: &mut Near) {
        let Some(syms) = self.file_of(picked).and_then(|f| self.file_syms.get(&f)) else { return };
        let home = view.block_of(Part::of(picked)).map(|b| b.part);
        let mut sums: HashMap<(bool, usize), u64> = HashMap::new();
        for &(from, to, count) in &syms.links {
            let (Some(from), Some(to)) = (syms.item_of[from], syms.item_of[to]) else { continue };
            let (a, b) = (self.within(from, picked), self.within(to, picked));
            match (a, b) {
                (true, false) => *sums.entry((true, to)).or_default() += count as u64,
                (false, true) => *sums.entry((false, from)).or_default() += count as u64,
                _ => {}
            }
        }
        let mut sums: Vec<((bool, usize), u64)> = sums.into_iter().filter(|s| !self.within(picked, s.0.1)).collect();
        sums.sort_by_key(|s| (std::cmp::Reverse(s.1), s.0));
        for ((out, other), times) in sums {
            let (parts, named) = if out { (&mut near.uses, &mut near.uses_named) } else { (&mut near.used_by, &mut near.used_by_named) };
            named.push(self.items[other].title.clone());
            if let Some(part) = self.place_in(other, view) {
                let block = view.block_of(part).map(|b| b.part);
                *parts.entry(if block == home { part } else { block.unwrap_or(part) }).or_default() += times;
                let sums = near.within.entry(part).or_default();
                *if out { &mut sums.0 } else { &mut sums.1 } += times;
            }
        }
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
        let view = scene.view(Part::default());
        assert_eq!(named(&view), ["api", "core", "run.py"].map(|n| if n == "run.py" { "tools" } else { n }));
        assert_eq!(view.tests, 1);
        let api = view.blocks().next().unwrap();
        assert_eq!(api.kids.iter().map(|k| (k.name.as_str(), k.size)).collect::<Vec<_>>(), [("a.py", 301), ("b.py", 101)]);
        // Looking into the tests, they are what there is.
        let tests = scene.find("tests").unwrap();
        assert_eq!(scene.view(Part::of(tests)).blocks().map(|b| b.size).sum::<u64>(), 5001);
        // Where a file is on this view.
        let m = scene.file_item("src/core/model/m.py").unwrap();
        assert_eq!(scene.items[scene.place_in(m, &view).unwrap().item].key, "src/core/model");
        assert_eq!(scene.place_in(scene.file_item("tests/test_all.py").unwrap(), &view), None);
        drop(store);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn small_things_go_in_one_block_that_can_be_looked_into() {
        let mut files: Vec<(String, String)> = (0..30).map(|n| (format!("d{n:02}/a.py"), lines(2 + n))).collect();
        files.push(("big/a.py".into(), lines(9000)));
        files.push(("other/a.py".into(), lines(8000)));
        let files: Vec<(&str, String)> = files.iter().map(|(p, t)| (p.as_str(), t.clone())).collect();
        let (scene, store, root) = made("small", &files);
        let view = scene.view(Part::default());
        assert_eq!(named(&view), ["big", "other", "30 smaller parts"]);
        // Each has a cell of its own in the block they share.
        let d03 = scene.place_in(scene.file_item("d03/a.py").unwrap(), &view).unwrap();
        assert_eq!((scene.items[d03.item].key.as_str(), d03.rest), ("d03", false));
        assert_eq!(view.block_of(d03).map(|b| b.part), Some(Part::rest(0)));
        let inside = scene.view(Part::rest(0));
        assert_eq!(inside.blocks().count(), 30);
        assert!(inside.blocks().all(|b| !b.part.rest));
        drop(store);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_picked_part_lights_what_it_uses_and_what_uses_it() {
        let call = |from: &str| format!("from {from} import thing\n\ndef thing():\n    pass\n\ndef go():\n    thing()\n{}", lines(80));
        let (mut scene, store, root) = made(
            "near",
            &[
                ("web/__init__.py", String::new()),
                ("lib/__init__.py", String::new()),
                ("db/__init__.py", String::new()),
                ("web/a.py", "from lib.a import thing\n\ndef page():\n    thing()\n".to_string() + &lines(100)),
                ("lib/a.py", "from db.a import run\n\ndef thing():\n    run()\n\ndef other():\n    thing()\n".to_string() + &lines(100)),
                ("db/a.py", "def run():\n    pass\n".to_string() + &lines(100)),
                ("alone/a.py", call("nowhere")),
            ],
        );
        let view = scene.view(Part::default());
        let lib = Part::of(scene.find("lib").unwrap());
        let near = scene.near(lib, &view, &view);
        assert_eq!(near.uses.keys().map(|p| scene.items[p.item].title.as_str()).collect::<Vec<_>>(), ["db"]);
        assert_eq!(near.used_by_named, ["web"]);
        // In each, the file that has to do with it.
        let mut within: Vec<(&str, (u64, u64))> = near.within.iter().map(|(p, sums)| (scene.items[p.item].key.as_str(), *sums)).collect();
        within.sort();
        assert!(matches!(within[..], [("db/a.py", (1.., 0)), ("web/a.py", (0, 1..))]), "{within:?}");
        let uses = scene.uses(&view);
        assert_eq!((uses[&lib].as_slice(), uses.get(&Part::of(scene.find("db").unwrap()))), (["db".to_string()].as_slice(), None));
        assert_eq!(scene.largest(lib.item, 5)[0], "a.py");
        // Inside a file, one function lights the others.
        let file = scene.file_item("lib/a.py").unwrap();
        let read = recon_core::atlas::file_view(&store, scene.items[file].file.unwrap()).unwrap();
        assert!(scene.needs_file(file).is_some());
        scene.set_file(file, &read);
        assert!(scene.needs_file(file).is_none());
        let thing = read.syms.iter().find(|s| s.name == "thing").unwrap().id;
        let thing = scene.sym_item(file, thing).unwrap();
        let inside = scene.view(Part::of(file));
        let near = scene.near(Part::of(thing), &inside, &view);
        assert_eq!((near.uses_named.len(), near.used_by_named), (0, vec!["other".to_string()]));
        drop(store);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn numbers_are_said_the_way_the_map_says_them() {
        assert_eq!([999, 1000, 9949, 9950, 77400, 554_000, 1_200_000].map(compact), ["999", "1.0k", "9.9k", "10k", "77k", "554k", "1.2M"]);
        assert_eq!([12, 1883, 1_234_567].map(commas), ["12", "1,883", "1,234,567"]);
    }
}
