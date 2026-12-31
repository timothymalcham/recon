//! The window: what it is showing, and what every key, click and event from
//! the index does to that. `view` draws it and `session` talks to the model.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{Context, FocusHandle, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PinchEvent, ScrollEvent, SharedString, Window, point, px};
use recon_ai::{Ask, Kind as AskKind, Session};
use recon_core::atlas::{self, Atlas};
use recon_core::index::Stage;
use recon_core::model::{Prov, WRITES};
use recon_core::project::EntryKind;
use recon_core::query::{self, Place, Start};
use recon_core::resolve::boundary::Boundary;
use recon_core::store::Store;

use crate::cards::Turn;
use crate::changed::{Loaded, Ready, Seen, Since};
use crate::chat::Chat;
use crate::drawer::{Drawer, DrawerHit, MAX_LINES, Shown};
use crate::engine::{Engine, Event};
use crate::flow::Play;
use crate::geom::{Rect, Tween};
use crate::guide::{Act, Door, FOUND, FOUND_FUNCTIONS, Guide, MAX_FLOWS, Matches, Tab, endings, sentence, touches};
use crate::pen::Pen;
use crate::saved::{self, Saved};
use crate::scene::{Column, Kind, Near, Part, Scene, View, commas, compact, lines};
use crate::script::{After, Script};
use crate::settings::Choice;
use crate::timeline::{Found, Hit as TimeHit, Phase, Step, Timeline};
use crate::tree::{self, Plan, Wanted};
use crate::way::Way;

/// How long the map takes to go from one part of the code to another, and
/// the panel on the right to come out.
pub const MOTION: Duration = Duration::from_millis(320);
/// How many of the files among the packages have their functions read, to be drawn as boxes.
const FILES_READ: usize = 24;
/// The strip above the map that says where the reader is, and the one under
/// it that says what they are looking at.
pub const BAR_H: f32 = 52.0;
pub const FOOT_H: f32 = 42.0;
/// The panel on the right, which code and the chat share.
pub const SIDE_W: f32 = 480.0;
/// The size of the whole map drawn small, beside a path.
pub const MINI: (f32, f32) = (172.0, 118.0);
/// The row over the map of what opens the routes, the tables and what changed.
pub const DOORS_H: f32 = 50.0;

/// A door as the map has it: where, once that has been worked out, and how
/// much there is behind it as far as there is room to say.
#[derive(Clone)]
pub(crate) struct DoorCard {
    pub door: Door,
    pub rect: Rect,
    pub count: SharedString,
    pub placed: bool,
}

/// Why some of the map is lit and the rest stepped back.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lit {
    /// The files that touch the chosen table: how many write, how many read.
    Table,
    Changed,
    Domain,
}

/// The two things the panel on the right shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Side {
    #[default]
    Code,
    Ask,
}

/// Something to press that is not on a page, in the panel or in the timeline.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Hot {
    /// Look into this part of the code.
    Look(Part),
    /// Go to a page, as it is when it is first opened.
    Page(Tab),
    /// Go back to the page the map is lit for.
    Back,
    /// List the other paths from where this one starts.
    Ways,
    Find,
    Show(Side),
    /// List what was asked about before.
    Before,
    Close,
    Explain,
    /// List the paths from the selected function to the outside.
    Paths,
    /// Narrate the path being read.
    Narrate,
    Timeline,
    /// Choose a folder to open.
    Folder,
    Prev,
    Play,
    Next,
    Step(usize),
}

/// Something to click in the Settings panel.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum SetHit {
    Theme(Choice),
    Motion(Choice),
    Cap(Option<i64>),
    Close,
}

/// Where the mouse button went down.
#[derive(Clone, Copy, PartialEq)]
enum Press {
    /// A page: the routes, the tables or what changed.
    Page,
    /// What is up over everything, and beside it.
    Over,
    Beside,
    Side,
    Timeline,
    Hot(Hot),
    /// A row or a box on a card, or nothing.
    Map(Option<Part>),
}

#[derive(Default)]
pub struct Stats {
    /// Per frame: milliseconds since the frame before, and spent painting.
    pub frames: Vec<(f32, f32)>,
    pub last_start: Option<Instant>,
    /// Frames a script drew itself because nothing asked for one.
    pub forced: usize,
    /// How many times a map has been put in place: once at the start, then once for each change to the index.
    pub installs: usize,
}

pub struct MapView {
    pub(crate) focus: FocusHandle,
    pub(crate) engine: Option<Engine>,
    /// For reading what the index holds beyond the map.
    reader: Option<Store>,
    pub scene: Option<Scene>,
    saved: Saved,
    save_at: Option<Instant>,
    pub(crate) repo_name: SharedString,
    pub(crate) totals: (u32, u64),
    pub indexed_once: bool,
    pub(crate) error: Option<SharedString>,
    pub pen: Pen,

    /// The window, from its top left.
    pub(crate) whole: Rect,
    pub(crate) now: Instant,

    /// What is open on the map, from the package down. The last of them is
    /// what the reader has picked, whether or not there is anything in it.
    pub(crate) path: Vec<usize>,
    /// The last of those with something in it, which has the last card. The
    /// whole repository if nothing is open.
    pub looking: usize,
    /// What is listed on each card, and where it all goes.
    pub(crate) columns: Vec<Column>,
    pub plan: Plan,
    /// The cards that list everything, however long that is, and how far
    /// down each the reader is.
    full: HashSet<usize>,
    scrolls: HashMap<usize, f32>,
    /// What was picked last has yet to be brought into view.
    follow: bool,
    /// What the whole repository divides into, whatever is open.
    pub map: View,
    pub(crate) mini: Vec<(Part, Rect)>,
    /// What opens a page from the whole map, and whether that has changed.
    offers: Vec<Door>,
    offers_stale: bool,
    pub(crate) doors: Vec<DoorCard>,
    /// How much of a page is to be seen over the map, and of what is on it.
    pub(crate) page_mix: Tween,
    pub(crate) page_new: Tween,
    /// The page the map is lit for: the table or the change it shows.
    pub(crate) marking: Option<Tab>,
    /// Which blocks of the whole map hold what the page is about, as `lit`.
    pub(crate) page_lit: HashMap<Part, (u32, u32)>,
    /// The room and the window the plan was made for.
    plan_for: (f32, f32, Rect),
    /// The map has to be laid out again, and whether everything on it is to
    /// be seen going to its new place.
    stale: Option<bool>,
    pub(crate) turn: Option<Turn>,
    pub(crate) near: Near,
    pub(crate) hover: Option<Part>,
    /// What is lit, by the part of the map it is drawn in: how many files
    /// there, those that write to the table before those that do not.
    pub(crate) lit: Option<(Lit, HashMap<Part, (u32, u32)>)>,
    /// The boxes for what is too small to have its own that hold something
    /// lit. The row of the same name may not: more things have rows than boxes.
    pub(crate) lit_rest: HashSet<Part>,
    lit_stale: bool,
    /// What everything on the map has to do with what is picked: how often it
    /// is used by it, and how often it uses it.
    pub(crate) touched: HashMap<Part, (u64, u64)>,
    pub(crate) abouts: crate::about::Abouts,
    /// What the routes and programs do, as it is read.
    entered: crate::entered::Reading,
    /// The reader has asked to be shown the folders to open one.
    wants_folder: bool,
    /// How far a pinch has got towards going in or coming out.
    pinched: f32,

    pub guide: Guide,
    /// The path being shown, and how it is drawn. Kept while it fades out.
    pub play: Option<Play>,
    pub way: Option<Way>,
    /// Where the path starts and what it reaches.
    pub(crate) flow_title: SharedString,
    pub(crate) flow_touch: SharedString,
    /// The code came out by itself beside a short path, and goes when the
    /// path does; and whether somebody has put it away when it did.
    code_lent: bool,
    code_unwanted: bool,
    /// Places an answer pointed at, or a way to a table or a change, shown as
    /// a path in place of one from an entry point.
    pub(crate) pointed: Option<query::Flow>,
    /// The pointed path is a way the index knows, so its steps are calls.
    /// What is said of its last step besides what it reaches, which may be
    /// nothing: "changed since the last commit".
    pub(crate) pointed_ran: Option<String>,
    /// What names the path being shown: its stops, joined. Empty for a pointed one.
    pub(crate) flow_id: String,

    /// The panel on the right: how far out it is, and which of the two it shows.
    side_open: Tween,
    pub side: Side,
    pub drawer: Drawer,
    /// The step or the selection has moved on since the code was read.
    code_stale: bool,
    pub chat: Chat,
    press: Option<Press>,
    /// What was clicked last. A double click is on that, whatever has come to
    /// be under the pointer since.
    clicked: Option<Part>,
    /// What can be pressed outside the panels, as drawn in the last frame.
    pub(crate) hot: Vec<(Rect, Hot)>,
    pub(crate) hot_hover: Option<Hot>,

    /// The model. Started the first time something is asked.
    pub(crate) ai: Option<Session>,
    /// A line of narration for each step of a path, by the path's name.
    pub(crate) narrations: HashMap<String, Vec<SharedString>>,
    /// Narrations asked for and not yet written: the request and the path.
    pub(crate) tours: Vec<(u64, String, usize)>,
    /// Walkthroughs that have been written, with the last line each was asked to cover.
    pub(crate) walks: HashMap<String, (Vec<recon_ai::cards::Step>, u32)>,
    /// Walkthroughs asked for and not yet written: the request, the code
    /// and the lines it covers.
    pub(crate) walking: Vec<(u64, String, (u32, u32))>,
    /// What the model said about the repository that is kept between launches.
    pub(crate) notes: crate::notes::Notes,
    /// Requests for what a box is for, by their ids, with the key of the box
    /// and whether the request is one the reader made (and so is in the chat).
    pub(crate) card_asks: HashMap<u64, (String, bool)>,
    /// The Ask panel has been in view since the panel was last opened.
    ask_seen: bool,
    /// The id of the next request made without the reader asking.
    pub(crate) quiet_ask: u64,
    /// The requests for "Start here" and for the domains that are still out.
    pub(crate) start_ask: Option<u64>,
    pub(crate) domains_ask: Option<u64>,
    /// How the project was built, drawn over the map when it is asked for.
    pub timeline: Timeline,
    /// The request for the timeline that is still out.
    pub(crate) timeline_ask: Option<u64>,
    /// The parts of the map the history was read against.
    timeline_parts: Vec<recon_ai::cards::Part>,

    /// The record of the reader's visits to this repository.
    seen: Seen,
    /// What has changed, as last worked out.
    pub(crate) changes: Option<Arc<Loaded>>,
    /// A comparison being worked out, and the number of the latest asked for.
    changes_due: Option<std::sync::mpsc::Receiver<Ready>>,
    changes_turn: u64,
    /// The one being worked out is of the repository as the reader has it
    /// in front of them, so it goes into the record of this visit.
    changes_stamp: bool,
    /// What the reader chose to compare with. None chooses for them.
    since: Option<Since>,
    /// The request for what the change comes to: its id, whether the
    /// reader asked, and the change it is about.
    told_ask: Option<(u64, bool, u64)>,
    /// The change the account on its page is of.
    told_of: Option<u64>,
    /// The window is in front, and when it last stopped being.
    present: bool,
    left_at: Option<Instant>,

    pub(crate) settings: crate::settings::Settings,
    /// A script is driving the window. (`script` itself is taken out while a step runs.)
    pub(crate) scripted: bool,
    pub(crate) settings_open: bool,
    /// What can be clicked in the Settings panel, as drawn in the last frame, and the panel itself.
    pub(crate) settings_hits: Vec<(Rect, SetHit)>,
    pub(crate) settings_rect: Rect,
    /// The system is showing its light appearance.
    system_light: bool,
    /// Folders the system has asked the app to open, taken up at the next poll.
    pub asked_to_open: Arc<std::sync::Mutex<Vec<PathBuf>>>,

    pub stats: Stats,
    pub script: Option<Script>,
}

/// The path being shown: one an answer pointed at, or one from an entry point.
pub(crate) fn flow_of<'a>(pointed: &'a Option<query::Flow>, guide: &'a Guide) -> Option<&'a query::Flow> {
    pointed.as_ref().or_else(|| guide.current_flow())
}

/// The last part of a name such as `BookingsService::cancel`.
pub(crate) fn short(name: &str) -> &str {
    name.rsplit("::").next().unwrap_or(name)
}

impl MapView {
    pub fn new(script: Option<Script>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let now = Instant::now();
        let scripted = script.is_some();
        cx.spawn_in(window, async move |this, cx| {
            loop {
                let pause = Duration::from_millis(if scripted { 16 } else { 120 });
                cx.background_executor().timer(pause).await;
                let Ok((after, starved)) = this.update_in(cx, |view, window, cx| {
                    let after = view.poll(window, cx);
                    (after, view.stats.last_start.is_none_or(|at| at.elapsed() > Duration::from_millis(100)))
                }) else {
                    break;
                };
                if !scripted {
                    continue;
                }
                // A hidden window or a sleeping display is never asked for a
                // frame. A script must see what a person would, so it draws
                // the frame itself and says so in its frame statistics.
                if starved || after.is_some() {
                    let _ = this.update(cx, |view, _| view.stats.forced += 1);
                    let _ = cx.update(|window, cx| window.draw(cx).clear(cx));
                }
                match after {
                    Some(After::Shot(path)) => {
                        let _ = cx.update(|window, _| save_shot(window, &path));
                    }
                    Some(After::Dump) => {
                        let _ = this.update(cx, |view, _| crate::script::dump(view));
                    }
                    Some(After::Keys(keys)) => {
                        // Outside any update of the view: the window calls back into it.
                        let _ = cx.update(|window, cx| {
                            for key in keys {
                                match gpui::Keystroke::parse_with_os(&key, gpui::OperatingSystem::Mac) {
                                    Ok(stroke) => {
                                        window.dispatch_keystroke(stroke, cx);
                                    }
                                    Err(_) => eprintln!("script: no key called {key:?}"),
                                }
                            }
                        });
                    }
                    None => {}
                }
            }
        })
        .detach();
        cx.on_app_quit(|view, _| {
            view.save_now();
            async {}
        })
        .detach();
        Self {
            focus,
            engine: None,
            reader: None,
            scene: None,
            saved: Saved::default(),
            save_at: None,
            repo_name: "".into(),
            totals: (0, 0),
            indexed_once: false,
            error: None,
            pen: Pen::new(),
            whole: Rect::default(),
            now,
            path: Vec::new(),
            looking: 0,
            columns: Vec::new(),
            plan: Plan::default(),
            full: HashSet::new(),
            scrolls: HashMap::new(),
            follow: false,
            map: View::default(),
            mini: Vec::new(),
            offers: Vec::new(),
            offers_stale: true,
            doors: Vec::new(),
            page_mix: Tween::fixed(0.0),
            page_new: Tween::fixed(1.0),
            marking: None,
            page_lit: HashMap::new(),
            plan_for: (0.0, 0.0, Rect::default()),
            stale: None,
            turn: None,
            near: Near::default(),
            hover: None,
            lit: None,
            lit_rest: HashSet::new(),
            lit_stale: false,
            touched: HashMap::new(),
            abouts: Default::default(),
            entered: Default::default(),
            wants_folder: false,
            pinched: 0.0,
            guide: Guide::default(),
            play: None,
            way: None,
            flow_title: "".into(),
            flow_touch: "".into(),
            code_lent: false,
            code_unwanted: false,
            pointed: None,
            pointed_ran: None,
            flow_id: String::new(),
            side_open: Tween::fixed(0.0),
            side: Side::Code,
            drawer: Drawer::default(),
            code_stale: true,
            chat: Chat::default(),
            press: None,
            clicked: None,
            hot: Vec::new(),
            hot_hover: None,
            ai: None,
            narrations: HashMap::new(),
            tours: Vec::new(),
            walks: HashMap::new(),
            walking: Vec::new(),
            notes: crate::notes::Notes::default(),
            card_asks: HashMap::new(),
            ask_seen: false,
            quiet_ask: 1 << 40,
            start_ask: None,
            domains_ask: None,
            timeline: Timeline::default(),
            timeline_ask: None,
            timeline_parts: Vec::new(),
            seen: Seen::default(),
            changes: None,
            changes_due: None,
            changes_turn: 0,
            changes_stamp: false,
            since: None,
            told_ask: None,
            told_of: None,
            present: false,
            left_at: None,
            settings: crate::settings::Settings::load(),
            scripted,
            settings_open: false,
            settings_hits: Vec::new(),
            settings_rect: Rect::default(),
            system_light: false,
            asked_to_open: Arc::default(),
            stats: Stats::default(),
            script,
        }
    }

    /// Starts showing a repository: its last index at once if there is one,
    /// then whatever the index becomes.
    pub fn open_repo(&mut self, root: &Path, db: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        self.save_now();
        self.scene = None;
        self.reader = None;
        self.indexed_once = false;
        (self.looking, self.map, self.plan) = (0, View::default(), Plan::default());
        self.path.clear();
        self.columns.clear();
        self.full.clear();
        self.scrolls.clear();
        (self.stale, self.turn) = (None, None);
        (self.hover, self.lit) = (None, None);
        self.touched.clear();
        self.abouts = Default::default();
        self.guide = Guide::default();
        self.entered.again();
        self.offers_stale = true;
        self.page_mix = Tween::fixed(0.0);
        self.marking = None;
        self.page_lit.clear();
        (self.play, self.way) = (None, None);
        self.drawer = Drawer::default();
        self.side_open = Tween::fixed(0.0);
        self.side = Side::Code;
        self.code_stale = true;
        self.ai = None;
        self.chat = Chat::default();
        self.ask_seen = false;
        self.chat.cap = self.settings.token_cap;
        self.pointed = None;
        self.pointed_ran = None;
        self.narrations.clear();
        self.tours.clear();
        self.walks.clear();
        self.walking.clear();
        self.notes = crate::notes::Notes::default();
        self.card_asks.clear();
        (self.start_ask, self.domains_ask) = (None, None);
        self.timeline = Timeline::default();
        self.timeline_ask = None;
        self.timeline_parts.clear();
        self.seen = Seen::default();
        self.changes = None;
        self.changes_due = None;
        self.changes_turn += 1;
        self.since = None;
        (self.told_ask, self.told_of) = (None, None);
        // What a script or a named index opens is not what the person had open.
        let theirs = db.is_none() && self.script.is_none();
        match Engine::start(root, db) {
            Ok(engine) => {
                if theirs {
                    crate::settings::remember_folder(&engine.root);
                    cx.add_recent_document(&engine.root);
                }
                self.repo_name = engine.root.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default().into();
                self.saved = Saved::load(&saved::path_for(&engine.db));
                self.notes = crate::notes::Notes::load(&crate::notes::path_for(&engine.db));
                self.timeline.kept = self.notes.timeline.clone();
                // Opening the repository after time away is a new visit: what
                // was last looked at becomes what things are compared with.
                // Each run of a script is a visit of its own.
                self.seen = Seen::load(&crate::changed::path_for(&engine.db));
                if self.seen.back(if self.script.is_some() || self.scripted { 0 } else { crate::changed::AWAY }) {
                    self.seen.save(&engine.db);
                }
                // The conversation about this repository, as it was left.
                if let Some(kept) = std::fs::read_to_string(engine.db.with_extension("chat.json")).ok().and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok()) {
                    self.chat.restore(&kept, &self.notes.cards);
                }
                window.set_window_title(&format!("Recon \u{2014} {}", self.repo_name));
                self.error = None;
                self.engine = Some(engine);
            }
            Err(e) => {
                // Nothing of what was open before may turn up on the screen that says so.
                self.engine = None;
                self.repo_name = "".into();
                window.set_window_title("Recon");
                self.error = Some(if root.is_dir() { format!("{e:#}") } else { format!("There is no folder at {}.", root.display()) }.into());
            }
        }
        cx.notify();
    }

    /// Asks which folder to map and opens it.
    pub fn choose_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(gpui::PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Map this folder".into()) });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = picked.await
                && let Some(path) = paths.first()
            {
                let _ = this.update_in(cx, |view, window, cx| view.open_repo(path, None, window, cx));
            }
        })
        .detach();
    }

    // ---- the index ---------------------------------------------------------------

    /// Runs a few times a second: takes what the index thread has sent, saves
    /// the map if it changed and moves a script along. Returns a picture to take.
    fn poll(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<After> {
        let asked = self.asked_to_open.lock().ok().and_then(|mut list| list.pop());
        if let Some(folder) = asked.filter(|f| f.is_dir()) {
            self.open_repo(&folder, None, window, cx);
        }
        if std::mem::take(&mut self.wants_folder) {
            self.choose_folder(window, cx);
        }
        let events = self.engine.as_ref().map(|e| e.poll()).unwrap_or_default();
        for event in events {
            match event {
                Event::Map(atlas) => self.install(atlas),
                Event::Indexed => self.indexed_once = true,
                Event::Failed(why) => self.error = Some(why.into()),
            }
            cx.notify();
        }
        if self.drain_abouts() {
            cx.notify();
        }
        if self.entered.take(&mut self.guide.entered) {
            self.guide.read_on();
            cx.notify();
        }
        if self.stage() != Stage::Idle || self.drain_ai() {
            cx.notify();
        }
        // Git is read on a thread of its own; how far it has got is drawn while it is.
        if self.drain_history() || (self.timeline.is_open() && self.timeline.busy()) {
            cx.notify();
        }
        // Coming back to the window after time away is a new visit. Leaving
        // it notes what the repository was like when last looked at.
        let present = window.is_window_active() || self.scripted;
        if present != self.present {
            self.present = present;
            if present {
                if self.left_at.take().is_some_and(|at| at.elapsed().as_secs() >= crate::changed::AWAY)
                    && self.seen.back(0)
                    && let Some(engine) = &self.engine
                {
                    self.seen.save(&engine.db);
                }
            } else {
                self.left_at = Some(Instant::now());
            }
            self.refresh_changes(true);
        }
        if let Some(ready) = self.changes_due.as_ref().and_then(|due| due.try_recv().ok()) {
            self.changes_due = None;
            if ready.turn == self.changes_turn {
                self.take_changes(ready);
                cx.notify();
            }
        }
        if self.save_at.is_some_and(|at| Instant::now() >= at) {
            self.save_now();
        }
        let mut script = self.script.take()?;
        let shot = script.step(self, window, cx);
        if !script.finished() {
            self.script = Some(script);
        }
        shot
    }

    pub fn stage(&self) -> Stage {
        self.engine.as_ref().map(|e| e.progress.stage()).unwrap_or(Stage::Idle)
    }

    fn snapshot(&self) -> Saved {
        match &self.scene {
            Some(scene) => Saved { focus: scene.items[self.looking].key.clone(), rest: self.full.contains(&self.looking) },
            None => self.saved.clone(),
        }
    }

    fn touch(&mut self) {
        self.save_at.get_or_insert(Instant::now() + Duration::from_millis(1500));
    }

    fn save_now(&mut self) {
        self.save_at = None;
        let Some(engine) = &self.engine else { return };
        if self.scene.is_none() {
            return;
        }
        let saved = self.snapshot();
        if saved != self.saved {
            let _ = saved.store(&saved::path_for(&engine.db));
            self.saved = saved;
        }
    }

    /// Replaces the map with a newer one, keeping what was looked into and
    /// what was selected.
    fn install(&mut self, atlas: Arc<Atlas>) {
        self.stats.installs += 1;
        let key_of = |i: usize| self.scene.as_ref().map(|s| s.items[i].key.clone());
        let picked = self.path.last().and_then(|&i| key_of(i));
        let full: Vec<String> = self.full.iter().filter_map(|&i| key_of(i)).collect();
        let scrolls: Vec<(String, f32)> = self.scrolls.iter().filter_map(|(&i, &s)| Some((key_of(i)?, s))).collect();
        let reading = self.guide.chosen.and_then(|i| self.guide.entries.get(i)).map(|e| (e.name.clone(), e.path.clone()));
        let (flow, step, playing) = (self.guide.flow, self.guide.step, self.playing());
        let pointed = self.pointed.take().filter(|_| playing);
        let ran = self.pointed_ran.take();
        let saved = self.snapshot();
        self.totals = (atlas.root().files, atlas.root().loc);
        // File ids may have changed with the index.
        self.reader = None;
        self.scene = Some(Scene::new(atlas));
        self.abouts.again();
        self.load_guide();
        let entered: Vec<String> = self.guide.entries.iter().filter(|e| matches!(e.kind, EntryKind::Binary | EntryKind::Route)).map(|e| e.path.clone()).collect();
        if let Some(scene) = &mut self.scene {
            scene.set_entered(entered.iter().map(String::as_str));
            self.map = scene.whole();
            self.mini = tree::small(&self.map, MINI.0, MINI.1);
        }
        self.read_boxes();
        // Whatever goes by these numbers now is something else.
        self.full = full.iter().filter_map(|key| self.item_called(key)).collect();
        self.scrolls = scrolls.iter().filter_map(|(key, s)| Some((self.item_called(key)?, *s))).collect();
        self.path.clear();
        self.columns.clear();
        let at = picked.and_then(|key| self.item_called(&key)).or_else(|| self.item_called(&saved.focus)).unwrap_or(0);
        self.go(at);
        if saved.rest {
            self.full.insert(self.looking);
        }
        self.saved = saved;
        // The names on the trail go by the old numbers until they are drawn again.
        self.hot.retain(|(_, hot)| !matches!(hot, Hot::Look(part) if part.item != 0));
        self.hover = None;
        // Nor is there a way from the old map to the new: something may be
        // opened before this one is laid out, and would set out from there.
        self.turn = None;
        self.plan = Plan::default();
        self.stale = Some(false);
        self.apply_notes();
        self.chat.suggestions = self.suggestions();
        self.refresh_subject();
        // The index has caught up with the files, so what is compared is current.
        self.refresh_changes(self.present);
        // What was being read is read on.
        if let Some(entry) = reading.and_then(|(name, path)| self.guide.entries.iter().position(|e| e.name == name && e.path == path)) {
            let flows = self.flows_from(entry);
            self.guide.choose(Some(entry), flows);
        }
        if let Some(flow) = pointed {
            // A path an answer pointed at is put back where it was.
            self.pointed = Some(flow);
            self.pointed_ran = ran;
            self.lay_way(step, true);
        } else if let Some(flow) = flow.filter(|&f| playing && f < self.guide.flows.len()) {
            self.begin_flow(flow, step, true);
        } else {
            (self.play, self.way) = (None, None);
        }
        if self.code_open() {
            self.show_code();
        }
        // What comes before the next frame, a key or a step of a script, finds the new map laid out.
        self.lay_out();
    }

    /// Finds an item by the key it had, reading its file's symbols if it is one.
    pub(crate) fn item_called(&mut self, key: &str) -> Option<usize> {
        if let Some((path, _)) = key.split_once('#') {
            let file = self.scene.as_ref()?.file_item(path)?;
            self.load_file(file);
        }
        self.scene.as_ref()?.find(key)
    }

    /// Reads a file's symbols into the scene. False if they cannot be read.
    pub(crate) fn load_file(&mut self, item: usize) -> bool {
        let (Some(scene), Some(engine)) = (&mut self.scene, &self.engine) else { return false };
        let Some(file) = scene.needs_file(item) else { return true };
        if self.reader.is_none() {
            self.reader = Store::open_reader(&engine.db).ok();
        }
        let Some(reader) = &self.reader else { return false };
        match atlas::file_view(reader, file) {
            Ok(view) => {
                scene.set_file(item, &view);
                true
            }
            Err(_) => false,
        }
    }

    pub(crate) fn reader(&mut self) -> Option<&Store> {
        if self.reader.is_none() {
            self.reader = Store::open_reader(&self.engine.as_ref()?.db).ok();
        }
        self.reader.as_ref()
    }

    /// Reads the entry points and the tables again after the index has changed.
    fn load_guide(&mut self) {
        let entries = self.reader().and_then(|r| query::entries(r).ok()).unwrap_or_default();
        let repo = self.repo_name.to_string();
        // A function the reader picked is found again by its name and file,
        // since the index may have given it another id; one that is gone is dropped.
        let picks: Vec<(String, String, u32)> = self.guide.picks().iter().map(|e| (e.name.clone(), e.path.clone(), e.line)).collect();
        self.guide.set_entries(entries, &repo);
        // What is known of them is shown until it has been read again.
        self.entered.again();
        let writers = self.reader().and_then(|r| query::writers(r).ok()).unwrap_or_default();
        self.guide.set_writers(writers.into_iter().map(|e| (e.name, e.path)).collect());
        let tables = self.reader().and_then(|r| query::tables(r).ok()).unwrap_or_default();
        self.guide.set_tables(tables);
        let open = self.guide.table;
        self.open_table(open);
        self.offers_stale = true;
        for (name, path, line) in picks {
            let again = self
                .reader()
                .and_then(|r| query::search(r, &name, 40).ok())
                .unwrap_or_default()
                .into_iter()
                .filter(|h| h.name == name && h.path == path)
                .min_by_key(|h| h.line.abs_diff(line));
            if let Some(hit) = again {
                self.guide.add_pick(hit.id, &hit.name, &hit.path, hit.line);
            }
        }
    }

    // ---- where things are ----------------------------------------------------------

    /// The panel on the right as far as it has come out, and how wide it is once it has.
    pub(crate) fn side_rect(&self) -> (Rect, f32) {
        let full = SIDE_W.min(self.whole.w * 0.45);
        let w = full * self.side_open.value(self.now);
        (Rect { x: self.whole.w - w, y: 0.0, w, h: self.whole.h }, full)
    }

    /// The part of the panel under its tabs, as wide as it will be.
    pub(crate) fn side_body(&self) -> Rect {
        let (r, full) = self.side_rect();
        Rect { x: r.x, y: BAR_H, w: full, h: (r.h - BAR_H).max(0.0) }
    }

    pub(crate) fn bar_rect(&self) -> Rect {
        Rect { x: 0.0, y: 0.0, w: (self.whole.w - self.side_rect().0.w).max(1.0), h: BAR_H }
    }

    /// Where the map or the path is drawn.
    pub(crate) fn area(&self) -> Rect {
        let bar = self.bar_rect();
        Rect { y: BAR_H, h: (self.whole.h - BAR_H).max(1.0), ..bar }
    }

    /// The part of that over the line that says what is on it, which a path
    /// goes without.
    pub(crate) fn map_area(&self) -> Rect {
        let area = self.area();
        Rect { h: (area.h - FOOT_H).max(1.0), ..area }
    }

    /// How wide that is once the panel has moved.
    pub(crate) fn area_w(&self) -> f32 {
        (self.whole.w - if self.side_out() { self.side_rect().1 } else { 0.0 }).max(1.0)
    }

    pub(crate) fn side_out(&self) -> bool {
        self.side_open.target() > 0.5
    }

    pub fn code_open(&self) -> bool {
        self.side_out() && self.side == Side::Code
    }

    pub fn ask_open(&self) -> bool {
        self.side_out() && self.side == Side::Ask
    }

    /// Brings the panel out, or turns it to the other of the two things it shows.
    pub fn show_side(&mut self, side: Side) {
        self.side = side;
        self.chat.list(false);
        if side == Side::Code {
            self.chat.typing = false;
        } else if !std::mem::replace(&mut self.ask_seen, true) && !self.chat.busy() {
            // It opens on what is selected. Come back to, it is as it was left:
            // it is an answer that led to the code.
            self.face();
        }
        if !self.side_out() {
            self.side_open.retarget(1.0, crate::geom::moving(MOTION), Instant::now());
            self.keep_step_in_view();
        }
    }

    pub fn close_side(&mut self) {
        self.chat.typing = false;
        self.chat.list(false);
        self.ask_seen = false;
        self.code_unwanted |= std::mem::take(&mut self.code_lent) && self.side == Side::Code;
        if self.side_out() {
            self.side_open.retarget(0.0, crate::geom::moving(MOTION), Instant::now());
            self.keep_step_in_view();
        }
    }

    /// Opens the chat with the keyboard in the box to type in.
    fn start_typing(&mut self) {
        self.show_side(Side::Ask);
        self.guide.clear_find();
        self.chat.typing = true;
    }

    /// Lays the map out if what it shows or the room for it has changed.
    fn lay_out(&mut self) {
        if self.scene.is_none() || self.whole.w < 2.0 {
            return;
        }
        // Laid out for the room there will be once the panel has moved.
        let (w, h) = (self.area_w(), self.map_area().h);
        let new = std::mem::take(&mut self.offers_stale);
        if new {
            self.offers = self.guide.doors();
        }
        // What a card is of may have been read since it was laid out.
        if let Some(scene) = &self.scene {
            for column in self.columns.iter_mut().filter(|c| c.of != 0) {
                let said = self.abouts.of(&scene.items[column.of].key).is_some();
                if column.said != said {
                    column.said = said;
                    self.stale.get_or_insert(true);
                }
            }
        }
        let strip = self.sheet_top();
        let room = (w, h - strip, self.whole);
        if self.stale.is_none() && self.plan_for == room {
            if new {
                self.doors = self.doors_in(strip);
            }
            return;
        }
        let moves = self.stale.take().unwrap_or(true) && self.plan_for.2 == self.whole && !self.playing() && !crate::geom::reduced();
        let from = (moves && !self.plan.cards.is_empty()).then(|| self.plan_now());
        let title = self.repo_name.to_string();
        let follow = std::mem::take(&mut self.follow).then(|| self.path.last().copied()).flatten();
        self.plan = tree::plan(&self.columns, &Wanted { w, h, top: strip, title: &title, full: &self.full, scrolls: &self.scrolls, follow });
        self.scrolls.extend(self.plan.scrolls.iter().map(|(&of, &s)| (of, s)));
        let doors = self.doors_in(strip);
        let doors = std::mem::replace(&mut self.doors, doors);
        self.plan_for = room;
        self.lit_stale = true;
        self.ask_abouts();
        self.turn = from.map(|from| Turn::new(from, doors, self.now));
    }

    /// How much of the top of the map the doors have, over the whole of it.
    pub(crate) fn sheet_top(&self) -> f32 {
        if self.path.is_empty() && !self.offers.is_empty() { DOORS_H } else { 0.0 }
    }

    /// The doors over the whole map, or none over a part of it. How wide each
    /// is goes by its words, which are measured when it is first drawn.
    fn doors_in(&self, strip: f32) -> Vec<DoorCard> {
        if strip == 0.0 {
            return Vec::new();
        }
        self.offers.iter().map(|door| DoorCard { door: door.clone(), rect: Rect { x: 0.0, y: 14.0, w: 0.0, h: strip - 14.0 }, count: "".into(), placed: false }).collect()
    }

    /// What stands on the map for an item: the smallest thing drawn that
    /// holds it, or the row that says how many more there are.
    pub(crate) fn drawn(&self, item: usize) -> Option<Part> {
        let scene = self.scene.as_ref()?;
        for column in self.columns.iter().rev().filter(|c| scene.within(item, c.of)) {
            let Some(row) = column.rows().find(|r| scene.within(item, r.item)) else { continue };
            let boxed = column.inside.get(&row.item).and_then(|kids| kids.iter().find(|k| scene.within(item, k.item))).map(|k| Part::of(k.item));
            let own = [boxed, Some(Part::of(row.item))].into_iter().flatten().find(|&p| self.plan.place(p).is_some());
            // The first cards are left out where there is no room for them.
            return own.or(Some(Part::rest(column.of)).filter(|&p| self.plan.place(p).is_some()));
        }
        None
    }

    // ---- looking around the map ----------------------------------------------------

    /// Reads the functions of files that stand among the packages, if there
    /// are not too many, for the boxes that show what is in them.
    fn read_boxes(&mut self) {
        let Some(scene) = &self.scene else { return };
        let files: Vec<usize> = self.map.blocks().map(|b| b.part.item).filter(|&i| scene.needs_file(i).is_some()).take(FILES_READ).collect();
        if files.is_empty() {
            return;
        }
        for file in files {
            self.load_file(file);
        }
        if let Some(scene) = &self.scene {
            self.map = scene.whole();
        }
    }

    /// What the reader has picked, while the map is what they see.
    pub(crate) fn picked(&self) -> Option<Part> {
        self.path.last().filter(|_| self.guide.tab == Tab::Map).map(|&i| Part::of(i))
    }

    /// Whether there is nothing in an item to open: it is to be read.
    fn leaf(&self, item: usize) -> bool {
        self.path.last() == Some(&item) && self.looking != item
    }

    /// Picks an item, and opens everything on the way down to it and the
    /// item itself, if there is anything in it. The whole repository closes
    /// all of them.
    pub(crate) fn go(&mut self, item: usize) {
        self.now = Instant::now();
        self.load_file(item);
        let Some(scene) = &self.scene else { return };
        let path = scene.path_to(item, &self.map);
        let new = path != self.path || self.columns.is_empty();
        if new {
            self.looking = path.iter().rev().copied().find(|&i| scene.holds_any(i)).unwrap_or(0);
            // A card that has been closed opens as new.
            self.full.retain(|i| *i == 0 || path.contains(i));
            self.scrolls.retain(|i, _| *i == 0 || path.contains(i));
            self.columns = scene.columns(&path, &self.map);
            self.path = path;
            self.stale = Some(true);
            self.hover = None;
            self.touch();
        }
        self.follow = true;
        self.near = match (self.path.last(), &self.scene) {
            (Some(&item), Some(scene)) => scene.near(item, &self.columns),
            _ => Near::default(),
        };
        self.lit_stale = true;
        self.code_stale = true;
        self.follow_pick();
        self.recall_card();
    }

    /// Has the map look into a part of the code, or list all of it.
    pub fn look_into(&mut self, part: Part) {
        self.go(part.item);
        if part.rest {
            self.full.insert(part.item);
            self.stale = Some(true);
        }
    }

    /// Lists everything on a card, or only what there is room for again.
    pub fn toggle_full(&mut self, of: usize) {
        self.now = Instant::now();
        if of != 0 && !self.path.contains(&of) {
            return self.look_into(Part::rest(of));
        }
        if !self.full.remove(&of) {
            self.full.insert(of);
        } else {
            self.scrolls.remove(&of);
        }
        self.stale = Some(true);
    }

    /// Goes back out to what is above.
    pub fn look_out(&mut self) -> bool {
        let Some((_, before)) = self.path.split_last() else { return false };
        self.go(before.last().copied().unwrap_or(0));
        true
    }

    /// Picks something, or with nothing lets go of what there is nothing in.
    pub fn select(&mut self, part: Option<Part>) {
        self.go(part.map_or(self.looking, |p| p.item));
    }

    /// Shows a file, or one of its functions.
    pub(crate) fn show_place(&mut self, path: &str, sym: Option<i64>) {
        let Some(file) = self.scene.as_ref().and_then(|s| s.file_item(path)) else { return };
        if sym.is_some() {
            self.load_file(file);
        }
        let inside = sym.and_then(|s| self.scene.as_ref()?.sym_item(file, s));
        self.go(inside.unwrap_or(file));
    }

    /// Shows one part of the map by its path.
    pub fn show_part(&mut self, path: &str) {
        let Some(item) = self.scene.as_ref().and_then(|s| s.file_item(path)) else { return };
        self.close_flow();
        self.show_map();
        self.go(item);
    }

    /// What `query::place` knows the item as, and its key on the map.
    pub(crate) fn place_of(&mut self, part: Part) -> Option<(Place, String)> {
        let (what, key) = {
            let it = self.scene.as_ref()?.items.get(part.item)?;
            let what = match it.kind {
                Kind::Sym(_) => format!("{}:{}", it.key.split('#').next().unwrap_or(""), it.line),
                _ => it.key.clone(),
            };
            (what, it.key.clone())
        };
        let place = self.reader().and_then(|r| query::place(r, &what).ok())?;
        Some((place, key))
    }

    /// Looks for what was said before about the selected item, without
    /// asking the model anything: an explanation that is still good for the
    /// code as it is now is shown with it, and one that is not is dropped.
    fn recall_card(&mut self) {
        let Some(&item) = self.path.last() else { return };
        let Some((place, key)) = self.place_of(Part::of(item)) else { return };
        if self.card_asks.values().any(|(k, _)| *k == key) {
            return;
        }
        let id = self.quiet_ask;
        self.quiet_ask += 1;
        self.card_asks.insert(id, (key, false));
        self.send(Ask { id, kind: AskKind::Card { place }, effort: None, allowance: None, kept_only: true });
    }

    /// Works out what is lit on the map and where: the files that touch the
    /// open table, what has changed, or the parts of a domain. And what
    /// everything on it has to do with what is picked.
    fn light(&mut self) {
        self.lit_stale = false;
        self.lit = None;
        self.lit_rest.clear();
        self.touched.clear();
        let Some(scene) = &self.scene else { return };
        // Those that are not listed are in the row that stands for them.
        let hidden: HashMap<usize, Part> = self.columns.iter().flat_map(|c| c.rows().map(move |r| (r.item, c.of))).filter(|r| self.plan.row(Part::of(r.0)).is_none()).map(|(item, of)| (item, Part::rest(of))).collect();
        for (&item, sums) in &self.near.rows {
            let all = self.touched.entry(hidden.get(&item).copied().unwrap_or(Part::of(item))).or_default();
            *all = (all.0 + sums.0, all.1 + sums.1);
        }
        self.page_lit.clear();
        let on_page = Some(self.guide.tab).filter(|t| *t != Tab::Map);
        let (kind, files) = if let Some(domain) = self.guide.domain.and_then(|d| self.guide.domains.get(d)) {
            (Lit::Domain, domain.parts.iter().map(|p| (p.as_str(), true)).collect())
        } else {
            match on_page.or(self.marking) {
                Some(Tab::Tables) if self.guide.table.is_some() => {
                    let mut files: HashMap<&str, bool> = HashMap::new();
                    for t in &self.guide.reach.touchers {
                        *files.entry(t.path.as_str()).or_default() |= t.access & WRITES != 0;
                    }
                    (Lit::Table, files)
                }
                Some(Tab::Changes) => match self.changes.as_ref().filter(|c| !c.changes.files.is_empty()) {
                    Some(loaded) => (Lit::Changed, loaded.changes.files.iter().map(|f| (f.path.as_str(), true)).collect()),
                    None => return,
                },
                _ => return,
            }
        };
        let add = |of: &mut HashMap<Part, (u32, u32)>, part: Part, first: bool| {
            let sums = of.entry(part).or_default();
            if first { sums.0 += 1 } else { sums.1 += 1 }
        };
        let files = files.into_iter().filter_map(|(path, first)| Some((scene.file_item(path)?, first)));
        // A page has only the packages to show it on.
        if on_page.is_some() {
            for (item, first) in files {
                if let Some(block) = scene.block_in(item, &self.map) {
                    add(&mut self.page_lit, block.part, first);
                }
            }
            self.guide.set_marked(!self.page_lit.is_empty(), self.mini.len());
            return;
        }
        let mut of: HashMap<Part, (u32, u32)> = HashMap::new();
        let boxes: HashMap<Part, usize> = self.plan.cards.iter().flat_map(|c| &c.slabs).map(|s| (s.part, s.of)).collect();
        let mut lit = Vec::new();
        for (item, first) in files {
            lit.push(item);
            // Everything it is in, and what stands for those that are not drawn.
            let mut at = Some(item);
            // What has a box for this file already: the folders in between
            // that are stepped through have none, and are not in the rest.
            let mut boxed: HashSet<usize> = HashSet::new();
            while let Some(i) = at.filter(|&i| i != 0) {
                add(&mut of, Part::of(i), first);
                if let Some(&rest) = hidden.get(&i) {
                    add(&mut of, rest, first);
                }
                boxed.extend(boxes.get(&Part::of(i)));
                at = scene.items[i].parent;
                if let Some(up) = at.filter(|up| *up != 0 && !boxed.contains(up) && boxes.contains_key(&Part::rest(*up))) {
                    self.lit_rest.insert(Part::rest(up));
                }
            }
        }
        // What belongs to a domain belongs to it with all its parts.
        if kind == Lit::Domain {
            let drawn: Vec<Part> = self.plan.cards.iter().flat_map(|c| c.rows.iter().map(|r| r.part).chain(c.slabs.iter().map(|s| s.part))).collect();
            for part in drawn {
                if !of.contains_key(&part) && lit.iter().any(|&l| scene.within(part.item, l)) {
                    of.insert(part, (1, 0));
                }
            }
        }
        self.lit = Some((kind, of));
    }

    /// Brings the map back from under whatever page is over it.
    pub(crate) fn show_map(&mut self) {
        self.guide.set_tab(Tab::Map);
        self.marking = None;
        self.lit_stale = true;
    }

    /// Goes to a page, as it is when it is first opened.
    pub fn go_page(&mut self, tab: Tab) {
        self.now = Instant::now();
        self.close_flow();
        self.guide.clear_find();
        self.guide.domain = None;
        self.select(None);
        self.show_map();
        self.open_table(None);
        self.guide.set_tab(tab);
        self.freshen();
    }

    /// Goes back to the page that lit the map, as it was left.
    fn go_back(&mut self) {
        let Some(tab) = self.marking.or(Some(self.guide.tab).filter(|t| *t != Tab::Map)) else { return };
        self.close_flow();
        self.select(None);
        self.show_map();
        self.guide.set_tab(tab);
        self.freshen();
    }

    /// Lights on the map what the page is about.
    pub fn on_map(&mut self) {
        let tab = self.guide.tab;
        if !matches!(tab, Tab::Tables | Tab::Changes) {
            return;
        }
        self.show_lit();
        self.marking = Some(tab);
    }

    /// What is on the page is other than it was: it comes up anew.
    fn freshen(&mut self) {
        self.page_new = Tween::fixed(0.0);
        self.page_new.retarget(1.0, MOTION, self.now);
    }

    /// Takes the reader back to the whole map, to see what is lit on it.
    fn show_lit(&mut self) {
        self.close_flow();
        self.show_map();
        self.select(None);
        self.go(0);
        self.lit_stale = true;
    }

    /// Lights one domain on the map, with everything else stepped back, or
    /// puts the light away.
    pub fn choose_domain(&mut self, domain: Option<usize>) {
        self.now = Instant::now();
        self.guide.domain = domain.filter(|&d| d < self.guide.domains.len());
        self.lit_stale = true;
        if self.guide.domain.is_some() {
            self.show_lit();
        }
    }

    // ---- what the bar over the map says --------------------------------------------

    /// Where the reader is, from the whole map down: each with what goes back
    /// to it, or none.
    pub(crate) fn crumbs(&self) -> Vec<(String, Option<Hot>)> {
        let mut out = vec![(self.repo_name.to_string(), Some(Hot::Look(Part::default())))];
        let Some(scene) = &self.scene else { return out };
        let table = self.guide.table.and_then(|t| self.guide.tables.get(t)).map(|t| (t.name.clone(), Some(Hot::Back)));
        let whole = self.path.is_empty();
        let page = Some(self.guide.tab).filter(|t| *t != Tab::Map).or(self.marking.filter(|_| whole && !self.playing()));
        if let Some(page) = page {
            out.push((self.guide.name_of(page).to_string(), Some(Hot::Page(page))));
            out.extend(table.clone().filter(|_| page == Tab::Tables));
            if self.guide.tab == Tab::Map {
                out.push(("On the map".to_string(), None));
            }
        }
        if self.playing() {
            out.push((self.flow_title.to_string(), None));
        }
        if self.playing() || page.is_some() {
            return out;
        }
        let mut chain: Vec<(String, Option<Hot>)> = self.path.iter().map(|&i| (scene.items[i].title.clone(), Some(Hot::Look(Part::of(i))))).collect();
        // A long way down, the middle is left out.
        if chain.len() > 4 {
            let hidden = chain[chain.len() - 3].1;
            chain.splice(1..chain.len() - 2, [("\u{2026}".to_string(), hidden)]);
        }
        out.extend(chain);
        if let Some((lit, _)) = &self.lit {
            let name = match lit {
                Lit::Domain => self.guide.domain.and_then(|d| self.guide.domains.get(d)).map(|d| (d.name.clone(), None)),
                Lit::Table => table,
                Lit::Changed => Some(("Changes".to_string(), Some(Hot::Back))),
            };
            out.extend(name);
        }
        out
    }

    /// What is said after that, most useful first: the words, and whether
    /// they are about writing to a database.
    pub(crate) fn facts(&self) -> Vec<(String, bool)> {
        let Some(scene) = &self.scene else { return Vec::new() };
        if self.playing() {
            return Vec::new();
        }
        if self.guide.tab != Tab::Map {
            return self.guide.facts();
        }
        let count = |n: usize, one: &str, many: &str| if n == 1 { format!("1 {one}") } else { format!("{} {many}", commas(n as u64)) };
        if let Some(part) = self.picked() {
            let it = &scene.items[part.item];
            let mut out = vec![(
                format!("{}, ", it.title) + &match it.kind {
                    Kind::Sym(kind) => format!("{} on line {}, {}", kind.label(), it.line, lines(commas(it.loc))),
                    Kind::File => lines(commas(it.loc)),
                    // As the map has it, without test code, unless that is all there is.
                    _ if it.code > 0 => format!("{}, {}", count((it.files - it.test_files.min(it.files)) as usize, "file", "files"), lines(compact(it.code))),
                    _ => format!("{}, {}", count(it.files as usize, "file", "files"), lines(compact(it.loc))),
                },
                false,
            )];
            // Chosen from the routes and programs, and there is nowhere to go from it.
            if let Some(i) = self.guide.chosen.filter(|&i| self.guide.flows.is_empty() && self.guide.entries.get(i).is_some_and(|e| e.path == it.key || (e.sym.is_some() && e.sym == it.sym))) {
                out.insert(0, (self.guide.why_none(i).to_string(), false));
                return out;
            }
            // What the model said it is for, if it has been asked before.
            if let Some(said) = self.notes.cards.get(&it.key) {
                let first = said.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with('#')).unwrap_or("");
                out.push((first.replace(['`', '*'], ""), false));
                return out;
            }
            // Its card says so already, if it has one with room for that.
            let on_card = self.plan.cards.iter().any(|c| c.of == part.item && c.said);
            if let Some(said) = self.abouts.of(&it.key).filter(|_| !on_card) {
                out.push((said.to_string(), false));
            }
            let few = if self.area().w > 900.0 { 4 } else { 2 };
            for (label, names) in [("Uses", &self.near.uses_named), ("Used by", &self.near.used_by_named)] {
                if !names.is_empty() {
                    out.push((format!("{label} {}", names.iter().take(few).cloned().collect::<Vec<_>>().join(", ")), false));
                }
            }
            if !matches!(it.kind, Kind::File | Kind::Sym(_)) && it.code > 0 && it.test_files > 0 {
                out.push((format!("Without {}", count(it.test_files as usize, "test file", "test files")), false));
            }
            return out;
        }
        // What the pointer is on, since not every box has room for its name.
        if let Some(part) = self.hover.filter(|p| !p.rest || self.plan.row(*p).is_some_and(|r| r.count > 0)) {
            let (name, size) = match self.plan.row(part).filter(|r| r.part.rest) {
                Some(row) => (row.name.clone(), row.size),
                None => (scene.items[part.item].title.clone(), if scene.items[part.item].code > 0 { scene.items[part.item].code } else { scene.items[part.item].loc }),
            };
            let mut out = vec![(format!("{name}, {}", lines(commas(size))), false)];
            out.extend(self.noted(part).map(|said| (said, false)));
            return out;
        }
        match &self.lit {
            Some((Lit::Table, _)) => {
                let (writes, reads, unknown) = self.guide.table_files();
                let mut out = Vec::new();
                if writes > 0 {
                    out.push((format!("{} it", count(writes, "file writes", "files write")), true));
                }
                if reads > 0 {
                    let verb = if unknown { ("file uses", "files use") } else { ("file only reads", "files only read") };
                    out.push((format!("{} it", count(reads, verb.0, verb.1)), false));
                }
                out
            }
            Some((Lit::Changed, _)) => self.changes.iter().flat_map(|c| [(c.summary(), false), (c.against.clone(), false)]).collect(),
            Some((Lit::Domain, _)) => self.guide.domain.and_then(|d| self.guide.domains.get(d)).map(|d| (d.about.replace('`', ""), false)).into_iter().collect(),
            None => {
                let without = match scene.items[0].test_files {
                    0 => String::new(),
                    n => format!(", without {}", count(n as usize, "test file", "test files")),
                };
                vec![
                    (format!("{} {}, {}", compact(self.totals.0 as u64), if self.totals.0 == 1 { "file" } else { "files" }, lines(compact(self.totals.1))), false),
                    (format!("Sized by lines of code{without}"), false),
                ]
            }
        }
    }

    /// What a part is for, or failing that what is in it, by name.
    fn noted(&self, part: Part) -> Option<String> {
        const NAMES: usize = 8;
        let list = |names: Vec<&str>| (!names.is_empty()).then(|| format!("Holds {}", names.join(", ")));
        if part.rest {
            let column = self.columns.iter().find(|c| c.of == part.item)?;
            return list(column.rows().filter(|r| self.plan.row(Part::of(r.item)).is_none()).map(|r| r.name.as_str()).take(NAMES).collect());
        }
        let key = &self.scene.as_ref()?.items[part.item].key;
        self.abouts.of(key).map(|said| said.to_string()).or_else(|| list(self.abouts.names(key).iter().map(String::as_str).take(NAMES).collect()))
    }

    // ---- input -------------------------------------------------------------------

    pub(crate) fn on_key(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let stroke = &event.keystroke;
        let command = stroke.modifiers.platform || stroke.modifiers.control;
        let handled = if self.settings_open {
            // The panel has the keyboard while it is up; \u{2318}, and \u{2318}Q are the menu's.
            if command {
                return;
            }
            self.press_key(stroke.key.as_str())
        } else if command && stroke.key == "f" && self.scene.is_some() {
            self.find();
            true
        } else if self.guide.finding && command {
            match stroke.key.as_str() {
                "v" => {
                    if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                        self.guide.find.replace(None, text.lines().next().unwrap_or(""));
                        self.found_again();
                    }
                    true
                }
                "backspace" => {
                    self.guide.find.take();
                    self.found_again();
                    true
                }
                _ => false,
            }
        } else if self.guide.finding {
            self.find_key(stroke.key.as_str())
        } else if self.chat.typing && command {
            match stroke.key.as_str() {
                "v" => {
                    if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                        self.chat.input.replace(None, &text.replace('\r', ""));
                    }
                    true
                }
                "backspace" => {
                    self.chat.input.take();
                    true
                }
                _ => false,
            }
        } else if self.chat.typing {
            // Anything not handled here is text, and reaches the box through the input handler.
            self.type_key(stroke.key.as_str(), stroke.modifiers.shift)
        } else {
            !command && self.press_key(stroke.key.as_str())
        };
        if handled {
            cx.stop_propagation();
            cx.notify();
        }
    }

    /// The box that has the keyboard, or the chat's when neither has.
    pub(crate) fn field(&self) -> &crate::chat::Input {
        if self.guide.finding { &self.guide.find } else { &self.chat.input }
    }

    pub(crate) fn field_mut(&mut self) -> &mut crate::chat::Input {
        if self.guide.finding { &mut self.guide.find } else { &mut self.chat.input }
    }

    /// Puts up the box that finds routes, tables and functions.
    pub fn find(&mut self) {
        self.chat.typing = false;
        self.guide.open_find();
    }

    /// What is typed in that box has changed: looks the functions up again.
    pub fn found_again(&mut self) {
        if !self.guide.finding && self.guide.find.text.is_empty() {
            return;
        }
        let wanted = self.guide.find.text.trim().to_string();
        let found = if wanted.chars().count() < 2 { Matches::default() } else { self.found_for(&wanted) };
        self.guide.set_found(found);
    }

    /// The files, types and functions called that.
    fn found_for(&mut self, wanted: &str) -> Matches {
        let low = wanted.to_lowercase();
        let mut files: Vec<((bool, u8, usize), &str, &str)> = Vec::new();
        for it in self.scene.iter().flat_map(|s| &s.items).filter(|i| matches!(i.kind, Kind::File | Kind::Dir | Kind::Package(_)) && !i.key.is_empty()) {
            let name = it.title.to_lowercase();
            let how = if name == low || name.split_once('.').is_some_and(|(stem, _)| stem == low) {
                0
            } else if name.starts_with(&low) {
                1
            } else if name.contains(&low) {
                2
            } else if low.contains('/') && it.key.to_lowercase().contains(&low) {
                3
            } else {
                continue;
            };
            files.push(((it.code == 0, how, name.len()), &it.key, &it.title));
        }
        files.sort_unstable();
        let files = (files.iter().take(FOUND).map(|f| (f.1.to_string(), f.2.to_string())).collect(), files.len());
        let mut named = |types: bool, most: usize| self.reader().and_then(|r| query::called(r, wanted, types, most).ok()).unwrap_or_default();
        Matches { files, types: named(true, FOUND), functions: named(false, FOUND_FUNCTIONS) }
    }

    /// Types into that box, as a script does.
    pub fn guide_find(&mut self, text: &str) {
        self.guide.find.take();
        self.guide.find.replace(None, text);
        self.found_again();
    }

    /// A key pressed while that box has the keyboard. False if it is text.
    fn find_key(&mut self, key: &str) -> bool {
        match key {
            "enter" => {
                if let Some(act) = self.guide.picked_act().filter(|_| !self.guide.find.text.trim().is_empty()) {
                    self.act(act);
                }
            }
            "escape" => self.guide.clear_find(),
            "backspace" => {
                self.guide.find.backspace();
                self.found_again();
            }
            "left" => self.guide.find.step(false),
            "right" => self.guide.find.step(true),
            "up" | "down" => self.guide.move_pick(key == "down"),
            "tab" => {}
            _ => return false,
        }
        true
    }

    /// Starts from a function that is not an entry point: lists the paths
    /// from it to the outside as from an entry point, and plays the first.
    pub fn start_from(&mut self, sym: i64, name: &str, path: &str, line: u32) {
        let entry = self.guide.add_pick(sym, name, path, line);
        self.guide.clear_find();
        self.act(Act::Entry(entry));
    }

    /// The function selected on the map, if paths could be followed from it.
    pub(crate) fn selected_function(&self) -> Option<(i64, String, String, u32)> {
        let it = self.scene.as_ref()?.items.get(self.picked()?.item)?;
        let Kind::Sym(kind) = it.kind else { return None };
        if !matches!(kind, recon_core::model::SymKind::Function | recon_core::model::SymKind::Method) {
            return None;
        }
        Some((it.sym?, it.title.clone(), it.key.split('#').next().unwrap_or("").to_string(), it.line))
    }

    /// Lists the paths from the function selected on the map.
    pub fn paths_from_selected(&mut self) {
        if let Some((sym, name, path, line)) = self.selected_function() {
            self.start_from(sym, &name, &path, line);
        }
    }

    /// A key pressed while the box to type in has the keyboard. False if it is text.
    fn type_key(&mut self, key: &str, shift: bool) -> bool {
        match key {
            "enter" if shift => self.chat.input.replace(None, "\n"),
            "enter" => {
                let question = self.chat.input.text.clone();
                if self.ask(&question) {
                    self.chat.input.take();
                }
            }
            "escape" if self.chat.listing => self.chat.list(false),
            "escape" if self.chat.busy() => self.stop_answer(),
            "escape" => self.chat.typing = false,
            "backspace" => self.chat.input.backspace(),
            "left" => self.chat.input.step(false),
            "right" => self.chat.input.step(true),
            "up" | "down" | "tab" => {}
            _ => return false,
        }
        true
    }

    // ---- settings ------------------------------------------------------------------

    /// Puts the Settings panel up, or takes it down.
    pub fn toggle_settings(&mut self) {
        self.settings_open = !self.settings_open;
        self.chat.typing = false;
        self.guide.clear_find();
        self.guide.ways_open = false;
        // The system's motion setting is read when the panel opens as well
        // as at launch: nothing tells the app when it changes.
        self.apply_look();
    }

    /// Makes the colours and the motion what the settings say, or what the
    /// system says where they leave it to the system.
    pub fn apply_look(&mut self) {
        crate::theme::set_light(match self.settings.theme {
            Choice::System => self.system_light,
            Choice::On => true,
            Choice::Off => false,
        });
        crate::geom::set_reduced(match self.settings.motion {
            Choice::System => crate::settings::system_reduces_motion(),
            Choice::On => true,
            Choice::Off => false,
        });
    }

    /// The system changed between its light and dark appearance.
    pub fn system_look(&mut self, light: bool) {
        // A script draws the same picture whatever the machine is set to.
        self.system_light = light && !self.scripted;
        self.apply_look();
    }

    pub fn set_theme(&mut self, theme: Choice) {
        self.settings.theme = theme;
        self.settings_changed();
    }

    pub fn set_motion(&mut self, motion: Choice) {
        self.settings.motion = motion;
        self.settings_changed();
    }

    fn settings_changed(&mut self) {
        self.apply_look();
        self.chat.cap = self.settings.token_cap;
        // A script tries things out; it does not change what the person chose.
        if !self.scripted {
            let _ = self.settings.save();
        }
    }

    fn press_setting(&mut self, hit: SetHit) {
        match hit {
            SetHit::Theme(theme) => self.settings.theme = theme,
            SetHit::Motion(motion) => self.settings.motion = motion,
            SetHit::Cap(cap) if !self.settings.cap_fixed => self.settings.token_cap = cap,
            SetHit::Cap(_) => {}
            SetHit::Close => {
                self.settings_open = false;
                return;
            }
        }
        self.settings_changed();
    }

    /// A key, by its name. False if it means nothing here.
    pub fn press_key(&mut self, key: &str) -> bool {
        self.now = Instant::now();
        if self.settings_open {
            if key == "escape" {
                self.settings_open = false;
            }
            return true;
        }
        if self.guide.finding {
            return self.find_key(key);
        }
        if self.chat.typing {
            return self.type_key(key, false);
        }
        if self.chat.listing && key == "escape" {
            self.chat.list(false);
            return true;
        }
        if self.guide.ways_open && key == "escape" {
            self.guide.ways_open = false;
            return true;
        }
        // The timeline is over the map while it is up: the keys are its own,
        // but for the one that asks a question.
        if self.timeline.is_open() {
            match key {
                "escape" | "t" => self.show_timeline(false),
                "down" | "right" => self.timeline.step(true),
                "up" | "left" => self.timeline.step(false),
                "/" => self.start_typing(),
                _ => return false,
            }
            return true;
        }
        match key {
            "t" if self.scene.is_some() => {
                self.show_timeline(true);
                return true;
            }
            "/" => {
                self.start_typing();
                return true;
            }
            "p" if self.selected_function().is_some() => {
                self.paths_from_selected();
                return true;
            }
            "e" if self.can_explain() => {
                self.explain();
                return true;
            }
            "n" if self.can_narrate() => {
                self.narrate();
                return true;
            }
            "w" if self.code_open() && (self.drawer.walking() || self.drawer.can_walk().is_some()) => {
                self.walk();
                return true;
            }
            _ => {}
        }
        // A walkthrough has the arrow keys while it is on.
        if self.code_open() && self.drawer.walking() {
            match key {
                "right" | "down" | "space" => {
                    self.walk_on();
                    return true;
                }
                "left" | "up" => {
                    self.drawer.walk_step(false, self.now);
                    return true;
                }
                "escape" => {
                    self.drawer.end_walk();
                    return true;
                }
                _ => {}
            }
        }
        if self.playing() && self.flow_key(key) {
            return true;
        }
        if self.guide.tab != Tab::Map && !self.playing() {
            match key {
                "up" | "down" => self.guide.scroll_by(if key == "up" { 72.0 } else { -72.0 }),
                "escape" if self.side_out() => self.close_side(),
                "escape" | "backspace" if self.guide.table.is_some() => self.go_page(Tab::Tables),
                "escape" | "backspace" | "0" => self.press_hot(Hot::Look(Part::default())),
                "c" => self.toggle_code(),
                _ => return false,
            }
            return true;
        }
        match key {
            "0" => {
                self.close_flow();
                self.go(0);
            }
            "enter" | "space" => match self.path.last().copied() {
                Some(item) if self.leaf(item) || self.scene.as_ref().is_some_and(|s| s.items[item].kind == Kind::File) => self.show_code(),
                _ => self.step("right"),
            },
            "left" | "right" | "up" | "down" if !self.playing() => self.step(key),
            "c" => self.toggle_code(),
            "escape" if self.side_out() => self.close_side(),
            "escape" if self.guide.domain.is_some() => self.choose_domain(None),
            "escape" | "backspace" if self.marking.is_some() && self.path.is_empty() => self.go_back(),
            "escape" | "backspace" => return self.look_out(),
            _ => return false,
        }
        true
    }

    /// Goes to the next thing on the same card or the one before it, into
    /// what is open, or back out of it.
    fn step(&mut self, key: &str) {
        if key == "left" {
            self.look_out();
            return;
        }
        let at = self.path.last().copied();
        let into = key == "right" || at.is_none();
        let depth = if into { self.columns.len() - 1 } else { self.path.len() - 1 };
        // There is nothing in what is picked.
        if into && at.is_some_and(|at| self.leaf(at)) {
            return;
        }
        let Some(column) = self.columns.get(depth) else { return };
        let listed = |of: usize, all: bool| -> Vec<usize> { column.rows().map(|r| r.item).filter(|&i| all || self.full.contains(&of) || self.plan.row(Part::of(i)).is_some()).collect() };
        let rows = listed(column.of, false);
        let now = at.filter(|_| !into).and_then(|at| rows.iter().position(|&r| r == at));
        let next = match (now, key) {
            (None, "up") => rows.last().copied(),
            (None, _) => rows.first().copied(),
            (Some(n), "up") => n.checked_sub(1).map(|n| rows[n]),
            (Some(n), _) if n + 1 < rows.len() => Some(rows[n + 1]),
            // Past the last of those there is room for are the others.
            (Some(_), _) => {
                let all = listed(column.of, true);
                let of = column.of;
                let next = all.iter().copied().find(|i| !rows.contains(i));
                if next.is_some() {
                    self.full.insert(of);
                }
                next
            }
        };
        if let Some(next) = next {
            self.go(next);
        }
    }

    /// A click at a point in the window, as the mouse would make it.
    pub fn click_at(&mut self, x: f32, y: f32, click_count: usize) {
        let position = point(px(x), px(y));
        self.mouse_down(&MouseDownEvent { button: MouseButton::Left, position, modifiers: Default::default(), click_count, first_mouse: false });
        self.mouse_up(&MouseUpEvent { button: MouseButton::Left, position, modifiers: Default::default(), click_count });
    }

    /// A turn of the wheel at a point in the window.
    pub fn wheel_at(&mut self, x: f32, y: f32, dy: f32) {
        self.scroll(&ScrollEvent {
            position: point(px(x), px(y)),
            delta: gpui::ScrollDelta::Pixels(point(px(0.0), px(dy))),
            ..Default::default()
        });
    }

    /// What a point is over.
    fn press_at(&self, x: f32, y: f32) -> Press {
        if self.guide.on_over(&self.whole, x, y) {
            return Press::Over;
        }
        if self.guide.over() {
            return Press::Beside;
        }
        if let Some((_, hot)) = self.hot.iter().rev().find(|(r, _)| r.contains(x, y)) {
            return Press::Hot(*hot);
        }
        let side = self.side_rect().0;
        if side.w > 1.0 && x >= side.x {
            return Press::Side;
        }
        let area = self.area();
        if self.timeline.is_open() && area.contains(x, y) {
            return Press::Timeline;
        }
        if self.playing() || !area.contains(x, y) {
            return Press::Map(None);
        }
        // On what is said of the map, which is nothing to press.
        if !self.map_area().contains(x, y) {
            return Press::Beside;
        }
        if self.guide.tab != Tab::Map {
            return Press::Page;
        }
        Press::Map(self.plan.at(x - area.x, y - area.y))
    }

    pub(crate) fn mouse_down(&mut self, event: &MouseDownEvent) {
        let (x, y): (f32, f32) = (event.position.x.into(), event.position.y.into());
        if self.settings_open {
            self.press = None;
            if event.button == MouseButton::Left {
                let hit = self.settings_hits.iter().find(|(r, _)| r.contains(x, y)).map(|(_, hit)| *hit);
                match hit {
                    Some(hit) => self.press_setting(hit),
                    // A click outside the panel puts it away.
                    None if !self.settings_rect.contains(x, y) => self.settings_open = false,
                    None => {}
                }
            }
            return;
        }
        if event.button != MouseButton::Left {
            return;
        }
        let press = self.press_at(x, y);
        // A click beside the list of what was asked before puts it away, and does nothing else.
        if self.chat.listing && press != Press::Hot(Hot::Before) && !self.chat.on_list(x, y) {
            self.chat.list(false);
            self.press = None;
            return;
        }
        self.press = Some(press);
        if press != Press::Side {
            self.chat.typing = false;
        }
        // Nothing has been typed to be found, so there is nothing to put away.
        if press != Press::Over && self.guide.finding && !self.guide.over() {
            self.guide.clear_find();
        }
        // A click beside what is up puts it away, and does nothing else.
        if press == Press::Beside {
            self.guide.clear_find();
            self.guide.ways_open = false;
            self.press = None;
        }
    }

    pub(crate) fn mouse_move(&mut self, event: &MouseMoveEvent) {
        // A script points at things itself; the real pointer would undo it.
        if self.script.is_some() {
            return;
        }
        self.point_to(event.position.x.into(), event.position.y.into());
    }

    /// The pointer is here: what is under it is marked.
    pub fn point_to(&mut self, x: f32, y: f32) {
        let over = self.press_at(x, y);
        let away = (-1.0, -1.0);
        let at = |on: bool| if on { (x, y) } else { away };
        self.guide.point(matches!(over, Press::Page | Press::Over).then_some((x, y)));
        let (tx, ty) = at(over == Press::Timeline);
        self.timeline.point(tx, ty);
        let body = self.side_body();
        let on_side = over == Press::Side;
        let (cx, cy) = at(on_side && self.side == Side::Ask);
        self.chat.point(cx, cy);
        let (dx, dy) = at(on_side && self.side == Side::Code);
        self.drawer.point(&body, dx, dy);
        self.hot_hover = match over {
            Press::Hot(hot) => Some(hot),
            _ => None,
        };
        self.hover = match over {
            Press::Map(part) => part,
            // A place an answer cites lights up on the map while the pointer is on it.
            _ => self.chat.hovered_cite().and_then(|(path, _)| {
                let scene = self.scene.as_ref()?;
                self.drawn(scene.file_item(path)?)
            }),
        };
    }

    pub(crate) fn mouse_up(&mut self, event: &MouseUpEvent) {
        if event.button != MouseButton::Left {
            return;
        }
        let (x, y): (f32, f32) = (event.position.x.into(), event.position.y.into());
        let Some(press) = self.press.take().filter(|p| *p == self.press_at(x, y)) else { return };
        self.now = Instant::now();
        match press {
            Press::Page | Press::Over => {
                if let Some(act) = self.guide.click(x, y) {
                    self.act(act);
                }
            }
            Press::Beside => {}
            Press::Side if self.side == Side::Code => match self.drawer.click(x, y) {
                Some(DrawerHit::Walk) => self.walk(),
                Some(DrawerHit::Back) => {
                    self.drawer.walk_step(false, self.now);
                }
                Some(DrawerHit::Forward) => self.walk_on(),
                None => {}
            },
            Press::Side => {
                if let Some(hit) = self.chat.click(x, y) {
                    self.chat_hit(hit);
                }
            }
            Press::Timeline => {
                if let Some(hit) = self.timeline.click(x, y) {
                    self.timeline_hit(hit);
                }
            }
            Press::Hot(hot) => self.press_hot(hot),
            Press::Map(_) if self.playing() => {}
            Press::Map(None) => self.select(None),
            Press::Map(Some(part)) => self.click_part(part, event.click_count >= 2),
        }
    }

    /// A click opens what is clicked, beside what it is in. What has nothing
    /// in it is picked, and the next click on it reads its code.
    fn click_part(&mut self, part: Part, twice: bool) {
        // Everything may have moved since the first of the two.
        let part = if twice { self.clicked.unwrap_or(part) } else { part };
        self.clicked = Some(part);
        if part.rest {
            if !twice {
                self.toggle_full(part.item);
            }
        } else if self.leaf(part.item) {
            self.show_code();
        } else if !twice {
            self.go(part.item);
            if self.code_open() {
                self.show_code();
            }
        }
    }

    /// Does what one of the buttons over the map asked for.
    pub fn press_hot(&mut self, hot: Hot) {
        self.now = Instant::now();
        match hot {
            Hot::Look(part) => {
                self.show_timeline(false);
                self.close_flow();
                // What is lit stays lit on the way up, but for the whole of it.
                let marking = self.marking.filter(|_| part != Part::default());
                self.show_map();
                self.marking = marking;
                self.look_into(part);
                if part == Part::default() {
                    self.guide.domain = None;
                    self.open_table(None);
                }
            }
            Hot::Page(tab) => self.go_page(tab),
            Hot::Back => self.go_back(),
            Hot::Ways => self.guide.ways_open = !self.guide.ways_open,
            Hot::Find => self.find(),
            Hot::Show(Side::Code) => {
                if self.code_stale || !self.drawer.has_code() {
                    self.show_code();
                }
                self.show_side(Side::Code);
            }
            Hot::Show(Side::Ask) => self.start_typing(),
            Hot::Before => self.list_before(),
            Hot::Close => self.close_side(),
            Hot::Explain => self.explain(),
            Hot::Paths => self.paths_from_selected(),
            Hot::Narrate => self.narrate(),
            Hot::Folder => self.wants_folder = true,
            Hot::Timeline => self.show_timeline(!self.timeline.is_open()),
            Hot::Prev | Hot::Next | Hot::Step(_) => {
                let Some(play) = &mut self.play else { return };
                play.pause();
                let step = match hot {
                    Hot::Prev => play.step.saturating_sub(1),
                    Hot::Step(step) => step,
                    _ => play.step + 1,
                };
                self.go_step(step);
            }
            Hot::Play => self.toggle_play(),
        }
    }

    pub(crate) fn scroll(&mut self, event: &ScrollEvent) {
        let delta = event.delta.pixel_delta(px(16.0));
        let (dx, dy): (f32, f32) = (delta.x.into(), delta.y.into());
        let (x, y): (f32, f32) = (event.position.x.into(), event.position.y.into());
        match self.press_at(x, y) {
            Press::Page | Press::Over => self.guide.scroll_by(dy),
            Press::Beside => {}
            Press::Side => {
                let body = self.side_body();
                match self.side {
                    Side::Code => self.drawer.scroll_by(&body, dy, Instant::now()),
                    Side::Ask => self.chat.scroll_by(&body, x, y, dy),
                }
            }
            Press::Timeline => self.timeline.scroll_by(dy),
            _ if self.playing() => {
                if let Some(way) = &mut self.way {
                    way.scroll_by(dx, dy);
                }
            }
            _ if event.modifiers.platform || event.modifiers.control => self.squeeze(dy * 0.006, x, y),
            // The card under the pointer, or all of those for the packages.
            _ => {
                let area = self.area();
                if let Some(of) = self.plan.pane_at(x - area.x, y - area.y) {
                    let at = self.scrolls.entry(of).or_default();
                    let to = (*at - dy).max(0.0);
                    if to != *at {
                        *at = to;
                        self.stale.get_or_insert(false);
                    }
                }
            }
        }
    }

    pub(crate) fn pinch(&mut self, event: &PinchEvent) {
        self.squeeze(event.delta, event.position.x.into(), event.position.y.into());
    }

    /// Spreading two fingers over something opens it; bringing them
    /// together goes back out.
    fn squeeze(&mut self, by: f32, x: f32, y: f32) {
        if self.turn.is_some() || self.playing() || self.pinched * by < 0.0 {
            self.pinched = 0.0;
        }
        if self.turn.is_some() || self.playing() {
            return;
        }
        self.pinched += by;
        if self.pinched > 0.3 {
            self.pinched = 0.0;
            if let Press::Map(Some(part)) = self.press_at(x, y) {
                if part.rest || self.scene.as_ref().is_some_and(|s| s.openable(part.item)) {
                    self.look_into(part);
                }
            }
        } else if self.pinched < -0.3 {
            self.pinched = 0.0;
            self.look_out();
        }
    }

    // ---- the pages -----------------------------------------------------------------

    fn flows_from(&mut self, entry: usize) -> Vec<query::Flow> {
        let Some(e) = self.guide.entries.get(entry) else { return Vec::new() };
        let start = match e.sym {
            Some(sym) => Start::Function(sym),
            None => Start::File(e.file),
        };
        let found = self.reader().and_then(|r| query::flows(r, start, MAX_FLOWS * 4).ok()).unwrap_or_default();
        crate::guide::varied(found, MAX_FLOWS)
    }

    /// Does what a click on a page, or on a suggestion in the panel, asked for.
    pub fn act(&mut self, act: Act) {
        self.now = Instant::now();
        // What it goes to is on the canvas, which the timeline is over.
        let asks_only = matches!(act, Act::SuggestStart | Act::SuggestDomains | Act::Since | Act::Seen | Act::TellChanges | Act::ClearFind);
        if self.timeline.is_open() && !asks_only {
            self.show_timeline(false);
        }
        match act {
            Act::Tab(Tab::Map) => self.press_hot(Hot::Look(Part::default())),
            Act::Tab(tab) => self.go_page(tab),
            Act::OnMap => self.on_map(),
            Act::ClearFind => self.guide.clear_find(),
            Act::Pick(n) => {
                if let Some(hit) = self.guide.found.functions.0.get(n) {
                    let (sym, name, path, line) = (hit.id, hit.name.clone(), hit.path.clone(), hit.line);
                    self.start_from(sym, &name, &path, line);
                }
            }
            Act::FoundFile(n) => {
                if let Some((path, _)) = self.guide.found.files.0.get(n).cloned() {
                    self.guide.clear_find();
                    self.show_part(&path);
                }
            }
            Act::FoundType(n) => {
                if let Some(hit) = self.guide.found.types.0.get(n).cloned() {
                    self.guide.clear_find();
                    self.close_flow();
                    self.show_map();
                    self.go_line(&hit.path, hit.line, String::new(), false);
                }
            }
            Act::Entry(i) => {
                self.guide.clear_find();
                let flows = self.flows_from(i);
                let none = flows.is_empty();
                self.close_flow();
                self.guide.choose(Some(i), flows);
                if none {
                    self.show_entry(i);
                } else {
                    self.start_flow(0);
                }
            }
            Act::Flow(f) => {
                self.guide.ways_open = false;
                self.start_flow(f);
            }
            Act::SuggestStart => self.suggest(true),
            Act::SuggestDomains => self.suggest(false),
            Act::Lead(i) => self.follow_lead(i),
            Act::Domain(d) => self.choose_domain(if self.guide.domain == Some(d) { None } else { Some(d) }),
            Act::Part(d, p) => {
                if let Some(path) = self.guide.domains.get(d).and_then(|dom| dom.parts.get(p)).cloned() {
                    self.show_part(&path);
                }
            }
            Act::Since => self.next_since(),
            Act::Changed(i) => {
                let Some(path) = self.changes.as_ref().and_then(|c| c.changes.files.get(i)).map(|f| f.path.clone()) else { return };
                let open = self.guide.changed_open.as_deref() != Some(path.as_str());
                self.guide.open_changed(open.then_some(path));
            }
            Act::ChangedSym(i, n) => self.go_change(i, n),
            Act::Seen => self.mark_seen(),
            Act::TellChanges => self.tell_changes(true),
            Act::Affected(i) => self.play_affected(i),
            Act::Table(t) => {
                self.go_page(Tab::Tables);
                self.open_table(Some(t));
            }
            Act::TableWay(n) => self.play_table_way(n),
            Act::TableCode(n) => {
                let name = self.guide.table.and_then(|t| self.guide.tables.get(t)).map(|t| t.name.clone()).unwrap_or_default();
                if let Some(by) = self.guide.reach.touchers.get(n) {
                    let writes = by.access & WRITES != 0;
                    let touch = query::Touch { name, access: by.access, line: by.line };
                    let (path, line) = (by.path.clone(), by.line);
                    self.go_line(&path, line, format!("{} on line {line}", sentence(&query::tables_said(&[touch], 1))), writes);
                }
            }
        }
    }

    // ---- tables ------------------------------------------------------------------

    /// Has the page of tables list what comes to one, or the tables.
    pub fn open_table(&mut self, table: Option<usize>) {
        let name = table.and_then(|t| self.guide.tables.get(t)).map(|t| t.name.clone());
        let reach = name.and_then(|name| query::reach_table(self.reader()?, &name).ok()).unwrap_or_default();
        self.guide.open_table(table, reach);
        self.lit_stale = true;
    }

    /// Shows the way from an entry point to the chosen table. Asked for
    /// again while it is shown, it is put away.
    fn play_table_way(&mut self, n: usize) {
        let Some(name) = self.guide.table.and_then(|t| self.guide.tables.get(t)).map(|t| t.name.clone()) else { return };
        let Some(way) = self.guide.reach.ways.get(n).map(|w| w.way.clone()) else { return };
        if self.guide.comes(&way.entry) && self.playing() {
            self.close_flow();
            return;
        }
        let Some(mut flow) = self.reader().and_then(|r| query::flow_of_way(r, &way).ok()) else { return };
        flow.hops.retain(|h| self.scene.as_ref().is_some_and(|s| s.file_item(&h.path).is_some()));
        if flow.hops.is_empty() {
            return;
        }
        // What is said of the end names the table that was asked about; its
        // code says all that is touched there.
        let asked: Vec<query::Touch> = flow.tables.iter().filter(|t| t.name.eq_ignore_ascii_case(&name)).cloned().collect();
        self.play_way(flow, String::new(), way.entry.name.clone(), query::tables_said(&asked, 1));
        self.guide.set_came(Some((way.entry.name, way.entry.path)));
    }

    /// Shows a way the index knows in place of one of an entry point's paths.
    /// `ran` is said of its last step.
    fn play_way(&mut self, flow: query::Flow, ran: String, title: String, touch: String) {
        self.now = Instant::now();
        self.close_flow();
        self.pointed = Some(flow);
        self.pointed_ran = Some(ran);
        self.flow_title = title.into();
        self.flow_touch = touch.into();
        self.flow_id.clear();
        self.lay_way(0, false);
        self.lend_code();
    }

    // ---- what changed ---------------------------------------------------------------

    /// Has the comparison worked out again, on another thread. `stamp` says
    /// the reader has the repository in front of them as it is now.
    fn refresh_changes(&mut self, stamp: bool) {
        let Some(engine) = &self.engine else { return };
        self.changes_turn += 1;
        self.changes_stamp = stamp;
        self.changes_due = Some(crate::changed::start(engine.root.clone(), engine.db.clone(), self.seen.seen.clone(), self.since, self.changes_turn));
    }

    /// Takes a comparison that has been worked out.
    fn take_changes(&mut self, ready: Ready) {
        if self.changes_stamp
            && let (Some(now), Some(engine)) = (ready.now, &self.engine)
        {
            // Only the time differs between two looks at the same thing.
            let same = self.seen.latest.as_ref().is_some_and(|l| l.head == now.head && l.dirty == now.dirty);
            self.seen.latest = Some(now);
            if !same || self.seen.seen.is_none() {
                self.seen.save(&engine.db);
            }
        }
        let loaded = ready.loaded.map(Arc::new);
        self.changes = loaded.clone();
        self.lit_stale = true;
        self.offers_stale = true;
        self.guide.set_changed(loaded);
        // Whatever was said of another change is not said of this one.
        let of = self.change_key();
        if of != self.told_of {
            self.told_of = of;
            self.guide.set_told(None, false);
            self.tell_changes(false);
        }
        if self.code_open() && !self.playing() && !self.drawer.walking() && !self.code_stale {
            self.show_code();
        }
    }

    /// What the model would be sent about the change, and a fingerprint of it.
    fn change_asked(&self) -> Option<(String, String, u64)> {
        let loaded = self.changes.as_ref().filter(|c| !c.changes.files.is_empty())?;
        let digest = recon_core::changes::digest(&loaded.changes, recon_ai::cards::CHANGE_TOKENS);
        let key = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            (&loaded.named, &digest).hash(&mut h);
            h.finish()
        };
        Some((loaded.named.clone(), digest, key))
    }

    fn change_key(&self) -> Option<u64> {
        self.change_asked().map(|a| a.2)
    }

    /// Asks the model what the change comes to: one request, with the list
    /// the page shows and nothing else. Unasked, only an answer kept from
    /// before is looked for, which costs nothing.
    pub fn tell_changes(&mut self, asked: bool) {
        let Some((since, digest, key)) = self.change_asked() else { return };
        if self.told_ask.is_some_and(|(_, was_asked, of)| of == key && (was_asked || !asked)) {
            return;
        }
        self.now = Instant::now();
        if asked && self.spent() {
            return;
        }
        let id = if asked {
            self.chat.requested("", "What changed")
        } else {
            self.quiet_ask += 1;
            self.quiet_ask - 1
        };
        self.told_ask = Some((id, asked, key));
        if asked {
            self.guide.set_told(None, true);
        }
        self.send(Ask { id, kind: AskKind::Changes { since, digest }, effort: None, allowance: if asked { self.chat.left() } else { None }, kept_only: !asked });
    }

    /// The request for what the change comes to has ended, with or without an answer.
    pub(crate) fn told(&mut self, id: u64, text: Option<&str>) -> Option<bool> {
        let (_, asked, of) = self.told_ask.filter(|t| t.0 == id)?;
        self.told_ask = None;
        if Some(of) == self.told_of {
            let said = text.map(|t| t.replace('`', "").split_whitespace().collect::<Vec<_>>().join(" ")).filter(|t| !t.is_empty());
            if said.is_some() || asked {
                self.guide.set_told(said, false);
            }
        }
        Some(asked)
    }

    /// For a script: the comparison asked for last has been worked out.
    pub fn changes_ready(&self) -> bool {
        self.engine.is_some() && self.changes_due.is_none()
    }

    /// For a script: the nth file as the page lists them.
    pub fn changed_file(&self, n: usize) -> Option<usize> {
        self.changes.as_ref()?.order.get(n).copied()
    }

    /// Compares with the next thing there is to compare with.
    fn next_since(&mut self) {
        let Some(loaded) = &self.changes else { return };
        let at = loaded.choices.iter().position(|c| *c == loaded.since).unwrap_or(0);
        self.since = loaded.choices.get((at + 1) % loaded.choices.len().max(1)).copied();
        self.refresh_changes(self.present);
    }

    /// Takes the repository as it is now for seen: from here on, "since your
    /// last visit" means since this moment.
    pub fn mark_seen(&mut self) {
        let Some(engine) = &self.engine else { return };
        let Some(now) = recon_core::changes::Visit::now(&engine.root, Some(&crate::changed::keep_for(&engine.db))) else { return };
        self.seen = Seen { seen: Some(now.clone()), latest: Some(now) };
        self.seen.save(&engine.db);
        self.refresh_changes(self.present);
    }

    /// What the change is compared with, as it is said in the middle of a sentence.
    fn against(loaded: &Loaded) -> String {
        let mut against = loaded.against.clone();
        if let Some(first) = against.get_mut(0..1) {
            first.make_ascii_lowercase();
        }
        against
    }

    /// Opens one changed function, with its changed lines marked, and shows
    /// where it is on the map.
    pub fn go_change(&mut self, file: usize, sym: usize) {
        let Some(loaded) = self.changes.clone() else { return };
        let Some((f, s)) = loaded.changes.files.get(file).and_then(|f| Some((f, f.syms.get(sym)?))) else { return };
        self.now = Instant::now();
        let held = self.scene.as_ref().and_then(|scene| scene.items[scene.file_item(&f.path)?].file);
        let (Some(held), Some(id)) = (held, s.sym) else {
            // The index does not have it as it is now: the line will do.
            self.go_line(&f.path, s.line, "Changed".to_string(), false);
            return;
        };
        let note = format!("{} {}", if s.status == recon_core::changes::Status::Added { "New" } else { "Changed" }, Self::against(&loaded));
        let shown = self.shown(held, Some(id), s.name.clone(), format!("{}:{}", f.path, s.line), note, Vec::new(), Vec::new());
        self.close_flow();
        // A page stays up beside the code that was opened from it.
        if self.guide.tab == Tab::Map {
            self.show_place(&f.path, Some(id));
        }
        self.put_code(shown);
    }

    /// The nth listed entry point that runs the change.
    pub fn affected_at(&self, n: usize) -> Option<usize> {
        self.changes.as_ref()?.ran.get(n).copied()
    }

    /// Shows the way from an entry point to the nearest code that changed.
    /// Asked for again while it is shown, it is put away.
    pub fn play_affected(&mut self, i: usize) {
        let Some(loaded) = self.changes.clone() else { return };
        let Some(a) = loaded.changes.affected.get(i) else { return };
        if self.guide.runs(a) && self.playing() {
            self.close_flow();
            return;
        }
        self.now = Instant::now();
        let hops: Vec<query::Hop> = a.hops.iter().filter(|h| self.scene.as_ref().is_some_and(|s| s.file_item(&h.path).is_some())).cloned().collect();
        if hops.len() < 2 {
            // The entry point is itself what changed: there is no way to
            // show, only the function with its changed lines.
            let at = a.hops.last().and_then(|h| h.sym).and_then(|id| {
                loaded.changes.files.iter().enumerate().find_map(|(f, file)| Some((f, file.syms.iter().position(|s| s.sym == Some(id))?)))
            });
            match (at, a.hops.last()) {
                (Some((f, s)), _) => self.go_change(f, s),
                (None, Some(hop)) => self.go_line(&hop.path.clone(), hop.line, "Changed".to_string(), false),
                _ => {}
            }
            return;
        }
        let name_matched = hops.iter().filter(|h| h.prov >= Prov::Heuristic as u8).count();
        let flow = query::Flow { hops, boundaries: Vec::new(), tables: Vec::new(), name_matched };
        let ran = format!("{} {}", a.status.label(), Self::against(&loaded));
        self.play_way(flow, ran.clone(), a.entry.clone(), ran);
        self.guide.set_ran(Some((a.entry.clone(), a.path.clone())));
    }

    // ---- start here and domains ----------------------------------------------------

    /// Puts what is kept about the repository in the panel, leaving out any
    /// place the index no longer has.
    pub(crate) fn apply_notes(&mut self) {
        let known = |path: &str| self.scene.as_ref().is_some_and(|s| s.file_item(path).is_some());
        let start = self.notes.start.clone().map(|mut start| {
            start.leads.retain(|l| if l.spot.entry { self.guide.entries.iter().any(|e| e.name == l.spot.name && e.path == l.spot.path) } else { known(&l.spot.path) });
            start
        });
        let domains: Vec<recon_ai::cards::Domain> = self
            .notes
            .domains
            .iter()
            .map(|d| recon_ai::cards::Domain { parts: d.parts.iter().filter(|p| known(p)).cloned().collect(), ..d.clone() })
            .filter(|d| !d.parts.is_empty())
            .collect();
        self.guide.set_start(start);
        self.guide.set_domains(domains);
        self.guide.set_asking(self.start_ask.is_some(), self.domains_ask.is_some());
        self.lit_stale = true;
    }

    pub(crate) fn save_notes(&mut self) {
        if let Some(engine) = &self.engine {
            let _ = self.notes.store(&crate::notes::path_for(&engine.db));
        }
    }

    /// Asks the model where to start, or to group the map into domains.
    pub fn suggest(&mut self, start: bool) {
        if self.scene.is_none() || (if start { self.start_ask } else { self.domains_ask }).is_some() {
            return;
        }
        self.now = Instant::now();
        if self.spent() {
            return;
        }
        let id = self.chat.requested("", if start { crate::chat::START } else { crate::chat::DOMAINS });
        if start {
            self.start_ask = Some(id);
        } else {
            self.domains_ask = Some(id);
        }
        self.guide.set_asking(self.start_ask.is_some(), self.domains_ask.is_some());
        let kind = if start { AskKind::Start } else { AskKind::Domains };
        self.send(Ask { id, kind, effort: None, allowance: self.chat.left(), kept_only: false });
    }

    /// A request did not come to anything: whatever was waiting for it stops waiting.
    pub(crate) fn ask_ended(&mut self, id: u64) {
        if self.start_ask == Some(id) {
            self.start_ask = None;
        }
        if self.domains_ask == Some(id) {
            self.domains_ask = None;
        }
        if self.timeline_ask == Some(id) {
            self.timeline_failed("The model did not write a timeline. What it said, if anything, is in the Ask panel, under the whole project.".to_string());
        }
        self.guide.set_asking(self.start_ask.is_some(), self.domains_ask.is_some());
    }

    // ---- the timeline --------------------------------------------------------------

    /// Puts the timeline up or takes it down. Each time it is put up the
    /// history is counted, which costs two short runs of git; whether more
    /// is done is decided when the count is in.
    pub fn show_timeline(&mut self, open: bool) {
        if self.scene.is_none() {
            return;
        }
        self.now = Instant::now();
        self.timeline.set_open(open, self.now);
        if open
            && !self.timeline.busy()
            && let Some(root) = self.engine.as_ref().map(|e| e.root.clone())
        {
            self.timeline.look(&root);
        }
    }

    /// Takes what the thread reading git has come back with. True if there was anything.
    fn drain_history(&mut self) -> bool {
        let found = self.timeline.poll();
        let any = !found.is_empty();
        for found in found {
            match found {
                Found::Probe(Err(why), _) => self.timeline.fail(Step::Look, why),
                Found::History(Err(why)) => self.timeline.fail(Step::Read, why),
                Found::Probe(Ok(None), _) => {
                    self.timeline.probe = None;
                    self.timeline.phase = Phase::Absent;
                }
                Found::Probe(Ok(Some(probe)), behind) => {
                    let (head, commits) = (probe.head.clone(), probe.commits);
                    self.timeline.probe = Some(probe);
                    // What was read earlier is of a history that has since moved on.
                    if self.timeline.history.as_ref().is_some_and(|h| h.head != head) {
                        self.timeline.history = None;
                    }
                    // The model may still be writing from what was read before.
                    self.timeline.phase = if self.timeline_ask.is_some() { Phase::Writing } else { Phase::Rest };
                    if let Some(kept) = &self.timeline.kept {
                        // A timeline is kept: all there is to say is how far
                        // behind it is, counted from the commit it ended at.
                        // Nought stands for a history that no longer runs
                        // through that commit, where there is no counting.
                        self.timeline.newer = match behind {
                            _ if kept.head == head => None,
                            Some(Some(0)) => None,
                            Some(Some(new)) => Some(new),
                            Some(None) | None => Some(0),
                        };
                    } else if self.timeline.history.is_some() || self.timeline_ask.is_some() {
                        // Read already in this launch: the model is asked again only if the reader says so.
                    } else if commits > recon_core::history::LONG {
                        // A long one is not read until the reader has seen how long it is.
                        self.timeline.phase = Phase::Long;
                    } else {
                        self.read_history();
                    }
                }
                Found::History(Ok(history)) => {
                    self.timeline.history = Some(Arc::new(history));
                    self.timeline.phase = Phase::Rest;
                    // The model is asked only by somebody who has been told
                    // that it will be.
                    if std::mem::take(&mut self.timeline.wanted) || self.timeline.again {
                        self.write_timeline();
                    }
                }
            }
        }
        any
    }

    /// Has git read the history that was counted, against the parts of the map.
    fn read_history(&mut self) {
        let Some(root) = self.engine.as_ref().map(|e| e.root.clone()) else { return };
        self.timeline_parts = self.reader().and_then(|r| recon_ai::timeline::parts(r).ok()).unwrap_or_default();
        let areas = self.timeline_parts.iter().map(|p| p.path.clone()).collect();
        self.timeline.read(&root, areas);
    }

    /// Asks the model to pick the milestones out of what git read: one
    /// short message, with no code and no lookups.
    fn write_timeline(&mut self) {
        let Some(history) = self.timeline.history.clone() else { return };
        if self.timeline_ask.is_some() {
            return;
        }
        self.now = Instant::now();
        if self.spent() {
            self.timeline.again = false;
            return;
        }
        let id = self.chat.requested("", "Timeline");
        self.timeline_ask = Some(id);
        self.timeline.phase = Phase::Writing;
        let kind = AskKind::Timeline { history, parts: self.timeline_parts.clone(), domains: self.notes.domains.clone() };
        self.send(Ask { id, kind, effort: None, allowance: self.chat.left(), kept_only: false });
    }

    /// The model was asked for the timeline and none came of it.
    pub(crate) fn timeline_failed(&mut self, why: String) {
        self.timeline_ask = None;
        self.timeline.again = false;
        self.timeline.fail(Step::Write, why);
    }

    /// Does what a click in the timeline asked for.
    pub fn timeline_hit(&mut self, hit: TimeHit) {
        self.now = Instant::now();
        match hit {
            TimeHit::Go => match self.timeline.phase.clone() {
                Phase::Long => {
                    self.timeline.wanted = true;
                    self.read_history();
                }
                Phase::Rest if self.timeline.history.is_some() => self.write_timeline(),
                // Trying again does the step that failed, if what came before it still stands.
                Phase::Failed(_) => match self.timeline.failed_at {
                    Step::Write if self.timeline.history.is_some() => self.write_timeline(),
                    Step::Read | Step::Write if self.timeline.probe.is_some() => self.read_history(),
                    _ => {
                        if let Some(root) = self.engine.as_ref().map(|e| e.root.clone()) {
                            self.timeline.look(&root);
                        }
                    }
                },
                _ => {}
            },
            TimeHit::Again => {
                if self.timeline.busy() || self.timeline.probe.is_none() {
                    return;
                }
                self.timeline.again = true;
                if self.timeline.history.is_some() {
                    self.write_timeline();
                } else {
                    self.read_history();
                }
            }
            TimeHit::Milestone(n) => self.timeline.choose(if self.timeline.chosen == Some(n) { None } else { Some(n) }),
            TimeHit::Part(milestone, part) => {
                if let Some(path) = self.timeline.part(milestone, part) {
                    self.show_timeline(false);
                    self.show_part(&path);
                }
            }
        }
    }

    /// Goes to one of the places "Start here" suggests: shows the first path
    /// from an entry point, or looks into a part of the map.
    pub fn follow_lead(&mut self, lead: usize) {
        let Some(spot) = self.guide.start.as_ref().and_then(|s| s.leads.get(lead)).map(|l| l.spot.clone()) else { return };
        self.now = Instant::now();
        if spot.entry {
            let Some(entry) = self.guide.entries.iter().position(|e| e.name == spot.name && e.path == spot.path) else { return };
            self.act(Act::Entry(entry));
        } else {
            self.show_part(&spot.path);
        }
        self.guide.lead = Some(lead);
    }

    /// An entry point with no path to follow: shows where it is.
    fn show_entry(&mut self, entry: usize) {
        let Some((path, sym)) = self.guide.entries.get(entry).map(|e| (e.path.clone(), e.sym)) else { return };
        self.show_part(&path);
        self.show_place(&path, sym);
    }

    // ---- paths ---------------------------------------------------------------------

    /// A path is being shown, and is not on its way out.
    pub fn playing(&self) -> bool {
        self.play.as_ref().is_some_and(|p| !p.leaving)
    }

    /// Shows a path, at its first step.
    pub fn start_flow(&mut self, flow: usize) {
        if flow < self.guide.flows.len() {
            self.begin_flow(flow, 0, self.playing());
            self.lend_code();
        }
    }

    /// A path of a step or two is little to look at, so its code comes out
    /// beside it, unless there is something there already, there is no room,
    /// or it has been put away before.
    fn lend_code(&mut self) {
        const SHORT: usize = 2;
        const ROOM: f32 = 1000.0;
        if self.playing() && !self.side_out() && !self.code_unwanted && self.whole.w >= ROOM && self.way.as_ref().is_some_and(|w| w.cards.len() <= SHORT) {
            self.show_code();
            self.code_lent = self.code_open();
        }
    }

    /// `at_once` if there is nothing to fade in from.
    fn begin_flow(&mut self, flow: usize, step: usize, at_once: bool) {
        self.pointed = None;
        self.pointed_ran = None;
        self.guide.set_ran(None);
        self.guide.set_came(None);
        self.guide.set_flow(Some(flow));
        let entry = self.guide.chosen.and_then(|i| self.guide.entries.get(i)).map(|e| e.name.clone()).unwrap_or_default();
        self.flow_title = entry.into();
        let Some(flow) = self.guide.current_flow() else { return };
        self.flow_id = flow.hops.iter().map(|h| format!("{}:{}", h.path, h.line)).collect::<Vec<_>>().join(">");
        self.flow_touch = touches(flow).0.into();
        self.lay_way(step, at_once);
    }

    /// Works out how the chosen path is drawn, and goes to one of its steps.
    pub(crate) fn lay_way(&mut self, step: usize, at_once: bool) {
        let (Some(flow), Some(scene), Some(engine)) = (flow_of(&self.pointed, &self.guide), &self.scene, &self.engine) else { return };
        let calls = self.pointed.is_none() || self.pointed_ran.is_some();
        // Of a way to a table or to a change, only what it was asked for is said.
        let ends = match &self.pointed {
            None => endings(flow),
            Some(_) if self.flow_touch.is_empty() => Vec::new(),
            Some(flow) => vec![(sentence(&self.flow_touch), flow.tables.iter().any(|t| t.access & WRITES != 0) && self.flow_touch.contains("writes "))],
        };
        self.way = Some(Way::new(flow, calls, ends, scene, &self.map, &engine.root));
        let mut play = Play::new(flow.hops.len(), self.now);
        if at_once {
            play.mix = Tween::fixed(1.0);
        }
        play.go(step, self.now);
        self.guide.set_step(play.step);
        self.play = Some(play);
        self.hover = None;
        self.code_stale = true;
        self.keep_step_in_view();
        if self.code_open() {
            self.show_code();
        }
    }

    /// Takes the path away, and brings the map back.
    pub fn close_flow(&mut self) {
        if let Some(play) = self.play.as_mut().filter(|p| !p.leaving) {
            play.leave(self.now);
            self.code_stale = true;
        }
        self.pointed = None;
        self.pointed_ran = None;
        self.guide.ways_open = false;
        self.guide.set_flow(None);
        if std::mem::take(&mut self.code_lent) && self.code_open() {
            self.close_side();
        }
    }

    /// Moves the path to one of its steps.
    pub fn go_step(&mut self, step: usize) {
        self.now = Instant::now();
        let Some(play) = self.play.as_mut().filter(|p| !p.leaving) else { return };
        play.go(step, self.now);
        self.guide.set_step(play.step);
        self.code_stale = true;
        self.keep_step_in_view();
        if self.code_open() {
            self.show_code();
        }
    }

    fn keep_step_in_view(&mut self) {
        if let Some(way) = &mut self.way {
            way.follow = true;
        }
    }

    pub fn toggle_play(&mut self) {
        let Some(play) = &mut self.play else { return };
        let was = play.step;
        play.toggle(self.now);
        if play.step != was {
            let step = play.step;
            self.go_step(step);
        }
    }

    /// A key pressed while a path is shown. False if it means nothing here.
    fn flow_key(&mut self, key: &str) -> bool {
        match key {
            "right" | "down" => self.press_hot(Hot::Next),
            "left" | "up" => self.press_hot(Hot::Prev),
            "space" => self.toggle_play(),
            "enter" => self.toggle_code(),
            "escape" if self.side_out() && !(self.code_lent && self.code_open()) => self.close_side(),
            "escape" => self.close_flow(),
            _ => return false,
        }
        true
    }

    // ---- reading code --------------------------------------------------------------

    pub fn toggle_code(&mut self) {
        if self.code_open() { self.close_side() } else { self.show_code() }
    }

    /// Shows the code of the step being read, or failing that of what is
    /// selected on the map.
    pub fn show_code(&mut self) {
        let shown = if self.playing() { self.step_code() } else { self.picked().and_then(|part| self.item_code(part)) };
        self.code_stale = false;
        match shown {
            Some(shown) => self.put_code(shown),
            None => {
                self.drawer.clear();
                self.show_side(Side::Code);
            }
        }
    }

    pub(crate) fn put_code(&mut self, shown: Shown) {
        self.drawer.show(shown);
        self.code_stale = false;
        self.show_side(Side::Code);
    }

    fn read_source(&mut self, file: i64, sym: Option<i64>) -> Option<query::Source> {
        let root = self.engine.as_ref()?.root.clone();
        query::source(self.reader()?, &root, file, sym, MAX_LINES).ok()
    }

    /// The function a step of the path is in, with the line that calls the
    /// next step marked, or on the last step the lines that leave the process.
    fn step_code(&mut self) -> Option<Shown> {
        let flow = flow_of(&self.pointed, &self.guide)?;
        let step = self.guide.step.min(flow.hops.len().checked_sub(1)?);
        let hop = &flow.hops[step];
        let scene = self.scene.as_ref()?;
        let file = scene.items[scene.file_item(&hop.path)?].file?;
        let (sym, title, place) = (hop.sym, short(&hop.name).to_string(), format!("{}:{}", hop.path, hop.line));
        let mut marks = Vec::new();
        let mut writes = Vec::new();
        // A walkthrough of this stop can go on to the one after it.
        let next: Option<SharedString> = flow.hops.get(step + 1).map(|h| short(&h.name).to_string().into());
        let ran = self.pointed_ran.clone();
        if self.pointed.is_some() && ran.is_none() {
            // Places an answer pointed at are not known to call one another.
            let note = "Pointed out in the answer".to_string();
            return Some(Shown { next, ..self.shown(file, sym, title, place, note, marks, writes) });
        }
        let note = match flow.hops.get(step + 1) {
            Some(next) => {
                marks.extend((next.via_line > 0).then_some(next.via_line));
                let line = if next.via_line > 0 { format!(" on line {}", next.via_line) } else { String::new() };
                if next.prov >= Prov::Heuristic as u8 {
                    format!("Seems to call {}{line}, going by the name alone", short(&next.name))
                } else {
                    format!("{} {}{line}", if next.rendered { "Renders" } else { "Calls" }, short(&next.name))
                }
            }
            None => {
                let mut said: Vec<String> = ran.into_iter().filter(|r| !r.is_empty()).collect();
                for (kind, lib, line) in &flow.boundaries {
                    let what = match kind {
                        Boundary::Database => "a database",
                        Boundary::Network => "the network",
                        Boundary::Filesystem => "files",
                        Boundary::Queue => "a queue",
                        Boundary::Process => "another program",
                        Boundary::Response => {
                            marks.push(*line);
                            said.push(format!("sends the reply on line {line}"));
                            continue;
                        }
                    };
                    if *kind == Boundary::Database && !flow.tables.is_empty() {
                        for t in &flow.tables {
                            if t.access & WRITES != 0 { writes.push(t.line) } else { marks.push(t.line) }
                        }
                        said.push(format!("{} through {lib}", query::tables_said(&flow.tables, 4)));
                        continue;
                    }
                    marks.push(*line);
                    said.push(format!("reaches {what} through {lib} on line {line}"));
                }
                sentence(&said.join(", "))
            }
        };
        Some(Shown { next, ..self.shown(file, sym, title, place, note, marks, writes) })
    }

    /// The code behind a block on the map: a function, or the top of a file.
    fn item_code(&mut self, part: Part) -> Option<Shown> {
        let scene = self.scene.as_ref()?;
        let it = scene.items.get(part.item)?;
        let holder = scene.file_of(part.item)?;
        let file = scene.items[holder].file?;
        let path = scene.items[holder].key.clone();
        let (sym, title, place) = match it.kind {
            Kind::Sym(_) => (it.sym, it.title.clone(), format!("{path}:{}", it.line)),
            _ => (None, it.title.clone(), path),
        };
        Some(self.shown(file, sym, title, place, String::new(), Vec::new(), Vec::new()))
    }

    #[allow(clippy::too_many_arguments)]
    fn shown(&mut self, file: i64, sym: Option<i64>, title: String, place: String, note: String, calls: Vec<u32>, writes: Vec<u32>) -> Shown {
        let walk_name = title.clone();
        match self.read_source(file, sym) {
            Some(src) => {
                let note = match (note.is_empty(), src.lines.len()) {
                    (true, n) => lines(n.to_string()),
                    _ => note,
                };
                Shown {
                    title: title.into(),
                    place: place.into(),
                    note: note.into(),
                    start: src.start,
                    lines: {
                        // A method is indented by the block it sits in; that is not shown.
                        let lines: Vec<String> = src.lines.iter().map(|l| l.replace('\t', "    ")).collect();
                        let inset = lines.iter().filter(|l| !l.trim().is_empty()).map(|l| l.len() - l.trim_start().len()).min().unwrap_or(0);
                        lines.iter().map(|l| Shown::tidy(l.get(inset..).unwrap_or(""))).collect()
                    },
                    cut: src.cut,
                    calls,
                    writes,
                    changed: self.changes.as_ref().and_then(|c| c.file(&src.path)).map(|f| f.hunks.clone()).unwrap_or_default(),
                    aside: false,
                    walk_of: Some(Place { path: src.path.clone(), file: Some(file), sym, name: walk_name, line: if sym.is_some() { src.start } else { 0 } }),
                    next: None,
                }
            }
            None => Shown {
                title: title.into(),
                place: place.into(),
                note: "This file could not be read.".into(),
                start: 1,
                lines: Vec::new(),
                cut: 0,
                calls: Vec::new(),
                writes: Vec::new(),
                changed: Vec::new(),
                aside: false,
                walk_of: None,
                next: None,
            },
        }
    }

    /// Opens the code at a line, with a note on why, and shows where it is on
    /// the map if that is what is shown.
    pub(crate) fn go_line(&mut self, path: &str, line: u32, note: String, writes: bool) {
        self.now = Instant::now();
        let what = if line > 0 { format!("{path}:{line}") } else { path.to_string() };
        let Some(place) = self.reader().and_then(|r| query::place(r, &what).ok()) else { return };
        if !self.playing() && self.guide.tab == Tab::Map {
            self.show_place(&place.path, place.sym);
        }
        if let Some(file) = place.file {
            let (mut marks, mut lines) = (Vec::new(), Vec::new());
            if line > 0 {
                (if writes { &mut lines } else { &mut marks }).push(line);
            }
            let shown = self.shown(file, place.sym, short(&place.name).to_string(), what, note, marks, lines);
            self.put_code(shown);
        }
    }

    // ---- per-frame update --------------------------------------------------------

    /// Advances every animation to `now`, in a window this large. Returns
    /// whether another frame is needed.
    pub(crate) fn tick(&mut self, whole: Rect, now: Instant) -> bool {
        self.now = now;
        self.whole = whole;
        self.drain_ai();
        self.chat.tick(now);
        let page = if self.guide.tab == Tab::Map { 0.0 } else { 1.0 };
        if self.page_mix.target() != page {
            self.page_mix.retarget(page, MOTION, now);
        }
        if let Some(step) = self.play.as_mut().and_then(|p| p.due(now)) {
            self.go_step(step);
            self.now = now;
        }
        if self.play.as_ref().is_some_and(|p| p.gone(now)) {
            (self.play, self.way) = (None, None);
        }
        if self.turn.as_ref().is_some_and(|t| now.saturating_duration_since(t.start) >= MOTION) {
            self.turn = None;
        }
        if self.guide.tab == Tab::Entries
            && let Some(engine) = &self.engine
        {
            self.entered.ask(engine.root.clone(), engine.db.clone(), &self.guide.entries);
        }
        self.lay_out();
        if self.lit_stale {
            self.light();
        }
        self.turn.is_some()
            || self.side_open.active(now)
            || self.page_mix.active(now)
            || self.page_new.active(now)
            || self.play.as_ref().is_some_and(|p| p.animating(now))
            || self.way.as_ref().is_some_and(|w| w.moving(now))
            || self.drawer.animating(now)
            || self.chat.animating()
            || self.timeline.animating(now)
            || self.abouts.fading(now)
    }

    /// What the index is doing, in a few words, and whether it is busy.
    pub(crate) fn state_text(&self) -> (SharedString, bool) {
        if let Some(error) = &self.error {
            return (error.clone(), true);
        }
        let engine = self.engine.as_ref();
        let count = |f: fn(&recon_core::index::Progress) -> usize| engine.map(|e| f(&e.progress)).unwrap_or(0);
        let text: SharedString = match self.stage() {
            Stage::Scanning => "Checking for changes".into(),
            Stage::Parsing => format!(
                "Reading {} of {}",
                compact(count(|p| p.done.load(std::sync::atomic::Ordering::Relaxed)) as u64),
                compact(count(|p| p.total.load(std::sync::atomic::Ordering::Relaxed)) as u64)
            )
            .into(),
            Stage::Resolving => "Working out what uses what".into(),
            Stage::Finishing => "Finishing".into(),
            Stage::Idle if self.indexed_once => "Up to date".into(),
            Stage::Idle => "".into(),
        };
        (text, self.stage() != Stage::Idle)
    }

    pub fn describe_guide(&self) -> Vec<String> {
        let mut out = self.guide.describe();
        if let (Some(play), Some(way)) = (&self.play, &self.way) {
            out.push(format!("path: {} \u{2192} {} | step {} of {}, playing={}", self.flow_title, self.flow_touch, play.step + 1, play.steps(), play.auto));
            out.extend(way.describe());
        }
        out.push(format!("panel: {}", if self.side_out() { format!("{:?}", self.side) } else { "closed".into() }));
        out.extend(self.drawer.describe());
        out.extend(self.timeline.describe());
        out.extend(self.chat.describe());
        out.push(format!(
            "settings: {} | theme {:?}, {} now | motion {:?}, {} now | token limit {:?}",
            if self.settings_open { "open" } else { "closed" },
            self.settings.theme,
            if crate::theme::is_light() { "light" } else { "dark" },
            self.settings.motion,
            if crate::geom::reduced() { "reduced" } else { "full" },
            self.settings.token_cap
        ));
        if let Some(lines) = self.narrations.get(&self.flow_id) {
            out.push(format!("narration: {} lines | {}", lines.len(), lines.first().map(|l| l.to_string()).unwrap_or_default()));
        }
        out
    }
}

#[cfg(feature = "shots")]
fn save_shot(window: &mut Window, path: &Path) {
    match window.render_to_image() {
        Ok(image) => {
            if let Err(e) = image.save(path) {
                eprintln!("shot {}: {e}", path.display());
            }
        }
        Err(e) => eprintln!("shot {}: {e:#}", path.display()),
    }
}

#[cfg(not(feature = "shots"))]
fn save_shot(_window: &mut Window, path: &Path) {
    eprintln!("shot {}: this build cannot take pictures (build with --features shots)", path.display());
}
