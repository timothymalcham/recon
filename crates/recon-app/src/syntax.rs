//! Colour for the code in the drawer. A small lexer of its own for each
//! language family: enough to tell comments, strings, numbers, keywords,
//! types and the names of functions apart, and nothing that needs the code
//! parsed. It reads what it is given from the top, so a function shown from
//! the middle of a file is taken to start in ordinary code.

use recon_core::model::Family;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tone {
    Plain,
    Comment,
    Text,
    Number,
    Keyword,
    Type,
    Func,
    /// Attributes and decorators.
    Meta,
}

/// A stretch of one line, by its length in bytes.
pub type Span = (usize, Tone);

/// The language a file is written in, going by its name.
pub fn family_of(path: &str) -> Option<Family> {
    match path.rsplit('.').next()? {
        "rs" => Some(Family::Rust),
        "py" | "pyi" => Some(Family::Python),
        "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "mts" | "cts" => Some(Family::Js),
        _ => None,
    }
}

/// What a line begins inside of.
#[derive(Clone, Copy, PartialEq)]
enum Within {
    Code,
    /// A `/* */` comment.
    Block,
    /// A Python string in three quotes of this kind.
    Triple(u8),
    /// A JavaScript template in backticks.
    Template,
    /// A Rust raw string closed by a quote and this many hashes.
    Raw(usize),
}

const RUST: &[&str] = &[
    "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern", "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod",
    "move", "mut", "pub", "ref", "return", "self", "Self", "static", "struct", "super", "trait", "true", "type", "unsafe", "use", "where", "while",
];
const PYTHON: &[&str] = &[
    "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del", "elif", "else", "except", "False", "finally", "for", "from", "global", "if", "import",
    "in", "is", "lambda", "None", "nonlocal", "not", "or", "pass", "raise", "return", "self", "True", "try", "while", "with", "yield", "match", "case",
];
const JS: &[&str] = &[
    "abstract", "as", "async", "await", "break", "case", "catch", "class", "const", "continue", "default", "delete", "do", "else", "enum", "export", "extends", "false",
    "finally", "for", "from", "function", "if", "implements", "import", "in", "instanceof", "interface", "let", "new", "null", "of", "private", "protected", "public",
    "readonly", "return", "static", "super", "switch", "this", "throw", "true", "try", "type", "typeof", "undefined", "var", "void", "while", "yield",
];

/// The spans of each line. Every line's spans add up to its length.
pub fn tones<S: AsRef<str>>(lines: &[S], family: Family) -> Vec<Vec<Span>> {
    let mut within = Within::Code;
    lines.iter().map(|line| line_tones(line.as_ref(), family, &mut within)).collect()
}

fn line_tones(line: &str, family: Family, within: &mut Within) -> Vec<Span> {
    let b = line.as_bytes();
    let mut out: Vec<Span> = Vec::new();
    let mut push = |len: usize, tone: Tone| {
        if len == 0 {
            return;
        }
        match out.last_mut() {
            Some(last) if last.1 == tone => last.0 += len,
            _ => out.push((len, tone)),
        }
    };
    let keywords = match family {
        Family::Rust => RUST,
        Family::Python => PYTHON,
        Family::Js => JS,
    };
    let starts = |i: usize, what: &str| b[i..].starts_with(what.as_bytes());
    let mut i = 0;
    // The word before the one being read, which says what a name is.
    let mut before = "";
    while i < b.len() {
        match *within {
            Within::Block => {
                let end = line[i..].find("*/").map(|at| i + at + 2);
                push(end.unwrap_or(b.len()) - i, Tone::Comment);
                if end.is_some() {
                    *within = Within::Code;
                }
                i = end.unwrap_or(b.len());
                continue;
            }
            Within::Triple(quote) => {
                let close = [quote; 3];
                let end = find(b, i, &close).map(|at| at + 3);
                push(end.unwrap_or(b.len()) - i, Tone::Text);
                if end.is_some() {
                    *within = Within::Code;
                }
                i = end.unwrap_or(b.len());
                continue;
            }
            Within::Template => {
                let end = string_end(b, i, b'`');
                push(end.unwrap_or(b.len()) - i, Tone::Text);
                if end.is_some() {
                    *within = Within::Code;
                }
                i = end.unwrap_or(b.len());
                continue;
            }
            Within::Raw(hashes) => {
                let close: Vec<u8> = std::iter::once(b'"').chain(std::iter::repeat_n(b'#', hashes)).collect();
                let end = find(b, i, &close).map(|at| at + close.len());
                push(end.unwrap_or(b.len()) - i, Tone::Text);
                if end.is_some() {
                    *within = Within::Code;
                }
                i = end.unwrap_or(b.len());
                continue;
            }
            Within::Code => {}
        }
        let c = b[i];
        // Comments.
        if (family != Family::Python && starts(i, "//")) || (family == Family::Python && c == b'#') {
            push(b.len() - i, Tone::Comment);
            break;
        }
        if family != Family::Python && starts(i, "/*") {
            *within = Within::Block;
            push(2, Tone::Comment);
            i += 2;
            continue;
        }
        // Attributes and decorators.
        if family == Family::Rust && (starts(i, "#[") || starts(i, "#![")) {
            let mut depth = 0i32;
            let mut end = b.len();
            for (at, &ch) in b.iter().enumerate().skip(i) {
                match ch {
                    b'[' => depth += 1,
                    b']' => {
                        depth -= 1;
                        if depth == 0 {
                            end = at + 1;
                            break;
                        }
                    }
                    _ => {}
                }
            }
            push(end - i, Tone::Meta);
            i = end;
            continue;
        }
        if c == b'@' && family != Family::Rust && line[..i].trim().is_empty() {
            let end = i + 1 + b[i + 1..].iter().take_while(|&&ch| ch.is_ascii_alphanumeric() || ch == b'_' || ch == b'.').count();
            push(end - i, Tone::Meta);
            i = end;
            continue;
        }
        // Strings.
        if family == Family::Python && (starts(i, "\"\"\"") || starts(i, "'''")) {
            *within = Within::Triple(c);
            push(3, Tone::Text);
            i += 3;
            continue;
        }
        if family == Family::Js && c == b'`' {
            *within = Within::Template;
            push(1, Tone::Text);
            i += 1;
            continue;
        }
        if family == Family::Rust && c == b'r' && (starts(i + 1, "\"") || starts(i + 1, "#")) {
            let hashes = b[i + 1..].iter().take_while(|&&ch| ch == b'#').count();
            if b.get(i + 1 + hashes) == Some(&b'"') {
                *within = Within::Raw(hashes);
                push(2 + hashes, Tone::Text);
                i += 2 + hashes;
                continue;
            }
        }
        if c == b'"' || (c == b'\'' && family != Family::Rust) {
            let end = string_end(b, i + 1, c).unwrap_or(b.len());
            push(end - i, Tone::Text);
            i = end;
            continue;
        }
        if c == b'\'' {
            // Rust: a character if it closes within a few bytes, else a lifetime.
            let close = if b.get(i + 1) == Some(&b'\\') { string_end(b, i + 1, b'\'').filter(|&e| e - i <= 12) } else { char_end(line, i) };
            match close {
                Some(end) => {
                    push(end - i, Tone::Text);
                    i = end;
                }
                None => {
                    let end = i + 1 + b[i + 1..].iter().take_while(|&&ch| ch.is_ascii_alphanumeric() || ch == b'_').count();
                    push(end - i, Tone::Type);
                    i = end;
                }
            }
            continue;
        }
        // Numbers.
        if c.is_ascii_digit() {
            let end = i + b[i..].iter().take_while(|&&ch| ch.is_ascii_alphanumeric() || ch == b'_' || ch == b'.').count();
            // `0..n` is two numbers, not one.
            let end = line[i..end].find("..").map(|at| i + at).unwrap_or(end);
            push(end - i, Tone::Number);
            i = end;
            continue;
        }
        // Words.
        if c.is_ascii_alphabetic() || c == b'_' || c >= 0x80 {
            let end = i + b[i..].iter().take_while(|&&ch| ch.is_ascii_alphanumeric() || ch == b'_' || ch >= 0x80).count();
            let word = &line[i..end];
            let after = b[end..].iter().copied().find(|ch| !ch.is_ascii_whitespace());
            let tone = if keywords.contains(&word) {
                Tone::Keyword
            } else if matches!(before, "fn" | "def" | "function") {
                Tone::Func
            } else if matches!(before, "struct" | "enum" | "trait" | "class" | "interface" | "type" | "impl" | "mod") {
                Tone::Type
            } else if after == Some(b'(') || (family == Family::Rust && b.get(end) == Some(&b'!') && b.get(end + 1) != Some(&b'=')) {
                // A name written like a type that is called is still a type being made.
                if word.starts_with(|ch: char| ch.is_ascii_uppercase()) { Tone::Type } else { Tone::Func }
            } else if word.len() > 1 && word.bytes().all(|ch| ch.is_ascii_uppercase() || ch.is_ascii_digit() || ch == b'_') && word.bytes().any(|ch| ch.is_ascii_uppercase()) {
                Tone::Number
            } else if word.starts_with(|ch: char| ch.is_ascii_uppercase()) {
                Tone::Type
            } else {
                Tone::Plain
            };
            push(end - i, tone);
            before = word;
            i = end;
            continue;
        }
        // Everything else, a character at a time so that no character is split.
        let len = line[i..].chars().next().map_or(1, char::len_utf8);
        if !c.is_ascii_whitespace() {
            before = "";
        }
        push(len, Tone::Plain);
        i += len;
    }
    out
}

fn find(b: &[u8], from: usize, what: &[u8]) -> Option<usize> {
    b[from..].windows(what.len()).position(|w| w == what).map(|at| from + at)
}

/// Where a string that is open at `from` ends, just past its closing quote.
fn string_end(b: &[u8], from: usize, quote: u8) -> Option<usize> {
    let mut i = from;
    while i < b.len() {
        match b[i] {
            b'\\' => i += 2,
            ch if ch == quote => return Some(i + 1),
            _ => i += 1,
        }
    }
    None
}

/// Where a Rust character literal that opens at `at` ends, if that is what it is.
fn char_end(line: &str, at: usize) -> Option<usize> {
    let mut chars = line[at + 1..].char_indices();
    let (_, first) = chars.next()?;
    let (next, close) = chars.next()?;
    (close == '\'' && first != '\'').then_some(at + 1 + next + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn told(line: &str, family: Family) -> Vec<(String, Tone)> {
        let spans = &tones(&[line], family)[0];
        assert_eq!(spans.iter().map(|s| s.0).sum::<usize>(), line.len(), "{line}");
        let mut at = 0;
        spans
            .iter()
            .map(|&(len, tone)| {
                let piece = line[at..at + len].to_string();
                at += len;
                (piece, tone)
            })
            .filter(|(piece, _)| !piece.trim().is_empty())
            .collect()
    }

    #[test]
    fn rust_is_told_apart() {
        let got = told("pub fn run(args: &'a Args) -> Result<u8> { let n = 0..10; print!(\"hi\"); 'x' } // done", Family::Rust);
        let tone = |piece: &str| got.iter().find(|g| g.0.trim() == piece).map(|g| g.1);
        assert_eq!(tone("run"), Some(Tone::Func));
        assert_eq!(tone("'a"), Some(Tone::Type));
        assert_eq!(tone("Args"), Some(Tone::Type));
        assert_eq!(tone("0"), Some(Tone::Number));
        assert_eq!(tone("10"), Some(Tone::Number));
        assert_eq!(tone("print"), Some(Tone::Func));
        assert_eq!(tone("\"hi\""), Some(Tone::Text));
        assert_eq!(tone("'x'"), Some(Tone::Text));
        assert_eq!(tone("// done"), Some(Tone::Comment));
        assert!(got.iter().any(|g| g.0.trim() == "pub fn" && g.1 == Tone::Keyword) || tone("fn") == Some(Tone::Keyword) || tone("pub") == Some(Tone::Keyword));
    }

    #[test]
    fn what_spans_lines_is_carried_over() {
        let py = tones(&["def f(x):", "    \"\"\"Says", "    hello.\"\"\"", "    return x  # back"], Family::Python);
        assert_eq!(py[1].last().map(|s| s.1), Some(Tone::Text));
        assert_eq!(py[2], vec![(13, Tone::Text)]);
        assert_eq!(py[3].last().map(|s| s.1), Some(Tone::Comment));
        let js = tones(&["const a = `one", "two ${b}`; /* c", "d */ let e = 1;"], Family::Js);
        assert_eq!(js[1][0].1, Tone::Text);
        assert_eq!(js[2][0], (4, Tone::Comment));
        assert_eq!(js[2].last().map(|s| s.1), Some(Tone::Plain));
    }

    #[test]
    fn every_line_adds_up() {
        for line in ["let s = \"caf\u{e9} \\\" x\"; // \u{2713}", "r#\"raw \" still\"# + 'a", "#[derive(Debug)] struct \u{c5}ngstr\u{f6}m;", "x = 'it''s' @ y", ""] {
            for family in [Family::Rust, Family::Python, Family::Js] {
                let spans = &tones(&[line], family)[0];
                assert_eq!(spans.iter().map(|s| s.0).sum::<usize>(), line.len(), "{line:?}");
                let mut at = 0;
                for s in spans {
                    at += s.0;
                    assert!(line.is_char_boundary(at), "{line:?} at {at}");
                }
            }
        }
    }
}
