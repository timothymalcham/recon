//! `RECON_FAKE_AI` on the command line: a stand-in answers and no Codex is
//! looked for. Every run here names a Codex that does not exist, so a run
//! that did reach for the real thing fails instead of asking a model.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use recon_core::history;

struct Repo {
    root: PathBuf,
}

impl Repo {
    /// A repository with two commits. None on a machine with no git.
    fn new(name: &str) -> Option<Repo> {
        let git = history::git().ok()?;
        let root = std::env::temp_dir().join(format!("recon-cli-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        let repo = Repo { root };
        let run = |args: &[&str], when: &str| {
            let mut cmd = Command::new(&git);
            cmd.current_dir(&repo.root).args(["-c", "user.name=Dev", "-c", "user.email=dev@example.com", "-c", "commit.gpgsign=false"]).args(args);
            cmd.env("GIT_CONFIG_GLOBAL", "/dev/null").env("GIT_CONFIG_NOSYSTEM", "1");
            if !when.is_empty() {
                cmd.env("GIT_AUTHOR_DATE", when).env("GIT_COMMITTER_DATE", when);
            }
            let out = cmd.output().unwrap();
            assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        };
        run(&["init", "-q", "-b", "main"], "");
        for (day, file, title) in [("2024-01-10", "src/a.rs", "Add the reader"), ("2024-02-20", "src/b.rs", "Add the writer")] {
            std::fs::write(repo.root.join(file), "fn f() {}\n").unwrap();
            run(&["add", "-A"], "");
            run(&["commit", "-q", "-m", title], &format!("{day}T12:00:00+0000"));
        }
        Some(repo)
    }

    /// Where an index would be: none is ever made here.
    fn db(&self) -> PathBuf {
        self.root.join("none.db")
    }
}

impl Drop for Repo {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// `recon timeline` on a folder, with a Codex named that is not there.
fn timeline(root: &Path, db: &Path, stand_in: bool) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_recon"));
    cmd.arg("timeline").arg(root).arg("--db").arg(db).env("RECON_CODEX", root.join("no-such-codex")).env_remove("RECON_FAKE_AI");
    if stand_in {
        cmd.env("RECON_FAKE_AI", "1");
    }
    cmd.output().unwrap()
}

#[test]
fn the_stand_in_answers_and_no_codex_is_looked_for() {
    let Some(repo) = Repo::new("stand-in") else { return };
    let out = timeline(&repo.root, &repo.db(), true);
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{said}\n{}", String::from_utf8_lossy(&out.stderr));
    // It says that it is a stand-in, before and where the model is named.
    assert!(said.contains("stand-in  RECON_FAKE_AI is set"), "{said}");
    assert!(said.contains("model     stand-in"), "{said}");
    assert!(said.contains("-- read as: 2 milestones from 2 titles sent"), "{said}");
    // Nothing of a stand-in's is kept for a real run to find.
    assert!(!recon_ai::cards::cache_path(&repo.db()).exists());
}

#[test]
fn without_it_the_model_is_asked_for() {
    let Some(repo) = Repo::new("real") else { return };
    let out = timeline(&repo.root, &repo.db(), false);
    assert!(!out.status.success());
    let why = String::from_utf8_lossy(&out.stderr);
    assert!(why.contains("RECON_CODEX names"), "{why}");
    assert!(!String::from_utf8_lossy(&out.stdout).contains("stand-in"));
}
