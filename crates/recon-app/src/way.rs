//! A path as it is shown: each step with the line of code that takes it to
//! the next, in the lane of the package it is in. `lanes` says where on the
//! page these go.

use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant};

use gpui::SharedString;
use recon_core::model::{Prov, WRITES};
use recon_core::query::Flow;

use crate::canvas::short;
use crate::geom::{Rect, Tween, moving};
use crate::lanes::{self, Lanes};
use crate::scene::{Part, Scene, View, compact, lines as lines_said};

pub struct Lane {
    pub name: SharedString,
    /// How much code there is in it, as it is said.
    pub lines: SharedString,
    /// The block of the whole map it stands for.
    pub part: Option<Part>,
}

pub struct Card {
    pub name: SharedString,
    /// The file's own name and the line.
    pub place: SharedString,
    /// The code that calls the next step, or on the last what it ends with.
    pub call: SharedString,
    /// Where in that the name of what is called ends.
    pub reach: usize,
    /// It was come to by matching a name, which may be another thing of that name.
    pub guess: bool,
}

pub struct Way {
    pub lane_of: Vec<usize>,
    pub lanes: Vec<Lane>,
    pub cards: Vec<Card>,
    /// What the path comes to in the end, a line for each thing, and whether
    /// that is a write to a database.
    pub ends: Vec<(SharedString, bool)>,
    /// How far it has been scrolled, for one larger than the room there is.
    x: Tween,
    y: Tween,
    /// Bring the step being read into view at the next paint.
    pub follow: bool,
    most: (f32, f32),
}

/// A line of code without what it is assigned to or returned as: the call in it.
fn call_in(line: &str) -> String {
    let mut line = line.trim();
    for word in ["export ", "const ", "let ", "var "] {
        if let Some(rest) = line.strip_prefix(word) {
            line = match rest.split_once(" = ") {
                Some((_, value)) if word != "export " => value,
                _ => rest,
            };
        }
    }
    for word in ["return ", "await "] {
        line = line.strip_prefix(word).unwrap_or(line);
    }
    line.trim().chars().take(160).collect()
}

/// A line from where it calls `name`: a call may come after so much else on
/// its line that there is no room to show it. What closes brackets that were
/// opened before it is left off.
fn call_of(line: &str, name: &str) -> String {
    let word = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    let found = (!name.is_empty()).then(|| line.match_indices(name).find(|(at, _)| {
        let after = line[at + name.len()..].trim_start_matches(['?', '!', '.']);
        !line[..*at].ends_with(word) && (after.starts_with('(') || after.starts_with("::<") || after.starts_with('<'))
    }));
    let Some((at, _)) = found.flatten() else { return line.to_string() };
    // Back over what it is called on: `this.repo.`, `settings::`.
    let start = line[..at].char_indices().rev().take_while(|(_, c)| word(*c) || matches!(c, '.' | ':' | '?')).last().map_or(at, |(i, _)| i);
    let start = start + (line[start..].len() - line[start..].trim_start_matches(['.', ':', '?']).len());
    let mut deep = 0i32;
    let end = line[start..].char_indices().find(|(_, c)| {
        deep += match c {
            '(' | '[' | '{' => 1,
            ')' | ']' | '}' => -1,
            _ => 0,
        };
        deep < 0
    });
    let said = &line[start..end.map_or(line.len(), |(i, _)| start + i)];
    if start == 0 { said.to_string() } else { format!("\u{2026}{}", said.trim_end()) }
}

impl Way {
    /// `calls` says that each step is known to call the next; `ends` is what
    /// the last one comes to.
    pub fn new(flow: &Flow, calls: bool, ends: Vec<(String, bool)>, scene: &Scene, map: &View, root: &Path) -> Way {
        let mut files: HashMap<&str, Vec<String>> = HashMap::new();
        let mut line_of = |path: &'_ str, line: u32| -> String {
            // Held for as long as the path is put together: a path often
            // stays in one file for several steps.
            let Some(hop) = flow.hops.iter().find(|h| h.path == path) else { return String::new() };
            let lines = files.entry(hop.path.as_str()).or_insert_with(|| std::fs::read_to_string(root.join(path)).map(|t| t.lines().map(str::to_string).collect()).unwrap_or_default());
            let Some(n) = line.checked_sub(1).map(|n| n as usize).filter(|&n| n < lines.len()) else { return String::new() };
            // A chain of calls is read on over the lines it is broken into.
            let chain = lines[n + 1..].iter().map(|l| l.trim()).take_while(|l| l.starts_with('.')).take(4);
            call_in(&std::iter::once(lines[n].trim_end()).chain(chain).collect::<String>())
        };
        let mut lanes: Vec<Lane> = Vec::new();
        let mut lane_of = Vec::new();
        let mut cards = Vec::new();
        for (n, hop) in flow.hops.iter().enumerate() {
            let (part, name) = match scene.file_item(&hop.path).and_then(|f| scene.area_of(f, map)) {
                Some((part, name)) => (Some(part), name),
                // Not on the map: test code, or a file there is no more.
                None => (None, hop.path.rsplit_once('/').map(|(dir, _)| dir.to_string()).unwrap_or_else(|| "top folder".into())),
            };
            let lane = lanes.iter().position(|l| l.part == part && l.name.as_ref() == name).unwrap_or_else(|| {
                let lines = part.map(|p| lines_said(compact(scene.items[p.item].code))).unwrap_or_default();
                lanes.push(Lane { name: name.into(), lines: lines.into(), part });
                lanes.len() - 1
            });
            lane_of.push(lane);
            let at = match flow.hops.get(n + 1) {
                Some(next) => next.via_line,
                // The last step ends with what it writes, or failing that with whatever it reaches.
                None => {
                    let wrote = flow.tables.iter().find(|t| t.access & WRITES != 0).or(flow.tables.first()).map(|t| t.line);
                    wrote.or(flow.boundaries.first().map(|b| b.2)).unwrap_or(0)
                }
            };
            let call = if calls && at > 0 { line_of(&hop.path, at) } else { String::new() };
            let call = match flow.hops.get(n + 1) {
                Some(next) => call_of(&call, short(&next.name)),
                None => call,
            };
            // The last step has no next one to be named for: it is the first thing called.
            let named = flow.hops.get(n + 1).and_then(|next| call.find(&format!("{}(", short(&next.name))).map(|at| at + short(&next.name).len()));
            let reach = named.or_else(|| call.find('(').filter(|&at| !call[..at].contains(' '))).unwrap_or(0);
            let owner = hop.name.rsplit_once("::").map(|(owner, _)| short(owner).to_string());
            cards.push(Card {
                name: short(&hop.name).to_string().into(),
                place: format!("{}:{}", hop.path.rsplit('/').next().unwrap_or(&hop.path), hop.line).into(),
                call: if call.is_empty() { owner.unwrap_or_default() } else { call }.into(),
                reach,
                guess: hop.prov >= Prov::Heuristic as u8,
            });
        }
        Way { lane_of, lanes, cards, ends: ends.into_iter().map(|(said, writes)| (said.into(), writes)).collect(), x: Tween::fixed(0.0), y: Tween::fixed(0.0), follow: true, most: (0.0, 0.0) }
    }

    /// Where everything goes in a space this wide and tall, before it is
    /// scrolled, and how far it is scrolled now.
    pub fn place(&mut self, step: usize, w: f32, h: f32, now: Instant) -> (Lanes, (f32, f32)) {
        let laid = lanes::lay(&self.lane_of, self.ends.len(), w, h);
        self.most = ((laid.size.0 - w).max(0.0), (laid.size.1 - h).max(0.0));
        if std::mem::take(&mut self.follow)
            && let Some(card) = laid.cards.get(step)
        {
            let to = |from: f32, at: f32, size: f32, room: f32, most: f32| {
                let clear = 48.0f32.min(room * 0.1);
                let near = if at - clear < from { at - clear } else if at + size + clear > from + room { at + size + clear - room } else { from };
                near.clamp(0.0, most)
            };
            let glide = moving(Duration::from_millis(320));
            // What it ends in is read with the last card, and the bar at the
            // foot is over what is behind it.
            let tall = card.h + if step + 1 == laid.cards.len() { lanes::tail(self.ends.len()) } else { 0.0 };
            let (tx, ty) = (to(self.x.target(), card.x, card.w, w, self.most.0), to(self.y.target(), card.y, tall, h - 70.0, self.most.1));
            for (tween, to) in [(&mut self.x, tx), (&mut self.y, ty)] {
                if tween.target() != to {
                    tween.retarget(to, glide, now);
                }
            }
        }
        (laid, (self.x.value(now).clamp(0.0, self.most.0), self.y.value(now).clamp(0.0, self.most.1)))
    }

    pub fn scroll_by(&mut self, dx: f32, dy: f32) {
        self.x = Tween::fixed((self.x.target() - dx).clamp(0.0, self.most.0));
        self.y = Tween::fixed((self.y.target() - dy).clamp(0.0, self.most.1));
    }

    pub fn moving(&self, now: Instant) -> bool {
        self.x.active(now) || self.y.active(now)
    }

    /// The card a point is on, given what `place` returned.
    pub fn card_rect(card: &Rect, scrolled: (f32, f32), area: &Rect) -> Rect {
        Rect { x: area.x + card.x - scrolled.0, y: area.y + card.y - scrolled.1, ..*card }
    }

    pub fn describe(&self) -> Vec<String> {
        self.cards.iter().zip(&self.lane_of).enumerate().map(|(n, (c, &l))| format!("  {} [{}] {} {}{} | {}", n + 1, self.lanes[l].name, c.name, c.place, if c.guess { " (by name)" } else { "" }, c.call)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_shows_the_call_it_is_there_for() {
        for (line, name, call) in [
            ("folder.or_else(|| if scripted { None } else { settings::last_folder() });", "last_folder", "\u{2026}settings::last_folder()"),
            ("this.repo.create(input);", "create", "this.repo.create(input);"),
            ("Promise.all([this.load(a), save(b)])", "save", "\u{2026}save(b)"),
            // Not called by that name on this line.
            ("handlers[kind](input)", "book", "handlers[kind](input)"),
            ("preload(x) || load(x)", "load", "\u{2026}load(x)"),
        ] {
            assert_eq!(call_of(line, name), call);
        }
    }

    #[test]
    fn a_line_is_cut_down_to_the_call_in_it() {
        for (line, call) in [
            ("    const booking = await this.repo.create(input);", "this.repo.create(input);"),
            ("  return await send(x)", "send(x)"),
            ("let n = 3;", "3;"),
            ("self.save(item)", "self.save(item)"),
            ("export const load = async () => {", "async () => {"),
        ] {
            assert_eq!(call_in(line), call);
        }
    }
}
