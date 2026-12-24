//! Glyph outlines read straight from the system font file with ttf-parser. GPUI 0.3.0
//! has no public way to get a glyph's outline, so text strategy (d) loads the same
//! family GPUI draws with and builds paths itself. No shaping: advances only, which is
//! enough for the ASCII labels in the spike (no kerning, no ligatures, no fallback).

use std::collections::HashMap;

use ttf_parser::{Face, OutlineBuilder, Width};

pub const FONT_FAMILY: &str = "Helvetica Neue";
const FONT_PATH: &str = "/System/Library/Fonts/HelveticaNeue.ttc";

#[derive(Clone, Copy, Debug)]
pub enum Seg {
    Move(f32, f32),
    Line(f32, f32),
    Quad(f32, f32, f32, f32),
    Cubic(f32, f32, f32, f32, f32, f32),
    Close,
}

#[derive(Default)]
pub struct Glyph {
    /// Advance in em units.
    pub advance: f32,
    /// Outline in em units, y up.
    pub segs: Vec<Seg>,
}

pub struct OutlineFace {
    face: Face<'static>,
    scale: f32,
    /// Ascent and descent in em units, both positive.
    pub ascent: f32,
    pub descent: f32,
    glyphs: HashMap<char, Glyph>,
}

struct Collector {
    scale: f32,
    segs: Vec<Seg>,
}

impl OutlineBuilder for Collector {
    fn move_to(&mut self, x: f32, y: f32) {
        self.segs.push(Seg::Move(x * self.scale, y * self.scale));
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.segs.push(Seg::Line(x * self.scale, y * self.scale));
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let s = self.scale;
        self.segs.push(Seg::Quad(x1 * s, y1 * s, x * s, y * s));
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let s = self.scale;
        self.segs
            .push(Seg::Cubic(x1 * s, y1 * s, x2 * s, y2 * s, x * s, y * s));
    }
    fn close(&mut self) {
        self.segs.push(Seg::Close);
    }
}

impl OutlineFace {
    fn new(face: Face<'static>) -> Self {
        let scale = 1.0 / face.units_per_em() as f32;
        Self {
            ascent: face.ascender() as f32 * scale,
            descent: -(face.descender() as f32) * scale,
            face,
            scale,
            glyphs: HashMap::new(),
        }
    }

    pub fn glyph(&mut self, ch: char) -> &Glyph {
        let (face, scale) = (&self.face, self.scale);
        self.glyphs.entry(ch).or_insert_with(|| {
            let Some(id) = face.glyph_index(ch) else {
                return Glyph {
                    advance: 0.5,
                    segs: Vec::new(),
                };
            };
            let mut collector = Collector {
                scale,
                segs: Vec::new(),
            };
            face.outline_glyph(id, &mut collector);
            Glyph {
                advance: face.glyph_hor_advance(id).unwrap_or(0) as f32 * scale,
                segs: collector.segs,
            }
        })
    }

    /// Width of `text` in em units.
    pub fn measure(&mut self, text: &str) -> f32 {
        text.chars().map(|ch| self.glyph(ch).advance).sum()
    }
}

pub struct OutlineFonts {
    pub regular: OutlineFace,
    pub bold: OutlineFace,
}

impl OutlineFonts {
    pub fn load() -> Result<Self, String> {
        let data: &'static [u8] = Box::leak(
            std::fs::read(FONT_PATH)
                .map_err(|e| format!("{FONT_PATH}: {e}"))?
                .into_boxed_slice(),
        );
        let count = ttf_parser::fonts_in_collection(data).unwrap_or(1);
        let mut regular = None;
        let mut bold = None;
        for index in 0..count {
            let Ok(face) = Face::parse(data, index) else {
                continue;
            };
            if face.is_italic() || face.width() != Width::Normal {
                continue;
            }
            match face.weight().to_number() {
                400 if regular.is_none() => regular = Some(face),
                700 if bold.is_none() => bold = Some(face),
                _ => {}
            }
        }
        Ok(Self {
            regular: OutlineFace::new(regular.ok_or("no regular face in the font file")?),
            bold: OutlineFace::new(bold.ok_or("no bold face in the font file")?),
        })
    }

    pub fn face(&mut self, bold: bool) -> &mut OutlineFace {
        if bold { &mut self.bold } else { &mut self.regular }
    }
}
