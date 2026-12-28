//! The code drawer: one function's text, slid in from the right when the
//! reader asks to see it. It marks the line that calls the next step of a
//! flow and the lines where the function reaches outside the process, and
//! it can walk through the function a few lines at a time: a band of light
//! moves down the code while a caption under it says what those lines do.

use std::time::{Duration, Instant};

use gpui::{App, Bounds, ContentMask, SharedString, Window, point, px, size};

use recon_ai::cards::Step;
use recon_core::query::Place;

use crate::geom::{Rect, Tween, ease};
use crate::guide::{fill, round};
use crate::pen::{Face, Pen};
use crate::theme::*;

pub const DRAWER_W: f32 = 560.0;
/// At most this many lines of one function are read: as far as a walkthrough reaches.
pub const MAX_LINES: usize = recon_ai::cards::WALK_REACH;
const SLIDE: Duration = Duration::from_millis(320);
const LINE_H: f32 = 19.0;
const CODE_SIZE: f32 = 12.0;
const HEADER_H: f32 = 84.0;
/// How long the band of light takes to move from one step to the next.
const GLIDE: Duration = Duration::from_millis(340);
const NOTE_SIZE: f32 = 13.0;
const NOTE_LINE: f32 = 20.0;
/// The caption never grows past this many lines of text.
const NOTE_LINES: usize = 7;

/// What a click in the drawer asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DrawerHit {
    Close,
    /// Start the walkthrough, or end the one under way.
    Walk,
    Back,
    Forward,
}

/// A walk through the code in the drawer.
struct Walk {
    steps: Vec<Step>,
    at: usize,
    /// The band of light, in pixels from the top of the code.
    top: Tween,
    height: Tween,
    /// Each step's note, broken into lines for the width it was last drawn at.
    notes: Vec<Vec<SharedString>>,
    notes_w: f32,
    /// Bring the band into view at the next paint.
    follow: bool,
    /// The last line the model has been asked about. A long function is
    /// walked a part at a time, and the next part goes on from here.
    asked_to: u32,
    /// The next part has been asked for and has not arrived.
    more_asked: bool,
    /// No further part is to be had: asking for one came to nothing.
    done: bool,
}

/// What the drawer is showing.
pub struct Shown {
    pub title: SharedString,
    pub place: SharedString,
    pub note: SharedString,
    /// The number of the first line.
    pub start: u32,
    pub lines: Vec<SharedString>,
    /// Lines left out below the last one.
    pub cut: u32,
    /// Line numbers where the next step of the flow is called.
    pub calls: Vec<u32>,
    /// Line numbers where the function leaves the process.
    pub exits: Vec<u32>,
    /// Runs of lines that differ from what the reader is comparing with.
    pub changed: Vec<(u32, u32)>,
    /// The whole file is new, so the lines are marked as new and not as changed.
    pub fresh: bool,
    /// Not code from the repository: what was sent to the model.
    pub aside: bool,
    /// What a walkthrough of this code would be asked about. None when it
    /// cannot be walked.
    pub walk_of: Option<Place>,
    /// On a path: the stop after this one, which a walkthrough can go on to.
    pub next: Option<SharedString>,
}

impl Shown {
    /// Code as it is drawn: tabs as four spaces, very long lines cut.
    pub fn tidy(line: &str) -> SharedString {
        let mut out = line.replace('\t', "    ");
        if out.len() > 400 {
            let cut = (0..=400).rev().find(|&i| out.is_char_boundary(i)).unwrap_or(0);
            out.truncate(cut);
            out.push('\u{2026}');
        }
        out.into()
    }
}

pub struct Drawer {
    open: Tween,
    shown: Option<Shown>,
    scroll: Tween,
    /// Scroll to the first marked line at the next paint.
    settle: bool,
    walk: Option<Walk>,
    /// A walkthrough has been asked for and has not arrived.
    asking: bool,
    /// What can be clicked, as drawn in the last frame.
    hits: Vec<(Rect, DrawerHit)>,
    /// How much of the bottom of the drawer the caption had in the last frame.
    caption_h: f32,
    /// How each line of the code is coloured. Empty when it is not code in
    /// a language the app reads.
    tones: Vec<Vec<crate::syntax::Span>>,
}

impl Default for Drawer {
    fn default() -> Self {
        Drawer { open: Tween::fixed(0.0), shown: None, scroll: Tween::fixed(0.0), settle: false, walk: None, asking: false, hits: Vec::new(), caption_h: 0.0, tones: Vec::new() }
    }
}

impl Drawer {
    pub fn is_open(&self) -> bool {
        self.open.target() > 0.5
    }

    pub fn show(&mut self, shown: Shown, now: Instant) {
        self.tones = match shown.walk_of.as_ref().and_then(|p| crate::syntax::family_of(&p.path)) {
            Some(family) if !shown.aside => crate::syntax::tones(&shown.lines, family),
            _ => Vec::new(),
        };
        self.shown = Some(shown);
        self.scroll = Tween::fixed(0.0);
        self.settle = true;
        self.walk = None;
        self.asking = false;
        self.caption_h = 0.0;
        if !self.is_open() {
            self.open.retarget(1.0, crate::geom::moving(SLIDE), now);
        }
    }

    /// The code being read, as its title and place.
    pub fn reading(&self) -> Option<(&SharedString, &SharedString)> {
        self.shown.as_ref().filter(|s| self.is_open() && !s.aside).map(|s| (&s.title, &s.place))
    }

    pub fn close(&mut self, now: Instant) {
        if self.is_open() {
            self.open.retarget(0.0, crate::geom::moving(SLIDE), now);
        }
    }

    pub fn animating(&self, now: Instant) -> bool {
        self.open.active(now) || self.scroll.active(now) || self.walk.as_ref().is_some_and(|w| w.follow || w.top.active(now) || w.height.active(now))
    }

    /// The code that a walkthrough could be asked for now: something that
    /// can be walked is open, and no walkthrough is on or on its way.
    pub fn can_walk(&self) -> Option<&Place> {
        self.shown.as_ref().filter(|_| self.is_open() && self.walk.is_none() && !self.asking)?.walk_of.as_ref()
    }

    /// What names the code in the drawer, for telling whether a walkthrough
    /// that has arrived is of it, and the lines a walkthrough would cover.
    pub fn walk_key(&self) -> Option<(String, (u32, u32))> {
        let shown = self.shown.as_ref().filter(|_| self.is_open())?;
        let place = shown.walk_of.as_ref()?;
        let last = shown.start + (shown.lines.len().min(recon_ai::cards::WALK_LINES) as u32).saturating_sub(1);
        Some((format!("{}:{}", place.path, shown.start), (shown.start, last)))
    }

    pub fn walk_asked(&mut self) {
        self.asking = true;
    }

    pub fn walk_failed(&mut self) {
        self.asking = false;
        if let Some(walk) = &mut self.walk {
            walk.more_asked = false;
            walk.done = true;
        }
    }

    /// What a walkthrough of this code is asked about, whether or not one is on.
    pub fn walk_place(&self) -> Option<&Place> {
        self.shown.as_ref().filter(|_| self.is_open())?.walk_of.as_ref()
    }

    /// The last line of the code that is shown.
    fn last_shown(shown: &Shown) -> u32 {
        shown.start + (shown.lines.len() as u32).saturating_sub(1)
    }

    /// At the last step of a walkthrough that has not reached the end of
    /// the code: the lines its next part would cover.
    pub fn walk_more(&self) -> Option<(u32, u32)> {
        let (walk, shown) = (self.walk.as_ref()?, self.shown.as_ref()?);
        let last = Self::last_shown(shown);
        if walk.more_asked || walk.done || walk.at + 1 != walk.steps.len() || walk.asked_to >= last {
            return None;
        }
        let from = walk.steps.last()?.to + 1;
        (from <= last).then(|| (from, (from + recon_ai::cards::WALK_LINES as u32 - 1).min(last)))
    }

    pub fn walk_more_asked(&mut self) {
        if let Some(walk) = &mut self.walk {
            walk.more_asked = true;
        }
    }

    /// At the last step of a walkthrough that has no more of this code to
    /// cover: the stop of the path it can go on to.
    pub fn walk_next(&self) -> Option<&SharedString> {
        let (walk, shown) = (self.walk.as_ref()?, self.shown.as_ref()?);
        if walk.at + 1 != walk.steps.len() || walk.more_asked || self.walk_more().is_some() {
            return None;
        }
        shown.next.as_ref()
    }

    /// Adds the next part of a walkthrough and moves on to it.
    pub fn extend_walk(&mut self, steps: &[Step], asked_to: u32, now: Instant) {
        let Some(walk) = &mut self.walk else { return };
        walk.steps.extend_from_slice(steps);
        walk.notes.clear();
        walk.more_asked = false;
        walk.asked_to = walk.asked_to.max(asked_to);
        self.walk_step(true, now);
    }

    pub fn walking(&self) -> bool {
        self.walk.is_some()
    }

    /// Begins walking through the code that is open. `asked_to` is the
    /// last line the steps were asked to cover.
    pub fn start_walk(&mut self, steps: Vec<Step>, asked_to: u32) {
        self.asking = false;
        let (Some(shown), Some(first)) = (&self.shown, steps.first()) else { return };
        let (top, height) = Self::band(shown.start, first);
        self.walk = Some(Walk {
            steps,
            at: 0,
            top: Tween::fixed(top),
            height: Tween::fixed(height),
            notes: Vec::new(),
            notes_w: 0.0,
            follow: true,
            asked_to,
            more_asked: false,
            done: false,
        });
    }

    pub fn end_walk(&mut self) {
        self.walk = None;
        self.caption_h = 0.0;
    }

    /// Moves the walkthrough on or back. False at either end.
    pub fn walk_step(&mut self, forward: bool, now: Instant) -> bool {
        let (Some(walk), Some(shown)) = (&mut self.walk, &self.shown) else { return false };
        let to = if forward { walk.at + 1 } else { walk.at.wrapping_sub(1) };
        let Some(step) = walk.steps.get(to) else { return false };
        walk.at = to;
        let (top, height) = Self::band(shown.start, step);
        walk.top.retarget(top, crate::geom::moving(GLIDE), now);
        walk.height.retarget(height, crate::geom::moving(GLIDE), now);
        walk.follow = true;
        true
    }

    /// Where a step's lines are, in pixels from the top of the code.
    fn band(start: u32, step: &Step) -> (f32, f32) {
        (step.from.saturating_sub(start) as f32 * LINE_H, (step.to + 1 - step.from) as f32 * LINE_H)
    }

    /// The step the walkthrough is at: its number from 1, how many there
    /// are, and its lines.
    pub fn walk_at(&self) -> Option<(usize, usize, u32, u32)> {
        let walk = self.walk.as_ref()?;
        let step = &walk.steps[walk.at];
        Some((walk.at + 1, walk.steps.len(), step.from, step.to))
    }

    /// How wide the drawer is now, and how wide it will be when it has
    /// finished moving, in a window `total` wide.
    pub fn width(&self, total: f32, now: Instant) -> (f32, f32) {
        let full = DRAWER_W.min(total * 0.46);
        (full * ease(self.open.value(now)), full * self.open.target())
    }

    fn body(rect: &Rect) -> Rect {
        Rect { x: rect.x, y: rect.y + HEADER_H, w: rect.w, h: rect.h - HEADER_H }
    }

    /// The part of the drawer the code has: under the header and over the caption.
    fn code_area(&self, rect: &Rect) -> Rect {
        let body = Self::body(rect);
        Rect { h: (body.h - self.caption_h).max(LINE_H), ..body }
    }

    fn most(&self, rect: &Rect) -> f32 {
        let lines = self.shown.as_ref().map(|s| s.lines.len() + usize::from(s.cut > 0)).unwrap_or(0);
        (lines as f32 * LINE_H + 28.0 - self.code_area(rect).h).max(0.0)
    }

    pub fn scroll_by(&mut self, rect: &Rect, dy: f32, now: Instant) {
        let to = (self.scroll.value(now) - dy).clamp(0.0, self.most(rect));
        self.scroll = Tween::fixed(to);
    }

    /// What a click at a point in the drawer asks for.
    pub fn click(&self, rect: &Rect, x: f32, y: f32) -> Option<DrawerHit> {
        if x >= rect.x + rect.w - 44.0 && y <= rect.y + 44.0 {
            return Some(DrawerHit::Close);
        }
        self.hits.iter().find(|(r, _)| r.contains(x, y)).map(|(_, hit)| *hit)
    }

    /// Draws the drawer in `rect`, which is as wide as it has slid so far;
    /// `full` is its width once open.
    pub fn paint(&mut self, pen: &Pen, rect: &Rect, full: f32, now: Instant, window: &mut Window, cx: &mut App) {
        if rect.w < 1.0 {
            return;
        }
        let Some(shown) = &self.shown else { return };
        let whole = Rect { w: full, ..*rect };
        let body = Self::body(&whole);
        let last_line = shown.start + (shown.lines.len() as u32 + shown.cut).saturating_sub(1);
        self.hits.clear();

        // The caption: what the lines in the light do. As tall as the longest
        // note needs, so that the code does not shift from step to step.
        let note_room = full - 44.0;
        let mut caption = 0.0;
        if let Some(walk) = &mut self.walk {
            if walk.notes.is_empty() || (walk.notes_w - note_room).abs() > 0.5 {
                walk.notes = walk.steps.iter().map(|s| pen.wrap(&s.note.replace('`', ""), Face::Plain, NOTE_SIZE, note_room, window).into_iter().take(NOTE_LINES).collect()).collect();
                walk.notes_w = note_room;
            }
            let lines = walk.notes.iter().map(Vec::len).max().unwrap_or(1).max(1);
            caption = (44.0 + lines as f32 * NOTE_LINE + 38.0).min(body.h * 0.6);
        }
        self.caption_h = caption;
        let code = Rect { h: (body.h - caption).max(LINE_H), ..body };
        let most = (shown.lines.len() as f32 * LINE_H + if shown.cut > 0 { LINE_H } else { 0.0 } + 28.0 - code.h).max(0.0);

        if std::mem::take(&mut self.settle)
            && let Some(first) = shown.calls.iter().chain(&shown.exits).min()
        {
            let at = first.saturating_sub(shown.start) as f32 * LINE_H;
            self.scroll = Tween::fixed((at - code.h * 0.3).clamp(0.0, most));
        }
        if let Some(walk) = &mut self.walk
            && std::mem::take(&mut walk.follow)
        {
            // The band is left where it is when it can be read there;
            // otherwise it is brought to a fifth of the way down.
            let (top, height) = (walk.top.target(), walk.height.target());
            let on = top - self.scroll.target() + 12.0;
            let fits = on >= code.h * 0.06 && on + height <= code.h * 0.86;
            if !fits {
                self.scroll.retarget((top - code.h * 0.2).clamp(0.0, most), crate::geom::moving(GLIDE), now);
            }
        }
        let scroll = self.scroll.value(now).clamp(0.0, most);

        let mask = |r: &Rect| ContentMask { bounds: Bounds { origin: point(px(r.x), px(r.y)), size: size(px(r.w), px(r.h)) } };
        let mut hits: Vec<(Rect, DrawerHit)> = Vec::new();
        let (walking, asking) = (self.walk.is_some(), self.asking);
        // What the last step of the walkthrough can go on to: more of this code, or the next stop of a path.
        let more = self.walk_more();
        let next = self.walk_next().cloned();
        window.with_content_mask(Some(mask(rect)), |window| {
            fill(window, &whole, col(RAIL, 1.0));
            fill(window, &Rect { x: rect.x, y: rect.y, w: 1.0, h: rect.h }, col(BOX_BORDER, 1.0));
            let x = rect.x + 22.0;
            let room = full - 44.0 - 36.0;
            pen.text(&pen.fit(&shown.title, Face::Strong, 14.5, room, window), Face::Strong, x, rect.y + 16.0, 14.5, col(TEXT, 0.96), window, cx);
            pen.text(&pen.fit(&shown.place, Face::Plain, 11.5, room, window), Face::Plain, x, rect.y + 39.0, 11.5, col(TEXT_DIM, 1.0), window, cx);
            // The way into the walkthrough sits at the end of the note's line.
            let offer: Option<(SharedString, bool)> = if shown.walk_of.is_none() {
                None
            } else if asking {
                Some(("Writing the walkthrough\u{2026}".into(), false))
            } else if walking {
                Some(("End the walkthrough".into(), true))
            } else {
                Some(("Walk through".into(), true))
            };
            let offer_w = offer.as_ref().map(|(text, _)| pen.width(text, Face::Plain, 11.5, window) + 18.0).unwrap_or(0.0);
            pen.text(&pen.fit(&shown.note, Face::Plain, 11.5, room + 36.0 - offer_w, window), Face::Plain, x, rect.y + 57.0, 11.5, col(TEXT_FAINT, 1.0), window, cx);
            if let Some((text, live)) = offer {
                let ox = rect.x + full - 22.0 - (offer_w - 18.0);
                pen.text(&text, Face::Plain, ox, rect.y + 57.0, 11.5, col(if live { ACCENT } else { TEXT_FAINT }, if live { 0.9 } else { 1.0 }), window, cx);
                if live {
                    hits.push((Rect { x: ox - 6.0, y: rect.y + 51.0, w: offer_w - 6.0, h: 26.0 }, DrawerHit::Walk));
                }
            }
            pen.text(&"\u{d7}".into(), Face::Plain, rect.x + full - 30.0, rect.y + 12.0, 17.0, col(TEXT_DIM, 1.0), window, cx);
            fill(window, &Rect { x: rect.x + 1.0, y: rect.y + HEADER_H - 1.0, w: full, h: 1.0 }, col(BOX_BORDER, 0.8));
        });

        // Where the light is now, in pixels from the top of the code.
        let lit = self.walk.as_ref().map(|w| (w.top.value(now), w.height.value(now)));
        let seen = Rect { w: rect.w.min(full), ..code };
        window.with_content_mask(Some(mask(&seen)), |window| {
            let last = shown.start + shown.lines.len().saturating_sub(1) as u32;
            let digits = last.to_string().len() as f32;
            let digit_w = pen.width(&"0".into(), Face::Code, CODE_SIZE, window);
            let code_x = body.x + 22.0 + digits * digit_w + 18.0;
            if let Some((top, height)) = lit {
                let y = code.y + 12.0 + top - scroll - 2.0;
                round(window, &Rect { x: body.x + 6.0, y, w: full - 14.0, h: height + 2.0 }, 5.0, col(ACCENT, 0.09));
                round(window, &Rect { x: body.x + 6.0, y, w: 3.0, h: height + 2.0 }, 1.5, col(ACCENT, 0.95));
            }
            let first = (scroll / LINE_H).floor().max(0.0) as usize;
            let count = (code.h / LINE_H) as usize + 2;
            for (n, line) in shown.lines.iter().enumerate().skip(first).take(count) {
                let number = shown.start + n as u32;
                let y = code.y + 12.0 + n as f32 * LINE_H - scroll;
                let mark = if shown.calls.contains(&number) {
                    Some(ACCENT)
                } else if shown.exits.contains(&number) {
                    Some(INCOMING)
                } else {
                    None
                };
                // During a walkthrough the light decides what is bright: a
                // line is as bright as it is far inside the band.
                let glow = lit.map(|(top, height)| {
                    let mid = (n as f32 + 0.5) * LINE_H;
                    ((mid - top).min(top + height - mid) / (LINE_H * 0.5) + 1.0).clamp(0.0, 1.0)
                });
                // A thin bar down the edge of the lines that have changed.
                if shown.changed.iter().any(|(a, b)| number >= *a && number <= *b) {
                    fill(window, &Rect { x: body.x + 1.0, y: y - 1.0, w: 2.5, h: LINE_H }, col(if shown.fresh { NEW } else { CHANGED }, 0.85));
                }
                if let Some(color) = mark {
                    if lit.is_none() {
                        fill(window, &Rect { x: body.x + 1.0, y: y - 1.0, w: full, h: LINE_H }, col(color, 0.13));
                    }
                    round(window, &Rect { x: body.x + if lit.is_some() { 13.0 } else { 7.0 }, y: y + 2.0, w: 3.0, h: LINE_H - 6.0 }, 1.5, col(color, 0.95));
                }
                let label: SharedString = number.to_string().into();
                let w = digit_w * label.len() as f32;
                let (faint, bright) = match glow {
                    Some(g) => (col(TEXT_FAINT, 0.55 + 0.45 * g), 0.4 + 0.58 * g),
                    None if mark.is_some() => (col(TEXT_DIM, 1.0), 0.98),
                    None => (col(TEXT_FAINT, 0.9), 0.86),
                };
                pen.text(&label, Face::Code, code_x - 18.0 - w, y, CODE_SIZE, faint, window, cx);
                match self.tones.get(n) {
                    Some(spans) => {
                        // The colours are a little brighter than plain text is drawn, so that they tell.
                        let runs: Vec<(usize, gpui::Hsla)> =
                            spans.iter().map(|&(len, tone)| (len, col(syntax(tone), if tone == crate::syntax::Tone::Plain { bright } else { (bright * 1.08).min(1.0) }))).collect();
                        pen.runs(line, Face::Code, code_x, y, CODE_SIZE, &runs, window, cx);
                    }
                    None => {
                        pen.text(line, Face::Code, code_x, y, CODE_SIZE, col(TEXT, bright), window, cx);
                    }
                }
            }
            if shown.cut > 0 {
                let y = code.y + 12.0 + shown.lines.len() as f32 * LINE_H - scroll + 4.0;
                let more: SharedString = format!("{} more lines not shown", shown.cut).into();
                pen.text(&more, Face::Plain, code_x, y, 11.5, col(TEXT_FAINT, 1.0), window, cx);
            }
            if most > 0.0 {
                let h = (code.h * code.h / (most + code.h)).max(28.0);
                let y = code.y + (code.h - h) * scroll / most;
                round(window, &Rect { x: body.x + full - 6.0, y, w: 2.5, h }, 1.25, col(TEXT_FAINT, 0.5));
            }
        });

        if let Some(walk) = &self.walk {
            let under = Rect { x: body.x, y: code.y + code.h, w: rect.w.min(full), h: caption };
            window.with_content_mask(Some(mask(&under)), |window| {
                fill(window, &Rect { w: full, ..under }, col(PANEL, 1.0));
                fill(window, &Rect { x: under.x + 1.0, y: under.y, w: full, h: 1.0 }, col(BOX_BORDER, 1.0));
                let step = &walk.steps[walk.at];
                let x = under.x + 22.0;
                let lines = if step.from == step.to { format!("line {}", step.from) } else { format!("lines {}\u{2013}{}", step.from, step.to) };
                let head: SharedString = format!("Step {} of {}  \u{b7}  {lines}", walk.at + 1, walk.steps.len()).into();
                pen.text(&head, Face::Strong, x, under.y + 14.0, 12.0, col(ACCENT, 0.95), window, cx);
                // Back and forward, for the mouse.
                let (bx, by) = (under.x + full - 74.0, under.y + 9.0);
                let onward = walk.at + 1 < walk.steps.len() || more.is_some() || next.is_some();
                for (n, (mark, hit, live)) in [("\u{2039}", DrawerHit::Back, walk.at > 0), ("\u{203a}", DrawerHit::Forward, onward)].into_iter().enumerate() {
                    let x = bx + n as f32 * 28.0;
                    pen.text(&mark.into(), Face::Plain, x + 8.0, by, 17.0, col(if live { TEXT } else { TEXT_FAINT }, if live { 0.9 } else { 0.5 }), window, cx);
                    if live {
                        hits.push((Rect { x, y: by - 2.0, w: 26.0, h: 28.0 }, hit));
                    }
                }
                for (n, line) in walk.notes.get(walk.at).into_iter().flatten().enumerate() {
                    pen.text(line, Face::Plain, x, under.y + 40.0 + n as f32 * NOTE_LINE, NOTE_SIZE, col(TEXT, 0.93), window, cx);
                }
                let stops_short = walk.at + 1 == walk.steps.len() && step.to + 3 < last_line;
                let hint: SharedString = if walk.more_asked {
                    "Writing the next part\u{2026}".into()
                } else if let Some((from, _)) = more {
                    format!("\u{2192} goes on from line {from}, of {last_line}  \u{b7}  esc ends the walkthrough").into()
                } else if let Some(next) = &next {
                    pen.fit(&format!("\u{2192} goes on to {next}, the next step of the path  \u{b7}  esc ends"), Face::Plain, 11.0, full - 44.0, window)
                } else if stops_short {
                    format!("The walkthrough stops here; the code runs on to line {last_line}").into()
                } else {
                    "\u{2190} \u{2192} step  \u{b7}  esc ends the walkthrough".into()
                };
                pen.text(&hint, Face::Plain, x, under.y + caption - 26.0, 11.0, col(TEXT_FAINT, 1.0), window, cx);
            });
        }
        self.hits = hits;
    }

    /// The drawer as text, for a script.
    pub fn describe(&self) -> Option<String> {
        let shown = self.shown.as_ref().filter(|_| self.is_open())?;
        let mut out = format!(
            "drawer: {} | {} | {} | lines {}-{} | calls at {:?} | leaves at {:?}",
            shown.title,
            shown.place,
            shown.note,
            shown.start,
            shown.start + shown.lines.len().saturating_sub(1) as u32,
            shown.calls,
            shown.exits
        );
        if !shown.changed.is_empty() {
            let last = shown.start + shown.lines.len().saturating_sub(1) as u32;
            let here: Vec<String> = shown.changed.iter().filter(|(a, b)| *a <= last && *b >= shown.start).map(|(a, b)| if a == b { a.to_string() } else { format!("{a}-{b}") }).collect();
            out.push_str(&format!(" | changed lines {}", here.join(", ")));
        }
        if self.asking {
            out.push_str("\nwalk: asked for");
        }
        if let Some(walk) = &self.walk {
            let step = &walk.steps[walk.at];
            let ranges: Vec<String> = walk.steps.iter().map(|s| format!("{}-{}", s.from, s.to)).collect();
            out.push_str(&format!(
                "\nwalk: step {} of {} | lines {}-{} | scrolled to {:.0} | {} | all: {}",
                walk.at + 1,
                walk.steps.len(),
                step.from,
                step.to,
                self.scroll.target(),
                step.note,
                ranges.join(" ")
            ));
        }
        Some(out)
    }
}
