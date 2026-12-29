//! Draws the window: the bar, the map, the path being read, the panel on the
//! right and what comes up over them. What there is to draw is in `canvas`.

use std::collections::HashMap;
use std::time::Instant;

use gpui::{
    App, Bounds, Context, CursorStyle, DispatchPhase, Element, ElementId, ElementInputHandler, Entity, GlobalElementId, Hitbox, HitboxBehavior, Hsla, InspectorElementId, InteractiveElement,
    IntoElement, LayoutId, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, PinchEvent, Pixels, Render, ScrollEvent, SharedString, Style, Styled, Window, div, relative,
};
use recon_core::index::Stage;

use crate::canvas::{BAR_H, DOORS_H, DoorCard, FOOT_H, Hot, How, Lit, MINI, MINI_SCALE, MOTION, MapView, SetHit, Side};
use crate::geom::{Rect, ease};
use crate::guide::{Small, Tab};
use crate::pen::{BODY, Face, SMALL, TITLE};
use crate::scene::{Kind, Part, View, commas, compact, lines};
use crate::settings::Choice;
use crate::surface::{self, BUTTON_H, button, clipped, raise, ring, round, rule, shadow, wedge, wire};
use crate::theme::*;
use crate::treemap::{Cell, HEAD};
use crate::way::Way;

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

/// Around a name on the trail, and between two of them.
const IN: f32 = 10.0;
const APART: f32 = 18.0;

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

/// How often one thing uses another, in words: the whole of it, and shorter
/// for where there is less room.
fn used_said(by: &str, short: &str, me: Option<&str>, n: u64) -> Vec<String> {
    let times = if n == 1 { "once".to_string() } else { format!("{} times", commas(n)) };
    let brief = format!("{short} {}\u{d7}", commas(n));
    me.map(|me| format!("{by} {me} {times}")).into_iter().chain([format!("{short} {times}"), brief]).collect()
}

/// So many files, and what they do.
fn files_said(n: u32, one: &str, many: &str) -> Vec<String> {
    let (files, does) = if n == 1 { ("1 file".to_string(), one) } else { (format!("{n} files"), many) };
    vec![format!("{files} {does}"), files]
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
        let Rect { w, h, .. } = self.map_area();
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
            self.place_doors(window);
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
        let over_foot = self.map_area();
        if left * map > 0.001 {
            clipped(window, &over_foot, |window| self.paint_map(&over_foot, left * map, window, cx));
        }
        if left * page > 0.001 {
            // Its cards come up a little way as they are first seen, and one
            // page takes over from another without the window going dark.
            let new = self.page_new.value(self.now);
            let rise = if crate::geom::reduced() { 0.0 } else { (1.0 - new) * 10.0 };
            let small = self.small();
            let full = self.area_w();
            let alpha = left * page * (0.4 + 0.6 * new);
            clipped(window, &over_foot, |window| self.guide.paint_page(&self.pen, &over_foot, full, rise, alpha, &small, window, cx));
        }
        if left > 0.001 && !self.timeline.is_open() {
            self.paint_foot(area, left, window, cx);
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
            (c.rect, if on.is_some() { L4 } else { L2 }, self.guide.tab == Tab::Tables && on.is_some_and(|n| n.0 > 0))
        });
        Small { size: (MINI.0 * MINI_SCALE, MINI.1 * MINI_SCALE), cells: cells.collect() }
    }

    // ---- the map -----------------------------------------------------------------

    /// Puts the doors side by side, each as wide as what is on it.
    fn place_doors(&mut self, window: &mut Window) {
        if self.doors.iter().all(|c| c.placed) {
            return;
        }
        let right = self.area_w() - 16.0;
        let mut x = 16.0;
        for card in &mut self.doors {
            let title = self.pen.width(&card.door.title.into(), Face::Plain, BODY, window);
            // The title, how many, and the mark that says it goes somewhere.
            let around = 14.0 + title + 8.0 + 26.0;
            card.count = self.pen.fit(&card.door.count, Face::Plain, BODY, (right - x - around).max(0.0), window);
            card.rect.x = x;
            card.rect.w = (around + self.pen.width(&card.count, Face::Plain, BODY, window)).ceil();
            card.placed = true;
            x += card.rect.w + 8.0;
        }
    }

    /// One of the doors to a page, over the whole map. It looks like the
    /// buttons and not like the blocks under it: it goes somewhere else.
    #[allow(clippy::too_many_arguments)]
    fn paint_door(&self, area: &Rect, card: &DoorCard, at: &Rect, alpha: f32, ink: f32, window: &mut Window, cx: &mut App) {
        let r = Rect { x: area.x + at.x, y: area.y + at.y, ..*at };
        let (pen, door) = (&self.pen, &card.door);
        button(window, &r, self.hot_hover == Some(Hot::Page(door.tab)), alpha);
        clipped(window, &r, |window| {
            let y = r.y + (r.h - BODY.line) / 2.0;
            let wide = pen.text(&door.title.into(), Face::Plain, r.x + 14.0, y, BODY, col(TEXT, ink), window, cx);
            pen.text(&card.count, Face::Plain, r.x + 22.0 + wide, y, BODY, col(SOFT, ink), window, cx);
            surface::chevron(window, r.x + r.w - 14.0, r.y + r.h / 2.0, false, col(SOFT, ink));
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
                    // Which of the two uses the other, and how often, in words.
                    let me = self.scene.as_ref().filter(|_| !picked.rest).map(|s| s.items[picked.item].title.clone());
                    let me = me.filter(|_| whole);
                    look.said = Some((if used >= uses { used_said("Used by", "Used", me.as_deref(), used) } else { used_said("Uses", "Uses it", me.as_deref(), uses) }, TEXT));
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
                        Lit::Table if first > 0 => Some((files_said(first, "writes it", "write it"), WRITES)),
                        Lit::Table => Some((files_said(second, "reads it", "read it"), SOFT)),
                        Lit::Changed => Some((files_said(first, "changed", "changed"), SOFT)),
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
            self.pen.text(&(*name).into(), Face::Strong, area.x + x, area.y + y + 3.0, TITLE, col(TEXT, told(fresh) * alpha), window, cx);
        }
        for card in &self.doors {
            let r = match self.turn.as_ref().map(|t| (&t.how, t.start)) {
                Some((How::Out(at), start)) => {
                    let t = ease(self.now.saturating_duration_since(start).as_secs_f32() / MOTION.as_secs_f32());
                    let whole = Rect { x: 0.0, y: 0.0, w: area.w, h: area.h };
                    card.rect.carried(at, &whole.toward(at, t))
                }
                _ => card.rect,
            };
            self.paint_door(area, card, &r, fresh * alpha, told(fresh) * alpha, window, cx);
        }
        let mut rung = None;
        for cell in &self.plan.cells {
            let (r, seen) = self.rect_now(cell);
            let mut look = self.look_of(cell);
            look.alpha *= seen * alpha;
            look.ink = told(seen) * alpha;
            self.paint_cell(area, &self.shown, cell, &r, &look, self.abouts.blurbs.get(&cell.part), window, cx);
            if look.ring && cell.block != Some(cell.part) {
                rung = Some((r, if cell.block.is_some() { 4.0 } else { 8.0 }, look.alpha));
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
        raise(window, &r, look.level, if cell.block.is_some() { 4.0 } else { 8.0 }, a);
        // What the next click goes into has the mark of what goes somewhere.
        const INTO: f32 = 16.0;
        let into = look.ring && (cell.part.rest || self.scene.as_ref().is_some_and(|s| s.openable(cell.part.item)));
        // Cut to the room it will have, so that a name does not flicker
        // through every shorter form of itself as its cell grows.
        let (w, h) = (cell.rect.w, cell.rect.h);
        let words = |window: &mut Window, draw: &mut dyn FnMut(&mut Window)| {
            // Only what is moving can be smaller than its words.
            if (at.w - w).abs() < 0.5 && (at.h - h).abs() < 0.5 { draw(window) } else { clipped(window, &r, |window| draw(window)) }
        };
        // There is room for one note, and what is said of it now comes first.
        let blurb = blurb.filter(|_| !look.back && !look.brief && look.said.is_none());
        let soft = blurb.map_or(0.0, |b| b.seen(self.now)) * look.ink;
        let body = |window: &mut Window, cx: &mut App| {
            for (x, y, line) in blurb.iter().flat_map(|b| &b.lines) {
                pen.text(line, Face::Plain, r.x + x, r.y + y, SMALL, col(SOFT, soft), window, cx);
            }
        };
        let Some(block) = cell.block else {
            let Some(b) = view.block(cell.part) else { return };
            if h < 20.0 || w < 40.0 {
                return;
            }
            // In the middle of one that is only a strip.
            let top = if h < HEAD + 6.0 { ((h - BODY.line) / 2.0).floor() } else { 11.0 };
            // What stands for several has no name of its own.
            let (face, tint) = if cell.part.rest && !look.strong { (Face::Plain, SOFT) } else { (Face::Strong, TEXT) };
            let into = into && pen.width(&b.name.clone().into(), face, BODY, window) <= w - 24.0 - INTO;
            let w = if into { w - INTO } else { w };
            let name = pen.fit(&b.name, face, BODY, w - 24.0, window);
            let wide = pen.width(&name, face, BODY, window);
            let size = lines(compact(cell.size));
            // One drawn without its parts says how many there are, if it can.
            let full = format!("{size} in {} parts", b.count);
            let room = w - 32.0 - wide;
            let long = !cell.open && !cell.part.rest && b.count > 1 && pen.width(&full.clone().into(), Face::Plain, SMALL, window) <= room;
            let beside = look.say(if long { &full } else { &size }, room, pen, window);
            let under = if beside.is_none() && !cell.open && h >= HEAD + 20.0 && blurb.is_none_or(|b| b.lines.is_empty()) { look.say(&size, w - 20.0, pen, window) } else { None };
            let x = 20.0 + wide;
            let said_w = beside.as_ref().map_or(0.0, |s| pen.width(&s.0, Face::Plain, SMALL, window));
            // All of what it says of itself, or none.
            let headline = blurb.and_then(|b| b.headline.as_ref()).filter(|said| beside.is_some() && x + said_w + 16.0 + pen.width(said, Face::Plain, SMALL, window) <= w - 12.0);
            words(window, &mut |window| {
                pen.text(&name, face, r.x + 12.0, r.y + top, BODY, look.tint(tint), window, cx);
                if let Some((said, ink)) = &beside {
                    pen.text(said, Face::Plain, r.x + x, r.y + top + 1.5, SMALL, *ink, window, cx);
                }
                if let Some((said, ink)) = &under {
                    pen.text(said, Face::Plain, r.x + 12.0, r.y + HEAD - 6.0, SMALL, *ink, window, cx);
                }
                if let Some(headline) = headline {
                    pen.text(headline, Face::Plain, r.x + x + said_w + 16.0, r.y + top + 1.5, SMALL, col(SOFT, soft), window, cx);
                }
                body(window, cx);
                if into {
                    surface::chevron(window, r.x + r.w - 16.0, r.y + top + BODY.line / 2.0, false, col(TEXT, look.ink));
                }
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
            if w < 80.0 { format!("+{}", cell.count) } else { format!("{} {}", cell.count, if all { "parts" } else { "more" }) }
        } else {
            view.block(block).and_then(|b| b.kids.iter().find(|k| k.item == cell.part.item)).map(|k| k.name.clone()).unwrap_or_default()
        };
        let face = if look.strong { Face::Strong } else { Face::Plain };
        let into = into && pen.width(&name.clone().into(), face, BODY, window) <= w - 16.0 - INTO;
        let cut = pen.fit(&name, face, BODY, w - 16.0, window);
        // Three letters and an ellipsis say nothing.
        if cut.as_ref() != name && cut.chars().count() < 5 {
            return;
        }
        // Its size is what it is drawn at, and is said when it is pointed at.
        let says = look.said.as_ref().filter(|_| h >= 48.0).and_then(|_| look.say("", w - 16.0, pen, window));
        let top = if h < 44.0 { ((h - BODY.line) / 2.0).floor() } else { 8.0 };
        words(window, &mut |window| {
            pen.text(&cut, face, r.x + 10.0, r.y + top, BODY, look.tint(if rest && !look.strong { SOFT } else { TEXT }), window, cx);
            if let Some((said, ink)) = &says {
                pen.text(said, Face::Plain, r.x + 10.0, r.y + 27.0, SMALL, *ink, window, cx);
            }
            body(window, cx);
            if into {
                surface::chevron(window, r.x + r.w - 14.0, r.y + top + BODY.line / 2.0, false, col(TEXT, look.ink));
            }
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
            let name = pen.fit(&lane.name, Face::Strong, BODY, r.w - 28.0, window);
            let wide = pen.text(&name, Face::Strong, r.x + 14.0, r.y + 13.0, BODY, col(TEXT, alpha), window, cx);
            if r.w - 36.0 - wide > pen.width(&lane.lines, Face::Plain, SMALL, window) {
                pen.text(&lane.lines, Face::Plain, r.x + 22.0 + wide, r.y + 14.5, SMALL, col(SOFT, alpha), window, cx);
            }
            if let Some(part) = lane.part {
                hot.push((Rect { h: 44.0, ..r }, Hot::Look(part)));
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
            let x = r.x + 12.0;
            pen.text(&number, Face::Strong, x, r.y + 10.0, BODY, col(if on > 0.5 { ACCENT_TEXT } else { SOFT }, alpha), window, cx);
            let x = x + if steps > 9 { 26.0 } else { 20.0 };
            let room = r.x + r.w - 12.0 - x;
            let name = pen.fit(&card.name, Face::Strong, BODY, room, window);
            pen.text(&name, Face::Strong, x, r.y + 10.0, BODY, col(TEXT, alpha), window, cx);
            let place = if card.guess { format!("{}, by name only", card.place) } else { card.place.to_string() };
            let place = pen.fit(&place, Face::Plain, SMALL, room, window);
            pen.text(&place, Face::Plain, x, r.y + 30.0, SMALL, col(SOFT, alpha), window, cx);
            let call = pen.fit_call(&card.call, card.reach, SMALL, room, window);
            pen.text(&call, Face::Code, x, r.y + 51.0, SMALL, col(SOFT, alpha), window, cx);
            hot.push((r, Hot::Step(n)));
        }
        if !way.ends.is_empty() {
            let mark = col(if way.ends[0].1 { WRITES_MARK } else { SOFT }, alpha);
            let (x, y) = (ox + laid.end.0, oy + laid.end.1);
            wire(window, &[(x, y - 18.0), (x, y - 5.0)], 0.0, mark, false);
            wedge(window, tip(x, y), mark);
            let lane = laid.lanes.get(way.lane_of.last().copied().unwrap_or(0)).copied().unwrap_or_default();
            let left = ox + lane.x + 26.0;
            let room = ox + lane.x + lane.w + 40.0 - left;
            // Each thing it ends in has a line of its own.
            for (i, (said, writes)) in way.ends.iter().enumerate() {
                let line = pen.fit(said, Face::Plain, BODY, room, window);
                pen.text(&line, Face::Plain, left, y + 6.0 + i as f32 * crate::lanes::END_H, BODY, col(if *writes { WRITES } else { TEXT }, alpha), window, cx);
            }
        }
        // The whole map, small, with the packages the path goes through, if
        // it would not lie over the path.
        let lowest = laid.lanes.first().map_or(0.0, |l| l.y + l.h - scrolled.1);
        let leftmost = laid.lanes.first().map_or(0.0, |l| l.x);
        // In a narrow window the bar at the foot has its place.
        if area.w > 560.0 && (area.h - 32.0 - MINI.1 > lowest || leftmost > MINI.0 + 26.0) {
            let r = Rect { x: area.x + 16.0, y: area.y + area.h - 16.0 - MINI.1, w: MINI.0, h: MINI.1 };
            raise(window, &r, L1, 6.0, alpha);
            // One of the smaller packages is lit as the block they share.
            let block = |lane: &crate::way::Lane| lane.part.and_then(|p| self.map.block_of(p)).map(|b| b.part);
            let current = way.lanes.get(way.lane_of.get(head.round() as usize).copied().unwrap_or(0)).and_then(block);
            for cell in self.mini.cells.iter().filter(|c| c.block.is_none()) {
                let on = way.lanes.iter().any(|l| block(l) == Some(cell.part));
                let c = cell.rect;
                let c = Rect { x: r.x + c.x / MINI_SCALE, y: r.y + c.y / MINI_SCALE, w: (c.w / MINI_SCALE).max(1.0), h: (c.h / MINI_SCALE).max(1.0) };
                round(window, &c, 1.5, col(if on { L4 } else { L2 }, alpha));
                // Where the reader is has the ring it has everywhere, and no more.
                if Some(cell.part) == current {
                    surface::outline(window, &c, 1.5, 1.0, col(ACCENT, alpha));
                }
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
        // A walkthrough of the code has the arrow keys, and what it says.
        if self.code_open() && self.drawer.walking() {
            return;
        }
        // One step is not played.
        let alone = steps < 2;
        let said: SharedString = format!("Step {} of {steps}", step + 1).into();
        let wide = pen.width(&said, Face::Plain, BODY, window);
        let w = 7.0 + 32.0 + 4.0 + 38.0 + 4.0 + 32.0 + 8.0 + wide + 18.0;
        let r = Rect { x: (area.x + (area.w - w) / 2.0).round(), y: area.y + area.h - 16.0 - 44.0, w, h: 44.0 };

        let line = self.narrations.get(&self.flow_id).and_then(|lines| lines.get(step)).filter(|l| !l.is_empty() && self.pointed.is_none()).cloned();
        let line = line.or_else(|| self.narrating().then(|| "Writing a line for each step\u{2026}".into()));
        if let Some(line) = line {
            // Beside the small map where there is room for both.
            let left = if area.w > 560.0 { 16.0 + MINI.0 + 12.0 } else { 16.0 };
            let room = (area.w - left - 16.0).min(560.0);
            let lines = pen.wrap(&line, Face::Plain, BODY, room - 32.0, window);
            let widest = lines.iter().map(|l| pen.width(l, Face::Plain, BODY, window)).fold(0.0, f32::max);
            let h = lines.len() as f32 * 20.0 + 24.0;
            let s = Rect { x: (area.x + ((area.w - widest - 32.0) / 2.0).max(left)).round(), y: if alone { r.y + r.h - h } else { r.y - 10.0 - h }, w: widest + 32.0, h };
            shadow(window, &s, 8.0, alpha);
            raise(window, &s, L3, 8.0, alpha);
            for (i, line) in lines.iter().enumerate() {
                pen.text(line, Face::Plain, s.x + 16.0, s.y + 13.0 + i as f32 * 20.0, BODY, col(TEXT, alpha), window, cx);
            }
        }

        if alone {
            return;
        }
        shadow(window, &r, 8.0, alpha);
        raise(window, &r, L3, 8.0, alpha);
        // Behind its buttons: a click between them stays where the reader is.
        self.hot.push((r, Hot::Step(step)));
        let y = r.y + 7.0;
        let mut x = r.x + 7.0;
        let mut control = |hot: Hot, w: f32, window: &mut Window| {
            let b = Rect { x, y, w, h: BUTTON_H };
            if hot == Hot::Play {
                raise(window, &b, L4, 6.0, alpha);
            } else if self.hot_hover == Some(hot) {
                round(window, &b, 6.0, col(L4, alpha));
            }
            self.hot.push((b, hot));
            x += w + 4.0;
            (b.x + (w - 12.0) / 2.0, b.y + 9.0)
        };
        let ink = |on: bool| col(TEXT, if on { alpha } else { alpha * 0.4 });
        let bar = |window: &mut Window, x: f32, y: f32, w: f32, color: Hsla| surface::fill(window, &Rect { x, y, w, h: 8.0 }, color);
        let (ix, iy) = control(Hot::Prev, 32.0, window);
        bar(window, ix + 2.0, iy + 2.0, 1.5, ink(step > 0));
        wedge(window, [(ix + 10.0, iy + 2.0), (ix + 10.0, iy + 10.0), (ix + 4.5, iy + 6.0)], ink(step > 0));
        let (ix, iy) = control(Hot::Play, 38.0, window);
        if auto {
            bar(window, ix + 2.5, iy + 2.0, 2.5, ink(true));
            bar(window, ix + 7.0, iy + 2.0, 2.5, ink(true));
        } else {
            wedge(window, [(ix + 3.0, iy + 1.5), (ix + 10.0, iy + 6.0), (ix + 3.0, iy + 10.5)], ink(true));
        }
        let more = step + 1 < steps;
        let (ix, iy) = control(Hot::Next, 32.0, window);
        bar(window, ix + 8.5, iy + 2.0, 1.5, ink(more));
        wedge(window, [(ix + 2.0, iy + 2.0), (ix + 2.0, iy + 10.0), (ix + 7.5, iy + 6.0)], ink(more));
        pen.text(&said, Face::Plain, x + 4.0, r.y + 13.0, BODY, col(TEXT, alpha), window, cx);
    }

    // ---- the bar -------------------------------------------------------------------

    /// What can be pressed at the right of the bar, from the right.
    fn bar_buttons(&self) -> Vec<(&'static str, Hot)> {
        let mut out = Vec::new();
        if self.timeline.is_open() {
            out.push(("Close", Hot::Timeline));
        }
        if !self.side_out() {
            out.push(("Ask", Hot::Show(Side::Ask)));
        }
        if self.playing() {
            if !self.side_out() {
                out.push(("Code", Hot::Show(Side::Code)));
            }
            if self.can_narrate() {
                out.push(("Narrate", Hot::Narrate));
            }
        } else if !self.timeline.is_open() {
            out.push(("Timeline", Hot::Timeline));
        }
        out
    }

    /// Draws buttons side by side from `right` leftward, as many as stay
    /// clear of `left`. Returns where the last one starts.
    fn paint_buttons(&mut self, buttons: &[(&'static str, Hot)], left: f32, mut right: f32, y: f32, window: &mut Window, cx: &mut App) -> f32 {
        for &(label, hot) in buttons {
            let label: SharedString = label.into();
            let w = self.pen.width(&label, Face::Plain, BODY, window) + 24.0;
            if right - w < left {
                break;
            }
            let r = Rect { x: right - w, y, w, h: BUTTON_H };
            button(window, &r, self.hot_hover == Some(hot), 1.0);
            self.pen.text(&label, Face::Plain, r.x + 12.0, r.y + 6.0, BODY, col(TEXT, 1.0), window, cx);
            self.hot.push((r, hot));
            right -= w + 8.0;
        }
        right + 8.0
    }

    /// Where the reader is on the left, each step back a button, what can be
    /// opened on the right, and between them the box to find things in.
    fn paint_bar(&mut self, bar: &Rect, window: &mut Window, cx: &mut App) {
        surface::fill(window, bar, col(L1, 1.0));
        rule(window, bar.x, bar.y, bar.w, col(top_of(L1), 1.0));
        rule(window, bar.x, bar.y + bar.h - 1.0, bar.w, col(LOW, 1.0));
        let y = ((BAR_H - BUTTON_H) / 2.0).floor();
        // The way back to where the reader was matters more than a button.
        const LEAST: f32 = 84.0;
        let back_w = if self.playing() && self.pointed.is_none() && self.guide.flows.len() > 1 { 250.0 } else { 120.0 };
        let buttons = self.bar_buttons();
        let right = self.paint_buttons(&buttons, bar.x + back_w + LEAST + 40.0, bar.x + bar.w - 16.0, y, window, cx) - 16.0;

        // The trail has the room it needs, if that leaves enough for the box.
        const FIELD: f32 = 200.0;
        let (trail, ways) = (self.trail(), self.ways_said());
        let wide = trail.iter().enumerate().map(|(n, c)| self.crumb_w(c, n > 0, window)).sum::<f32>() + APART * (trail.len() - 1) as f32;
        // And one over, for the place of the box is rounded.
        let wide = wide + ways.as_ref().map_or(0.0, |w| self.ways_w(w, window) + 14.0) + 1.0;
        let back_w = wide.min(right - bar.x - 32.0 - FIELD).max(back_w);

        // In the middle of the bar, unless the buttons are in the way of that.
        let w = (bar.w * 0.34).clamp(LEAST, 420.0).min(right - bar.x - back_w - 32.0).max(LEAST);
        let x = (bar.x + (bar.w - w) / 2.0).max(bar.x + back_w + 32.0).min(right - w).round();
        let field = Rect { x, y, w: w.round(), h: BUTTON_H };
        let over = self.hot_hover == Some(Hot::Find);
        self.guide.paint_field(&self.pen, &field, over, window, cx);
        self.hot.push((field, Hot::Find));

        self.paint_trail(trail, ways, bar.x + 16.0, field.x - 16.0, y, window, cx);
    }

    /// The trail as it is drawn: what goes somewhere is a button.
    fn trail(&self) -> Vec<(String, Option<Hot>)> {
        let trail = if self.timeline.is_open() { vec![(self.repo_name.to_string(), Some(Hot::Look(Part::default()))), ("Timeline".to_string(), None)] } else { self.crumbs() };
        let last = trail.len() - 1;
        // The last is where the reader is, but for what the map is lit for.
        trail.into_iter().enumerate().map(|(n, (name, hot))| (name, hot.filter(|hot| n < last || *hot == Hot::Back && self.guide.tab == Tab::Map))).collect()
    }

    /// Which of the paths from here this is: pressed, it lists them.
    fn ways_said(&self) -> Option<SharedString> {
        let count = self.guide.flows.len();
        (self.playing() && self.pointed.is_none() && count > 1).then(|| format!("Path {} of {count}", self.guide.flow.unwrap_or(0) + 1).into())
    }

    fn ways_w(&self, said: &SharedString, window: &mut Window) -> f32 {
        self.pen.width(said, Face::Plain, BODY, window) + 36.0
    }

    /// How wide a name on the trail is. Only a button has an edge for its
    /// name to stand off from, and only a place under another stands out.
    fn crumb_w(&self, (name, hot): &(String, Option<Hot>), under: bool, window: &mut Window) -> f32 {
        let face = if hot.is_none() && under { Face::Strong } else { Face::Plain };
        self.pen.width(&name.clone().into(), face, BODY, window) + if hot.is_some() { IN * 2.0 } else { 0.0 }
    }

    /// The trail back to the whole map, between `x` and `right`.
    #[allow(clippy::too_many_arguments)]
    fn paint_trail(&mut self, mut trail: Vec<(String, Option<Hot>)>, ways: Option<SharedString>, mut x: f32, right: f32, y: f32, window: &mut Window, cx: &mut App) {
        let ways_w = ways.as_ref().map_or(0.0, |w| self.ways_w(w, window));
        let right = right - if ways.is_some() { ways_w + 14.0 } else { 0.0 };
        // Where there is no room for all of it, what is left out is the
        // middle, then the start. Where the reader is always stays, and what
        // stands for the rest goes to the last of it.
        const DOTS: &str = "\u{2026}";
        const CUT: f32 = 64.0;
        let room = (right - x).max(0.0);
        let mut first = f32::MAX;
        loop {
            let wide: Vec<f32> = trail.iter().enumerate().map(|(n, c)| self.crumb_w(c, n > 0, window)).collect();
            let over = wide.iter().sum::<f32>() + APART * (trail.len() - 1) as f32 - room;
            if over <= 0.5 || trail.len() == 1 {
                break;
            }
            if trail.len() > 3 {
                let hot = if trail[1].0 == DOTS { trail.remove(2).1 } else { trail[1].1 };
                trail[1] = (DOTS.to_string(), hot);
            } else if trail[0].0 != DOTS && wide[0] - over >= CUT {
                first = wide[0] - over;
                break;
            } else if trail.len() == 3 {
                if trail[1].0 == DOTS { drop(trail.remove(0)) } else { trail[1].0 = DOTS.to_string() }
            } else if trail[0].0 != DOTS {
                trail[0].0 = DOTS.to_string();
            } else {
                break;
            }
        }
        let pen = &self.pen;
        let last = trail.len() - 1;
        let plain = trail[last].1.is_none();
        for (n, (name, hot)) in trail.into_iter().enumerate() {
            let here = n == last && last > 0;
            let face = if here && hot.is_none() { Face::Strong } else { Face::Plain };
            let around = if hot.is_some() { IN * 2.0 } else { 0.0 };
            let most = if n == last { right - x + 0.5 } else if n == 0 { first } else { f32::MAX };
            let name = pen.fit_middle(&name, face, BODY, (most - around).max(0.0), window);
            let w = pen.width(&name, face, BODY, window) + around;
            let r = Rect { x, y, w, h: BUTTON_H };
            if let Some(hot) = hot {
                button(window, &r, self.hot_hover == Some(hot), 1.0);
                self.hot.push((r, hot));
            }
            pen.text(&name, face, x + around / 2.0, y + 6.0, BODY, col(if hot.is_some() || n == last { TEXT } else { SOFT }, 1.0), window, cx);
            x += w;
            if n < last {
                surface::chevron(window, x + APART / 2.0, y + BUTTON_H / 2.0, false, col(SOFT, 1.0));
                x += APART;
            }
        }
        if let Some(said) = ways {
            let r = Rect { x: x + if plain { 14.0 } else { 8.0 }, y, w: ways_w, h: BUTTON_H };
            button(window, &r, self.guide.ways_open || self.hot_hover == Some(Hot::Ways), 1.0);
            pen.text(&said, Face::Plain, r.x + 12.0, y + 6.0, BODY, col(TEXT, 1.0), window, cx);
            surface::chevron(window, r.x + r.w - 15.0, y + BUTTON_H / 2.0 + 0.5, true, col(SOFT, 1.0));
            self.hot.push((r, Hot::Ways));
        }
    }

    /// Under the map or the page: what is said of it, of what the pointer is
    /// on or of what is picked, and what can be done with that.
    fn paint_foot(&mut self, area: &Rect, alpha: f32, window: &mut Window, cx: &mut App) {
        let foot = Rect { y: area.y + area.h - FOOT_H, h: FOOT_H, ..*area };
        let y = foot.y + 4.0;
        let mut buttons: Vec<(&str, Hot)> = Vec::new();
        if let (Some(part), Some(scene)) = (self.selected.filter(|_| self.guide.tab == Tab::Map), &self.scene) {
            let kind = &scene.items[part.item].kind;
            if part.rest || scene.openable(part.item) {
                buttons.push(("Look inside", Hot::Open));
            }
            if self.selected_function().is_some() {
                buttons.push(("Paths from here", Hot::Paths));
            }
            if !part.rest && matches!(kind, Kind::File | Kind::Sym(_)) && !self.code_open() {
                buttons.push(("Read the code", Hot::Show(Side::Code)));
            }
            // Last, clear of the others: it is the one that uses tokens.
            if self.can_explain() {
                buttons.push(("Explain", Hot::Explain));
            }
        }
        let right = if alpha > 0.99 { self.paint_buttons(&buttons, foot.x + 120.0, foot.x + foot.w - 16.0, y, window, cx) - 20.0 } else { foot.x + foot.w - 16.0 };
        let mut x = foot.x + 16.0;
        // What the index is doing, while it is doing something.
        let state = Some(self.state_text()).filter(|s| s.1).map(|s| (s.0.to_string(), false));
        for (n, (fact, writes)) in state.into_iter().chain(self.facts()).enumerate() {
            let room = right - x;
            if room < 90.0 {
                break;
            }
            let fact = self.pen.fit(&fact, Face::Plain, BODY, room, window);
            let tint = if writes { WRITES } else if n == 0 { TEXT } else { SOFT };
            x += self.pen.text(&fact, Face::Plain, x, y + 6.0, BODY, col(tint, alpha), window, cx) + 20.0;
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
                let top = ((BAR_H - BUTTON_H) / 2.0).floor();
                let mut x = r.x + 16.0;
                for (label, side) in [("Code", Side::Code), ("Ask", Side::Ask)] {
                    let label: SharedString = label.into();
                    let w = self.pen.width(&label, Face::Plain, BODY, window) + 28.0;
                    let t = Rect { x, y: top, w, h: BUTTON_H };
                    let over = self.hot_hover == Some(Hot::Show(side));
                    // The one that is open stands up, and the other lies flat.
                    if self.side == side {
                        raise(window, &t, L3, 6.0, 1.0);
                    } else if over {
                        round(window, &t, 6.0, col(L2, 1.0));
                    }
                    self.pen.text(&label, Face::Plain, t.x + 14.0, t.y + 6.0, BODY, col(if self.side == side || over { TEXT } else { SOFT }, 1.0), window, cx);
                    self.hot.push((t, Hot::Show(side)));
                    x += w + 4.0;
                }
                let shut = Rect { x: r.x + full - 42.0, y: top, w: 30.0, h: BUTTON_H };
                let over = self.hot_hover == Some(Hot::Close);
                if over {
                    round(window, &shut, 6.0, col(L2, 1.0));
                }
                surface::cross(window, shut.x + 15.0, shut.y + 15.0, col(if over { TEXT } else { SOFT }, 1.0));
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
        let (w, h) = (500.0f32.min(whole.w - 24.0), 412.0);
        let r = Rect { x: ((whole.w - w) / 2.0).round(), y: ((whole.h - h) / 2.0).round().max(12.0), w, h };
        self.settings_rect = r;
        shadow(window, &r, 8.0, 1.0);
        raise(window, &r, L2, 8.0, 1.0);
        let (left, right) = (r.x + 24.0, r.x + w - 24.0);
        pen.text(&"Settings".into(), Face::Strong, left, r.y + 20.0, TITLE, col(TEXT, 1.0), window, cx);
        surface::cross(window, right - 6.0, r.y + 31.0, col(SOFT, 1.0));
        self.settings_hits.push((Rect { x: right - 21.0, y: r.y + 16.0, w: 30.0, h: 30.0 }, SetHit::Close));

        let mut row = r.y + 64.0;
        let hits = &mut self.settings_hits;
        // One row of choices, the chosen one standing up from it.
        let mut choices = |label: &str, options: &[(&str, SetHit, bool)], row: &mut f32, window: &mut Window, cx: &mut App| {
            pen.text(&label.to_string().into(), Face::Plain, left, *row, SMALL, col(SOFT, 1.0), window, cx);
            let each = (right - left) / options.len() as f32;
            for (n, (name, hit, chosen)) in options.iter().enumerate() {
                let at = Rect { x: left + n as f32 * each, y: *row + 22.0, w: each, h: BUTTON_H };
                if *chosen {
                    raise(window, &at, L4, 6.0, 1.0);
                }
                let name: SharedString = name.to_string().into();
                let wide = pen.width(&name, Face::Plain, BODY, window);
                pen.text(&name, Face::Plain, at.x + (at.w - wide) / 2.0, at.y + 6.0, BODY, col(if *chosen { TEXT } else { SOFT }, 1.0), window, cx);
                hits.push((at, *hit));
            }
            *row += 76.0;
        };
        let three = |make: fn(Choice) -> SetHit, now: Choice, on: &'static str, off: &'static str| {
            [("Match the system", make(Choice::System), now == Choice::System), (on, make(Choice::On), now == Choice::On), (off, make(Choice::Off), now == Choice::Off)]
        };
        choices("Appearance", &three(SetHit::Theme, s.theme, "Light", "Dark"), &mut row, window, cx);
        choices("Motion", &three(SetHit::Motion, s.motion, "Reduced", "Full"), &mut row, window, cx);
        if s.cap_fixed {
            pen.text(&"Tokens a session may use".into(), Face::Plain, left, row, SMALL, col(SOFT, 1.0), window, cx);
            let fixed: SharedString = format!("{}, set by RECON_TOKEN_CAP", s.token_cap.map(|c| compact(c as u64)).unwrap_or_else(|| "No limit".into())).into();
            pen.text(&fixed, Face::Plain, left, row + 24.0, BODY, col(TEXT, 1.0), window, cx);
            row += 76.0;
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
            row += 26.0;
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
        let press = |label: &str, y: f32, window: &mut Window, cx: &mut App| {
            let label: SharedString = label.to_string().into();
            let w = self.pen.width(&label, Face::Plain, BODY, window) + 28.0;
            let r = Rect { x: (mx - w / 2.0).round(), y: y.round(), w, h: BUTTON_H };
            surface::button(window, &r, self.hot_hover == Some(Hot::Folder), 1.0);
            self.pen.text(&label, Face::Plain, r.x + 14.0, r.y + 6.0, BODY, col(TEXT, 1.0), window, cx);
            r
        };
        if let Some(error) = &self.error {
            centred("This folder could not be opened", Face::Strong, my - 58.0, TITLE, TEXT, window, cx);
            let lines = self.pen.wrap(error, Face::Plain, BODY, (self.whole.w - 80.0).min(560.0), window);
            for (i, line) in lines.iter().enumerate() {
                centred(line, Face::Plain, my - 28.0 + i as f32 * BODY.line, BODY, SOFT, window, cx);
            }
            let r = press("Open another folder", my - 8.0 + lines.len() as f32 * BODY.line, window, cx);
            self.hot.push((r, Hot::Folder));
            return;
        }
        let Some(engine) = &self.engine else {
            centred("Open a folder to map it", Face::Strong, my - 24.0, TITLE, TEXT, window, cx);
            centred("Drop one on Recon in the Dock, press \u{2318}O, or choose it here", Face::Plain, my + 6.0, BODY, SOFT, window, cx);
            let r = press("Open a folder", my + 40.0, window, cx);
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
            let find = view.guide.finding.then_some(view.guide.field);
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
