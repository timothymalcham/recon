//! Text, for everything that is drawn by hand: the three faces the app uses
//! and how to measure, cut and draw a line in one of them.

use gpui::{App, Font, FontWeight, Hsla, SharedString, TextAlign, TextRun, Window, font, point, px};

const UI_FONT: &str = ".SystemUIFont";
const CODE_FONT: &str = "Menlo";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Face {
    Plain,
    Strong,
    /// Fixed width, for code.
    Code,
}

pub struct Pen {
    plain: Font,
    strong: Font,
    code: Font,
}

impl Pen {
    pub fn new() -> Pen {
        let mut strong = font(UI_FONT);
        strong.weight = FontWeight::MEDIUM;
        Pen { plain: font(UI_FONT), strong, code: font(CODE_FONT) }
    }

    pub fn run(&self, len: usize, face: Face, color: Hsla) -> TextRun {
        let font = match face {
            Face::Plain => &self.plain,
            Face::Strong => &self.strong,
            Face::Code => &self.code,
        };
        TextRun { len, font: font.clone(), color, background_color: None, underline: None, strikethrough: None }
    }

    pub fn width(&self, text: &SharedString, face: Face, size: f32, window: &mut Window) -> f32 {
        let run = self.run(text.len(), face, gpui::black());
        window.text_system().shape_line(text.clone(), px(size), &[run], None).width.into()
    }

    /// Draws one line with its top-left at (x, y) and returns its width.
    #[allow(clippy::too_many_arguments)]
    pub fn text(&self, text: &SharedString, face: Face, x: f32, y: f32, size: f32, color: Hsla, window: &mut Window, cx: &mut App) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        let run = self.run(text.len(), face, color);
        let line = window.text_system().shape_line(text.clone(), px(size), &[run], None);
        let width: f32 = line.width.into();
        let _ = line.paint(point(px(x), px(y)), px(size * 1.4), TextAlign::Left, None, window, cx);
        width
    }

    /// Draws one line in several colours: each run is a length in bytes and
    /// its colour, and together they cover the line.
    #[allow(clippy::too_many_arguments)]
    pub fn runs(&self, text: &SharedString, face: Face, x: f32, y: f32, size: f32, runs: &[(usize, Hsla)], window: &mut Window, cx: &mut App) {
        if text.is_empty() || runs.iter().map(|r| r.0).sum::<usize>() != text.len() {
            return;
        }
        let runs: Vec<TextRun> = runs.iter().map(|&(len, color)| self.run(len, face, color)).collect();
        let line = window.text_system().shape_line(text.clone(), px(size), &runs, None);
        let _ = line.paint(point(px(x), px(y)), px(size * 1.4), TextAlign::Left, None, window, cx);
    }

    /// The text, or as much of it as fits in `room` followed by an ellipsis.
    pub fn fit(&self, text: &str, face: Face, size: f32, room: f32, window: &mut Window) -> SharedString {
        let whole: SharedString = text.to_string().into();
        let width = self.width(&whole, face, size, window);
        if width <= room {
            return whole;
        }
        let chars: Vec<char> = text.chars().collect();
        let mut keep = ((chars.len() as f32 * room / width) as usize).min(chars.len().saturating_sub(1));
        loop {
            let cut: SharedString = (chars[..keep].iter().collect::<String>() + "\u{2026}").into();
            if keep <= 1 || self.width(&cut, face, size, window) <= room {
                return cut;
            }
            keep -= 1;
        }
    }

    /// As `fit`, but what is left out is the start: the end of a long file
    /// path, the file's own name and the line, is the part that tells two apart.
    pub fn fit_end(&self, text: &str, face: Face, size: f32, room: f32, window: &mut Window) -> SharedString {
        let whole: SharedString = text.to_string().into();
        let width = self.width(&whole, face, size, window);
        if width <= room {
            return whole;
        }
        let chars: Vec<char> = text.chars().collect();
        let mut keep = ((chars.len() as f32 * room / width) as usize).min(chars.len().saturating_sub(1));
        loop {
            let cut: SharedString = ("\u{2026}".to_string() + &chars[chars.len() - keep..].iter().collect::<String>()).into();
            if keep <= 1 || self.width(&cut, face, size, window) <= room {
                return cut;
            }
            keep -= 1;
        }
    }

    /// Breaks text into lines no wider than `room`, at spaces.
    pub fn wrap(&self, text: &str, face: Face, size: f32, room: f32, window: &mut Window) -> Vec<SharedString> {
        let mut lines: Vec<SharedString> = Vec::new();
        let mut line = String::new();
        for word in text.split_whitespace() {
            let tried = if line.is_empty() { word.to_string() } else { format!("{line} {word}") };
            if !line.is_empty() && self.width(&tried.clone().into(), face, size, window) > room {
                lines.push(std::mem::take(&mut line).into());
                line = word.to_string();
            } else {
                line = tried;
            }
        }
        if !line.is_empty() {
            lines.push(line.into());
        }
        lines
    }
}
