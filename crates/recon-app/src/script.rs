//! A scripted session, for checking the map without a person at the window:
//! `RECON_SCRIPT="ready;shot:root;open:crates;wait:600;shot:crates;quit"`.
//!
//! Steps: `ready` (wait for the first index), `wait:<ms>`, `fit` (the whole
//! map), `open:<path>` (look into a part), `more` (list everything on the
//! last card, or put it away again),
//! `close` (go back out), `hover:<path>`, `select:<path>`, `mark` and
//! `stats:<name>` (frame times since the mark), `dump` (what is on the map,
//! as text), `shot:<name>` (a PNG in `RECON_SHOTS`, in builds with the
//! `shots` feature) and `quit`.
//!
//! For the pages: `tab:<entries|tables|changes|map>`, `onpage` (light on the
//! map what the page is about), `ways` (list the paths from where this one
//! starts), `entry:<name>` (click an entry point), `flow:<n>` (choose its nth path), `step:<n>`, `play` (play
//! or pause), `code` (open or close the code panel) and `closeflow`.
//! `click:<x>,<y>`, `double:<x>,<y>`, `point:<x>,<y>`, `wheel:<x>,<y>,<dy>` and `key:<name>` go
//! through the same handlers as the mouse and keyboard.
//!
//! For the chat: `chat` (open or close it), `type:<text>` (into the question
//! box; `key:enter` sends it), `ask:<text>`, `waitanswer` (until nothing is
//! being waited for or written out), `stopanswer`, `fresh` (the "New
//! conversation" link), `explain` (the selected
//! item), `narrate` (the path on the map), `walk` (start or end a
//! walkthrough of the code in the panel; `key:right` steps it), `inspect` (what was sent for the
//! last message), `onmap` (play the last answer's places) and `cite:<n>`
//! (follow the last answer's nth citation). `goto:<path>:<line>` opens code
//! in the panel as a citation would. Set `RECON_FAKE_AI` to answer
//! from a fixed text instead of starting Codex.
//!
//! `theme:<light|dark|system>` and `motion:<reduced|full|system>` set what
//! the Settings panel sets, without writing the settings file, and
//! `settings` puts the panel up or takes it down.
//!
//! `find:<text>` puts up the box to find things in and types into it
//! (`key:enter` takes the one marked, `key:escape` puts it away) and `paths` lists the paths from the
//! function selected on the map.
//!
//! For the model's part of the panel: `suggest:start` and `suggest:domains`
//! ask for them, `lead:<n>` follows the nth place "Start here" suggests and
//! `domain:<n>` lights the nth domain on the map (`domain:0` puts it away).
//!
//! For the timeline: `timeline` puts it up or takes it down, `timeline:go`
//! presses whatever button is waiting (to read a long history, or to have
//! the model write), `timeline:again` asks for it to be brought up to date,
//! `waittimeline` waits until git has been read and the model has written,
//! `milestone:<n>` picks the nth milestone and `timepart:<m>,<p>` goes to
//! the pth part of the mth.
//!
//! For what changed: `changes` waits for the comparison, `changes:since`
//! compares with the next thing, `changes:seen` marks all of it as seen and
//! `changes:tell` asks the model what it comes to. `changed:<n>` opens the
//! nth listed file and `changed:<n>.<m>` reads its mth function.
//! `affected:<n>` plays the way from the nth listed entry point that runs
//! the change to the code that changed.
//!
//! For the tables: `table:<name>` goes to the page of one, and `table:<n>` plays the way from the nth of them, or
//! where nothing is known to reach it reads the nth function that touches it.
//!
//! `press:<key>` and `typed:<text>` press keys as the keyboard does: through
//! the window's key handlers and, for text, its input handler. `key` and
//! `type` call the view directly and skip both.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui::{Context, Window};
use recon_core::index::Stage;

use crate::canvas::{Hot, MOTION, MapView, Side};
use crate::guide::{Act, Tab};
use crate::scene::Part;

/// Something a step needs done once a fresh frame has been drawn.
pub enum After {
    Shot(PathBuf),
    Dump,
    /// Keys to press as the keyboard would, by GPUI's names for them.
    Keys(Vec<String>),
}

pub struct Script {
    steps: VecDeque<String>,
    wait_until: Instant,
    shots: Option<PathBuf>,
    pending: Option<After>,
    done: bool,
}

impl Script {
    pub fn from_env() -> Option<Script> {
        let text = std::env::var("RECON_SCRIPT").ok()?;
        Some(Script {
            steps: text.split(';').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect(),
            wait_until: Instant::now(),
            shots: std::env::var_os("RECON_SHOTS").map(PathBuf::from),
            pending: None,
            done: false,
        })
    }

    pub fn finished(&self) -> bool {
        self.done
    }

    /// Runs the steps that are due. Returns a picture to take now.
    pub fn step(&mut self, view: &mut MapView, _window: &mut Window, cx: &mut Context<MapView>) -> Option<After> {
        let now = Instant::now();
        if now < self.wait_until {
            return None;
        }
        if let Some(after) = self.pending.take() {
            return Some(after);
        }
        while let Some(step) = self.steps.front().cloned() {
            let (verb, arg) = step.split_once(':').unwrap_or((step.as_str(), ""));
            let part = |view: &MapView| view.scene.as_ref().and_then(|s| s.find(arg)).map(Part::of);
            let moved = now + MOTION + Duration::from_millis(300);
            let pause = |ms: u64| now + Duration::from_millis(ms);
            match verb {
                "ready" => {
                    if !(view.scene.is_some() && view.indexed_once && view.stage() == Stage::Idle) {
                        return None;
                    }
                }
                "wait" => self.wait_until = pause(arg.parse().unwrap_or(0)),
                "fit" => {
                    view.press_hot(Hot::Look(Part::default()));
                    self.wait_until = moved;
                }
                "open" => match part(view) {
                    Some(part) => {
                        view.look_into(part);
                        self.wait_until = moved;
                    }
                    None => eprintln!("script: nothing called {arg:?}"),
                },
                "close" => {
                    view.look_out();
                    self.wait_until = moved;
                }
                "more" => {
                    view.toggle_full(view.looking);
                    self.wait_until = moved;
                }
                "hover" => {
                    let area = view.area();
                    match part(view).and_then(|p| view.plan.place(p)) {
                        Some(r) => view.point_to(area.x + r.x + r.w.min(16.0) / 2.0, area.y + r.y + r.h / 2.0),
                        None => eprintln!("script: {arg:?} is not on the map"),
                    }
                    self.wait_until = pause(450);
                }
                "point" => {
                    if let Some((x, y)) = arg.split_once(',') {
                        view.point_to(x.trim().parse().unwrap_or(0.0), y.trim().parse().unwrap_or(0.0));
                    }
                    self.wait_until = pause(200);
                }
                "select" => {
                    match view.item_called(arg) {
                        Some(item) => view.select(Some(Part::of(item))),
                        None => eprintln!("script: nothing called {arg:?} to select"),
                    }
                    self.wait_until = pause(450);
                }
                "tab" => {
                    view.act(Act::Tab(match arg {
                        "tables" => Tab::Tables,
                        "changes" => Tab::Changes,
                        "map" => Tab::Map,
                        _ => Tab::Entries,
                    }));
                    self.wait_until = moved;
                }
                "onpage" => {
                    view.on_map();
                    self.wait_until = moved;
                }
                "ways" => {
                    view.press_hot(Hot::Ways);
                    self.wait_until = pause(200);
                }
                "entry" => match view.guide.find_entry(arg) {
                    Some(i) => {
                        let started = Instant::now();
                        view.act(Act::Entry(i));
                        eprintln!("entry {arg}: {} flows in {:.1} ms", view.guide.flows.len(), started.elapsed().as_secs_f32() * 1000.0);
                        self.wait_until = pause(100);
                    }
                    None => eprintln!("script: no entry point called {arg:?}"),
                },
                "flow" => {
                    view.act(Act::Flow(arg.parse::<usize>().unwrap_or(1).saturating_sub(1)));
                    self.wait_until = pause(100);
                }
                "step" => {
                    if let Some(play) = &mut view.play {
                        play.pause();
                    }
                    view.go_step(arg.parse::<usize>().unwrap_or(1).saturating_sub(1));
                    self.wait_until = pause(700);
                }
                "play" => {
                    view.toggle_play();
                }
                "code" => {
                    view.toggle_code();
                    self.wait_until = pause(500);
                }
                "closeflow" => {
                    view.close_flow();
                    self.wait_until = pause(400);
                }
                "chat" => {
                    if view.ask_open() { view.close_side() } else { view.show_side(Side::Ask) }
                    self.wait_until = pause(500);
                }
                "type" => {
                    view.show_side(Side::Ask);
                    view.chat.typing = true;
                    view.chat.input.replace(None, arg);
                    self.wait_until = pause(200);
                }
                "ask" => {
                    if !view.ask(arg) {
                        eprintln!("script: {arg:?} was not asked");
                    }
                    self.wait_until = pause(200);
                }
                "waitanswer" => {
                    if !view.chat.settled() {
                        return None;
                    }
                    self.wait_until = pause(300);
                }
                "stopanswer" => view.stop_answer(),
                "fresh" => {
                    view.chat_hit(crate::chat::Hit::Clear);
                    view.chat_hit(crate::chat::Hit::Clear);
                }
                "before" => {
                    view.list_before();
                    self.wait_until = pause(200);
                }
                "turn" => {
                    // `turn:` goes to the whole repository and `turn:<key>` to something asked about before.
                    view.chat_hit(crate::chat::Hit::Turn(arg.to_string()));
                    self.wait_until = pause(MOTION.as_millis() as u64 + 400);
                }
                "switch" => {
                    view.chat_hit(crate::chat::Hit::Switch);
                    self.wait_until = pause(200);
                }
                "explain" => {
                    view.explain();
                    self.wait_until = pause(200);
                }
                "narrate" => {
                    view.narrate();
                    self.wait_until = pause(200);
                }
                "walk" => {
                    view.walk();
                    self.wait_until = pause(200);
                }
                "theme" | "motion" => {
                    let choice = match arg {
                        "light" | "reduced" => crate::settings::Choice::On,
                        "dark" | "full" => crate::settings::Choice::Off,
                        _ => crate::settings::Choice::System,
                    };
                    if verb == "theme" { view.set_theme(choice) } else { view.set_motion(choice) }
                    self.wait_until = pause(200);
                }
                "settings" => {
                    view.toggle_settings();
                    self.wait_until = pause(200);
                }
                "find" => {
                    view.find();
                    view.guide_find(arg);
                    self.wait_until = pause(200);
                }
                "paths" => {
                    view.paths_from_selected();
                    self.wait_until = pause(MOTION.as_millis() as u64 + 400);
                }
                "timeline" => {
                    match arg {
                        "go" => view.timeline_hit(crate::timeline::Hit::Go),
                        "again" => view.timeline_hit(crate::timeline::Hit::Again),
                        _ => view.show_timeline(!view.timeline.is_open()),
                    }
                    self.wait_until = pause(400);
                }
                "waittimeline" => {
                    if view.timeline.busy() || !view.chat.settled() {
                        return None;
                    }
                    self.wait_until = pause(300);
                }
                "milestone" => {
                    view.timeline_hit(crate::timeline::Hit::Milestone(arg.parse::<usize>().unwrap_or(1).saturating_sub(1)));
                    self.wait_until = pause(200);
                }
                "timepart" => {
                    let (m, p) = arg.split_once(',').unwrap_or((arg, "1"));
                    let at = |n: &str| n.trim().parse::<usize>().unwrap_or(1).saturating_sub(1);
                    view.timeline_hit(crate::timeline::Hit::Part(at(m), at(p)));
                    self.wait_until = pause(MOTION.as_millis() as u64 + 400);
                }
                "suggest" => {
                    view.suggest(arg != "domains");
                    self.wait_until = pause(200);
                }
                "lead" => {
                    view.follow_lead(arg.parse::<usize>().unwrap_or(1).saturating_sub(1));
                    self.wait_until = pause(MOTION.as_millis() as u64 + 400);
                }
                "domain" => {
                    view.choose_domain(arg.parse::<usize>().ok().and_then(|n| n.checked_sub(1)));
                    self.wait_until = pause(MOTION.as_millis() as u64 + 400);
                }
                "changes" => {
                    // Waits for the comparison, then does what was asked with it.
                    if !view.changes_ready() {
                        return None;
                    }
                    match arg {
                        "" => {}
                        "since" => view.act(Act::Since),
                        "seen" => view.mark_seen(),
                        "tell" => view.tell_changes(true),
                        other => eprintln!("script: changes:{other} is not a step"),
                    }
                    self.wait_until = pause(MOTION.as_millis() as u64 + 500);
                }
                "changed" => {
                    // `changed:<n>` opens the nth listed file; `changed:<n>.<m>` reads its mth function.
                    let (file, sym) = arg.split_once('.').map(|(f, s)| (f, s.parse::<usize>().ok())).unwrap_or((arg, None));
                    match (view.changed_file(file.parse::<usize>().unwrap_or(1).saturating_sub(1)), sym) {
                        (Some(i), Some(m)) => view.act(Act::ChangedSym(i, m.saturating_sub(1))),
                        (Some(i), None) => view.act(Act::Changed(i)),
                        _ => eprintln!("script: no changed file {arg:?}"),
                    }
                    self.wait_until = pause(MOTION.as_millis() as u64 + 500);
                }
                "affected" => {
                    match view.affected_at(arg.parse::<usize>().unwrap_or(1).saturating_sub(1)) {
                        Some(i) => view.act(Act::Affected(i)),
                        None => eprintln!("script: no entry point {arg:?} runs the change"),
                    }
                    self.wait_until = pause(MOTION.as_millis() as u64 + 500);
                }
                "table" => {
                    // `table:<name>` lists what comes to a table; `table:<n>` plays the nth way in.
                    match (arg.parse::<usize>(), view.guide.tables.iter().position(|t| t.name.eq_ignore_ascii_case(arg))) {
                        (_, Some(t)) => {
                            let started = Instant::now();
                            view.act(Act::Table(t));
                            eprintln!("table {arg}: {} ways in, in {:.1} ms", view.guide.reach.ways.len(), started.elapsed().as_secs_f32() * 1000.0);
                        }
                        (Ok(n), None) if view.guide.reach.ways.is_empty() => view.act(Act::TableCode(n.saturating_sub(1))),
                        (Ok(n), None) => view.act(Act::TableWay(n.saturating_sub(1))),
                        _ => eprintln!("script: no table called {arg:?}"),
                    }
                    self.wait_until = pause(MOTION.as_millis() as u64 + 500);
                }
                "goto" => {
                    let (path, line) = arg.rsplit_once(':').map(|(p, l)| (p, l.parse().unwrap_or(0))).unwrap_or((arg, 0));
                    view.go_cite(path, line);
                    self.wait_until = pause(600);
                }
                "inspect" | "onmap" | "cite" => {
                    let last = view.chat.msgs.iter().rposition(|m| m.what != crate::chat::What::Question && m.about == view.chat.subject.key);
                    match (verb, last) {
                        ("inspect", Some(msg)) => view.inspect(msg),
                        ("onmap", Some(msg)) => view.map_answer(msg),
                        ("cite", Some(msg)) => {
                            let cited = view.chat.cites_of(msg);
                            match cited.get(arg.parse::<usize>().unwrap_or(1).saturating_sub(1)).and_then(|c| c.rsplit_once(':')) {
                                Some((path, line)) => view.go_cite(path, line.parse().unwrap_or(0)),
                                None => eprintln!("script: the last answer has no citation {arg}"),
                            }
                        }
                        _ => eprintln!("script: nothing has been answered"),
                    }
                    self.wait_until = pause(MOTION.as_millis() as u64 + 400);
                }
                "click" | "double" | "wheel" => {
                    let n: Vec<f32> = arg.split(',').filter_map(|v| v.trim().parse().ok()).collect();
                    match (verb, n.as_slice()) {
                        ("click", [x, y]) => view.click_at(*x, *y, 1),
                        ("double", [x, y]) => {
                            view.click_at(*x, *y, 1);
                            view.click_at(*x, *y, 2);
                        }
                        ("wheel", [x, y, dy]) => view.wheel_at(*x, *y, *dy),
                        _ => eprintln!("script: {verb} needs numbers, got {arg:?}"),
                    }
                    self.wait_until = pause(300);
                }
                "key" => {
                    if !view.press_key(arg) {
                        eprintln!("script: the key {arg:?} did nothing");
                    }
                    self.wait_until = pause(30);
                }
                "press" | "typed" => {
                    let keys: Vec<String> = match verb {
                        "press" => vec![arg.to_string()],
                        _ => arg
                            .chars()
                            .map(|c| match c {
                                ' ' => "space".to_string(),
                                c if c.is_ascii_uppercase() => format!("shift-{}", c.to_ascii_lowercase()),
                                c => c.to_string(),
                            })
                            .collect(),
                    };
                    self.pending = Some(After::Keys(keys));
                    self.wait_until = pause(120);
                }
                "mark" => {
                    view.stats.frames.clear();
                    view.stats.forced = 0;
                }
                "stats" => report(arg, view),
                "dump" => {
                    self.pending = Some(After::Dump);
                    self.wait_until = pause(100);
                }
                "shot" => match &self.shots {
                    Some(dir) => {
                        // Draw once more, then take the picture of that frame.
                        self.pending = Some(After::Shot(dir.join(format!("{arg}.png"))));
                        self.wait_until = pause(250);
                    }
                    None => eprintln!("script: set RECON_SHOTS to a folder to take pictures"),
                },
                "quit" => {
                    self.done = true;
                    cx.quit();
                }
                other => eprintln!("script: unknown step {other:?}"),
            }
            self.steps.pop_front();
            cx.notify();
            if self.wait_until > now || self.done {
                return None;
            }
        }
        self.done = true;
        None
    }
}

fn report(name: &str, view: &mut MapView) {
    let mut frames = std::mem::take(&mut view.stats.frames);
    if frames.is_empty() {
        eprintln!("stats {name}: no frames");
        return;
    }
    let n = frames.len();
    let pick = |frames: &mut Vec<(f32, f32)>, f: fn(&(f32, f32)) -> f32| -> (f32, f32, f32) {
        frames.sort_by(|a, b| f(a).total_cmp(&f(b)));
        (frames.iter().map(f).sum::<f32>() / n as f32, f(&frames[(n * 95 / 100).min(n - 1)]), f(&frames[n - 1]))
    };
    let over = frames.iter().filter(|f| f.0 > 20.0).count();
    let (ia, ip, iw) = pick(&mut frames, |f| f.0);
    let (pa, pp, pw) = pick(&mut frames, |f| f.1);
    let forced = match std::mem::take(&mut view.stats.forced) {
        0 => String::new(),
        n => format!(" | {n} frames drawn by the script: the display was not asking for them, so the intervals mean nothing"),
    };
    eprintln!(
        "stats {name}: frames={n} interval_ms avg={ia:.2} p95={ip:.2} worst={iw:.2} over20={over} | paint_ms avg={pa:.2} p95={pp:.2} worst={pw:.2}{forced}"
    );
}

/// What is on the map: each card with what is listed on it, how that has to
/// do with what is open, and what is lit.
pub fn dump(view: &MapView) {
    for line in view.describe_guide() {
        eprintln!("{line}");
    }
    let crumbs: Vec<String> = view.crumbs().into_iter().map(|c| c.0).collect();
    let facts: Vec<String> = view.facts().into_iter().map(|f| f.0).collect();
    eprintln!("bar: {} | {}", crumbs.join(" / "), facts.join(" | "));
    eprintln!("map: {} cards, installed {} times", view.plan.cards.len(), view.stats.installs);
    if let Some((lit, of)) = &view.lit {
        eprintln!("lit: {lit:?} in {} parts", of.len());
    }
    for card in &view.plan.cards {
        let (at, scrolled) = (card.rect, if card.height > card.body.h + 0.5 { format!(", {:.0} of {:.0} down", card.scroll, card.height - card.body.h) } else { String::new() });
        eprintln!("  {:?} {} [{:.0},{:.0} {:.0}x{:.0}{scrolled}] {} boxes", card.kind, card.title, at.x, at.y, at.w, at.h, card.slabs.len());
        for row in &card.rows {
            let mark = if row.open { "*" } else { "" };
            let near = view.touched.get(&row.part).map(|(used, uses)| format!(" used {used}, uses {uses}")).unwrap_or_default();
            let lit = view.lit.as_ref().and_then(|(_, of)| of.get(&row.part)).map(|n| format!(" lit {n:?}")).unwrap_or_default();
            eprintln!("    {mark}{} {}{near}{lit}", row.name, crate::scene::compact(row.size));
        }
    }
}
