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
    /// List where execution starts: programs, declared commands, library roots.
    Entries { path: PathBuf },
    /// Show the paths from an entry point or function to code that leaves the
    /// process (database, network, filesystem, queue, process).
    Flows {
        path: PathBuf,
        /// An entry point's name, a file path, a function, or `Type::method`.
        start: String,
        #[arg(long, default_value_t = 8)]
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
        Cmd::Entries { path } => {
            let store = Store::open(&db_for(&cli.db, &path))?;
            let found = query::entries(&store)?;
            for e in &found {
                println!("{:<8} {}  {}:{}  ({})", e.kind.label(), e.name, e.path, e.line, e.detail);
            }
            println!("-- {} entry points", found.len());
        }
        Cmd::Flows { path, start, limit } => {
            let store = Store::open(&db_for(&cli.db, &path))?;
            let t = Instant::now();
            let out = query::flows_text(&store, &start, limit)?;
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
