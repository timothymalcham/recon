//! A scripted session, for checking the map without a person at the window:
//! `RECON_SCRIPT="ready;shot:root;open:crates;wait:600;shot:crates;quit"`.
//!
//! Steps: `ready` (wait for the first index), `wait:<ms>`, `fit`,
//! `open:<path>`, `close:<path>`, `focus:<path>`, `hover:<path>`,
//! `select:<path>`, `zoom:<factor>`, `sweep:<ms>` (zoom out and back),
//! `pan:<ms>`, `mark` and `stats:<name>` (frame times since the mark),
//! `dump` (what is on the map, as text), `shot:<name>` (a PNG in
//! `RECON_SHOTS`, in builds with the `shots` feature) and `quit`.
//!
//! For the guide: `entry:<name>` (click an entry point), `flow:<n>` (choose
//! its nth flow), `step:<n>`, `play` (play or pause), `deepen`, `code` (open
//! or close the drawer) and `closeflow`. `click:<x>,<y>`, `wheel:<x>,<y>,<dy>`
//! and `key:<name>` go through the same handlers as the mouse and keyboard.
//!
//! For the chat: `chat` (open or close it), `type:<text>` (into the question
//! box; `key:enter` sends it), `ask:<text>`, `waitanswer` (until nothing is
//! being waited for or written out), `stopanswer`, `fresh` (the "New
//! conversation" link), `explain` (the selected
//! item), `narrate` (the path on the map), `walk` (start or end a
//! walkthrough of the code in the drawer; `key:right` steps it), `inspect` (what was sent for the
//! last message), `onmap` (play the last answer's places) and `cite:<n>`
//! (follow the last answer's nth citation). `goto:<path>:<line>` opens code
//! in the drawer as a citation would. Set `RECON_FAKE_AI` to answer
//! from a fixed text instead of starting Codex.
//!
//! `theme:<light|dark|system>` and `motion:<reduced|full|system>` set what
//! the Settings panel sets, without writing the settings file, and
//! `settings` puts the panel up or takes it down.
//!
//! `find:<text>` types into the rail's box (`key:enter` takes the first
//! thing found, `key:escape` clears it) and `paths` lists the paths from the
//! function selected on the map.
//!
//! For the model's part of the rail: `suggest:start` and `suggest:domains`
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
//! For what changed: `changes` waits for the comparison, `changes:light`
//! lights it on the map or puts the light away, `changes:since` compares
//! with the next thing, `changes:seen` marks all of it as seen and
//! `changes:tell` asks the model what it comes to. `changed:<n>` opens the
//! nth listed file and `changed:<n>.<m>` reads its mth function.
//! `affected:<n>` plays the way from the nth listed entry point that runs
//! the change to the code that changed.
//!
//! For the tables: `table:<name>` lists in the rail what comes to one, or
//! puts the list away, and `table:<n>` plays the way from the nth of them, or
//! where nothing is known to reach it reads the nth function that touches it.
//! `table:light` lights its files again.
//!
//! `press:<key>` and `typed:<text>` press keys as the keyboard does: through
//! the window's key handlers and, for text, its input handler. `key` and
//! `type` call the view directly and skip both.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui::{Context, Window};
use recon_core::index::Stage;

use crate::canvas::{MOTION, MapView, ZOOM_RANGE};
use crate::geom::{Camera, Flight};

/// A steady zoom out and back in, standing in for a long pinch.
struct Sweep {
    start: Instant,
    dur: Duration,
    base: Camera,
    ratio: f32,
}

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
    sweep: Option<Sweep>,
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
            sweep: None,
            done: false,
        })
    }

    pub fn finished(&self) -> bool {
        self.done
    }

    /// Called every frame. Moves the camera for a sweep; true while one runs.
    pub fn drive(&mut self, view: &mut MapView, now: Instant) -> bool {
        let Some(sweep) = &self.sweep else { return false };
        let t = now.saturating_duration_since(sweep.start).as_secs_f32() / sweep.dur.as_secs_f32();
        let tri = 1.0 - (2.0 * t.min(1.0) - 1.0).abs();
        let zoom = (sweep.base.zoom * (sweep.ratio.ln() * tri).exp()).clamp(ZOOM_RANGE.0, ZOOM_RANGE.1);
        view.camera = Camera { zoom, ..sweep.base };
        if t >= 1.0 {
            self.sweep = None;
        }
        true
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
            let item = |view: &MapView| view.scene.as_ref().and_then(|s| s.find(arg));
            let pause = |ms: u64| now + Duration::from_millis(ms);
            match verb {
                "ready" => {
                    if !(view.scene.is_some() && view.indexed_once && view.stage() == Stage::Idle) {
                        return None;
                    }
                }
                "wait" => self.wait_until = pause(arg.parse().unwrap_or(0)),
                "fit" => {
                    view.flight = None;
                    view.camera = view.fit_camera();
                    self.wait_until = pause(400);
                }
                "open" | "close" => match item(view) {
                    Some(i) => {
                        view.set_open(i, verb == "open");
                        self.wait_until = pause(MOTION.as_millis() as u64 + 400);
                    }
                    None => eprintln!("script: nothing called {arg:?}"),
                },
                "focus" => match item(view) {
                    Some(i) => {
                        view.fly_to_item(i);
                        self.wait_until = pause(MOTION.as_millis() as u64 + 400);
                    }
                    None => eprintln!("script: nothing called {arg:?}"),
                },
                "hover" => {
                    view.set_hover(item(view));
                    self.wait_until = pause(450);
                }
                "select" => {
                    view.select(item(view));
                    self.wait_until = pause(450);
                }
                "zoom" => {
                    view.camera.zoom = (view.camera.zoom * arg.parse().unwrap_or(1.0)).clamp(ZOOM_RANGE.0, ZOOM_RANGE.1);
                    self.wait_until = pause(400);
                }
                "sweep" => {
                    let ms = arg.parse().unwrap_or(3000);
                    self.sweep = Some(Sweep { start: now, dur: Duration::from_millis(ms), base: view.camera, ratio: 0.3 });
                    self.wait_until = pause(ms + 50);
                }
                "pan" => {
                    let ms: u64 = arg.parse().unwrap_or(2000);
                    let (from, shift) = (view.camera, 900.0 / view.camera.zoom);
                    let to = Camera { cx: from.cx + shift, cy: from.cy + shift * 0.3, ..from };
                    view.flight = Some(Flight { from, to, start: now, dur: Duration::from_millis(ms), arc: 0.0 });
                    self.wait_until = pause(ms + 50);
                }
                "entry" => match view.guide.find_entry(arg) {
                    Some(i) => {
                        let started = Instant::now();
                        view.act(crate::guide::Act::Entry(i));
                        eprintln!("entry {arg}: {} flows in {:.1} ms", view.guide.flows.len(), started.elapsed().as_secs_f32() * 1000.0);
                        self.wait_until = pause(100);
                    }
                    None => eprintln!("script: no entry point called {arg:?}"),
                },
                "flow" => {
                    view.act(crate::guide::Act::Flow(arg.parse::<usize>().unwrap_or(1).saturating_sub(1)));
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
                    if let Some(play) = &mut view.play {
                        play.toggle(now);
                    }
                }
                "deepen" => {
                    view.deepen();
                    self.wait_until = pause(MOTION.as_millis() as u64 + 400);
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
                    let open = !view.chat.is_open();
                    view.chat.set_open(open, now);
                    self.wait_until = pause(500);
                }
                "type" => {
                    view.chat.set_open(true, now);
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
                "fresh" => view.chat_hit(crate::chat::Hit::Fresh),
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
                        "light" => view.act(crate::guide::Act::LightChanges),
                        "since" => view.act(crate::guide::Act::Since),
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
                        (Some(i), Some(m)) => view.act(crate::guide::Act::ChangedSym(i, m.saturating_sub(1))),
                        (Some(i), None) => view.act(crate::guide::Act::Changed(i)),
                        _ => eprintln!("script: no changed file {arg:?}"),
                    }
                    self.wait_until = pause(MOTION.as_millis() as u64 + 500);
                }
                "affected" => {
                    match view.affected_at(arg.parse::<usize>().unwrap_or(1).saturating_sub(1)) {
                        Some(i) => view.act(crate::guide::Act::Affected(i)),
                        None => eprintln!("script: no entry point {arg:?} runs the change"),
                    }
                    self.wait_until = pause(MOTION.as_millis() as u64 + 500);
                }
                "table" => {
                    // `table:<name>` lists what comes to a table; `table:<n>` plays the nth way in.
                    match (arg.parse::<usize>(), view.guide.tables.iter().position(|t| t.name.eq_ignore_ascii_case(arg))) {
                        (_, Some(t)) => {
                            let started = Instant::now();
                            view.act(crate::guide::Act::Table(t));
                            eprintln!("table {arg}: {} ways in, in {:.1} ms", view.guide.reach.ways.len(), started.elapsed().as_secs_f32() * 1000.0);
                            view.guide.seek_table();
                        }
                        (Ok(n), None) if view.guide.reach.ways.is_empty() => view.act(crate::guide::Act::TableCode(n.saturating_sub(1))),
                        (Ok(n), None) => view.act(crate::guide::Act::TableWay(n.saturating_sub(1))),
                        (_, None) if arg == "light" => view.act(crate::guide::Act::LightTable),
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
                    let last = view.chat.msgs.iter().rposition(|m| m.who == crate::chat::Who::Recon);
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
                "click" | "wheel" => {
                    let n: Vec<f32> = arg.split(',').filter_map(|v| v.trim().parse().ok()).collect();
                    match (verb, n.as_slice()) {
                        ("click", [x, y]) => view.click_at(*x, *y),
                        ("wheel", [x, y, dy]) => view.wheel_at(*x, *y, *dy),
                        _ => eprintln!("script: {verb} needs numbers, got {arg:?}"),
                    }
                    self.wait_until = pause(300);
                }
                "key" => {
                    if !view.press_key(arg) {
                        eprintln!("script: the key {arg:?} did nothing");
                    }
                    self.wait_until = pause(300);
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
        "stats {name}: frames={n} interval_ms avg={ia:.2} p95={ip:.2} worst={iw:.2} over20={over} | paint_ms avg={pa:.2} p95={pp:.2} worst={pw:.2} | items={} edges={} labels={}{forced}",
        view.stats.items_drawn, view.stats.edges_drawn, view.stats.labels_drawn
    );
}

/// The boxes on the map from the top down, a row per line.
pub fn dump(view: &MapView) {
    let Some(scene) = &view.scene else { return };
    let mut rows: Vec<(u8, i64, Vec<(i64, String)>)> = Vec::new();
    for p in view.placed.iter().skip(1) {
        let it = &scene.items[p.item];
        let name = if p.open > 0.0 { format!("[{}]", it.title) } else { it.title.clone() };
        let y = p.rect.y.round() as i64;
        match rows.iter_mut().find(|r| r.0 == p.depth && r.1 == y) {
            Some(row) => row.2.push((p.rect.x.round() as i64, name)),
            None => rows.push((p.depth, y, vec![(p.rect.x.round() as i64, name)])),
        }
    }
    for line in view.describe_guide() {
        eprintln!("{line}");
    }
    eprintln!(
        "map: {} items placed, {} links ({} at rest), installed {} times",
        view.placed.len().saturating_sub(1),
        scene.links.len(),
        scene.links.iter().filter(|l| l.strong).count(),
        view.stats.installs
    );
    for (depth, _, mut row) in rows {
        row.sort();
        let names: Vec<String> = row.into_iter().map(|r| r.1).collect();
        eprintln!("{}{}", "    ".repeat(depth as usize - 1), names.join("  |  "));
    }
}
