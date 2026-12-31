//! The surfaces everything is drawn on. Each stands on the one under it, with
//! a light top edge and a dark bottom one.

use gpui::{BorderStyle, Bounds, BoxShadow, ContentMask, Corners, Edges, Hsla, PathBuilder, Pixels, Window, point, px, quad, size, transparent_black};

use crate::geom::Rect;
use crate::theme::*;

pub fn bounds(r: &Rect) -> Bounds<Pixels> {
    Bounds { origin: point(px(r.x), px(r.y)), size: size(px(r.w.max(0.0)), px(r.h.max(0.0))) }
}

pub fn fill(window: &mut Window, r: &Rect, color: Hsla) {
    round(window, r, 0.0, color);
}

pub fn round(window: &mut Window, r: &Rect, radius: f32, color: Hsla) {
    window.paint_quad(quad(bounds(r), px(radius.min(r.h / 2.0)), color, px(0.0), transparent_black(), BorderStyle::Solid));
}

/// A line one pixel thick across the whole of `r`, its first row of pixels or its last.
pub fn rule(window: &mut Window, x: f32, y: f32, w: f32, color: Hsla) {
    fill(window, &Rect { x, y, w, h: 1.0 }, color);
}

fn edged(window: &mut Window, r: &Rect, radius: f32, back: Hsla, top: Hsla, bottom: Hsla) {
    let corners: Corners<Pixels> = px(radius.min(r.h / 2.0)).into();
    let none = px(0.0);
    let one = |top: bool| Edges { top: if top { px(1.0) } else { none }, bottom: if top { none } else { px(1.0) }, left: none, right: none };
    window.paint_quad(quad(bounds(r), corners, back, one(false), bottom, BorderStyle::Solid));
    window.paint_quad(quad(bounds(r), corners, transparent_black(), one(true), top, BorderStyle::Solid));
}

/// A surface standing at a level, from [`L1`] up.
pub fn raise(window: &mut Window, r: &Rect, level: Tint, radius: f32, alpha: f32) {
    if alpha > 0.004 {
        edged(window, r, radius, col(level, alpha), col(top_of(level), alpha), col(LOW, alpha));
    }
}

/// What is picked or open is lit from its edges: all of the accent there, and
/// less of it further in, until there is only the surface it has anyway. This
/// goes over that surface, and under what is written on it.
pub fn pick(window: &mut Window, r: &Rect, radius: f32, alpha: f32) {
    if alpha > 0.004 {
        let corners: Corners<Pixels> = px(radius.min(r.h / 2.0)).into();
        // One that falls off fast, and one that goes on toward the middle,
        // further in what is larger.
        let far = (r.h.min(r.w) * 0.2).clamp(4.0, 22.0);
        let lit = |blur: f32, strength: f32| BoxShadow {
            color: col(ACCENT, strength * alpha),
            offset: point(px(0.0), px(0.0)),
            blur_radius: px(blur),
            spread_radius: px(0.0),
            inset: true,
        };
        window.paint_inset_shadows(bounds(r), corners, &[lit(far, 0.55), lit(3.0, 0.9)]);
        window.paint_quad(quad(bounds(r), corners, transparent_black(), px(1.0), col(ACCENT, alpha), BorderStyle::Solid));
    }
}

/// How tall a button is.
pub const BUTTON_H: f32 = 30.0;

/// Something to press, which comes up to meet the pointer. All of them look
/// the same, so that what can be pressed is known by its look.
pub fn button(window: &mut Window, r: &Rect, over: bool, alpha: f32) {
    raise(window, r, if over { L4 } else { L3 }, 6.0, alpha);
}

/// The one button of several that is the main thing to do.
pub fn primary(window: &mut Window, r: &Rect, over: bool, alpha: f32) {
    edged(window, r, 6.0, col(if over { PRIMARY_OVER } else { ACCENT }, alpha), col(PRIMARY_TOP, alpha), col(PRIMARY_LOW, alpha));
}

/// Either of those, and the colour of what is written on it.
pub fn press(window: &mut Window, r: &Rect, main: bool, over: bool, alpha: f32) -> Hsla {
    if main {
        primary(window, r, over, alpha);
        return col(ON_ACCENT, alpha);
    }
    button(window, r, over, alpha);
    col(TEXT, alpha)
}

/// The mark on something that goes somewhere, or with `down`, that lists something.
pub fn chevron(window: &mut Window, x: f32, y: f32, down: bool, color: Hsla) {
    let line = if down { [(x - 3.5, y - 1.75), (x, y + 1.75), (x + 3.5, y - 1.75)] } else { [(x - 1.75, y - 3.5), (x + 1.75, y), (x - 1.75, y + 3.5)] };
    strokes(window, 1.3, &[&line], color);
}

/// The shadow under something that stands clear of what is around it.
pub fn shadow(window: &mut Window, r: &Rect, radius: f32, alpha: f32) {
    let (drop, blur, strength) = if is_light() { (8.0, 22.0, 0.18) } else { (10.0, 28.0, 0.5) };
    let cast = BoxShadow { color: col(SHADOW, strength * alpha), offset: point(px(0.0), px(drop)), blur_radius: px(blur), spread_radius: px(0.0), inset: false };
    window.paint_drop_shadows(bounds(r), px(radius).into(), &[cast]);
}

/// The ring round what is picked, just outside it.
pub fn ring(window: &mut Window, r: &Rect, radius: f32, alpha: f32) {
    let out = Rect { x: r.x - 2.0, y: r.y - 2.0, w: r.w + 4.0, h: r.h + 4.0 };
    window.paint_quad(quad(bounds(&out), px(radius + 2.0), transparent_black(), px(2.0), col(ACCENT, alpha), BorderStyle::Solid));
}

pub fn dot(window: &mut Window, cx: f32, cy: f32, across: f32, color: Hsla) {
    round(window, &Rect { x: cx - across / 2.0, y: cy - across / 2.0, w: across, h: across }, across / 2.0, color);
}

/// Draws only inside `r`.
pub fn clipped<R>(window: &mut Window, r: &Rect, draw: impl FnOnce(&mut Window) -> R) -> R {
    window.with_content_mask(Some(ContentMask { bounds: bounds(r) }), draw)
}

/// A line through its corners, each rounded by `radius`.
pub fn wire(window: &mut Window, points: &[(f32, f32)], radius: f32, color: Hsla, broken: bool) {
    let Some((&first, rest)) = points.split_first() else { return };
    let mut path = PathBuilder::stroke(px(1.5));
    if broken {
        path = path.dash_array(&[px(4.0), px(3.0)]);
    }
    path.move_to(point(px(first.0), px(first.1)));
    let mut from = first;
    for (n, &at) in rest.iter().enumerate() {
        match rest.get(n + 1) {
            Some(&next) => {
                let toward = |to: (f32, f32)| {
                    let (dx, dy) = (to.0 - at.0, to.1 - at.1);
                    let len = dx.hypot(dy).max(0.001);
                    let r = radius.min(len / 2.0);
                    (at.0 + dx / len * r, at.1 + dy / len * r)
                };
                let (a, b) = (toward(from), toward(next));
                path.line_to(point(px(a.0), px(a.1)));
                path.curve_to(point(px(b.0), px(b.1)), point(px(at.0), px(at.1)));
            }
            None => path.line_to(point(px(at.0), px(at.1))),
        }
        from = at;
    }
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

/// A line from one thing on the map to another: level as it leaves and as it
/// arrives, and in one curve between.
#[derive(Clone, Copy, Debug)]
pub struct Curve {
    pub from: (f32, f32),
    /// Where it starts to turn, and where it has.
    pub turns: (f32, f32),
    /// How far between those it does most of its turning: 0.5 is midway.
    pub bend: f32,
    pub to: (f32, f32),
}

/// Draws several as one shape, so that where they run together they are no
/// darker than one.
pub fn curves(window: &mut Window, lines: &[Curve], width: f32, color: Hsla) {
    let mut path = PathBuilder::stroke(px(width));
    let at = |x: f32, y: f32| point(px(x), px(y));
    for line in lines {
        let ((x0, y0), (x1, x2), (x3, y3)) = (line.from, line.turns, line.to);
        let middle = x1 + (x2 - x1) * line.bend;
        path.move_to(at(x0, y0));
        path.line_to(at(x1, y0));
        path.cubic_bezier_to(at(x2, y3), at(middle, y0), at(middle, y3));
        path.line_to(at(x3, y3));
    }
    if !lines.is_empty()
        && let Ok(path) = path.build()
    {
        window.paint_path(path, color);
    }
}

/// A small filled triangle, for the end of a wire or a button's icon.
pub fn wedge(window: &mut Window, corners: [(f32, f32); 3], color: Hsla) {
    let mut path = PathBuilder::fill();
    path.move_to(point(px(corners[0].0), px(corners[0].1)));
    path.line_to(point(px(corners[1].0), px(corners[1].1)));
    path.line_to(point(px(corners[2].0), px(corners[2].1)));
    path.close();
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

/// An open mark of a few straight strokes: a chevron, a cross, a glass.
pub fn strokes(window: &mut Window, width: f32, lines: &[&[(f32, f32)]], color: Hsla) {
    for line in lines {
        let Some((first, rest)) = line.split_first() else { continue };
        let mut path = PathBuilder::stroke(px(width));
        path.move_to(point(px(first.0), px(first.1)));
        for p in rest {
            path.line_to(point(px(p.0), px(p.1)));
        }
        if let Ok(path) = path.build() {
            window.paint_path(path, color);
        }
    }
}

/// The cross that closes something, centred.
pub fn cross(window: &mut Window, x: f32, y: f32, color: Hsla) {
    strokes(window, 1.3, &[&[(x - 4.0, y - 4.0), (x + 4.0, y + 4.0)], &[(x - 4.0, y + 4.0), (x + 4.0, y - 4.0)]], color);
}

/// How far a scrolled list has come, down its right edge.
pub fn scrollbar(window: &mut Window, body: &Rect, height: f32, scroll: f32) {
    let most = height - body.h;
    if most <= 0.5 || body.h <= 0.0 {
        return;
    }
    let h = (body.h * body.h / height).max(28.0);
    let y = body.y + (body.h - h) * (scroll / most).clamp(0.0, 1.0);
    round(window, &Rect { x: body.x + body.w - 5.0, y, w: 3.0, h }, 1.5, col(WIRE, 0.55));
}
