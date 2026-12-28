//! The colours. A dark, quiet palette and a light one made to match it:
//! boxes a shade apart the deeper they nest, one accent, and a muted colour
//! per language. Everything is named by its dark value; [`col`] turns that
//! into the colour of the palette in use, so nothing that draws needs to
//! know which that is.

use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{Hsla, rgb};
use recon_core::model::Family;

static LIGHT: AtomicBool = AtomicBool::new(false);

/// Chooses the light palette or the dark one for everything drawn from now on.
pub fn set_light(on: bool) {
    LIGHT.store(on, Ordering::Relaxed);
}

pub fn is_light() -> bool {
    LIGHT.load(Ordering::Relaxed)
}

/// Marks a colour that is already of the palette in use: the result of a blend.
const DONE: u32 = 0x0100_0000;

/// The colour of the palette in use that stands where this dark one does.
fn resolve(hex: u32) -> u32 {
    if hex & DONE != 0 {
        return hex & 0x00ff_ffff;
    }
    if !is_light() {
        return hex;
    }
    match hex {
        BG => 0xf4f3ef,
        CARD => 0xffffff,
        CARD_BORDER => 0xc3c7cf,
        BOX_BORDER => 0xd9d9d6,
        TEXT => 0x1e222a,
        TEXT_DIM => 0x5a6371,
        TEXT_FAINT => 0x868d99,
        ACCENT => 0x2c6bd1,
        INCOMING => 0xa9691a,
        EDGE => 0x7a8392,
        PANEL => 0xfbfaf7,
        RAIL => 0xebe9e3,
        // Open boxes, outermost first.
        0x181b20 => 0xeeece7,
        0x1c1f25 => 0xe8e6e0,
        0x20242b => 0xe2e0d9,
        0x242830 => 0xdcdad2,
        // Languages.
        0xd39a6a => 0xb5703a,
        0x6fa8c7 => 0x3b7da1,
        0xd4c26a => 0x9a8a1f,
        // Domains.
        0x7fb3d5 => 0x3c82b4,
        0xc59bd8 => 0x965cb4,
        0x8fc98f => 0x4a954a,
        0xe0a56b => 0xbb772b,
        0xd98a94 => 0xbb5468,
        0x6fc7c0 => 0x2c958d,
        0xc9c46a => 0x958f28,
        0x9aa3e8 => 0x5966c8,
        // Code.
        0x6d7688 => 0x8b919c,
        0xa3c497 => 0x4a7a38,
        0xd3a57c => 0xa3622a,
        0xb39ddb => 0x774db0,
        0x7cc0c4 => 0x277b82,
        0x8bb4f5 => 0x2d5fc0,
        other => other,
    }
}

/// Mixes two colours. The result is of the palette in use, and stays so
/// when it is mixed again or drawn.
pub fn blend(a: u32, b: u32, t: f32) -> u32 {
    let (a, b) = (resolve(a), resolve(b));
    let ch = |shift: u32| -> u32 {
        let (x, y) = (((a >> shift) & 0xff) as f32, ((b >> shift) & 0xff) as f32);
        ((x + (y - x) * t.clamp(0.0, 1.0)).round() as u32) << shift
    };
    ch(16) | ch(8) | ch(0) | DONE
}

pub const BG: u32 = 0x131519;
pub const CARD: u32 = 0x242932;
pub const CARD_BORDER: u32 = 0x363d4a;
pub const BOX_BORDER: u32 = 0x2a2f39;
pub const TEXT: u32 = 0xe6e9ef;
pub const TEXT_DIM: u32 = 0x8f98a8;
pub const TEXT_FAINT: u32 = 0x5f6878;
pub const ACCENT: u32 = 0x6ea8fe;
/// What points at the lit item, as against what it points at.
pub const INCOMING: u32 = 0xd9a86c;
pub const EDGE: u32 = 0x9aa4b5;
pub const PANEL: u32 = 0x0d0f12;
/// The guide rail and the code drawer.
pub const RAIL: u32 = 0x0f1115;

/// What is new since the point compared with, what is different, and what
/// is gone. Three of the domain hues, so both palettes already have them.
pub const NEW: u32 = 0x8fc98f;
pub const CHANGED: u32 = 0xe0a56b;
pub const GONE: u32 = 0xd98a94;

pub fn col(hex: u32, alpha: f32) -> Hsla {
    let mut color: Hsla = rgb(resolve(hex)).into();
    color.a = alpha;
    color
}

/// The fill of an open box `depth` levels down.
pub fn box_fill(depth: u8) -> u32 {
    [0x181b20, 0x1c1f25, 0x20242b, 0x242830][(depth.max(1) as usize - 1).min(3)]
}

pub fn lang(family: Family) -> u32 {
    match family {
        Family::Rust => 0xd39a6a,
        Family::Python => 0x6fa8c7,
        Family::Js => 0xd4c26a,
    }
}

/// The colours of code. Quiet ones: the code is read, not looked at.
pub fn syntax(tone: crate::syntax::Tone) -> u32 {
    use crate::syntax::Tone;
    match tone {
        Tone::Plain => TEXT,
        Tone::Comment => 0x6d7688,
        Tone::Text => 0xa3c497,
        Tone::Number => 0xd3a57c,
        Tone::Keyword => 0xb39ddb,
        Tone::Type => 0x7cc0c4,
        Tone::Func => 0x8bb4f5,
        Tone::Meta => TEXT_DIM,
    }
}

/// The colour of the nth domain. Eight quiet hues, used again past the eighth.
pub fn domain(n: usize) -> u32 {
    [0x7fb3d5, 0xc59bd8, 0x8fc98f, 0xe0a56b, 0xd98a94, 0x6fc7c0, 0xc9c46a, 0x9aa3e8][n % 8]
}
