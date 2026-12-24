//! The spike's state and the one custom element that draws it. GPUI has no transform
//! for a subtree, so every position, size and font size goes through the camera by hand.

use std::collections::VecDeque;
use std::io::Write as _;
use std::time::{Duration, Instant};

use gpui::{
    App, BorderStyle, Bounds, ContentMask, Context, DispatchPhase, Element, ElementId, Entity,
    FillOptions, FillRule, FocusHandle, Font, FontId, GlobalElementId, GlyphId, Hitbox,
    HitboxBehavior, Hsla, InspectorElementId, IntoElement, KeyDownEvent, LayoutId, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, PathBuilder, PathStyle, PinchEvent, Pixels,
    Render, ScrollEvent, SharedString, Style, TextAlign, TextRun, Window, div, font, point,
    prelude::*, px, quad, relative, rgb, size,
};

use crate::outline::{FONT_FAMILY, OutlineFonts, Seg};
use crate::scene::{
    Camera, Flight, GROUP_PAD, GROUP_TITLE_SIZE, Rect, SUBTITLE_SIZE, Scene, TITLE_SIZE, Tween,
    lerp,
};

const MOTION: Duration = Duration::from_millis(400);
const SETTLE_AFTER: Duration = Duration::from_millis(120);
const SETTLE_FADE: Duration = Duration::from_millis(180);
const LINE_HEIGHT: f32 = 1.25;
/// Below this on-screen font size every strategy draws a bar: the text is unreadable.
const MIN_TEXT_PX: f32 = 3.5;
const SNAP_STEPS: [f32; 24] = [
    4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0, 11.0, 12.0, 13.0, 14.0, 16.0, 18.0, 20.0, 22.0, 24.0,
    28.0, 32.0, 36.0, 40.0, 48.0, 56.0, 64.0, 80.0,
];

const BG: u32 = 0x14161a;
const GROUP_FILL: u32 = 0x1a1d23;
const GROUP_BORDER: u32 = 0x2b303a;
const NODE_FILL: u32 = 0x232831;
const NODE_BORDER: u32 = 0x363d4a;
const TEXT: u32 = 0xe6e9ef;
const TEXT_DIM: u32 = 0x8f98a8;
const ACCENT: u32 = 0x6ea8fe;
const EDGE: u32 = 0x9aa4b5;

fn col(hex: u32, alpha: f32) -> Hsla {
    let mut color: Hsla = rgb(hex).into();
    color.a = alpha;
    color
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextMode {
    /// (a) Shape and rasterise at the exact font size every frame.
    Exact,
    /// (b) Font size snapped down to a fixed list of steps.
    Snapped,
    /// (c) Bars while the zoom is changing, exact text once it settles.
    Bars,
    /// (d) Glyph outlines filled as vector paths.
    Outline,
    /// (e) Shaped once, then each glyph placed by hand at the exact size.
    Glyphs,
}

impl TextMode {
    const ALL: [TextMode; 5] = [
        TextMode::Exact,
        TextMode::Snapped,
        TextMode::Bars,
        TextMode::Outline,
        TextMode::Glyphs,
    ];
    fn name(self) -> &'static str {
        match self {
            TextMode::Exact => "exact",
            TextMode::Snapped => "snapped",
            TextMode::Bars => "bars",
            TextMode::Outline => "outline",
            TextMode::Glyphs => "glyphs",
        }
    }
}

/// A label shaped once at 1 em, for [`TextMode::Glyphs`].
struct GlyphRun {
    glyphs: Vec<(FontId, GlyphId, f32)>,
    ascent: f32,
    descent: f32,
}

/// A steady scripted zoom in and back out, standing in for a long pinch.
struct Sweep {
    start: Instant,
    dur: Duration,
    base: Camera,
    ratio: f32,
}

struct Tour {
    stops: Vec<usize>,
    next: usize,
    dwell_until: Option<Instant>,
}

struct Drag {
    last: (f32, f32),
    moved: f32,
}

#[derive(Clone, Copy)]
enum Act {
    Mode(TextMode),
    Begin(&'static str),
    End,
    Sweep,
    Tour,
    Pan,
    Toggle(usize),
    Fit,
    Quit,
}

struct Autopilot {
    script: Vec<(u64, Act)>,
    step: usize,
    next_at: Instant,
}

#[derive(Default)]
struct Stats {
    /// (frame start, interval since the previous frame in ms, paint time in ms)
    frames: VecDeque<(Instant, f32, f32)>,
    last_start: Option<Instant>,
    phase: Option<(TextMode, &'static str, Vec<(f32, f32)>)>,
    /// Frames of the current phase painted while the window was the active one.
    phase_active: usize,
    nodes_drawn: usize,
    edges_drawn: usize,
    labels_drawn: usize,
    title_px: f32,
    prev_paint_ms: f32,
}

pub struct Spike {
    focus: FocusHandle,
    scene: Scene,
    fonts: OutlineFonts,
    label_text: Vec<SharedString>,
    /// Label widths in em units, measured from the outline font.
    label_width: Vec<f32>,
    glyph_runs: Vec<Option<GlyphRun>>,
    font_regular: Font,
    font_bold: Font,

    camera: Camera,
    flight: Option<Flight>,
    sweep: Option<Sweep>,
    tour: Option<Tour>,
    fitted: bool,
    /// Canvas bounds on screen: x, y, width, height.
    view: (f32, f32, f32, f32),
    now: Instant,

    selected: Option<usize>,
    hover: Option<usize>,
    /// The node whose edges are lit; kept after hover ends so the fade-out has a subject.
    lit: Option<usize>,
    lit_mix: Tween,
    mouse: (f32, f32),
    drag: Option<Drag>,
    node_world: Vec<Rect>,
    node_alpha: Vec<f32>,
    group_world: Vec<Rect>,

    text_mode: TextMode,
    batch_edges: bool,
    /// Group primitives with `Window::paint_layer`; off shows what it costs to skip it.
    layered: bool,
    log_hitches: bool,
    prev_scale: f32,
    last_scale_change: Instant,
    moving: bool,
    /// 0 = bars, 1 = text, for [`TextMode::Bars`].
    settle: Tween,

    stats: Stats,
    hud: Vec<SharedString>,
    hud_at: Instant,
    auto: Option<Autopilot>,
    log: Option<std::fs::File>,
}

impl Spike {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let scene = Scene::fake();
        let mut fonts = OutlineFonts::load().expect("load the outline font");
        let label_width = scene
            .labels
            .iter()
            .map(|l| fonts.face(l.bold).measure(&l.text))
            .collect();
        let label_text = scene
            .labels
            .iter()
            .map(|l| SharedString::from(l.text.clone()))
            .collect();
        let now = Instant::now();
        let auto = std::env::var("SPIKE_AUTOPILOT").ok().map(|kind| Autopilot {
            script: autopilot_script(&kind),
            step: 0,
            next_at: now + Duration::from_millis(1500),
        });
        let log = std::env::var("SPIKE_LOG").ok().and_then(|path| {
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .ok()
        });
        let node_count = scene.nodes.len();
        let label_count = scene.labels.len();
        Self {
            focus,
            fonts,
            label_text,
            label_width,
            glyph_runs: (0..label_count).map(|_| None).collect(),
            font_regular: font(FONT_FAMILY),
            font_bold: font(FONT_FAMILY).bold(),
            camera: Camera {
                cx: 0.0,
                cy: 0.0,
                zoom: 1.0,
            },
            flight: None,
            sweep: None,
            tour: None,
            fitted: false,
            view: (0.0, 0.0, 1.0, 1.0),
            now,
            selected: None,
            hover: None,
            lit: None,
            lit_mix: Tween::fixed(0.0),
            mouse: (0.0, 0.0),
            drag: None,
            node_world: vec![
                Rect {
                    x: 0.0,
                    y: 0.0,
                    w: 0.0,
                    h: 0.0
                };
                node_count
            ],
            node_alpha: vec![0.0; node_count],
            group_world: Vec::new(),
            text_mode: TextMode::Exact,
            batch_edges: std::env::var("SPIKE_BATCH_EDGES").is_ok(),
            layered: std::env::var("SPIKE_NO_LAYERS").is_err(),
            log_hitches: std::env::var("SPIKE_HITCH").is_ok(),
            prev_scale: 1.0,
            last_scale_change: now - Duration::from_secs(1),
            moving: false,
            settle: Tween::fixed(1.0),
            stats: Stats::default(),
            hud: Vec::new(),
            hud_at: now - Duration::from_secs(1),
            auto,
            log,
            scene,
        }
    }

    fn view_center(&self) -> (f32, f32) {
        (
            self.view.0 + self.view.2 / 2.0,
            self.view.1 + self.view.3 / 2.0,
        )
    }

    fn fit_camera(&self) -> Camera {
        let bounds = self.scene.bounds(self.now);
        let zoom = ((self.view.2 - 80.0) / bounds.w).min((self.view.3 - 150.0) / bounds.h);
        let (cx, cy) = bounds.center();
        Camera {
            cx,
            cy: cy - 25.0 / zoom,
            zoom: zoom.max(0.05),
        }
    }

    fn stop_motion(&mut self) {
        self.flight = None;
        self.sweep = None;
        self.tour = None;
    }

    fn fly_to(&mut self, to: Camera, dur: Duration) {
        let from = self.camera;
        let dist = (to.cx - from.cx).hypot(to.cy - from.cy) * from.zoom.min(to.zoom);
        let arc = (dist / (self.view.2 * 4.0)).clamp(0.0, 0.45);
        self.sweep = None;
        self.flight = Some(Flight {
            from,
            to,
            start: self.now,
            dur,
            arc,
        });
    }

    fn fly_to_node(&mut self, n: usize, dur: Duration) {
        let layout = self.scene.layout(self.now);
        let group = &layout[self.scene.nodes[n].group];
        // Aim at where the node sits when its group is open.
        let (gx, gy) = group.0.center();
        let slot = self.scene.nodes[n].slot;
        self.fly_to(
            Camera {
                cx: gx + slot.0,
                cy: gy + slot.1,
                zoom: 1.6,
            },
            dur,
        );
    }

    fn start_sweep(&mut self, dur: Duration) {
        self.stop_motion();
        let n = self.selected.unwrap_or(self.scene.groups[5].nodes.start + 4);
        let (cx, cy) = self.node_world[n].center();
        let zoom = self.fit_camera().zoom;
        self.sweep = Some(Sweep {
            start: self.now,
            dur,
            base: Camera { cx, cy, zoom },
            ratio: 5.0,
        });
    }

    fn start_tour(&mut self) {
        self.stop_motion();
        let stops = [0usize, 6, 3, 9, 10]
            .iter()
            .map(|&g| self.scene.groups[g].nodes.start + 2 + g % 5)
            .collect();
        self.tour = Some(Tour {
            stops,
            next: 0,
            dwell_until: None,
        });
    }

    fn toggle_group_under_cursor(&mut self) {
        let (vcx, vcy) = self.view_center();
        let (wx, wy) = self.camera.to_world(self.mouse.0, self.mouse.1, vcx, vcy);
        let group = self
            .group_world
            .iter()
            .position(|r| r.contains(wx, wy))
            .or(self.selected.map(|n| self.scene.nodes[n].group))
            .unwrap_or_else(|| {
                let mut best = (0, f32::MAX);
                for (g, rect) in self.group_world.iter().enumerate() {
                    let (x, y) = rect.center();
                    let d = (x - self.camera.cx).hypot(y - self.camera.cy);
                    if d < best.1 {
                        best = (g, d);
                    }
                }
                best.0
            });
        self.scene.toggle_group(group, self.now, MOTION);
    }

    fn hit_node(&self, sx: f32, sy: f32) -> Option<usize> {
        let (vcx, vcy) = self.view_center();
        let (wx, wy) = self.camera.to_world(sx, sy, vcx, vcy);
        (0..self.node_world.len())
            .find(|&n| self.node_alpha[n] > 0.5 && self.node_world[n].contains(wx, wy))
    }

    fn set_hover(&mut self, hover: Option<usize>) {
        if hover == self.hover {
            return;
        }
        self.hover = hover;
        let now = Instant::now();
        match hover {
            Some(n) => {
                self.lit = Some(n);
                self.lit_mix.retarget(1.0, Duration::from_millis(300), now);
            }
            None => self.lit_mix.retarget(0.0, Duration::from_millis(300), now),
        }
    }

    // ---- input ---------------------------------------------------------------------

    fn on_key(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        self.now = Instant::now();
        match event.keystroke.key.as_str() {
            "1" => self.text_mode = TextMode::Exact,
            "2" => self.text_mode = TextMode::Snapped,
            "3" => self.text_mode = TextMode::Bars,
            "4" => self.text_mode = TextMode::Outline,
            "5" => self.text_mode = TextMode::Glyphs,
            "f" => {
                if let Some(n) = self.selected {
                    self.tour = None;
                    self.fly_to_node(n, MOTION);
                }
            }
            "e" => self.toggle_group_under_cursor(),
            "t" => self.start_tour(),
            "z" => self.start_sweep(Duration::from_secs(4)),
            "0" => {
                self.stop_motion();
                self.fly_to(self.fit_camera(), MOTION);
            }
            "b" => self.batch_edges = !self.batch_edges,
            "l" => self.layered = !self.layered,
            // For stills: hold on one node, nudge the zoom by 0.6 %, or sweep slowly.
            "h" | "[" | "]" | "up" | "down" => {
                self.stop_motion();
                let n = self.scene.groups[5].nodes.start + 4;
                let (cx, cy) = self.node_world[n].center();
                let zoom = match event.keystroke.key.as_str() {
                    "h" => 1.31,
                    "]" | "up" => self.camera.zoom * 1.006,
                    _ => self.camera.zoom / 1.006,
                };
                self.camera = Camera { cx, cy, zoom };
            }
            "x" => self.start_sweep(Duration::from_secs(12)),
            _ => return,
        }
        self.hud_at = self.now - Duration::from_secs(1);
        cx.notify();
    }

    fn mouse_down(&mut self, event: &MouseDownEvent) {
        if event.button != MouseButton::Left {
            return;
        }
        self.stop_motion();
        self.drag = Some(Drag {
            last: (event.position.x.into(), event.position.y.into()),
            moved: 0.0,
        });
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent) {
        let pos: (f32, f32) = (event.position.x.into(), event.position.y.into());
        self.mouse = pos;
        if let Some(drag) = &mut self.drag {
            if event.pressed_button == Some(MouseButton::Left) {
                let (dx, dy) = (pos.0 - drag.last.0, pos.1 - drag.last.1);
                drag.last = pos;
                drag.moved += dx.abs() + dy.abs();
                self.camera.cx -= dx / self.camera.zoom;
                self.camera.cy -= dy / self.camera.zoom;
                return;
            }
            self.drag = None;
        }
        let hover = self.hit_node(pos.0, pos.1);
        self.set_hover(hover);
    }

    fn mouse_up(&mut self, event: &MouseUpEvent) {
        if event.button != MouseButton::Left {
            return;
        }
        if let Some(drag) = self.drag.take()
            && drag.moved < 4.0
        {
            self.selected = self.hit_node(event.position.x.into(), event.position.y.into());
        }
    }

    fn zoom_at(&mut self, factor: f32, position: gpui::Point<Pixels>) {
        self.stop_motion();
        let (vcx, vcy) = self.view_center();
        self.camera
            .zoom_about(factor, position.x.into(), position.y.into(), vcx, vcy);
    }

    fn scroll(&mut self, event: &ScrollEvent) {
        let precise = event.delta.precise();
        let dy: f32 = event.delta.pixel_delta(px(16.0)).y.into();
        if precise {
            self.zoom_at((dy * 0.006).exp(), event.position);
        } else {
            // A wheel notch is a jump, so ease to it instead of snapping.
            let (vcx, vcy) = self.view_center();
            let mut to = self.flight.map(|f| f.to).unwrap_or(self.camera);
            to.zoom_about(
                (dy * 0.012).exp(),
                event.position.x.into(),
                event.position.y.into(),
                vcx,
                vcy,
            );
            self.tour = None;
            self.now = Instant::now();
            self.flight = Some(Flight {
                from: self.camera,
                to,
                start: self.now,
                dur: Duration::from_millis(150),
                arc: 0.0,
            });
        }
    }

    fn pinch(&mut self, event: &PinchEvent) {
        self.zoom_at(1.0 + event.delta, event.position);
    }

    // ---- per-frame update ----------------------------------------------------------

    /// Advance every animation to `now`. Returns whether another frame is needed.
    fn tick(&mut self, now: Instant, cx: &mut Context<Self>) -> bool {
        self.now = now;
        self.run_autopilot(cx);

        if let Some(sweep) = &self.sweep {
            let t = now.saturating_duration_since(sweep.start).as_secs_f32()
                / sweep.dur.as_secs_f32();
            let tri = 1.0 - (2.0 * t.min(1.0) - 1.0).abs();
            self.camera = Camera {
                zoom: sweep.base.zoom * (sweep.ratio.ln() * tri).exp(),
                ..sweep.base
            };
            if t >= 1.0 {
                self.sweep = None;
            }
        }
        if let Some(flight) = &self.flight {
            let (camera, done) = flight.at(now);
            self.camera = camera;
            if done {
                self.flight = None;
            }
        }
        if self.flight.is_none()
            && let Some(tour) = &mut self.tour
        {
            match tour.dwell_until {
                Some(until) if now < until => {}
                _ if tour.next >= tour.stops.len() => self.tour = None,
                Some(_) | None if tour.dwell_until.is_none() && tour.next > 0 => {
                    // Just landed: rest on the stop before the next hop.
                    tour.dwell_until = Some(now + Duration::from_millis(350));
                }
                _ => {
                    let n = tour.stops[tour.next];
                    tour.next += 1;
                    tour.dwell_until = None;
                    self.selected = Some(n);
                    self.fly_to_node(n, Duration::from_millis(450));
                }
            }
        }

        // Text size changes when the zoom changes or a group is opening; a pure pan
        // keeps every glyph the same size, so it does not count as moving.
        let layout_moving = self.scene.layout_animating(now);
        if self.camera.zoom != self.prev_scale || layout_moving {
            self.prev_scale = self.camera.zoom;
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
            || self.sweep.is_some()
            || self.tour.is_some()
            || layout_moving
            || moving
            || self.settle.active(now)
            || self.lit_mix.active(now)
            || self.auto.is_some()
    }

    fn run_autopilot(&mut self, cx: &mut Context<Self>) {
        loop {
            let Some(auto) = &mut self.auto else { return };
            if self.now < auto.next_at {
                return;
            }
            let Some(&(_, act)) = auto.script.get(auto.step) else {
                self.auto = None;
                return;
            };
            auto.step += 1;
            let wait = auto.script.get(auto.step).map(|s| s.0).unwrap_or(0);
            auto.next_at = self.now + Duration::from_millis(wait);
            match act {
                Act::Mode(mode) => self.text_mode = mode,
                Act::Begin(name) => {
                    self.stats.phase = Some((self.text_mode, name, Vec::new()));
                    self.stats.phase_active = 0;
                }
                Act::End => self.end_phase(),
                Act::Sweep => self.start_sweep(Duration::from_secs(4)),
                Act::Tour => self.start_tour(),
                Act::Pan => {
                    self.stop_motion();
                    let bounds = self.scene.bounds(self.now);
                    let (_, cy) = bounds.center();
                    self.camera = Camera {
                        cx: bounds.x + bounds.w * 0.2,
                        cy,
                        zoom: 1.0,
                    };
                    self.flight = Some(Flight {
                        from: self.camera,
                        to: Camera {
                            cx: bounds.x + bounds.w * 0.8,
                            cy: cy + 80.0,
                            zoom: 1.0,
                        },
                        start: self.now,
                        dur: Duration::from_millis(2000),
                        arc: 0.0,
                    });
                }
                Act::Toggle(g) => self.scene.toggle_group(g, self.now, MOTION),
                Act::Fit => {
                    self.stop_motion();
                    self.camera = self.fit_camera();
                }
                Act::Quit => cx.quit(),
            }
        }
    }

    fn end_phase(&mut self) {
        let Some((mode, name, mut frames)) = self.stats.phase.take() else {
            return;
        };
        if frames.is_empty() {
            return;
        }
        let n = frames.len();
        let avg = |f: &dyn Fn(&(f32, f32)) -> f32| frames.iter().map(f).sum::<f32>() / n as f32;
        let (interval_avg, paint_avg) = (avg(&|f| f.0), avg(&|f| f.1));
        let over_20 = frames.iter().filter(|f| f.0 > 20.0).count();
        frames.sort_by(|a, b| a.0.total_cmp(&b.0));
        let (interval_p95, interval_worst) = (frames[(n * 95 / 100).min(n - 1)].0, frames[n - 1].0);
        frames.sort_by(|a, b| a.1.total_cmp(&b.1));
        let (paint_p95, paint_worst) = (frames[(n * 95 / 100).min(n - 1)].1, frames[n - 1].1);
        let line = format!(
            "mode={:<8} phase={:<7} frames={n:<4} interval_ms avg={interval_avg:.2} p95={interval_p95:.2} worst={interval_worst:.2} over20={over_20} | paint_ms avg={paint_avg:.2} p95={paint_p95:.2} worst={paint_worst:.2} | window_active={}/{n}",
            mode.name(),
            name,
            self.stats.phase_active,
        );
        eprintln!("{line}");
        if let Some(log) = &mut self.log {
            let _ = writeln!(log, "{line}");
        }
    }

    // ---- painting ------------------------------------------------------------------

    fn paint(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let started = Instant::now();
        let interval = self
            .stats
            .last_start
            .map(|last| started.duration_since(last).as_secs_f32() * 1000.0);
        self.stats.last_start = Some(started);

        self.view = (
            bounds.origin.x.into(),
            bounds.origin.y.into(),
            bounds.size.width.into(),
            bounds.size.height.into(),
        );
        if !self.fitted {
            self.fitted = true;
            self.camera = self.fit_camera();
            self.prev_scale = self.camera.zoom;
        }
        let now = self.now;
        let cam = self.camera;
        let (vcx, vcy) = self.view_center();
        let to_screen = |r: &Rect| {
            let (x, y) = cam.to_screen(r.x, r.y, vcx, vcy);
            Rect {
                x,
                y,
                w: r.w * cam.zoom,
                h: r.h * cam.zoom,
            }
        };
        let screen = Rect {
            x: self.view.0,
            y: self.view.1,
            w: self.view.2,
            h: self.view.3,
        };

        window.paint_quad(gpui::fill(bounds, rgb(BG)));
        let layout = self.scene.layout(now);
        self.group_world = layout.iter().map(|g| g.0).collect();
        for n in 0..self.scene.nodes.len() {
            let group = &layout[self.scene.nodes[n].group];
            self.node_world[n] = self.scene.node_rect(n, group);
            self.node_alpha[n] = ((group.1 - 0.25) / 0.75).clamp(0.0, 1.0);
        }

        let lit_mix = self.lit_mix.value(now);
        let lit = self.lit.filter(|_| lit_mix > 0.001);
        let mut near_lit = vec![false; self.scene.nodes.len()];
        if let Some(n) = lit {
            near_lit[n] = true;
            for &e in &self.scene.node_edges[n] {
                near_lit[self.scene.edges[e].a] = true;
                near_lit[self.scene.edges[e].b] = true;
            }
        }
        let dim = |near: bool| if near { 1.0 } else { lerp(1.0, 0.3, lit_mix) };

        let layered = self.layered;
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            // Group boxes, then their labels. Each `layer` shares one draw order: without
            // it GPUI gives every primitive its own through a bounds tree.
            let groups: Vec<(usize, Rect, f32)> = layout
                .iter()
                .enumerate()
                .map(|(g, (world, t))| (g, to_screen(world), *t))
                .filter(|(_, r, _)| r.intersects(&screen))
                .collect();
            layer(layered, window, |window| {
                for (_, r, _) in &groups {
                    window.paint_quad(quad(
                        bounds_of(r),
                        px((10.0 * cam.zoom).min(r.h / 2.0)),
                        rgb(GROUP_FILL),
                        px(1.0),
                        rgb(GROUP_BORDER),
                        BorderStyle::Solid,
                    ));
                }
            });
            self.stats.labels_drawn = 0;
            layer(layered, window, |window| {
                for &(g, r, t) in &groups {
                    let group = &self.scene.groups[g];
                    let (title, summary) = (group.title, group.summary);
                    let pad = GROUP_PAD * cam.zoom;
                    self.draw_label(
                        title,
                        r.x + pad,
                        r.y + 8.0 * cam.zoom,
                        GROUP_TITLE_SIZE * cam.zoom,
                        col(TEXT, 1.0),
                        window,
                        cx,
                    );
                    if t < 0.99 {
                        self.draw_label(
                            summary,
                            r.x + pad,
                            r.y + 32.0 * cam.zoom,
                            SUBTITLE_SIZE * cam.zoom,
                            col(TEXT_DIM, 1.0 - t),
                            window,
                            cx,
                        );
                    }
                }
            });

            // Edges, under the nodes.
            self.stats.edges_drawn = 0;
            let stroke = (1.1 * cam.zoom).clamp(0.8, 2.2);
            let mut batch = PathBuilder::stroke(px(stroke));
            let mut batched = 0;
            let mut hot = Vec::new();
            layer(layered, window, |window| {
                for edge in &self.scene.edges {
                    let (a, b) = (&self.node_world[edge.a], &self.node_world[edge.b]);
                    let same_group =
                        self.scene.nodes[edge.a].group == self.scene.nodes[edge.b].group;
                    let alpha = if same_group {
                        self.node_alpha[edge.a]
                    } else {
                        1.0
                    };
                    if alpha < 0.02 {
                        continue;
                    }
                    let curve = edge_curve(&to_screen(a), &to_screen(b));
                    if !curve_bounds(&curve).intersects(&screen) {
                        continue;
                    }
                    self.stats.edges_drawn += 1;
                    if lit.is_some_and(|n| edge.a == n || edge.b == n) {
                        hot.push((curve, alpha));
                        continue;
                    }
                    let color = col(EDGE, 0.2 * alpha * lerp(1.0, 0.25, lit_mix));
                    if self.batch_edges {
                        add_curve(&mut batch, &curve);
                        batched += 1;
                    } else {
                        let mut path = PathBuilder::stroke(px(stroke));
                        add_curve(&mut path, &curve);
                        if let Ok(path) = path.build() {
                            window.paint_path(path, color);
                        }
                    }
                }
                if batched > 0
                    && let Ok(path) = batch.build()
                {
                    window.paint_path(path, col(EDGE, 0.2 * lerp(1.0, 0.25, lit_mix)));
                }
            });
            layer(layered, window, |window| {
                for (curve, alpha) in &hot {
                    let mut path = PathBuilder::stroke(px(lerp(stroke, stroke + 1.0, lit_mix)));
                    add_curve(&mut path, curve);
                    if let Ok(path) = path.build() {
                        let mut color = col(ACCENT, alpha * lerp(0.2, 0.95, lit_mix));
                        if lit_mix < 0.5 {
                            color = col(EDGE, alpha * lerp(0.2, 0.6, lit_mix));
                        }
                        window.paint_path(path, color);
                    }
                }
            });

            // Nodes: every box in one layer, then every label in another.
            let nodes: Vec<(usize, Rect, f32)> = (0..self.scene.nodes.len())
                .map(|n| {
                    (
                        n,
                        to_screen(&self.node_world[n]),
                        self.node_alpha[n] * dim(near_lit[n]),
                    )
                })
                .filter(|(_, r, alpha)| *alpha >= 0.02 && r.intersects(&screen))
                .collect();
            self.stats.nodes_drawn = nodes.len();
            layer(layered, window, |window| {
                for &(n, r, alpha) in &nodes {
                    let scale = r.w / crate::scene::NODE_W;
                    let selected = self.selected == Some(n);
                    let border = if selected {
                        col(ACCENT, alpha)
                    } else if self.hover == Some(n) {
                        col(TEXT_DIM, alpha)
                    } else {
                        col(NODE_BORDER, alpha)
                    };
                    window.paint_quad(quad(
                        bounds_of(&r),
                        px((6.0 * scale).min(r.h / 2.0)),
                        col(NODE_FILL, alpha),
                        px(if selected { 2.0 } else { 1.0 }),
                        border,
                        BorderStyle::Solid,
                    ));
                }
            });
            layer(layered, window, |window| {
                for &(n, r, alpha) in &nodes {
                    let scale = r.w / crate::scene::NODE_W;
                    let node = &self.scene.nodes[n];
                    let (title, subtitle) = (node.title, node.subtitle);
                    self.stats.title_px = TITLE_SIZE * scale;
                    self.draw_label(
                        title,
                        r.x + 10.0 * scale,
                        r.y + 6.0 * scale,
                        TITLE_SIZE * scale,
                        col(TEXT, alpha),
                        window,
                        cx,
                    );
                    self.draw_label(
                        subtitle,
                        r.x + 10.0 * scale,
                        r.y + 25.0 * scale,
                        SUBTITLE_SIZE * scale,
                        col(TEXT_DIM, alpha),
                        window,
                        cx,
                    );
                }
            });

            self.paint_hud(window, cx);
        });

        let paint_ms = started.elapsed().as_secs_f32() * 1000.0;
        // Only frames that follow closely on another one say anything about smoothness.
        if self.log_hitches
            && let Some(interval) = interval.filter(|i| *i > 25.0 && *i < 100.0)
            && let Some((mode, name, frames)) = &self.stats.phase
        {
            let line = format!(
                "  hitch mode={} phase={} frame={} interval={interval:.1} prev_paint={:.1} this_paint={paint_ms:.1} zoom={:.3} moving={} settle={:.2}",
                mode.name(),
                name,
                frames.len(),
                self.stats.prev_paint_ms,
                self.camera.zoom,
                self.moving,
                self.settle.value(self.now),
            );
            if let Some(log) = &mut self.log {
                let _ = writeln!(log, "{line}");
            }
        }
        self.stats.prev_paint_ms = paint_ms;
        if let Some(interval) = interval.filter(|i| *i < 100.0) {
            self.stats.frames.push_back((started, interval, paint_ms));
            if let Some((_, _, frames)) = &mut self.stats.phase {
                frames.push((interval, paint_ms));
                self.stats.phase_active += window.is_window_active() as usize;
            }
        }
        while self
            .stats
            .frames
            .front()
            .is_some_and(|f| started.duration_since(f.0) > Duration::from_secs(1))
        {
            self.stats.frames.pop_front();
        }
    }

    /// Draw one line of text with its top-left at (`x`, `y`) on screen, at `size` pixels.
    fn draw_label(
        &mut self,
        label: usize,
        x: f32,
        y: f32,
        size: f32,
        color: Hsla,
        window: &mut Window,
        cx: &mut App,
    ) {
        if color.a < 0.02 {
            return;
        }
        self.stats.labels_drawn += 1;
        if size < MIN_TEXT_PX {
            self.draw_bar(label, x, y, size, color, window);
            return;
        }
        match self.text_mode {
            TextMode::Exact => self.draw_shaped(label, x, y, size, color, window, cx),
            TextMode::Snapped => {
                let snapped = SNAP_STEPS
                    .iter()
                    .rev()
                    .copied()
                    .find(|s| *s <= size)
                    .unwrap_or(SNAP_STEPS[0]);
                // Keep the smaller text centred on the line it would have filled.
                let y = y + (size - snapped) * LINE_HEIGHT / 2.0;
                self.draw_shaped(label, x, y, snapped, color, window, cx);
            }
            TextMode::Bars => {
                let mix = self.settle.value(self.now);
                if mix < 0.999 {
                    let mut bar = color;
                    bar.a *= 1.0 - mix;
                    self.draw_bar(label, x, y, size, bar, window);
                }
                if mix > 0.001 {
                    let mut text = color;
                    text.a *= mix;
                    self.draw_shaped(label, x, y, size, text, window, cx);
                }
            }
            TextMode::Outline => self.draw_outline(label, x, y, size, color, window),
            TextMode::Glyphs => self.draw_glyphs(label, x, y, size, color, window),
        }
    }

    fn label_font(&self, label: usize) -> Font {
        if self.scene.labels[label].bold {
            self.font_bold.clone()
        } else {
            self.font_regular.clone()
        }
    }

    fn draw_bar(&self, label: usize, x: f32, y: f32, size: f32, color: Hsla, window: &mut Window) {
        let height = (size * 0.5).max(1.0);
        let mut color = color;
        color.a *= 0.3;
        window.paint_quad(quad(
            Bounds {
                origin: point(px(x), px(y + (size * LINE_HEIGHT - height) / 2.0)),
                size: gpui::size(px(self.label_width[label] * size), px(height)),
            },
            px(height / 2.0),
            color,
            px(0.0),
            gpui::transparent_black(),
            BorderStyle::Solid,
        ));
    }

    fn draw_shaped(
        &self,
        label: usize,
        x: f32,
        y: f32,
        size: f32,
        color: Hsla,
        window: &mut Window,
        cx: &mut App,
    ) {
        let text = self.label_text[label].clone();
        let run = TextRun {
            len: text.len(),
            font: self.label_font(label),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = window
            .text_system()
            .shape_line(text, px(size), &[run], None);
        let _ = line.paint(
            point(px(x), px(y)),
            px(size * LINE_HEIGHT),
            TextAlign::Left,
            None,
            window,
            cx,
        );
    }

    fn draw_outline(
        &mut self,
        label: usize,
        x: f32,
        y: f32,
        size: f32,
        color: Hsla,
        window: &mut Window,
    ) {
        let text = &self.scene.labels[label];
        let face = self.fonts.face(text.bold);
        let baseline =
            y + (size * LINE_HEIGHT - (face.ascent + face.descent) * size) / 2.0 + face.ascent * size;
        let mut path = PathBuilder::fill().with_style(PathStyle::Fill(FillOptions {
            fill_rule: FillRule::NonZero,
        }));
        let mut pen = x;
        let mut any = false;
        for ch in text.text.chars() {
            let glyph = face.glyph(ch);
            let at = |gx: f32, gy: f32| point(px(pen + gx * size), px(baseline - gy * size));
            for seg in &glyph.segs {
                any = true;
                match *seg {
                    Seg::Move(x, y) => path.move_to(at(x, y)),
                    Seg::Line(x, y) => path.line_to(at(x, y)),
                    Seg::Quad(cx, cy, x, y) => path.curve_to(at(x, y), at(cx, cy)),
                    Seg::Cubic(ax, ay, bx, by, x, y) => {
                        path.cubic_bezier_to(at(x, y), at(ax, ay), at(bx, by))
                    }
                    Seg::Close => path.close(),
                }
            }
            pen += glyph.advance * size;
        }
        if any && let Ok(path) = path.build() {
            window.paint_path(path, color);
        }
    }

    fn draw_glyphs(
        &mut self,
        label: usize,
        x: f32,
        y: f32,
        size: f32,
        color: Hsla,
        window: &mut Window,
    ) {
        if self.glyph_runs[label].is_none() {
            // Shape once at a large size and keep positions in em units.
            const REF: f32 = 100.0;
            let text = self.label_text[label].clone();
            let run = TextRun {
                len: text.len(),
                font: self.label_font(label),
                color,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let line = window.text_system().shape_line(text, px(REF), &[run], None);
            let mut glyphs = Vec::new();
            for run in &line.runs {
                for glyph in run.glyphs.iter() {
                    let gx: f32 = glyph.position.x.into();
                    glyphs.push((run.font_id, glyph.id, gx / REF));
                }
            }
            let (ascent, descent): (f32, f32) = (line.ascent.into(), line.descent.into());
            self.glyph_runs[label] = Some(GlyphRun {
                glyphs,
                ascent: ascent / REF,
                descent: descent / REF,
            });
        }
        let run = self.glyph_runs[label].as_ref().unwrap();
        let baseline =
            y + (size * LINE_HEIGHT - (run.ascent + run.descent) * size) / 2.0 + run.ascent * size;
        for &(font_id, glyph_id, gx) in &run.glyphs {
            let _ = window.paint_glyph(
                point(px(x + gx * size), px(baseline)),
                font_id,
                glyph_id,
                px(size),
                color,
            );
        }
    }

    fn paint_hud(&mut self, window: &mut Window, cx: &mut App) {
        if self.now.saturating_duration_since(self.hud_at) > Duration::from_millis(250) {
            self.hud_at = self.now;
            let frames = &self.stats.frames;
            let timing = if frames.len() >= 2 {
                let n = frames.len() as f32;
                let avg = frames.iter().map(|f| f.1).sum::<f32>() / n;
                let worst = frames.iter().map(|f| f.1).fold(0.0, f32::max);
                let paint_avg = frames.iter().map(|f| f.2).sum::<f32>() / n;
                let paint_worst = frames.iter().map(|f| f.2).fold(0.0, f32::max);
                format!(
                    "frame  avg {avg:.2} ms  worst {worst:.2} ms  ({} frames in the last second)    paint  avg {paint_avg:.2} ms  worst {paint_worst:.2} ms",
                    frames.len()
                )
            } else {
                "frame  idle (nothing is animating)".to_string()
            };
            let modes = TextMode::ALL
                .iter()
                .enumerate()
                .map(|(i, mode)| {
                    if *mode == self.text_mode {
                        format!("[{} {}]", i + 1, mode.name())
                    } else {
                        format!(" {} {} ", i + 1, mode.name())
                    }
                })
                .collect::<Vec<_>>()
                .join(" ");
            self.hud = vec![
                timing.into(),
                format!(
                    "nodes drawn {} of {}    edges {}    labels {}    zoom {:.3}    title font {:.2} px    {}",
                    self.stats.nodes_drawn,
                    self.scene.nodes.len(),
                    self.stats.edges_drawn,
                    self.stats.labels_drawn,
                    self.camera.zoom,
                    self.stats.title_px,
                    if self.moving { "moving" } else { "settled" },
                )
                .into(),
                format!("text  {modes}").into(),
                format!(
                    "drag pan \u{b7} scroll/pinch zoom \u{b7} click select \u{b7} F fly to selection \u{b7} E open/close group under cursor \u{b7} T tour \u{b7} Z zoom sweep \u{b7} 0 fit \u{b7} B batch edges ({}) \u{b7} L layers ({})",
                    if self.batch_edges { "on" } else { "off" },
                    if self.layered { "on" } else { "off" }
                )
                .into(),
            ];
        }
        let (x, y) = (self.view.0 + 12.0, self.view.1 + 10.0);
        window.paint_quad(quad(
            Bounds {
                origin: point(px(x - 6.0), px(y - 4.0)),
                size: size(px(self.view.2 - 12.0), px(self.hud.len() as f32 * 17.0 + 8.0)),
            },
            px(6.0),
            col(0x0c0d10, 0.88),
            px(0.0),
            gpui::transparent_black(),
            BorderStyle::Solid,
        ));
        for (i, text) in self.hud.iter().enumerate() {
            let run = TextRun {
                len: text.len(),
                font: font("Menlo"),
                color: col(if i == 0 { TEXT } else { TEXT_DIM }, 1.0),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let line = window
                .text_system()
                .shape_line(text.clone(), px(11.5), &[run], None);
            let _ = line.paint(
                point(px(x), px(y + i as f32 * 17.0)),
                px(17.0),
                TextAlign::Left,
                None,
                window,
                cx,
            );
        }
    }
}

fn layer<R>(on: bool, window: &mut Window, f: impl FnOnce(&mut Window) -> R) -> R {
    if on { window.paint_layer(f) } else { f(window) }
}

fn bounds_of(r: &Rect) -> Bounds<Pixels> {
    Bounds {
        origin: point(px(r.x), px(r.y)),
        size: size(px(r.w), px(r.h)),
    }
}

/// A cubic from the side of `a` facing `b` to the side of `b` facing `a`.
fn edge_curve(a: &Rect, b: &Rect) -> [(f32, f32); 4] {
    let (acx, acy) = a.center();
    let (bcx, bcy) = b.center();
    let dir = if bcx >= acx { 1.0 } else { -1.0 };
    let p0 = (acx + dir * a.w / 2.0, acy);
    let p3 = (bcx - dir * b.w / 2.0, bcy);
    let reach = ((p3.0 - p0.0).abs() * 0.5).max(a.w * 0.25);
    [p0, (p0.0 + dir * reach, p0.1), (p3.0 - dir * reach, p3.1), p3]
}

fn curve_bounds(c: &[(f32, f32); 4]) -> Rect {
    let x0 = c.iter().map(|p| p.0).fold(f32::MAX, f32::min);
    let x1 = c.iter().map(|p| p.0).fold(f32::MIN, f32::max);
    let y0 = c.iter().map(|p| p.1).fold(f32::MAX, f32::min);
    let y1 = c.iter().map(|p| p.1).fold(f32::MIN, f32::max);
    Rect {
        x: x0 - 2.0,
        y: y0 - 2.0,
        w: x1 - x0 + 4.0,
        h: y1 - y0 + 4.0,
    }
}

fn add_curve(path: &mut PathBuilder, c: &[(f32, f32); 4]) {
    let p = |i: usize| point(px(c[i].0), px(c[i].1));
    path.move_to(p(0));
    path.cubic_bezier_to(p(3), p(1), p(2));
}

fn autopilot_modes() -> Vec<TextMode> {
    match std::env::var("SPIKE_MODES") {
        Ok(list) => list
            .split(',')
            .filter_map(|name| TextMode::ALL.into_iter().find(|m| m.name() == name))
            .collect(),
        Err(_) => TextMode::ALL.to_vec(),
    }
}

fn autopilot_script(kind: &str) -> Vec<(u64, Act)> {
    let mut script = Vec::new();
    match kind {
        // Zoom in and out continuously for 20 s per mode, to watch memory.
        "soak" => {
            for mode in autopilot_modes() {
                script.extend([(500, Act::Mode(mode)), (0, Act::Fit), (300, Act::Begin("soak"))]);
                let sweeps = std::env::var("SPIKE_SOAK_SWEEPS")
                    .ok()
                    .and_then(|n| n.parse().ok())
                    .unwrap_or(5);
                for _ in 0..sweeps {
                    script.push((0, Act::Sweep));
                    script.push((4000, Act::Fit));
                }
                script.push((0, Act::End));
            }
            script.push((500, Act::Quit));
        }
        _ => {
            // SPIKE_MODES=glyphs,exact picks the modes and their order.
            for mode in autopilot_modes() {
                script.extend([
                    (500, Act::Mode(mode)),
                    (0, Act::Fit),
                    (500, Act::Begin("zoom")),
                    (0, Act::Sweep),
                    (4000, Act::End),
                    (400, Act::Begin("tour")),
                    (0, Act::Tour),
                    (4100, Act::End),
                    (400, Act::Fit),
                    (300, Act::Begin("expand")),
                    (0, Act::Toggle(5)),
                    (450, Act::Toggle(5)),
                    (450, Act::Toggle(2)),
                    (450, Act::Toggle(2)),
                    (450, Act::End),
                    (300, Act::Begin("pan")),
                    (0, Act::Pan),
                    (2000, Act::End),
                ]);
            }
            script.push((300, Act::Fit));
            if kind == "quit" {
                script.push((500, Act::Quit));
            }
        }
    }
    script
}

impl Render for Spike {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.tick(Instant::now(), cx) {
            window.request_animation_frame();
        }
        div()
            .size_full()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .child(MapCanvas { spike: cx.entity() })
    }
}

/// The custom element. It owns no state: it lays itself out to fill its parent, claims
/// one hitbox, registers the mouse listeners and asks [`Spike`] to paint.
pub struct MapCanvas {
    spike: Entity<Spike>,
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
        self.spike
            .update(cx, |spike, cx| spike.paint(bounds, window, cx));

        macro_rules! listen {
            ($event:ty, $handler:ident, $needs_hover:expr) => {{
                let spike = self.spike.clone();
                let hitbox = hitbox.clone();
                window.on_mouse_event(move |event: &$event, phase, window, cx| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    if $needs_hover && !hitbox.is_hovered(window) {
                        return;
                    }
                    spike.update(cx, |spike, cx| {
                        spike.$handler(event);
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
