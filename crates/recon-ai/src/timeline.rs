//! The timeline: how a project came to be what it is, as a handful of
//! milestones. The history is read and boiled down on this machine
//! ([`recon_core::history`]); the model is sent one message with a capped
//! sample of commit titles and the parts of today's code, and asked which
//! of the numbered commits mark something major. It names and describes;
//! the dates and the parts concerned come from git, by way of the commits
//! it cites. A line that cites no commit that was sent is left out, so
//! nothing on the timeline is made up from nothing.

use recon_core::history::{self, History};
use recon_core::query::approx_tokens;

use crate::cards::{Domain, Part};

/// How many parts of the map the history is read against, and the model told of.
pub const PARTS: usize = 16;
/// The most the message may come to. Titles are dropped, lightest first,
/// until it does: the size of the request never follows the size of the history.
pub const TOKENS: usize = 2_400;
/// The most milestones a timeline has.
pub const MILESTONES: usize = 10;

/// One point on the timeline.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Milestone {
    /// Days since 1970, from the commit that marks it.
    pub day: i64,
    pub title: String,
    pub about: String,
    /// The commit that marks it: the start of its id, and its title.
    pub hash: String,
    pub commit: String,
    /// The parts of the code its commits changed most, by path.
    pub parts: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Timeline {
    /// The arc of the whole, in a sentence or two.
    pub story: String,
    pub milestones: Vec<Milestone>,
    /// How many commit titles the model was sent.
    pub titles: u32,
}

/// The parts of the map a history is read against: its packages whole, and
/// the top of what is not in one. A repository that is one package or two
/// is looked inside, or its whole history would be of one part.
pub fn parts(store: &recon_core::store::Store) -> anyhow::Result<Vec<Part>> {
    let whole = crate::cards::parts_of(store, PARTS, false)?;
    if whole.len() >= 3 {
        return Ok(whole);
    }
    crate::cards::parts_of(store, PARTS, true)
}

/// The name a period goes by in the message: A, B, C.
fn letter(n: usize) -> char {
    (b'A' + (n % 26) as u8) as char
}

fn short(n: u64) -> String {
    if n >= 10_000 { format!("{}k", n / 1000) } else if n >= 1000 { format!("{:.1}k", n as f64 / 1000.0) } else { n.to_string() }
}

fn plural(n: u64, what: &str) -> String {
    if n == 1 { format!("1 {what}") } else { format!("{n} {what}s") }
}

/// How many milestones a history with this many titles is asked for at most.
pub fn most(titles: usize) -> usize {
    (titles * 2).div_ceil(3).clamp(1, MILESTONES)
}

/// The folder every one of some paths is under, with its closing slash, or
/// nothing. Said once in the message, it need not be said with each path.
fn shared<'a>(paths: impl Iterator<Item = &'a str>) -> String {
    // Folder by folder, by whole names: two that only start alike share nothing.
    let mut common: Option<Vec<&str>> = None;
    let mut count = 0;
    for path in paths {
        count += 1;
        let folders: Vec<&str> = path.rsplit_once('/').map(|(folder, _)| folder.split('/').collect()).unwrap_or_default();
        common = Some(match common {
            None => folders,
            Some(was) => was.iter().zip(&folders).take_while(|(a, b)| a == b).map(|(a, _)| *a).collect(),
        });
    }
    match common {
        Some(folders) if count > 1 && !folders.is_empty() => format!("{}/", folders.join("/")),
        _ => String::new(),
    }
}

/// The end of a name too long to say whole: a path's end says more than its start.
fn tail(name: &str, most: usize) -> String {
    let count = name.chars().count();
    if count <= most { name.to_string() } else { format!("\u{2026}{}", name.chars().skip(count + 1 - most).collect::<String>()) }
}

/// The start of a name too long to say whole.
fn head(name: &str, most: usize) -> String {
    if name.chars().count() <= most { name.to_string() } else { format!("{}\u{2026}", name.chars().take(most - 1).collect::<String>()) }
}

/// How much of a path, a tag or an area's name is said.
const NAME: usize = 64;

/// The message with the picks of each period that `kept` names, and the
/// commits it numbers, each as a period and one of its picks. `around`
/// is whether to say what is known around the titles: the parts that
/// first appear in a period, its tags, and the part each commit changed.
fn write(repo: &str, history: &History, parts: &[Part], domains: &[Domain], kept: &[Vec<usize>], around: bool) -> (String, Vec<(usize, usize)>) {
    let titles: usize = kept.iter().map(Vec::len).sum();
    let mut out = format!(
        "The git history of the repository {repo}: {} by {}, {}.{}\n",
        plural(history.commits, "commit"),
        plural(u64::from(history.authors), "author"),
        if history.first == history.last { format!("all on {}", history::date(history.first)) } else { format!("{} to {}", history::date(history.first), history::date(history.last)) },
        if history.shallow { " The clone is shallow: what came before is not in it." } else { "" }
    );
    if (titles as u64) < history.commits {
        out.push_str(&format!("Below are {titles} of its commit titles, the likeliest to mark new work; the rest were left out.\n"));
    }
    let under = shared(parts.iter().map(|p| p.path.as_str()).chain(history.areas.iter().map(|a| a.path.as_str())));
    let show = |path: &str| tail(path.strip_prefix(under.as_str()).unwrap_or(path), NAME);
    if !parts.is_empty() {
        out.push_str(&format!("\nThe code today, largest parts first{}:\n", if under.is_empty() { String::new() } else { format!(" (every path here is under {under})") }));
        let mut by_size: Vec<&Part> = parts.iter().collect();
        by_size.sort_by_key(|p| (std::cmp::Reverse(p.loc), p.path.as_str()));
        for part in by_size {
            out.push_str(&format!("  {}  {}  {} lines\n", show(&part.path), part.kind, short(part.loc)));
        }
    }
    let grouped: Vec<String> = domains.iter().take(8).map(|d| format!("{} ({})", head(&d.name, NAME), d.parts.iter().take(4).map(|p| show(p)).collect::<Vec<_>>().join(", "))).collect();
    if !grouped.is_empty() {
        out.push_str(&format!("\nThe areas it falls into: {}.\n", grouped.join("; ")));
    }
    out.push_str("\nThe history in periods, oldest first, with numbered commits. In brackets after a title: the files it added, and the part it changed most.\n");
    let mut numbered: Vec<(usize, usize)> = Vec::new();
    for (p, period) in history.periods.iter().enumerate() {
        out.push_str(&format!("\n{}  {}  {}", letter(p), history::span(period.from, period.to), plural(u64::from(period.commits), "commit")));
        let new: Vec<String> = history.areas.iter().filter(|a| a.since == Some(p)).map(|a| show(&a.path)).collect();
        if !new.is_empty() && around {
            let more = if new.len() > 5 { format!(" and {} more", new.len() - 5) } else { String::new() };
            out.push_str(&format!("  first appear: {}{more}", new[..new.len().min(5)].join(", ")));
        }
        match period.tags {
            _ if !around => {}
            0 => {}
            1 => out.push_str(&format!("  tagged {}", head(&period.tag_first, NAME))),
            n => out.push_str(&format!("  {n} tags, {} to {}", head(&period.tag_first, NAME), head(&period.tag_last, NAME))),
        }
        out.push('\n');
        for &i in kept.get(p).map(Vec::as_slice).unwrap_or_default() {
            let Some(pick) = period.picks.get(i) else { continue };
            numbered.push((p, i));
            out.push_str(&format!("{:>3}. {}", numbered.len(), pick.title));
            let mut notes: Vec<String> = Vec::new();
            if pick.added > 1 {
                notes.push(format!("+{} new", pick.added));
            }
            if let Some(area) = pick.areas.first().and_then(|a| history.areas.get(a.0)).filter(|_| around) {
                notes.push(show(&area.path));
            }
            if !notes.is_empty() {
                out.push_str(&format!(" [{}]", notes.join(", ")));
            }
            out.push('\n');
        }
    }
    let most = most(numbered.len());
    out.push_str(&format!(
        "\nFrom this, write the timeline of how the project was built, for a developer new to it. Pick at most {most} points \
where a major feature or part was first built, or where the project changed direction. Leave out fixes, clean-ups, \
refactors, dependency updates and anything routine; a short history needs few points. Reply with one line per point, \
oldest first, as \"numbers of the commits that mark it, separated by spaces | a title of two to five words | one \
sentence on what was built and what it made possible\". Then one last line that starts \"Story: \" and tells the whole \
arc in two sentences. Use only what is above. Nothing else.\n"
    ));
    (out, numbered)
}

/// The message asking for the timeline, and the commits it numbers, each as
/// an index into [`History::periods`] and one into that period's picks.
pub fn prompt(repo: &str, history: &History, parts: &[Part], domains: &[Domain]) -> (String, Vec<(usize, usize)>) {
    let mut kept: Vec<Vec<usize>> = history.periods.iter().map(|p| (0..p.picks.len()).collect()).collect();
    let mut by_size: Vec<Part> = parts.to_vec();
    by_size.sort_by_key(|p| (std::cmp::Reverse(p.loc), p.path.clone()));
    let (mut grouped, mut around) = (domains, true);
    loop {
        let (text, numbered) = write(repo, history, &by_size, grouped, &kept, around);
        if approx_tokens(&text) <= TOKENS {
            return (text, numbered);
        }
        // Too long: the fullest period gives up its lightest title.
        if let Some(p) = (0..kept.len()).filter(|&p| kept[p].len() > 1).max_by_key(|&p| kept[p].len()) {
            let picks = &history.periods[p].picks;
            if let Some(lightest) = kept[p].iter().copied().min_by(|&a, &b| picks[a].weight.total_cmp(&picks[b].weight)) {
                kept[p].retain(|&i| i != lightest);
            }
            continue;
        }
        // Every period is down to one title, so it is what is said around
        // them that is too much: the areas go, then the smaller parts, then
        // what is noted of each period and commit. What is left is a title
        // a period and the question, which is within the size whatever the
        // repository.
        if !grouped.is_empty() {
            grouped = &[];
        } else if !by_size.is_empty() {
            by_size.truncate(by_size.len() / 2);
        } else if around {
            around = false;
        } else {
            return (text, numbered);
        }
    }
}

fn clean(cell: &str) -> String {
    cell.trim().trim_matches(['*', '`', '"', '\u{201c}', '\u{201d}']).trim().to_string()
}

/// Reads the reply to [`prompt`]. A line stands only if it cites a commit
/// that was sent: its day and its parts are that commit's, not the model's.
pub fn parse(text: &str, history: &History, numbered: &[(usize, usize)]) -> Timeline {
    let mut out = Timeline { titles: numbered.len() as u32, ..Timeline::default() };
    let mut in_story = false;
    for line in text.lines() {
        let trimmed = line.trim().trim_start_matches(['-', '*', ' ']).trim_end_matches('*').trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.len() >= 6 && trimmed.is_char_boundary(6) && trimmed[..6].eq_ignore_ascii_case("story:") {
            out.story = clean(&trimmed[6..]);
            in_story = true;
            continue;
        }
        let mut cells = trimmed.split('|');
        let (Some(numbers), Some(title)) = (cells.next(), cells.next()) else {
            if in_story {
                out.story.push(' ');
                out.story.push_str(trimmed);
            }
            continue;
        };
        in_story = false;
        // A commit cited twice is one commit: it weighs no more for it.
        let mut cited: Vec<(usize, usize)> =
            numbers.split(|c: char| !c.is_ascii_digit()).filter_map(|n| n.parse::<usize>().ok()).filter_map(|n| numbered.get(n.checked_sub(1)?)).copied().collect();
        cited.sort_unstable();
        cited.dedup();
        let cited: Vec<&history::Commit> = cited.into_iter().filter_map(|(p, i)| history.periods.get(p)?.picks.get(i)).collect();
        let title: String = clean(title).chars().take(60).collect();
        let Some(mark) = cited.iter().min_by_key(|c| (c.time, c.hash.as_str())) else { continue };
        if title.is_empty() || out.milestones.len() >= MILESTONES || out.milestones.iter().any(|m| m.hash == mark.hash) {
            continue;
        }
        // The parts its commits changed, most-changed first.
        let mut touched: Vec<(usize, u32)> = Vec::new();
        for &(area, files) in cited.iter().flat_map(|c| &c.areas) {
            match touched.iter_mut().find(|t| t.0 == area) {
                Some(t) => t.1 += files,
                None => touched.push((area, files)),
            }
        }
        touched.sort_by_key(|t| (std::cmp::Reverse(t.1), t.0));
        out.milestones.push(Milestone {
            day: mark.day,
            title,
            about: clean(&cells.collect::<Vec<_>>().join("|")),
            hash: mark.hash.clone(),
            commit: mark.title.clone(),
            parts: touched.iter().take(3).filter_map(|t| history.areas.get(t.0)).map(|a| a.path.clone()).collect(),
        });
    }
    out.milestones.sort_by_key(|m| m.day);
    out
}

/// What the stand-in for the model replies: the heaviest commit of each of
/// the first few periods, with made-up words about it.
pub fn stand_in(repo: &str, history: &History, numbered: &[(usize, usize)]) -> String {
    let mut out = String::new();
    let mut said = 0;
    for p in 0..history.periods.len() {
        let best = numbered.iter().enumerate().filter(|(_, n)| n.0 == p).max_by(|a, b| {
            let weight = |n: &(usize, usize)| history.periods[n.0].picks[n.1].weight;
            weight(a.1).total_cmp(&weight(b.1)).then(b.0.cmp(&a.0))
        });
        let Some((n, &(_, i))) = best else { continue };
        if said >= most(numbered.len()).min(6) {
            break;
        }
        said += 1;
        let title: Vec<&str> = history.periods[p].picks[i].title.split_whitespace().take(4).collect();
        out.push_str(&format!("{} | {} | What this stand-in would say was built at this point, and what it made possible.\n", n + 1, title.join(" ").trim_end_matches([',', ':', '.'])));
    }
    out.push_str(&format!("Story: How {repo} came to be what it is, in the two sentences this stand-in would write. It is not a real reading of the history.\n"));
    out
}

#[cfg(test)]
mod tests {
    use recon_core::history::{Area, Commit, Period, day_of};

    use super::*;

    fn pick(n: i64, title: &str, weight: f32, added: u32, area: Option<usize>) -> Commit {
        Commit { hash: format!("{n:012x}"), time: n * 86_400 + 60, day: n, title: title.to_string(), weight, files: added.max(1), added, areas: area.map(|a| vec![(a, added.max(1))]).unwrap_or_default() }
    }

    fn sample() -> History {
        let (a, b) = (day_of(2024, 1, 10), day_of(2024, 6, 2));
        History {
            head: "f".repeat(40),
            commits: 40,
            authors: 3,
            first: a,
            last: b + 1,
            periods: vec![
                Period { from: a, to: a + 1, commits: 12, picks: vec![pick(a, "Add the index engine", 8.0, 9, Some(0)), pick(a + 1, "Fix typo in the index", -6.0, 0, Some(0))], tags: 1, tag_first: "v0.1.0".into(), tag_last: "v0.1.0".into() },
                Period { from: b, to: b + 1, commits: 28, picks: vec![pick(b, "Add the map app", 7.5, 3, Some(1)), pick(b + 1, "Teach the app to open folders", 2.0, 0, Some(1))], ..Period::default() },
            ],
            areas: vec![Area { path: "core".into(), since: Some(0) }, Area { path: "app".into(), since: Some(1) }],
            ..History::default()
        }
    }

    fn parts() -> Vec<Part> {
        let part = |path: &str, loc: u64| Part { path: path.to_string(), kind: "dir", files: 4, loc, holds: Vec::new(), uses: Vec::new() };
        vec![part("core", 12_400), part("app", 900)]
    }

    #[test]
    fn the_message_holds_the_periods_the_parts_and_numbered_titles() {
        let domains = vec![Domain { name: "Indexing".into(), about: String::new(), parts: vec!["core".into()] }];
        let (text, numbered) = prompt("recon", &sample(), &parts(), &domains);
        assert!(text.starts_with("The git history of the repository recon: 40 commits by 3 authors, 10 Jan 2024 to 3 Jun 2024.\n"), "{text}");
        assert!(text.contains("Below are 4 of its commit titles"), "{text}");
        assert!(text.contains("  core  dir  12k lines\n  app  dir  900 lines\n"), "{text}");
        assert!(text.contains("The areas it falls into: Indexing (core)."), "{text}");
        assert!(text.contains("\nA  10\u{2013}11 Jan 2024  12 commits  first appear: core  tagged v0.1.0\n  1. Add the index engine [+9 new, core]\n  2. Fix typo in the index [core]\n"), "{text}");
        assert!(text.contains("\nB  2\u{2013}3 Jun 2024  28 commits  first appear: app\n  3. Add the map app [+3 new, app]\n"), "{text}");
        assert!(text.contains("Pick at most 3 points"), "{text}");
        assert_eq!(numbered, [(0, 0), (0, 1), (1, 0), (1, 1)]);
    }

    #[test]
    fn a_folder_every_path_is_under_is_said_once() {
        assert_eq!(shared(["apps/web/app/routes", "apps/web/app/utils", "apps/web/prisma"].into_iter()), "apps/web/");
        assert_eq!(shared(["crates/recon-core", "crates/recon-app"].into_iter()), "crates/");
        // Names that only start alike share nothing, and neither does one path alone.
        assert_eq!(shared(["app/x", "apps/y"].into_iter()), "");
        assert_eq!(shared(["core", "app"].into_iter()), "");
        assert_eq!(shared(["apps/web/app"].into_iter()), "");
        let mut history = sample();
        history.areas[0].path = "crates/core".into();
        history.areas[1].path = "crates/app".into();
        let (text, _) = prompt("demo", &history, &[], &[]);
        assert!(text.contains("first appear: core") && !text.contains("crates/core"), "{text}");
    }

    #[test]
    fn folders_are_compared_by_name_and_not_by_byte() {
        // The two differ inside a character that is more than one byte long.
        assert_eq!(shared(["src/\u{e9}clair/a", "src/\u{ea}clair/b"].into_iter()), "src/");
        assert_eq!(shared(["\u{e9}clair/a", "\u{ea}clair/b"].into_iter()), "");
        assert_eq!(shared(["caf\u{e9}/menu/a", "caf\u{e9}/menu/b"].into_iter()), "caf\u{e9}/menu/");
        assert_eq!((tail("abcdef", 4), tail("abc", 4), head("abcdef", 4), tail("\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}", 3)), ("\u{2026}def".to_string(), "abc".to_string(), "abc\u{2026}".to_string(), "\u{2026}\u{e9}\u{e9}".to_string()));
    }

    #[test]
    fn the_message_is_within_its_size_whatever_surrounds_the_titles() {
        // One title, and sixteen parts with paths as long as a file system allows, none like another.
        let long = |n: usize| format!("{}/{}", (0..8).map(|i| format!("{n}-{i}-{}", "x".repeat(96))).collect::<Vec<_>>().join("/"), "y".repeat(20));
        let mut history = sample();
        history.periods.truncate(1);
        history.periods[0].picks.truncate(1);
        history.periods[0].tag_first = "v".repeat(900);
        history.areas = (0..16).map(|n| Area { path: long(n), since: Some(0) }).collect();
        let parts: Vec<Part> = (0..16).map(|n| Part { path: long(n), kind: "dir", files: 4, loc: 100 + n as u64, holds: Vec::new(), uses: Vec::new() }).collect();
        let domains = vec![Domain { name: "d".repeat(900), about: String::new(), parts: (0..4).map(long).collect() }; 8];
        let (text, numbered) = prompt("demo", &history, &parts, &domains);
        assert!(approx_tokens(&text) <= TOKENS, "{} tokens", approx_tokens(&text));
        assert_eq!(numbered, vec![(0, 0)]);
        assert!(text.contains("1. Add the index engine"), "{text}");
    }

    #[test]
    fn a_commit_cited_twice_counts_once() {
        let mut history = sample();
        // The first commit changed a little of `core`, the second more of `app`.
        history.periods[0].picks[0].areas = vec![(0, 2)];
        history.periods[1].picks[0].areas = vec![(1, 3)];
        let (_, numbered) = prompt("demo", &history, &parts(), &[]);
        let found = parse("1 1 1 3 | The whole thing | Built it all.", &history, &numbered);
        assert_eq!(found.milestones[0].parts, vec!["app".to_string(), "core".to_string()]);
    }

    #[test]
    fn a_message_too_long_gives_up_its_lightest_titles() {
        let mut history = sample();
        let from = history.periods[1].from;
        history.periods[1].picks = (0..400).map(|n| pick(from, &format!("Add part number {n} of the app, with rather a long title to it"), n as f32, 2, Some(1))).collect();
        let (text, numbered) = prompt("recon", &history, &parts(), &[]);
        assert!(approx_tokens(&text) <= TOKENS, "{} tokens", approx_tokens(&text));
        // The first period keeps what it had; the second keeps its heaviest.
        assert_eq!(numbered.iter().filter(|n| n.0 == 0).count(), 2);
        let kept: Vec<usize> = numbered.iter().filter(|n| n.0 == 1).map(|n| n.1).collect();
        assert!(kept.len() > 40 && kept.len() < 400, "{} kept", kept.len());
        assert_eq!(*kept.iter().min().unwrap(), 400 - kept.len());
    }

    #[test]
    fn a_reply_is_read_against_the_commits_that_were_sent() {
        let history = sample();
        let (_, numbered) = prompt("recon", &history, &parts(), &[]);
        let reply = "3 4 | **The map app** | A window that draws the index as a map.\n\
- 1 | Index engine | Reads a repository into a local index | so the rest has something to query.\n\
9 | Never happened | Cites nothing that was sent.\n\
1 | Index again | The same commit a second time.\n\
not a milestone\n\
Story: It began as an index.\nThen it grew a window.";
        let got = parse(reply, &history, &numbered);
        let titles: Vec<&str> = got.milestones.iter().map(|m| m.title.as_str()).collect();
        // Oldest first, whatever order the reply had them in.
        assert_eq!(titles, ["Index engine", "The map app"]);
        let first = &got.milestones[0];
        assert_eq!((first.day, first.commit.as_str(), first.parts.clone()), (day_of(2024, 1, 10), "Add the index engine", vec!["core".to_string()]));
        assert_eq!(first.about, "Reads a repository into a local index | so the rest has something to query.");
        assert_eq!(got.milestones[1].parts, ["app"]);
        assert_eq!(got.story, "It began as an index. Then it grew a window.");
        assert!(parse("I cannot say.", &history, &numbered).milestones.is_empty());
    }

    #[test]
    fn the_stand_in_replies_in_the_form_that_is_read() {
        let history = sample();
        let (_, numbered) = prompt("recon", &history, &parts(), &[]);
        let got = parse(&stand_in("recon", &history, &numbered), &history, &numbered);
        let titles: Vec<&str> = got.milestones.iter().map(|m| m.title.as_str()).collect();
        assert_eq!(titles, ["Add the index engine", "Add the map app"]);
        assert!(got.story.starts_with("How recon came to be"));
    }
}
