//! Where the blocks of a view go: each as large as the code in it, those of
//! one heading side by side, and in each block its own parts.

use crate::geom::Rect;
use crate::scene::{Part, View};

const SIDE: f32 = 12.0;
const TOP: f32 = 8.0;
/// The height of a heading, and the space between blocks.
const LABEL: f32 = 18.0;
const GAP: f32 = 6.0;
/// A heading's blocks are never squeezed flatter than this.
const FLAT: f32 = 44.0;
/// A part gets a cell of its own if it would be at least this many square pixels.
const ROOM: f32 = 3600.0;
/// The least width and height of a block, and of a part of one, with its name in it.
const NAMED: (f32, f32) = (72.0, 26.0);
const PART: (f32, f32) = (56.0, 22.0);
/// A block is divided into this many at most: more are not read, only looked at.
const MOST: usize = 30;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cell {
    pub part: Part,
    /// The block it is a part of. None for a block.
    pub block: Option<Part>,
    pub rect: Rect,
    pub size: u64,
    /// For what is left of a block: how many things that is.
    pub count: usize,
    /// For a block: it has room for its name in the large size.
    pub big: bool,
    /// For a block: its parts are drawn in it.
    pub open: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Plan {
    /// The headings, and where each is written.
    pub heads: Vec<(&'static str, f32, f32)>,
    /// Blocks, each followed by its parts.
    pub cells: Vec<Cell>,
}

impl Plan {
    pub fn cell(&self, part: Part) -> Option<&Cell> {
        self.cells.iter().find(|c| c.part == part)
    }
    /// What is at a point: the part of a block if there is one there.
    pub fn at(&self, x: f32, y: f32) -> Option<&Cell> {
        self.cells.iter().rev().find(|c| c.rect.contains(x, y))
    }
}

/// Divides a rectangle by size so that each piece is as near square as can be.
/// `sizes` go largest first; the pieces come back in the same order.
pub fn squarify(sizes: &[f32], area: &Rect) -> Vec<Rect> {
    let mut out = Vec::with_capacity(sizes.len());
    let Rect { mut x, mut y, mut w, mut h } = *area;
    let mut sum: f32 = sizes.iter().sum();
    let mut at = 0;
    while at < sizes.len() {
        let side = w.min(h).max(0.001);
        let unit = (w * h) / sum.max(0.001);
        // Takes as many into this strip as make its worst piece better.
        let worst = |of: &[f32]| {
            let thick = (of.iter().sum::<f32>() * unit / side).max(0.001);
            of.iter().map(|v| (v * unit / thick).max(0.001)).map(|l| (l / thick).max(thick / l)).fold(0.0, f32::max)
        };
        let mut n = 1;
        while at + n < sizes.len() && worst(&sizes[at..at + n + 1]) <= worst(&sizes[at..at + n]) {
            n += 1;
        }
        let strip = &sizes[at..at + n];
        let total: f32 = strip.iter().sum();
        let thick = if at + n == sizes.len() { w.max(h).min(total * unit / side) } else { total * unit / side };
        let mut along = 0.0;
        for v in strip {
            let len = side * v / total.max(0.001);
            out.push(if w >= h { Rect { x, y: y + along, w: thick, h: len } } else { Rect { x: x + along, y, w: len, h: thick } });
            along += len;
        }
        if w >= h {
            x += thick;
            w -= thick;
        } else {
            y += thick;
            h -= thick;
        }
        sum -= total;
        at += n;
    }
    out
}

/// On whole pixels, so that edges are sharp and neighbours line up.
fn snapped(r: Rect) -> Rect {
    let (x, y) = (r.x.round(), r.y.round());
    Rect { x, y, w: ((r.x + r.w).round() - x).max(0.0), h: ((r.y + r.h).round() - y).max(0.0) }
}

/// How tall the heading of a block is, by whether it is a large one.
pub fn head(big: bool) -> f32 {
    if big { 32.0 } else { 26.0 }
}

/// Lays a view out in a space this wide and tall.
pub fn plan(view: &View, w: f32, h: f32) -> Plan {
    let mut out = Plan::default();
    let labels = view.bands.iter().filter(|b| !b.name.is_empty()).count() as f32 * LABEL;
    let inner = (h - TOP - SIDE - labels - GAP * view.bands.len().saturating_sub(1) as f32).max(1.0);
    let totals: Vec<f32> = view.bands.iter().map(|b| b.blocks.iter().map(|b| b.size as f32).sum()).collect();
    let all: f32 = totals.iter().sum::<f32>().max(1.0);
    // The thin ones are given what they need, and the others share what is left.
    let flat = FLAT.min(inner / view.bands.len().max(1) as f32);
    let thin = |t: &f32| inner * t / all < flat;
    let (taken, shared) = (totals.iter().filter(|t| thin(t)).count() as f32 * flat, totals.iter().filter(|t| !thin(t)).sum::<f32>().max(1.0));
    let mut y = TOP;
    for (band, total) in view.bands.iter().zip(&totals) {
        let tall = if thin(total) { flat } else { (inner - taken) * total / shared };
        if !band.name.is_empty() {
            out.heads.push((band.name, SIDE, y));
            y += LABEL;
        }
        // Laid out with a gap's worth over on the right and below, which is
        // then taken off each: every space between two is one gap.
        let area = Rect { x: SIDE, y, w: w - SIDE * 2.0 + GAP, h: tall + GAP };
        let mut order: Vec<usize> = (0..band.blocks.len()).collect();
        order.sort_by_key(|&i| std::cmp::Reverse(band.blocks[i].size));
        // What is too small to be read is drawn larger, by as little as gives it room for a name.
        let mut least = total * 0.004;
        let mut rects = Vec::new();
        for _ in 0..10 {
            let sizes: Vec<f32> = order.iter().map(|&i| (band.blocks[i].size as f32).max(least)).collect();
            rects = squarify(&sizes, &area);
            if rects.iter().all(|r| r.w - GAP >= NAMED.0 && r.h - GAP >= NAMED.1) {
                break;
            }
            least *= 1.35;
        }
        for (&i, r) in order.iter().zip(rects) {
            let block = &band.blocks[i];
            let r = snapped(Rect { w: r.w - GAP, h: r.h - GAP, ..r });
            let big = r.w > 220.0 && r.h > 150.0;
            let open = !block.kids.is_empty() && r.h > 62.0 && r.w > 60.0;
            out.cells.push(Cell { part: block.part, block: None, rect: r, size: block.size, count: block.holds.len(), big, open });
            if open {
                let at = out.cells.len();
                let top = head(big);
                parts(block, Rect { x: r.x + 4.0, y: r.y + top, w: r.w - 8.0, h: r.h - top - 4.0 }, &mut out.cells);
                // None had room.
                out.cells[at - 1].open = out.cells.len() > at;
            }
        }
        y += tall + GAP;
    }
    out
}

/// The parts of a block: the larger ones each at its size, and one cell at its
/// true size for all the rest.
fn parts(block: &crate::scene::Block, area: Rect, out: &mut Vec<Cell>) {
    let unit = area.w * area.h / block.size.max(1) as f32;
    let cell = |part, r: Rect, size, count| Cell { part, block: Some(block.part), rect: snapped(Rect { x: r.x + 1.0, y: r.y + 1.0, w: r.w - 2.0, h: r.h - 2.0 }), size, count, big: false, open: false };
    let total = block.count.max(block.kids.len());
    let mut shown = block.kids.iter().take(MOST).take_while(|k| k.size as f32 * unit >= ROOM).count();
    // Fewer, until each has room for its name.
    loop {
        let used: u64 = block.kids[..shown].iter().map(|k| k.size).sum();
        let left = block.size.saturating_sub(used);
        let count = total - shown;
        let share = left as f32 / block.size.max(1) as f32;
        let (mut kids, mut over) = (area, None);
        if count > 0 && left > 0 {
            if shown == 0 {
                over = Some(area);
            } else if area.w * share >= PART.0 && area.w > area.h {
                kids.w -= area.w * share;
                over = Some(Rect { x: area.x + kids.w, w: area.w * share, ..area });
            } else {
                let h = (area.h * share).max(PART.1);
                kids.h -= h;
                over = Some(Rect { y: area.y + kids.h, h, ..area });
            }
        }
        let sizes: Vec<f32> = block.kids[..shown].iter().map(|k| k.size as f32).collect();
        let rects = squarify(&sizes, &kids);
        if shown > 0 && rects.iter().any(|r| r.w < PART.0 || r.h < PART.1) {
            shown -= 1;
            continue;
        }
        // A block that is nothing but what was too small says how many itself.
        if let Some(r) = over.filter(|_| shown > 0 || !block.part.rest) {
            // One thing is called by its name.
            match block.kids.get(shown).filter(|_| count == 1) {
                Some(kid) => out.push(cell(Part::of(kid.item), r, kid.size, 0)),
                None => out.push(cell(Part::rest(block.part.item), r, left, count)),
            }
        }
        out.extend(block.kids.iter().zip(rects).map(|(kid, r)| cell(Part::of(kid.item), r, kid.size, 0)));
        return;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::{Band, Block, Kid};

    fn block(item: usize, kids: &[u64]) -> Block {
        let kids: Vec<Kid> = kids.iter().enumerate().map(|(n, &size)| Kid { item: item * 100 + n, name: format!("k{n}"), size }).collect();
        Block { part: Part::of(item), name: format!("b{item}"), size: kids.iter().map(|k| k.size).sum(), count: kids.len(), kids, holds: Vec::new() }
    }

    fn view() -> View {
        let apps = Band { name: "Apps", blocks: vec![block(1, &[40_000, 20_000, 9_000, 300, 200, 100]), block(2, &[9_000, 800])] };
        let lib = Band { name: "Used by everything", blocks: vec![block(3, &[3_000, 100]), block(4, &[2_000])] };
        View { bands: vec![apps, lib], tests: 0 }
    }

    #[test]
    fn pieces_fill_the_space_in_proportion() {
        let area = Rect { x: 10.0, y: 20.0, w: 600.0, h: 400.0 };
        let sizes = [500.0, 300.0, 120.0, 50.0, 20.0, 10.0];
        let rects = squarify(&sizes, &area);
        for (r, v) in rects.iter().zip(sizes) {
            assert!((r.w * r.h - v * 240.0).abs() < 1.0, "{r:?} for {v}");
            assert!(r.x >= 9.9 && r.y >= 19.9 && r.x + r.w <= 610.1 && r.y + r.h <= 420.1);
            assert!((r.w / r.h).max(r.h / r.w) < 6.0, "a sliver: {r:?}");
        }
        assert!(squarify(&[], &area).is_empty());
    }

    #[test]
    fn nothing_overlaps_and_everything_is_inside_its_block() {
        for (w, h) in [(1192.0, 860.0), (712.0, 860.0), (420.0, 500.0)] {
            let plan = plan(&view(), w, h);
            assert_eq!(plan.heads.iter().map(|h| h.0).collect::<Vec<_>>(), ["Apps", "Used by everything"]);
            let blocks: Vec<&Cell> = plan.cells.iter().filter(|c| c.block.is_none()).collect();
            for (i, a) in blocks.iter().enumerate() {
                assert!(a.rect.x >= 0.0 && a.rect.x + a.rect.w <= w && a.rect.y + a.rect.h <= h, "{a:?} in {w}x{h}");
                assert!(blocks[i + 1..].iter().all(|b| !a.rect.intersects(&b.rect)), "{a:?}");
            }
            for c in plan.cells.iter().filter(|c| c.block.is_some()) {
                let b = plan.cell(c.block.unwrap()).unwrap().rect;
                assert!(c.rect.x >= b.x && c.rect.y >= b.y && c.rect.x + c.rect.w <= b.x + b.w && c.rect.y + c.rect.h <= b.y + b.h, "{c:?} in {b:?}");
            }
        }
    }

    #[test]
    fn parts_with_no_room_share_one_cell_that_says_how_many() {
        let plan = plan(&view(), 1192.0, 860.0);
        let rest = plan.cell(Part::rest(1)).expect("three small parts");
        assert_eq!((rest.count, rest.size), (3, 600));
        let inside = plan.at(rest.rect.x + 2.0, rest.rect.y + 2.0).unwrap();
        assert_eq!(inside.part, Part::rest(1));
        assert_eq!(plan.at(2.0, 2.0), None);
    }
}
