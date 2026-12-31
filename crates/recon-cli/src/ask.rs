//! The model from the command line: the same session the app uses, with
//! what each answer cost printed after it.
//!
//! Set `RECON_FAKE_AI`, as for the app, and a stand-in answers in the
//! model's place: Codex is not looked for or started and nothing is sent.
//! What is printed then says so, since the answer and its token counts are
//! made up.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use recon_ai::{Ask, Event, Kind, Options, Session, Usage};
use recon_core::query;
use recon_core::store::Store;

pub struct Common {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub raw_log: Option<PathBuf>,
    /// Print what was sent to the model as well as what came back.
    pub sent: bool,
    /// Print what would be sent and its size, and send nothing.
    pub dry: bool,
    pub thread_limit: Option<i64>,
    pub allowance: Option<i64>,
}

fn dry(parts: &[(&str, &str)]) {
    let mut total = 0;
    for (name, text) in parts {
        let tokens = query::approx_tokens(text);
        total += tokens;
        println!("[{name}: \u{2248}{tokens} tokens]\n{text}\n");
    }
    println!("-- \u{2248}{total} tokens would be sent; nothing was");
}

/// Whether a stand-in answers in the model's place: the app's own switch.
fn stand_in() -> bool {
    std::env::var_os("RECON_FAKE_AI").is_some()
}

fn session(root: &Path, db: &Path, common: &Common) -> Result<Session> {
    let fake = stand_in();
    if fake {
        println!("stand-in  RECON_FAKE_AI is set: no model is asked, and the answer and its token counts are made up");
    }
    Session::start(root, db, Options { model: common.model.clone(), fake, raw_log: common.raw_log.clone(), thread_tokens: common.thread_limit, ..Options::default() })
}

/// Waits for one request to finish, printing as it goes. Returns the answer.
fn run(session: &Session, id: u64, kind: Kind, common: &Common) -> Result<String> {
    let started = Instant::now();
    session.ask(Ask { id, kind, effort: common.effort.clone(), allowance: common.allowance, kept_only: false });
    let mut requests: Vec<Usage> = Vec::new();
    let mut lookups: Vec<String> = Vec::new();
    loop {
        let Some(event) = session.next(Duration::from_secs(330)) else { bail!("the session stopped answering") };
        match event {
            Event::Ready { model, .. } => println!("model     {model}"),
            Event::Usage { usage, .. } => requests.push(usage),
            Event::Looked { call, .. } => lookups.push(format!("{} {}  -> \u{2248}{} tokens", call.name, call.items.join(", "), call.tokens)),
            Event::Show { places, .. } => {
                lookups.push(format!("show {}", places.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join(" > ")));
            }
            Event::Begin { .. } | Event::Delta { .. } | Event::Start { .. } | Event::Domains { .. } | Event::Timeline { .. } | Event::Absent { .. } => {}
            Event::Failed { why, .. } => bail!("{why}"),
            Event::Done { text, sent, from_cache, .. } => {
                if common.sent {
                    println!("--- sent\n[instructions]\n{}\n\n[developer]\n{}\n\n[message]\n{}\n", sent.base, sent.developer, sent.message);
                    for call in &sent.calls {
                        println!("[{} {}]\n{}", call.name, call.items.join(", "), call.result);
                    }
                }
                println!("--- answer\n{}\n", text.trim());
                if from_cache {
                    println!("--- kept from an earlier run: nothing was sent\n");
                    return Ok(text);
                }
                println!("--- lookups");
                for line in &lookups {
                    println!("  {line}");
                }
                if lookups.is_empty() {
                    println!("  (none)");
                }
                println!("\n--- model requests (tokens)");
                println!("  {:>3}  {:>8}  {:>8}  {:>8}", "#", "input", "cached", "output");
                let mut total = Usage::default();
                for (i, u) in requests.iter().enumerate() {
                    println!("  {:>3}  {:>8}  {:>8}  {:>8}", i + 1, u.input, u.cached, u.output);
                    total.add(u);
                }
                let results: usize = sent.calls.iter().map(|c| c.tokens).sum();
                println!(
                    "\n--- total\n  first request input {}\n  input {} (of which cached {}, uncached {})\n  output {}\n  tool results \u{2248}{} tokens over {} calls\n  wall time {:.1} s\n",
                    requests.first().map(|u| u.input).unwrap_or(0),
                    total.input,
                    total.cached,
                    total.fresh(),
                    total.output,
                    results,
                    sent.calls.len(),
                    started.elapsed().as_secs_f64(),
                );
                return Ok(text);
            }
        }
    }
}

/// Asks one question, then any follow-ups in the same conversation.
pub fn ask(root: &Path, db: &Path, questions: &[String], looking_at: &[String], common: &Common) -> Result<()> {
    let root = root.canonicalize()?;
    if common.dry {
        let map = recon_ai::broker::repo_map(&Store::open_reader(db)?)?;
        let tools = recon_ai::tools::specs().to_string();
        let header = recon_ai::broker::header(looking_at);
        dry(&[
            ("instructions", recon_ai::broker::BASE),
            ("developer", recon_ai::broker::DEVELOPER),
            ("repository map", &map),
            ("tool definitions", &tools),
            ("looking at", &header),
            ("question", &questions[0]),
        ]);
        return Ok(());
    }
    let session = session(&root, db, common)?;
    for (n, question) in questions.iter().enumerate() {
        if questions.len() > 1 {
            println!("=== question {}: {question}", n + 1);
        }
        let looking_at = if n == 0 { looking_at.to_vec() } else { Vec::new() };
        run(&session, n as u64 + 1, Kind::Chat { topic: Default::default(), question: question.clone(), looking_at }, common)?;
    }
    Ok(())
}

/// Says what one symbol, file or directory is for.
pub fn explain(root: &Path, db: &Path, what: &str, common: &Common) -> Result<()> {
    let root = root.canonicalize()?;
    let store = Store::open_reader(db)?;
    let place = query::place(&store, what)?;
    if common.dry {
        let repo = root.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let prompt = recon_ai::cards::card_prompt(&store, &root, &repo, &place)?;
        dry(&[("instructions", recon_ai::broker::NARRATOR), ("message", &prompt)]);
        return Ok(());
    }
    drop(store);
    let session = session(&root, db, common)?;
    run(&session, 1, Kind::Card { place }, common)?;
    Ok(())
}

/// Narrates one of the paths from an entry point or function.
pub fn narrate(root: &Path, db: &Path, start: &str, which: usize, common: &Common) -> Result<()> {
    let root = root.canonicalize()?;
    let store = Store::open_reader(db)?;
    let flows = query::flows(&store, query::find_start(&store, start)?, which.max(1) + 8)?;
    let flow = flows.get(which.saturating_sub(1)).ok_or_else(|| anyhow!("{start} has {} paths", flows.len()))?.clone();
    drop(store);
    for (i, hop) in flow.hops.iter().enumerate() {
        println!("{:>3}. {}  {}:{}", i + 1, hop.name, hop.path, hop.line);
    }
    let stops = flow.hops.len();
    if common.dry {
        let repo = root.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let prompt = recon_ai::cards::tour_prompt(&root, &repo, &flow);
        dry(&[("instructions", recon_ai::broker::NARRATOR), ("message", &prompt)]);
        return Ok(());
    }
    let session = session(&root, db, common)?;
    let text = run(&session, 1, Kind::Tour { flow }, common)?;
    let lines = recon_ai::cards::parse_tour(&text, stops);
    let missing = lines.iter().filter(|l| l.is_empty()).count();
    if missing > 0 {
        println!("-- {missing} of {stops} stops got no line");
    }
    Ok(())
}

/// Walks through one function, or the top of a file, a few lines at a time.
pub fn walk(root: &Path, db: &Path, what: &str, from: u32, common: &Common) -> Result<()> {
    let root = root.canonicalize()?;
    let store = Store::open_reader(db)?;
    let place = query::place(&store, what)?;
    let repo = root.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let (prompt, (first, last)) = recon_ai::cards::walk_prompt(&store, &root, &repo, &place, from)?;
    drop(store);
    if common.dry {
        dry(&[("instructions", recon_ai::broker::NARRATOR), ("message", &prompt)]);
        return Ok(());
    }
    let session = session(&root, db, common)?;
    let text = run(&session, 1, Kind::Walk { place, from }, common)?;
    let steps = recon_ai::cards::parse_walk(&text, first, last);
    let covered: u32 = steps.iter().map(|s| s.to + 1 - s.from).sum();
    println!("-- {} steps covering {covered} of {} lines ({first} to {last})", steps.len(), last + 1 - first);
    Ok(())
}

/// Suggests where someone new to the repository should start.
pub fn start(root: &Path, db: &Path, common: &Common) -> Result<()> {
    let root = root.canonicalize()?;
    let repo = root.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let (prompt, spots) = recon_ai::cards::start_prompt(&Store::open_reader(db)?, &repo)?;
    if common.dry {
        dry(&[("instructions", recon_ai::broker::NARRATOR), ("message", &prompt)]);
        return Ok(());
    }
    let session = session(&root, db, common)?;
    let text = run(&session, 1, Kind::Start, common)?;
    let found = recon_ai::cards::parse_start(&text, &spots);
    println!("-- read as: about {} characters, {} places", found.about.len(), found.leads.len());
    for lead in &found.leads {
        println!("   {} {}  {}", if lead.spot.entry { "starts at" } else { "part" }, lead.spot.name, lead.spot.path);
    }
    Ok(())
}

/// Says what a change comes to.
pub fn changes(root: &Path, db: &Path, since: String, found: &recon_core::changes::Changes, common: &Common) -> Result<()> {
    let repo = root.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let digest = recon_core::changes::digest(found, recon_ai::cards::CHANGE_TOKENS);
    if common.dry {
        dry(&[("instructions", recon_ai::broker::NARRATOR), ("message", &recon_ai::cards::changes_prompt(&repo, &since, &digest))]);
        return Ok(());
    }
    let session = session(root, db, common)?;
    run(&session, 1, Kind::Changes { since, digest }, common)?;
    Ok(())
}

/// Groups the map's parts into domains.
pub fn domains(root: &Path, db: &Path, common: &Common) -> Result<()> {
    let root = root.canonicalize()?;
    let repo = root.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let (prompt, parts) = recon_ai::cards::domains_prompt(&Store::open_reader(db)?, &repo)?;
    if common.dry {
        dry(&[("instructions", recon_ai::broker::NARRATOR), ("message", &prompt)]);
        return Ok(());
    }
    let session = session(&root, db, common)?;
    let text = run(&session, 1, Kind::Domains, common)?;
    let found = recon_ai::cards::parse_domains(&text, &parts);
    let placed: usize = found.iter().map(|d| d.parts.len()).sum();
    println!("-- read as: {} domains holding {placed} of {} parts", found.len(), parts.len());
    for d in &found {
        println!("   {}: {}", d.name, d.parts.join(", "));
    }
    Ok(())
}

/// Writes the timeline of how the project was built. The git history is
/// read and boiled down here; the model sees one message of capped size.
pub fn timeline(root: &Path, db: &Path, common: &Common) -> Result<()> {
    use recon_core::history;
    let root = root.canonicalize()?;
    let repo = root.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let started = Instant::now();
    let Some(probe) = history::probe(&root)? else { bail!("{} has no git history", root.display()) };
    // Without an index the history is read all the same, against no parts.
    let parts = Store::open_reader(db).and_then(|store| recon_ai::timeline::parts(&store)).unwrap_or_default();
    let areas: Vec<String> = parts.iter().map(|p| p.path.clone()).collect();
    let found = history::scan(&root, &probe, &areas, &history::Progress::default())?;
    println!(
        "history   {} commits, {} authors, {} ({}){}",
        found.commits,
        found.authors,
        history::span(found.first, found.last),
        history::length(found.last - found.first + 1),
        if found.shallow { ", a shallow clone" } else { "" }
    );
    println!(
        "read      {} titles kept in {} periods, {} commits looked at closely, {} parts placed, in {} ms",
        found.titles(),
        found.periods.len(),
        found.closely,
        found.areas.iter().filter(|a| a.since.is_some()).count(),
        started.elapsed().as_millis()
    );
    if found.commits > history::LONG {
        println!("long      over {} commits: the app says so and asks before it reads this much", history::LONG);
    }
    let (prompt, numbered) = recon_ai::timeline::prompt(&repo, &found, &parts, &[]);
    if common.dry {
        dry(&[("instructions", recon_ai::broker::NARRATOR), ("message", &prompt)]);
        return Ok(());
    }
    let found = std::sync::Arc::new(found);
    let session = session(&root, db, common)?;
    let text = run(&session, 1, Kind::Timeline { history: found.clone(), parts, domains: Vec::new() }, common)?;
    let read = recon_ai::timeline::parse(&text, &found, &numbered);
    println!("-- read as: {} milestones from {} titles sent", read.milestones.len(), numbered.len());
    for m in &read.milestones {
        println!("   {:<12} {}  [{}]  {} {}", history::date(m.day), m.title, m.parts.join(", "), m.hash.chars().take(8).collect::<String>(), m.commit);
    }
    Ok(())
}
