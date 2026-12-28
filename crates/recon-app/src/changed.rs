//! What has changed, made ready for the rail, the map and the drawer.
//!
//! The comparison itself is `recon_core::changes`. This is the part that
//! knows what to compare with: the reader's last visit, the last commit, or
//! where the branch began. It also keeps the record of a visit beside the
//! index. Nothing here is written into the repository.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::time::{SystemTime, UNIX_EPOCH};

use recon_core::changes::{self, Changes, Status, Visit};
use recon_core::store::Store;
use serde_json::{Value, json};

/// How long away makes the next look a new visit.
pub const AWAY: u64 = 30 * 60;
/// How many changed files are opened out on the map at once.
pub const MOST_SHOWN: usize = 24;

/// What the code is compared with.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Since {
    Visit,
    Commit,
    Branch,
}

impl Since {
    /// As the section's heading says it.
    pub fn short(self) -> &'static str {
        match self {
            Since::Visit => "since your last visit",
            Since::Commit => "not yet committed",
            Since::Branch => "on this branch",
        }
    }
}

/// The record of visits, kept beside the index.
#[derive(Default, Clone, PartialEq, Debug)]
pub struct Seen {
    /// What "your last visit" means for as long as this visit lasts.
    pub seen: Option<Visit>,
    /// The repository as it was when last looked at. It becomes `seen` once
    /// the reader has been away.
    pub latest: Option<Visit>,
}

pub fn path_for(db: &Path) -> PathBuf {
    db.with_extension("seen.json")
}

/// Where a visit keeps the files that were being edited.
pub fn keep_for(db: &Path) -> PathBuf {
    db.with_extension("seen")
}

fn clock() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

impl Seen {
    pub fn load(path: &Path) -> Seen {
        let Some(v) = std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()) else { return Seen::default() };
        Seen { seen: Visit::from_json(&v["seen"]), latest: Visit::from_json(&v["latest"]) }
    }

    pub fn store(&self, path: &Path) -> std::io::Result<()> {
        let visit = |v: &Option<Visit>| v.as_ref().map(Visit::to_json).unwrap_or(Value::Null);
        std::fs::write(path, json!({ "version": 1, "seen": visit(&self.seen), "latest": visit(&self.latest) }).to_string())
    }

    /// Writes the record beside the index, and lets go of the kept files
    /// that neither visit refers to any longer.
    pub fn save(&self, db: &Path) {
        let _ = self.store(&path_for(db));
        let visits: Vec<&Visit> = self.seen.iter().chain(&self.latest).collect();
        changes::prune(&keep_for(db), &visits);
    }

    /// The reader is back. If they were away long enough, what they last
    /// looked at is now what things are compared with. True if it is.
    pub fn back(&mut self, away: u64) -> bool {
        match &self.latest {
            Some(latest) if clock().saturating_sub(latest.at) >= away && self.seen.as_ref() != Some(latest) => {
                self.seen = Some(latest.clone());
                true
            }
            _ => false,
        }
    }
}

/// One comparison, ready to show.
#[derive(Debug)]
pub struct Loaded {
    pub since: Since,
    /// The comparisons there are to choose between.
    pub choices: Vec<Since>,
    pub changes: Changes,
    /// What it is compared with, said in full: "Since your last visit, 3 days ago".
    pub against: String,
    /// The same in the few words the rail has room for.
    pub said: String,
    /// The same for a model, in words that stay the same while the change does.
    pub named: String,
    /// The files in the order they are listed: code before the rest, tests
    /// after other code, the most changed first.
    pub order: Vec<usize>,
    /// The entry points that run the change, in the order they are listed:
    /// those whose way there is known before those matched by name.
    pub ran: Vec<usize>,
}

impl Loaded {
    pub fn file(&self, path: &str) -> Option<&changes::FileChange> {
        self.changes.files.iter().find(|f| f.path == path)
    }

    /// A line for the top of the section.
    pub fn summary(&self) -> String {
        let (new, changed, removed) = self.changes.counts();
        let mut said: Vec<String> = Vec::new();
        for (n, word) in [(new, "new"), (changed, "changed"), (removed, "removed")] {
            if n > 0 {
                said.push(format!("{n} {word}"));
            }
        }
        if said.is_empty() { "No function or type is different.".to_string() } else { format!("{} functions and types", said.join(", ")) }
    }
}

/// How long ago, in a couple of words.
pub fn ago(at: u64) -> String {
    let secs = clock().saturating_sub(at);
    let say = |n: u64, unit: &str| if n == 1 { format!("1 {unit} ago") } else { format!("{n} {unit}s ago") };
    match secs {
        0..=89 => "a moment ago".to_string(),
        90..=5399 => say(secs.div_ceil(60), "minute"),
        5400..=129_599 => say((secs + 1800) / 3600, "hour"),
        _ => say((secs + 43_200) / 86_400, "day"),
    }
}

/// Works out one comparison. With nothing asked for, the first that has
/// anything in it. None where there is no git repository to compare with.
pub fn load(root: &Path, db: &Path, seen: Option<&Visit>, want: Option<Since>) -> Option<Loaded> {
    changes::head(root)?;
    let store = Store::open_reader(db).ok();
    let branch = changes::branch_point(root);
    let run = |since: Since| -> Option<Changes> {
        match since {
            Since::Visit => seen?.since(root, store.as_ref(), Some(&keep_for(db))).ok(),
            Since::Commit => changes::compare(root, store.as_ref(), "HEAD").ok(),
            Since::Branch => changes::compare(root, store.as_ref(), branch.as_deref()?).ok(),
        }
    };
    let mut choices = vec![Since::Commit];
    if seen.is_some() {
        choices.insert(0, Since::Visit);
    }
    if branch.is_some() {
        choices.push(Since::Branch);
    }
    let mut found: Option<(Since, Changes)> = None;
    match want.filter(|w| choices.contains(w)) {
        Some(w) => found = run(w).map(|c| (w, c)),
        None => {
            for &choice in &choices {
                let Some(changes) = run(choice) else { continue };
                let any = !changes.files.is_empty();
                if any || found.is_none() {
                    found = Some((choice, changes));
                }
                if any {
                    break;
                }
            }
        }
    }
    let (since, changes) = found?;
    let (against, said, named) = match since {
        Since::Visit => {
            let when = seen.map(|v| ago(v.at)).unwrap_or_default();
            // What the model is told has no time in it: the same change asked
            // about an hour later is the same question, and its answer is kept.
            (format!("Since your last visit, {when}"), format!("You last looked {when}"), "the reader's last visit".to_string())
        }
        Since::Commit => {
            let commit = changes::describe(root, &changes.base);
            ("Since the last commit".to_string(), "Against the last commit".to_string(), format!("the last commit, \"{commit}\""))
        }
        Since::Branch => {
            let commit = changes::describe(root, &changes.base);
            ("Since this branch began".to_string(), "Against where the branch began".to_string(), format!("where this branch began, \"{commit}\""))
        }
    };
    let mut order: Vec<usize> = (0..changes.files.len()).collect();
    order.sort_by_key(|&i| {
        let f = &changes.files[i];
        (!f.code, recon_core::index::is_test_path(&f.path), std::cmp::Reverse(f.syms.len() as u32 * 1000 + f.added + f.removed), f.path.clone())
    });
    let mut ran: Vec<usize> = (0..changes.affected.len()).collect();
    ran.sort_by_key(|&i| (changes.affected[i].guess, i));
    Some(Loaded { since, choices, changes, against, said, named, order, ran })
}

/// What a run in the background comes back with.
pub struct Ready {
    pub loaded: Option<Loaded>,
    /// The repository as it is now, for the record of this visit.
    pub now: Option<Visit>,
    /// Which request this answers: a later one makes it stale.
    pub turn: u64,
}

/// Works a comparison out on another thread. Git is asked several things
/// and files are read twice over, which is too long to hold a frame for.
pub fn start(root: PathBuf, db: PathBuf, seen: Option<Visit>, want: Option<Since>, turn: u64) -> Receiver<Ready> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let loaded = load(&root, &db, seen.as_ref(), want);
        let now = Visit::now(&root, Some(&keep_for(&db)));
        let _ = tx.send(Ready { loaded, now, turn });
    });
    rx
}

/// The colour a status is marked with.
pub fn tint(status: Status) -> u32 {
    match status {
        Status::Added => crate::theme::NEW,
        Status::Changed => crate::theme::CHANGED,
        Status::Removed => crate::theme::GONE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn visit(head: &str, at: u64) -> Visit {
        Visit { head: head.into(), at, dirty: Vec::new() }
    }

    #[test]
    fn a_visit_is_new_only_after_time_away() {
        let mut seen = Seen { seen: Some(visit("a", 10)), latest: Some(visit("b", clock())) };
        assert!(!seen.back(AWAY), "looked at a moment ago: still the same visit");
        assert_eq!(seen.seen.as_ref().map(|v| v.head.as_str()), Some("a"));
        seen.latest = Some(visit("b", clock() - AWAY - 1));
        assert!(seen.back(AWAY));
        assert_eq!(seen.seen.as_ref().map(|v| v.head.as_str()), Some("b"));
        assert!(!seen.back(AWAY), "nothing newer to move to");
    }

    #[test]
    fn the_record_survives_being_written_down() {
        let dir = std::env::temp_dir().join(format!("recon-seen-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("x.seen.json");
        let seen = Seen { seen: Some(visit("a", 10)), latest: None };
        seen.store(&path).unwrap();
        assert_eq!(Seen::load(&path), seen);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn time_is_said_roughly() {
        assert_eq!(ago(clock()), "a moment ago");
        assert_eq!(ago(clock() - 300), "5 minutes ago");
        assert_eq!(ago(clock() - 7200), "2 hours ago");
        assert_eq!(ago(clock() - 3 * 86_400), "3 days ago");
    }
}
