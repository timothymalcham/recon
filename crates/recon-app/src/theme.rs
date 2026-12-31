//! The colours. Surfaces are greys that get lighter the higher they sit,
//! each with a light top edge and a dark bottom one, as if lit from above.
//! There are two greys for text, and one orange for code that writes to a
//! database. Green is where the reader is and what to do next: what is picked,
//! the way to it, and the main thing to press. Nothing else has a colour.
//!
//! A colour is named here and looked up by [`col`] in the palette in use, so
//! nothing that draws needs to know whether that is the light one.

use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{Hsla, Rgba, rgb};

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
const PALETTE: [(u32, u32); 29] = [
    (0x050607, 0xb0b8c3),
    (0x16181c, 0xcfd5dd),
    (0x26282d, 0xe5e9ee),
    (0x373a41, 0xf4f6f9),
    (0x484d57, 0xffffff),
    (0x31353c, 0xe9edf1),
    (0x484d57, 0xf8f9fb),
    (0x626975, 0xffffff),
    (0x7a828f, 0xffffff),
    (0x000000, 0x8791a0),
    (0xfcfcfd, 0x0a0c0f),
    (0xc2c7d0, 0x333943),
    (0x7bf1a8, 0x00c950),
    (0x7bf1a8, 0x0a0c0f),
    (0xffb35f, 0x8f3300),
    (0x40301d, 0xf7dfc2),
    (0x838b98, 0x5d6572),
    (0x000000, 0x141923),
    (0xffb35f, 0xd96400),
    (0x1e2126, 0xdae0e7),
    (0x04120a, 0x0a0c0f),
    (0x215a3a, 0xa6e6c2),
    (0x3f9e69, 0x1f9d50),
    (0x6bd498, 0x45bd74),
    (0xa4f7c4, 0x2bd970),
    (0xc8fbdc, 0x86edae),
    (0x3aa368, 0x008f39),
    (0x1b4a30, 0x07351a),
    (0x6e2600, 0x5e2000),
];

/// The surfaces, lowest first: the ground, the panels, what stands on a
/// panel, what can be pressed, what is on top. Nothing is ever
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
/// Where the reader is: what is picked, wires already travelled, the caret.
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
/// Every other row of a list, so that the eye keeps to one across a card.
pub const BAND: Tint = Tint(19);
/// What is read on the accent.
pub const ON_ACCENT: Tint = Tint(20);
/// What is open on the way to what is picked: a surface of its own, its edge,
/// and that edge along the top.
pub const PASSED: Tint = Tint(21);
pub const PASSED_EDGE: Tint = Tint(22);
pub const PASSED_TOP: Tint = Tint(23);
/// The one thing to press that matters most, which is the accent: under the
/// pointer, and its edges above and below.
pub const PRIMARY_OVER: Tint = Tint(24);
pub const PRIMARY_TOP: Tint = Tint(25);
pub const PRIMARY_LOW: Tint = Tint(26);

/// What words are written in: what is read, what is only glanced at, and what
/// says that something is written to a database.
#[derive(Clone, Copy)]
pub struct Inks {
    pub text: Tint,
    pub soft: Tint,
    pub writes: Tint,
    /// The last of those where it is a dot.
    pub mark: Tint,
}

/// The inks for something that may be picked, which are dark on the accent.
pub fn inks(picked: bool) -> Inks {
    if picked {
        Inks { text: ON_ACCENT, soft: Tint(27), writes: Tint(28), mark: Tint(28) }
    } else {
        Inks { text: TEXT, soft: SOFT, writes: WRITES, mark: WRITES_MARK }
    }
}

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

/// A colour part of the way from one to another.
pub fn between(from: Tint, to: Tint, t: f32, alpha: f32) -> Hsla {
    let (a, b) = (Rgba::from(col(from, 1.0)), Rgba::from(col(to, 1.0)));
    let mix = |a: f32, b: f32| a + (b - a) * t.clamp(0.0, 1.0);
    Rgba { r: mix(a.r, b.r), g: mix(a.g, b.g), b: mix(a.b, b.b), a: alpha }.into()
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

    #[test]
    fn a_banded_row_is_told_from_the_card_and_from_what_is_raised_off_it() {
        for look in 0..2 {
            let [card, band, over] = [L1, BAND, L2].map(|t| light(both(t)[look]));
            assert!(card < band && band < over);
        }
    }

    #[test]
    fn what_is_on_the_way_is_not_taken_for_what_is_picked() {
        for look in 0..2 {
            assert!(contrast(both(PASSED)[look], both(ACCENT)[look]) >= 1.5);
            assert!(light(both(PASSED_TOP)[look]) > light(both(PASSED_EDGE)[look]));
            assert!(light(both(PRIMARY_TOP)[look]) > light(both(PRIMARY_LOW)[look]));
        }
    }

    #[test]
    fn words_can_be_read_on_the_accent() {
        let Inks { text, soft, writes, mark } = inks(true);
        for look in 0..2 {
            for ink in [text, soft, writes, mark] {
                for on in [ACCENT, PRIMARY_OVER] {
                    let ratio = contrast(both(ink)[look], both(on)[look]);
                    assert!(ratio >= 4.5, "{ink:?} on {on:?}: {ratio:.2}");
                }
            }
        }
    }

    #[test]
    fn each_surface_is_told_from_the_one_under_it() {
        for (low, high) in [(L0, L1), (L1, L2), (L2, L3), (L3, L4)] {
            for look in 0..2 {
                let step = contrast(both(low)[look], both(high)[look]);
                assert!(step >= 1.08, "{low:?} {high:?}: {step:.2}");
            }
        }
    }

    #[test]
    fn text_can_be_read_on_every_surface_it_is_written_on() {
        for look in 0..2 {
            for text in [TEXT, SOFT, ACCENT_TEXT, WRITES] {
                for level in [L0, L1, BAND, L2, L3, WRITES_LINE, PASSED] {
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
