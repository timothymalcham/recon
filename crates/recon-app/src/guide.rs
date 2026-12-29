//! The rail down the left: where to start, where the program starts, the
//! paths from a chosen start to code that leaves the process, the steps of a
//! chosen path, and the domains the map is grouped into. Entry points and
//! paths come from the index, and so do the database tables, each with the
//! entry points that come to it. "Start here" and the domains are the model's,
//! asked for by the reader, shown as given and marked as such.

use std::sync::Arc;

use gpui::{App, Bounds, ContentMask, SharedString, Window, point, px, size};
use recon_ai::cards::{Domain, Suggested};
use recon_core::project::EntryKind;
use recon_core::model::{READS, WRITES};
use recon_core::query::{EntryPoint, Flow, Hit, Table, TableReach, tables_said};
use recon_core::resolve::boundary::Boundary;

use crate::changed::{Loaded, Since, tint};
use crate::geom::Rect;
use crate::pen::{Face, Pen};
use recon_core::changes::Status;
use crate::theme::*;

pub const RAIL_W: f32 = 276.0;
const HEADER_H: f32 = 66.0;
/// The box to find things in, under the header.
const FIND_H: f32 = 44.0;
const PAD: f32 = 18.0;
/// How many of a kind of entry point are listed before "Show all".
const FIRST: usize = 8;
/// How many entry points that run a change are listed before "Show all".
const FIRST_RAN: usize = 4;
/// How many tables, and how many of the entry points that come to one, are
/// listed before "Show all".
const FIRST_TABLES: usize = 5;
/// How many of the functions that touch a table are listed when no entry
/// point is known to come to it.
const MOST_TOUCHERS: usize = 8;
/// How many of a changed file's functions and types are listed.
const MOST_SYMS: usize = 18;
/// How many paths are worked out from one start.
pub const MAX_FLOWS: usize = 12;

/// What a click in the rail asks for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Act {
    Entry(usize),
    Flow(usize),
    Step(usize),
    /// Show every entry point of one kind.
    All(usize),
    /// Open the boxes the path passes through, to see it in more detail.
    Deeper,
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
    /// Show how the project was built, or go back to the map.
    Timeline,
    /// Compare with the next thing there is to compare with.
    Since,
    /// List what is different in the nth changed file, and show it on the map.
    Changed(usize),
    /// Read one changed function: the file, then the function in it.
    ChangedSym(usize, usize),
    /// Light what has changed on the map, or put the light away.
    LightChanges,
    /// List every changed file.
    AllChanged,
    /// Take everything as it is now for seen.
    Seen,
    /// Ask the model what the change comes to.
    TellChanges,
    /// Play the way from the nth entry point that runs the change to the
    /// nearest code that changed.
    Affected(usize),
    /// List every entry point that runs the change.
    AllAffected,
    /// List what comes to the nth database table, or put the list away.
    Table(usize),
    /// Play the way from the nth listed entry point to the chosen table.
    TableWay(usize),
    /// Read the nth function that touches the chosen table.
    TableCode(usize),
    /// Light the files that touch the chosen table again.
    LightTable,
    /// List every table, or only the first few again.
    AllTables,
    /// List every entry point that comes to the chosen table.
    AllTableWays,
}

#[derive(Clone, Copy)]
enum Look {
    Section,
    /// Something to click that asks for something.
    Link,
    /// A line of running text, set in from the left.
    Body { indent: f32, faint: bool },
    Lead { current: bool },
    Domain { chosen: bool, n: usize },
    Part,
    Group,
    Entry { chosen: bool },
    Flow { chosen: bool },
    Step { current: bool, guess: bool },
    Note,
    All,
    Deeper,
    /// What the code is compared with, and a way to another comparison.
    Switch,
    ChangedFile { status: Status, chosen: bool, code: bool },
    ChangedSym { status: Status },
    /// An entry point that runs the change.
    Ran { status: Status, chosen: bool },
    Table { chosen: bool },
    /// An entry point that comes to the chosen table.
    TableWay { writes: bool, chosen: bool },
}

struct Row {
    y: f32,
    h: f32,
    act: Option<Act>,
    look: Look,
    first: SharedString,
    second: SharedString,
}

#[derive(Default)]
pub struct Guide {
    pub entries: Vec<EntryPoint>,
    pub chosen: Option<usize>,
    pub flows: Vec<Flow>,
    pub flow: Option<usize>,
    /// The step of the chosen flow that is being read.
    pub step: usize,
    all: [bool; 4],
    /// The order the kinds are listed in, as indices into `KINDS`.
    order: [usize; 4],
    scroll: f32,
    height: f32,
    hover: Option<usize>,
    rows: Vec<Row>,
    stale: bool,
    /// Bring the current step into view at the next paint.
    follow: bool,
    /// The chosen path runs through boxes that could be opened.
    deeper: bool,
    /// What the model suggested reading first.
    pub start: Option<Suggested>,
    /// The suggestion last followed.
    pub lead: Option<usize>,
    asking_start: bool,
    /// The domains the model grouped the map into.
    pub domains: Vec<Domain>,
    /// The domain lit on the map.
    pub domain: Option<usize>,
    asking_domains: bool,
    /// The timeline in a few words, if one has been written, and whether
    /// it is what the window is showing.
    timeline: String,
    timeline_open: bool,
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
    changed_all: bool,
    /// What has changed is lit on the map.
    pub changed_lit: bool,
    /// The reader chose what to compare with: the section stays at the top
    /// even when that comes to nothing.
    pub changed_picked: bool,
    /// What the model said the change comes to.
    pub told: Option<String>,
    asking_told: bool,
    /// The entry point whose way to the change is on the map: its name and
    /// its file, since two packages may each have a route called `/`.
    pub ran: Option<(String, String)>,
    ran_all: bool,
    /// The database tables the code touches, most used first.
    pub tables: Vec<Table>,
    /// The table whose readers and writers are listed, and what they are.
    pub table: Option<usize>,
    pub reach: TableReach,
    /// The files that touch the chosen table are lit on the map.
    pub table_lit: bool,
    /// The entry point whose way to the table is on the map, as `ran`.
    came: Option<(String, String)>,
    tables_all: bool,
    ways_all: bool,
    /// Bring the chosen table into view at the next paint.
    seek_table: bool,
}

const KINDS: [(EntryKind, &str); 4] =
    [(EntryKind::Binary, "Programs"), (EntryKind::Route, "Routes"), (EntryKind::Script, "Commands"), (EntryKind::Library, "Libraries")];

/// What a flow reaches, in a few words: "Files · std::fs", or where the code
/// names its tables, "Database · reads User; writes Item".
pub fn touches(flow: &Flow) -> String {
    let parts: Vec<String> = flow
        .boundaries
        .iter()
        .map(|(kind, lib, _)| {
            let what = match kind {
                Boundary::Database => "Database",
                Boundary::Network => "Network",
                Boundary::Filesystem => "Files",
                Boundary::Queue => "Queue",
                Boundary::Process => "Another program",
                Boundary::Response => "Reply",
            };
            if *kind == Boundary::Database && !flow.tables.is_empty() {
                return format!("{what} \u{b7} {}", tables_said(&flow.tables, 3));
            }
            format!("{what} \u{b7} {lib}")
        })
        .collect();
    parts.join("  +  ")
}

/// An entry point's name in the room there is. A route keeps its method and
/// the end of its path, which say most.
fn entry_name(pen: &Pen, name: &str, kind: EntryKind, room: f32, window: &mut Window) -> SharedString {
    match name.split_once(' ').filter(|_| kind == EntryKind::Route) {
        Some((method, path)) => {
            let lead: SharedString = format!("{method} ").into();
            let taken = pen.width(&lead, Face::Plain, 12.0, window);
            format!("{lead}{}", pen.fit_end(path, Face::Plain, 12.0, room - taken, window)).into()
        }
        None => pen.fit_end(name, Face::Plain, 12.0, room, window),
    }
}

/// What is done to a table, in a word or two.
fn does(access: u8) -> &'static str {
    match (access & READS != 0, access & WRITES != 0) {
        (true, true) => "reads, writes",
        (true, false) => "reads",
        (false, true) => "writes",
        (false, false) => "uses",
    }
}

/// How many functions read a table and how many write it.
fn table_counts(t: &Table) -> String {
    let parts: Vec<String> = [(t.readers, "read"), (t.writers, "write")].iter().filter(|p| p.0 > 0).map(|(n, what)| format!("{n} {what}")).collect();
    if parts.is_empty() { format!("{} use", t.users) } else { parts.join(" \u{b7} ") }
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
    // What is kept is listed as the index ranked it: surest and shortest first.
    ranked.sort_by_key(|r| r.1);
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
            (!named(e), aside.iter().any(|a| path.contains(a)))
        });
        // The kind that holds the entry point named after the repository is listed first.
        self.order = [0, 1, 2, 3];
        self.order.sort_by_key(|&g| !entries.iter().any(|e| e.kind == KINDS[g].0 && e.kind != EntryKind::Library && named(e)));
        self.picks_from = entries.len();
        self.entries = entries;
        self.chosen = None;
        self.flows.clear();
        self.flow = None;
        self.step = 0;
        self.stale = true;
    }

    pub fn set_start(&mut self, start: Option<Suggested>) {
        if self.start != start {
            self.start = start;
            self.lead = None;
            self.stale = true;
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
        self.stale = true;
    }

    pub fn set_asking(&mut self, start: bool, domains: bool) {
        if (self.asking_start, self.asking_domains) != (start, domains) {
            (self.asking_start, self.asking_domains) = (start, domains);
            self.stale = true;
        }
    }

    /// What the rail says of the timeline: a few words on the one that is
    /// kept, or nothing, and whether it is up.
    pub fn set_timeline(&mut self, kept: String, open: bool) {
        if self.timeline != kept || self.timeline_open != open {
            (self.timeline, self.timeline_open) = (kept, open);
            self.stale = true;
        }
    }

    pub fn choose_domain(&mut self, domain: Option<usize>) {
        if self.domain != domain {
            self.domain = domain;
            self.stale = true;
        }
    }

    /// Takes a comparison. The file that was open stays open if it is still in it.
    pub fn set_changed(&mut self, changed: Option<Arc<Loaded>>) {
        if let Some(open) = &self.changed_open
            && !changed.as_ref().is_some_and(|c| c.file(open).is_some())
        {
            self.changed_open = None;
        }
        if changed.as_ref().is_none_or(|c| c.changes.files.is_empty()) {
            self.changed_lit = false;
        }
        self.changed = changed;
        self.stale = true;
    }

    pub fn open_changed(&mut self, path: Option<String>) {
        if self.changed_open != path {
            self.changed_open = path;
            self.stale = true;
        }
    }

    pub fn light_changed(&mut self, on: bool) {
        if self.changed_lit != on {
            self.changed_lit = on;
            self.stale = true;
        }
    }

    pub fn set_ran(&mut self, ran: Option<(String, String)>) {
        if self.ran != ran {
            self.ran = ran;
            self.stale = true;
        }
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

    /// Lists what comes to a table, or with None puts the list away.
    pub fn open_table(&mut self, table: Option<usize>, reach: TableReach) {
        if self.table != table {
            self.ways_all = false;
        }
        self.table = table;
        self.reach = reach;
        self.table_lit &= table.is_some();
        self.stale = true;
    }

    pub fn light_table(&mut self, on: bool) {
        if self.table_lit != on {
            self.table_lit = on;
            self.stale = true;
        }
    }

    /// The files that touch the chosen table: how many hold code that
    /// changes it, how many do not, and whether what some of those others do
    /// is not known.
    pub fn table_files(&self) -> (usize, usize, bool) {
        let mut files: std::collections::HashMap<&str, (bool, bool)> = std::collections::HashMap::new();
        for t in &self.reach.touchers {
            let file = files.entry(t.path.as_str()).or_default();
            file.0 |= t.access & WRITES != 0;
            file.1 |= t.access == 0;
        }
        let writes = files.values().filter(|f| f.0).count();
        (writes, files.len() - writes, files.values().any(|f| !f.0 && f.1))
    }

    /// The chosen table was picked by name and may be far down the rail.
    pub fn seek_table(&mut self) {
        self.seek_table = true;
    }

    /// The entry point whose way to the table is on the map, if one is.
    pub fn set_came(&mut self, came: Option<(String, String)>) {
        if self.came != came {
            self.came = came;
            self.stale = true;
        }
    }

    /// Whether a way to the chosen table is on the map.
    pub fn table_playing(&self) -> bool {
        self.came.is_some()
    }

    /// Whether this entry point's way to the table is the one on the map.
    pub fn comes(&self, e: &EntryPoint) -> bool {
        self.came.as_ref().is_some_and(|(entry, path)| *entry == e.name && *path == e.path)
    }

    /// The rows of "Tables", none where the code names no table. Each row's
    /// `y` is the gap above it.
    fn table_rows(&self, pen: &Pen, room: f32, window: &mut Window) -> Vec<Row> {
        let mut out: Vec<Row> = Vec::new();
        if self.tables.is_empty() {
            return out;
        }
        let mut add = |gap: f32, h: f32, act: Option<Act>, look: Look, first: SharedString, second: SharedString| out.push(Row { y: gap, h, act, look, first, second });
        add(0.0, 30.0, None, Look::Section, "TABLES".into(), self.tables.len().to_string().into());
        let short = self.tables.len() > FIRST_TABLES + 2;
        let limit = if self.tables_all || !short { self.tables.len() } else { FIRST_TABLES };
        for (t, table) in self.tables.iter().enumerate() {
            let chosen = self.table == Some(t);
            if t >= limit && !chosen {
                continue;
            }
            let count: SharedString = table_counts(table).into();
            let count_w = pen.width(&count, Face::Plain, 10.5, window);
            add(0.0, 25.0, Some(Act::Table(t)), Look::Table { chosen }, pen.fit(&table.name, Face::Plain, 12.5, room - 14.0 - count_w, window), count);
            if !chosen {
                continue;
            }
            let reach = &self.reach;
            let body = Look::Body { indent: 14.0, faint: false };
            let faint = Look::Body { indent: 14.0, faint: true };
            let touched = if table.users == 1 { "1 function touches it.".to_string() } else { format!("{} functions touch it.", table.users) };
            let said = if reach.ways.is_empty() {
                format!("{touched} No route or program is known to reach it.")
            } else {
                format!("{touched} {} {} it:", reach.said(), if reach.ways.len() == 1 { "reaches" } else { "reach" })
            };
            let mut gap = 4.0;
            for line in pen.wrap(&said, Face::Plain, 11.5, room - 18.0, window) {
                add(std::mem::take(&mut gap), 18.0, None, body, line, "".into());
            }
            if !self.table_lit {
                add(0.0, 22.0, Some(Act::LightTable), Look::Part, "Show it on the map".into(), "".into());
            }
            let ways = if self.ways_all || reach.ways.len() <= FIRST_TABLES + 1 { reach.ways.len() } else { FIRST_TABLES };
            for (n, w) in reach.ways.iter().enumerate() {
                let on = self.comes(&w.way.entry);
                if n >= ways && !on {
                    continue;
                }
                let does = does(w.access);
                let does_w = pen.width(&does.into(), Face::Plain, 10.0, window);
                let name = entry_name(pen, &w.way.entry.name, w.way.entry.kind, room - 26.0 - does_w, window);
                add(0.0, 22.0, Some(Act::TableWay(n)), Look::TableWay { writes: w.access & WRITES != 0, chosen: on }, name, does.into());
                let way: Vec<&str> = w.way.hops.iter().map(|h| h.name.as_str()).collect();
                add(0.0, 17.0, Some(Act::TableWay(n)), faint, pen.fit_end(&way.join(" \u{2192} "), Face::Plain, 11.0, room - 18.0, window), "".into());
            }
            if reach.ways.len() > ways {
                add(0.0, 24.0, Some(Act::AllTableWays), Look::Part, format!("Show all {}", reach.ways.len()).into(), "".into());
            }
            if reach.maybe > 0 {
                let said = format!("{} more may, going by a name that matches.", reach.maybe);
                for line in pen.wrap(&said, Face::Plain, 11.0, room - 18.0, window) {
                    add(2.0, 16.0, None, faint, line, "".into());
                }
            }
            // With no way in to show, where the code touches it is what is left.
            if reach.ways.is_empty() {
                for (n, by) in reach.touchers.iter().enumerate().take(MOST_TOUCHERS) {
                    let does = does(by.access);
                    let does_w = pen.width(&does.into(), Face::Plain, 10.0, window);
                    let name = pen.fit_end(&by.name, Face::Plain, 12.0, room - 26.0 - does_w, window);
                    add(0.0, 22.0, Some(Act::TableCode(n)), Look::TableWay { writes: by.access & WRITES != 0, chosen: false }, name, does.into());
                }
                if reach.touchers.len() > MOST_TOUCHERS {
                    add(0.0, 18.0, None, faint, format!("and {} more functions", reach.touchers.len() - MOST_TOUCHERS).into(), "".into());
                }
            }
            add(0.0, 6.0, None, faint, "".into(), "".into());
        }
        if short {
            let said = if self.tables_all { "Show fewer".to_string() } else { format!("Show all {}", self.tables.len()) };
            add(0.0, 24.0, Some(Act::AllTables), Look::All, said.into(), "".into());
        }
        out
    }

    pub fn set_told(&mut self, told: Option<String>, asking: bool) {
        if self.told != told || self.asking_told != asking {
            (self.told, self.asking_told) = (told, asking);
            self.stale = true;
        }
    }

    /// The rows of "What changed". Each row's `y` is the gap above it.
    fn changed_rows(&self, pen: &Pen, room: f32, window: &mut Window) -> Vec<Row> {
        let Some(loaded) = &self.changed else { return Vec::new() };
        let changes = &loaded.changes;
        let mut out: Vec<Row> = Vec::new();
        let mut add = |gap: f32, h: f32, act: Option<Act>, look: Look, first: SharedString, second: SharedString| out.push(Row { y: gap, h, act, look, first, second });
        let faint = Look::Body { indent: 2.0, faint: true };
        add(0.0, 30.0, None, Look::Section, "WHAT CHANGED".into(), loaded.since.short().into());
        let other = loaded.choices.len() > 1;
        add(0.0, 25.0, other.then_some(Act::Since), Look::Switch, pen.fit(&loaded.said, Face::Plain, 12.0, room - 52.0, window), if other { "switch" } else { "" }.into());
        if changes.files.is_empty() {
            add(0.0, 20.0, None, faint, "Nothing has changed.".into(), "".into());
            return out;
        }
        let files = if changes.files.len() == 1 { "1 file".to_string() } else { format!("{} files", changes.files.len()) };
        for line in pen.wrap(&format!("{files}. {}.", loaded.summary().trim_end_matches('.')), Face::Plain, 11.5, room - 4.0, window) {
            add(0.0, 17.0, None, Look::Body { indent: 2.0, faint: false }, line, "".into());
        }
        if !changes.routes.is_empty() {
            let more = changes.routes.len().saturating_sub(4);
            let named = changes.routes.iter().take(4).cloned().collect::<Vec<_>>().join(", ");
            let said = if more > 0 { format!("Routes: {named} and {more} more.") } else { format!("Routes: {named}.") };
            for line in pen.wrap(&said, Face::Plain, 11.5, room - 4.0, window).into_iter().take(4) {
                add(0.0, 17.0, None, Look::Body { indent: 2.0, faint: false }, pen.fit(&line, Face::Plain, 11.5, room - 4.0, window), "".into());
            }
        }
        // Where it is run from: the routes and programs that reach it.
        if !loaded.ran.is_empty() {
            let said = format!("{} {} it:", changes.affected_said(), if loaded.ran.len() == 1 { "runs" } else { "run" });
            let mut gap = 6.0;
            for line in pen.wrap(&said, Face::Plain, 11.5, room - 4.0, window) {
                add(std::mem::take(&mut gap), 18.0, None, Look::Body { indent: 2.0, faint: false }, line, "".into());
            }
            let limit = if self.ran_all || loaded.ran.len() <= FIRST_RAN + 1 { loaded.ran.len() } else { FIRST_RAN };
            for (n, &i) in loaded.ran.iter().enumerate() {
                let a = &changes.affected[i];
                let chosen = self.runs(a);
                if n >= limit && !chosen {
                    continue;
                }
                let name = entry_name(pen, &a.entry, a.kind, room - 66.0, window);
                add(0.0, 22.0, Some(Act::Affected(i)), Look::Ran { status: a.status, chosen }, name, a.status.label().into());
                let way: Vec<&str> = a.hops.iter().map(|h| h.name.as_str()).collect();
                let way = format!("{}{}", way.join(" \u{2192} "), if a.guess { "  \u{b7}  by name" } else { "" });
                add(0.0, 17.0, Some(Act::Affected(i)), Look::Body { indent: 14.0, faint: true }, pen.fit_end(&way, Face::Plain, 11.0, room - 18.0, window), "".into());
            }
            if loaded.ran.len() > limit {
                add(0.0, 24.0, Some(Act::AllAffected), Look::All, format!("Show all {}", loaded.ran.len()).into(), "".into());
            }
        } else if !changes.entries.is_empty() && changes.files.iter().any(|f| f.syms.iter().any(|s| s.sym.is_some())) {
            add(4.0, 18.0, None, faint, "No route or program is known to run it.".into(), "".into());
        }
        // What the model makes of it, when it has been asked.
        match &self.told {
            _ if self.asking_told => add(6.0, 22.0, None, faint, "Reading the change\u{2026}".into(), "".into()),
            Some(told) => {
                let mut gap = 6.0;
                for line in pen.wrap(told, Face::Plain, 11.5, room - 4.0, window).into_iter().take(14) {
                    let line = pen.fit(&line, Face::Plain, 11.5, room - 4.0, window);
                    add(std::mem::take(&mut gap), 17.0, None, Look::Body { indent: 2.0, faint: false }, line, "".into());
                }
                add(0.0, 18.0, None, faint, "The model's reading of the list below.".into(), "".into());
            }
            None => add(4.0, 25.0, Some(Act::TellChanges), Look::Link, "Say what this comes to".into(), "".into()),
        }
        add(0.0, 24.0, Some(Act::LightChanges), Look::All, if self.changed_lit { "Stop showing it on the map" } else { "Show it on the map" }.into(), "".into());
        let limit = if self.changed_all || loaded.order.len() <= FIRST + 2 { loaded.order.len() } else { FIRST };
        let mut gap = 4.0;
        for (n, &i) in loaded.order.iter().enumerate() {
            let f = &changes.files[i];
            let chosen = self.changed_open.as_deref() == Some(f.path.as_str());
            if n >= limit && !chosen {
                continue;
            }
            let count: SharedString = format!("+{} \u{2212}{}", f.added, f.removed).into();
            let count_w = pen.width(&count, Face::Plain, 10.5, window);
            // The end of a path says more than its start.
            let name = pen.fit_end(&f.path, Face::Plain, 12.0, room - 30.0 - count_w, window);
            add(std::mem::take(&mut gap), 25.0, f.code.then_some(Act::Changed(i)), Look::ChangedFile { status: f.status, chosen, code: f.code }, name, count);
            if !chosen {
                continue;
            }
            if let Some(was) = &f.was {
                add(0.0, 17.0, None, Look::Body { indent: 20.0, faint: true }, pen.fit_end(&format!("was {was}"), Face::Plain, 11.0, room - 24.0, window), "".into());
            }
            if f.rough {
                for line in pen.wrap("It was already being edited then, so this is everything since the commit.", Face::Plain, 11.0, room - 24.0, window) {
                    add(0.0, 16.0, None, Look::Body { indent: 20.0, faint: true }, line, "".into());
                }
            }
            if f.syms.is_empty() {
                let why = if f.status == Status::Removed { "The file is gone." } else { "No function or type in it is different." };
                add(0.0, 18.0, None, Look::Body { indent: 20.0, faint: true }, why.into(), "".into());
            }
            for (k, s) in f.syms.iter().enumerate().take(MOST_SYMS) {
                let act = (s.status != Status::Removed).then_some(Act::ChangedSym(i, k));
                let name = pen.fit(&format!("{} {}", s.kind.label(), s.name), Face::Plain, 11.5, room - 78.0, window);
                add(0.0, 22.0, act, Look::ChangedSym { status: s.status }, name, s.status.label().into());
                // Where its changed lines leave the process.
                if let Some((kind, lib, _)) = s.reaches.first() {
                    let reach = pen.fit(&format!("\u{2192} {} \u{00b7} {lib}", kind.label()), Face::Plain, 10.5, room - 40.0, window);
                    add(0.0, 16.0, act, Look::Body { indent: 34.0, faint: true }, reach, "".into());
                }
            }
            if f.syms.len() > MOST_SYMS {
                add(0.0, 18.0, None, Look::Body { indent: 20.0, faint: true }, format!("and {} more", f.syms.len() - MOST_SYMS).into(), "".into());
            }
            gap = 6.0;
        }
        if loaded.order.len() > limit {
            add(0.0, 26.0, Some(Act::AllChanged), Look::All, format!("Show all {}", loaded.order.len()).into(), "".into());
        }
        if loaded.since == Since::Visit {
            add(0.0, 26.0, Some(Act::Seen), Look::All, "Mark all of it as seen".into(), "".into());
        }
        out
    }

    /// Whether "What changed" goes above everything else. It does when it
    /// has something in it, or the reader has been choosing what to compare with.
    fn changed_first(&self) -> bool {
        self.changed.as_ref().is_some_and(|c| !c.changes.files.is_empty()) || self.changed_picked
    }

    pub fn set_lead(&mut self, lead: Option<usize>) {
        if self.lead != lead {
            self.lead = lead;
            self.stale = true;
        }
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
        if self.finding != on {
            self.finding = on;
            self.stale = true;
        }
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
    }

    /// Where the box to find things in is drawn.
    pub fn find_rect(&self, rail: &Rect) -> Rect {
        Rect { x: rail.x + PAD - 6.0, y: rail.y + HEADER_H + 8.0, w: rail.w - PAD * 2.0 + 12.0, h: FIND_H - 14.0 }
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
    }

    pub fn set_flow(&mut self, flow: Option<usize>) {
        self.flow = flow;
        self.step = 0;
        self.stale = true;
        self.follow = true;
    }

    pub fn current_flow(&self) -> Option<&Flow> {
        self.flows.get(self.flow?)
    }

    pub fn set_deeper(&mut self, deeper: bool) {
        if self.deeper != deeper {
            self.deeper = deeper;
            self.stale = true;
        }
    }

    pub fn set_step(&mut self, step: usize) {
        if self.step != step {
            self.step = step;
            self.stale = true;
            self.follow = true;
        }
    }

    fn build(&mut self, pen: &Pen, width: f32, window: &mut Window) {
        self.stale = false;
        self.rows.clear();
        let room = width - PAD * 2.0;
        let mut y = 10.0;
        let mut rows: Vec<Row> = Vec::new();
        let mut push = |h: f32, act: Option<Act>, look: Look, first: SharedString, second: SharedString, y: &mut f32| {
            rows.push(Row { y: *y, h, act, look, first, second });
            *y += h;
        };
        // While something is typed in the box, the rail lists what it finds.
        let wanted = self.find.text.trim().to_lowercase();
        if !wanted.is_empty() {
            let entries: Vec<usize> =
                (0..self.entries.len()).filter(|&i| self.entries[i].name.to_lowercase().contains(&wanted) || self.entries[i].path.to_lowercase().contains(&wanted)).collect();
            if !entries.is_empty() {
                push(30.0, None, Look::Section, "ENTRY POINTS".into(), entries.len().to_string().into(), &mut y);
            }
            for &i in entries.iter().take(12) {
                let e = &self.entries[i];
                let place = if e.line > 1 { format!("{}:{}", e.path, e.line) } else { e.path.clone() };
                push(42.0, Some(Act::Entry(i)), Look::Entry { chosen: false }, pen.fit(&e.name, Face::Strong, 13.0, room - 8.0, window), pen.fit_end(&place, Face::Plain, 11.0, room - 8.0, window), &mut y);
            }
            let tables: Vec<usize> = (0..self.tables.len()).filter(|&t| self.tables[t].name.to_lowercase().contains(&wanted)).collect();
            if !tables.is_empty() {
                y += 6.0;
                push(30.0, None, Look::Section, "TABLES".into(), tables.len().to_string().into(), &mut y);
            }
            for &t in tables.iter().take(6) {
                push(25.0, Some(Act::Table(t)), Look::Table { chosen: false }, pen.fit(&self.tables[t].name, Face::Plain, 12.5, room - 110.0, window), table_counts(&self.tables[t]).into(), &mut y);
            }
            if !self.found.is_empty() {
                y += 6.0;
                push(30.0, None, Look::Section, "FUNCTIONS".into(), "paths from".into(), &mut y);
            }
            for (n, hit) in self.found.iter().enumerate() {
                let place = format!("{}:{}", hit.path, hit.line);
                push(42.0, Some(Act::Pick(n)), Look::Entry { chosen: false }, pen.fit(&hit.name, Face::Strong, 13.0, room - 8.0, window), pen.fit_end(&place, Face::Plain, 11.0, room - 8.0, window), &mut y);
            }
            if entries.is_empty() && self.found.is_empty() && tables.is_empty() {
                y += 6.0;
                push(20.0, None, Look::Note, "Nothing by that name was found.".into(), "".into(), &mut y);
            }
            self.height = y + 16.0;
            self.rows = rows;
            return;
        }
        let changed = self.changed_rows(pen, room, window);
        let changed_first = self.changed_first();
        if changed_first {
            for row in &changed {
                y += row.y;
                push(row.h, row.act, row.look, row.first.clone(), row.second.clone(), &mut y);
            }
            if !changed.is_empty() {
                y += 8.0;
            }
        }
        // Where to start: the model's suggestion, once it has been asked for.
        push(30.0, None, Look::Section, "START HERE".into(), if self.start.is_some() { "suggested" } else { "" }.into(), &mut y);
        match &self.start {
            _ if self.asking_start => push(24.0, None, Look::Body { indent: 2.0, faint: true }, "Working out where to start\u{2026}".into(), "".into(), &mut y),
            None => {
                push(26.0, Some(Act::SuggestStart), Look::Link, "Suggest where to start".into(), "".into(), &mut y);
                for line in pen.wrap("Asks the model once, from the map and the entry points. The answer is kept.", Face::Plain, 11.0, room - 4.0, window) {
                    push(16.0, None, Look::Body { indent: 2.0, faint: true }, line, "".into(), &mut y);
                }
            }
            Some(start) => {
                for line in pen.wrap(&start.about.replace('`', ""), Face::Plain, 12.0, room - 4.0, window).into_iter().take(7) {
                    push(18.0, None, Look::Body { indent: 2.0, faint: false }, line, "".into(), &mut y);
                }
                y += 6.0;
                for (i, lead) in start.leads.iter().enumerate() {
                    let current = self.lead == Some(i);
                    let name = if lead.spot.entry { lead.spot.name.clone() } else { lead.spot.path.clone() };
                    push(25.0, Some(Act::Lead(i)), Look::Lead { current }, pen.fit(&name, Face::Strong, 12.5, room - 30.0, window), (i + 1).to_string().into(), &mut y);
                    for line in pen.wrap(&lead.why.replace('`', ""), Face::Plain, 11.5, room - 30.0, window).into_iter().take(4) {
                        // A path is one long word, which wrapping cannot break.
                        let line = pen.fit(&line, Face::Plain, 11.5, room - 30.0, window);
                        push(16.5, Some(Act::Lead(i)), Look::Body { indent: 24.0, faint: false }, line, "".into(), &mut y);
                    }
                    y += 7.0;
                }
                push(24.0, Some(Act::SuggestStart), Look::All, "Suggest again".into(), "".into(), &mut y);
            }
        }
        y += 8.0;
        // How it came to be: the history, read by git and told by the model.
        push(30.0, None, Look::Section, "TIMELINE".into(), if self.timeline.is_empty() { "" } else { "from git" }.into(), &mut y);
        push(26.0, Some(Act::Timeline), Look::Link, if self.timeline_open { "Back to the map" } else { "See how it was built" }.into(), "".into(), &mut y);
        let said = if self.timeline.is_empty() { "Git is read on this machine. The model is asked once, with a few dozen commit titles. The answer is kept." } else { self.timeline.as_str() };
        for line in pen.wrap(said, Face::Plain, 11.0, room - 4.0, window) {
            push(16.0, None, Look::Body { indent: 2.0, faint: true }, line, "".into(), &mut y);
        }
        y += 8.0;
        // The domains: the model's grouping of the map, always marked as its own.
        push(30.0, None, Look::Section, "DOMAINS".into(), if self.domains.is_empty() { "" } else { "inferred" }.into(), &mut y);
        if self.asking_domains {
            push(24.0, None, Look::Body { indent: 2.0, faint: true }, "Grouping the map\u{2026}".into(), "".into(), &mut y);
        } else if self.domains.is_empty() {
            push(26.0, Some(Act::SuggestDomains), Look::Link, "Group the map into domains".into(), "".into(), &mut y);
            for line in pen.wrap("Asks the model once to name the areas the code falls into. The answer is kept.", Face::Plain, 11.0, room - 4.0, window) {
                push(16.0, None, Look::Body { indent: 2.0, faint: true }, line, "".into(), &mut y);
            }
        } else {
            for (d, domain) in self.domains.iter().enumerate() {
                let chosen = self.domain == Some(d);
                let parts = if domain.parts.len() == 1 { "1 part".to_string() } else { format!("{} parts", domain.parts.len()) };
                push(27.0, Some(Act::Domain(d)), Look::Domain { chosen, n: d }, pen.fit(&domain.name, Face::Plain, 12.5, room - 86.0, window), parts.into(), &mut y);
                if !chosen {
                    continue;
                }
                for line in pen.wrap(&domain.about.replace('`', ""), Face::Plain, 11.5, room - 24.0, window).into_iter().take(5) {
                    push(16.5, None, Look::Body { indent: 20.0, faint: false }, line, "".into(), &mut y);
                }
                y += 4.0;
                for (p, part) in domain.parts.iter().enumerate() {
                    push(22.0, Some(Act::Part(d, p)), Look::Part, pen.fit(part, Face::Plain, 11.5, room - 26.0, window), "".into(), &mut y);
                }
                y += 6.0;
            }
            push(24.0, Some(Act::SuggestDomains), Look::All, "Group again".into(), "".into(), &mut y);
        }
        y += 8.0;
        let tables = self.table_rows(pen, room, window);
        for row in &tables {
            y += row.y;
            push(row.h, row.act, row.look, row.first.clone(), row.second.clone(), &mut y);
        }
        if !tables.is_empty() {
            y += 8.0;
        }
        push(30.0, None, Look::Section, "ENTRY POINTS".into(), "".into(), &mut y);
        if self.entries.is_empty() {
            for line in pen.wrap("No program, route, command or library root was found in this folder.", Face::Plain, 11.5, room, window) {
                push(17.0, None, Look::Note, line, "".into(), &mut y);
            }
        }
        // The functions the reader picked come first, as a group of their own.
        let picks_from = self.picks_from.min(self.entries.len());
        for group in std::iter::once(usize::MAX).chain(self.order) {
            let picked = group == usize::MAX;
            let (label, of_kind): (&str, Vec<usize>) = if picked {
                ("Picked functions", (picks_from..self.entries.len()).collect())
            } else {
                (KINDS[group].1, (0..picks_from).filter(|&i| self.entries[i].kind == KINDS[group].0).collect())
            };
            if of_kind.is_empty() {
                continue;
            }
            push(26.0, None, Look::Group, label.into(), of_kind.len().to_string().into(), &mut y);
            let limit = if picked || self.all[group] || of_kind.len() <= FIRST + 2 { of_kind.len() } else { FIRST };
            // The chosen one is listed even when its group is cut short.
            let listed = of_kind.iter().enumerate().filter(|(n, i)| *n < limit || self.chosen == Some(**i)).map(|(_, i)| *i);
            for i in listed {
                let e = &self.entries[i];
                let chosen = self.chosen == Some(i);
                let place = if e.line > 1 { format!("{}:{}", e.path, e.line) } else { e.path.clone() };
                push(
                    42.0,
                    Some(Act::Entry(i)),
                    Look::Entry { chosen },
                    pen.fit(&e.name, Face::Strong, 13.0, room - 8.0, window),
                    pen.fit_end(&place, Face::Plain, 11.0, room - 8.0, window),
                    &mut y,
                );
                if !chosen {
                    continue;
                }
                let inner = room - 22.0;
                if self.flows.is_empty() {
                    let why = match e.kind {
                        _ if picked => "No path from this function to files, the network, a database or another program could be followed.",
                        EntryKind::Library => "A library is entered wherever its callers choose, so there is no one path to follow from here.",
                        _ => "No path from here to files, the network, a database or another program could be followed.",
                    };
                    for line in pen.wrap(why, Face::Plain, 11.5, inner, window) {
                        push(17.0, None, Look::Note, line, "".into(), &mut y);
                    }
                    y += 8.0;
                }
                if !self.flows.is_empty() {
                    let said = match self.flows.len() {
                        1 => "1 path from here to the outside".to_string(),
                        n => format!("{n} paths from here to the outside"),
                    };
                    push(22.0, None, Look::Note, said.into(), "".into(), &mut y);
                }
                for (f, flow) in self.flows.iter().enumerate() {
                    let picked = self.flow == Some(f);
                    let end = flow.hops.last().map(|h| h.name.as_str()).unwrap_or("");
                    let steps = match (flow.hops.len(), flow.name_matched) {
                        (1, _) => "1 step".to_string(),
                        (n, 0) => format!("{n} steps"),
                        (n, g) => format!("{n} steps, {g} by name"),
                    };
                    push(
                        40.0,
                        Some(Act::Flow(f)),
                        Look::Flow { chosen: picked },
                        pen.fit(end, Face::Plain, 12.5, inner, window),
                        pen.fit(&format!("{}  \u{b7}  {steps}", touches(flow)), Face::Plain, 11.0, inner, window),
                        &mut y,
                    );
                    if !picked {
                        continue;
                    }
                    for (s, hop) in flow.hops.iter().enumerate() {
                        let guess = hop.prov >= recon_core::model::Prov::Heuristic as u8;
                        let name_room = inner - 34.0 - if guess { 52.0 } else { 0.0 };
                        push(
                            25.0,
                            Some(Act::Step(s)),
                            Look::Step { current: s == self.step, guess },
                            pen.fit(&hop.name, Face::Plain, 12.0, name_room, window),
                            (s + 1).to_string().into(),
                            &mut y,
                        );
                    }
                    if self.deeper {
                        push(26.0, Some(Act::Deeper), Look::Deeper, "Open the boxes on this path".into(), "".into(), &mut y);
                    }
                    y += 6.0;
                }
            }
            if of_kind.len() > limit {
                push(28.0, Some(Act::All(group)), Look::All, format!("Show all {}", of_kind.len()).into(), "".into(), &mut y);
            }
            y += 6.0;
        }
        if !changed_first {
            for row in &changed {
                y += row.y;
                push(row.h, row.act, row.look, row.first.clone(), row.second.clone(), &mut y);
            }
        }
        self.height = y + 16.0;
        self.rows = rows;
    }

    fn row_at(&self, rail: &Rect, x: f32, y: f32) -> Option<usize> {
        if !rail.contains(x, y) || y < rail.y + HEADER_H + FIND_H {
            return None;
        }
        let at = y - rail.y - HEADER_H - FIND_H + self.scroll;
        self.rows.iter().position(|r| r.act.is_some() && at >= r.y && at < r.y + r.h)
    }

    /// Returns whether what is under the pointer changed.
    pub fn point(&mut self, rail: &Rect, x: f32, y: f32) -> bool {
        let hover = self.row_at(rail, x, y);
        std::mem::replace(&mut self.hover, hover) != hover
    }

    pub fn click(&mut self, rail: &Rect, x: f32, y: f32) -> Option<Act> {
        let act = self.rows.get(self.row_at(rail, x, y)?)?.act?;
        if let Act::All(group) = act {
            self.all[group] = true;
            self.stale = true;
        }
        if act == Act::AllChanged {
            self.changed_all = true;
            self.stale = true;
        }
        if act == Act::AllAffected {
            self.ran_all = true;
            self.stale = true;
        }
        if act == Act::AllTables {
            self.tables_all = !self.tables_all;
            self.seek_table = !self.tables_all;
            self.stale = true;
        }
        if act == Act::AllTableWays {
            self.ways_all = true;
            self.stale = true;
        }
        Some(act)
    }

    pub fn scroll_by(&mut self, rail: &Rect, dy: f32) {
        let most = (self.height - (rail.h - HEADER_H - FIND_H)).max(0.0);
        self.scroll = (self.scroll - dy).clamp(0.0, most);
    }

    /// Draws the rail. `title`, `counts` and `state` are the repository's
    /// name, its size and what the index is doing.
    #[allow(clippy::too_many_arguments)]
    pub fn paint(
        &mut self,
        pen: &Pen,
        rail: &Rect,
        title: &SharedString,
        counts: &SharedString,
        state: (&SharedString, bool),
        window: &mut Window,
        cx: &mut App,
    ) {
        if self.stale {
            self.build(pen, rail.w, window);
        }
        let body = Rect { x: rail.x, y: rail.y + HEADER_H + FIND_H, w: rail.w, h: rail.h - HEADER_H - FIND_H };
        let most = (self.height - body.h).max(0.0);
        if std::mem::take(&mut self.follow)
            && let Some(row) = self.rows.iter().find(|r| matches!(r.look, Look::Step { current: true, .. }))
        {
            if row.y < self.scroll + 8.0 {
                self.scroll = row.y - 40.0;
            } else if row.y + row.h > self.scroll + body.h - 8.0 {
                self.scroll = row.y + row.h - body.h + 40.0;
            }
        }
        if std::mem::take(&mut self.seek_table) {
            // The chosen table, or with none chosen the top of the list.
            let at = self.rows.iter().find(|r| matches!(r.look, Look::Table { chosen: true })).or_else(|| self.rows.iter().find(|r| matches!(r.look, Look::Table { .. })));
            if let Some(row) = at.filter(|r| r.y < self.scroll || r.y + r.h * 4.0 > self.scroll + body.h) {
                self.scroll = row.y - 44.0;
            }
        }
        self.scroll = self.scroll.clamp(0.0, most);

        fill(window, rail, col(RAIL, 1.0));
        fill(window, &Rect { x: rail.x + rail.w - 1.0, y: rail.y, w: 1.0, h: rail.h }, col(BOX_BORDER, 1.0));
        let x = rail.x + PAD;
        pen.text(&pen.fit(title, Face::Strong, 15.0, rail.w - PAD * 2.0, window), Face::Strong, x, rail.y + 14.0, 15.0, col(TEXT, 0.96), window, cx);
        let counts_w = pen.text(counts, Face::Plain, x, rail.y + 39.0, 11.5, col(TEXT_DIM, 1.0), window, cx);
        if !state.0.is_empty() {
            let room = rail.w - PAD * 2.0 - counts_w - 12.0;
            let color = if state.1 { col(ACCENT, 0.95) } else { col(TEXT_FAINT, 1.0) };
            let text = pen.fit(state.0, Face::Plain, 11.5, room, window);
            let w = pen.width(&text, Face::Plain, 11.5, window);
            pen.text(&text, Face::Plain, rail.x + rail.w - PAD - w, rail.y + 39.0, 11.5, color, window, cx);
        }
        fill(window, &Rect { x: rail.x, y: rail.y + HEADER_H - 1.0, w: rail.w - 1.0, h: 1.0 }, col(BOX_BORDER, 0.8));
        // The box to find an entry point or a function in.
        let find = self.find_rect(rail);
        round(window, &find, 6.0, col(if self.finding { ACCENT } else { BOX_BORDER }, if self.finding { 0.7 } else { 1.0 }));
        round(window, &Rect { x: find.x + 1.0, y: find.y + 1.0, w: find.w - 2.0, h: find.h - 2.0 }, 5.0, col(PANEL, 1.0));
        if self.find.text.is_empty() {
            let ask = if self.tables.is_empty() { "Find a function or entry point" } else { "Find a route, table or function" };
            pen.text(&ask.into(), Face::Plain, find.x + 10.0, find.y + 7.0, 12.0, col(TEXT_FAINT, 1.0), window, cx);
            let key: SharedString = "\u{2318}F".into();
            let w = pen.width(&key, Face::Plain, 11.0, window);
            if !self.finding {
                pen.text(&key, Face::Plain, find.x + find.w - w - 9.0, find.y + 8.0, 11.0, col(TEXT_FAINT, 0.9), window, cx);
            }
        } else {
            let typed: SharedString = self.find.text.clone().into();
            pen.text(&pen.fit(&typed, Face::Plain, 12.5, find.w - 20.0, window), Face::Plain, find.x + 10.0, find.y + 6.5, 12.5, col(TEXT, 0.95), window, cx);
        }
        if self.finding {
            let before: SharedString = self.find.text[..self.find.cursor.min(self.find.text.len())].to_string().into();
            let at = (find.x + 10.0 + pen.width(&before, Face::Plain, 12.5, window)).min(find.x + find.w - 8.0);
            fill(window, &Rect { x: at, y: find.y + 7.0, w: 1.5, h: find.h - 14.0 }, col(ACCENT, 0.95));
        }

        let mask = ContentMask { bounds: Bounds { origin: point(px(body.x), px(body.y)), size: size(px(body.w - 1.0), px(body.h)) } };
        window.with_content_mask(Some(mask), |window| {
            for (n, row) in self.rows.iter().enumerate() {
                let top = body.y + row.y - self.scroll;
                if top + row.h < body.y || top > body.y + body.h {
                    continue;
                }
                let hovered = self.hover == Some(n);
                let band = |inset: f32, alpha: f32, window: &mut Window| {
                    let r = Rect { x: rail.x + 8.0 + inset, y: top + 1.0, w: rail.w - 17.0 - inset, h: row.h - 2.0 };
                    round(window, &r, 6.0, col(CARD, alpha));
                };
                match row.look {
                    Look::Section => {
                        pen.text(&row.first, Face::Strong, x, top + 10.0, 10.5, col(TEXT_FAINT, 1.0), window, cx);
                        // Said of what the model wrote: it is not from the index.
                        if !row.second.is_empty() {
                            let w = pen.width(&row.second, Face::Plain, 10.5, window);
                            pen.text(&row.second, Face::Plain, rail.x + rail.w - PAD - w, top + 10.0, 10.5, col(TEXT_FAINT, 0.85), window, cx);
                        }
                    }
                    Look::Link => {
                        if hovered {
                            band(0.0, 0.5, window);
                        }
                        pen.text(&row.first, Face::Plain, x + 2.0, top + 5.0, 12.5, col(ACCENT, if hovered { 1.0 } else { 0.88 }), window, cx);
                    }
                    Look::Body { indent, faint } => {
                        let color = if faint { col(TEXT_FAINT, 1.0) } else { col(TEXT_DIM, if hovered { 1.0 } else { 0.95 }) };
                        pen.text(&row.first, Face::Plain, x + indent, top, if faint { 11.0 } else { 11.5 }, color, window, cx);
                    }
                    Look::Lead { current } => {
                        if current || hovered {
                            band(0.0, if current { 0.9 } else { 0.45 }, window);
                        }
                        pen.text(&row.second, Face::Plain, x + 4.0, top + 5.5, 11.0, col(ACCENT, if current { 1.0 } else { 0.8 }), window, cx);
                        pen.text(&row.first, Face::Strong, x + 24.0, top + 4.0, 12.5, col(TEXT, if current { 1.0 } else { 0.92 }), window, cx);
                    }
                    Look::Domain { chosen, n } => {
                        if chosen || hovered {
                            band(0.0, if chosen { 0.95 } else { 0.5 }, window);
                        }
                        round(window, &Rect { x: x + 3.0, y: top + 10.0, w: 7.0, h: 7.0 }, 3.5, col(domain(n), 0.95));
                        pen.text(&row.first, Face::Plain, x + 20.0, top + 5.0, 12.5, col(TEXT, if chosen { 1.0 } else { 0.9 }), window, cx);
                        let w = pen.width(&row.second, Face::Plain, 10.5, window);
                        pen.text(&row.second, Face::Plain, rail.x + rail.w - PAD - w, top + 7.0, 10.5, col(TEXT_FAINT, 1.0), window, cx);
                    }
                    Look::Part => {
                        if hovered {
                            band(14.0, 0.45, window);
                        }
                        pen.text(&row.first, Face::Plain, x + 20.0, top + 3.0, 11.5, col(TEXT, if hovered { 0.95 } else { 0.75 }), window, cx);
                    }
                    Look::Group => {
                        pen.text(&row.first, Face::Plain, x, top + 6.0, 11.5, col(TEXT_DIM, 1.0), window, cx);
                        let w = pen.width(&row.second, Face::Plain, 11.0, window);
                        pen.text(&row.second, Face::Plain, rail.x + rail.w - PAD - w, top + 6.5, 11.0, col(TEXT_FAINT, 1.0), window, cx);
                    }
                    Look::Entry { chosen } => {
                        if chosen || hovered {
                            band(0.0, if chosen { 0.95 } else { 0.5 }, window);
                        }
                        if chosen {
                            fill(window, &Rect { x: rail.x + 8.0, y: top + 9.0, w: 2.5, h: row.h - 18.0 }, col(ACCENT, 0.95));
                        }
                        pen.text(&row.first, Face::Strong, x + 2.0, top + 5.0, 13.0, col(TEXT, 0.95), window, cx);
                        pen.text(&row.second, Face::Plain, x + 2.0, top + 23.0, 11.0, col(TEXT_DIM, 1.0), window, cx);
                    }
                    Look::Flow { chosen } => {
                        if chosen || hovered {
                            band(14.0, if chosen { 0.8 } else { 0.45 }, window);
                        }
                        let color = if chosen { col(INCOMING, 1.0) } else { col(TEXT, 0.88) };
                        pen.text(&row.first, Face::Plain, x + 16.0, top + 4.5, 12.5, color, window, cx);
                        pen.text(&row.second, Face::Plain, x + 16.0, top + 22.0, 11.0, col(TEXT_DIM, 1.0), window, cx);
                    }
                    Look::Step { current, guess } => {
                        if current || hovered {
                            band(28.0, if current { 0.9 } else { 0.4 }, window);
                        }
                        let number_w = pen.width(&row.second, Face::Plain, 10.5, window);
                        let number = if current { col(ACCENT, 1.0) } else { col(TEXT_FAINT, 1.0) };
                        pen.text(&row.second, Face::Plain, x + 46.0 - number_w, top + 5.5, 10.5, number, window, cx);
                        let name = if current { col(TEXT, 1.0) } else { col(TEXT, 0.72) };
                        let w = pen.text(&row.first, Face::Plain, x + 54.0, top + 4.0, 12.0, name, window, cx);
                        if guess {
                            pen.text(&"by name".into(), Face::Plain, x + 54.0 + w + 8.0, top + 5.5, 10.5, col(TEXT_FAINT, 1.0), window, cx);
                        }
                    }
                    Look::Note => {
                        pen.text(&row.first, Face::Plain, x + 16.0, top, 11.5, col(TEXT_DIM, 0.9), window, cx);
                    }
                    Look::All => {
                        let color = if hovered { col(ACCENT, 1.0) } else { col(TEXT_DIM, 1.0) };
                        pen.text(&row.first, Face::Plain, x + 2.0, top + 6.0, 11.5, color, window, cx);
                    }
                    Look::Deeper => {
                        let color = if hovered { col(ACCENT, 1.0) } else { col(ACCENT, 0.75) };
                        pen.text(&row.first, Face::Plain, x + 54.0, top + 5.0, 11.5, color, window, cx);
                    }
                    Look::Switch => {
                        if hovered {
                            band(0.0, 0.5, window);
                        }
                        pen.text(&row.first, Face::Plain, x + 2.0, top + 5.0, 12.0, col(TEXT, 0.9), window, cx);
                        if !row.second.is_empty() {
                            let w = pen.width(&row.second, Face::Plain, 10.5, window);
                            pen.text(&row.second, Face::Plain, rail.x + rail.w - PAD - w, top + 6.5, 10.5, col(ACCENT, if hovered { 1.0 } else { 0.75 }), window, cx);
                        }
                    }
                    Look::ChangedFile { status, chosen, code } => {
                        if chosen || hovered {
                            band(0.0, if chosen { 0.95 } else { 0.5 }, window);
                        }
                        round(window, &Rect { x: x + 3.0, y: top + 9.0, w: 7.0, h: 7.0 }, 3.5, col(tint(status), if code { 0.95 } else { 0.5 }));
                        pen.text(&row.first, Face::Plain, x + 20.0, top + 4.5, 12.0, col(TEXT, if chosen { 1.0 } else if code { 0.9 } else { 0.55 }), window, cx);
                        let w = pen.width(&row.second, Face::Plain, 10.5, window);
                        pen.text(&row.second, Face::Plain, rail.x + rail.w - PAD - w, top + 6.5, 10.5, col(TEXT_FAINT, 1.0), window, cx);
                    }
                    Look::Ran { status, chosen } => {
                        if chosen || hovered {
                            band(0.0, if chosen { 0.95 } else { 0.5 }, window);
                        }
                        pen.text(&row.first, Face::Plain, x + 2.0, top + 3.5, 12.0, col(TEXT, if chosen { 1.0 } else { 0.9 }), window, cx);
                        let w = pen.width(&row.second, Face::Plain, 10.0, window);
                        pen.text(&row.second, Face::Plain, rail.x + rail.w - PAD - w, top + 5.0, 10.0, col(tint(status), 0.9), window, cx);
                    }
                    Look::Table { chosen } => {
                        if chosen || hovered {
                            band(0.0, if chosen { 0.95 } else { 0.5 }, window);
                        }
                        pen.text(&row.first, Face::Plain, x + 2.0, top + 4.0, 12.5, col(TEXT, if chosen { 1.0 } else { 0.9 }), window, cx);
                        let w = pen.width(&row.second, Face::Plain, 10.5, window);
                        pen.text(&row.second, Face::Plain, rail.x + rail.w - PAD - w, top + 6.0, 10.5, col(TEXT_FAINT, 1.0), window, cx);
                    }
                    Look::TableWay { writes, chosen } => {
                        if chosen || hovered {
                            band(8.0, if chosen { 0.8 } else { 0.45 }, window);
                        }
                        pen.text(&row.first, Face::Plain, x + 14.0, top + 3.5, 12.0, col(TEXT, if chosen { 1.0 } else { 0.88 }), window, cx);
                        let w = pen.width(&row.second, Face::Plain, 10.0, window);
                        let color = if writes { col(INCOMING, 0.95) } else { col(TEXT_FAINT, 1.0) };
                        pen.text(&row.second, Face::Plain, rail.x + rail.w - PAD - w, top + 5.0, 10.0, color, window, cx);
                    }
                    Look::ChangedSym { status } => {
                        if hovered {
                            band(14.0, 0.45, window);
                        }
                        let gone = status == Status::Removed;
                        pen.text(&row.first, Face::Plain, x + 20.0, top + 3.5, 11.5, if gone { col(TEXT_FAINT, 1.0) } else { col(TEXT, if hovered { 0.95 } else { 0.78 }) }, window, cx);
                        let w = pen.width(&row.second, Face::Plain, 10.0, window);
                        pen.text(&row.second, Face::Plain, rail.x + rail.w - PAD - w, top + 5.0, 10.0, col(tint(status), 0.9), window, cx);
                    }
                }
            }
            // How far down the list is, when it is longer than the rail.
            if most > 0.0 {
                let h = (body.h * body.h / self.height).max(24.0);
                let y = body.y + (body.h - h) * self.scroll / most;
                round(window, &Rect { x: rail.x + rail.w - 5.0, y, w: 2.5, h }, 1.25, col(TEXT_FAINT, 0.5));
            }
        });
    }

    /// The rail as text, for a script.
    pub fn describe(&self) -> Vec<String> {
        let mut out = vec![format!("guide: {} entry points", self.picks_from.min(self.entries.len()))];
        if !self.picks().is_empty() {
            out.push(format!("  picked: {}", self.picks().iter().map(|e| format!("{} {}:{}", e.name, e.path, e.line)).collect::<Vec<_>>().join(", ")));
        }
        if self.finding || !self.find.text.is_empty() {
            let rows: Vec<String> = self.rows.iter().filter(|r| r.act.is_some()).map(|r| format!("{} ({})", r.first, r.second)).collect();
            out.push(format!("  find {:?} typing={}: {}", self.find.text, self.finding, rows.join(" | ")));
        }
        if let Some(start) = &self.start {
            out.push(format!("  start here: {} | {}", start.about, start.leads.iter().map(|l| format!("{}{}", if l.spot.entry { "" } else { "part " }, l.spot.path)).collect::<Vec<_>>().join(" > ")));
        }
        if !self.timeline.is_empty() || self.timeline_open {
            out.push(format!("  timeline: {}{}", if self.timeline_open { "open | " } else { "" }, self.timeline));
        }
        if !self.domains.is_empty() {
            let named: Vec<String> =
                self.domains.iter().enumerate().map(|(d, dom)| format!("{}{} ({})", if self.domain == Some(d) { ">" } else { "" }, dom.name, dom.parts.len())).collect();
            out.push(format!("  domains: {}", named.join(", ")));
        }
        if let Some(loaded) = &self.changed {
            let c = &loaded.changes;
            out.push(format!(
                "  changed ({}{}{}): {} files, {} | {}",
                loaded.since.short(),
                if self.changed_lit { ", lit" } else { "" },
                if self.changed_first() { "" } else { ", at the foot" },
                c.files.len(),
                loaded.summary(),
                loaded.order.iter().take(6).map(|&i| format!("{} {} +{} -{}", c.files[i].status.label(), c.files[i].path, c.files[i].added, c.files[i].removed)).collect::<Vec<_>>().join(", ")
            ));
            if let Some(f) = self.changed_open.as_ref().and_then(|p| loaded.file(p)) {
                let syms: Vec<String> = f.syms.iter().take(8).map(|s| format!("{} {}{}", s.status.label(), s.name, s.reaches.first().map(|r| format!(" -> {}", r.0.label())).unwrap_or_default())).collect();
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
        if !self.tables.is_empty() {
            let listed: Vec<String> = self.rows.iter().filter(|r| matches!(r.look, Look::Table { .. })).map(|r| format!("{} ({})", r.first, r.second)).collect();
            out.push(format!("  tables: {} | {}", self.tables.len(), listed.join(", ")));
        }
        if let Some(t) = self.table.and_then(|t| self.tables.get(t)) {
            let r = &self.reach;
            let ways: Vec<String> = r.ways.iter().take(6).map(|w| format!("{}{} {}", if self.comes(&w.way.entry) { "> " } else { "" }, w.way.entry.name, does(w.access))).collect();
            out.push(format!("  table {}: {}{} functions; {} and {} by name | {}", t.name, if self.table_lit { "lit, " } else { "" }, r.touchers.len(), if r.ways.is_empty() { "no way in".into() } else { r.said() }, r.maybe, ways.join(", ")));
        }
        let Some(chosen) = self.chosen else { return out };
        out.push(format!("  from {} ({} flows)", self.entries[chosen].name, self.flows.len()));
        for (f, flow) in self.flows.iter().enumerate() {
            let mark = if self.flow == Some(f) { ">" } else { " " };
            out.push(format!("  {mark} {}: {} steps, ends in {}", touches(flow), flow.hops.len(), flow.hops.last().map(|h| h.name.as_str()).unwrap_or("")));
        }
        out
    }
}

pub fn fill(window: &mut Window, r: &Rect, color: gpui::Hsla) {
    window.paint_quad(gpui::fill(Bounds { origin: point(px(r.x), px(r.y)), size: size(px(r.w.max(0.0)), px(r.h.max(0.0))) }, color));
}

pub fn round(window: &mut Window, r: &Rect, radius: f32, color: gpui::Hsla) {
    window.paint_quad(gpui::quad(
        Bounds { origin: point(px(r.x), px(r.y)), size: size(px(r.w.max(0.0)), px(r.h.max(0.0))) },
        px(radius),
        color,
        px(0.0),
        gpui::transparent_black(),
        gpui::BorderStyle::Solid,
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flow(kind: Boundary, lib: &str) -> Flow {
        Flow { hops: Vec::new(), boundaries: vec![(kind, lib.to_string(), 1)], tables: Vec::new(), name_matched: 0 }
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
        let kept: Vec<String> = varied(found, 4).iter().map(touches).collect();
        // One of each, then a second for files; in the order the index ranked them.
        assert_eq!(kept, vec!["Files \u{b7} std::fs", "Files \u{b7} std::fs", "Network \u{b7} reqwest", "Another program \u{b7} std::process::Command"]);
    }
}
