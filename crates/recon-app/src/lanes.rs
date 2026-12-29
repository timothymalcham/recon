//! Where the steps of a path go: down the page in the order they run, each in
//! the lane of the package it is in, with a wire from one to the next.

use crate::geom::Rect;

pub const CARD_H: f32 = 68.0;
const GAP: f32 = 10.0;
const INSET: f32 = 12.0;
/// How far into a card a wire comes down.
const DROP: f32 = 25.0;
/// Under these a path is scrolled instead of squeezed further.
const NARROW: f32 = 188.0;
const TIGHT: f32 = 84.0;

pub struct Wire {
    pub points: Vec<(f32, f32)>,
    /// The step it goes to.
    pub to: usize,
}

pub struct Lanes {
    /// The lanes, in the order the path first comes to them.
    pub lanes: Vec<Rect>,
    pub cards: Vec<Rect>,
    pub wires: Vec<Wire>,
    /// Where what the path ends in is written, under the last card.
    pub end: (f32, f32),
    /// How much there is, which may be more than there is room for.
    pub size: (f32, f32),
}

/// Lays out steps by the lane each is in, lanes numbered from 0 as they are
/// first come to.
pub fn lay(lane_of: &[usize], w: f32, h: f32) -> Lanes {
    let n = lane_of.len().max(1) as f32;
    let cols = lane_of.iter().max().map_or(1, |m| m + 1);
    let gaps = GAP * (cols - 1) as f32;
    let lane_w = ((w - 24.0 - gaps) / cols as f32).clamp(NARROW, 400.0).floor();
    let wide = lane_w * cols as f32 + gaps;
    let left = ((w - wide) / 2.0).max(INSET).floor();
    let pitch = ((h - 12.0 - CARD_H - 48.0 - 44.0) / n).clamp(TIGHT, 112.0).floor();
    let tall = 48.0 + pitch * n + 36.0;
    let lanes: Vec<Rect> = (0..cols).map(|c| Rect { x: left + c as f32 * (lane_w + GAP), y: 12.0, w: lane_w, h: tall }).collect();
    let cards: Vec<Rect> = lane_of.iter().enumerate().map(|(i, &c)| Rect { x: lanes[c].x + INSET, y: 56.0 + i as f32 * pitch, w: lane_w - 24.0, h: CARD_H }).collect();
    let wires = cards
        .windows(2)
        .enumerate()
        .map(|(i, pair)| {
            let (a, b) = (pair[0], pair[1]);
            let points = if lane_of[i] == lane_of[i + 1] {
                vec![(a.x + DROP, a.y + a.h), (b.x + DROP, b.y - 5.0)]
            } else {
                let out = if b.x > a.x { a.x + a.w } else { a.x };
                vec![(out, a.y + a.h / 2.0), (b.x + DROP, a.y + a.h / 2.0), (b.x + DROP, b.y - 5.0)]
            };
            Wire { points, to: i + 1 }
        })
        .collect();
    let last = cards.last().copied().unwrap_or_default();
    let end = (last.x + DROP, last.y + last.h + 18.0);
    Lanes { lanes, cards, wires, end, size: (left + wide + INSET, 12.0 + tall + 68.0) }
}

/// The part of a wire's length up to `t`, from its start.
pub fn first(points: &[(f32, f32)], t: f32) -> Vec<(f32, f32)> {
    let long = |a: (f32, f32), b: (f32, f32)| (b.0 - a.0).hypot(b.1 - a.1);
    let mut left = points.windows(2).map(|p| long(p[0], p[1])).sum::<f32>() * t.clamp(0.0, 1.0);
    let mut out = vec![points[0]];
    for p in points.windows(2) {
        let len = long(p[0], p[1]);
        if left >= len {
            out.push(p[1]);
            left -= len;
        } else {
            let k = left / len.max(0.001);
            out.push((p[0].0 + (p[1].0 - p[0].0) * k, p[0].1 + (p[1].1 - p[0].1) * k));
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_go_down_the_page_each_in_its_lane() {
        let l = lay(&[0, 0, 1, 1, 2], 1192.0, 860.0);
        assert_eq!((l.lanes.len(), l.cards.len(), l.wires.len()), (3, 5, 4));
        assert!(l.cards.windows(2).all(|c| c[1].y >= c[0].y + c[0].h), "a card covers the one before it");
        for (card, lane) in l.cards.iter().zip([0, 0, 1, 1, 2]) {
            let lane = &l.lanes[lane];
            assert!(card.x > lane.x && card.x + card.w < lane.x + lane.w && card.y + card.h < lane.y + lane.h);
        }
        assert!(l.size.0 <= 1192.0 && l.size.1 <= 860.0, "five steps fit: {:?}", l.size);
        // Down within a lane, out of the side to another.
        assert_eq!((l.wires[0].points.len(), l.wires[1].points.len()), (2, 3));
    }

    #[test]
    fn a_long_path_is_scrolled_and_not_squeezed() {
        let l = lay(&[0, 1, 2, 3, 4, 5, 6, 0, 1, 2, 3, 4, 5, 6], 712.0, 600.0);
        assert!(l.size.0 > 712.0 && l.size.1 > 600.0);
        assert!(l.lanes.iter().all(|r| r.w >= NARROW));
        assert!(l.cards.windows(2).all(|c| c[1].y - c[0].y >= TIGHT));
        let one = lay(&[0], 712.0, 600.0);
        assert!(one.wires.is_empty() && one.end.1 > one.cards[0].y + CARD_H);
    }

    #[test]
    fn a_wire_is_drawn_from_its_start() {
        let wire = [(0.0, 0.0), (10.0, 0.0), (10.0, 10.0)];
        assert_eq!(first(&wire, 0.25), [(0.0, 0.0), (5.0, 0.0)]);
        assert_eq!(first(&wire, 0.75), [(0.0, 0.0), (10.0, 0.0), (10.0, 5.0)]);
        assert_eq!(first(&wire, 1.0), wire);
    }
}
