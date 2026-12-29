//! What changed: the files as they are now, compared with an earlier commit.
//!
//! Git says which files differ and on which lines. Each changed file of a
//! language Recon reads is then read twice, as it was and as it is, and the
//! two lists of symbols are compared, so the answer is "these functions are
//! new, these changed, these are gone" and not a list of line numbers. The
//! index adds what it knows about the functions as they are now: the calls
//! and the ways out of the process that sit on the changed lines.
//!
//! Nothing is written to the repository: git is only asked to read, and is
//! told not to refresh its own index on the way.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};

use crate::lang;
use crate::model::{Lang, Sym, SymKind};
use crate::project::EntryKind;
use crate::resolve::boundary::Boundary;
use crate::store::Store;

/// Files beyond this many are compared as whole files only.
const MAX_DETAIL: usize = 600;
/// Above this many changed files the line-by-line diff is not asked for.
const MAX_DIFFED: usize = 3000;
/// How many entry points that run the change are written out.
const MOST_AFFECTED: usize = 10;
/// How many symbols one file lists when the change is written out.
const MOST_LISTED: usize = 14;
/// How much of the files being edited one visit keeps, compressed.
const MAX_KEPT: u64 = 4_000_000;
/// A file larger than this is not read for its symbols.
const MAX_BYTES: usize = 2_000_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Status {
    Added,
    Changed,
    Removed,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Status::Added => "new",
            Status::Changed => "changed",
            Status::Removed => "removed",
        }
    }
}

#[derive(Clone, Debug)]
pub struct SymChange {
    /// With the names of what it is inside: `Store::open`.
    pub name: String,
    /// Its own name alone.
    pub short: String,
    pub kind: SymKind,
    pub status: Status,
    /// Where it is now, or where it was if it is gone.
    pub line: u32,
    pub end: u32,
    /// Its id in the index, when the index has the file as it is now.
    pub sym: Option<i64>,
    /// Ways out of the process on its changed lines: (kind, library, line).
    pub reaches: Vec<(Boundary, String, u32)>,
    /// Functions of the repository called on its changed lines.
    pub calls: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct FileChange {
    pub path: String,
    /// The path it had before, if it was moved.
    pub was: Option<String>,
    pub status: Status,
    pub added: u32,
    pub removed: u32,
    /// The changed lines as they are now, as inclusive ranges.
    pub hunks: Vec<(u32, u32)>,
    pub syms: Vec<SymChange>,
    /// A file of a language Recon reads.
    pub code: bool,
    /// Some of what is listed may be older than the point compared with: the
    /// file was already being edited then, and only the commit is known.
    pub rough: bool,
}

/// An entry point that runs code that changed.
#[derive(Clone)]
pub struct Affected {
    /// The entry point's name: a route as `GET /items`, a program by its name.
    pub entry: String,
    pub kind: EntryKind,
    pub path: String,
    pub line: u32,
    /// The way from where it starts to the nearest function that changed.
    pub hops: Vec<crate::query::Hop>,
    /// That function, and whether it is new or changed.
    pub reaches: String,
    pub status: Status,
    /// Part of the way rests on a call matched by name only.
    pub guess: bool,
}

impl std::fmt::Debug for Affected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.line_of())
    }
}

impl Affected {
    /// `GET /items: read_item > audit (new)`.
    pub fn line_of(&self) -> String {
        let way: Vec<&str> = self.hops.iter().map(|h| h.name.as_str()).collect();
        format!("{}: {} ({}{})", self.entry, way.join(" > "), self.status.label(), if self.guess { ", by name" } else { "" })
    }
}

#[derive(Clone, Debug, Default)]
pub struct Changes {
    /// The commit compared with.
    pub base: String,
    pub files: Vec<FileChange>,
    /// Routes declared on a changed line or answered by a new function.
    pub routes: Vec<String>,
    /// Changed code files that were compared as whole files only.
    pub coarse: usize,
    /// What the commits made since then say they did, newest first.
    pub commits: Vec<String>,
    /// The entry points that run code that changed, as the index lists them.
    pub affected: Vec<Affected>,
    /// How many entry points there are of each kind, to say "4 of 23 routes".
    pub entries: Vec<(EntryKind, usize)>,
}

impl Changes {
    /// (new, changed, removed) symbols across every file.
    pub fn counts(&self) -> (usize, usize, usize) {
        let of = |s: Status| self.files.iter().flat_map(|f| &f.syms).filter(|c| c.status == s).count();
        (of(Status::Added), of(Status::Changed), of(Status::Removed))
    }

    pub fn code_files(&self) -> impl Iterator<Item = &FileChange> {
        self.files.iter().filter(|f| f.code)
    }
}

fn git(root: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let (out, code) = git_code(root, args)?;
    if code != 0 {
        bail!("git {} did not finish", args[0]);
    }
    Ok(out)
}

/// Runs git and returns what it printed with how it ended. A comparison
/// ends with 1 when it finds a difference, which is not a failure.
fn git_code(root: &Path, args: &[&str]) -> Result<(Vec<u8>, i32)> {
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["-c", "core.quotepath=off"])
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::null())
        .output()
        .context("git could not be started")?;
    let code = out.status.code().unwrap_or(-1);
    if !(0..=1).contains(&code) {
        bail!("git {}: {}", args[0], String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok((out.stdout, code))
}

fn line_of(bytes: Vec<u8>) -> String {
    String::from_utf8_lossy(&bytes).trim().to_string()
}

/// The commit a name stands for: `HEAD`, a branch, a tag, part of a hash.
pub fn resolve(root: &Path, what: &str) -> Result<String> {
    let found = git(root, &["rev-parse", "--verify", "--quiet", &format!("{what}^{{commit}}")]).map(line_of).unwrap_or_default();
    if found.is_empty() {
        bail!("{what} is not a commit in this repository");
    }
    Ok(found)
}

/// The commit checked out, or None where there is no git repository or no commit yet.
pub fn head(root: &Path) -> Option<String> {
    resolve(root, "HEAD").ok()
}

/// Where the branch checked out left the repository's main branch, when it
/// is not that branch.
pub fn branch_point(root: &Path) -> Option<String> {
    let head = head(root)?;
    for main in ["origin/HEAD", "main", "master"] {
        if let Ok(base) = git(root, &["merge-base", "HEAD", main]).map(line_of)
            && !base.is_empty()
        {
            return (base != head).then_some(base);
        }
    }
    None
}

/// A few words for a commit: its short hash and the first line of its message.
pub fn describe(root: &Path, commit: &str) -> String {
    git(root, &["log", "-1", "--format=%h %s", commit]).map(line_of).unwrap_or_else(|_| commit.chars().take(8).collect())
}

/// Splits git's NUL-separated output.
fn fields(bytes: &[u8]) -> Vec<String> {
    bytes.split(|b| *b == 0).filter(|f| !f.is_empty()).map(|f| String::from_utf8_lossy(f).to_string()).collect()
}

/// Files that differ from a commit: (status, path now, path before).
fn differing(root: &Path, commit: &str) -> Result<Vec<(Status, String, Option<String>)>> {
    let listed = fields(&git(root, &["diff", "--name-status", "-z", "-M", "--relative", commit])?);
    let mut out = Vec::new();
    let mut at = 0;
    while at < listed.len() {
        let code = listed[at].as_bytes().first().copied().unwrap_or(b'M');
        let moved = matches!(code, b'R' | b'C');
        let Some(path) = listed.get(at + if moved { 2 } else { 1 }) else { break };
        let was = moved.then(|| listed[at + 1].clone()).filter(|_| code == b'R');
        let status = match code {
            b'A' | b'C' => Status::Added,
            b'D' => Status::Removed,
            _ => Status::Changed,
        };
        out.push((status, path.clone(), was));
        at += if moved { 3 } else { 2 };
    }
    // Files git has never been told about are new.
    for path in fields(&git(root, &["ls-files", "--others", "--exclude-standard", "-z"])?) {
        out.push((Status::Added, path, None));
    }
    out.sort_by(|a, b| a.1.cmp(&b.1));
    out.dedup_by(|a, b| a.1 == b.1);
    Ok(out)
}

/// Per file as it is now: lines added, lines removed, and the changed ranges.
type Lines = HashMap<String, (u32, u32, Vec<(u32, u32)>)>;

fn changed_lines(root: &Path, commit: &str) -> Result<Lines> {
    let text = git(root, &["diff", "-U0", "-M", "--relative", "--no-color", "--no-ext-diff", commit])?;
    let text = String::from_utf8_lossy(&text);
    let mut out: Lines = HashMap::new();
    let (mut file, mut header, mut before) = (None::<String>, false, None::<String>);
    for line in text.split('\n') {
        if line.starts_with("diff --git ") {
            (file, header, before) = (None, true, None);
        } else if header && line.starts_with("--- ") {
            before = line.strip_prefix("--- a/").map(|p| p.trim_end_matches('\t').to_string());
        } else if header && line.starts_with("+++ ") {
            // A file that is gone has no path now: its lines count against the old one.
            file = line.strip_prefix("+++ b/").map(|p| p.trim_end_matches('\t').to_string()).or(before.take());
        } else if line.starts_with("@@ ") {
            header = false;
            let Some(entry) = file.as_ref().map(|f| out.entry(f.clone()).or_default()) else { continue };
            entry.2.extend(hunk(line));
        } else if !header && let Some(entry) = file.as_ref().and_then(|f| out.get_mut(f)) {
            match line.as_bytes().first() {
                Some(b'+') => entry.0 += 1,
                Some(b'-') => entry.1 += 1,
                _ => {}
            }
        }
    }
    Ok(out)
}

/// The lines a hunk's header says are different as the file is now. None
/// for a hunk that only takes lines away.
fn hunk(header: &str) -> Option<(u32, u32)> {
    let new = header.split(' ').find(|part| part.starts_with('+'))?;
    let (start, len) = new[1..].split_once(',').unwrap_or((&new[1..], "1"));
    let (start, len): (u32, u32) = (start.parse().ok()?, len.parse().ok()?);
    (len > 0 && start > 0).then(|| (start, start + len - 1))
}

/// Compares a file as it is now with what it held before, line by line:
/// lines added, lines removed, and the changed ranges as it is now.
fn lines_against(root: &Path, old: &[u8], path: &str, scratch: &Path) -> (u32, u32, Vec<(u32, u32)>) {
    // Two comparisons may be running at once, each with a file of its own.
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let before = scratch.join(format!(".was-{}-{}", std::process::id(), NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    if std::fs::write(&before, old).is_err() {
        return (0, 0, Vec::new());
    }
    let now = root.join(path);
    let args = ["diff", "--no-index", "-U0", "--no-color", "--no-ext-diff", "--", &before.to_string_lossy(), &now.to_string_lossy()];
    let text = git_code(root, &args).map(|(out, _)| String::from_utf8_lossy(&out).to_string()).unwrap_or_default();
    let _ = std::fs::remove_file(&before);
    let (mut added, mut removed, mut hunks, mut body) = (0, 0, Vec::new(), false);
    for line in text.split('\n') {
        if line.starts_with("@@ ") {
            body = true;
            hunks.extend(hunk(line));
        } else if body {
            match line.as_bytes().first() {
                Some(b'+') => added += 1,
                Some(b'-') => removed += 1,
                _ => {}
            }
        }
    }
    (added, removed, hunks)
}

/// Reads files as they were at a commit, in one run of git.
fn as_they_were(root: &Path, commit: &str, paths: &[String]) -> Result<HashMap<String, Vec<u8>>> {
    let mut out = HashMap::new();
    let paths: Vec<&String> = paths.iter().filter(|p| !p.contains('\n')).collect();
    if paths.is_empty() {
        return Ok(out);
    }
    let prefix = git(root, &["rev-parse", "--show-prefix"]).map(line_of).unwrap_or_default();
    let mut child = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["cat-file", "--batch"])
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("git could not be started")?;
    let asked: String = paths.iter().map(|p| format!("{commit}:{prefix}{p}\n")).collect();
    let mut stdin = child.stdin.take().context("git has no input")?;
    // Written from another thread: git answers as it reads, and both pipes
    // would fill if the questions were all written first.
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(asked.as_bytes());
    });
    let mut bytes = Vec::new();
    child.stdout.take().context("git has no output")?.read_to_end(&mut bytes)?;
    let _ = writer.join();
    let _ = child.wait();
    let mut at = 0;
    for path in paths {
        let Some(end) = bytes[at..].iter().position(|b| *b == b'\n').map(|n| at + n) else { break };
        let header = String::from_utf8_lossy(&bytes[at..end]).to_string();
        at = end + 1;
        if header.ends_with(" missing") {
            continue;
        }
        let size: usize = header.rsplit(' ').next().and_then(|s| s.parse().ok()).unwrap_or(0);
        if at + size > bytes.len() {
            break;
        }
        if header.contains(" blob ") {
            out.insert(path.clone(), bytes[at..at + size].to_vec());
        }
        at += size + 1;
    }
    Ok(out)
}

/// A symbol's name with the names of what it is inside.
fn qualified(syms: &[Sym], i: usize) -> String {
    let mut parts = vec![syms[i].name.as_str()];
    let mut at = syms[i].parent;
    while let Some(p) = at.filter(|_| parts.len() < 8) {
        parts.push(syms[p as usize].name.as_str());
        at = syms[p as usize].parent;
    }
    parts.reverse();
    parts.join("::")
}

/// One side of a file: its symbols, each with a fingerprint of the lines
/// that are its own and not those of something declared inside it.
struct Side {
    syms: Vec<Sym>,
    names: Vec<String>,
    own: Vec<blake3::Hash>,
}

fn side(lang: Lang, src: &[u8]) -> Side {
    let syms = lang::extract(lang, src).syms;
    let lines: Vec<&[u8]> = src.split(|b| *b == b'\n').collect();
    // A comment, attribute or decorator written above a declaration goes
    // with it, so adding a documented method does not change its class.
    let leads = |n: u32| {
        lines.get(n as usize - 1).is_some_and(|line| {
            let line = line.trim_ascii();
            line.is_empty() || [&b"//"[..], b"/*", b"*", b"#", b"@"].iter().any(|mark| line.starts_with(mark))
        })
    };
    let mut inside: Vec<Vec<(u32, u32)>> = vec![Vec::new(); syms.len()];
    for s in &syms {
        if let Some(p) = s.parent {
            let mut from = s.start_line;
            while from > syms[p as usize].start_line + 1 && leads(from - 1) {
                from -= 1;
            }
            inside[p as usize].push((from, s.end_line));
        }
    }
    let own = syms
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let mut h = blake3::Hasher::new();
            for n in s.start_line..=s.end_line {
                // The line a child starts on is the parent's too when they
                // share it, which only matters for one-line declarations.
                if inside[i].iter().any(|(a, b)| n >= *a && n <= *b && !(n == s.start_line)) {
                    continue;
                }
                if let Some(line) = lines.get(n as usize - 1).filter(|l| !l.trim_ascii().is_empty()) {
                    h.update(line.trim_ascii_end());
                    h.update(b"\n");
                }
            }
            h.finalize()
        })
        .collect();
    let names = (0..syms.len()).map(|i| qualified(&syms, i)).collect();
    Side { syms, names, own }
}

/// Compares the symbols of a file as it was with the file as it is.
fn compare_syms(lang_was: Option<Lang>, was: Option<&[u8]>, lang_now: Option<Lang>, now: Option<&[u8]>) -> Vec<SymChange> {
    let empty = || Side { syms: Vec::new(), names: Vec::new(), own: Vec::new() };
    let old = match (lang_was, was) {
        (Some(l), Some(src)) => side(l, src),
        _ => empty(),
    };
    let new = match (lang_now, now) {
        (Some(l), Some(src)) => side(l, src),
        _ => empty(),
    };
    // Symbols are paired by name and kind, and those that share both by order.
    let mut by_key: HashMap<(&str, u8), Vec<usize>> = HashMap::new();
    for (i, s) in old.syms.iter().enumerate() {
        by_key.entry((old.names[i].as_str(), s.kind as u8)).or_default().push(i);
    }
    let mut taken: HashMap<(&str, u8), usize> = HashMap::new();
    let mut matched: HashSet<usize> = HashSet::new();
    let mut status_now: Vec<Option<Status>> = Vec::with_capacity(new.syms.len());
    for (i, s) in new.syms.iter().enumerate() {
        let key = (new.names[i].as_str(), s.kind as u8);
        let nth = taken.entry(key).or_default();
        let pair = by_key.get(&key).and_then(|list| list.get(*nth)).copied();
        *nth += 1;
        status_now.push(match pair {
            Some(o) => {
                matched.insert(o);
                (old.own[o] != new.own[i]).then_some(Status::Changed)
            }
            None => Some(Status::Added),
        });
    }
    let change = |side: &Side, i: usize, status: Status| SymChange {
        name: side.names[i].clone(),
        short: side.syms[i].name.clone(),
        kind: side.syms[i].kind,
        status,
        line: side.syms[i].start_line,
        end: side.syms[i].end_line,
        sym: None,
        reaches: Vec::new(),
        calls: Vec::new(),
    };
    let mut out = Vec::new();
    for (i, s) in new.syms.iter().enumerate() {
        // What is inside something new is new with it, and is not listed again.
        let within_new = s.parent.is_some_and(|p| status_now[p as usize] == Some(Status::Added));
        if let Some(status) = status_now[i].filter(|_| !within_new) {
            out.push(change(&new, i, status));
        }
    }
    for (i, s) in old.syms.iter().enumerate() {
        let within_gone = s.parent.is_some_and(|p| !matched.contains(&(p as usize)));
        if !matched.contains(&i) && !within_gone {
            out.push(change(&old, i, Status::Removed));
        }
    }
    out
}

fn touched(hunks: &[(u32, u32)], from: u32, to: u32) -> bool {
    hunks.iter().any(|(a, b)| *a <= to && *b >= from)
}

/// Compares the files as they are now with a commit. With an index, each
/// symbol that is still there carries its id, what it calls and what it
/// reaches on its changed lines.
pub fn compare(root: &Path, store: Option<&Store>, since: &str) -> Result<Changes> {
    let mut out = compare_bare(root, since)?;
    if let Some(store) = store {
        annotate(store, &mut out)?;
    }
    Ok(out)
}

/// The comparison without what the index adds to it.
fn compare_bare(root: &Path, since: &str) -> Result<Changes> {
    let base = resolve(root, since)?;
    let listed = differing(root, &base)?;
    let mut lines = if listed.len() <= MAX_DIFFED { changed_lines(root, &base)? } else { HashMap::new() };
    let detailed: HashSet<String> =
        listed.iter().filter(|f| Lang::from_path(Path::new(&f.1)).is_some()).take(MAX_DETAIL).map(|f| f.1.clone()).collect();
    let wanted: Vec<String> =
        listed.iter().filter(|f| f.0 != Status::Added && detailed.contains(f.1.as_str())).map(|f| f.2.clone().unwrap_or(f.1.clone())).collect();
    let were = as_they_were(root, &base, &wanted)?;

    let mut out = Changes { base, ..Changes::default() };
    for (status, path, was) in listed {
        let lang_now = Lang::from_path(Path::new(&path));
        let (mut added, removed, mut hunks) = lines.remove(&path).unwrap_or_default();
        let mut file = FileChange { path, was, status, added: 0, removed, hunks: Vec::new(), syms: Vec::new(), code: lang_now.is_some(), rough: false };
        let now = match (status, file.code && detailed.contains(file.path.as_str())) {
            (Status::Removed, _) | (_, false) => None,
            _ => std::fs::read(root.join(&file.path)).ok().filter(|b| b.len() <= MAX_BYTES),
        };
        if status == Status::Added && hunks.is_empty() {
            // A file git has never seen has no diff: all of it is new.
            let count = match &now {
                Some(bytes) => bytes.iter().filter(|b| **b == b'\n').count() as u32 + 1,
                None => std::fs::read(root.join(&file.path)).map(|b| b.iter().filter(|c| **c == b'\n').count() as u32 + 1).unwrap_or(0),
            };
            (added, hunks) = (count, if count > 0 { vec![(1, count)] } else { Vec::new() });
        }
        (file.added, file.hunks) = (added, hunks);
        if file.code {
            if detailed.contains(file.path.as_str()) {
                let old_path = file.was.as_deref().unwrap_or(&file.path);
                let before = were.get(old_path).filter(|b| b.len() <= MAX_BYTES).map(|b| b.as_slice());
                file.syms = compare_syms(Lang::from_path(Path::new(old_path)), before, lang_now, now.as_deref());
                file.syms.sort_by_key(|s| (s.status == Status::Removed, s.line));
            } else {
                out.coarse += 1;
            }
        }
        out.files.push(file);
    }
    let range = format!("{}..HEAD", out.base);
    out.commits = git(root, &["log", "--format=%s", "--max-count=30", &range]).map(|b| String::from_utf8_lossy(&b).lines().map(str::to_string).collect()).unwrap_or_default();
    Ok(out)
}

/// The change written out for a model, in about as many tokens as allowed:
/// what the commits say, then as many files as fit, the fullest first.
pub fn digest(changes: &Changes, tokens: usize) -> String {
    let mut head = String::new();
    if !changes.commits.is_empty() {
        head.push_str("commits, newest first:\n");
        for subject in changes.commits.iter().take(12) {
            head.push_str(&format!("- {}\n", subject.chars().take(100).collect::<String>()));
        }
        if changes.commits.len() > 12 {
            head.push_str(&format!("(+{} earlier)\n", changes.commits.len() - 12));
        }
        head.push('\n');
    }
    let mut files = changes.code_files().count().clamp(1, 40);
    loop {
        let out = format!("{head}{}", text(changes, files));
        if crate::query::approx_tokens(&out) <= tokens || files == 1 {
            return out;
        }
        files = (files * 2 / 3).max(1);
    }
}

/// Adds what the index knows about the changed symbols as they are now.
fn annotate(store: &Store, changes: &mut Changes) -> Result<()> {
    let c = &store.conn;
    let mut file_row = c.prepare_cached("SELECT sym_base, sym_count FROM files WHERE path = ?1")?;
    let mut sym_rows = c.prepare_cached("SELECT id, name, start_line FROM symbols WHERE id >= ?1 AND id < ?2")?;
    let mut marks = c.prepare_cached("SELECT kind, lib, line FROM boundaries WHERE src_sym = ?1 ORDER BY line")?;
    let mut callees = c.prepare_cached(
        "SELECT d.name, COALESCE(p.name, ''), e.line FROM edges e JOIN symbols d ON d.id = e.dst_sym
         LEFT JOIN symbols p ON p.id = d.parent_id
         WHERE e.src_sym = ?1 AND e.kind IN (1, 2, 4) AND (d.kind IN (2, 3) OR (d.kind = 12 AND e.kind IN (1, 4))) AND e.prov < 4
         ORDER BY e.line",
    )?;
    let mut new_syms: HashSet<i64> = HashSet::new();
    for file in changes.files.iter_mut().filter(|f| f.code && f.status != Status::Removed) {
        let Ok((base, count)) = file_row.query_row([&file.path], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))) else { continue };
        let ids: HashMap<(String, u32), i64> =
            sym_rows.query_map([base, base + count], |r| Ok(((r.get(1)?, r.get(2)?), r.get(0)?)))?.collect::<rusqlite::Result<_>>()?;
        for s in file.syms.iter_mut().filter(|s| s.status != Status::Removed) {
            let Some(&id) = ids.get(&(s.short.clone(), s.line)) else { continue };
            s.sym = Some(id);
            let whole = s.status == Status::Added;
            if whole {
                new_syms.insert(id);
            }
            let on_changed = |line: u32| whole || touched(&file.hunks, line, line);
            let found: Vec<(u8, String, u32)> = marks.query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<_>>()?;
            s.reaches = found.into_iter().filter(|m| on_changed(m.2)).map(|m| (Boundary::from_u8(m.0), m.1, m.2)).collect();
            // Naming the tables says more than naming the library.
            let tables: Vec<_> = crate::query::touched_by(store, id)?.into_iter().filter(|t| on_changed(t.line)).collect();
            if !tables.is_empty() {
                s.reaches.retain(|r| r.0 != Boundary::Database);
                s.reaches.insert(0, (Boundary::Database, crate::query::tables_said(&tables, 3), tables[0].line));
            }
            let called: Vec<(String, String, u32)> = callees.query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<_>>()?;
            for (name, owner, line) in called {
                let name = if owner.is_empty() { name } else { format!("{owner}::{name}") };
                if on_changed(line) && !s.calls.contains(&name) && s.calls.len() < 6 {
                    s.calls.push(name);
                }
            }
        }
    }
    // A route is part of the change when the line that declares it changed,
    // its file is new, or the function that answers it is new.
    let by_path: HashMap<&str, &FileChange> = changes.files.iter().map(|f| (f.path.as_str(), f)).collect();
    let mut routes = Vec::new();
    for e in crate::query::entries(store)?.into_iter().filter(|e| e.kind == EntryKind::Route) {
        let (declared, line) = match e.detail.rsplit_once(':') {
            Some((path, line)) if line.parse::<u32>().is_ok() => (path, line.parse().unwrap_or(0)),
            _ => (e.detail.as_str(), 0),
        };
        let declared_changed = by_path.get(declared).is_some_and(|f| f.status == Status::Added || (line > 0 && touched(&f.hunks, line, line)));
        if (declared_changed || e.sym.is_some_and(|s| new_syms.contains(&s))) && !routes.contains(&e.name) {
            routes.push(e.name);
        }
    }
    changes.routes = routes;
    // Which entry points run what changed: back from every function, method
    // and class that is new or different, through whatever calls it.
    let mut status_of: HashMap<i64, (Status, &str)> = HashMap::new();
    for s in changes.files.iter().flat_map(|f| &f.syms) {
        if let Some(id) = s.sym.filter(|_| matches!(s.kind, SymKind::Function | SymKind::Method | SymKind::Class | SymKind::Variable)) {
            status_of.insert(id, (s.status, s.name.as_str()));
        }
    }
    let targets: Vec<i64> = status_of.keys().copied().collect();
    let affected: Vec<Affected> = crate::query::ways_to(store, &targets)?
        .into_iter()
        .filter_map(|way| {
            let (status, name) = status_of.get(&way.target)?;
            Some(Affected {
                entry: way.entry.name,
                kind: way.entry.kind,
                path: way.entry.path,
                line: way.entry.line,
                guess: way.name_matched > 0,
                hops: way.hops,
                reaches: name.to_string(),
                status: *status,
            })
        })
        .collect();
    let mut entries: Vec<(EntryKind, usize)> = Vec::new();
    for e in crate::query::entries(store)?.iter().filter(|e| e.kind != EntryKind::Library) {
        match entries.iter_mut().find(|(kind, _)| *kind == e.kind) {
            Some(slot) => slot.1 += 1,
            None => entries.push((e.kind, 1)),
        }
    }
    changes.affected = affected;
    changes.entries = entries;
    Ok(())
}

impl Changes {
    /// "4 of 23 routes and 1 of 3 programs", or nothing when none runs it.
    pub fn affected_said(&self) -> String {
        let mut said: Vec<String> = Vec::new();
        for (kind, total) in &self.entries {
            let n = self.affected.iter().filter(|a| a.kind == *kind).count();
            if n > 0 {
                said.push(format!("{n} of {total} {}{}", kind.label(), if *total == 1 { "" } else { "s" }));
            }
        }
        said.join(" and ")
    }
}

/// The change as text: one block per file, symbols under it.
pub fn text(changes: &Changes, most_files: usize) -> String {
    let mut out = String::new();
    let (new, changed, removed) = changes.counts();
    let code = changes.code_files().count();
    out.push_str(&format!(
        "{} files changed ({code} of them code): {new} new, {changed} changed, {removed} removed functions and types\n",
        changes.files.len()
    ));
    if !changes.routes.is_empty() {
        out.push_str(&format!("routes new or changed: {}\n", changes.routes.join(", ")));
    }
    if !changes.affected.is_empty() {
        out.push_str(&format!("\nrun the changed code: {}\n", changes.affected_said()));
        // The shortest ways first: those say most plainly what is touched.
        let mut nearest: Vec<&Affected> = changes.affected.iter().collect();
        nearest.sort_by_key(|a| (a.guess, a.hops.len()));
        for a in nearest.iter().take(MOST_AFFECTED) {
            out.push_str(&format!("  {}\n", a.line_of()));
        }
        if nearest.len() > MOST_AFFECTED {
            out.push_str(&format!("  (+{} more)\n", nearest.len() - MOST_AFFECTED));
        }
    }
    // The files with the most in them first.
    let mut files: Vec<&FileChange> = changes.code_files().collect();
    files.sort_by_key(|f| (crate::index::is_test_path(&f.path), std::cmp::Reverse(f.syms.len().max(1) as u32 * 1000 + f.added + f.removed), f.path.as_str()));
    for f in files.iter().take(most_files) {
        let moved = f.was.as_ref().map(|w| format!("  (was {w})")).unwrap_or_default();
        let rough = if f.rough { "  (already being edited at that point)" } else { "" };
        out.push_str(&format!("\n{}  {}  +{} -{}{moved}{rough}\n", f.path, f.status.label(), f.added, f.removed));
        let crowded = f.syms.len() > MOST_LISTED;
        let minor = |s: &&SymChange| !crowded || !matches!(s.kind, SymKind::Const | SymKind::Variable | SymKind::TypeAlias | SymKind::Macro);
        for s in f.syms.iter().filter(minor).take(MOST_LISTED) {
            let mut line = format!("  {:<7} {} {}", s.status.label(), s.kind.label(), s.name);
            if s.status != Status::Removed {
                line.push_str(&format!("  :{}", s.line));
            }
            if !s.calls.is_empty() {
                line.push_str(&format!("  calls {}", s.calls.join(", ")));
            }
            for (kind, lib, _) in &s.reaches {
                line.push_str(&format!("  \u{2192} {} ({lib})", kind.label()));
            }
            out.push_str(&line);
            out.push('\n');
        }
        let listed = f.syms.iter().filter(minor).take(MOST_LISTED).count();
        if f.syms.len() > listed {
            out.push_str(&format!("  (+{} more)\n", f.syms.len() - listed));
        }
    }
    if files.len() > most_files {
        out.push_str(&format!("\n(+{} more code files)\n", files.len() - most_files));
    }
    let others = changes.files.len() - code;
    if others > 0 {
        let names: Vec<&str> = changes.files.iter().filter(|f| !f.code).take(6).map(|f| f.path.as_str()).collect();
        out.push_str(&format!("\nother files: {}{}\n", names.join(", "), if others > names.len() { format!(" (+{} more)", others - names.len()) } else { String::new() }));
    }
    if changes.coarse > 0 {
        out.push_str(&format!("({} code files were compared as whole files only)\n", changes.coarse));
    }
    out
}

/// What was true the last time the reader looked: the commit checked out,
/// and the files that already differed from it. Small enough to keep beside
/// the index, and enough to tell what has changed since.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Visit {
    pub head: String,
    /// Seconds since 1970.
    pub at: u64,
    /// (path, fingerprint of its contents) for each file that differed.
    pub dirty: Vec<(String, String)>,
}

fn print_of(root: &Path, path: &str) -> String {
    match std::fs::read(root.join(path)) {
        Ok(bytes) => blake3::hash(&bytes).to_hex()[..16].to_string(),
        Err(_) => "gone".to_string(),
    }
}

/// A file as a visit kept it, by the fingerprint of what it held.
fn kept(keep: &Path, print: &str) -> Option<Vec<u8>> {
    let packed = std::fs::read(keep.join(print)).ok()?;
    zstd::bulk::decompress(&packed, MAX_BYTES).ok()
}

/// Removes what no visit refers to any longer. What was written in the
/// last hour stays: a visit being noted now may be about to refer to it,
/// and a comparison running now may be reading it.
pub fn prune(keep: &Path, visits: &[&Visit]) {
    let wanted: HashSet<&str> = visits.iter().flat_map(|v| &v.dirty).map(|(_, print)| print.as_str()).collect();
    let Ok(dir) = std::fs::read_dir(keep) else { return };
    for entry in dir.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let fresh = entry.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_none_or(|age| age.as_secs() < 3600);
        if !wanted.contains(name.as_str()) && !fresh {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// One file compared with what a visit kept of it.
fn against_kept(root: &Path, path: &str, old: &[u8], keep: &Path) -> FileChange {
    let lang = Lang::from_path(Path::new(path));
    let now = std::fs::read(root.join(path)).ok().filter(|b| b.len() <= MAX_BYTES);
    let mut syms = compare_syms(lang, Some(old), lang, now.as_deref());
    syms.sort_by_key(|s| (s.status == Status::Removed, s.line));
    let (status, (added, removed, hunks)) = match &now {
        Some(_) => (Status::Changed, lines_against(root, old, path, keep)),
        None => (Status::Removed, (0, old.iter().filter(|b| **b == b'\n').count() as u32, Vec::new())),
    };
    FileChange { path: path.to_string(), was: None, status, added, removed, hunks, syms, code: lang.is_some(), rough: false }
}

impl Visit {
    /// Notes the state of the repository now. None where there is no commit
    /// to go by. With somewhere to keep them, the code files that are being
    /// edited are kept as they are, so that the next visit can be compared
    /// with them and not with the commit.
    pub fn now(root: &Path, keep: Option<&Path>) -> Option<Visit> {
        let head = head(root)?;
        let mut dirty = Vec::new();
        let mut held: u64 = 0;
        for (_, path, _) in differing(root, &head).ok()?.into_iter().take(MAX_DIFFED) {
            let bytes = std::fs::read(root.join(&path)).ok();
            let print = bytes.as_ref().map(|b| blake3::hash(b).to_hex()[..16].to_string()).unwrap_or_else(|| "gone".to_string());
            if let (Some(keep), Some(bytes)) = (keep, &bytes)
                && Lang::from_path(Path::new(&path)).is_some()
                && bytes.len() <= MAX_BYTES
                && held < MAX_KEPT
            {
                let at = keep.join(&print);
                match std::fs::metadata(&at) {
                    Ok(there) => held += there.len(),
                    Err(_) => {
                        if let Ok(packed) = zstd::bulk::compress(bytes, 3)
                            && std::fs::create_dir_all(keep).is_ok()
                            && std::fs::write(&at, &packed).is_ok()
                        {
                            held += packed.len() as u64;
                        }
                    }
                }
            }
            dirty.push((path, print));
        }
        let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        Some(Visit { head, at, dirty })
    }

    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({ "version": 1, "head": self.head, "at": self.at, "dirty": self.dirty.iter().map(|(p, h)| serde_json::json!([p, h])).collect::<Vec<_>>() })
    }

    pub fn from_json(v: &serde_json::Value) -> Option<Visit> {
        if v["version"] != 1 {
            return None;
        }
        let dirty = v["dirty"]
            .as_array()?
            .iter()
            .filter_map(|d| Some((d.get(0)?.as_str()?.to_string(), d.get(1)?.as_str()?.to_string())))
            .collect();
        Some(Visit { head: v["head"].as_str()?.to_string(), at: v["at"].as_u64().unwrap_or(0), dirty })
    }

    /// What has changed since this visit. A file that was being edited then
    /// and reads the same now has not changed. One that reads differently is
    /// compared with what the visit kept of it; if nothing was kept, with
    /// the commit, which is the nearest thing known, and marked as such.
    pub fn since(&self, root: &Path, store: Option<&Store>, keep: Option<&Path>) -> Result<Changes> {
        let mut changes = compare_bare(root, &self.head)?;
        let then: HashMap<&str, &str> = self.dirty.iter().map(|(p, h)| (p.as_str(), h.as_str())).collect();
        let mut met: HashSet<String> = HashSet::new();
        let mut files = Vec::new();
        for mut f in std::mem::take(&mut changes.files) {
            let Some(print) = then.get(f.path.as_str()) else {
                files.push(f);
                continue;
            };
            met.insert(f.path.clone());
            if *print == print_of(root, &f.path) {
                continue;
            }
            match keep.and_then(|k| Some((k, kept(k, print)?))) {
                Some((keep, old)) => files.push(against_kept(root, &f.path, &old, keep)),
                None => {
                    f.rough = true;
                    files.push(f);
                }
            }
        }
        // A file that was being edited then and is back as the commit has
        // it, or was new then and is gone, has changed since the visit too.
        for (path, print) in self.dirty.iter().filter(|(path, _)| !met.contains(path)) {
            if *print == print_of(root, path) {
                continue;
            }
            match keep.and_then(|k| Some((k, kept(k, print)?))) {
                Some((keep, old)) => files.push(against_kept(root, path, &old, keep)),
                None => {
                    let there = root.join(path).exists();
                    files.push(FileChange {
                        path: path.clone(),
                        was: None,
                        status: if there { Status::Changed } else { Status::Removed },
                        added: 0,
                        removed: 0,
                        hunks: Vec::new(),
                        syms: Vec::new(),
                        code: Lang::from_path(Path::new(path)).is_some(),
                        rough: true,
                    });
                }
            }
        }
        files.sort_by(|a, b| a.path.cmp(&b.path));
        changes.files = files;
        if let Some(store) = store {
            annotate(store, &mut changes)?;
        }
        Ok(changes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comparisons_do_not_disturb_each_other() {
        let dir = std::env::temp_dir().join(format!("recon-at-once-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("now.rs"), "one\ntwo\nthree\n").unwrap();
        std::thread::scope(|s| {
            // Each takes out a number of lines of its own.
            let each: Vec<_> = (1..=4u32)
                .map(|n| {
                    let dir = &dir;
                    s.spawn(move || {
                        let old = format!("one\n{}", "gone\n".repeat(n as usize));
                        (0..8).for_each(|_| assert_eq!(lines_against(dir, old.as_bytes(), "now.rs", dir), (2, n, vec![(2, 3)])));
                    })
                })
                .collect();
            // The folder is tidied while they run, as it is when a visit is noted.
            while each.iter().any(|t| !t.is_finished()) {
                prune(&dir, &[]);
            }
        });
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn symbols_are_compared_by_what_is_their_own() {
        let was = b"class Shop:\n    def open(self):\n        return 1\n\n    def close(self):\n        return 2\n\n\ndef helper():\n    return 3\n";
        let now = b"class Shop:\n    def open(self):\n        return 10\n\n    def audit(self):\n        return 4\n\n\ndef helper():\n    return 3\n";
        let found = compare_syms(Some(Lang::Python), Some(was), Some(Lang::Python), Some(now));
        let said: Vec<String> = found.iter().map(|s| format!("{} {}", s.status.label(), s.name)).collect();
        // The class is not "changed" because a method in it is.
        assert_eq!(said, ["changed Shop::open", "new Shop::audit", "removed Shop::close"]);
    }

    #[test]
    fn adding_a_documented_method_does_not_change_its_class() {
        let was = b"impl Shop {\n    /// Opens.\n    fn open(&self) {}\n}\n";
        let now = b"impl Shop {\n    /// Opens.\n    fn open(&self) {}\n\n    /// Shuts.\n    #[inline]\n    fn shut(&self) {}\n}\n";
        let found = compare_syms(Some(Lang::Rust), Some(was), Some(Lang::Rust), Some(now));
        assert_eq!(found.iter().map(|s| (s.name.as_str(), s.status)).collect::<Vec<_>>(), [("Shop::shut", Status::Added)]);
    }

    #[test]
    fn what_is_inside_something_new_is_not_listed_again() {
        let now = b"class Shop:\n    def open(self):\n        return 1\n";
        let found = compare_syms(None, None, Some(Lang::Python), Some(now));
        assert_eq!(found.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["Shop"]);
        let gone = compare_syms(Some(Lang::Python), Some(now), None, None);
        assert_eq!(gone.iter().map(|s| (s.name.as_str(), s.status)).collect::<Vec<_>>(), [("Shop", Status::Removed)]);
    }

    #[test]
    fn moving_a_function_does_not_change_it() {
        let was = b"def a():\n    return 1\n\n\ndef b():\n    return 2\n";
        let now = b"def b():\n    return 2\n\n\ndef a():\n    return 1\n";
        assert!(compare_syms(Some(Lang::Python), Some(was), Some(Lang::Python), Some(now)).is_empty());
    }

    #[test]
    fn a_visit_survives_being_written_down() {
        let visit = Visit { head: "abc".into(), at: 7, dirty: vec![("a.py".into(), "1234".into())] };
        assert_eq!(Visit::from_json(&visit.to_json()), Some(visit));
    }
}
