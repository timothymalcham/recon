//! The timeline: how the project came to be what it is, drawn over the map
//! when it is asked for. A strip of how much was committed when, and under
//! it the milestones the model picked out, each with its date, the parts of
//! the map it built and the commit that marks it.
//!
//! The history is read by `git` on a thread of its own and never by the
//! model. A long one is not read at all until the reader has been told how
//! long it is and said to go on. Until the model has written, and whenever
//! it cannot, the view shows what git alone says: the heaviest commit of
//! each period and the parts that first appeared in it.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use gpui::{App, SharedString, Window};
use recon_core::history::{self, History, Probe, Progress};

use crate::geom::{Rect, Tween};
use crate::notes::Kept;
use crate::pen::{BODY, Face, Pen, SMALL, Size, TITLE};
use crate::scene::compact;
use crate::surface::{self, BUTTON_H, clipped, dot, fill, raise, round, rule, scrollbar};
use crate::theme::*;

const FADE: Duration = Duration::from_millis(220);
const SIDE: f32 = 16.0;
/// Where a milestone's text starts, right of its date and the line they hang on.
const INSET: f32 = 112.0;
const FOOT: f32 = 48.0;
/// The height of a line of text that runs on, and of a chip with the space under it.
const LINE: f32 = 19.0;
const CHIP: f32 = 26.0;

#[derive(Clone, Debug, PartialEq)]
pub enum Phase {
    /// Nothing is under way.
    Rest,
    /// Counting the commits.
    Looking,
    /// The history is long: it is not read until the reader says to.
    Long,
    /// Reading the history.
    Reading,
    /// The model is writing.
    Writing,
    /// The folder has no git history.
    Absent,
    Failed(String),
}

/// The steps a timeline is made in. When one fails, trying again does that
/// one again, not whichever comes first.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Step {
    /// Counting the commits.
    #[default]
    Look,
    /// Reading the history.
    Read,
    /// The model writing.
    Write,
}

/// Where each of a run of things goes, set side by side with `gap` between
/// them in a space `across` wide: how far from the left, and on which line.
/// One that does not fit beside the last starts a new line, so none is left
/// out; one wider than the space has a line to itself.
fn in_lines(widths: &[f32], across: f32, gap: f32) -> Vec<(f32, usize)> {
    let (mut x, mut line) = (0.0, 0);
    widths
        .iter()
        .map(|&w| {
            if x > 0.0 && x + w > across {
                (x, line) = (0.0, line + 1);
            }
            let at = (x, line);
            x += w + gap;
            at
        })
        .collect()
}

/// What a click in the view asks for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hit {
    /// Go on: read a long history, write what has been read, or try again.
    Go,
    /// Write the timeline again.
    Again,
    Milestone(usize),
    /// A part of a milestone: go to it on the map.
    Part(usize, usize),
}

/// What the thread that reads git came back with.
pub enum Found {
    /// What was counted and, if a timeline is kept from another head, how
    /// many commits have been made since it: `Some(None)` if the history
    /// no longer runs through that head, so that they cannot be counted.
    Probe(Result<Option<Probe>, String>, Option<Option<u64>>),
    History(Result<History, String>),
}

struct Job {
    found: Receiver<Found>,
    progress: Arc<Progress>,
}

impl Drop for Job {
    fn drop(&mut self) {
        // Nobody is waiting any more: the reading stops at its next look.
        self.progress.stop.store(true, Ordering::Relaxed);
    }
}

/// One line of the list: a milestone, or what git says of a period.
struct Row {
    day: i64,
    title: String,
    about: String,
    parts: Vec<String>,
    note: String,
}

pub struct Timeline {
    open: Tween,
    pub phase: Phase,
    /// The step that failed, while the phase is `Failed`.
    pub failed_at: Step,
    pub probe: Option<Probe>,
    /// The history as it was last read, in this launch.
    pub history: Option<Arc<History>>,
    /// The timeline that was written, now or in an earlier launch.
    pub kept: Option<Kept>,
    /// Commits made since what is kept was written. Zero if the history
    /// is another one altogether.
    pub newer: Option<u64>,
    /// It was asked to be written again: what is kept does not stand in the way.
    pub again: bool,
    /// The model is to write once the history has been read.
    pub wanted: bool,
    job: Option<Job>,
    scroll: f32,
    height: f32,
    body: Rect,
    hits: Vec<(Rect, Hit)>,
    hover: Option<Hit>,
    pub chosen: Option<usize>,
    /// Where each row was laid out, top and height, for bringing one into view.
    laid: Vec<(f32, f32)>,
    follow: bool,
}

impl Default for Timeline {
    fn default() -> Self {
        Timeline {
            open: Tween::fixed(0.0),
            phase: Phase::Rest,
            failed_at: Step::Look,
            probe: None,
            history: None,
            kept: None,
            newer: None,
            again: false,
            wanted: false,
            job: None,
            scroll: 0.0,
            height: 0.0,
            body: Rect::default(),
            hits: Vec::new(),
            hover: None,
            chosen: None,
            laid: Vec::new(),
            follow: false,
        }
    }
}

fn plural(n: u64, what: &str) -> String {
    if n == 1 { format!("1 {what}") } else { format!("{} {what}s", compact(n)) }
}

impl Timeline {
    pub fn is_open(&self) -> bool {
        self.open.target() > 0.5
    }

    /// Any of it is to be seen.
    pub fn shown(&self) -> bool {
        self.is_open() || self.open.value(Instant::now()) > 0.001
    }

    pub fn set_open(&mut self, open: bool, now: Instant) {
        if self.is_open() != open {
            self.open.retarget(if open { 1.0 } else { 0.0 }, FADE, now);
            self.hover = None;
        }
    }

    pub fn animating(&self, now: Instant) -> bool {
        self.open.active(now)
    }

    /// Git is being read, or the model is writing.
    pub fn busy(&self) -> bool {
        matches!(self.phase, Phase::Looking | Phase::Reading | Phase::Writing)
    }

    /// A step did not come to anything: this is why, and which.
    pub fn fail(&mut self, step: Step, why: String) {
        self.failed_at = step;
        self.phase = Phase::Failed(why);
    }

    /// Counts the commits of the folder's history, on another thread, and
    /// how many of them are newer than the timeline that is kept.
    pub fn look(&mut self, root: &Path) {
        let (tx, found) = channel();
        let progress: Arc<Progress> = Arc::default();
        let root = root.to_path_buf();
        let kept = self.kept.as_ref().map(|k| k.head.clone());
        let started = std::thread::Builder::new().name("recon-history".into()).spawn(move || {
            let probe = history::probe(&root).map_err(|e| format!("{e:#}"));
            // Counted from the kept head itself: the sizes of two histories
            // say nothing of how far apart they are once one was rewritten.
            let behind = match (&probe, kept) {
                (Ok(Some(probe)), Some(old)) if old != probe.head => Some(history::since(&root, probe, &old).ok().flatten()),
                _ => None,
            };
            let _ = tx.send(Found::Probe(probe, behind));
        });
        match started {
            Ok(_) => {
                self.job = Some(Job { found, progress });
                self.phase = Phase::Looking;
            }
            Err(e) => self.fail(Step::Look, e.to_string()),
        }
    }

    /// Reads the history that was counted, against the parts of the map, on
    /// another thread.
    pub fn read(&mut self, root: &Path, areas: Vec<String>) {
        let Some(probe) = self.probe.clone() else { return };
        let (tx, found) = channel();
        let progress: Arc<Progress> = Arc::default();
        let (root, shared) = (root.to_path_buf(), progress.clone());
        let started = std::thread::Builder::new().name("recon-history".into()).spawn(move || {
            let _ = tx.send(Found::History(history::scan(&root, &probe, &areas, &shared).map_err(|e| format!("{e:#}"))));
        });
        match started {
            Ok(_) => {
                self.job = Some(Job { found, progress });
                self.phase = Phase::Reading;
            }
            Err(e) => self.fail(Step::Read, e.to_string()),
        }
    }

    /// What the reading thread has come back with since the last call.
    pub fn poll(&mut self) -> Vec<Found> {
        let found: Vec<Found> = self.job.as_ref().map(|job| job.found.try_iter().collect()).unwrap_or_default();
        if !found.is_empty() {
            self.job = None;
        }
        found
    }

    /// The timeline was written: this is what is shown from now on.
    pub fn wrote(&mut self, kept: Kept) {
        self.kept = Some(kept);
        (self.newer, self.again, self.chosen, self.scroll) = (None, false, None, 0.0);
        self.phase = Phase::Rest;
    }

    pub fn choose(&mut self, milestone: Option<usize>) {
        self.chosen = milestone;
        self.follow = milestone.is_some();
    }

    /// Up and down through the milestones.
    pub fn step(&mut self, forward: bool) {
        let count = self.rows().len();
        if count == 0 {
            return;
        }
        let next = match (self.chosen, forward) {
            (None, true) => 0,
            (None, false) => count - 1,
            (Some(at), true) => (at + 1).min(count - 1),
            (Some(at), false) => at.saturating_sub(1),
        };
        self.choose(Some(next));
    }

    pub fn scroll_by(&mut self, dy: f32) {
        let most = (self.height - self.body.h).max(0.0);
        self.scroll = (self.scroll - dy).clamp(0.0, most);
    }

    fn hit_at(&self, x: f32, y: f32) -> Option<Hit> {
        // What was drawn last is on top.
        self.hits.iter().rev().find(|(r, _)| r.contains(x, y)).map(|(_, hit)| *hit)
    }

    pub fn click(&self, x: f32, y: f32) -> Option<Hit> {
        self.hit_at(x, y)
    }

    /// Returns whether what is under the pointer changed.
    pub fn point(&mut self, x: f32, y: f32) -> bool {
        let hover = self.hit_at(x, y);
        std::mem::replace(&mut self.hover, hover) != hover
    }

    /// The path of one part of one milestone.
    pub fn part(&self, milestone: usize, part: usize) -> Option<String> {
        self.rows().get(milestone)?.parts.get(part).cloned()
    }

    /// The facts that are drawn whatever the model wrote: from this
    /// launch's reading when there is one, else from what was kept with
    /// the timeline. Commits, authors, first and last day, the strip.
    fn facts(&self) -> Option<(u64, u32, i64, i64, &[u32])> {
        match (&self.history, &self.kept) {
            (Some(h), kept) if self.again || kept.is_none() => Some((h.commits, h.authors, h.first, h.last, &h.bars)),
            (_, Some(k)) => Some((k.commits, k.authors, k.first, k.last, &k.bars)),
            (Some(h), None) => Some((h.commits, h.authors, h.first, h.last, &h.bars)),
            (None, None) => None,
        }
    }

    /// Whether the list is the model's milestones, or git's own account.
    fn written(&self) -> bool {
        self.kept.is_some()
    }

    fn rows(&self) -> Vec<Row> {
        if let Some(kept) = &self.kept {
            return kept
                .milestones
                .iter()
                .map(|m| Row {
                    day: m.day,
                    title: m.title.clone(),
                    about: m.about.replace('`', ""),
                    parts: m.parts.clone(),
                    note: if m.commit.is_empty() { String::new() } else { format!("{}  {}", m.hash.chars().take(7).collect::<String>(), m.commit) },
                })
                .collect();
        }
        let Some(history) = &self.history else { return Vec::new() };
        history
            .periods
            .iter()
            .enumerate()
            .filter_map(|(p, period)| {
                let heaviest = period.picks.iter().max_by(|a, b| a.weight.total_cmp(&b.weight))?;
                let new: Vec<String> = history.areas.iter().filter(|a| a.since == Some(p)).map(|a| a.path.clone()).collect();
                let when = if period.from == period.to { String::new() } else { format!(" in {}", history::span(period.from, period.to)) };
                Some(Row {
                    day: heaviest.day,
                    title: heaviest.title.clone(),
                    about: format!("{}{when}.{}", plural(u64::from(period.commits), "commit"), if new.is_empty() { "" } else { " First appearing:" }),
                    parts: new,
                    note: String::new(),
                })
            })
            .collect()
    }

    /// Draws the view over the map's part of the window. `on_map` says
    /// whether a path is a part of the map.
    #[allow(clippy::too_many_arguments)]
    pub fn paint(&mut self, pen: &Pen, r: &Rect, repo: &str, now: Instant, on_map: &dyn Fn(&str) -> bool, window: &mut Window, cx: &mut App) {
        self.hits.clear();
        let a = self.open.value(now).clamp(0.0, 1.0);
        if a <= 0.001 {
            return;
        }
        let rows = self.rows();
        let hover = self.hover.filter(|_| self.is_open());
        clipped(window, r, |window| {
            fill(window, r, col(L0, a));
            let x0 = r.x + SIDE;
            let cw = (r.w - SIDE * 2.0).max(220.0);
            let mut y = r.y + 18.0;
            pen.text(&pen.fit(&format!("How {repo} was built"), Face::Strong, TITLE, cw, window), Face::Strong, x0, y, TITLE, col(TEXT, a), window, cx);
            y += TITLE.line + 2.0;

            let facts = self.facts().map(|(commits, authors, first, last, bars)| (commits, authors, first, last, bars.to_vec()));
            let said: String = match &facts {
                Some((commits, authors, first, last, _)) => format!(
                    "{} by {}, {}{}",
                    plural(*commits, "commit"),
                    plural(u64::from(*authors), "author"),
                    history::span(*first, *last),
                    if last > first { format!(" ({})", history::length(last - first + 1)) } else { String::new() }
                ),
                None => self.probe.as_ref().map(|probe| plural(probe.commits, "commit")).unwrap_or_default(),
            };
            pen.text(&pen.fit(&said, Face::Plain, SMALL, cw, window), Face::Plain, x0, y, SMALL, col(SOFT, a), window, cx);
            y += SMALL.line + 14.0;

            if let Some(story) = self.kept.as_ref().map(|k| k.story.replace('`', "")).filter(|s| !s.is_empty()) {
                for line in pen.wrap(&story, Face::Plain, BODY, cw.min(640.0), window).into_iter().take(5) {
                    pen.text(&line, Face::Plain, x0, y, BODY, col(TEXT, a), window, cx);
                    y += LINE;
                }
                y += 14.0;
            }

            if let Some((_, _, first, last, bars)) = &facts {
                let marks: Vec<i64> = if self.written() { rows.iter().map(|row| row.day).collect() } else { Vec::new() };
                y = self.strip(pen, x0, y + 8.0, cw, (*first, *last), bars, &marks, hover, a, window, cx) + 18.0;
            }

            // What the list is, and whose word it is.
            let label = match (self.written(), rows.is_empty()) {
                (true, _) => "Milestones, as the model reads the history",
                (false, false) => "The heaviest commit of each period, from git alone",
                _ => "",
            };
            if !label.is_empty() {
                pen.text(&label.into(), Face::Plain, x0, y, SMALL, col(SOFT, a), window, cx);
                y += SMALL.line + 6.0;
            }

            let body = Rect { x: r.x, y, w: r.w, h: (r.y + r.h - FOOT - y).max(0.0) };
            self.body = body;
            if rows.is_empty() {
                self.height = 0.0;
                self.message(pen, x0, y + 4.0, cw, hover, a, window, cx);
            } else {
                self.list(pen, &rows, x0, cw, facts.as_ref().is_some_and(|f| f.3 - f.2 > 3 * 366), hover, a, on_map, window, cx);
            }
            self.foot(pen, r, x0, cw, !rows.is_empty(), hover, a, window, cx);
        });
    }

    /// The strip of how much was committed when, with a mark for each
    /// milestone. Returns where it ends.
    #[allow(clippy::too_many_arguments)]
    fn strip(&mut self, pen: &Pen, x0: f32, y: f32, cw: f32, days: (i64, i64), bars: &[u32], marks: &[i64], hover: Option<Hit>, a: f32, window: &mut Window, cx: &mut App) -> f32 {
        let h = 46.0;
        let (first, last) = days;
        let length = (last - first + 1).max(1) as f32;
        let most = bars.iter().copied().max().unwrap_or(1).max(1) as f32;
        let slot = cw / bars.len().max(1) as f32;
        let wide = (slot - 2.0).clamp(1.0, 26.0);
        for (i, &count) in bars.iter().enumerate() {
            if count == 0 {
                continue;
            }
            let tall = (count as f32 / most * (h - 4.0)).max(2.0);
            let bar = Rect { x: x0 + i as f32 * slot + (slot - wide) / 2.0, y: y + h - tall, w: wide, h: tall };
            round(window, &bar, wide.min(3.0) / 2.0, col(L4, a));
        }
        rule(window, x0, y + h, cw, col(top_of(L1), a));
        for (n, &day) in marks.iter().enumerate() {
            let x = x0 + ((day - first) as f32 + 0.5).clamp(0.0, length) / length * cw;
            let lit = self.chosen == Some(n) || hover == Some(Hit::Milestone(n));
            let color = if lit { ACCENT } else { WIRE };
            fill(window, &Rect { x: x - 0.5, y: y - 5.0, w: 1.0, h: h + 5.0 }, col(color, if lit { a } else { 0.5 * a }));
            dot(window, x, y - 7.5, 7.0, col(color, a));
            self.hits.push((Rect { x: x - 6.0, y: y - 14.0, w: 12.0, h: h + 16.0 }, Hit::Milestone(n)));
        }
        // When: the two ends, and the years between where there is room for them.
        let (left, right): (SharedString, SharedString) = (history::date(first).into(), history::date(last).into());
        let label_y = y + h + 7.0;
        let left_w = pen.text(&left, Face::Plain, x0, label_y, SMALL, col(SOFT, a), window, cx);
        let right_w = pen.width(&right, Face::Plain, SMALL, window);
        if last > first {
            pen.text(&right, Face::Plain, x0 + cw - right_w, label_y, SMALL, col(SOFT, a), window, cx);
        }
        let (mut free_from, free_to) = (x0 + left_w + 18.0, x0 + cw - right_w - 18.0);
        for year in history::civil(first).0 + 1..=history::civil(last).0 {
            let x = x0 + (history::day_of(year, 1, 1) - first) as f32 / length * cw;
            fill(window, &Rect { x, y: y + h, w: 1.0, h: 4.0 }, col(WIRE, a));
            let text: SharedString = year.to_string().into();
            let w = pen.width(&text, Face::Plain, SMALL, window);
            if x - w / 2.0 >= free_from && x + w / 2.0 <= free_to {
                pen.text(&text, Face::Plain, x - w / 2.0, label_y, SMALL, col(SOFT, a), window, cx);
                free_from = x + w / 2.0 + 14.0;
            }
        }
        label_y + 16.0
    }

    /// The milestones, down a line, each with its date to the left.
    #[allow(clippy::too_many_arguments)]
    fn list(&mut self, pen: &Pen, rows: &[Row], x0: f32, cw: f32, by_month: bool, hover: Option<Hit>, a: f32, on_map: &dyn Fn(&str) -> bool, window: &mut Window, cx: &mut App) {
        let body = self.body;
        let (tx, tw) = (x0 + INSET, (cw - INSET).max(120.0));
        // Lay the rows out first: how tall each is decides where the next goes.
        struct Chip {
            /// Its place in the row's parts.
            part: usize,
            name: SharedString,
            /// It is on the map.
            there: bool,
            /// Where it sits among the row's chips: from the left, and on which line.
            x: f32,
            line: usize,
            w: f32,
        }
        struct Laid {
            about: Vec<SharedString>,
            chips: Vec<Chip>,
            chip_lines: usize,
            top: f32,
            h: f32,
        }
        let mut laid: Vec<Laid> = Vec::with_capacity(rows.len());
        let mut at = 6.0;
        for row in rows {
            let about: Vec<SharedString> = pen.wrap(&row.about, Face::Plain, BODY, tw.min(640.0), window).into_iter().take(4).collect();
            // Every part gets a chip: one that does not fit beside the last starts a new line.
            let mut chips: Vec<Chip> = Vec::with_capacity(row.parts.len());
            for (part, path) in row.parts.iter().enumerate() {
                let name = pen.fit_end(path, Face::Plain, SMALL, (tw - 16.0).clamp(40.0, 230.0), window);
                let w = pen.width(&name, Face::Plain, SMALL, window) + 16.0;
                chips.push(Chip { part, name, there: on_map(path), x: 0.0, line: 0, w });
            }
            let placed = in_lines(&chips.iter().map(|c| c.w).collect::<Vec<_>>(), tw, 6.0);
            for (chip, (x, line)) in chips.iter_mut().zip(&placed) {
                (chip.x, chip.line) = (*x, *line);
            }
            let chip_lines = placed.last().map_or(0, |last| last.1 + 1);
            let chips_h = if chips.is_empty() { 0.0 } else { 5.0 + chip_lines as f32 * CHIP };
            let h = 20.0 + about.len() as f32 * LINE + chips_h + if row.note.is_empty() { 0.0 } else { 18.0 } + 14.0;
            laid.push(Laid { about, chips, chip_lines, top: at, h });
            at += h;
        }
        self.height = at + 8.0;
        self.laid = laid.iter().map(|l| (l.top, l.h)).collect();
        let most = (self.height - body.h).max(0.0);
        if std::mem::take(&mut self.follow)
            && let Some(&(top, h)) = self.chosen.and_then(|c| self.laid.get(c))
        {
            if top < self.scroll + 6.0 {
                self.scroll = top - 20.0;
            } else if top + h > self.scroll + body.h - 6.0 {
                self.scroll = top + h - body.h + 20.0;
            }
        }
        self.scroll = self.scroll.clamp(0.0, most);

        clipped(window, &body, |window| {
            let line_x = x0 + INSET - 22.0;
            if let (Some(first), Some(last)) = (laid.first(), laid.last()) {
                let (from, to) = (body.y + first.top - self.scroll + 9.0, body.y + last.top - self.scroll + 9.0);
                fill(window, &Rect { x: line_x - 0.5, y: from, w: 1.0, h: to - from }, col(WIRE, 0.6 * a));
            }
            for (n, (row, l)) in rows.iter().zip(&laid).enumerate() {
                let top = body.y + l.top - self.scroll;
                if top + l.h < body.y || top > body.y + body.h {
                    continue;
                }
                let chosen = self.chosen == Some(n);
                let lit = chosen || matches!(hover, Some(Hit::Milestone(m) | Hit::Part(m, _)) if m == n);
                let band = Rect { x: tx - 10.0, y: top - 6.0, w: tw + 10.0, h: l.h - 4.0 };
                if chosen {
                    surface::pick(window, &band, 6.0, a);
                } else if lit {
                    round(window, &band, 6.0, col(L1, a));
                }
                // Only what is in view can be clicked.
                let seen = Rect { x: x0, y: band.y.max(body.y), w: cw, h: (band.y + band.h).min(body.y + body.h) - band.y.max(body.y) };
                if seen.h > 0.0 {
                    self.hits.push((seen, Hit::Milestone(n)));
                }
                let when: SharedString = if by_month { history::month(row.day) } else { history::date(row.day) }.into();
                pen.text_to(&when, Face::Plain, line_x - 14.0, top + 1.0, SMALL, col(if lit { TEXT } else { SOFT }, a), window, cx);
                let inks = inks(chosen);
                // The mark on the line, which stops at it.
                dot(window, line_x, top + 9.0, 13.0, col(L0, a));
                dot(window, line_x, top + 9.0, 7.0, col(if chosen { ACCENT } else { WIRE }, a));
                pen.text(&pen.fit(&row.title, Face::Strong, BODY, tw, window), Face::Strong, tx, top, BODY, col(inks.text, a), window, cx);
                let mut y = top + 20.0;
                for line in &l.about {
                    pen.text(line, Face::Plain, tx, y, BODY, col(inks.text, a), window, cx);
                    y += LINE;
                }
                if !l.chips.is_empty() {
                    y += 5.0;
                    for c in &l.chips {
                        let chip = Rect { x: tx + c.x, y: y + c.line as f32 * CHIP, w: c.w, h: 20.0 };
                        let over = c.there && hover == Some(Hit::Part(n, c.part));
                        // A part the map does not have, or has no longer, is named and goes nowhere.
                        if c.there {
                            raise(window, &chip, if over { L4 } else { L3 }, 4.0, a);
                        }
                        pen.text(&c.name, Face::Plain, chip.x + 8.0, chip.y + 2.0, SMALL, col(if c.there { TEXT } else { inks.soft }, a), window, cx);
                        if c.there && chip.y >= body.y && chip.y + chip.h <= body.y + body.h {
                            self.hits.push((chip, Hit::Part(n, c.part)));
                        }
                    }
                    y += l.chip_lines as f32 * CHIP;
                }
                if !row.note.is_empty() {
                    pen.text(&pen.fit(&row.note, Face::Plain, SMALL, tw, window), Face::Plain, tx, y, SMALL, col(inks.soft, a), window, cx);
                }
            }
            scrollbar(window, &body, self.height, self.scroll);
        });
    }

    /// With nothing to list: what is being done, or what stands in the way.
    #[allow(clippy::too_many_arguments)]
    fn message(&mut self, pen: &Pen, x0: f32, y: f32, cw: f32, hover: Option<Hit>, a: f32, window: &mut Window, cx: &mut App) {
        let room = cw.min(640.0);
        let mut y = y;
        let lines = |text: &str, face: Face, size: Size, color: gpui::Hsla, y: &mut f32, window: &mut Window, cx: &mut App| {
            for line in pen.wrap(text, face, size, room, window) {
                pen.text(&line, face, x0, *y, size, color, window, cx);
                *y += size.line + 1.0;
            }
        };
        match self.phase.clone() {
            Phase::Looking | Phase::Rest => lines("Looking at the git history\u{2026}", Face::Plain, BODY, col(SOFT, a), &mut y, window, cx),
            Phase::Absent => {
                lines("No git history here", Face::Strong, TITLE, col(TEXT, a), &mut y, window, cx);
                y += 4.0;
                lines("This folder is not in a git repository, or nothing has been committed in it yet, so there is nothing to draw a timeline from.", Face::Plain, BODY, col(SOFT, a), &mut y, window, cx);
            }
            Phase::Long => {
                let commits = self.probe.as_ref().map(|p| p.commits).unwrap_or(0);
                lines("This is a long history", Face::Strong, TITLE, col(TEXT, a), &mut y, window, cx);
                y += 4.0;
                lines(&format!("{} here. Recon reads their dates and titles on this machine, which can take a little while, and none of that goes anywhere.", plural(commits, "commit")), Face::Plain, BODY, col(TEXT, a), &mut y, window, cx);
                y += 6.0;
                lines(
                    &format!(
                        "The model is then sent about {} of the titles, picked here as the likeliest to mark new work: roughly 2,000 tokens, the same as for a short history. From so few the timeline will be broad, and it will miss things.",
                        history::TITLES
                    ),
                    Face::Plain,
                    BODY,
                    col(SOFT, a),
                    &mut y,
                    window,
                    cx,
                );
                y += 14.0;
                self.button(pen, "Read the history and write the timeline", x0, y, hover, a, window, cx);
            }
            Phase::Reading => {
                let read = self.job.as_ref().map(|job| job.progress.read.load(Ordering::Relaxed)).unwrap_or(0);
                let of = self.probe.as_ref().map(|p| p.commits).unwrap_or(0).max(1);
                lines("Reading the git history\u{2026}", Face::Plain, BODY, col(TEXT, a), &mut y, window, cx);
                lines(&format!("{} of {} commits, on this machine", compact(read), compact(of)), Face::Plain, BODY, col(SOFT, a), &mut y, window, cx);
                y += 8.0;
                round(window, &Rect { x: x0, y, w: 260.0, h: 4.0 }, 2.0, col(L2, a));
                round(window, &Rect { x: x0, y, w: 260.0 * (read as f32 / of as f32).clamp(0.0, 1.0), h: 4.0 }, 2.0, col(ACCENT, a));
            }
            Phase::Writing => lines("Writing the timeline\u{2026}", Face::Plain, BODY, col(SOFT, a), &mut y, window, cx),
            Phase::Failed(why) => {
                lines("The timeline could not be drawn", Face::Strong, TITLE, col(TEXT, a), &mut y, window, cx);
                y += 4.0;
                lines(&why, Face::Plain, BODY, col(TEXT, a), &mut y, window, cx);
                y += 12.0;
                self.button(pen, "Try again", x0, y, hover, a, window, cx);
            }
        }
    }

    /// A button that goes on with whatever is waiting.
    #[allow(clippy::too_many_arguments)]
    fn button(&mut self, pen: &Pen, label: &str, x: f32, y: f32, hover: Option<Hit>, a: f32, window: &mut Window, cx: &mut App) {
        let label: SharedString = label.to_string().into();
        let r = Rect { x, y, w: pen.width(&label, Face::Plain, BODY, window) + 24.0, h: BUTTON_H };
        let ink = surface::press(window, &r, true, hover == Some(Hit::Go), a);
        pen.text(&label, Face::Plain, r.x + 12.0, r.y + 6.0, BODY, ink, window, cx);
        self.hits.push((r, Hit::Go));
    }

    /// Along the bottom: where the list came from, and how to have it written.
    #[allow(clippy::too_many_arguments)]
    fn foot(&mut self, pen: &Pen, r: &Rect, x0: f32, cw: f32, listed: bool, hover: Option<Hit>, a: f32, window: &mut Window, cx: &mut App) {
        let y = r.y + r.h - FOOT + 15.0;
        rule(window, x0, y - 15.0, cw, col(top_of(L1), a));
        // On the right, something to press or what is under way.
        let (link, hit): (&str, Option<Hit>) = match (&self.phase, self.written(), self.history.is_some()) {
            (Phase::Writing, _, _) => ("Writing the timeline\u{2026}", None),
            (Phase::Looking | Phase::Reading, true, _) => ("Reading the git history\u{2026}", None),
            // Asked again with nothing new, the model would be sent the same
            // message and the kept answer would come back.
            (Phase::Rest, true, _) if self.newer.is_some() => ("Bring it up to date", Some(Hit::Again)),
            (Phase::Rest, false, true) => ("Have the model write it", Some(Hit::Go)),
            // With nothing listed the failure is said in the list's place, with its own button.
            (Phase::Failed(_), _, _) if listed => ("Try again", Some(Hit::Go)),
            _ => ("", None),
        };
        let mut right = x0 + cw;
        if !link.is_empty() {
            let text: SharedString = link.into();
            let w = pen.width(&text, Face::Plain, BODY, window);
            match hit {
                Some(hit) => {
                    let at = Rect { x: right - w - 24.0, y: y - 6.0, w: w + 24.0, h: BUTTON_H };
                    let ink = surface::press(window, &at, true, hover == Some(hit), a);
                    pen.text(&text, Face::Plain, at.x + 12.0, y, BODY, ink, window, cx);
                    self.hits.push((at, hit));
                    right = at.x;
                }
                None => right -= pen.text_to(&text, Face::Plain, right, y, BODY, col(SOFT, a), window, cx),
            }
            right -= 18.0;
        }
        let said: String = match (&self.phase, &self.kept, &self.history) {
            (Phase::Failed(why), _, _) if listed => why.clone(),
            (_, Some(kept), _) => {
                let behind = match self.newer {
                    Some(0) => "The history has changed since this was written.  ".to_string(),
                    Some(n) => format!("{} since this was written.  ", plural(n, "commit")),
                    None => String::new(),
                };
                let from = if u64::from(kept.titles) >= kept.commits { if kept.commits == 1 { "the title of its one commit".to_string() } else { format!("the titles of all {}", plural(kept.commits, "commit")) } } else { format!("{} commit titles of {}", kept.titles, compact(kept.commits)) };
                format!("{behind}Read by the model from {from}{}. Dates and parts are git's.", if kept.shallow { ", in a shallow clone" } else { "" })
            }
            (Phase::Writing, ..) => "The model is sent commit titles and the names of the parts, and no code.".to_string(),
            (_, None, Some(_)) => "From git alone, on this machine. To write it, the model is sent commit titles and no code: roughly 2,000 tokens.".to_string(),
            _ => String::new(),
        };
        pen.text(&pen.fit(&said, Face::Plain, SMALL, right - x0, window), Face::Plain, x0, y + 1.0, SMALL, col(SOFT, a), window, cx);
    }

    /// The view as text, for a script.
    pub fn describe(&self) -> Vec<String> {
        if !self.is_open() && self.kept.is_none() && self.history.is_none() && self.phase == Phase::Rest {
            return Vec::new();
        }
        let mut out = vec![format!(
            "timeline: {} | {:?} | {}{}",
            if self.is_open() { "open" } else { "closed" },
            self.phase,
            match self.facts() {
                Some((commits, authors, first, last, bars)) => format!("{commits} commits, {authors} authors, {}, {} bars", history::span(first, last), bars.len()),
                None => match &self.probe {
                    Some(probe) => format!("{} commits counted", probe.commits),
                    None => "nothing read".to_string(),
                },
            },
            match self.newer {
                Some(n) => format!(" | {n} newer"),
                None => String::new(),
            }
        )];
        if let Some(kept) = &self.kept {
            out.push(format!("  story: {} ({} titles sent)", kept.story, kept.titles));
        }
        let whose = if self.written() { "milestone" } else { "from git" };
        for (n, row) in self.rows().iter().enumerate() {
            out.push(format!("  {}{whose} {}: {} | {} | [{}] | {}", if self.chosen == Some(n) { ">" } else { "" }, history::date(row.day), row.title, row.about, row.parts.join(", "), row.note));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_does_not_fit_beside_the_last_starts_a_new_line() {
        assert_eq!(in_lines(&[100.0, 100.0, 100.0], 400.0, 7.0), vec![(0.0, 0), (107.0, 0), (214.0, 0)]);
        // The third would end past the edge: it is put below, not left out.
        assert_eq!(in_lines(&[100.0, 100.0, 100.0], 250.0, 7.0), vec![(0.0, 0), (107.0, 0), (0.0, 1)]);
        // One wider than the space has a line to itself, and the next follows on another.
        assert_eq!(in_lines(&[300.0, 100.0, 100.0], 250.0, 7.0), vec![(0.0, 0), (0.0, 1), (107.0, 1)]);
        assert!(in_lines(&[], 250.0, 7.0).is_empty());
    }

    #[test]
    fn trying_again_knows_which_step_failed() {
        let mut timeline = Timeline::default();
        assert_eq!(timeline.failed_at, Step::Look);
        timeline.fail(Step::Write, "the model did not answer".into());
        assert_eq!((timeline.failed_at, &timeline.phase), (Step::Write, &Phase::Failed("the model did not answer".into())));
    }
}
