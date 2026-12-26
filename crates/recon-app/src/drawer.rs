//! The code drawer: one function's text, slid in from the right when the
//! reader asks to see it. It marks the line that calls the next step of a
//! flow and the lines where the function reaches outside the process.

use std::time::{Duration, Instant};

use gpui::{App, Bounds, ContentMask, SharedString, Window, point, px, size};

use crate::geom::{Rect, Tween, ease};
use crate::guide::{fill, round};
use crate::pen::{Face, Pen};
use crate::theme::*;

pub const DRAWER_W: f32 = 560.0;
/// At most this many lines of one function are read.
pub const MAX_LINES: usize = 600;
const SLIDE: Duration = Duration::from_millis(320);
const LINE_H: f32 = 19.0;
const CODE_SIZE: f32 = 12.0;
const HEADER_H: f32 = 84.0;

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
    /// Not code from the repository: what was sent to the model.
    pub aside: bool,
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
}

impl Default for Drawer {
    fn default() -> Self {
        Drawer { open: Tween::fixed(0.0), shown: None, scroll: Tween::fixed(0.0), settle: false }
    }
}

impl Drawer {
    pub fn is_open(&self) -> bool {
        self.open.target() > 0.5
    }

    pub fn show(&mut self, shown: Shown, now: Instant) {
        self.shown = Some(shown);
        self.scroll = Tween::fixed(0.0);
        self.settle = true;
        if !self.is_open() {
            self.open.retarget(1.0, SLIDE, now);
        }
    }

    /// The code being read, as its title and place.
    pub fn reading(&self) -> Option<(&SharedString, &SharedString)> {
        self.shown.as_ref().filter(|s| self.is_open() && !s.aside).map(|s| (&s.title, &s.place))
    }

    pub fn close(&mut self, now: Instant) {
        if self.is_open() {
            self.open.retarget(0.0, SLIDE, now);
        }
    }

    pub fn animating(&self, now: Instant) -> bool {
        self.open.active(now) || self.scroll.active(now)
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

    fn most(&self, rect: &Rect) -> f32 {
        let lines = self.shown.as_ref().map(|s| s.lines.len() + usize::from(s.cut > 0)).unwrap_or(0);
        (lines as f32 * LINE_H + 28.0 - Self::body(rect).h).max(0.0)
    }

    pub fn scroll_by(&mut self, rect: &Rect, dy: f32, now: Instant) {
        let to = (self.scroll.value(now) - dy).clamp(0.0, self.most(rect));
        self.scroll = Tween::fixed(to);
    }

    /// True if the click was on the close mark.
    pub fn click(&self, rect: &Rect, x: f32, y: f32) -> bool {
        x >= rect.x + rect.w - 44.0 && y <= rect.y + 44.0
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
        if std::mem::take(&mut self.settle)
            && let Some(first) = shown.calls.iter().chain(&shown.exits).min()
        {
            let at = first.saturating_sub(shown.start) as f32 * LINE_H;
            let most = (shown.lines.len() as f32 * LINE_H + 28.0 - body.h).max(0.0);
            self.scroll = Tween::fixed((at - body.h * 0.3).clamp(0.0, most));
        }
        let scroll = self.scroll.value(now);

        let mask = |r: &Rect| ContentMask { bounds: Bounds { origin: point(px(r.x), px(r.y)), size: size(px(r.w), px(r.h)) } };
        window.with_content_mask(Some(mask(rect)), |window| {
            fill(window, &whole, col(RAIL, 1.0));
            fill(window, &Rect { x: rect.x, y: rect.y, w: 1.0, h: rect.h }, col(BOX_BORDER, 1.0));
            let x = rect.x + 22.0;
            let room = full - 44.0 - 36.0;
            pen.text(&pen.fit(&shown.title, Face::Strong, 14.5, room, window), Face::Strong, x, rect.y + 16.0, 14.5, col(TEXT, 0.96), window, cx);
            pen.text(&pen.fit(&shown.place, Face::Plain, 11.5, room, window), Face::Plain, x, rect.y + 39.0, 11.5, col(TEXT_DIM, 1.0), window, cx);
            pen.text(&pen.fit(&shown.note, Face::Plain, 11.5, room + 36.0, window), Face::Plain, x, rect.y + 57.0, 11.5, col(TEXT_FAINT, 1.0), window, cx);
            pen.text(&"\u{d7}".into(), Face::Plain, rect.x + full - 30.0, rect.y + 12.0, 17.0, col(TEXT_DIM, 1.0), window, cx);
            fill(window, &Rect { x: rect.x + 1.0, y: rect.y + HEADER_H - 1.0, w: full, h: 1.0 }, col(BOX_BORDER, 0.8));
        });

        let seen = Rect { w: rect.w.min(full), ..body };
        window.with_content_mask(Some(mask(&seen)), |window| {
            let last = shown.start + shown.lines.len().saturating_sub(1) as u32;
            let digits = last.to_string().len() as f32;
            let digit_w = pen.width(&"0".into(), Face::Code, CODE_SIZE, window);
            let code_x = body.x + 22.0 + digits * digit_w + 18.0;
            let first = (scroll / LINE_H).floor().max(0.0) as usize;
            let count = (body.h / LINE_H) as usize + 2;
            for (n, line) in shown.lines.iter().enumerate().skip(first).take(count) {
                let number = shown.start + n as u32;
                let y = body.y + 12.0 + n as f32 * LINE_H - scroll;
                let mark = if shown.calls.contains(&number) {
                    Some(ACCENT)
                } else if shown.exits.contains(&number) {
                    Some(INCOMING)
                } else {
                    None
                };
                if let Some(color) = mark {
                    fill(window, &Rect { x: body.x + 1.0, y: y - 1.0, w: full, h: LINE_H }, col(color, 0.13));
                    round(window, &Rect { x: body.x + 7.0, y: y + 2.0, w: 3.0, h: LINE_H - 6.0 }, 1.5, col(color, 0.95));
                }
                let label: SharedString = number.to_string().into();
                let w = digit_w * label.len() as f32;
                let faint = if mark.is_some() { col(TEXT_DIM, 1.0) } else { col(TEXT_FAINT, 0.9) };
                pen.text(&label, Face::Code, code_x - 18.0 - w, y, CODE_SIZE, faint, window, cx);
                pen.text(line, Face::Code, code_x, y, CODE_SIZE, col(TEXT, if mark.is_some() { 0.98 } else { 0.86 }), window, cx);
            }
            if shown.cut > 0 {
                let y = body.y + 12.0 + shown.lines.len() as f32 * LINE_H - scroll + 4.0;
                let more: SharedString = format!("{} more lines not shown", shown.cut).into();
                pen.text(&more, Face::Plain, code_x, y, 11.5, col(TEXT_FAINT, 1.0), window, cx);
            }
            let most = self.most(&whole);
            if most > 0.0 {
                let h = (body.h * body.h / (most + body.h)).max(28.0);
                let y = body.y + (body.h - h) * scroll / most;
                round(window, &Rect { x: body.x + full - 6.0, y, w: 2.5, h }, 1.25, col(TEXT_FAINT, 0.5));
            }
        });
    }

    /// The drawer as text, for a script.
    pub fn describe(&self) -> Option<String> {
        let shown = self.shown.as_ref().filter(|_| self.is_open())?;
        Some(format!(
            "drawer: {} | {} | {} | lines {}-{} | calls at {:?} | leaves at {:?}",
            shown.title,
            shown.place,
            shown.note,
            shown.start,
            shown.start + shown.lines.len().saturating_sub(1) as u32,
            shown.calls,
            shown.exits
        ))
    }
}
