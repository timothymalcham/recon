//! The map window: its state and the one custom element that draws it. GPUI
//! has no transform for a subtree, so every position, size and font size goes
//! through the camera by hand.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    App, BorderStyle, Bounds, ContentMask, Context, DispatchPhase, Element, ElementId, ElementInputHandler, Entity,
    EntityInputHandler, FocusHandle, GlobalElementId, Hitbox, HitboxBehavior, Hsla, InspectorElementId, IntoElement, KeyDownEvent,
    LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PathBuilder, PinchEvent, Pixels, Render,
    ScrollEvent, SharedString, Style, TextAlign, TextRun, UTF16Selection, Window, div, point, prelude::*, px, quad,
    relative, rgb, size,
};
use recon_ai::{Ask, Event as AiEvent, Kind as AskKind, Session};
use recon_core::atlas::{self, Atlas};
use recon_core::index::Stage;
use recon_core::model::Prov;
use recon_core::query::{self, Place, Start};
use recon_core::resolve::boundary::Boundary;
use recon_core::store::Store;

use crate::chat::{CHAT_W, Chat, Hit};
use crate::drawer::{Drawer, DrawerHit, MAX_LINES, Shown};
use crate::engine::{Engine, Event};
use crate::flow::{Play, curve_start, route_start};
use crate::geom::{Camera, Flight, MAX_ZOOM, MIN_ZOOM, Rect, Tween, ease, lerp};
use crate::guide::{Act, Guide, MAX_FLOWS, RAIL_W, touches};
use crate::pen::{Face, Pen};
use crate::saved::{self, Saved};
use crate::scene::{Kind, Placed, SUB_SIZE, Scene, When, card, compact};
use crate::script::{After, Script};
use crate::theme::*;

pub const MOTION: Duration = Duration::from_millis(400);
const SETTLE_AFTER: Duration = Duration::from_millis(120);
const SETTLE_FADE: Duration = Duration::from_millis(180);
const LINE_HEIGHT: f32 = 1.25;
/// Below this on-screen font size a label is a bar: the text would be unreadable.
const MIN_TEXT_PX: f32 = 3.5;
const TEXT_LEFT: f32 = 14.0;
const TEXT_RIGHT: f32 = 12.0;

/// A piece of text measured once, drawn at any size.
struct Label {
    text: SharedString,
    /// Width at a font size of 1.
    em: f32,
    /// Bytes at the start drawn dimmer: a symbol's kind before its name.
    tag: usize,
}

struct Labels {
    title: Label,
    sub: Option<Label>,
}

struct Drag {
    last: (f32, f32),
    moved: f32,
}

/// Keeps one item at a chosen place on screen while the layout moves under it.
struct Anchor {
    item: usize,
    from: (f32, f32),
    to: (f32, f32),
    start: Instant,
}

struct Info {
    item: usize,
    title: SharedString,
    lines: Vec<SharedString>,
}

#[derive(Default)]
pub struct Stats {
    /// Per frame: milliseconds since the frame before, and spent painting.
    pub frames: Vec<(f32, f32)>,
    pub last_start: Option<Instant>,
    /// Frames a script drew itself because nothing asked for one.
    pub forced: usize,
    pub items_drawn: usize,
    pub edges_drawn: usize,
    pub labels_drawn: usize,
    /// How many times a map has been put in place: once at the start, then once for each change to the index.
    pub installs: usize,
}

pub struct MapView {
    focus: FocusHandle,
    engine: Option<Engine>,
    /// For reading a file's symbols when it is opened.
    reader: Option<Store>,
    pub scene: Option<Scene>,
    labels: Vec<Option<Labels>>,
    saved: Saved,
    save_at: Option<Instant>,
    repo_name: SharedString,
    totals: (u32, u64),
    pub indexed_once: bool,
    error: Option<SharedString>,

    pub pen: Pen,

    pub camera: Camera,
    pub flight: Option<Flight>,
    fitted: bool,
    /// The window: x, y, width, height.
    whole: (f32, f32, f32, f32),
    /// The part of the window the map has, between the rail and the drawer.
    view: (f32, f32, f32, f32),
    now: Instant,
    pub placed: Vec<Placed>,
    /// Where each item is in `placed`, or `u32::MAX`.
    slot: Vec<u32>,
    /// For each of the scene's links: drawn in full it would pass behind a card.
    blocked: Vec<bool>,
    layout_dirty: bool,
    layout_was_moving: bool,

    selected: Option<usize>,
    hover: Option<usize>,
    /// The item whose connections are lit; kept after hover ends so the fade-out has a subject.
    lit: Option<usize>,
    lit_mix: Tween,
    info: Option<Info>,
    drag: Option<Drag>,
    anchor: Option<Anchor>,

    prev_zoom: f32,
    last_scale_change: Instant,
    moving: bool,
    /// 0 = bars, 1 = text.
    settle: Tween,

    pub guide: Guide,
    /// The flow being shown on the map.
    pub play: Option<Play>,
    /// For each step of that flow, the deepest thing the map has for it.
    targets: Vec<usize>,
    /// For each step, whether it was reached by matching a name.
    guesses: Vec<bool>,
    /// Where the flow starts and what it reaches, as the map says it.
    flow_title: SharedString,
    flow_touch: SharedString,
    pub drawer: Drawer,
    /// Where the mouse button went down, when it was not on the map.
    press: Option<Press>,

    pub chat: Chat,
    /// The model. Started the first time something is asked.
    ai: Option<Session>,
    /// Places an answer pointed at, shown as a path in place of one of the guide's.
    pointed: Option<query::Flow>,
    /// What names the path on the map: its stops, joined. Empty for a pointed one.
    flow_id: String,
    /// A line of narration for each step of a path, by the path's name.
    narrations: HashMap<String, Vec<SharedString>>,
    /// Narrations asked for and not yet written: the request and the path.
    tours: Vec<(u64, String, usize)>,
    /// Walkthroughs already written, by the code they are of.
    walks: HashMap<String, Vec<recon_ai::cards::Step>>,
    /// Walkthroughs asked for and not yet written: the request, the code
    /// and the lines it covers.
    walking: Vec<(u64, String, (u32, u32))>,
    /// The buttons drawn over the map in the last frame.
    chips: RefCell<Vec<(Rect, Chip)>>,
    chip_hover: Option<Chip>,

    settings: crate::settings::Settings,
    /// Folders the system has asked the app to open, taken up at the next poll.
    pub asked_to_open: Arc<std::sync::Mutex<Vec<PathBuf>>>,

    pub stats: Stats,
    pub script: Option<Script>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Press {
    Rail,
    Drawer,
    Chat,
    Chip(Chip),
}

/// A button drawn over the map.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Chip {
    /// Open the chat.
    Ask,
    /// Say what the selected item is for.
    Explain,
    /// Narrate the path being read.
    Narrate,
}

/// The path on the map: one an answer pointed at, or the guide's.
fn flow_of<'a>(pointed: &'a Option<query::Flow>, guide: &'a Guide) -> Option<&'a query::Flow> {
    pointed.as_ref().or_else(|| guide.current_flow())
}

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
            labels: Vec::new(),
            saved: Saved::default(),
            save_at: None,
            repo_name: "".into(),
            totals: (0, 0),
            indexed_once: false,
            error: None,
            pen: Pen::new(),
            camera: Camera { cx: 0.0, cy: 0.0, zoom: 1.0 },
            flight: None,
            fitted: false,
            whole: (0.0, 0.0, 1.0, 1.0),
            view: (0.0, 0.0, 1.0, 1.0),
            now,
            placed: Vec::new(),
            slot: Vec::new(),
            blocked: Vec::new(),
            layout_dirty: false,
            layout_was_moving: false,
            selected: None,
            hover: None,
            lit: None,
            lit_mix: Tween::fixed(0.0),
            info: None,
            drag: None,
            anchor: None,
            prev_zoom: 1.0,
            last_scale_change: now - Duration::from_secs(1),
            moving: false,
            settle: Tween::fixed(1.0),
            guide: Guide::default(),
            play: None,
            targets: Vec::new(),
            guesses: Vec::new(),
            flow_title: "".into(),
            flow_touch: "".into(),
            drawer: Drawer::default(),
            press: None,
            chat: Chat::default(),
            ai: None,
            pointed: None,
            flow_id: String::new(),
            narrations: HashMap::new(),
            tours: Vec::new(),
            walks: HashMap::new(),
            walking: Vec::new(),
            chips: RefCell::new(Vec::new()),
            chip_hover: None,
            settings: crate::settings::Settings::load(),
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
        self.fitted = false;
        self.indexed_once = false;
        self.selected = None;
        self.set_hover(None);
        self.guide = Guide::default();
        self.play = None;
        self.drawer = Drawer::default();
        self.ai = None;
        self.chat = Chat::default();
        self.chat.cap = self.settings.token_cap;
        self.pointed = None;
        self.narrations.clear();
        self.tours.clear();
        self.walks.clear();
        self.walking.clear();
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
                window.set_window_title(&format!("Recon \u{2014} {}", self.repo_name));
                self.error = None;
                self.engine = Some(engine);
            }
            Err(e) => self.error = Some(format!("{e:#}").into()),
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
        let events = self.engine.as_ref().map(|e| e.poll()).unwrap_or_default();
        for event in events {
            match event {
                Event::Map(atlas) => self.install(atlas),
                Event::Indexed => self.indexed_once = true,
                Event::Failed(why) => self.error = Some(why.into()),
            }
            cx.notify();
        }
        if self.stage() != Stage::Idle || self.drain_ai() {
            cx.notify();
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
            Some(scene) => {
                let (open, rows) = scene.export();
                Saved { camera: self.fitted.then_some(self.camera).or(self.saved.camera), open, rows }
            }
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

    /// Replaces the map with a newer one, keeping what was open, where things
    /// were and what was selected.
    fn install(&mut self, atlas: Arc<Atlas>) {
        self.stats.installs += 1;
        let key_of = |i: Option<usize>| i.and_then(|i| self.scene.as_ref().map(|s| s.items[i].key.clone()));
        let (selected, hover) = (key_of(self.selected), key_of(self.hover));
        let reading = self.guide.chosen.and_then(|i| self.guide.entries.get(i)).map(|e| (e.name.clone(), e.path.clone()));
        let (flow, step, playing) = (self.guide.flow, self.guide.step, self.play.as_ref().is_some_and(|p| !p.leaving));
        let pointed = self.pointed.take().filter(|_| playing);
        let saved = self.snapshot();
        self.totals = (atlas.root().files, atlas.root().loc);
        let scene = Scene::new(atlas, &saved);
        self.selected = selected.and_then(|k| scene.find(&k));
        self.hover = hover.and_then(|k| scene.find(&k));
        self.scene = Some(scene);
        self.saved = saved;
        // File ids may have changed with the index.
        self.reader = None;
        self.labels.clear();
        self.anchor = None;
        self.restore_files();
        self.lit = None;
        self.lit_mix = Tween::fixed(0.0);
        self.info = None;
        self.load_guide(reading, flow.filter(|_| playing), step);
        if let Some(flow) = pointed {
            // A path an answer pointed at is put back where it was.
            let mut play = Play::new(self.now);
            play.mix = Tween::fixed(1.0);
            play.auto = false;
            self.play = Some(play);
            self.guesses = vec![false; flow.hops.len()];
            self.pointed = Some(flow);
            self.guide.set_step(step);
        }
        self.relight();
        self.relayout();
        if self.drawer.is_open() {
            self.show_code();
        }
    }

    /// Reads a file's symbols into the scene. False if they cannot be read.
    fn load_file(&mut self, item: usize) -> bool {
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

    /// Reopens the files that were open last time and are on screen again.
    fn restore_files(&mut self) {
        let wanted = self.scene.as_ref().map(|s| s.wanted_files()).unwrap_or_default();
        for (item, _) in wanted {
            if self.load_file(item)
                && let Some(scene) = &mut self.scene
            {
                scene.open_now(item);
            }
        }
        if let Some(scene) = &mut self.scene {
            scene.refresh_links();
        }
    }

    // ---- camera ------------------------------------------------------------------

    fn view_center(&self) -> (f32, f32) {
        (self.view.0 + self.view.2 / 2.0, self.view.1 + self.view.3 / 2.0)
    }

    fn camera_for(&self, r: &Rect, max_zoom: f32) -> Camera {
        let zoom = ((self.view.2 - 120.0) / r.w.max(1.0)).min((self.view.3 - 170.0) / r.h.max(1.0));
        let (cx, cy) = r.center();
        let zoom = zoom.clamp(MIN_ZOOM, max_zoom);
        // The status line sits at the top, so the map's centre is a little below the window's.
        Camera { cx, cy: cy - 12.0 / zoom, zoom }
    }

    pub fn fit_camera(&mut self) -> Camera {
        let root = self.scene.as_mut().and_then(|s| s.place(When::Settled).first().map(|p| p.rect)).unwrap_or_default();
        self.camera_for(&root, 1.25)
    }

    pub fn fly_to(&mut self, to: Camera, dur: Duration) {
        let from = self.camera;
        let dist = (to.cx - from.cx).hypot(to.cy - from.cy) * from.zoom.min(to.zoom);
        let arc = (dist / (self.view.2 * 4.0)).clamp(0.0, 0.45);
        self.anchor = None;
        self.flight = Some(Flight { from, to, start: self.now, dur, arc });
        self.touch();
    }

    /// Flies to where an item will be once every box has finished moving.
    pub fn fly_to_item(&mut self, item: usize) {
        let Some(scene) = &mut self.scene else { return };
        let Some(rect) = scene.place(When::Settled).iter().find(|p| p.item == item).map(|p| p.rect) else { return };
        let to = self.camera_for(&rect, 1.6);
        self.fly_to(to, MOTION);
    }

    fn zoom_at(&mut self, factor: f32, position: gpui::Point<Pixels>) {
        self.flight = None;
        self.anchor = None;
        let (vcx, vcy) = self.view_center();
        self.camera.zoom_about(factor, position.x.into(), position.y.into(), vcx, vcy);
        self.touch();
    }

    // ---- opening and closing -----------------------------------------------------

    pub fn set_open(&mut self, item: usize, open: bool) {
        self.now = Instant::now();
        let Some(scene) = &self.scene else { return };
        if !scene.openable(item) || scene.is_open(item) == open {
            return;
        }
        if open && !self.load_file(item) {
            return;
        }
        // A box that closes while its top is out of sight is brought back into view.
        let at = self.screen_rect_of(item);
        let Some(scene) = &mut self.scene else { return };
        scene.set_open(item, open, self.now, MOTION);
        if open {
            self.restore_files();
        }
        if let Some(at) = at {
            let (x0, y0) = (self.view.0 + 40.0, self.view.1 + 70.0);
            let (x1, y1) = (self.view.0 + self.view.2 - 280.0, self.view.1 + self.view.3 - 140.0);
            let to = if open { (at.x, at.y) } else { (at.x.clamp(x0, x1.max(x0)), at.y.clamp(y0, y1.max(y0))) };
            self.anchor = Some(Anchor { item, from: (at.x, at.y), to, start: self.now });
            self.flight = None;
        }
        self.relayout();
        if open {
            self.bring_into_view(item);
        }
        self.relight();
        self.touch();
    }

    /// After a box opens: if it will not fit in the window where it is, the
    /// camera moves just enough to take it in, pulling back if it has to.
    fn bring_into_view(&mut self, item: usize) {
        let Some(scene) = &mut self.scene else { return };
        let Some(rect) = scene.place(When::Settled).iter().find(|p| p.item == item).map(|p| p.rect) else { return };
        let on_screen = self.screen_rect(&rect);
        let (x0, y0) = (self.view.0 + 24.0, self.view.1 + 56.0);
        let (x1, y1) = (self.view.0 + self.view.2 - 24.0, self.view.1 + self.view.3 - 24.0);
        if on_screen.x >= x0 && on_screen.y >= y0 && on_screen.x + on_screen.w <= x1 && on_screen.y + on_screen.h <= y1 {
            return;
        }
        let mut to = self.camera_for(&rect, self.camera.zoom);
        // Too big to read whole: show where it starts instead.
        let readable = 0.45f32.min(self.camera.zoom);
        if to.zoom < readable {
            to.zoom = readable;
            to.cx = rect.x + (self.view.2 / 2.0 - 60.0) / to.zoom;
            to.cy = rect.y + (self.view.3 / 2.0 - 90.0) / to.zoom;
        }
        self.fly_to(to, MOTION);
    }

    /// Called when what is on the map has changed: places everything afresh
    /// and works out which resting lines would run behind a card.
    fn relayout(&mut self) {
        self.layout_dirty = true;
        self.sync_flow();
        let Some(scene) = &mut self.scene else { return };
        let placed = scene.place(When::Settled);
        let mut slot = vec![u32::MAX; scene.items.len()];
        for (at, p) in placed.iter().enumerate() {
            slot[p.item] = at as u32;
        }
        let cards: Vec<&Placed> = placed.iter().skip(1).filter(|p| p.open <= 0.0).collect();
        self.blocked = scene
            .links
            .iter()
            .map(|l| {
                let (Some(a), Some(b)) = (placed_of(&placed, &slot, l.from), placed_of(&placed, &slot, l.to)) else { return false };
                if !l.strong {
                    return false;
                }
                let (curve, _) = edge_curve(&a.rect, &b.rect);
                (1..10).any(|k| {
                    let (x, y) = bezier(&curve, k as f32 / 10.0);
                    cards.iter().any(|c| c.item != l.from && c.item != l.to && c.rect.contains(x, y))
                })
            })
            .collect();
    }

    fn place_of(&self, item: usize) -> Option<&Placed> {
        self.placed.get(*self.slot.get(item)? as usize)
    }

    fn screen_rect(&self, r: &Rect) -> Rect {
        let (vcx, vcy) = self.view_center();
        let (x, y) = self.camera.to_screen(r.x, r.y, vcx, vcy);
        Rect { x, y, w: r.w * self.camera.zoom, h: r.h * self.camera.zoom }
    }

    fn screen_rect_of(&self, item: usize) -> Option<Rect> {
        self.place_of(item).map(|p| self.screen_rect(&p.rect))
    }

    // ---- input -------------------------------------------------------------------

    /// The item under a point on screen, and whether the point is on its card
    /// or header rather than in the body of an open box.
    fn hit(&self, sx: f32, sy: f32) -> Option<(usize, bool)> {
        let scene = self.scene.as_ref()?;
        let (vcx, vcy) = self.view_center();
        let (wx, wy) = self.camera.to_world(sx, sy, vcx, vcy);
        // Children come after their box, so the last match is the innermost.
        let p = self.placed.iter().rev().find(|p| p.item != 0 && p.alpha > 0.5 && p.rect.contains(wx, wy))?;
        let header = card(scene.items[p.item].kind).h * p.scale;
        Some((p.item, p.open <= 0.0 || wy <= p.rect.y + header))
    }

    fn on_key(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let stroke = &event.keystroke;
        let command = stroke.modifiers.platform || stroke.modifiers.control;
        let handled = if self.chat.typing && command {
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

    /// A key, by its name. False if it means nothing here.
    pub fn press_key(&mut self, key: &str) -> bool {
        self.now = Instant::now();
        if self.chat.typing {
            return self.type_key(key, false);
        }
        match key {
            "/" => {
                self.chat.set_open(true, self.now);
                self.chat.typing = true;
                return true;
            }
            "e" if self.selected.is_some() => {
                self.explain();
                return true;
            }
            "n" if self.can_narrate() => {
                self.narrate();
                return true;
            }
            "w" if self.drawer.walking() || self.drawer.can_walk().is_some() => {
                self.walk();
                return true;
            }
            _ => {}
        }
        // A walkthrough has the arrow keys while it is on.
        if self.drawer.walking() {
            match key {
                "right" | "down" | "space" => {
                    self.drawer.walk_step(true, self.now);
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
        let playing = self.play.as_ref().is_some_and(|p| !p.leaving);
        if playing && self.flow_key(key) {
            return true;
        }
        match key {
            "0" => {
                let to = self.fit_camera();
                self.fly_to(to, MOTION);
            }
            "f" => {
                if let Some(item) = self.selected {
                    self.fly_to_item(item);
                }
            }
            "enter" | "space" => {
                if let (Some(item), Some(scene)) = (self.selected, &self.scene) {
                    let open = !scene.is_open(item);
                    self.set_open(item, open);
                }
            }
            "c" => self.toggle_code(),
            "escape" if self.drawer.is_open() => self.drawer.close(self.now),
            "escape" => {
                self.selected = None;
                self.relight();
            }
            _ => return false,
        }
        true
    }

    /// A click at a point in the window, as the mouse would make it.
    pub fn click_at(&mut self, x: f32, y: f32) {
        let position = point(px(x), px(y));
        self.mouse_down(&MouseDownEvent { button: MouseButton::Left, position, modifiers: Default::default(), click_count: 1, first_mouse: false });
        self.mouse_up(&MouseUpEvent { button: MouseButton::Left, position, modifiers: Default::default(), click_count: 1 });
    }

    /// A turn of the wheel at a point in the window.
    pub fn wheel_at(&mut self, x: f32, y: f32, dy: f32) {
        self.scroll(&ScrollEvent {
            position: point(px(x), px(y)),
            delta: gpui::ScrollDelta::Pixels(point(px(0.0), px(dy))),
            ..Default::default()
        });
    }

    fn mouse_down(&mut self, event: &MouseDownEvent) {
        if event.button != MouseButton::Left {
            return;
        }
        let pos: (f32, f32) = (event.position.x.into(), event.position.y.into());
        self.press = self.panel_at(pos);
        if self.press != Some(Press::Chat) {
            self.chat.typing = false;
        }
        if self.press.is_some() {
            return;
        }
        self.flight = None;
        self.anchor = None;
        self.drag = Some(Drag { last: pos, moved: 0.0 });
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent) {
        let pos: (f32, f32) = (event.position.x.into(), event.position.y.into());
        if let Some(drag) = &mut self.drag {
            if event.pressed_button == Some(MouseButton::Left) {
                let (dx, dy) = (pos.0 - drag.last.0, pos.1 - drag.last.1);
                drag.last = pos;
                drag.moved += dx.abs() + dy.abs();
                self.camera.cx -= dx / self.camera.zoom;
                self.camera.cy -= dy / self.camera.zoom;
                self.touch();
                return;
            }
            self.drag = None;
        }
        // A script points at things itself; the real pointer would undo it.
        if self.script.is_none() {
            let over = self.panel_at(pos);
            let rail = self.rail_rect();
            self.guide.point(&rail, pos.0, pos.1);
            self.chip_hover = match over {
                Some(Press::Chip(chip)) => Some(chip),
                _ => None,
            };
            let hover = if self.chat.point(pos.0, pos.1) || self.chat.hovered_cite().is_some() {
                // A place an answer cites lights up on the map while the pointer is on it.
                let cite = self.chat.hovered_cite().map(|(path, line)| (path.to_string(), line));
                cite.and_then(|(path, line)| self.cited_item(&path, line))
            } else if over.is_some() {
                None
            } else {
                self.hit(pos.0, pos.1).map(|h| h.0)
            };
            self.set_hover(hover);
        }
    }

    fn mouse_up(&mut self, event: &MouseUpEvent) {
        if event.button != MouseButton::Left {
            return;
        }
        let pos: (f32, f32) = (event.position.x.into(), event.position.y.into());
        if let Some(press) = self.press.take() {
            if self.panel_at(pos) != Some(press) {
                return;
            }
            self.now = Instant::now();
            match press {
                Press::Rail => {
                    let rail = self.rail_rect();
                    if let Some(act) = self.guide.click(&rail, pos.0, pos.1) {
                        self.act(act);
                    }
                }
                Press::Drawer => match self.drawer.click(&self.drawer_rect().0, pos.0, pos.1) {
                    Some(DrawerHit::Close) => self.drawer.close(self.now),
                    Some(DrawerHit::Walk) => self.walk(),
                    Some(DrawerHit::Back) => {
                        self.drawer.walk_step(false, self.now);
                    }
                    Some(DrawerHit::Forward) => {
                        self.drawer.walk_step(true, self.now);
                    }
                    None => {}
                },
                Press::Chat => {
                    if let Some(hit) = self.chat.click(pos.0, pos.1) {
                        self.chat_hit(hit);
                    }
                }
                Press::Chip(chip) => self.press_chip(chip),
            }
            return;
        }
        let Some(drag) = self.drag.take() else { return };
        if drag.moved >= 4.0 {
            return;
        }
        self.now = Instant::now();
        let hit = self.hit(pos.0, pos.1);
        let Some(scene) = &mut self.scene else { return };
        match hit {
            None => self.selected = None,
            Some((item, _)) if scene.items[item].kind == Kind::More => {
                scene.reveal(item);
                self.selected = None;
                self.hover = None;
                self.relayout();
                self.touch();
            }
            Some((item, on_card)) => {
                self.selected = Some(item);
                if event.click_count >= 2 {
                    self.set_open(item, true);
                    self.fly_to_item(item);
                } else if on_card {
                    let open = !scene.is_open(item);
                    self.set_open(item, open);
                }
            }
        }
        self.relight();
        if self.drawer.is_open() && self.play.is_none() && self.selected.is_some() {
            self.show_code();
        }
    }

    fn scroll(&mut self, event: &ScrollEvent) {
        let delta = event.delta.pixel_delta(px(16.0));
        let (dx, dy): (f32, f32) = (delta.x.into(), delta.y.into());
        match self.panel_at((event.position.x.into(), event.position.y.into())) {
            Some(Press::Rail) => {
                let rail = self.rail_rect();
                return self.guide.scroll_by(&rail, dy);
            }
            Some(Press::Drawer) => {
                let rect = Rect { w: self.drawer_rect().1, ..self.drawer_rect().0 };
                return self.drawer.scroll_by(&rect, dy, Instant::now());
            }
            Some(Press::Chat) => {
                let rect = Rect { w: self.chat_rect().1, ..self.chat_rect().0 };
                return self.chat.scroll_by(&rect, dy);
            }
            Some(Press::Chip(_)) | None => {}
        }
        let zooming = event.modifiers.platform || event.modifiers.control;
        if event.delta.precise() && !zooming {
            // Two fingers on a trackpad move the map.
            self.flight = None;
            self.anchor = None;
            self.camera.cx -= dx / self.camera.zoom;
            self.camera.cy -= dy / self.camera.zoom;
            self.touch();
        } else if event.delta.precise() {
            self.zoom_at((dy * 0.006).exp(), event.position);
        } else {
            // A wheel notch is a jump, so ease to it instead of snapping.
            let (vcx, vcy) = self.view_center();
            let mut to = self.flight.map(|f| f.to).unwrap_or(self.camera);
            to.zoom_about((dy * 0.012).exp(), event.position.x.into(), event.position.y.into(), vcx, vcy);
            self.now = Instant::now();
            self.anchor = None;
            self.flight = Some(Flight { from: self.camera, to, start: self.now, dur: Duration::from_millis(150), arc: 0.0 });
            self.touch();
        }
    }

    fn pinch(&mut self, event: &PinchEvent) {
        if self.panel_at((event.position.x.into(), event.position.y.into())).is_some() {
            return;
        }
        self.zoom_at(1.0 + event.delta, event.position);
    }

    pub fn set_hover(&mut self, hover: Option<usize>) {
        if self.hover != hover {
            self.hover = hover;
            self.relight();
        }
    }

    pub fn select(&mut self, item: Option<usize>) {
        self.selected = item;
        self.relight();
    }

    /// Decides whose connections are lit: what the pointer is on, or failing
    /// that what is selected, if it has any.
    fn relight(&mut self) {
        let Some(scene) = &self.scene else { return };
        let linked = |i: usize| scene.links.iter().any(|l| l.from == i || l.to == i);
        let subject = self.hover.or(self.selected);
        let want = self.hover.filter(|&i| linked(i)).or(self.selected.filter(|&i| linked(i)));
        if want != self.lit || want.is_none() {
            let now = Instant::now();
            match want {
                Some(item) => {
                    self.lit = Some(item);
                    self.lit_mix.retarget(1.0, Duration::from_millis(160), now);
                }
                None => self.lit_mix.retarget(0.0, Duration::from_millis(220), now),
            }
        }
        if self.info.as_ref().map(|i| i.item) != subject || subject.is_none() {
            self.info = subject.map(|item| self.describe(item));
        }
    }

    fn describe(&self, item: usize) -> Info {
        let scene = self.scene.as_ref().expect("an item implies a scene");
        let it = &scene.items[item];
        let mut lines: Vec<SharedString> = Vec::new();
        let title = match it.kind {
            Kind::Sym(_) => {
                let file = it.key.split('#').next().unwrap_or("");
                lines.push(format!("{file}:{}  \u{b7}  {} lines", it.line, compact(it.loc)).into());
                format!("{} {}", it.tag, it.title)
            }
            _ => {
                lines.push(it.subtitle.clone().into());
                it.key.clone()
            }
        };
        let side = |label: &str, out: bool, sure: bool| -> Option<SharedString> {
            let mut found: Vec<(u64, usize)> = scene
                .links
                .iter()
                .filter(|l| (l.weight > 0) == sure && (!sure || if out { l.from == item } else { l.to == item }))
                .filter(|l| l.from == item || l.to == item)
                .map(|l| (l.weight + l.guess, if l.from == item { l.to } else { l.from }))
                .collect();
            if found.is_empty() {
                return None;
            }
            // Named things first; the stand-in for what a box is not showing comes last.
            found.sort_unstable_by_key(|f| (scene.items[f.1].kind == Kind::More, std::cmp::Reverse(f.0)));
            let total = found.len();
            let name = |f: &(u64, usize)| match scene.items[f.1].kind {
                Kind::More => scene.items[f.1].title.trim_start_matches("+ ").replace("more", "not shown"),
                _ => scene.items[f.1].title.clone(),
            };
            let mut names: Vec<String> = found.iter().take(4).map(name).collect();
            if total > 4 {
                names.push(format!("and {} more", total - 4));
            }
            Some(format!("{label}  {}", names.join(",  ")).into())
        };
        lines.extend(side("Uses", true, true));
        lines.extend(side("Used by", false, true));
        lines.extend(side("Shares names with", true, false));
        Info { item, title: title.into(), lines }
    }

    // ---- the guide ---------------------------------------------------------------

    fn rail_rect(&self) -> Rect {
        let w = if self.scene.is_some() { RAIL_W.min(self.whole.2 * 0.4) } else { 0.0 };
        Rect { x: self.whole.0, y: self.whole.1, w, h: self.whole.3 }
    }

    /// Where the chat column is now, and how wide it is when it is fully out.
    fn chat_rect(&self) -> (Rect, f32) {
        let (w, _) = self.chat.width(self.whole.2, self.now);
        let full = CHAT_W.min(self.whole.2 * 0.34);
        (Rect { x: self.whole.0 + self.whole.2 - w, y: self.whole.1, w, h: self.whole.3 }, full)
    }

    /// Where the drawer is now, and how wide it is when it is fully out. It
    /// sits to the left of the chat column and has what that leaves.
    fn drawer_rect(&self) -> (Rect, f32) {
        let room = self.whole.2 - self.chat_rect().0.w;
        let (w, _) = self.drawer.width(room, self.now);
        let full = crate::drawer::DRAWER_W.min(room * 0.46);
        (Rect { x: self.whole.0 + room - w, y: self.whole.1, w, h: self.whole.3 }, full)
    }

    /// How much of the window's right the chat and the drawer will have once
    /// they have finished moving.
    fn right_settled(&self) -> f32 {
        let chat = self.chat.width(self.whole.2, self.now).1;
        chat + self.drawer.width(self.whole.2 - chat, self.now).1
    }

    fn view_with(&self, right: f32) -> (f32, f32, f32, f32) {
        let rail = self.rail_rect().w;
        (self.whole.0 + rail, self.whole.1, (self.whole.2 - rail - right).max(1.0), self.whole.3)
    }

    fn set_view(&mut self) {
        self.view = self.view_with(self.drawer_rect().0.w + self.chat_rect().0.w);
    }

    /// The panel a point is over, if it is not over the map.
    fn panel_at(&self, pos: (f32, f32)) -> Option<Press> {
        let (drawer, _) = self.drawer_rect();
        let (chat, _) = self.chat_rect();
        if chat.w > 1.0 && pos.0 >= chat.x {
            Some(Press::Chat)
        } else if drawer.w > 1.0 && pos.0 >= drawer.x {
            Some(Press::Drawer)
        } else if let Some((_, chip)) = self.chips.borrow().iter().find(|(r, _)| r.contains(pos.0, pos.1)) {
            Some(Press::Chip(*chip))
        } else if self.rail_rect().contains(pos.0, pos.1) && self.scene.is_some() {
            Some(Press::Rail)
        } else {
            None
        }
    }

    fn reader(&mut self) -> Option<&Store> {
        if self.reader.is_none() {
            self.reader = Store::open_reader(&self.engine.as_ref()?.db).ok();
        }
        self.reader.as_ref()
    }

    /// Reads the entry points again after the index has changed, and goes
    /// back to the entry point, flow and step that were being read.
    fn load_guide(&mut self, reading: Option<(String, String)>, flow: Option<usize>, step: usize) {
        let entries = self.reader().and_then(|r| query::entries(r).ok()).unwrap_or_default();
        let repo = self.repo_name.to_string();
        self.guide.set_entries(entries, &repo);
        self.chat.suggestions = self.suggestions();
        self.play = None;
        self.targets.clear();
        let Some((name, path)) = reading else { return };
        let Some(entry) = self.guide.entries.iter().position(|e| e.name == name && e.path == path) else { return };
        let flows = self.flows_from(entry);
        self.guide.choose(Some(entry), flows);
        let Some(flow) = flow.filter(|&f| f < self.guide.flows.len()) else { return };
        self.begin_flow(flow, false);
        // `install` lays the map out next, which puts the path on it; the
        // step is taken up again once it has.
        self.guide.set_step(step);
    }

    fn flows_from(&mut self, entry: usize) -> Vec<query::Flow> {
        let Some(e) = self.guide.entries.get(entry) else { return Vec::new() };
        let start = match e.sym {
            Some(sym) => Start::Function(sym),
            None => Start::File(e.file),
        };
        let found = self.reader().and_then(|r| query::flows(r, start, MAX_FLOWS * 4).ok()).unwrap_or_default();
        crate::guide::varied(found, MAX_FLOWS)
    }

    /// Does what a click in the rail asked for.
    pub fn act(&mut self, act: Act) {
        self.now = Instant::now();
        match act {
            Act::Entry(i) if self.guide.chosen == Some(i) => {
                self.close_flow();
                self.guide.choose(None, Vec::new());
            }
            Act::Entry(i) => {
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
            Act::Flow(f) => self.start_flow(f),
            Act::Step(step) => {
                if let Some(play) = &mut self.play {
                    play.pause();
                }
                self.go_step(step);
                self.show_code();
            }
            Act::Deeper => self.deepen(),
            Act::All(_) => {}
        }
    }

    /// An entry point with no path to follow: shows where it is.
    fn show_entry(&mut self, entry: usize) {
        let Some(path) = self.guide.entries.get(entry).map(|e| e.path.clone()) else { return };
        let Some(scene) = &mut self.scene else { return };
        let Some(file) = scene.file_item(&path) else { return };
        let changed = scene.bring_out(file);
        let at = scene.on_map(file);
        if changed {
            self.relayout();
        }
        self.select(Some(at));
        if let Some(scene) = &mut self.scene
            && let Some(r) = scene.place(When::Settled).iter().find(|p| p.item == at).map(|p| p.rect)
        {
            self.show_rect(&r, false);
        }
    }

    /// Puts a flow on the map and plays it from its first step.
    pub fn start_flow(&mut self, flow: usize) {
        if flow >= self.guide.flows.len() {
            return;
        }
        self.begin_flow(flow, true);
        self.selected = None;
        self.relayout();
        self.frame_flow();
        self.relight();
        if self.drawer.is_open() {
            self.show_code();
        }
    }

    fn begin_flow(&mut self, flow: usize, play: bool) {
        self.pointed = None;
        self.guide.set_flow(Some(flow));
        let mut next = Play::new(self.now);
        if self.play.as_ref().is_some_and(|p| !p.leaving) || !play {
            next.mix = Tween::fixed(1.0);
        }
        next.auto = play;
        self.play = Some(next);
        let entry = self.guide.chosen.and_then(|i| self.guide.entries.get(i)).map(|e| e.name.clone()).unwrap_or_default();
        self.flow_title = entry.into();
        let Some(flow) = self.guide.current_flow() else { return };
        self.flow_id = flow.hops.iter().map(|h| format!("{}:{}", h.path, h.line)).collect::<Vec<_>>().join(">");
        self.flow_touch = touches(flow).into();
        self.guesses = flow.hops.iter().map(|h| h.prov >= Prov::Heuristic as u8).collect();
    }

    /// Takes the flow off the map.
    pub fn close_flow(&mut self) {
        if let Some(play) = &mut self.play {
            play.leave(self.now);
        }
        self.pointed = None;
        self.guide.set_flow(None);
        self.guide.set_deeper(false);
    }

    /// Works out which box on the map each step of the flow is in. Called
    /// whenever the map changes, so the path follows what is on screen.
    fn sync_flow(&mut self) {
        let (Some(play), Some(scene)) = (&mut self.play, &mut self.scene) else { return };
        if play.leaving {
            return;
        }
        let Some(flow) = flow_of(&self.pointed, &self.guide) else { return };
        let found: Vec<Option<usize>> = flow
            .hops
            .iter()
            .map(|hop| {
                let file = scene.file_item(&hop.path)?;
                Some(hop.sym.and_then(|sym| scene.sym_item(file, sym)).unwrap_or(file))
            })
            .collect();
        // A step in a file the map does not have stays with the step before it.
        let Some(mut last) = found.iter().flatten().next().copied() else {
            play.set_stops(&[], self.now);
            self.targets.clear();
            return;
        };
        let targets: Vec<usize> = found
            .into_iter()
            .map(|t| {
                last = t.unwrap_or(last);
                last
            })
            .collect();
        // A stop is never the "+ N more" card: what it hides is brought out.
        for &target in &targets {
            scene.bring_out(target);
        }
        let items: Vec<usize> = targets.iter().map(|&t| scene.on_map(t)).collect();
        play.set_stops(&items, self.now);
        self.targets = targets;
        let step = self.guide.step.min(play.steps().saturating_sub(1));
        if step != play.step {
            play.go(step, self.now);
        }
        let deeper = !self.deeper_stops().is_empty();
        self.guide.set_deeper(deeper);
    }

    /// The stops that are closed boxes with the path's steps somewhere inside.
    fn deeper_stops(&self) -> Vec<usize> {
        let (Some(play), Some(scene), Some(flow)) = (&self.play, &self.scene, flow_of(&self.pointed, &self.guide)) else { return Vec::new() };
        let mut out: Vec<usize> = Vec::new();
        for stop in &play.stops {
            let inside = (stop.first..=stop.last).any(|s| {
                self.targets.get(s).is_some_and(|&t| t != stop.item)
                    || (scene.needs_file(stop.item).is_some() && flow.hops.get(s).is_some_and(|h| h.sym.is_some()))
            });
            if inside && scene.openable(stop.item) && !scene.is_open(stop.item) && !out.contains(&stop.item) {
                out.push(stop.item);
            }
        }
        out
    }

    /// Opens the boxes the path stops at, so that it is drawn one level
    /// further in: crates become files, files become functions.
    pub fn deepen(&mut self) {
        let stops = self.deeper_stops();
        if stops.is_empty() {
            return;
        }
        self.now = Instant::now();
        for item in stops {
            if !self.load_file(item) {
                continue;
            }
            if let Some(scene) = &mut self.scene {
                scene.set_open(item, true, self.now, MOTION);
            }
        }
        self.restore_files();
        self.anchor = None;
        self.relayout();
        self.frame_flow();
        self.relight();
        self.touch();
    }

    /// Moves the camera, if it has to, so that every stop of the flow can be seen.
    fn frame_flow(&mut self) {
        let (Some(play), Some(scene)) = (&self.play, &mut self.scene) else { return };
        let settled = scene.place(When::Settled);
        let mut span: Option<Rect> = None;
        for stop in &play.stops {
            let Some(r) = settled.iter().find(|p| p.item == stop.item).map(|p| p.rect) else { continue };
            span = Some(match span {
                None => r,
                Some(s) => {
                    let (x, y) = (s.x.min(r.x), s.y.min(r.y));
                    Rect { x, y, w: (s.x + s.w).max(r.x + r.w) - x, h: (s.y + s.h).max(r.y + r.h) - y }
                }
            });
        }
        if let Some(span) = span {
            self.show_rect(&span, true);
        }
    }

    /// Moves the camera so that a part of the map is in view, as the view
    /// will be once the drawer has finished moving. It zooms out if it has
    /// to, and in only when asked to and the part is small on screen.
    fn show_rect(&mut self, r: &Rect, closer: bool) {
        let view = self.view_with(self.right_settled());
        let (vcx, vcy) = (view.0 + view.2 / 2.0, view.1 + view.3 / 2.0);
        let cam = self.flight.map(|f| f.to).unwrap_or(self.camera);
        let (x, y) = cam.to_screen(r.x, r.y, vcx, vcy);
        let (w, h) = (r.w * cam.zoom, r.h * cam.zoom);
        // Room for the flow's caption above and what it reaches below.
        let (left, top, right, bottom) = (view.0 + 36.0, view.1 + 84.0, view.0 + view.2 - 36.0, view.1 + view.3 - 84.0);
        let small = closer && w < (right - left) * 0.3 && h < (bottom - top) * 0.3;
        if x >= left && y >= top && x + w <= right && y + h <= bottom && !small {
            return;
        }
        let most = if small { cam.zoom.max(0.9) } else { cam.zoom };
        let zoom = ((right - left) / r.w.max(1.0)).min((bottom - top) / r.h.max(1.0)).min(most).clamp(MIN_ZOOM, MAX_ZOOM);
        let (cx, cy) = r.center();
        self.fly_to(Camera { cx, cy, zoom }, MOTION);
    }

    /// Moves the flow to one of its steps.
    pub fn go_step(&mut self, step: usize) {
        self.now = Instant::now();
        let Some(play) = &mut self.play else { return };
        play.go(step, self.now);
        self.guide.set_step(play.step);
        let stop = play.at.get(play.step).and_then(|&n| play.stops.get(n)).map(|s| s.item);
        if self.drawer.is_open() {
            self.show_code();
        }
        // A stop that has been moved out of sight is brought back.
        if let (Some(stop), Some(scene)) = (stop, &mut self.scene)
            && let Some(r) = scene.place(When::Settled).iter().find(|p| p.item == stop).map(|p| p.rect)
        {
            self.show_rect(&r, false);
        }
    }

    /// A key pressed while a flow is on the map. False if it means nothing here.
    fn flow_key(&mut self, key: &str) -> bool {
        let Some(play) = &mut self.play else { return false };
        let step = play.step;
        match key {
            "right" | "down" => {
                play.pause();
                self.go_step(step + 1);
            }
            "left" | "up" => {
                play.pause();
                self.go_step(step.saturating_sub(1));
            }
            "space" => {
                if play.is_last() {
                    play.restart(self.now);
                    self.guide.set_step(0);
                    if self.drawer.is_open() {
                        self.show_code();
                    }
                } else {
                    play.toggle(self.now);
                }
            }
            "enter" => self.toggle_code(),
            "d" => self.deepen(),
            "escape" if self.drawer.is_open() => self.drawer.close(self.now),
            "escape" => self.close_flow(),
            _ => return false,
        }
        true
    }

    pub fn toggle_code(&mut self) {
        if self.drawer.is_open() {
            self.drawer.close(self.now);
        } else {
            self.show_code();
        }
    }

    /// Opens the drawer on the step of the flow being read, or failing that
    /// on what is selected on the map.
    pub fn show_code(&mut self) {
        let playing = self.play.as_ref().is_some_and(|p| !p.leaving);
        let shown = if playing { self.step_code() } else { self.selected.and_then(|item| self.item_code(item)) };
        if let Some(shown) = shown {
            self.drawer.show(shown, Instant::now());
            self.keep_stop_in_view();
        }
    }

    /// Brings the stop the path is at back into view, after the room for the map has changed.
    fn keep_stop_in_view(&mut self) {
        if let Some(stop) = self.play.as_ref().filter(|p| !p.leaving).and_then(|p| p.at.get(p.step).and_then(|&n| p.stops.get(n))).map(|s| s.item)
            && let Some(scene) = &mut self.scene
            && let Some(r) = scene.place(When::Settled).iter().find(|p| p.item == stop).map(|p| p.rect)
        {
            self.show_rect(&r, false);
        }
    }

    fn read_source(&mut self, file: i64, sym: Option<i64>) -> Option<query::Source> {
        let root = self.engine.as_ref()?.root.clone();
        query::source(self.reader()?, &root, file, sym, MAX_LINES).ok()
    }

    /// The function a step of the flow is in, with the line that calls the
    /// next step marked, or on the last step the lines that leave the process.
    fn step_code(&mut self) -> Option<Shown> {
        let flow = flow_of(&self.pointed, &self.guide)?;
        let step = self.guide.step.min(flow.hops.len().checked_sub(1)?);
        let hop = &flow.hops[step];
        let scene = self.scene.as_ref()?;
        let file = scene.items[scene.file_item(&hop.path)?].file?;
        let (sym, title, place) = (hop.sym, hop.name.clone(), format!("{}:{}", hop.path, hop.line));
        let mut calls = Vec::new();
        let mut exits = Vec::new();
        if self.pointed.is_some() {
            // Places an answer pointed at are not known to call one another.
            let note = format!("Stop {} of {}  \u{b7}  pointed out in the answer", step + 1, flow.hops.len());
            return Some(self.shown(file, sym, title, place, note, calls, exits));
        }
        let note = match flow.hops.get(step + 1) {
            Some(next) => {
                calls.extend((next.via_line > 0).then_some(next.via_line));
                let line = if next.via_line > 0 { format!(" on line {}", next.via_line) } else { String::new() };
                if next.prov >= Prov::Heuristic as u8 {
                    format!("Step {} of {}  \u{b7}  seems to call {}{line}: matched by name only", step + 1, flow.hops.len(), next.name)
                } else {
                    format!("Step {} of {}  \u{b7}  calls {}{line}", step + 1, flow.hops.len(), next.name)
                }
            }
            None => {
                let mut said: Vec<String> = Vec::new();
                for (kind, lib, line) in &flow.boundaries {
                    exits.push(*line);
                    let what = match kind {
                        Boundary::Database => "a database",
                        Boundary::Network => "the network",
                        Boundary::Filesystem => "files",
                        Boundary::Queue => "a queue",
                        Boundary::Process => "another program",
                    };
                    said.push(format!("reaches {what} through {lib} on line {line}"));
                }
                format!("Step {} of {}  \u{b7}  {}", step + 1, flow.hops.len(), said.join(", "))
            }
        };
        Some(self.shown(file, sym, title, place, note, calls, exits))
    }

    /// The code behind a card on the map: a function, or the top of a file.
    fn item_code(&mut self, item: usize) -> Option<Shown> {
        let scene = self.scene.as_ref()?;
        let it = scene.items.get(item)?;
        let mut holder = item;
        while scene.items[holder].kind != Kind::File {
            holder = scene.items[holder].parent?;
        }
        let file = scene.items[holder].file?;
        let path = scene.items[holder].key.clone();
        let (sym, title, place) = match it.kind {
            Kind::Sym(_) => (it.sym, format!("{} {}", it.tag, it.title), format!("{path}:{}", it.line)),
            _ => (None, it.title.clone(), path),
        };
        Some(self.shown(file, sym, title, place, String::new(), Vec::new(), Vec::new()))
    }

    #[allow(clippy::too_many_arguments)]
    fn shown(&mut self, file: i64, sym: Option<i64>, title: String, place: String, note: String, calls: Vec<u32>, exits: Vec<u32>) -> Shown {
        let walk_name = title.clone();
        match self.read_source(file, sym) {
            Some(src) => {
                let note = match (note.is_empty(), src.lines.len()) {
                    (true, 1) => "1 line".to_string(),
                    (true, n) => format!("{n} lines"),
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
                    exits,
                    aside: false,
                    walk_of: Some(Place { path: src.path.clone(), file: Some(file), sym, name: walk_name, line: if sym.is_some() { src.start } else { 0 } }),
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
                exits: Vec::new(),
                aside: false,
                walk_of: None,
            },
        }
    }

    /// The flow's path: the whole way faintly, and brightly as far as it has been played.
    fn paint_path(&self, cards: &[(usize, Rect)], window: &mut Window) {
        let Some(play) = &self.play else { return };
        let now = self.now;
        let mix = play.mix.value(now);
        if mix < 0.01 || play.stops.len() < 2 {
            return;
        }
        let head = play.head.value(now);
        let zoom = self.camera.zoom;
        let rect = |item: usize| self.place_of(item).filter(|p| p.alpha > 0.05).map(|p| (self.screen_rect(&p.rect), p.scale * zoom));
        for n in 0..play.stops.len() - 1 {
            let (from, to) = (play.stops[n], play.stops[n + 1]);
            let (Some((a, scale)), Some((b, _))) = (rect(from.item), rect(to.item)) else { continue };
            let (way, heading, curved) = path_between(&a, &b, scale, cards, (from.item, to.item));
            let guess = self.guesses.get(to.first).copied().unwrap_or(false);
            stroke_line(window, &way, 1.2, col(EDGE, 0.34 * mix), guess, curved);
            let done = (head - n as f32).clamp(0.0, 1.0);
            if done <= 0.0 {
                continue;
            }
            let color = col(ACCENT, 0.95 * mix);
            let part = if done >= 1.0 {
                way.clone()
            } else if curved {
                curve_start(&way, done)
            } else {
                route_start(&way, done)
            };
            if part.len() < 2 {
                continue;
            }
            stroke_line(window, &part, 2.0, color, guess, curved);
            let tip = part[part.len() - 1];
            if done >= 1.0 {
                arrow_head(window, tip, heading, (7.0 * zoom).clamp(5.0, 9.0), color);
            } else {
                plain(window, tip.0 - 3.5, tip.1 - 3.5, 7.0, 7.0, color);
            }
        }
    }

    /// What is written on the flow's path: the number of each stop, and at
    /// the last one what the flow reaches there.
    fn paint_flow(&self, _cards: &[(usize, Rect)], window: &mut Window, cx: &mut App) {
        let Some(play) = &self.play else { return };
        let now = self.now;
        let mix = play.mix.value(now);
        if mix < 0.01 {
            return;
        }
        let head = play.head.value(now);
        for (n, stop) in play.stops.iter().enumerate() {
            let Some(r) = self.place_of(stop.item).filter(|p| p.alpha > 0.05).map(|p| self.screen_rect(&p.rect)) else { continue };
            let lit = ((head - n as f32 + 0.2) * 5.0).clamp(0.0, 1.0);
            if r.h < 12.0 {
                plain(window, r.x + r.w - 3.0, r.y - 3.0, 6.0, 6.0, col(blend(TEXT_FAINT, ACCENT, lit), mix));
                continue;
            }
            let label: SharedString = if stop.first == stop.last {
                (stop.first + 1).to_string().into()
            } else {
                format!("{}\u{2013}{}", stop.first + 1, stop.last + 1).into()
            };
            let w = self.ui_width(&label, true, 10.5, window) + 12.0;
            // On the corner, half outside the card, so that it covers little of the name.
            let (x, y) = (r.x + r.w - w * 0.6, r.y - 10.0);
            window.paint_quad(quad(
                Bounds { origin: point(px(x), px(y)), size: size_of(w, 17.0) },
                px(8.5),
                col(blend(PANEL, ACCENT, lit), mix),
                px(1.0),
                col(blend(CARD_BORDER, ACCENT, lit), mix),
                BorderStyle::Solid,
            ));
            let ink = if lit > 0.5 { col(PANEL, mix) } else { col(TEXT_DIM, mix) };
            self.ui_text(&label, true, x + 6.0, y + 1.5, 10.5, ink, window, cx);
        }
        // Where the flow leaves the process.
        let arrived = play.arrived.value(now) * mix;
        if arrived > 0.01
            && !self.flow_touch.is_empty()
            && let Some(last) = play.stops.last()
            && let Some(r) = self.place_of(last.item).filter(|p| p.alpha > 0.05).map(|p| self.screen_rect(&p.rect))
        {
            let w = self.ui_width(&self.flow_touch, false, 11.5, window) + 22.0;
            // On the side away from where the path comes in, if there is room there.
            let from_below = play.stops.len() >= 2
                && self.place_of(play.stops[play.stops.len() - 2].item).is_some_and(|p| self.screen_rect(&p.rect).center().1 > r.center().1);
            let room_below = r.y + r.h + 12.0 + 24.0 < self.view.1 + self.view.3 - 40.0;
            let room_above = r.y - 12.0 - 24.0 > self.view.1 + 70.0;
            let below = if from_below { !room_above } else { room_below };
            let y = if below { r.y + r.h + 12.0 } else { r.y - 12.0 - 24.0 };
            let x = (r.x + r.w / 2.0 - w / 2.0).clamp(self.view.0 + 8.0, (self.view.0 + self.view.2 - w - 8.0).max(self.view.0 + 8.0));
            let stem = if below { (r.y + r.h, 12.0) } else { (r.y - 12.0, 12.0) };
            plain(window, (r.x + r.w / 2.0).clamp(x + 10.0, x + w - 10.0) - 0.75, stem.0, 1.5, stem.1, col(INCOMING, 0.8 * arrived));
            window.paint_quad(quad(
                Bounds { origin: point(px(x), px(y)), size: size_of(w, 24.0) },
                px(12.0),
                col(PANEL, 0.96 * arrived),
                px(1.0),
                col(INCOMING, 0.85 * arrived),
                BorderStyle::Solid,
            ));
            self.ui_text(&self.flow_touch, false, x + 11.0, y + 4.0, 11.5, col(INCOMING, arrived), window, cx);
        }
    }

    /// The guide, the flow and the drawer as text, for a script.
    pub fn describe_guide(&self) -> Vec<String> {
        let mut out = self.guide.describe();
        if let Some(play) = &self.play {
            let names: Vec<String> = play
                .stops
                .iter()
                .map(|s| {
                    let title = self.scene.as_ref().map(|sc| sc.items[s.item].title.clone()).unwrap_or_default();
                    if s.first == s.last { format!("{} {title}", s.first + 1) } else { format!("{}-{} {title}", s.first + 1, s.last + 1) }
                })
                .collect();
            out.push(format!("flow: step {} of {}, playing={} | stops: {}", play.step + 1, play.steps(), play.auto, names.join(" > ")));
        }
        out.extend(self.drawer.describe());
        out.extend(self.chat.describe());
        if let Some(lines) = self.narrations.get(&self.flow_id) {
            out.push(format!("narration: {} lines | {}", lines.len(), lines.first().map(|l| l.to_string()).unwrap_or_default()));
        }
        out
    }

    // ---- per-frame update --------------------------------------------------------

    /// Advances every animation to `now`. Returns whether another frame is needed.
    fn tick(&mut self, now: Instant) -> bool {
        self.now = now;
        self.drain_ai();
        self.chat.tick(now);
        self.set_view();
        if let Some(step) = self.play.as_mut().and_then(|p| p.due(now)) {
            self.go_step(step);
            self.now = now;
        }
        if self.play.as_ref().is_some_and(|p| p.gone(now)) {
            self.play = None;
            self.targets.clear();
        }
        let mut scripted = false;
        if let Some(mut script) = self.script.take() {
            scripted = script.drive(self, now);
            self.script = Some(script);
        }
        if let Some(flight) = &self.flight {
            let (camera, done) = flight.at(now);
            self.camera = camera;
            if done {
                self.flight = None;
            }
        }
        let mut layout_moving = false;
        if let Some(scene) = &mut self.scene {
            layout_moving = scene.animating(now);
            if layout_moving || self.layout_dirty || self.layout_was_moving {
                self.placed = scene.place(When::At(now));
                self.slot.clear();
                self.slot.resize(scene.items.len(), u32::MAX);
                for (at, p) in self.placed.iter().enumerate() {
                    self.slot[p.item] = at as u32;
                }
                self.layout_dirty = false;
            }
            self.layout_was_moving = layout_moving;
        }
        if let Some(anchor) = &self.anchor {
            let t = now.saturating_duration_since(anchor.start).as_secs_f32() / MOTION.as_secs_f32();
            let want = (lerp(anchor.from.0, anchor.to.0, ease(t)), lerp(anchor.from.1, anchor.to.1, ease(t)));
            if let Some(world) = self.place_of(anchor.item).map(|p| p.rect) {
                let (vcx, vcy) = self.view_center();
                self.camera.cx = world.x - (want.0 - vcx) / self.camera.zoom;
                self.camera.cy = world.y - (want.1 - vcy) / self.camera.zoom;
            }
            if t >= 1.0 && !layout_moving {
                self.anchor = None;
            }
        }

        // Text size changes when the zoom changes or a box is opening; a pure
        // pan keeps every glyph the same size, so it does not count as moving.
        if self.camera.zoom != self.prev_zoom || layout_moving {
            self.prev_zoom = self.camera.zoom;
            self.last_scale_change = now;
        }
        let moving = now.saturating_duration_since(self.last_scale_change) < SETTLE_AFTER;
        if moving && !self.moving {
            self.settle = Tween::fixed(0.0);
        } else if !moving && self.moving {
            self.settle.retarget(1.0, SETTLE_FADE, now);
        }
        self.moving = moving;

        self.flight.is_some()
            || layout_moving
            || self.anchor.is_some()
            || moving
            || self.settle.active(now)
            || self.lit_mix.active(now)
            || self.play.as_ref().is_some_and(|p| p.animating(now))
            || self.drawer.animating(now)
            || self.chat.animating(now)
            || scripted
    }

    // ---- painting ----------------------------------------------------------------

    fn label(&self, text: &str, tag: usize, strong: bool, max_em: f32, window: &mut Window) -> Label {
        let measure = |text: &str| -> f32 {
            let run = self.run(text.len(), strong, gpui::black());
            let width: f32 = window.text_system().shape_line(text.to_string().into(), px(16.0), &[run], None).width.into();
            width / 16.0
        };
        let mut em = measure(text);
        if em <= max_em {
            return Label { text: text.to_string().into(), em, tag };
        }
        let chars: Vec<char> = text.chars().collect();
        let mut keep = ((chars.len() as f32 * max_em / em) as usize).min(chars.len().saturating_sub(1));
        loop {
            let cut: String = chars[..keep].iter().collect::<String>() + "\u{2026}";
            em = measure(&cut);
            if em <= max_em || keep <= 1 {
                return Label { tag: tag.min(cut.len()), text: cut.into(), em };
            }
            keep -= 1;
        }
    }

    fn run(&self, len: usize, strong: bool, color: Hsla) -> TextRun {
        self.pen.run(len, if strong { Face::Strong } else { Face::Plain }, color)
    }

    fn ensure_labels(&mut self, item: usize, window: &mut Window) {
        if self.labels.len() <= item {
            self.labels.resize_with(item + 1, || None);
        }
        if self.labels[item].is_some() {
            return;
        }
        let Some(scene) = &self.scene else { return };
        let it = &scene.items[item];
        let c = card(it.kind);
        let room = c.w - TEXT_LEFT - TEXT_RIGHT;
        let strong = matches!(it.kind, Kind::Package(_) | Kind::Dir);
        let title = if it.tag.is_empty() {
            self.label(&it.title, 0, strong, room / c.title_size, window)
        } else {
            self.label(&format!("{} {}", it.tag, it.title), it.tag.len() + 1, false, room / c.title_size, window)
        };
        let sub = c.sub_y.map(|_| self.label(&it.subtitle, 0, false, room / SUB_SIZE, window));
        self.labels[item] = Some(Labels { title, sub });
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_label(&self, label: &Label, strong: bool, x: f32, y: f32, size: f32, color: Hsla, mix: f32, window: &mut Window, cx: &mut App) {
        if color.a < 0.02 || size < 1.2 {
            return;
        }
        let bar = |alpha: f32, window: &mut Window| {
            let height = (size * 0.5).max(1.0);
            let mut c = color;
            c.a *= 0.3 * alpha;
            window.paint_quad(quad(
                Bounds { origin: point(px(x), px(y + (size * LINE_HEIGHT - height) / 2.0)), size: size_of(label.em * size, height) },
                px(height / 2.0),
                c,
                px(0.0),
                gpui::transparent_black(),
                BorderStyle::Solid,
            ));
        };
        if size < MIN_TEXT_PX {
            bar(1.0, window);
            return;
        }
        if mix < 0.999 {
            bar(1.0 - mix, window);
        }
        if mix > 0.001 {
            let mut c = color;
            c.a *= mix;
            let mut runs = Vec::with_capacity(2);
            if label.tag > 0 {
                let mut dim = c;
                dim.a *= 0.55;
                runs.push(self.run(label.tag, strong, dim));
            }
            runs.push(self.run(label.text.len() - label.tag, strong, c));
            let line = window.text_system().shape_line(label.text.clone(), px(size), &runs, None);
            let _ = line.paint(point(px(x), px(y)), px(size * LINE_HEIGHT), TextAlign::Left, None, window, cx);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn ui_text(&self, text: &SharedString, strong: bool, x: f32, y: f32, size: f32, color: Hsla, window: &mut Window, cx: &mut App) -> f32 {
        self.pen.text(text, if strong { Face::Strong } else { Face::Plain }, x, y, size, color, window, cx)
    }

    fn ui_width(&self, text: &SharedString, strong: bool, size: f32, window: &mut Window) -> f32 {
        self.pen.width(text, if strong { Face::Strong } else { Face::Plain }, size, window)
    }

    fn paint(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let started = Instant::now();
        let interval = self.stats.last_start.map(|last| started.duration_since(last).as_secs_f32() * 1000.0);
        self.stats.last_start = Some(started);

        self.whole = (bounds.origin.x.into(), bounds.origin.y.into(), bounds.size.width.into(), bounds.size.height.into());
        self.set_view();
        self.chips.borrow_mut().clear();
        window.paint_quad(gpui::fill(bounds, rgb(BG)));
        if self.scene.is_none() {
            self.paint_waiting(window, cx);
            return;
        }
        if !self.fitted && self.view.2 > 1.0 {
            self.fitted = true;
            self.camera = self.saved.camera.unwrap_or_else(|| self.fit_camera());
            self.prev_zoom = self.camera.zoom;
        }
        let now = self.now;
        let cam = self.camera;
        let screen = Rect { x: self.view.0, y: self.view.1, w: self.view.2, h: self.view.3 };
        let mix = self.settle.value(now);
        // A flow on the map has the stage to itself: what is lit steps back for it.
        let flow_mix = self.play.as_ref().map(|p| p.mix.value(now)).unwrap_or(0.0);
        let lit_mix = self.lit_mix.value(now) * (1.0 - flow_mix);
        let lit = self.lit.filter(|_| lit_mix > 0.001);

        // What to draw: every placed item that is on screen, parents first.
        struct Draw {
            item: usize,
            r: Rect,
            s: f32,
            alpha: f32,
            open: f32,
            depth: u8,
        }
        let placed = std::mem::take(&mut self.placed);
        let draws: Vec<Draw> = placed
            .iter()
            .skip(1)
            .filter(|p| p.alpha >= 0.02)
            .map(|p| Draw { item: p.item, r: self.screen_rect(&p.rect), s: p.scale * cam.zoom, alpha: p.alpha, open: p.open, depth: p.depth })
            .filter(|d| d.r.intersects(&screen) && d.r.w >= 0.75)
            .collect();
        self.placed = placed;
        for d in &draws {
            if d.r.h >= 6.0 {
                self.ensure_labels(d.item, window);
            }
        }
        let scene = self.scene.as_ref().expect("checked above");

        // With something lit, everything it has no connection to steps back.
        let mut near = Vec::new();
        // What each card is to the lit one, shown on its border: used by it, or using it.
        let mut role: Vec<Option<u32>> = Vec::new();
        if let Some(l) = lit {
            near.resize(scene.items.len(), false);
            role.resize(scene.items.len(), None);
            near[l] = true;
            for link in scene.links.iter().filter(|k| k.from == l || k.to == l) {
                near[link.from] = true;
                near[link.to] = true;
                if link.weight > 0 && link.from != link.to {
                    if link.from == l {
                        role[link.to] = Some(ACCENT);
                    } else {
                        role[link.from].get_or_insert(INCOMING);
                    }
                }
            }
            let mut inside: Option<u8> = None;
            for d in &draws {
                if inside.is_some_and(|depth| d.depth <= depth) {
                    inside = None;
                }
                if d.item == l {
                    inside = Some(d.depth);
                }
                near[d.item] |= inside.is_some();
            }
        }
        // With a flow on the map, what it does not pass through steps back,
        // and each box it stops at lights up as the path gets there.
        let mut reach: Vec<Option<f32>> = Vec::new();
        let mut current = None;
        if let Some(play) = self.play.as_ref().filter(|_| flow_mix > 0.001) {
            reach.resize(scene.items.len(), None);
            let head = play.head.value(now);
            for (n, stop) in play.stops.iter().enumerate() {
                let lit = ((head - n as f32 + 0.2) * 5.0).clamp(0.0, 1.0);
                if let Some(slot) = reach.get_mut(stop.item) {
                    *slot = Some(slot.unwrap_or(0.0).max(lit));
                }
            }
            current = play.at.get(play.step).and_then(|&n| play.stops.get(n)).map(|s| s.item);
        }
        let fade = |item: usize| -> f32 {
            let tests = if scene.items[item].tests { 0.62 } else { 1.0 };
            let dim = if lit.is_none() || near[item] { 1.0 } else { lerp(1.0, 0.32, lit_mix) };
            let aside = if reach.get(item).is_some_and(|r| r.is_some()) { 1.0 } else { lerp(1.0, 0.36, flow_mix) };
            tests * dim * aside
        };
        let cards: Vec<(usize, Rect)> = match &self.play {
            Some(_) => draws.iter().filter(|d| d.open <= 0.0).map(|d| (d.item, d.r)).collect(),
            None => Vec::new(),
        };

        self.stats.items_drawn = draws.len();
        self.stats.edges_drawn = 0;
        self.stats.labels_drawn = 0;
        let mut labels_drawn = 0;
        let mut edges_drawn = 0;
        window.with_content_mask(Some(ContentMask { bounds: bounds_of(&screen) }), |window| {
            // Open boxes, outermost first. Everything in one `paint_layer`
            // shares a draw order; without it GPUI gives each primitive its own.
            window.paint_layer(|window| {
                for d in draws.iter().filter(|d| d.open > 0.0) {
                    let selected = self.selected == Some(d.item);
                    let fill = blend(CARD, box_fill(d.depth), d.open);
                    let border = if selected { col(ACCENT, d.alpha) } else { col(blend(CARD_BORDER, BOX_BORDER, d.open), d.alpha) };
                    window.paint_quad(quad(
                        bounds_of(&d.r),
                        px((9.0 * d.s).min(d.r.h / 2.0)),
                        col(fill, d.alpha),
                        px(if selected { 1.5 } else { 1.0 }),
                        border,
                        BorderStyle::Solid,
                    ));
                }
            });

            // Connections: the strongest at rest, all of the lit item's when there is one.
            let rect_of = |item: usize| -> Option<(Rect, f32, f32)> {
                let p = placed_of(&self.placed, &self.slot, item)?;
                Some((self.screen_rect(&p.rect), p.alpha, p.scale * cam.zoom))
            };
            let mut quiet: Vec<RestingLine> = Vec::new();
            let mut hot: Vec<LitLine> = Vec::new();
            for (n, link) in scene.links.iter().enumerate() {
                let touches = lit.is_some_and(|l| link.from == l || link.to == l);
                if !(link.strong || touches) || (touches && hot.len() >= 200) {
                    continue;
                }
                let (Some((a, a_alpha, a_scale)), Some((b, b_alpha, _))) = (rect_of(link.from), rect_of(link.to)) else { continue };
                let alpha = a_alpha.min(b_alpha);
                if alpha < 0.05 || a.w < 1.5 || b.w < 1.5 {
                    continue;
                }
                let (curve, heading) = edge_curve(&a, &b);
                if !curve_bounds(&curve).intersects(&screen) {
                    continue;
                }
                let width = 1.0 + (link.weight.max(1) as f32).log10().min(3.0) * 0.3;
                if touches {
                    // Straight across it would run over other cards and what
                    // is written on them, so it goes round by the gaps.
                    let crosses = (1..10).any(|k| {
                        let (x, y) = bezier(&curve, k as f32 / 10.0);
                        draws.iter().any(|d| d.open <= 0.0 && d.item != link.from && d.item != link.to && d.r.contains(x, y))
                    });
                    // Routes share the gaps and lie on top of each other there,
                    // so each is drawn lighter than a line that has its own way.
                    let (route, heading, alpha, width) = if crosses {
                        let (route, heading) = detour(&a, &b, a_scale);
                        (route, heading, alpha * 0.55, width.min(1.2))
                    } else {
                        (curve.to_vec(), heading, alpha, width)
                    };
                    hot.push(LitLine {
                        route,
                        heading,
                        alpha,
                        width,
                        routed: crosses,
                        outgoing: lit == Some(link.from),
                        guess: link.weight == 0,
                    });
                } else {
                    let tests = if scene.items[link.from].tests || scene.items[link.to].tests { 0.5 } else { 1.0 };
                    let blocked = self.blocked.get(n).copied().unwrap_or(false);
                    quiet.push(RestingLine { curve, heading, alpha: alpha * tests, width, blocked });
                }
            }
            // Something with dozens of connections would fill every gap with
            // routed lines. Past a point the tinted borders say it better alone.
            if hot.iter().filter(|h| h.routed).count() > MAX_ROUTED {
                hot.clear();
            }
            edges_drawn = quiet.iter().filter(|q| !q.blocked).count() + hot.len();
            window.paint_layer(|window| {
                let head = (5.0 * cam.zoom).clamp(2.5, 6.0);
                // A line that would run behind a card seems to stop at it,
                // which says something untrue. It waits for its item to be lit.
                for line in quiet.iter().filter(|q| !q.blocked) {
                    let color = col(EDGE, 0.26 * line.alpha * lerp(1.0, 0.3, lit_mix) * lerp(1.0, 0.3, flow_mix));
                    stroke_route(window, &line.curve, line.width, color, false);
                    arrow_head(window, line.curve[3], line.heading, head, color);
                }
            });
            // Cards, then what is written on them.
            window.paint_layer(|window| {
                for d in draws.iter().filter(|d| d.open <= 0.0) {
                    let it = &scene.items[d.item];
                    let alpha = d.alpha * fade(d.item);
                    let selected = self.selected == Some(d.item);
                    let on_path = reach.get(d.item).copied().flatten();
                    let border = if selected {
                        col(ACCENT, alpha)
                    } else if let Some(lit) = on_path {
                        col(blend(CARD_BORDER, ACCENT, (0.25 + 0.75 * lit) * flow_mix), alpha)
                    } else if self.hover == Some(d.item) {
                        col(TEXT_DIM, alpha)
                    } else if let Some(Some(tint)) = role.get(d.item) {
                        col(blend(CARD_BORDER, *tint, 0.55 * lit_mix), alpha)
                    } else {
                        col(CARD_BORDER, alpha)
                    };
                    let quiet_kind = matches!(it.kind, Kind::More);
                    window.paint_quad(quad(
                        bounds_of(&d.r),
                        px((7.0 * d.s).min(d.r.h / 2.0)),
                        col(CARD, alpha * if quiet_kind { 0.45 } else { 1.0 }),
                        px(if selected || (current == Some(d.item) && flow_mix > 0.5) { 1.5 } else { 1.0 }),
                        border,
                        BorderStyle::Solid,
                    ));
                    if d.r.h < 6.0 || quiet_kind {
                        continue;
                    }
                    // A mark in the language's colour, and how big this is beside its siblings.
                    let mark = col(lang(it.lang), alpha * 0.85);
                    plain(window, d.r.x + 5.0 * d.s, d.r.y + 9.0 * d.s, 2.5 * d.s, d.r.h - 18.0 * d.s, mark);
                    if !matches!(it.kind, Kind::Sym(_)) {
                        let share = (it.loc as f32 / scene.sibling_max(d.item) as f32).clamp(0.02, 1.0);
                        let room = d.r.w - (TEXT_LEFT + TEXT_RIGHT) * d.s;
                        plain(window, d.r.x + TEXT_LEFT * d.s, d.r.y + d.r.h - 6.5 * d.s, room * share, 1.6 * d.s, col(lang(it.lang), alpha * 0.4));
                    }
                }
            });
            // The lit item's connections go over the cards, so none is lost behind one.
            window.paint_layer(|window| {
                let head = (6.0 * cam.zoom).clamp(3.5, 8.0);
                for line in &hot {
                    // A link that rests on matching names alone is drawn broken and grey.
                    if line.guess {
                        stroke_route(window, &line.route, 1.0, col(EDGE, line.alpha * 0.5 * lit_mix), true);
                        continue;
                    }
                    let color = if lit_mix < 0.5 {
                        col(EDGE, line.alpha * lerp(0.24, 0.6, lit_mix))
                    } else {
                        col(if line.outgoing { ACCENT } else { INCOMING }, line.alpha * lerp(0.2, 0.9, lit_mix))
                    };
                    stroke_route(window, &line.route, lerp(line.width, line.width + 0.6, lit_mix), color, false);
                    arrow_head(window, line.route[line.route.len() - 1], line.heading, head, color);
                }
            });
            window.paint_layer(|window| self.paint_path(&cards, window));
            window.paint_layer(|window| {
                for d in draws.iter().filter(|d| d.r.h >= 6.0) {
                    let it = &scene.items[d.item];
                    let Some(Some(labels)) = self.labels.get(d.item) else { continue };
                    let c = card(it.kind);
                    // A box keeps its name on its top edge once it is open.
                    let alpha = d.alpha * if d.open > 0.0 { 1.0 } else { fade(d.item) };
                    let strong = matches!(it.kind, Kind::Package(_) | Kind::Dir);
                    let title = if it.kind == Kind::More { TEXT_DIM } else { TEXT };
                    let x = d.r.x + TEXT_LEFT * d.s;
                    self.draw_label(&labels.title, strong, x, d.r.y + c.title_y * d.s, c.title_size * d.s, col(title, alpha), mix, window, cx);
                    labels_drawn += 1;
                    if let (Some(sub), Some(sub_y)) = (&labels.sub, c.sub_y) {
                        self.draw_label(sub, false, x, d.r.y + sub_y * d.s, SUB_SIZE * d.s, col(TEXT_DIM, alpha), mix, window, cx);
                        labels_drawn += 1;
                    }
                }
            });
            window.paint_layer(|window| self.paint_flow(&cards, window, cx));
            window.paint_layer(|window| self.paint_chrome(window, cx));
        });
        // The rail and the drawer, either side of the map.
        let rail = self.rail_rect();
        let (state, busy) = self.state_text();
        let counts: SharedString =
            format!("{} files  \u{b7}  {} lines", compact(self.totals.0 as u64), compact(self.totals.1)).into();
        let title = self.repo_name.clone();
        window.paint_layer(|window| self.guide.paint(&self.pen, &rail, &title, &counts, (&state, busy), window, cx));
        let (drawer, full) = self.drawer_rect();
        window.paint_layer(|window| self.drawer.paint(&self.pen, &drawer, full, now, window, cx));
        let (chat, full) = self.chat_rect();
        window.paint_layer(|window| self.chat.paint(&self.pen, &chat, full, window, cx));
        self.stats.edges_drawn = edges_drawn;
        self.stats.labels_drawn = labels_drawn;

        let paint_ms = started.elapsed().as_secs_f32() * 1000.0;
        if let Some(interval) = interval
            && self.script.is_some()
        {
            self.stats.frames.push((interval, paint_ms));
        }
    }

    /// Before there is a map: what the index is doing.
    fn paint_waiting(&self, window: &mut Window, cx: &mut App) {
        let (vcx, vcy) = self.view_center();
        let centred = |text: SharedString, strong: bool, y: f32, size: f32, color: Hsla, window: &mut Window, cx: &mut App| {
            let width = self.ui_width(&text, strong, size, window);
            self.ui_text(&text, strong, vcx - width / 2.0, y, size, color, window, cx);
        };
        if let Some(error) = &self.error {
            centred(error.clone(), false, vcy - 10.0, 14.0, col(INCOMING, 1.0), window, cx);
            return;
        }
        let Some(engine) = &self.engine else {
            centred("Open a folder to map it".into(), true, vcy - 22.0, 17.0, col(TEXT, 0.9), window, cx);
            centred("\u{2318}O, or drop a folder on Recon in the Dock".into(), false, vcy + 8.0, 12.5, col(TEXT_DIM, 1.0), window, cx);
            return;
        };
        centred(format!("Reading {}", self.repo_name).into(), true, vcy - 34.0, 17.0, col(TEXT, 0.92), window, cx);
        let (done, total) = (
            engine.progress.done.load(std::sync::atomic::Ordering::Relaxed),
            engine.progress.total.load(std::sync::atomic::Ordering::Relaxed),
        );
        let (what, share): (String, f32) = match engine.progress.stage() {
            Stage::Parsing if total > 0 => (format!("{} of {} files", compact(done as u64), compact(total as u64)), done as f32 / total as f32),
            Stage::Resolving => ("Working out what uses what".into(), 1.0),
            Stage::Finishing => ("Finishing".into(), 1.0),
            _ => ("Looking for files".into(), 0.0),
        };
        centred(what.into(), false, vcy - 4.0, 12.5, col(TEXT_DIM, 1.0), window, cx);
        let (w, h) = (260.0, 3.0);
        plain(window, vcx - w / 2.0, vcy + 26.0, w, h, col(CARD_BORDER, 0.8));
        plain(window, vcx - w / 2.0, vcy + 26.0, w * share.clamp(0.0, 1.0), h, col(ACCENT, 0.9));
    }

    /// What the index is doing, in a few words, and whether it is busy.
    fn state_text(&self) -> (SharedString, bool) {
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

    /// What sits over the map: the flow being read, how to move, and what the
    /// pointer is on.
    fn paint_chrome(&self, window: &mut Window, cx: &mut App) {
        let playing = self.play.as_ref().filter(|p| !p.leaving);
        let chip = |chip: Chip, label: &str, x: f32, y: f32, window: &mut Window, cx: &mut App| -> f32 {
            let label: SharedString = label.to_string().into();
            let w = self.ui_width(&label, false, 11.5, window);
            let over = self.chip_hover == Some(chip);
            self.ui_text(&label, false, x, y, 11.5, col(ACCENT, if over { 1.0 } else { 0.82 }), window, cx);
            if over {
                plain(window, x, y + 16.0, w, 1.0, col(ACCENT, 0.8));
            }
            self.chips.borrow_mut().push((Rect { x: x - 4.0, y: y - 4.0, w: w + 8.0, h: 24.0 }, chip));
            w
        };
        if let (Some(play), Some(flow)) = (playing, flow_of(&self.pointed, &self.guide))
            && let Some(hop) = flow.hops.get(play.step)
        {
            let (x, y) = (self.view.0 + 18.0, self.view.1 + 14.0);
            let room = (self.view.2 - 56.0).min(560.0);
            let title = if self.flow_touch.is_empty() { self.flow_title.to_string() } else { format!("{}  \u{2192}  {}", self.flow_title, self.flow_touch) };
            let title = self.pen.fit(&title, Face::Strong, 13.0, room, window);
            let word = if self.pointed.is_some() { "Stop" } else { "Step" };
            let place = if hop.line > 0 { format!("{}:{}", hop.path, hop.line) } else { hop.path.clone() };
            let step = format!("{word} {} of {}  \u{b7}  {}  \u{b7}  {place}", play.step + 1, flow.hops.len(), hop.name);
            let step = self.pen.fit(&step, Face::Plain, 12.0, room, window);
            // Under the step: what the model said about it, or the way to ask.
            let said = self.narrations.get(&self.flow_id).filter(|_| self.pointed.is_none()).and_then(|lines| lines.get(play.step));
            let told: Vec<SharedString> = match said {
                Some(text) => self.pen.wrap(text, Face::Plain, 12.5, room.min(460.0), window).into_iter().take(5).collect(),
                None => Vec::new(),
            };
            let asking = self.tours.iter().any(|t| t.1 == self.flow_id);
            let extra = if !told.is_empty() { told.len() as f32 * 18.0 + 8.0 } else if self.pointed.is_none() { 22.0 } else { 0.0 };
            let mut w = self.ui_width(&title, true, 13.0, window).max(self.ui_width(&step, false, 12.0, window));
            for line in &told {
                w = w.max(self.ui_width(line, false, 12.5, window));
            }
            panel(window, x - 10.0, y - 7.0, w + 22.0, 50.0 + extra);
            self.ui_text(&title, true, x, y, 13.0, col(TEXT, 0.95), window, cx);
            self.ui_text(&step, false, x, y + 21.0, 12.0, col(TEXT_DIM, 1.0), window, cx);
            for (n, line) in told.iter().enumerate() {
                self.ui_text(line, false, x, y + 46.0 + n as f32 * 18.0, 12.5, col(TEXT, 0.9), window, cx);
            }
            if told.is_empty() && self.pointed.is_none() {
                if asking {
                    self.ui_text(&"Writing the narration\u{2026}".into(), false, x, y + 43.0, 11.5, col(TEXT_FAINT, 1.0), window, cx);
                } else {
                    chip(Chip::Narrate, "Narrate this path", x, y + 43.0, window, cx);
                }
            }
        }
        if !self.chat.is_open() && self.view.2 > 420.0 {
            let (x, y) = (self.view.0 + self.view.2 - 62.0, self.view.1 + 14.0);
            panel(window, x - 12.0, y - 7.0, 56.0, 30.0);
            chip(Chip::Ask, "Ask", x + 5.0, y, window, cx);
        }

        let hint: SharedString = if self.drawer.walking() {
            "\u{2190} \u{2192} step through the code  \u{b7}  esc ends the walkthrough".into()
        } else if playing.is_some() {
            "\u{2190} \u{2192} step  \u{b7}  space plays or pauses  \u{b7}  enter shows the code  \u{b7}  esc puts the path away".into()
        } else {
            "Click a box to open it  \u{b7}  drag or scroll to move  \u{b7}  c shows code  \u{b7}  / asks a question  \u{b7}  0 shows everything".into()
        };
        let hint_w = self.ui_width(&hint, false, 11.0, window);
        // The card for what the pointer is on has the bottom of the map when there is not room for both.
        let card_w = self.info.as_ref().map(|info| {
            let mut widest = self.ui_width(&info.title, true, 13.0, window);
            for line in &info.lines {
                widest = widest.max(self.ui_width(line, false, 12.0, window));
            }
            widest.min(self.view.2 - 80.0) + 50.0
        });
        if hint_w + 40.0 + card_w.unwrap_or(0.0) < self.view.2 {
            let (hx, hy) = (self.view.0 + self.view.2 - hint_w - 18.0, self.view.1 + self.view.3 - 30.0);
            panel(window, hx - 10.0, hy - 6.0, hint_w + 20.0, 27.0);
            self.ui_text(&hint, false, hx, hy, 11.0, col(TEXT_FAINT, 1.0), window, cx);
        }

        let Some(info) = &self.info else { return };
        let mut widest = self.ui_width(&info.title, true, 13.0, window);
        for line in &info.lines {
            widest = widest.max(self.ui_width(line, false, 12.0, window));
        }
        let widest = widest.min(self.view.2 - 80.0);
        // What is selected can be explained; what is only pointed at cannot be clicked.
        let explain = self.selected == Some(info.item) && self.hover.is_none_or(|h| h == info.item);
        let height = 20.0 + 18.0 * info.lines.len() as f32 + 16.0 + if explain { 22.0 } else { 0.0 };
        let (ix, iy) = (self.view.0 + 18.0, self.view.1 + self.view.3 - height - 14.0);
        panel(window, ix - 10.0, iy - 8.0, widest + 24.0, height);
        self.ui_text(&info.title, true, ix, iy, 13.0, col(TEXT, 0.95), window, cx);
        for (n, line) in info.lines.iter().enumerate() {
            self.ui_text(line, false, ix, iy + 21.0 + 18.0 * n as f32, 12.0, col(TEXT_DIM, 1.0), window, cx);
        }
        if explain {
            chip(Chip::Explain, "Explain this", ix, iy + 23.0 + 18.0 * info.lines.len() as f32, window, cx);
        }
    }
}

fn placed_of<'a>(placed: &'a [Placed], slot: &[u32], item: usize) -> Option<&'a Placed> {
    placed.get(*slot.get(item)? as usize)
}

fn size_of(w: f32, h: f32) -> gpui::Size<Pixels> {
    size(px(w), px(h))
}

fn bounds_of(r: &Rect) -> Bounds<Pixels> {
    Bounds { origin: point(px(r.x), px(r.y)), size: size_of(r.w, r.h) }
}

fn plain(window: &mut Window, x: f32, y: f32, w: f32, h: f32, color: Hsla) {
    window.paint_quad(quad(
        Bounds { origin: point(px(x), px(y)), size: size_of(w.max(0.0), h.max(0.0)) },
        px(w.min(h).max(0.0) / 2.0),
        color,
        px(0.0),
        gpui::transparent_black(),
        BorderStyle::Solid,
    ));
}

fn panel(window: &mut Window, x: f32, y: f32, w: f32, h: f32) {
    window.paint_quad(quad(
        Bounds { origin: point(px(x), px(y)), size: size_of(w, h) },
        px(8.0),
        col(PANEL, 0.95),
        px(1.0),
        col(BOX_BORDER, 0.9),
        BorderStyle::Solid,
    ));
}

/// Mixes two colours given as 0xRRGGBB.
fn blend(a: u32, b: u32, t: f32) -> u32 {
    let ch = |shift: u32| -> u32 {
        let (x, y) = (((a >> shift) & 0xff) as f32, ((b >> shift) & 0xff) as f32);
        (lerp(x, y, t.clamp(0.0, 1.0)).round() as u32) << shift
    };
    ch(16) | ch(8) | ch(0)
}

/// A curve from the side of `a` that faces `b` to the side of `b` that faces
/// `a`, and the direction it arrives in. Boxes one above the other are joined
/// top to bottom, boxes side by side are joined at their sides.
fn edge_curve(a: &Rect, b: &Rect) -> ([(f32, f32); 4], (f32, f32)) {
    let (acx, acy) = a.center();
    let (bcx, bcy) = b.center();
    let gap_x = (b.x - (a.x + a.w)).max(a.x - (b.x + b.w));
    let gap_y = (b.y - (a.y + a.h)).max(a.y - (b.y + b.h));
    if gap_y > 0.0 && gap_y >= gap_x * 0.4 {
        let dir = if bcy >= acy { 1.0 } else { -1.0 };
        // Leave and arrive a little towards the other box, so that lines
        // into one card fan out instead of stacking.
        let lean = ((bcx - acx) / (a.w + b.w)).clamp(-1.0, 1.0);
        let p0 = (acx + lean * a.w * 0.3, acy + dir * a.h / 2.0);
        let p3 = (bcx - lean * b.w * 0.3, bcy - dir * b.h / 2.0);
        let reach = ((p3.1 - p0.1).abs() * 0.5).max(a.h * 0.3);
        ([p0, (p0.0, p0.1 + dir * reach), (p3.0, p3.1 - dir * reach), p3], (0.0, dir))
    } else {
        let dir = if bcx >= acx { 1.0 } else { -1.0 };
        let p0 = (acx + dir * a.w / 2.0, acy);
        let p3 = (bcx - dir * b.w / 2.0, bcy);
        let reach = ((p3.0 - p0.0).abs() * 0.5).max(a.h * 0.6);
        ([p0, (p0.0 + dir * reach, p0.1), (p3.0 - dir * reach, p3.1), p3], (dir, 0.0))
    }
}

fn curve_bounds(c: &[(f32, f32); 4]) -> Rect {
    let x0 = c.iter().map(|p| p.0).fold(f32::MAX, f32::min);
    let x1 = c.iter().map(|p| p.0).fold(f32::MIN, f32::max);
    let y0 = c.iter().map(|p| p.1).fold(f32::MAX, f32::min);
    let y1 = c.iter().map(|p| p.1).fold(f32::MIN, f32::max);
    Rect { x: x0 - 2.0, y: y0 - 2.0, w: x1 - x0 + 4.0, h: y1 - y0 + 4.0 }
}

fn bezier(c: &[(f32, f32); 4], t: f32) -> (f32, f32) {
    let u = 1.0 - t;
    let (a, b, d, e) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
    (a * c[0].0 + b * c[1].0 + d * c[2].0 + e * c[3].0, a * c[0].1 + b * c[1].1 + d * c[2].1 + e * c[3].1)
}

/// A dependency drawn while nothing is lit.
struct RestingLine {
    curve: [(f32, f32); 4],
    heading: (f32, f32),
    alpha: f32,
    width: f32,
    /// It would pass behind a card, so it is left out.
    blocked: bool,
}

/// A connection of the lit item: a curve of four control points, or the
/// corners of a route round the cards in between.
struct LitLine {
    route: Vec<(f32, f32)>,
    heading: (f32, f32),
    alpha: f32,
    width: f32,
    routed: bool,
    /// From the lit item, as opposed to into it.
    outgoing: bool,
    /// Rests on matching names alone.
    guess: bool,
}

/// How many lit lines may need routing round cards before none are drawn.
const MAX_ROUTED: usize = 10;

/// A way from `a` to `b` that keeps to the gaps between cards: out of the
/// edge of `a` that faces `b`, along the gap beside `a`, along the gap in
/// front of `b`, and in. `scale` is how big a unit of the map is on screen.
fn detour(a: &Rect, b: &Rect, scale: f32) -> (Vec<(f32, f32)>, (f32, f32)) {
    let (acx, _) = a.center();
    let (bcx, _) = b.center();
    // Half the space between two rows, and how far in from a corner a line leaves.
    let (half_row, half_col, inset) = (11.0 * scale, 6.0 * scale, 16.0 * scale);
    let right = bcx >= acx;
    let side = |r: &Rect, towards: f32| towards.clamp(r.x + inset.min(r.w / 2.0), r.x + r.w - inset.min(r.w / 2.0));
    if b.y >= a.y + a.h || b.y + b.h <= a.y {
        // `b` is in a row below or above: down the gap beside `a`, then along the gap before `b`.
        let down = if b.y >= a.y + a.h { 1.0 } else { -1.0 };
        let (leave, arrive) = if down > 0.0 { (a.y + a.h, b.y) } else { (a.y, b.y + b.h) };
        let lane = if right { a.x + a.w + half_col } else { a.x - half_col };
        let (start, end) = (side(a, lane), side(b, lane));
        let (y1, y2) = (leave + down * half_row, arrive - down * half_row);
        (vec![(start, leave), (start, y1), (lane, y1), (lane, y2), (end, y2), (end, arrive)], (0.0, down))
    } else {
        // The same row: under both and up into `b`.
        let lane = (a.y + a.h).max(b.y + b.h) + half_row;
        let (start, end) = (side(a, bcx), side(b, acx));
        (vec![(start, a.y + a.h), (start, lane), (end, lane), (end, b.y + b.h)], (0.0, -1.0))
    }
}

/// How many cards a line runs over, not counting the two it joins.
fn crossings(way: &[(f32, f32)], curved: bool, cards: &[(usize, Rect)], ends: (usize, usize)) -> usize {
    let mut points: Vec<(f32, f32)> = Vec::new();
    if curved && way.len() == 4 {
        let c = [way[0], way[1], way[2], way[3]];
        points.extend((1..16).map(|k| bezier(&c, k as f32 / 16.0)));
    } else {
        for w in way.windows(2) {
            let steps = (((w[1].0 - w[0].0).hypot(w[1].1 - w[0].1) / 6.0).ceil() as usize).max(1);
            points.extend((0..=steps).map(|k| {
                let t = k as f32 / steps as f32;
                (lerp(w[0].0, w[1].0, t), lerp(w[0].1, w[1].1, t))
            }));
        }
    }
    cards.iter().filter(|(item, r)| *item != ends.0 && *item != ends.1 && points.iter().any(|p| r.contains(p.0, p.1))).count()
}

/// The way a flow's path takes from one stop to the next: straight across
/// if nothing is in the way, otherwise whichever way round runs over the
/// fewest cards. Returns the line, the direction it arrives in, and whether
/// its points are a curve's control points rather than corners.
fn path_between(a: &Rect, b: &Rect, scale: f32, cards: &[(usize, Rect)], ends: (usize, usize)) -> (Vec<(f32, f32)>, (f32, f32), bool) {
    let (curve, heading) = edge_curve(a, b);
    let direct = (curve.to_vec(), heading, true);
    if crossings(&direct.0, true, cards, ends) == 0 {
        return direct;
    }
    let (mut round, heading) = detour(a, b, scale);
    clear_lane(&mut round, a, b, cards, ends, 7.0 * scale);
    let mut ways = vec![(round.clone(), heading, round.len() == 4)];
    if round.len() == 6 {
        // Two shorter ways: across in the gap beside `a`, or in the gap before `b`.
        let (start, end) = (round[0], round[5]);
        let inset = |r: &Rect, x: f32| x.clamp(r.x + (14.0 * scale).min(r.w / 2.0), r.x + r.w - (14.0 * scale).min(r.w / 2.0));
        let (near, far) = (round[1].1, round[4].1);
        let over = inset(b, start.0);
        ways.push((vec![start, (start.0, near), (over, near), (over, end.1)], heading, false));
        let under = inset(a, end.0);
        ways.push((vec![(under, start.1), (under, far), (end.0, far), end], heading, false));
        ways.push((vec![start, (start.0, near), (end.0, near), end], heading, false));
        ways.push((vec![start, (start.0, far), (end.0, far), end], heading, false));
    }
    ways.push(direct);
    // The first of those that crosses the fewest cards.
    let mut best = 0;
    let mut least = usize::MAX;
    for (n, way) in ways.iter().enumerate() {
        let count = crossings(&way.0, way.2, cards, ends);
        if count < least {
            (best, least) = (n, count);
        }
    }
    ways.swap_remove(best)
}

/// Moves the upright part of a six-cornered route sideways, to the nearest
/// place where it runs past the cards instead of over them. A flow's path
/// joins boxes at different depths, where the gap beside one is not a gap
/// further down.
fn clear_lane(way: &mut [(f32, f32)], a: &Rect, b: &Rect, cards: &[(usize, Rect)], ends: (usize, usize), gap: f32) {
    if way.len() != 6 {
        return;
    }
    let (top, bottom) = (way[2].1.min(way[3].1), way[2].1.max(way[3].1));
    let beside: Vec<&Rect> =
        cards.iter().filter(|(item, r)| *item != ends.0 && *item != ends.1 && r.y < bottom && r.y + r.h > top).map(|(_, r)| r).collect();
    let clear = |x: f32| !beside.iter().any(|r| x > r.x - gap * 0.5 && x < r.x + r.w + gap * 0.5);
    let wanted = way[2].0;
    if clear(wanted) {
        return;
    }
    let lane = beside
        .iter()
        .flat_map(|r| [r.x - gap, r.x + r.w + gap])
        .filter(|&x| clear(x))
        .min_by(|p, q| (p - wanted).abs().total_cmp(&(q - wanted).abs()));
    let Some(lane) = lane else { return };
    let side = |r: &Rect| lane.clamp(r.x + (gap * 2.0).min(r.w / 2.0), r.x + r.w - (gap * 2.0).min(r.w / 2.0));
    (way[0].0, way[1].0) = (side(a), side(a));
    (way[2].0, way[3].0) = (lane, lane);
    (way[4].0, way[5].0) = (side(b), side(b));
}

/// Strokes a curve given as its four control points, or a route given as its
/// corners, which are rounded off.
fn stroke_route(window: &mut Window, points: &[(f32, f32)], width: f32, color: Hsla, dashed: bool) {
    stroke_line(window, points, width, color, dashed, points.len() == 4);
}

/// Strokes four control points as one curve, or any number of corners as a
/// route with the corners rounded off.
fn stroke_line(window: &mut Window, points: &[(f32, f32)], width: f32, color: Hsla, dashed: bool, curved: bool) {
    let at = |p: (f32, f32)| point(px(p.0), px(p.1));
    let mut path = PathBuilder::stroke(px(width));
    if dashed {
        path = path.dash_array(&[px(4.0), px(4.0)]);
    }
    path.move_to(at(points[0]));
    if curved && points.len() == 4 {
        path.cubic_bezier_to(at(points[3]), at(points[1]), at(points[2]));
    } else {
        for i in 1..points.len() - 1 {
            let (prev, here, next) = (points[i - 1], points[i], points[i + 1]);
            let (before, after) = ((here.0 - prev.0).hypot(here.1 - prev.1), (next.0 - here.0).hypot(next.1 - here.1));
            if before < 0.5 || after < 0.5 {
                continue;
            }
            let round = 7.0f32.min(before / 2.0).min(after / 2.0);
            let towards = |p: (f32, f32), len: f32| (here.0 + (p.0 - here.0) * round / len, here.1 + (p.1 - here.1) * round / len);
            path.line_to(at(towards(prev, before)));
            path.curve_to(at(towards(next, after)), at(here));
        }
        path.line_to(at(points[points.len() - 1]));
    }
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

fn arrow_head(window: &mut Window, tip: (f32, f32), heading: (f32, f32), len: f32, color: Hsla) {
    let (hx, hy) = heading;
    let back = (tip.0 - hx * len, tip.1 - hy * len);
    let half = len * 0.5;
    let mut path = PathBuilder::fill();
    path.move_to(point(px(tip.0), px(tip.1)));
    path.line_to(point(px(back.0 - hy * half), px(back.1 + hx * half)));
    path.line_to(point(px(back.0 + hy * half), px(back.1 - hx * half)));
    path.close();
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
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

// ---- the model ---------------------------------------------------------------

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
            self.ai = Some(Session::start(&engine.root, &engine.db, options).map_err(|e| format!("{e:#}"))?);
        }
        Ok(self.ai.as_ref().expect("just set"))
    }

    fn send(&mut self, ask: Ask) {
        let id = ask.id;
        match self.session() {
            Ok(session) => session.ask(ask),
            Err(why) => {
                self.chat.on_event(AiEvent::Failed { ask: id, why });
            }
        }
    }

    /// True if the session's token limit is used up, having said so in the chat.
    fn spent(&mut self) -> bool {
        if !self.chat.over_cap() {
            return false;
        }
        self.chat.set_open(true, self.now);
        self.chat.say("This session has used the tokens it was allowed. Raise the limit (token_cap in settings.json, or RECON_TOKEN_CAP) and start again to ask more.");
        true
    }

    /// Asks the model a question. False if it was not sent.
    pub fn ask(&mut self, question: &str) -> bool {
        let question = question.trim();
        if question.is_empty() || self.chat.busy() || self.scene.is_none() {
            return false;
        }
        self.now = Instant::now();
        self.chat.set_open(true, self.now);
        if self.spent() {
            return false;
        }
        let looking_at = self.looking_at();
        let id = self.chat.asked(question);
        self.send(Ask { id, kind: AskKind::Chat { question: question.to_string(), looking_at }, effort: None, allowance: self.chat.left() });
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
            && self.pointed.is_none()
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
        if let (Some(item), Some(scene)) = (self.selected, &self.scene) {
            let it = &scene.items[item];
            match it.kind {
                Kind::Sym(_) => out.push(format!("Selected on the map: {} {} ({}:{})", it.tag, it.title, it.key.split('#').next().unwrap_or(""), it.line)),
                Kind::More => {}
                _ => out.push(format!("Selected on the map: {}", it.key)),
            }
        }
        if let Some((title, place)) = self.drawer.reading() {
            match self.drawer.walk_at() {
                Some((_, _, from, to)) => out.push(format!("Code open: {title} ({place}), reading lines {from}-{to}")),
                None => out.push(format!("Code open: {title} ({place})")),
            }
        }
        out
    }

    /// Questions to start from, offered while nothing has been asked.
    fn suggestions(&self) -> Vec<SharedString> {
        let repo = &self.repo_name;
        let mut out: Vec<SharedString> = vec![format!("What are the main parts of {repo} and how do they fit together?").into()];
        if let Some(e) = self.guide.entries.iter().find(|e| e.kind != recon_core::project::EntryKind::Library) {
            out.push(format!("What happens when {} starts?", e.name).into());
        }
        out.push(format!("Where does {repo} touch files, the network or a database?").into());
        out
    }

    /// Takes what the model has sent since the last call. True if there was anything.
    fn drain_ai(&mut self) -> bool {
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
                AiEvent::Done { ask, text, stopped, .. } => {
                    if let Some(at) = self.walking.iter().position(|w| w.0 == *ask) {
                        let (_, key, (first, last)) = self.walking.remove(at);
                        let steps = if *stopped { Vec::new() } else { recon_ai::cards::parse_walk(text, first, last) };
                        let here = self.drawer.walk_key().is_some_and(|(k, _)| k == key);
                        if steps.is_empty() {
                            // What came back is in the chat, which is where to look.
                            if here {
                                self.drawer.walk_failed();
                            }
                            self.chat.set_open(true, self.now);
                        } else {
                            if here {
                                self.drawer.start_walk(steps.clone());
                            }
                            self.walks.insert(key, steps);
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
                AiEvent::Failed { ask, .. } => {
                    if let Some(at) = self.walking.iter().position(|w| w.0 == *ask) {
                        let (_, key, _) = self.walking.remove(at);
                        if self.drawer.walk_key().is_some_and(|(k, _)| k == key) {
                            self.drawer.walk_failed();
                        }
                        self.chat.set_open(true, self.now);
                    }
                    if let Some(at) = self.tours.iter().position(|t| t.0 == *ask) {
                        self.tours.remove(at);
                        // The narration is shown on the map; why there is none is said in the chat.
                        self.chat.set_open(true, self.now);
                    }
                }
                _ => {}
            }
            self.chat.on_event(event);
        }
        any
    }

    /// Asks what the selected item is for.
    pub fn explain(&mut self) {
        let Some(item) = self.selected else { return };
        let what = {
            let Some(scene) = &self.scene else { return };
            let it = &scene.items[item];
            match it.kind {
                Kind::Sym(_) => format!("{}:{}", it.key.split('#').next().unwrap_or(""), it.line),
                Kind::More => return,
                _ => it.key.clone(),
            }
        };
        let Some(place) = self.reader().and_then(|r| query::place(r, &what).ok()) else { return };
        self.now = Instant::now();
        self.chat.set_open(true, self.now);
        if self.spent() {
            return;
        }
        let title = if place.line > 0 { format!("{}  \u{b7}  {}:{}", place.name, place.path, place.line) } else { place.path.clone() };
        let id = self.chat.requested(&title);
        self.send(Ask { id, kind: AskKind::Card { place }, effort: None, allowance: self.chat.left() });
    }

    /// One of the guide's paths is on the map and has not been narrated or asked about.
    fn can_narrate(&self) -> bool {
        self.pointed.is_none()
            && self.play.as_ref().is_some_and(|p| !p.leaving)
            && self.guide.current_flow().is_some()
            && !self.narrations.contains_key(&self.flow_id)
            && !self.tours.iter().any(|t| t.1 == self.flow_id)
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
        let id = self.chat.requested(&format!("Tour  \u{b7}  {}  \u{2192}  {}", self.flow_title, self.flow_touch));
        self.tours.push((id, self.flow_id.clone(), flow.hops.len()));
        self.send(Ask { id, kind: AskKind::Tour { flow }, effort: None, allowance: self.chat.left() });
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
        let (Some(mut place), Some((key, range))) = (self.drawer.can_walk().cloned(), self.drawer.walk_key()) else { return };
        // The same function is reached from the map, from a path and from a
        // citation under slightly different titles. It is asked about under
        // the one name the index has for it, so it is only ever asked once.
        if place.sym.is_some()
            && let Some(found) = self.reader().and_then(|r| query::place(r, &format!("{}:{}", place.path, place.line)).ok())
            && found.sym == place.sym
        {
            place.name = found.name;
        }
        if let Some(steps) = self.walks.get(&key) {
            self.drawer.start_walk(steps.clone());
            return;
        }
        if self.spent() {
            return;
        }
        let title = if place.line > 0 { format!("{}:{}", place.path, place.line) } else { place.path.clone() };
        let id = self.chat.requested(&format!("Walkthrough  \u{b7}  {}  \u{b7}  {title}", place.name));
        self.walking.push((id, key, range));
        self.drawer.walk_asked();
        self.send(Ask { id, kind: AskKind::Walk { place }, effort: None, allowance: self.chat.left() });
    }

    /// Does what a click in the chat column asked for.
    pub fn chat_hit(&mut self, hit: Hit) {
        self.now = Instant::now();
        match hit {
            Hit::Cite { path, line } => self.go_cite(&path, line),
            Hit::Sent(msg) => self.inspect(msg),
            Hit::Map(msg) => self.map_answer(msg),
            Hit::Suggest(n) => {
                if let Some(question) = self.chat.suggestions.get(n).cloned() {
                    self.ask(&question);
                }
            }
            Hit::Input => self.chat.typing = true,
            Hit::Close => {
                self.chat.set_open(false, self.now);
                self.keep_stop_in_view();
            }
            Hit::Stop => self.stop_answer(),
            Hit::Fresh => {
                if let Some(ai) = &self.ai {
                    ai.forget();
                }
                self.chat.clear();
            }
        }
    }

    fn press_chip(&mut self, chip: Chip) {
        match chip {
            Chip::Ask => {
                self.chat.set_open(true, self.now);
                self.chat.typing = true;
            }
            Chip::Explain => self.explain(),
            Chip::Narrate => self.narrate(),
        }
    }

    /// What stands on the map for a place an answer cites.
    fn cited_item(&self, path: &str, _line: u32) -> Option<usize> {
        let scene = self.scene.as_ref()?;
        Some(scene.on_map(scene.file_item(path)?))
    }

    /// Selects a place on the map and brings it into view.
    fn show_place(&mut self, path: &str, sym: Option<i64>) -> Option<usize> {
        let scene = self.scene.as_mut()?;
        let file = scene.file_item(path)?;
        let target = sym.and_then(|s| scene.sym_item(file, s)).unwrap_or(file);
        let changed = scene.bring_out(target);
        let at = scene.on_map(target);
        if changed {
            self.relayout();
        }
        self.select(Some(at));
        let rect = self.scene.as_mut()?.place(When::Settled).iter().find(|p| p.item == at).map(|p| p.rect)?;
        self.show_rect(&rect, false);
        Some(at)
    }

    /// Follows a citation: opens the code it names with the line marked and,
    /// unless a path is being read, selects where it is on the map.
    pub fn go_cite(&mut self, path: &str, line: u32) {
        self.now = Instant::now();
        let what = if line > 0 { format!("{path}:{line}") } else { path.to_string() };
        let Some(place) = self.reader().and_then(|r| query::place(r, &what).ok()) else { return };
        if let Some(file) = place.file {
            let marks = if line > 0 { vec![line] } else { Vec::new() };
            let shown = self.shown(file, place.sym, place.name.clone(), what, "Cited in the answer".to_string(), marks, Vec::new());
            self.drawer.show(shown, self.now);
        }
        if self.play.as_ref().is_some_and(|p| !p.leaving) {
            self.keep_stop_in_view();
        } else {
            self.show_place(&place.path, place.sym);
        }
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
    /// become a path with numbered stops that plays like one of the guide's.
    pub fn point_at(&mut self, places: &[Place]) {
        self.now = Instant::now();
        let mut hops: Vec<query::Hop> = Vec::new();
        for p in places {
            let known = self.scene.as_ref().is_some_and(|s| s.file_item(&p.path).is_some());
            if !known || hops.last().is_some_and(|h| h.path == p.path && h.sym == p.sym) {
                continue;
            }
            hops.push(query::Hop { sym: p.sym, name: p.name.clone(), path: p.path.clone(), line: p.line, prov: 0, via_line: 0 });
        }
        match hops.as_slice() {
            [] => return,
            [one] => {
                let (path, sym) = (one.path.clone(), one.sym);
                self.close_flow();
                self.show_place(&path, sym);
                return;
            }
            _ => {}
        }
        self.close_flow();
        self.guesses = vec![false; hops.len()];
        self.pointed = Some(query::Flow { hops, boundaries: Vec::new(), name_matched: 0 });
        self.play = Some(Play::new(self.now));
        self.flow_title = "Pointed out in the answer".into();
        self.flow_touch = "".into();
        self.flow_id.clear();
        self.selected = None;
        self.relayout();
        self.frame_flow();
        self.relight();
        // Several places inside one closed box would be a path of one stop,
        // which shows nothing. The box is opened until they come apart.
        for _ in 0..4 {
            if self.play.as_ref().is_none_or(|p| p.stops.len() > 1) || self.deeper_stops().is_empty() {
                break;
            }
            self.deepen();
        }
        if self.drawer.reading().is_some() {
            self.show_code();
        }
    }

    /// Opens the drawer on exactly what was put in front of the model for one message.
    pub fn inspect(&mut self, msg: usize) {
        let Some(m) = self.chat.msgs.get(msg) else { return };
        let Some(sent) = &m.sent else { return };
        let chat = self.chat.width(self.whole.2, self.now).1;
        let full = crate::drawer::DRAWER_W.min((self.whole.2 - chat) * 0.46);
        let width = (((full - 100.0) / 7.3) as usize).max(28);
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
            exits: Vec::new(),
            aside: true,
            walk_of: None,
        };
        self.drawer.show(shown, Instant::now());
        self.keep_stop_in_view();
    }
}

impl EntityInputHandler for MapView {
    fn text_for_range(&mut self, range: Range<usize>, adjusted: &mut Option<Range<usize>>, _window: &mut Window, _cx: &mut Context<Self>) -> Option<String> {
        let input = &self.chat.input;
        let (start, end) = (input.from_utf16(range.start), input.from_utf16(range.end));
        *adjusted = Some(input.to_utf16(start)..input.to_utf16(end));
        Some(input.text[start..end].to_string())
    }

    fn selected_text_range(&mut self, _ignore_disabled: bool, _window: &mut Window, _cx: &mut Context<Self>) -> Option<UTF16Selection> {
        let at = self.chat.input.to_utf16(self.chat.input.cursor);
        Some(UTF16Selection { range: at..at, reversed: false })
    }

    fn marked_text_range(&self, _window: &mut Window, _cx: &mut Context<Self>) -> Option<Range<usize>> {
        let input = &self.chat.input;
        input.marked.as_ref().map(|m| input.to_utf16(m.start)..input.to_utf16(m.end))
    }

    fn unmark_text(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {
        self.chat.input.marked = None;
    }

    fn replace_text_in_range(&mut self, range: Option<Range<usize>>, text: &str, _window: &mut Window, cx: &mut Context<Self>) {
        if !self.chat.typing {
            return;
        }
        let input = &mut self.chat.input;
        let range = range.map(|r| input.from_utf16(r.start)..input.from_utf16(r.end));
        let text: String = text.chars().filter(|c| !c.is_control() || *c == '\n').collect();
        input.replace(range, &text);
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
        if !self.chat.typing {
            return;
        }
        let input = &mut self.chat.input;
        let range = range.map(|r| input.from_utf16(r.start)..input.from_utf16(r.end));
        input.replace(range, new_text);
        input.marked = (!new_text.is_empty()).then(|| input.cursor - new_text.len()..input.cursor);
        cx.notify();
    }

    fn bounds_for_range(&mut self, _range: Range<usize>, _element: Bounds<Pixels>, _window: &mut Window, _cx: &mut Context<Self>) -> Option<Bounds<Pixels>> {
        Some(bounds_of(&self.chat.input_rect))
    }

    fn character_index_for_point(&mut self, _point: gpui::Point<Pixels>, _window: &mut Window, _cx: &mut Context<Self>) -> Option<usize> {
        None
    }
}

impl Render for MapView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.tick(Instant::now()) {
            window.request_animation_frame();
        }
        div().size_full().track_focus(&self.focus).on_key_down(cx.listener(Self::on_key)).child(MapCanvas { view: cx.entity() })
    }
}

/// The custom element. It owns no state: it fills its parent, claims one
/// hitbox, registers the mouse listeners and asks [`MapView`] to paint.
pub struct MapCanvas {
    view: Entity<MapView>,
}

impl Element for MapCanvas {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.0).into();
        style.size.height = relative(1.0).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        window: &mut Window,
        _cx: &mut App,
    ) -> Hitbox {
        window.insert_hitbox(bounds, HitboxBehavior::Normal)
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        hitbox: &mut Hitbox,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.view.update(cx, |view, cx| view.paint(bounds, window, cx));
        // While the question box has the keyboard, typed text comes to it.
        let (typing, focus, input) = {
            let view = self.view.read(cx);
            (view.chat.typing, view.focus.clone(), view.chat.input_rect)
        };
        if typing {
            window.handle_input(&focus, ElementInputHandler::new(bounds_of(&input), self.view.clone()), cx);
        }

        macro_rules! listen {
            ($event:ty, $handler:ident, $needs_hover:expr) => {{
                let view = self.view.clone();
                let hitbox = hitbox.clone();
                window.on_mouse_event(move |event: &$event, phase, window, cx| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    if $needs_hover && !hitbox.is_hovered(window) {
                        return;
                    }
                    view.update(cx, |view, cx| {
                        view.$handler(event);
                        cx.notify();
                    });
                });
            }};
        }
        listen!(MouseDownEvent, mouse_down, true);
        listen!(MouseMoveEvent, mouse_move, false);
        listen!(MouseUpEvent, mouse_up, false);
        listen!(ScrollEvent, scroll, true);
        listen!(PinchEvent, pinch, true);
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

/// Camera limits, for scripts.
pub const ZOOM_RANGE: (f32, f32) = (MIN_ZOOM, MAX_ZOOM);
