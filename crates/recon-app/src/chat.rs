//! The chat in the panel on the right: where to start, the domains, then
//! questions, the model's answers as they are written, what each one cost,
//! and the box to type in. An answer's citations are links to the map, and
//! nothing here talks to the model itself: the window passes events in and
//! takes requests out.

use std::ops::Range;
use std::time::Instant;

use gpui::{App, SharedString, Window};
use recon_ai::broker::{self, Cite};
use recon_ai::{Event, Sent, Usage};
use recon_core::query::Place;

use crate::geom::Rect;
use crate::guide::{Act, Guide};
use crate::pen::{BODY, Face, Pen, SMALL};
use crate::surface::{BUTTON_H, button, chevron, clipped, fill, raise, ring, round, scrollbar, strokes};
use crate::theme::*;

const PAD: f32 = 16.0;
/// The height of a line of an answer.
const LINE: f32 = 20.0;
/// The box to type in, with nothing or one line in it, and what is under it.
const BOX_H: f32 = 44.0;
const FOOT_H: f32 = 48.0;
/// A message folded to its title.
const FOLDED: f32 = 32.0;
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
    /// Something that moves the canvas: go to a place to start at, or a domain.
    Act(Act),
    Input,
    Send,
    Stop,
    /// Unfold a card, a tour or a walkthrough, or fold it up again.
    Fold(usize),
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
    /// A list for the app, which could be read and is drawn where it belongs.
    pub placed: bool,
    pub sent: Option<Sent>,
    /// Places the model pointed at.
    pub places: Vec<Place>,
    /// Unfolded, or folded up, by the reader.
    open: Option<bool>,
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

impl Msg {
    fn done(&self) -> bool {
        matches!(self.state, State::Done | State::Stopped)
    }

    /// What was asked for is a list at the top of the panel, which says itself
    /// how it is coming on. It is no part of the conversation unless it failed.
    fn aside(&self) -> bool {
        matches!(self.title.as_ref(), START | DOMAINS) && (self.placed || matches!(self.state, State::Waiting | State::Writing))
    }
}

/// What the lists at the top of the panel are called.
const START: &str = "Start here";
const DOMAINS: &str = "Domains";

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
    pub msgs: Vec<Msg>,
    pub input: Input,
    /// The box to type in has the keyboard.
    pub typing: bool,
    /// What that box says while it is empty.
    pub hint: String,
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
            msgs: Vec::new(),
            input: Input::default(),
            typing: false,
            hint: String::new(),
            scroll: 0.0,
            follow: true,
            height: 0.0,
            hits: Vec::new(),
            hover: None,
            input_rect: Rect::default(),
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
    pub fn busy(&self) -> bool {
        self.msgs.iter().any(|m| matches!(m.state, State::Waiting | State::Writing))
    }

    /// Nothing is being waited for or written out.
    pub fn settled(&self) -> bool {
        !self.busy() && self.msgs.iter().all(|m| m.who == Who::You || (m.reveal as usize) >= m.text.chars().count())
    }

    /// What the session may still spend, if it has a limit.
    pub fn left(&self) -> Option<i64> {
        self.cap.map(|cap| (cap - self.total.total()).max(0))
    }

    /// The session has used up the limit the user set.
    pub fn over_cap(&self) -> bool {
        self.cap.is_some_and(|cap| self.total.total() >= cap)
    }

    pub fn animating(&self) -> bool {
        // Waiting for the model moves nothing: frames are asked for only while there is text to write out.
        self.msgs.iter().any(|m| m.who == Who::Recon && (m.reveal as usize) < m.text.chars().count())
    }

    fn push(&mut self, who: Who, title: &str, text: String, state: State) -> u64 {
        let ask = self.next_ask;
        if who == Who::Recon {
            self.next_ask += 1;
        }
        self.msgs.push(Msg {
            ask,
            who,
            placed: false,
            title: title.to_string().into(),
            text,
            state,
            steps: Vec::new(),
            usage: Usage::default(),
            from_cache: false,
            sent: None,
            places: Vec::new(),
            open: None,
            reveal: 0.0,
            laid: None,
        });
        // A list at the top is watched there.
        self.follow = !matches!(title, START | DOMAINS);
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
                    "placed": m.placed,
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
            msg.placed = m["placed"].as_bool().unwrap_or(false);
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

    /// Whether a message is folded to its title. What was written about one
    /// thing, unlike an answer, is read once: it folds when something comes
    /// after it, and is found folded the next time.
    fn folded(&self, n: usize) -> bool {
        let m = &self.msgs[n];
        let last = self.msgs.iter().rposition(|m| !m.aside()) == Some(n);
        !m.title.is_empty() && m.who == Who::Recon && m.done() && !m.open.unwrap_or(last && n >= self.restored)
    }

    pub fn fold(&mut self, n: usize) {
        if n < self.msgs.len() {
            let folded = self.folded(n);
            self.msgs[n].open = Some(folded);
            self.follow = false;
        }
    }

    /// Nothing has been said yet.
    fn quiet(&self) -> bool {
        self.msgs.iter().all(Msg::aside)
    }

    /// The last message a list at the top came in, if what was sent for it is known.
    fn sent_for(&self, title: &str) -> Option<usize> {
        self.msgs.iter().rposition(|m| m.title.as_ref() == title && m.sent.is_some())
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
    /// Says that a reply was read as the list it was to be.
    pub fn placed(&mut self, ask: u64) {
        if let Some(m) = self.msg(ask) {
            (m.placed, m.laid) = (true, None);
        }
    }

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

    /// The part of the panel over the box to type in.
    fn body(&self, rect: &Rect) -> Rect {
        Rect { h: (rect.h - self.input_rect.h.max(BOX_H) - FOOT_H - 12.0).max(0.0), ..*rect }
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

    /// Draws the chat in `rect`.
    pub fn paint(&mut self, pen: &Pen, guide: &Guide, rect: &Rect, window: &mut Window, cx: &mut App) {
        self.hits.clear();
        let (busy, over_cap) = (self.busy(), self.over_cap());
        let room = rect.w - PAD * 2.0;
        let x = rect.x + PAD;

        // The typing box is measured first: the messages get what is left.
        let send_w = pen.width(&if busy { "Stop" } else { "Send" }.into(), Face::Plain, BODY, window) + 24.0;
        let typed = input_lines(&self.input.text, pen, rect.w - 32.0 - 14.0 - send_w - 18.0, window);
        let box_h = (typed.len().clamp(1, 6) as f32) * LINE + BOX_H - LINE;
        let box_rect = Rect { x: rect.x + 16.0, y: rect.y + rect.h - box_h - FOOT_H, w: rect.w - 32.0, h: box_h };
        self.input_rect = box_rect;
        let body = self.body(rect);

        // Lay out what is not laid out, and find the height of it all.
        for m in &mut self.msgs {
            let width = if m.who == Who::You { room * 0.85 - 20.0 } else { room };
            if m.laid.as_ref().is_none_or(|l| l.width != width || l.len != m.text.len()) {
                m.laid = Some(lay(m, pen, width, window));
            }
        }
        let hover = self.hover.clone();
        let mut hits: Vec<(Rect, Hit)> = Vec::new();
        // The height is only known once it is drawn, so a change in it shows
        // in the next frame, except that following keeps to the end at once.
        let intro = self.intro_height(pen, guide, room, window);
        let mut tops: Vec<f32> = Vec::with_capacity(self.msgs.len());
        let mut y = intro;
        let folded: Vec<bool> = (0..self.msgs.len()).map(|n| self.folded(n)).collect();
        for (n, (m, up)) in self.msgs.iter().zip(&folded).enumerate() {
            tops.push(y);
            if m.aside() {
                continue;
            }
            if *up {
                // Those folded are a list, with room between it and what follows.
                y += FOLDED + if folded.get(n + 1).is_some_and(|next| !next) { 16.0 } else { 6.0 };
                continue;
            }
            let under = match (m.who, m.state) {
                (Who::You, _) => 14.0 + 12.0,
                (_, State::Done | State::Stopped) => if can(m).0 || can(m).1 { 26.0 + BUTTON_H + 22.0 } else { 26.0 + 14.0 },
                (_, State::Failed) => 16.0,
                _ => 34.0,
            };
            y += m.laid.as_ref().map(|l| l.height).unwrap_or(0.0) + under;
        }
        self.height = y + 6.0;
        let most = (self.height - body.h).max(0.0);
        // A conversation is read from its end, and what is over it from the top.
        if self.follow && !self.quiet() {
            self.scroll = most;
        }
        self.scroll = self.scroll.clamp(0.0, most);
        let scroll = self.scroll;

        clipped(window, &body, |window| {
            if intro > scroll {
                self.intro(pen, guide, x, body.y - scroll, room, Some((&hover, &mut hits)), window, cx);
            }
            for (n, m) in self.msgs.iter().enumerate() {
                let Some(laid) = &m.laid else { continue };
                let top = body.y + tops[n] - scroll;
                if m.aside() || top > body.y + body.h || top + laid.height + 100.0 < body.y {
                    continue;
                }
                if !m.title.is_empty() && m.done() {
                    // Its title is what folds and unfolds it.
                    let r = if folded[n] { Rect { x, y: top, w: room, h: FOLDED } } else { Rect { x, y: top - 4.0, w: room, h: 24.0 } };
                    let over = hover == Some(Hit::Fold(n));
                    if folded[n] {
                        raise(window, &r, if over { L3 } else { L2 }, 6.0, 1.0);
                        let title = pen.fit(&m.title, Face::Plain, BODY, room - 24.0 - 16.0, window);
                        pen.text(&title, Face::Plain, x + 12.0, top + 7.0, BODY, col(TEXT, 1.0), window, cx);
                    }
                    chevron(window, x + room - if folded[n] { 14.0 } else { 6.0 }, r.y + r.h / 2.0, !folded[n], col(if over { TEXT } else { SOFT }, 1.0));
                    hits.push((r, Hit::Fold(n)));
                    if folded[n] {
                        continue;
                    }
                }
                let (mut x, mut top) = (x, top);
                if m.who == Who::You {
                    let wide = laid.frags.iter().map(|f| f.x + f.w).fold(0.0, f32::max) + 20.0;
                    let r = Rect { x: x + room - wide, y: top, w: wide, h: laid.height + 14.0 };
                    raise(window, &r, L3, 8.0, 1.0);
                    (x, top) = (r.x + 10.0, top + 7.0);
                }
                let reveal = if m.who == Who::You { usize::MAX } else { m.reveal as usize };
                for f in &laid.frags {
                    if f.tone != Tone::Faint && f.at >= reveal {
                        break;
                    }
                    let partial = f.tone != Tone::Faint && f.at + f.chars > reveal;
                    let text: SharedString = if partial { f.text.chars().take(reveal - f.at).collect::<String>().into() } else { f.text.clone() };
                    let (fx, fy) = (x + f.x, top + f.y);
                    if fy > body.y + body.h || fy + LINE < body.y {
                        continue;
                    }
                    let over = f.cite.as_ref().is_some_and(|c| matches!(&hover, Some(Hit::Cite { path, line }) if *path == c.0 && *line == c.1));
                    let (face, tint) = match f.tone {
                        Tone::Text => (Face::Plain, TEXT),
                        Tone::Strong => (Face::Strong, TEXT),
                        Tone::Code => (Face::Code, TEXT),
                        Tone::Cite => (Face::Plain, if over { TEXT } else { SOFT }),
                        Tone::Faint => (Face::Plain, SOFT),
                    };
                    pen.text(&text, face, fx, fy, if f.tone == Tone::Faint { SMALL } else { BODY }, col(tint, 1.0), window, cx);
                    if let Some((path, line)) = &f.cite {
                        fill(window, &Rect { x: fx, y: fy + LINE - 2.0, w: f.w, h: 1.0 }, col(if over { ACCENT } else { WIRE }, 1.0));
                        hits.push((Rect { x: fx, y: fy, w: f.w, h: LINE }, Hit::Cite { path: path.clone(), line: *line }));
                    }
                }
                if m.who == Who::You {
                    continue;
                }
                // Under the text: what is happening, or what it cost and, on the next line, what can be done with it.
                let y = top + laid.height + 4.0;
                let said = match m.state {
                    State::Writing => "Writing\u{2026}".to_string(),
                    State::Waiting => match m.steps.last() {
                        Some(step) => format!("Looking at {}\u{2026}", looked_at(std::slice::from_ref(step))),
                        None => "Thinking\u{2026}".to_string(),
                    },
                    State::Failed => continue,
                    State::Done | State::Stopped => {
                        let cost = if m.from_cache { "Kept from before, no tokens used".to_string() } else { format!("{} tokens", count(m.usage.total())) };
                        let looked = if m.steps.is_empty() { String::new() } else { format!(". Looked at {}", looked_at(&m.steps)) };
                        format!("{}{cost}{looked}", if m.state == State::Stopped { "Stopped. " } else { "" })
                    }
                };
                pen.text(&pen.fit(&said, Face::Plain, SMALL, room, window), Face::Plain, x, y, SMALL, col(SOFT, 1.0), window, cx);
                if m.done() {
                    let (mut x, y) = (x, y + 22.0);
                    let (map, sent) = can(m);
                    for (_, label, hit) in [(map, "Show on the map", Hit::Map(n)), (sent, "What was sent", Hit::Sent(n))].into_iter().filter(|b| b.0) {
                        x += press(pen, label, hit, (x, y), &hover, &mut hits, window, cx) + 8.0;
                    }
                }
            }
            scrollbar(window, &body, self.height, scroll);
        });
        // Only what is inside the part that shows can be clicked.
        hits.retain(|(r, _)| r.y + r.h > body.y && r.y < body.y + body.h);

        // The box to type in.
        raise(window, &box_rect, L2, 8.0, 1.0);
        if self.typing {
            ring(window, &box_rect, 8.0, 1.0);
        }
        let (tx, ty) = (box_rect.x + 14.0, box_rect.y + (BOX_H - LINE) / 2.0);
        if self.input.text.is_empty() {
            let hint = pen.fit(&self.hint, Face::Plain, BODY, box_rect.w - send_w - 32.0, window);
            pen.text(&hint, Face::Plain, tx, ty, BODY, col(SOFT, 1.0), window, cx);
        }
        let first = typed.len().saturating_sub(6);
        let mut caret = (tx, ty);
        for (i, range) in typed.iter().enumerate().skip(first) {
            let ly = ty + (i - first) as f32 * LINE;
            let line: SharedString = self.input.text[range.clone()].trim_end_matches('\n').to_string().into();
            pen.text(&line, Face::Plain, tx, ly, BODY, col(TEXT, 1.0), window, cx);
            if self.input.cursor >= range.start && (self.input.cursor < range.end || i + 1 == typed.len()) {
                let before: SharedString = self.input.text[range.start..self.input.cursor.min(range.end)].to_string().into();
                caret = (tx + pen.width(&before, Face::Plain, BODY, window), ly);
            }
        }
        if self.typing {
            fill(window, &Rect { x: caret.0, y: caret.1 + 1.0, w: 1.5, h: LINE - 3.0 }, col(ACCENT, 1.0));
        }
        hits.push((box_rect, Hit::Input));
        let send = Rect { x: box_rect.x + box_rect.w - 7.0 - send_w, y: box_rect.y + box_rect.h - 37.0, w: send_w, h: 30.0 };
        let act = if busy { Hit::Stop } else { Hit::Send };
        button(window, &send, hover.as_ref() == Some(&act), 1.0);
        pen.text(&if busy { "Stop" } else { "Send" }.into(), Face::Plain, send.x + 12.0, send.y + 6.0, BODY, col(TEXT, 1.0), window, cx);
        hits.push((send, act));

        let y = box_rect.y + box_h + 16.0;
        let spent = if self.total.requests == 0 {
            "Nothing sent yet".to_string()
        } else {
            let cap = self.cap.map(|c| format!(" of {}", count(c))).unwrap_or_default();
            format!("{}{cap} tokens this session", count(self.total.total()))
        };
        pen.text_to(&spent.into(), Face::Plain, box_rect.x + box_rect.w, y, SMALL, col(if over_cap { TEXT } else { SOFT }, 1.0), window, cx);
        if self.quiet() || busy {
            pen.text(&"Codex".into(), Face::Plain, box_rect.x, y, SMALL, col(SOFT, 1.0), window, cx);
        } else {
            press(pen, "New conversation", Hit::Fresh, (box_rect.x, y - 8.0), &hover, &mut hits, window, cx);
        }
        self.hits = hits;
    }

    fn intro_height(&self, pen: &Pen, guide: &Guide, room: f32, window: &mut Window) -> f32 {
        self.intro_rows(pen, guide, room, window).iter().map(|r| r.h).sum::<f32>() + 14.0
    }

    /// What there is over the conversation: where to start, the domains and,
    /// before anything has been asked, questions to ask.
    fn intro_rows(&self, pen: &Pen, guide: &Guide, room: f32, window: &mut Window) -> Vec<Row> {
        let mut rows = Vec::new();
        let head = |label: &str, again: Option<Act>| Row { h: if again.is_some() { 38.0 } else { 26.0 }, look: Kind::Head(again, self.sent_for(label).filter(|_| again.is_some())), lines: vec![label.to_string().into()], hit: None };
        let gap = || Row { h: 24.0, look: Kind::Gap, lines: Vec::new(), hit: None };
        let mut words = |text: &str, room: f32, most: usize| -> Vec<SharedString> { pen.wrap(&text.replace('`', ""), Face::Plain, BODY, room, window).into_iter().take(most).collect() };

        rows.push(head(START, guide.start.is_some().then_some(Act::SuggestStart).filter(|_| !guide.asking_start)));
        match &guide.start {
            _ if guide.asking_start => rows.push(Row { h: 24.0, look: Kind::Text, lines: vec!["Reading the map\u{2026}".into()], hit: None }),
            None => rows.push(Row { h: 42.0, look: Kind::Button, lines: vec!["Suggest where to start".into()], hit: Some(Hit::Act(Act::SuggestStart)) }),
            Some(start) => {
                let lines = words(&start.about, room, 6);
                rows.push(Row { h: lines.len() as f32 * LINE + 8.0, look: Kind::Text, lines, hit: None });
                for (i, lead) in start.leads.iter().enumerate() {
                    let mut lines: Vec<SharedString> = vec![lead.spot.name.clone().into()];
                    lines.extend(words(&lead.why, room - 20.0, 3));
                    rows.push(Row { h: lines.len() as f32 * LINE + 16.0, look: Kind::Lead(guide.lead == Some(i)), lines, hit: Some(Hit::Act(Act::Lead(i))) });
                }
            }
        }
        rows.push(gap());
        rows.push(head(DOMAINS, (!guide.domains.is_empty()).then_some(Act::SuggestDomains).filter(|_| !guide.asking_domains)));
        if guide.asking_domains {
            rows.push(Row { h: 24.0, look: Kind::Text, lines: vec!["Sorting the map\u{2026}".into()], hit: None });
        } else if guide.domains.is_empty() {
            rows.push(Row { h: 42.0, look: Kind::Button, lines: vec!["Group the map into domains".into()], hit: Some(Hit::Act(Act::SuggestDomains)) });
        }
        for (d, domain) in guide.domains.iter().enumerate().filter(|_| !guide.asking_domains) {
            let on = guide.domain == Some(d);
            let mut lines: Vec<SharedString> = vec![domain.name.clone().into()];
            if on {
                lines.extend(words(&domain.about, room - 20.0, 4));
            }
            rows.push(Row { h: lines.len() as f32 * LINE + if on { 16.0 } else { 12.0 }, look: Kind::Lead(on), lines, hit: Some(Hit::Act(Act::Domain(d))) });
            if on {
                for (p, part) in domain.parts.iter().enumerate() {
                    rows.push(Row { h: 28.0, look: Kind::Part, lines: vec![part.clone().into()], hit: Some(Hit::Act(Act::Part(d, p))) });
                }
            }
        }
        rows.push(gap());
        if self.quiet() && !self.suggestions.is_empty() {
            rows.push(head("Ask", None));
            for (n, s) in self.suggestions.iter().enumerate() {
                let lines = words(s, room - 20.0, 3);
                rows.push(Row { h: lines.len() as f32 * LINE + 22.0, look: Kind::Button, lines, hit: Some(Hit::Suggest(n)) });
            }
        }
        rows
    }

    #[allow(clippy::too_many_arguments)]
    fn intro(&self, pen: &Pen, guide: &Guide, x: f32, top: f32, room: f32, over: Option<(&Option<Hit>, &mut Vec<(Rect, Hit)>)>, window: &mut Window, cx: &mut App) {
        let Some((hover, hits)) = over else { return };
        let mut y = top + 14.0;
        for row in self.intro_rows(pen, guide, room, window) {
            let r = Rect { x, y, w: room, h: row.h };
            let over = row.hit.is_some() && *hover == row.hit;
            y += row.h;
            match &row.look {
                Kind::Gap => {}
                Kind::Head(again, sent) => {
                    let mid = if again.is_some() { 7.0 } else { 0.0 };
                    pen.text(&row.lines[0], Face::Plain, x, r.y + mid, SMALL, col(SOFT, 1.0), window, cx);
                    let mut right = x + room;
                    for (label, hit) in [("Suggest again", again.map(Hit::Act)), ("What was sent", sent.map(Hit::Sent))] {
                        let Some(hit) = hit else { continue };
                        right -= pen.width(&label.into(), Face::Plain, BODY, window) + 24.0;
                        press(pen, label, hit, (right, r.y), hover, hits, window, cx);
                        right -= 8.0;
                    }
                }
                Kind::Text => {
                    for (i, line) in row.lines.iter().enumerate() {
                        pen.text(line, Face::Plain, x, r.y + i as f32 * LINE, BODY, col(TEXT, 1.0), window, cx);
                    }
                }
                Kind::Button => {
                    button(window, &Rect { h: r.h - 8.0, ..r }, over, 1.0);
                    for (i, line) in row.lines.iter().enumerate() {
                        pen.text(line, Face::Plain, x + 12.0, r.y + 8.0 + i as f32 * LINE, BODY, col(TEXT, 1.0), window, cx);
                    }
                }
                Kind::Lead(on) => {
                    let at = Rect { x: x - 10.0, w: room + 20.0, ..r };
                    if *on {
                        raise(window, &at, L3, 4.0, 1.0);
                    } else if over {
                        round(window, &at, 4.0, col(L2, 1.0));
                    }
                    for (i, line) in row.lines.iter().enumerate() {
                        let (face, tint) = if i == 0 { (Face::Strong, TEXT) } else { (Face::Plain, SOFT) };
                        let line = if i == 0 { pen.fit(line, face, BODY, room - 16.0, window) } else { line.clone() };
                        pen.text(&line, face, x, r.y + 7.0 + i as f32 * LINE, BODY, col(tint, 1.0), window, cx);
                    }
                    let (mx, my) = (r.x + room - 4.0, r.y + 16.0);
                    strokes(window, 1.3, &[&[(mx - 2.0, my - 3.5), (mx + 1.5, my), (mx - 2.0, my + 3.5)]], col(SOFT, 1.0));
                }
                Kind::Part => {
                    if over {
                        round(window, &Rect { x: x - 10.0, w: room + 20.0, ..r }, 4.0, col(L2, 1.0));
                    }
                    let line = pen.fit_end(&row.lines[0], Face::Plain, BODY, room - 12.0, window);
                    pen.text(&line, Face::Plain, x + 12.0, r.y + 5.0, BODY, col(TEXT, 1.0), window, cx);
                }
            }
            if let Some(hit) = row.hit {
                hits.push((r, hit));
            }
        }
    }

    /// The column as text, for a script.
    pub fn describe(&self) -> Vec<String> {
        let mut out = vec![format!(
            "chat: typing={} busy={} | {} messages, {} from before | session {} in ({} cached) {} out over {} requests | model {}",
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

/// One thing over the conversation.
struct Row {
    h: f32,
    look: Kind,
    lines: Vec<SharedString>,
    hit: Option<Hit>,
}

enum Kind {
    Gap,
    /// A heading, with what asks for its list again and the message it came in.
    Head(Option<Act>, Option<usize>),
    Text,
    Button,
    /// A name and what is said of it, and whether it is the one chosen.
    Lead(bool),
    Part,
}

/// A button, as wide as what is on it. Returns how wide that is.
#[allow(clippy::too_many_arguments)]
fn press(pen: &Pen, label: &str, hit: Hit, at: (f32, f32), hover: &Option<Hit>, hits: &mut Vec<(Rect, Hit)>, window: &mut Window, cx: &mut App) -> f32 {
    let label: SharedString = label.to_string().into();
    let r = Rect { x: at.0, y: at.1, w: pen.width(&label, Face::Plain, BODY, window) + 24.0, h: BUTTON_H };
    button(window, &r, hover.as_ref() == Some(&hit), 1.0);
    pen.text(&label, Face::Plain, r.x + 12.0, r.y + 6.0, BODY, col(TEXT, 1.0), window, cx);
    hits.push((r, hit));
    r.w
}

/// What can be done with an answer: show its places on the map, and what was sent for it.
fn can(m: &Msg) -> (bool, bool) {
    (!m.places.is_empty() || !broker::cites(&m.text).is_empty(), m.sent.is_some())
}

/// What the model looked at, by name: each step is what it did and to what.
fn looked_at(steps: &[SharedString]) -> String {
    const NAMED: usize = 2;
    let mut names: Vec<&str> = Vec::new();
    for name in steps.iter().filter_map(|s| s.split_once(' ')).flat_map(|(_, of)| of.split(", ")).map(|n| n.rsplit('/').next().unwrap_or(n).trim()) {
        if !name.is_empty() && !names.contains(&name) {
            names.push(name);
        }
    }
    let more = names.len().saturating_sub(NAMED);
    names.truncate(NAMED);
    match (names.is_empty(), more) {
        (true, _) => "the code".into(),
        (_, 0) => names.join(" and "),
        _ => format!("{} and {more} more", names.join(", ")),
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
            if c != '\n' && pen.width(&text[line_start..i].to_string().into(), Face::Plain, BODY, window) > room {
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

/// What is shown of a message. A reply that is a list for the app to read is
/// drawn where it belongs, so here it only says that it came: unless it could
/// not be read, when what it says is all there is.
fn listed(m: &Msg) -> &str {
    if !m.placed {
        return &m.text;
    }
    match m.title.as_ref() {
        "Timeline" => "Read the history. It is in the timeline.",
        _ => &m.text,
    }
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
        let title = pen.fit(&m.title, Face::Plain, SMALL, width - 24.0, window);
        faint(&title, y, &mut frags, window);
        y += 19.0;
    }
    let width_of = |text: &str, tone: Tone, window: &mut Window| -> f32 {
        let (face, size) = match tone {
            Tone::Code => (Face::Code, BODY),
            Tone::Strong => (Face::Strong, BODY),
            _ => (Face::Plain, BODY),
        };
        pen.width(&text.to_string().into(), face, size, window)
    };
    let mut blank = false;
    let mut any = false;
    let mut fenced = false;
    let step = width_of("m", Tone::Code, window);
    let shown = listed(m);
    for raw in shown.lines() {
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
            let text = pen.fit(trimmed, Face::Code, BODY, width - x, window);
            frags.push(Frag { x, y, w: 0.0, text, tone: Tone::Code, cite: None, at: at + lead, chars: trimmed.chars().count() });
            y += LINE;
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

    #[test]
    fn what_was_written_about_one_thing_folds_once_something_follows() {
        let mut chat = Chat::default();
        let done = |chat: &mut Chat, ask: u64| {
            chat.on_event(Event::Done { ask, text: "It is so.".into(), sent: Sent::default(), from_cache: false, stopped: false });
        };
        let tour = chat.requested("Tour");
        assert!(!chat.folded(0));
        done(&mut chat, tour);
        assert!(!chat.folded(0));
        // The lists at the top are no part of it, and do not count as following.
        let start = chat.requested(START);
        assert!(chat.msgs[1].aside() && !chat.folded(0));
        done(&mut chat, start);
        assert!(!chat.msgs[1].aside(), "what could not be read is shown");
        chat.placed(start);
        assert!(chat.msgs[1].aside());
        let answer = chat.asked("Why?");
        done(&mut chat, answer);
        assert!(chat.folded(0) && !chat.folded(3));
        chat.fold(0);
        assert!(!chat.folded(0));
        chat.fold(0);
        assert!(chat.folded(0));
        // Found folded the next time, the last of them too.
        let mut next = Chat::default();
        let tour = chat.requested("Walkthrough");
        done(&mut chat, tour);
        next.restore(&chat.kept());
        assert!(next.folded(next.msgs.len() - 1));
    }

    #[test]
    fn what_was_looked_at_is_said_by_name() {
        let steps = |of: &[&str]| of.iter().map(|s| SharedString::from(s.to_string())).collect::<Vec<_>>();
        assert_eq!(looked_at(&steps(&["trace main"])), "main");
        assert_eq!(looked_at(&steps(&["trace main", "read main, src/query.rs:3-9"])), "main and query.rs:3-9");
        assert_eq!(looked_at(&steps(&["search a, b", "outline src/c.rs, d.rs"])), "a, b and 2 more");
        assert_eq!(looked_at(&steps(&["map"])), "the code");
    }
}
