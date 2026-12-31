//! The conversations with the model, on a thread of their own. The window sends
//! questions and reads events and never waits. Codex is started the first
//! time something is asked and then kept, so later questions skip its
//! start-up.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use recon_core::query::{Flow, Place};
use recon_core::store::Store;
use serde_json::{Value, json};

use crate::broker::{self, Topic, Turn};
use crate::cards::{self, Cache};
use crate::codex::{self, Client, Incoming};
use crate::timeline;
use crate::tools::{self, Call, Tools};

/// How long one answer may take before it is given up on.
const TURN_LIMIT: Duration = Duration::from_secs(300);

#[derive(Clone, Default)]
pub struct Options {
    /// The Codex binary to run. None looks for the newest one installed.
    pub codex: Option<PathBuf>,
    /// None uses the user's Codex default.
    pub model: Option<String>,
    /// Write every protocol message to this file.
    pub raw_log: Option<PathBuf>,
    /// Answer from a fixed text without starting Codex, for working on the
    /// window without spending anything.
    pub fake: bool,
    /// Retire a conversation's thread once a request's input passes this
    /// many tokens. None uses the broker's limit.
    pub thread_tokens: Option<i64>,
}

/// Token counts as Codex reports them, for one model request or summed.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Usage {
    pub input: i64,
    pub cached: i64,
    pub output: i64,
    pub requests: u32,
}

impl Usage {
    fn from(v: &Value) -> Usage {
        let n = |k: &str| v.get(k).and_then(Value::as_i64).unwrap_or(0);
        Usage { input: n("inputTokens"), cached: n("cachedInputTokens"), output: n("outputTokens"), requests: 1 }
    }

    pub fn add(&mut self, other: &Usage) {
        self.input += other.input;
        self.cached += other.cached;
        self.output += other.output;
        self.requests += other.requests;
    }

    /// Input that was not served from the provider's cache.
    pub fn fresh(&self) -> i64 {
        self.input - self.cached
    }

    pub fn total(&self) -> i64 {
        self.input + self.output
    }
}

pub enum Kind {
    /// A question, what it is about, and a few lines on where the user is looking.
    Chat { topic: Topic, question: String, looking_at: Vec<String> },
    /// What one part of the code is for.
    Card { place: Place },
    /// A line of narration for each stop of a path.
    Tour { flow: Flow },
    /// One function, or the top of a file, taken a few lines at a time.
    /// `from` is the line a later part of a long one goes on from; 0 for the first part.
    Walk { place: Place, from: u32 },
    /// Where someone new to the repository should start.
    Start,
    /// The map's parts grouped into areas of responsibility.
    Domains,
    /// How the project was built, from a history that has already been read
    /// and boiled down, the parts it was read against, and the domains the
    /// map is grouped into, if it is.
    Timeline { history: std::sync::Arc<recon_core::history::History>, parts: Vec<cards::Part>, domains: Vec<cards::Domain> },
    /// What a change comes to. `since` says what it is compared with, and
    /// `digest` is the change as the index and git describe it.
    Changes { since: String, digest: String },
}

pub struct Ask {
    /// Chosen by the caller; every event about this request carries it.
    pub id: u64,
    pub kind: Kind,
    /// Reasoning effort. None uses the user's Codex default for a question
    /// and "low" for cards and tours.
    pub effort: Option<String>,
    /// Tokens the session may still use, if it has a limit. Once answering
    /// this request has used that many, further lookups are refused and
    /// the model answers from what it has.
    pub allowance: Option<i64>,
    /// Answer only if the result was kept from before, and send nothing
    /// otherwise. For cards, tours, walkthroughs and the guide's two lists.
    pub kept_only: bool,
}

/// Exactly what one request put in front of the model.
#[derive(Clone, Default, Debug)]
pub struct Sent {
    pub base: String,
    pub developer: String,
    /// The tool definitions, as JSON. Empty for cards and tours.
    pub tools: String,
    pub message: String,
    pub calls: Vec<Call>,
    /// One entry per model request.
    pub requests: Vec<Usage>,
    /// This request started a thread, so the instructions were sent anew.
    pub new_thread: bool,
}

pub enum Event {
    /// Codex is running and a thread has started.
    Ready { model: String, server: String },
    /// The model started a new message: what it streamed before was a note
    /// on the way, not the answer.
    Begin { ask: u64 },
    Delta { ask: u64, text: String },
    /// The model looked something up in the index.
    Looked { ask: u64, call: Call },
    /// The model pointed at places on the map.
    Show { ask: u64, places: Vec<Place> },
    /// One model request finished.
    Usage { ask: u64, usage: Usage },
    Done { ask: u64, text: String, sent: Sent, from_cache: bool, stopped: bool },
    /// What a `Start` request came to, read from its reply. Follows `Done`.
    Start { ask: u64, found: cards::Suggested },
    /// What a `Domains` request came to. Follows `Done`.
    Domains { ask: u64, found: Vec<cards::Domain> },
    /// What a `Timeline` request came to. Follows `Done`.
    Timeline { ask: u64, found: timeline::Timeline },
    /// A request for a kept result only: there was none, and nothing was sent.
    Absent { ask: u64 },
    Failed { ask: u64, why: String },
}

enum Cmd {
    Ask(Ask),
    Stop,
    Forget,
    Recall(HashMap<String, Vec<Turn>>),
}

pub struct Session {
    cmds: Sender<Cmd>,
    events: Receiver<Event>,
}

impl Session {
    pub fn start(root: &Path, db: &Path, options: Options) -> Result<Session> {
        if let Some(log) = &options.raw_log {
            std::fs::File::create(log)?;
        }
        let (cmds, cmd_rx) = channel();
        let (event_tx, events) = channel();
        let worker = Worker {
            repo: root.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
            root: root.to_path_buf(),
            db: db.to_path_buf(),
            cache: Cache::open(&cards::cache_path(db)),
            tools: Tools::new(db, root),
            options,
            cmds: cmd_rx,
            events: event_tx,
            waiting: VecDeque::new(),
            client: None,
            model: String::new(),
            thread: None,
            turns: HashMap::new(),
            allowance: None,
            forget_pending: false,
            stood_in: HashMap::new(),
        };
        std::thread::Builder::new().name("recon-ai".into()).spawn(move || worker.run())?;
        Ok(Session { cmds, events })
    }

    pub fn ask(&self, ask: Ask) {
        let _ = self.cmds.send(Cmd::Ask(ask));
    }

    /// Stops the answer being written. What has arrived is kept.
    pub fn stop(&self) {
        let _ = self.cmds.send(Cmd::Stop);
    }

    /// Forgets every conversation: the next question begins a new thread
    /// that is told nothing of them.
    pub fn forget(&self) {
        let _ = self.cmds.send(Cmd::Forget);
    }

    /// Tells the session what was asked and answered before it started, by
    /// the key of what it was about, so that a follow-up to a conversation
    /// from an earlier launch has something to follow.
    pub fn recall(&self, turns: HashMap<String, Vec<Turn>>) {
        let _ = self.cmds.send(Cmd::Recall(turns));
    }

    /// What has happened since the last call. Never waits.
    pub fn poll(&self) -> Vec<Event> {
        self.events.try_iter().collect()
    }

    /// The next event, for a caller with nothing else to do. None after `wait`.
    pub fn next(&self, wait: Duration) -> Option<Event> {
        match self.events.recv_timeout(wait) {
            Ok(event) => Some(event),
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => None,
        }
    }
}

struct Thread {
    id: String,
    developer: String,
    /// What it has been told that its questions are about. One about
    /// anything else starts a thread of its own.
    topic: Topic,
    /// Input tokens of the last request made on it.
    last_input: i64,
}

struct Worker {
    repo: String,
    root: PathBuf,
    db: PathBuf,
    options: Options,
    cmds: Receiver<Cmd>,
    events: Sender<Event>,
    /// Requests that arrived while another was being answered.
    waiting: VecDeque<Ask>,
    client: Option<Client>,
    model: String,
    thread: Option<Thread>,
    tools: Tools,
    /// What was asked and answered, by the key of what it was about.
    turns: HashMap<String, Vec<Turn>>,
    cache: Cache,
    /// What the request being answered may still spend.
    allowance: Option<i64>,
    /// Everything was to be forgotten while an answer was being written.
    forget_pending: bool,
    /// What the stand-in has written, so that it too can say "kept". Never
    /// saved: made-up text must not be found later as a real result.
    stood_in: HashMap<String, String>,
}

struct Answer {
    text: String,
    requests: Vec<Usage>,
    stopped: bool,
}

impl Worker {
    fn run(mut self) {
        loop {
            let ask = match self.waiting.pop_front() {
                Some(ask) => ask,
                None => match self.cmds.recv() {
                    Ok(Cmd::Ask(ask)) => ask,
                    Ok(Cmd::Stop) => continue,
                    Ok(Cmd::Forget) => {
                        self.forget();
                        continue;
                    }
                    Ok(Cmd::Recall(turns)) => {
                        if self.turns.is_empty() {
                            self.turns = turns;
                        }
                        continue;
                    }
                    Err(_) => return,
                },
            };
            let id = ask.id;
            self.allowance = ask.allowance;
            let result = if self.options.fake { self.fake(ask) } else { self.answer(ask) };
            if let Err(e) = result {
                // After a failure nothing about the server or its thread is
                // taken on trust: the next request starts both again. What
                // was asked and answered before is kept for the recap.
                self.client = None;
                self.thread = None;
                self.tools.forget();
                self.send(Event::Failed { ask: id, why: format!("{e:#}") });
            }
            if std::mem::take(&mut self.forget_pending) {
                self.forget();
            }
        }
    }

    fn send(&self, event: Event) {
        let _ = self.events.send(event);
    }

    fn forget(&mut self) {
        self.retire();
        self.turns.clear();
    }

    /// Lets go of the conversation's thread, and of the record of what it
    /// was shown. The server is told, so it need not keep the thread.
    fn retire(&mut self) {
        if let (Some(thread), Some(client)) = (self.thread.take(), self.client.as_mut()) {
            let _ = client.call("thread/unsubscribe", json!({ "threadId": thread.id }));
        }
        self.tools.forget();
    }

    fn answer(&mut self, ask: Ask) -> Result<()> {
        match ask.kind {
            Kind::Chat { topic, question, looking_at } => self.chat(ask.id, topic, &question, &looking_at, ask.effort),
            Kind::Card { place } => {
                let store = Store::open_reader(&self.db)?;
                let prompt = cards::card_prompt(&store, &self.root, &self.repo, &place)?;
                drop(store);
                self.narrate(ask.id, "card", prompt, ask.effort, ask.kept_only).map(|_| ())
            }
            Kind::Tour { flow } => {
                let prompt = cards::tour_prompt(&self.root, &self.repo, &flow);
                self.narrate(ask.id, "tour", prompt, ask.effort, ask.kept_only).map(|_| ())
            }
            Kind::Walk { place, from } => {
                let store = Store::open_reader(&self.db)?;
                let (prompt, _) = cards::walk_prompt(&store, &self.root, &self.repo, &place, from)?;
                drop(store);
                self.narrate(ask.id, "walk", prompt, ask.effort, ask.kept_only).map(|_| ())
            }
            Kind::Changes { since, digest } => {
                let prompt = cards::changes_prompt(&self.repo, &since, &digest);
                self.narrate(ask.id, "changes", prompt, ask.effort, ask.kept_only).map(|_| ())
            }
            Kind::Start => {
                let store = Store::open_reader(&self.db)?;
                let (prompt, spots) = cards::start_prompt(&store, &self.repo)?;
                drop(store);
                if let Some(text) = self.narrate(ask.id, "start", prompt, ask.effort, ask.kept_only)? {
                    self.send(Event::Start { ask: ask.id, found: cards::parse_start(&text, &spots) });
                }
                Ok(())
            }
            Kind::Domains => {
                let store = Store::open_reader(&self.db)?;
                let (prompt, parts) = cards::domains_prompt(&store, &self.repo)?;
                drop(store);
                if let Some(text) = self.narrate(ask.id, "domains", prompt, ask.effort, ask.kept_only)? {
                    self.send(Event::Domains { ask: ask.id, found: cards::parse_domains(&text, &parts) });
                }
                Ok(())
            }
            Kind::Timeline { history, parts, domains } => {
                let (prompt, numbered) = timeline::prompt(&self.repo, &history, &parts, &domains);
                if let Some(text) = self.narrate(ask.id, "timeline", prompt.clone(), ask.effort, ask.kept_only)? {
                    let found = timeline::parse(&text, &history, &numbered);
                    // A reply nothing could be read from is not kept: asked
                    // again, the model is asked again and not the cache.
                    if found.milestones.is_empty() {
                        self.let_go("timeline", &prompt);
                    }
                    self.send(Event::Timeline { ask: ask.id, found });
                }
                Ok(())
            }
        }
    }

    /// Starts Codex if it is not running and checks that someone is signed in.
    fn client(&mut self) -> Result<&mut Client> {
        if self.client.is_none() {
            let codex = match &self.options.codex {
                Some(path) => path.clone(),
                None => codex::find()?.0,
            };
            let mut client = Client::spawn(&codex, self.options.raw_log.as_deref())?;
            client.call(
                "initialize",
                json!({
                    "clientInfo": { "name": "recon", "title": "Recon", "version": env!("CARGO_PKG_VERSION") },
                    "capabilities": { "experimentalApi": true },
                }),
            )?;
            client.notify("initialized", json!({}))?;
            let account = client.call("account/read", json!({}))?;
            if account.pointer("/account/type").and_then(Value::as_str).unwrap_or("none") == "none" {
                bail!("Codex is not signed in. Run `codex login` in a terminal, then ask again");
            }
            self.client = Some(client);
        }
        Ok(self.client.as_mut().expect("just set"))
    }

    /// Starts a thread that holds nothing but what is given here.
    fn start_thread(&mut self, base: &str, developer: &str, with_tools: bool) -> Result<String> {
        let mut params = json!({
            "cwd": self.root,
            "ephemeral": true,
            "approvalPolicy": "never",
            "sandbox": "read-only",
            "baseInstructions": base,
            "developerInstructions": developer,
            "dynamicTools": if with_tools { tools::specs() } else { json!([]) },
            "environments": [],
            "isolatedDynamicTools": true,
        });
        if let Some(model) = &self.options.model {
            params["model"] = json!(model);
        }
        let started = self.client()?.call("thread/start", params)?;
        if started.get("isolatedDynamicTools").and_then(Value::as_bool) != Some(true) {
            bail!("this Codex did not confirm an isolated thread. Recon needs Codex 0.179.0 or later");
        }
        let id = started.pointer("/thread/id").and_then(Value::as_str).ok_or_else(|| anyhow!("Codex returned no thread"))?.to_string();
        let model = started.get("model").and_then(Value::as_str).unwrap_or("").to_string();
        if model != self.model {
            self.model = model.clone();
            self.send(Event::Ready { model, server: String::new() });
        }
        Ok(id)
    }

    fn chat(&mut self, ask: u64, topic: Topic, question: &str, looking_at: &[String], effort: Option<String>) -> Result<()> {
        // A thread that has grown long is retired: the next one is told a
        // short recap instead of carrying every earlier lookup with it.
        let limit = self.options.thread_tokens.unwrap_or(broker::THREAD_TOKENS);
        if self.thread.as_ref().is_some_and(|t| t.last_input > limit || t.topic.key != topic.key) {
            self.retire();
        }
        self.tools.begin(tools::MAX_CALLS)?;
        let new_thread = self.thread.is_none();
        if new_thread {
            let map = self.tools.store().map(broker::repo_map).transpose()?.unwrap_or_default();
            let developer = format!("{}\n\nThe repository, {}:\n{map}", broker::DEVELOPER, self.repo);
            let id = self.start_thread(broker::BASE, &developer, true)?;
            self.thread = Some(Thread { id, developer, topic: Topic::default(), last_input: 0 });
        }
        let turns = self.turns.get(&topic.key).filter(|_| new_thread).map(Vec::as_slice).unwrap_or_default();
        let thread = self.thread.as_mut().expect("just set");
        let message = broker::message(&topic, thread.topic == topic, turns, looking_at, question);
        thread.topic = topic.clone();
        let (thread_id, developer) = (thread.id.clone(), thread.developer.clone());
        let answer = self.turn(ask, &thread_id, &message, effort)?;
        if let (Some(thread), Some(last)) = (&mut self.thread, answer.requests.last()) {
            thread.last_input = last.input;
        }
        if !answer.text.trim().is_empty() {
            self.turns.entry(topic.key).or_default().push(Turn { question: question.to_string(), answer: answer.text.clone() });
        }
        let sent = Sent {
            base: broker::BASE.to_string(),
            developer,
            tools: serde_json::to_string_pretty(&tools::specs()).unwrap_or_default(),
            message,
            calls: self.tools.log.clone(),
            requests: answer.requests,
            new_thread,
        };
        self.send(Event::Done { ask, text: answer.text, sent, from_cache: false, stopped: answer.stopped });
        Ok(())
    }

    /// A card or a tour: one message with the facts in it, no tools, and the
    /// result kept under a fingerprint of what was sent. Returns the whole
    /// reply, or None if there is none to read: it was stopped, or only a
    /// kept one was wanted and there was not one.
    fn narrate(&mut self, ask: u64, kind: &str, prompt: String, effort: Option<String>, kept_only: bool) -> Result<Option<String>> {
        let sent = |requests: Vec<Usage>| Sent {
            base: broker::NARRATOR.to_string(),
            message: prompt.clone(),
            requests,
            new_thread: true,
            ..Sent::default()
        };
        // Before any thread exists, the model is taken to be the one the
        // last result came from, so a kept result costs nothing at all.
        let guess = self.options.model.clone().unwrap_or_else(|| if self.model.is_empty() { self.cache.model.clone() } else { self.model.clone() });
        if let Some(text) = self.cache.get(&cards::fingerprint(kind, &guess, &prompt)) {
            let text = text.to_string();
            self.send(Event::Done { ask, text: text.clone(), sent: sent(Vec::new()), from_cache: true, stopped: false });
            return Ok(Some(text));
        }
        if kept_only {
            self.send(Event::Absent { ask });
            return Ok(None);
        }
        // No lookups are given, so the index need not be there: a timeline
        // can be written for a folder that has not been indexed.
        self.tools.begin_without_lookups();
        let thread = self.start_thread(broker::NARRATOR, "", false)?;
        let key = cards::fingerprint(kind, &self.model, &prompt);
        if let Some(text) = self.cache.get(&key) {
            let text = text.to_string();
            self.send(Event::Done { ask, text: text.clone(), sent: sent(Vec::new()), from_cache: true, stopped: false });
            return Ok(Some(text));
        }
        let answer = self.turn(ask, &thread, &prompt, Some(effort.unwrap_or_else(|| "low".to_string())))?;
        // The thread has done its one job.
        let _ = self.client()?.call("thread/unsubscribe", json!({ "threadId": thread }));
        if !answer.stopped && !answer.text.trim().is_empty() {
            self.cache.model = self.model.clone();
            self.cache.put(key, answer.text.clone());
        }
        let whole = (!answer.stopped && !answer.text.trim().is_empty()).then(|| answer.text.clone());
        self.send(Event::Done { ask, text: answer.text, sent: sent(answer.requests), from_cache: false, stopped: answer.stopped });
        Ok(whole)
    }

    /// Lets go of what was kept for a message, under whichever model it
    /// may have been kept.
    fn let_go(&mut self, kind: &str, prompt: &str) {
        for model in [self.options.model.clone().unwrap_or_default(), self.model.clone(), self.cache.model.clone()] {
            self.cache.remove(&cards::fingerprint(kind, &model, prompt));
        }
    }

    /// Runs one turn to its end, answering tool calls and passing on what
    /// the model writes as it writes it.
    fn turn(&mut self, ask: u64, thread: &str, message: &str, effort: Option<String>) -> Result<Answer> {
        let mut params = json!({ "threadId": thread, "input": [{ "type": "text", "text": message }] });
        if let Some(effort) = effort {
            params["effort"] = json!(effort);
        }
        let started = self.client()?.call("turn/start", params)?;
        let turn = started.pointer("/turn/id").and_then(Value::as_str).unwrap_or("").to_string();
        let begun = Instant::now();

        let mut answer = Answer { text: String::new(), requests: Vec::new(), stopped: false };
        // The message being streamed; a change of item means a new message.
        let mut item = String::new();
        let mut error: Option<String> = None;
        loop {
            while let Ok(cmd) = self.cmds.try_recv() {
                match cmd {
                    Cmd::Ask(next) => self.waiting.push_back(next),
                    Cmd::Forget => self.forget_pending = true,
                    Cmd::Stop if !answer.stopped => {
                        answer.stopped = true;
                        let _ = self.client()?.call("turn/interrupt", json!({ "threadId": thread, "turnId": turn }));
                    }
                    Cmd::Stop | Cmd::Recall(_) => {}
                }
            }
            if begun.elapsed() > TURN_LIMIT {
                bail!("no answer after {} seconds", TURN_LIMIT.as_secs());
            }
            // Short waits, so a request to stop is noticed while the model thinks.
            let Some(msg) = self.client()?.next(Instant::now() + Duration::from_millis(80))? else { continue };
            match msg {
                Incoming::Request { id, method, params } => match method.as_str() {
                    "item/tool/call" => {
                        let name = params.get("tool").and_then(Value::as_str).unwrap_or("").to_string();
                        // What the request that made this call cost is not
                        // known until it ends, after the call arrives. It
                        // cost at least what the one before it did.
                        let used: i64 = answer.requests.iter().map(|u| u.total()).sum();
                        let coming = answer.requests.last().map_or(0, |u| u.input);
                        if name != "show" && self.allowance.is_some_and(|left| used + coming >= left) {
                            self.tools.end_budget();
                        }
                        let (text, places) = self.tools.call(&name, params.get("arguments").unwrap_or(&Value::Null));
                        self.client()?.respond(id, json!({ "success": true, "contentItems": [{ "type": "inputText", "text": text }] }))?;
                        if name == "show" {
                            if !places.is_empty() {
                                self.send(Event::Show { ask, places });
                            }
                        } else if let Some(call) = self.tools.log.last() {
                            self.send(Event::Looked { ask, call: call.clone() });
                        }
                    }
                    // Recon never lets Codex change anything or run anything.
                    "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
                        self.client()?.respond(id, json!({ "decision": "decline" }))?;
                    }
                    _ => self.client()?.respond_error(id, &format!("Recon does not handle {method}"))?,
                },
                Incoming::Notification { method, params } => match method.as_str() {
                    "thread/tokenUsage/updated" => {
                        if let Some(last) = params.pointer("/tokenUsage/last") {
                            let usage = Usage::from(last);
                            answer.requests.push(usage);
                            self.send(Event::Usage { ask, usage });
                            let used: i64 = answer.requests.iter().map(|u| u.total()).sum();
                            if self.allowance.is_some_and(|left| used >= left) {
                                self.tools.end_budget();
                            }
                        }
                    }
                    "item/agentMessage/delta" => {
                        let id = params.get("itemId").and_then(Value::as_str).unwrap_or("");
                        if id != item {
                            item = id.to_string();
                            if !answer.text.is_empty() {
                                answer.text.clear();
                                self.send(Event::Begin { ask });
                            }
                        }
                        let delta = params.get("delta").and_then(Value::as_str).unwrap_or("");
                        answer.text.push_str(delta);
                        self.send(Event::Delta { ask, text: delta.to_string() });
                    }
                    "item/completed" => {
                        let done = &params["item"];
                        if done.get("type").and_then(Value::as_str) == Some("agentMessage")
                            && let Some(text) = done.get("text").and_then(Value::as_str)
                            && text != answer.text
                        {
                            // The whole message is the truth if the pieces did not add up to it.
                            answer.text = text.to_string();
                            self.send(Event::Begin { ask });
                            self.send(Event::Delta { ask, text: text.to_string() });
                        }
                    }
                    "error" => {
                        let text = params.pointer("/error/message").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| params.to_string());
                        error = Some(text);
                    }
                    "turn/completed" => {
                        if let Some(e) = params.pointer("/turn/error").filter(|e| !e.is_null()) {
                            error = Some(e.get("message").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| e.to_string()));
                        }
                        if params.pointer("/turn/status").and_then(Value::as_str) == Some("interrupted") {
                            answer.stopped = true;
                        }
                        break;
                    }
                    _ => {}
                },
            }
        }
        if let Some(error) = error
            && !answer.stopped
        {
            bail!("{error}");
        }
        Ok(answer)
    }

    /// Stands in for the model: a fixed answer with lookups, a path to show
    /// and made-up token counts, written out at a reading pace.
    fn fake(&mut self, ask: Ask) -> Result<()> {
        if self.model.is_empty() {
            self.model = "stand-in".to_string();
            self.send(Event::Ready { model: self.model.clone(), server: String::new() });
        }
        if std::env::var_os("RECON_FAKE_FAIL").is_some() && !ask.kept_only {
            bail!("The stand-in was told to fail, as when the model cannot be reached");
        }
        let id = ask.id;
        // What the reply is read into, for the two requests that are read here.
        let mut spots: Vec<cards::Spot> = Vec::new();
        let mut parts: Vec<cards::Part> = Vec::new();
        let mut numbered: Vec<(usize, usize)> = Vec::new();
        let (text, message, calls, show): (String, String, Vec<Call>, Vec<&str>) = match &ask.kind {
            Kind::Chat { topic, question, looking_at } => {
                // As if each question began a thread, as most of them do.
                let turns = self.turns.get(&topic.key).map(Vec::as_slice).unwrap_or_default();
                let message = broker::message(topic, false, turns, looking_at, question);
                let call = |name: &str, item: &str, tokens: usize| Call {
                    name: name.to_string(),
                    items: vec![item.to_string()],
                    result: format!("(what the index returned for {name} {item})\n"),
                    tokens,
                };
                // A file named in RECON_FAKE_TEXT stands in for the answer, to
                // see how the window draws text a model once produced.
                let given = std::env::var_os("RECON_FAKE_TEXT").and_then(|path| std::fs::read_to_string(path).ok());
                (
                    given.unwrap_or_else(|| "A search starts in `main` (crates/core/main.rs:43), which hands the parsed arguments to `run` \
(crates/core/main.rs:77). For an ordinary search `run` calls `search` (crates/core/main.rs:107).\n\n\
`search` asks `HiArgs::walk_builder` (crates/core/flags/hiargs.rs:896) for a directory walker and builds it with \
`WalkBuilder::build` (crates/ignore/src/walk.rs:615). Each file the walker yields goes to the searcher.\n\n\
- One step, from `search` to `SearchWorker::search`, was matched by name only and may be wrong.\n\
- The parallel path through `search_parallel` was not looked at."
                        .to_string()),
                    message,
                    vec![call("trace", "main", 412), call("read", "search", 655)],
                    vec!["crates/core/main.rs:43", "crates/core/main.rs:77", "crates/core/main.rs:107", "crates/ignore/src/walk.rs:615"],
                )
            }
            Kind::Card { place } => (
                format!("{} is where this stand-in would say what the part is for, in two or three sentences drawn from its outline and from what uses it.", place.name),
                Store::open_reader(&self.db).and_then(|store| cards::card_prompt(&store, &self.root, &self.repo, place))?,
                Vec::new(),
                Vec::new(),
            ),
            Kind::Tour { flow } => (
                flow.hops.iter().enumerate().map(|(i, h)| format!("{}: What {} does on this path, in a sentence or two.", i + 1, h.name)).collect::<Vec<_>>().join("\n"),
                cards::tour_prompt(&self.root, &self.repo, flow),
                Vec::new(),
                Vec::new(),
            ),
            Kind::Walk { place, from } => {
                let (prompt, (first, last)) = Store::open_reader(&self.db).and_then(|store| cards::walk_prompt(&store, &self.root, &self.repo, place, *from))?;
                // The lines in four runs, each with a line that says nothing.
                let size = (last + 1 - first).div_ceil(4).max(1);
                let text = (first..=last)
                    .step_by(size as usize)
                    .enumerate()
                    .map(|(i, from)| format!("{from}-{}: What part {} of {} does and why, in a sentence or two that a reader can take in before moving on.", (from + size - 1).min(last), i + 1, place.name))
                    .collect::<Vec<_>>()
                    .join("\n");
                (text, prompt, Vec::new(), Vec::new())
            }
            Kind::Start => {
                let (prompt, found) = Store::open_reader(&self.db).and_then(|store| cards::start_prompt(&store, &self.repo))?;
                spots = found;
                // The first place the program starts, then the first two parts.
                let picks: Vec<usize> = (0..spots.len()).filter(|&i| i == 0 || !spots[i].entry).take(3).collect();
                let mut text = format!("About: What {} is and how its code is laid out, in the two sentences this stand-in would write.\n", self.repo);
                for i in picks {
                    text.push_str(&format!("{}: What to look for in {}, in a sentence.\n", i + 1, spots[i].name));
                }
                (text, prompt, Vec::new(), Vec::new())
            }
            Kind::Domains => {
                let (prompt, found) = Store::open_reader(&self.db).and_then(|store| cards::domains_prompt(&store, &self.repo))?;
                parts = found;
                // Three areas, the parts dealt out in turn.
                let names = ["Reading input", "The main work", "Writing output"];
                let text = names
                    .iter()
                    .enumerate()
                    .map(|(d, name)| {
                        let mine: Vec<String> = (0..parts.len()).filter(|i| i % names.len() == d).map(|i| (i + 1).to_string()).collect();
                        format!("{name} | {} | What this area is responsible for, in a sentence.", mine.join(" "))
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                (text, prompt, Vec::new(), Vec::new())
            }
            Kind::Timeline { history, parts, domains } => {
                let (prompt, found) = timeline::prompt(&self.repo, history, parts, domains);
                numbered = found;
                (timeline::stand_in(&self.repo, history, &numbered), prompt, Vec::new(), Vec::new())
            }
            Kind::Changes { since, digest } => (
                format!("What the change since {since} does taken as a whole, the places most worth reading to understand it, and what it newly reaches outside the process, in the few sentences this stand-in would write."),
                cards::changes_prompt(&self.repo, since, digest),
                Vec::new(),
                Vec::new(),
            ),
        };
        let label = match &ask.kind {
            Kind::Chat { .. } => "chat",
            Kind::Card { .. } => "card",
            Kind::Tour { .. } => "tour",
            Kind::Walk { .. } => "walk",
            Kind::Start => "start",
            Kind::Domains => "domains",
            Kind::Timeline { .. } => "timeline",
            Kind::Changes { .. } => "changes",
        };
        let key = cards::fingerprint(label, "stand-in", &message);
        let kept = self.stood_in.get(&key).cloned().filter(|_| label != "chat");
        if let Some(text) = &kept {
            let sent = Sent { base: broker::NARRATOR.to_string(), message, new_thread: true, ..Sent::default() };
            self.send(Event::Done { ask: id, text: text.clone(), sent, from_cache: true, stopped: false });
            match &ask.kind {
                Kind::Start => self.send(Event::Start { ask: id, found: cards::parse_start(text, &spots) }),
                Kind::Domains => self.send(Event::Domains { ask: id, found: cards::parse_domains(text, &parts) }),
                Kind::Timeline { history, .. } => self.send(Event::Timeline { ask: id, found: timeline::parse(text, history, &numbered) }),
                _ => {}
            }
            return Ok(());
        }
        if ask.kept_only {
            self.send(Event::Absent { ask: id });
            return Ok(());
        }
        let pause = |ms: u64| std::thread::sleep(Duration::from_millis(ms));
        let mut requests = Vec::new();
        for (n, call) in calls.iter().enumerate() {
            pause(450);
            let usage = Usage { input: 1_480 + 900 * n as i64, cached: 1_100 * n as i64, output: 60, requests: 1 };
            requests.push(usage);
            self.send(Event::Usage { ask: id, usage });
            self.send(Event::Looked { ask: id, call: call.clone() });
        }
        if !show.is_empty()
            && let Ok(store) = Store::open_reader(&self.db)
        {
            let places: Vec<Place> = show.iter().filter_map(|s| recon_core::query::place(&store, s).ok()).collect();
            if !places.is_empty() {
                self.send(Event::Show { ask: id, places });
            }
        }
        pause(300);
        let mut stopped = false;
        let mut written = String::new();
        let chars: Vec<char> = text.chars().collect();
        for piece in chars.chunks(9) {
            // As with the model: a question that arrives meanwhile waits its turn.
            while let Ok(cmd) = self.cmds.try_recv() {
                match cmd {
                    Cmd::Ask(next) => self.waiting.push_back(next),
                    Cmd::Forget => self.forget_pending = true,
                    Cmd::Stop => stopped = true,
                    Cmd::Recall(_) => {}
                }
            }
            if stopped {
                break;
            }
            let piece: String = piece.iter().collect();
            written.push_str(&piece);
            self.send(Event::Delta { ask: id, text: piece });
            pause(22);
        }
        let usage = Usage { input: 3_900, cached: 2_600, output: 240, requests: 1 };
        requests.push(usage);
        self.send(Event::Usage { ask: id, usage });
        // What is shown as sent is what the real thing would send: only the
        // answer and the token counts are made up.
        let chat = matches!(ask.kind, Kind::Chat { .. });
        let sent = if chat {
            let map = Store::open_reader(&self.db).and_then(|store| broker::repo_map(&store)).unwrap_or_default();
            Sent {
                base: broker::BASE.to_string(),
                developer: format!("{}\n\nThe repository, {}:\n{map}", broker::DEVELOPER, self.repo),
                tools: serde_json::to_string_pretty(&tools::specs()).unwrap_or_default(),
                message,
                calls,
                requests,
                new_thread: true,
            }
        } else {
            Sent { base: broker::NARRATOR.to_string(), message, requests, new_thread: true, ..Sent::default() }
        };
        if let Kind::Chat { topic, question, .. } = &ask.kind {
            self.turns.entry(topic.key.clone()).or_default().push(Turn { question: question.clone(), answer: written.clone() });
        } else if !stopped {
            self.stood_in.insert(key, written.clone());
        }
        self.send(Event::Done { ask: id, text: written.clone(), sent, from_cache: false, stopped });
        if !stopped {
            match &ask.kind {
                Kind::Start => self.send(Event::Start { ask: id, found: cards::parse_start(&written, &spots) }),
                Kind::Domains => self.send(Event::Domains { ask: id, found: cards::parse_domains(&written, &parts) }),
                Kind::Timeline { history, .. } => self.send(Event::Timeline { ask: id, found: timeline::parse(&written, history, &numbered) }),
                _ => {}
            }
        }
        Ok(())
    }
}
