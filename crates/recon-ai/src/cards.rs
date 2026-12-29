//! Cards and tours: short generated text about one part of the code or one
//! path through it. The facts come from the index and go to the model in a
//! single message with no tools, and the result is kept under a fingerprint
//! of exactly what was sent, so code that has not changed is never paid for
//! twice.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::Result;
use recon_core::atlas::{Atlas, NodeKind};
use recon_core::project::EntryKind;
use recon_core::query::{self, Flow, Place};
use recon_core::resolve::boundary::Boundary;
use recon_core::store::Store;
use serde_json::{Value, json};

/// Changes whenever the wording of a prompt does, so old results are not
/// taken for answers to the new one.
const PROMPT_VERSION: &str = "1";
/// The most lines of one function a walkthrough is given. Longer ones are
/// walked as far as this and the reader is told where it stopped.
pub const WALK_LINES: usize = 400;
/// A walkthrough of something longer goes on in further parts, this far into it at most.
pub const WALK_REACH: usize = 2400;
const WALK_MAX_STEPS: usize = 14;
const CARD_OUTLINE_TOKENS: usize = 350;
const CARD_SOURCE_LINES: usize = 30;
const CARD_NEIGHBORS: usize = 6;
const CARD_CHILDREN: usize = 14;
const LINE_CHARS: usize = 160;
/// How many boxes of the map the model is asked to group into domains, and
/// how many it is offered as places to start.
pub const DOMAIN_PARTS: usize = 40;
const START_PARTS: usize = 20;
const START_ENTRIES: usize = 12;
/// How many of a web application's routes the start prompt lists.
const START_ROUTES: usize = 6;

/// The half-open range of paths under a directory, for `path >= ?1 AND path < ?2`.
fn under(dir: &str) -> (String, String) {
    (format!("{dir}/"), format!("{dir}0"))
}

/// The message asking what one part of the code is for.
pub fn card_prompt(store: &Store, root: &Path, repo: &str, place: &Place) -> Result<String> {
    let (what, facts) = if place.sym.is_some() {
        let mut facts = query::neighbors(store, &place.name, CARD_NEIGHBORS)?;
        if let Ok(source) = query::read(store, root, &place.name, CARD_SOURCE_LINES) {
            facts.push('\n');
            facts.push_str(&source);
        }
        (format!("`{}` in {}", place.name, place.path), facts)
    } else if place.file.is_some() {
        let mut facts = query::outline(store, &place.path, CARD_OUTLINE_TOKENS)?;
        facts.push_str(&around(store, &place.path, false)?);
        (format!("The file {}", place.path), facts)
    } else {
        let view = query::map(store, &place.path)?;
        let mut facts = String::from("It holds:\n");
        for n in view.nodes.iter().take(CARD_CHILDREN) {
            facts.push_str(&format!("  {}  {} files  {} lines{}\n", n.name, n.files, n.loc, if n.tests { "  tests" } else { "" }));
        }
        if view.nodes.len() > CARD_CHILDREN {
            facts.push_str(&format!("  (+{} more)\n", view.nodes.len() - CARD_CHILDREN));
        }
        for e in view.edges.iter().take(8) {
            facts.push_str(&format!("  {} uses {}\n", view.nodes[e.from].name, view.nodes[e.to].name));
        }
        facts.push_str(&around(store, &place.path, true)?);
        (format!("The directory {}", place.path), facts)
    };
    Ok(format!(
        "{what}, in the repository {repo}.\n\n{facts}\nIn two or three sentences, say what it is for and how it fits with what uses it. Do not list its contents."
    ))
}

/// What a file or directory uses outside itself and what outside uses it.
fn around(store: &Store, path: &str, dir: bool) -> Result<String> {
    let (lo, hi) = if dir { under(path) } else { (path.to_string(), format!("{path}\u{1}")) };
    let side = |inside: &str, outside: &str| -> Result<Vec<String>> {
        let sql = format!(
            "SELECT o.path FROM file_deps d JOIN files i ON i.id = d.{inside} JOIN files o ON o.id = d.{outside}
             WHERE i.path >= ?1 AND i.path < ?2 AND NOT (o.path >= ?1 AND o.path < ?2) AND d.weight > 0
             GROUP BY o.path ORDER BY SUM(d.weight) DESC LIMIT 6"
        );
        let mut stmt = store.conn.prepare(&sql)?;
        let rows = stmt.query_map([&lo, &hi], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    };
    let mut out = String::new();
    let uses = side("src_file", "dst_file")?;
    if !uses.is_empty() {
        out.push_str(&format!("Uses most: {}\n", uses.join(", ")));
    }
    let used = side("dst_file", "src_file")?;
    if !used.is_empty() {
        out.push_str(&format!("Used most by: {}\n", used.join(", ")));
    }
    Ok(out)
}

/// What a flow reaches, in words a sentence can end with.
pub fn reaches(flow: &Flow) -> String {
    let mut parts: Vec<String> = Vec::new();
    for (kind, lib, _) in &flow.boundaries {
        let tables = if *kind == Boundary::Database { query::tables_said(&flow.tables, 6) } else { String::new() };
        let part = format!("{} ({lib}{}{tables})", kind.label(), if tables.is_empty() { "" } else { ": " });
        if !parts.contains(&part) {
            parts.push(part);
        }
    }
    parts.join(" and ")
}

/// The message asking for a line of narration for each stop of a path.
pub fn tour_prompt(root: &Path, repo: &str, flow: &Flow) -> String {
    let start = flow.hops.first().map(|h| h.name.as_str()).unwrap_or("");
    let mut out = format!(
        "A call path through the repository {repo}, from `{start}` to code that reaches the {}. For each numbered stop, \
write one or two sentences: what the function does on this path and why it goes on to the next stop. For the last \
stop, say what it reaches outside the program. Reply with one line per stop, as \"N: text\", and nothing else.\n",
        reaches(flow)
    );
    let mut files: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for hop in &flow.hops {
        files.entry(hop.path.clone()).or_insert_with(|| {
            std::fs::read_to_string(root.join(&hop.path)).map(|t| t.lines().map(str::to_string).collect()).unwrap_or_default()
        });
    }
    for (i, hop) in flow.hops.iter().enumerate() {
        out.push_str(&format!("\n{}. {}  {}:{}{}\n", i + 1, hop.name, hop.path, hop.line, if hop.prov >= 4 { "  (reached by a name match, which may be wrong)" } else { "" }));
        let lines = &files[&hop.path];
        let show = |out: &mut String, from: u32, to: u32| {
            for n in from.max(1)..=to {
                if let Some(line) = lines.get(n as usize - 1) {
                    out.push_str(&format!("{n:>6}  {}\n", clip(line, LINE_CHARS)));
                }
            }
        };
        // Where the function starts, then where it leaves for the next stop.
        show(&mut out, hop.line, hop.line + 1);
        let next = flow.hops.get(i + 1).map(|h| h.via_line).or_else(|| flow.boundaries.first().map(|b| b.2)).unwrap_or(0);
        if next > hop.line + 1 {
            out.push_str("     ...\n");
            show(&mut out, next - 1, next + 1);
        }
    }
    out
}

/// One step of a walkthrough: a run of lines and what they do.
#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub from: u32,
    pub to: u32,
    pub note: String,
}

/// The message asking for a walk through one function, or the top of a file,
/// with the lines it covers. A walkthrough is of [`WALK_LINES`] lines at a
/// time: `from` is the line a later part goes on from, or 0 for the first.
pub fn walk_prompt(store: &Store, root: &Path, repo: &str, place: &Place, from: u32) -> Result<(String, (u32, u32))> {
    let file = place.file.ok_or_else(|| anyhow::anyhow!("{} is a directory: a walkthrough is of one function or file", place.path))?;
    let src = query::source(store, root, file, place.sym, WALK_REACH)?;
    if src.lines.is_empty() {
        anyhow::bail!("{} has no lines to walk through", place.path);
    }
    let skip = from.saturating_sub(src.start) as usize;
    if skip >= src.lines.len() {
        anyhow::bail!("{} has no line {from} for a walkthrough to go on from", place.path);
    }
    let lines = &src.lines[skip..(skip + WALK_LINES).min(src.lines.len())];
    let (first, end) = (src.start + skip as u32, src.start + src.lines.len() as u32 - 1 + src.cut);
    let last = first + lines.len() as u32 - 1;
    let what = if place.sym.is_some() { format!("`{}` in {}", place.name, place.path) } else { format!("The file {}", place.path) };
    let mut out = format!("{what}, in the repository {repo}, lines {first} to {last}");
    if last < end {
        out.push_str(&format!(" of {end}"));
    }
    if skip > 0 {
        out.push_str(&format!(" (it starts on line {}; the reader has been walked through the lines before {first})", src.start));
    }
    out.push_str(":\n\n");
    for (i, line) in lines.iter().enumerate() {
        out.push_str(&format!("{:>6}  {}\n", first + i as u32, clip(line, LINE_CHARS)));
    }
    let most = (lines.len() / 5).clamp(2, WALK_MAX_STEPS);
    out.push_str(&format!(
        "\nWalk a reader through this code in the order it is written. Divide it into steps: each step is a run of \
consecutive lines that do one thing, and together the steps go from line {first} to line {last} without overlapping. \
Use at most {most} steps; short code needs few. For each step write one or two plain sentences: what these lines do \
and why, naming the values that matter. Do not quote the code. Reply with one line per step, as \"FIRST-LAST: text\", \
and nothing else.\n"
    ));
    Ok((out, (first, last)))
}

/// Splits a walkthrough's reply into steps. Ranges are kept inside
/// `first..=last` and in order; a step that cannot be is left out.
pub fn parse_walk(text: &str, first: u32, last: u32) -> Vec<Step> {
    let mut out: Vec<Step> = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        let body = trimmed.trim_start_matches(['-', '*', ' ', '`']);
        let body = body.strip_prefix("Lines ").or_else(|| body.strip_prefix("lines ")).or_else(|| body.strip_prefix("Line ")).unwrap_or(body);
        let number = |s: &str| -> Option<(u32, usize)> {
            let digits = s.chars().take_while(char::is_ascii_digit).count();
            Some((s[..digits].parse().ok()?, digits))
        };
        let range = number(body).and_then(|(from, used)| {
            let rest = &body[used..];
            let dash = ['-', '\u{2013}', '\u{2014}'].iter().find_map(|d| rest.strip_prefix(*d));
            let (to, rest) = match dash.and_then(|after| number(after).map(|(to, used)| (to, &after[used..]))) {
                Some(found) => found,
                None => (from, rest),
            };
            let note = rest.trim_start_matches(['*', '`']).strip_prefix(':')?;
            Some((from, to, note.trim_start_matches('*').trim()))
        });
        match range {
            Some((from, to, note)) => {
                let from = from.max(out.last().map_or(first, |s| s.to + 1));
                let to = to.min(last);
                if from <= to && from >= first {
                    out.push(Step { from, to, note: note.to_string() });
                }
            }
            None => {
                if let Some(step) = out.last_mut()
                    && !trimmed.is_empty()
                {
                    step.note.push(' ');
                    step.note.push_str(trimmed);
                }
            }
        }
    }
    out.retain(|s| !s.note.is_empty());
    out
}

fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max { s.to_string() } else { format!("{}\u{2026}", s.chars().take(max).collect::<String>()) }
}

fn short(n: u64) -> String {
    if n >= 10_000 { format!("{}k", n / 1000) } else if n >= 1000 { format!("{:.1}k", n as f64 / 1000.0) } else { n.to_string() }
}

/// One box of the map, as the model is told of it.
#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    pub path: String,
    pub kind: &'static str,
    pub files: u32,
    pub loc: u64,
    /// The largest things inside it, by name.
    pub holds: Vec<String>,
    /// The other parts it uses most, by path.
    pub uses: Vec<String>,
}

impl Part {
    fn line(&self) -> String {
        let mut out = format!("{}  {}  {} files  {} lines", self.path, self.kind, self.files, short(self.loc));
        if !self.holds.is_empty() {
            out.push_str(&format!("  holds {}", self.holds.join(", ")));
        }
        if !self.uses.is_empty() {
            out.push_str(&format!("  uses {}", self.uses.join(", ")));
        }
        out
    }
}

/// The map cut into at most `most` parts: the top-level boxes, with any box
/// that holds a tenth of the code and is itself divided replaced by what it
/// holds. When that makes more than `most`, the smallest are let go. Test
/// code and scraps (under a three-hundredth of the code) are left out.
pub fn parts(store: &Store, most: usize) -> Result<Vec<Part>> {
    parts_of(store, most, true)
}

/// As [`parts`]. With `inside_packages` false a package is never replaced
/// by what it holds, however much of the code it is: the parts are then the
/// units a project is built in, which is what its history is told by.
pub fn parts_of(store: &Store, most: usize, inside_packages: bool) -> Result<Vec<Part>> {
    let atlas = Atlas::load(store)?;
    let node = |n: u32| &atlas.nodes[n as usize];
    let live = |n: u32| !node(n).tests;
    let total: u64 = atlas.root().children.iter().filter(|&&c| live(c)).map(|&c| node(c).loc).sum::<u64>().max(1);
    let mut chosen: Vec<u32> = atlas.root().children.iter().copied().filter(|&c| live(c)).collect();
    let trim = |chosen: &mut Vec<u32>| {
        chosen.retain(|&n| node(n).loc * 300 >= total);
        chosen.sort_by_key(|&n| (std::cmp::Reverse(node(n).loc), n));
        chosen.truncate(most);
    };
    trim(&mut chosen);
    loop {
        // A box is divided when a second box inside it holds a tenth of it:
        // a crate that is `src` and one example is not.
        let divided = |n: u32| {
            let mut boxes: Vec<u64> = node(n).children.iter().filter(|&&c| live(c) && node(c).kind != NodeKind::File).map(|&c| node(c).loc).collect();
            boxes.sort_unstable_by_key(|&loc| std::cmp::Reverse(loc));
            // A box that is most of the repository is looked into even
            // when it is one box in another (`src`, then `src/vs`).
            let most_of_it = node(n).loc * 10 >= total * 4 && !boxes.is_empty();
            most_of_it || boxes.get(1).is_some_and(|&second| second * 10 >= node(n).loc)
        };
        let whole = |n: u32| !inside_packages && matches!(node(n).kind, NodeKind::Package(_));
        let pick = chosen.iter().copied().filter(|&n| node(n).kind != NodeKind::File && !whole(n) && node(n).loc * 10 >= total && divided(n)).max_by_key(|&n| (node(n).loc, std::cmp::Reverse(n)));
        let Some(n) = pick else { break };
        chosen.retain(|&c| c != n);
        chosen.extend(node(n).children.iter().copied().filter(|&c| live(c)));
        trim(&mut chosen);
    }
    chosen.sort_by(|&a, &b| node(a).path.cmp(&node(b).path));

    // Every node stands for the part it is inside, so that what the files
    // use sums to what the parts use.
    let mut stands = vec![0u32; atlas.nodes.len()];
    for i in 1..atlas.nodes.len() {
        let parent = atlas.nodes[i].parent.unwrap_or(0) as usize;
        stands[i] = if chosen.contains(&(i as u32)) { i as u32 } else { stands[parent] };
    }
    let links = atlas.lift(&stands);
    Ok(chosen
        .iter()
        .map(|&n| {
            let it = node(n);
            let kind = match it.kind {
                NodeKind::Package(k) => k.label(),
                NodeKind::File => "file",
                NodeKind::Dir | NodeKind::Root => "dir",
            };
            let holds = it.children.iter().filter(|&&c| live(c)).take(6).map(|&c| node(c).name.clone()).collect();
            let mut uses: Vec<(u64, &str)> =
                links.iter().filter(|l| l.from == n && l.to != n && l.to != 0 && l.weight > 0).map(|l| (l.weight, node(l.to).path.as_str())).collect();
            uses.sort_by_key(|u| (std::cmp::Reverse(u.0), u.1));
            Part { path: it.path.clone(), kind, files: it.files, loc: it.loc, holds, uses: uses.iter().take(2).map(|u| u.1.to_string()).collect() }
        })
        .collect())
}

/// Somewhere a newcomer could be sent first: a place the program starts, or
/// a part of the map.
#[derive(Clone, Debug, PartialEq)]
pub struct Spot {
    pub entry: bool,
    pub name: String,
    pub path: String,
    pub line: u32,
}

/// One of the places suggested, with why.
#[derive(Clone, Debug, PartialEq)]
pub struct Lead {
    pub spot: Spot,
    pub why: String,
}

/// What "Start here" shows: what the repository is, and where to look first.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Suggested {
    pub about: String,
    pub leads: Vec<Lead>,
}

/// An area of responsibility the model proposed, and the parts of the map in it.
#[derive(Clone, Debug, PartialEq)]
pub struct Domain {
    pub name: String,
    pub about: String,
    pub parts: Vec<String>,
}

/// The message asking where someone new should start, and the places it
/// numbers, in that order.
pub fn start_prompt(store: &Store, repo: &str) -> Result<(String, Vec<Spot>)> {
    let aside = ["script", "bench", "example", "tool", "doc", "fuzz", "test", "xtask"];
    // A web application can have hundreds of routes. They are counted, and a
    // few are listed after the places a program starts.
    let (routes, mut entries): (Vec<_>, Vec<_>) = query::entries(store)?.into_iter().partition(|e| e.kind == EntryKind::Route);
    entries.sort_by_key(|e| {
        let path = e.path.to_ascii_lowercase();
        let named = e.name.eq_ignore_ascii_case(repo) || e.name.rsplit(['/', '-', '_']).next().is_some_and(|n| n.eq_ignore_ascii_case(repo));
        (e.kind == EntryKind::Library, aside.iter().any(|a| path.contains(a)), !named)
    });
    // Helper scripts and examples are places a program starts, but seldom
    // where to start reading: a few are listed when there is anything else.
    let is_aside = |e: &query::EntryPoint| aside.iter().any(|a| e.path.to_ascii_lowercase().contains(a));
    let main = entries.iter().filter(|e| !is_aside(e)).count();
    let before = entries.len();
    let mut asides = 0;
    entries.retain(|e| {
        if !is_aside(e) || main == 0 {
            return true;
        }
        asides += 1;
        asides <= 3
    });
    entries.truncate(START_ENTRIES);
    let left_out = before - entries.len();
    let mut spots: Vec<Spot> = Vec::new();
    let mut out = format!("The repository {repo}.\n");
    if !entries.is_empty() {
        out.push_str("\nWhere a program starts or a library is entered:\n");
    }
    for e in &entries {
        spots.push(Spot { entry: true, name: e.name.clone(), path: e.path.clone(), line: e.line });
        let place = if e.line > 1 { format!("{}:{}", e.path, e.line) } else { e.path.clone() };
        out.push_str(&format!("{:>3}. {}  {}  {place}", spots.len(), e.name, e.kind.label()));
        if e.kind != EntryKind::Library {
            let start = match e.sym {
                Some(sym) => query::Start::Function(sym),
                None => query::Start::File(e.file),
            };
            let flows = query::flows(store, start, 24).unwrap_or_default();
            // What it reaches, by kind, with the first two libraries of each,
            // or for a database the tables, which say more.
            let mut tables: Vec<&str> = Vec::new();
            for t in flows.iter().flat_map(|f| &f.tables) {
                if !tables.contains(&t.name.as_str()) {
                    tables.push(&t.name);
                }
            }
            let mut reached: Vec<(&str, Vec<&str>)> = Vec::new();
            for (kind, lib, _) in flows.iter().flat_map(|f| &f.boundaries) {
                let at = match reached.iter().position(|r| r.0 == kind.label()) {
                    Some(at) => at,
                    None => {
                        reached.push((kind.label(), Vec::new()));
                        reached.len() - 1
                    }
                };
                if !reached[at].1.contains(&lib.as_str()) && reached[at].1.len() < 2 {
                    reached[at].1.push(lib);
                }
            }
            if !reached.is_empty() {
                let said: Vec<String> = reached
                    .iter()
                    .map(|(kind, libs)| match tables.len() {
                        n if *kind == Boundary::Database.label() && n > 0 => {
                            let more = if n > 3 { format!(" +{}", n - 3) } else { String::new() };
                            format!("{kind} ({}{more})", tables[..n.min(3)].join(", "))
                        }
                        _ => format!("{kind} ({})", libs.join(", ")),
                    })
                    .collect();
                out.push_str(&format!("  paths from it reach the {}", said.join(", ")));
            }
        }
        out.push('\n');
    }
    if left_out > 0 {
        out.push_str(&format!("     (+{left_out} more)\n"));
    }
    if !routes.is_empty() {
        // The shortest URLs stand for the rest: they are nearest the front door.
        let mut shown: Vec<&query::EntryPoint> = routes.iter().filter(|e| e.sym.is_some() && !is_aside(e)).collect();
        if shown.is_empty() {
            shown = routes.iter().collect();
        }
        shown.sort_by_key(|e| {
            let url = e.name.find('/').map(|at| &e.name[at..]).unwrap_or(&e.name);
            (url.matches('/').count(), url.len())
        });
        shown.truncate(START_ROUTES);
        out.push_str(&format!("\nIt answers {} URLs. Some, with where the code that answers each one is:\n", routes.len()));
        for e in shown {
            spots.push(Spot { entry: true, name: e.name.clone(), path: e.path.clone(), line: e.line });
            let place = if e.line > 1 { format!("{}:{}", e.path, e.line) } else { e.path.clone() };
            out.push_str(&format!("{:>3}. {}  {place}\n", spots.len(), e.name));
        }
    }
    out.push_str("\nIts parts:\n");
    for part in parts(store, START_PARTS)? {
        spots.push(Spot { entry: false, name: part.path.rsplit('/').next().unwrap_or(&part.path).to_string(), path: part.path.clone(), line: 0 });
        out.push_str(&format!("{:>3}. {}\n", spots.len(), part.line()));
    }
    out.push_str(
        "\nA developer is opening this repository for the first time. Reply with one line that starts \"About: \" and says \
in two sentences what the repository is and how its code is laid out. Then pick three to five of the numbered places \
above, the ones to read first, in reading order, and write one line for each as \"N: text\", where text is one sentence \
on what to look for there. Prefer a place where the program starts when one shows the main work, and follow it with the \
parts that work passes through. Nothing else.\n",
    );
    Ok((out, spots))
}

/// How many tokens of a change are put before the model.
pub const CHANGE_TOKENS: usize = 1500;

/// The message asking what a change comes to. `digest` is the change as
/// `recon_core::changes::digest` writes it.
pub fn changes_prompt(repo: &str, since: &str, digest: &str) -> String {
    format!(
        "The repository {repo}. What follows is everything that differs from {since}, as an index of the code and git \
describe it: the routes and programs from which changed code is reached, each with the calls that lead to the nearest \
changed function, then each file with the functions and types that are new, changed or removed, what the changed lines \
call, and where they leave the process.\n\n{digest}\n\
A developer is coming back to this repository after time away. Reply with three to five plain sentences: first what the \
change does taken as a whole and which routes or programs now behave differently because of it, then the two or three \
places most worth reading to understand it, named as they are written above, and anything that now reaches a database, \
the network, files or another program and did not before. Say \
only what the list above shows; where it does not show why something changed, do not guess. No lists, no headings.\n"
    )
}

/// Reads the reply to `start_prompt`. A line that names no known place is left out.
pub fn parse_start(text: &str, spots: &[Spot]) -> Suggested {
    let mut out = Suggested::default();
    // What a line that does not start a new item adds to.
    let mut into: Option<usize> = None;
    for line in text.lines() {
        let trimmed = line.trim().trim_start_matches(['-', '*', ' ']).trim_end_matches('*');
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.len() >= 6 && trimmed[..6].eq_ignore_ascii_case("about:") {
            out.about = trimmed[6..].trim().trim_start_matches('*').trim().to_string();
            into = None;
            continue;
        }
        let digits = trimmed.chars().take_while(char::is_ascii_digit).count();
        let rest = &trimmed[digits..];
        let numbered = digits > 0 && rest.starts_with([':', '.', ')']);
        match (numbered, trimmed[..digits].parse::<usize>()) {
            (true, Ok(n)) => {
                into = None;
                let Some(spot) = n.checked_sub(1).and_then(|i| spots.get(i)) else { continue };
                let why = rest[1..].trim().trim_start_matches('*').trim().to_string();
                if out.leads.len() < 6 && !why.is_empty() && !out.leads.iter().any(|l| l.spot == *spot) {
                    out.leads.push(Lead { spot: spot.clone(), why });
                    into = Some(out.leads.len() - 1);
                }
            }
            _ => match into {
                Some(i) => {
                    out.leads[i].why.push(' ');
                    out.leads[i].why.push_str(trimmed);
                }
                None if out.leads.is_empty() && !out.about.is_empty() => {
                    out.about.push(' ');
                    out.about.push_str(trimmed);
                }
                None => {}
            },
        }
    }
    out
}

/// The message asking for the map's parts to be grouped into domains, and
/// the parts it numbers.
pub fn domains_prompt(store: &Store, repo: &str) -> Result<(String, Vec<Part>)> {
    let parts = parts(store, DOMAIN_PARTS)?;
    let mut out = format!("The parts of the repository {repo}:\n\n");
    for (i, part) in parts.iter().enumerate() {
        out.push_str(&format!("{:>3}. {}\n", i + 1, part.line()));
    }
    out.push_str(
        "\nGroup these parts into four to eight domains: the areas of responsibility a developer on the project would \
name, such as \"Search\", \"Output\" or \"Configuration\". Every part goes in exactly one domain, and a domain may hold \
a single part. Name each domain in one to three words for what the code does; do not just repeat a folder's name \
where a plainer word exists. Reply with one line per domain, the most central first, as \"Name | numbers separated by \
spaces | one sentence on what the area is responsible for\", and nothing else.\n",
    );
    Ok((out, parts))
}

/// Reads the reply to `domains_prompt`. A part goes to the first domain that
/// claims it; a domain left with no parts is dropped.
pub fn parse_domains(text: &str, parts: &[Part]) -> Vec<Domain> {
    let mut taken = vec![false; parts.len()];
    let mut out: Vec<Domain> = Vec::new();
    for line in text.lines() {
        let mut cells = line.split('|').map(|c| c.trim().trim_matches(['*', '`']).trim());
        let (Some(name), Some(numbers), Some(about)) = (cells.next(), cells.next(), cells.next()) else { continue };
        // "1. Search" and "- Search" are the name with a mark before it.
        let name = name.trim_start_matches(|c: char| c.is_ascii_digit() || matches!(c, '.' | ')' | '-' | ' ')).trim_matches(['*', '`']).trim();
        if name.is_empty() || name.chars().count() > 40 {
            continue;
        }
        let mut mine: Vec<String> = Vec::new();
        for n in numbers.split(|c: char| !c.is_ascii_digit()).filter_map(|n| n.parse::<usize>().ok()) {
            if let Some(i) = n.checked_sub(1).filter(|&i| i < parts.len() && !taken[i]) {
                taken[i] = true;
                mine.push(parts[i].path.clone());
            }
        }
        if !mine.is_empty() {
            out.push(Domain { name: name.to_string(), about: about.to_string(), parts: mine });
        }
    }
    out
}

/// Splits a tour's reply into one text per stop. A stop the model left out
/// comes back empty.
pub fn parse_tour(text: &str, stops: usize) -> Vec<String> {
    let mut out = vec![String::new(); stops];
    let mut at: Option<usize> = None;
    for line in text.lines() {
        let trimmed = line.trim();
        let digits = trimmed.chars().take_while(char::is_ascii_digit).count();
        let rest = &trimmed[digits..];
        let numbered = digits > 0 && (rest.starts_with(':') || rest.starts_with('.') || rest.starts_with(')'));
        if numbered && let Ok(n) = trimmed[..digits].parse::<usize>() && (1..=stops).contains(&n) {
            at = Some(n - 1);
            out[n - 1] = rest[1..].trim().to_string();
        } else if let Some(i) = at && !trimmed.is_empty() {
            out[i].push(' ');
            out[i].push_str(trimmed);
        }
    }
    out
}

/// The name a result is kept under: the prompt's version, what kind of
/// result it is, the model, and every byte that was sent.
pub fn fingerprint(kind: &str, model: &str, prompt: &str) -> String {
    let mut hasher = blake3::Hasher::new();
    for part in [PROMPT_VERSION, kind, model, prompt] {
        hasher.update(&(part.len() as u64).to_le_bytes());
        hasher.update(part.as_bytes());
    }
    hasher.finalize().to_hex()[..32].to_string()
}

/// Generated text kept beside the index, in its own file so that rebuilding
/// the index does not throw away what was paid for.
pub struct Cache {
    path: PathBuf,
    /// The model the last result came from: the best guess at which model
    /// the next one will come from, before any thread has been started.
    pub model: String,
    entries: BTreeMap<String, String>,
}

pub fn cache_path(db: &Path) -> PathBuf {
    let mut name = db.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    name.push(".notes.json");
    db.with_file_name(name)
}

impl Cache {
    pub fn open(path: &Path) -> Cache {
        let stored: Value = std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null);
        let entries = stored
            .get("entries")
            .and_then(Value::as_object)
            .map(|m| m.iter().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))).collect())
            .unwrap_or_default();
        let model = stored.get("model").and_then(Value::as_str).unwrap_or("").to_string();
        Cache { path: path.to_path_buf(), model, entries }
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.entries.get(key).map(String::as_str)
    }

    pub fn put(&mut self, key: String, text: String) {
        self.entries.insert(key, text);
        let _ = self.save();
    }

    /// Lets go of a result that turned out to be of no use, so that asking
    /// again asks the model again.
    pub fn remove(&mut self, key: &str) {
        if self.entries.remove(key).is_some() {
            let _ = self.save();
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn save(&self) -> Result<()> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string(&json!({ "model": self.model, "entries": self.entries }))?)?;
        std::fs::rename(&tmp, &self.path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tour_reply_is_split_by_stop() {
        let reply = "1: Starts the program.\n2. Parses arguments\n   and picks a mode.\n\n4) Reads the file.\nnot a stop: 9: x";
        let got = parse_tour(reply, 4);
        assert_eq!(got[0], "Starts the program.");
        assert_eq!(got[1], "Parses arguments and picks a mode.");
        assert_eq!(got[2], "");
        assert_eq!(got[3], "Reads the file. not a stop: 9: x");
    }

    #[test]
    fn a_walk_reply_is_split_into_ordered_ranges() {
        let reply = "10-12: Reads the arguments.\n13: Stops early when there are none.\n**14\u{2013}20:** Builds the walker\n  from them.\n\
- Lines 18-25: Overlaps the step before, so it starts after it.\n90-95: Past the end.\n3-4: Before the start.\nNo range here.";
        let got = parse_walk(reply, 10, 30);
        let ranges: Vec<(u32, u32)> = got.iter().map(|s| (s.from, s.to)).collect();
        assert_eq!(ranges, [(10, 12), (13, 13), (14, 20), (21, 25)]);
        assert_eq!(got[0].note, "Reads the arguments.");
        assert_eq!(got[2].note, "Builds the walker from them.");
        assert!(got[3].note.ends_with("No range here."));
        assert!(parse_walk("Sorry, I cannot.", 1, 9).is_empty());
    }

    #[test]
    fn a_start_reply_is_read_by_number() {
        let spot = |entry: bool, name: &str| Spot { entry, name: name.to_string(), path: format!("src/{name}"), line: 1 };
        let spots = vec![spot(true, "rg"), spot(false, "core"), spot(false, "ignore")];
        let reply = "About: A line-oriented search tool.\nIts crates each do one job.\n\n1: Start at main.\n3. The walker\n   skips ignored files.\n**2:** Flags.\n9: Nowhere.\n1: Again.";
        let got = parse_start(reply, &spots);
        assert_eq!(got.about, "A line-oriented search tool. Its crates each do one job.");
        let names: Vec<&str> = got.leads.iter().map(|l| l.spot.name.as_str()).collect();
        assert_eq!(names, ["rg", "ignore", "core"]);
        assert_eq!(got.leads[1].why, "The walker skips ignored files.");
        assert!(parse_start("I cannot say.", &spots).leads.is_empty());
    }

    #[test]
    fn a_domains_reply_gives_each_part_to_one_domain() {
        let part = |path: &str| Part { path: path.to_string(), kind: "dir", files: 1, loc: 10, holds: Vec::new(), uses: Vec::new() };
        let parts = vec![part("a"), part("b"), part("c"), part("d")];
        let reply = "Search | 1 3 | Finds matches.\n- **Output** | 2, 3, 9 | Prints them.\nNothing | 1 | Already taken.\nnot a domain\n4. Setup | 4 | Reads flags.";
        let got = parse_domains(reply, &parts);
        let shape: Vec<(&str, Vec<&str>)> = got.iter().map(|d| (d.name.as_str(), d.parts.iter().map(String::as_str).collect())).collect();
        assert_eq!(shape, [("Search", vec!["a", "c"]), ("Output", vec!["b"]), ("Setup", vec!["d"])]);
        assert_eq!(got[1].about, "Prints them.");
    }

    #[test]
    fn a_fingerprint_changes_with_any_part() {
        let a = fingerprint("card", "m1", "prompt");
        assert_eq!(a, fingerprint("card", "m1", "prompt"));
        assert_ne!(a, fingerprint("tour", "m1", "prompt"));
        assert_ne!(a, fingerprint("card", "m2", "prompt"));
        assert_ne!(a, fingerprint("card", "m1", "prompt "));
        // Parts cannot run into each other.
        assert_ne!(fingerprint("ca", "rdm1", "p"), fingerprint("card", "m1", "p"));
    }

    #[test]
    fn the_cache_survives_being_reopened() {
        let path = std::env::temp_dir().join(format!("recon-ai-cache-{}.notes.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let mut cache = Cache::open(&path);
        assert!(cache.is_empty());
        cache.model = "m1".into();
        cache.put("k".into(), "text".into());
        let mut again = Cache::open(&path);
        assert_eq!((again.get("k"), again.model.as_str(), again.len()), (Some("text"), "m1", 1));
        // What is let go of is gone from the file too.
        again.remove("k");
        again.remove("never there");
        assert!(Cache::open(&path).is_empty());
        let _ = std::fs::remove_file(&path);
    }
}
