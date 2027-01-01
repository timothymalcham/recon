//! Where everything on the map goes: a card for each thing on the way down
//! to what is open, side by side, with what is in it listed on it, each as
//! tall as it is large. No GPUI types: `cards` draws it.

use std::collections::{HashMap, HashSet};

use crate::geom::Rect;
use crate::scene::{Column, Entry, Part, VALUES, View};

const SIDE: f32 = 16.0;
/// Under the last card, and between two cards of one column.
const FOOT: f32 = 8.0;
const STACK: f32 = 12.0;
/// Between two columns, where the lines run, and in a narrow window.
const GAP: f32 = 64.0;
const GAP_NARROW: f32 = 48.0;
const NARROW: f32 = 1100.0;
/// The least there has to be for the card of what is open, and for each before it.
const LAST: f32 = 340.0;
const EARLIER: f32 = 188.0;
/// How wide the packages are, with one card after them and with more.
const FIRST: (f32, f32) = (280.0, 190.0);
/// From here on a card has room to say what things are for.
pub const WIDE: f32 = 300.0;
/// How tall the smallest thing on a list is, and a heading over some of them.
pub const ROW: f32 = 26.0;
const FIRST_ROW: f32 = 28.0;
/// How tall the largest thing on a list is, if it is that much larger than
/// the smallest: at most, and at least, for which others give up their places.
const MOST: f32 = 130.0;
const LEAST: f32 = 68.0;
/// Each package is a card: how far apart they are, and how tall the largest
/// is beside what is open where they do not all fit, if it is that much larger
/// than the smallest.
const APART: f32 = 4.0;
const TALL: f32 = 84.0;
/// Less than this and it could not be told from the smallest.
const TOLD: f32 = 44.0;
const HEADING: f32 = 22.0;
/// Where a list starts, from the left edge of its card, which is where the name
/// of the card does, and the middle of what lines end at.
pub const LIST: f32 = 16.0;
pub const DOT: f32 = 8.0;
/// How far a row stands off the edges of its card.
const INSET: f32 = 6.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The packages, over the whole window.
    Home,
    /// The packages, beside what is open.
    First,
    /// What is in something that is open.
    Inner,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub part: Part,
    pub name: String,
    pub size: u64,
    /// For the row that stands for the rest: how many things that is, or
    /// none if they are all listed and it puts them away again.
    pub count: usize,
    pub rect: Rect,
    /// Where a click means this row, which may be more than what is drawn.
    pub hit: Rect,
    pub open: bool,
    pub band: bool,
    pub test: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Card {
    pub kind: Kind,
    /// What it lists the parts of, and which of several cards for that it is.
    pub of: usize,
    pub group: usize,
    pub rect: Rect,
    pub title: String,
    pub size: u64,
    /// What it is for is said under its name.
    pub said: bool,
    /// The last on the way down.
    pub last: bool,
    /// Where its rows are to be seen. They may go on beyond it.
    pub body: Rect,
    /// How tall all of its rows are, and how far down them the reader is.
    pub height: f32,
    pub scroll: f32,
    pub rows: Vec<Row>,
    /// The headings between rows.
    pub heads: Vec<(&'static str, f32)>,
    /// How much of a row its name has. Measured when it is first drawn.
    pub name_w: f32,
}

impl Card {
    pub fn wide(&self) -> bool {
        self.rect.w >= WIDE
    }
    pub fn open_row(&self) -> Option<&Row> {
        self.rows.iter().find(|r| r.open)
    }
}

#[derive(Clone, Debug, Default)]
pub struct Plan {
    pub cards: Vec<Card>,
    /// The columns, each with what it is of and where the wheel moves it.
    pub panes: Vec<(usize, Rect)>,
    /// How far down each is, as far as it goes.
    pub scrolls: HashMap<usize, f32>,
}

impl Plan {
    pub fn row(&self, part: Part) -> Option<&Row> {
        self.cards.iter().flat_map(|c| &c.rows).find(|r| r.part == part)
    }
    /// Where a part is drawn.
    pub fn place(&self, part: Part) -> Option<Rect> {
        self.row(part).map(|r| r.rect)
    }
    /// What is at a point.
    pub fn at(&self, x: f32, y: f32) -> Option<Part> {
        let card = self.cards.iter().find(|c| c.rect.contains(x, y))?;
        card.rows.iter().find(|r| card.body.contains(x, y) && r.hit.contains(x, y)).map(|r| r.part)
    }
    pub fn pane_at(&self, x: f32, y: f32) -> Option<usize> {
        self.panes.iter().find(|(_, r)| r.contains(x, y)).map(|p| p.0)
    }
}

/// What the reader has done to the map besides opening things.
pub struct Wanted<'a> {
    /// The room for it, and how much of that something else has the top of.
    pub w: f32,
    pub h: f32,
    pub top: f32,
    /// Called this where the whole repository has no headings.
    pub title: &'a str,
    /// Those that list everything they hold.
    pub full: &'a HashSet<usize>,
    pub scrolls: &'a HashMap<usize, f32>,
    /// Something that has to be in view.
    pub follow: Option<usize>,
}

/// How wide each column is. Fewer come back than there are where they have
/// no room: those that are left out are the first.
fn widths(columns: usize, w: f32) -> (Vec<f32>, f32) {
    let gap = if w < NARROW { GAP_NARROW } else { GAP };
    let room = w - SIDE * 2.0;
    let mut n = columns.max(1);
    while n > 1 && (n - 1) as f32 * (EARLIER + gap) + LAST > room {
        n -= 1;
    }
    let free = room - gap * (n - 1) as f32;
    let spare = free - LAST - EARLIER * (n - 1) as f32;
    // What is opened last has the room, and what is before it steps back.
    let mut out = match n {
        1 => Vec::new(),
        2 => vec![(free * 0.205).clamp(FIRST.1.min(EARLIER + spare), FIRST.0)],
        3 => {
            let first = FIRST.1.min(EARLIER + spare);
            vec![first, (free * 0.317).min(EARLIER + (spare - (first - EARLIER)) * 0.6).max(EARLIER)]
        }
        _ => {
            let mut before = vec![(EARLIER + spare / n as f32).min(206.0); n - 1];
            before[0] = before[0].min(FIRST.1);
            before
        }
    };
    out.iter_mut().for_each(|w| *w = w.round());
    out.push(free - out.iter().sum::<f32>());
    (out, gap)
}

/// Lays the columns out in the room there is.
pub fn plan(columns: &[Column], wanted: &Wanted) -> Plan {
    let mut out = Plan::default();
    let (wide, gap) = widths(columns.len(), wanted.w);
    let folded = columns.len() - wide.len().min(columns.len());
    let mut x = SIDE;
    let alone = columns.len() == 1;
    for (n, (column, &w)) in columns[folded..].iter().zip(&wide).enumerate() {
        let last = n + 1 == wide.len();
        if column.of != 0 {
            inner(column, x, w, last, wanted, &mut out);
        } else {
            stacked(column, x, w, alone, wanted, &mut out);
        }
        x += w + gap;
    }
    out
}

/// Which of a column's rows are listed, by their number, and how many are
/// not. The largest of each section are, up to as many as there is room for,
/// and what is open whatever its size.
fn chosen(column: &Column, room: usize) -> (HashSet<usize>, usize) {
    let mut n = 0;
    let mut sizes: Vec<Vec<(usize, &Entry)>> = Vec::new();
    for section in &column.sections {
        sizes.push(section.rows.iter().enumerate().map(|(k, r)| (n + k, r)).collect());
        n += section.rows.len();
    }
    let all: usize = sizes.iter().map(Vec::len).sum();
    if all <= room {
        return ((0..all).collect(), 0);
    }
    // One row says how many more there are. Each section has its share of the
    // others, and what one has no use for goes to the rest. Constants have
    // what is left once all that does something is listed.
    let mut left = room.saturating_sub(1).max(1);
    let mut share = vec![0; sizes.len()];
    let mut waiting: Vec<usize> = (0..sizes.len()).collect();
    let last = |s: usize| column.sections[s].name == VALUES;
    waiting.sort_by_key(|&s| (last(s), sizes[s].len()));
    while let Some(s) = (!waiting.is_empty()).then(|| waiting.remove(0)) {
        let among = waiting.iter().filter(|&&w| last(s) || !last(w)).count() + 1;
        share[s] = sizes[s].len().min(left / among);
        left -= share[s];
    }
    let mut keep = HashSet::new();
    for (rows, share) in sizes.iter().zip(share) {
        let mut rows: Vec<&(usize, &Entry)> = rows.iter().collect();
        rows.sort_by_key(|(n, r)| (Some(r.item) != column.open, r.test, std::cmp::Reverse(r.size), *n));
        // What is open is listed even where its section has no room at all.
        let share = if column.open.is_some_and(|o| rows.first().is_some_and(|r| r.1.item == o)) { share.max(1) } else { share };
        keep.extend(rows.into_iter().take(share).map(|r| r.0));
    }
    let more = all - keep.len();
    (keep, more)
}

/// How tall each of these is, by its size, for them to fill the room there
/// is. None is too short for its name. They take more than there is where
/// they would not fit, or where nothing could be told from how tall they are.
fn heights(sizes: &[u64], room: f32) -> Vec<f32> {
    let Some(&largest) = sizes.iter().max() else { return Vec::new() };
    let mut order: Vec<usize> = (0..sizes.len()).collect();
    order.sort_by_key(|&n| sizes[n]);
    // From the smallest up, those too small for their share have the least,
    // and the others divide what that leaves.
    let mut left = room;
    let mut total = sizes.iter().map(|&s| s.max(1)).sum::<u64>() as f32;
    let mut unit = 0.0;
    for &n in &order {
        unit = left.max(0.0) / total.max(1.0);
        if sizes[n].max(1) as f32 * unit >= FIRST_ROW {
            break;
        }
        left -= FIRST_ROW;
        total -= sizes[n].max(1) as f32;
    }
    let largest = largest.max(1) as f32;
    let smallest = sizes[order[0]].max(1) as f32;
    if unit * largest < TOLD {
        unit = unit.max(TALL.min(FIRST_ROW * largest / smallest) / largest);
    }
    let mut out: Vec<f32> = sizes.iter().map(|&s| (s as f32 * unit).max(FIRST_ROW).floor()).collect();
    // What the rounding left over.
    let spare = room - out.iter().sum::<f32>();
    if spare > 0.0 {
        out[order[order.len() - 1]] += spare;
    }
    out
}

/// How tall things on a list are: the smallest has one line, `low`, and each
/// of the others is taller by how much larger it is.
#[derive(Clone, Copy)]
struct Scale {
    low: f32,
    smallest: f32,
    /// How much taller for each line of code.
    unit: f32,
}

impl Scale {
    /// The scale for these to be in the room there is, and whether the
    /// largest can be told on it. It is that many times taller as it is
    /// larger if there is room for that, up to `MOST`.
    fn of(sizes: &[u64], room: f32, low: f32) -> (Scale, bool) {
        let size = |s: Option<&u64>| s.copied().unwrap_or(1).max(1) as f32;
        let (largest, smallest) = (size(sizes.iter().max()), size(sizes.iter().min()));
        let beyond: f32 = sizes.iter().map(|&s| s.max(1) as f32 - smallest).sum();
        let whole = (low / smallest).min((MOST - low) / (largest - smallest).max(1.0));
        let least = whole.min((LEAST.min(room / 6.0) - low).max(0.0) / (largest - smallest).max(1.0));
        let unit = ((room - low * sizes.len() as f32) / beyond.max(1.0)).clamp(0.0, whole);
        (Scale { low, smallest, unit: unit.max(least) }, unit >= least)
    }

    fn tall(&self, size: u64) -> f32 {
        (self.low + (size as f32 - self.smallest).max(0.0) * self.unit).floor()
    }
}

/// Which rows of a list there is room for, how many that leaves out, and how
/// tall they are. As many are listed as can be while the largest is still
/// told from the others.
fn fitted(column: &Column, room: f32) -> (HashSet<usize>, usize, Scale) {
    let all: Vec<u64> = column.rows().map(|r| r.size).collect();
    let tried = |n: usize| {
        let (keep, more) = chosen(column, n);
        let sizes: Vec<u64> = keep.iter().map(|&n| all[n]).collect();
        let (scale, told) = Scale::of(&sizes, room - if more > 0 { ROW } else { 0.0 }, ROW);
        (told, (keep, more, scale))
    };
    // The most rows for which that holds.
    let (mut low, mut high) = (3, ((room / ROW).floor() as usize).max(3));
    let whole = tried(high);
    if whole.0 {
        return whole.1;
    }
    while high - low > 1 {
        let middle = (low + high) / 2;
        if tried(middle).0 { low = middle } else { high = middle }
    }
    tried(low).1
}

fn blank() -> Rect {
    Rect::default()
}

/// The row that stands for what is not listed, or puts it away again.
fn more_row(of: usize, count: usize, size: u64) -> Row {
    let name = if count == 0 { "Show fewer".to_string() } else { format!("{count} more") };
    Row { part: Part::rest(of), name, size, count, rect: blank(), hit: blank(), open: false, band: false, test: false }
}

fn row_of(entry: &Entry, open: Option<usize>) -> Row {
    Row { part: Part::of(entry.item), name: entry.name.clone(), size: entry.size, count: 0, rect: blank(), hit: blank(), open: open == Some(entry.item), band: false, test: entry.test }
}

/// How far down a list to be, for this much of it to be in view.
fn followed(scroll: f32, view: f32, height: f32, row: Option<(f32, f32)>) -> f32 {
    let scroll = match row {
        Some((from, _)) if from < scroll => from,
        Some((from, to)) if to > scroll + view => (to - view).min(from),
        _ => scroll,
    };
    scroll.clamp(0.0, (height - view).max(0.0))
}

/// The card of something that is open.
fn inner(column: &Column, x: f32, w: f32, last: bool, wanted: &Wanted, out: &mut Plan) {
    let y = wanted.top + SIDE;
    let room = wanted.h - y - FOOT;
    let said = column.said && w >= WIDE;
    let head = 14.0 + 22.0 + if said { 17.0 } else { 0.0 } + 12.0;
    let named = column.sections.iter().filter(|s| !s.name.is_empty()).count();
    let headings = named as f32 * HEADING + named.saturating_sub(1) as f32 * 8.0;
    let view = (room - head - 10.0).max(ROW * 3.0);
    let (keep, more, scale) = fitted(column, view - headings);
    let full = more > 0 && wanted.full.contains(&column.of);

    let mut left = 0;
    let mut rows = Vec::new();
    let mut heads = Vec::new();
    let (mut at, mut n) = (0.0, 0);
    for (s, section) in column.sections.iter().enumerate() {
        let any = section.rows.iter().enumerate().any(|(k, _)| full || keep.contains(&(n + k)));
        if !section.name.is_empty() && any {
            at += if s > 0 && at > 0.0 { 8.0 } else { 0.0 };
            heads.push((section.name, at));
            at += HEADING;
        }
        let mut band = true;
        for entry in &section.rows {
            let kept = keep.contains(&n);
            n += 1;
            if !kept {
                left += entry.size;
            }
            if kept || full {
                let h = scale.tall(entry.size);
                let rect = Rect { x: x + LIST, y: at, w: w - LIST - INSET, h };
                rows.push(Row { rect, hit: Rect { x: x + INSET, w: w - INSET * 2.0, ..rect }, band, ..row_of(entry, column.open) });
                band = !band;
                at += h;
            }
        }
    }
    if more > 0 {
        let rect = Rect { x: x + LIST, y: at, w: w - LIST - INSET, h: ROW };
        let band = rows.last().is_some_and(|r| !r.band);
        rows.push(Row { rect, hit: Rect { x: x + INSET, w: w - INSET * 2.0, ..rect }, band, ..more_row(column.of, if full { 0 } else { more }, if full { 0 } else { left }) });
        at += ROW;
    }
    let body = Rect { x, y: y + head, w, h: at.min(view) };
    let follow = wanted.follow.and_then(|f| rows.iter().find(|r| r.part == Part::of(f))).map(|r| (r.rect.y, r.rect.y + r.rect.h));
    let scroll = followed(wanted.scrolls.get(&column.of).copied().unwrap_or(0.0), body.h, at, follow);
    for row in &mut rows {
        row.rect.y += body.y - scroll;
        row.hit.y += body.y - scroll;
    }
    heads.iter_mut().for_each(|h| h.1 += body.y - scroll);
    let rect = Rect { x, y, w, h: head + body.h + 10.0 };
    out.panes.push((column.of, Rect { y: wanted.top, h: wanted.h - wanted.top, ..rect }));
    out.scrolls.insert(column.of, scroll);
    out.cards.push(Card { kind: Kind::Inner, of: column.of, group: 0, rect, title: column.title.clone(), size: column.size, said, last, body, height: at, scroll, rows, heads, name_w: 0.0 });
}

/// The packages: a card for each heading, one under another, and each package
/// the taller the larger it is. Beside what is open they fill the height of
/// the window. On their own they are too wide for that to be anything but empty.
fn stacked(column: &Column, x: f32, w: f32, alone: bool, wanted: &Wanted, out: &mut Plan) {
    let full = wanted.full.contains(&0);
    // What is small is listed if it is asked for, or if it is what is open.
    let listed = |r: &Entry| !r.small || full || column.open == Some(r.item);
    let room = wanted.h - wanted.top - SIDE - FOOT;

    // How tall each is, and after those of each heading the row for what is
    // small, which is one line whatever that comes to.
    let mut sizes: Vec<u64> = Vec::new();
    for section in &column.sections {
        sizes.extend(section.rows.iter().filter(|r| listed(r)).map(|r| r.size));
        if section.rows.iter().any(|r| r.small) {
            sizes.push(0);
        }
    }
    let apart = sizes.len().saturating_sub(column.sections.len()) as f32 * APART;
    let around = column.sections.len() as f32 * (14.0 + 22.0 + 10.0 + INSET + STACK) - STACK;
    let left = room - around - apart;
    let mut tall = if alone {
        let real: Vec<u64> = sizes.iter().copied().filter(|&s| s > 0).collect();
        let scale = Scale::of(&real, left - (sizes.len() - real.len()) as f32 * FIRST_ROW, FIRST_ROW).0;
        sizes.iter().map(|&s| scale.tall(s)).collect()
    } else {
        heights(&sizes, left)
    }
    .into_iter();

    let first = out.cards.len();
    let mut y = 0.0;
    for (group, section) in column.sections.iter().enumerate() {
        let title = if section.name.is_empty() { wanted.title.to_string() } else { section.name.to_string() };
        let mut rows: Vec<Row> = Vec::new();
        let plate = |at: f32, h: f32| Rect { x: x + INSET, y: at, w: w - INSET * 2.0, h };
        let mut at = y + 14.0 + 22.0 + 10.0;
        for entry in section.rows.iter().filter(|r| listed(r)) {
            let h = tall.next().unwrap_or(FIRST_ROW);
            rows.push(Row { rect: plate(at, h), hit: plate(at, h), ..row_of(entry, column.open) });
            at += h + APART;
        }
        let small = section.rows.iter().filter(|r| r.small).count();
        if small > 0 {
            let (count, size) = section.rows.iter().filter(|r| !listed(r)).fold((0, 0), |(n, sum), r| (n + 1, sum + r.size));
            let h = tall.next().unwrap_or(FIRST_ROW);
            rows.push(Row { rect: plate(at, h), hit: plate(at, h), ..more_row(0, count, size) });
            at += h + APART;
        }
        let h = at + INSET - APART - y;
        let kind = if alone { Kind::Home } else { Kind::First };
        let rect = Rect { x, y, w, h };
        out.cards.push(Card { kind, of: 0, group, rect, title, size: 0, said: false, last: alone, body: blank(), height: 0.0, scroll: 0.0, rows, heads: Vec::new(), name_w: 0.0 });
        y += h + STACK;
    }
    // All of them move together.
    let height = (y - STACK).max(0.0);
    let follow = wanted.follow.and_then(|f| out.cards[first..].iter().flat_map(|c| &c.rows).find(|r| r.part == Part::of(f))).map(|r| (r.hit.y - 8.0, r.hit.y + r.hit.h + 8.0));
    let scroll = followed(wanted.scrolls.get(&0).copied().unwrap_or(0.0), room, height, follow);
    let pane = Rect { x, y: wanted.top, w, h: wanted.h - wanted.top };
    let down = wanted.top + SIDE - scroll;
    for card in &mut out.cards[first..] {
        card.rect.y += down;
        card.rows.iter_mut().for_each(|r| {
            r.rect.y += down;
            r.hit.y += down;
        });
        (card.body, card.height, card.scroll) = (pane, height + SIDE + FOOT, scroll);
    }
    out.panes.push((0, pane));
    out.scrolls.insert(0, scroll);
}

/// The whole repository drawn small: a bar for each of its packages, as long
/// as it is large, with a space between those under one heading and the next.
pub fn small(map: &View, w: f32, h: f32) -> Vec<(Part, Rect)> {
    const BETWEEN: f32 = 0.6;
    let count = map.blocks().count();
    let slot = h / (count as f32 + BETWEEN * map.bands.len().saturating_sub(1) as f32).max(1.0);
    // One package is a bar, not a wall.
    let slot = slot.min(h / 5.0);
    let largest = map.blocks().map(|b| b.size).max().unwrap_or(1).max(1) as f32;
    let (mut y, mut out) = (0.0, Vec::new());
    for band in &map.bands {
        for b in &band.blocks {
            out.push((b.part, Rect { x: 0.0, y, w: (w * b.size as f32 / largest).max(w * 0.03), h: slot * 0.76 }));
            y += slot;
        }
        y += slot * BETWEEN;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::Section;

    fn entry(item: usize, size: u64) -> Entry {
        Entry { item, name: format!("thing_{item}"), size, test: false, small: false }
    }

    /// The packages 1 to 6 under two headings, the last two of them small.
    fn first(open: Option<usize>) -> Column {
        let mut rows: Vec<Entry> = [(1, 40_000), (2, 9_000), (3, 3_000), (4, 2_000), (5, 30), (6, 20)].map(|(i, s)| entry(i, s)).into();
        rows[4].small = true;
        rows[5].small = true;
        let lib = rows.split_off(2);
        Column { sections: vec![Section { name: "Entry points", rows }, Section { name: "Used by everything", rows: lib }], open, ..Default::default() }
    }

    /// What is in `of`: so many things, the later the smaller.
    fn list(of: usize, rows: usize, open: Option<usize>) -> Column {
        let rows = (0..rows).map(|k| entry(of * 1000 + k, 1000 - k as u64)).collect();
        Column { of, title: format!("thing_{of}"), size: 9, said: true, sections: vec![Section { name: "", rows }], open }
    }

    fn laid(columns: &[Column], w: f32, h: f32, full: &[usize], scrolls: &[(usize, f32)], follow: Option<usize>) -> Plan {
        plan(columns, &Wanted { w, h, top: 0.0, title: "repo", full: &full.iter().copied().collect(), scrolls: &scrolls.iter().copied().collect(), follow })
    }

    /// Nothing lies over anything it should not or past the edge of what it is on.
    fn sound(plan: &Plan, w: f32) {
        for (i, a) in plan.cards.iter().enumerate() {
            assert!(a.rect.x >= 0.0 && a.rect.x + a.rect.w <= w + 0.5, "{} at {:?} in {w}", a.title, a.rect);
            assert!(plan.cards[i + 1..].iter().all(|b| !a.rect.intersects(&b.rect)), "{} is under another", a.title);
            for r in &a.rows {
                assert!(r.rect.x >= a.rect.x && r.rect.x + r.rect.w <= a.rect.x + a.rect.w, "{r:?}");
            }
            for pair in a.rows.windows(2) {
                assert!(pair[0].rect.y + pair[0].rect.h <= pair[1].rect.y + 0.1, "{pair:?}");
            }
            if a.kind != Kind::Inner {
                assert!(a.rows.iter().all(|r| r.rect.y + r.rect.h <= a.rect.y + a.rect.h));
            }
        }
    }

    #[test]
    fn everything_is_on_its_card_at_every_size() {
        let deep = |n: usize| {
            let mut columns = vec![first((n > 0).then_some(1))];
            columns.extend((1..=n).map(|d| list(d, 40, (d < n).then_some(d * 1000 + 3))));
            columns
        };
        for (w, h) in [(1400.0, 850.0), (1920.0, 1000.0), (960.0, 760.0), (484.0, 466.0), (880.0, 466.0)] {
            for depth in 0..8 {
                let plan = laid(&deep(depth), w, h, &[], &[], None);
                sound(&plan, w);
                let last = plan.cards.last().unwrap();
                assert!(last.last && (depth == 0 || last.of == depth), "what is open is always there");
                assert!(last.rect.w >= LAST.min(w - 32.0) - 1.0, "{} wide in {w} at {depth}", last.rect.w);
                for c in plan.cards.iter().filter(|c| c.kind == Kind::Inner) {
                    assert!(c.rect.y + c.rect.h <= h, "{:?} in {h}", c.rect);
                    assert!(c.height <= c.body.h + 0.5, "nothing has to be scrolled until all of it is asked for");
                }
            }
        }
    }

    #[test]
    fn the_first_column_fills_the_window_and_is_divided_by_size() {
        for (w, h) in [(1400.0, 850.0), (1920.0, 1300.0), (880.0, 500.0)] {
            let plan = laid(&[first(Some(1)), list(1, 9, None)], w, h, &[], &[], None);
            let column: Vec<&Card> = plan.cards.iter().filter(|c| c.kind == Kind::First).collect();
            let end = column.last().unwrap().rect;
            assert!((column[0].rect.y - SIDE).abs() < 0.1 && (end.y + end.h - (h - FOOT)).abs() < 0.1, "{end:?} in {h}");
            let tall = |item: usize| plan.row(Part::of(item)).unwrap().rect.h;
            assert!((tall(1) / tall(2) - 40.0 / 9.0).abs() < 0.2, "{} and {}", tall(1), tall(2));
            assert!(tall(3) >= FIRST_ROW && tall(4) >= FIRST_ROW);
        }
        // Too many to fit: what is large still is, and the rest can be scrolled to.
        let mut sizes = vec![300; 60];
        sizes[7] = 90_000;
        let out = heights(&sizes, 700.0);
        assert_eq!((out[0], out[7]), (FIRST_ROW, TALL));
        // As large as each other, they are as tall as each other.
        assert!(heights(&[5; 60], 700.0).iter().all(|&h| h == FIRST_ROW));
        assert_eq!(heights(&[0], 700.0), [700.0]);
    }

    #[test]
    fn what_is_on_a_list_is_the_taller_the_larger_it_is() {
        let of = |sizes: &[u64], h: f32| {
            let mut column = list(1, sizes.len(), None);
            column.sections[0].rows.iter_mut().zip(sizes).for_each(|(r, &s)| r.size = s);
            let plan = laid(&[first(Some(1)), column], 1400.0, h, &[], &[], None);
            plan.cards.last().unwrap().rows.iter().map(|r| r.rect.h).collect::<Vec<_>>()
        };
        // As many times taller as they are larger, as long as there is room.
        assert_eq!(of(&[100, 200, 300], 850.0), [26.0, 52.0, 78.0]);
        // No taller than is any use, and never too short for a name.
        assert_eq!(of(&[1, 4001, 2001], 850.0), [ROW, MOST, 78.0]);
        // As large as each other, they are as tall as each other.
        assert_eq!(of(&[70; 4], 850.0), [ROW; 4]);
        assert_eq!(of(&[0, 0], 850.0), [ROW; 2]);
        // With no room for all of them, the smallest make way for the others to be told apart.
        let many: Vec<u64> = (0..60).map(|n| 6000 / (n + 1)).collect();
        let out = of(&many, 850.0);
        assert!(out[0] >= LEAST - 1.0 && out[0] > out[3] && out[3] > out[8], "{out:?}");
        assert_eq!(*out.last().unwrap(), ROW, "what stands for the rest");
    }

    #[test]
    fn the_whole_repository_is_on_one_scale() {
        let plan = laid(&[first(None)], 1400.0, 850.0, &[], &[], None);
        let tall = |item: usize| plan.row(Part::of(item)).unwrap().rect.h;
        assert_eq!((tall(1), tall(4)), (MOST, FIRST_ROW));
        assert!(tall(1) > tall(2) && tall(2) > tall(3) && tall(3) > tall(4));
    }

    #[test]
    fn what_has_no_room_is_one_row_until_it_is_asked_for() {
        let columns = [first(Some(1)), list(1, 100, None)];
        let short = laid(&columns, 1400.0, 850.0, &[], &[], None);
        let card = short.cards.last().unwrap();
        let more = card.rows.last().unwrap();
        assert_eq!((more.part, more.count), (Part::rest(1), 100 - (card.rows.len() - 1)));
        assert_eq!(more.name, format!("{} more", more.count));
        // Asked for, they are all there, and the list goes past its card.
        let full = laid(&columns, 1400.0, 850.0, &[1], &[(1, 1e9)], None);
        let card = full.cards.last().unwrap();
        assert_eq!((card.rows.len(), card.rows.last().unwrap().name.as_str()), (101, "Show fewer"));
        let end = card.rows.last().unwrap().rect;
        assert!((end.y + end.h - (card.body.y + card.body.h)).abs() < 0.5, "it scrolls to its end and no further");
        assert_eq!(full.scrolls[&1], card.height - card.body.h);
        // Only what is in view can be pressed.
        assert_eq!(full.at(card.rows[0].rect.x + 20.0, card.rows[0].rect.y + 5.0), None);
        assert_eq!(full.at(end.x + 20.0, end.y + 5.0), Some(Part::rest(1)));
        // One that is gone to comes into view.
        let there = laid(&columns, 1400.0, 850.0, &[1], &[], Some(1090));
        let (card, row) = (there.cards.last().unwrap(), there.row(Part::of(1090)).unwrap().rect);
        assert!(row.y >= card.body.y - 0.5 && row.y + row.h <= card.body.y + card.body.h + 0.5);
    }

    #[test]
    fn what_is_open_is_listed_however_small_it_is() {
        let columns = [first(Some(6)), list(6, 100, Some(6099)), list(6099, 3, None)];
        let plan = laid(&columns, 1400.0, 850.0, &[], &[], None);
        assert!(plan.row(Part::of(6)).unwrap().open && plan.row(Part::of(6099)).unwrap().open);
        assert_eq!(plan.row(Part::rest(0)).unwrap().count, 1, "of the two small ones, the other");
    }

    #[test]
    fn each_section_has_its_share_of_the_room() {
        let mut column = list(1, 60, None);
        let rest = column.sections[0].rows.split_off(4);
        column.sections[0].name = "Types";
        column.sections.push(Section { name: "Functions", rows: rest });
        let plan = laid(&[first(Some(1)), column], 1400.0, 700.0, &[], &[], None);
        let card = plan.cards.last().unwrap();
        assert_eq!(card.heads.iter().map(|h| h.0).collect::<Vec<_>>(), ["Types", "Functions"]);
        assert_eq!(card.rows.iter().filter(|r| r.part.item < 1004 && !r.part.rest).count(), 4, "all of the few");
        assert!(card.rows[0].band && card.rows[4].band, "each starts its bands anew");
        // Constants give way to what does something.
        let mut column = list(1, 60, None);
        let functions = column.sections[0].rows.split_off(20);
        column.sections[0].name = VALUES;
        column.sections.insert(0, Section { name: "Functions", rows: functions });
        let plan = laid(&[first(Some(1)), column], 1400.0, 700.0, &[], &[], None);
        let card = plan.cards.last().unwrap();
        assert_eq!(card.heads.iter().map(|h| h.0).collect::<Vec<_>>(), ["Functions"]);
    }

    #[test]
    fn a_click_lands_on_the_row_it_is_over() {
        let plan = laid(&[first(None)], 1400.0, 850.0, &[], &[], None);
        let two = plan.row(Part::of(2)).unwrap().rect;
        assert_eq!(plan.at(1300.0, two.y + two.h - 2.0), Some(Part::of(2)));
        assert_eq!(plan.at(4.0, 4.0), None);
        assert_eq!(plan.pane_at(700.0, 840.0), Some(0));
    }
}
