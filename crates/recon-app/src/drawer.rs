//! The code in the panel on the right: one function's text. It marks the
//! line that calls the next step of a path and the lines that write to a
//! database, and it can walk through the function a few lines at a time: a
//! band of light moves down the code while a caption under it says what
//! those lines do.

use std::time::{Duration, Instant};

use gpui::{App, SharedString, Window};

use recon_ai::cards::Step;
use recon_core::query::Place;

use crate::geom::{Rect, Tween};
use crate::pen::{BODY, Face, Pen, SMALL, TITLE};
use crate::surface::{clipped, fill, raise, round, rule, scrollbar, strokes};
use crate::theme::*;

/// At most this many lines of one function are read: as far as a walkthrough reaches.
pub const MAX_LINES: usize = recon_ai::cards::WALK_REACH;
const LINE_H: f32 = 19.0;
/// Where the code starts, after the line numbers.
const GUTTER: f32 = 46.0;
/// How long the band of light takes to move from one step to the next.
const GLIDE: Duration = Duration::from_millis(320);
/// The caption never grows past this many lines of text.
const NOTE_LINES: usize = 7;

/// What a click in the drawer asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DrawerHit {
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
    /// Line numbers where it writes to a database.
    pub writes: Vec<u32>,
    /// Runs of lines that differ from what the reader is comparing with.
    pub changed: Vec<(u32, u32)>,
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
    shown: Option<Shown>,
    scroll: Tween,
    /// How far long lines are pulled to the left, and how far they can be.
    across: f32,
    widest: f32,
    /// Scroll to the first marked line at the next paint.
    settle: bool,
    walk: Option<Walk>,
    /// A walkthrough has been asked for and has not arrived.
    asking: bool,
    /// What can be clicked, as drawn in the last frame.
    hits: Vec<(Rect, DrawerHit)>,
    hover: Option<DrawerHit>,
    /// How tall the title was in the last frame, and the caption.
    head_h: f32,
    caption_h: f32,
    /// How each line of the code is coloured. Empty when it is not code in
    /// a language the app reads.
    tones: Vec<Vec<crate::syntax::Span>>,
}

impl Default for Drawer {
    fn default() -> Self {
        Drawer {
            shown: None,
            scroll: Tween::fixed(0.0),
            across: 0.0,
            widest: 0.0,
            settle: false,
            walk: None,
            asking: false,
            hits: Vec::new(),
            hover: None,
            head_h: 0.0,
            caption_h: 0.0,
            tones: Vec::new(),
        }
    }
}

impl Drawer {
    pub fn show(&mut self, shown: Shown) {
        self.tones = match shown.walk_of.as_ref().and_then(|p| crate::syntax::family_of(&p.path)) {
            Some(family) if !shown.aside => crate::syntax::tones(&shown.lines, family),
            _ => Vec::new(),
        };
        *self = Drawer { shown: Some(shown), settle: true, tones: std::mem::take(&mut self.tones), ..Drawer::default() };
    }

    /// Leaves nothing to read.
    pub fn clear(&mut self) {
        *self = Drawer::default();
    }

    pub fn has_code(&self) -> bool {
        self.shown.as_ref().is_some_and(|s| !s.aside)
    }

    /// The code being read, as its title and place.
    pub fn reading(&self) -> Option<(&SharedString, &SharedString)> {
        self.shown.as_ref().filter(|s| !s.aside).map(|s| (&s.title, &s.place))
    }

    pub fn animating(&self, now: Instant) -> bool {
        self.scroll.active(now) || self.walk.as_ref().is_some_and(|w| w.follow || w.top.active(now) || w.height.active(now))
    }

    /// The code that a walkthrough could be asked for now: something that
    /// can be walked is open, and no walkthrough is on or on its way.
    pub fn can_walk(&self) -> Option<&Place> {
        self.shown.as_ref().filter(|_| self.walk.is_none() && !self.asking)?.walk_of.as_ref()
    }

    /// What names the code in the drawer, for telling whether a walkthrough
    /// that has arrived is of it, and the lines a walkthrough would cover.
    pub fn walk_key(&self) -> Option<(String, (u32, u32))> {
        let shown = self.shown.as_ref()?;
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
        self.shown.as_ref()?.walk_of.as_ref()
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

    /// The part of the panel the code has: under the title and over the caption.
    fn code_area(&self, rect: &Rect) -> Rect {
        Rect { y: rect.y + self.head_h, h: (rect.h - self.head_h - self.caption_h).max(LINE_H), ..*rect }
    }

    /// How tall all the code is.
    fn tall(&self) -> f32 {
        let lines = self.shown.as_ref().map_or(0, |s| s.lines.len() + usize::from(s.cut > 0) * 2);
        lines as f32 * LINE_H + 12.0
    }

    pub fn scroll_by(&mut self, rect: &Rect, dx: f32, dy: f32, now: Instant) {
        let code = self.code_area(rect);
        let most = (self.tall() - code.h).max(0.0);
        self.scroll = Tween::fixed((self.scroll.value(now) - dy).clamp(0.0, most));
        self.across = (self.across - dx).clamp(0.0, (self.widest + GUTTER + 16.0 - code.w).max(0.0));
    }

    /// What a click at a point asks for.
    pub fn click(&self, x: f32, y: f32) -> Option<DrawerHit> {
        self.hits.iter().find(|(r, _)| r.contains(x, y)).map(|(_, hit)| *hit)
    }

    pub fn point(&mut self, _rect: &Rect, x: f32, y: f32) {
        self.hover = self.click(x, y);
    }

    /// Draws the code in `rect`, or says `none` when there is nothing to read.
    #[allow(clippy::too_many_arguments)]
    pub fn paint(&mut self, pen: &Pen, rect: &Rect, none: &str, now: Instant, window: &mut Window, cx: &mut App) {
        self.hits.clear();
        let Some(shown) = &self.shown else {
            for (i, line) in pen.wrap(none, Face::Plain, BODY, rect.w - 24.0, window).iter().enumerate() {
                pen.text(line, Face::Plain, rect.x + 12.0, rect.y + 14.0 + i as f32 * BODY.line, BODY, col(SOFT, 1.0), window, cx);
            }
            return;
        };
        let last_line = shown.start + (shown.lines.len() as u32 + shown.cut).saturating_sub(1);
        let (walking, asking) = (self.walk.is_some(), self.asking);
        // What the last step of the walkthrough can go on to: more of this code, or the next stop of a path.
        let more = self.walk_more();
        let next = self.walk_next().cloned();
        let mut hits: Vec<(Rect, DrawerHit)> = Vec::new();

        // The title, and at the end of its line the way into the walkthrough.
        let left = rect.x + 12.0;
        let mut room = rect.w - 24.0;
        if shown.walk_of.is_some() {
            let label: SharedString = if asking { "Writing\u{2026}" } else if walking { "End walkthrough" } else { "Walk through" }.into();
            let w = pen.width(&label, Face::Plain, BODY, window) + 20.0;
            let r = Rect { x: rect.x + rect.w - 12.0 - w, y: rect.y + 10.0, w, h: 26.0 };
            if asking {
                pen.text(&label, Face::Plain, r.x + 10.0, r.y + 4.0, BODY, col(SOFT, 1.0), window, cx);
            } else {
                raise(window, &r, if self.hover == Some(DrawerHit::Walk) { L4 } else { L3 }, 5.0, 1.0);
                pen.text(&label, Face::Plain, r.x + 10.0, r.y + 4.0, BODY, col(TEXT, 1.0), window, cx);
                hits.push((r, DrawerHit::Walk));
            }
            room -= w + 12.0;
        }
        let title = pen.fit(&shown.title, Face::Strong, TITLE, room, window);
        pen.text(&title, Face::Strong, left, rect.y + 10.0, TITLE, col(TEXT, 1.0), window, cx);
        let mut y = rect.y + 32.0;
        // The title is a function's own name, which is code; where it is, and why it is shown, go under it.
        for (n, line) in [&shown.place, &shown.note].into_iter().filter(|l| !l.is_empty()).enumerate() {
            let room = if n == 0 { room } else { rect.w - 24.0 };
            let line = if n == 0 { pen.fit_end(line, Face::Plain, SMALL, room, window) } else { pen.fit(line, Face::Plain, SMALL, room, window) };
            pen.text(&line, Face::Plain, left, y, SMALL, col(SOFT, 1.0), window, cx);
            y += SMALL.line;
        }
        let head_h = y + 8.0 - rect.y;

        // The caption: what the lines in the light do. As tall as the longest
        // note needs, so that the code does not shift from step to step.
        let note_room = rect.w - 24.0;
        let mut caption = 0.0;
        if let Some(walk) = &mut self.walk {
            if walk.notes.is_empty() || (walk.notes_w - note_room).abs() > 0.5 {
                walk.notes = walk.steps.iter().map(|s| pen.wrap(&s.note.replace('`', ""), Face::Plain, BODY, note_room, window).into_iter().take(NOTE_LINES).collect()).collect();
                walk.notes_w = note_room;
            }
            let lines = walk.notes.iter().map(Vec::len).max().unwrap_or(1).max(1);
            caption = (38.0 + lines as f32 * LINE_H + 34.0).min((rect.h - head_h) * 0.6);
        }
        (self.head_h, self.caption_h) = (head_h, caption);
        let code = self.code_area(rect);
        let tall = self.tall();
        let most = (tall - code.h).max(0.0);
        let shown = self.shown.as_ref().expect("checked above");

        if std::mem::take(&mut self.settle) {
            let one = pen.width(&"0".into(), Face::Code, BODY, window);
            self.widest = shown.lines.iter().map(|l| l.chars().count()).max().unwrap_or(0) as f32 * one;
            if let Some(first) = shown.calls.iter().chain(&shown.writes).min() {
                let at = first.saturating_sub(shown.start) as f32 * LINE_H;
                self.scroll = Tween::fixed((at - code.h * 0.3).clamp(0.0, most));
            }
        }
        if let Some(walk) = &mut self.walk
            && std::mem::take(&mut walk.follow)
        {
            // The band is left where it is when it can be read there;
            // otherwise it is brought to a fifth of the way down.
            let (top, height) = (walk.top.target(), walk.height.target());
            let on = top - self.scroll.target();
            let fits = on >= code.h * 0.06 && on + height <= code.h * 0.86;
            if !fits {
                self.scroll.retarget((top - code.h * 0.2).clamp(0.0, most), crate::geom::moving(GLIDE), now);
            }
        }
        let scroll = self.scroll.value(now).clamp(0.0, most);
        // Where the light is now, in pixels from the top of the code.
        let lit = self.walk.as_ref().map(|w| (w.top.value(now), w.height.value(now)));
        let across = self.across;
        clipped(window, &code, |window| {
            if let Some((top, height)) = lit {
                let band = Rect { x: code.x + 1.0, y: code.y + top - scroll, w: code.w - 1.0, h: height };
                fill(window, &band, col(L3, 1.0));
                fill(window, &Rect { w: 2.0, ..band }, col(ACCENT, 1.0));
            }
            let first = (scroll / LINE_H).floor().max(0.0) as usize;
            let count = (code.h / LINE_H) as usize + 2;
            let rows = || shown.lines.iter().enumerate().skip(first).take(count).map(|(n, line)| (n, line, shown.start + n as u32, code.y + n as f32 * LINE_H - scroll));
            for (_, _, number, y) in rows() {
                let writes = shown.writes.contains(&number);
                if lit.is_none() && (writes || shown.calls.contains(&number)) {
                    fill(window, &Rect { x: code.x + 1.0, y, w: code.w - 1.0, h: LINE_H }, col(if writes { WRITES_LINE } else { L3 }, 1.0));
                }
                // A thin bar down the edge of the lines that have changed.
                if shown.changed.iter().any(|(a, b)| number >= *a && number <= *b) {
                    fill(window, &Rect { x: code.x + 1.0, y, w: 2.0, h: LINE_H }, col(SOFT, 1.0));
                }
                let tint = if writes { WRITES } else if shown.calls.contains(&number) { ACCENT_TEXT } else { SOFT };
                pen.text_to(&number.to_string().into(), Face::Code, code.x + GUTTER - 12.0, y + 0.5, BODY, col(tint, 1.0), window, cx);
            }
            clipped(window, &Rect { x: code.x + GUTTER, w: code.w - GUTTER, ..code }, |window| {
                for (n, line, _, y) in rows() {
                    // During a walkthrough the light decides what is bright: a
                    // line is as bright as it is far inside the band.
                    let bright = lit.map_or(1.0, |(top, height)| {
                        let mid = (n as f32 + 0.5) * LINE_H;
                        0.55 + 0.45 * ((mid - top).min(top + height - mid) / (LINE_H * 0.5) + 1.0).clamp(0.0, 1.0)
                    });
                    let x = code.x + GUTTER - across;
                    match self.tones.get(n) {
                        Some(spans) => {
                            let face = |tone| if tone == crate::syntax::Tone::Comment { Face::Note } else { Face::Code };
                            let runs: Vec<(usize, Face, gpui::Hsla)> = spans.iter().map(|&(len, tone)| (len, face(tone), col(syntax(tone), bright))).collect();
                            pen.runs(line, x, y + 0.5, BODY, &runs, window, cx);
                        }
                        None => {
                            pen.text(line, Face::Code, x, y + 0.5, BODY, col(TEXT, bright), window, cx);
                        }
                    }
                }
            });
            if shown.cut > 0 {
                let y = code.y + shown.lines.len() as f32 * LINE_H - scroll + 8.0;
                pen.text(&format!("{} more lines", shown.cut).into(), Face::Plain, code.x + GUTTER, y, SMALL, col(SOFT, 1.0), window, cx);
            }
            scrollbar(window, &code, tall, scroll);
        });

        if let Some(walk) = &self.walk {
            let under = Rect { x: rect.x + 1.0, y: code.y + code.h, w: rect.w - 1.0, h: caption };
            fill(window, &under, col(L2, 1.0));
            rule(window, under.x, under.y - 1.0, under.w, col(LOW, 1.0));
            rule(window, under.x, under.y, under.w, col(top_of(L2), 1.0));
            clipped(window, &under, |window| {
                let step = &walk.steps[walk.at];
                let head: SharedString = format!("Step {} of {}", walk.at + 1, walk.steps.len()).into();
                let w = pen.text(&head, Face::Strong, left, under.y + 11.0, BODY, col(TEXT, 1.0), window, cx);
                let lines = if step.from == step.to { format!("line {}", step.from) } else { format!("lines {} to {}", step.from, step.to) };
                pen.text(&lines.into(), Face::Plain, left + w + 8.0, under.y + 12.0, SMALL, col(SOFT, 1.0), window, cx);
                // Back and forward, for the mouse.
                let onward = walk.at + 1 < walk.steps.len() || more.is_some() || next.is_some();
                for (n, (hit, live)) in [(DrawerHit::Back, walk.at > 0), (DrawerHit::Forward, onward)].into_iter().enumerate() {
                    let r = Rect { x: under.x + under.w - 70.0 + n as f32 * 30.0, y: under.y + 7.0, w: 28.0, h: 26.0 };
                    if live && self.hover == Some(hit) {
                        round(window, &r, 5.0, col(L3, 1.0));
                    }
                    let (mx, my, d) = (r.x + 14.0, r.y + 13.0, if hit == DrawerHit::Back { 2.0 } else { -2.0 });
                    strokes(window, 1.5, &[&[(mx + d, my - 4.0), (mx - d, my), (mx + d, my + 4.0)]], col(TEXT, if live { 1.0 } else { 0.35 }));
                    if live {
                        hits.push((r, hit));
                    }
                }
                for (n, line) in walk.notes.get(walk.at).into_iter().flatten().enumerate() {
                    pen.text(line, Face::Plain, left, under.y + 38.0 + n as f32 * LINE_H, BODY, col(TEXT, 1.0), window, cx);
                }
                let stops_short = walk.at + 1 == walk.steps.len() && step.to + 3 < last_line;
                let hint = if walk.more_asked {
                    "Writing the next part\u{2026}".to_string()
                } else if let Some((from, _)) = more {
                    format!("\u{2192} goes on from line {from} of {last_line}, esc ends it")
                } else if let Some(next) = &next {
                    format!("\u{2192} goes on to {next}, the next step of the path, esc ends it")
                } else if stops_short {
                    format!("The walkthrough stops here. The code goes on to line {last_line}.")
                } else {
                    "\u{2190} \u{2192} to step, esc ends it".to_string()
                };
                let hint = pen.fit(&hint, Face::Plain, SMALL, note_room, window);
                pen.text(&hint, Face::Plain, left, under.y + caption - 25.0, SMALL, col(SOFT, 1.0), window, cx);
            });
        }
        self.hits = hits;
    }

    /// The drawer as text, for a script.
    pub fn describe(&self) -> Option<String> {
        let shown = self.shown.as_ref()?;
        let mut out = format!(
            "drawer: {} | {} | {} | lines {}-{} | calls at {:?} | writes at {:?}",
            shown.title,
            shown.place,
            shown.note,
            shown.start,
            shown.start + shown.lines.len().saturating_sub(1) as u32,
            shown.calls,
            shown.writes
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
