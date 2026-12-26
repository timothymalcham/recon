//! The colours. One dark, quiet palette: boxes a shade lighter the deeper
//! they nest, one accent, and a muted colour per language.

use gpui::{Hsla, rgb};
use recon_core::model::Family;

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

pub fn col(hex: u32, alpha: f32) -> Hsla {
    let mut color: Hsla = rgb(hex).into();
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
