//! The map window: its state and the one custom element that draws it. GPUI
//! has no transform for a subtree, so every position, size and font size goes
//! through the camera by hand.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    App, BorderStyle, Bounds, ContentMask, Context, DispatchPhase, Element, ElementId, Entity, FocusHandle, Font,
    FontWeight, GlobalElementId, Hitbox, HitboxBehavior, Hsla, InspectorElementId, IntoElement, KeyDownEvent,
    LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PathBuilder, PinchEvent, Pixels, Render,
    ScrollEvent, SharedString, Style, TextAlign, TextRun, Window, div, font, point, prelude::*, px, quad, relative,
    rgb, size,
};
use recon_core::atlas::{self, Atlas};
use recon_core::index::Stage;
use recon_core::store::Store;

use crate::engine::{Engine, Event};
use crate::geom::{Camera, Flight, MAX_ZOOM, MIN_ZOOM, Rect, Tween, ease, lerp};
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
const UI_FONT: &str = ".SystemUIFont";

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

    font: Font,
    font_strong: Font,

    pub camera: Camera,
    pub flight: Option<Flight>,
    fitted: bool,
    /// Canvas bounds on screen: x, y, width, height.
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

    pub stats: Stats,
    pub script: Option<Script>,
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
        let mut strong = font(UI_FONT);
        strong.weight = FontWeight::MEDIUM;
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
            font: font(UI_FONT),
            font_strong: strong,
            camera: Camera { cx: 0.0, cy: 0.0, zoom: 1.0 },
            flight: None,
            fitted: false,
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
        match Engine::start(root, db) {
            Ok(engine) => {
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

    // ---- the index ---------------------------------------------------------------

    /// Runs a few times a second: takes what the index thread has sent, saves
    /// the map if it changed and moves a script along. Returns a picture to take.
    fn poll(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<After> {
        let events = self.engine.as_ref().map(|e| e.poll()).unwrap_or_default();
        for event in events {
            match event {
                Event::Map(atlas) => self.install(atlas),
                Event::Indexed => self.indexed_once = true,
                Event::Failed(why) => self.error = Some(why.into()),
            }
            cx.notify();
        }
        if self.stage() != Stage::Idle {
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
        let key_of = |i: Option<usize>| i.and_then(|i| self.scene.as_ref().map(|s| s.items[i].key.clone()));
        let (selected, hover) = (key_of(self.selected), key_of(self.hover));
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
        self.relight();
        self.relayout();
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
        self.now = Instant::now();
        match event.keystroke.key.as_str() {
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
            "escape" => {
                self.selected = None;
                self.relight();
            }
            _ => return,
        }
        cx.notify();
    }

    fn mouse_down(&mut self, event: &MouseDownEvent) {
        if event.button != MouseButton::Left {
            return;
        }
        self.flight = None;
        self.anchor = None;
        self.drag = Some(Drag { last: (event.position.x.into(), event.position.y.into()), moved: 0.0 });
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
            let hover = self.hit(pos.0, pos.1).map(|h| h.0);
            self.set_hover(hover);
        }
    }

    fn mouse_up(&mut self, event: &MouseUpEvent) {
        if event.button != MouseButton::Left {
            return;
        }
        let Some(drag) = self.drag.take() else { return };
        if drag.moved >= 4.0 {
            return;
        }
        self.now = Instant::now();
        let hit = self.hit(event.position.x.into(), event.position.y.into());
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
    }

    fn scroll(&mut self, event: &ScrollEvent) {
        let delta = event.delta.pixel_delta(px(16.0));
        let (dx, dy): (f32, f32) = (delta.x.into(), delta.y.into());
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

    // ---- per-frame update --------------------------------------------------------

    /// Advances every animation to `now`. Returns whether another frame is needed.
    fn tick(&mut self, now: Instant) -> bool {
        self.now = now;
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
        TextRun {
            len,
            font: if strong { self.font_strong.clone() } else { self.font.clone() },
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        }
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

    fn ui_text(&self, text: &SharedString, strong: bool, x: f32, y: f32, size: f32, color: Hsla, window: &mut Window, cx: &mut App) -> f32 {
        let run = self.run(text.len(), strong, color);
        let line = window.text_system().shape_line(text.clone(), px(size), &[run], None);
        let width: f32 = line.width.into();
        let _ = line.paint(point(px(x), px(y)), px(size * 1.4), TextAlign::Left, None, window, cx);
        width
    }

    fn ui_width(&self, text: &SharedString, strong: bool, size: f32, window: &mut Window) -> f32 {
        let run = self.run(text.len(), strong, gpui::black());
        window.text_system().shape_line(text.clone(), px(size), &[run], None).width.into()
    }

    fn paint(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let started = Instant::now();
        let interval = self.stats.last_start.map(|last| started.duration_since(last).as_secs_f32() * 1000.0);
        self.stats.last_start = Some(started);

        self.view = (bounds.origin.x.into(), bounds.origin.y.into(), bounds.size.width.into(), bounds.size.height.into());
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
        let lit_mix = self.lit_mix.value(now);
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
        let fade = |item: usize| -> f32 {
            let tests = if scene.items[item].tests { 0.62 } else { 1.0 };
            let dim = if lit.is_none() || near[item] { 1.0 } else { lerp(1.0, 0.32, lit_mix) };
            tests * dim
        };

        self.stats.items_drawn = draws.len();
        self.stats.edges_drawn = 0;
        self.stats.labels_drawn = 0;
        let mut labels_drawn = 0;
        let mut edges_drawn = 0;
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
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
                    let color = col(EDGE, 0.26 * line.alpha * lerp(1.0, 0.3, lit_mix));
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
                    let border = if selected {
                        col(ACCENT, alpha)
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
                        px(if selected { 1.5 } else { 1.0 }),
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
            window.paint_layer(|window| self.paint_chrome(window, cx));
        });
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
            centred("Choose a folder to map".into(), true, vcy - 12.0, 17.0, col(TEXT, 0.9), window, cx);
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

    /// What sits over the map: the repository's name and state, and what the
    /// pointer is on.
    fn paint_chrome(&self, window: &mut Window, cx: &mut App) {
        let (x, y) = (self.view.0 + 18.0, self.view.1 + 14.0);
        let state: SharedString = if let Some(error) = &self.error {
            error.clone()
        } else {
            let engine = self.engine.as_ref();
            let count = |f: fn(&recon_core::index::Progress) -> usize| engine.map(|e| f(&e.progress)).unwrap_or(0);
            match self.stage() {
                Stage::Scanning => "Checking for changes".into(),
                Stage::Parsing => format!(
                    "Reading {} of {} files",
                    compact(count(|p| p.done.load(std::sync::atomic::Ordering::Relaxed)) as u64),
                    compact(count(|p| p.total.load(std::sync::atomic::Ordering::Relaxed)) as u64)
                )
                .into(),
                Stage::Resolving => "Working out what uses what".into(),
                Stage::Finishing => "Finishing".into(),
                Stage::Idle if self.indexed_once => "Up to date".into(),
                Stage::Idle => "".into(),
            }
        };
        let counts: SharedString =
            format!("{} files  \u{b7}  {} lines", compact(self.totals.0 as u64), compact(self.totals.1)).into();
        let name_w = self.ui_width(&self.repo_name, true, 14.0, window);
        let counts_w = self.ui_width(&counts, false, 12.0, window);
        let state_w = if state.is_empty() { 0.0 } else { self.ui_width(&state, false, 12.0, window) + 22.0 };
        panel(window, x - 10.0, y - 6.0, name_w + counts_w + state_w + 34.0, 32.0);
        self.ui_text(&self.repo_name, true, x, y, 14.0, col(TEXT, 0.95), window, cx);
        self.ui_text(&counts, false, x + name_w + 14.0, y + 1.5, 12.0, col(TEXT_DIM, 1.0), window, cx);
        if !state.is_empty() {
            let busy = self.stage() != Stage::Idle || self.error.is_some();
            let color = if busy { col(ACCENT, 0.95) } else { col(TEXT_FAINT, 1.0) };
            self.ui_text(&state, false, x + name_w + counts_w + 36.0, y + 1.5, 12.0, color, window, cx);
        }

        let hint: SharedString = "Click a box to open it  \u{b7}  drag or scroll to move  \u{b7}  pinch to zoom  \u{b7}  0 shows everything".into();
        let hint_w = self.ui_width(&hint, false, 11.0, window);
        let (hx, hy) = (self.view.0 + self.view.2 - hint_w - 18.0, self.view.1 + self.view.3 - 30.0);
        panel(window, hx - 10.0, hy - 6.0, hint_w + 20.0, 27.0);
        self.ui_text(&hint, false, hx, hy, 11.0, col(TEXT_FAINT, 1.0), window, cx);

        let Some(info) = &self.info else { return };
        let mut widest = self.ui_width(&info.title, true, 13.0, window);
        for line in &info.lines {
            widest = widest.max(self.ui_width(line, false, 12.0, window));
        }
        let widest = widest.min(self.view.2 - 80.0);
        let height = 20.0 + 18.0 * info.lines.len() as f32 + 16.0;
        let (ix, iy) = (self.view.0 + 18.0, self.view.1 + self.view.3 - height - 14.0);
        panel(window, ix - 10.0, iy - 8.0, widest + 24.0, height);
        self.ui_text(&info.title, true, ix, iy, 13.0, col(TEXT, 0.95), window, cx);
        for (n, line) in info.lines.iter().enumerate() {
            self.ui_text(line, false, ix, iy + 21.0 + 18.0 * n as f32, 12.0, col(TEXT_DIM, 1.0), window, cx);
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

/// Strokes a curve given as its four control points, or a route given as its
/// corners, which are rounded off.
fn stroke_route(window: &mut Window, points: &[(f32, f32)], width: f32, color: Hsla, dashed: bool) {
    let at = |p: (f32, f32)| point(px(p.0), px(p.1));
    let mut path = PathBuilder::stroke(px(width));
    if dashed {
        path = path.dash_array(&[px(4.0), px(4.0)]);
    }
    path.move_to(at(points[0]));
    if points.len() == 4 {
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

/// Camera limits, for scripts.
pub const ZOOM_RANGE: (f32, f32) = (MIN_ZOOM, MAX_ZOOM);
