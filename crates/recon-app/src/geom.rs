//! Rectangles, easing and tweens. Plain `f32` pixels, no GPUI types.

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
    /// Partway from this one to another.
    pub fn toward(&self, to: &Rect, t: f32) -> Rect {
        Rect { x: lerp(self.x, to.x, t), y: lerp(self.y, to.y, t), w: lerp(self.w, to.w, t), h: lerp(self.h, to.h, t) }
    }
    /// Where this lands when `from` is stretched to cover `to`.
    pub fn carried(&self, from: &Rect, to: &Rect) -> Rect {
        let (kx, ky) = (to.w / from.w.max(1.0), to.h / from.h.max(1.0));
        Rect { x: to.x + (self.x - from.x) * kx, y: to.y + (self.y - from.y) * ky, w: self.w * kx, h: self.h * ky }
    }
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
