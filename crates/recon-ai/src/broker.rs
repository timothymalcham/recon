//! What is said to the model before and around a question: the fixed
//! instructions, a map of the repository, where the user is looking, and a
//! recap when a long conversation moves to a fresh thread.

use anyhow::Result;
use recon_core::query::{self, NodeKind, approx_tokens};
use recon_core::store::Store;

/// Replaces Codex's built-in prompt. Kept short on purpose: it is paid for on
/// every request of every thread.
pub const BASE: &str = "You are Recon's guide to one codebase. You help a developer understand its \
architecture and code flow.

You cannot see files directly. A local index answers through tools: search finds symbols, trace shows the \
call tree below a function, neighbors shows what a symbol calls and what calls it, outline lists what a file \
defines, read returns source for a symbol or line span. Results are small by design.

Start questions about flow with trace. Every lookup but search takes up to three items: ask for everything you \
need in one call rather than one item at a time. Read source only for the few functions the answer turns on.

show points at places on the developer's map. When your answer follows a path through the code, call show \
once with its stops in order, in the same step as your last lookup.

A line marked (name match) was matched by name only and may be wrong; say so if an answer depends on it.

Answer in a few short paragraphs, with plain bullets where a list helps. The answer is read in a narrow \
column: no tables, no code blocks, no diagrams, no headings. Name each function or type you rely on with its \
file and line, like `Type::method` (path/file.rs:120). Never describe code you have not been shown. If the tools did not show \
enough to answer, say what is missing.";

/// Goes with the repository map into the thread's developer instructions.
pub const DEVELOPER: &str = "You have at most 6 lookups for each question. When a tool reports that the \
budget is used up, answer from what you have.";

/// For cards and tours, which get no tools: everything they may use is in the message.
pub const NARRATOR: &str = "You explain parts of one codebase to a developer who is new to it. Each message \
gives you facts taken from a local index of the code. Say only what those facts support, in plain short \
sentences, with no preamble. If the facts do not show what something is for, say so in a few words.";

pub const MAP_TOKENS: usize = 1_000;
pub const HEADER_TOKENS: usize = 300;
/// A thread whose last request carried more input than this is retired,
/// and the next question starts a fresh one from a recap.
///
/// Every request in a thread carries everything before it, and a question
/// takes seven or eight requests. Measured: a question that began at 5,600
/// tokens cost 63,000 of input where a fresh one costs 20,000 to 40,000,
/// and one that began at 10,700 cost 102,000. A fresh thread pays about
/// 2,500 tokens the cache does not cover, so carrying is the cheaper choice
/// only below roughly that many tokens times the cache's discount, which
/// is where this sits. A full question leaves a thread at 5,000 to 9,000,
/// so in practice a thread is kept only after a light one.
pub const THREAD_TOKENS: i64 = 4_000;
/// How much of the answer just given a fresh thread is told, in characters,
/// and how much of what was said of the thing before anything was asked.
const LAST_ANSWER_CHARS: usize = 1_600;

fn kind_of(kind: NodeKind) -> &'static str {
    match kind {
        NodeKind::Package(k) => k.label(),
        NodeKind::Dir | NodeKind::Root => "dir",
        NodeKind::File => "file",
    }
}

fn short(n: u64) -> String {
    if n >= 10_000 { format!("{}k", n / 1000) } else if n >= 1000 { format!("{:.1}k", n as f64 / 1000.0) } else { n.to_string() }
}

/// The top of the repository in at most `MAP_TOKENS` tokens: each part on a
/// line with its size and what it uses most. A part that holds most of the
/// code is followed by what is inside it, as the map on screen opens it.
pub fn repo_map(store: &Store) -> Result<String> {
    let mut out = String::new();
    let mut at = String::new();
    for depth in 0..3 {
        let view = query::map(store, &at)?;
        if view.nodes.is_empty() {
            break;
        }
        let total: u64 = view.nodes.iter().filter(|n| !n.tests).map(|n| n.loc).sum();
        let room = MAP_TOKENS.saturating_sub(approx_tokens(&out));
        let mut section = String::new();
        if depth > 0 {
            section.push_str(&format!("\nInside {at}:\n"));
        }
        let mut left = view.nodes.len();
        for (i, n) in view.nodes.iter().enumerate() {
            let mut uses: Vec<(u64, &str)> = view.edges.iter().filter(|e| e.from == i).map(|e| (e.weight, view.nodes[e.to].name.as_str())).collect();
            uses.sort_by_key(|u| std::cmp::Reverse(u.0));
            let uses: Vec<&str> = uses.iter().take(3).map(|u| u.1).collect();
            let mut line = format!("{}  {}  {} files  {} lines", n.path, kind_of(n.kind), n.files, short(n.loc));
            if n.tests {
                line.push_str("  tests");
            }
            if !uses.is_empty() {
                line.push_str(&format!("  uses {}", uses.join(", ")));
            }
            line.push('\n');
            // Leave room for the line that says how many were left out.
            if approx_tokens(&section) + approx_tokens(&line) + 12 > room {
                break;
            }
            section.push_str(&line);
            left -= 1;
        }
        if left > 0 {
            section.push_str(&format!("(+{left} smaller ones)\n"));
        }
        out.push_str(&section);
        // Look inside a part that holds most of the code, as the map does.
        let Some(main) = view.nodes.iter().find(|n| !n.tests && n.kind != NodeKind::File && total > 0 && n.loc * 10 >= total * 6) else { break };
        at = main.path.clone();
    }
    Ok(out)
}

/// Where the user is, for the top of a question. Cut to `HEADER_TOKENS`.
pub fn header(lines: &[String]) -> String {
    let mut out = String::new();
    for line in lines {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if approx_tokens(&out) + approx_tokens(line) + 1 > HEADER_TOKENS {
            break;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// What a question is about. Each thing on the map has a conversation of its
/// own, and so has the repository as a whole.
#[derive(Clone, Default, Debug, PartialEq)]
pub struct Topic {
    /// Tells one conversation from another. Empty for the whole repository.
    pub key: String,
    /// The thing as the model is to know it: `` `run` (src/main.rs:77) ``.
    pub name: String,
    /// What the developer has already been told of it, and is asking on from.
    pub told: String,
}

impl Topic {
    /// The top of the first question of a thread, and of the first after more was told.
    fn intro(&self) -> String {
        let told = clip(self.told.trim(), LAST_ANSWER_CHARS);
        match (self.name.is_empty(), told.is_empty()) {
            (true, true) => String::new(),
            (true, false) => format!("The developer has been told this about the repository:\n{told}\n"),
            (false, true) => format!("The question is about {}.\n", self.name),
            (false, false) => format!("The question is about {}. The developer has been told this about it:\n{told}\n", self.name),
        }
    }
}

/// The message a question goes in. `known` says that the thread has been told
/// what the question is about, and `turns` is what was asked before of the same thing,
/// for a thread that has not been told that either.
pub fn message(topic: &Topic, known: bool, turns: &[Turn], looking_at: &[String], question: &str) -> String {
    let mut out = String::new();
    let looking = match header(looking_at) {
        lines if lines.is_empty() => lines,
        lines => format!("The developer is looking at:\n{lines}"),
    };
    for part in [if known { String::new() } else { topic.intro() }, recap(turns), looking] {
        if !part.is_empty() {
            out.push_str(&part);
            out.push('\n');
        }
    }
    out.push_str(question.trim());
    out
}

/// One finished exchange, as much of it as a later thread is told.
#[derive(Clone, Debug)]
pub struct Turn {
    pub question: String,
    pub answer: String,
}

/// What a fresh thread is told about the conversation so far: each question
/// with the first sentence of its answer and the places the answer cited,
/// and the last answer whole, since that is what "and where is that
/// called?" leans on. Built here, with no model call.
pub fn recap(turns: &[Turn]) -> String {
    if turns.is_empty() {
        return String::new();
    }
    let mut out = String::from("Earlier in this conversation:\n");
    // The most recent exchanges matter most; older ones are dropped first.
    let keep = turns.len().saturating_sub(6);
    for (i, turn) in turns.iter().enumerate().skip(keep) {
        let question = clip(turn.question.trim(), 160);
        if i + 1 == turns.len() {
            out.push_str(&format!("Q: {question}\nA: {}\n", clip(turn.answer.trim(), LAST_ANSWER_CHARS)));
            continue;
        }
        let first = clip(first_sentence(&turn.answer), 240);
        let cited: Vec<String> = cited(&turn.answer).into_iter().take(6).collect();
        out.push_str(&format!("Q: {question}\nA: {first}"));
        if !cited.is_empty() {
            out.push_str(&format!(" [{}]", cited.join(", ")));
        }
        out.push('\n');
    }
    out
}

fn first_sentence(text: &str) -> &str {
    let text = text.trim();
    let mut end = text.len();
    let bytes = text.as_bytes();
    for (i, c) in text.char_indices() {
        if c == '\n' {
            end = i;
            break;
        }
        // A full stop ends the sentence only when a space follows: `main.rs` has one that does not.
        if c == '.' && bytes.get(i + 1).is_none_or(|b| *b == b' ') && i > 20 {
            end = i + 1;
            break;
        }
    }
    &text[..end]
}

fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max { s.to_string() } else { format!("{}\u{2026}", s.chars().take(max).collect::<String>()) }
}

/// A place an answer cites, where it sits in the text.
#[derive(Clone, Debug, PartialEq)]
pub struct Cite {
    /// Byte range in the text, the whole `path:line`.
    pub start: usize,
    pub end: usize,
    pub path: String,
    pub line: u32,
}

/// The `path/file.ext:120` citations in an answer, in order. A citation is
/// a run of path characters holding a dot or a slash, a colon and a line
/// number; a range (`:120-140`) counts from its first line.
pub fn cites(text: &str) -> Vec<Cite> {
    let bytes = text.as_bytes();
    let is_path = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'_' | b'-' | b'@' | b'+' | b'[' | b']');
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b':' || i == 0 || !bytes.get(i + 1).is_some_and(u8::is_ascii_digit) {
            i += 1;
            continue;
        }
        let mut start = i;
        while start > 0 && is_path(bytes[start - 1]) {
            start -= 1;
        }
        let mut end = i + 1;
        while end < bytes.len() && bytes[end].is_ascii_digit() {
            end += 1;
        }
        let line_end = end;
        if bytes.get(end) == Some(&b'-') && bytes.get(end + 1).is_some_and(u8::is_ascii_digit) {
            end += 1;
            while end < bytes.len() && bytes[end].is_ascii_digit() {
                end += 1;
            }
        }
        let path = &text[start..i];
        let looks_like_a_file = path.contains('.') && path.len() >= 3 && !path.starts_with('.') && !path.ends_with('.');
        if looks_like_a_file && let Ok(line) = text[i + 1..line_end].parse::<u32>() {
            out.push(Cite { start, end, path: path.to_string(), line });
        }
        i = end;
    }
    out
}

/// The distinct places an answer cites, as `path:line`.
pub fn cited(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for c in cites(text) {
        let s = format!("{}:{}", c.path, c.line);
        if !out.contains(&s) {
            out.push(s);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn citations_are_found_where_an_answer_puts_them() {
        let text = "`run` (crates/core/main.rs:77) calls `search` (crates/core/main.rs:107-155). At 10:30 nothing; see lib.rs:5, v1.2:3.";
        let found = cites(text);
        let got: Vec<(&str, u32)> = found.iter().map(|c| (c.path.as_str(), c.line)).collect();
        assert_eq!(got, vec![("crates/core/main.rs", 77), ("crates/core/main.rs", 107), ("lib.rs", 5), ("v1.2", 3)]);
        assert_eq!(&text[found[1].start..found[1].end], "crates/core/main.rs:107-155");
        assert_eq!(cited(text).len(), 4);
    }

    #[test]
    fn a_recap_keeps_questions_first_sentences_and_places() {
        let turns = vec![
            Turn {
                question: "How does a search start?".into(),
                answer: "It starts in `main` (crates/core/main.rs:43), which calls run. Then more happens.\n\nSecond paragraph.".into(),
            },
            Turn { question: "And then?".into(), answer: "`run` picks a mode.\n\nIt calls `search` (crates/core/main.rs:107).".into() },
        ];
        let text = recap(&turns);
        assert!(text.contains("Q: How does a search start?"));
        assert!(text.contains("A: It starts in `main` (crates/core/main.rs:43), which calls run. [crates/core/main.rs:43]"), "{text}");
        assert!(!text.contains("Second paragraph"));
        // The answer just given goes whole.
        assert!(text.ends_with("Q: And then?\nA: `run` picks a mode.\n\nIt calls `search` (crates/core/main.rs:107).\n"), "{text}");
        assert_eq!(recap(&[]), "");
        let long = vec![Turn { question: "Q".into(), answer: "word ".repeat(2_000) }];
        assert!(recap(&long).chars().count() < LAST_ANSWER_CHARS + 60);
    }

    #[test]
    fn a_question_says_what_it_is_about_and_what_was_said_of_it() {
        let topic = Topic { key: "a.rs#run".into(), name: "`run` (a.rs:7)".into(), told: "It picks a mode.".into() };
        let first = message(&topic, false, &[], &["Code open: run".into()], " Why? ");
        assert_eq!(first, "The question is about `run` (a.rs:7). The developer has been told this about it:\nIt picks a mode.\n\nThe developer is looking at:\nCode open: run\n\nWhy?");
        // A thread under way knows both already.
        assert_eq!(message(&topic, true, &[], &[], "And then?"), "And then?");
        // A fresh one is told what was asked before, too.
        let turns = [Turn { question: "Why?".into(), answer: "For speed.".into() }];
        let next = message(&topic, false, &turns, &[], "And then?");
        assert!(next.contains("It picks a mode.") && next.contains("Q: Why?\nA: For speed."), "{next}");
        assert_eq!(message(&Topic::default(), false, &[], &[], "What is this?"), "What is this?");
    }

    #[test]
    fn the_header_stops_at_its_limit() {
        let lines: Vec<String> = (0..200).map(|n| format!("line number {n} of the things the user has open on the map")).collect();
        let text = header(&lines);
        assert!(approx_tokens(&text) <= HEADER_TOKENS);
        assert!(text.starts_with("line number 0"));
    }
}
