//! What the window asks the model and what it does with the answers. Nothing
//! is sent but for a click or a key, and everything sent can be looked at.

use std::ops::Range;
use std::time::Instant;

use gpui::{Bounds, Context, EntityInputHandler, Pixels, SharedString, UTF16Selection, Window};
use recon_ai::{Ask, Event as AiEvent, Kind as AskKind, Session};
use recon_core::query::{self, Place};

use crate::canvas::{MapView, Side, flow_of, short};
use crate::chat::{About, Hit, Subject};
use crate::drawer::Shown;
use crate::scene::{Kind, Part, commas, compact, lines};
use crate::surface::bounds;

/// Breaks text into lines of at most `width` characters, at spaces, keeping
/// its own line breaks and each line's indent.
fn wrap_chars(text: &str, width: usize) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines() {
        let indent: String = line.chars().take_while(|c| *c == ' ').collect();
        let mut cur = String::new();
        let mut len = 0;
        for word in line.trim_start().split(' ') {
            let n = word.chars().count();
            if len > 0 && indent.len() + len + 1 + n > width {
                out.push(format!("{indent}{cur}"));
                cur.clear();
                len = 0;
            }
            if len > 0 {
                cur.push(' ');
                len += 1;
            }
            cur.push_str(word);
            len += n;
        }
        out.push(format!("{indent}{cur}"));
    }
    out
}


impl MapView {
    /// The model's session, started the first time it is needed. Starting it
    /// runs nothing: Codex is launched when the first request is sent.
    fn session(&mut self) -> Result<&Session, String> {
        if self.ai.is_none() {
            let engine = self.engine.as_ref().ok_or("No folder is open.")?;
            let options = recon_ai::Options {
                codex: self.settings.codex.clone(),
                model: self.settings.model.clone(),
                fake: std::env::var_os("RECON_FAKE_AI").is_some(),
                raw_log: std::env::var_os("RECON_AI_LOG").map(std::path::PathBuf::from),
                ..Default::default()
            };
            let session = Session::start(&engine.root, &engine.db, options).map_err(|e| format!("{e:#}"))?;
            // What was said before this launch: the model is given a recap of
            // it with the first question, as it is after any long conversation.
            let before = self.chat.turns();
            if !before.is_empty() {
                session.recall(before);
            }
            self.ai = Some(session);
        }
        Ok(self.ai.as_ref().expect("just set"))
    }

    pub(crate) fn send(&mut self, ask: Ask) {
        let id = ask.id;
        match self.session() {
            Ok(session) => session.ask(ask),
            Err(why) => {
                if let Some((_, false)) = self.card_asks.remove(&id) {
                    return;
                }
                if self.timeline_ask == Some(id) {
                    self.timeline_failed(why.clone());
                }
                if self.told(id, None) == Some(false) {
                    return;
                }
                self.chat.on_event(AiEvent::Failed { ask: id, why });
                self.ask_ended(id);
            }
        }
    }

    /// True if the session's token limit is used up, having shown where it says so.
    pub(crate) fn spent(&mut self) -> bool {
        if !self.chat.over_cap() {
            return false;
        }
        // The box to type in says so, with the way to change it beside it.
        self.show_side(Side::Ask);
        true
    }

    // ---- what is being talked about --------------------------------------------------

    /// The repository as a whole, as something to talk about.
    fn whole_project(&self) -> Subject {
        let place = self.scene.as_ref().map(|scene| {
            let all = &scene.items[0];
            format!("{} files, {}", commas(all.files as u64), lines(compact(all.loc)))
        });
        Subject { name: self.repo_name.to_string(), place: place.unwrap_or_default(), ..Subject::default() }
    }

    /// Something on the map, as something to talk about.
    pub(crate) fn subject_of(&self, item: usize) -> Option<Subject> {
        let scene = self.scene.as_ref()?;
        let it = scene.items.get(item).filter(|it| !it.key.is_empty())?;
        // The package it is in, but for one that is the thing itself or the file it is in.
        let area = scene.area_of(item, &self.map).filter(|(part, _)| part.item != item && Some(part.item) != scene.file_of(item)).map(|a| a.1);
        let file = it.key.split('#').next().unwrap_or("").rsplit('/').next().unwrap_or("").to_string();
        let (about, name, place) = match it.kind {
            Kind::Root => return None,
            Kind::Sym(kind) => {
                use recon_core::model::SymKind::*;
                let about = match kind {
                    Function | Method | Macro => About::Function,
                    Const | Variable => About::Value,
                    Module => About::Group,
                    _ => About::Type,
                };
                // With what it belongs to, and without what tells two of a name apart.
                let name = it.key.split_once('#').map_or(it.title.as_str(), |k| k.1).split('~').next().unwrap_or("").to_string();
                let of = area.map(|a| format!(" in {a}")).unwrap_or_default();
                (about, name, format!("{file}{of}, line {}", it.line))
            }
            Kind::File => {
                let of = area.map(|a| format!("{a}, ")).unwrap_or_default();
                (About::File, it.title.clone(), format!("{of}{}", lines(commas(it.loc))))
            }
            _ => (About::Group, it.title.clone(), format!("{}, {}", if it.files == 1 { "1 file".into() } else { format!("{} files", commas(it.files as u64)) }, lines(compact(it.loc)))),
        };
        Some(Subject { key: it.key.clone(), name, place, line: it.line, about })
    }

    /// Has the panel talk about something, with what was said of it before.
    pub(crate) fn talk_about(&mut self, subject: Subject) {
        let key = subject.key.clone();
        self.chat.turn_to(subject);
        if let Some(said) = self.notes.cards.get(&key).cloned() {
            self.chat.recalled(&key, &said);
        }
    }

    /// Has it talk about what the reader has in front of them: what is
    /// selected on the map or, with nothing selected or with a path being
    /// followed, the repository.
    pub(crate) fn face(&mut self) {
        let item = self.picked().filter(|_| !self.playing()).map(|p| p.item);
        let subject = item.and_then(|item| self.subject_of(item)).unwrap_or_else(|| self.whole_project());
        self.talk_about(subject);
    }

    /// Something else has been selected. A page with nothing on it goes with
    /// the selection; one that says something stays until it is sent away.
    pub(crate) fn follow_pick(&mut self) {
        if self.ask_open() && self.chat.blank() && self.picked().is_some() {
            self.face();
        }
    }

    /// Goes back to something that was talked about before and, on the map, to where it is.
    fn talk_again(&mut self, key: &str) {
        let found = self.item_called(key).filter(|_| !key.is_empty());
        let subject = match found.and_then(|item| self.subject_of(item)) {
            Some(subject) => subject,
            None if key.is_empty() => self.whole_project(),
            None => match self.chat.known(key) {
                Some(known) => Subject { about: About::Gone, ..known.clone() },
                None => return,
            },
        };
        self.talk_about(subject);
        if let Some(item) = found.filter(|_| !self.playing() && self.guide.tab == crate::guide::Tab::Map) {
            self.go(item);
        }
    }

    /// Shows what came of a request, or why nothing did, where it is said.
    fn show_answer(&mut self, ask: u64) {
        let about = self.chat.about(ask);
        self.show_side(Side::Ask);
        if let Some(subject) = about.and_then(|key| self.chat.known(&key).cloned()) {
            self.talk_about(subject);
        }
    }

    /// The map has been read again: what is being talked about may have moved or grown.
    pub(crate) fn refresh_subject(&mut self) {
        let whole = self.whole_project();
        self.chat.know(&whole);
        let key = self.chat.subject.key.clone();
        if !key.is_empty() {
            let now = self.item_called(&key).and_then(|item| self.subject_of(item));
            let now = now.unwrap_or_else(|| Subject { about: About::Gone, ..self.chat.subject.clone() });
            self.chat.know(&now);
        }
    }

    /// Puts up the list of what was asked about before, each as it is now, or takes it down.
    pub fn list_before(&mut self) {
        let up = !self.chat.listing;
        for key in self.chat.keys().into_iter().filter(|_| up) {
            if let Some(subject) = self.item_called(&key).and_then(|item| self.subject_of(item)) {
                self.chat.know(&subject);
            }
        }
        self.chat.list(up);
    }

    /// Asks the model a question about what is being talked about. False if it was not sent.
    pub fn ask(&mut self, question: &str) -> bool {
        let question = question.trim();
        if question.is_empty() || self.chat.busy() || self.scene.is_none() {
            return false;
        }
        self.now = Instant::now();
        self.show_side(Side::Ask);
        if self.spent() {
            return false;
        }
        let looking_at = self.looking_at();
        let topic = self.chat.topic(self.notes.start.as_ref().map_or("", |s| s.about.as_str()));
        let id = self.chat.asked(question);
        self.send(Ask { id, kind: AskKind::Chat { topic, question: question.to_string(), looking_at }, effort: None, allowance: self.chat.left(), kept_only: false });
        true
    }

    pub fn stop_answer(&mut self) {
        if let Some(ai) = &self.ai {
            ai.stop();
        }
    }

    /// A few lines on what the reader has in front of them, sent with a question.
    fn looking_at(&self) -> Vec<String> {
        let mut out = Vec::new();
        let playing = self.play.as_ref().filter(|p| !p.leaving);
        if let (Some(play), Some(flow)) = (playing, flow_of(&self.pointed, &self.guide))
            && let Some(hop) = flow.hops.get(play.step)
            && (self.pointed.is_none() || self.pointed_ran.is_some())
        {
            out.push(format!(
                "A path from {} that reaches {}, at step {} of {}: {} ({}:{})",
                self.flow_title,
                self.flow_touch,
                play.step + 1,
                flow.hops.len(),
                hop.name,
                hop.path,
                hop.line
            ));
        }
        if let Some(table) = self.guide.table.and_then(|t| self.guide.tables.get(t)) {
            let reach = &self.guide.reach;
            let writing = reach.ways.iter().filter(|w| w.access & recon_core::model::WRITES != 0).count();
            out.push(format!("Database table open: {}, touched by {} functions. {} entry points reach it, {writing} of them a write.", table.name, table.users, reach.ways.len()));
        }
        // A question about one thing says itself what it is about.
        if let (Some(part), Some(scene)) = (self.picked().filter(|_| self.chat.subject.key.is_empty()), &self.scene) {
            let it = &scene.items[part.item];
            match it.kind {
                Kind::Sym(kind) => out.push(format!("Selected on the map: {} {} ({}:{})", kind.label(), it.title, it.key.split('#').next().unwrap_or(""), it.line)),
                _ => out.push(format!("Selected on the map: {}", it.key)),
            }
        }
        if let Some((title, place)) = self.drawer.reading().filter(|_| self.side_out()) {
            match self.drawer.walk_at() {
                Some((_, _, from, to)) => out.push(format!("Code open: {title} ({place}), reading lines {from}-{to}")),
                None => out.push(format!("Code open: {title} ({place})")),
            }
        }
        out
    }

    /// Questions about the whole repository, offered while none has been asked.
    pub(crate) fn suggestions(&self) -> Vec<SharedString> {
        let mut out: Vec<SharedString> = vec!["How do the main parts fit together?".into()];
        use recon_core::project::EntryKind;
        let entries = &self.guide.entries;
        if let Some(e) = entries.iter().find(|e| !matches!(e.kind, EntryKind::Library | EntryKind::Route)) {
            out.push(format!("What happens when {} starts?", e.name).into());
        } else if let Some(e) = entries.iter().find(|e| e.kind == EntryKind::Route && e.sym.is_some()) {
            out.push(format!("What happens on a request to {}?", e.name).into());
        }
        out.push("Where does it touch files, the network or a database?".into());
        out
    }

    /// Takes what the model has sent since the last call. True if there was anything.
    pub(crate) fn drain_ai(&mut self) -> bool {
        let events = self.ai.as_ref().map(|s| s.poll()).unwrap_or_default();
        let any = !events.is_empty();
        for event in events {
            match &event {
                AiEvent::Show { places, .. } => {
                    let places = places.clone();
                    self.chat.on_event(event);
                    self.point_at(&places);
                    continue;
                }
                AiEvent::Start { ask, found } => {
                    if self.start_ask == Some(*ask) {
                        if found.leads.is_empty() {
                            // What came back is in the panel, which is where to look.
                            self.show_answer(*ask);
                        } else {
                            self.chat.placed(*ask);
                            self.save_chat();
                            self.notes.start = Some(found.clone());
                            self.save_notes();
                        }
                        self.ask_ended(*ask);
                        self.apply_notes();
                    }
                    continue;
                }
                AiEvent::Domains { ask, found } => {
                    if self.domains_ask == Some(*ask) {
                        if found.is_empty() {
                            self.show_answer(*ask);
                        } else {
                            self.chat.placed(*ask);
                            self.save_chat();
                            self.notes.domains = found.clone();
                            self.save_notes();
                        }
                        self.ask_ended(*ask);
                        self.apply_notes();
                    }
                    continue;
                }
                AiEvent::Timeline { ask, found } => {
                    if self.timeline_ask == Some(*ask) {
                        self.timeline_ask = None;
                        match self.timeline.history.clone() {
                            Some(history) if !found.milestones.is_empty() => {
                                let kept = crate::notes::Kept {
                                    story: found.story.clone(),
                                    milestones: found.milestones.clone(),
                                    head: history.head.clone(),
                                    commits: history.commits,
                                    authors: history.authors,
                                    first: history.first,
                                    last: history.last,
                                    bars: history.bars.clone(),
                                    titles: found.titles,
                                    shallow: history.shallow,
                                };
                                self.chat.placed(*ask);
                                self.save_chat();
                                self.notes.timeline = Some(kept.clone());
                                self.save_notes();
                                self.timeline.wrote(kept);
                            }
                            _ => self.timeline_failed("Nothing in the model's reply could be tied to a commit. What it said is in the Ask panel, under the whole project.".to_string()),
                        }
                    }
                    continue;
                }
                AiEvent::Absent { ask } => {
                    if self.told(*ask, None).is_some() {
                        continue;
                    }
                    // What was kept about this item is about code that has changed since.
                    if let Some((key, _)) = self.card_asks.remove(ask) {
                        self.chat.checked(&key, false);
                        if self.notes.cards.remove(&key).is_some() {
                            self.save_notes();
                        }
                    }
                    continue;
                }
                AiEvent::Done { ask, text, stopped, .. } => {
                    // Looked up without being asked for: the chat was never told of it.
                    if self.told(*ask, (!*stopped).then_some(text.as_str())) == Some(false) {
                        continue;
                    }
                    if let Some((key, asked)) = self.card_asks.remove(ask) {
                        if !*stopped && !text.trim().is_empty() && self.notes.cards.get(&key) != Some(text) {
                            self.notes.cards.insert(key.clone(), text.clone());
                            self.save_notes();
                        }
                        // Looked up without being asked for: it is shown only
                        // where it is what is being talked about.
                        if !asked {
                            if self.chat.subject.key == key {
                                self.chat.recalled(&key, text);
                            }
                            if self.chat.card(&key).is_some_and(|m| m.text == *text) {
                                self.chat.checked(&key, true);
                            }
                            continue;
                        }
                    }
                    // A reply that was stopped, or that held nothing, is read by no one.
                    if *stopped || text.trim().is_empty() {
                        self.ask_ended(*ask);
                    }
                    if let Some(at) = self.walking.iter().position(|w| w.0 == *ask) {
                        let (_, key, (first, last)) = self.walking.remove(at);
                        let steps = if *stopped { Vec::new() } else { recon_ai::cards::parse_walk(text, first, last) };
                        let here = self.drawer.walk_key().is_some_and(|(k, _)| k == key);
                        // A later part of a walkthrough that is already kept goes on from its end.
                        let more = self.walks.get(&key).and_then(|(kept, _)| kept.last()).is_some_and(|s| first > s.to);
                        if steps.is_empty() {
                            // What came back is in the panel, which is where to look.
                            if here {
                                self.drawer.walk_failed();
                            }
                            self.show_answer(*ask);
                        } else if more {
                            if here && self.drawer.walking() {
                                self.drawer.extend_walk(&steps, last, self.now);
                            }
                            if let Some((kept, asked_to)) = self.walks.get_mut(&key) {
                                kept.extend(steps);
                                *asked_to = last;
                            }
                        } else {
                            if here {
                                self.drawer.start_walk(steps.clone(), last);
                            }
                            self.walks.insert(key, (steps, last));
                        }
                    }
                    if let Some(at) = self.tours.iter().position(|t| t.0 == *ask) {
                        let (_, path, stops) = self.tours.remove(at);
                        let lines = recon_ai::cards::parse_tour(text, stops);
                        if !*stopped && lines.iter().any(|l| !l.is_empty()) {
                            self.narrations.insert(path, lines.into_iter().map(Into::into).collect());
                        }
                    }
                }
                AiEvent::Failed { ask, why } => {
                    if let Some((_, false)) = self.card_asks.remove(ask) {
                        continue;
                    }
                    // The timeline says why itself, where it was asked for.
                    if self.timeline_ask == Some(*ask) {
                        self.timeline_failed(why.clone());
                    }
                    match self.told(*ask, None) {
                        Some(false) => continue,
                        // Why it failed is in the panel, which is where to look.
                        Some(true) => self.show_answer(*ask),
                        None => {}
                    }
                    if self.start_ask == Some(*ask) || self.domains_ask == Some(*ask) {
                        self.ask_ended(*ask);
                        self.show_answer(*ask);
                    }
                    if let Some(at) = self.walking.iter().position(|w| w.0 == *ask) {
                        let (_, key, _) = self.walking.remove(at);
                        if self.drawer.walk_key().is_some_and(|(k, _)| k == key) {
                            self.drawer.walk_failed();
                        }
                        self.show_answer(*ask);
                    }
                    if let Some(at) = self.tours.iter().position(|t| t.0 == *ask) {
                        self.tours.remove(at);
                        // The narration is shown on the map; why there is none is said in the panel.
                        self.show_answer(*ask);
                    }
                }
                _ => {}
            }
            let settled = matches!(event, AiEvent::Done { .. });
            self.chat.on_event(event);
            if settled {
                self.save_chat();
            }
        }
        any
    }

    /// Keeps the conversation beside the index, so that it is there at the next launch.
    fn save_chat(&self) {
        let Some(engine) = &self.engine else { return };
        let path = engine.db.with_extension("chat.json");
        let tmp = path.with_extension("json.tmp");
        if serde_json::to_vec(&self.chat.kept()).ok().and_then(|bytes| std::fs::write(&tmp, bytes).ok()).is_some() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }

    /// Whether the model can be asked what the selected item is for.
    pub(crate) fn can_explain(&self) -> bool {
        self.picked().is_some()
    }

    /// Talks about the selected item, and asks what it is for unless that has been said.
    pub fn explain(&mut self) {
        let Some(subject) = self.picked().and_then(|part| self.subject_of(part.item)) else { return };
        self.now = Instant::now();
        self.show_side(Side::Ask);
        self.talk_about(subject);
        if !self.chat.explained(&self.chat.subject.key) {
            self.explain_it();
        }
    }

    /// Asks what the thing being talked about is for.
    fn explain_it(&mut self) {
        self.now = Instant::now();
        let key = self.chat.subject.key.clone();
        let Some((place, key)) = self.item_called(&key).and_then(|item| self.place_of(Part::of(item))) else { return };
        if self.spent() {
            return;
        }
        let id = self.chat.explaining();
        self.card_asks.insert(id, (key, true));
        self.send(Ask { id, kind: AskKind::Card { place }, effort: None, allowance: self.chat.left(), kept_only: false });
    }

    /// A path from an entry point is being shown and has not been narrated or asked about.
    pub(crate) fn can_narrate(&self) -> bool {
        self.pointed.is_none() && self.playing() && self.guide.current_flow().is_some() && !self.narrations.contains_key(&self.flow_id) && !self.narrating()
    }

    /// A narration of the path being shown is being written.
    pub(crate) fn narrating(&self) -> bool {
        self.tours.iter().any(|t| t.1 == self.flow_id)
    }

    /// Asks for a line about each step of the path on the map.
    pub fn narrate(&mut self) {
        if !self.can_narrate() {
            return;
        }
        let Some(flow) = self.guide.current_flow().cloned() else { return };
        self.now = Instant::now();
        if self.spent() {
            return;
        }
        let id = self.chat.requested("", &format!("Tour of {} to {}", self.flow_title, self.flow_touch));
        self.tours.push((id, self.flow_id.clone(), flow.hops.len()));
        self.send(Ask { id, kind: AskKind::Tour { flow }, effort: None, allowance: self.chat.left(), kept_only: false });
    }

    /// Starts a walkthrough of the code in the drawer, or ends the one that
    /// is on. One that was written before is shown at once; otherwise the
    /// model is asked, once, and the result is kept.
    pub fn walk(&mut self) {
        self.now = Instant::now();
        if self.drawer.walking() {
            self.drawer.end_walk();
            return;
        }
        if self.drawer.can_walk().is_none() {
            return;
        }
        let (Some(place), Some((key, range))) = (self.walk_place(), self.drawer.walk_key()) else { return };
        if let Some((steps, asked_to)) = self.walks.get(&key) {
            self.drawer.start_walk(steps.clone(), *asked_to);
            return;
        }
        if self.spent() {
            return;
        }
        let about = self.known_as(&place);
        let id = self.chat.requested(&about, &format!("Walkthrough of {}", place.name));
        self.walking.push((id, key, range));
        self.drawer.walk_asked();
        self.send(Ask { id, kind: AskKind::Walk { place, from: 0 }, effort: None, allowance: self.chat.left(), kept_only: false });
    }

    /// What a walkthrough of the code in the drawer is asked about.
    fn walk_place(&mut self) -> Option<Place> {
        let mut place = self.drawer.walk_place().cloned()?;
        // The same function is reached from the map, from a path and from a
        // citation under slightly different titles. It is asked about under
        // the one name the index has for it, so it is only ever asked once.
        if place.sym.is_some()
            && let Some(found) = self.reader().and_then(|r| query::place(r, &format!("{}:{}", place.path, place.line)).ok())
            && found.sym == place.sym
        {
            place.name = found.name;
        }
        Some(place)
    }

    /// The key of a place on the map, made known as something to talk about.
    /// The whole repository's if the map does not have it.
    fn known_as(&mut self, place: &Place) -> String {
        let file = self.scene.as_ref().and_then(|s| s.file_item(&place.path));
        let item = match (file, place.sym) {
            (Some(file), Some(sym)) if self.load_file(file) => self.scene.as_ref().and_then(|s| s.sym_item(file, sym)).or(Some(file)),
            _ => file,
        };
        let Some(subject) = item.and_then(|item| self.subject_of(item)) else { return String::new() };
        self.chat.know(&subject);
        subject.key
    }

    /// Moves a walkthrough on a step. Past its last step it goes on to the
    /// rest of a function too long to take in one part, and after that, on
    /// a path, to the function at the next stop.
    pub fn walk_on(&mut self) {
        self.now = Instant::now();
        if self.drawer.walk_step(true, self.now) {
            return;
        }
        if let Some(range) = self.drawer.walk_more() {
            let (Some(place), Some((key, _))) = (self.walk_place(), self.drawer.walk_key()) else { return };
            if self.spent() {
                return;
            }
            let about = self.known_as(&place);
            let id = self.chat.requested(&about, &format!("Walkthrough of {} from line {}", place.name, range.0));
            self.walking.push((id, key, range));
            self.drawer.walk_more_asked();
            self.send(Ask { id, kind: AskKind::Walk { place, from: range.0 }, effort: None, allowance: self.chat.left(), kept_only: false });
            return;
        }
        if self.drawer.walk_next().is_some()
            && let Some(next) = self.play.as_ref().filter(|p| !p.leaving && p.step + 1 < p.steps()).map(|p| p.step + 1)
        {
            // The drawer is open, so the next stop's code takes its place.
            self.go_step(next);
            self.walk();
        }
    }

    /// Does what a click in the chat asked for.
    pub fn chat_hit(&mut self, hit: Hit) {
        self.now = Instant::now();
        // A place an answer cites is shown on the map, which the timeline is over.
        if self.timeline.is_open() && matches!(hit, Hit::Cite { .. } | Hit::Map(_)) {
            self.show_timeline(false);
        }
        match hit {
            Hit::Cite { path, line } => self.go_cite(&path, line),
            Hit::Sent(msg) => self.inspect(msg),
            Hit::Map(msg) => self.map_answer(msg),
            Hit::Suggest(n) => {
                if let Some(question) = self.chat.tips().get(n).cloned() {
                    self.ask(&question);
                }
            }
            Hit::Explain => self.explain_it(),
            Hit::Again(msg) if !self.chat.busy() && !self.chat.over_cap() => {
                if let Some(question) = self.chat.take_back(msg) {
                    self.ask(&question);
                }
            }
            Hit::Again(_) | Hit::List => {}
            Hit::Turn(key) => self.talk_again(&key),
            Hit::Switch => self.face(),
            Hit::Settings => self.toggle_settings(),
            Hit::Act(act) => self.act(act),
            Hit::Input => self.chat.typing = true,
            Hit::Send => {
                let question = self.chat.input.text.clone();
                if self.ask(&question) {
                    self.chat.input.take();
                }
            }
            Hit::Stop => self.stop_answer(),
            Hit::Fold(msg) => self.chat.fold(msg),
            Hit::Clear => {
                if self.chat.clear() {
                    if let Some(ai) = &self.ai {
                        ai.forget();
                    }
                    self.save_chat();
                }
            }
        }
    }

    /// What the box to type in says while it is empty.
    pub(crate) fn hint(&self) -> String {
        if self.chat.over_cap() {
            return "The session's token limit is used up".into();
        }
        let subject = &self.chat.subject;
        // A path is followed in the repository's conversation.
        let step = self.play.as_ref().filter(|p| !p.leaving && subject.key.is_empty() && self.pointed.is_none()).map(|p| p.step);
        if let (Some(step), Some(flow)) = (step, flow_of(&self.pointed, &self.guide))
            && let Some(hop) = flow.hops.get(step)
        {
            return format!("Ask about step {}, {}", step + 1, short(&hop.name));
        }
        format!("Ask {}about {}", if self.chat.asked_here() { "more " } else { "" }, subject.name)
    }

    /// What is selected on the map, if that is not what is being talked about.
    pub(crate) fn selected_beside(&self) -> Option<String> {
        let item = self.picked().filter(|_| !self.playing())?.item;
        let subject = self.subject_of(item).filter(|s| s.key != self.chat.subject.key)?;
        Some(subject.name)
    }

    /// Follows a citation: opens the code it names with the line marked and,
    /// if the map is what is shown, selects where it is on it.
    pub fn go_cite(&mut self, path: &str, line: u32) {
        self.go_line(path, line, "Cited in the answer".to_string(), false);
    }

    /// Plays on the map the places an answer pointed at or, failing that, cites.
    pub fn map_answer(&mut self, msg: usize) {
        let Some(mut places) = self.chat.msgs.get(msg).map(|m| m.places.clone()) else { return };
        if places.is_empty() {
            let cited = self.chat.cites_of(msg);
            if let Some(reader) = self.reader() {
                places = cited.iter().filter_map(|c| query::place(reader, c).ok()).collect();
            }
        }
        self.point_at(&places);
    }

    /// Shows places on the map in the order given: one is selected, several
    /// become a path with numbered stops that plays like one from an entry point.
    pub fn point_at(&mut self, places: &[Place]) {
        self.now = Instant::now();
        let mut hops: Vec<query::Hop> = Vec::new();
        for p in places {
            let known = self.scene.as_ref().is_some_and(|s| s.file_item(&p.path).is_some());
            if !known || hops.last().is_some_and(|h| h.path == p.path && h.sym == p.sym) {
                continue;
            }
            hops.push(query::Hop { sym: p.sym, name: p.name.clone(), path: p.path.clone(), line: p.line, prov: 0, via_line: 0, rendered: false });
        }
        if hops.is_empty() {
            return;
        }
        self.close_flow();
        if let [one] = hops.as_slice() {
            let (path, sym) = (one.path.clone(), one.sym);
            self.show_map();
            self.show_place(&path, sym);
            return;
        }
        self.pointed = Some(query::Flow { hops, boundaries: Vec::new(), tables: Vec::new(), name_matched: 0 });
        self.flow_title = "Pointed out in the answer".into();
        self.flow_touch = "".into();
        self.flow_id.clear();
        self.lay_way(0, false);
    }

    /// Shows exactly what was put in front of the model for one message.
    pub fn inspect(&mut self, msg: usize) {
        let Some(m) = self.chat.msgs.get(msg) else { return };
        let Some(sent) = &m.sent else { return };
        let width = (((self.side_rect().1 - 78.0) / 7.8) as usize).max(28);
        let mut lines: Vec<String> = Vec::new();
        let mut heads: Vec<u32> = Vec::new();
        let mut section = |title: String, body: &str| {
            if body.trim().is_empty() {
                return;
            }
            if !lines.is_empty() {
                lines.push(String::new());
            }
            heads.push(lines.len() as u32 + 1);
            lines.push(format!("{title}  \u{b7}  about {} tokens", query::approx_tokens(body)));
            lines.extend(wrap_chars(body.trim_end(), width));
        };
        if sent.new_thread {
            section("INSTRUCTIONS".into(), &sent.base);
            section("STANDING NOTES AND REPOSITORY MAP".into(), &sent.developer);
            section("TOOL DEFINITIONS".into(), &sent.tools);
        }
        section("MESSAGE".into(), &sent.message);
        for (n, call) in sent.calls.iter().enumerate() {
            section(format!("LOOKUP {}: {} {}", n + 1, call.name, call.items.join(", ")), &call.result);
        }
        if !sent.requests.is_empty() {
            let table: Vec<String> = sent
                .requests
                .iter()
                .enumerate()
                .map(|(n, u)| format!("{}: {} in, {} of it cached; {} out", n + 1, u.input, u.cached, u.output))
                .collect();
            if !lines.is_empty() {
                lines.push(String::new());
            }
            heads.push(lines.len() as u32 + 1);
            lines.push("WHAT EACH REQUEST USED, AS CODEX REPORTED IT".to_string());
            lines.extend(table);
        }
        let note = if m.from_cache {
            "Nothing was sent this time: the result was kept from when this was last asked"
        } else if sent.new_thread {
            "This began a conversation, so the instructions went with it"
        } else {
            "Sent into a conversation under way: its instructions, map and tool definitions went once, at its start"
        };
        let place = format!(
            "{} requests  \u{b7}  {} in, {} of it cached  \u{b7}  {} out",
            m.usage.requests, m.usage.input, m.usage.cached, m.usage.output
        );
        let shown = Shown {
            title: "What was sent".into(),
            place: place.into(),
            note: note.into(),
            start: 1,
            lines: lines.iter().map(|l| Shown::tidy(l)).collect(),
            cut: 0,
            calls: heads,
            writes: Vec::new(),
            changed: Vec::new(),
            aside: true,
            walk_of: None,
            next: None,
        };
        self.drawer.show(shown);
        self.show_side(Side::Code);
    }
}

impl EntityInputHandler for MapView {
    fn text_for_range(&mut self, range: Range<usize>, adjusted: &mut Option<Range<usize>>, _window: &mut Window, _cx: &mut Context<Self>) -> Option<String> {
        let input = self.field();
        let (start, end) = (input.from_utf16(range.start), input.from_utf16(range.end));
        *adjusted = Some(input.to_utf16(start)..input.to_utf16(end));
        Some(input.text[start..end].to_string())
    }

    fn selected_text_range(&mut self, _ignore_disabled: bool, _window: &mut Window, _cx: &mut Context<Self>) -> Option<UTF16Selection> {
        let at = self.field().to_utf16(self.field().cursor);
        Some(UTF16Selection { range: at..at, reversed: false })
    }

    fn marked_text_range(&self, _window: &mut Window, _cx: &mut Context<Self>) -> Option<Range<usize>> {
        let input = self.field();
        input.marked.as_ref().map(|m| input.to_utf16(m.start)..input.to_utf16(m.end))
    }

    fn unmark_text(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {
        self.field_mut().marked = None;
    }

    fn replace_text_in_range(&mut self, range: Option<Range<usize>>, text: &str, _window: &mut Window, cx: &mut Context<Self>) {
        if !self.chat.typing && !self.guide.finding {
            return;
        }
        let finding = self.guide.finding;
        let input = self.field_mut();
        let range = range.map(|r| input.from_utf16(r.start)..input.from_utf16(r.end));
        let text: String = text.chars().filter(|c| !c.is_control() || (*c == '\n' && !finding)).collect();
        input.replace(range, &text);
        self.found_again();
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        new_text: &str,
        _new_selected: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.chat.typing && !self.guide.finding {
            return;
        }
        let input = self.field_mut();
        let range = range.map(|r| input.from_utf16(r.start)..input.from_utf16(r.end));
        input.replace(range, new_text);
        input.marked = (!new_text.is_empty()).then(|| input.cursor - new_text.len()..input.cursor);
        self.found_again();
        cx.notify();
    }

    fn bounds_for_range(&mut self, _range: Range<usize>, _element: Bounds<Pixels>, _window: &mut Window, _cx: &mut Context<Self>) -> Option<Bounds<Pixels>> {
        Some(bounds(&if self.guide.finding { self.guide.field } else { self.chat.input_rect }))
    }

    fn character_index_for_point(&mut self, _point: gpui::Point<Pixels>, _window: &mut Window, _cx: &mut Context<Self>) -> Option<usize> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_sent_is_wrapped_without_losing_its_shape() {
        let text = "crates/core  dir  21 files  uses ignore, grep-printer\n\n    indented line that is long enough to wrap\nshort";
        let lines = wrap_chars(text, 24);
        assert!(lines.iter().all(|l| l.chars().count() <= 24), "{lines:?}");
        assert_eq!(lines.iter().filter(|l| l.is_empty()).count(), 1);
        assert!(lines.iter().filter(|l| l.contains("indented") || l.contains("wrap")).all(|l| l.starts_with("    ")));
        assert_eq!(lines.last().map(String::as_str), Some("short"));
        // A word longer than the line is kept whole rather than cut.
        assert_eq!(wrap_chars("a_very_long_identifier_name x", 8), vec!["a_very_long_identifier_name", "x"]);
    }
}
