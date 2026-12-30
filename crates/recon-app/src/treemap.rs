//! Where the blocks of a view go: each as large as the code in it, those of
//! one heading side by side, and in each block its own parts.

use crate::geom::Rect;
use crate::scene::{Part, View};

const SIDE: f32 = 16.0;
const TOP: f32 = 14.0;
/// The height of a heading, and the space between blocks.
const LABEL: f32 = 34.0;
const GAP: f32 = 10.0;
/// A heading's blocks are never squeezed flatter than this, which leaves room
/// for a row of their parts, or in a low window only for their names.
const FLAT: f32 = 88.0;
const FLATTEST: f32 = 52.0;
const LOW: f32 = 460.0;
/// What is left over is drawn at its size up to this much of the rest of the
/// map, and of the block it is in: it says little for the room it would take.
const LEFT_OVER: f32 = 0.08;
const MORE: f32 = 0.3;
/// A part gets a cell of its own if it would be at least this many square pixels.
const ROOM: f32 = 4200.0;
/// The least width and height of a block, and of a part of one, with its name in it.
const NAMED: (f32, f32) = (84.0, 34.0);
const PART: (f32, f32) = (64.0, 30.0);
/// How tall the part of a block with its name in it is, over its parts.
pub const HEAD: f32 = 38.0;
/// A name longer than this may be cut.
const LONG: f32 = 160.0;
/// And in a block that would show little of what is in it, one longer than this.
const CUT: f32 = 80.0;
/// What says how many more there are is at least this wide beside the others.
const REST: f32 = 86.0;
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

/// How large each block of a heading is drawn, before there is room for its name.
fn drawn(blocks: &[crate::scene::Block]) -> Vec<f32> {
    let named: f32 = blocks.iter().filter(|b| !b.part.rest).map(|b| b.size as f32).sum();
    blocks.iter().map(|b| if b.part.rest && named > 0.0 { (b.size as f32).min(named * LEFT_OVER) } else { b.size as f32 }).collect()
}

/// Divides a rectangle by size so that each piece is as near square as can be.
/// `sizes` go largest first, but for what is left over; the pieces come back
/// in the same order.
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

/// The width a cell needs for a name in it to be read whole, near enough: the
/// map is laid out without measuring text.
fn wide(name: &str) -> f32 {
    (name.chars().count() as f32 * 7.0 + 20.0).min(LONG)
}

/// Lays a view out in a space this wide and tall.
pub fn plan(view: &View, w: f32, h: f32) -> Plan {
    let mut out = Plan::default();
    let labels = view.bands.iter().filter(|b| !b.name.is_empty()).count() as f32 * LABEL;
    let inner = (h - TOP - SIDE - labels - GAP * view.bands.len().saturating_sub(1) as f32).max(1.0);
    let totals: Vec<f32> = view.bands.iter().map(|b| drawn(&b.blocks).iter().sum()).collect();
    let all: f32 = totals.iter().sum::<f32>().max(1.0);
    // The thin ones are given what they need, and the others share what is left.
    let flat = if inner < LOW { FLATTEST } else { FLAT }.min(inner / view.bands.len().max(1) as f32);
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
        order.sort_by_key(|&i| (band.blocks[i].part.rest, std::cmp::Reverse(band.blocks[i].size)));
        let drawn = drawn(&band.blocks);
        // What is too small to be read is drawn larger, by as little as gives
        // it room for its name. Where there is no room for all of them, as
        // many as can be.
        let mut sizes: Vec<f32> = order.iter().map(|&i| drawn[i].max(total * 0.004)).collect();
        let (mut rects, mut fewest) = (Vec::new(), usize::MAX);
        for _ in 0..24 {
            let tried = squarify(&sizes, &area);
            let short = |(&i, r): (&usize, &Rect)| r.w - GAP < NAMED.0.max(wide(&band.blocks[i].name) + 10.0) || r.h - GAP < NAMED.1;
            let cut: Vec<usize> = order.iter().zip(&tried).enumerate().filter(|(_, at)| short(*at)).map(|(n, _)| n).collect();
            if cut.len() < fewest {
                (rects, fewest) = (tried, cut.len());
            }
            // Past this the map would no longer show what is large and what is not.
            if cut.is_empty() || sizes.iter().sum::<f32>() > total * 1.3 {
                break;
            }
            for n in cut {
                sizes[n] *= 1.25;
            }
        }
        for (&i, r) in order.iter().zip(rects) {
            let block = &band.blocks[i];
            let r = snapped(Rect { w: r.w - GAP, h: r.h - GAP, ..r });
            let open = !block.kids.is_empty() && r.h > HEAD + PART.1 + 14.0 && r.w > NAMED.0;
            out.cells.push(Cell { part: block.part, block: None, rect: r, size: block.size, count: block.holds.len(), open });
            if open {
                let at = out.cells.len();
                parts(block, Rect { x: r.x + 6.0, y: r.y + HEAD, w: r.w - 12.0, h: r.h - HEAD - 6.0 }, &mut out.cells);
                // None had room.
                out.cells[at - 1].open = out.cells.len() > at;
            }
        }
        y += tall + GAP;
    }
    out
}

/// The parts of a block: the larger ones by size, and one cell for all the
/// rest, which is never most of it. Where whole names would leave most of
/// the block out, long ones are cut.
fn parts(block: &crate::scene::Block, area: Rect, out: &mut Vec<Cell>) {
    let (mut cells, left) = divided(block, area, LONG);
    if left * 2 > block.size {
        let (cut, less) = divided(block, area, CUT);
        if less < left {
            cells = cut;
        }
    }
    out.append(&mut cells);
}

/// The parts of a block with this much room for a name at the most, and how
/// much of it is in none of them.
fn divided(block: &crate::scene::Block, area: Rect, longest: f32) -> (Vec<Cell>, u64) {
    let cell = |part, r: Rect, size, count| Cell { part, block: Some(block.part), rect: snapped(Rect { x: r.x + 2.0, y: r.y + 2.0, w: r.w - 4.0, h: r.h - 4.0 }), size, count, open: false };
    let total = block.count.max(block.kids.len());
    let mut shown: Vec<usize> = (0..block.kids.len().min(MOST)).collect();
    // Fewer, until each has room for its name.
    loop {
        let used: u64 = shown.iter().map(|&k| block.kids[k].size).sum();
        let left = block.size.saturating_sub(used);
        let count = total - shown.len();
        let share = (left as f32 / block.size.max(1) as f32).min(MORE);
        let (mut kids, mut over) = (area, None);
        if count > 0 && left > 0 {
            if shown.is_empty() {
                over = Some(area);
            } else if area.w > area.h && (area.w * share >= REST || area.h < PART.1 * 2.0 + 8.0) {
                // Beside the others, as it has to be where only one row fits.
                let w = (area.w * share).max(REST);
                kids.w = (kids.w - w).max(1.0);
                over = Some(Rect { x: area.x + kids.w, w, ..area });
            } else {
                let h = (area.h * share).max(PART.1);
                kids.h -= h;
                over = Some(Rect { y: area.y + kids.h, h, ..area });
            }
        }
        let sizes: Vec<f32> = shown.iter().map(|&k| block.kids[k].size as f32).collect();
        let rects = squarify(&sizes, &kids);
        // The smallest of those without room for theirs goes in with the rest.
        let short = |(&k, r): (&usize, &Rect)| r.w - 4.0 < PART.0.max(wide(&block.kids[k].name).min(longest)) || r.h - 4.0 < PART.1 || r.w * r.h < ROOM;
        if let Some(n) = shown.iter().zip(&rects).rposition(short) {
            shown.remove(n);
            continue;
        }
        let mut out = Vec::new();
        // Where nothing has room, a box that says only how many there are is
        // a box too many: the block is drawn whole.
        if let Some(r) = over.filter(|_| !shown.is_empty() || count == 1 && !block.part.rest) {
            // One thing is called by its name.
            match block.kids.iter().enumerate().find(|(k, _)| count == 1 && !shown.contains(k)) {
                Some((_, kid)) => out.push(cell(Part::of(kid.item), r, kid.size, 0)),
                None => out.push(cell(Part::rest(block.part.item), r, left, count)),
            }
        }
        out.extend(shown.iter().map(|&k| &block.kids[k]).zip(rects).map(|(kid, r)| cell(Part::of(kid.item), r, kid.size, 0)));
        return (out, left);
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
    fn a_part_with_its_own_cell_has_room_for_its_name() {
        let mut view = view();
        let long = ["a_very_long_name_of_a_file.rs", "another_name_that_is_long.rs", "short.rs"];
        for (kid, name) in view.bands[0].blocks[0].kids.iter_mut().zip(long) {
            kid.name = name.into();
        }
        for w in [420.0, 712.0, 1192.0] {
            let plan = plan(&view, w, 560.0);
            let first = &view.bands[0].blocks[0];
            for c in plan.cells.iter().filter(|c| c.block == Some(first.part) && !c.part.rest) {
                let kid = first.kids.iter().find(|k| k.item == c.part.item).unwrap();
                // On whole pixels, which may take one off.
                assert!(c.rect.w + 1.0 >= wide(&kid.name), "{} in {:?}", kid.name, c.rect);
            }
        }
    }

    #[test]
    fn what_is_left_over_comes_last_and_is_not_most_of_it() {
        let mut view = view();
        let mut small = block(9, &[30_000, 20_000]);
        small.part = Part::rest(0);
        view.bands[1].blocks.insert(0, small);
        // A great many parts of much the same size.
        view.bands[0].blocks[1] = block(2, &[400; 60]);
        let plan = plan(&view, 1192.0, 860.0);
        let area = |c: &Cell| c.rect.w * c.rect.h;
        let last = plan.cells.iter().rev().find(|c| c.block.is_none()).unwrap();
        assert_eq!(last.part, Part::rest(0));
        assert!(plan.cells.iter().filter(|c| c.block.is_none() && c.part != last.part).all(|c| area(c) > area(last)));
        let (all, more) = (plan.cell(Part::of(2)).unwrap(), plan.cell(Part::rest(2)).unwrap());
        assert!(all.open && area(more) < area(all) * 0.4, "{more:?} in {all:?}");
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

    #[test]
    fn a_low_block_shows_what_fits_in_one_row() {
        let mut out = Vec::new();
        parts(&block(1, &[250; 50]), Rect { x: 0.0, y: 0.0, w: 270.0, h: 40.0 }, &mut out);
        assert!(out.iter().any(|c| !c.part.rest) && out.iter().any(|c| c.part.rest), "{out:?}");
        assert!(out.iter().all(|c| c.rect.x + c.rect.w <= 270.0 && c.rect.y + c.rect.h <= 40.0));
    }

    #[test]
    fn a_long_name_does_not_leave_a_block_empty() {
        let mut long = block(1, &[1200, 500, 400, 300, 200, 100]);
        for kid in &mut long.kids {
            kid.name = format!("features.repository.with-a-long-name-{}.ts", kid.item);
        }
        let mut out = Vec::new();
        parts(&long, Rect { x: 0.0, y: 0.0, w: 230.0, h: 150.0 }, &mut out);
        assert!(out.iter().filter(|c| !c.part.rest).count() >= 2, "{out:?}");
        assert!(out.iter().any(|c| c.part == Part::of(long.kids[0].item)));
    }
}
