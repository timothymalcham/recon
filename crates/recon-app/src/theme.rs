//! The colours. Surfaces are greys that get lighter the higher they sit,
//! each with a light top edge and a dark bottom one, as if lit from above.
//! There are two greys for text, one accent for where the reader is, and one
//! orange for code that writes to a database. Nothing else has a colour.
//!
//! A colour is named here and looked up by [`col`] in the palette in use, so
//! nothing that draws needs to know whether that is the light one.

use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{Hsla, rgb};

static LIGHT: AtomicBool = AtomicBool::new(false);

/// Chooses the light palette or the dark one for everything drawn from now on.
pub fn set_light(on: bool) {
    LIGHT.store(on, Ordering::Relaxed);
}

pub fn is_light() -> bool {
    LIGHT.load(Ordering::Relaxed)
}

/// A colour by its place in the palettes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Tint(usize);

/// The dark value and the light one.
const PALETTE: [(u32, u32); 19] = [
    (0x0a0b0c, 0xbfc5ce),
    (0x141518, 0xd3d8df),
    (0x1f2125, 0xe3e7ec),
    (0x2b2d32, 0xf2f4f7),
    (0x393c42, 0xffffff),
    (0x26282d, 0xe9ecf0),
    (0x363940, 0xf4f6f8),
    (0x494d55, 0xffffff),
    (0x5e636d, 0xffffff),
    (0x050607, 0xa7aeb9),
    (0xeceef1, 0x15171b),
    (0xabb0b9, 0x434953),
    (0x7bf1a8, 0x00c950),
    (0x7bf1a8, 0x15171b),
    (0xf0a24e, 0x9a3800),
    (0x33271a, 0xf7e4cd),
    (0x5c616b, 0x7d848f),
    (0x000000, 0x141923),
    (0xf0a24e, 0xe06a00),
];

/// The surfaces, lowest first: the ground, the panels, what stands on a
/// panel, what is picked or can be pressed, what is on top. Nothing is ever
/// sunk into what is around it.
pub const L0: Tint = Tint(0);
pub const L1: Tint = Tint(1);
pub const L2: Tint = Tint(2);
pub const L3: Tint = Tint(3);
pub const L4: Tint = Tint(4);
/// The top edge of each surface from [`L1`] up, and the bottom edge of all.
const TOPS: [Tint; 4] = [Tint(5), Tint(6), Tint(7), Tint(8)];
pub const LOW: Tint = Tint(9);
/// What is read, and what is only glanced at.
pub const TEXT: Tint = Tint(10);
pub const SOFT: Tint = Tint(11);
/// Where the reader is: rings, wires already travelled, the caret.
pub const ACCENT: Tint = Tint(12);
/// The accent as the colour of small text, which the light one is too light for.
pub const ACCENT_TEXT: Tint = Tint(13);
/// Code that writes to a database, and the line of it that does. The first is
/// for words, which on a light surface have to be darker than orange is.
pub const WRITES: Tint = Tint(14);
pub const WRITES_LINE: Tint = Tint(15);
/// Wires not travelled yet, and the bar of a scroll.
pub const WIRE: Tint = Tint(16);
pub const SHADOW: Tint = Tint(17);
/// The same as [`WRITES`] where it is a dot or a wire and not words.
pub const WRITES_MARK: Tint = Tint(18);

/// How far back something steps while something else is picked out.
pub const BACK: f32 = 0.4;
/// And how far back its words do, which are still to be read.
pub const BACK_INK: f32 = 0.7;

/// The top edge of a surface.
pub fn top_of(level: Tint) -> Tint {
    TOPS[level.0.clamp(1, 4) - 1]
}

pub fn col(tint: Tint, alpha: f32) -> Hsla {
    let (dark, light) = PALETTE[tint.0];
    let mut color: Hsla = rgb(if is_light() { light } else { dark }).into();
    color.a = alpha;
    color
}

/// The colour of a run of code. The words that are the same in every program
/// step back, so that what this one says stands out.
pub fn syntax(tone: crate::syntax::Tone) -> Tint {
    use crate::syntax::Tone;
    match tone {
        Tone::Comment | Tone::Text | Tone::Keyword | Tone::Meta => SOFT,
        Tone::Plain | Tone::Number | Tone::Type | Tone::Func => TEXT,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn light(hex: u32) -> f32 {
        let part = |shift: u32| {
            let c = ((hex >> shift) & 0xff) as f32 / 255.0;
            if c <= 0.03928 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * part(16) + 0.7152 * part(8) + 0.0722 * part(0)
    }

    fn contrast(a: u32, b: u32) -> f32 {
        let (a, b) = (light(a), light(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    fn both(tint: Tint) -> [u32; 2] {
        [PALETTE[tint.0].0, PALETTE[tint.0].1]
    }

    #[test]
    fn a_higher_surface_is_a_lighter_one_and_is_lit_from_above() {
        for look in 0..2 {
            for (low, high) in [(L0, L1), (L1, L2), (L2, L3), (L3, L4)] {
                assert!(light(both(high)[look]) > light(both(low)[look]), "{low:?} {high:?}");
            }
            for level in [L1, L2, L3, L4] {
                assert!(light(both(top_of(level))[look]) >= light(both(level)[look]));
                assert!(light(both(LOW)[look]) < light(both(level)[look]));
            }
        }
    }

    /// One colour with so much of it over another.
    fn over(top: u32, under: u32, alpha: f32) -> u32 {
        [16, 8, 0].iter().fold(0, |all, s| {
            let part = |c: u32| ((c >> s) & 0xff) as f32;
            all | ((part(top) * alpha + part(under) * (1.0 - alpha)).round() as u32) << s
        })
    }

    #[test]
    fn what_has_stepped_back_can_still_be_read() {
        for look in 0..2 {
            let of = |tint: Tint| both(tint)[look];
            let block = over(of(L1), of(L0), BACK);
            let part = over(of(L2), block, BACK);
            for under in [block, part] {
                let ratio = contrast(over(of(TEXT), under, BACK_INK), under);
                assert!(ratio >= 4.5, "{ratio:.2} on {under:06x}");
            }
        }
    }

    #[test]
    fn each_surface_is_told_from_the_one_under_it() {
        for (low, high) in [(L0, L1), (L1, L2), (L2, L3), (L3, L4)] {
            for look in 0..2 {
                let step = contrast(both(low)[look], both(high)[look]);
                assert!(step >= 1.07, "{low:?} {high:?}: {step:.2}");
            }
        }
    }

    #[test]
    fn text_can_be_read_on_every_surface_it_is_written_on() {
        for look in 0..2 {
            for text in [TEXT, SOFT, ACCENT_TEXT, WRITES] {
                for level in [L0, L1, L2, L3, WRITES_LINE] {
                    // Nothing about writing is written on the ground.
                    if (text, level) == (WRITES, L0) {
                        continue;
                    }
                    let ratio = contrast(both(text)[look], both(level)[look]);
                    assert!(ratio >= 4.5, "{text:?} on {level:?}: {ratio:.2}");
                }
            }
        }
    }
}
