//! The Ask panel. It talks about one thing at a time: something on the map,
//! or the repository as a whole. At the top is what that is, then what it is
//! for, then what has been asked about it and answered, each question under
//! the last. What was said of other things is kept, each under its own name.
//!
//! Nothing here talks to the model itself: the window passes events in and
//! takes requests out.

use std::collections::HashMap;
use std::ops::Range;
use std::time::{Duration, Instant};

use gpui::{App, SharedString, Window};
use recon_ai::{Event, Sent, Usage, broker};
use recon_core::query::Place;

use crate::geom::{self, Rect};
use crate::guide::{Act, Guide};
use crate::pen::{BODY, Face, Pen, SMALL, TITLE};
use crate::prose::{self, LINE, Laid};
use crate::surface::{self, BUTTON_H, Curve, button, chevron, clipped, curves, dot, fill, raise, ring, round, rule, scrollbar, shadow, strokes};
use crate::theme::*;

/// Beside what is read.
const PAD: f32 = 20.0;
/// What is being talked about, over the part that scrolls.
const TITLE_H: f32 = 70.0;
/// The box to type in, with nothing or one line in it.
const BOX_H: f32 = 44.0;
/// Over that box and under it, and beside it.
const FOOT: (f32, f32) = (13.0, 16.0);
const FOOT_X: f32 = 16.0;
/// The line over the box when something else is selected on the map.
const NOTICE_H: f32 = BUTTON_H + 10.0;
/// The line under an answer that says what it cost.
const UNDER_H: f32 = 28.0;
/// Something shown elsewhere, folded to its title.
const FOLDED: f32 = 34.0;
/// Between the end of one answer and the next question.
const GAP: f32 = 20.0;
/// The list of what was asked about before.
const MENU_W: f32 = 320.0;
const MENU_ROW: f32 = 34.0;
const MENU_FOOT: f32 = 46.0;
/// Characters a second at which an answer is written out, at the least.
const PACE: f32 = 90.0;

/// What a click in the panel asks for.
#[derive(Clone, Debug, PartialEq)]
pub enum Hit {
    /// A place an answer cites.
    Cite { path: String, line: u32 },
    /// Show what was sent for a message.
    Sent(usize),
    /// Play the places a message points at, or cites, on the map.
    Map(usize),
    /// Ask one of the questions that are offered.
    Suggest(usize),
    /// Something that moves the canvas: go to a place to start at, or a domain.
    Act(Act),
    /// Ask what the thing being talked about is for.
    Explain,
    /// Ask again what could not be answered.
    Again(usize),
    /// Talk about something that was asked about before, by its key.
    Turn(String),
    /// Talk about what is selected on the map.
    Switch,
    Input,
    Send,
    Stop,
    /// Unfold a tour or a walkthrough, or fold it up again.
    Fold(usize),
    /// Forget everything that was asked and answered.
    Clear,
    Settings,
    /// The list of what was asked before, where there is nothing to press.
    List,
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
pub enum What {
    Question,
    Answer,
    /// What the thing being talked about is for.
    Card,
    /// Where to start, or the domains: shown at the top of the repository's page.
    List,
    /// Shown elsewhere: a tour, a walkthrough, the timeline, what a change comes to.
    Report,
}

/// What kind of thing is being talked about.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum About {
    #[default]
    Project,
    /// A package or a directory.
    Group,
    File,
    Type,
    Function,
    /// A constant and the like.
    Value,
    /// It is no longer in the code.
    Gone,
}

/// What a conversation is about.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct Subject {
    /// Its key on the map. Empty for the whole repository.
    pub key: String,
    pub name: String,
    /// Where it is, in a few words.
    pub place: String,
    /// A symbol's first line.
    pub line: u32,
    pub about: About,
}

impl Subject {
    /// The file it is, or is in.
    pub fn file(&self) -> Option<&str> {
        match self.key.split_once('#') {
            Some((path, _)) => Some(path),
            None => (self.about == About::File).then_some(self.key.as_str()),
        }
    }

    /// Questions to go on from, once it is known what it is for.
    fn tips(&self) -> &'static [&'static str] {
        match self.about {
            About::Function => &["Which lines matter most?", "Why is it written this way?", "What would break if it changed?"],
            About::Type => &["What are its main parts?", "Where is it made and used?", "What would break if it changed?"],
            About::Value => &["What uses it?", "What would break if it changed?"],
            About::Group | About::File => &["What are its main parts?", "What uses it most?", "What should be read first?"],
            About::Project | About::Gone => &[],
        }
    }

    /// Where it is, in a word or two, for a list.
    fn near(&self) -> &str {
        if self.key.is_empty() {
            return "the whole project";
        }
        let end = [" in ", ", "].iter().filter_map(|s| self.place.find(s)).min();
        &self.place[..end.unwrap_or(self.place.len())]
    }
}

pub struct Msg {
    pub ask: u64,
    pub what: What,
    /// The key of what it is about.
    pub about: String,
    /// What a list or a report is called.
    pub title: SharedString,
    pub text: String,
    pub state: State,
    /// What the model looked up, as it did.
    pub steps: Vec<SharedString>,
    pub usage: Usage,
    pub from_cache: bool,
    /// A list for the app, which could be read and is drawn where it belongs.
    pub placed: bool,
    /// What the thing is for, from before its code changed.
    pub stale: bool,
    pub sent: Option<Sent>,
    /// Places the model pointed at.
    pub places: Vec<Place>,
    /// Unfolded by the reader.
    open: bool,
    /// How many characters have been written out so far.
    reveal: f32,
    laid: Option<Laid>,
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
    pub fn pending(&self) -> bool {
        matches!(self.state, State::Waiting | State::Writing)
    }

    /// What was asked for is a list at the top of the page, which says itself
    /// how it is coming on. It is no part of the conversation unless it failed.
    fn aside(&self) -> bool {
        self.what == What::List && (self.placed || self.pending())
    }

    /// Only its title shows. What it says is shown elsewhere, so it is
    /// unfolded only when asked for, or when nothing came of it.
    fn folded(&self) -> bool {
        self.what == What::Report && self.state != State::Failed && !self.open
    }

    /// There is something to show for it on the map.
    fn on_map(&self) -> bool {
        self.what == What::Answer && (!self.places.is_empty() || !broker::cites(&self.text).is_empty())
    }

    /// What is under it, and how much room that takes.
    fn under(&self) -> f32 {
        match self.state {
            _ if self.what == What::Question => 0.0,
            State::Waiting => 22.0,
            State::Writing => 26.0,
            State::Done | State::Stopped => 2.0 + UNDER_H,
            State::Failed => 0.0,
        }
    }
}

/// What the lists at the top of the repository's page are called.
pub const START: &str = "Start here";
pub const DOMAINS: &str = "Domains";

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
    /// What is being talked about, and everything that has been.
    pub subject: Subject,
    known: Vec<Subject>,
    pub input: Input,
    /// The box to type in has the keyboard.
    pub typing: bool,
    /// What that box says while it is empty.
    pub hint: String,
    /// What is selected on the map, if that is something else.
    pub selected: Option<String>,
    scroll: f32,
    /// How far down each of the others was left.
    scrolls: HashMap<String, f32>,
    /// Keep the last question in view, with as much of its answer as there is room for.
    follow: bool,
    /// Still on the way there.
    gliding: bool,
    /// Since the last frame.
    dt: f32,
    height: f32,
    hits: Vec<(Rect, Hit)>,
    hover: Option<Hit>,
    /// Where the typing box was drawn, for the input method's candidate window.
    pub input_rect: Rect,
    /// The list of what was asked about before is up.
    pub listing: bool,
    list_rect: Rect,
    list_scroll: f32,
    /// "Clear all" has been pressed once.
    sure: bool,
    pub total: Usage,
    /// A limit on the session's tokens, if the user set one.
    pub cap: Option<i64>,
    pub model: SharedString,
    /// Questions to ask about the whole repository.
    pub suggestions: Vec<SharedString>,
    next_ask: u64,
    last_tick: Instant,
    /// How many of the messages are from an earlier launch.
    restored: usize,
}

/// How many messages are kept between launches, for all there is together.
const KEPT: usize = 160;

impl Default for Chat {
    fn default() -> Self {
        Chat {
            msgs: Vec::new(),
            subject: Subject::default(),
            known: Vec::new(),
            input: Input::default(),
            typing: false,
            hint: String::new(),
            selected: None,
            scroll: 0.0,
            scrolls: HashMap::new(),
            follow: false,
            gliding: false,
            dt: 0.0,
            height: 0.0,
            hits: Vec::new(),
            hover: None,
            input_rect: Rect::default(),
            listing: false,
            list_rect: Rect::default(),
            list_scroll: 0.0,
            sure: false,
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
        self.msgs.iter().any(Msg::pending)
    }

    /// Nothing is being waited for, written out or moved.
    pub fn settled(&self) -> bool {
        !self.busy() && !self.animating()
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
        self.gliding || self.msgs.iter().any(|m| m.what != What::Question && (m.reveal as usize) < m.text.chars().count())
    }

    // ---- what is being talked about --------------------------------------------------

    /// Takes note of something that can be talked about, or of what is known of it now.
    pub fn know(&mut self, subject: &Subject) {
        if self.subject.key == subject.key {
            self.subject = subject.clone();
        }
        match self.known.iter_mut().find(|s| s.key == subject.key) {
            Some(known) => *known = subject.clone(),
            None => self.known.push(subject.clone()),
        }
    }

    /// The keys of everything that can be gone back to.
    pub fn keys(&self) -> Vec<String> {
        self.known.iter().map(|s| s.key.clone()).filter(|k| !k.is_empty()).collect()
    }

    pub fn known(&self, key: &str) -> Option<&Subject> {
        self.known.iter().find(|s| s.key == key)
    }

    /// Turns to something else. What was being talked about is left as it is.
    pub fn turn_to(&mut self, subject: Subject) {
        self.know(&subject);
        (self.listing, self.sure) = (false, false);
        if subject.key == self.subject.key {
            return;
        }
        self.scrolls.insert(std::mem::take(&mut self.subject.key), self.scroll);
        self.scroll = self.scrolls.get(&subject.key).copied().unwrap_or(0.0);
        (self.follow, self.gliding) = (false, false);
        self.hits.clear();
        self.hover = None;
        self.subject = subject;
    }

    fn here(&self) -> impl Iterator<Item = (usize, &Msg)> {
        self.msgs.iter().enumerate().filter(|(_, m)| m.about == self.subject.key)
    }

    /// Nothing has been said about the thing being talked about, so there is
    /// nothing to lose sight of by turning to another.
    pub fn blank(&self) -> bool {
        !self.subject.key.is_empty() && self.here().next().is_none() && self.input.text.is_empty()
    }

    /// A question has been asked about the thing being talked about.
    pub fn asked_here(&self) -> bool {
        self.here().any(|(_, m)| m.what == What::Question)
    }

    /// What was said that something is for.
    pub fn card(&self, key: &str) -> Option<&Msg> {
        self.msgs.iter().rev().find(|m| m.what == What::Card && m.about == key)
    }

    /// Whether it has been said what something is for, or is being said, so
    /// that there is no need to ask.
    pub fn explained(&self, key: &str) -> bool {
        self.card(key).is_some_and(|m| m.pending() || (m.state == State::Done && !m.stale))
    }

    /// Everything that has been asked about, the last first, but for the
    /// whole repository, which is always there and comes before the rest.
    fn before(&self) -> Vec<(&Subject, String)> {
        let mut keys: Vec<&str> = vec![""];
        for key in self.msgs.iter().rev().map(|m| m.about.as_str()) {
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
        keys.into_iter()
            .filter_map(|key| self.known(key))
            .map(|s| {
                let near = s.near().to_string();
                (s, match self.msgs.iter().filter(|m| m.about == s.key && m.what == What::Question).count() {
                    0 => near,
                    1 => format!("{near}, 1 question"),
                    n => format!("{near}, {n} questions"),
                })
            })
            .collect()
    }

    /// There is more to go back to than what is open.
    pub fn has_before(&self) -> bool {
        self.total.requests > 0 || !self.msgs.is_empty()
    }

    pub fn list(&mut self, up: bool) {
        (self.listing, self.sure, self.list_scroll) = (up, false, 0.0);
    }

    pub fn on_list(&self, x: f32, y: f32) -> bool {
        self.listing && self.list_rect.contains(x, y)
    }

    // ---- what is said ----------------------------------------------------------------

    fn push(&mut self, about: &str, what: What, title: &str, text: String, state: State) -> u64 {
        let ask = self.next_ask;
        if what != What::Question {
            self.next_ask += 1;
        }
        self.msgs.push(Msg {
            ask,
            what,
            about: about.to_string(),
            title: title.to_string().into(),
            text,
            state,
            steps: Vec::new(),
            usage: Usage::default(),
            from_cache: false,
            placed: false,
            stale: false,
            sent: None,
            places: Vec::new(),
            open: false,
            reveal: 0.0,
            laid: None,
        });
        ask
    }

    /// Adds a question about the thing being talked about, and the answer
    /// that is waited for. Returns the number every event about the answer
    /// will carry.
    pub fn asked(&mut self, question: &str) -> u64 {
        let about = self.subject.key.clone();
        self.push(&about, What::Question, "", question.to_string(), State::Done);
        self.follow = true;
        self.push(&about, What::Answer, "", String::new(), State::Waiting)
    }

    /// Adds what the thing being talked about is for, which is waited for, in
    /// place of what was said of it before.
    pub fn explaining(&mut self) -> u64 {
        let about = self.subject.key.clone();
        self.msgs.retain(|m| m.what != What::Card || m.about != about);
        self.scroll = 0.0;
        self.push(&about, What::Card, "", String::new(), State::Waiting)
    }

    /// Adds a list, or something that is shown elsewhere, that is waited for.
    pub fn requested(&mut self, about: &str, title: &str) -> u64 {
        let list = matches!(title, START | DOMAINS);
        if list {
            self.msgs.retain(|m| m.title.as_ref() != title);
        }
        if about == self.subject.key {
            self.follow = !list;
        }
        self.push(about, if list { What::List } else { What::Report }, title, String::new(), State::Waiting)
    }

    /// Puts in what something is for as it was said before, if it is not there.
    pub fn recalled(&mut self, key: &str, text: &str) {
        if self.card(key).is_none() {
            self.push(key, What::Card, "", text.to_string(), State::Done);
            let msg = self.msgs.last_mut().expect("just pushed");
            (msg.from_cache, msg.reveal) = (true, f32::MAX);
        }
    }

    /// What was said that something is for is known to be good for the code as
    /// it is now, or not to be.
    pub fn checked(&mut self, key: &str, good: bool) {
        if let Some(m) = self.msgs.iter_mut().find(|m| m.what == What::Card && m.about == key && m.state == State::Done) {
            m.stale = !good;
        }
    }

    /// Takes away a message that came to nothing, with the question it was
    /// to answer. Returns that question.
    pub fn take_back(&mut self, n: usize) -> Option<String> {
        if n >= self.msgs.len() || self.msgs[n].pending() {
            return None;
        }
        self.msgs.remove(n);
        let q = n.checked_sub(1).filter(|&q| self.msgs[q].what == What::Question)?;
        Some(self.msgs.remove(q).text)
    }

    pub fn fold(&mut self, n: usize) {
        if let Some(m) = self.msgs.get_mut(n) {
            m.open = !m.open;
            self.follow = false;
        }
    }

    /// Forgets everything and turns to the whole repository. The first press
    /// only asks whether that is meant. True if it was.
    pub fn clear(&mut self) -> bool {
        if !std::mem::replace(&mut self.sure, true) {
            return false;
        }
        let whole = self.known("").cloned().unwrap_or_default();
        self.msgs.clear();
        self.scrolls.clear();
        self.turn_to(whole.clone());
        self.known = vec![whole];
        self.scroll = 0.0;
        self.restored = 0;
        true
    }

    // ---- between launches ------------------------------------------------------------

    /// What is kept between launches: what was asked and what was answered,
    /// what each was about and what it cost. What was sent for each is not
    /// kept; it can be long, and it was shown at the time.
    pub fn kept(&self) -> serde_json::Value {
        let settled: Vec<&Msg> = self.msgs.iter().filter(|m| matches!(m.state, State::Done | State::Stopped) && !m.text.trim().is_empty()).collect();
        let settled = &settled[settled.len().saturating_sub(KEPT)..];
        let msgs: Vec<serde_json::Value> = settled
            .iter()
            .map(|m| {
                serde_json::json!({
                    "what": match m.what { What::Question => "question", What::Answer => "answer", What::Card => "card", What::List => "list", What::Report => "report" },
                    "about": m.about,
                    "title": m.title.to_string(),
                    "placed": m.placed,
                    "stale": m.stale,
                    "text": m.text,
                    "stopped": m.state == State::Stopped,
                    "steps": m.steps.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
                    "usage": [m.usage.input, m.usage.cached, m.usage.output, m.usage.requests as i64],
                    "from_cache": m.from_cache,
                })
            })
            .collect();
        let subjects: Vec<serde_json::Value> =
            self.known.iter().filter(|s| settled.iter().any(|m| m.about == s.key)).map(|s| serde_json::json!({ "key": s.key, "name": s.name, "place": s.place, "line": s.line })).collect();
        serde_json::json!({ "version": 2, "subjects": subjects, "messages": msgs })
    }

    /// Puts back what was kept by [`Chat::kept`]. Returns how many messages
    /// came back. The first version kept one conversation about everything;
    /// `cards` is what each thing on the map was said to be for, by its key,
    /// which tells what the explanations in it were about.
    pub fn restore(&mut self, v: &serde_json::Value, cards: &std::collections::BTreeMap<String, String>) -> usize {
        let Some(msgs) = v["messages"].as_array().filter(|_| v["version"] == 1 || v["version"] == 2) else { return 0 };
        let text = |v: &serde_json::Value| v.as_str().unwrap_or("").to_string();
        for s in v["subjects"].as_array().into_iter().flatten() {
            self.know(&Subject { key: text(&s["key"]), name: text(&s["name"]), place: text(&s["place"]), line: s["line"].as_u64().unwrap_or(0) as u32, about: About::Gone });
        }
        // In the first version, what was asked right after something was
        // explained was about that.
        let mut about = String::new();
        for m in msgs {
            let (said, title) = (text(&m["text"]), text(&m["title"]));
            if said.trim().is_empty() {
                continue;
            }
            let what = match m["what"].as_str() {
                Some("question") => What::Question,
                Some("answer") => What::Answer,
                Some("card") => What::Card,
                Some("list") => What::List,
                Some(_) => What::Report,
                None if m["you"] == true => What::Question,
                None if title.is_empty() => What::Answer,
                None if matches!(title.as_str(), START | DOMAINS) => What::List,
                None => match explained(&title, &said, cards) {
                    Some(subject) => {
                        about = subject.key.clone();
                        self.know(&subject);
                        What::Card
                    }
                    None => What::Report,
                },
            };
            if v["version"] == 1 && matches!(what, What::List | What::Report) {
                about.clear();
            } else if v["version"] == 2 {
                about = text(&m["about"]);
            }
            // Explained twice, it is what was said last that counts.
            if what == What::Card {
                self.msgs.retain(|m| m.what != What::Card || m.about != about);
            }
            let state = if m["stopped"].as_bool().unwrap_or(false) { State::Stopped } else { State::Done };
            let about = about.clone();
            self.push(&about, what, &title, said, state);
            let msg = self.msgs.last_mut().expect("just pushed");
            msg.steps = m["steps"].as_array().map(|a| a.iter().filter_map(|s| s.as_str()).map(|s| s.to_string().into()).collect()).unwrap_or_default();
            let n = |i: usize| m["usage"][i].as_i64().unwrap_or(0);
            msg.usage = Usage { input: n(0), cached: n(1), output: n(2), requests: n(3) as u32 };
            msg.from_cache = m["from_cache"].as_bool().unwrap_or(false);
            // Written out already, the last time.
            msg.reveal = f32::MAX;
            msg.placed = m["placed"].as_bool().unwrap_or(false);
            // What is no longer kept with the map was dropped for being out of date.
            msg.stale = m["stale"].as_bool().unwrap_or(what == What::Card && cards.get(&about) != Some(&msg.text));
        }
        self.restored = self.msgs.len();
        self.restored
    }

    /// The questions asked and their answers, oldest first, by the key of
    /// what they were about: what a new thread's recap is made from.
    pub fn turns(&self) -> HashMap<String, Vec<recon_ai::Turn>> {
        let mut out: HashMap<String, Vec<recon_ai::Turn>> = HashMap::new();
        let mut asked: HashMap<&str, &str> = HashMap::new();
        for m in &self.msgs {
            match m.what {
                What::Question => _ = asked.insert(&m.about, &m.text),
                What::Answer if matches!(m.state, State::Done | State::Stopped) => {
                    if let Some(q) = asked.remove(m.about.as_str()) {
                        out.entry(m.about.clone()).or_default().push(recon_ai::Turn { question: q.to_string(), answer: m.text.clone() });
                    }
                }
                _ => {}
            }
        }
        out
    }

    /// What a question asked now is about, as the model is told it. `start`
    /// is what has been said of the repository as a whole.
    pub fn topic(&self, start: &str) -> recon_ai::Topic {
        let s = &self.subject;
        let name = match (s.key.as_str(), s.key.split_once('#')) {
            ("", _) => String::new(),
            (_, Some((path, _))) => format!("`{}` ({path}:{})", s.name, s.line),
            (path, None) => format!("`{path}`"),
        };
        let told = if s.key.is_empty() { start } else { self.card(&s.key).filter(|m| m.state == State::Done).map_or("", |m| &m.text) };
        recon_ai::Topic { key: s.key.clone(), name, told: told.to_string() }
    }

    // ---- what the model sends --------------------------------------------------------

    fn msg(&mut self, ask: u64) -> Option<&mut Msg> {
        self.msgs.iter_mut().rev().find(|m| m.ask == ask && m.what != What::Question)
    }

    /// The key of what a request was about.
    pub fn about(&self, ask: u64) -> Option<String> {
        self.msgs.iter().rev().find(|m| m.ask == ask && m.what != What::Question).map(|m| m.about.clone())
    }

    /// Says that a reply was read as the list it was to be.
    pub fn placed(&mut self, ask: u64) {
        if let Some(m) = self.msg(ask) {
            (m.placed, m.laid) = (true, None);
        }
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
                let at = self.msgs.iter().rposition(|m| m.ask == ask && m.what != What::Question)?;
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
        (self.last_tick, self.dt) = (now, dt);
        for m in self.msgs.iter_mut().filter(|m| m.what != What::Question) {
            let all = m.text.chars().count() as f32;
            if m.reveal < all {
                // Faster the further behind, so a burst is caught up within about a third of a second.
                let rate = PACE.max((all - m.reveal) * 3.0);
                m.reveal = (m.reveal + rate * dt).min(all);
            }
        }
    }

    // ---- the pointer -----------------------------------------------------------------

    pub fn scroll_by(&mut self, rect: &Rect, x: f32, y: f32, dy: f32) {
        if self.on_list(x, y) {
            // How far it goes is known where it is drawn.
            self.list_scroll = (self.list_scroll - dy).max(0.0);
            return;
        }
        let most = (self.height - self.body(rect).h).max(0.0);
        self.scroll = (self.scroll - dy).clamp(0.0, most);
        // From here on it stays where the reader puts it.
        (self.follow, self.gliding) = (false, false);
    }

    /// The part of the panel between what is being talked about and the box to type in.
    fn body(&self, rect: &Rect) -> Rect {
        let foot = FOOT.0 + self.input_rect.h.max(BOX_H) + FOOT.1 + if self.selected.is_some() { NOTICE_H } else { 0.0 };
        Rect { y: rect.y + TITLE_H, h: (rect.h - TITLE_H - foot).max(0.0), ..*rect }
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

    // ---- drawing ---------------------------------------------------------------------

    /// Draws the panel in `rect`.
    pub fn paint(&mut self, pen: &Pen, guide: &Guide, rect: &Rect, window: &mut Window, cx: &mut App) {
        let room = rect.w - PAD * 2.0;
        // The typing box is measured first: what is read gets what is left.
        let typed = input_lines(&self.input.text, pen, rect.w - FOOT_X * 2.0 - 14.0 - BUTTON_H - 18.0, window);
        let box_h = (typed.len().clamp(1, 6) as f32) * LINE + BOX_H - LINE;
        self.input_rect = Rect { x: rect.x + FOOT_X, y: rect.y + rect.h - box_h - FOOT.1, w: rect.w - FOOT_X * 2.0, h: box_h };
        let body = self.body(rect);

        for m in self.msgs.iter_mut().filter(|m| m.about == self.subject.key) {
            let (width, len) = (if m.what == What::Question { room - 28.0 } else { room }, m.text.len());
            if m.laid.as_ref().is_none_or(|l| l.width != width || l.len != len) {
                m.laid = Some(prose::lay(&m.text, m.state == State::Writing, m.what == What::Question, self.subject.file(), pen, width, window));
            }
        }
        let page = self.page(pen, guide, room, window);
        self.height = page.last().map_or(0.0, |b| b.y + b.h) + PAD;
        let most = (self.height - body.h).max(0.0);
        let mut want = self.scroll.clamp(0.0, most);
        if self.follow {
            // The last thing asked never leaves by the top, however long the answer is.
            let last = page.iter().rev().find(|b| matches!(b.piece, Piece::Asked(_) | Piece::Folded(_))).map_or(0.0, |b| (b.y - 4.0).max(0.0));
            want = most.min(last);
        }
        if geom::moving(Duration::from_millis(1)).is_zero() || (want - self.scroll).abs() < 0.5 || !self.follow {
            (self.scroll, self.gliding) = (want, false);
        } else {
            self.scroll += (want - self.scroll) * (1.0 - (-14.0 * self.dt).exp());
            self.gliding = true;
        }

        let mut ink = Ink { pen, hover: self.hover.clone(), hits: Vec::new() };
        let x = rect.x + PAD;
        clipped(window, &body, |window| {
            for block in &page {
                let top = body.y + block.y - self.scroll;
                if top <= body.y + body.h && top + block.h >= body.y {
                    self.piece(&block.piece, &mut ink, &Rect { x, y: top, w: room, h: block.h }, &body, window, cx);
                }
            }
            scrollbar(window, &body, self.height, self.scroll);
        });
        // Only what is inside the part that shows can be pressed.
        ink.hits.retain(|(r, _)| r.y + r.h > body.y && r.y < body.y + body.h);

        // What is being talked about, over all of that.
        let name = pen.fit(&self.subject.name, Face::Strong, TITLE, room, window);
        pen.text(&name, Face::Strong, x, rect.y + 18.0, TITLE, col(TEXT, 1.0), window, cx);
        let place = if self.subject.about == About::Gone { "No longer in the code" } else { &self.subject.place };
        pen.text(&pen.fit(place, Face::Plain, SMALL, room, window), Face::Plain, x, rect.y + 40.0, SMALL, col(SOFT, 1.0), window, cx);

        // A line where the page goes on out of sight, over it and always under it.
        for y in [(self.scroll > 1.0).then_some(body.y - 1.0), Some(body.y + body.h)].into_iter().flatten() {
            rule(window, rect.x + 1.0, y, rect.w - 1.0, col(top_of(L1), 1.0));
        }
        self.foot(&mut ink, &typed, body.y + body.h + FOOT.0, window, cx);
        self.hits = ink.hits;
    }

    /// Everything on the page about the thing being talked about, from the top.
    fn page(&self, pen: &Pen, guide: &Guide, room: f32, window: &mut Window) -> Vec<Block> {
        let mut out: Vec<Block> = Vec::new();
        let mut add = |gap: f32, h: f32, piece: Piece| {
            let y = out.last().map_or(0.0, |b| b.y + b.h + gap);
            out.push(Block { y, h, piece });
        };
        let mut words = |text: &str, room: f32| -> Vec<SharedString> { pen.wrap(&text.replace('`', ""), Face::Plain, BODY, room, window) };
        let row = |name: &str, more: Vec<SharedString>, hit: Hit| Line { name: name.to_string().into(), strong: !more.is_empty(), more, on: false, inside: false, hit };
        let inner = room - 28.0 - 20.0;
        let height = |rows: &[Line]| rows.iter().map(Line::h).sum::<f32>() + ROWS * 2.0;

        let project = self.subject.key.is_empty();
        if project {
            let again = |label: &str| self.msgs.iter().rposition(|m| m.title.as_ref() == label && m.placed);
            if guide.asking_start {
                add(24.0, 22.0, Piece::Head(START, None));
                add(2.0, LINE, Piece::Soft("Reading the map\u{2026}".into()));
            } else if let Some(start) = &guide.start {
                add(24.0, 22.0, Piece::Head(START, Some(Act::SuggestStart)));
                let about = words(&start.about, room);
                add(2.0, about.len() as f32 * LINE, Piece::Words(about));
                let rows: Vec<Line> = start.leads.iter().enumerate().map(|(i, lead)| Line { on: guide.lead == Some(i), ..row(&lead.spot.name, words(&lead.why, inner), Hit::Act(Act::Lead(i))) }).collect();
                add(12.0, height(&rows), Piece::Rows(rows));
                again(START).into_iter().for_each(|n| add(2.0, UNDER_H, Piece::Cost(n)));
            }
            if guide.asking_domains {
                add(24.0, 22.0, Piece::Head(DOMAINS, None));
                add(2.0, LINE, Piece::Soft("Sorting the map\u{2026}".into()));
            } else if !guide.domains.is_empty() {
                add(24.0, 22.0, Piece::Head(DOMAINS, Some(Act::SuggestDomains)));
                let mut rows: Vec<Line> = Vec::new();
                for (d, domain) in guide.domains.iter().enumerate() {
                    let on = guide.domain == Some(d);
                    rows.push(Line { on, ..row(&domain.name, if on { words(&domain.about, inner) } else { Vec::new() }, Hit::Act(Act::Domain(d))) });
                    if on {
                        rows.extend(domain.parts.iter().enumerate().map(|(p, part)| Line { inside: true, ..row(part, Vec::new(), Hit::Act(Act::Part(d, p))) }));
                    }
                }
                add(6.0, height(&rows), Piece::Rows(rows));
                again(DOMAINS).into_iter().for_each(|n| add(2.0, UNDER_H, Piece::Cost(n)));
            }
            let mut rows: Vec<Line> = Vec::new();
            if guide.start.is_none() && !guide.asking_start {
                rows.push(row("Suggest where to start", vec!["Three places to read first, and why".into()], Hit::Act(Act::SuggestStart)));
            }
            if guide.domains.is_empty() && !guide.asking_domains {
                rows.push(row("Group it into domains", vec!["Which packages and files belong together".into()], Hit::Act(Act::SuggestDomains)));
            }
            if !rows.is_empty() {
                add(24.0, height(&rows), Piece::Rows(rows));
            }
        } else {
            match self.card(&self.subject.key).and_then(|c| self.msgs.iter().position(|m| std::ptr::eq(m, c))) {
                Some(n) => {
                    let m = &self.msgs[n];
                    add(0.0, m.laid.as_ref().map_or(0.0, |l| l.height) + m.under(), Piece::Said(n));
                    if (m.stale || matches!(m.state, State::Failed | State::Stopped)) && self.subject.about != About::Gone {
                        add(10.0, BUTTON_H, Piece::Press("Explain it again".into(), Hit::Explain));
                    }
                }
                None if self.subject.about != About::Gone => add(0.0, BUTTON_H, Piece::Press(format!("Explain {}", self.subject.name).into(), Hit::Explain)),
                None => {}
            }
        }
        // Questions to go on from, until one has been asked.
        let ready = project || self.card(&self.subject.key).is_some_and(|m| m.state == State::Done);
        let tips = self.tips();
        if ready && !tips.is_empty() && !self.asked_here() {
            add(if project { 24.0 } else { GAP }, 24.0, Piece::Soft(if project { "Or ask".into() } else { "Ask next".into() }));
            let rows: Vec<Line> = tips.iter().enumerate().map(|(n, tip)| row(tip, Vec::new(), Hit::Suggest(n))).collect();
            add(0.0, height(&rows), Piece::Rows(rows));
        }
        let mut before = None;
        for (n, m) in self.here().filter(|(_, m)| m.what != What::Card && !m.aside()) {
            let h = m.laid.as_ref().map_or(0.0, |l| l.height);
            match m.what {
                What::Question => add(GAP, h + 18.0, Piece::Asked(n)),
                What::Report => {
                    add(if before == Some(What::Report) { 6.0 } else { GAP }, FOLDED, Piece::Folded(n));
                    if !m.folded() {
                        add(12.0, h + m.under(), Piece::Said(n));
                    }
                }
                // A list that did not come to anything: what to ask it with is still over it.
                What::List => {
                    add(24.0, 22.0, Piece::Head(if m.title.as_ref() == START { START } else { DOMAINS }, None));
                    add(2.0, h + m.under(), Piece::Said(n));
                }
                _ => {
                    add(if before == Some(What::Question) { 14.0 } else { GAP }, h + m.under(), Piece::Said(n));
                    if m.state == State::Failed || (m.state == State::Stopped && m.text.trim().is_empty()) {
                        add(10.0, BUTTON_H, Piece::Press("Ask again".into(), Hit::Again(n)));
                    }
                }
            }
            before = Some(m.what);
        }
        out
    }

    /// The questions that are offered.
    pub fn tips(&self) -> Vec<SharedString> {
        if self.subject.key.is_empty() { self.suggestions.clone() } else { self.subject.tips().iter().map(|t| SharedString::from(*t)).collect() }
    }

    fn piece(&self, piece: &Piece, ink: &mut Ink, r: &Rect, body: &Rect, window: &mut Window, cx: &mut App) {
        let pen = ink.pen;
        match piece {
            Piece::Head(label, again) => {
                pen.text(&(*label).into(), Face::Strong, r.x, r.y + 1.0, BODY, col(TEXT, 1.0), window, cx);
                if let Some(act) = again {
                    let w = pen.width(&"Suggest again".into(), Face::Plain, BODY, window) + 20.0;
                    ink.flat("Suggest again", Hit::Act(*act), &Rect { x: r.x + r.w - w + 10.0, y: r.y - 3.0, w, h: 26.0 }, window, cx);
                }
            }
            Piece::Soft(text) => _ = pen.text(text, Face::Plain, r.x, r.y, SMALL, col(SOFT, 1.0), window, cx),
            Piece::Words(lines) => {
                for (i, line) in lines.iter().enumerate() {
                    pen.text(line, Face::Plain, r.x, r.y + i as f32 * LINE, BODY, col(TEXT, 1.0), window, cx);
                }
            }
            Piece::Press(label, hit) => {
                let label = pen.fit(label, Face::Plain, BODY, r.w - 24.0, window);
                let at = Rect { w: pen.width(&label, Face::Plain, BODY, window) + 24.0, ..*r };
                let tint = surface::press(window, &at, true, ink.over(hit), 1.0);
                pen.text(&label, Face::Plain, at.x + 12.0, at.y + 6.0, BODY, tint, window, cx);
                ink.hits.push((at, hit.clone()));
            }
            Piece::Rows(rows) => {
                raise(window, r, L2, 8.0, 1.0);
                let mut y = r.y + ROWS;
                for row in rows {
                    let at = Rect { x: r.x + 4.0, y, w: r.w - 8.0, h: row.h() };
                    row.paint(ink, &at, window, cx);
                    y += at.h;
                }
            }
            Piece::Cost(n) => self.cost(*n, ink, r.x, r.y, r.w, window, cx),
            Piece::Asked(n) => {
                raise(window, r, L2, 8.0, 1.0);
                if let Some(laid) = &self.msgs[*n].laid {
                    laid.paint(pen, r.x + 14.0, r.y + 9.0, body, usize::MAX, None, &mut Vec::new(), window, cx);
                }
            }
            Piece::Folded(n) => {
                let m = &self.msgs[*n];
                let hit = Hit::Fold(*n);
                let over = ink.over(&hit) && !m.pending();
                button(window, r, over, 1.0);
                let mut right = r.x + r.w - 14.0;
                if m.pending() {
                    right -= pen.text_to(&"Writing\u{2026}".into(), Face::Plain, right, r.y + 9.0, SMALL, col(SOFT, 1.0), window, cx);
                } else {
                    chevron(window, right - 2.0, r.y + r.h / 2.0, !m.folded(), col(if over { TEXT } else { SOFT }, 1.0));
                    ink.hits.push((*r, hit));
                }
                let title = pen.fit(&m.title, Face::Plain, BODY, right - r.x - 28.0, window);
                pen.text(&title, Face::Plain, r.x + 14.0, r.y + 8.0, BODY, col(TEXT, 1.0), window, cx);
            }
            Piece::Said(n) => {
                let m = &self.msgs[*n];
                let Some(laid) = &m.laid else { return };
                let over = match &ink.hover {
                    Some(Hit::Cite { path, line }) => Some((path.as_str(), *line)),
                    _ => None,
                };
                let mut links = Vec::new();
                laid.paint(pen, r.x, r.y, body, m.reveal as usize, over, &mut links, window, cx);
                ink.hits.extend(links.into_iter().map(|(r, (path, line))| (r, Hit::Cite { path, line })));
                // Under it: what is happening, or what can be done with it and what it cost.
                let y = r.y + laid.height;
                let doing = match (m.state, m.steps.last()) {
                    (State::Writing, _) => "Writing\u{2026}".to_string(),
                    (State::Waiting, Some(step)) => format!("Looking at {}\u{2026}", looked_at(std::slice::from_ref(step))),
                    (State::Waiting, None) => "Thinking\u{2026}".to_string(),
                    (State::Done | State::Stopped, _) => return self.cost(*n, ink, r.x, y + 2.0, r.w, window, cx),
                    (State::Failed, _) => return,
                };
                pen.text(&pen.fit(&doing, Face::Plain, SMALL, r.w, window), Face::Plain, r.x, y + if m.state == State::Writing { 8.0 } else { 2.0 }, SMALL, col(SOFT, 1.0), window, cx);
            }
        }
    }

    /// The line under an answer: showing it on the map, and what it cost,
    /// which opens what was sent.
    #[allow(clippy::too_many_arguments)]
    fn cost(&self, n: usize, ink: &mut Ink, x: f32, y: f32, room: f32, window: &mut Window, cx: &mut App) {
        let (pen, m) = (ink.pen, &self.msgs[n]);
        let (mut x, right) = (x, x + room);
        if m.on_map() {
            let hit = Hit::Map(n);
            let label: SharedString = "Show on the map".into();
            let at = Rect { x: x - 8.0, y, w: pen.width(&label, Face::Plain, BODY, window) + 36.0, h: UNDER_H };
            if ink.over(&hit) {
                round(window, &at, 6.0, col(L2, 1.0));
            }
            let mid = y + UNDER_H / 2.0;
            curves(window, &[Curve { from: (x + 2.0, mid - 4.0), turns: (x + 3.0, x + 9.0), bend: 0.5, to: (x + 10.0, mid + 4.0) }], 1.2, col(TEXT, 1.0));
            dot(window, x + 2.0, mid - 4.0, 4.0, col(TEXT, 1.0));
            dot(window, x + 10.0, mid + 4.0, 4.0, col(TEXT, 1.0));
            pen.text(&label, Face::Plain, x + 20.0, y + 5.0, BODY, col(TEXT, 1.0), window, cx);
            ink.hits.push((at, hit));
            x = at.x + at.w + 12.0;
        }
        let cost = if m.from_cache || m.usage.requests == 0 { "Kept from before, no tokens used".to_string() } else { format!("{} tokens", count(m.usage.total())) };
        let looked = if m.steps.is_empty() { String::new() } else { format!(", looked at {}", looked_at(&m.steps)) };
        let state = if m.stale {
            "This may be out of date. "
        } else if m.state == State::Stopped {
            "Stopped. "
        } else {
            ""
        };
        let said = pen.fit(&format!("{state}{cost}{looked}"), Face::Plain, SMALL, right - x - 16.0, window);
        let hit = Hit::Sent(n);
        let over = m.sent.is_some() && ink.over(&hit);
        let tint = col(if over { TEXT } else { SOFT }, 1.0);
        let w = pen.text(&said, Face::Plain, x, y + 6.0, SMALL, tint, window, cx);
        if m.sent.is_some() {
            chevron(window, x + w + 11.0, y + UNDER_H / 2.0, false, tint);
            ink.hits.push((Rect { x: x - 6.0, y, w: w + 26.0, h: UNDER_H }, hit));
        }
    }

    /// What is under the page: what else is selected, and the box to type in.
    fn foot(&self, ink: &mut Ink, typed: &[Range<usize>], top: f32, window: &mut Window, cx: &mut App) {
        let (pen, r) = (ink.pen, self.input_rect);
        if let Some(name) = &self.selected {
            let whole: SharedString = format!("Switch to {name}").into();
            let after: SharedString = " is selected on the map".into();
            let after_w = pen.width(&after, Face::Plain, BODY, window);
            // The button has the name too only where that does not cut it short beside it.
            let both = pen.width(&whole, Face::Plain, BODY, window) + pen.width(&name.clone().into(), Face::Strong, BODY, window) + after_w;
            let label = if both > r.w - 60.0 { "Switch to it".into() } else { whole };
            let w = pen.width(&label, Face::Plain, BODY, window) + 24.0;
            let at = Rect { x: r.x + r.w - w, y: top - 1.0, w, h: BUTTON_H };
            button(window, &at, ink.over(&Hit::Switch), 1.0);
            pen.text(&label, Face::Plain, at.x + 12.0, at.y + 6.0, BODY, col(TEXT, 1.0), window, cx);
            ink.hits.push((at, Hit::Switch));
            let x = r.x + PAD - FOOT_X;
            let room = at.x - 12.0 - x;
            // With little room it is the name that has to stay.
            let after = if room - after_w > 60.0 { Some(after) } else { None };
            let name = pen.fit(name, Face::Strong, BODY, room - after.as_ref().map_or(0.0, |_| after_w), window);
            let w = pen.text(&name, Face::Strong, x, at.y + 6.0, BODY, col(TEXT, 1.0), window, cx);
            after.iter().for_each(|after| _ = pen.text(after, Face::Plain, x + w, at.y + 6.0, BODY, col(SOFT, 1.0), window, cx));
        }

        raise(window, &r, L2, 10.0, 1.0);
        if self.typing {
            ring(window, &r, 10.0, 1.0);
        }
        ink.hits.push((r, Hit::Input));
        let (busy, over_cap, empty) = (self.busy(), self.over_cap(), self.input.text.trim().is_empty());
        let mut right = r.x + r.w - 7.0;
        let y = r.y + r.h - 7.0 - BUTTON_H;
        if over_cap && !busy {
            // Nothing more can be asked, but what is in the way can be changed.
            let w = pen.width(&"Settings".into(), Face::Plain, BODY, window) + 24.0;
            let at = Rect { x: right - w, y, w, h: BUTTON_H };
            let tint = surface::press(window, &at, true, ink.over(&Hit::Settings), 1.0);
            pen.text(&"Settings".into(), Face::Plain, at.x + 12.0, y + 6.0, BODY, tint, window, cx);
            ink.hits.push((at, Hit::Settings));
            right = at.x;
        } else {
            let at = Rect { x: right - BUTTON_H, y, w: BUTTON_H, h: BUTTON_H };
            let (mx, my) = (at.x + BUTTON_H / 2.0, at.y + BUTTON_H / 2.0);
            let hit = if busy { Hit::Stop } else { Hit::Send };
            let over = ink.over(&hit) && (busy || !empty);
            if busy || empty {
                button(window, &at, over, 1.0);
            } else {
                surface::primary(window, &at, over, 1.0);
            }
            if busy {
                round(window, &Rect { x: mx - 4.5, y: my - 4.5, w: 9.0, h: 9.0 }, 1.5, col(TEXT, 1.0));
            } else {
                let tint = col(if empty { SOFT } else { ON_ACCENT }, 1.0);
                strokes(window, 1.5, &[&[(mx, my + 5.0), (mx, my - 5.0)], &[(mx - 4.0, my - 1.0), (mx, my - 5.0), (mx + 4.0, my - 1.0)]], tint);
            }
            ink.hits.push((at, hit));
            right = at.x;
        }

        let (tx, ty) = (r.x + 14.0, r.y + (BOX_H - LINE) / 2.0);
        if self.input.text.is_empty() {
            let hint = pen.fit(&self.hint, Face::Plain, BODY, right - tx - 10.0, window);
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
    }

    /// Draws the list of what was asked about before, over the panel, under
    /// the button that opens it.
    pub fn paint_list(&mut self, pen: &Pen, panel: &Rect, top: f32, window: &mut Window, cx: &mut App) {
        if !self.listing {
            return;
        }
        let mut ink = Ink { pen, hover: self.hover.clone(), hits: Vec::new() };
        let rows = self.before();
        let all = rows.len() as f32 * MENU_ROW;
        let shown = all.min((panel.h - top - 6.0 - MENU_FOOT - 16.0).max(MENU_ROW));
        let w = MENU_W.min(panel.w - 24.0);
        let r = Rect { x: panel.x + panel.w - 12.0 - w, y: panel.y + top, w, h: 6.0 + shown + MENU_FOOT };
        let scroll = self.list_scroll.min(all - shown);
        shadow(window, &r, 10.0, 1.0);
        raise(window, &r, L3, 10.0, 1.0);
        ink.hits.push((r, Hit::List));
        let list = Rect { x: r.x, y: r.y + 6.0, w, h: shown };
        clipped(window, &list, |window| {
            for (i, (subject, near)) in rows.iter().enumerate() {
                let at = Rect { x: r.x + 6.0, y: list.y + i as f32 * MENU_ROW - scroll, w: w - 12.0, h: MENU_ROW };
                if at.y + at.h <= list.y || at.y >= list.y + list.h {
                    continue;
                }
                let on = subject.key == self.subject.key;
                let hit = Hit::Turn(subject.key.clone());
                if on {
                    surface::pick(window, &at, 6.0, 1.0);
                } else if ink.over(&hit) {
                    round(window, &at, 6.0, col(L4, 1.0));
                }
                let inks = inks(on);
                let right = at.x + at.w - 10.0;
                let near_w = pen.text_to(&pen.fit(near, Face::Plain, SMALL, at.w * 0.5, window), Face::Plain, right, at.y + 9.0, SMALL, col(inks.soft, 1.0), window, cx);
                let face = if on { Face::Strong } else { Face::Plain };
                let name = pen.fit(&subject.name, face, BODY, right - near_w - 12.0 - at.x - 10.0, window);
                pen.text(&name, face, at.x + 10.0, at.y + 8.0, BODY, col(inks.text, 1.0), window, cx);
                ink.hits.push((at, hit));
            }
            scrollbar(window, &list, all, scroll);
        });
        // A row half out of sight is pressed only where it shows.
        let inside = |y: f32| y.clamp(list.y, list.y + list.h);
        for (at, _) in ink.hits.iter_mut().skip(1) {
            let (from, to) = (inside(at.y), inside(at.y + at.h));
            (at.y, at.h) = (from, to - from);
        }

        let y = list.y + list.h + 5.0;
        rule(window, r.x + 6.0, y, w - 12.0, col(top_of(L3), 1.0));
        let cap = self.cap.map(|c| format!(" of {}", count(c))).unwrap_or_default();
        let spent = if self.total.requests == 0 { "Nothing sent this session".to_string() } else { format!("{}{cap} tokens this session", count(self.total.total())) };
        pen.text(&spent.into(), Face::Plain, r.x + 16.0, y + 13.0, SMALL, col(SOFT, 1.0), window, cx);
        if !self.msgs.is_empty() && !self.busy() {
            // Nothing brings it back, so it takes two presses.
            let label = if self.sure { "Clear for good" } else { "Clear all" };
            let bw = pen.width(&label.into(), Face::Plain, BODY, window) + 20.0;
            let at = Rect { x: r.x + w - 6.0 - bw, y: y + 6.0, w: bw, h: 30.0 };
            if self.sure {
                button(window, &at, true, 1.0);
            }
            ink.flat(label, Hit::Clear, &at, window, cx);
        }
        self.list_scroll = scroll;
        self.list_rect = r;
        self.hits.extend(ink.hits);
    }

    /// The panel as text, for a script.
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
        out.push(format!("  about: {:?} | {} | {:?}{}", self.subject.name, self.subject.place, self.subject.about, self.selected.as_ref().map(|s| format!(" | selected on the map: {s}")).unwrap_or_default()));
        out.extend(self.before().iter().map(|(s, near)| format!("  before: {} | {near}", s.name)));
        for (_, m) in self.here() {
            let text: String = m.text.chars().take(90).collect::<String>().replace('\n', " ");
            let all = m.text.chars().count();
            out.push(format!(
                "  {:?} [{:?}] {}{} | {} steps, {} places, {} cites, {} of {all} chars written{}{}",
                m.what,
                m.state,
                if m.title.is_empty() { String::new() } else { format!("({}) ", m.title) },
                text,
                m.steps.len(),
                m.places.len(),
                broker::cites(&m.text).len(),
                (m.reveal as usize).min(all),
                if m.from_cache { ", kept" } else { "" },
                if m.stale { ", out of date" } else { "" }
            ));
        }
        if !self.input.text.is_empty() {
            out.push(format!("  typed: {}", self.input.text));
        }
        out
    }
}

/// What a message of the first version explained, if that is what it did: its
/// title was a path, or a name and `path:line`.
fn explained(title: &str, said: &str, cards: &std::collections::BTreeMap<String, String>) -> Option<Subject> {
    let (name, at) = title.rsplit_once(", ").unwrap_or(("", title));
    let (path, line) = at.rsplit_once(':').and_then(|(path, line)| Some((path, line.parse::<u32>().ok()?))).unwrap_or((at, 0));
    let file = path.rsplit('/').next().unwrap_or(path);
    let kept = cards.iter().find(|(_, card)| *card == said).map(|(key, _)| key.clone());
    let key = match kept {
        Some(key) => key,
        // Everything else had a name with spaces in it, or no path.
        None if path.contains(' ') || !path.contains(['/', '.']) => return None,
        None if name.is_empty() || name == file => path.to_string(),
        None => format!("{path}#{name}"),
    };
    let name = if name.is_empty() { file } else { name };
    Some(Subject { key, name: name.to_string(), place: file.to_string(), line, about: About::Gone })
}

/// Something on the page, how far down it is and how high.
struct Block {
    y: f32,
    h: f32,
    piece: Piece,
}

enum Piece {
    /// A heading, with what asks for its list again.
    Head(&'static str, Option<Act>),
    /// A few words that are only glanced at.
    Soft(SharedString),
    Words(Vec<SharedString>),
    Press(SharedString, Hit),
    /// A card of things to press.
    Rows(Vec<Line>),
    /// What the list a message brought cost.
    Cost(usize),
    /// A question.
    Asked(usize),
    /// What was said, and under it what can be done with it.
    Said(usize),
    /// The title of something shown elsewhere.
    Folded(usize),
}

/// Over the first row of a card and under the last.
const ROWS: f32 = 4.0;

/// One thing to press on a card.
struct Line {
    name: SharedString,
    strong: bool,
    /// What is said of it.
    more: Vec<SharedString>,
    on: bool,
    /// It is part of the one above.
    inside: bool,
    hit: Hit,
}

impl Line {
    fn h(&self) -> f32 {
        if self.more.is_empty() { 32.0 } else { (self.more.len() + 1) as f32 * LINE + 14.0 }
    }

    fn paint(&self, ink: &mut Ink, r: &Rect, window: &mut Window, cx: &mut App) {
        let pen = ink.pen;
        let over = ink.over(&self.hit);
        if self.on {
            surface::pick(window, r, 6.0, 1.0);
        } else if over {
            round(window, r, 6.0, col(L3, 1.0));
        }
        let inks = inks(self.on);
        let x = r.x + if self.inside { 24.0 } else { 10.0 };
        let right = r.x + r.w - 14.0;
        let face = if self.strong || self.on { Face::Strong } else { Face::Plain };
        let y = r.y + if self.more.is_empty() { 6.0 } else { 7.0 };
        let room = right - 12.0 - x;
        // The end of a path is what tells it from the others.
        let name = if self.inside { pen.fit_end(&self.name, face, BODY, room, window) } else { pen.fit(&self.name, face, BODY, room, window) };
        pen.text(&name, face, x, y, BODY, col(if self.inside && !over { inks.soft } else { inks.text }, 1.0), window, cx);
        for (i, line) in self.more.iter().enumerate() {
            pen.text(line, Face::Plain, x, y + (i + 1) as f32 * LINE, BODY, col(inks.soft, 1.0), window, cx);
        }
        chevron(window, right, r.y + r.h / 2.0, self.on && matches!(self.hit, Hit::Act(Act::Domain(_))), col(if over { inks.text } else { inks.soft }, 1.0));
        ink.hits.push((*r, self.hit.clone()));
    }
}

/// What is needed to draw something that can be pressed.
struct Ink<'a> {
    pen: &'a Pen,
    hover: Option<Hit>,
    hits: Vec<(Rect, Hit)>,
}

impl Ink<'_> {
    fn over(&self, hit: &Hit) -> bool {
        self.hover.as_ref() == Some(hit)
    }

    /// Something to press that lies flat until the pointer is on it.
    fn flat(&mut self, label: &str, hit: Hit, r: &Rect, window: &mut Window, cx: &mut App) {
        let over = self.over(&hit);
        if over {
            round(window, r, 6.0, col(if matches!(hit, Hit::Clear) { L4 } else { L2 }, 1.0));
        }
        self.pen.text(&label.to_string().into(), Face::Plain, r.x + 10.0, r.y + (r.h - BODY.line) / 2.0, BODY, col(if over { TEXT } else { SOFT }, 1.0), window, cx);
        self.hits.push((*r, hit));
    }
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

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    fn done(chat: &mut Chat, ask: u64, text: &str) {
        chat.on_event(Event::Done { ask, text: text.into(), sent: Sent::default(), from_cache: false, stopped: false });
    }

    fn function(name: &str) -> Subject {
        Subject { key: format!("src/main.rs#{name}"), name: name.into(), place: "main.rs in app, line 46".into(), line: 46, about: About::Function }
    }

    fn whole() -> Subject {
        Subject { name: "app".into(), place: "3 files".into(), ..Subject::default() }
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
    fn each_thing_has_a_conversation_of_its_own() {
        let mut chat = Chat::default();
        chat.turn_to(whole());
        chat.turn_to(function("run"));
        assert!(chat.blank() && !chat.explained(&chat.subject.key));
        let ask = chat.explaining();
        assert!(chat.explained("src/main.rs#run"), "it is being said");
        done(&mut chat, ask, "It picks a mode.");
        let ask = chat.asked("Why?");
        done(&mut chat, ask, "For speed.");
        // What was said first is still there, and the model is told it.
        assert_eq!(chat.here().map(|(_, m)| m.text.as_str()).collect::<Vec<_>>(), vec!["It picks a mode.", "Why?", "For speed."]);
        let topic = chat.topic("");
        assert_eq!((topic.name.as_str(), topic.told.as_str()), ("`run` (src/main.rs:46)", "It picks a mode."));

        chat.turn_to(function("stop"));
        assert!(chat.blank());
        assert_eq!(chat.topic("").told, "");
        chat.input.replace(None, "What is");
        assert!(!chat.blank(), "a question half typed is not left behind");
        chat.input.take();
        chat.turn_to(whole());
        let ask = chat.asked("How is it laid out?");
        done(&mut chat, ask, "In two parts.");
        assert_eq!(chat.topic("A search tool.").told, "A search tool.");
        let turns = chat.turns();
        assert_eq!((turns.len(), turns[""][0].question.as_str(), turns["src/main.rs#run"][0].answer.as_str()), (2, "How is it laid out?", "For speed."));
        // The whole repository is first, and what nothing was said of is not listed.
        let list: Vec<(&str, String)> = chat.before().into_iter().map(|(s, near)| (s.name.as_str(), near)).collect();
        assert_eq!(list, vec![("app", "the whole project, 1 question".to_string()), ("run", "main.rs, 1 question".to_string())]);
    }

    #[test]
    fn it_is_known_when_an_explanation_is_out_of_date() {
        let mut chat = Chat::default();
        let key = "src/main.rs#run";
        chat.turn_to(function("run"));
        chat.recalled(key, "It picks a mode.");
        chat.recalled(key, "It picks a mode.");
        assert_eq!(chat.msgs.len(), 1);
        assert!(chat.explained(key));
        chat.checked(key, false);
        assert!(!chat.explained(key));
        // Asked again, the new one takes its place and what was asked stays.
        let ask = chat.asked("Why?");
        done(&mut chat, ask, "For speed.");
        let ask = chat.explaining();
        done(&mut chat, ask, "It picks one of two modes.");
        assert_eq!(chat.msgs.iter().filter(|m| m.what == What::Card).count(), 1);
        assert_eq!((chat.card(key).unwrap().text.as_str(), chat.msgs.len(), chat.explained(key)), ("It picks one of two modes.", 3, true));
    }

    #[test]
    fn what_is_shown_elsewhere_is_folded_to_its_title() {
        let mut chat = Chat::default();
        let tour = chat.requested("", "Tour");
        assert!(chat.msgs[0].folded());
        done(&mut chat, tour, "1: It starts.");
        assert!(chat.msgs[0].folded());
        chat.fold(0);
        assert!(!chat.msgs[0].folded());
        // The lists at the top are no part of it, unless they could not be read.
        let start = chat.requested("", START);
        assert!(chat.msgs[1].aside());
        done(&mut chat, start, "?");
        assert!(!chat.msgs[1].aside());
        chat.placed(start);
        assert!(chat.msgs[1].aside());
        chat.requested("", START);
        assert_eq!(chat.msgs.iter().filter(|m| m.what == What::List).count(), 1);
        // What went wrong is not hidden.
        let walk = chat.requested("", "Walkthrough");
        chat.on_event(Event::Failed { ask: walk, why: "No.".into() });
        assert!(!chat.msgs.last().unwrap().folded());
    }

    #[test]
    fn a_question_that_failed_is_taken_back() {
        let mut chat = Chat::default();
        let ask = chat.asked("Why?");
        assert_eq!(chat.take_back(1), None);
        chat.on_event(Event::Failed { ask, why: "No.".into() });
        assert_eq!(chat.take_back(1), Some("Why?".into()));
        assert!(chat.msgs.is_empty());
        chat.asked("Then?");
        assert!(!chat.clear(), "the first press only asks");
        assert!(chat.clear() && chat.msgs.is_empty());
    }

    #[test]
    fn what_is_kept_comes_back_under_what_it_was_about() {
        let mut chat = Chat::default();
        chat.turn_to(whole());
        chat.turn_to(function("run"));
        chat.recalled("src/main.rs#run", "It picks a mode.");
        let ask = chat.asked("Why?");
        done(&mut chat, ask, "For speed.");
        let mut next = Chat::default();
        next.turn_to(whole());
        assert_eq!(next.restore(&chat.kept(), &BTreeMap::new()), 3);
        assert!(next.here().next().is_none());
        let run = next.known("src/main.rs#run").cloned().unwrap();
        assert_eq!((run.name.as_str(), run.line, run.about), ("run", 46, About::Gone));
        next.turn_to(run);
        assert_eq!(next.here().count(), 3);
        assert!(next.settled());
    }

    #[test]
    fn the_one_conversation_of_before_is_sorted_by_what_it_was_about() {
        let old = serde_json::json!({ "version": 1, "messages": [
            { "you": true, "title": "", "text": "What is this?" },
            { "you": false, "title": "", "text": "A tool." },
            { "you": false, "title": "canvas.rs, src/canvas.rs:281", "text": "The state." },
            { "you": false, "title": "with_view, src/main.rs:46", "text": "It defers." },
            { "you": true, "title": "", "text": "Which lines?" },
            { "you": false, "title": "", "text": "Line 47." },
            { "you": false, "title": "Timeline", "placed": true, "text": "1 | x" },
        ] });
        // One of them is still kept with the map, and the other has gone out of date.
        let cards = BTreeMap::from([("src/canvas.rs#canvas".to_string(), "The state.".to_string())]);
        let mut chat = Chat::default();
        chat.turn_to(whole());
        assert_eq!(chat.restore(&old, &cards), 7);
        assert_eq!(chat.here().map(|(_, m)| m.what).collect::<Vec<_>>(), vec![What::Question, What::Answer, What::Report]);
        let list: Vec<(&str, String)> = chat.before().into_iter().map(|(s, near)| (s.name.as_str(), near)).collect();
        assert_eq!(list, vec![("app", "the whole project, 1 question".into()), ("with_view", "main.rs, 1 question".to_string()), ("canvas.rs", "canvas.rs".into())]);
        assert_eq!(chat.known("src/main.rs#with_view").unwrap().line, 46);
        assert_eq!((chat.explained("src/canvas.rs#canvas"), chat.explained("src/main.rs#with_view")), (true, false));
        let of = |title: &str| explained(title, "", &BTreeMap::new()).map(|s| s.key);
        assert_eq!(of("crates/recon-ai"), Some("crates/recon-ai".into()));
        assert_eq!(of("main.rs, src/main.rs:1"), Some("src/main.rs".into()));
        assert_eq!([of("Timeline"), of("What changed"), of("Walkthrough  \u{b7}  run  \u{b7}  src/main.rs:7")], [None, None, None]);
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
