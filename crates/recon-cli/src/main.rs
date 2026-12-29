mod ask;

use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::Result;
use clap::{Parser, Subcommand};
use recon_core::index::{self, IndexOptions, IndexReport};
use recon_core::model::Lang;
use recon_core::query;
use recon_core::store::Store;
use recon_core::watch::{self, WatchOptions};

#[derive(Parser)]
#[command(name = "recon", about = "Index a codebase and query its structure")]
struct Cli {
    /// Index file to use. Defaults to one per repository in the app data folder.
    #[arg(long, global = true)]
    db: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Index a repository. Later runs only re-read files that changed.
    Index {
        path: PathBuf,
        /// Worker threads (default: half the cores).
        #[arg(long, default_value_t = 0)]
        threads: usize,
        /// Delete any existing index first.
        #[arg(long)]
        fresh: bool,
        /// Resolve every file again, even when little changed.
        #[arg(long)]
        full: bool,
    },
    /// Keep the index in step with the files as they change. Runs until stopped.
    Watch {
        path: PathBuf,
        #[arg(long, default_value_t = 0)]
        threads: usize,
    },
    /// Check the index against a fresh one built from the same files. They
    /// must agree; a difference means an update missed something.
    Verify { path: PathBuf },
    /// List where execution starts: programs, declared commands, library roots,
    /// and the routes of a web application.
    Entries { path: PathBuf },
    /// What is different from an earlier commit: the functions and types
    /// that are new, changed or gone, and what the changed lines reach.
    /// Reads git and the index; sends nothing anywhere.
    Changes {
        path: PathBuf,
        /// A commit, branch or tag. Omitted compares with the last commit.
        #[arg(long)]
        since: Option<String>,
        /// Compare with where this branch left the main branch.
        #[arg(long)]
        branch: bool,
        /// How many files to list.
        #[arg(long, default_value_t = 40)]
        files: usize,
        /// Have the model say what the change comes to. One request with no
        /// tools; kept until the change is a different one.
        #[arg(long)]
        sum: bool,
        #[command(flatten)]
        model: ModelArgs,
    },
    /// Show the paths from an entry point or function to code that leaves the
    /// process (database, network, filesystem, queue, process).
    Flows {
        path: PathBuf,
        /// An entry point's name, a file path, a function, or `Type::method`.
        start: String,
        #[arg(long, default_value_t = 8)]
        limit: usize,
    },
    /// List the database tables the code touches, or with a name, what reads
    /// and writes that one and which entry points come to it.
    Tables {
        path: PathBuf,
        table: Option<String>,
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Show one level of the map: packages, directories or files, and the
    /// dependencies between them.
    Map {
        path: PathBuf,
        /// Directory to look inside. Omit for the repository root.
        #[arg(default_value = "")]
        at: String,
        #[arg(long, default_value_t = 12)]
        edges: usize,
    },
    /// Search symbols by name, by a word inside a name, or by doc comment.
    Search {
        path: PathBuf,
        query: String,
        #[arg(long, default_value_t = 10)]
        limit: usize,
    },
    /// Show one file's symbols as a compact outline.
    Outline {
        path: PathBuf,
        /// File path relative to the repository root.
        file: String,
        /// Token budget for the outline.
        #[arg(long, default_value_t = 800)]
        budget: usize,
    },
    /// Show what a symbol calls and what calls it. Accepts `Type::method`.
    Sym {
        path: PathBuf,
        name: String,
        #[arg(long, default_value_t = 12)]
        cap: usize,
    },
    /// Show the call tree below a function. Accepts `Type::method`.
    Trace {
        path: PathBuf,
        name: String,
        #[arg(long, default_value_t = 4)]
        depth: usize,
        #[arg(long, default_value_t = 500)]
        budget: usize,
    },
    /// Print the syntax tree or raw extraction of one file (debugging).
    Dump {
        file: PathBuf,
        #[arg(long)]
        tree: bool,
    },
    /// Ask the model a question about an indexed repository, through Codex,
    /// and print what the answer cost. Further questions follow up in the
    /// same conversation.
    Ask {
        path: PathBuf,
        #[arg(required = true)]
        questions: Vec<String>,
        /// A line saying where the user is looking, as the app would send it. Repeatable.
        #[arg(long)]
        at: Vec<String>,
        #[command(flatten)]
        model: ModelArgs,
    },
    /// Have the model say what a symbol, file or directory is for. The
    /// result is kept, so asking again costs nothing until the code changes.
    Explain {
        path: PathBuf,
        /// A name, `Type::method`, or a path.
        what: String,
        #[command(flatten)]
        model: ModelArgs,
    },
    /// Have the model walk through one function, or the top of a file, a
    /// few lines at a time. Kept like `explain`.
    Walk {
        path: PathBuf,
        /// A name, `Type::method`, a path, or `path:line`.
        what: String,
        /// The line a later part goes on from: a walkthrough covers 400
        /// lines at a time.
        #[arg(long, default_value_t = 0)]
        from: u32,
        #[command(flatten)]
        model: ModelArgs,
    },
    /// Have the model suggest where someone new to the repository should
    /// start. One request with no tools; kept like `explain`.
    Start {
        path: PathBuf,
        #[command(flatten)]
        model: ModelArgs,
    },
    /// Have the model group the map's parts into domains. One request with
    /// no tools; kept like `explain`.
    Domains {
        path: PathBuf,
        #[command(flatten)]
        model: ModelArgs,
    },
    /// Have the model write the timeline of how the project was built, from
    /// its git history. The history is read and sampled here: the model
    /// gets one message of capped size, however long the history is. `--dry`
    /// prints that message and sends nothing.
    Timeline {
        path: PathBuf,
        #[command(flatten)]
        model: ModelArgs,
    },
    /// Have the model narrate one of the paths from an entry point or function.
    Narrate {
        path: PathBuf,
        start: String,
        /// Which of its paths, counting from 1.
        #[arg(long, default_value_t = 1)]
        which: usize,
        #[command(flatten)]
        model: ModelArgs,
    },
}

#[derive(clap::Args)]
struct ModelArgs {
    /// Model id. Omitted uses the Codex default.
    #[arg(long)]
    model: Option<String>,
    /// Reasoning effort. Omitted uses the Codex default for questions and low for the rest.
    #[arg(long)]
    effort: Option<String>,
    /// Write every protocol message to this file.
    #[arg(long)]
    raw_log: Option<PathBuf>,
    /// Print what was sent to the model as well as what came back.
    #[arg(long)]
    sent: bool,
    /// Print what would be sent and its size, and send nothing.
    #[arg(long)]
    dry: bool,
    /// Start a fresh thread, from a recap, once a request's input passes this many tokens.
    #[arg(long)]
    thread_limit: Option<i64>,
    /// Tokens each request may use before its lookups are cut off, as the app's session limit would.
    #[arg(long)]
    allowance: Option<i64>,
}

impl ModelArgs {
    fn common(self) -> ask::Common {
        ask::Common { model: self.model, effort: self.effort, raw_log: self.raw_log, sent: self.sent, dry: self.dry, thread_limit: self.thread_limit, allowance: self.allowance }
    }
}

fn db_for(db: &Option<PathBuf>, repo: &Path) -> PathBuf {
    db.clone().unwrap_or_else(|| index::default_db_path(repo))
}

fn mb(bytes: u64) -> f64 {
    bytes as f64 / 1_048_576.0
}

fn print_report(r: &IndexReport) {
    println!(
        "files     {} seen, {} parsed, {} removed, {} skipped, {} resolved{}",
        r.files_seen,
        r.files_parsed,
        r.files_removed,
        r.files_skipped,
        r.files_resolved,
        if r.full_resolve { " (all)" } else { "" }
    );
    println!("source    {:.1} MB, {} lines", mb(r.source_bytes), r.loc);
    println!("index     {} symbols, {} edges, {} file deps", r.symbols, r.edges, r.file_deps);
    println!(
        "time      {} ms total (scan {}, parse+write {}, load {}, resolve {}) on {} threads",
        r.total_ms, r.scan_ms, r.parse_ms, r.load_ms, r.resolve_ms, r.threads
    );
    if r.source_bytes > 0 {
        println!(
            "disk      {:.1} MB index = {:.0}% of source size",
            mb(r.db_bytes),
            100.0 * r.db_bytes as f64 / r.source_bytes as f64
        );
    }
    println!("memory    {:.0} MB peak ({:.0} MB before resolve)", mb(r.peak_rss_bytes), mb(r.parse_rss_bytes));
    if let Some(stats) = &r.resolve {
        for (fam, b) in &stats.by_family {
            println!(
                "{:<9} imports {}/{} internal | refs {}: {} resolved, {} via self, {} type-level, {} name-matched, {} ambiguous, {} common-name, {} external | exact share of internal {:.0}%",
                fam.label(),
                b.imports_internal,
                b.imports,
                b.refs,
                b.resolved,
                b.self_type,
                b.type_level,
                b.heuristic,
                b.ambiguous,
                b.common,
                b.external,
                100.0 * b.exact_share()
            );
        }
    }
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Index { path, threads, fresh, full } => {
            let db = db_for(&cli.db, &path);
            if fresh {
                for ext in ["", "-wal", "-shm"] {
                    let _ = std::fs::remove_file(format!("{}{ext}", db.display()));
                }
            }
            let report = index::index(&path, &db, &IndexOptions { threads, full_resolve: full })?;
            print_report(&report);
            let store = Store::open(&db)?;
            let sizes = store.table_sizes();
            if !sizes.is_empty() {
                let parts: Vec<String> =
                    sizes.iter().take(8).map(|(n, b)| format!("{n} {:.1}", mb(*b as u64))).collect();
                println!("tables    {} (MB)", parts.join(", "));
            }
        }
        Cmd::Watch { path, threads } => {
            let db = db_for(&cli.db, &path);
            let mut indexer = index::Indexer::open(&path, &db, IndexOptions { threads, full_resolve: false })?;
            let first = indexer.sync()?;
            println!(
                "indexed {} files in {} ms; watching {} (Ctrl-C to stop)",
                first.files_seen,
                first.total_ms,
                indexer.root().display()
            );
            let stop = std::sync::atomic::AtomicBool::new(false);
            watch::watch(&mut indexer, &WatchOptions::default(), &stop, |r| {
                println!(
                    "updated   {} parsed, {} removed, {} resolved{} in {} ms (parse {}, load {}, resolve {})",
                    r.files_parsed,
                    r.files_removed,
                    r.files_resolved,
                    if r.full_resolve { " (all)" } else { "" },
                    r.total_ms,
                    r.parse_ms,
                    r.load_ms,
                    r.resolve_ms
                );
            })?;
        }
        Cmd::Verify { path } => {
            let db = db_for(&cli.db, &path);
            let have = query::snapshot(&Store::open(&db)?)?;
            let fresh_db = std::env::temp_dir().join(format!("recon-verify-{}.db", std::process::id()));
            let t = Instant::now();
            index::index(&path, &fresh_db, &IndexOptions::default())?;
            let want = query::snapshot(&Store::open(&fresh_db)?)?;
            for ext in ["", "-wal", "-shm"] {
                let _ = std::fs::remove_file(format!("{}{ext}", fresh_db.display()));
            }
            let have_set: std::collections::HashSet<&String> = have.iter().collect();
            let want_set: std::collections::HashSet<&String> = want.iter().collect();
            let stale: Vec<&&String> = have_set.difference(&want_set).collect();
            let missing: Vec<&&String> = want_set.difference(&have_set).collect();
            for l in stale.iter().take(15) {
                println!("only in the index:  {l}");
            }
            for l in missing.iter().take(15) {
                println!("only in a fresh one: {l}");
            }
            println!(
                "-- {} lines compared in {} ms: {} only in the index, {} only in a fresh one",
                want.len(),
                t.elapsed().as_millis(),
                stale.len(),
                missing.len()
            );
            if !stale.is_empty() || !missing.is_empty() {
                std::process::exit(1);
            }
        }
        Cmd::Ask { path, questions, at, model } => ask::ask(&path, &db_for(&cli.db, &path), &questions, &at, &model.common())?,
        Cmd::Explain { path, what, model } => ask::explain(&path, &db_for(&cli.db, &path), &what, &model.common())?,
        Cmd::Walk { path, what, from, model } => ask::walk(&path, &db_for(&cli.db, &path), &what, from, &model.common())?,
        Cmd::Start { path, model } => ask::start(&path, &db_for(&cli.db, &path), &model.common())?,
        Cmd::Domains { path, model } => ask::domains(&path, &db_for(&cli.db, &path), &model.common())?,
        Cmd::Timeline { path, model } => ask::timeline(&path, &db_for(&cli.db, &path), &model.common())?,
        Cmd::Narrate { path, start, which, model } => ask::narrate(&path, &db_for(&cli.db, &path), &start, which, &model.common())?,
        Cmd::Entries { path } => {
            let store = Store::open(&db_for(&cli.db, &path))?;
            let found = query::entries(&store)?;
            for e in &found {
                println!("{:<8} {}  {}:{}  ({})", e.kind.label(), e.name, e.path, e.line, e.detail);
            }
            println!("-- {} entry points", found.len());
        }
        Cmd::Changes { path, since, branch, files, sum, model } => {
            let root = path.canonicalize()?;
            // Read only: an index that is not there is done without, not made.
            let store = Store::open_reader(&db_for(&cli.db, &path)).ok();
            let t = Instant::now();
            let since = match since {
                Some(s) => s,
                None if branch => recon_core::changes::branch_point(&root).unwrap_or_else(|| "HEAD".to_string()),
                None => "HEAD".to_string(),
            };
            let found = recon_core::changes::compare(&root, store.as_ref(), &since)?;
            if sum {
                drop(store);
                let since = format!("the commit \"{}\"", recon_core::changes::describe(&root, &found.base));
                return ask::changes(&root, &db_for(&cli.db, &path), since, &found, &model.common());
            }
            println!("since {}", recon_core::changes::describe(&root, &found.base));
            let out = recon_core::changes::text(&found, files);
            print!("{out}");
            println!("-- {:.1} ms, ≈{} tokens", t.elapsed().as_secs_f64() * 1000.0, query::approx_tokens(&out));
        }
        Cmd::Flows { path, start, limit } => {
            let store = Store::open(&db_for(&cli.db, &path))?;
            let t = Instant::now();
            let out = query::flows_text(&store, &start, limit)?;
            print!("{out}");
            println!("-- {:.1} ms, ≈{} tokens", t.elapsed().as_secs_f64() * 1000.0, query::approx_tokens(&out));
        }
        Cmd::Tables { path, table, limit } => {
            let store = Store::open(&db_for(&cli.db, &path))?;
            let t = Instant::now();
            let out = query::tables_text(&store, table.as_deref(), limit)?;
            print!("{out}");
            println!("-- {:.1} ms, ≈{} tokens", t.elapsed().as_secs_f64() * 1000.0, query::approx_tokens(&out));
        }
        Cmd::Map { path, at, edges } => {
            let store = Store::open(&db_for(&cli.db, &path))?;
            let t = Instant::now();
            let view = query::map(&store, &at)?;
            let elapsed = t.elapsed();
            for n in &view.nodes {
                let kind = match n.kind {
                    query::NodeKind::Package(k) => k.label(),
                    query::NodeKind::Dir | query::NodeKind::Root => "dir",
                    query::NodeKind::File => "file",
                };
                println!(
                    "{:<40} {:<14} {:>5} files {:>8} lines  {}{}",
                    n.name,
                    kind,
                    n.files,
                    n.loc,
                    n.lang.label(),
                    if n.tests { "  (tests)" } else { "" }
                );
            }
            for e in view.edges.iter().take(edges) {
                let by_name = if e.guess > 0 { format!("  (+{} by name only)", e.guess) } else { String::new() };
                println!("  {} → {}  ×{}{by_name}", view.nodes[e.from].name, view.nodes[e.to].name, e.weight);
            }
            println!(
                "-- {} nodes, {} dependencies ({} shown) in {:.1} ms",
                view.nodes.len(),
                view.edges.len(),
                view.edges.len().min(edges),
                elapsed.as_secs_f64() * 1000.0
            );
        }
        Cmd::Search { path, query, limit } => {
            let store = Store::open(&db_for(&cli.db, &path))?;
            let t = Instant::now();
            let hits = query::search(&store, &query, limit)?;
            let elapsed = t.elapsed();
            let mut out = String::new();
            for h in &hits {
                out.push_str(&format!("{}  {}:{}\n", h.sig, h.path, h.line));
            }
            print!("{out}");
            println!("-- {} hits in {:.1} ms, ≈{} tokens", hits.len(), elapsed.as_secs_f64() * 1000.0, query::approx_tokens(&out));
        }
        Cmd::Outline { path, file, budget } => {
            let store = Store::open(&db_for(&cli.db, &path))?;
            let out = query::outline(&store, &file, budget)?;
            print!("{out}");
            let source = std::fs::metadata(path.join(&file)).map(|m| m.len() as usize / 4).unwrap_or(0);
            println!("-- ≈{} tokens (the file itself is ≈{} tokens)", query::approx_tokens(&out), source);
        }
        Cmd::Sym { path, name, cap } => {
            let store = Store::open(&db_for(&cli.db, &path))?;
            let t = Instant::now();
            let out = query::neighbors(&store, &name, cap)?;
            print!("{out}");
            println!("-- {:.1} ms, ≈{} tokens", t.elapsed().as_secs_f64() * 1000.0, query::approx_tokens(&out));
        }
        Cmd::Trace { path, name, depth, budget } => {
            let store = Store::open(&db_for(&cli.db, &path))?;
            let t = Instant::now();
            let out = query::trace(&store, &name, depth, budget)?;
            print!("{out}");
            println!("-- {:.1} ms, ≈{} tokens", t.elapsed().as_secs_f64() * 1000.0, query::approx_tokens(&out));
        }
        Cmd::Dump { file, tree } => {
            let lang = Lang::from_path(&file).ok_or_else(|| anyhow::anyhow!("unsupported file type"))?;
            let src = std::fs::read(&file)?;
            if tree {
                println!("{}", recon_core::lang::dump(lang, &src));
            } else {
                let ex = recon_core::lang::extract(lang, &src);
                println!("file flags={}", ex.flags);
                for (i, s) in ex.syms.iter().enumerate() {
                    println!(
                        "sym {i} parent={:?} {:?} {} L{}-{} flags={} | {} | {} | {}",
                        s.parent, s.kind, s.name, s.start_line, s.end_line, s.flags, s.sig, s.doc, s.extra
                    );
                }
                for i in &ex.imports {
                    println!("import module={:?} name={:?} alias={:?} flags={}", i.module, i.name, i.alias, i.flags);
                }
                for r in &ex.refs {
                    println!("ref from={:?} {:?} {} qual={:?} x{}", r.from, r.kind, r.name, r.qual, r.count);
                }
            }
        }
    }
    Ok(())
}
