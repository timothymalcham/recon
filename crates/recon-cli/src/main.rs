use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::Result;
use clap::{Parser, Subcommand};
use recon_core::index::{self, IndexOptions, IndexReport};
use recon_core::model::Lang;
use recon_core::query;
use recon_core::store::Store;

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
        "files     {} seen, {} parsed, {} removed, {} skipped",
        r.files_seen, r.files_parsed, r.files_removed, r.files_skipped
    );
    println!("source    {:.1} MB, {} lines", mb(r.source_bytes), r.loc);
    println!(
        "index     {} symbols, {} imports, {} refs, {} edges, {} file deps",
        r.symbols, r.imports, r.refs, r.edges, r.file_deps
    );
    println!(
        "time      {} ms total (scan {}, parse+write {}, resolve {}) on {} threads",
        r.total_ms, r.scan_ms, r.parse_ms, r.resolve_ms, r.threads
    );
    println!(
        "disk      {:.1} MB index = {:.0}% of source size",
        mb(r.db_bytes),
        100.0 * r.db_bytes as f64 / r.source_bytes.max(1) as f64
    );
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
        Cmd::Index { path, threads, fresh } => {
            let db = db_for(&cli.db, &path);
            if fresh {
                for ext in ["", "-wal", "-shm"] {
                    let _ = std::fs::remove_file(format!("{}{ext}", db.display()));
                }
            }
            let report = index::index(&path, &db, &IndexOptions { threads })?;
            print_report(&report);
            let store = Store::open(&db)?;
            let sizes = store.table_sizes();
            if !sizes.is_empty() {
                let parts: Vec<String> =
                    sizes.iter().take(8).map(|(n, b)| format!("{n} {:.1}", mb(*b as u64))).collect();
                println!("tables    {} (MB)", parts.join(", "));
            }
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
