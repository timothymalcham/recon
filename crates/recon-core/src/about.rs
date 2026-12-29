//! What a part of the code says it is for, in its own words: the description
//! in a package's manifest, the comment its first file opens with, or the
//! first sentence of its README. Read from the files when it is asked for and
//! never stored, so that it costs neither tokens nor room in the index.

use std::io::Read;
use std::path::Path;

/// Nothing past this much of a file is read: what it says of itself comes first.
const HEAD: u64 = 8 * 1024;
/// Longer than this and it is not a line any more.
const LONGEST: usize = 220;

/// The files that speak for the directory they are in, likeliest first.
const LEADS: [&str; 14] = [
    "src/lib.rs",
    "lib.rs",
    "mod.rs",
    "src/main.rs",
    "main.rs",
    "__init__.py",
    "index.ts",
    "index.tsx",
    "index.js",
    "src/index.ts",
    "src/index.tsx",
    "src/index.js",
    "main.py",
    "__main__.py",
];

fn head(path: &Path) -> Option<String> {
    let mut bytes = Vec::new();
    std::fs::File::open(path).ok()?.take(HEAD).read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// What a directory or a package says it is for. `dir` is relative to `root`.
pub fn of_dir(root: &Path, dir: &str) -> Option<String> {
    let at = root.join(dir);
    manifest(&at)
        .or_else(|| LEADS.iter().find_map(|name| comment(name, &head(&at.join(name))?)))
        // A Rust module may be written beside its directory.
        .or_else(|| comment("mod.rs", &head(&at.with_extension("rs"))?))
        .or_else(|| ["README.md", "readme.md", "Readme.md", "README.rst"].iter().find_map(|name| readme(&head(&at.join(name))?)))
}

/// What a file says it is for.
pub fn of_file(root: &Path, path: &str) -> Option<String> {
    comment(path, &head(&root.join(path))?)
}

fn manifest(dir: &Path) -> Option<String> {
    let whole = |name: &str| std::fs::metadata(dir.join(name)).ok().filter(|m| m.len() < 512 * 1024).and_then(|_| std::fs::read_to_string(dir.join(name)).ok());
    let toml = |name: &str, table: &str| Some(whole(name)?.parse::<toml::Table>().ok()?.get(table)?.get("description")?.as_str()?.to_string());
    let json = || Some(serde_json::from_str::<serde_json::Value>(&whole("package.json")?).ok()?.get("description")?.as_str()?.to_string());
    [toml("Cargo.toml", "package"), json(), toml("pyproject.toml", "project")].into_iter().flatten().find_map(|said| sentence(&said))
}

/// The first sentence of the comment a file opens with, if it is about the
/// file and not about the first thing in it.
fn comment(name: &str, text: &str) -> Option<String> {
    let text = text.trim_start_matches('\u{feff}');
    let said = match name.rsplit('.').next()? {
        "rs" => text.lines().map(str::trim).skip_while(|l| l.is_empty() || (l.starts_with("//") && !l.starts_with("//!")) || l.starts_with("#!")).map_while(|l| l.strip_prefix("//!")).collect::<Vec<_>>().join("\n"),
        "py" | "pyi" => docstring(text.lines().skip_while(|l| l.trim().is_empty() || l.starts_with('#')))?,
        _ => {
            let mut rest = text;
            loop {
                rest = skip_directives(rest);
                let (said, after, block) = script_comment(rest)?;
                let next = after.lines().next().unwrap_or("").trim();
                let marked = ["@file", "@module", "@packageDocumentation"].iter().any(|m| said.contains(m));
                let of_file = marked || next.is_empty() || ["import ", "import{", "export * ", "'use ", "\"use "].iter().any(|s| next.starts_with(s));
                // A blank line after a comment parts it from the code; one
                // straight over a function is that function's.
                if of_file && let Some(found) = paragraphs(&said).find_map(|p| sentence(&p)).filter(|s| marked || !aside(s)) {
                    return Some(found);
                }
                if !block && !of_file || after.len() == rest.len() {
                    return None;
                }
                if !of_file {
                    return None;
                }
                rest = after;
            }
        }
    };
    paragraphs(&said).find_map(|p| sentence(&p))
}

/// Passes over blank lines, `#!` and "use client".
fn skip_directives(mut text: &str) -> &str {
    loop {
        text = text.trim_start();
        let line = text.lines().next().unwrap_or("");
        if !(line.starts_with("#!") || line.starts_with("'use ") || line.starts_with("\"use ")) {
            return text;
        }
        text = &text[line.len()..];
    }
}

/// The comment some JavaScript begins with, what follows it from the end of
/// its last line, and whether it is a block.
fn script_comment(text: &str) -> Option<(String, &str, bool)> {
    if let Some(body) = text.strip_prefix("/*") {
        let end = body.find("*/")?;
        let said = body[..end].lines().map(|l| l.trim().trim_start_matches('*').trim()).collect::<Vec<_>>().join("\n");
        let after = &body[end + 2..];
        return Some((said, after.strip_prefix("\r\n").or_else(|| after.strip_prefix('\n')).unwrap_or(after), true));
    }
    let mut end = 0;
    let mut said = Vec::new();
    for line in text.split_inclusive('\n') {
        let Some(words) = line.trim().strip_prefix("//") else { break };
        said.push(words.trim_start_matches('/').trim());
        end += line.len();
    }
    (end > 0).then(|| (said.join("\n"), &text[end..], false))
}

fn docstring<'a>(mut lines: impl Iterator<Item = &'a str>) -> Option<String> {
    let first = lines.next()?.trim().trim_start_matches(['r', 'R', 'u', 'U']);
    let quote = ["\"\"\"", "'''"].into_iter().find(|q| first.starts_with(q))?;
    let first = &first[3..];
    if let Some(end) = first.find(quote) {
        return Some(first[..end].to_string());
    }
    let mut said = vec![first.to_string()];
    for line in lines {
        if let Some(end) = line.find(quote) {
            said.push(line[..end].trim().to_string());
            break;
        }
        said.push(line.trim().to_string());
    }
    Some(said.join("\n"))
}

/// What is written over a function or a type, or under its first line in
/// Python. `line` counts from 1.
pub fn of_symbol(path: &str, text: &str, line: u32) -> Option<String> {
    let lines: Vec<&str> = text.lines().collect();
    let at = (line as usize).checked_sub(1).filter(|&n| n < lines.len())?;
    if path.ends_with(".py") || path.ends_with(".pyi") {
        // Past the arguments, which may take several lines.
        let end = lines[at..].iter().take(40).position(|l| l.trim_end().ends_with(':'))?;
        let said = docstring(lines[at + end + 1..].iter().copied().skip_while(|l| l.trim().is_empty()))?;
        return paragraphs(&said).find_map(|p| sentence(&p));
    }
    let mut said: Vec<&str> = Vec::new();
    let mut block = false;
    for l in lines[..at].iter().rev().take(80).map(|l| l.trim()) {
        if block || l.ends_with("*/") {
            block = !l.starts_with("/*");
            said.push(l.trim_end_matches("*/").trim_start_matches("/*").trim_start_matches('*').trim());
            if !block {
                break;
            }
        } else if let Some(words) = l.strip_prefix("///").or_else(|| l.strip_prefix("//").filter(|_| !path.ends_with(".rs"))) {
            said.push(words.trim());
        } else if !(said.is_empty() && (l.starts_with("#[") || l.starts_with('@'))) {
            break;
        }
    }
    said.reverse();
    paragraphs(&said.join("\n")).find_map(|p| sentence(&p))
}

/// The first sentence of prose in a README: past its title, its badges and its pictures.
fn readme(text: &str) -> Option<String> {
    let mut fenced = false;
    let kept: Vec<&str> = text
        .lines()
        .map(|l| {
            let l = l.trim();
            if l.starts_with("```") {
                fenced = !fenced;
                return "";
            }
            let aside = fenced || ["#", "[![", "![", "<", "|", "---", "===", "***", "- ", "* ", "> [!", "[", ".. "].iter().any(|s| l.starts_with(s));
            // Underlines a title written over it.
            if aside { "" } else { l.trim_start_matches("> ") }
        })
        .collect();
    paragraphs(&kept.join("\n")).take(3).find_map(|p| sentence(&p).filter(|s| !tells_how(s)))
}

/// A README often opens with what to do, which says nothing of what the thing is.
fn tells_how(said: &str) -> bool {
    const DO: [&str; 24] = [
        "add", "build", "check", "clone", "copy", "create", "download", "first", "follow", "go", "install", "launch", "make", "open", "please", "read", "refer", "run", "see", "set", "start", "to", "use", "you",
    ];
    /// What an instruction may start with before it says what to do, as in
    /// "From the project root, start the server".
    const LEAD: [&str; 12] = ["after", "before", "for", "from", "if", "in", "inside", "next", "now", "once", "then", "with"];
    let first = |s: &str| s.trim().split(|c: char| !c.is_alphanumeric()).next().unwrap_or("").to_lowercase();
    let does = |s: &str| DO.contains(&first(s).as_str());
    does(said) || LEAD.contains(&first(said).as_str()) && said.split_once(',').is_some_and(|(_, rest)| does(rest))
}

fn paragraphs(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split("\n\n").flat_map(|p| {
        // A tag such as `@param` starts something else.
        let tag = |l: &&str| !(l.starts_with('@') && !["@fileoverview", "@file", "@description"].iter().any(|t| l.starts_with(t)));
        let said = p.lines().map(str::trim).take_while(tag).map(|l| l.trim_start_matches("@fileoverview").trim_start_matches("@file").trim_start_matches("@description").trim()).collect::<Vec<_>>().join(" ");
        (!said.trim().is_empty()).then_some(said)
    })
}

/// Words that say who may use it or how it is checked, not what it is for.
const NOT_IT: [&str; 21] = [
    "copyright",
    "licen",
    "spdx",
    "all rights reserved",
    "eslint",
    "prettier",
    "@ts-",
    "ts-nocheck",
    "istanbul",
    "generated",
    "do not edit",
    "todo",
    "fixme",
    "bootstrapped with",
    "npm install",
    "vim:",
    "coding:",
    "<reference",
    "biome-ignore",
    "webpack",
    "jshint",
];

/// The first sentence, without its markup, or nothing if it says nothing.
fn sentence(text: &str) -> Option<String> {
    let plain = plain(text);
    let lower = plain.to_lowercase();
    if NOT_IT.iter().any(|w| lower.contains(w)) {
        return None;
    }
    let mut end = plain.len();
    for (i, c) in plain.char_indices() {
        let after = &plain[i + c.len_utf8()..];
        let before = &plain[..i];
        let short = ["e.g", "i.e", "etc", "vs", "cf"].iter().any(|s| before.ends_with(s));
        if matches!(c, '.' | '!' | '?') && !short && after.chars().next().is_some_and(char::is_whitespace) {
            end = i;
            break;
        }
    }
    let mut said = plain[..end].trim_end_matches(['.', ':', ' ']).to_string();
    // Two words are its name again; a row of dashes is a rule.
    let words = said.split_whitespace().filter(|w| w.chars().any(char::is_alphabetic)).count();
    if words < 3 || said.chars().filter(|c| c.is_alphabetic()).count() * 2 < said.chars().count() || looks_like_code(&said) {
        return None;
    }
    // What is being said of a place on the map is about that place already.
    for opener in ["this directory contains ", "this folder contains ", "this package contains ", "this module contains ", "this file contains "] {
        if said.get(..opener.len()).is_some_and(|start| start.eq_ignore_ascii_case(opener)) {
            said.drain(..opener.len());
        }
    }
    if said.len() > LONGEST {
        let cut = (0..=LONGEST).rev().find(|&i| said.is_char_boundary(i) && said[i..].starts_with(' ')).unwrap_or(0);
        said.truncate(cut);
        said.push('\u{2026}');
    }
    let mut chars = said.chars();
    chars.next().map(|c| c.to_uppercase().collect::<String>() + chars.as_str())
}

/// What somebody left for whoever changes the file next, which says how it is
/// done and not what it is.
fn aside(said: &str) -> bool {
    let lower = said.to_lowercase();
    ["we ", "we're ", "i ", "i'm ", "note ", "note:", "nb ", "this is needed", "needed ", "hack", "don't ", "do not "].iter().any(|s| lower.starts_with(s)) || ["importing", "imported"].iter().any(|w| lower.contains(w))
}

/// Code that has been commented out.
fn looks_like_code(said: &str) -> bool {
    said.ends_with([';', '{', '}']) || ["import ", "const ", "export ", "let ", "return ", "console."].iter().any(|s| said.starts_with(s)) && said.contains(['=', '{', '('])
}

/// Text without the marks of Markdown, HTML and doc links.
fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if c == '<' && let Some(end) = rest.find('>').filter(|&e| e < 200 && rest[1..].starts_with(|c: char| c.is_ascii_alphabetic() || c == '/')) {
            rest = &rest[end + 1..];
            continue;
        }
        if c == '[' && let Some(close) = rest.find(']') {
            out.push_str(&rest[1..close].replace(['`', '*'], ""));
            rest = &rest[close + 1..];
            if rest.starts_with('(') && let Some(end) = rest.find(')') {
                rest = &rest[end + 1..];
            }
            continue;
        }
        if !matches!(c, '`' | '*') {
            out.push(c);
        }
        rest = &rest[c.len_utf8()..];
    }
    out.replace("{@link ", "").split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_described_by_the_comment_it_opens_with() {
        for (name, text, said) in [
            ("a.rs", "// Copyright me\n//! Draws the `window`: the bar, the map. And more.\n\nuse x;\n", Some("Draws the window: the bar, the map")),
            ("a.rs", "/// Adds two numbers up.\nfn add() {}\n", None),
            ("a.py", "#!/usr/bin/env python\n\"\"\"\nReads settings from the environment.\n\nMore.\n\"\"\"\nimport os\n", Some("Reads settings from the environment")),
            ("a.py", "import os\n\"\"\"Not this one at all.\"\"\"\n", None),
            ("a.ts", "/**\n * Books a meeting and tells everyone.\n */\n\nimport x from 'x';\n", Some("Books a meeting and tells everyone")),
            // Over a function, it is the function's.
            ("a.ts", "/** Books a meeting and tells everyone. */\nexport function book() {}\n", None),
            ("a.ts", "/*---\n * Copyright (c) Somebody. All rights reserved.\n *---*/\n\n/**\n * Keeps the list of open editors.\n */\n\nimport y;\n", Some("Keeps the list of open editors")),
            ("a.js", "// eslint-disable-next-line no-console\nimport a;\n", None),
            ("a.tsx", "\"use client\";\n\n// Shows who is coming to the meeting\n\nimport a;\n", Some("Shows who is coming to the meeting")),
            ("a.ts", "// const old = 1;\n\nimport a;\n", None),
            ("a.tsx", "// We do not need to import motion here as it is lazy loaded.\n\nimport a;\n", None),
        ] {
            assert_eq!(comment(name, text).as_deref(), said, "{name}: {text}");
        }
    }

    #[test]
    fn a_readme_is_read_past_its_title_and_badges() {
        let text = "# Thing\n\n[![ci](x)](y)\n<p align=\"center\">\n\nA [small](http://x) tool, e.g. for **maps**. It has more.\n";
        assert_eq!(readme(text).as_deref(), Some("A small tool, e.g. for maps"));
        assert_eq!(readme("# App\n\nRun the backend locally and connect it to PostgreSQL.\n"), None);
        assert_eq!(readme("# App\n\nSee the docs for how to start it.\n\nKeeps everyone's calendars together.\n").as_deref(), Some("Keeps everyone's calendars together"));
        assert_eq!(readme("# Next\n\nThis is a Next.js project bootstrapped with create-next-app.\n"), None);
    }

    #[test]
    fn a_function_is_described_by_what_is_written_over_it_or_in_it() {
        let rust = "fn a() {}\n\n/// Lays the map out again.\n/// Slowly.\n#[inline]\nfn b() {}\n";
        assert_eq!(of_symbol("x.rs", rust, 6).as_deref(), Some("Lays the map out again"));
        assert_eq!(of_symbol("x.rs", rust, 1), None);
        let script = "/**\n * Sends the invitation out.\n * @param to who\n */\nexport function send(to) {}\n";
        assert_eq!(of_symbol("x.ts", script, 5).as_deref(), Some("Sends the invitation out"));
        let python = "def go(\n    a,\n):\n    \"\"\"Takes the next step now.\"\"\"\n";
        assert_eq!(of_symbol("x.py", python, 1).as_deref(), Some("Takes the next step now"));
    }

    #[test]
    fn a_package_is_described_by_its_manifest_first() {
        let root = std::env::temp_dir().join(format!("recon-about-{}", std::process::id()));
        std::fs::create_dir_all(root.join("a/src")).unwrap();
        std::fs::write(root.join("a/Cargo.toml"), "[package]\nname = \"a\"\ndescription = \"Keeps the books in order\"\n").unwrap();
        std::fs::write(root.join("a/src/lib.rs"), "//! Something else is said here.\n").unwrap();
        assert_eq!(of_dir(&root, "a").as_deref(), Some("Keeps the books in order"));
        std::fs::write(root.join("a/Cargo.toml"), "[package]\nname = \"a\"\n").unwrap();
        assert_eq!(of_dir(&root, "a").as_deref(), Some("Something else is said here"));
        assert_eq!(of_dir(&root, "nowhere"), None);
        let _ = std::fs::remove_dir_all(root);
    }
}
