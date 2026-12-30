//! What the code is entered by: the routes and programs, the database tables
//! it touches, and what has changed. Each is a page that fills the canvas,
//! its rows on cards, and one box finds any of them. A route that leads to
//! several places lists its paths over the path being read. Everything
//! listed here comes from the index.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gpui::{App, SharedString, Window};
use recon_ai::cards::{Domain, Suggested};
use recon_core::changes::Status;
use recon_core::model::{READS, WRITES};
use recon_core::project::EntryKind;
use recon_core::query::{EntryPoint, Flow, Called, Table, TableReach, tables_said};
use recon_core::resolve::boundary::Boundary;

use crate::canvas::{BAR_H, MINI};
use crate::changed::{Loaded, Since};
use crate::entered::{Entered, Key};
use crate::geom::Rect;
use crate::pen::{BODY, Face, Pen, SMALL};
use crate::surface::{BUTTON_H, button, clipped, cross, dot, raise, ring, round, scrollbar, shadow, strokes};
use crate::theme::*;

/// A page's cards are at least this wide, and lie as the blocks of the map do.
const COLUMN: f32 = 280.0;
/// The names on a table's page and on that of what changed need this much.
const WIDE: f32 = 380.0;
const SIDE: f32 = 16.0;
const TOP: f32 = 14.0;
const GAP: f32 = 10.0;
/// The space over the first row of a card and under the last.
const PAD: f32 = 10.0;
/// What is found is listed at least this wide, and so are a route's paths.
const FIND_W: f32 = 520.0;
/// The map drawn small is no taller than this.
const SMALL_H: f32 = 250.0;
/// What is said of a route or a program after its name has this much room,
/// and is said at all if the page is then no longer than so many windows.
const SAID_W: f32 = 280.0;
const SCREENS: f32 = 4.0;
/// A name longer than this is cut.
const LONGEST: f32 = 460.0;
/// The columns of how many functions use a table, read it and write it.
const USE_W: f32 = 64.0;
const READ_W: f32 = 66.0;
const WRITE_W: f32 = 62.0;
const WAYS_W: f32 = 400.0;
/// Rows are set in from the edges by this much, and what is in them by more.
const INSET: f32 = 6.0;
const LEFT: f32 = 16.0;
const RIGHT: f32 = 16.0;
/// The column a route's method is in.
const VERB: f32 = 50.0;
const ROW: f32 = 28.0;
/// The name of a card, over its rows.
const HEAD_H: f32 = 32.0;
/// How many of each kind of thing a search finds are listed: few enough that
/// what is under them is seen. More letters find the rest.
pub const FOUND: usize = 6;
pub const FOUND_FUNCTIONS: usize = 12;
/// How many of a changed file's functions and types are listed.
const MOST_SYMS: usize = 40;
/// How many paths are worked out from one start.
pub const MAX_FLOWS: usize = 12;
/// A group of routes larger than this is divided by the next part of the path.
const LARGE: usize = 24;
/// Routes that share a start with fewer than this many others are listed together.
const FEW: usize = 3;

/// What a click on a row, or on a part of the window that acts for one, asks for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Act {
    Tab(Tab),
    Entry(usize),
    Flow(usize),
    /// Ask the model where to start.
    SuggestStart,
    /// Go to one of the places it suggested.
    Lead(usize),
    /// Ask the model to group the map into domains.
    SuggestDomains,
    /// Light one domain on the map, or put it away.
    Domain(usize),
    /// Go to one part of a domain.
    Part(usize, usize),
    /// Start from the nth function found by name.
    Pick(usize),
    /// Go to the nth file or folder found, or the nth type.
    FoundFile(usize),
    FoundType(usize),
    /// Compare with the next thing there is to compare with.
    Since,
    /// List what is different in the nth changed file, or fold it away.
    Changed(usize),
    /// Read one changed function: the file, then the function in it.
    ChangedSym(usize, usize),
    /// Take everything as it is now for seen.
    Seen,
    /// Ask the model what the change comes to.
    TellChanges,
    /// Play the way from the nth entry point that runs the change to the
    /// nearest code that changed.
    Affected(usize),
    /// List what comes to the nth database table.
    Table(usize),
    /// Light on the map what the page is about.
    OnMap,
    /// Play the way from the nth listed entry point to the chosen table.
    TableWay(usize),
    /// Read the nth function that touches the chosen table.
    TableCode(usize),
    /// Put away the box to find things in.
    ClearFind,
}

/// What the canvas shows: the map of the code, or a page over it.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Tab {
    #[default]
    Map,
    /// Routes and programs.
    Entries,
    Tables,
    Changes,
}

/// What opens a page from the map: its name, and how much there is on it.
#[derive(Clone, PartialEq, Debug)]
pub struct Door {
    pub tab: Tab,
    pub title: &'static str,
    pub count: String,
}

/// The whole map drawn small, for a page to show where in the code it is
/// about: its blocks, and which of them have to do with it.
#[derive(Default)]
pub struct Small {
    pub cells: Vec<SmallCell>,
}

pub struct SmallCell {
    pub rect: Rect,
    pub name: SharedString,
    /// Something of what the page is about is in it.
    pub on: bool,
    /// Something in it writes to the table.
    pub writes: bool,
}

/// What is called what was typed: the first few of each kind, and how many
/// there are in all.
#[derive(Default)]
pub struct Matches {
    /// By path, with what each is called.
    pub files: (Vec<(String, String)>, usize),
    pub types: (Vec<Called>, usize),
    pub functions: (Vec<Called>, usize),
}

#[derive(Clone, Copy, PartialEq)]
enum Look {
    /// The name of a card, with how much is on it.
    Title,
    /// The map drawn small.
    Map,
    /// What the rows under it are, with how many.
    Label,
    /// The method in a column of its own, the rest of the name after it.
    Route { chosen: bool, writes: bool },
    /// A program, command, library or function, set in by so much.
    Place { chosen: bool, indent: f32 },
    /// What several paths under it come to.
    Ways { indent: f32 },
    /// Another path from the chosen entry point.
    Way { chosen: bool, writes: bool, indent: f32 },
    /// A database table, with the numbers beside it this far in.
    Table { at: f32 },
    /// Running text, small or not.
    Text { small: bool, indent: f32 },
    Button,
    File { open: bool },
    Sym,
}

struct Row {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    act: Option<Act>,
    look: Look,
    first: SharedString,
    second: SharedString,
    third: SharedString,
    /// What is said after the name of an entry point: how far in, what it
    /// reaches, how much of that is what it writes, and what is written of it.
    said: Option<(f32, SharedString, usize, SharedString)>,
}

/// Rows with where each goes, and how far down them the reader is.
#[derive(Default)]
struct Sheet {
    cards: Vec<Rect>,
    rows: Vec<Row>,
    /// How tall it all is, and the width it was laid out for.
    height: f32,
    width: f32,
    scroll: f32,
    hover: Option<usize>,
    stale: bool,
    /// Where it was last drawn.
    body: Rect,
}

impl Sheet {
    fn at(&self, x: f32, y: f32) -> Option<usize> {
        if !self.body.contains(x, y) {
            return None;
        }
        let (x, y) = (x - self.body.x, y - self.body.y + self.scroll);
        self.rows.iter().position(|r| r.act.is_some() && x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h)
    }

    fn act_at(&self, x: f32, y: f32) -> Option<Act> {
        self.rows.get(self.at(x, y)?)?.act
    }

    fn scroll_by(&mut self, dy: f32) {
        self.scroll = (self.scroll - dy).clamp(0.0, (self.height - self.body.h).max(0.0));
    }

    /// Takes newly laid out rows, and stays where it was in them.
    fn take(&mut self, new: Sheet) {
        *self = Sheet { scroll: self.scroll, body: self.body, ..new };
    }
}

/// Entry points listed under one heading.
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub name: String,
    /// What the names in it start with, which is not said again on each.
    pub prefix: String,
    pub items: Vec<usize>,
}

#[derive(Default)]
pub struct Guide {
    pub entries: Vec<EntryPoint>,
    pub chosen: Option<usize>,
    pub flows: Vec<Flow>,
    pub flow: Option<usize>,
    /// The step of the chosen flow that is being read.
    pub step: usize,
    pub tab: Tab,
    /// The page there was last, which is as it was left if it is come back to.
    last: Tab,
    groups: Vec<Group>,
    /// The entry points from which something in a database can be changed,
    /// each by its name and file.
    writers: HashSet<Key>,
    /// What each entry point does and reaches, as far as it has been read.
    pub entered: HashMap<Key, Entered>,
    page: Sheet,
    /// How far down the list of tables the reader was when one was opened.
    left_at: f32,
    /// The paths there are from the chosen entry point, listed over the one
    /// being read while they are asked for.
    ways: Sheet,
    pub ways_open: bool,
    /// What the model suggested reading first.
    pub start: Option<Suggested>,
    /// The suggestion last followed.
    pub lead: Option<usize>,
    pub asking_start: bool,
    /// The domains the model grouped the map into.
    pub domains: Vec<Domain>,
    /// The domain lit on the map.
    pub domain: Option<usize>,
    pub asking_domains: bool,
    /// What is typed in the box to find things in, and whether it is up. It
    /// has the keyboard while it is.
    pub find: crate::chat::Input,
    pub finding: bool,
    /// Where that box is, as last drawn.
    pub field: Rect,
    results: Sheet,
    /// Which of the things found Return goes to.
    picked: usize,
    /// Files, types and functions whose names match what is typed.
    pub found: Matches,
    /// Entries from here on are functions the reader picked to start from,
    /// not entry points the index found.
    picks_from: usize,
    /// What has changed, once it has been worked out. None where there is
    /// no git repository to compare with.
    pub changed: Option<Arc<Loaded>>,
    /// The changed file whose functions are listed, by its path.
    pub changed_open: Option<String>,
    /// Something of what the page is about is on the map.
    marked: bool,
    /// What the model said the change comes to.
    pub told: Option<String>,
    asking_told: bool,
    /// The entry point whose way to the change is on the map: its name and
    /// its file, since two packages may each have a route called `/`.
    pub ran: Option<(String, String)>,
    /// The database tables the code touches, most used first.
    pub tables: Vec<Table>,
    /// The table whose readers and writers are listed, and what they are.
    pub table: Option<usize>,
    pub reach: TableReach,
    /// The entry point whose way to the table is on the map, as `ran`.
    came: Option<(String, String)>,
}

const KINDS: [(EntryKind, &str); 3] = [(EntryKind::Binary, "Programs"), (EntryKind::Script, "Commands"), (EntryKind::Library, "Libraries")];

/// What an end that is not a table comes to, in words.
fn end_said(kind: Boundary, lib: &str) -> String {
    match kind {
        Boundary::Database => format!("uses a database ({lib})"),
        Boundary::Network => format!("calls the network ({lib})"),
        Boundary::Filesystem => format!("uses files on disk ({lib})"),
        Boundary::Queue => format!("uses a queue ({lib})"),
        Boundary::Process => format!("runs another program ({lib})"),
        Boundary::Response => "sends the reply".to_string(),
    }
}

/// What a flow comes to in the end, a short line for each thing, what it
/// writes first, and whether each is a write to a database.
pub fn endings(flow: &Flow) -> Vec<(String, bool)> {
    const TABLES: usize = 3;
    let mut tables: Vec<_> = flow.tables.iter().collect();
    tables.sort_by_key(|t| t.access & WRITES == 0);
    let mut out: Vec<(String, bool)> =
        tables.iter().take(TABLES).map(|t| (sentence(&tables_said(std::slice::from_ref(*t), 1)), t.access & WRITES != 0)).collect();
    if tables.len() > TABLES {
        let more = &tables[TABLES..];
        out.push((format!("And {} more {}", more.len(), if more.len() == 1 { "table" } else { "tables" }), more.iter().any(|t| t.access & WRITES != 0)));
    }
    for (kind, lib, _) in &flow.boundaries {
        if *kind == Boundary::Database && !flow.tables.is_empty() {
            continue;
        }
        let said = (sentence(&end_said(*kind, lib)), false);
        if !out.contains(&said) {
            out.push(said);
        }
    }
    // The reply is what every route comes to; it is only said when there is nothing else.
    if out.len() > 1 {
        out.retain(|e| e.0 != "Sends the reply");
    }
    out
}

/// What all the paths from one start come to, in a line: the tables written,
/// those read, and what else there is. And how much of that, from its start,
/// is of the tables written.
pub fn ends_said(flows: &[Flow]) -> (String, usize) {
    const EACH: usize = 2;
    let mut tables: Vec<(&str, u8)> = Vec::new();
    for t in flows.iter().flat_map(|f| &f.tables) {
        match tables.iter_mut().find(|o| o.0.eq_ignore_ascii_case(&t.name)) {
            Some(o) => o.1 |= t.access,
            None => tables.push((&t.name, t.access)),
        }
    }
    let mut parts = Vec::new();
    let mut wrote = 0;
    for (verb, of) in [("writes", WRITES), ("reads", READS), ("uses", 0)] {
        // One that is written is most often read first, which goes without saying.
        let these: Vec<&str> = tables.iter().filter(|t| if of == WRITES { t.1 & WRITES != 0 } else { t.1 == of }).map(|t| t.0).collect();
        if !these.is_empty() {
            let more = if these.len() > EACH { format!(" and {} more {}", these.len() - EACH, if these.len() - EACH == 1 { "table" } else { "tables" }) } else { String::new() };
            parts.push(format!("{verb} {}{more}", these[..these.len().min(EACH)].join(", ")));
            if of == WRITES {
                wrote = parts[0].len();
            }
        }
    }
    let mut kinds: Vec<Boundary> = flows.iter().flat_map(|f| &f.boundaries).map(|b| b.0).filter(|k| *k != Boundary::Response).collect();
    kinds.sort_by_key(|k| *k as u8);
    kinds.dedup();
    for kind in kinds.into_iter().filter(|k| *k != Boundary::Database || tables.is_empty()) {
        // Which library it is by is said on the path.
        let said = end_said(kind, "");
        parts.push(said.trim_end_matches(" ()").to_string());
    }
    (sentence(&parts.join(", ")), wrote)
}

/// What a flow reaches, in a few words that follow an arrow: "writes
/// Booking", "calls the network (axios)". And whether it writes to a table.
pub fn touches(flow: &Flow) -> (String, bool) {
    let writes = flow.tables.iter().any(|t| t.access & WRITES != 0);
    let mut parts: Vec<String> = Vec::new();
    for (kind, lib, _) in &flow.boundaries {
        let said = match kind {
            Boundary::Database if !flow.tables.is_empty() => tables_said(&flow.tables, 2),
            _ => end_said(*kind, lib),
        };
        if !parts.contains(&said) {
            parts.push(said);
        }
    }
    // The reply is what every route comes to; it is only said when there is nothing else.
    if parts.len() > 1 {
        parts.retain(|p| p != "sends the reply");
    }
    (parts.join(", "), writes)
}

/// The paths that come to the same, together, in the order each is first come to.
fn alike(named: &[(String, bool)]) -> Vec<(&str, Vec<usize>)> {
    let mut out: Vec<(&str, Vec<usize>)> = Vec::new();
    for (f, (said, _)) in named.iter().enumerate() {
        match out.iter_mut().find(|(other, _)| *other == said) {
            Some((_, them)) => them.push(f),
            None => out.push((said, vec![f])),
        }
    }
    out
}

/// A name from where it parts with the one most like it, at the start of a
/// word, if they have more than a word or so in common.
fn parted<'a>(name: &'a str, others: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let shared = others.filter(|o| *o != name).map(|o| name.bytes().zip(o.bytes()).take_while(|(a, b)| a == b).count()).max()?;
    let at = (1..=shared.min(name.len().saturating_sub(1))).rev().find(|&i| name.is_char_boundary(i) && (name[i..].starts_with(char::is_uppercase) || name[..i].ends_with('_')))?;
    (at >= 10).then(|| &name[at..])
}

/// With its first letter a capital one.
pub fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map(|c| c.to_uppercase().collect::<String>() + chars.as_str()).unwrap_or_default()
}

/// What is done to a table, by the most of it: something that writes most
/// often reads first.
fn does(access: u8) -> u8 {
    if access & WRITES != 0 { WRITES } else { access & READS }
}

/// A route's method, if its name has one, and its path.
fn verb_of(name: &str) -> (&str, &str) {
    match name.split_once(' ') {
        Some((verb, path)) if verb.chars().all(|c| c.is_ascii_uppercase()) => (verb, path),
        _ => ("Page", name),
    }
}

/// What is left of a route's path once its heading has said how it starts.
fn own_part<'a>(path: &'a str, prefix: &str) -> &'a str {
    match path.strip_prefix(prefix).unwrap_or(path) {
        "" => "/",
        rest => rest,
    }
}

/// Divides routes by how their paths start. A start many share is divided
/// again by what follows it, and the odd ones out are listed together.
pub fn group_routes(paths: &[(usize, &str)]) -> Vec<Group> {
    fn next<'a>(path: &'a str, prefix: &str) -> Option<&'a str> {
        let rest = path.strip_prefix(prefix)?.strip_prefix('/')?;
        let part = rest.split('/').next()?;
        // A part that stands for a value says nothing of where the route
        // belongs, but for one out of the settings, as in
        // `/{settings.API_V1_STR}/users`: that is the same for every request.
        // Nor does it matter to those that begin with one, which would have
        // nothing in common otherwise.
        let fixed = prefix.is_empty() || part.starts_with('{') && (part.contains('.') || !part.contains(char::is_lowercase));
        (!part.is_empty() && (fixed || !part.starts_with([':', '[', '{', '<', '*']))).then_some(part)
    }
    fn divide(items: &[(usize, &str)], prefix: &str, out: &mut Vec<Group>, odd: &mut Vec<usize>) {
        let mut parts: Vec<(&str, Vec<(usize, &str)>)> = Vec::new();
        let mut here: Vec<usize> = Vec::new();
        for &(i, path) in items {
            match next(path, prefix) {
                Some(part) => match parts.iter_mut().find(|p| p.0 == part) {
                    Some(p) => p.1.push((i, path)),
                    None => parts.push((part, vec![(i, path)])),
                },
                None => here.push(i),
            }
        }
        for (part, of) in parts {
            let name = format!("{prefix}/{part}");
            if of.len() < FEW {
                here.extend(of.iter().map(|o| o.0));
            } else if of.len() > LARGE || part.starts_with('{') {
                divide(&of, &name, out, odd);
            } else {
                out.push(Group { name: name.clone(), prefix: name, items: of.iter().map(|o| o.0).collect() });
            }
        }
        if prefix.is_empty() || here.len() < FEW {
            odd.extend(here);
        } else if !here.is_empty() {
            out.push(Group { name: prefix.to_string(), prefix: prefix.to_string(), items: here });
        }
    }
    let (mut out, mut odd) = (Vec::new(), Vec::new());
    divide(paths, "", &mut out, &mut odd);
    out.sort_by(|a, b| (std::cmp::Reverse(a.items.len()), &a.name).cmp(&(std::cmp::Reverse(b.items.len()), &b.name)));
    if !odd.is_empty() {
        odd.sort_unstable();
        out.push(Group { name: if out.is_empty() { "All routes" } else { "Other routes" }.into(), prefix: String::new(), items: odd });
    }
    // Each group keeps the order the routes came in.
    out.iter_mut().for_each(|g| g.items.sort_unstable());
    out
}

/// The version in a name such as `BookingsController_2024_08_13`, as `2024-08`.
fn version(name: &str) -> Option<String> {
    let parts: Vec<&str> = name.split(['_', '.', ':', '-', '/']).collect();
    parts.windows(2).find(|w| w[0].len() == 4 && w[0].starts_with("20") && w[0].parse::<u16>().is_ok() && w[1].len() == 2 && w[1].parse::<u8>().is_ok()).map(|w| format!("{}-{}", w[0], w[1]))
}

/// Picks `keep` flows from those found, in the order found, but taking one
/// for each kind of thing reached before a second for any: a program that
/// reads files in forty places and opens one socket should show the socket.
/// After that, a path to tables not yet shown comes before one to the same.
pub fn varied(found: Vec<Flow>, keep: usize) -> Vec<Flow> {
    let key = |f: &Flow| -> Vec<(u8, String)> { f.boundaries.iter().map(|(kind, lib, _)| (*kind as u8, lib.clone())).collect() };
    let tables = |f: &Flow| -> Vec<(String, u8)> { f.tables.iter().map(|t| (t.name.clone(), t.access)).collect() };
    let mut taken: Vec<(Vec<(u8, String)>, usize)> = Vec::new();
    let mut shown: Vec<Vec<(String, u8)>> = Vec::new();
    let mut ranked: Vec<(usize, usize, Flow)> = Vec::new();
    for (n, flow) in found.into_iter().enumerate() {
        let k = key(&flow);
        let round = match taken.iter_mut().find(|t| t.0 == k) {
            Some(t) => {
                t.1 += 1;
                t.1
            }
            None => {
                taken.push((k, 0));
                0
            }
        };
        let these = tables(&flow);
        let fresh = !these.is_empty() && !shown.contains(&these);
        if fresh {
            shown.push(these);
        }
        ranked.push((if fresh { round.min(1) } else { round }, n, flow));
    }
    ranked.sort_by_key(|r| (r.0, r.1));
    ranked.truncate(keep);
    // What is kept is listed as the index ranked it, surest and shortest
    // first, but for what changes data: that is what an entry point is for.
    let writes = |f: &Flow| f.tables.iter().any(|t| t.access & WRITES != 0);
    ranked.sort_by_key(|r| (!writes(&r.2) || r.2.name_matched > 0, r.1));
    ranked.into_iter().map(|r| r.2).collect()
}

impl Guide {
    /// Takes the entry points of a repository called `repo`. Within each
    /// kind the likeliest place to start comes first: what is named after
    /// the repository, then everything that is not a helper script,
    /// benchmark or example.
    pub fn set_entries(&mut self, mut entries: Vec<EntryPoint>, repo: &str) {
        let aside = ["script", "bench", "example", "tool", "doc", "fuzz", "test", "xtask"];
        // A route is a URL, which is not named after anything.
        let named = |e: &EntryPoint| {
            e.kind != EntryKind::Route && (e.name.eq_ignore_ascii_case(repo) || e.name.rsplit(['/', '-', '_']).next().is_some_and(|n| n.eq_ignore_ascii_case(repo)))
        };
        entries.sort_by_key(|e| {
            let path = e.path.to_ascii_lowercase();
            (e.kind != EntryKind::Route && !named(e), e.kind != EntryKind::Route && aside.iter().any(|a| path.contains(a)))
        });
        let routes: Vec<(usize, &str)> = entries.iter().enumerate().filter(|(_, e)| e.kind == EntryKind::Route).map(|(i, e)| (i, verb_of(&e.name).1)).collect();
        let mut groups = group_routes(&routes);
        for (kind, name) in KINDS {
            let items: Vec<usize> = (0..entries.len()).filter(|&i| entries[i].kind == kind).collect();
            if !items.is_empty() {
                groups.push(Group { name: name.into(), prefix: String::new(), items });
            }
        }
        self.groups = groups;
        self.picks_from = entries.len();
        self.entries = entries;
        self.chosen = None;
        self.flows.clear();
        self.flow = None;
        self.step = 0;
        self.renew();
    }

    pub fn has_routes(&self) -> bool {
        self.entries.iter().any(|e| e.kind == EntryKind::Route)
    }

    /// Takes the entry points from which a database can be written to.
    pub fn set_writers(&mut self, writers: HashSet<(String, String)>) {
        self.writers = writers;
        self.renew();
    }

    fn writes(&self, e: &EntryPoint) -> bool {
        // Asked for every row that is built, so without a copy where there is nothing to find.
        !self.writers.is_empty() && self.writers.contains(&(e.name.clone(), e.path.clone()))
    }

    pub fn set_tab(&mut self, tab: Tab) {
        self.ways_open = false;
        // What was on the page is still seen while the map comes back over it.
        if self.tab != tab && tab != Tab::Map {
            self.page.scroll = if self.last == tab { self.page.scroll } else { 0.0 };
            self.last = tab;
        }
        self.tab = tab;
        self.renew();
    }

    pub fn set_start(&mut self, start: Option<Suggested>) {
        if self.start != start {
            self.start = start;
            self.lead = None;
        }
    }

    /// Takes the domains. The one that was lit stays lit if it is still there.
    pub fn set_domains(&mut self, domains: Vec<Domain>) {
        if self.domains == domains {
            return;
        }
        let lit = self.domain.and_then(|d| self.domains.get(d)).map(|d| d.name.clone());
        self.domain = lit.and_then(|name| domains.iter().position(|d| d.name == name));
        self.domains = domains;
    }

    pub fn set_asking(&mut self, start: bool, domains: bool) {
        (self.asking_start, self.asking_domains) = (start, domains);
    }

    /// Takes a comparison. The file that was open stays open if it is still in it.
    pub fn set_changed(&mut self, changed: Option<Arc<Loaded>>) {
        if let Some(open) = &self.changed_open
            && !changed.as_ref().is_some_and(|c| c.file(open).is_some())
        {
            self.changed_open = None;
        }
        self.changed = changed;
        self.renew();
    }

    pub fn open_changed(&mut self, path: Option<String>) {
        self.changed_open = path;
        self.renew();
    }

    pub fn set_ran(&mut self, ran: Option<(String, String)>) {
        self.ran = ran;
        self.renew();
    }

    /// Whether this entry point's way to the change is the one on the map.
    pub fn runs(&self, a: &recon_core::changes::Affected) -> bool {
        self.ran.as_ref().is_some_and(|(entry, path)| *entry == a.entry && *path == a.path)
    }

    /// Takes the tables. The one that was open stays open if it is still there.
    pub fn set_tables(&mut self, tables: Vec<Table>) {
        let open = self.table.and_then(|t| self.tables.get(t)).map(|t| t.name.clone());
        self.table = open.and_then(|name| tables.iter().position(|t| t.name.eq_ignore_ascii_case(&name)));
        self.tables = tables;
        self.renew();
    }

    /// Lists what comes to a table, or with None goes back to the list of them.
    pub fn open_table(&mut self, table: Option<usize>, reach: TableReach) {
        if self.table != table {
            // The list of tables is come back to where it was left.
            if self.table.is_none() {
                self.left_at = self.page.scroll;
            }
            self.page.scroll = if table.is_none() { self.left_at } else { 0.0 };
        }
        self.table = table;
        self.reach = reach;
        self.renew();
    }

    /// The files that touch the chosen table: how many hold code that
    /// changes it, how many do not, and whether what some of those others do
    /// is not known.
    pub fn table_files(&self) -> (usize, usize, bool) {
        let mut files: HashMap<&str, (bool, bool)> = HashMap::new();
        for t in &self.reach.touchers {
            let file = files.entry(t.path.as_str()).or_default();
            file.0 |= t.access & WRITES != 0;
            file.1 |= t.access == 0;
        }
        let writes = files.values().filter(|f| f.0).count();
        (writes, files.len() - writes, files.values().any(|f| !f.0 && f.1))
    }

    /// The entry point whose way to the table is on the map, if one is.
    pub fn set_came(&mut self, came: Option<(String, String)>) {
        self.came = came;
        self.renew();
    }

    /// Whether this entry point's way to the table is the one on the map.
    pub fn comes(&self, e: &EntryPoint) -> bool {
        self.came.as_ref().is_some_and(|(entry, path)| *entry == e.name && *path == e.path)
    }

    pub fn set_told(&mut self, told: Option<String>, asking: bool) {
        (self.told, self.asking_told) = (told, asking);
        self.renew();
    }

    /// The functions the reader picked to start from.
    pub fn picks(&self) -> &[EntryPoint] {
        &self.entries[self.picks_from.min(self.entries.len())..]
    }

    /// Adds a function to start from, unless it is there already, and
    /// returns where it is among the entries.
    pub fn add_pick(&mut self, sym: i64, name: &str, path: &str, line: u32) -> usize {
        if let Some(at) = self.entries.iter().position(|e| e.sym == Some(sym)) {
            return at;
        }
        self.entries.push(EntryPoint { kind: EntryKind::Binary, name: name.to_string(), path: path.to_string(), file: 0, sym: Some(sym), line, detail: String::new() });
        self.renew();
        self.entries.len() - 1
    }

    /// Puts up the box to find things in, with nothing in it.
    pub fn open_find(&mut self) {
        self.clear_find();
        self.ways_open = false;
        self.finding = true;
    }

    /// Goes to the next of the things found, or the one before.
    pub fn move_pick(&mut self, forward: bool) {
        let acts: Vec<usize> = (0..self.results.rows.len()).filter(|&n| self.results.rows[n].act.is_some()).collect();
        self.picked = if forward { (self.picked + 1).min(acts.len().saturating_sub(1)) } else { self.picked.saturating_sub(1) };
        if let Some(row) = acts.get(self.picked).map(|&n| &self.results.rows[n]) {
            // With the heading over it, if it is the first under one.
            let (top, end) = (row.y - 30.0, row.y + row.h + PAD);
            self.results.scroll = self.results.scroll.min(top.max(0.0)).max(end - self.results.body.h);
        }
    }

    /// What is typed has changed: this is what it finds.
    pub fn set_found(&mut self, found: Matches) {
        self.found = found;
        self.results.scroll = 0.0;
        self.picked = 0;
        self.renew();
    }

    pub fn clear_find(&mut self) {
        self.find.take();
        self.found = Matches::default();
        self.finding = false;
        self.renew();
        self.results.scroll = 0.0;
        self.picked = 0;
    }

    /// What Return picks while finding.
    pub fn picked_act(&self) -> Option<Act> {
        self.results.rows.iter().filter_map(|r| r.act).nth(self.picked)
    }

    pub fn find_entry(&self, name: &str) -> Option<usize> {
        self.entries.iter().position(|e| e.name == name || e.path == name)
    }

    pub fn choose(&mut self, entry: Option<usize>, flows: Vec<Flow>) {
        self.chosen = entry;
        self.flows = flows;
        self.flow = None;
        self.step = 0;
        self.renew();
    }

    pub fn set_flow(&mut self, flow: Option<usize>) {
        self.flow = flow;
        self.step = 0;
        self.renew();
    }

    pub fn current_flow(&self) -> Option<&Flow> {
        self.flows.get(self.flow?)
    }

    pub fn set_step(&mut self, step: usize) {
        self.step = step;
    }

    /// What is listed has changed: it is laid out again when it is next drawn.
    fn renew(&mut self) {
        (self.page.stale, self.ways.stale, self.results.stale) = (true, true, true);
    }

    // ---- what there is ---------------------------------------------------------------

    /// What a page is called.
    pub fn name_of(&self, tab: Tab) -> &'static str {
        match tab {
            Tab::Map => "Map",
            Tab::Entries => match self.counted() {
                (0, _) => "Programs",
                (routes, others) if others > routes => "Routes and programs",
                _ => "Routes",
            },
            Tab::Tables => "Tables",
            Tab::Changes => "Changes",
        }
    }

    /// How many routes there are, and how many other ways in the index found.
    fn counted(&self) -> (usize, usize) {
        let found = &self.entries[..self.picks_from.min(self.entries.len())];
        let routes = found.iter().filter(|e| e.kind == EntryKind::Route).count();
        (routes, found.len() - routes)
    }

    /// The pages there is something on, as the map offers them.
    pub fn doors(&self) -> Vec<Door> {
        let mut out = Vec::new();
        if !self.groups.is_empty() {
            let (routes, others) = self.counted();
            out.push(Door { tab: Tab::Entries, title: self.name_of(Tab::Entries), count: if others > routes { routes + others } else { routes }.to_string() });
        }
        if !self.tables.is_empty() {
            out.push(Door { tab: Tab::Tables, title: "Tables", count: self.tables.len().to_string() });
        }
        if let Some(loaded) = &self.changed {
            let files = &loaded.changes.files;
            let since = match loaded.since {
                Since::Visit => "since your last visit",
                Since::Commit => "since the last commit",
                Since::Branch => "since this branch began",
            };
            let count = match files.len() {
                0 => format!("none {since}"),
                1 => format!("1 file {since}"),
                n => format!("{n} files {since}"),
            };
            out.push(Door { tab: Tab::Changes, title: "Changes", count });
        }
        out
    }

    /// What the bar says of the page that is up: the words, and whether they
    /// are about writing to a database.
    pub fn facts(&self) -> Vec<(String, bool)> {
        // What the pointer is on, in full: its row may have had to be cut.
        if let Some(i) = self.page.hover.and_then(|n| match self.page.rows.get(n)?.act? {
            Act::Entry(i) => Some(i),
            _ => None,
        }) {
            let e = &self.entries[i];
            let mut out = vec![(e.name.clone(), false)];
            if let Some(known) = self.known(e) {
                let (wrote, rest) = known.touch.split_at(known.wrote);
                out.extend([(wrote.to_string(), true), (sentence(rest.trim_start_matches(", ")), false), (known.does.clone(), false)].into_iter().filter(|s| !s.0.is_empty()));
            }
            out.push((format!("{}:{}", e.path, e.line), false));
            return out;
        }
        let count = |n: usize, one: &str, many: &str| format!("{} {}", crate::scene::commas(n as u64), if n == 1 { one } else { many });
        match self.tab {
            Tab::Entries => {
                let (routes, others) = self.counted();
                let mut out = Vec::new();
                if routes > 0 {
                    out.push((count(routes, "route", "routes"), false));
                }
                if self.page.rows.iter().any(|r| matches!(r.look, Look::Route { writes: true, .. }) && r.said.is_none()) {
                    out.push(("\u{25cf} Writes data".into(), true));
                }
                if others > 0 {
                    out.push((count(others, "program, command or library", "programs, commands and libraries"), false));
                }
                out
            }
            Tab::Tables => match self.table.and_then(|t| self.tables.get(t)) {
                Some(table) => vec![(count(table.users, "function touches it", "functions touch it"), false)],
                None => vec![(format!("{}, with how many functions use, read and write each", count(self.tables.len(), "table", "tables, most used first")), false)],
            },
            _ => Vec::new(),
        }
    }

    /// Why there is no path to follow from an entry point.
    pub fn why_none(&self, entry: usize) -> &'static str {
        match self.entries.get(entry).map(|e| e.kind) {
            Some(EntryKind::Library) => "A library is entered wherever its callers choose, so there is no one path to follow",
            _ => "No path from here to code that leaves the app was found",
        }
    }

    // ---- what is listed ----------------------------------------------------------

    /// What has been read of an entry point.
    fn known(&self, e: &EntryPoint) -> Option<&Entered> {
        self.entered.get(&(e.name.clone(), e.path.clone()))
    }

    /// More has been read of what the entry points do.
    pub fn read_on(&mut self) {
        self.page.stale = true;
    }

    /// The columns of the page of routes and programs: how many, and how far
    /// in what is said of each starts, or 0 where only names are listed. They
    /// are as wide as all but a few of the names need.
    fn columns(&self, pen: &Pen, room: f32, h: f32, window: &mut Window) -> (usize, f32) {
        let mut names: Vec<f32> = Vec::new();
        for group in &self.groups {
            for &i in &group.items {
                let name = &self.entries[i].name;
                let (name, before) = if self.entries[i].kind == EntryKind::Route { (own_part(verb_of(name).1, &group.prefix), VERB) } else { (name.as_str(), 0.0) };
                names.push(before + pen.width(&name.to_string().into(), Face::Plain, BODY, window));
            }
        }
        names.sort_by(f32::total_cmp);
        let width = |w: Option<&f32>| LEFT + w.map_or(0.0, |w| w.min(LONGEST)) + 24.0;
        // A few that are much longer than the rest are cut, so that what is
        // said of every one starts in the same place.
        let most = names.get(names.len() * 9 / 10).map_or(0.0, |w| w * 1.25);
        let (own, longest) = (width(names.iter().rfind(|w| **w <= most)), width(names.last()));
        let fit = |w: f32| ((room / (w + GAP)) as usize).max(1);
        let rows: usize = self.groups.iter().map(|g| g.items.len()).sum();
        let all = rows as f32 * ROW + self.groups.len() as f32 * (HEAD_H + PAD * 2.0 + GAP);
        // No more columns than it takes, so that there is room for the words.
        let most = fit(own + SAID_W);
        let cols = ((all / (h - TOP * 2.0).max(1.0)).ceil() as usize).clamp(1, most);
        // Where there is room for the whole of those too, they have it.
        let own = if longest <= own * 1.6 && longest + SAID_W <= room / cols as f32 - GAP { longest } else { own };
        if all / cols as f32 <= h * SCREENS && own + SAID_W * 0.6 <= room { (cols, own) } else { (fit((longest + RIGHT).max(COLUMN)), 0.0) }
    }

    /// How many cards are on the page of one table or of what has changed. No
    /// more columns than that, or part of the window is left empty.
    fn cards(&self) -> usize {
        let (rows, cards) = if self.tab == Tab::Tables {
            let touch: Vec<u8> = self.reach.touchers.iter().map(|t| does(t.access)).collect();
            let ways: Vec<u8> = self.reach.ways.iter().map(|w| does(w.access)).collect();
            let kinds = |of: &[u8]| [WRITES, READS, 0].iter().filter(|a| of.contains(a)).count();
            (touch.len().max(ways.len()), 1 + kinds(&touch) + kinds(&ways))
        } else {
            let Some(loaded) = self.changed.as_ref().filter(|c| !c.changes.files.is_empty()) else { return 1 };
            (loaded.changes.files.len().max(loaded.ran.len()), 2 + usize::from(self.marked) + usize::from(!loaded.ran.is_empty()))
        };
        // A long one is as wide as several.
        if rows > LARGE { usize::MAX } else { cards }
    }

    /// Whether the map, drawn small, has anything on it to show.
    pub fn set_marked(&mut self, marked: bool) {
        if self.marked != marked {
            self.marked = marked;
            self.page.stale = true;
        }
    }

    /// Lays the page out in columns across `width`, in a window `h` tall.
    fn build(&self, pen: &Pen, width: f32, h: f32, window: &mut Window) -> Sheet {
        let room = width - SIDE * 2.0 + GAP;
        let (cols, at) = match self.tab {
            Tab::Entries => self.columns(pen, room, h, window),
            Tab::Tables if self.table.is_none() => {
                let name_w = self.tables.iter().map(|t| pen.width(&t.name.clone().into(), Face::Plain, BODY, window)).fold(0.0, f32::max).min(LONGEST);
                let own = (LEFT + name_w + 24.0 + USE_W + READ_W + WRITE_W + RIGHT).max(COLUMN);
                // A number far from the name it is about is read against another.
                (((room / (own + GAP)) as usize).clamp(1, self.tables.len().div_ceil(5).max(1)), LEFT + name_w + 24.0)
            }
            _ => (((room / (WIDE + GAP)) as usize).clamp(1, self.cards()), 0.0),
        };
        let each = (room / cols as f32 - GAP).floor();
        let mut list = List::new(pen, each, cols);
        list.at = at;
        match self.tab {
            Tab::Map => {}
            Tab::Entries => self.list_entries(&mut list, window),
            Tab::Tables if self.table.is_some() => self.list_table(&mut list, window),
            Tab::Tables => self.list_tables(&mut list, window),
            Tab::Changes => self.list_changes(&mut list, window),
        }
        Sheet { width, ..list.flow() }
    }

    fn list_found(&self, wanted: &str, list: &mut List, window: &mut Window) {
        let named: Vec<usize> = (0..self.entries.len()).filter(|&i| self.entries[i].name.to_lowercase().contains(wanted)).collect();
        // A file's path finds what is entered there too, after what is called that.
        let placed = (0..self.entries.len()).filter(|&i| !named.contains(&i) && self.entries[i].path.to_lowercase().contains(wanted));
        let entries: Vec<usize> = named.iter().copied().chain(placed).collect();
        let tables: Vec<usize> = (0..self.tables.len()).filter(|&t| self.tables[t].name.to_lowercase().contains(wanted)).collect();
        // The kinds keep their places, but one with something called just
        // that is listed before the others.
        let just = |name: &str| {
            let name = name.to_lowercase();
            name == wanted || name.split_once('.').is_some_and(|(stem, _)| stem == wanted)
        };
        let found = &self.found;
        let mut kinds = [
            (tables.iter().any(|&t| just(&self.tables[t].name)), 0),
            (entries.iter().any(|&i| just(verb_of(&self.entries[i].name).1)), 1),
            (found.files.0.iter().any(|f| just(&f.1)), 2),
            (found.types.0.iter().any(|t| just(&t.name)), 3),
            (found.functions.0.iter().any(|f| just(&f.name)), 4),
        ];
        kinds.sort_by_key(|k| !k.0);
        for (_, kind) in kinds {
            match kind {
                0 if !tables.is_empty() => {
                    list.label("Tables", tables.len(), FOUND);
                    for &t in tables.iter().take(FOUND) {
                        self.table_row(t, list, window);
                    }
                }
                1 if !entries.is_empty() => {
                    list.label(if self.has_routes() { "Routes and programs" } else { "Programs" }, entries.len(), FOUND);
                    for &i in entries.iter().take(FOUND) {
                        self.entry_row(i, "", LEFT, Act::Entry(i), false, list, window);
                    }
                }
                2 if !found.files.0.is_empty() => {
                    list.label("Files and folders", found.files.1, FOUND);
                    for (n, (path, name)) in found.files.0.iter().enumerate() {
                        // The folder it is in: its own name has been said.
                        let folder = path.strip_suffix(name.as_str()).map_or(path.as_str(), |up| up.trim_end_matches('/'));
                        list.placed(Act::FoundFile(n), name, folder, window);
                    }
                }
                3 => self.list_named("Types", &found.types, Act::FoundType, list, window),
                4 => self.list_named("Functions", &found.functions, Act::Pick, list, window),
                _ => {}
            }
        }
        if list.rows.is_empty() {
            list.text("Nothing here is called that.", false, window);
        }
        list.y += PAD;
    }

    /// Types or functions found by name, each with where it is.
    fn list_named(&self, label: &str, (found, all): &(Vec<Called>, usize), act: impl Fn(usize) -> Act, list: &mut List, window: &mut Window) {
        if found.is_empty() {
            return;
        }
        list.label(label, *all, found.len());
        for (n, it) in found.iter().enumerate() {
            // Two of one name in one file are told apart by their lines.
            let twin = found.iter().enumerate().any(|(m, o)| m != n && o.path == it.path && o.full() == it.full());
            let place = if twin { format!("{}:{}", it.path, it.line) } else { it.path.clone() };
            list.placed(act(n), &it.full(), &place, window);
        }
    }

    /// One entry point. `prefix` is what the heading over it has said already.
    #[allow(clippy::too_many_arguments)]
    fn entry_row(&self, i: usize, prefix: &str, indent: f32, act: Act, chosen: bool, list: &mut List, window: &mut Window) {
        let e = &self.entries[i];
        let writes = self.writes(e);
        let room = list.width - RIGHT - if writes { 14.0 } else { 0.0 };
        if e.kind != EntryKind::Route {
            let name = list.pen.fit_end(&e.name, Face::Plain, BODY, list.name_room(room, indent), window);
            list.push(ROW, Some(act), Look::Place { chosen, indent }, name, "".into(), "".into());
            self.say(e, list, window);
            return;
        }
        let (verb, path) = verb_of(&e.name);
        let rest = own_part(path, prefix);
        let told = list.pen.fit(&self.told(i), Face::Plain, SMALL, 60.0, window);
        let told_w = if told.is_empty() { 0.0 } else { list.pen.width(&told, Face::Plain, SMALL, window) + 8.0 };
        let name = list.pen.fit_middle(rest, Face::Plain, BODY, list.name_room(room - told_w, LEFT + VERB), window);
        list.push(ROW, Some(act), Look::Route { chosen, writes }, name, verb.to_string().into(), told);
        self.say(e, list, window);
    }

    /// Says on the row just listed what the entry point does and reaches, if
    /// there is a column for it.
    fn say(&self, e: &EntryPoint, list: &mut List, window: &mut Window) {
        if list.at == 0.0 {
            return;
        }
        let known = self.known(e);
        let Some(told) = list.rows.last().map(|r| r.third.clone()) else { return };
        let told_w = list.pen.width(&told, Face::Plain, SMALL, window);
        let at = list.at;
        let room = (list.width - RIGHT - at - if told_w > 0.0 { told_w + 12.0 } else { 0.0 }).max(0.0);
        let (touch, does) = known.map(|k| (k.touch.as_str(), k.does.as_str())).unwrap_or_default();
        let touch: SharedString = if room < 60.0 { "".into() } else { list.pen.fit(touch, Face::Plain, SMALL, room, window) };
        let left = room - if touch.is_empty() { 0.0 } else { list.pen.width(&touch, Face::Plain, SMALL, window) + 16.0 };
        // A word or two of a sentence says nothing.
        let does: SharedString = if left < 90.0 { "".into() } else { list.pen.fit(does, Face::Plain, SMALL, left, window) };
        if let Some(row) = list.rows.last_mut() {
            let wrote = known.map_or(0, |k| k.wrote);
            // Cut short of that, all there is left of it is what it writes.
            let wrote = if touch.is_char_boundary(wrote) { wrote } else { touch.len() };
            row.said = Some((at, touch, wrote, does));
        }
    }

    /// What tells an entry point from another of the same name, if there is one.
    fn told(&self, i: usize) -> String {
        let e = &self.entries[i];
        let twins: Vec<&EntryPoint> = self.entries.iter().enumerate().filter(|(n, o)| *n != i && o.name == e.name && o.kind == e.kind).map(|(_, o)| o).collect();
        if twins.is_empty() {
            return String::new();
        }
        if let Some(v) = version(&e.path) {
            return v;
        }
        // The first directory the others are not under at that depth.
        let others: Vec<Vec<&str>> = twins.iter().map(|o| o.path.split('/').collect()).collect();
        e.path.split('/').enumerate().find(|(n, part)| others.iter().all(|o| o.get(*n) != Some(part))).map(|(_, part)| part.to_string()).unwrap_or_default()
    }

    fn list_entries(&self, list: &mut List, window: &mut Window) {
        let picks: Vec<usize> = (self.picks_from.min(self.entries.len())..self.entries.len()).collect();
        if !picks.is_empty() {
            list.begin("Picked functions", picks.len(), window);
            for i in picks {
                self.entry_row(i, "", LEFT, Act::Entry(i), self.chosen == Some(i), list, window);
            }
            list.end();
        }
        if self.groups.is_empty() {
            list.begin("", 0, window);
            list.text("No route, program, command or library was found in this folder.", false, window);
            list.end();
        }
        for group in &self.groups {
            list.begin(&group.name, group.items.len(), window);
            for &i in &group.items {
                self.entry_row(i, &group.prefix, LEFT, Act::Entry(i), self.chosen == Some(i), list, window);
            }
            list.end();
        }
    }

    /// The paths there are from the chosen entry point.
    fn list_ways(&self, indent: f32, list: &mut List, window: &mut Window) {
        if self.flows.len() < 2 {
            return;
        }
        let named: Vec<(String, bool)> = self.flows.iter().map(touches).collect();
        for (said, them) in alike(&named) {
            let same = them.len() > 1 && !said.is_empty();
            // Those that come to the same are listed under it, by the functions that do it.
            let indent = if same {
                let said = list.pen.fit(&sentence(said), Face::Plain, SMALL, list.width - RIGHT - 28.0 - indent, window);
                list.push(ROW, None, Look::Ways { indent }, said, them.len().to_string().into(), "".into());
                indent + 10.0
            } else {
                indent
            };
            let ends: Vec<Vec<&str>> = them.iter().map(|&f| self.flows[f].hops.iter().rev().map(|h| crate::canvas::short(&h.name)).collect()).collect();
            for (n, &f) in them.iter().enumerate() {
                let last = ends[n].first().copied().unwrap_or_default();
                let writes = named[f].1;
                let name = if same || said.is_empty() { last.to_string() } else { sentence(said) };
                let room = list.width - RIGHT - 12.0 - indent;
                let long = list.pen.width(&name.clone().into(), Face::Plain, BODY, window) > room;
                let own = parted(&name, ends.iter().filter_map(|end| end.first().copied())).filter(|_| same && long);
                let name = if let Some(own) = own {
                    list.pen.fit(&format!("\u{2026}{own}"), Face::Plain, BODY, room, window)
                } else if same {
                    list.pen.fit_ends(&name, Face::Plain, BODY, room, window)
                } else { list.pen.fit(&name, Face::Plain, BODY, room, window) };
                // The same function by two ways: by the first that is not on both.
                let twin = ends.iter().enumerate().find(|(m, end)| *m != n && end.first() == ends[n].first()).map(|(_, end)| end);
                let through = twin.and_then(|twin| ends[n].iter().enumerate().find(|(i, hop)| twin.get(*i) != Some(hop)).map(|(_, hop)| format!("from {hop}")));
                let left = room - list.pen.width(&name, Face::Plain, BODY, window) - 8.0;
                let by = through.filter(|_| left > 40.0).map(|t| list.pen.fit(&t, Face::Plain, SMALL, left, window)).unwrap_or_default();
                list.push(ROW, Some(Act::Flow(f)), Look::Way { chosen: self.flow == Some(f), writes, indent }, name, by, "".into());
            }
        }
        list.y += 4.0;
    }

    fn table_row(&self, t: usize, list: &mut List, window: &mut Window) {
        let table = &self.tables[t];
        let at = if list.at > 0.0 { list.at } else { list.width - RIGHT - USE_W - READ_W - WRITE_W };
        let count = |n: usize, verb: &str| -> SharedString { if n == 0 { "".into() } else { format!("{n} {verb}").into() } };
        let name = list.pen.fit(&table.name, Face::Plain, BODY, at - LEFT - 12.0, window);
        list.push(ROW, Some(Act::Table(t)), Look::Table { at }, name, count(table.readers, "read"), count(table.writers, "write"));
        // What they are in order of.
        if let Some(row) = list.rows.last_mut() {
            row.said = Some((at, count(table.users, "use"), 0, "".into()));
        }
    }

    fn list_tables(&self, list: &mut List, window: &mut Window) {
        if self.tables.is_empty() {
            list.begin("", 0, window);
            list.text("The code in this folder names no database table.", false, window);
            return list.end();
        }
        // Read down one column and then the next.
        list.begin("Most used first", self.tables.len(), window);
        for t in 0..self.tables.len() {
            self.table_row(t, list, window);
        }
        list.end_over(list.cols);
    }

    /// Where in the code what the page is about is, on a card of its own.
    fn map_card(&self, files: usize, said: &str, list: &mut List, window: &mut Window) {
        list.begin("In the code", files, window);
        let h = ((list.width - LEFT - RIGHT) * MINI.1 / MINI.0).min(SMALL_H);
        list.push(h + 8.0, Some(Act::OnMap), Look::Map, "".into(), "".into(), "".into());
        if !said.is_empty() {
            list.text(said, true, window);
            list.y -= 4.0;
        }
        list.buttons(&[("Show on the map", Act::OnMap)], window);
        list.end();
    }

    fn list_table(&self, list: &mut List, window: &mut Window) {
        let (writing, reading, unknown) = self.table_files();
        let said = |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
        let mut parts = Vec::new();
        if writing > 0 {
            parts.push(said(writing, "file writes it", "files write it"));
        }
        if reading > 0 {
            parts.push(if unknown { said(reading, "file uses it", "files use it") } else { said(reading, "file only reads it", "files only read it") });
        }
        if self.reach.maybe > 0 {
            parts.push(format!("{} more routes or programs may reach it, going by a name that matches", self.reach.maybe));
        }
        if self.reach.ways.is_empty() {
            parts.push("No route or program is known to reach it".into());
        }
        self.map_card(writing + reading, &format!("{}.", parts.join(". ")), list, window);
        let reach = &self.reach;
        for (access, verb) in [(WRITES, "write it"), (READS, "only read it"), (0, "use it")] {
            // The code that does it, and then the ways in that come to it.
            let these: Vec<usize> = (0..reach.touchers.len()).filter(|&n| does(reach.touchers[n].access) == access).collect();
            if !these.is_empty() {
                list.begin(&format!("Functions that {verb}"), these.len(), window);
                for n in these {
                    let by = &reach.touchers[n];
                    list.placed(Act::TableCode(n), &by.name, &by.path, window);
                }
                list.end_beside();
            }
            let these: Vec<usize> = (0..reach.ways.len()).filter(|&n| does(reach.ways[n].access) == access).collect();
            if these.is_empty() {
                continue;
            }
            let routes = these.iter().filter(|&&n| reach.ways[n].way.entry.kind == EntryKind::Route).count();
            let what = if routes == these.len() { "Routes" } else if routes == 0 { "Programs" } else { "Routes and programs" };
            list.begin(&format!("{what} that {verb}"), these.len(), window);
            for &n in &these {
                let e = &reach.ways[n].way.entry;
                // Two versions of one route have one name: what tells them apart is said.
                let twin = these.iter().filter(|&&m| reach.ways[m].way.entry.name == e.name).count() > 1;
                let told: SharedString = if !twin {
                    "".into()
                } else {
                    reach.ways[n].way.hops.first().and_then(|h| version(&h.name)).or_else(|| version(&e.path)).unwrap_or_else(|| e.path.rsplit('/').nth(1).unwrap_or("").to_string()).into()
                };
                let told = list.pen.fit(&told, Face::Plain, SMALL, 60.0, window);
                let told_w = if told.is_empty() { 0.0 } else { list.pen.width(&told, Face::Plain, SMALL, window) + 8.0 };
                let chosen = self.comes(e);
                let room = list.width - RIGHT - told_w;
                if e.kind == EntryKind::Route {
                    let (verb, path) = verb_of(&e.name);
                    let name = list.pen.fit_middle(path, Face::Plain, BODY, room - LEFT - VERB, window);
                    list.push(ROW, Some(Act::TableWay(n)), Look::Route { chosen, writes: false }, name, verb.to_string().into(), told);
                } else {
                    let name = list.pen.fit_end(&e.name, Face::Plain, BODY, room - LEFT, window);
                    list.push(ROW, Some(Act::TableWay(n)), Look::Place { chosen, indent: LEFT }, name, told, "".into());
                }
            }
            list.end_beside();
        }
    }

    fn list_changes(&self, list: &mut List, window: &mut Window) {
        list.begin("", 0, window);
        let Some(loaded) = &self.changed else {
            list.text("There is no git history here to compare with.", false, window);
            return list.end();
        };
        let changes = &loaded.changes;
        // The next thing there is to compare with, by its name.
        let at = loaded.choices.iter().position(|c| *c == loaded.since).unwrap_or(0);
        let other = loaded.choices.get((at + 1) % loaded.choices.len().max(1)).filter(|c| **c != loaded.since).map(|c| match c {
            Since::Visit => "Compare with your last visit",
            Since::Commit => "Compare with the last commit",
            Since::Branch => "Compare with where the branch began",
        });
        let mut buttons: Vec<(&str, Act)> = other.map(|label| (label, Act::Since)).into_iter().collect();
        let room = list.width - LEFT - RIGHT;
        if changes.files.is_empty() {
            let said = match loaded.since {
                Since::Visit => "Nothing has changed since your last visit.",
                Since::Commit => "Nothing has changed since the last commit.",
                Since::Branch => "Nothing has changed since this branch began.",
            };
            list.text(said, false, window);
            list.buttons(&buttons, window);
            return list.end();
        }
        list.text(&loaded.said, false, window);
        list.y -= 6.0;
        let files = if changes.files.len() == 1 { "1 file".to_string() } else { format!("{} files", changes.files.len()) };
        list.text(&format!("{files}. {}.", loaded.summary().trim_end_matches('.')), true, window);
        match &self.told {
            _ if self.asking_told => list.text("Reading the change\u{2026}", true, window),
            Some(told) => {
                list.y += 4.0;
                list.text(told, false, window);
                list.text("The model's reading of what is listed here.", true, window);
            }
            None => {}
        }
        if loaded.ran.is_empty() && !changes.entries.is_empty() && changes.files.iter().any(|f| f.syms.iter().any(|s| s.sym.is_some())) {
            list.text("No route or program is known to run it.", true, window);
        }
        if loaded.since == Since::Visit {
            buttons.insert(0, ("Mark all as seen", Act::Seen));
        }
        // Last: it is the one that uses tokens.
        if self.told.is_none() && !self.asking_told {
            buttons.push(("Say what this comes to", Act::TellChanges));
        }
        list.buttons(&buttons, window);
        list.end();
        if self.marked {
            self.map_card(changes.files.len(), "", list, window);
        }
        // Where it is run from: the routes and programs that reach it.
        if !loaded.ran.is_empty() {
            list.begin("Run the change", loaded.ran.len(), window);
            for &i in &loaded.ran {
                let a = &changes.affected[i];
                let chosen = self.runs(a);
                let told: SharedString = if a.guess { "by name".into() } else { a.status.label().into() };
                let room = list.width - RIGHT - 8.0 - list.pen.width(&told, Face::Plain, SMALL, window);
                if a.kind == EntryKind::Route {
                    let (verb, path) = verb_of(&a.entry);
                    let name = list.pen.fit_middle(path, Face::Plain, BODY, room - LEFT - VERB, window);
                    list.push(ROW, Some(Act::Affected(i)), Look::Route { chosen, writes: false }, name, verb.to_string().into(), told);
                } else {
                    let name = list.pen.fit_end(&a.entry, Face::Plain, BODY, room - LEFT, window);
                    list.push(ROW, Some(Act::Affected(i)), Look::Place { chosen, indent: LEFT }, name, told, "".into());
                }
            }
            list.end();
        }
        list.begin("Files", changes.files.len(), window);
        for &i in &loaded.order {
            let f = &changes.files[i];
            let open = self.changed_open.as_deref() == Some(f.path.as_str());
            let counts = format!("+{} \u{2212}{}", f.added, f.removed);
            let count: SharedString = if f.status == Status::Changed { counts } else { f.status.label().to_string() }.into();
            let left = room - 8.0 - list.pen.width(&count, Face::Plain, SMALL, window);
            let base = f.path.rsplit('/').next().unwrap_or(&f.path);
            // The file's name says most; as much of where it is as there is room for goes before it.
            let name = if list.pen.width(&base.to_string().into(), Face::Plain, BODY, window) > left { list.pen.fit(base, Face::Plain, BODY, left, window) } else { list.pen.fit_end(&f.path, Face::Plain, BODY, left, window) };
            list.push(ROW, f.code.then_some(Act::Changed(i)), Look::File { open }, name, count, "".into());
            if !open {
                continue;
            }
            if let Some(was) = &f.was {
                list.set_in(&format!("Was {was}"), 28.0, window);
            }
            if f.rough {
                list.set_in("It was already being edited then, so this is everything since the commit.", 28.0, window);
            }
            if f.syms.is_empty() {
                list.set_in(if f.status == Status::Removed { "The file is gone." } else { "No function or type in it is different." }, 28.0, window);
            }
            for (k, s) in f.syms.iter().enumerate().take(MOST_SYMS) {
                let act = (s.status != Status::Removed).then_some(Act::ChangedSym(i, k));
                let told: SharedString = s.status.label().into();
                let left = list.width - 28.0 - RIGHT - 8.0 - list.pen.width(&told, Face::Plain, SMALL, window);
                list.push(ROW, act, Look::Sym, list.pen.fit(&s.name, Face::Plain, BODY, left, window), told, "".into());
            }
            if f.syms.len() > MOST_SYMS {
                list.set_in(&format!("And {} more", f.syms.len() - MOST_SYMS), 28.0, window);
            }
            list.y += 4.0;
        }
        list.end();
    }

    // ---- the pointer ---------------------------------------------------------------

    /// Where what was found is listed: under the box, and wider than it if
    /// the box is short.
    fn found_rect(&self, whole: &Rect) -> Rect {
        let w = FIND_W.max(self.field.w).min(whole.w - SIDE * 2.0);
        let x = (self.field.x + (self.field.w - w) / 2.0).clamp(whole.x + SIDE, whole.x + whole.w - SIDE - w).round();
        Rect { x, y: whole.y + BAR_H + 4.0, w, h: (self.results.height + PAD).min(whole.h * 0.7) }
    }

    /// There is something typed to be found, and so a list of it.
    fn listing(&self) -> bool {
        self.finding && !self.find.text.trim().is_empty()
    }

    /// Something is up over the page or the map that is put away by a click beside it.
    pub fn over(&self) -> bool {
        self.listing() || self.ways_open
    }

    /// Whether a point is on what is up, or on the box to type in.
    pub fn on_over(&self, whole: &Rect, x: f32, y: f32) -> bool {
        if self.finding { self.field.contains(x, y) || self.listing() && self.found_rect(whole).contains(x, y) } else { self.ways_open && self.ways.body.contains(x, y) }
    }

    fn sheet(&mut self) -> &mut Sheet {
        if self.finding {
            &mut self.results
        } else if self.ways_open {
            &mut self.ways
        } else {
            &mut self.page
        }
    }

    /// The pointer is here, on what is on top, or with None on none of it.
    pub fn point(&mut self, at: Option<(f32, f32)>) {
        for sheet in [&mut self.page, &mut self.ways, &mut self.results] {
            sheet.hover = None;
        }
        let sheet = self.sheet();
        sheet.hover = at.and_then(|(x, y)| sheet.at(x, y));
    }

    pub fn click(&mut self, x: f32, y: f32) -> Option<Act> {
        if self.finding && self.field.contains(x, y) {
            return (x > self.field.x + self.field.w - 30.0).then_some(Act::ClearFind);
        }
        self.sheet().act_at(x, y)
    }

    pub fn scroll_by(&mut self, dy: f32) {
        self.sheet().scroll_by(dy);
    }

    // ---- drawing ---------------------------------------------------------------------

    /// Draws the page in `area`, which will be `full` wide once the panel
    /// beside it has moved. `rise` is how far its cards have still to come up.
    #[allow(clippy::too_many_arguments)]
    pub fn paint_page(&mut self, pen: &Pen, area: &Rect, full: f32, rise: f32, alpha: f32, small: &Small, window: &mut Window, cx: &mut App) {
        // Once the map is what is shown, the page is left as it was while it goes.
        if self.tab != Tab::Map && (self.page.stale || self.page.width != full) {
            let new = self.build(pen, full, area.h, window);
            self.page.take(new);
        }
        self.page.body = *area;
        self.page.scroll_by(0.0);
        let (y, page) = (area.y - self.page.scroll + rise, &self.page);
        for card in &page.cards {
            let r = Rect { x: area.x + card.x, y: y + card.y, ..*card };
            if r.intersects(area) {
                raise(window, &r, L1, 6.0, alpha);
            }
        }
        for (n, row) in page.rows.iter().enumerate() {
            let at = Rect { x: area.x + row.x, y: y + row.y, w: row.w, h: row.h };
            if at.intersects(area) {
                self.paint_row(pen, row, page.hover == Some(n), &at, false, alpha, small, window, cx);
            }
        }
        scrollbar(window, area, page.height, page.scroll);
    }

    /// Draws a list that is up over everything, on a surface that is there already.
    fn paint_list(&self, pen: &Pen, sheet: &Sheet, marked: Option<usize>, window: &mut Window, cx: &mut App) {
        let (body, none) = (sheet.body, Small::default());
        clipped(window, &body, |window| {
            for (n, row) in sheet.rows.iter().enumerate() {
                let at = Rect { x: body.x + row.x, y: body.y + row.y - sheet.scroll, w: row.w, h: row.h };
                if at.intersects(&body) {
                    self.paint_row(pen, row, sheet.hover == Some(n) || marked == Some(n), &at, true, 1.0, &none, window, cx);
                }
            }
            scrollbar(window, &body, sheet.height, sheet.scroll);
        });
    }

    /// Lists the paths there are from the chosen entry point, under `x`.
    pub fn paint_ways(&mut self, pen: &Pen, area: &Rect, x: f32, window: &mut Window, cx: &mut App) {
        if self.ways.stale || self.ways.rows.is_empty() {
            let mut list = List::new(pen, WAYS_W, 1);
            list.y = PAD;
            self.list_ways(24.0, &mut list, window);
            let height = list.y + PAD - 4.0;
            self.ways.take(Sheet { rows: list.rows, height, width: WAYS_W, ..Sheet::default() });
        }
        let x = x.min(area.x + area.w - WAYS_W - 12.0).max(area.x + 12.0);
        let r = Rect { x, y: area.y + 6.0, w: WAYS_W, h: self.ways.height.min(area.h - 24.0) };
        self.ways.body = r;
        self.ways.scroll_by(0.0);
        shadow(window, &r, 8.0, 1.0);
        raise(window, &r, L2, 8.0, 1.0);
        self.paint_list(pen, &self.ways, None, window, cx);
    }

    /// Lists what was found, over everything.
    pub fn paint_find(&mut self, pen: &Pen, whole: &Rect, window: &mut Window, cx: &mut App) {
        let wanted = self.find.text.trim().to_lowercase();
        if wanted.is_empty() {
            return;
        }
        let width = self.found_rect(whole).w;
        if self.results.stale || self.results.width != width {
            let mut list = List::new(pen, width, 1);
            self.list_found(&wanted, &mut list, window);
            let height = list.y;
            self.results.take(Sheet { rows: list.rows, height, width, ..Sheet::default() });
        }
        let r = self.found_rect(whole);
        shadow(window, &r, 8.0, 1.0);
        raise(window, &r, L2, 8.0, 1.0);
        self.results.body = Rect { h: r.h - 2.0, ..r };
        self.results.scroll_by(0.0);
        let marked = (0..self.results.rows.len()).filter(|&n| self.results.rows[n].act.is_some()).nth(self.picked);
        self.paint_list(pen, &self.results, marked, window, cx);
    }

    /// Draws the box to find things in, which is in the bar.
    pub fn paint_field(&mut self, pen: &Pen, r: &Rect, over: bool, window: &mut Window, cx: &mut App) {
        self.field = *r;
        raise(window, r, if self.finding || over { L3 } else { L2 }, 6.0, 1.0);
        if self.finding {
            ring(window, r, 6.0, 1.0);
        }
        let (gx, gy) = (r.x + 15.0, r.y + 14.0);
        window.paint_quad(gpui::quad(crate::surface::bounds(&Rect { x: gx - 4.5, y: gy - 4.5, w: 9.0, h: 9.0 }), gpui::px(4.5), gpui::transparent_black(), gpui::px(1.3), col(SOFT, 1.0), gpui::BorderStyle::Solid));
        strokes(window, 1.3, &[&[(gx + 3.3, gy + 3.3), (gx + 6.5, gy + 6.5)]], col(SOFT, 1.0));
        let (x, y) = (r.x + 30.0, r.y + 6.0);
        if self.finding {
            cross(window, r.x + r.w - 15.0, r.y + 15.0, col(SOFT, 1.0));
        } else {
            pen.text_to(&"\u{2318}F".into(), Face::Plain, r.x + r.w - 11.0, r.y + 7.0, SMALL, col(SOFT, 1.0), window, cx);
        }
        if self.find.text.is_empty() {
            if self.finding {
                round(window, &Rect { x, y: y + 1.0, w: 1.5, h: 16.0 }, 0.0, col(ACCENT, 1.0));
            }
            let what = match (self.has_routes(), self.tables.is_empty()) {
                (true, false) => "Find a route, table, file or function",
                (true, true) => "Find a route, file or function",
                _ => "Find a program, file or function",
            };
            let what: SharedString = what.into();
            let what = if pen.width(&what, Face::Plain, BODY, window) > r.w - 30.0 - 36.0 { "Find".into() } else { what };
            pen.text(&what, Face::Plain, x + 3.0, y, BODY, col(SOFT, 1.0), window, cx);
            return;
        }
        let room = Rect { x, y: r.y, w: r.w - 30.0 - 30.0, h: r.h };
        let before: SharedString = self.find.text[..self.find.cursor].to_string().into();
        let caret = pen.width(&before, Face::Plain, BODY, window);
        // Text longer than the box is slid along so that the caret shows.
        let slid = (caret - room.w + 2.0).max(0.0);
        clipped(window, &room, |window| {
            pen.text(&self.find.text.clone().into(), Face::Plain, x - slid, y, BODY, col(TEXT, 1.0), window, cx);
            round(window, &Rect { x: x + caret - slid, y: y + 1.0, w: 1.5, h: 16.0 }, 0.0, col(ACCENT, 1.0));
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_row(&self, pen: &Pen, row: &Row, over: bool, at: &Rect, high: bool, alpha: f32, small: &Small, window: &mut Window, cx: &mut App) {
        let (x, y, w) = (at.x, at.y, at.w);
        let plate = Rect { x: x + INSET, y, w: w - INSET * 2.0, h: row.h };
        let chosen = matches!(row.look, Look::Route { chosen: true, .. } | Look::Place { chosen: true, .. });
        // One up from what it is on, and one more for what was chosen.
        let (one, two) = if high { (L3, L4) } else { (L2, L3) };
        if chosen {
            raise(window, &plate, two, 4.0, alpha);
        } else if over && !matches!(row.look, Look::Button | Look::Map) {
            raise(window, &plate, one, 4.0, alpha);
        }
        // The line of text of a row, centred in its height.
        let (ty, sy) = (y + (row.h - BODY.line) / 2.0, y + (row.h - SMALL.line) / 2.0 + 0.5);
        let right = x + w - RIGHT;
        let (text, soft) = (col(TEXT, alpha), col(SOFT, alpha));
        match row.look {
            Look::Title => {
                pen.text(&row.first, Face::Strong, x + LEFT, ty, BODY, text, window, cx);
                pen.text_to(&row.second, Face::Plain, right, sy, SMALL, soft, window, cx);
            }
            Look::Map => {
                let r = Rect { x: x + LEFT, y, w: w - LEFT - RIGHT, h: row.h - 8.0 };
                // From edge to edge, without the space there is around the map itself.
                let edge = |of: fn(&Rect) -> f32, pick: fn(f32, f32) -> f32| small.cells.iter().map(|c| of(&c.rect)).reduce(pick).unwrap_or(0.0);
                let (x0, y0) = (edge(|r| r.x, f32::min), edge(|r| r.y, f32::min));
                let (kx, ky) = (r.w / (edge(|r| r.x + r.w, f32::max) - x0).max(1.0), r.h / (edge(|r| r.y + r.h, f32::max) - y0).max(1.0));
                for cell in &small.cells {
                    let c = Rect { x: r.x + (cell.rect.x - x0) * kx, y: r.y + (cell.rect.y - y0) * ky, w: (cell.rect.w * kx).max(1.0), h: (cell.rect.h * ky).max(1.0) };
                    round(window, &c, 2.0, col(if cell.on { L4 } else { L2 }, alpha));
                    if cell.writes {
                        dot(window, c.x + c.w.min(18.0) / 2.0, c.y + c.h.min(18.0) / 2.0, 6.0, col(crate::theme::WRITES_MARK, alpha));
                    }
                    let before = if cell.writes { 18.0 } else { 6.0 };
                    if cell.on && c.h >= 18.0 {
                        let name = pen.fit(&cell.name, Face::Plain, SMALL, c.w - before - 5.0, window);
                        // Three letters and an ellipsis say nothing.
                        if name == cell.name || name.chars().count() >= 6 {
                            pen.text(&name, Face::Plain, c.x + before, c.y + 1.5, SMALL, text, window, cx);
                        }
                    }
                }
            }
            Look::Label => {
                pen.text(&row.first, Face::Plain, x + LEFT, y + 14.0, SMALL, soft, window, cx);
                pen.text_to(&row.second, Face::Plain, right, y + 14.0, SMALL, soft, window, cx);
            }
            Look::Ways { indent } => {
                pen.text(&row.first, Face::Plain, x + indent, sy, SMALL, soft, window, cx);
                pen.text_to(&row.second, Face::Plain, right, sy, SMALL, soft, window, cx);
            }
            Look::Route { writes, .. } => {
                pen.text(&row.second, Face::Plain, x + LEFT, sy, SMALL, soft, window, cx);
                pen.text(&row.first, Face::Plain, x + LEFT + VERB, ty, BODY, text, window, cx);
                // The dot is for a write that is not told in words.
                let writes = writes && row.said.is_none();
                pen.text_to(&row.third, Face::Plain, if writes { right - 14.0 } else { right }, sy, SMALL, soft, window, cx);
                self.paint_said(pen, row, x, sy, alpha, window, cx);
                if writes {
                    dot(window, right - 3.0, y + row.h / 2.0, 6.0, col(crate::theme::WRITES_MARK, alpha));
                }
            }
            Look::Place { indent, .. } => {
                pen.text(&row.first, Face::Plain, x + indent, ty, BODY, text, window, cx);
                pen.text_to(&row.second, Face::Plain, right, sy, SMALL, soft, window, cx);
                self.paint_said(pen, row, x, sy, alpha, window, cx);
            }
            Look::Way { chosen, writes, indent } => {
                if chosen {
                    round(window, &Rect { x: x + indent - 9.0, y: y + 5.0, w: 2.0, h: row.h - 10.0 }, 1.0, col(ACCENT, alpha));
                }
                let w = pen.text(&row.first, Face::Plain, x + indent, ty, BODY, if chosen { text } else { soft }, window, cx);
                pen.text(&row.second, Face::Plain, x + indent + w + 8.0, sy, SMALL, soft, window, cx);
                if writes {
                    dot(window, right - 3.0, y + row.h / 2.0, 6.0, col(crate::theme::WRITES_MARK, alpha));
                }
            }
            Look::Table { at } => {
                let right = x + at + USE_W + READ_W + WRITE_W;
                pen.text(&row.first, Face::Plain, x + LEFT, ty, BODY, text, window, cx);
                if let Some((_, uses, ..)) = &row.said {
                    pen.text_to(uses, Face::Plain, x + at + USE_W, sy, SMALL, text, window, cx);
                }
                pen.text_to(&row.second, Face::Plain, right - WRITE_W, sy, SMALL, soft, window, cx);
                pen.text_to(&row.third, Face::Plain, right, sy, SMALL, col(crate::theme::WRITES, alpha), window, cx);
            }
            Look::Text { small: little, indent } => {
                let (size, ink) = if little { (SMALL, soft) } else { (BODY, text) };
                pen.text(&row.first, Face::Plain, x + indent, y, size, ink, window, cx);
            }
            Look::Button => {
                button(window, at, over, alpha);
                pen.text(&row.first, Face::Plain, x + 12.0, y + 6.0, BODY, text, window, cx);
            }
            Look::File { open } => {
                pen.text(&row.first, if open { Face::Strong } else { Face::Plain }, x + LEFT, ty, BODY, if row.act.is_some() { text } else { soft }, window, cx);
                pen.text_to(&row.second, Face::Plain, right, sy, SMALL, soft, window, cx);
            }
            Look::Sym => {
                pen.text(&row.first, Face::Plain, x + 28.0, ty, BODY, if row.act.is_some() { text } else { soft }, window, cx);
                pen.text_to(&row.second, Face::Plain, right, sy, SMALL, soft, window, cx);
            }
        }
    }

    /// What an entry point reaches and does, in the column after its name.
    #[allow(clippy::too_many_arguments)]
    fn paint_said(&self, pen: &Pen, row: &Row, x: f32, y: f32, alpha: f32, window: &mut Window, cx: &mut App) {
        let Some((at, touch, wrote, does)) = &row.said else { return };
        // Only what is written has the colour of a write.
        let (wrote, rest): (SharedString, SharedString) = (touch[..*wrote].to_string().into(), touch[*wrote..].to_string().into());
        let w = pen.text(&wrote, Face::Plain, x + at, y, SMALL, col(crate::theme::WRITES, alpha), window, cx);
        let w = w + pen.text(&rest, Face::Plain, x + at + w, y, SMALL, col(TEXT, alpha), window, cx);
        pen.text(does, Face::Plain, x + at + if w > 0.0 { w + 16.0 } else { 0.0 }, y, SMALL, col(SOFT, alpha), window, cx);
    }

    /// What is listed as text, for a script.
    pub fn describe(&self) -> Vec<String> {
        let mut out = vec![format!("guide: {} entry points, tab {:?}", self.picks_from.min(self.entries.len()), self.tab)];
        out.push(format!("  groups: {}", self.groups.iter().map(|g| format!("{} ({})", g.name, g.items.len())).collect::<Vec<_>>().join(", ")));
        let sheet = if self.finding { &self.results } else if self.ways_open { &self.ways } else { &self.page };
        let rows: Vec<String> = sheet.rows.iter().filter(|r| r.act.is_some()).take(14).map(|r| format!("{} {} {}{}", r.second, r.first, r.third, r.said.as_ref().map(|s| format!("[{}] {}", s.1, s.3)).unwrap_or_default()).trim().to_string()).collect();
        out.push(format!("  listed: {} rows on {} cards | {}", sheet.rows.len(), sheet.cards.len(), rows.join(" | ")));
        out.push(format!("  write a database: {}", self.writers.len()));
        if !self.picks().is_empty() {
            out.push(format!("  picked: {}", self.picks().iter().map(|e| format!("{} {}:{}", e.name, e.path, e.line)).collect::<Vec<_>>().join(", ")));
        }
        if self.finding || !self.find.text.is_empty() {
            out.push(format!("  find {:?} typing={}", self.find.text, self.finding));
        }
        if let Some(start) = &self.start {
            out.push(format!("  start here: {} | {}", start.about, start.leads.iter().map(|l| format!("{}{}", if l.spot.entry { "" } else { "part " }, l.spot.path)).collect::<Vec<_>>().join(" > ")));
        }
        if !self.domains.is_empty() {
            let named: Vec<String> =
                self.domains.iter().enumerate().map(|(d, dom)| format!("{}{} ({})", if self.domain == Some(d) { ">" } else { "" }, dom.name, dom.parts.len())).collect();
            out.push(format!("  domains: {}", named.join(", ")));
        }
        if let Some(loaded) = &self.changed {
            let c = &loaded.changes;
            out.push(format!(
                "  changed ({}): {} files, {} | {}",
                loaded.since.short(),
                c.files.len(),
                loaded.summary(),
                loaded.order.iter().take(6).map(|&i| format!("{} {} +{} -{}", c.files[i].status.label(), c.files[i].path, c.files[i].added, c.files[i].removed)).collect::<Vec<_>>().join(", ")
            ));
            if let Some(f) = self.changed_open.as_ref().and_then(|p| loaded.file(p)) {
                let syms: Vec<String> = f.syms.iter().take(8).map(|s| format!("{} {}", s.status.label(), s.name)).collect();
                out.push(format!("  changed in {}: {}", f.path, syms.join(", ")));
            }
            if !loaded.ran.is_empty() {
                let listed: Vec<String> =
                    loaded.ran.iter().take(6).map(|&i| format!("{}{}", if self.runs(&c.affected[i]) { "> " } else { "" }, c.affected[i].line_of())).collect();
                out.push(format!("  run it: {} | {}", c.affected_said(), listed.join(", ")));
            }
            if let Some(told) = &self.told {
                out.push(format!("  the change, as told: {told}"));
            }
        }
        if let Some(t) = self.table.and_then(|t| self.tables.get(t)) {
            let r = &self.reach;
            let does = |access: u8| match (access & READS != 0, access & WRITES != 0) {
                (true, true) => "reads, writes",
                (true, false) => "reads",
                (false, true) => "writes",
                (false, false) => "uses",
            };
            let ways: Vec<String> = r.ways.iter().take(6).map(|w| format!("{}{} {}", if self.comes(&w.way.entry) { "> " } else { "" }, w.way.entry.name, does(w.access))).collect();
            out.push(format!("  table {}: {} functions; {} and {} by name | {}", t.name, r.touchers.len(), if r.ways.is_empty() { "no way in".into() } else { r.said() }, r.maybe, ways.join(", ")));
        }
        let Some(chosen) = self.chosen else { return out };
        out.push(format!("  from {} ({} flows)", self.entries[chosen].name, self.flows.len()));
        for (f, flow) in self.flows.iter().enumerate() {
            let mark = if self.flow == Some(f) { ">" } else { " " };
            out.push(format!("  {mark} {}: {} steps, ends in {}", touches(flow).0, flow.hops.len(), flow.hops.last().map(|h| h.name.as_str()).unwrap_or("")));
        }
        out
    }
}

/// The rows being put together, one under another, and the cards they are on.
struct List<'a> {
    rows: Vec<Row>,
    y: f32,
    /// How wide a row is, and how many go side by side.
    width: f32,
    cols: usize,
    /// How far in what is said of an entry point starts, or 0 if nothing is.
    at: f32,
    pen: &'a Pen,
    /// The first row of the card being put together.
    from: usize,
    cards: Vec<Card>,
}

struct Card {
    rows: std::ops::Range<usize>,
    h: f32,
    /// How many columns it is as wide as.
    span: usize,
}

impl<'a> List<'a> {
    fn new(pen: &'a Pen, width: f32, cols: usize) -> List<'a> {
        List { rows: Vec::new(), y: 0.0, width, cols, at: 0.0, pen, from: 0, cards: Vec::new() }
    }

    /// Begins a card, with a name on it unless that is empty.
    fn begin(&mut self, name: &str, count: usize, window: &mut Window) {
        self.from = self.rows.len();
        self.y = PAD - 2.0;
        if !name.is_empty() {
            let name = self.pen.fit_end(name, Face::Strong, BODY, self.width - LEFT - RIGHT - 34.0, window);
            self.push(HEAD_H, None, Look::Title, name, count.to_string().into(), "".into());
        }
    }

    /// Ends the card. One with a great deal on it is as wide as several, and
    /// is read down one column and then the next.
    fn end(&mut self) {
        let named = usize::from(self.rows.get(self.from).is_some_and(|r| r.look == Look::Title));
        let top = self.rows.get(self.from + named).map_or(self.y, |r| r.y);
        self.end_over((((self.y - top) / (LARGE as f32 * ROW)).ceil() as usize).clamp(1, self.cols));
    }

    /// Ends the card, leaving a column beside it: one as wide as the page
    /// would have to go under everything else.
    fn end_beside(&mut self) {
        let cols = self.cols;
        self.cols = if cols > 2 { cols - 1 } else { cols };
        self.end();
        self.cols = cols;
    }

    /// Ends the card, as wide as so many columns.
    fn end_over(&mut self, span: usize) {
        let (from, to) = (self.from, self.rows.len());
        let named = usize::from(self.rows.get(from).is_some_and(|r| r.look == Look::Title));
        let top = self.rows.get(from + named).map_or(self.y, |r| r.y);
        let each = (self.y - top) / span as f32;
        let (mut col, mut start, mut low) = (0, top, top);
        for row in &mut self.rows[from + named..to] {
            // What belongs to the row over it stays with it.
            let own = !matches!(row.look, Look::Sym | Look::Text { .. });
            if own && col + 1 < span && row.y - start + row.h * 0.5 > each {
                col += 1;
                start = row.y;
            }
            row.y += top - start;
            row.x += col as f32 * (self.width + GAP);
            low = low.max(row.y + row.h);
        }
        self.cards.push(Card { rows: from..to, h: low.max(if span == 1 { self.y } else { 0.0 }) + PAD, span });
    }

    /// Puts each card where there is room for it highest up.
    fn flow(mut self) -> Sheet {
        let mut lows = vec![0.0f32; self.cols];
        let mut cards = Vec::new();
        for card in &self.cards {
            let low = |at: usize| lows[at..at + card.span].iter().copied().fold(0.0, f32::max);
            let at = (0..=self.cols - card.span).min_by(|&a, &b| low(a).total_cmp(&low(b))).unwrap_or(0);
            let y = low(at);
            let r = Rect { x: SIDE + at as f32 * (self.width + GAP), y: TOP + y, w: card.span as f32 * (self.width + GAP) - GAP, h: card.h };
            for row in &mut self.rows[card.rows.clone()] {
                row.x += r.x;
                row.y += r.y;
                if row.look == Look::Title {
                    row.w = r.w;
                }
            }
            lows[at..at + card.span].fill(y + card.h + GAP);
            cards.push(r);
        }
        let height = TOP + lows.iter().copied().fold(0.0, f32::max) + SIDE - GAP;
        Sheet { cards, rows: self.rows, height, ..Sheet::default() }
    }

    fn push(&mut self, h: f32, act: Option<Act>, look: Look, first: SharedString, second: SharedString, third: SharedString) {
        self.rows.push(Row { x: 0.0, y: self.y, w: self.width, h, act, look, first, second, third, said: None });
        self.y += h;
    }

    /// Things to press, side by side as long as there is room.
    fn buttons(&mut self, all: &[(&str, Act)], window: &mut Window) {
        if all.is_empty() {
            return;
        }
        self.y += 6.0;
        let mut x = LEFT;
        for &(label, act) in all {
            let label: SharedString = label.to_string().into();
            let w = self.pen.width(&label, Face::Plain, BODY, window) + 24.0;
            if x > LEFT && x + w > self.width - RIGHT {
                x = LEFT;
                self.y += BUTTON_H + 8.0;
            }
            self.rows.push(Row { x, y: self.y, w, h: BUTTON_H, act: Some(act), look: Look::Button, first: label, second: "".into(), third: "".into(), said: None });
            x += w + 8.0;
        }
        self.y += BUTTON_H + 6.0;
    }

    /// The name of one kind of thing found, with how many there are and how
    /// many of them are listed.
    fn label(&mut self, name: &str, all: usize, listed: usize) {
        let count = if all > listed { format!("{listed} of {}", crate::scene::commas(all as u64)) } else { all.to_string() };
        self.push(36.0, None, Look::Label, name.to_string().into(), count.into(), "".into());
    }

    /// How much room a name that starts `before` in has: as much as there is,
    /// or up to the column of what is said of it.
    fn name_room(&self, room: f32, before: f32) -> f32 {
        if self.at > 0.0 { room.min(self.at - 24.0) - before } else { room - before }
    }

    /// Something in the code, by its name, with where it is after it.
    fn placed(&mut self, act: Act, name: &str, place: &str, window: &mut Window) {
        let room = self.width - LEFT - RIGHT - 16.0;
        let own = self.pen.width(&name.to_string().into(), Face::Plain, BODY, window);
        let place = self.pen.fit_end(place, Face::Plain, SMALL, (room - own).max(room * 0.3), window);
        let left = room - self.pen.width(&place, Face::Plain, SMALL, window);
        let name = self.pen.fit_end(name, Face::Plain, BODY, left, window);
        self.push(ROW, Some(act), Look::Place { chosen: false, indent: LEFT }, name, place, "".into());
    }

    fn text(&mut self, text: &str, small: bool, window: &mut Window) {
        let size = if small { SMALL } else { BODY };
        self.y += 4.0;
        for line in self.pen.wrap(text, Face::Plain, size, self.width - LEFT - RIGHT, window) {
            self.push(size.line, None, Look::Text { small, indent: LEFT }, line, "".into(), "".into());
        }
        self.y += 4.0;
    }

    /// Small text set in under a row.
    fn set_in(&mut self, text: &str, indent: f32, window: &mut Window) {
        for line in self.pen.wrap(text, Face::Plain, SMALL, self.width - indent - RIGHT, window) {
            let line = self.pen.fit(&line, Face::Plain, SMALL, self.width - indent - RIGHT, window);
            self.push(SMALL.line, None, Look::Text { small: true, indent }, line, "".into(), "".into());
        }
        self.y += 4.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cards_go_where_there_is_room_and_a_long_one_is_folded_into_columns() {
        let pen = Pen::new();
        let mut list = List::new(&pen, 270.0, 3);
        for rows in [10, LARGE + 10, 2, 5] {
            (list.from, list.y) = (list.rows.len(), PAD);
            for _ in 0..rows {
                list.push(ROW, None, Look::Table { at: 0.0 }, "".into(), "".into(), "".into());
            }
            list.end();
        }
        let sheet = list.flow();
        // The second is two columns wide, and the last two go under the first.
        assert_eq!(sheet.cards.iter().map(|c| (c.x, c.w)).collect::<Vec<_>>(), vec![(16.0, 270.0), (296.0, 550.0), (16.0, 270.0), (16.0, 270.0)]);
        assert!(sheet.cards[2].y > sheet.cards[0].y && sheet.cards[3].y > sheet.cards[2].y);
        // Every row is on the card it was put on, and none lies over another.
        let long = &sheet.rows[10..10 + LARGE + 10];
        assert!(long.iter().all(|r| r.x >= 296.0 && r.x + r.w <= 846.0 && r.y + r.h <= sheet.cards[1].y + sheet.cards[1].h));
        assert_eq!(long.iter().filter(|r| r.x == 296.0).count(), 17);
        for (n, a) in long.iter().enumerate() {
            assert!(long[n + 1..].iter().all(|b| a.x != b.x || a.y + a.h <= b.y));
        }
    }

    fn flow(kind: Boundary, lib: &str) -> Flow {
        Flow { hops: Vec::new(), boundaries: vec![(kind, lib.to_string(), 1)], tables: Vec::new(), name_matched: 0 }
    }

    #[test]
    fn names_that_begin_alike_are_told_apart() {
        let both = ["getByUidWithAttendeesAndUserAndEvent", "getByUidWithAttendeesWithBookingSeatAndUserAndEvent", "getRecurringByUid"];
        let of = |n: usize| super::parted(both[n], both.iter().copied());
        assert_eq!((of(0), of(1), of(2)), (Some("AndUserAndEvent"), Some("WithBookingSeatAndUserAndEvent"), None));
        assert_eq!(super::parted("", ["a"].into_iter()), None);
    }

    #[test]
    fn each_kind_of_boundary_gets_a_place_before_any_gets_two() {
        let found = vec![
            flow(Boundary::Filesystem, "std::fs"),
            flow(Boundary::Filesystem, "std::fs"),
            flow(Boundary::Filesystem, "std::fs"),
            flow(Boundary::Network, "reqwest"),
            flow(Boundary::Filesystem, "std::fs"),
            flow(Boundary::Process, "std::process::Command"),
        ];
        let kept: Vec<String> = varied(found, 4).iter().map(|f| touches(f).0).collect();
        // One of each, then a second for files; in the order the index ranked them.
        assert_eq!(kept, vec!["uses files on disk (std::fs)", "uses files on disk (std::fs)", "calls the network (reqwest)", "runs another program (std::process::Command)"]);
    }

    #[test]
    fn paths_that_come_to_the_same_are_put_together() {
        let named = ["a", "b", "a", "c", "b"].map(|s| (s.to_string(), false));
        assert_eq!(alike(&named), [("a", vec![0, 2]), ("b", vec![1, 4]), ("c", vec![3])]);
    }

    #[test]
    fn routes_are_grouped_by_how_they_start() {
        let mut paths: Vec<String> = (0..20).map(|n| format!("/v2/bookings/{n}")).collect();
        paths.extend((0..20).map(|n| format!("/v2/teams/:id/{n}")));
        paths.extend(["/v2/me", "/login", "/settings/a", "/settings/b", "/settings/:id"].map(String::from));
        let given: Vec<(usize, &str)> = paths.iter().enumerate().map(|(i, p)| (i, p.as_str())).collect();
        let groups = group_routes(&given);
        let named: Vec<(&str, usize)> = groups.iter().map(|g| (g.name.as_str(), g.items.len())).collect();
        assert_eq!(named, vec![("/v2/bookings", 20), ("/v2/teams", 20), ("/settings", 3), ("Other routes", 2)]);
        // Every route is listed once.
        let mut all: Vec<usize> = groups.iter().flat_map(|g| g.items.clone()).collect();
        all.sort_unstable();
        assert_eq!(all, (0..paths.len()).collect::<Vec<_>>());
        // Those that begin with a value are together by that.
        let values: Vec<(usize, &str)> = ["/{lang}/{version}/", "/{lang}/{version}/search/", "/{lang}/{version}/{url}/", "/about"].into_iter().enumerate().collect();
        assert_eq!(group_routes(&values).iter().map(|g| (g.name.as_str(), g.items.len())).collect::<Vec<_>>(), vec![("/{lang}", 3), ("Other routes", 1)]);
        // A handful is not divided at all.
        assert_eq!(group_routes(&given[41..43]).iter().map(|g| g.name.as_str()).collect::<Vec<_>>(), vec!["All routes"]);
    }

    #[test]
    fn a_start_out_of_the_settings_is_a_start_like_any_other() {
        let paths = ["/{settings.API_V1_STR}/users/", "/{settings.API_V1_STR}/users/{user_id}", "/{settings.API_V1_STR}/users/me", "/{id}/a", "/{id}/b", "/{id}/c"];
        let given: Vec<(usize, &str)> = paths.into_iter().enumerate().collect();
        let groups = group_routes(&given);
        assert_eq!(groups.iter().map(|g| (g.name.as_str(), g.items.len())).collect::<Vec<_>>(), [("/{id}", 3), ("/{settings.API_V1_STR}/users", 3)]);
        assert_eq!(own_part(paths[1], &groups[1].prefix), "/{user_id}");
        assert_eq!(own_part("/me", "/me"), "/");
    }

    #[test]
    fn what_a_path_ends_in_is_said_a_line_for_each_thing() {
        let table = |name: &str, access: u8| recon_core::query::Touch { name: name.into(), access, line: 1 };
        let mut f = flow(Boundary::Database, "sqlite3");
        f.boundaries.push((Boundary::Filesystem, "std::fs".into(), 2));
        f.tables = vec![table("master", READS), table("meta", READS | WRITES)];
        assert_eq!(endings(&f), [("Reads and writes meta".to_string(), true), ("Reads master".to_string(), false), ("Uses files on disk (std::fs)".to_string(), false)]);
        f.tables.extend([table("a", READS), table("b", READS), table("c", READS)]);
        assert_eq!(endings(&f)[3], ("And 2 more tables".to_string(), false));
        assert_eq!(ends_said(&[f]), ("Writes meta, reads master, a and 2 more tables, uses files on disk".to_string(), "Writes meta".len()));
        assert_eq!(ends_said(&[flow(Boundary::Response, "")]), (String::new(), 0));
    }

    #[test]
    fn a_version_is_read_out_of_a_name() {
        assert_eq!(version("BookingsController_2024_08_13::cancel").as_deref(), Some("2024-08"));
        assert_eq!(version("BookingsController::cancel"), None);
    }

    #[test]
    fn a_route_is_split_into_its_method_and_path() {
        assert_eq!(verb_of("GET /items/{id}"), ("GET", "/items/{id}"));
        assert_eq!(verb_of("/settings/teams"), ("Page", "/settings/teams"));
    }
}
