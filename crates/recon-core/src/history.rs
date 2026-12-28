//! The git history of a repository, boiled down on this machine to something
//! small enough to hand a model: how many commits there are and when, a few
//! commit titles from each stretch of time, picked as the likeliest to mark
//! new work, and when each part of today's code first appeared.
//!
//! Everything is read with the `git` program and nothing here costs a token.
//! What comes out is the same size for a history of fifty commits and one of
//! a million: the titles are capped, not the reading.
//!
//! Three passes, each one process:
//! 1. `git log` with a one-line format streams every commit's day, author and
//!    title. Commit objects only, no diffs, so it is fast. Per day it keeps a
//!    count and the few titles that score best as new work.
//! 2. `git diff-tree --stdin` lists the files of the few hundred commits that
//!    scored best, to tell a commit that added thirty files from a one-line fix.
//! 3. `git cat-file --batch-check` asks, at the end of each period, which of
//!    today's parts existed yet.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use anyhow::{Context, Result, anyhow, bail};

/// A history with more commits than this is a long one: the reader is told
/// so, and asked, before it is read.
pub const LONG: u64 = 5_000;
/// The most stretches of time a history is cut into.
pub const MAX_PERIODS: usize = 12;
/// The most commit titles kept, over all periods together.
pub const TITLES: usize = 72;
/// The fewest and the most titles kept for one period.
const PER_PERIOD: (usize, usize) = (4, 12);
/// How many titles are held for one day while the log streams past.
const PER_DAY: usize = 12;
/// For each title to be kept, how many commits have their files listed.
const CLOSER: usize = 4;
/// The most bars the activity strip is drawn with.
pub const BARS: usize = 64;
const TITLE_CHARS: usize = 96;
const DAY: i64 = 86_400;

/// What a quick look says about a repository's history, before any of it is read.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Probe {
    /// Commits that are not merges.
    pub commits: u64,
    pub head: String,
    /// The clone holds only the recent end of the history.
    pub shallow: bool,
    /// Where the folder sits inside its repository: empty at the top.
    prefix: String,
}

/// Counters a reading thread shares with whoever is waiting for it.
#[derive(Default)]
pub struct Progress {
    /// Commits read so far.
    pub read: AtomicU64,
    /// Set to give the reading up.
    pub stop: AtomicBool,
}

/// One commit whose title was kept.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Commit {
    /// The first twelve characters of its id.
    pub hash: String,
    /// Seconds since 1970, for putting commits in order.
    pub time: i64,
    /// Days since 1970 in the committer's own timezone, for saying when.
    pub day: i64,
    pub title: String,
    /// How likely it is to mark new work. Higher is likelier.
    pub weight: f32,
    pub files: u32,
    /// Files it added.
    pub added: u32,
    /// The areas it changed, most-changed first, as indices into
    /// [`History::areas`] with the number of files.
    pub areas: Vec<(usize, u32)>,
}

/// A stretch of the history.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Period {
    /// Its first and last day with a commit.
    pub from: i64,
    pub to: i64,
    pub commits: u32,
    /// The titles kept, oldest first.
    pub picks: Vec<Commit>,
    /// Tags made in it: how many, the first and the last.
    pub tags: u32,
    pub tag_first: String,
    pub tag_last: String,
}

/// One part of today's code, and when it came to be.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Area {
    pub path: String,
    /// The first period by whose end it existed, where it is now.
    pub since: Option<usize>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct History {
    pub head: String,
    pub shallow: bool,
    pub commits: u64,
    pub authors: u32,
    /// The days of the first and the last commit.
    pub first: i64,
    pub last: i64,
    /// Commits in each of at most [`BARS`] equal spans of time from `first` to `last`.
    pub bars: Vec<u32>,
    pub periods: Vec<Period>,
    pub areas: Vec<Area>,
    /// How many commits had their files listed.
    pub closely: u32,
}

impl History {
    pub fn titles(&self) -> usize {
        self.periods.iter().map(|p| p.picks.len()).sum()
    }
}

// ---- dates ---------------------------------------------------------------------

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// The year, month and day of a count of days since 1970.
pub fn civil(day: i64) -> (i64, u32, u32) {
    let z = day + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// Days since 1970 of a year, month and day.
pub fn day_of(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = (i64::from(m) + 9) % 12;
    let doy = (153 * mp + 2) / 5 + i64::from(d) - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

/// "24 Dec 2026".
pub fn date(day: i64) -> String {
    let (y, m, d) = civil(day);
    format!("{d} {} {y}", MONTHS[m as usize - 1])
}

/// "Dec 2026".
pub fn month(day: i64) -> String {
    let (y, m, _) = civil(day);
    format!("{} {y}", MONTHS[m as usize - 1])
}

/// A stretch of days in as few words as say it: one day, days of a month,
/// months of a year, or years.
pub fn span(from: i64, to: i64) -> String {
    let ((y1, m1, d1), (y2, m2, d2)) = (civil(from), civil(to));
    if from >= to {
        date(from)
    } else if (y1, m1) == (y2, m2) {
        format!("{d1}\u{2013}{d2} {} {y1}", MONTHS[m1 as usize - 1])
    } else if to - from <= 45 {
        format!("{} \u{2013} {}", date(from), date(to))
    } else if y1 == y2 {
        format!("{}\u{2013}{} {y1}", MONTHS[m1 as usize - 1], MONTHS[m2 as usize - 1])
    } else if to - from > 3 * 366 {
        format!("{y1}\u{2013}{y2}")
    } else {
        format!("{} \u{2013} {}", month(from), month(to))
    }
}

/// How long a stretch of days is, roughly: "4 days", "7 months", "14 years".
pub fn length(days: i64) -> String {
    let plural = |n: i64, what: &str| if n == 1 { format!("1 {what}") } else { format!("{n} {what}s") };
    let days = days.max(1);
    if days < 60 {
        plural(days, "day")
    } else if days < 730 {
        plural((days as f64 / 30.44).round() as i64, "month")
    } else {
        plural((days as f64 / 365.25).round() as i64, "year")
    }
}

fn today() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64 / DAY).unwrap_or(i64::MAX / DAY)
}

// ---- git -----------------------------------------------------------------------

/// The `git` to run. An app started from the Finder has almost no `PATH`,
/// so the usual places are tried first. `RECON_GIT` names one outright.
pub fn git() -> Result<PathBuf> {
    if let Some(named) = std::env::var_os("RECON_GIT").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(named));
    }
    let mut places: Vec<PathBuf> = ["/usr/bin/git", "/opt/homebrew/bin/git", "/usr/local/bin/git"].iter().map(PathBuf::from).collect();
    if let Some(path) = std::env::var_os("PATH") {
        places.extend(std::env::split_paths(&path).map(|dir| dir.join("git")));
    }
    places.into_iter().find(|p| p.is_file()).ok_or_else(|| anyhow!("git was not found on this machine, so there is no history to read"))
}

/// A git command in `root` that reads and never waits: no prompt, no lock,
/// and nothing fetched for a clone that left objects behind.
fn command(git: &Path, root: &Path) -> Command {
    let mut cmd = Command::new(git);
    cmd.arg("-C").arg(root).args(["--no-optional-locks", "-c", "core.quotePath=false", "-c", "log.showSignature=false"]);
    cmd.env("GIT_TERMINAL_PROMPT", "0").env("GIT_NO_LAZY_FETCH", "1");
    cmd.stdin(Stdio::null()).stderr(Stdio::null());
    cmd
}

/// What a command printed, or None if it failed.
fn printed(cmd: &mut Command) -> Result<Option<String>> {
    let out = cmd.stdout(Stdio::piped()).output().context("could not run git")?;
    Ok(out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned()))
}

/// A child that does not outlive whoever started it.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Looks at how much history a folder has. None if it has none: it is not
/// in a git repository, or nothing has been committed.
pub fn probe(root: &Path) -> Result<Option<Probe>> {
    let git = git()?;
    let Some(said) = printed(command(&git, root).args(["rev-parse", "--is-shallow-repository", "--show-prefix", "HEAD"]))? else { return Ok(None) };
    let mut lines = said.lines();
    let shallow = lines.next() == Some("true");
    let prefix = lines.next().unwrap_or("").to_string();
    let Some(head) = lines.next().filter(|h| h.len() >= 40 && h.bytes().all(|b| b.is_ascii_hexdigit())) else { return Ok(None) };
    let mut count = command(&git, root);
    count.args(["rev-list", "--count", "--no-merges", "HEAD"]);
    if !prefix.is_empty() {
        count.args(["--", "."]);
    }
    let commits = printed(&mut count)?.and_then(|n| n.trim().parse().ok()).unwrap_or(0);
    if commits == 0 {
        return Ok(None);
    }
    Ok(Some(Probe { commits, head: head.to_string(), shallow, prefix }))
}

/// How many commits have been made since `old`, the head of an earlier
/// reading. None if the history no longer runs through that commit (it was
/// rewritten, or this is another branch) or the clone does not have it:
/// then the two cannot be told apart by counting.
pub fn since(root: &Path, probe: &Probe, old: &str) -> Result<Option<u64>> {
    if old.len() < 7 || !old.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Ok(None);
    }
    let git = git()?;
    let within = command(&git, root).args(["merge-base", "--is-ancestor", old, &probe.head]).stdout(Stdio::null()).status().context("could not run git")?;
    if !within.success() {
        return Ok(None);
    }
    let mut count = command(&git, root);
    count.args(["rev-list", "--count", "--no-merges"]).arg(format!("{old}..{}", probe.head));
    if !probe.prefix.is_empty() {
        count.args(["--", "."]);
    }
    Ok(printed(&mut count)?.and_then(|n| n.trim().parse().ok()))
}

// ---- scoring -------------------------------------------------------------------

/// How likely a commit's title is to mark new work, from its words alone.
/// A guess, and a cheap one: it decides which few commits are looked at
/// more closely, not what is said about them.
pub fn score(title: &str, author: &str) -> i32 {
    let low = title.trim().to_lowercase();
    let mut points = 0;
    // "feat(scope): add a thing" says what kind of change it is outright.
    let (kind, rest) = match low.split_once(':') {
        Some((head, rest)) if head.len() <= 24 && !head.contains(' ') => (head.split(['(', '!']).next().unwrap_or(""), rest.trim()),
        _ => ("", low.as_str()),
    };
    points += match kind {
        "feat" | "feature" => 4,
        "fix" | "bugfix" | "hotfix" => -3,
        "refactor" | "perf" => -2,
        "chore" | "docs" | "doc" | "style" | "test" | "tests" | "build" | "ci" | "revert" | "deps" => -4,
        _ => 0,
    };
    let first = rest.split(|c: char| !c.is_alphanumeric()).find(|w| !w.is_empty()).unwrap_or("");
    points += match first {
        "add" | "adds" | "added" | "adding" | "introduce" | "introduces" | "introduced" | "implement" | "implements" | "implemented" | "initial" | "create" | "creates"
        | "created" | "new" | "support" | "launch" | "ship" => 4,
        "rewrite" | "rewrote" | "redesign" | "migrate" | "port" | "replace" | "enable" | "allow" | "build" | "first" | "start" | "integrate" | "wire" | "make" => 2,
        "update" | "updates" | "updated" | "remove" | "removes" | "removed" | "delete" | "release" | "version" | "improve" => -1,
        "refactor" | "rename" | "move" | "clean" | "upgrade" | "simplify" => -2,
        "fix" | "fixes" | "fixed" | "fixing" | "bugfix" | "hotfix" | "typo" | "bump" | "wip" | "cleanup" | "tweak" | "tweaks" | "minor" | "nit" | "nits" | "chore" | "docs"
        | "doc" | "readme" | "changelog" | "test" | "tests" | "address" => -3,
        "merge" | "revert" | "format" | "fmt" | "lint" | "reformat" => -4,
        _ => 0,
    };
    if low.contains("initial commit") || low.contains("first commit") {
        points += 3;
    }
    if low.contains("typo") || low.contains("dependabot") || low.contains("dependenc") || low.contains("lockfile") || low.contains("merge branch") {
        points -= 3;
    }
    // Nothing but a version number.
    let bare = low.trim_start_matches(['v', ' ']);
    if bare.len() < 14 && bare.chars().next().is_some_and(|c| c.is_ascii_digit()) && bare.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | ' ')) {
        points -= 3;
    }
    points += match low.chars().count() {
        0..=9 => -2,
        30.. => 1,
        _ => 0,
    };
    if author.contains("[bot]") || author.contains("dependabot") || author.contains("renovate") {
        points -= 6;
    }
    points
}

fn clip(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= max { s.to_string() } else { format!("{}\u{2026}", s.chars().take(max).collect::<String>().trim_end()) }
}

// ---- reading -------------------------------------------------------------------

struct Cand {
    score: i32,
    time: i64,
    day: i64,
    hash: String,
    title: String,
}

#[derive(Default)]
struct Day {
    commits: u32,
    /// The newest commit of the day: the first one the log shows.
    newest: String,
    /// The titles that score best, at most [`PER_DAY`].
    top: Vec<Cand>,
}

/// Cuts the days that have commits into at most [`MAX_PERIODS`] stretches.
/// A stretch ends once it holds its share of the whole, where half of a
/// day's share is its commits and half is the time since the day before:
/// a busy month is not lumped in with a quiet decade, nor the reverse.
fn cut(days: &[(i64, u32)]) -> Vec<(usize, usize)> {
    let Some(&(first, _)) = days.first() else { return Vec::new() };
    let total: f64 = days.iter().map(|d| f64::from(d.1)).sum::<f64>().max(1.0);
    let length = (days[days.len() - 1].0 - first + 1) as f64;
    let share = 1.0 / MAX_PERIODS as f64;
    let mut out: Vec<(usize, usize)> = Vec::new();
    let (mut from, mut held, mut before) = (0, 0.0, first - 1);
    for (i, &(day, commits)) in days.iter().enumerate() {
        held += 0.5 * f64::from(commits) / total + 0.5 * (day - before) as f64 / length;
        before = day;
        if held >= share - 1e-9 {
            out.push((from, i));
            (from, held) = (i + 1, 0.0);
        }
    }
    if from < days.len() {
        // What is left over is too little to stand alone.
        let full = out.len() >= MAX_PERIODS || held < share / 2.0;
        match out.last_mut() {
            Some(last) if full => last.1 = days.len() - 1,
            _ => out.push((from, days.len() - 1)),
        }
    }
    out
}

/// The commits of one period that get a closer look: at most `per` times
/// [`CLOSER`] of them. The period is cut into `per` runs of equal length
/// and each run gives its best few, so that what is looked at is spread
/// through the period and not all from the week that scored best.
fn thin(mut cands: Vec<Cand>, per: usize) -> Vec<Cand> {
    cands.sort_by(|x, y| x.time.cmp(&y.time).then(x.hash.cmp(&y.hash)));
    if cands.len() <= per * CLOSER {
        return cands;
    }
    let len = cands.len();
    let mut out: Vec<Cand> = Vec::with_capacity(per * CLOSER);
    let mut rest = cands.into_iter();
    for run in 0..per {
        let mut of_run: Vec<Cand> = rest.by_ref().take((run + 1) * len / per - run * len / per).collect();
        of_run.sort_by(|x, y| y.score.cmp(&x.score).then(x.time.cmp(&y.time)).then(x.hash.cmp(&y.hash)));
        of_run.truncate(CLOSER);
        out.extend(of_run);
    }
    out
}

/// The `per` commits of a period whose titles are kept, oldest first. Half
/// are the heaviest of each of `per / 2` equal runs of the period, so no
/// stretch of it goes unsaid; the rest are the heaviest of what is left.
fn choose(mut picks: Vec<Commit>, per: usize) -> Vec<Commit> {
    let by_time = |x: &Commit, y: &Commit| x.time.cmp(&y.time).then(x.hash.cmp(&y.hash));
    picks.sort_by(by_time);
    if picks.len() <= per {
        return picks;
    }
    let (len, runs) = (picks.len(), (per / 2).max(1));
    let mut taken = vec![false; len];
    for run in 0..runs {
        let (from, to) = (run * len / runs, (run + 1) * len / runs);
        if let Some(best) = (from..to).max_by(|&a, &b| picks[a].weight.total_cmp(&picks[b].weight).then(b.cmp(&a))) {
            taken[best] = true;
        }
    }
    let mut rest: Vec<usize> = (0..len).filter(|&i| !taken[i]).collect();
    rest.sort_by(|&a, &b| picks[b].weight.total_cmp(&picks[a].weight).then(a.cmp(&b)));
    let room = per.saturating_sub(taken.iter().filter(|t| **t).count());
    for &i in rest.iter().take(room) {
        taken[i] = true;
    }
    picks.into_iter().zip(taken).filter(|(_, taken)| *taken).map(|(pick, _)| pick).collect()
}

/// Reads the history `probe` found, and when each of `areas` (paths under
/// `root`) first appeared in it. With no areas given, the folders at the
/// top of the repository stand in for them.
pub fn scan(root: &Path, probe: &Probe, areas: &[String], progress: &Progress) -> Result<History> {
    let git = git()?;
    let inside = !probe.prefix.is_empty();
    let top;
    let areas = if areas.is_empty() {
        top = top_folders(&git, root, &probe.head).unwrap_or_default();
        top.as_slice()
    } else {
        areas
    };

    // 1. Every commit's day, author and title.
    let mut log = command(&git, root);
    log.args(["log", "--no-merges", "--format=%H%x09%ct%x09%cs%x09%ae%x09%s", &probe.head]);
    if inside {
        log.args(["--", "."]);
    }
    let mut child = Running(log.stdout(Stdio::piped()).spawn().context("could not run git")?);
    let out = child.0.stdout.take().expect("piped stdout");
    let now = today();
    let mut days: BTreeMap<i64, Day> = BTreeMap::new();
    let mut authors: HashSet<u64> = HashSet::new();
    let mut commits: u64 = 0;
    for line in BufReader::with_capacity(1 << 16, out).split(b'\n') {
        let line = line?;
        let mut cells = line.splitn(5, |&b| b == b'\t');
        let (Some(hash), Some(time), Some(short), Some(author), Some(title)) = (cells.next(), cells.next(), cells.next(), cells.next(), cells.next()) else { continue };
        let (Ok(hash), Some(time)) = (std::str::from_utf8(hash), std::str::from_utf8(time).ok().and_then(|t| t.parse::<i64>().ok())) else { continue };
        commits += 1;
        if commits.is_multiple_of(1024) {
            progress.read.store(commits, Ordering::Relaxed);
            if progress.stop.load(Ordering::Relaxed) {
                bail!("reading the history was stopped");
            }
        }
        let author = String::from_utf8_lossy(author).to_lowercase();
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        author.hash(&mut hasher);
        authors.insert(hasher.finish());
        // The day as the committer's own clock had it; a git too old to say
        // so leaves the format's letters in place, and the day is UTC's.
        let mut ymd = std::str::from_utf8(short).unwrap_or("").split('-').map(|n| n.parse::<i64>().ok());
        let day = match (ymd.next().flatten(), ymd.next().flatten(), ymd.next().flatten()) {
            (Some(y), Some(m @ 1..=12), Some(d @ 1..=31)) => day_of(y, m as u32, d as u32),
            _ => time.div_euclid(DAY),
        };
        // A clock set wrong puts a commit before there were computers to
        // make it on, or after today.
        if day <= 0 {
            continue;
        }
        let day = day.min(now.saturating_add(1));
        let entry = days.entry(day).or_default();
        entry.commits += 1;
        if entry.newest.is_empty() {
            entry.newest = hash.to_string();
        }
        let title = String::from_utf8_lossy(title);
        let points = score(&title, &author);
        if entry.top.len() < PER_DAY {
            entry.top.push(Cand { score: points, time, day, hash: hash.to_string(), title: clip(&title, TITLE_CHARS) });
        } else if let Some(worst) = entry.top.iter_mut().min_by_key(|c| c.score)
            && points > worst.score
        {
            *worst = Cand { score: points, time, day, hash: hash.to_string(), title: clip(&title, TITLE_CHARS) };
        }
    }
    let status = child.0.wait()?;
    drop(child);
    progress.read.store(commits, Ordering::Relaxed);
    // Git can fail part of the way through, with some commits already
    // printed: what it gave is then not the history, and is not kept.
    if !status.success() {
        bail!("git could not read the history of {}", root.display());
    }
    if days.is_empty() {
        bail!("no commits with a date were found");
    }
    let (first, last) = (*days.keys().next().expect("not empty"), *days.keys().next_back().expect("not empty"));

    // The activity strip: equal spans of time, a day wide at the narrowest.
    let length = last - first + 1;
    let bars_n = (length as usize).min(BARS);
    let mut bars = vec![0u32; bars_n];
    for (&day, entry) in &days {
        let at = (((day - first) as u128 * bars_n as u128) / length as u128) as usize;
        bars[at.min(bars_n - 1)] += entry.commits;
    }

    // The periods, and for each the commits worth a closer look.
    let counts: Vec<(i64, u32)> = days.iter().map(|(&day, d)| (day, d.commits)).collect();
    let cuts = cut(&counts);
    let per = (TITLES / cuts.len().max(1)).clamp(PER_PERIOD.0, PER_PERIOD.1);
    let mut periods: Vec<Period> = Vec::with_capacity(cuts.len());
    let mut ends: Vec<String> = Vec::with_capacity(cuts.len());
    let mut close: Vec<Vec<Cand>> = Vec::with_capacity(cuts.len());
    for &(a, b) in &cuts {
        let (from, to) = (counts[a].0, counts[b].0);
        let mut cands: Vec<Cand> = Vec::new();
        let mut n = 0;
        for (_, day) in days.range_mut(from..=to) {
            n += day.commits;
            cands.append(&mut day.top);
        }
        close.push(thin(cands, per));
        ends.push(days[&to].newest.clone());
        periods.push(Period { from, to, commits: n, ..Period::default() });
    }
    // The last period ends where the history does.
    if let Some(end) = ends.last_mut() {
        *end = probe.head.clone();
    }

    // 2. The files of those commits.
    let wanted: Vec<&str> = close.iter().flatten().map(|c| c.hash.as_str()).collect();
    let listed = files_of(&git, root, inside, &wanted, areas).unwrap_or_default();
    let closely = listed.len() as u32;
    for (period, cands) in periods.iter_mut().zip(close) {
        let picks: Vec<Commit> = cands
            .into_iter()
            .map(|c| {
                let seen = listed.get(&c.hash);
                let (files, added, areas) = seen.cloned().unwrap_or_default();
                // A commit that brought new files weighs more, and a large one a little more.
                let mut weight = c.score as f32 + 0.4 * (1.0 + files as f32).ln();
                if added > 0 {
                    weight += 1.0 + (1.0 + added as f32).ln();
                }
                // Listed, and it changed nothing here: an empty commit, or one about another folder.
                if seen.is_none() && !listed.is_empty() {
                    weight -= 4.0;
                }
                Commit { hash: c.hash.chars().take(12).collect(), time: c.time, day: c.day, title: c.title, weight, files, added, areas }
            })
            .collect();
        period.picks = choose(picks, per);
    }

    // 3. When each part of today's code first appeared.
    let since = existed(&git, root, &probe.prefix, areas, &ends).unwrap_or_else(|_| vec![None; areas.len()]);
    let areas: Vec<Area> = areas.iter().zip(since).map(|(path, since)| Area { path: path.clone(), since }).collect();

    for (day, name) in tags(&git, root, &probe.head).unwrap_or_default() {
        let at = periods.iter().rposition(|p| p.from <= day).unwrap_or(0);
        let period = &mut periods[at];
        if period.tags == 0 {
            period.tag_first = name.clone();
        }
        period.tags += 1;
        period.tag_last = name;
    }

    Ok(History { head: probe.head.clone(), shallow: probe.shallow, commits, authors: authors.len() as u32, first, last, bars, periods, areas, closely })
}

/// What a commit changed: how many files, how many of them new, and which areas.
type Changed = (u32, u32, Vec<(usize, u32)>);

/// Where each area may have been before it was moved under another folder,
/// as a repository made into a monorepo moves everything: `apps/web/app`
/// was perhaps `web/app`, or `app`. Longest first, and only the names that
/// no other area could have had and none has today.
fn earlier(areas: &[String]) -> Vec<(String, usize)> {
    let mut seen: HashMap<&str, Option<usize>> = HashMap::new();
    for (a, area) in areas.iter().enumerate() {
        let mut rest = area.as_str();
        while let Some((_, tail)) = rest.split_once('/') {
            seen.entry(tail).and_modify(|was| *was = None).or_insert(Some(a));
            rest = tail;
        }
    }
    let mut out: Vec<(String, usize)> = seen.into_iter().filter(|(tail, _)| !tail.is_empty() && !areas.iter().any(|a| a == tail)).filter_map(|(tail, a)| Some((tail.to_string(), a?))).collect();
    out.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then_with(|| a.0.cmp(&b.0)));
    out
}

/// Whether a path is a folder or something inside it.
fn under(path: &str, folder: &str) -> bool {
    path.strip_prefix(folder).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Lists the files each of `commits` changed, without their contents.
fn files_of(git: &Path, root: &Path, inside: bool, commits: &[&str], areas: &[String]) -> Result<HashMap<String, Changed>> {
    let mut out: HashMap<String, Changed> = HashMap::new();
    if commits.is_empty() {
        return Ok(out);
    }
    let mut cmd = command(git, root);
    // With -z nothing is quoted, whatever is in a path: the commit, then a
    // status and a path for each file, each ended by a NUL.
    cmd.args(["diff-tree", "--stdin", "-r", "--root", "--no-renames", "--name-status", "-z"]);
    if inside {
        cmd.arg("--relative");
    }
    let mut child = Running(cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?);
    let mut stdin = child.0.stdin.take().expect("piped stdin");
    let asked: String = commits.iter().map(|c| format!("{c}\n")).collect();
    // Written from another thread: git answers as it reads, and neither side may wait on the other.
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(asked.as_bytes());
    });
    // The longest path wins, so `src/ui` is not counted as `src`.
    let mut by_length: Vec<usize> = (0..areas.len()).collect();
    by_length.sort_by_key(|&i| std::cmp::Reverse(areas[i].len()));
    // A path that is in no area as they are today may be in one as it was before a move.
    let moved = earlier(areas);
    let area_of = |path: &str| by_length.iter().copied().find(|&i| under(path, &areas[i])).or_else(|| moved.iter().find(|(was, _)| under(path, was)).map(|m| m.1));
    let mut current: Option<(String, u32, u32, HashMap<usize, u32>)> = None;
    let close = |current: &mut Option<(String, u32, u32, HashMap<usize, u32>)>, out: &mut HashMap<String, Changed>| {
        if let Some((hash, files, added, touched)) = current.take() {
            let mut touched: Vec<(usize, u32)> = touched.into_iter().collect();
            touched.sort_by_key(|t| (std::cmp::Reverse(t.1), t.0));
            touched.truncate(3);
            out.insert(hash, (files, added, touched));
        }
    };
    let mut cells = BufReader::new(child.0.stdout.take().expect("piped stdout")).split(0u8);
    while let Some(cell) = cells.next() {
        let cell = cell?;
        // Between commits git may put a line break before the next one's name.
        let cell = String::from_utf8_lossy(&cell);
        let cell = cell.trim_start_matches('\n');
        if cell.len() >= 40 && cell.bytes().all(|b| b.is_ascii_hexdigit()) {
            close(&mut current, &mut out);
            current = Some((cell.to_string(), 0, 0, HashMap::new()));
            continue;
        }
        // Anything else is a file's status, and its path is the next cell
        // whatever that path looks like.
        let Some(path) = cells.next() else { break };
        let path = path?;
        if let Some((_, files, added, touched)) = &mut current {
            *files += 1;
            if cell.starts_with('A') {
                *added += 1;
            }
            if let Some(area) = area_of(&String::from_utf8_lossy(&path)) {
                *touched.entry(area).or_default() += 1;
            }
        }
    }
    close(&mut current, &mut out);
    let _ = writer.join();
    Ok(out)
}

/// For each area, the first of `ends` (a commit at the end of each period)
/// in which it exists, where it is today or where it may have been before
/// a move.
fn existed(git: &Path, root: &Path, prefix: &str, areas: &[String], ends: &[String]) -> Result<Vec<Option<usize>>> {
    let mut out = vec![None; areas.len()];
    if areas.is_empty() || ends.is_empty() {
        return Ok(out);
    }
    let mut cmd = command(git, root);
    cmd.args(["cat-file", "--batch-check"]);
    let mut child = Running(cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?);
    let mut stdin = child.0.stdin.take().expect("piped stdin");
    let mut asked = String::new();
    let mut order: Vec<(usize, usize)> = Vec::new();
    let moved = earlier(areas);
    let places = areas.iter().enumerate().map(|(a, area)| (a, area.as_str())).chain(moved.iter().map(|(was, a)| (*a, was.as_str())));
    for (a, place) in places.filter(|(_, place)| !place.contains('\n')) {
        for (p, end) in ends.iter().enumerate() {
            asked.push_str(&format!("{end}:{prefix}{place}\n"));
            order.push((a, p));
        }
    }
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(asked.as_bytes());
    });
    let lines = BufReader::new(child.0.stdout.take().expect("piped stdout")).lines();
    for (line, &(a, p)) in lines.map_while(|l| l.ok()).zip(&order) {
        if !line.ends_with(" missing") && out[a].is_none_or(|was: usize| p < was) {
            out[a] = Some(p);
        }
    }
    let _ = writer.join();
    Ok(out)
}

/// The folders at the top of the tree, for a repository the index has no parts of.
fn top_folders(git: &Path, root: &Path, head: &str) -> Result<Vec<String>> {
    let said = printed(command(git, root).args(["ls-tree", "-d", "--name-only", head]))?.unwrap_or_default();
    Ok(said.lines().filter(|name| !name.starts_with('.') && !name.starts_with('"')).take(24).map(str::to_string).collect())
}

/// The repository's tags, oldest first, with the day each was made.
fn tags(git: &Path, root: &Path, head: &str) -> Result<Vec<(i64, String)>> {
    // Only the tags on this history: one on a branch that was never merged is of another.
    let said = printed(command(git, root).args(["for-each-ref", "--sort=creatordate", "--format=%(creatordate:short)%09%(refname:short)", "--merged", head, "refs/tags"]))?.unwrap_or_default();
    Ok(said
        .lines()
        .take(20_000)
        .filter_map(|line| {
            let (when, name) = line.split_once('\t')?;
            let mut ymd = when.split('-').map(|n| n.parse::<i64>().ok());
            let (y, m, d) = (ymd.next()??, ymd.next()??, ymd.next()??);
            ((1..=12).contains(&m) && (1..=31).contains(&d)).then(|| (day_of(y, m as u32, d as u32), name.to_string()))
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_area_is_looked_for_where_it_was_before_a_move() {
        let areas: Vec<String> = ["apps/web/app", "apps/web/server", "apps/docs/src", "packages/ui/src", "server"].iter().map(|a| a.to_string()).collect();
        let was = earlier(&areas);
        // Longest first. `src` could have been either of two, and `server` is an area today.
        assert_eq!(was, vec![("web/server".to_string(), 1), ("docs/src".to_string(), 2), ("web/app".to_string(), 0), ("ui/src".to_string(), 3), ("app".to_string(), 0)]);
        assert!(under("app/routes/index.ts", "app") && under("app", "app") && !under("application/x", "app"));
    }

    #[test]
    fn days_and_dates_go_both_ways() {
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(day_of(1970, 1, 1), 0);
        for (y, m, d) in [(2026, 12, 24), (2000, 2, 29), (1999, 12, 31), (2024, 3, 1), (1985, 7, 4)] {
            assert_eq!(civil(day_of(y, m, d)), (y, m, d));
        }
        assert_eq!(day_of(2026, 12, 27) - day_of(2026, 12, 24), 3);
        assert_eq!(date(day_of(2026, 12, 24)), "24 Dec 2026");
        assert_eq!(month(day_of(2021, 3, 9)), "Mar 2021");
    }

    #[test]
    fn a_stretch_of_days_is_said_briefly() {
        let d = day_of;
        assert_eq!(span(d(2026, 12, 24), d(2026, 12, 24)), "24 Dec 2026");
        assert_eq!(span(d(2026, 12, 24), d(2026, 12, 27)), "24\u{2013}27 Dec 2026");
        assert_eq!(span(d(2026, 12, 24), d(2027, 1, 3)), "24 Dec 2026 \u{2013} 3 Jan 2027");
        assert_eq!(span(d(2021, 3, 1), d(2021, 8, 20)), "Mar\u{2013}Aug 2021");
        assert_eq!(span(d(2020, 11, 1), d(2021, 2, 20)), "Nov 2020 \u{2013} Feb 2021");
        assert_eq!(span(d(2012, 5, 1), d(2019, 2, 20)), "2012\u{2013}2019");
        assert_eq!((length(1), length(4), length(200), length(5200)), ("1 day".into(), "4 days".into(), "7 months".into(), "14 years".into()));
    }

    #[test]
    fn new_work_scores_above_upkeep() {
        let s = |title: &str| score(title, "dev@example.com");
        assert!(s("Add AI chat over the code graph, with a context broker") > s("Tidy the chat panel"));
        assert!(s("Tidy the chat panel") > s("Fix typo in the README"));
        assert!(s("feat(search): fuzzy matching for symbol names") > s("refactor(search): split the matcher"));
        assert!(s("Initial commit") > s("wip"));
        assert!(s("Introduce the plugin system") > s("v1.4.2"));
        assert!(s("Implement incremental indexing") > s("chore: bump tree-sitter to 0.27"));
        // The same title from a bot is upkeep.
        assert!(score("Add lodash 4.17.21", "dependabot[bot]@users.noreply.github.com") < s("Tidy the chat panel"));
    }

    #[test]
    fn the_titles_kept_are_spread_through_a_period() {
        // Forty commits, the heaviest all in the first week.
        let picks: Vec<Commit> = (0..40).map(|n| Commit { hash: format!("{n:012x}"), time: n, weight: if n < 8 { 9.0 } else { 1.0 + (n % 3) as f32 }, ..Commit::default() }).collect();
        let kept: Vec<i64> = choose(picks, 6).iter().map(|c| c.time).collect();
        assert_eq!(kept.len(), 6);
        assert!(kept.windows(2).all(|w| w[0] < w[1]), "{kept:?}");
        // One from each third of the period, and the heaviest of the rest.
        assert!(kept.iter().any(|&t| (13..26).contains(&t)) && kept.iter().any(|&t| t >= 26), "{kept:?}");
        assert_eq!(kept.iter().filter(|&&t| t < 8).count(), 4, "{kept:?}");
        // Few enough are all kept.
        assert_eq!(choose((0..3).map(|n| Commit { time: 9 - n, ..Commit::default() }).collect(), 6).iter().map(|c| c.time).collect::<Vec<_>>(), [7, 8, 9]);

        let cand = |n: i64| Cand { score: if n % 10 == 0 { 5 } else { 0 }, time: n, day: 0, hash: format!("{n:04}"), title: String::new() };
        let thinned = thin((0..400).map(cand).collect(), 5);
        assert_eq!(thinned.len(), 5 * CLOSER);
        // Each fifth of the period gave its best four.
        for run in 0..5 {
            let of_run: Vec<&Cand> = thinned.iter().filter(|c| (c.time / 80) as usize == run).collect();
            assert_eq!((of_run.len(), of_run.iter().filter(|c| c.score == 5).count()), (CLOSER, CLOSER));
        }
    }

    #[test]
    fn periods_follow_both_time_and_work() {
        // One commit a day for three days: each day stands alone.
        assert_eq!(cut(&[(10, 2), (12, 5), (13, 2)]), [(0, 0), (1, 1), (2, 2)]);
        // A burst after a long quiet stretch is not lumped in with it.
        let mut days: Vec<(i64, u32)> = (0..40).map(|i| (i * 90, 1)).collect();
        days.extend((0..30).map(|i| (3600 + i, 40)));
        let cuts = cut(&days);
        assert!(cuts.len() <= MAX_PERIODS && cuts.len() >= MAX_PERIODS - 2, "{cuts:?}");
        assert_eq!((cuts[0].0, cuts[cuts.len() - 1].1), (0, days.len() - 1));
        assert!(cuts.windows(2).all(|w| w[0].1 + 1 == w[1].0), "{cuts:?}");
        // The quiet years get periods of their own, and so does the burst.
        assert!(cuts.iter().filter(|c| c.1 < 40).count() >= 4, "{cuts:?}");
        assert!(cuts.iter().filter(|c| c.0 >= 40).count() >= 4, "{cuts:?}");
        assert!(cut(&[]).is_empty());
        assert_eq!(cut(&[(5, 1)]), [(0, 0)]);
    }
}
