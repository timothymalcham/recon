//! The sidebar: the routes and programs the code is entered by, the database
//! tables it touches, and what has changed, a tab for each, with one box that
//! finds any of them. Everything listed here comes from the index.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gpui::{App, SharedString, Window};
use recon_ai::cards::{Domain, Suggested};
use recon_core::changes::Status;
use recon_core::model::{READS, WRITES};
use recon_core::project::EntryKind;
use recon_core::query::{EntryPoint, Flow, Hit, Table, TableReach, tables_said};
use recon_core::resolve::boundary::Boundary;

use crate::changed::{Loaded, Since};
use crate::geom::Rect;
use crate::pen::{BODY, Face, Pen, SMALL, TITLE};
use crate::surface::{clipped, cross, dot, raise, round, rule, scrollbar, strokes, well};
use crate::theme::*;

pub const RAIL_W: f32 = 248.0;
/// The name of the repository, the box to find things in and the tabs.
const HEAD_H: f32 = 108.0;
/// The line at the foot that says what an orange dot is.
const FOOT_H: f32 = 30.0;
/// Rows are set in from the edges by this much, and what is in them by more.
const INSET: f32 = 6.0;
const LEFT: f32 = 14.0;
const RIGHT: f32 = 14.0;
/// The column a route's method is in.
const VERB: f32 = 46.0;
const ROW: f32 = 24.0;
/// How many of what a search finds are listed, of each kind.
const FOUND: usize = 40;
/// How many of a changed file's functions and types are listed.
const MOST_SYMS: usize = 40;
/// How many paths are worked out from one start.
pub const MAX_FLOWS: usize = 12;
/// A group of routes larger than this is divided by the next part of the path.
const LARGE: usize = 24;
/// Routes that share a start with fewer than this many others are listed together.
const FEW: usize = 3;

/// What a click in the sidebar, or on a part of the window that acts for it, asks for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Act {
    Tab(Tab),
    /// List what is in the nth group, or fold it away.
    Group(usize),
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
    /// Compare with the next thing there is to compare with.
    Since,
    /// List what is different in the nth changed file, and show it on the map.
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
    /// Go back to the list of tables.
    AllTables,
    /// Play the way from the nth listed entry point to the chosen table.
    TableWay(usize),
    /// Read the nth function that touches the chosen table.
    TableCode(usize),
    /// Empty the box to find things in.
    ClearFind,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Tab {
    /// Routes and programs.
    #[default]
    Entries,
    Tables,
    Changes,
}

#[derive(Clone, Copy, PartialEq)]
enum Look {
    Head { open: bool },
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
    TableHeads,
    Table,
    Back,
    Name,
    /// Running text, small or not.
    Text { small: bool, indent: f32 },
    Link,
    File { open: bool },
    Sym,
}

struct Row {
    y: f32,
    h: f32,
    act: Option<Act>,
    look: Look,
    first: SharedString,
    second: SharedString,
    third: SharedString,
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
    groups: Vec<Group>,
    /// The headings that are open, by name.
    open: HashSet<String>,
    /// The entry points from which something in a database can be changed,
    /// each by its name and file.
    writers: HashSet<(String, String)>,
    scroll: f32,
    height: f32,
    hover: Option<Spot>,
    rows: Vec<Row>,
    stale: bool,
    /// Bring what is chosen into view at the next paint.
    seek: bool,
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
    /// What is typed in the box at the top, and whether it has the keyboard.
    pub find: crate::chat::Input,
    pub finding: bool,
    /// Functions whose names match what is typed.
    pub found: Vec<Hit>,
    /// Entries from here on are functions the reader picked to start from,
    /// not entry points the index found.
    picks_from: usize,
    /// What has changed, once it has been worked out. None where there is
    /// no git repository to compare with.
    pub changed: Option<Arc<Loaded>>,
    /// The changed file whose functions are listed, by its path.
    pub changed_open: Option<String>,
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

/// What the pointer can be on.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Spot {
    Row(usize),
    Tab(Tab),
}

const KINDS: [(EntryKind, &str); 3] = [(EntryKind::Binary, "Programs"), (EntryKind::Script, "Commands"), (EntryKind::Library, "Libraries")];

/// What a flow reaches, in a few words that follow an arrow: "writes
/// Booking", "calls the network (axios)". And whether it writes to a table.
pub fn touches(flow: &Flow) -> (String, bool) {
    let writes = flow.tables.iter().any(|t| t.access & WRITES != 0);
    let mut parts: Vec<String> = Vec::new();
    for (kind, lib, _) in &flow.boundaries {
        let said = match kind {
            Boundary::Database if !flow.tables.is_empty() => tables_said(&flow.tables, 2),
            Boundary::Database => format!("uses a database ({lib})"),
            Boundary::Network => format!("calls the network ({lib})"),
            Boundary::Filesystem => format!("uses files ({lib})"),
            Boundary::Queue => format!("uses a queue ({lib})"),
            Boundary::Process => format!("runs another program ({lib})"),
            Boundary::Response => "sends the reply".to_string(),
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

/// A route's method, if its name has one, and its path.
fn verb_of(name: &str) -> (&str, &str) {
    match name.split_once(' ') {
        Some((verb, path)) if verb.chars().all(|c| c.is_ascii_uppercase()) => (verb, path),
        _ => ("Page", name),
    }
}

/// Divides routes by how their paths start. A start many share is divided
/// again by what follows it, and the odd ones out are listed together.
pub fn group_routes(paths: &[(usize, &str)]) -> Vec<Group> {
    fn next<'a>(path: &'a str, prefix: &str) -> Option<&'a str> {
        let rest = path.strip_prefix(prefix)?.strip_prefix('/')?;
        let part = rest.split('/').next()?;
        // A part that stands for a value says nothing of where the route belongs.
        (!part.is_empty() && !part.starts_with([':', '[', '{', '<', '*'])).then_some(part)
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
            } else if of.len() > LARGE {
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
        let shown = groups.len();
        for (kind, name) in KINDS {
            let items: Vec<usize> = (0..entries.len()).filter(|&i| entries[i].kind == kind).collect();
            if !items.is_empty() {
                groups.push(Group { name: name.into(), prefix: String::new(), items });
            }
        }
        // The first time, the first heading is open, so that there is something to click.
        if self.groups.is_empty()
            && let Some(first) = groups.first()
        {
            self.open.insert(first.name.clone());
        }
        // With no routes, what programs there are is what the tab is for.
        if shown == 0 && self.groups.is_empty() {
            self.open.extend(groups.iter().filter(|g| g.items.len() <= 12).map(|g| g.name.clone()));
        }
        self.groups = groups;
        self.picks_from = entries.len();
        self.entries = entries;
        self.chosen = None;
        self.flows.clear();
        self.flow = None;
        self.step = 0;
        self.stale = true;
    }

    fn has_routes(&self) -> bool {
        self.entries.iter().any(|e| e.kind == EntryKind::Route)
    }

    /// Takes the entry points from which a database can be written to.
    pub fn set_writers(&mut self, writers: HashSet<(String, String)>) {
        self.writers = writers;
        self.stale = true;
    }

    fn writes(&self, e: &EntryPoint) -> bool {
        // Asked for every row that is built, so without a copy where there is nothing to find.
        !self.writers.is_empty() && self.writers.contains(&(e.name.clone(), e.path.clone()))
    }

    pub fn set_tab(&mut self, tab: Tab) {
        if self.tab != tab {
            self.tab = tab;
            self.scroll = 0.0;
        }
        self.stale = true;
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
        self.stale = true;
    }

    /// Whether there is anything to show for what has changed.
    pub fn any_changed(&self) -> bool {
        self.changed.as_ref().is_some_and(|c| !c.changes.files.is_empty())
    }

    pub fn open_changed(&mut self, path: Option<String>) {
        self.changed_open = path;
        self.stale = true;
    }

    pub fn set_ran(&mut self, ran: Option<(String, String)>) {
        self.ran = ran;
        self.stale = true;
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
        self.stale = true;
    }

    /// Lists what comes to a table, or with None goes back to the list of them.
    pub fn open_table(&mut self, table: Option<usize>, reach: TableReach) {
        if self.table != table {
            self.scroll = 0.0;
        }
        self.table = table;
        self.reach = reach;
        self.stale = true;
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
        self.stale = true;
    }

    /// Whether this entry point's way to the table is the one on the map.
    pub fn comes(&self, e: &EntryPoint) -> bool {
        self.came.as_ref().is_some_and(|(entry, path)| *entry == e.name && *path == e.path)
    }

    pub fn set_told(&mut self, told: Option<String>, asking: bool) {
        (self.told, self.asking_told) = (told, asking);
        self.stale = true;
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
        self.stale = true;
        self.entries.len() - 1
    }

    pub fn set_finding(&mut self, on: bool) {
        self.finding = on;
    }

    /// What is typed has changed: these are the functions it finds.
    pub fn set_found(&mut self, found: Vec<Hit>) {
        self.found = found;
        self.scroll = 0.0;
        self.stale = true;
    }

    pub fn clear_find(&mut self) {
        self.find.take();
        self.found.clear();
        self.finding = false;
        self.stale = true;
        self.scroll = 0.0;
    }

    /// What Return picks while finding: the first thing listed.
    pub fn first_found(&self) -> Option<Act> {
        self.rows.iter().find_map(|r| r.act)
    }

    pub fn find_entry(&self, name: &str) -> Option<usize> {
        self.entries.iter().position(|e| e.name == name || e.path == name)
    }

    pub fn choose(&mut self, entry: Option<usize>, flows: Vec<Flow>) {
        self.chosen = entry;
        self.flows = flows;
        self.flow = None;
        self.step = 0;
        self.stale = true;
        // What is chosen is listed, wherever it was chosen from.
        if let Some(group) = entry.and_then(|e| self.groups.iter().find(|g| g.items.contains(&e))) {
            self.open.insert(group.name.clone());
            self.seek = true;
        }
    }

    pub fn set_flow(&mut self, flow: Option<usize>) {
        self.flow = flow;
        self.step = 0;
        self.stale = true;
    }

    pub fn current_flow(&self) -> Option<&Flow> {
        self.flows.get(self.flow?)
    }

    pub fn set_step(&mut self, step: usize) {
        self.step = step;
    }

    // ---- what is listed ----------------------------------------------------------

    fn build(&mut self, pen: &Pen, width: f32, window: &mut Window) {
        self.stale = false;
        let mut list = List { rows: Vec::new(), y: 2.0, width, pen };
        let wanted = self.find.text.trim().to_lowercase();
        if !wanted.is_empty() {
            self.list_found(&wanted, &mut list, window);
        } else {
            match self.tab {
                Tab::Entries => self.list_entries(&mut list, window),
                Tab::Tables if self.table.is_some() => self.list_table(&mut list, window),
                Tab::Tables => self.list_tables(&mut list, window),
                Tab::Changes => self.list_changes(&mut list, window),
            }
        }
        self.height = list.y + 12.0;
        self.rows = list.rows;
    }

    fn list_found(&self, wanted: &str, list: &mut List, window: &mut Window) {
        let named: Vec<usize> = (0..self.entries.len()).filter(|&i| self.entries[i].name.to_lowercase().contains(wanted)).collect();
        // A file's path finds what is entered there too, after what is called that.
        let placed = (0..self.entries.len()).filter(|&i| !named.contains(&i) && self.entries[i].path.to_lowercase().contains(wanted));
        let entries: Vec<usize> = named.iter().copied().chain(placed).collect();
        if !entries.is_empty() {
            list.label(if self.has_routes() { "Routes and programs" } else { "Programs" }, entries.len());
            for &i in entries.iter().take(FOUND) {
                self.entry_row(i, "", LEFT, Act::Entry(i), false, list, window);
            }
        }
        let tables: Vec<usize> = (0..self.tables.len()).filter(|&t| self.tables[t].name.to_lowercase().contains(wanted)).collect();
        if !tables.is_empty() {
            list.label("Tables, reads and writes", tables.len());
            for &t in tables.iter().take(FOUND) {
                self.table_row(t, list, window);
            }
        }
        if !self.found.is_empty() {
            list.label("Functions", self.found.len());
            for (n, hit) in self.found.iter().enumerate() {
                let room = list.width - LEFT - RIGHT;
                let file = hit.path.rsplit('/').next().unwrap_or("");
                let place = list.pen.fit_end(file, Face::Plain, SMALL, room * 0.5, window);
                let left = room - list.pen.width(&place, Face::Plain, SMALL, window) - 8.0;
                list.push(ROW, Some(Act::Pick(n)), Look::Place { chosen: false, indent: LEFT }, list.pen.fit(&hit.name, Face::Plain, BODY, left, window), place, "".into());
            }
        }
        if list.rows.is_empty() {
            list.text("No route, table or function matches.", false, window);
        }
    }

    /// One entry point. `prefix` is what the heading over it has said already.
    #[allow(clippy::too_many_arguments)]
    fn entry_row(&self, i: usize, prefix: &str, indent: f32, act: Act, chosen: bool, list: &mut List, window: &mut Window) {
        let e = &self.entries[i];
        let writes = self.writes(e);
        let room = list.width - RIGHT - if writes { 14.0 } else { 0.0 };
        if e.kind != EntryKind::Route {
            let name = list.pen.fit_end(&e.name, Face::Plain, BODY, room - indent, window);
            list.push(ROW, Some(act), Look::Place { chosen, indent }, name, "".into(), "".into());
            return;
        }
        let (verb, path) = verb_of(&e.name);
        let rest = path.strip_prefix(prefix).unwrap_or(path);
        let told = list.pen.fit(&self.told(i), Face::Plain, SMALL, 60.0, window);
        let told_w = if told.is_empty() { 0.0 } else { list.pen.width(&told, Face::Plain, SMALL, window) + 8.0 };
        let name = list.pen.fit_middle(if rest.is_empty() { "/" } else { rest }, Face::Plain, BODY, room - LEFT - VERB - told_w, window);
        list.push(ROW, Some(act), Look::Route { chosen, writes }, name, verb.to_string().into(), told);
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
            list.label("Picked functions", picks.len());
            for i in picks {
                self.entry_row(i, "", LEFT, Act::Entry(i), self.chosen == Some(i), list, window);
                self.list_ways(i, 28.0, list, window);
            }
            list.y += 6.0;
        }
        if self.groups.is_empty() {
            list.text("No route, program, command or library was found in this folder.", false, window);
        }
        for (g, group) in self.groups.iter().enumerate() {
            let open = self.open.contains(&group.name);
            let name = list.pen.fit_end(&group.name, Face::Plain, BODY, list.width - 80.0, window);
            list.push(26.0, Some(Act::Group(g)), Look::Head { open }, name, group.items.len().to_string().into(), "".into());
            if !open {
                continue;
            }
            for &i in &group.items {
                let chosen = self.chosen == Some(i);
                self.entry_row(i, &group.prefix, 28.0, Act::Entry(i), chosen, list, window);
                self.list_ways(i, if self.entries[i].kind == EntryKind::Route { LEFT + VERB } else { 40.0 }, list, window);
            }
            list.y += 4.0;
        }
    }

    /// Under the chosen entry point: the other paths there are from it, or
    /// why there is none.
    fn list_ways(&self, i: usize, indent: f32, list: &mut List, window: &mut Window) {
        if self.chosen != Some(i) {
            return;
        }
        if self.flows.is_empty() {
            let why = match self.entries[i].kind {
                EntryKind::Library => "A library is entered wherever its callers choose, so there is no one path to follow.",
                _ => "No path from here to code that leaves the app was found.",
            };
            return list.set_in(why, indent, window);
        }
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
        let count = |n: usize| -> SharedString { if n == 0 { "\u{2013}".into() } else { n.to_string().into() } };
        let name = list.pen.fit(&table.name, Face::Plain, BODY, list.width - LEFT - RIGHT - 92.0, window);
        list.push(ROW, Some(Act::Table(t)), Look::Table, name, count(table.readers), count(table.writers));
    }

    fn list_tables(&self, list: &mut List, window: &mut Window) {
        if self.tables.is_empty() {
            return list.text("The code in this folder names no database table.", false, window);
        }
        list.push(26.0, None, Look::TableHeads, "Functions that touch it".into(), "Read".into(), "Write".into());
        for t in 0..self.tables.len() {
            self.table_row(t, list, window);
        }
    }

    fn list_table(&self, list: &mut List, window: &mut Window) {
        let Some(table) = self.table.and_then(|t| self.tables.get(t)) else { return };
        list.push(ROW, Some(Act::AllTables), Look::Back, "\u{2190} All tables".into(), "".into(), "".into());
        let count: SharedString = if table.users == 1 { "1 function".into() } else { format!("{} functions", table.users).into() };
        let room = list.width - LEFT - RIGHT - 10.0 - list.pen.width(&count, Face::Plain, SMALL, window);
        list.push(30.0, None, Look::Name, list.pen.fit(&table.name, Face::Strong, TITLE, room, window), count, "".into());
        let reach = &self.reach;
        let part = |writes: bool| reach.ways.iter().enumerate().filter(move |(_, w)| (w.access & WRITES != 0) == writes);
        for (writes, label) in [(true, "Write it"), (false, "Only read it")] {
            let these: Vec<usize> = part(writes).map(|(n, _)| n).collect();
            if these.is_empty() {
                continue;
            }
            list.label(label, these.len());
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
        }
        // With no way in to show, where the code touches it is what is left.
        if reach.ways.is_empty() {
            list.text("No route or program is known to reach it. These functions touch it:", false, window);
            for (access, label) in [(WRITES, "Write it"), (0, "Only read it")] {
                let these: Vec<usize> = (0..reach.touchers.len()).filter(|&n| reach.touchers[n].access & WRITES == access).collect();
                if these.is_empty() {
                    continue;
                }
                list.label(label, these.len());
                for n in these {
                    let name = list.pen.fit_end(&reach.touchers[n].name, Face::Plain, BODY, list.width - LEFT - RIGHT, window);
                    list.push(ROW, Some(Act::TableCode(n)), Look::Place { chosen: false, indent: LEFT }, name, "".into(), "".into());
                }
            }
        }
        if reach.maybe > 0 {
            list.y += 6.0;
            list.text(&format!("{} more may reach it, going by a name that matches.", reach.maybe), true, window);
        }
    }

    fn list_changes(&self, list: &mut List, window: &mut Window) {
        let Some(loaded) = &self.changed else {
            return list.text("There is no git history here to compare with.", false, window);
        };
        let changes = &loaded.changes;
        let other = loaded.choices.len() > 1;
        let switch: SharedString = if other { "Switch" } else { "" }.into();
        let room = list.width - LEFT - RIGHT;
        if changes.files.is_empty() {
            let said = match loaded.since {
                Since::Visit => "Nothing has changed since your last visit.",
                Since::Commit => "Nothing has changed since the last commit.",
                Since::Branch => "Nothing has changed since this branch began.",
            };
            list.text(said, false, window);
            if other {
                list.push(ROW, Some(Act::Since), Look::Link, "Compare with something else".into(), "".into(), "".into());
            }
            return;
        }
        let against = list.pen.fit(&loaded.said, Face::Plain, BODY, room - 46.0, window);
        list.push(26.0, other.then_some(Act::Since), Look::Link, against, switch, "".into());
        let files = if changes.files.len() == 1 { "1 file".to_string() } else { format!("{} files", changes.files.len()) };
        list.text(&format!("{files}. {}.", loaded.summary().trim_end_matches('.')), true, window);
        match &self.told {
            _ if self.asking_told => list.text("Reading the change\u{2026}", true, window),
            Some(told) => {
                list.y += 4.0;
                list.text(told, false, window);
                list.text("The model's reading of what is listed here.", true, window);
            }
            None => list.push(ROW, Some(Act::TellChanges), Look::Link, "Say what this comes to".into(), "".into(), "".into()),
        }
        // Where it is run from: the routes and programs that reach it.
        if !loaded.ran.is_empty() {
            list.label("Run the change", loaded.ran.len());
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
        } else if !changes.entries.is_empty() && changes.files.iter().any(|f| f.syms.iter().any(|s| s.sym.is_some())) {
            list.y += 4.0;
            list.text("No route or program is known to run it.", true, window);
        }
        list.label("Files", changes.files.len());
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
        if loaded.since == Since::Visit {
            list.y += 6.0;
            list.push(ROW, Some(Act::Seen), Look::Link, "Mark all of it as seen".into(), "".into(), "".into());
        }
    }

    // ---- the pointer ---------------------------------------------------------------

    /// Where the box to find things in is drawn.
    pub fn find_rect(&self, rail: &Rect) -> Rect {
        Rect { x: rail.x + 12.0, y: rail.y + 40.0, w: rail.w - 24.0, h: 28.0 }
    }

    fn tabs(&self, rail: &Rect) -> [(Tab, &'static str, Rect); 3] {
        let first = if self.has_routes() { "Routes" } else { "Programs" };
        let (x, y, w) = (rail.x + 12.0, rail.y + 76.0, rail.w - 24.0);
        let each = (w - 2.0) / 3.0;
        let at = |n: usize| Rect { x: x + 1.0 + each * n as f32, y: y + 1.0, w: each, h: 22.0 };
        [(Tab::Entries, first, at(0)), (Tab::Tables, "Tables", at(1)), (Tab::Changes, "Changes", at(2))]
    }

    fn body(&self, rail: &Rect) -> Rect {
        let foot = if self.legend() { FOOT_H } else { 0.0 };
        Rect { x: rail.x, y: rail.y + HEAD_H, w: rail.w, h: (rail.h - HEAD_H - foot).max(0.0) }
    }

    /// Whether anything listed has an orange dot that wants explaining.
    fn legend(&self) -> bool {
        self.rows.iter().any(|r| matches!(r.look, Look::Route { writes: true, .. } | Look::Way { writes: true, .. }))
    }

    fn spot(&self, rail: &Rect, x: f32, y: f32) -> Option<Spot> {
        if let Some((tab, ..)) = self.tabs(rail).iter().find(|(_, _, r)| r.contains(x, y)) {
            return Some(Spot::Tab(*tab));
        }
        let body = self.body(rail);
        if !body.contains(x, y) {
            return None;
        }
        let at = y - body.y + self.scroll;
        self.rows.iter().position(|r| r.act.is_some() && at >= r.y && at < r.y + r.h).map(Spot::Row)
    }

    /// Returns whether what is under the pointer changed.
    pub fn point(&mut self, rail: &Rect, x: f32, y: f32) -> bool {
        let hover = self.spot(rail, x, y);
        std::mem::replace(&mut self.hover, hover) != hover
    }

    pub fn click(&mut self, rail: &Rect, x: f32, y: f32) -> Option<Act> {
        let find = self.find_rect(rail);
        if find.contains(x, y) && x > find.x + find.w - 28.0 && !self.find.text.is_empty() {
            return Some(Act::ClearFind);
        }
        let act = match self.spot(rail, x, y)? {
            Spot::Tab(tab) => Act::Tab(tab),
            Spot::Row(n) => self.rows.get(n)?.act?,
        };
        if let Act::Group(g) = act
            && let Some(group) = self.groups.get(g)
        {
            if !self.open.remove(&group.name) {
                self.open.insert(group.name.clone());
            }
            self.stale = true;
        }
        Some(act)
    }

    pub fn scroll_by(&mut self, rail: &Rect, dy: f32) {
        let most = (self.height - self.body(rail).h).max(0.0);
        self.scroll = (self.scroll - dy).clamp(0.0, most);
    }

    // ---- drawing ---------------------------------------------------------------------

    /// Draws the sidebar. `title` and `said` are the repository's name and
    /// its size, or while the index is at work, what it is doing.
    pub fn paint(&mut self, pen: &Pen, rail: &Rect, title: &SharedString, said: &SharedString, window: &mut Window, cx: &mut App) {
        if rail.w < 1.0 {
            return;
        }
        if self.stale {
            self.build(pen, rail.w, window);
        }
        let body = self.body(rail);
        let most = (self.height - body.h).max(0.0);
        if std::mem::take(&mut self.seek)
            && let Some(row) = self.rows.iter().find(|r| matches!(r.look, Look::Route { chosen: true, .. } | Look::Place { chosen: true, .. }))
            && (row.y < self.scroll || row.y + row.h > self.scroll + body.h)
        {
            self.scroll = row.y - body.h * 0.3;
        }
        self.scroll = self.scroll.clamp(0.0, most);
        clipped(window, rail, |window| {
            raise(window, rail, L1, 0.0, 1.0);
            round(window, &Rect { x: rail.x + rail.w - 1.0, w: 1.0, ..*rail }, 0.0, col(LOW, 1.0));
            // The name, and how much there is of it.
            let said = pen.fit(said, Face::Plain, SMALL, rail.w * 0.62, window);
            let said_w = pen.width(&said, Face::Plain, SMALL, window);
            let name = pen.fit(title, Face::Strong, TITLE, rail.w - 24.0 - 8.0 - said_w, window);
            pen.text(&name, Face::Strong, rail.x + 12.0, rail.y + 10.0, TITLE, col(TEXT, 1.0), window, cx);
            pen.text_to(&said, Face::Plain, rail.x + rail.w - 12.0, rail.y + 14.0, SMALL, col(SOFT, 1.0), window, cx);
            self.paint_find(pen, &self.find_rect(rail), window, cx);
            // The tabs. While something is looked for, none of them is what is listed.
            let tabs = self.tabs(rail);
            let holder = Rect { x: tabs[0].2.x - 1.0, y: tabs[0].2.y - 1.0, w: rail.w - 24.0, h: 24.0 };
            well(window, &holder, 5.0);
            let searching = !self.find.text.trim().is_empty();
            for (tab, name, r) in tabs {
                let on = self.tab == tab && !searching;
                if on {
                    raise(window, &r, L3, 4.0, 1.0);
                }
                let name: SharedString = name.into();
                let w = pen.width(&name, Face::Plain, BODY, window);
                let ink = if on || self.hover == Some(Spot::Tab(tab)) { TEXT } else { SOFT };
                pen.text(&name, Face::Plain, r.x + (r.w - w) / 2.0, r.y + 2.0, BODY, col(ink, 1.0), window, cx);
            }
        });
        clipped(window, &body, |window| {
            for (n, row) in self.rows.iter().enumerate() {
                let y = body.y + row.y - self.scroll;
                if y + row.h < body.y || y > body.y + body.h {
                    continue;
                }
                self.paint_row(pen, row, self.hover == Some(Spot::Row(n)), body.x, y, body.w, window, cx);
            }
            scrollbar(window, &body, self.height, self.scroll);
        });
        if self.legend() {
            let y = rail.y + rail.h - FOOT_H;
            rule(window, rail.x, y, rail.w - 1.0, col(LOW, 1.0));
            rule(window, rail.x, y + 1.0, rail.w - 1.0, col(top_of(L1), 1.0));
            dot(window, rail.x + 17.0, y + 15.5, 6.0, col(crate::theme::WRITES_MARK, 1.0));
            pen.text(&"Writes data".into(), Face::Plain, rail.x + 26.0, y + 7.0, SMALL, col(SOFT, 1.0), window, cx);
        }
    }

    fn paint_find(&self, pen: &Pen, r: &Rect, window: &mut Window, cx: &mut App) {
        well(window, r, 6.0);
        if self.finding {
            crate::surface::ring(window, r, 6.0, 1.0);
        }
        let (gx, gy) = (r.x + 13.0, r.y + 13.0);
        window.paint_quad(gpui::quad(crate::surface::bounds(&Rect { x: gx - 4.5, y: gy - 4.5, w: 9.0, h: 9.0 }), gpui::px(4.5), gpui::transparent_black(), gpui::px(1.3), col(SOFT, 1.0), gpui::BorderStyle::Solid));
        strokes(window, 1.3, &[&[(gx + 3.3, gy + 3.3), (gx + 6.5, gy + 6.5)]], col(SOFT, 1.0));
        let (x, y) = (r.x + 26.0, r.y + 5.0);
        if self.find.text.is_empty() {
            if self.finding {
                round(window, &Rect { x, y: y + 1.0, w: 1.5, h: 16.0 }, 0.0, col(ACCENT, 1.0));
            }
            pen.text(&if self.entries.iter().any(|e| e.kind == EntryKind::Route) { "Find a route or table" } else { "Find a program or function" }.into(), Face::Plain, x + if self.finding { 3.0 } else { 0.0 }, y, BODY, col(SOFT, 1.0), window, cx);
            pen.text_to(&"\u{2318}F".into(), Face::Plain, r.x + r.w - 8.0, r.y + 6.0, SMALL, col(SOFT, 1.0), window, cx);
            return;
        }
        let room = Rect { x, y: r.y, w: r.w - 26.0 - 28.0, h: r.h };
        let before: SharedString = self.find.text[..self.find.cursor].to_string().into();
        let caret = pen.width(&before, Face::Plain, BODY, window);
        // Text longer than the box is slid along so that the caret shows.
        let slid = (caret - room.w + 2.0).max(0.0);
        clipped(window, &room, |window| {
            pen.text(&self.find.text.clone().into(), Face::Plain, x - slid, y, BODY, col(TEXT, 1.0), window, cx);
            if self.finding {
                round(window, &Rect { x: x + caret - slid, y: y + 1.0, w: 1.5, h: 16.0 }, 0.0, col(ACCENT, 1.0));
            }
        });
        cross(window, r.x + r.w - 14.0, r.y + 14.0, col(SOFT, 1.0));
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_row(&self, pen: &Pen, row: &Row, over: bool, x: f32, y: f32, w: f32, window: &mut Window, cx: &mut App) {
        let plate = Rect { x: x + INSET, y, w: w - INSET * 2.0, h: row.h };
        let chosen = matches!(row.look, Look::Route { chosen: true, .. } | Look::Place { chosen: true, .. });
        if chosen {
            raise(window, &plate, L3, 4.0, 1.0);
        } else if over && !matches!(row.look, Look::Back) {
            raise(window, &plate, L2, 4.0, 1.0);
        }
        // The line of text of a row, centred in its height.
        let (ty, sy) = (y + (row.h - BODY.line) / 2.0, y + (row.h - SMALL.line) / 2.0 + 0.5);
        let right = x + w - RIGHT;
        let (text, soft) = (col(TEXT, 1.0), col(SOFT, 1.0));
        match row.look {
            Look::Head { open } => {
                let (cx_, cy) = (x + 17.0, y + row.h / 2.0);
                let mark: &[(f32, f32)] = if open { &[(cx_ - 3.0, cy - 1.5), (cx_, cy + 1.5), (cx_ + 3.0, cy - 1.5)] } else { &[(cx_ - 1.5, cy - 3.0), (cx_ + 1.5, cy), (cx_ - 1.5, cy + 3.0)] };
                strokes(window, 1.2, &[mark], soft);
                pen.text(&row.first, Face::Plain, x + 28.0, ty, BODY, text, window, cx);
                pen.text_to(&row.second, Face::Plain, right, sy, SMALL, soft, window, cx);
            }
            Look::Label => {
                pen.text(&row.first, Face::Plain, x + LEFT, y + 10.0, SMALL, soft, window, cx);
                pen.text_to(&row.second, Face::Plain, right, y + 10.0, SMALL, soft, window, cx);
            }
            Look::Ways { indent } => {
                pen.text(&row.first, Face::Plain, x + indent, sy, SMALL, soft, window, cx);
                pen.text_to(&row.second, Face::Plain, right, sy, SMALL, soft, window, cx);
            }
            Look::Route { writes, .. } => {
                pen.text(&row.second, Face::Plain, x + LEFT, sy, SMALL, soft, window, cx);
                pen.text(&row.first, Face::Plain, x + LEFT + VERB, ty, BODY, text, window, cx);
                pen.text_to(&row.third, Face::Plain, if writes { right - 14.0 } else { right }, sy, SMALL, soft, window, cx);
                if writes {
                    dot(window, right - 3.0, y + row.h / 2.0, 6.0, col(crate::theme::WRITES_MARK, 1.0));
                }
            }
            Look::Place { indent, .. } => {
                pen.text(&row.first, Face::Plain, x + indent, ty, BODY, text, window, cx);
                pen.text_to(&row.second, Face::Plain, right, sy, SMALL, soft, window, cx);
            }
            Look::Way { chosen, writes, indent } => {
                if chosen {
                    round(window, &Rect { x: x + indent - 9.0, y: y + 5.0, w: 2.0, h: row.h - 10.0 }, 1.0, col(ACCENT, 1.0));
                }
                let w = pen.text(&row.first, Face::Plain, x + indent, ty, BODY, if chosen { text } else { soft }, window, cx);
                pen.text(&row.second, Face::Plain, x + indent + w + 8.0, sy, SMALL, soft, window, cx);
                if writes {
                    dot(window, right - 3.0, y + row.h / 2.0, 6.0, col(crate::theme::WRITES_MARK, 1.0));
                }
            }
            Look::TableHeads => {
                pen.text(&row.first, Face::Plain, x + LEFT, sy, SMALL, soft, window, cx);
                pen.text_to(&row.second, Face::Plain, right - 44.0, sy, SMALL, soft, window, cx);
                pen.text_to(&row.third, Face::Plain, right, sy, SMALL, soft, window, cx);
            }
            Look::Table => {
                pen.text(&row.first, Face::Plain, x + LEFT, ty, BODY, text, window, cx);
                pen.text_to(&row.second, Face::Plain, right - 44.0, sy, SMALL, soft, window, cx);
                let none = row.third.as_ref() == "\u{2013}";
                pen.text_to(&row.third, Face::Plain, right, sy, SMALL, if none { soft } else { col(crate::theme::WRITES, 1.0) }, window, cx);
            }
            Look::Back => {
                pen.text(&row.first, Face::Plain, x + LEFT, sy, SMALL, if over { text } else { soft }, window, cx);
            }
            Look::Name => {
                pen.text(&row.first, Face::Strong, x + LEFT, y, TITLE, text, window, cx);
                pen.text_to(&row.second, Face::Plain, right, y + 4.0, SMALL, soft, window, cx);
            }
            Look::Text { small, indent } => {
                let (size, ink) = if small { (SMALL, soft) } else { (BODY, text) };
                pen.text(&row.first, Face::Plain, x + indent, y, size, ink, window, cx);
            }
            Look::Link => {
                // What there is to press is underlined: the word at the end if there is one.
                let w = pen.text(&row.first, Face::Plain, x + LEFT, ty, BODY, text, window, cx);
                let line = if over { text } else { col(crate::theme::WIRE, 1.0) };
                if row.act.is_none() {
                    pen.text_to(&row.second, Face::Plain, right, sy, SMALL, soft, window, cx);
                } else if row.second.is_empty() {
                    rule(window, x + LEFT, ty + BODY.line - 1.0, w, line);
                } else {
                    let w = pen.text_to(&row.second, Face::Plain, right, sy, SMALL, if over { text } else { soft }, window, cx);
                    rule(window, right - w, sy + SMALL.line - 1.0, w, line);
                }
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

    /// The sidebar as text, for a script.
    pub fn describe(&self) -> Vec<String> {
        let mut out = vec![format!("guide: {} entry points, tab {:?}", self.picks_from.min(self.entries.len()), self.tab)];
        out.push(format!("  groups: {}", self.groups.iter().map(|g| format!("{}{} ({})", if self.open.contains(&g.name) { ">" } else { "" }, g.name, g.items.len())).collect::<Vec<_>>().join(", ")));
        let rows: Vec<String> = self.rows.iter().filter(|r| r.act.is_some()).take(14).map(|r| format!("{} {} {}", r.second, r.first, r.third).trim().to_string()).collect();
        out.push(format!("  listed: {} rows | {}", self.rows.len(), rows.join(" | ")));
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

/// The rows being put together, one under another.
struct List<'a> {
    rows: Vec<Row>,
    y: f32,
    width: f32,
    pen: &'a Pen,
}

impl List<'_> {
    fn push(&mut self, h: f32, act: Option<Act>, look: Look, first: SharedString, second: SharedString, third: SharedString) {
        self.rows.push(Row { y: self.y, h, act, look, first, second, third });
        self.y += h;
    }

    fn label(&mut self, name: &str, count: usize) {
        self.push(30.0, None, Look::Label, name.to_string().into(), count.to_string().into(), "".into());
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
        assert_eq!(kept, vec!["uses files (std::fs)", "uses files (std::fs)", "calls the network (reqwest)", "runs another program (std::process::Command)"]);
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
        // A handful is not divided at all.
        assert_eq!(group_routes(&given[41..43]).iter().map(|g| g.name.as_str()).collect::<Vec<_>>(), vec!["All routes"]);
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
