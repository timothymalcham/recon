//! Reads the history of a real git repository, made here for the purpose.

use std::path::{Path, PathBuf};
use std::process::Command;

use recon_core::history::{self, Progress, day_of};

struct Repo {
    root: PathBuf,
    git: PathBuf,
}

impl Repo {
    /// None on a machine with no git: there is nothing to test with.
    fn new(name: &str) -> Option<Repo> {
        let git = history::git().ok()?;
        let root = std::env::temp_dir().join(format!("recon-history-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let repo = Repo { root, git };
        repo.git(&["init", "-q", "-b", "main"], "");
        Some(repo)
    }

    /// Runs git with nobody's settings but the ones given here.
    fn git(&self, args: &[&str], when: &str) {
        let mut cmd = Command::new(&self.git);
        cmd.current_dir(&self.root).args(["-c", "user.name=Dev", "-c", "user.email=dev@example.com", "-c", "commit.gpgsign=false", "-c", "tag.gpgsign=false"]).args(args);
        cmd.env("GIT_CONFIG_GLOBAL", "/dev/null").env("GIT_CONFIG_NOSYSTEM", "1");
        if !when.is_empty() {
            cmd.env("GIT_AUTHOR_DATE", when).env("GIT_COMMITTER_DATE", when);
        }
        let out = cmd.output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }

    fn write(&self, path: &str, body: &str) {
        let full = self.root.join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, body).unwrap();
    }

    /// Commits everything as it is, at noon UTC on a day.
    fn commit(&self, day: &str, title: &str) {
        self.git(&["add", "-A"], "");
        self.git(&["commit", "-q", "--allow-empty", "-m", title], &format!("{day}T12:00:00+0000"));
    }
}

impl Drop for Repo {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn read(root: &Path, areas: &[&str]) -> history::History {
    let probe = history::probe(root).unwrap().expect("a repository with commits");
    let areas: Vec<String> = areas.iter().map(|a| a.to_string()).collect();
    history::scan(root, &probe, &areas, &Progress::default()).unwrap()
}

#[test]
fn a_history_is_boiled_down_to_periods_picks_and_first_appearances() {
    let Some(repo) = Repo::new("story") else { return };
    repo.write("core/index.rs", "fn index() {}\n");
    repo.write("core/store.rs", "fn store() {}\n");
    repo.commit("2024-01-10", "Add the index engine");
    repo.write("core/index.rs", "fn index() { }\n");
    repo.commit("2024-01-11", "Fix typo in the index");
    repo.git(&["tag", "v0.1.0"], "2024-01-11T13:00:00+0000");
    for (n, file) in ["app/main.rs", "app/canvas.rs", "app/theme.rs"].iter().enumerate() {
        repo.write(file, &format!("fn f{n}() {{}}\n"));
    }
    repo.commit("2024-06-02", "Add the map app");
    repo.write("app/theme.rs", "fn theme() {}\n");
    repo.commit("2024-06-03", "wip");
    repo.write("ai/session.rs", "fn ask() {}\n");
    repo.write("core/store.rs", "fn store() { }\n");
    repo.commit("2025-03-20", "feat: chat with the model over the code graph");
    repo.git(&["tag", "v1.0.0"], "2025-03-20T13:00:00+0000");

    let probe = history::probe(&repo.root).unwrap().unwrap();
    assert_eq!((probe.commits, probe.shallow), (5, false));
    let h = read(&repo.root, &["core", "app", "ai", "gone"]);
    assert_eq!((h.commits, h.authors, h.head.as_str()), (5, 1, probe.head.as_str()));
    assert_eq!((h.first, h.last), (day_of(2024, 1, 10), day_of(2025, 3, 20)));
    assert_eq!(h.bars.iter().sum::<u32>(), 5);
    assert_eq!(h.bars.len(), history::BARS);

    // So short a history has a period for each day there was work.
    let spans: Vec<(i64, u32)> = h.periods.iter().map(|p| (p.from, p.commits)).collect();
    assert_eq!(spans, [(day_of(2024, 1, 10), 1), (day_of(2024, 1, 11), 1), (day_of(2024, 6, 2), 1), (day_of(2024, 6, 3), 1), (day_of(2025, 3, 20), 1)]);
    assert!(h.periods.iter().all(|p| p.from == p.to));
    // In so short a history every title is kept, oldest first, and new work outweighs upkeep.
    let titles: Vec<&str> = h.periods.iter().flat_map(|p| &p.picks).map(|c| c.title.as_str()).collect();
    assert_eq!(titles, ["Add the index engine", "Fix typo in the index", "Add the map app", "wip", "feat: chat with the model over the code graph"]);
    let pick = |title: &str| h.periods.iter().flat_map(|p| &p.picks).find(|c| c.title.starts_with(title)).unwrap();
    assert!(pick("Add the index").weight > pick("Fix typo").weight);
    assert!(pick("Add the map").weight > pick("wip").weight);
    assert_eq!(h.closely, 5);

    // What each commit changed, by area.
    let app = pick("Add the map");
    assert_eq!((app.files, app.added, app.areas.clone(), app.day), (3, 3, vec![(1, 3)], day_of(2024, 6, 2)));
    let chat = pick("feat:");
    assert_eq!((chat.files, chat.added), (2, 1));
    assert_eq!(chat.areas, [(0, 1), (2, 1)]);
    assert_eq!(chat.hash.len(), 12);

    // When each part first appeared, and one that never did.
    let since: Vec<(&str, Option<usize>)> = h.areas.iter().map(|a| (a.path.as_str(), a.since)).collect();
    assert_eq!(since, [("core", Some(0)), ("app", Some(2)), ("ai", Some(4)), ("gone", None)]);

    let tags: Vec<(u32, &str, &str)> = h.periods.iter().map(|p| (p.tags, p.tag_first.as_str(), p.tag_last.as_str())).collect();
    assert_eq!(tags, [(0, "", ""), (1, "v0.1.0", "v0.1.0"), (0, "", ""), (0, "", ""), (1, "v1.0.0", "v1.0.0")]);
}

#[test]
fn a_part_that_was_moved_under_a_folder_keeps_its_history() {
    let Some(repo) = Repo::new("moved") else { return };
    repo.write("app/routes.ts", "export const routes = []\n");
    repo.write("app/models.ts", "export const models = []\n");
    repo.commit("2024-02-01", "Add the first routes and models");
    repo.write("prisma/schema.prisma", "model User {}\n");
    repo.commit("2024-05-01", "Add the database schema");
    // The repository is made into a monorepo: everything moves under apps/web.
    for file in ["app/routes.ts", "app/models.ts", "prisma/schema.prisma"] {
        let to = repo.root.join("apps/web").join(file);
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::rename(repo.root.join(file), to).unwrap();
    }
    repo.commit("2024-09-01", "Move the app under apps/web");
    repo.write("apps/web/app/billing.ts", "export const billing = 1\n");
    repo.commit("2024-12-01", "Add billing");

    let history = read(&repo.root, &["apps/web/app", "apps/web/prisma"]);
    assert_eq!(history.periods.len(), 4);
    // Each part is dated from when its folder first existed, wherever it was then.
    assert_eq!(history.areas.iter().map(|a| a.since).collect::<Vec<_>>(), vec![Some(0), Some(1)]);
    let first = &history.periods[0].picks[0];
    assert_eq!((first.title.as_str(), first.areas.clone()), ("Add the first routes and models", vec![(0, 2)]));
    assert_eq!(history.periods[1].picks[0].areas, vec![(1, 1)]);
    assert_eq!(history.periods[3].picks[0].areas, vec![(0, 1)]);
}

#[test]
fn a_path_git_would_quote_is_still_put_in_its_part() {
    let Some(repo) = Repo::new("quoted") else { return };
    repo.write("plain/a.rs", "fn a() {}\n");
    repo.write("with\ttab/b.rs", "fn b() {}\n");
    repo.write("with\"quote/c.rs", "fn c() {}\n");
    repo.write("caf\u{e9}/d.rs", "fn d() {}\n");
    repo.commit("2024-03-01", "Add four parts");

    let history = read(&repo.root, &["plain", "with\ttab", "with\"quote", "caf\u{e9}"]);
    let first = &history.periods[0].picks[0];
    assert_eq!((first.files, first.added), (4, 4));
    // The three most-changed are kept, and here each of the four has one
    // file: whichever three they are, each was matched by its real name.
    assert_eq!(first.areas.len(), 3, "{:?}", first.areas);
    assert_eq!(history.areas.iter().map(|a| a.since).collect::<Vec<_>>(), vec![Some(0); 4]);
}

#[test]
fn a_tag_on_a_branch_that_was_never_merged_is_not_of_this_history() {
    let Some(repo) = Repo::new("tags") else { return };
    repo.write("core/a.rs", "fn a() {}\n");
    repo.commit("2024-01-10", "Add the core");
    repo.git(&["tag", "v1"], "2024-01-10T13:00:00+0000");
    repo.git(&["checkout", "-q", "-b", "side"], "");
    repo.write("core/side.rs", "fn side() {}\n");
    repo.commit("2024-01-11", "Try something else");
    repo.git(&["tag", "side-only"], "2024-01-11T13:00:00+0000");
    repo.git(&["checkout", "-q", "main"], "");
    repo.write("core/b.rs", "fn b() {}\n");
    repo.commit("2024-01-12", "Add more to the core");

    let history = read(&repo.root, &["core"]);
    assert_eq!(history.commits, 2);
    let tagged: Vec<(u32, &str)> = history.periods.iter().filter(|p| p.tags > 0).map(|p| (p.tags, p.tag_first.as_str())).collect();
    assert_eq!(tagged, vec![(1, "v1")]);
}

#[test]
fn commits_since_an_earlier_reading_are_counted_from_its_head() {
    let Some(repo) = Repo::new("since") else { return };
    for n in 0..3 {
        repo.write(&format!("core/{n}.rs"), "fn f() {}\n");
        repo.commit(&format!("2024-01-1{n}"), &format!("Add part {n}"));
    }
    let kept = history::probe(&repo.root).unwrap().unwrap();
    assert_eq!(history::since(&repo.root, &kept, &kept.head).unwrap(), Some(0));
    repo.write("core/3.rs", "fn f() {}\n");
    repo.commit("2024-01-20", "Add part 3");
    let now = history::probe(&repo.root).unwrap().unwrap();
    assert_eq!(history::since(&repo.root, &now, &kept.head).unwrap(), Some(1));

    // The history is rewritten from its first commit: three kept, four now,
    // and none of the four is one more on top of the three.
    repo.git(&["checkout", "-q", "-B", "main", "HEAD~3"], "");
    for n in 0..3 {
        repo.write(&format!("app/{n}.rs"), "fn g() {}\n");
        repo.commit(&format!("2024-02-1{n}"), &format!("Add screen {n}"));
    }
    let now = history::probe(&repo.root).unwrap().unwrap();
    assert_eq!(now.commits, 4);
    assert_eq!(history::since(&repo.root, &now, &kept.head).unwrap(), None);
    // A head that is not in the clone at all, or is not a commit's name.
    assert_eq!(history::since(&repo.root, &now, &"0123456789abcdef".repeat(3)[..40]).unwrap(), None);
    assert_eq!(history::since(&repo.root, &now, "not a hash").unwrap(), None);
}

#[test]
fn a_long_history_comes_out_no_bigger_than_a_short_one() {
    let Some(repo) = Repo::new("long") else { return };
    // 400 commits over ten years, made without touching the working tree.
    let mut day = day_of(2015, 1, 1);
    for n in 0..400 {
        let (y, m, d) = history::civil(day);
        let title = match n % 40 {
            0 => format!("Add feature number {}", n / 40),
            7 => "Merge branch 'main' into topic".to_string(),
            n if n % 3 == 0 => "Fix a bug".to_string(),
            _ => "Update dependencies".to_string(),
        };
        if n % 40 == 0 {
            repo.write(&format!("feature{}/mod.rs", n / 40), "fn f() {}\n");
        }
        repo.commit(&format!("{y:04}-{m:02}-{d:02}"), &title);
        day += 9;
    }
    let h = read(&repo.root, &["feature0", "feature5", "feature9"]);
    assert_eq!(h.commits, 400);
    assert!(h.periods.len() <= history::MAX_PERIODS && h.periods.len() >= 8, "{} periods", h.periods.len());
    assert!(h.titles() <= history::TITLES, "{} titles", h.titles());
    assert_eq!(h.periods.iter().map(|p| p.commits).sum::<u32>(), 400);
    // Every one of the ten features made it through, though each is one commit in forty.
    let kept: Vec<&str> = h.periods.iter().flat_map(|p| &p.picks).map(|c| c.title.as_str()).filter(|t| t.starts_with("Add feature")).collect();
    assert_eq!(kept.len(), 10, "{kept:?}");
    assert!(!h.periods.iter().flat_map(|p| &p.picks).any(|c| c.title.starts_with("Merge branch")));
    // The parts appear in the order they were built.
    let since: Vec<usize> = h.areas.iter().map(|a| a.since.unwrap()).collect();
    assert!(since[0] == 0 && since[0] < since[1] && since[1] < since[2], "{since:?}");
}

#[test]
fn a_folder_with_no_history_says_so() {
    let dir = std::env::temp_dir().join(format!("recon-history-none-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    if history::git().is_ok() {
        assert_eq!(history::probe(&dir).unwrap(), None);
    }
    std::fs::remove_dir_all(&dir).unwrap();
    // A repository with nothing committed has none either.
    let Some(repo) = Repo::new("empty") else { return };
    assert_eq!(history::probe(&repo.root).unwrap(), None);
}

#[test]
fn a_folder_inside_a_repository_has_its_own_history() {
    let Some(repo) = Repo::new("inside") else { return };
    repo.write("web/src/app.ts", "export {}\n");
    repo.commit("2024-02-01", "Add the web app");
    repo.write("server/main.go", "package main\n");
    repo.commit("2024-02-05", "Add the server");
    repo.write("web/src/routes.ts", "export {}\n");
    repo.commit("2024-03-09", "Add routes to the web app");
    let web = repo.root.join("web");
    assert_eq!(history::probe(&web).unwrap().unwrap().commits, 2);
    let h = read(&web, &["src"]);
    let titles: Vec<&str> = h.periods.iter().flat_map(|p| &p.picks).map(|c| c.title.as_str()).collect();
    assert_eq!(titles, ["Add the web app", "Add routes to the web app"]);
    assert_eq!(h.areas[0].since, Some(0));
    // Paths are the folder's own, so they match the parts of its map.
    assert_eq!(h.periods[0].picks[0].areas, [(0, 1)]);
}
