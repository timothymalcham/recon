//! Fake data, group layout, camera and easing. No GPUI types in here: everything is
//! plain `f32` world units, and the canvas maps them to the screen by hand.

use std::ops::Range;
use std::time::{Duration, Instant};

pub const NODE_W: f32 = 168.0;
pub const NODE_H: f32 = 46.0;
pub const NODE_GAP: f32 = 10.0;
pub const NODE_COLS: usize = 3;
pub const GROUP_PAD: f32 = 14.0;
pub const GROUP_HEADER: f32 = 34.0;
pub const GROUP_GAP: f32 = 48.0;
pub const GROUP_COLS: usize = 4;
pub const COLLAPSED_W: f32 = 230.0;
pub const COLLAPSED_H: f32 = 64.0;

pub const TITLE_SIZE: f32 = 13.0;
pub const SUBTITLE_SIZE: f32 = 10.5;
pub const GROUP_TITLE_SIZE: f32 = 15.0;

/// The one easing curve every motion in the spike uses.
pub fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
    }
}

pub fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn centered(cx: f32, cy: f32, w: f32, h: f32) -> Self {
        Self {
            x: cx - w / 2.0,
            y: cy - h / 2.0,
            w,
            h,
        }
    }
    pub fn center(&self) -> (f32, f32) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x <= self.x + self.w && y >= self.y && y <= self.y + self.h
    }
    pub fn intersects(&self, other: &Rect) -> bool {
        self.x < other.x + other.w
            && other.x < self.x + self.w
            && self.y < other.y + other.h
            && other.y < self.y + self.h
    }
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
        Self {
            from: value,
            to: value,
            start: Instant::now(),
            dur: Duration::ZERO,
        }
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

pub const MIN_ZOOM: f32 = 0.08;
pub const MAX_ZOOM: f32 = 8.0;

impl Camera {
    pub fn to_screen(&self, wx: f32, wy: f32, view_cx: f32, view_cy: f32) -> (f32, f32) {
        (
            (wx - self.cx) * self.zoom + view_cx,
            (wy - self.cy) * self.zoom + view_cy,
        )
    }
    pub fn to_world(&self, sx: f32, sy: f32, view_cx: f32, view_cy: f32) -> (f32, f32) {
        (
            (sx - view_cx) / self.zoom + self.cx,
            (sy - view_cy) / self.zoom + self.cy,
        )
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
        (
            Camera {
                cx: lerp(self.from.cx, self.to.cx, t),
                cy: lerp(self.from.cy, self.to.cy, t),
                zoom,
            },
            false,
        )
    }
}

pub struct Node {
    pub group: usize,
    /// Centre of the node's slot relative to the centre of its fully expanded group.
    pub slot: (f32, f32),
    pub title: usize,
    pub subtitle: usize,
}

pub struct Group {
    pub nodes: Range<usize>,
    pub title: usize,
    pub summary: usize,
    pub expanded_size: (f32, f32),
    /// 0 = collapsed, 1 = expanded.
    pub expand: Tween,
}

pub struct Edge {
    pub a: usize,
    pub b: usize,
}

/// Text to draw, stored once so every text strategy can cache per label.
pub struct LabelText {
    pub text: String,
    pub bold: bool,
}

pub struct Scene {
    pub groups: Vec<Group>,
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    pub labels: Vec<LabelText>,
    /// For each node, the indices of its edges.
    pub node_edges: Vec<Vec<usize>>,
    /// The group that stays put while the layout reflows around it.
    anchor: usize,
    anchor_center: (f32, f32),
    /// Horizontal offset of each row of groups; the anchor's row ignores its entry.
    row_shift: Vec<f32>,
}

struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u32 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 33) as u32
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() as usize) % n
    }
}

const GROUP_NAMES: [&str; 12] = [
    "auth",
    "billing",
    "catalog",
    "checkout",
    "search",
    "indexer",
    "gateway",
    "storage",
    "notifications",
    "scheduler",
    "telemetry",
    "ui-shell",
];
const STEMS: [&str; 24] = [
    "session", "token", "router", "handler", "store", "cache", "policy", "client", "worker",
    "queue", "schema", "parser", "ledger", "invoice", "cursor", "planner", "resolver", "shard",
    "digest", "mailer", "retry", "metrics", "layout", "codec",
];
const SUFFIXES: [&str; 8] = [
    "_core", "_api", "_impl", "_util", "_sync", "_types", "_test", "_v2",
];

impl Scene {
    pub fn fake() -> Self {
        let mut rng = Lcg(0x5EED_CAFE);
        let mut labels = Vec::new();
        let mut label = |text: String, bold: bool| {
            labels.push(LabelText { text, bold });
            labels.len() - 1
        };
        let mut groups = Vec::new();
        let mut nodes = Vec::new();

        for (g, name) in GROUP_NAMES.iter().enumerate() {
            let count = 10 + rng.below(11);
            let rows = count.div_ceil(NODE_COLS);
            let inner_w = NODE_COLS as f32 * NODE_W + (NODE_COLS - 1) as f32 * NODE_GAP;
            let inner_h = rows as f32 * NODE_H + (rows - 1) as f32 * NODE_GAP;
            let w = inner_w + 2.0 * GROUP_PAD;
            let h = GROUP_HEADER + inner_h + GROUP_PAD;
            let start = nodes.len();
            for i in 0..count {
                let col = (i % NODE_COLS) as f32;
                let row = (i / NODE_COLS) as f32;
                let x = GROUP_PAD + col * (NODE_W + NODE_GAP) + NODE_W / 2.0 - w / 2.0;
                let y = GROUP_HEADER + row * (NODE_H + NODE_GAP) + NODE_H / 2.0 - h / 2.0;
                let stem = STEMS[rng.below(STEMS.len())];
                let suffix = SUFFIXES[rng.below(SUFFIXES.len())];
                let title = label(format!("{stem}{suffix}.rs"), true);
                let subtitle = label(
                    format!(
                        "{} fns \u{b7} {} lines \u{b7} {} callers",
                        3 + rng.below(40),
                        40 + rng.below(900),
                        rng.below(24)
                    ),
                    false,
                );
                nodes.push(Node {
                    group: g,
                    slot: (x, y),
                    title,
                    subtitle,
                });
            }
            groups.push(Group {
                nodes: start..nodes.len(),
                title: label(format!("crates/{name}"), true),
                summary: label(format!("{count} files"), false),
                expanded_size: (w, h),
                expand: Tween::fixed(1.0),
            });
        }

        // About 300 edges: two thirds inside a group, one third across groups.
        let mut edges: Vec<Edge> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        while edges.len() < 300 {
            let a = rng.below(nodes.len());
            let b = if rng.below(3) < 2 {
                let range = groups[nodes[a].group].nodes.clone();
                range.start + rng.below(range.len())
            } else {
                rng.below(nodes.len())
            };
            if a == b || !seen.insert((a.min(b), a.max(b))) {
                continue;
            }
            edges.push(Edge { a, b });
        }
        let mut node_edges = vec![Vec::new(); nodes.len()];
        for (i, edge) in edges.iter().enumerate() {
            node_edges[edge.a].push(i);
            node_edges[edge.b].push(i);
        }

        let first_w = groups[0].expanded_size.0;
        let rows = groups.len().div_ceil(GROUP_COLS);
        Self {
            groups,
            nodes,
            edges,
            labels,
            node_edges,
            anchor: 0,
            anchor_center: (first_w / 2.0, 0.0),
            row_shift: vec![0.0; rows],
        }
    }

    fn group_size(&self, g: usize, now: Instant) -> (f32, f32, f32) {
        let group = &self.groups[g];
        let t = group.expand.value(now);
        (
            lerp(COLLAPSED_W, group.expanded_size.0, t),
            lerp(COLLAPSED_H, group.expanded_size.1, t),
            t,
        )
    }

    /// World rect and expansion of every group right now. Each row packs its groups left
    /// to right at their own widths and is as tall as its tallest member, so a group
    /// that grows pushes the rest of its row sideways and the rows below it down. The
    /// anchor group's centre does not move: its row slides around it, and the other
    /// rows keep the horizontal offset they had.
    pub fn layout(&self, now: Instant) -> Vec<(Rect, f32)> {
        let sizes: Vec<_> = (0..self.groups.len())
            .map(|g| self.group_size(g, now))
            .collect();
        let packed = Self::packed_x(&sizes);
        let rows = sizes.len().div_ceil(GROUP_COLS);
        let mut row_y = vec![0.0f32; rows];
        let mut y = 0.0;
        for (r, row) in sizes.chunks(GROUP_COLS).enumerate() {
            let h = row.iter().fold(0.0f32, |h, size| h.max(size.1));
            row_y[r] = y + h / 2.0;
            y += h + GROUP_GAP;
        }
        let anchor_row = self.anchor / GROUP_COLS;
        let dy = self.anchor_center.1 - row_y[anchor_row];
        sizes
            .iter()
            .enumerate()
            .map(|(g, &(w, h, t))| {
                let row = g / GROUP_COLS;
                let dx = if row == anchor_row {
                    self.anchor_center.0 - packed[self.anchor]
                } else {
                    self.row_shift[row]
                };
                (Rect::centered(packed[g] + dx, row_y[row] + dy, w, h), t)
            })
            .collect()
    }

    /// Centre x of every group when each row is packed from x = 0.
    fn packed_x(sizes: &[(f32, f32, f32)]) -> Vec<f32> {
        let mut centers = Vec::with_capacity(sizes.len());
        for row in sizes.chunks(GROUP_COLS) {
            let mut x = 0.0;
            for size in row {
                centers.push(x + size.0 / 2.0);
                x += size.0 + GROUP_GAP;
            }
        }
        centers
    }

    /// World rect of a node given its group's rect and expansion: it grows out of the
    /// group's centre as the group opens.
    pub fn node_rect(&self, n: usize, group: &(Rect, f32)) -> Rect {
        let node = &self.nodes[n];
        let (gx, gy) = group.0.center();
        let t = group.1;
        let scale = lerp(0.35, 1.0, t);
        Rect::centered(
            gx + node.slot.0 * t,
            gy + node.slot.1 * t,
            NODE_W * scale,
            NODE_H * scale,
        )
    }

    pub fn toggle_group(&mut self, g: usize, now: Instant, dur: Duration) {
        // Pin the toggled group where it is now before the layout starts to move, and
        // leave the row that was pinned until now at the offset it has reached.
        let layout = self.layout(now);
        let rect = layout[g].0;
        let sizes: Vec<_> = (0..self.groups.len())
            .map(|g| self.group_size(g, now))
            .collect();
        let packed = Self::packed_x(&sizes);
        self.row_shift[self.anchor / GROUP_COLS] =
            layout[self.anchor].0.center().0 - packed[self.anchor];
        self.anchor = g;
        self.anchor_center = rect.center();
        let target = if self.groups[g].expand.target() > 0.5 {
            0.0
        } else {
            1.0
        };
        self.groups[g].expand.retarget(target, dur, now);
    }

    pub fn layout_animating(&self, now: Instant) -> bool {
        self.groups.iter().any(|g| g.expand.active(now))
    }

    pub fn bounds(&self, now: Instant) -> Rect {
        let layout = self.layout(now);
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for (rect, _) in &layout {
            x0 = x0.min(rect.x);
            y0 = y0.min(rect.y);
            x1 = x1.max(rect.x + rect.w);
            y1 = y1.max(rect.y + rect.h);
        }
        Rect {
            x: x0,
            y: y0,
            w: x1 - x0,
            h: y1 - y0,
        }
    }
}
