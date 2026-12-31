//! Draws the map: the cards that `tree` lays out, the lines from what is open
//! to what is in it, and all of that on its way from one place to another.

use std::collections::HashMap;
use std::time::Instant;

use gpui::{App, SharedString, Window};
use recon_core::model::SymKind;

use crate::canvas::{DoorCard, Hot, Lit, MOTION, MapView};
use crate::geom::{Rect, ease};
use crate::guide::Tab;
use crate::pen::{BODY, Face, SMALL, TITLE};
use crate::scene::{Kind as Item, Part, commas, compact, lines};
use crate::surface::{self, Curve, clipped, curves, dot, raise, round};
use crate::theme::*;
use crate::tree::{Card, DOT, Kind, Plan, Row, Slab};

/// How far to the left a new card starts from, and one that goes ends up.
const SLIDE: f32 = 22.0;
/// How much of each end of an edge has no lines leaving it.
const CLEAR: f32 = 0.27;
/// How far they go straight out from it before they turn.
const OUT: f32 = 6.0;
/// The words on what is new start to come this far through.
const HANDOVER: f32 = 0.3;

/// The map on its way from how it was to how it is.
pub(crate) struct Turn {
    /// Everything where it was at the start.
    pub from: Plan,
    pub doors: Vec<DoorCard>,
    pub start: Instant,
    cards: HashMap<(usize, usize), Rect>,
    rows: HashMap<Part, Rect>,
    slabs: HashMap<(usize, Part), Rect>,
}

impl Turn {
    pub fn new(from: Plan, doors: Vec<DoorCard>, start: Instant) -> Turn {
        let cards = from.cards.iter().map(|c| ((c.of, c.group), c.rect)).collect();
        let rows = from.cards.iter().flat_map(|c| &c.rows).map(|r| (r.part, r.rect)).collect();
        let slabs = from.cards.iter().flat_map(|c| &c.slabs).map(|s| ((s.of, s.part), s.rect)).collect();
        Turn { from, doors, start, cards, rows, slabs }
    }
}

/// How a row is drawn besides where it is.
struct Look {
    name: Tint,
    /// At its right end, the first of these there is room for.
    said: Vec<String>,
    said_in: Tint,
    /// The dot the line to it ends in: how large, and its colour.
    dot: (f32, Tint),
}

/// So many files, and what they do.
fn files_said(n: u32, one: &str, many: &str) -> Vec<String> {
    let (files, does) = if n == 1 { ("1 file".to_string(), one) } else { (format!("{n} files"), many) };
    vec![format!("{files} {does}"), files]
}

/// Which way two things use each other, and with `times` how often.
fn use_said(used: u64, uses: u64, times: bool) -> Vec<String> {
    let (said, n) = if used >= uses { ("used by it", used) } else { ("uses it", uses) };
    let often = if n == 1 { "once".to_string() } else { format!("{} times", commas(n)) };
    times.then(|| format!("{said} {often}")).into_iter().chain([said.to_string()]).collect()
}

impl MapView {
    /// How far through the turn is, if there is one.
    fn turned(&self) -> Option<(&Turn, f32)> {
        self.turn.as_ref().map(|turn| (turn, ease(self.now.saturating_duration_since(turn.start).as_secs_f32() / MOTION.as_secs_f32())))
    }

    /// Where a card is at this moment, and how much of it is to be seen.
    fn card_now(&self, card: &Card) -> (Rect, f32) {
        let Some((turn, t)) = self.turned() else { return (card.rect, 1.0) };
        match turn.cards.get(&(card.of, card.group)) {
            Some(from) => (from.toward(&card.rect, t), 1.0),
            None => (Rect { x: card.rect.x - SLIDE * (1.0 - t), ..card.rect }, t),
        }
    }

    fn row_now(&self, card: &Card, row: &Row) -> (Rect, f32) {
        let Some((turn, t)) = self.turned() else { return (row.rect, 1.0) };
        match turn.rows.get(&row.part) {
            Some(from) => (from.toward(&row.rect, t), 1.0),
            // What was not listed before comes with the card it is on.
            None => {
                let on = self.card_now(card).0;
                (Rect { x: row.rect.x + on.x - card.rect.x, w: (row.rect.w + on.w - card.rect.w).max(0.0), ..row.rect }, t)
            }
        }
    }

    /// How far what is listed on a card stands off it. The packages do beside
    /// what is open, and come down again when they have the window.
    fn stands(&self, card: &Card) -> f32 {
        let now = |kind: Kind| if kind == Kind::First { 1.0 } else { 0.0 };
        let to = now(card.kind);
        let from = self.turned().and_then(|(turn, t)| Some((turn.from.cards.iter().find(|c| (c.of, c.group) == (card.of, card.group))?, t)));
        from.map_or(to, |(from, t)| now(from.kind) * (1.0 - t) + to * t)
    }

    fn slab_now(&self, slab: &Slab) -> (Rect, f32) {
        let Some((turn, t)) = self.turned() else { return (slab.rect, 1.0) };
        match turn.slabs.get(&(slab.of, slab.part)) {
            Some(from) => (from.toward(&slab.rect, t), 1.0),
            None => (slab.rect, t),
        }
    }

    /// The map with everything where it is at this moment.
    pub(crate) fn plan_now(&self) -> Plan {
        let mut now = self.plan.clone();
        if self.turn.is_some() {
            for (card, laid) in now.cards.iter_mut().zip(&self.plan.cards) {
                card.rect = self.card_now(laid).0;
                card.rows.iter_mut().zip(&laid.rows).for_each(|(r, l)| r.rect = self.row_now(laid, l).0);
                card.slabs.iter_mut().zip(&laid.slabs).for_each(|(s, l)| s.rect = self.slab_now(l).0);
            }
        }
        now
    }

    /// Finds how much room the names on each card need.
    fn measure(&mut self, window: &mut Window) {
        for card in self.plan.cards.iter_mut().filter(|c| c.name_w == 0.0) {
            let face = if card.kind == Kind::Inner { Face::Plain } else { Face::Strong };
            let widest = card.rows.iter().map(|r| self.pen.width(&r.name.clone().into(), if r.open { Face::Strong } else { face }, BODY, window)).fold(1.0, f32::max);
            card.name_w = (widest + 20.0).min(card.rect.w * 0.45);
        }
        // One column of names down all the cards of packages.
        let packages = || self.plan.cards.iter().filter(|c| c.kind != Kind::Inner);
        let widest = packages().map(|c| c.name_w).fold(0.0, f32::max);
        self.plan.cards.iter_mut().filter(|c| c.kind != Kind::Inner).for_each(|c| c.name_w = widest);
    }

    /// What a row says it is for, and how much of that is to be seen yet.
    fn told_of(&self, part: Part) -> Option<(SharedString, f32)> {
        let scene = self.scene.as_ref().filter(|_| !part.rest)?;
        let item = &scene.items[part.item];
        let seen = self.abouts.seen(&item.key, self.now);
        if let Some(said) = self.abouts.of(&item.key) {
            return Some((said.clone(), seen));
        }
        if matches!(item.kind, Item::Sym(_)) {
            let functions = item.children.iter().filter(|&&c| matches!(scene.items[c].kind, Item::Sym(SymKind::Function | SymKind::Method))).count();
            return (functions > 0).then(|| (if functions == 1 { "1 function".into() } else { format!("{functions} functions").into() }, 1.0));
        }
        // Failing that, what is in it.
        let names = self.abouts.names(&item.key);
        (!names.is_empty()).then(|| (names.join(", ").into(), seen))
    }

    fn look_of(&self, card: &Card, row: &Row) -> Look {
        let part = row.part;
        let over = self.hover == Some(part);
        let (wide, last) = (card.wide(), card.last);
        let size = match card.kind {
            _ if row.size == 0 && part.rest => Vec::new(),
            Kind::First => vec![compact(row.size)],
            Kind::Home => vec![lines(compact(row.size))],
            Kind::Inner if last || (wide && (row.open || over)) => vec![lines(compact(row.size))],
            Kind::Inner => Vec::new(),
        };
        let mut look = Look { name: if part.rest { SOFT } else { TEXT }, said: size, said_in: SOFT, dot: (3.0, WIRE) };
        if row.test {
            look.said.insert(0, format!("{} of test code", lines(compact(row.size))));
        }
        if row.open {
            look.dot = (10.0, ACCENT);
            look.said_in = TEXT;
        }
        if let Some((lit, of)) = &self.lit {
            match of.get(&part) {
                Some(&(first, second)) => {
                    let (said, tint, mark) = match lit {
                        Lit::Table if first > 0 => (files_said(first, "writes it", "write it"), WRITES, WRITES_MARK),
                        Lit::Table => (files_said(second, "reads it", "read it"), TEXT, TEXT),
                        Lit::Changed => (files_said(first, "changed", "changed"), TEXT, TEXT),
                        Lit::Domain => (Vec::new(), SOFT, TEXT),
                    };
                    look.said.splice(0..0, said);
                    look.said_in = tint;
                    if !row.open {
                        look.dot = (6.0, mark);
                    }
                }
                None if !row.open => look.name = SOFT,
                None => {}
            }
            return look;
        }
        if row.open {
            return look;
        }
        match self.touched.get(&part) {
            Some(&(used, uses)) => {
                look.dot = (6.0, if used >= uses { ACCENT } else { TEXT });
                look.name = if part.rest { SOFT } else { TEXT };
                if card.kind == Kind::First || wide {
                    look.said.splice(0..0, use_said(used, uses, over));
                    look.said_in = TEXT;
                }
            }
            // Something is open here that it has nothing to do with.
            None if self.plan.cards.iter().any(|c| c.of == card.of && c.open_row().is_some()) => look.name = SOFT,
            None => {}
        }
        look
    }

    pub(crate) fn paint_map(&mut self, area: &Rect, alpha: f32, window: &mut Window, cx: &mut App) {
        self.measure(window);
        let t = self.turned().map_or(1.0, |t| t.1);
        // What the words on it do lags behind what they are on.
        let told = |seen: f32| ((seen - HANDOVER) / (1.0 - HANDOVER)).clamp(0.0, 1.0);
        if let Some(turn) = &self.turn {
            let fade = (1.0 - t * 2.2).max(0.0) * alpha;
            for card in turn.from.cards.iter().filter(|c| fade > 0.01 && !self.plan.cards.iter().any(|n| (n.of, n.group) == (c.of, c.group))) {
                let at = |r: &Rect| Rect { x: r.x - SLIDE * t, ..*r };
                self.paint_card(area, card, &at(&card.rect), fade, fade, window, cx);
                for row in &card.rows {
                    self.paint_row(area, card, &card.rect, row, &at(&row.rect), fade, window, cx);
                }
            }
            // Boxes that go: those that are still there fly to where they are now.
            for slab in turn.from.cards.iter().flat_map(|c| &c.slabs) {
                if fade > 0.01 && !self.plan.cards.iter().any(|c| c.slabs.iter().any(|s| (s.of, s.part) == (slab.of, slab.part))) {
                    round(window, &off(area, &slab.rect), 2.0, col(L3, fade));
                }
            }
            if self.doors.is_empty() {
                turn.doors.iter().for_each(|card| self.paint_door(area, card, &card.rect, fade, fade, window, cx));
            }
        }
        let doors_new = self.turn.as_ref().is_some_and(|t| t.doors.is_empty());
        for card in &self.doors {
            let seen = if doors_new { t } else { 1.0 };
            self.paint_door(area, card, &card.rect, seen * alpha, told(seen) * alpha, window, cx);
        }
        // Clear of the buttons over it, which stay where they are.
        let sheet = Rect { y: area.y + self.sheet_top(), h: area.h - self.sheet_top(), ..*area };
        clipped(window, &sheet, |window| {
            for card in &self.plan.cards {
                let (r, seen) = self.card_now(card);
                self.paint_card(area, card, &r, seen * alpha, told(seen) * alpha, window, cx);
                let head = card.body.y - card.rect.y;
                let body = if card.kind == Kind::Inner { Rect { y: r.y + head, h: (r.h - head - 10.0).max(0.0), ..r } } else { r };
                let clip = off(area, &body);
                clipped(window, &clip, |window| {
                    for (name, y) in &card.heads {
                        self.pen.text(&(*name).into(), Face::Plain, area.x + r.x + 16.0, area.y + y + 2.0, SMALL, col(SOFT, told(seen) * alpha), window, cx);
                    }
                    for row in &card.rows {
                        let (at, seen) = self.row_now(card, row);
                        if at.intersects(&body) {
                            self.paint_row(area, card, &r, row, &at, seen * alpha, window, cx);
                        }
                    }
                    if card.kind == Kind::Inner && card.height > card.body.h + 0.5 {
                        surface::scrollbar(window, &Rect { w: clip.w + 1.0, ..clip }, card.height, card.scroll);
                    }
                });
            }
            for card in &self.plan.cards {
                for slab in &card.slabs {
                    self.paint_slab(area, card, slab, alpha, window, cx);
                }
            }
            self.paint_lines(area, t, alpha, window);
            if let Some(card) = self.plan.cards.iter().find(|c| c.kind != Kind::Inner && c.height > c.body.h + 0.5) {
                let body = off(area, &card.body);
                surface::scrollbar(window, &Rect { w: body.w + 9.0, ..body }, card.height, card.scroll);
            }
        });
        if self.plan.cards.iter().all(|c| c.rows.is_empty()) && self.turn.is_none() {
            let y = area.y + 16.0 + self.sheet_top();
            self.pen.text(&"There is no Rust, Python, TypeScript or JavaScript here to map.".into(), Face::Plain, area.x + 24.0, y, BODY, col(SOFT, alpha), window, cx);
        }
        if self.guide.tab == Tab::Map && !self.playing() {
            let doors = self.doors.iter().map(|c| (Rect { x: area.x + c.rect.x, y: area.y + c.rect.y, ..c.rect }, Hot::Page(c.door.tab)));
            self.hot.extend(doors);
        }
    }

    /// The card itself, with its name and what is said of it as a whole.
    #[allow(clippy::too_many_arguments)]
    fn paint_card(&self, area: &Rect, card: &Card, at: &Rect, alpha: f32, ink: f32, window: &mut Window, cx: &mut App) {
        if card.rows.is_empty() {
            return;
        }
        let r = off(area, at);
        let pen = &self.pen;
        raise(window, &r, L1, 8.0, alpha);
        // Cut to the room there will be, not to what there is on the way.
        let mut room = card.rect.w - 32.0;
        clipped(window, &r, |window| {
            if card.kind == Kind::Inner && card.wide() {
                let size: SharedString = lines(compact(card.size)).into();
                let wide = pen.width(&size, Face::Plain, SMALL, window);
                pen.text(&size, Face::Plain, r.x + r.w - 16.0 - wide, r.y + 19.0, SMALL, col(SOFT, ink), window, cx);
                room -= wide + 12.0;
            }
            let title = pen.fit(&card.title, Face::Strong, TITLE, room, window);
            pen.text(&title, Face::Strong, r.x + 16.0, r.y + 14.0, TITLE, col(TEXT, ink), window, cx);
            if let Some((said, seen)) = self.told_of(Part::of(card.of)).filter(|_| card.said) {
                let said = pen.fit(&said, Face::Plain, SMALL, card.rect.w - 32.0, window);
                pen.text(&said, Face::Plain, r.x + 16.0, r.y + 36.0, SMALL, col(SOFT, ink * seen), window, cx);
            }
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_row(&self, area: &Rect, card: &Card, card_now: &Rect, row: &Row, at: &Rect, alpha: f32, window: &mut Window, cx: &mut App) {
        let r = off(area, at);
        let pen = &self.pen;
        let look = self.look_of(card, row);
        let over = self.hover == Some(row.part) && !self.playing();
        let stands = self.stands(card);
        if row.open {
            raise(window, &r, L3, 5.0, alpha);
        } else if stands > 0.0 {
            raise(window, &r, L2, 5.0, alpha * stands);
            if over {
                raise(window, &r, L3, 5.0, alpha * 0.6);
            }
        } else if over {
            raise(window, &r, L2, 5.0, alpha);
        } else if row.band {
            round(window, &r, 5.0, col(BAND, alpha));
        }
        // In the middle of a row, and at the top of anything taller.
        let y = r.y + ((r.h - BODY.line) / 2.0).floor().min(9.0);
        let small = y + 1.5;
        let left = r.x + 10.0;
        // Where words go is worked out for where the row will be.
        let room = row.rect.w - 20.0;
        let face = if row.open || (card.kind != Kind::Inner && !row.part.rest) { Face::Strong } else { Face::Plain };
        let own = pen.width(&row.name.clone().into(), face, BODY, window);
        let said = look.said.iter().map(|s| SharedString::from(s.clone())).find(|s| own.min(card.name_w) + 12.0 + pen.width(s, Face::Plain, SMALL, window) <= room);
        let said_w = said.as_ref().map_or(0.0, |s| pen.width(s, Face::Plain, SMALL, window) + 12.0);
        // What it is for has a column of its own, where there is room for one.
        // On something tall that is under its name, over as many lines as it takes.
        let tall = card.kind == Kind::First && row.rect.h >= 56.0;
        if let Some((about, seen)) = tall.then(|| self.told_of(row.part)).flatten() {
            let most = (((row.rect.h - 38.0) / SMALL.line) as usize).clamp(1, 4);
            let mut lines = pen.wrap(&about, Face::Plain, SMALL, room, window);
            if lines.len() > most {
                let rest = lines.split_off(most - 1).join(" ");
                lines.push(pen.fit(&rest, Face::Plain, SMALL, room, window));
            }
            clipped(window, &r, |window| {
                for (n, line) in lines.iter().enumerate() {
                    let line = pen.fit(line, Face::Plain, SMALL, room, window);
                    pen.text(&line, Face::Plain, left, y + BODY.line + 3.0 + n as f32 * SMALL.line, SMALL, col(SOFT, alpha * seen * stands), window, cx);
                }
            });
        }
        let about = (!tall && card.wide() && (card.kind != Kind::Home || card.slabs.iter().all(|s| s.rect.y > row.rect.y || s.rect.y + s.rect.h <= row.rect.y))).then(|| self.told_of(row.part)).flatten();
        let beside = card.slabs.iter().any(|s| s.rect.y == row.rect.y);
        let names = if about.is_some() || beside { card.name_w.min(room - said_w) } else { room - said_w };
        let name = pen.fit_ends(&row.name, face, BODY, names - if about.is_some() || beside { 8.0 } else { 0.0 }, window);
        clipped(window, &r, |window| {
            pen.text(&name, face, left, y, BODY, col(look.name, alpha), window, cx);
            if let Some(said) = &said {
                pen.text_to(said, Face::Plain, r.x + r.w - 10.0, small, SMALL, col(look.said_in, alpha), window, cx);
            }
            let left_over = room - names.max(own.min(names)) - said_w;
            if let Some((about, seen)) = about.filter(|_| left_over > 48.0) {
                let about = pen.fit(&about, Face::Plain, SMALL, left_over, window);
                // On a card that is still growing, only as far as what is said after it.
                let free = Rect { w: (r.w - 10.0 - said_w).max(0.0), ..r };
                clipped(window, &free, |window| pen.text(&about, Face::Plain, left + names, small, SMALL, col(SOFT, alpha * seen), window, cx));
            }
        });
        // The dot its line ends in stands beside it. The packages have no
        // lines to them, and only those that matter now have a dot.
        let (size, tint) = look.dot;
        let middle = y + BODY.line / 2.0;
        match card.kind {
            Kind::Inner => {
                let x = area.x + card_now.x + DOT;
                if row.open {
                    dot(window, x, middle, 18.0, col(ACCENT, 0.22 * alpha));
                }
                dot(window, x, middle, size, col(tint, alpha));
            }
            _ if size == 6.0 => dot(window, r.x + 4.0, middle, 5.0, col(tint, alpha)),
            _ => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_slab(&self, area: &Rect, card: &Card, slab: &Slab, alpha: f32, window: &mut Window, cx: &mut App) {
        let (at, seen) = self.slab_now(slab);
        let r = off(area, &at);
        if !r.intersects(area) {
            return;
        }
        let open = !slab.part.rest && self.path.contains(&slab.part.item);
        let over = self.hover == Some(slab.part) && !self.playing();
        let lit = self.lit.as_ref().map(|(_, of)| of.contains_key(&slab.part) || self.lit_rest.contains(&slab.part));
        let near = self.lit.is_none() && self.touched.contains_key(&slab.part);
        let back = if lit == Some(false) && !open { BACK } else { 1.0 };
        let tint = if open { ACCENT } else if over || near || lit == Some(true) { top_of(L3) } else { L3 };
        round(window, &r, 2.0, col(tint, alpha * seen * back));
        // A name on a box is whole or not there.
        if card.last && !slab.name.is_empty() && slab.rect.h >= 20.0 && slab.rect.w > 28.0 {
            let name: SharedString = slab.name.clone().into();
            if self.pen.width(&name, Face::Plain, SMALL, window) + 16.0 <= slab.rect.w {
                let ink = col(if open { ON_ACCENT } else if slab.part.rest || back < 1.0 { SOFT } else { TEXT }, alpha * seen);
                clipped(window, &r, |window| {
                    self.pen.text(&name, Face::Plain, r.x + 8.0, r.y + (r.h - SMALL.line) / 2.0, SMALL, ink, window, cx);
                });
            }
        }
    }

    /// A line from what is open on each card to everything on the next, and
    /// the way the reader has come among them.
    fn paint_lines(&self, area: &Rect, t: f32, alpha: f32, window: &mut Window) {
        for card in self.plan.cards.iter().filter(|c| c.kind == Kind::Inner) {
            let Some((before, open)) = self.plan.cards.iter().find_map(|c| Some((c, c.open_row().filter(|r| r.part == Part::of(card.of))?))) else { continue };
            let ((from, _), (from_card, _), (to, seen)) = (self.row_now(before, open), self.card_now(before), self.card_now(card));
            let edge = area.x + from_card.x + from_card.w;
            let x2 = area.x + to.x + 6.0;
            // How much of the edge of what is open is in view. Scrolled out of
            // sight, its lines come from the end of the card it went past.
            let (top, end) = (before.body.y.max(from_card.y + 8.0), (before.body.y + before.body.h).min(from_card.y + from_card.h - 8.0));
            // They keep to the middle of it, well clear of its corners.
            let clear = (from.h * CLEAR).max(9.0);
            let (lo, hi) = ((from.y + clear).clamp(top, end.max(top)), (from.y + from.h - clear).clamp(top, end.max(top)));
            let x0 = if hi > lo { area.x + from.x + from.w } else { edge };
            let shown = |y: f32| y >= card.body.y - 1.0 && y <= card.body.y + card.body.h + 1.0;
            // They leave side by side down that edge, in the order they arrive.
            let middles = || card.rows.iter().map(|row| self.row_now(card, row).0).map(|at| at.y + at.h / 2.0).filter(|&y| shown(y));
            let leaves = spread((lo, hi), (middles().fold(f32::MAX, f32::min), middles().fold(f32::MIN, f32::max)));
            // Those that go furthest turn first, which keeps them apart on a
            // long way up or down. On a short one they turn midway.
            let furthest = middles().map(|y| (y - leaves(y)).abs()).fold(1.0, f32::max);
            let steep = (furthest / (x2 - x0 - OUT).max(1.0) / 4.0).min(1.0);
            let bend = |y: f32| 0.5 + steep * (0.2 - 0.38 * (y - leaves(y)).abs() / furthest);
            let (mut grey, mut green) = (Vec::new(), None);
            for row in &card.rows {
                let at = self.row_now(card, row).0;
                let y = at.y + at.h / 2.0;
                if !shown(y) {
                    continue;
                }
                let size = self.look_of(card, row).dot.0;
                let line = Curve { from: (x0, area.y + leaves(y)), turns: (x0 + OUT, x2), bend: bend(y), to: (area.x + to.x + DOT - size / 2.0, area.y + y) };
                if row.open { green = Some(line) } else { grey.push(line) }
            }
            // A new card's lines are drawn from what was opened to what is in it.
            let clip = Rect { x: x0 - 2.0, y: area.y, w: (area.x + to.x + DOT - x0 + 4.0) * if seen < 1.0 { t } else { 1.0 }, h: area.h };
            clipped(window, &clip, |window| {
                curves(window, &grey, 1.0, col(WIRE, alpha * 0.85));
                green.iter().for_each(|&line| curves(window, &[line], 1.5, col(ACCENT, alpha)));
            });
            // The edge they leave from, over where they meet it.
            let body = Rect { x: from_card.x, w: from_card.w, ..before.body };
            // As quiet as its other edges: the light one above, or on a light surface the dark one below.
            let edge = if is_light() { LOW } else { top_of(L3) };
            clipped(window, &off(area, &body), |window| surface::side(window, &off(area, &from), 5.0, 1.0, col(edge, alpha * seen)));
        }
    }
}

/// Where along an edge a line leaves for somewhere among `to`. They are as far
/// apart as where they go if there is room for that, and as near level as can be.
fn spread(edge: (f32, f32), to: (f32, f32)) -> impl Fn(f32) -> f32 {
    let (room, wanted) = (edge.1 - edge.0, (to.1 - to.0).max(0.0));
    let part = if wanted > room { room / wanted } else { 1.0 };
    let start = to.0.clamp(edge.0, (edge.1 - wanted * part).max(edge.0));
    move |y| start + (y - to.0) * part
}

/// A place on the map, in the window.
fn off(area: &Rect, r: &Rect) -> Rect {
    Rect { x: area.x + r.x, y: area.y + r.y, ..*r }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_leave_side_by_side() {
        // More than the edge has room for: they have all of it.
        let at = spread((100.0, 200.0), (50.0, 850.0));
        assert_eq!((at(50.0), at(450.0), at(850.0)), (100.0, 150.0, 200.0));
        // Room for them as they are: level where they can be, and at an end if not.
        let at = spread((100.0, 200.0), (120.0, 170.0));
        assert_eq!((at(120.0), at(170.0)), (120.0, 170.0));
        let at = spread((400.0, 500.0), (120.0, 170.0));
        assert_eq!((at(120.0), at(170.0)), (400.0, 450.0));
        let at = spread((100.0, 200.0), (820.0, 870.0));
        assert_eq!((at(820.0), at(870.0)), (150.0, 200.0));
        // Out of sight, or only one of them.
        assert_eq!(spread((100.0, 100.0), (20.0, 700.0))(300.0), 100.0);
        assert_eq!(spread((100.0, 200.0), (150.0, 150.0))(150.0), 150.0);
    }
}
