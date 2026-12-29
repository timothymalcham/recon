//! Text, for everything that is drawn by hand: the faces and the three sizes
//! the app uses, and how to measure, cut and draw a line in one of them.

use std::borrow::Cow;

use gpui::{App, Font, FontStyle, FontWeight, Hsla, SharedString, TextAlign, TextRun, Window, font, point, px};

/// IBM Plex, which comes with the app: see `assets/fonts` for its licence.
const UI_FONT: &str = "IBM Plex Sans";
const CODE_FONT: &str = "IBM Plex Mono";
const FONTS: [&[u8]; 4] = [
    include_bytes!("../assets/fonts/IBMPlexSans-Regular.ttf"),
    include_bytes!("../assets/fonts/IBMPlexSans-SemiBold.ttf"),
    include_bytes!("../assets/fonts/IBMPlexMono-Regular.ttf"),
    include_bytes!("../assets/fonts/IBMPlexMono-Italic.ttf"),
];

/// Makes the app's own fonts known. Called once, before anything is drawn.
pub fn load_fonts(cx: &App) -> anyhow::Result<()> {
    cx.text_system().add_fonts(FONTS.iter().map(|f| Cow::Borrowed(*f)).collect())
}

/// The size of a piece of text. There are three, and no way to make another.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Size {
    px: f32,
    /// The height of a line of it.
    pub line: f32,
}

pub const SMALL: Size = Size { px: 11.0, line: 16.0 };
pub const BODY: Size = Size { px: 13.0, line: 18.0 };
pub const TITLE: Size = Size { px: 17.0, line: 22.0 };

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Face {
    Plain,
    Strong,
    /// Fixed width, for code.
    Code,
    /// The same leaning, for what is written in code for people.
    Note,
}

pub struct Pen {
    plain: Font,
    strong: Font,
    code: Font,
    note: Font,
}

impl Pen {
    pub fn new() -> Pen {
        let mut strong = font(UI_FONT);
        strong.weight = FontWeight::SEMIBOLD;
        let mut note = font(CODE_FONT);
        note.style = FontStyle::Italic;
        Pen { plain: font(UI_FONT), strong, code: font(CODE_FONT), note }
    }

    pub fn run(&self, len: usize, face: Face, color: Hsla) -> TextRun {
        let font = match face {
            Face::Plain => &self.plain,
            Face::Strong => &self.strong,
            Face::Code => &self.code,
            Face::Note => &self.note,
        };
        TextRun { len, font: font.clone(), color, background_color: None, underline: None, strikethrough: None }
    }

    pub fn width(&self, text: &SharedString, face: Face, size: Size, window: &mut Window) -> f32 {
        let run = self.run(text.len(), face, gpui::black());
        window.text_system().shape_line(text.clone(), px(size.px), &[run], None).width.into()
    }

    /// Draws one line with its top-left at (x, y) and returns its width.
    #[allow(clippy::too_many_arguments)]
    pub fn text(&self, text: &SharedString, face: Face, x: f32, y: f32, size: Size, color: Hsla, window: &mut Window, cx: &mut App) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        let run = self.run(text.len(), face, color);
        let line = window.text_system().shape_line(text.clone(), px(size.px), &[run], None);
        let width: f32 = line.width.into();
        let _ = line.paint(point(px(x), px(y)), px(size.line), TextAlign::Left, None, window, cx);
        width
    }

    /// Draws one line in several faces and colours: each run is a length in
    /// bytes, and together they cover the line.
    #[allow(clippy::too_many_arguments)]
    pub fn runs(&self, text: &SharedString, x: f32, y: f32, size: Size, runs: &[(usize, Face, Hsla)], window: &mut Window, cx: &mut App) {
        if text.is_empty() || runs.iter().map(|r| r.0).sum::<usize>() != text.len() {
            return;
        }
        let runs: Vec<TextRun> = runs.iter().map(|&(len, face, color)| self.run(len, face, color)).collect();
        let line = window.text_system().shape_line(text.clone(), px(size.px), &runs, None);
        let _ = line.paint(point(px(x), px(y)), px(size.line), TextAlign::Left, None, window, cx);
    }

    /// As `text`, ending at `right` instead of starting at `x`.
    #[allow(clippy::too_many_arguments)]
    pub fn text_to(&self, text: &SharedString, face: Face, right: f32, y: f32, size: Size, color: Hsla, window: &mut Window, cx: &mut App) -> f32 {
        let width = self.width(text, face, size, window);
        self.text(text, face, right - width, y, size, color, window, cx)
    }

    /// The text, or as much of it as fits in `room` followed by an ellipsis.
    pub fn fit(&self, text: &str, face: Face, size: Size, room: f32, window: &mut Window) -> SharedString {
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
    pub fn fit_end(&self, text: &str, face: Face, size: Size, room: f32, window: &mut Window) -> SharedString {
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

    /// As `fit`, but both ends are kept: names that start alike often end differently.
    pub fn fit_ends(&self, text: &str, face: Face, size: Size, room: f32, window: &mut Window) -> SharedString {
        let whole: SharedString = text.to_string().into();
        if self.width(&whole, face, size, window) <= room {
            return whole;
        }
        let end = self.fit_end(text, face, size, room * 0.55, window);
        let end = end.trim_start_matches('\u{2026}').to_string();
        let left = room - self.width(&end.clone().into(), face, size, window);
        format!("{}{end}", self.fit(text, face, size, left, window)).into()
    }

    /// As `fit`, for a call: where its name, which ends at `reach`, would be
    /// cut off, what it is called on is left out instead, a part at a time.
    pub fn fit_call(&self, text: &str, reach: usize, size: Size, room: f32, window: &mut Window) -> SharedString {
        let mut from = 0;
        loop {
            let said = if from == 0 { text.to_string() } else { format!("\u{2026}{}", &text[from..]) };
            let name_end = reach.saturating_sub(from) + if from == 0 { 0 } else { '\u{2026}'.len_utf8() };
            let shown: SharedString = said.get(..name_end).unwrap_or("").to_string().into();
            // With room for the mark that says it goes on.
            let next = text.get(from..reach).and_then(|t| t.find(['.', ':'])).map(|at| from + at + 1);
            match next.filter(|_| self.width(&shown, Face::Code, size, window) + 8.0 > room) {
                Some(next) => from = next + text[next..].len() - text[next..].trim_start_matches([':', '.']).len(),
                None => return self.fit(&said, Face::Code, size, room, window),
            }
        }
    }

    /// As `fit`, but what is left out is the middle, up to where the last part
    /// of a path starts: `/bookings/…/guests`.
    pub fn fit_middle(&self, text: &str, face: Face, size: Size, room: f32, window: &mut Window) -> SharedString {
        let whole: SharedString = text.to_string().into();
        if self.width(&whole, face, size, window) <= room {
            return whole;
        }
        let Some(at) = text.rfind('/').filter(|&at| at > 0) else { return self.fit(text, face, size, room, window) };
        let tail = &text[at..];
        let left = room - self.width(&tail.to_string().into(), face, size, window);
        if left < room * 0.3 {
            return self.fit(text, face, size, room, window);
        }
        format!("{}{tail}", self.fit(&text[..at], face, size, left, window)).into()
    }

    /// Breaks text into lines no wider than `room`, at spaces.
    pub fn wrap(&self, text: &str, face: Face, size: Size, room: f32, window: &mut Window) -> Vec<SharedString> {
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
