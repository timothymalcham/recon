//! The chat column: questions, the model's answers as they are written,
//! what each one cost, and the box to type in. Drawn by hand like the rest.
//! An answer's citations are links to the map, and nothing here talks to
//! the model itself: the window passes events in and takes requests out.

use std::ops::Range;
use std::time::{Duration, Instant};

use gpui::{App, Bounds, ContentMask, Hsla, SharedString, Window, point, px, size};
use recon_ai::broker::{self, Cite};
use recon_ai::{Event, Sent, Usage};
use recon_core::query::Place;

use crate::geom::{Rect, Tween, ease};
use crate::guide::{fill, round};
use crate::pen::{Face, Pen};
use crate::theme::*;

pub const CHAT_W: f32 = 380.0;
const SLIDE: Duration = Duration::from_millis(320);
const HEADER_H: f32 = 66.0;
const PAD: f32 = 18.0;
const SIZE: f32 = 13.0;
const LINE: f32 = 20.0;
const SMALL: f32 = 11.0;
/// Characters a second at which an answer is written out, at the least.
const PACE: f32 = 90.0;

/// What a click in the column asks for.
#[derive(Clone, Debug, PartialEq)]
pub enum Hit {
    /// A place an answer cites.
    Cite { path: String, line: u32 },
    /// Show what was sent for a message.
    Sent(usize),
    /// Play the places a message points at, or cites, on the map.
    Map(usize),
    Suggest(usize),
    Input,
    Close,
    Stop,
    /// Start the conversation over.
    Fresh,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    /// Asked; nothing written yet.
    Waiting,
    Writing,
    Done,
    Stopped,
    Failed,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Who {
    You,
    Recon,
}

pub struct Msg {
    pub ask: u64,
    pub who: Who,
    /// What a card or a tour is about. Empty for an answer.
    pub title: SharedString,
    pub text: String,
    pub state: State,
    /// What the model looked up, as it did.
    pub steps: Vec<SharedString>,
    pub usage: Usage,
    pub from_cache: bool,
    pub sent: Option<Sent>,
    /// Places the model pointed at.
    pub places: Vec<Place>,
    /// How many characters have been written out so far.
    reveal: f32,
    laid: Option<Laid>,
}

#[derive(Clone, Copy, PartialEq)]
enum Tone {
    Text,
    Strong,
    Code,
    Cite,
    Faint,
}

struct Frag {
    x: f32,
    y: f32,
    w: f32,
    text: SharedString,
    tone: Tone,
    cite: Option<(String, u32)>,
    /// Characters of the message before this piece, and in it.
    at: usize,
    chars: usize,
}

struct Laid {
    width: f32,
    len: usize,
    frags: Vec<Frag>,
    height: f32,
}

/// The text being typed. Offsets are bytes and always on a character boundary.
#[derive(Default)]
pub struct Input {
    pub text: String,
    pub cursor: usize,
    /// Text an input method is still composing.
    pub marked: Option<Range<usize>>,
}

impl Input {
    pub fn replace(&mut self, range: Option<Range<usize>>, new: &str) {
        let range = range.or(self.marked.clone()).unwrap_or(self.cursor..self.cursor);
        let (start, end) = (self.clamp(range.start), self.clamp(range.end));
        self.text.replace_range(start..end, new);
        self.cursor = start + new.len();
        self.marked = None;
    }

    fn clamp(&self, at: usize) -> usize {
        let mut at = at.min(self.text.len());
        while !self.text.is_char_boundary(at) {
            at -= 1;
        }
        at
    }

    pub fn backspace(&mut self) {
        if let Some(c) = self.text[..self.cursor].chars().next_back() {
            let start = self.cursor - c.len_utf8();
            self.text.replace_range(start..self.cursor, "");
            self.cursor = start;
        }
    }

    pub fn step(&mut self, forward: bool) {
        if forward {
            if let Some(c) = self.text[self.cursor..].chars().next() {
                self.cursor += c.len_utf8();
            }
        } else if let Some(c) = self.text[..self.cursor].chars().next_back() {
            self.cursor -= c.len_utf8();
        }
    }

    pub fn take(&mut self) -> String {
        self.cursor = 0;
        self.marked = None;
        std::mem::take(&mut self.text)
    }

    pub fn to_utf16(&self, at: usize) -> usize {
        self.text[..self.clamp(at)].encode_utf16().count()
    }

    pub fn from_utf16(&self, at: usize) -> usize {
        let mut seen = 0;
        for (i, c) in self.text.char_indices() {
            if seen >= at {
                return i;
            }
            seen += c.len_utf16();
        }
        self.text.len()
    }
}

pub struct Chat {
    open: Tween,
    pub msgs: Vec<Msg>,
    pub input: Input,
    /// The box to type in has the keyboard.
    pub typing: bool,
    scroll: f32,
    /// Keep the newest line in view as it is written.
    follow: bool,
    height: f32,
    hits: Vec<(Rect, Hit)>,
    hover: Option<Hit>,
    /// Where the typing box was drawn, for the input method's candidate window.
    pub input_rect: Rect,
    pub total: Usage,
    /// A limit on the session's tokens, if the user set one.
    pub cap: Option<i64>,
    pub model: SharedString,
    pub suggestions: Vec<SharedString>,
    next_ask: u64,
    last_tick: Instant,
    /// How many of the messages, from the first, are from an earlier launch.
    restored: usize,
}

/// How many messages of a conversation are kept between launches.
const KEPT: usize = 60;

impl Default for Chat {
    fn default() -> Self {
        Chat {
            open: Tween::fixed(0.0),
            msgs: Vec::new(),
            input: Input::default(),
            typing: false,
            scroll: 0.0,
            follow: true,
            height: 0.0,
            hits: Vec::new(),
            hover: None,
            input_rect: Rect { x: 0.0, y: 0.0, w: 0.0, h: 0.0 },
            total: Usage::default(),
            cap: None,
            model: "".into(),
            suggestions: Vec::new(),
            next_ask: 1,
            last_tick: Instant::now(),
            restored: 0,
        }
    }
}

fn count(n: i64) -> String {
    if n >= 100_000 {
        format!("{}k", n / 1000)
    } else if n >= 10_000 {
        format!("{:.1}k", n as f64 / 1000.0)
    } else {
        let s = n.to_string();
        if s.len() > 3 { format!("{},{}", &s[..s.len() - 3], &s[s.len() - 3..]) } else { s }
    }
}

impl Chat {
    pub fn is_open(&self) -> bool {
        self.open.target() > 0.5
    }

    pub fn set_open(&mut self, open: bool, now: Instant) {
        if self.is_open() != open {
            self.open.retarget(if open { 1.0 } else { 0.0 }, crate::geom::moving(SLIDE), now);
        }
        if !open {
            self.typing = false;
        }
    }

    /// How wide the column is now, and when it has finished moving.
    pub fn width(&self, total: f32, now: Instant) -> (f32, f32) {
        let full = CHAT_W.min(total * 0.34);
        (full * ease(self.open.value(now)), full * self.open.target())
    }

    pub fn busy(&self) -> bool {
        self.msgs.iter().any(|m| matches!(m.state, State::Waiting | State::Writing))
    }

    /// Nothing is being waited for or written out.
    pub fn settled(&self) -> bool {
        !self.busy() && self.msgs.iter().all(|m| m.who == Who::You || (m.reveal as usize) >= m.text.chars().count())
    }

    /// The session has used up the limit the user set.
    /// What the session may still spend, if it has a limit.
    pub fn left(&self) -> Option<i64> {
        self.cap.map(|cap| (cap - self.total.total()).max(0))
    }

    pub fn over_cap(&self) -> bool {
        self.cap.is_some_and(|cap| self.total.total() >= cap)
    }

    pub fn animating(&self, now: Instant) -> bool {
        // Waiting for the model moves nothing: frames are asked for only while there is text to write out.
        self.open.active(now) || self.msgs.iter().any(|m| m.who == Who::Recon && (m.reveal as usize) < m.text.chars().count())
    }

    fn push(&mut self, who: Who, title: &str, text: String, state: State) -> u64 {
        let ask = self.next_ask;
        if who == Who::Recon {
            self.next_ask += 1;
        }
        self.msgs.push(Msg {
            ask,
            who,
            title: title.to_string().into(),
            text,
            state,
            steps: Vec::new(),
            usage: Usage::default(),
            from_cache: false,
            sent: None,
            places: Vec::new(),
            reveal: 0.0,
            laid: None,
        });
        self.follow = true;
        ask
    }

    /// Adds a question and the answer that is waited for. Returns the
    /// number every event about the answer will carry.
    pub fn asked(&mut self, question: &str) -> u64 {
        self.push(Who::You, "", question.to_string(), State::Done);
        self.push(Who::Recon, "", String::new(), State::Waiting)
    }

    /// Adds a card or a tour that is waited for.
    pub fn requested(&mut self, title: &str) -> u64 {
        self.push(Who::Recon, title, String::new(), State::Waiting)
    }

    /// The conversation as it is kept between launches: what was asked and
    /// what was answered, with what each answer cost. What was sent for
    /// each is not kept; it can be long, and it was shown at the time.
    pub fn kept(&self) -> serde_json::Value {
        let settled: Vec<&Msg> = self.msgs.iter().filter(|m| matches!(m.state, State::Done | State::Stopped) && !m.text.trim().is_empty()).collect();
        let msgs: Vec<serde_json::Value> = settled[settled.len().saturating_sub(KEPT)..]
            .iter()
            .map(|m| {
                serde_json::json!({
                    "you": m.who == Who::You,
                    "title": m.title.to_string(),
                    "text": m.text,
                    "stopped": m.state == State::Stopped,
                    "steps": m.steps.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
                    "usage": [m.usage.input, m.usage.cached, m.usage.output, m.usage.requests as i64],
                    "from_cache": m.from_cache,
                })
            })
            .collect();
        serde_json::json!({ "version": 1, "messages": msgs })
    }

    /// Puts back a conversation kept by [`Chat::kept`]. Returns how many
    /// messages came back.
    pub fn restore(&mut self, v: &serde_json::Value) -> usize {
        if v["version"] != 1 {
            return 0;
        }
        let Some(msgs) = v["messages"].as_array() else { return 0 };
        for m in msgs {
            let text = m["text"].as_str().unwrap_or("").to_string();
            if text.trim().is_empty() {
                continue;
            }
            let who = if m["you"].as_bool().unwrap_or(false) { Who::You } else { Who::Recon };
            let state = if m["stopped"].as_bool().unwrap_or(false) { State::Stopped } else { State::Done };
            self.push(who, m["title"].as_str().unwrap_or(""), text, state);
            let msg = self.msgs.last_mut().expect("just pushed");
            msg.steps = m["steps"].as_array().map(|a| a.iter().filter_map(|s| s.as_str()).map(|s| s.to_string().into()).collect()).unwrap_or_default();
            let n = |i: usize| m["usage"][i].as_i64().unwrap_or(0);
            msg.usage = Usage { input: n(0), cached: n(1), output: n(2), requests: n(3) as u32 };
            msg.from_cache = m["from_cache"].as_bool().unwrap_or(false);
            // Written out already, the last time.
            msg.reveal = msg.text.chars().count() as f32;
        }
        self.restored = self.msgs.len();
        self.restored
    }

    /// The questions asked and their answers, oldest first: what a new
    /// thread's recap is made from.
    pub fn turns(&self) -> Vec<recon_ai::Turn> {
        let mut out = Vec::new();
        let mut question: Option<&str> = None;
        for m in &self.msgs {
            match m.who {
                Who::You => question = Some(&m.text),
                Who::Recon if m.title.is_empty() && matches!(m.state, State::Done | State::Stopped) => {
                    if let Some(q) = question.take() {
                        out.push(recon_ai::Turn { question: q.to_string(), answer: m.text.clone() });
                    }
                }
                Who::Recon => {}
            }
        }
        out
    }

    /// Says something in the column without asking anything.
    pub fn say(&mut self, text: &str) {
        self.push(Who::Recon, "", text.to_string(), State::Failed);
        self.next_ask -= 1;
    }

    pub fn clear(&mut self) {
        self.restored = 0;
        self.msgs.clear();
        self.scroll = 0.0;
        self.follow = true;
    }

    fn msg(&mut self, ask: u64) -> Option<&mut Msg> {
        self.msgs.iter_mut().rev().find(|m| m.ask == ask && m.who == Who::Recon)
    }

    /// Takes one event from the session. Returns the message it finished, if any.
    pub fn on_event(&mut self, event: Event) -> Option<usize> {
        match event {
            Event::Ready { model, .. } => self.model = model.into(),
            Event::Begin { ask } => {
                if let Some(m) = self.msg(ask) {
                    m.text.clear();
                    m.reveal = 0.0;
                    m.laid = None;
                }
            }
            Event::Delta { ask, text } => {
                if let Some(m) = self.msg(ask) {
                    m.text.push_str(&text);
                    m.state = State::Writing;
                }
            }
            Event::Looked { ask, call } => {
                if let Some(m) = self.msg(ask) {
                    m.steps.push(format!("{} {}", call.name, call.items.join(", ")).into());
                    m.laid = None;
                }
            }
            Event::Show { ask, places } => {
                if let Some(m) = self.msg(ask) {
                    m.places = places;
                }
            }
            Event::Usage { ask, usage } => {
                self.total.add(&usage);
                if let Some(m) = self.msg(ask) {
                    m.usage.add(&usage);
                }
            }
            Event::Done { ask, text, sent, from_cache, stopped } => {
                let at = self.msgs.iter().rposition(|m| m.ask == ask && m.who == Who::Recon)?;
                let m = &mut self.msgs[at];
                if m.text != text {
                    m.text = text;
                    // A result that arrives whole is still written out, only faster.
                    m.reveal = m.reveal.min(m.text.chars().count() as f32);
                }
                m.state = if stopped { State::Stopped } else { State::Done };
                m.from_cache = from_cache;
                m.sent = Some(sent);
                m.laid = None;
                return Some(at);
            }
            // These are for the window, which reads them before passing the rest on.
            Event::Start { .. } | Event::Domains { .. } | Event::Timeline { .. } | Event::Absent { .. } => {}
            Event::Failed { ask, why } => {
                if let Some(m) = self.msg(ask) {
                    m.text = why;
                    m.state = State::Failed;
                    m.reveal = f32::MAX;
                    m.laid = None;
                }
            }
        }
        None
    }

    /// The places a message leads to on the map: where the model pointed,
    /// or else what its text cites, in order.
    pub fn cites_of(&self, msg: usize) -> Vec<String> {
        self.msgs.get(msg).map(|m| broker::cited(&m.text)).unwrap_or_default()
    }

    /// Moves the writing-out along.
    pub fn tick(&mut self, now: Instant) {
        let dt = now.saturating_duration_since(self.last_tick).as_secs_f32().min(0.1);
        self.last_tick = now;
        for m in &mut self.msgs {
            if m.who != Who::Recon {
                continue;
            }
            let all = m.text.chars().count() as f32;
            if m.reveal < all {
                // Faster the further behind, so a burst is caught up within about a third of a second.
                let rate = PACE.max((all - m.reveal) * 3.0);
                m.reveal = (m.reveal + rate * dt).min(all);
            }
        }
    }

    pub fn scroll_by(&mut self, rect: &Rect, dy: f32) {
        let most = (self.height - self.body(rect).h).max(0.0);
        self.scroll = (self.scroll - dy).clamp(0.0, most);
        self.follow = self.scroll >= most - 2.0;
    }

    fn body(&self, rect: &Rect) -> Rect {
        let input_h = self.input_rect.h.max(44.0) + 30.0;
        Rect { x: rect.x, y: rect.y + HEADER_H, w: rect.w, h: (rect.h - HEADER_H - input_h).max(0.0) }
    }

    fn hit(&self, x: f32, y: f32) -> Option<&Hit> {
        self.hits.iter().rev().find(|(r, _)| r.contains(x, y)).map(|(_, h)| h)
    }

    pub fn click(&self, x: f32, y: f32) -> Option<Hit> {
        self.hit(x, y).cloned()
    }

    /// Returns whether what is under the pointer changed.
    pub fn point(&mut self, x: f32, y: f32) -> bool {
        let over = self.hit(x, y).cloned();
        let changed = over != self.hover;
        self.hover = over;
        changed
    }

    /// The citation under the pointer.
    pub fn hovered_cite(&self) -> Option<(&str, u32)> {
        match &self.hover {
            Some(Hit::Cite { path, line }) => Some((path, *line)),
            _ => None,
        }
    }

    /// Draws the column in `rect`, which is as wide as it has slid so far;
    /// `full` is its width once open.
    pub fn paint(&mut self, pen: &Pen, rect: &Rect, full: f32, window: &mut Window, cx: &mut App) {
        self.hits.clear();
        if rect.w < 1.0 {
            return;
        }
        let whole = Rect { w: full, ..*rect };
        let mask = |r: &Rect| ContentMask { bounds: Bounds { origin: point(px(r.x), px(r.y)), size: size(px(r.w), px(r.h)) } };
        let (busy, over_cap) = (self.busy(), self.over_cap());
        let room = full - PAD * 2.0;
        let x = rect.x + PAD;

        // The typing box is measured first: the messages get what is left.
        let typed = input_lines(&self.input.text, pen, room - 24.0, window);
        let box_h = (typed.len().clamp(1, 6) as f32) * LINE + 22.0;
        let box_rect = Rect { x, y: rect.y + rect.h - box_h - 34.0, w: room, h: box_h };
        self.input_rect = box_rect;
        let body = self.body(&whole);

        window.with_content_mask(Some(mask(rect)), |window| {
            fill(window, &whole, col(RAIL, 1.0));
            fill(window, &Rect { x: rect.x, y: rect.y, w: 1.0, h: rect.h }, col(BOX_BORDER, 1.0));
            pen.text(&"Ask".into(), Face::Strong, x, rect.y + 16.0, 15.0, col(TEXT, 0.96), window, cx);
            let spent = if self.total.requests == 0 {
                "Nothing sent yet".to_string()
            } else {
                let cap = self.cap.map(|c| format!(" of {}", count(c))).unwrap_or_default();
                format!("{}{cap} tokens this session", count(self.total.total()))
            };
            let spent_color = if over_cap { col(INCOMING, 1.0) } else { col(TEXT_DIM, 1.0) };
            pen.text(&spent.into(), Face::Plain, x, rect.y + 41.0, SMALL + 0.5, spent_color, window, cx);
            pen.text(&"\u{d7}".into(), Face::Plain, rect.x + full - 30.0, rect.y + 12.0, 17.0, col(TEXT_DIM, 1.0), window, cx);
            if !self.msgs.is_empty() && !busy {
                let label: SharedString = "New conversation".into();
                let w = pen.width(&label, Face::Plain, SMALL, window);
                let lx = rect.x + full - PAD - w;
                let over = self.hover == Some(Hit::Fresh);
                pen.text(&label, Face::Plain, lx, rect.y + 42.0, SMALL, col(if over { ACCENT } else { TEXT_FAINT }, 1.0), window, cx);
                self.hits.push((Rect { x: lx - 4.0, y: rect.y + 36.0, w: w + 8.0, h: 24.0 }, Hit::Fresh));
            }
            fill(window, &Rect { x: rect.x + 1.0, y: rect.y + HEADER_H - 1.0, w: full, h: 1.0 }, col(BOX_BORDER, 0.8));
        });
        self.hits.push((Rect { x: rect.x + full - 44.0, y: rect.y, w: 44.0, h: 44.0 }, Hit::Close));

        // Lay out what is not laid out, and find the height of it all.
        let mut tops: Vec<f32> = Vec::with_capacity(self.msgs.len());
        let mut y = 14.0;
        for m in &mut self.msgs {
            let stale = m.laid.as_ref().is_none_or(|l| l.width != room || l.len != m.text.len());
            if stale {
                m.laid = Some(lay(m, pen, room, window));
            }
            tops.push(y);
            let under = match (m.who, m.state) {
                (Who::You, _) => 10.0,
                (_, State::Done | State::Stopped) => 58.0,
                (_, State::Failed) => 16.0,
                _ => 34.0,
            };
            y += m.laid.as_ref().map(|l| l.height).unwrap_or(0.0) + under;
        }
        self.height = y;
        let most = (self.height - body.h).max(0.0);
        if self.follow {
            self.scroll = most;
        }
        self.scroll = self.scroll.clamp(0.0, most);
        let scroll = self.scroll;

        let seen = Rect { w: rect.w.min(full), ..body };
        let hover = self.hover.clone();
        let mut hits: Vec<(Rect, Hit)> = Vec::new();
        window.with_content_mask(Some(mask(&seen)), |window| {
            if self.msgs.is_empty() {
                let mut y = body.y + 22.0;
                for line in pen.wrap("Ask how something works. Answers come from the index, name the code they rest on, and can be followed on the map.", Face::Plain, SIZE, room, window) {
                    pen.text(&line, Face::Plain, x, y, SIZE, col(TEXT_DIM, 1.0), window, cx);
                    y += LINE;
                }
                y += 16.0;
                for (n, s) in self.suggestions.iter().enumerate() {
                    let lines = pen.wrap(s, Face::Plain, SIZE, room - 28.0, window);
                    let h = lines.len() as f32 * LINE + 16.0;
                    let r = Rect { x, y, w: room, h };
                    let over = hover == Some(Hit::Suggest(n));
                    round(window, &r, 7.0, col(CARD, if over { 0.95 } else { 0.55 }));
                    for (i, line) in lines.iter().enumerate() {
                        pen.text(line, Face::Plain, x + 14.0, y + 8.0 + i as f32 * LINE, SIZE, col(TEXT, if over { 1.0 } else { 0.85 }), window, cx);
                    }
                    hits.push((r, Hit::Suggest(n)));
                    y += h + 8.0;
                }
            }
            for (n, m) in self.msgs.iter().enumerate() {
                let Some(laid) = &m.laid else { continue };
                let top = body.y + tops[n] - scroll;
                if top > body.y + body.h || top + laid.height < body.y {
                    continue;
                }
                if m.who == Who::You {
                    round(window, &Rect { x: x - 8.0, y: top + 2.0, w: 2.0, h: laid.height - 4.0 }, 1.0, col(ACCENT, 0.8));
                }
                let reveal = if m.who == Who::You { usize::MAX } else { m.reveal as usize };
                for f in &laid.frags {
                    if f.tone != Tone::Faint && f.at >= reveal {
                        break;
                    }
                    let partial = f.tone != Tone::Faint && f.at + f.chars > reveal;
                    let text: SharedString = if partial { f.text.chars().take(reveal - f.at).collect::<String>().into() } else { f.text.clone() };
                    let (fx, fy) = (x + f.x, top + f.y);
                    let over = f.cite.as_ref().is_some_and(|c| matches!(&hover, Some(Hit::Cite { path, line }) if *path == c.0 && *line == c.1));
                    let (face, color): (Face, Hsla) = match f.tone {
                        Tone::Text if m.state == State::Failed => (Face::Plain, col(INCOMING, 0.95)),
                        Tone::Text if m.who == Who::You => (Face::Strong, col(TEXT, 0.96)),
                        Tone::Text => (Face::Plain, col(TEXT, 0.88)),
                        Tone::Strong => (Face::Strong, col(TEXT, 0.96)),
                        Tone::Code => (Face::Code, col(TEXT, 0.92)),
                        Tone::Cite => (Face::Plain, col(ACCENT, if over { 1.0 } else { 0.85 })),
                        Tone::Faint => (Face::Plain, col(TEXT_FAINT, 1.0)),
                    };
                    // What was said before this launch is a step back from what is said now.
                    let color = if n < self.restored { Hsla { a: color.a * 0.74, ..color } } else { color };
                    let size = match f.tone {
                        Tone::Code => SIZE - 1.0,
                        Tone::Faint => SMALL,
                        _ => SIZE,
                    };
                    pen.text(&text, face, fx, fy + if f.tone == Tone::Code { 1.0 } else { 0.0 }, size, color, window, cx);
                    if let Some((path, line)) = &f.cite {
                        if over {
                            fill(window, &Rect { x: fx, y: fy + LINE - 3.0, w: f.w, h: 1.0 }, col(ACCENT, 0.8));
                        }
                        hits.push((Rect { x: fx, y: fy, w: f.w, h: LINE }, Hit::Cite { path: path.clone(), line: *line }));
                    }
                }
                if m.who == Who::You {
                    continue;
                }
                // Under the text: what is happening, or what it cost and, on the next line, what can be done with it.
                let mut at = (x, top + laid.height + 4.0);
                let mut word = |text: String, hit: Option<Hit>, at: &mut (f32, f32), window: &mut Window, cx: &mut App| {
                    let (fx, fy) = *at;
                    let label: SharedString = text.into();
                    let w = pen.width(&label, Face::Plain, SMALL, window);
                    let over = hit.is_some() && hover == hit;
                    let color = match (&hit, over) {
                        (Some(_), true) => col(ACCENT, 1.0),
                        (Some(_), false) => col(TEXT_DIM, 1.0),
                        (None, _) => col(TEXT_FAINT, 1.0),
                    };
                    pen.text(&label, Face::Plain, fx, fy, SMALL, color, window, cx);
                    if let Some(hit) = hit {
                        hits.push((Rect { x: fx - 3.0, y: fy - 3.0, w: w + 6.0, h: 20.0 }, hit));
                    }
                    at.0 += w + 14.0;
                };
                match m.state {
                    State::Waiting | State::Writing => {
                        let doing = match (m.state, m.steps.last()) {
                            (State::Writing, _) => "Writing".to_string(),
                            (_, Some(step)) => format!("Looked up {step}"),
                            (_, None) => "Thinking".to_string(),
                        };
                        word(pen.fit(&doing, Face::Plain, SMALL, room - 60.0, window).to_string(), None, &mut at, window, cx);
                        word("Stop".into(), Some(Hit::Stop), &mut at, window, cx);
                    }
                    State::Failed => {}
                    State::Done | State::Stopped => {
                        let cost = if m.from_cache {
                            "Kept from before \u{b7} nothing sent".to_string()
                        } else {
                            let looked = match m.steps.len() {
                                0 => String::new(),
                                1 => " \u{b7} 1 lookup".to_string(),
                                n => format!(" \u{b7} {n} lookups"),
                            };
                            format!("{} new \u{b7} {} cached \u{b7} {} out{looked}", count(m.usage.fresh()), count(m.usage.cached), count(m.usage.output))
                        };
                        word(if m.state == State::Stopped { format!("Stopped \u{b7} {cost}") } else { cost }, None, &mut at, window, cx);
                        at = (x, at.1 + 20.0);
                        if !m.places.is_empty() || !broker::cites(&m.text).is_empty() {
                            word("On the map".into(), Some(Hit::Map(n)), &mut at, window, cx);
                        }
                        if m.sent.is_some() {
                            word("What was sent".into(), Some(Hit::Sent(n)), &mut at, window, cx);
                        }
                    }
                }
            }
            if most > 0.0 {
                let h = (body.h * body.h / (most + body.h)).max(28.0);
                let y = body.y + (body.h - h) * scroll / most;
                round(window, &Rect { x: body.x + full - 6.0, y, w: 2.5, h }, 1.25, col(TEXT_FAINT, 0.5));
            }
        });
        // Only what is inside the part that shows can be clicked.
        hits.retain(|(r, _)| r.y + r.h > body.y && r.y < body.y + body.h);
        self.hits.extend(hits);

        // The box to type in.
        window.with_content_mask(Some(mask(rect)), |window| {
            let edge = if self.typing { col(ACCENT, 0.75) } else { col(CARD_BORDER, 1.0) };
            round(window, &Rect { x: box_rect.x - 1.0, y: box_rect.y - 1.0, w: box_rect.w + 2.0, h: box_rect.h + 2.0 }, 9.0, edge);
            round(window, &box_rect, 8.0, col(BG, 1.0));
            let (tx, ty) = (box_rect.x + 12.0, box_rect.y + 11.0);
            if self.input.text.is_empty() {
                let hint = if over_cap { "The session's token limit is used up" } else { "Ask about this code" };
                pen.text(&hint.into(), Face::Plain, tx, ty, SIZE, col(TEXT_FAINT, 1.0), window, cx);
            }
            let first = typed.len().saturating_sub(6);
            let mut caret = (tx, ty);
            for (i, range) in typed.iter().enumerate().skip(first) {
                let ly = ty + (i - first) as f32 * LINE;
                let line: SharedString = self.input.text[range.clone()].trim_end_matches('\n').to_string().into();
                pen.text(&line, Face::Plain, tx, ly, SIZE, col(TEXT, 0.95), window, cx);
                if self.input.cursor >= range.start && (self.input.cursor < range.end || i + 1 == typed.len()) {
                    let before: SharedString = self.input.text[range.start..self.input.cursor.min(range.end)].to_string().into();
                    caret = (tx + pen.width(&before, Face::Plain, SIZE, window), ly);
                }
            }
            if self.typing {
                fill(window, &Rect { x: caret.0, y: caret.1 + 1.0, w: 1.5, h: LINE - 4.0 }, col(ACCENT, 0.95));
            }
            let hint = if busy {
                "esc stops the answer"
            } else if self.typing {
                "return sends  \u{b7}  shift-return for a new line"
            } else {
                "/ to type a question"
            };
            pen.text(&hint.into(), Face::Plain, x, box_rect.y + box_rect.h + 9.0, SMALL - 0.5, col(TEXT_FAINT, 1.0), window, cx);
        });
        self.hits.push((box_rect, Hit::Input));
    }

    /// The column as text, for a script.
    pub fn describe(&self) -> Vec<String> {
        let mut out = vec![format!(
            "chat: open={} typing={} busy={} | {} messages, {} from before | session {} in ({} cached) {} out over {} requests | model {}",
            self.is_open(),
            self.typing,
            self.busy(),
            self.msgs.len(),
            self.restored,
            self.total.input,
            self.total.cached,
            self.total.output,
            self.total.requests,
            self.model
        )];
        for m in &self.msgs {
            let who = if m.who == Who::You { "you" } else { "recon" };
            let text: String = m.text.chars().take(90).collect::<String>().replace('\n', " ");
            out.push(format!(
                "  {who} [{:?}] {}{} | {} steps, {} places, {} cites, {} of {} chars written{}",
                m.state,
                if m.title.is_empty() { String::new() } else { format!("({}) ", m.title) },
                text,
                m.steps.len(),
                m.places.len(),
                broker::cites(&m.text).len(),
                (m.reveal as usize).min(m.text.chars().count()),
                m.text.chars().count(),
                if m.from_cache { ", kept" } else { "" }
            ));
        }
        if !self.input.text.is_empty() {
            out.push(format!("  typed: {}", self.input.text));
        }
        out
    }
}

/// Where the typed text breaks into lines: at each line break, and at
/// spaces when a line would be wider than `room`.
fn input_lines(text: &str, pen: &Pen, room: f32, window: &mut Window) -> Vec<Range<usize>> {
    let mut out: Vec<Range<usize>> = Vec::new();
    let mut start = 0;
    for hard in text.split_inclusive('\n') {
        let end = start + hard.len();
        let mut line_start = start;
        let mut last_space: Option<usize> = None;
        let mut i = start;
        for c in hard.chars() {
            i += c.len_utf8();
            if c == ' ' {
                last_space = Some(i);
            }
            if c != '\n' && pen.width(&text[line_start..i].to_string().into(), Face::Plain, SIZE, window) > room {
                let cut = last_space.filter(|&s| s > line_start).unwrap_or(i - c.len_utf8()).max(line_start + 1);
                out.push(line_start..cut);
                line_start = cut;
                last_space = None;
            }
        }
        out.push(line_start..end);
        start = end;
    }
    if text.is_empty() || text.ends_with('\n') {
        out.push(text.len()..text.len());
    }
    out
}

/// One run of an answer's text in one style.
struct Span {
    text: String,
    tone: Tone,
    cite: Option<(String, u32)>,
}

/// Splits a line of an answer into plain text, `code`, **strong** text and
/// the places it cites.
fn spans(line: &str) -> Vec<Span> {
    let mut styled: Vec<(String, Tone)> = Vec::new();
    let mut tone = Tone::Text;
    let mut cur = String::new();
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        let flip = match c {
            '`' => Some(if tone == Tone::Code { Tone::Text } else { Tone::Code }),
            '*' if tone != Tone::Code && chars.peek() == Some(&'*') => {
                chars.next();
                Some(if tone == Tone::Strong { Tone::Text } else { Tone::Strong })
            }
            _ => None,
        };
        match flip {
            Some(next) => {
                if !cur.is_empty() {
                    styled.push((std::mem::take(&mut cur), tone));
                }
                tone = next;
            }
            None => cur.push(c),
        }
    }
    if !cur.is_empty() {
        styled.push((cur, tone));
    }
    let mut out = Vec::new();
    for (text, tone) in styled {
        let found: Vec<Cite> = broker::cites(&text);
        let mut at = 0;
        for c in found {
            if c.start > at {
                out.push(Span { text: text[at..c.start].to_string(), tone, cite: None });
            }
            out.push(Span { text: text[c.start..c.end].to_string(), tone: Tone::Cite, cite: Some((c.path, c.line)) });
            at = c.end;
        }
        if at < text.len() {
            out.push(Span { text: text[at..].to_string(), tone, cite: None });
        }
    }
    out
}

/// Lays a message out in a column `width` wide.
fn lay(m: &Msg, pen: &Pen, width: f32, window: &mut Window) -> Laid {
    let mut frags: Vec<Frag> = Vec::new();
    let mut y = 0.0;
    let mut at = 0usize;
    let faint = |text: &str, y: f32, frags: &mut Vec<Frag>, window: &mut Window| {
        let text = pen.fit(text, Face::Plain, SMALL, width, window);
        frags.push(Frag { x: 0.0, y, w: 0.0, text, tone: Tone::Faint, cite: None, at: 0, chars: 0 });
    };
    if !m.title.is_empty() {
        faint(&m.title, y, &mut frags, window);
        y += 19.0;
    }
    // What was looked up stays above the answer, quietly.
    if m.who == Who::Recon && !m.steps.is_empty() && m.state != State::Failed {
        for step in &m.steps {
            faint(&format!("\u{2192} {step}"), y, &mut frags, window);
            y += 17.0;
        }
        y += 5.0;
    }
    let width_of = |text: &str, tone: Tone, window: &mut Window| -> f32 {
        let (face, size) = match tone {
            Tone::Code => (Face::Code, SIZE - 1.0),
            Tone::Strong => (Face::Strong, SIZE),
            _ if m.who == Who::You => (Face::Strong, SIZE),
            _ => (Face::Plain, SIZE),
        };
        pen.width(&text.to_string().into(), face, size, window)
    };
    let mut blank = false;
    let mut any = false;
    let mut fenced = false;
    let step = width_of("m", Tone::Code, window);
    for raw in m.text.lines() {
        let line = raw.trim_end();
        // A fence is not drawn. What it holds keeps its own line breaks and
        // indentation, and a line too long for the column is cut short.
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
            blank = true;
            at += raw.chars().count() + 1;
            continue;
        }
        // Line breaks count as characters, so the writing-out pauses at them.
        if line.trim().is_empty() {
            blank = true;
            at += raw.chars().count() + 1;
            continue;
        }
        if blank && any {
            y += 9.0;
        }
        blank = false;
        any = true;
        let trimmed = line.trim_start();
        if fenced {
            let lead = line.chars().count() - trimmed.chars().count();
            let x = (lead as f32 * step).min(width * 0.5);
            let text = pen.fit(trimmed, Face::Code, SIZE - 1.0, width - x, window);
            frags.push(Frag { x, y, w: 0.0, text, tone: Tone::Code, cite: None, at: at + lead, chars: trimmed.chars().count() });
            y += LINE - 3.0;
            at += raw.chars().count() + 1;
            continue;
        }
        // A table row is read across: its cells, with a mark between them.
        // The row of dashes under a table's head is dropped.
        let row = table_row(trimmed);
        if row.as_ref().is_some_and(|cells| cells.is_empty()) {
            any = true;
            at += raw.chars().count() + 1;
            continue;
        }
        let joined = row.map(|cells| cells.join("  \u{b7}  "));
        let (indent, body, strong) = if let Some(cells) = &joined {
            (0.0, cells.as_str(), false)
        } else if let Some(rest) = trimmed.strip_prefix("- ").or_else(|| trimmed.strip_prefix("* ")) {
            frags.push(Frag { x: 2.0, y, w: 0.0, text: "\u{2022}".into(), tone: Tone::Text, cite: None, at, chars: 1 });
            (14.0, rest, false)
        } else if trimmed.starts_with('#') {
            (0.0, trimmed.trim_start_matches('#').trim_start(), true)
        } else {
            (0.0, trimmed, false)
        };
        let lead = line.chars().count().saturating_sub(body.chars().count());
        let mut col_at = at + lead;
        let mut x = indent;
        // The piece being built on this line: pieces in one style are drawn as one.
        let mut open: Option<Frag> = None;
        let close = |open: &mut Option<Frag>, frags: &mut Vec<Frag>| {
            if let Some(f) = open.take() {
                frags.push(f);
            }
        };
        // Words, each with its style. A citation is one word; other text
        // breaks after each space.
        let mut words: Vec<(String, Tone, Option<(String, u32)>)> = Vec::new();
        for span in spans(body) {
            let tone = if strong && span.tone == Tone::Text { Tone::Strong } else { span.tone };
            if span.cite.is_some() {
                words.push((span.text, tone, span.cite));
            } else {
                words.extend(span.text.split_inclusive(' ').map(|w| (w.to_string(), tone, None)));
            }
        }
        // Words with no space between them stay on one line: a bracket is
        // not left behind by the citation it opens.
        let mut start = 0;
        while start < words.len() {
            let mut end = start;
            while end + 1 < words.len() && !words[end].0.ends_with(' ') {
                end += 1;
            }
            let widths: Vec<f32> = words[start..=end].iter().map(|w| width_of(&w.0, w.1, window)).collect();
            let last_solid = width_of(words[end].0.trim_end(), words[end].1, window);
            let solid: f32 = widths[..widths.len() - 1].iter().sum::<f32>() + last_solid;
            if x + solid > width && x > indent {
                close(&mut open, &mut frags);
                x = indent;
                y += LINE;
            }
            for (i, (word, tone, cite)) in words[start..=end].iter().enumerate() {
                let n = word.chars().count();
                let w = widths[i];
                let joins = cite.is_none() && open.as_ref().is_some_and(|f| f.tone == *tone && f.cite.is_none());
                if joins {
                    let f = open.as_mut().expect("checked");
                    f.text = format!("{}{word}", f.text).into();
                    f.w += w;
                    f.chars += n;
                } else {
                    close(&mut open, &mut frags);
                    let shown = if i + start == end { last_solid } else { w };
                    open = Some(Frag { x, y, w: shown, text: word.clone().into(), tone: *tone, cite: cite.clone(), at: col_at, chars: n });
                }
                x += w;
                col_at += n;
            }
            start = end + 1;
        }
        close(&mut open, &mut frags);
        y += LINE;
        at += raw.chars().count() + 1;
    }
    if !any && m.who == Who::Recon {
        // Room for the line that says what is happening.
        y += 2.0;
    }
    Laid { width, len: m.text.len(), frags, height: y }
}

/// The cells of a markdown table row; none for the row of dashes under the
/// head. Not a row at all unless the line starts and ends with a bar.
fn table_row(line: &str) -> Option<Vec<String>> {
    let inner = line.strip_prefix('|')?.strip_suffix('|')?;
    if inner.chars().all(|c| matches!(c, '-' | ':' | '|' | ' ')) {
        return Some(Vec::new());
    }
    Some(inner.split('|').map(|cell| cell.trim().to_string()).filter(|cell| !cell.is_empty()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_table_row_is_read_across() {
        assert_eq!(table_row("| Sequential | `build` | An iterator |"), Some(vec!["Sequential".to_string(), "`build`".to_string(), "An iterator".to_string()]));
        assert_eq!(table_row("|---|:--|---|"), Some(Vec::new()));
        assert_eq!(table_row("a | b"), None);
        assert_eq!(table_row("|x| is a closure argument"), None);
    }

    #[test]
    fn an_answer_is_split_into_styles_and_places() {
        let got = spans("`run` (crates/core/main.rs:77) calls **search** twice");
        let seen: Vec<(&str, bool, bool)> = got.iter().map(|s| (s.text.as_str(), s.tone == Tone::Code, s.cite.is_some())).collect();
        assert_eq!(seen, vec![("run", true, false), (" (", false, false), ("crates/core/main.rs:77", false, true), (") calls ", false, false), ("search", false, false), (" twice", false, false)]);
        assert!(got[4].tone == Tone::Strong);
        assert_eq!(got[2].cite, Some(("crates/core/main.rs".to_string(), 77)));
    }

    #[test]
    fn typing_keeps_to_character_boundaries() {
        let mut input = Input::default();
        input.replace(None, "na\u{ef}ve caf\u{e9}");
        assert_eq!(input.cursor, input.text.len());
        input.backspace();
        assert_eq!(input.text, "na\u{ef}ve caf");
        input.step(false);
        input.step(false);
        input.replace(None, "X");
        assert_eq!(input.text, "na\u{ef}ve cXaf");
        // An input method replaces what it marked.
        input.marked = Some(0..4);
        input.replace(None, "no");
        assert_eq!(input.text, "nove cXaf");
        assert_eq!((input.to_utf16(input.text.len()), input.from_utf16(2)), (9, 2));
        assert_eq!(input.take(), "nove cXaf");
        assert_eq!((input.text.as_str(), input.cursor), ("", 0));
    }

    #[test]
    fn events_fill_in_the_answer_that_was_asked_for() {
        let mut chat = Chat::default();
        let ask = chat.asked("How does it start?");
        assert!(chat.busy());
        chat.on_event(Event::Delta { ask, text: "A note on the way".into() });
        chat.on_event(Event::Begin { ask });
        chat.on_event(Event::Delta { ask, text: "It starts in main (src/main.rs:3).".into() });
        chat.on_event(Event::Usage { ask, usage: Usage { input: 900, cached: 500, output: 40, requests: 1 } });
        let done = chat.on_event(Event::Done { ask, text: "It starts in main (src/main.rs:3).".into(), sent: Sent::default(), from_cache: false, stopped: false });
        assert_eq!(done, Some(1));
        assert!(!chat.busy());
        assert_eq!(chat.msgs[1].text, "It starts in main (src/main.rs:3).");
        assert_eq!((chat.total.fresh(), chat.total.total()), (400, 940));
        assert_eq!(chat.cites_of(1), vec!["src/main.rs:3"]);
        chat.cap = Some(900);
        assert!(chat.over_cap());
    }
}
