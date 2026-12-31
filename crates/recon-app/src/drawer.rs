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
use crate::surface::{self, BUTTON_H, clipped, fill, round, rule, scrollbar, strokes};
use crate::theme::*;

/// At most this many lines of one function are read: as far as a walkthrough reaches.
pub const MAX_LINES: usize = recon_ai::cards::WALK_REACH;
const LINE_H: f32 = 20.0;
/// Where the code starts, after the line numbers.
const GUTTER: f32 = 46.0;
/// How long the band of light takes to move from one step to the next.
const GLIDE: Duration = Duration::from_millis(320);
/// Kept clear at the right of the code, for the bar that says how far down it is.
const MARGIN: f32 = 14.0;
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
    /// Where the lines were when that was worked out: see [`Drawer::fold`].
    folds: u32,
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
    /// Takes the room off the left of the code that says nothing: what every
    /// line is set in by, and half of each further step in of four or more.
    /// In a panel this narrow that is the difference between a line and three.
    fn draw_in(lines: &mut [SharedString]) {
        let inset = |l: &str| l.len() - l.trim_start_matches(' ').len();
        let own = |l: &&SharedString| !l.trim().is_empty();
        let all = lines.iter().filter(own).map(|l| inset(l)).min().unwrap_or(0);
        // The stars down a comment are set in by one more than it is.
        let step = lines.iter().filter(own).filter(|l| !l.trim_start().starts_with('*')).map(|l| inset(l) - all).filter(|&n| n > 0).min().unwrap_or(0);
        for line in lines.iter_mut().filter(|l| !l.trim().is_empty()) {
            let by = inset(line) - all;
            let by = if step >= 4 { by / 4 * 2 + by % 4 } else { by };
            *line = format!("{}{}", " ".repeat(by), line.trim_start_matches(' ')).into();
        }
    }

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
    /// The rows the lines take: a long one is folded into several. Each is
    /// its line, the bytes of it, and how far in it starts, in letters.
    rows: Vec<(usize, usize, usize, usize)>,
    /// The first row of each line, and the count of all.
    first: Vec<usize>,
    /// How many letters fit across, as the rows were last made for, and how
    /// many times they have been made.
    fits: usize,
    folds: u32,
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
            rows: Vec::new(),
            first: Vec::new(),
            fits: 0,
            folds: 0,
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
    pub fn show(&mut self, mut shown: Shown) {
        if !shown.aside {
            Shown::draw_in(&mut shown.lines);
        }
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
        let (top, height) = self.band(shown.start, first);
        self.walk = Some(Walk {
            steps,
            at: 0,
            top: Tween::fixed(top),
            height: Tween::fixed(height),
            folds: self.folds,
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
        let (Some(walk), Some(shown)) = (&self.walk, &self.shown) else { return false };
        let to = if forward { walk.at + 1 } else { walk.at.wrapping_sub(1) };
        let Some(step) = walk.steps.get(to) else { return false };
        let (top, height) = self.band(shown.start, step);
        let Some(walk) = &mut self.walk else { return false };
        walk.at = to;
        walk.top.retarget(top, crate::geom::moving(GLIDE), now);
        walk.height.retarget(height, crate::geom::moving(GLIDE), now);
        walk.follow = true;
        true
    }

    /// Where a step's lines are, in pixels from the top of the code.
    fn band(&self, start: u32, step: &Step) -> (f32, f32) {
        let (from, to) = (self.top_of(step.from.saturating_sub(start) as usize), self.top_of((step.to + 1).saturating_sub(start) as usize));
        (from, (to - from).max(LINE_H))
    }

    /// Where a line starts, in pixels from the top of the code.
    fn top_of(&self, line: usize) -> f32 {
        let row = self.first.get(line).or(self.first.last()).copied().unwrap_or(line);
        row as f32 * LINE_H
    }

    /// Divides the lines into rows no longer than there is room for.
    fn fold(&mut self, fits: usize) {
        if self.fits == fits {
            return;
        }
        (self.fits, self.folds) = (fits, self.folds + 1);
        (self.rows, self.first) = (Vec::new(), Vec::new());
        for (n, line) in self.shown.iter().flat_map(|s| s.lines.iter().enumerate()) {
            self.first.push(self.rows.len());
            self.rows.extend(folded(line, fits).into_iter().map(|(from, to, inset)| (n, from, to, inset)));
        }
        self.first.push(self.rows.len());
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
        let lines = self.rows.len() + self.shown.as_ref().map_or(0, |s| usize::from(s.cut > 0) * 2);
        lines as f32 * LINE_H + 12.0
    }

    pub fn scroll_by(&mut self, rect: &Rect, dy: f32, now: Instant) {
        let code = self.code_area(rect);
        let most = (self.tall() - code.h).max(0.0);
        self.scroll = Tween::fixed((self.scroll.value(now) - dy).clamp(0.0, most));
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
            for (i, line) in pen.wrap(none, Face::Plain, BODY, rect.w - 32.0, window).iter().enumerate() {
                pen.text(line, Face::Plain, rect.x + 16.0, rect.y + 16.0 + i as f32 * BODY.line, BODY, col(SOFT, 1.0), window, cx);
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
        let left = rect.x + 16.0;
        let mut room = rect.w - 32.0;
        if shown.walk_of.is_some() {
            let label: SharedString = if asking { "Writing\u{2026}" } else if walking { "End walkthrough" } else { "Walk through" }.into();
            let w = pen.width(&label, Face::Plain, BODY, window) + 24.0;
            let r = Rect { x: rect.x + rect.w - 16.0 - w, y: rect.y + 16.0, w, h: BUTTON_H };
            if asking {
                pen.text(&label, Face::Plain, r.x + 12.0, r.y + 6.0, BODY, col(SOFT, 1.0), window, cx);
            } else {
                let ink = surface::press(window, &r, !walking, self.hover == Some(DrawerHit::Walk), 1.0);
                pen.text(&label, Face::Plain, r.x + 12.0, r.y + 6.0, BODY, ink, window, cx);
                hits.push((r, DrawerHit::Walk));
            }
            room -= w + 12.0;
        }
        let title = pen.fit(&shown.title, Face::Strong, TITLE, room, window);
        pen.text(&title, Face::Strong, left, rect.y + 14.0, TITLE, col(TEXT, 1.0), window, cx);
        let mut y = rect.y + 40.0;
        // The title is a function's own name, which is code; where it is, and why it is shown, go under it.
        let place = pen.fit_end(&shown.place, Face::Plain, SMALL, room, window);
        let mut note = pen.wrap(&shown.note, Face::Plain, SMALL, rect.w - 32.0, window);
        if note.len() > 2 {
            let rest = note.drain(1..).map(|l| l.to_string()).collect::<Vec<_>>().join(" ");
            note.push(pen.fit(&rest, Face::Plain, SMALL, rect.w - 32.0, window));
        }
        for line in std::iter::once(place).chain(note).filter(|l| !l.is_empty()) {
            pen.text(&line, Face::Plain, left, y, SMALL, col(SOFT, 1.0), window, cx);
            y += SMALL.line + 2.0;
        }
        let head_h = y + 12.0 - rect.y;

        // The caption: what the lines in the light do. As tall as the longest
        // note needs, so that the code does not shift from step to step.
        let note_room = rect.w - 32.0;
        let mut caption = 0.0;
        if let Some(walk) = &mut self.walk {
            if walk.notes.is_empty() || (walk.notes_w - note_room).abs() > 0.5 {
                walk.notes = walk.steps.iter().map(|s| pen.wrap(&s.note.replace('`', ""), Face::Plain, BODY, note_room, window).into_iter().take(NOTE_LINES).collect()).collect();
                walk.notes_w = note_room;
            }
            let lines = walk.notes.iter().map(Vec::len).max().unwrap_or(1).max(1);
            caption = (46.0 + lines as f32 * LINE_H + 40.0).min((rect.h - head_h) * 0.6);
        }
        (self.head_h, self.caption_h) = (head_h, caption);
        let code = self.code_area(rect);
        let one = pen.width(&"0".into(), Face::Code, BODY, window).max(1.0);
        self.fold((((code.w - GUTTER - MARGIN) / one).floor().max(1.0) as usize).max(24));
        // The band goes with the lines where these have moved.
        if let (Some(walk), Some(shown)) = (&self.walk, &self.shown)
            && walk.folds != self.folds
        {
            let (top, height) = self.band(shown.start, &walk.steps[walk.at]);
            if let Some(walk) = &mut self.walk {
                (walk.top, walk.height, walk.folds, walk.follow) = (Tween::fixed(top), Tween::fixed(height), self.folds, true);
            }
        }
        let tall = self.tall();
        let most = (tall - code.h).max(0.0);
        let shown = self.shown.as_ref().expect("checked above");
        // To the top of a line, so that none is cut through under the title.
        let whole = |at: f32| ((at / LINE_H).round() * LINE_H).clamp(0.0, most);

        if std::mem::take(&mut self.settle)
            && let Some(first) = shown.calls.iter().chain(&shown.writes).min()
        {
            let at = self.top_of(first.saturating_sub(shown.start) as usize);
            self.scroll = Tween::fixed(whole(at - code.h * 0.3));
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
                self.scroll.retarget(whole(top - code.h * 0.2), crate::geom::moving(GLIDE), now);
            }
        }
        let scroll = self.scroll.value(now).clamp(0.0, most);
        // Where the light is now, in pixels from the top of the code.
        let lit = self.walk.as_ref().map(|w| (w.top.value(now), w.height.value(now)));
        clipped(window, &code, |window| {
            if let Some((top, height)) = lit {
                let band = Rect { x: code.x + 1.0, y: code.y + top - scroll, w: code.w - 1.0, h: height };
                fill(window, &band, col(L3, 1.0));
                fill(window, &Rect { w: 2.0, ..band }, col(ACCENT, 1.0));
            }
            let first = (scroll / LINE_H).floor().max(0.0) as usize;
            let count = (code.h / LINE_H) as usize + 2;
            let rows = || self.rows.iter().enumerate().skip(first).take(count).map(|(at, &(n, from, to, inset))| (at, n, (from, to, inset), shown.start + n as u32, code.y + at as f32 * LINE_H - scroll));
            for (_, _, (from, ..), number, y) in rows() {
                let writes = shown.writes.contains(&number);
                if lit.is_none() && (writes || shown.calls.contains(&number)) {
                    fill(window, &Rect { x: code.x + 1.0, y, w: code.w - 1.0, h: LINE_H }, col(if writes { WRITES_LINE } else { L3 }, 1.0));
                }
                // A thin bar down the edge of the lines that have changed.
                if shown.changed.iter().any(|(a, b)| number >= *a && number <= *b) {
                    fill(window, &Rect { x: code.x + 1.0, y, w: 2.0, h: LINE_H }, col(SOFT, 1.0));
                }
                // A line has one number, however many rows it takes.
                if from > 0 {
                    continue;
                }
                let tint = if writes { WRITES } else if shown.calls.contains(&number) { ACCENT_TEXT } else { SOFT };
                pen.text_to(&number.to_string().into(), Face::Code, code.x + GUTTER - 12.0, y + 0.5, BODY, col(tint, 1.0), window, cx);
            }
            clipped(window, &Rect { x: code.x + GUTTER, w: code.w - GUTTER - 8.0, ..code }, |window| {
                for (at, n, (from, to, inset), _, y) in rows() {
                    let line = &shown.lines[n];
                    // During a walkthrough the light decides what is bright: a
                    // line is as bright as it is far inside the band.
                    let bright = lit.map_or(1.0, |(top, height)| {
                        let mid = (at as f32 + 0.5) * LINE_H;
                        0.55 + 0.45 * ((mid - top).min(top + height - mid) / (LINE_H * 0.5) + 1.0).clamp(0.0, 1.0)
                    });
                    let x = code.x + GUTTER + inset as f32 * one;
                    let part: SharedString = if (from, to) == (0, line.len()) { line.clone() } else { line[from..to].to_string().into() };
                    match self.tones.get(n) {
                        Some(spans) => {
                            let face = |tone| if tone == crate::syntax::Tone::Comment { Face::Note } else { Face::Code };
                            let runs: Vec<(usize, Face, gpui::Hsla)> = within(spans, from, to).map(|(len, tone)| (len, face(tone), col(syntax(tone), bright))).collect();
                            pen.runs(&part, x, y + 0.5, BODY, &runs, window, cx);
                        }
                        None => {
                            pen.text(&part, Face::Code, x, y + 0.5, BODY, col(TEXT, bright), window, cx);
                        }
                    }
                }
            });
            if shown.cut > 0 {
                let y = code.y + self.rows.len() as f32 * LINE_H - scroll + 8.0;
                pen.text(&format!("{} more {}", shown.cut, if shown.cut == 1 { "line" } else { "lines" }).into(), Face::Plain, code.x + GUTTER, y, SMALL, col(SOFT, 1.0), window, cx);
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
                let head: SharedString = format!("Part {} of {}", walk.at + 1, walk.steps.len()).into();
                let w = pen.text(&head, Face::Strong, left, under.y + 14.0, BODY, col(TEXT, 1.0), window, cx);
                let lines = if step.from == step.to { format!("line {}", step.from) } else { format!("lines {} to {}", step.from, step.to) };
                pen.text(&lines.into(), Face::Plain, left + w + 8.0, under.y + 15.0, SMALL, col(SOFT, 1.0), window, cx);
                // Back and forward, for the mouse.
                let onward = walk.at + 1 < walk.steps.len() || more.is_some() || next.is_some();
                for (n, (hit, live)) in [(DrawerHit::Back, walk.at > 0), (DrawerHit::Forward, onward)].into_iter().enumerate() {
                    let r = Rect { x: under.x + under.w - 70.0 + n as f32 * 30.0, y: under.y + 8.0, w: 28.0, h: 30.0 };
                    if live && self.hover == Some(hit) {
                        round(window, &r, 5.0, col(L3, 1.0));
                    }
                    let (mx, my, d) = (r.x + 14.0, r.y + 15.0, if hit == DrawerHit::Back { 2.0 } else { -2.0 });
                    strokes(window, 1.5, &[&[(mx + d, my - 4.0), (mx - d, my), (mx + d, my + 4.0)]], col(TEXT, if live { 1.0 } else { 0.35 }));
                    if live {
                        hits.push((r, hit));
                    }
                }
                for (n, line) in walk.notes.get(walk.at).into_iter().flatten().enumerate() {
                    pen.text(line, Face::Plain, left, under.y + 46.0 + n as f32 * LINE_H, BODY, col(TEXT, 1.0), window, cx);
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
                pen.text(&hint, Face::Plain, left, under.y + caption - 28.0, SMALL, col(SOFT, 1.0), window, cx);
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

/// A line of code in rows of so many letters at most: the bytes of each row,
/// and how far in it starts. It is broken where the code comes apart, and
/// inside a name only if there is no other way; what follows is set in under it.
fn folded(line: &str, fits: usize) -> Vec<(usize, usize, usize)> {
    let at: Vec<(usize, char)> = line.char_indices().collect();
    if at.len() <= fits {
        return vec![(0, line.len(), 0)];
    }
    let indent = at.iter().take_while(|c| c.1 == ' ').count();
    // The words of a comment stay under each other.
    let mark = line.trim_start();
    let mark = ["/// ", "//! ", "// ", "# ", "* "].iter().find(|m| mark.starts_with(**m)).map(|m| m.len());
    let inset = (indent + mark.unwrap_or(4)).min(fits / 2);
    let word = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    // Whether a row may end before the letter at `i`: well, or at all.
    let well = |i: usize| matches!(at[i - 1].1, ' ' | ',' | '(' | '{' | '[' | ';') || (at[i].1 == '.' && at[i - 1].1 != '.' && !at[i - 1].1.is_ascii_digit());
    let apart = |i: usize| at[i].1 != ' ' && !(word(at[i - 1].1) && word(at[i].1)) && at[i - 1].1 != at[i].1;
    let mut rows = Vec::new();
    let mut from = 0;
    while from < at.len() {
        let hang = if from == 0 { 0 } else { inset };
        let room = fits - hang;
        let mut to = (from + room).min(at.len());
        if to < at.len() {
            // Not so early that the row is all but empty.
            let begun = from + if from == 0 { indent } else { 0 };
            let least = |share: f32| (begun + ((from + room).saturating_sub(begun) as f32 * share) as usize).max(from + 1);
            let cut = (least(0.5)..=to).rev().find(|&i| well(i)).or_else(|| (least(0.2)..=to).rev().find(|&i| apart(i)));
            to = cut.unwrap_or(to);
        }
        let byte = |i: usize| at.get(i).map_or(line.len(), |c| c.0);
        rows.push((byte(from), byte(to), hang));
        from = to;
        while at.get(from).is_some_and(|c| c.1 == ' ') {
            from += 1;
        }
    }
    rows
}

/// The colours of a part of a line, from those of all of it.
fn within(spans: &[crate::syntax::Span], from: usize, to: usize) -> impl Iterator<Item = crate::syntax::Span> + '_ {
    let mut start = 0;
    spans.iter().filter_map(move |&(len, tone)| {
        let (a, b) = (start.max(from), (start + len).min(to));
        start += len;
        (b > a).then(|| (b - a, tone))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::Tone;

    #[test]
    fn a_long_line_is_folded_and_loses_nothing_but_spaces() {
        assert_eq!(folded("let a = 1;", 20), [(0, 10, 0)]);
        let line = "    let found = things.iter().filter(|t| t.name == name).map(short, \u{e9}long).collect::<Vec<_>>();";
        for fits in [24, 30, 47, 80] {
            let rows = folded(line, fits);
            assert!(rows.len() > 1);
            let mut end = 0;
            for &(from, to, inset) in &rows {
                assert!(line[end..from].trim().is_empty(), "left out {:?}", &line[end..from]);
                assert!(line[from..to].chars().count() + inset <= fits);
                end = to;
            }
            assert_eq!(end, line.len());
        }
        // Never through a name where there is another place.
        let line = "  const booking = await this.bookingGuestsService.addGuests(bookingUid, body, user);";
        let rows: Vec<&str> = folded(line, 54).iter().map(|r| &line[r.0..r.1]).collect();
        assert_eq!(rows, ["  const booking = await this.bookingGuestsService", ".addGuests(bookingUid, body, user);"]);
        assert_eq!(folded("    // one two three four five six", 24).last().map(|r| r.2), Some(7));
        // One long word is cut where it has to be.
        assert_eq!(folded(&"x".repeat(70), 30).iter().map(|r| r.1 - r.0).sum::<usize>(), 70);
    }

    #[test]
    fn code_is_drawn_without_the_room_at_its_left_that_all_of_it_has() {
        let of = |text: &str| {
            let mut lines: Vec<SharedString> = text.lines().map(|l| l.to_string().into()).collect();
            Shown::draw_in(&mut lines);
            lines.iter().map(|l| l.to_string()).collect::<Vec<_>>().join("\n")
        };
        assert_eq!(of("    fn a() {\n        if b {\n            c();\n\n        }\n    }"), "fn a() {\n  if b {\n    c();\n\n  }\n}");
        // Set in by two already.
        assert_eq!(of("  if (a) {\n    b();\n  }"), "if (a) {\n  b();\n}");
        // The stars of a comment do not make a step of one.
        assert_eq!(of("/**\n * Says.\n */\na {\n    b\n}"), "/**\n * Says.\n */\na {\n  b\n}");
    }

    #[test]
    fn a_part_of_a_line_keeps_its_colours() {
        let spans = [(4, Tone::Keyword), (6, Tone::Plain), (5, Tone::Text)];
        assert_eq!(within(&spans, 2, 12).collect::<Vec<_>>(), [(2, Tone::Keyword), (6, Tone::Plain), (2, Tone::Text)]);
        assert_eq!(within(&spans, 10, 15).collect::<Vec<_>>(), [(5, Tone::Text)]);
    }
}
