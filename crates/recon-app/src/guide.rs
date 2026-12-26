//! The rail down the left: where the program starts, the paths from a chosen
//! start to code that leaves the process, and the steps of a chosen path. All
//! of it comes from the index; nothing here asks a model.

use gpui::{App, Bounds, ContentMask, SharedString, Window, point, px, size};
use recon_core::project::EntryKind;
use recon_core::query::{EntryPoint, Flow};
use recon_core::resolve::boundary::Boundary;

use crate::geom::Rect;
use crate::pen::{Face, Pen};
use crate::theme::*;

pub const RAIL_W: f32 = 276.0;
const HEADER_H: f32 = 66.0;
const PAD: f32 = 18.0;
/// How many of a kind of entry point are listed before "Show all".
const FIRST: usize = 8;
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
}

enum Look {
    Section,
    Group,
    Entry { chosen: bool },
    Flow { chosen: bool },
    Step { current: bool, guess: bool },
    Note,
    All,
    Deeper,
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
    all: [bool; 3],
    /// The order the kinds are listed in, as indices into `KINDS`.
    order: [usize; 3],
    scroll: f32,
    height: f32,
    hover: Option<usize>,
    rows: Vec<Row>,
    stale: bool,
    /// Bring the current step into view at the next paint.
    follow: bool,
    /// The chosen path runs through boxes that could be opened.
    deeper: bool,
}

const KINDS: [(EntryKind, &str); 3] =
    [(EntryKind::Binary, "Programs"), (EntryKind::Script, "Commands"), (EntryKind::Library, "Libraries")];

/// What a flow reaches, in a few words: "Files · std::fs".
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
            };
            format!("{what} \u{b7} {lib}")
        })
        .collect();
    parts.join("  +  ")
}

/// Picks `keep` flows from those found, in the order found, but taking one
/// for each kind of thing reached before a second for any: a program that
/// reads files in forty places and opens one socket should show the socket.
pub fn varied(found: Vec<Flow>, keep: usize) -> Vec<Flow> {
    let key = |f: &Flow| -> Vec<(u8, String)> { f.boundaries.iter().map(|(kind, lib, _)| (*kind as u8, lib.clone())).collect() };
    let mut taken: Vec<(Vec<(u8, String)>, usize)> = Vec::new();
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
        ranked.push((round, n, flow));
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
        let named = |e: &EntryPoint| e.name.eq_ignore_ascii_case(repo) || e.name.rsplit(['/', '-', '_']).next().is_some_and(|n| n.eq_ignore_ascii_case(repo));
        entries.sort_by_key(|e| {
            let path = e.path.to_ascii_lowercase();
            (!named(e), aside.iter().any(|a| path.contains(a)))
        });
        // The kind that holds the entry point named after the repository is listed first.
        self.order = [0, 1, 2];
        self.order.sort_by_key(|&g| !entries.iter().any(|e| e.kind == KINDS[g].0 && e.kind != EntryKind::Library && named(e)));
        self.entries = entries;
        self.chosen = None;
        self.flows.clear();
        self.flow = None;
        self.step = 0;
        self.stale = true;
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
        push(30.0, None, Look::Section, "START FROM".into(), "".into(), &mut y);
        if self.entries.is_empty() {
            for line in pen.wrap("No program, command or library root was found in this folder.", Face::Plain, 11.5, room, window) {
                push(17.0, None, Look::Note, line, "".into(), &mut y);
            }
        }
        for group in self.order {
            let (kind, label) = &KINDS[group];
            let of_kind: Vec<usize> = (0..self.entries.len()).filter(|&i| self.entries[i].kind == *kind).collect();
            if of_kind.is_empty() {
                continue;
            }
            push(26.0, None, Look::Group, (*label).into(), of_kind.len().to_string().into(), &mut y);
            let limit = if self.all[group] || of_kind.len() <= FIRST + 2 { of_kind.len() } else { FIRST };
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
                    pen.fit(&place, Face::Plain, 11.0, room - 8.0, window),
                    &mut y,
                );
                if !chosen {
                    continue;
                }
                let inner = room - 22.0;
                if self.flows.is_empty() {
                    let why = match e.kind {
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
        self.height = y + 16.0;
        self.rows = rows;
    }

    fn row_at(&self, rail: &Rect, x: f32, y: f32) -> Option<usize> {
        if !rail.contains(x, y) || y < rail.y + HEADER_H {
            return None;
        }
        let at = y - rail.y - HEADER_H + self.scroll;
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
        Some(act)
    }

    pub fn scroll_by(&mut self, rail: &Rect, dy: f32) {
        let most = (self.height - (rail.h - HEADER_H)).max(0.0);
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
        let body = Rect { x: rail.x, y: rail.y + HEADER_H, w: rail.w, h: rail.h - HEADER_H };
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
        let mut out = vec![format!("guide: {} entry points", self.entries.len())];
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
        Flow { hops: Vec::new(), boundaries: vec![(kind, lib.to_string(), 1)], name_matched: 0 }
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
