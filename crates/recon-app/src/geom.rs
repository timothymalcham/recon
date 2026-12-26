//! Rectangles, easing, tweens and the camera. Plain `f32` world units, no GPUI
//! types: the canvas maps them to the screen by hand.

use std::time::{Duration, Instant};

/// The one easing curve every motion in the app uses.
pub fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 { 4.0 * t * t * t } else { 1.0 - (-2.0 * t + 2.0).powi(3) / 2.0 }
}

pub fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn center(&self) -> (f32, f32) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x <= self.x + self.w && y >= self.y && y <= self.y + self.h
    }
    pub fn intersects(&self, other: &Rect) -> bool {
        self.x < other.x + other.w && other.x < self.x + self.w && self.y < other.y + other.h && other.y < self.y + self.h
    }
}

static REDUCED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// With reduced motion, nothing slides, flies or grows: it is where it is
/// going at once. Fades still fade.
pub fn set_reduced(on: bool) {
    REDUCED.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn reduced() -> bool {
    REDUCED.load(std::sync::atomic::Ordering::Relaxed)
}

/// How long something that moves takes to: no time at all with reduced motion.
pub fn moving(dur: Duration) -> Duration {
    if reduced() { Duration::ZERO } else { dur }
}

/// A scalar that eases from one value to another over a fixed duration.
#[derive(Clone, Copy, Debug)]
pub struct Tween {
    from: f32,
    to: f32,
    start: Instant,
    dur: Duration,
}

impl Tween {
    pub fn fixed(value: f32) -> Self {
        Self { from: value, to: value, start: Instant::now(), dur: Duration::ZERO }
    }
    pub fn retarget(&mut self, to: f32, dur: Duration, now: Instant) {
        self.from = self.value(now);
        self.to = to;
        self.start = now;
        self.dur = dur;
    }
    pub fn value(&self, now: Instant) -> f32 {
        if self.dur.is_zero() {
            return self.to;
        }
        let t = now.saturating_duration_since(self.start).as_secs_f32() / self.dur.as_secs_f32();
        lerp(self.from, self.to, ease(t))
    }
    pub fn target(&self) -> f32 {
        self.to
    }
    pub fn active(&self, now: Instant) -> bool {
        !self.dur.is_zero() && now.saturating_duration_since(self.start) < self.dur
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    /// World point at the centre of the viewport.
    pub cx: f32,
    pub cy: f32,
    pub zoom: f32,
}

pub const MIN_ZOOM: f32 = 0.02;
pub const MAX_ZOOM: f32 = 6.0;

impl Camera {
    pub fn to_screen(&self, wx: f32, wy: f32, view_cx: f32, view_cy: f32) -> (f32, f32) {
        ((wx - self.cx) * self.zoom + view_cx, (wy - self.cy) * self.zoom + view_cy)
    }
    pub fn to_world(&self, sx: f32, sy: f32, view_cx: f32, view_cy: f32) -> (f32, f32) {
        ((sx - view_cx) / self.zoom + self.cx, (sy - view_cy) / self.zoom + self.cy)
    }
    /// Zoom by `factor`, keeping the world point under the screen point fixed.
    pub fn zoom_about(&mut self, factor: f32, sx: f32, sy: f32, view_cx: f32, view_cy: f32) {
        let (wx, wy) = self.to_world(sx, sy, view_cx, view_cy);
        self.zoom = (self.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        self.cx = wx - (sx - view_cx) / self.zoom;
        self.cy = wy - (sy - view_cy) / self.zoom;
    }
}

/// A camera flight. Centre moves linearly, zoom moves in log space, both on [`ease`].
/// `arc` dips the zoom mid-flight so long hops pull back before closing in.
#[derive(Clone, Copy, Debug)]
pub struct Flight {
    pub from: Camera,
    pub to: Camera,
    pub start: Instant,
    pub dur: Duration,
    pub arc: f32,
}

impl Flight {
    pub fn at(&self, now: Instant) -> (Camera, bool) {
        let raw = now.saturating_duration_since(self.start).as_secs_f32() / self.dur.as_secs_f32();
        if raw >= 1.0 {
            return (self.to, true);
        }
        let t = ease(raw);
        let dip = 1.0 - self.arc * (std::f32::consts::PI * t).sin();
        let zoom = (lerp(self.from.zoom.ln(), self.to.zoom.ln(), t)).exp() * dip;
        (Camera { cx: lerp(self.from.cx, self.to.cx, t), cy: lerp(self.from.cy, self.to.cy, t), zoom }, false)
    }
}
