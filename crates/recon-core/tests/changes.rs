//! What changed, end to end: a small git repository in a temp folder, a
//! commit, some edits, and what the comparison says of them.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use recon_core::changes::{self, Changes, Status, Visit};
use recon_core::index::{self, IndexOptions};
use recon_core::store::Store;

struct Repo {
    /// Holds the repository, and beside it the index and what visits keep.
    base: PathBuf,
    root: PathBuf,
}

fn git(root: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com", "-c", "commit.gpgsign=false", "-c", "init.defaultBranch=main"])
        .args(args)
        .output()
        .expect("git is needed for these tests");
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

fn build(name: &str, files: &[(&str, &str)]) -> Repo {
    let base = std::env::temp_dir().join(format!("recon-changes-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let root = base.join("repo");
    fs::create_dir_all(&root).unwrap();
    let repo = Repo { base, root };
    git(&repo.root, &["init", "-q"]);
    for (path, body) in files {
        repo.write(path, body);
    }
    repo.commit("First");
    repo
}

impl Repo {
    fn write(&self, path: &str, body: &str) {
        let full = self.root.join(path);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, body).unwrap();
    }

    fn commit(&self, message: &str) {
        git(&self.root, &["add", "-A"]);
        git(&self.root, &["commit", "-q", "-m", message]);
    }

    fn keep(&self) -> PathBuf {
        self.base.join("keep")
    }

    /// Indexes the files as they are now.
    fn index(&self) -> Store {
        let db = self.base.join("index.db");
        index::index(&self.root, &db, &IndexOptions { threads: 2, ..Default::default() }).unwrap();
        Store::open(&db).unwrap()
    }
}

impl Drop for Repo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

/// Each file with what is said of its symbols: `path status: new a, changed b`.
fn said(changes: &Changes) -> Vec<String> {
    changes
        .files
        .iter()
        .map(|f| {
            let syms: Vec<String> = f.syms.iter().map(|s| format!("{} {}", s.status.label(), s.name)).collect();
            format!("{} {}{}: {}", f.path, f.status.label(), if f.rough { " (rough)" } else { "" }, syms.join(", "))
        })
        .collect()
}

const SHOP: &str = "def open_shop():\n    return 1\n\n\ndef close_shop():\n    return 2\n\n\ndef count():\n    return 3\n";

#[test]
fn a_change_is_told_by_function() {
    let repo = build("functions", &[("shop.py", SHOP), ("old.py", "def gone():\n    return 0\n"), ("notes.md", "Notes.\n"), ("lib/util.ts", "export function pad(s: string) {\n  return s;\n}\n")]);
    // One function changed, one removed, one added; a file removed, one
    // added and never told to git, one moved, and one that is not code.
    repo.write("shop.py", "def open_shop():\n    return 10\n\n\ndef count():\n    return 3\n\n\ndef audit():\n    return 4\n");
    fs::remove_file(repo.root.join("old.py")).unwrap();
    repo.write("fresh.py", "class Till:\n    def ring(self):\n        return 5\n");
    fs::rename(repo.root.join("lib/util.ts"), repo.root.join("lib/text.ts")).unwrap();
    git(&repo.root, &["add", "-A", "lib"]);
    repo.write("notes.md", "Notes.\nMore.\n");

    let found = changes::compare(&repo.root, None, "HEAD").unwrap();
    assert_eq!(
        said(&found),
        [
            "fresh.py new: new Till",
            "lib/text.ts changed: ",
            "notes.md changed: ",
            "old.py removed: removed gone",
            "shop.py changed: changed open_shop, new audit, removed close_shop",
        ]
    );
    let file = |path: &str| found.files.iter().find(|f| f.path == path).unwrap();
    assert_eq!(file("lib/text.ts").was.as_deref(), Some("lib/util.ts"));
    assert!(!file("notes.md").code);
    assert_eq!((file("fresh.py").added, file("fresh.py").hunks.clone()), (4, vec![(1, 4)]), "a file git has never seen is new from top to bottom");
    assert_eq!(found.counts(), (2, 1, 2));
    // The changed lines as the file is now: the body of open_shop, and audit.
    let hunks = &file("shop.py").hunks;
    assert!(hunks.iter().any(|(a, b)| *a <= 2 && *b >= 2), "{hunks:?}");
    assert!(hunks.iter().any(|(a, b)| *a <= 9 && *b >= 10), "{hunks:?}");
    assert!(!hunks.iter().any(|(a, b)| *a <= 6 && *b >= 5), "count did not change: {hunks:?}");
}

#[test]
fn the_index_says_what_the_changed_lines_reach() {
    let repo = build(
        "reach",
        &[
            ("requirements.txt", "fastapi\nrequests\n"),
            ("app/__init__.py", ""),
            (
                "app/main.py",
                "from fastapi import FastAPI\n\napp = FastAPI()\n\n\n@app.get(\"/items\")\ndef items():\n    return load()\n\n\ndef load():\n    return []\n",
            ),
        ],
    );
    repo.write(
        "app/main.py",
        "import requests\nfrom fastapi import FastAPI\n\napp = FastAPI()\n\n\n@app.get(\"/items\")\ndef items():\n    return load()\n\n\ndef load():\n    tell(\"read\")\n    return []\n\n\ndef tell(what):\n    requests.post(\"https://audit.example.com\", json={\"what\": what})\n\n\n@app.get(\"/health\")\ndef health():\n    return {\"ok\": True}\n",
    );
    let store = repo.index();
    let found = changes::compare(&repo.root, Some(&store), "HEAD").unwrap();
    let syms = &found.files.iter().find(|f| f.path == "app/main.py").unwrap().syms;
    let sym = |name: &str| syms.iter().find(|s| s.name == name).unwrap_or_else(|| panic!("{name} is not listed: {:?}", syms.iter().map(|s| &s.name).collect::<Vec<_>>()));
    assert_eq!(sym("load").status, Status::Changed);
    assert_eq!(sym("load").calls, ["tell"], "the call on the changed line, and not the ones it had before");
    assert!(sym("load").sym.is_some());
    assert_eq!(sym("tell").status, Status::Added);
    assert_eq!(sym("tell").reaches.iter().map(|(kind, lib, _)| format!("{} {lib}", kind.label())).collect::<Vec<_>>(), ["network requests"]);
    // The route whose function is new is part of the change. The one that
    // was there before is not, though its file changed.
    assert_eq!(found.routes, ["GET /health"]);
    assert!(syms.iter().all(|s| s.name != "items"), "items is as it was");
    // Written out for a model, it stays within what it is allowed.
    let digest = changes::digest(&found, 400);
    assert!(digest.contains("new     fn tell") && digest.contains("network (requests)"), "{digest}");
    assert!(recon_core::query::approx_tokens(&digest) <= 400, "{digest}");
}

const ROUTES: &str = "from fastapi import FastAPI

app = FastAPI()


@app.get(\"/items\")
def items():
    return load()


@app.get(\"/orders\")
def orders():
    return price(load())


@app.get(\"/health\")
def health():
    return {\"ok\": True}


def load():
    return rows()


def rows():
    return []


def price(found):
    return len(found)
";

#[test]
fn the_entry_points_that_run_a_change_are_named() {
    let repo = build("affected", &[("requirements.txt", "fastapi\n"), ("app/__init__.py", ""), ("app/main.py", ROUTES)]);
    repo.write("app/main.py", &ROUTES.replace("return []", "return [1]").replace("return len(found)", "return len(found) * 2"));
    let store = repo.index();
    let found = changes::compare(&repo.root, Some(&store), "HEAD").unwrap();
    let said: Vec<String> = found.affected.iter().map(|a| a.line_of()).collect();
    // Each by its nearest changed function: orders reaches rows as well, a call further on.
    assert_eq!(said, ["GET /items: items > load > rows (changed)", "GET /orders: orders > price (changed)"], "health runs none of it");
    assert_eq!(found.affected_said(), "2 of 3 routes");
    // The way there is one that can be played: each step knows the line it was called on.
    let items = &found.affected[0];
    assert_eq!(items.hops.iter().map(|h| h.via_line).collect::<Vec<_>>(), [0, 8, 22]);
    assert!(items.hops.iter().all(|h| h.sym.is_some() && h.path == "app/main.py"));
    assert!(found.routes.is_empty(), "no route is itself new or different");
    let text = changes::text(&found, 5);
    assert!(text.contains("run the changed code: 2 of 3 routes\n  GET /orders: orders > price (changed)\n  GET /items"), "nearest first: {text}");

    // A new function that nothing calls is run from nowhere.
    repo.write("app/main.py", &format!("{ROUTES}\n\ndef spare():\n    return 0\n"));
    let store = repo.index();
    let found = changes::compare(&repo.root, Some(&store), "HEAD").unwrap();
    assert!(found.affected.is_empty() && found.affected_said().is_empty(), "{:?}", found.affected);
    assert!(!changes::text(&found, 5).contains("run the changed code"));

    // Without an index there is nothing to walk.
    assert!(changes::compare(&repo.root, None, "HEAD").unwrap().affected.is_empty());
}

#[test]
fn a_visit_is_compared_with_what_it_kept() {
    let repo = build("visit", &[("shop.py", SHOP), ("till.py", "def ring():\n    return 5\n")]);
    // Work in progress when the reader last looked: open_shop was changed.
    repo.write("shop.py", &SHOP.replace("return 1", "return 10"));
    repo.write("till.py", "def ring():\n    return 50\n");
    let visit = Visit::now(&repo.root, Some(&repo.keep())).unwrap();
    assert_eq!(visit.dirty.len(), 2);

    // Nothing has changed since, although two files differ from the commit.
    assert!(visit.since(&repo.root, None, Some(&repo.keep())).unwrap().files.is_empty());

    // The work goes on in one of them: count changes, and a function is added.
    repo.write("shop.py", &format!("{}\n\ndef audit():\n    return 4\n", SHOP.replace("return 1", "return 10").replace("return 3", "return 30")));
    let found = visit.since(&repo.root, None, Some(&repo.keep())).unwrap();
    assert_eq!(said(&found), ["shop.py changed: changed count, new audit"], "open_shop was already as it is");
    let file = &found.files[0];
    assert_eq!((file.added, file.removed), (5, 1));
    assert!(!file.hunks.iter().any(|(a, b)| *a <= 2 && *b >= 1), "the lines of open_shop are not marked: {:?}", file.hunks);
    assert!(file.hunks.iter().any(|(a, b)| *a <= 10 && *b >= 10), "{:?}", file.hunks);

    // With nothing kept, the commit is the nearest thing known, and it says so.
    let rough = visit.since(&repo.root, None, None).unwrap();
    assert_eq!(said(&rough), ["shop.py changed (rough): changed open_shop, changed count, new audit"]);
}

#[test]
fn putting_a_file_back_is_a_change_since_the_visit() {
    let repo = build("back", &[("shop.py", SHOP)]);
    repo.write("shop.py", &SHOP.replace("return 2", "return 20"));
    repo.write("draft.py", "def idea():\n    return 0\n");
    let visit = Visit::now(&repo.root, Some(&repo.keep())).unwrap();
    // The edit is undone and the draft thrown away: git now sees no difference at all.
    repo.write("shop.py", SHOP);
    fs::remove_file(repo.root.join("draft.py")).unwrap();
    assert!(changes::compare(&repo.root, None, "HEAD").unwrap().files.is_empty());
    let found = visit.since(&repo.root, None, Some(&repo.keep())).unwrap();
    assert_eq!(said(&found), ["draft.py removed: removed idea", "shop.py changed: changed close_shop"]);
}

#[test]
fn commits_made_since_the_visit_are_part_of_it() {
    let repo = build("commits", &[("shop.py", SHOP)]);
    let visit = Visit::now(&repo.root, Some(&repo.keep())).unwrap();
    repo.write("shop.py", &SHOP.replace("return 3", "return 33"));
    repo.commit("Count differently");
    repo.write("till.py", "def ring():\n    return 5\n");
    let found = visit.since(&repo.root, None, Some(&repo.keep())).unwrap();
    assert_eq!(said(&found), ["shop.py changed: changed count", "till.py new: new ring"]);
    assert_eq!(found.commits, ["Count differently"]);
    // Against the last commit alone, only what is not yet committed.
    assert_eq!(said(&changes::compare(&repo.root, None, "HEAD").unwrap()), ["till.py new: new ring"]);
    // A visit written down and read back is the same visit.
    assert_eq!(Visit::from_json(&visit.to_json()), Some(visit));
}

#[test]
fn what_no_visit_refers_to_is_let_go() {
    let repo = build("prune", &[("shop.py", SHOP)]);
    repo.write("shop.py", &SHOP.replace("return 1", "return 11"));
    let first = Visit::now(&repo.root, Some(&repo.keep())).unwrap();
    repo.write("shop.py", &SHOP.replace("return 1", "return 12"));
    let second = Visit::now(&repo.root, Some(&repo.keep())).unwrap();
    let held = || fs::read_dir(repo.keep()).unwrap().count();
    assert_eq!(held(), 2);
    // What was written a moment ago stays, in case a visit is about to refer to it.
    changes::prune(&repo.keep(), &[&second]);
    assert_eq!(held(), 2);
    // Made to look old, the one no visit refers to goes.
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(7200);
    for print in first.dirty.iter().chain(&second.dirty).map(|d| &d.1) {
        fs::File::options().write(true).open(repo.keep().join(print)).unwrap().set_modified(old).unwrap();
    }
    changes::prune(&repo.keep(), &[&second]);
    assert_eq!(fs::read_dir(repo.keep()).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().to_string()).collect::<Vec<_>>(), [second.dirty[0].1.clone()]);
}

#[test]
fn a_folder_that_is_not_a_repository_has_nothing_to_compare_with() {
    let dir = std::env::temp_dir().join(format!("recon-changes-plain-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("a.py"), "def a():\n    return 1\n").unwrap();
    // A folder inside some other repository would find that one: only a
    // folder with no repository above it has none.
    if changes::head(&dir).is_none() {
        assert!(Visit::now(&dir, None).is_none());
        assert!(changes::compare(&dir, None, "HEAD").is_err());
    }
    let _ = fs::remove_dir_all(&dir);
}
