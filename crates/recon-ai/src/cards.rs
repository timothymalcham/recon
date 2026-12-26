//! Cards and tours: short generated text about one part of the code or one
//! path through it. The facts come from the index and go to the model in a
//! single message with no tools, and the result is kept under a fingerprint
//! of exactly what was sent, so code that has not changed is never paid for
//! twice.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::Result;
use recon_core::query::{self, Flow, Place};
use recon_core::store::Store;
use serde_json::{Value, json};

/// Changes whenever the wording of a prompt does, so old results are not
/// taken for answers to the new one.
const PROMPT_VERSION: &str = "1";
/// The most lines of one function a walkthrough is given. Longer ones are
/// walked as far as this and the reader is told where it stopped.
pub const WALK_LINES: usize = 400;
const WALK_MAX_STEPS: usize = 14;
const CARD_OUTLINE_TOKENS: usize = 350;
const CARD_SOURCE_LINES: usize = 30;
const CARD_NEIGHBORS: usize = 6;
const CARD_CHILDREN: usize = 14;
const LINE_CHARS: usize = 160;

/// The half-open range of paths under a directory, for `path >= ?1 AND path < ?2`.
fn under(dir: &str) -> (String, String) {
    (format!("{dir}/"), format!("{dir}0"))
}

/// The message asking what one part of the code is for.
pub fn card_prompt(store: &Store, root: &Path, repo: &str, place: &Place) -> Result<String> {
    let (what, facts) = if place.sym.is_some() {
        let mut facts = query::neighbors(store, &place.name, CARD_NEIGHBORS)?;
        if let Ok(source) = query::read(store, root, &place.name, CARD_SOURCE_LINES) {
            facts.push('\n');
            facts.push_str(&source);
        }
        (format!("`{}` in {}", place.name, place.path), facts)
    } else if place.file.is_some() {
        let mut facts = query::outline(store, &place.path, CARD_OUTLINE_TOKENS)?;
        facts.push_str(&around(store, &place.path, false)?);
        (format!("The file {}", place.path), facts)
    } else {
        let view = query::map(store, &place.path)?;
        let mut facts = String::from("It holds:\n");
        for n in view.nodes.iter().take(CARD_CHILDREN) {
            facts.push_str(&format!("  {}  {} files  {} lines{}\n", n.name, n.files, n.loc, if n.tests { "  tests" } else { "" }));
        }
        if view.nodes.len() > CARD_CHILDREN {
            facts.push_str(&format!("  (+{} more)\n", view.nodes.len() - CARD_CHILDREN));
        }
        for e in view.edges.iter().take(8) {
            facts.push_str(&format!("  {} uses {}\n", view.nodes[e.from].name, view.nodes[e.to].name));
        }
        facts.push_str(&around(store, &place.path, true)?);
        (format!("The directory {}", place.path), facts)
    };
    Ok(format!(
        "{what}, in the repository {repo}.\n\n{facts}\nIn two or three sentences, say what it is for and how it fits with what uses it. Do not list its contents."
    ))
}

/// What a file or directory uses outside itself and what outside uses it.
fn around(store: &Store, path: &str, dir: bool) -> Result<String> {
    let (lo, hi) = if dir { under(path) } else { (path.to_string(), format!("{path}\u{1}")) };
    let side = |inside: &str, outside: &str| -> Result<Vec<String>> {
        let sql = format!(
            "SELECT o.path FROM file_deps d JOIN files i ON i.id = d.{inside} JOIN files o ON o.id = d.{outside}
             WHERE i.path >= ?1 AND i.path < ?2 AND NOT (o.path >= ?1 AND o.path < ?2) AND d.weight > 0
             GROUP BY o.path ORDER BY SUM(d.weight) DESC LIMIT 6"
        );
        let mut stmt = store.conn.prepare(&sql)?;
        let rows = stmt.query_map([&lo, &hi], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    };
    let mut out = String::new();
    let uses = side("src_file", "dst_file")?;
    if !uses.is_empty() {
        out.push_str(&format!("Uses most: {}\n", uses.join(", ")));
    }
    let used = side("dst_file", "src_file")?;
    if !used.is_empty() {
        out.push_str(&format!("Used most by: {}\n", used.join(", ")));
    }
    Ok(out)
}

/// What a flow reaches, in words a sentence can end with.
pub fn reaches(flow: &Flow) -> String {
    let mut parts: Vec<String> = Vec::new();
    for (kind, lib, _) in &flow.boundaries {
        let part = format!("{} ({lib})", kind.label());
        if !parts.contains(&part) {
            parts.push(part);
        }
    }
    parts.join(" and ")
}

/// The message asking for a line of narration for each stop of a path.
pub fn tour_prompt(root: &Path, repo: &str, flow: &Flow) -> String {
    let start = flow.hops.first().map(|h| h.name.as_str()).unwrap_or("");
    let mut out = format!(
        "A call path through the repository {repo}, from `{start}` to code that reaches the {}. For each numbered stop, \
write one or two sentences: what the function does on this path and why it goes on to the next stop. For the last \
stop, say what it reaches outside the program. Reply with one line per stop, as \"N: text\", and nothing else.\n",
        reaches(flow)
    );
    let mut files: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for hop in &flow.hops {
        files.entry(hop.path.clone()).or_insert_with(|| {
            std::fs::read_to_string(root.join(&hop.path)).map(|t| t.lines().map(str::to_string).collect()).unwrap_or_default()
        });
    }
    for (i, hop) in flow.hops.iter().enumerate() {
        out.push_str(&format!("\n{}. {}  {}:{}{}\n", i + 1, hop.name, hop.path, hop.line, if hop.prov >= 4 { "  (reached by a name match, which may be wrong)" } else { "" }));
        let lines = &files[&hop.path];
        let show = |out: &mut String, from: u32, to: u32| {
            for n in from.max(1)..=to {
                if let Some(line) = lines.get(n as usize - 1) {
                    out.push_str(&format!("{n:>6}  {}\n", clip(line, LINE_CHARS)));
                }
            }
        };
        // Where the function starts, then where it leaves for the next stop.
        show(&mut out, hop.line, hop.line + 1);
        let next = flow.hops.get(i + 1).map(|h| h.via_line).or_else(|| flow.boundaries.first().map(|b| b.2)).unwrap_or(0);
        if next > hop.line + 1 {
            out.push_str("     ...\n");
            show(&mut out, next - 1, next + 1);
        }
    }
    out
}

/// One step of a walkthrough: a run of lines and what they do.
#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub from: u32,
    pub to: u32,
    pub note: String,
}

/// The message asking for a walk through one function, or the top of a file,
/// with the lines it covers.
pub fn walk_prompt(store: &Store, root: &Path, repo: &str, place: &Place) -> Result<(String, (u32, u32))> {
    let file = place.file.ok_or_else(|| anyhow::anyhow!("{} is a directory: a walkthrough is of one function or file", place.path))?;
    let src = query::source(store, root, file, place.sym, WALK_LINES)?;
    if src.lines.is_empty() {
        anyhow::bail!("{} has no lines to walk through", place.path);
    }
    let (first, last) = (src.start, src.start + src.lines.len() as u32 - 1);
    let what = if place.sym.is_some() { format!("`{}` in {}", place.name, place.path) } else { format!("The file {}", place.path) };
    let mut out = format!("{what}, in the repository {repo}, lines {first} to {last}");
    if src.cut > 0 {
        out.push_str(&format!(" of {}", last + src.cut));
    }
    out.push_str(":\n\n");
    for (i, line) in src.lines.iter().enumerate() {
        out.push_str(&format!("{:>6}  {}\n", first + i as u32, clip(line, LINE_CHARS)));
    }
    let most = (src.lines.len() / 5).clamp(2, WALK_MAX_STEPS);
    out.push_str(&format!(
        "\nWalk a reader through this code in the order it is written. Divide it into steps: each step is a run of \
consecutive lines that do one thing, and together the steps go from line {first} to line {last} without overlapping. \
Use at most {most} steps; short code needs few. For each step write one or two plain sentences: what these lines do \
and why, naming the values that matter. Do not quote the code. Reply with one line per step, as \"FIRST-LAST: text\", \
and nothing else.\n"
    ));
    Ok((out, (first, last)))
}

/// Splits a walkthrough's reply into steps. Ranges are kept inside
/// `first..=last` and in order; a step that cannot be is left out.
pub fn parse_walk(text: &str, first: u32, last: u32) -> Vec<Step> {
    let mut out: Vec<Step> = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        let body = trimmed.trim_start_matches(['-', '*', ' ', '`']);
        let body = body.strip_prefix("Lines ").or_else(|| body.strip_prefix("lines ")).or_else(|| body.strip_prefix("Line ")).unwrap_or(body);
        let number = |s: &str| -> Option<(u32, usize)> {
            let digits = s.chars().take_while(char::is_ascii_digit).count();
            Some((s[..digits].parse().ok()?, digits))
        };
        let range = number(body).and_then(|(from, used)| {
            let rest = &body[used..];
            let dash = ['-', '\u{2013}', '\u{2014}'].iter().find_map(|d| rest.strip_prefix(*d));
            let (to, rest) = match dash.and_then(|after| number(after).map(|(to, used)| (to, &after[used..]))) {
                Some(found) => found,
                None => (from, rest),
            };
            let note = rest.trim_start_matches(['*', '`']).strip_prefix(':')?;
            Some((from, to, note.trim_start_matches('*').trim()))
        });
        match range {
            Some((from, to, note)) => {
                let from = from.max(out.last().map_or(first, |s| s.to + 1));
                let to = to.min(last);
                if from <= to && from >= first {
                    out.push(Step { from, to, note: note.to_string() });
                }
            }
            None => {
                if let Some(step) = out.last_mut()
                    && !trimmed.is_empty()
                {
                    step.note.push(' ');
                    step.note.push_str(trimmed);
                }
            }
        }
    }
    out.retain(|s| !s.note.is_empty());
    out
}

fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max { s.to_string() } else { format!("{}\u{2026}", s.chars().take(max).collect::<String>()) }
}

/// Splits a tour's reply into one text per stop. A stop the model left out
/// comes back empty.
pub fn parse_tour(text: &str, stops: usize) -> Vec<String> {
    let mut out = vec![String::new(); stops];
    let mut at: Option<usize> = None;
    for line in text.lines() {
        let trimmed = line.trim();
        let digits = trimmed.chars().take_while(char::is_ascii_digit).count();
        let rest = &trimmed[digits..];
        let numbered = digits > 0 && (rest.starts_with(':') || rest.starts_with('.') || rest.starts_with(')'));
        if numbered && let Ok(n) = trimmed[..digits].parse::<usize>() && (1..=stops).contains(&n) {
            at = Some(n - 1);
            out[n - 1] = rest[1..].trim().to_string();
        } else if let Some(i) = at && !trimmed.is_empty() {
            out[i].push(' ');
            out[i].push_str(trimmed);
        }
    }
    out
}

/// The name a result is kept under: the prompt's version, what kind of
/// result it is, the model, and every byte that was sent.
pub fn fingerprint(kind: &str, model: &str, prompt: &str) -> String {
    let mut hasher = blake3::Hasher::new();
    for part in [PROMPT_VERSION, kind, model, prompt] {
        hasher.update(&(part.len() as u64).to_le_bytes());
        hasher.update(part.as_bytes());
    }
    hasher.finalize().to_hex()[..32].to_string()
}

/// Generated text kept beside the index, in its own file so that rebuilding
/// the index does not throw away what was paid for.
pub struct Cache {
    path: PathBuf,
    /// The model the last result came from: the best guess at which model
    /// the next one will come from, before any thread has been started.
    pub model: String,
    entries: BTreeMap<String, String>,
}

pub fn cache_path(db: &Path) -> PathBuf {
    let mut name = db.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    name.push(".notes.json");
    db.with_file_name(name)
}

impl Cache {
    pub fn open(path: &Path) -> Cache {
        let stored: Value = std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null);
        let entries = stored
            .get("entries")
            .and_then(Value::as_object)
            .map(|m| m.iter().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))).collect())
            .unwrap_or_default();
        let model = stored.get("model").and_then(Value::as_str).unwrap_or("").to_string();
        Cache { path: path.to_path_buf(), model, entries }
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.entries.get(key).map(String::as_str)
    }

    pub fn put(&mut self, key: String, text: String) {
        self.entries.insert(key, text);
        let _ = self.save();
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn save(&self) -> Result<()> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string(&json!({ "model": self.model, "entries": self.entries }))?)?;
        std::fs::rename(&tmp, &self.path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tour_reply_is_split_by_stop() {
        let reply = "1: Starts the program.\n2. Parses arguments\n   and picks a mode.\n\n4) Reads the file.\nnot a stop: 9: x";
        let got = parse_tour(reply, 4);
        assert_eq!(got[0], "Starts the program.");
        assert_eq!(got[1], "Parses arguments and picks a mode.");
        assert_eq!(got[2], "");
        assert_eq!(got[3], "Reads the file. not a stop: 9: x");
    }

    #[test]
    fn a_walk_reply_is_split_into_ordered_ranges() {
        let reply = "10-12: Reads the arguments.\n13: Stops early when there are none.\n**14\u{2013}20:** Builds the walker\n  from them.\n\
- Lines 18-25: Overlaps the step before, so it starts after it.\n90-95: Past the end.\n3-4: Before the start.\nNo range here.";
        let got = parse_walk(reply, 10, 30);
        let ranges: Vec<(u32, u32)> = got.iter().map(|s| (s.from, s.to)).collect();
        assert_eq!(ranges, [(10, 12), (13, 13), (14, 20), (21, 25)]);
        assert_eq!(got[0].note, "Reads the arguments.");
        assert_eq!(got[2].note, "Builds the walker from them.");
        assert!(got[3].note.ends_with("No range here."));
        assert!(parse_walk("Sorry, I cannot.", 1, 9).is_empty());
    }

    #[test]
    fn a_fingerprint_changes_with_any_part() {
        let a = fingerprint("card", "m1", "prompt");
        assert_eq!(a, fingerprint("card", "m1", "prompt"));
        assert_ne!(a, fingerprint("tour", "m1", "prompt"));
        assert_ne!(a, fingerprint("card", "m2", "prompt"));
        assert_ne!(a, fingerprint("card", "m1", "prompt "));
        // Parts cannot run into each other.
        assert_ne!(fingerprint("ca", "rdm1", "p"), fingerprint("card", "m1", "p"));
    }

    #[test]
    fn the_cache_survives_being_reopened() {
        let path = std::env::temp_dir().join(format!("recon-ai-cache-{}.notes.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let mut cache = Cache::open(&path);
        assert!(cache.is_empty());
        cache.model = "m1".into();
        cache.put("k".into(), "text".into());
        let again = Cache::open(&path);
        assert_eq!((again.get("k"), again.model.as_str(), again.len()), (Some("text"), "m1", 1));
        let _ = std::fs::remove_file(&path);
    }
}
