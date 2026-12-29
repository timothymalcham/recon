//! Draws the window: the bar, the map, the path being read, the panel on the
//! right and what comes up over them. What there is to draw is in `canvas`.

use std::collections::HashMap;
use std::time::Instant;

use gpui::{
    App, Bounds, Context, CursorStyle, DispatchPhase, Element, ElementId, ElementInputHandler, Entity, GlobalElementId, Hitbox, HitboxBehavior, Hsla, InspectorElementId, InteractiveElement,
    IntoElement, LayoutId, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, PinchEvent, Pixels, Render, ScrollEvent, SharedString, Style, Styled, Window, div, relative,
};
use recon_core::index::Stage;

use crate::canvas::{BAR_H, DOORS_H, DoorCard, Hot, How, Lit, MINI, MINI_SCALE, MOTION, MapView, SetHit, Side};
use crate::geom::{Rect, ease};
use crate::guide::{Small, Tab};
use crate::pen::{BODY, Face, SMALL, TITLE};
use crate::scene::{Kind, Part, View, commas, compact};
use crate::settings::Choice;
use crate::surface::{self, clipped, raise, ring, round, rule, shadow, wedge, well, wire};
use crate::theme::*;
use crate::treemap::Cell;
use crate::way::Way;

/// How far back something steps while something else is picked out.
const BACK: f32 = 0.4;
/// And how far back its words do, which are still to be read.
const BACK_INK: f32 = 0.65;
/// While the map is gone into or come out of, the names on the old one are
/// gone by this far through it, and those on the new one start to come.
const HANDOVER: f32 = 0.4;

/// How much is left of what goes and how much there is of what comes, when
/// one fills the window after the other. Most of the first is gone before
/// the second is seen, so that no two texts are read through each other,
/// and they overlap a little, so that the window is never empty.
fn turned(t: f32) -> (f32, f32) {
    ((1.0 - t / 0.5).clamp(0.0, 1.0), ((t - 0.25) / 0.75).clamp(0.0, 1.0))
}

/// How one cell of the map is drawn besides where it is.
#[derive(Clone)]
struct Look {
    level: Tint,
    strong: bool,
    alpha: f32,
    /// How much of its words is to be seen, whatever is seen of the rest.
    ink: f32,
    /// Something else is picked out.
    back: bool,
    /// Only its name and what is said of it, without what it is for.
    brief: bool,
    ring: bool,
    /// Said of it in place of its size: the first of these there is room for.
    said: Option<(Vec<String>, Tint)>,
}

impl Look {
    fn new(level: Tint, strong: bool) -> Look {
        Look { level, strong, alpha: 1.0, ink: 1.0, back: false, brief: false, ring: false, said: None }
    }

    fn tint(&self, tint: Tint) -> Hsla {
        if self.back { col(TEXT, self.ink * BACK_INK) } else { col(tint, self.ink) }
    }

    /// What is said in `room`, if anything fits.
    fn say(&self, size: &str, room: f32, pen: &crate::pen::Pen, window: &mut Window) -> Option<(SharedString, Hsla)> {
        let own = [size.to_string()];
        let (says, tint) = self.said.as_ref().map_or((&own[..], SOFT), |(says, tint)| (&says[..], *tint));
        let said = says.iter().map(|s| SharedString::from(s.clone())).find(|s| pen.width(s, Face::Plain, SMALL, window) <= room)?;
        Some((said, self.tint(tint)))
    }
}

/// Choices offered for the token limit.
const CAPS: [(Option<i64>, &str); 4] = [(Some(100_000), "100k"), (Some(300_000), "300k"), (Some(1_000_000), "1M"), (None, "No limit")];

impl MapView {
    /// Where every cell of the map is at this moment, by what it is of.
    pub(crate) fn rects_now(&self) -> HashMap<Part, Rect> {
        // What is left of the smaller parts goes by the name of their block: the block has it.
        self.plan.cells.iter().filter(|c| c.block != Some(c.part)).map(|c| (c.part, self.rect_now(c).0)).collect()
    }

    /// Where a cell of the map is at this moment, and how much of it is to be seen.
    fn rect_now(&self, cell: &Cell) -> (Rect, f32) {
        let Some(turn) = &self.turn else { return (cell.rect, 1.0) };
        let t = ease(self.now.saturating_duration_since(turn.start).as_secs_f32() / MOTION.as_secs_f32());
        let (w, h) = (self.area().w, self.area().h);
        let whole = Rect { x: 0.0, y: 0.0, w, h };
        match &turn.how {
            How::Slide(from) => match from.get(&cell.part).filter(|_| cell.block != Some(cell.part)) {
                Some(from) => (from.toward(&cell.rect, t), 1.0),
                None => (cell.rect, t),
            },
            How::Into(at) => (cell.rect.carried(&whole, &at.toward(&whole, t)), t),
            How::Out(at) => (cell.rect.carried(at, &whole.toward(at, t)), t),
        }
    }

    pub(crate) fn paint(&mut self, whole: Bounds<Pixels>, hitbox: &Hitbox, window: &mut Window, cx: &mut App) {
        let begun = Instant::now();
        let gap = self.stats.last_start.map(|at| begun.duration_since(at).as_secs_f32() * 1000.0);
        self.stats.last_start = Some(begun);

        let whole = Rect { x: whole.origin.x.into(), y: whole.origin.y.into(), w: whole.size.width.into(), h: whole.size.height.into() };
        if self.tick(whole, begun) {
            window.request_animation_frame();
        }
        self.hot.clear();
        self.settings_hits.clear();
        surface::fill(window, &whole, col(L0, 1.0));
        if self.scene.is_none() {
            self.paint_waiting(window, cx);
        } else {
            let area = self.area();
            self.write_blurbs(window);
            self.write_doors(window);
            clipped(window, &area, |window| self.paint_middle(&area, window, cx));
            let bar = self.bar_rect();
            clipped(window, &bar, |window| self.paint_bar(&bar, window, cx));
            self.paint_side(window, cx);
            if self.guide.ways_open && self.playing() {
                let x = self.hot.iter().find(|(_, hot)| *hot == Hot::Ways).map_or(area.x, |(r, _)| r.x);
                self.guide.paint_ways(&self.pen, &area, x, window, cx);
            }
            if self.guide.finding {
                self.guide.paint_find(&self.pen, &whole, window, cx);
            }
        }
        if self.settings_open {
            self.paint_settings(window, cx);
        }
        if self.hot_hover.is_some() || self.hover.is_some() {
            window.set_cursor_style(CursorStyle::PointingHand, hitbox);
        }
        let spent = begun.elapsed().as_secs_f32() * 1000.0;
        if let Some(gap) = gap {
            self.stats.frames.push((gap, spent));
            // Only a script reads these, and a window may be open for days.
            if self.script.is_none() && self.stats.frames.len() > 600 {
                self.stats.frames.drain(..300);
            }
        }
    }

    /// The map or the path being read, or the timeline over either.
    fn paint_middle(&mut self, area: &Rect, window: &mut Window, cx: &mut App) {
        let (left, way) = turned(self.play.as_ref().map_or(0.0, |p| p.mix.value(self.now)));
        let (map, page) = turned(self.page_mix.value(self.now));
        if left * map > 0.001 {
            self.paint_map(area, left * map, window, cx);
        }
        if left * page > 0.001 {
            // Its cards come up a little way as they are first seen, and one
            // page takes over from another without the window going dark.
            let new = self.page_new.value(self.now);
            let rise = if crate::geom::reduced() { 0.0 } else { (1.0 - new) * 10.0 };
            let small = self.small();
            let full = self.area_w();
            self.guide.paint_page(&self.pen, area, full, rise, left * page * (0.4 + 0.6 * new), &small, window, cx);
        }
        if way > 0.001 {
            self.paint_way(area, way, window, cx);
        }
        if self.timeline.shown() {
            let repo = self.repo_name.to_string();
            let scene = &self.scene;
            let on_map = |path: &str| scene.as_ref().is_some_and(|s| s.file_item(path).is_some());
            self.timeline.paint(&self.pen, area, &repo, self.now, &on_map, window, cx);
            if self.timeline.is_open() {
                self.hot.retain(|(r, _)| r.y < BAR_H);
            }
        }
    }

    /// The whole map drawn small, with what the page is about picked out.
    fn small(&self) -> Small {
        let cells = self.mini.cells.iter().filter(|c| c.block.is_none()).map(|c| {
            let on = self.page_lit.get(&c.part);
            (c.rect, if on.is_some() { WIRE } else { L2 }, self.guide.tab == Tab::Tables && on.is_some_and(|n| n.0 > 0))
        });
        Small { size: (MINI.0 * MINI_SCALE, MINI.1 * MINI_SCALE), cells: cells.collect() }
    }

    // ---- the map -----------------------------------------------------------------

    /// Cuts the names in each door to the two lines there are for them.
    fn write_doors(&mut self, window: &mut Window) {
        let pen = &self.pen;
        for card in self.doors.iter_mut().filter(|c| c.lines.is_none()) {
            let room = card.rect.w - 20.0;
            let lines = pen.wrap(&card.door.names, Face::Plain, SMALL, room, window);
            let mut out: Vec<SharedString> = lines.iter().take(1).map(|l| pen.fit(l, Face::Plain, SMALL, room, window)).collect();
            if lines.len() > 1 {
                out.push(pen.fit(&lines[1..].join(" "), Face::Plain, SMALL, room, window));
            }
            card.lines = Some(out);
        }
    }

    /// One of the doors to a page, over the whole map.
    #[allow(clippy::too_many_arguments)]
    fn paint_door(&self, area: &Rect, card: &DoorCard, at: &Rect, alpha: f32, ink: f32, window: &mut Window, cx: &mut App) {
        let r = Rect { x: area.x + at.x, y: area.y + at.y, ..*at };
        let (pen, door) = (&self.pen, &card.door);
        let over = self.hot_hover == Some(Hot::Page(door.tab));
        raise(window, &r, if over { L2 } else { L1 }, 6.0, alpha);
        clipped(window, &r, |window| {
            let wide = pen.text(&door.title.into(), Face::Strong, r.x + 10.0, r.y + 5.0, BODY, col(TEXT, ink), window, cx);
            let count = pen.fit(&door.count, Face::Plain, SMALL, r.w - wide - 28.0, window);
            pen.text(&count, Face::Plain, r.x + 18.0 + wide, r.y + 6.0, SMALL, col(SOFT, ink), window, cx);
            for (n, line) in card.lines.iter().flatten().enumerate() {
                pen.text(line, Face::Plain, r.x + 10.0, r.y + 26.0 + n as f32 * SMALL.line, SMALL, col(SOFT, ink), window, cx);
            }
        });
    }

    fn look_of(&self, cell: &Cell) -> Look {
        let part = cell.part;
        let block = cell.block.unwrap_or(part);
        let mut level = if cell.block.is_some() { 2 } else { 1 };
        let over = self.hover.filter(|_| !self.playing());
        let mut look = Look::new(L1, cell.block.is_none() && !part.rest);
        // What stands on something that is raised is raised with it, by as
        // much: a part is always lighter than the block under it.
        if cell.block.is_some() {
            level += usize::from(self.selected == Some(block)) + usize::from(over == Some(block));
        }
        if let Some(picked) = self.selected {
            let home = self.plan.cell(picked).map(|c| c.block.unwrap_or(c.part));
            let inside = home != Some(picked);
            if part == picked {
                level += 1;
                look.ring = true;
            } else if (part == home.unwrap_or(part) && cell.block.is_none() && home.is_some()) || (home == Some(block) && !inside) {
                // The block it is in, or its own parts.
            } else {
                look.brief = true;
                let whole = cell.block.is_none() || home == Some(block);
                let (used, uses) = if whole {
                    (self.near.uses.get(&part).copied().unwrap_or(0), self.near.used_by.get(&part).copied().unwrap_or(0))
                } else {
                    self.touched.get(&part).copied().unwrap_or((0, 0))
                };
                if used + uses == 0 {
                    look.back = true;
                } else {
                    // Which of the two uses the other is said in words, with
                    // an arrow that goes the way the use does.
                    let me = self.scene.as_ref().filter(|_| !picked.rest).map(|s| s.items[picked.item].title.clone());
                    let (mark, does, n) = if used >= uses { ("\u{2190}", "used by", used) } else { ("\u{2192}", "uses", uses) };
                    let times = format!("{}\u{d7}", commas(n));
                    let mut says = Vec::new();
                    if whole {
                        says.extend(me.map(|me| format!("{mark} {does} {me}, {times}")));
                        says.push(if used >= uses { format!("{mark} used {times}") } else { format!("{mark} uses it {times}") });
                    }
                    says.push(format!("{mark} {times}"));
                    look.said = Some((says, TEXT));
                    if !cell.open {
                        level = level.max(if cell.block.is_some() { 3 } else { 2 });
                    }
                }
            }
        } else if let Some((lit, of)) = &self.lit {
            match of.get(&part) {
                None => look.back = true,
                Some(_) if cell.open => {}
                Some(&(first, second)) => {
                    level = 3;
                    look.strong = true;
                    look.said = match lit {
                        Lit::Table if first > 0 => Some((vec![format!("{first} write")], WRITES)),
                        Lit::Table => Some((vec![format!("{second} read")], SOFT)),
                        Lit::Changed => Some((vec![format!("{first} changed")], SOFT)),
                        Lit::Domain => None,
                    };
                }
            }
        }
        if over == Some(part) {
            level += 1;
        }
        if look.back {
            look.alpha = BACK;
        }
        look.level = [L1, L2, L3, L4][(level - 1).min(3)];
        look
    }

    fn paint_map(&mut self, area: &Rect, alpha: f32, window: &mut Window, cx: &mut App) {
        // What is being gone away from fades first, so that two sets of
        // names are never read at once.
        if let Some(turn) = &self.turn
            && !matches!(turn.how, How::Slide(_))
        {
            let t = ease(self.now.saturating_duration_since(turn.start).as_secs_f32() / MOTION.as_secs_f32());
            let whole = Rect { x: 0.0, y: 0.0, w: area.w, h: area.h };
            let fade = (1.0 - t * 1.8).max(0.0) * alpha;
            let ink = (1.0 - t / HANDOVER).max(0.0) * alpha;
            for cell in &turn.plan.cells {
                let r = match &turn.how {
                    How::Into(at) => cell.rect.carried(at, &at.toward(&whole, t)),
                    How::Out(at) => cell.rect.carried(&whole, &whole.toward(at, t)),
                    How::Slide(_) => cell.rect,
                };
                let level = if cell.block.is_some() { L2 } else { L1 };
                let look = Look { alpha: fade, ink, ..Look::new(level, cell.block.is_none()) };
                self.paint_cell(area, &turn.view, cell, &r, &look, turn.blurbs.get(&cell.part), window, cx);
            }
            for card in &turn.doors {
                let r = match &turn.how {
                    How::Into(at) => card.rect.carried(at, &at.toward(&whole, t)),
                    How::Out(at) => card.rect.carried(&whole, &whole.toward(at, t)),
                    How::Slide(_) => card.rect,
                };
                self.paint_door(area, card, &r, fade, ink, window, cx);
            }
        }
        let fresh = if self.turn.as_ref().is_some_and(|t| !matches!(t.how, How::Slide(_))) { self.plan.cells.first().map_or(1.0, |c| self.rect_now(c).1) } else { 1.0 };
        // The names on it come once those that were there have gone.
        let told = |seen: f32| ((seen - HANDOVER) / (1.0 - HANDOVER)).clamp(0.0, 1.0);
        for (name, x, y) in &self.plan.heads {
            self.pen.text(&(*name).into(), Face::Plain, area.x + x, area.y + y, SMALL, col(SOFT, told(fresh) * alpha), window, cx);
        }
        // They step back with everything else while something is picked out.
        let aside = self.selected.is_some() || self.lit.is_some();
        for card in &self.doors {
            let r = match self.turn.as_ref().map(|t| (&t.how, t.start)) {
                Some((How::Out(at), start)) => {
                    let t = ease(self.now.saturating_duration_since(start).as_secs_f32() / MOTION.as_secs_f32());
                    let whole = Rect { x: 0.0, y: 0.0, w: area.w, h: area.h };
                    card.rect.carried(at, &whole.toward(at, t))
                }
                _ => card.rect,
            };
            self.paint_door(area, card, &r, fresh * alpha * if aside { BACK } else { 1.0 }, told(fresh) * alpha * if aside { BACK_INK } else { 1.0 }, window, cx);
        }
        let mut rung = None;
        for cell in &self.plan.cells {
            let (r, seen) = self.rect_now(cell);
            let mut look = self.look_of(cell);
            look.alpha *= seen * alpha;
            look.ink = told(seen) * alpha;
            self.paint_cell(area, &self.shown, cell, &r, &look, self.abouts.blurbs.get(&cell.part), window, cx);
            if look.ring && cell.block != Some(cell.part) {
                rung = Some((r, if cell.block.is_some() { 3.0 } else { 6.0 }, look.alpha));
            }
        }
        // Over everything, since the parts of a block come after it.
        if let Some((r, radius, a)) = rung {
            ring(window, &Rect { x: area.x + r.x + 1.0, y: area.y + r.y + 1.0, w: r.w - 2.0, h: r.h - 2.0 }, radius, a);
        }
        if self.plan.cells.is_empty() && self.turn.is_none() {
            let y = area.y + 16.0 + if self.doors.is_empty() { 0.0 } else { DOORS_H };
            self.pen.text(&"There is no Rust, Python, TypeScript or JavaScript here to map.".into(), Face::Plain, area.x + 24.0, y, BODY, col(SOFT, alpha), window, cx);
        }
        if self.guide.tab == Tab::Map && !self.playing() {
            let doors = self.doors.iter().map(|c| (Rect { x: area.x + c.rect.x, y: area.y + c.rect.y, ..c.rect }, Hot::Page(c.door.tab)));
            self.hot.extend(doors);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_cell(&self, area: &Rect, view: &View, cell: &Cell, at: &Rect, look: &Look, blurb: Option<&crate::about::Blurb>, window: &mut Window, cx: &mut App) {
        let r = Rect { x: area.x + at.x, y: area.y + at.y, ..*at };
        let a = look.alpha;
        if a < 0.01 || !r.intersects(area) {
            return;
        }
        let pen = &self.pen;
        raise(window, &r, look.level, if cell.block.is_some() { 3.0 } else { 6.0 }, a);
        // Cut to the room it will have, so that a name does not flicker
        // through every shorter form of itself as its cell grows.
        let (w, h) = (cell.rect.w, cell.rect.h);
        let words = |window: &mut Window, draw: &mut dyn FnMut(&mut Window)| {
            // Only what is moving can be smaller than its words.
            if (at.w - w).abs() < 0.5 && (at.h - h).abs() < 0.5 { draw(window) } else { clipped(window, &r, |window| draw(window)) }
        };
        let blurb = blurb.filter(|_| !look.back && !look.brief);
        let soft = blurb.map_or(0.0, |b| b.seen(self.now)) * look.ink;
        let body = |window: &mut Window, cx: &mut App| {
            // What is left over at the top and inside it go by the same key:
            // the names are for the one that is not open.
            for (x, y, line) in blurb.iter().filter(|_| !cell.open).flat_map(|b| &b.lines) {
                pen.text(line, Face::Plain, r.x + x, r.y + y, SMALL, col(SOFT, soft), window, cx);
            }
        };
        let Some(block) = cell.block else {
            let Some(b) = view.block(cell.part) else { return };
            if cell.part.rest {
                let name = pen.fit(&b.name, Face::Plain, SMALL, w - 16.0, window);
                words(window, &mut |window| {
                    pen.text(&name, if look.strong { Face::Strong } else { Face::Plain }, r.x + 10.0, r.y + 5.0, SMALL, look.tint(if look.strong { TEXT } else { SOFT }), window, cx);
                    if h > 42.0
                        && !cell.open
                        && let Some((said, ink)) = look.say(&format!("{} lines", compact(cell.size)), w - 14.0, pen, window)
                    {
                        pen.text(&said, Face::Plain, r.x + 10.0, r.y + 22.0, SMALL, ink, window, cx);
                    }
                    body(window, cx);
                });
                return;
            }
            if h < 20.0 || w < 40.0 {
                return;
            }
            let (size, top) = if cell.big { (TITLE, 6.0) } else { (BODY, 4.0) };
            let name = pen.fit(&b.name, Face::Strong, size, w - 16.0, window);
            let wide = pen.width(&name, Face::Strong, size, window);
            let drop = if cell.big { 4.0 } else { 1.0 };
            let said = look.say(&format!("{} lines", compact(cell.size)), w - 26.0 - wide, pen, window);
            let mut x = 18.0 + wide;
            let headline = blurb.and_then(|b| b.headline.as_ref()).filter(|_| said.is_some());
            let said_w = said.as_ref().map_or(0.0, |s| pen.width(&s.0, Face::Plain, SMALL, window));
            // A few words of it say nothing.
            let headline = headline.filter(|_| w - x - said_w - 24.0 > 110.0).map(|h| pen.fit(h, Face::Plain, SMALL, w - x - said_w - 24.0, window));
            words(window, &mut |window| {
                pen.text(&name, Face::Strong, r.x + 10.0, r.y + top, size, look.tint(TEXT), window, cx);
                if let Some((said, ink)) = &said {
                    x += pen.text(said, Face::Plain, r.x + x, r.y + top + drop, SMALL, *ink, window, cx);
                }
                if let Some(headline) = &headline {
                    pen.text(headline, Face::Plain, r.x + x + 14.0, r.y + top + drop, SMALL, col(SOFT, soft), window, cx);
                }
                body(window, cx);
            });
            return;
        };
        if h <= 17.0 {
            return;
        }
        let rest = cell.part.rest;
        let name = if rest {
            // Where no part has a cell of its own, these are not more: they are all.
            let all = view.block(block).is_some_and(|b| b.count == cell.count);
            if w < 74.0 { format!("+{}", cell.count) } else { format!("{} {}", cell.count, if all { "parts" } else { "more" }) }
        } else {
            view.block(block).and_then(|b| b.kids.iter().find(|k| k.item == cell.part.item)).map(|k| k.name.clone()).unwrap_or_default()
        };
        let roomy = h > 42.0 && w > 52.0;
        let face = if look.strong { Face::Strong } else { Face::Plain };
        let whole: SharedString = name.clone().into();
        let size = if roomy && w > 96.0 && pen.width(&whole, face, BODY, window) <= w - 14.0 { BODY } else { SMALL };
        let cut = pen.fit(&name, face, size, w - 12.0, window);
        // Three letters and an ellipsis say nothing.
        if cut != whole && cut.chars().count() < 5 {
            return;
        }
        let below = if roomy { look.say(&compact(cell.size), w - 10.0, pen, window) } else { None };
        words(window, &mut |window| {
            pen.text(&cut, face, r.x + 7.0, r.y + if roomy { 4.0 } else { 1.0 }, size, look.tint(if rest && !look.strong { SOFT } else { TEXT }), window, cx);
            if let Some((said, ink)) = &below {
                pen.text(said, Face::Plain, r.x + 7.0, r.y + if size == BODY { 22.0 } else { 20.0 }, SMALL, *ink, window, cx);
            }
            body(window, cx);
        });
    }

    // ---- the path ------------------------------------------------------------------

    fn paint_way(&mut self, area: &Rect, alpha: f32, window: &mut Window, cx: &mut App) {
        let (Some(play), Some(way)) = (&self.play, &mut self.way) else { return };
        let lit: Vec<f32> = (0..play.steps()).map(|n| play.lit(n, self.now)).collect();
        let (step, head, leaving, auto, steps) = (play.step, play.head.value(self.now), play.leaving, play.auto, play.steps());
        let (laid, scrolled) = way.place(step, area.w, area.h, self.now);
        let (ox, oy) = (area.x - scrolled.0, area.y - scrolled.1);
        let pen = &self.pen;
        let mut hot = Vec::new();
        for (lane, r) in way.lanes.iter().zip(&laid.lanes) {
            let r = Rect { x: ox + r.x, y: oy + r.y, ..*r };
            raise(window, &r, L1, 8.0, alpha);
            let name = pen.fit(&lane.name, Face::Strong, BODY, r.w - 24.0, window);
            let wide = pen.text(&name, Face::Strong, r.x + 12.0, r.y + 9.0, BODY, col(TEXT, alpha), window, cx);
            if r.w - 32.0 - wide > pen.width(&lane.lines, Face::Plain, SMALL, window) {
                pen.text(&lane.lines, Face::Plain, r.x + 20.0 + wide, r.y + 10.0, SMALL, col(SOFT, alpha), window, cx);
            }
            if let Some(part) = lane.part {
                hot.push((Rect { h: 36.0, ..r }, Hot::Look(part)));
            }
        }
        let tip = |x: f32, y: f32| [(x - 4.0, y - 6.0), (x + 4.0, y - 6.0), (x, y)];
        for w in &laid.wires {
            let points: Vec<(f32, f32)> = w.points.iter().map(|p| (ox + p.0, oy + p.1)).collect();
            let guess = way.cards[w.to].guess;
            // How far along this wire the reader has got.
            let gone = (head - (w.to as f32 - 1.0)).clamp(0.0, 1.0);
            if gone < 1.0 {
                wire(window, &points, 8.0, col(WIRE, alpha), guess);
            }
            if gone > 0.0 {
                wire(window, &crate::lanes::first(&points, gone), 8.0, col(ACCENT, alpha), guess);
            }
            if let Some(&(x, y)) = points.last() {
                wedge(window, tip(x, y + 4.0), col(if gone >= 1.0 { ACCENT } else { WIRE }, alpha));
            }
        }
        for (n, (card, r)) in way.cards.iter().zip(&laid.cards).enumerate() {
            let r = Way::card_rect(r, scrolled, area);
            let on = lit.get(n).copied().unwrap_or(0.0);
            let over = self.hot_hover == Some(Hot::Step(n));
            if on > 0.0 {
                shadow(window, &r, 6.0, alpha * on);
            }
            raise(window, &r, if over { L3 } else { L2 }, 6.0, alpha);
            if on > 0.0 {
                raise(window, &r, L4, 6.0, alpha * on);
                ring(window, &Rect { x: r.x + 1.0, y: r.y + 1.0, w: r.w - 2.0, h: r.h - 2.0 }, 5.0, alpha * on);
            }
            let number: SharedString = (n + 1).to_string().into();
            let x = r.x + 10.0;
            pen.text(&number, Face::Strong, x, r.y + 7.0, BODY, col(if on > 0.5 { ACCENT_TEXT } else { SOFT }, alpha), window, cx);
            let x = x + if steps > 9 { 26.0 } else { 20.0 };
            let room = r.x + r.w - 10.0 - x;
            let name = pen.fit(&card.name, Face::Strong, BODY, room, window);
            pen.text(&name, Face::Strong, x, r.y + 7.0, BODY, col(TEXT, alpha), window, cx);
            let place = if card.guess { format!("{}, by name only", card.place) } else { card.place.to_string() };
            let place = pen.fit(&place, Face::Plain, SMALL, room, window);
            pen.text(&place, Face::Plain, x, r.y + 26.0, SMALL, col(SOFT, alpha), window, cx);
            let call = pen.fit_call(&card.call, card.reach, SMALL, room, window);
            pen.text(&call, Face::Code, x, r.y + 43.0, SMALL, col(SOFT, alpha), window, cx);
            hot.push((r, Hot::Step(n)));
        }
        if !way.end.is_empty() {
            let (color, mark) = if way.writes { (col(WRITES, alpha), col(WRITES_MARK, alpha)) } else { (col(SOFT, alpha), col(SOFT, alpha)) };
            let (x, y) = (ox + laid.end.0, oy + laid.end.1);
            wire(window, &[(x, y - 18.0), (x, y - 5.0)], 0.0, mark, false);
            wedge(window, tip(x, y), mark);
            let lane = laid.lanes.get(way.lane_of.last().copied().unwrap_or(0)).copied().unwrap_or_default();
            let left = ox + lane.x + 23.0;
            let room = ox + lane.x + lane.w - 12.0 - left;
            // Two lines at most: a path may end in several things.
            for (i, line) in pen.wrap(&way.end, Face::Strong, BODY, room, window).into_iter().take(2).enumerate() {
                pen.text(&line, Face::Strong, left, y + 5.0 + i as f32 * BODY.line, BODY, color, window, cx);
            }
        }
        // The whole map, small, with the packages the path goes through, if
        // it would not lie over the path.
        let lowest = laid.lanes.first().map_or(0.0, |l| l.y + l.h - scrolled.1);
        let leftmost = laid.lanes.first().map_or(0.0, |l| l.x);
        if area.h - 24.0 - MINI.1 > lowest || leftmost > MINI.0 + 18.0 {
            let r = Rect { x: area.x + 12.0, y: area.y + area.h - 12.0 - MINI.1, w: MINI.0, h: MINI.1 };
            well(window, &r, 6.0);
            // One of the smaller packages is lit as the block they share.
            let block = |lane: &crate::way::Lane| lane.part.and_then(|p| self.map.block_of(p)).map(|b| b.part);
            let current = way.lanes.get(way.lane_of.get(head.round() as usize).copied().unwrap_or(0)).and_then(block);
            for cell in self.mini.cells.iter().filter(|c| c.block.is_none()) {
                let tint = if Some(cell.part) == current {
                    ACCENT
                } else if way.lanes.iter().any(|l| block(l) == Some(cell.part)) {
                    WIRE
                } else {
                    L2
                };
                let c = cell.rect;
                round(window, &Rect { x: r.x + c.x / MINI_SCALE, y: r.y + c.y / MINI_SCALE, w: (c.w / MINI_SCALE).max(1.0), h: (c.h / MINI_SCALE).max(1.0) }, 1.0, col(tint, alpha));
            }
            hot.push((r, Hot::Look(Part::default())));
        }
        if leaving {
            return;
        }
        self.hot.extend(hot);
        self.paint_player(area, step, steps, auto, alpha, window, cx);
    }

    /// The buttons that play the path, and over them what is said of the step.
    #[allow(clippy::too_many_arguments)]
    fn paint_player(&mut self, area: &Rect, step: usize, steps: usize, auto: bool, alpha: f32, window: &mut Window, cx: &mut App) {
        let pen = &self.pen;
        let said: SharedString = format!("Step {} of {steps}", step + 1).into();
        let wide = pen.width(&said, Face::Plain, BODY, window);
        let w = 5.0 + 28.0 + 2.0 + 34.0 + 2.0 + 28.0 + 8.0 + wide + 15.0;
        let r = Rect { x: (area.x + (area.w - w) / 2.0).round(), y: area.y + area.h - 12.0 - 38.0, w, h: 38.0 };

        let line = self.narrations.get(&self.flow_id).and_then(|lines| lines.get(step)).filter(|l| !l.is_empty() && self.pointed.is_none()).cloned();
        let line = line.or_else(|| self.narrating().then(|| "Writing a line for each step\u{2026}".into()));
        if let Some(line) = line {
            // Beside the small map where there is room for both.
            let left = if area.w > 560.0 { 12.0 + MINI.0 + 12.0 } else { 12.0 };
            let room = (area.w - left - 12.0).min(560.0);
            let lines = pen.wrap(&line, Face::Plain, BODY, room - 28.0, window);
            let widest = lines.iter().map(|l| pen.width(l, Face::Plain, BODY, window)).fold(0.0, f32::max);
            let h = lines.len() as f32 * BODY.line + 16.0;
            let s = Rect { x: (area.x + ((area.w - widest - 28.0) / 2.0).max(left)).round(), y: r.y - 8.0 - h, w: widest + 28.0, h };
            shadow(window, &s, 8.0, alpha);
            raise(window, &s, L3, 8.0, alpha);
            for (i, line) in lines.iter().enumerate() {
                pen.text(line, Face::Plain, s.x + 14.0, s.y + 8.0 + i as f32 * BODY.line, BODY, col(TEXT, alpha), window, cx);
            }
        }

        shadow(window, &r, 8.0, alpha);
        raise(window, &r, L3, 8.0, alpha);
        // Behind its buttons: a click between them stays where the reader is.
        self.hot.push((r, Hot::Step(step)));
        let y = r.y + 6.0;
        let mut x = r.x + 5.0;
        let mut button = |hot: Hot, w: f32, window: &mut Window| {
            let b = Rect { x, y, w, h: 26.0 };
            if hot == Hot::Play {
                raise(window, &b, L4, 5.0, alpha);
            } else if self.hot_hover == Some(hot) {
                round(window, &b, 5.0, col(L4, alpha));
            }
            self.hot.push((b, hot));
            x += w + 2.0;
            (b.x + (w - 12.0) / 2.0, b.y + 7.0)
        };
        let ink = |on: bool| col(TEXT, if on { alpha } else { alpha * 0.4 });
        let bar = |window: &mut Window, x: f32, y: f32, w: f32, color: Hsla| surface::fill(window, &Rect { x, y, w, h: 8.0 }, color);
        let (ix, iy) = button(Hot::Prev, 28.0, window);
        bar(window, ix + 2.0, iy + 2.0, 1.5, ink(step > 0));
        wedge(window, [(ix + 10.0, iy + 2.0), (ix + 10.0, iy + 10.0), (ix + 4.5, iy + 6.0)], ink(step > 0));
        let (ix, iy) = button(Hot::Play, 34.0, window);
        if auto {
            bar(window, ix + 2.5, iy + 2.0, 2.5, ink(true));
            bar(window, ix + 7.0, iy + 2.0, 2.5, ink(true));
        } else {
            wedge(window, [(ix + 3.0, iy + 1.5), (ix + 10.0, iy + 6.0), (ix + 3.0, iy + 10.5)], ink(true));
        }
        let more = step + 1 < steps;
        let (ix, iy) = button(Hot::Next, 28.0, window);
        bar(window, ix + 8.5, iy + 2.0, 1.5, ink(more));
        wedge(window, [(ix + 2.0, iy + 2.0), (ix + 2.0, iy + 10.0), (ix + 7.5, iy + 6.0)], ink(more));
        pen.text(&said, Face::Plain, x + 6.0, r.y + 10.0, BODY, col(TEXT, alpha), window, cx);
    }

    // ---- the bar -------------------------------------------------------------------

    fn paint_bar(&mut self, bar: &Rect, window: &mut Window, cx: &mut App) {
        surface::fill(window, bar, col(L1, 1.0));
        rule(window, bar.x, bar.y, bar.w, col(top_of(L1), 1.0));
        rule(window, bar.x, bar.y + bar.h - 1.0, bar.w, col(LOW, 1.0));

        // The buttons, from the right.
        let mut buttons: Vec<(&str, Hot)> = Vec::new();
        if !self.side_out() {
            buttons.push(("Ask", Hot::Show(Side::Ask)));
            buttons.push(("Find", Hot::Find));
            let readable = |p: Part| !p.rest && self.scene.as_ref().is_some_and(|s| matches!(s.items[p.item].kind, Kind::File | Kind::Sym(_)));
            // Where Timeline stands on the map there is nothing to press here:
            // a button never turns into another under the pointer.
            if !self.playing() && !self.timeline.is_open() {
                buttons.push(("Timeline", Hot::Timeline));
            }
            if self.playing() || self.selected.is_some_and(readable) {
                buttons.push(("Code", Hot::Show(Side::Code)));
            }
        } else {
            buttons.push(("Find", Hot::Find));
        }
        if self.side_out() && !self.playing() && !self.timeline.is_open() && (self.selected.is_none() || bar.w > 440.0) {
            buttons.push(("Timeline", Hot::Timeline));
        }
        if self.playing() {
            if self.can_narrate() {
                buttons.push(("Narrate", Hot::Narrate));
            }
        } else if !self.timeline.is_open() {
            if self.selected_function().is_some() {
                buttons.push(("Paths from here", Hot::Paths));
            } else if let (Some(part), Some(scene)) = (self.selected, &self.scene)
                && (part.rest || scene.openable(part.item))
            {
                buttons.push(("Look inside", Hot::Open));
            }
            // Last, clear of the others: it is the one that uses tokens.
            if self.can_explain() {
                buttons.push(("Explain", Hot::Explain));
            }
        }
        if self.timeline.is_open() {
            buttons.push(("Close", Hot::Timeline));
        }
        let pen = &self.pen;
        let mut right = bar.x + bar.w - 12.0;
        for (label, hot) in buttons {
            let label: SharedString = label.into();
            let w = pen.width(&label, Face::Plain, BODY, window) + 20.0;
            let r = Rect { x: right - w, y: 7.0, w, h: 26.0 };
            // The way back to where the reader was matters more than a button.
            if r.x < bar.x + 170.0 {
                break;
            }
            raise(window, &r, if self.hot_hover == Some(hot) { L4 } else { L3 }, 5.0, 1.0);
            pen.text(&label, Face::Plain, r.x + 10.0, r.y + 4.0, BODY, col(TEXT, 1.0), window, cx);
            self.hot.push((r, hot));
            right -= w + 8.0;
        }
        right -= 8.0;

        let y = 11.0;
        let mut x = bar.x + 12.0;
        let crumbs = if self.timeline.is_open() { vec![(self.repo_name.to_string(), Some(Hot::Look(Part::default()))), ("Timeline".to_string(), None)] } else { self.crumbs() };
        let last = crumbs.len() - 1;
        for (n, (name, hot)) in crumbs.into_iter().enumerate() {
            let face = if n == last && n > 0 { Face::Strong } else { Face::Plain };
            // A route is told from others by its end.
            let name = pen.fit_middle(&name, face, BODY, (right - x).max(0.0), window);
            let wide = pen.width(&name, face, BODY, window);
            if x + wide > right + 1.0 {
                break;
            }
            // The last is where the reader is, but for what the map is lit for.
            let hot = hot.filter(|hot| n < last || self.timeline.is_open() || *hot == Hot::Back && self.guide.tab == Tab::Map);
            let over = hot.is_some() && self.hot_hover == hot;
            pen.text(&name, face, x, y, BODY, col(if n == last || over { TEXT } else { SOFT }, 1.0), window, cx);
            if let Some(hot) = hot {
                self.hot.push((Rect { x: x - 4.0, y: 6.0, w: wide + 8.0, h: 28.0 }, hot));
            }
            x += wide;
            if n < last {
                x += 6.0 + pen.text(&"/".into(), Face::Plain, x + 6.0, y, BODY, col(SOFT, 1.0), window, cx) + 6.0;
            }
        }
        if self.timeline.is_open() {
            return;
        }
        if self.playing() {
            let writes = self.way.as_ref().is_some_and(|w| w.writes);
            let ways = self.guide.flows.len();
            if self.pointed.is_none() && ways > 1 && right - x > 120.0 {
                // Where it leads, which is one of several: pressed, it lists them.
                let count: SharedString = format!("{} of {ways}", self.guide.flow.unwrap_or(0) + 1).into();
                let count_w = pen.width(&count, Face::Plain, SMALL, window);
                let said = if self.flow_touch.is_empty() { "Path".into() } else { pen.fit(&format!("\u{2192} {}", self.flow_touch), Face::Plain, BODY, right - x - count_w - 60.0, window) };
                let said_w = pen.width(&said, Face::Plain, BODY, window);
                let r = Rect { x: x + 10.0, y: 7.0, w: 10.0 + said_w + 8.0 + count_w + 24.0, h: 26.0 };
                raise(window, &r, if self.guide.ways_open || self.hot_hover == Some(Hot::Ways) { L4 } else { L3 }, 5.0, 1.0);
                pen.text(&said, Face::Plain, r.x + 10.0, y, BODY, col(if writes { WRITES } else { TEXT }, 1.0), window, cx);
                pen.text(&count, Face::Plain, r.x + 18.0 + said_w, y + 1.5, SMALL, col(SOFT, 1.0), window, cx);
                let (mx, my) = (r.x + r.w - 13.0, r.y + 13.0);
                surface::strokes(window, 1.2, &[&[(mx - 3.0, my - 1.5), (mx, my + 1.5), (mx + 3.0, my - 1.5)]], col(SOFT, 1.0));
                self.hot.push((r, Hot::Ways));
            } else if !self.flow_touch.is_empty() && right - x > 60.0 {
                let said = pen.fit(&format!("\u{2192} {}", self.flow_touch), Face::Plain, BODY, right - x - 8.0, window);
                pen.text(&said, Face::Plain, x + 8.0, y, BODY, col(if writes { WRITES } else { SOFT }, 1.0), window, cx);
            }
            return;
        }
        x += 14.0;
        // What the index is doing, while it is doing something.
        let state = Some(self.state_text()).filter(|s| s.1).map(|s| (s.0.to_string(), false));
        for (fact, writes) in state.into_iter().chain(self.facts()) {
            let room = right - x;
            if room < 70.0 {
                break;
            }
            let fact = pen.fit(&fact, Face::Plain, SMALL, room, window);
            x += pen.text(&fact, Face::Plain, x, y + 2.0, SMALL, col(if writes { WRITES } else { SOFT }, 1.0), window, cx) + 14.0;
        }
    }

    // ---- the panel on the right ------------------------------------------------------

    fn paint_side(&mut self, window: &mut Window, cx: &mut App) {
        let (r, full) = self.side_rect();
        if r.w < 1.0 {
            return;
        }
            clipped(window, &r, |window| {
                let whole = Rect { w: full, ..r };
                surface::fill(window, &whole, col(L1, 1.0));
                rule(window, r.x, 0.0, full, col(top_of(L1), 1.0));
                rule(window, r.x, BAR_H - 1.0, full, col(LOW, 1.0));
                surface::fill(window, &Rect { w: 1.0, ..whole }, col(LOW, 1.0));
                let tabs = Rect { x: r.x + 12.0, y: 8.0, w: 148.0, h: 24.0 };
                well(window, &tabs, 6.0);
                for (n, (label, side)) in [("Code", Side::Code), ("Ask", Side::Ask)].into_iter().enumerate() {
                    let t = Rect { x: tabs.x + 1.0 + n as f32 * 73.0, y: tabs.y + 1.0, w: 73.0, h: 22.0 };
                    let over = self.hot_hover == Some(Hot::Show(side));
                    if self.side == side {
                        raise(window, &t, L3, 4.0, 1.0);
                    } else if over {
                        round(window, &t, 4.0, col(L2, 1.0));
                    }
                    let label: SharedString = label.into();
                    let w = self.pen.width(&label, Face::Plain, BODY, window);
                    self.pen.text(&label, Face::Plain, t.x + (t.w - w) / 2.0, t.y + 2.0, BODY, col(if self.side == side || over { TEXT } else { SOFT }, 1.0), window, cx);
                    self.hot.push((t, Hot::Show(side)));
                }
                let shut = Rect { x: r.x + full - 34.0, y: 7.0, w: 26.0, h: 26.0 };
                let over = self.hot_hover == Some(Hot::Close);
                if over {
                    round(window, &shut, 5.0, col(L2, 1.0));
                }
                surface::cross(window, shut.x + 13.0, shut.y + 13.0, col(if over { TEXT } else { SOFT }, 1.0));
                self.hot.push((shut, Hot::Close));
                let body = self.side_body();
                clipped(window, &body, |window| match self.side {
                    Side::Code => {
                        let none = if self.playing() {
                            "The code of this step is not in the index."
                        } else if self.selected.is_some() {
                            "Look inside to choose a file or a function to read."
                        } else {
                            "Pick a route to read its code."
                        };
                        self.drawer.paint(&self.pen, &body, none, self.now, window, cx);
                    }
                    Side::Ask => {
                        self.chat.hint = self.hint();
                        self.chat.paint(&self.pen, &self.guide, &body, window, cx);
                    }
                });
            });
    }

    // ---- over everything -------------------------------------------------------------

    fn paint_settings(&mut self, window: &mut Window, cx: &mut App) {
        let s = &self.settings;
        let pen = &self.pen;
        let whole = self.whole;
        surface::fill(window, &whole, col(SHADOW, 0.45));
        let (w, h) = (480.0f32.min(whole.w - 24.0), 348.0);
        let r = Rect { x: ((whole.w - w) / 2.0).round(), y: ((whole.h - h) / 2.0).round().max(12.0), w, h };
        self.settings_rect = r;
        shadow(window, &r, 8.0, 1.0);
        raise(window, &r, L2, 8.0, 1.0);
        let (left, right) = (r.x + 20.0, r.x + w - 20.0);
        pen.text(&"Settings".into(), Face::Strong, left, r.y + 14.0, TITLE, col(TEXT, 1.0), window, cx);
        surface::cross(window, right - 6.0, r.y + 25.0, col(SOFT, 1.0));
        self.settings_hits.push((Rect { x: right - 19.0, y: r.y + 12.0, w: 26.0, h: 26.0 }, SetHit::Close));

        let mut row = r.y + 52.0;
        let hits = &mut self.settings_hits;
        // One row of choices in a well, the chosen one standing in it.
        let mut choices = |label: &str, options: &[(&str, SetHit, bool)], row: &mut f32, window: &mut Window, cx: &mut App| {
            pen.text(&label.to_string().into(), Face::Plain, left, *row, SMALL, col(SOFT, 1.0), window, cx);
            let track = Rect { x: left, y: *row + 20.0, w: right - left, h: 28.0 };
            well(window, &track, 6.0);
            let each = (track.w - 2.0) / options.len() as f32;
            for (n, (name, hit, chosen)) in options.iter().enumerate() {
                let at = Rect { x: track.x + 1.0 + n as f32 * each, y: track.y + 1.0, w: each, h: 26.0 };
                if *chosen {
                    raise(window, &at, L3, 5.0, 1.0);
                }
                let name: SharedString = name.to_string().into();
                let wide = pen.width(&name, Face::Plain, BODY, window);
                pen.text(&name, Face::Plain, at.x + (at.w - wide) / 2.0, at.y + 4.0, BODY, col(if *chosen { TEXT } else { SOFT }, 1.0), window, cx);
                hits.push((at, *hit));
            }
            *row += 64.0;
        };
        let three = |make: fn(Choice) -> SetHit, now: Choice, on: &'static str, off: &'static str| {
            [("Match the system", make(Choice::System), now == Choice::System), (on, make(Choice::On), now == Choice::On), (off, make(Choice::Off), now == Choice::Off)]
        };
        choices("Appearance", &three(SetHit::Theme, s.theme, "Light", "Dark"), &mut row, window, cx);
        choices("Motion", &three(SetHit::Motion, s.motion, "Reduced", "Full"), &mut row, window, cx);
        if s.cap_fixed {
            pen.text(&"Tokens a session may use".into(), Face::Plain, left, row, SMALL, col(SOFT, 1.0), window, cx);
            let fixed: SharedString = format!("{}, set by RECON_TOKEN_CAP", s.token_cap.map(|c| compact(c as u64)).unwrap_or_else(|| "No limit".into())).into();
            pen.text(&fixed, Face::Plain, left, row + 20.0, BODY, col(TEXT, 1.0), window, cx);
            row += 64.0;
        } else {
            let mut caps: Vec<(String, SetHit, bool)> = CAPS.iter().map(|(cap, name)| (name.to_string(), SetHit::Cap(*cap), s.token_cap == *cap)).collect();
            // A limit written by hand that is none of these is shown as it is.
            if let Some(own) = s.token_cap.filter(|c| !CAPS.iter().any(|(cap, _)| *cap == Some(*c))) {
                caps.push((compact(own as u64), SetHit::Cap(Some(own)), true));
            }
            let caps: Vec<(&str, SetHit, bool)> = caps.iter().map(|(name, hit, chosen)| (name.as_str(), *hit, *chosen)).collect();
            choices("Tokens a session may use", &caps, &mut row, window, cx);
        }
        // What the panel only reports: these are set by hand.
        let codex = match &s.codex {
            Some(path) => path.display().to_string(),
            None if std::env::var_os("RECON_CODEX").is_some() => "the one RECON_CODEX names".to_string(),
            None => "the one found on this computer".to_string(),
        };
        for (label, value) in [("Model", s.model.clone().unwrap_or_else(|| "Codex's own default".into())), ("Codex", codex)] {
            pen.text(&label.into(), Face::Plain, left, row, BODY, col(SOFT, 1.0), window, cx);
            let value = pen.fit(&value, Face::Plain, BODY, right - left - 60.0, window);
            pen.text(&value, Face::Plain, left + 60.0, row, BODY, col(TEXT, 1.0), window, cx);
            row += 22.0;
        }
        for (i, line) in ["Model and Codex are set by hand, in settings.json in Recon's folder", "under Application Support."].into_iter().enumerate() {
            pen.text(&line.into(), Face::Plain, left, row + 10.0 + i as f32 * SMALL.line, SMALL, col(SOFT, 1.0), window, cx);
        }
    }

    /// Before there is a map: what the index is doing.
    fn paint_waiting(&mut self, window: &mut Window, cx: &mut App) {
        let (mx, my) = self.whole.center();
        let centred = |text: &str, face: Face, y: f32, size, tint: Tint, window: &mut Window, cx: &mut App| {
            let text: SharedString = text.to_string().into();
            let width = self.pen.width(&text, face, size, window);
            self.pen.text(&text, face, (mx - width / 2.0).round(), y, size, col(tint, 1.0), window, cx);
        };
        let button = |label: &str, y: f32, window: &mut Window, cx: &mut App| {
            let label: SharedString = label.to_string().into();
            let w = self.pen.width(&label, Face::Plain, BODY, window) + 28.0;
            let r = Rect { x: (mx - w / 2.0).round(), y: y.round(), w, h: 30.0 };
            raise(window, &r, if self.hot_hover == Some(Hot::Folder) { L4 } else { L3 }, 5.0, 1.0);
            self.pen.text(&label, Face::Plain, r.x + 14.0, r.y + 6.0, BODY, col(TEXT, 1.0), window, cx);
            r
        };
        if let Some(error) = &self.error {
            centred("This folder could not be opened", Face::Strong, my - 58.0, TITLE, TEXT, window, cx);
            let lines = self.pen.wrap(error, Face::Plain, BODY, (self.whole.w - 80.0).min(560.0), window);
            for (i, line) in lines.iter().enumerate() {
                centred(line, Face::Plain, my - 28.0 + i as f32 * BODY.line, BODY, SOFT, window, cx);
            }
            let r = button("Open another folder", my - 8.0 + lines.len() as f32 * BODY.line, window, cx);
            self.hot.push((r, Hot::Folder));
            return;
        }
        let Some(engine) = &self.engine else {
            centred("Open a folder to map it", Face::Strong, my - 24.0, TITLE, TEXT, window, cx);
            centred("Drop one on Recon in the Dock, press \u{2318}O, or choose it here", Face::Plain, my + 6.0, BODY, SOFT, window, cx);
            let r = button("Open a folder", my + 40.0, window, cx);
            self.hot.push((r, Hot::Folder));
            return;
        };
        centred(&format!("Reading {}", self.repo_name), Face::Strong, my - 34.0, TITLE, TEXT, window, cx);
        let count = |n: &std::sync::atomic::AtomicUsize| n.load(std::sync::atomic::Ordering::Relaxed);
        let (done, total) = (count(&engine.progress.done), count(&engine.progress.total));
        let (what, share): (String, f32) = match engine.progress.stage() {
            Stage::Parsing if total > 0 => (format!("{} of {} files", compact(done as u64), compact(total as u64)), done as f32 / total as f32),
            Stage::Resolving => ("Working out what uses what".into(), 1.0),
            Stage::Finishing => ("Finishing".into(), 1.0),
            _ => ("Looking for files".into(), 0.0),
        };
        centred(&what, Face::Plain, my - 4.0, BODY, SOFT, window, cx);
        let track = Rect { x: (mx - 130.0).round(), y: (my + 26.0).round(), w: 260.0, h: 4.0 };
        round(window, &track, 2.0, col(L2, 1.0));
        round(window, &Rect { w: track.w * share.clamp(0.0, 1.0), ..track }, 2.0, col(ACCENT, 1.0));
    }
}

impl Render for MapView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().track_focus(&self.focus).on_key_down(cx.listener(Self::on_key)).child(MapCanvas { view: cx.entity() })
    }
}

/// The custom element. It owns no state: it fills its parent, claims one
/// hitbox, registers the mouse listeners and asks [`MapView`] to paint.
pub struct MapCanvas {
    view: Entity<MapView>,
}

impl Element for MapCanvas {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.0).into();
        style.size.height = relative(1.0).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        window: &mut Window,
        _cx: &mut App,
    ) -> Hitbox {
        window.insert_hitbox(bounds, HitboxBehavior::Normal)
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        hitbox: &mut Hitbox,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.view.update(cx, |view, cx| view.paint(bounds, hitbox, window, cx));
        // While one of the boxes to type in has the keyboard, typed text comes to it.
        let (input, focus) = {
            let view = self.view.read(cx);
            let find = view.guide.finding.then(|| view.guide.find_rect(&view.whole));
            (find.or(view.chat.typing.then_some(view.chat.input_rect)), view.focus.clone())
        };
        if let Some(input) = input {
            window.handle_input(&focus, ElementInputHandler::new(surface::bounds(&input), self.view.clone()), cx);
        }

        macro_rules! listen {
            ($event:ty, $handler:ident, $needs_hover:expr) => {{
                let view = self.view.clone();
                let hitbox = hitbox.clone();
                window.on_mouse_event(move |event: &$event, phase, window, cx| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    if $needs_hover && !hitbox.is_hovered(window) {
                        return;
                    }
                    view.update(cx, |view, cx| {
                        view.$handler(event);
                        cx.notify();
                    });
                });
            }};
        }
        listen!(MouseDownEvent, mouse_down, true);
        listen!(MouseMoveEvent, mouse_move, false);
        listen!(MouseUpEvent, mouse_up, false);
        listen!(ScrollEvent, scroll, true);
        listen!(PinchEvent, pinch, true);
    }
}
