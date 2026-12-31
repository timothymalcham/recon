//! What the model writes, laid out to be read in a narrow column: styles,
//! lists, and links to the code in place of the paths it cites.

use std::ops::Range;

use gpui::{App, SharedString, Window};
use recon_ai::broker::{self, Cite};

use crate::geom::Rect;
use crate::pen::{BODY, Face, Pen};
use crate::surface::fill;
use crate::theme::*;

/// The height of a line.
pub const LINE: f32 = 20.0;
/// How far the text of a bullet and of a numbered step stands in.
const BULLET: f32 = 14.0;
const NUMBER: f32 = 20.0;
/// Between one paragraph and the next.
const GAP: f32 = 9.0;

/// A place in the code: a file's path and a line.
pub type Spot = (String, u32);

#[derive(Clone, Copy, PartialEq, Debug)]
enum Tone {
    Text,
    Strong,
    Code,
}

impl Tone {
    fn face(self) -> Face {
        match self {
            Tone::Text => Face::Plain,
            Tone::Strong => Face::Strong,
            Tone::Code => Face::Code,
        }
    }
}

struct Frag {
    x: f32,
    y: f32,
    w: f32,
    text: SharedString,
    tone: Tone,
    link: Option<Spot>,
    /// Characters of the text before this piece, and in it.
    at: usize,
    chars: usize,
}

/// A text laid out in a column.
pub struct Laid {
    pub width: f32,
    /// The length of what was laid out, to know when there is more.
    pub len: usize,
    pub height: f32,
    frags: Vec<Frag>,
}

impl Laid {
    /// Draws the first `reveal` characters with the top-left at (x, top), as
    /// far as they are inside `body`, and adds where its links are to `links`.
    #[allow(clippy::too_many_arguments)]
    pub fn paint(&self, pen: &Pen, x: f32, top: f32, body: &Rect, reveal: usize, over: Option<(&str, u32)>, links: &mut Vec<(Rect, Spot)>, window: &mut Window, cx: &mut App) {
        for f in self.frags.iter().take_while(|f| f.at < reveal) {
            let (x, y) = (x + f.x, top + f.y);
            if y > body.y + body.h || y + LINE < body.y {
                continue;
            }
            let text: SharedString = if f.at + f.chars > reveal { f.text.chars().take(reveal - f.at).collect::<String>().into() } else { f.text.clone() };
            pen.text(&text, f.tone.face(), x, y, BODY, col(TEXT, 1.0), window, cx);
            if let Some(spot) = &f.link {
                let over = over == Some((spot.0.as_str(), spot.1));
                fill(window, &Rect { x, y: y + LINE - 2.0, w: f.w, h: 1.0 }, col(if over { ACCENT } else { WIRE }, 1.0));
                links.push((Rect { x, y, w: f.w, h: LINE }, spot.clone()));
            }
        }
    }
}

/// One run of a line in one style.
#[derive(Debug, PartialEq)]
struct Span {
    text: String,
    tone: Tone,
    link: Option<Spot>,
    /// It is a path and a line, and not a name for them.
    place: bool,
}

/// A place as it is written where there is no name to link: the file and the
/// line, with the directory too for a name that many files have.
fn brief(path: &str, line: u32) -> String {
    let mut parts = path.rsplit('/');
    let name = parts.next().unwrap_or(path);
    let common = ["mod.", "lib.", "main.", "index.", "__init__."].iter().any(|c| name.starts_with(c));
    match parts.next().filter(|p| common && !p.is_empty()) {
        // What every package keeps its code in tells nothing apart.
        Some("src") => match parts.next() {
            Some(package) => format!("{package}/{name}:{line}"),
            None => format!("{name}:{line}"),
        },
        Some(dir) => format!("{dir}/{name}:{line}"),
        None => format!("{name}:{line}"),
    }
}

/// The `line 47` and `lines 43 to 45` in a text, each with its first line.
fn lines_named(text: &str) -> Vec<(Range<usize>, u32)> {
    let lower = text.to_ascii_lowercase();
    let digits = |at: usize| text[at..].bytes().take_while(u8::is_ascii_digit).count();
    let mut out: Vec<(Range<usize>, u32)> = Vec::new();
    for (start, _) in lower.match_indices("line") {
        if out.last().is_some_and(|l| start < l.0.end) || text[..start].chars().next_back().is_some_and(char::is_alphanumeric) {
            continue;
        }
        let rest = &lower[start + 4..];
        let Some(first) = ["s ", " "].iter().find(|s| rest.starts_with(**s)).map(|s| start + 4 + s.len()) else { continue };
        let n = digits(first);
        let Ok(line) = text[first..first + n].parse::<u32>() else { continue };
        let mut end = first + n;
        // A range is one place, which starts at its first line.
        if let Some(to) = [" to ", " through ", "-", "\u{2013}", " and "].iter().find(|s| lower[end..].starts_with(**s)) {
            let m = digits(end + to.len());
            if m > 0 {
                end += to.len() + m;
            }
        }
        out.push((start..end, line));
    }
    out
}

/// Splits a line of an answer into plain text, `code`, **strong** text and
/// links. A name followed by the place it is at in brackets is the link
/// itself, and the brackets go. `file` is what a line given without a file
/// is in, unless the text has just named another: `last` is the one it named.
fn spans(line: &str, file: Option<&str>, last: &mut Option<String>) -> Vec<Span> {
    let mut styled: Vec<(String, Tone)> = Vec::new();
    let mut tone = Tone::Text;
    let mut cur = String::new();
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        let flip = match c {
            '`' => Some(if tone == Tone::Code { Tone::Text } else { Tone::Code }),
            '*' if tone != Tone::Code && chars.peek() == Some(&'*') => {
                chars.next();
                Some(if tone == Tone::Strong { Tone::Text } else { Tone::Strong })
            }
            _ => None,
        };
        match flip {
            Some(next) => {
                if !cur.is_empty() {
                    styled.push((std::mem::take(&mut cur), tone));
                }
                tone = next;
            }
            None => cur.push(c),
        }
    }
    if !cur.is_empty() {
        styled.push((cur, tone));
    }

    let mut out: Vec<Span> = Vec::new();
    let mut near: Option<String> = None;
    for (text, tone) in styled {
        let mut found: Vec<(Range<usize>, Cite, bool)> = broker::cites(&text).into_iter().map(|c| (c.start..c.end, c, true)).collect();
        if tone != Tone::Code {
            for (range, line) in lines_named(&text) {
                let before = found.iter().filter(|f| f.2 && f.0.end <= range.start).max_by_key(|f| f.0.end).map(|f| f.1.path.clone());
                if let Some(path) = before.or(near.clone()).or(file.map(str::to_string)).or(last.clone()) {
                    found.push((range.clone(), Cite { start: range.start, end: range.end, path, line }, false));
                }
            }
            found.sort_by_key(|f| f.0.start);
        }
        let mut at = 0;
        for (range, cite, full) in found {
            if range.start < at {
                continue;
            }
            if range.start > at {
                out.push(Span { text: text[at..range.start].to_string(), tone, link: None, place: false });
            }
            if full {
                (near, *last) = (Some(cite.path.clone()), Some(cite.path.clone()));
            }
            let said = if full { brief(&cite.path, cite.line) } else { text[range.clone()].to_string() };
            // A path is not code to read, only where some is.
            out.push(Span { text: said, tone: if full && tone == Tone::Code { Tone::Text } else { tone }, link: Some((cite.path, cite.line)), place: full });
            at = range.end;
        }
        if at < text.len() {
            out.push(Span { text: text[at..].to_string(), tone, link: None, place: false });
        }
    }
    name_places(out)
}

/// Gives each place that is in brackets after a name to the name, and takes
/// the brackets out. `[name](place)` says the same as `name (place)`.
fn name_places(spans: Vec<Span>) -> Vec<Span> {
    let mut out: Vec<Span> = Vec::new();
    let mut closing = false;
    let mut left = spans.into_iter().peekable();
    while let Some(mut span) = left.next() {
        if std::mem::take(&mut closing) {
            span.text.remove(0);
        }
        let closes = left.peek().is_some_and(|next| next.text.starts_with(')'));
        if span.place && closes && give(&mut out, &span.link) {
            closing = true;
        } else if !span.text.is_empty() {
            out.push(span);
        }
    }
    out
}

/// Makes the name that `out` ends with, before an opening bracket, a link.
/// False, with nothing changed, if there is no name there.
fn give(out: &mut Vec<Span>, link: &Option<Spot>) -> bool {
    let Some(opening) = out.last().filter(|s| s.link.is_none() && s.tone != Tone::Code) else { return false };
    let Some(before) = opening.text.strip_suffix('(') else { return false };
    let marked = before.ends_with(']');
    let before = before.strip_suffix(']').unwrap_or(before).trim_end().to_string();
    let tone = opening.tone;
    if before.is_empty() {
        // The name is the piece before, in a style of its own.
        let at = out.len() - 1;
        if at == 0 || out[at - 1].link.is_some() {
            return false;
        }
        out.pop();
        out[at - 1].link = link.clone();
        if marked && at >= 2 {
            let cut = out[at - 2].text.trim_end_matches('[').len();
            out[at - 2].text.truncate(cut);
        }
        return true;
    }
    let starts = |c: char| if marked { c == '[' } else { c == ' ' || c == '(' || c == '\u{2014}' };
    let start = before.char_indices().rev().find(|(_, c)| starts(*c)).map(|(i, c)| (i, i + c.len_utf8()));
    let (cut, start) = match start {
        Some((i, after)) => (if marked { i } else { after }, after),
        None if marked => return false,
        None => (0, 0),
    };
    if !before.ends_with(|c: char| c.is_alphanumeric() || c == '_') {
        return false;
    }
    out.pop();
    if cut > 0 {
        out.push(Span { text: before[..cut].to_string(), tone, link: None, place: false });
    }
    out.push(Span { text: before[start..].to_string(), tone, link: link.clone(), place: false });
    true
}

/// The cells of a markdown table row; none for the row of dashes under the
/// head. Not a row at all unless the line starts and ends with a bar.
fn table_row(line: &str) -> Option<Vec<String>> {
    let inner = line.strip_prefix('|')?.strip_suffix('|')?;
    if inner.chars().all(|c| matches!(c, '-' | ':' | '|' | ' ')) {
        return Some(Vec::new());
    }
    Some(inner.split('|').map(|cell| cell.trim().to_string()).filter(|cell| !cell.is_empty()).collect())
}

/// What starts a line of a list: the mark that is drawn, how far the text
/// after it stands in, and that text.
fn item(line: &str) -> Option<(&str, f32, &str)> {
    if let Some(rest) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
        return Some(("\u{2022}", BULLET, rest));
    }
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    let rest = line[digits..].strip_prefix(". ")?;
    (1..=2).contains(&digits).then_some((&line[..digits + 1], NUMBER, rest))
}

/// What came before a line.
#[derive(Clone, Copy, PartialEq)]
enum Before {
    Nothing,
    Text,
    Item,
    /// More of what an item says.
    More,
}

/// Where a line stands: how far in, how far under the last, and what it says.
struct Placed<'a> {
    x: f32,
    gap: f32,
    mark: Option<(&'a str, f32)>,
    body: &'a str,
}

/// Follows the lines of a text from one to the next: what is under an item,
/// with nothing between them, is part of it and stands in as far as it does.
struct Lists {
    before: Before,
    hang: f32,
}

impl Lists {
    fn place<'a>(&mut self, line: &'a str, blank: bool) -> Placed<'a> {
        let trimmed = line.trim_start();
        let lead = line.len() - trimmed.len();
        let first = self.before == Before::Nothing;
        if let Some((mark, by, body)) = item(trimmed) {
            let x = (lead / 2).min(2) as f32 * 16.0;
            let gap = match self.before {
                Before::Nothing => 0.0,
                Before::Item if !blank => 3.0,
                _ => GAP,
            };
            (self.before, self.hang) = (Before::Item, x + by);
            return Placed { x: x + by, gap, mark: Some((mark, x)), body };
        }
        if self.hang > 0.0 && (!blank || lead >= 2) {
            self.before = Before::More;
            return Placed { x: self.hang, gap: if blank { 6.0 } else { 0.0 }, mark: None, body: trimmed };
        }
        (self.before, self.hang) = (Before::Text, 0.0);
        Placed { x: 0.0, gap: if blank && !first { GAP } else { 0.0 }, mark: None, body: trimmed }
    }
}

/// A piece of a line that is not broken, but for one that is too long for any line.
struct Word {
    text: String,
    tone: Tone,
    link: Option<Spot>,
    /// The line may break after it though no space ends it.
    cut: bool,
}

/// What is left of a text still being written once a place that has only
/// partly arrived is taken off its end.
fn whole(text: &str) -> &str {
    let line = text.rfind('\n').map_or(0, |i| i + 1);
    match text[line..].rfind(" (").map(|i| line + i) {
        Some(at) if !text[at + 2..].contains([')', ' ']) => &text[..at],
        _ => text,
    }
}

/// Lays a text out in a column `width` wide. `file` is the one it is about.
pub fn lay(text: &str, writing: bool, strong: bool, file: Option<&str>, pen: &Pen, width: f32, window: &mut Window) -> Laid {
    let len = text.len();
    let text = if writing { whole(text) } else { text };
    let mut frags: Vec<Frag> = Vec::new();
    let mut y = 0.0;
    let mut at = 0usize;
    let width_of = |text: &str, tone: Tone, window: &mut Window| -> f32 { pen.width(&text.to_string().into(), tone.face(), BODY, window) };
    let mut lists = Lists { before: Before::Nothing, hang: 0.0 };
    let (mut blank, mut fenced) = (false, false);
    let mut last: Option<String> = None;
    let step = width_of("m", Tone::Code, window);
    for raw in text.lines() {
        // Line breaks count as characters, so the writing-out pauses at them.
        let start = at;
        at += raw.chars().count() + 1;
        let line = raw.trim_end();
        // A fence is not drawn. What it holds keeps its own line breaks and
        // indentation, and a line too long for the column is cut short.
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
            blank = true;
            continue;
        }
        if line.trim().is_empty() {
            blank = true;
            continue;
        }
        if fenced {
            let trimmed = line.trim_start();
            let lead = line.chars().count() - trimmed.chars().count();
            if blank && lists.before != Before::Nothing {
                y += GAP;
            }
            (blank, lists.before) = (false, Before::Text);
            let x = lists.hang + (lead as f32 * step).min(width * 0.5);
            let text = pen.fit(trimmed, Face::Code, BODY, width - x, window);
            frags.push(Frag { x, y, w: 0.0, text, tone: Tone::Code, link: None, at: start + lead, chars: trimmed.chars().count() });
            y += LINE;
            continue;
        }
        // A table row is read across: its cells, with a mark between them.
        // The row of dashes under a table's head is dropped.
        let row = table_row(line.trim_start());
        if row.as_ref().is_some_and(|cells| cells.is_empty()) {
            continue;
        }
        let joined = row.map(|cells| cells.join("  \u{b7}  "));
        let placed = lists.place(joined.as_deref().unwrap_or(line), blank);
        blank = false;
        y += placed.gap;
        if let Some((mark, x)) = placed.mark {
            frags.push(Frag { x, y, w: 0.0, text: mark.to_string().into(), tone: Tone::Text, link: None, at: start, chars: mark.chars().count() });
        }
        let heading = placed.mark.is_none() && placed.body.starts_with('#');
        let body = if heading { placed.body.trim_start_matches('#').trim_start() } else { placed.body };
        let indent = placed.x;
        let mut words: Vec<Word> = Vec::new();
        for span in spans(body, file, &mut last) {
            let tone = if (heading || strong) && span.tone == Tone::Text { Tone::Strong } else { span.tone };
            // A link is one word; other text breaks after each space.
            let pieces: Vec<String> = if span.link.is_some() { vec![span.text] } else { span.text.split_inclusive(' ').map(str::to_string).collect() };
            for piece in pieces {
                if piece.len() < 24 || width_of(piece.trim_end(), tone, window) <= width - indent {
                    words.push(Word { text: piece, tone, link: span.link.clone(), cut: false });
                    continue;
                }
                // Longer than a line: broken wherever the line ends.
                let mut part = String::new();
                for c in piece.chars() {
                    if !part.is_empty() && width_of(&format!("{part}{c}"), tone, window) > width - indent {
                        words.push(Word { text: std::mem::take(&mut part), tone, link: span.link.clone(), cut: true });
                    }
                    part.push(c);
                }
                words.push(Word { text: part, tone, link: span.link.clone(), cut: false });
            }
        }
        let mut col_at = start + line.chars().count().saturating_sub(body.chars().count());
        let mut x = indent;
        // The piece being built on this line: pieces in one style are drawn as one.
        let mut open: Option<Frag> = None;
        // Words with no space between them stay on one line: a bracket is
        // not left behind by what it opens.
        let mut first = 0;
        while first < words.len() {
            let mut end = first;
            while end + 1 < words.len() && !words[end].text.ends_with(' ') && !words[end].cut {
                end += 1;
            }
            let widths: Vec<f32> = words[first..=end].iter().map(|w| width_of(&w.text, w.tone, window)).collect();
            let last_solid = width_of(words[end].text.trim_end(), words[end].tone, window);
            let solid: f32 = widths[..widths.len() - 1].iter().sum::<f32>() + last_solid;
            if x + solid > width && x > indent {
                frags.extend(open.take());
                x = indent;
                y += LINE;
            }
            for (i, word) in words[first..=end].iter().enumerate() {
                let (n, w) = (word.text.chars().count(), widths[i]);
                match open.as_mut().filter(|f| word.link.is_none() && f.link.is_none() && f.tone == word.tone) {
                    Some(f) => {
                        f.text = format!("{}{}", f.text, word.text).into();
                        f.w += w;
                        f.chars += n;
                    }
                    None => {
                        frags.extend(open.take());
                        let w = if i + first == end { last_solid } else { w };
                        open = Some(Frag { x, y, w, text: word.text.clone().into(), tone: word.tone, link: word.link.clone(), at: col_at, chars: n });
                    }
                }
                x += w;
                col_at += n;
            }
            first = end + 1;
        }
        frags.extend(open.take());
        y += LINE;
    }
    Laid { width, len, frags, height: y }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(line: &str, file: Option<&str>) -> (String, Vec<(String, String, u32)>) {
        let got = spans(line, file, &mut None);
        let links = got.iter().filter_map(|s| s.link.as_ref().map(|l| (s.text.clone(), l.0.clone(), l.1))).collect();
        (got.iter().map(|s| s.text.as_str()).collect(), links)
    }

    #[test]
    fn a_table_row_is_read_across() {
        assert_eq!(table_row("| Sequential | `build` | An iterator |"), Some(vec!["Sequential".to_string(), "`build`".to_string(), "An iterator".to_string()]));
        assert_eq!(table_row("|---|:--|---|"), Some(Vec::new()));
        assert_eq!(table_row("a | b"), None);
        assert_eq!(table_row("|x| is a closure argument"), None);
    }

    #[test]
    fn a_name_is_the_link_to_where_it_is() {
        let link = |name: &str, path: &str, line: u32| (name.to_string(), path.to_string(), line);
        let (text, links) = read("`run` (crates/core/main.rs:77) calls **search** (crates/core/main.rs:107-155), twice.", None);
        assert_eq!(text, "run calls search, twice.");
        assert_eq!(links, vec![link("run", "crates/core/main.rs", 77), link("search", "crates/core/main.rs", 107)]);
        // A name in plain words, a place in code, and a link as markdown has them.
        assert_eq!(read("It starts in main (src/main.rs:3).", None), ("It starts in main.".into(), vec![link("main", "src/main.rs", 3)]));
        assert_eq!(read("`run` (`src/a.rs:7`) and", None), ("run and".into(), vec![link("run", "src/a.rs", 7)]));
        assert_eq!(read("See [`run`](src/a.rs:7) and [the loop](src/b.rs:9).", None), ("See run and the loop.".into(), vec![link("run", "src/a.rs", 7), link("the loop", "src/b.rs", 9)]));
        // With no one name to give it to, a place is the file and the line.
        assert_eq!(read("It is at crates/core/src/main.rs:3, or (a/b.rs:4, a/c.rs:5).", None).0, "It is at core/main.rs:3, or (b.rs:4, c.rs:5).");
        assert_eq!(read("(a/b.rs:4) first", None).0, "(b.rs:4) first");
        assert_eq!(read("`run` (`a/b.rs:4`, `a/c.rs:5`) first", None).0, "run (b.rs:4, c.rs:5) first");
    }

    #[test]
    fn a_line_is_a_link_into_the_file_being_talked_about() {
        let file = Some("src/main.rs");
        let (text, links) = read("Line 47 defers, and lines 43 to 45 say why. 3 lines, a deadline 9.", file);
        assert_eq!(text, "Line 47 defers, and lines 43 to 45 say why. 3 lines, a deadline 9.");
        assert_eq!(links, vec![("Line 47".into(), "src/main.rs".into(), 47), ("lines 43 to 45".into(), "src/main.rs".into(), 43)]);
        // Just after another file was named, a line is in that one.
        let (_, links) = read("`run` (src/a.rs:7) returns on line 9", file);
        assert_eq!(links[1], ("line 9".into(), "src/a.rs".into(), 9));
        // With no file to be in, it is only words; so is a line of code.
        assert!(read("Line 47 defers", None).1.is_empty());
        assert!(read("`line 47`", file).1.is_empty());
        assert_eq!(lines_named("lines 3-5, 8 and line 12\u{2013}14").iter().map(|l| l.1).collect::<Vec<_>>(), vec![3, 12]);
    }

    #[test]
    fn what_is_under_a_bullet_stands_in_with_it() {
        let mut lists = Lists { before: Before::Nothing, hang: 0.0 };
        let mut at = |line: &str, blank: bool| {
            let p = lists.place(line, blank);
            (p.x, p.gap, p.mark.is_some())
        };
        assert_eq!(at("The key lines are:", false), (0.0, 0.0, false));
        assert_eq!(at("- Line 47", true), (BULLET, GAP, true));
        assert_eq!(at("It defers the call.", false), (BULLET, 0.0, false));
        assert_eq!(at("- Line 48", false), (BULLET, GAP, true));
        assert_eq!(at("- Line 49", false), (BULLET, 3.0, true));
        assert_eq!(at("  - inside", false), (16.0 + BULLET, 3.0, true));
        assert_eq!(at("  More of it.", true), (16.0 + BULLET, 6.0, false));
        assert_eq!(at("So it is a bridge.", true), (0.0, GAP, false));
        assert_eq!(at("1. First", true), (NUMBER, GAP, true));
        assert_eq!(item("2024. was"), None);
        assert_eq!(item("12. Last"), Some(("12.", NUMBER, "Last")));
    }

    #[test]
    fn a_place_still_arriving_is_held_back() {
        assert_eq!(whole("It calls `run` (crates/co"), "It calls `run`");
        assert_eq!(whole("It calls `run` (crates/core.rs:7)"), "It calls `run` (crates/core.rs:7)");
        assert_eq!(whole("One (two\nthree"), "One (two\nthree");
        assert_eq!(whole("It runs (as it should"), "It runs (as it should");
    }
}
