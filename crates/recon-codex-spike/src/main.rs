//! Chat spike: ask Codex one question about an indexed repository through
//! `codex app-server`, and report what it cost.
//!
//! Three thread setups, to compare their token use on the same question:
//! - `isolated`: Recon's instructions and five tools only (`isolatedDynamicTools`).
//! - `lean`: the same instructions and tools on a normal thread, with Codex's
//!   own tools switched off by config. Works on servers without isolation.
//! - `default`: plain Codex in the repository, as the user has it configured.

mod client;
mod tools;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use clap::{Parser, ValueEnum};
use serde_json::{Value, json};

use client::{Client, Incoming};
use tools::Tools;

#[derive(Clone, Copy, PartialEq, ValueEnum)]
enum Mode {
    Isolated,
    Lean,
    Default,
}

#[derive(Parser)]
struct Cli {
    /// Repository root. Must already be indexed into `--db`.
    #[arg(long)]
    repo: PathBuf,
    #[arg(long)]
    db: PathBuf,
    #[arg(long, value_enum)]
    mode: Mode,
    #[arg(long)]
    question: String,
    /// Model id. Omitted uses the user's Codex default.
    #[arg(long)]
    model: Option<String>,
    /// Reasoning effort for the turn. Omitted uses the user's Codex default.
    #[arg(long)]
    effort: Option<String>,
    /// The Codex binary to run.
    #[arg(long, default_value = "codex")]
    codex: PathBuf,
    /// Write every protocol message to this file.
    #[arg(long)]
    raw_log: Option<PathBuf>,
    /// Give up on the turn after this many seconds.
    #[arg(long, default_value_t = 300)]
    timeout: u64,
}

/// Replaces Codex's built-in prompt. Kept short on purpose: it is paid for on
/// every request of every thread.
const BASE_INSTRUCTIONS: &str = "You are Recon's guide to one codebase. You help a developer understand its \
architecture and code flow.

You cannot see files directly. A local index answers through five tools: search finds symbols, trace shows the \
call tree below a function, neighbors shows what a symbol calls and what calls it, outline lists what a file \
defines, read returns source for a symbol or line span. Results are small by design.

Start questions about flow with trace. Every tool but search takes up to three items: ask for everything you \
need in one call rather than one item at a time. Read source only for the few functions the answer turns on.

A line marked (name match) was matched by name only and may be wrong; say so if an answer depends on it.

Answer in a few short paragraphs. Name each function or type you rely on with its file and line, like \
`Type::method` (path/file.rs:120). Never describe code you have not been shown. If the tools did not show \
enough to answer, say what is missing.";

const DEVELOPER_INSTRUCTIONS: &str = "You have at most 6 tool calls for this question. When a tool reports \
that the budget is used up, answer from what you have.";

/// Token counts for one model request, as Codex reports them.
#[derive(Clone, Copy, Default)]
struct Usage {
    input: i64,
    cached: i64,
    output: i64,
    reasoning: i64,
}

impl Usage {
    fn from(v: &Value) -> Usage {
        let n = |k: &str| v.get(k).and_then(Value::as_i64).unwrap_or(0);
        Usage {
            input: n("inputTokens"),
            cached: n("cachedInputTokens"),
            output: n("outputTokens"),
            reasoning: n("reasoningOutputTokens"),
        }
    }
}

fn thread_params(cli: &Cli) -> Value {
    let mut p = json!({
        "cwd": cli.repo,
        "ephemeral": true,
        "approvalPolicy": "never",
        "sandbox": "read-only",
    });
    if let Some(m) = &cli.model {
        p["model"] = json!(m);
    }
    if cli.mode != Mode::Default {
        p["baseInstructions"] = json!(BASE_INSTRUCTIONS);
        p["developerInstructions"] = json!(DEVELOPER_INSTRUCTIONS);
        p["dynamicTools"] = tools::specs();
        p["environments"] = json!([]);
    }
    match cli.mode {
        Mode::Isolated => p["isolatedDynamicTools"] = json!(true),
        Mode::Lean => {
            p["config"] = json!({
                "features.shell_tool": false,
                "features.view_image": false,
                "web_search": "disabled",
                "mcp_servers": {},
            });
        }
        Mode::Default => {}
    }
    p
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let repo = cli.repo.canonicalize()?;
    let mut tools = Tools::open(&cli.db, &repo)?;
    let mut client = Client::spawn(&cli.codex, cli.raw_log.as_deref())?;

    let init = client.call(
        "initialize",
        json!({
            "clientInfo": { "name": "recon-spike", "title": "Recon spike", "version": env!("CARGO_PKG_VERSION") },
            "capabilities": { "experimentalApi": true },
        }),
    )?;
    client.notify("initialized", json!({}))?;
    println!("server    {}", init.get("userAgent").and_then(Value::as_str).unwrap_or("(unknown)"));

    let account = client.call("account/read", json!({}))?;
    let kind = account.pointer("/account/type").and_then(Value::as_str).unwrap_or("none");
    if kind == "none" {
        bail!("Codex is not signed in; run `codex login` first");
    }
    println!("account   {kind}");

    let started = client.call("thread/start", thread_params(&cli))?;
    let thread = started.pointer("/thread/id").and_then(Value::as_str).ok_or_else(|| anyhow!("no thread id"))?.to_string();
    println!("model     {}", started.get("model").and_then(Value::as_str).unwrap_or("?"));
    if let Some(e) = started.get("reasoningEffort").and_then(Value::as_str) {
        println!("effort    {} (thread default)", e);
    }
    if cli.mode == Mode::Isolated && started.get("isolatedDynamicTools").and_then(Value::as_bool) != Some(true) {
        bail!("this Codex did not confirm an isolated thread; it needs codex-cli 0.179.0 or later");
    }
    let sources = started.get("instructionSources").and_then(Value::as_array).map(|a| a.len()).unwrap_or(0);
    println!("thread    {} instruction files loaded by Codex", sources);

    let mut turn = json!({ "threadId": thread, "input": [{ "type": "text", "text": cli.question }] });
    if let Some(e) = &cli.effort {
        turn["effort"] = json!(e);
    }
    let t = Instant::now();
    client.call("turn/start", turn)?;

    // One entry per model request in the turn.
    let mut requests: Vec<Usage> = Vec::new();
    let mut answer = String::new();
    let mut other_tools: Vec<String> = Vec::new();
    let deadline = t + Duration::from_secs(cli.timeout);
    let mut error: Option<String> = None;
    loop {
        let Some(msg) = client.next(deadline)? else {
            error = Some(format!("no turn/completed within {} s", cli.timeout));
            break;
        };
        match msg {
            Incoming::Request { id, method, params } => match method.as_str() {
                "item/tool/call" => {
                    let name = params.get("tool").and_then(Value::as_str).unwrap_or("");
                    let text = tools.call(name, params.get("arguments").unwrap_or(&Value::Null));
                    client.respond(id, json!({ "success": true, "contentItems": [{ "type": "inputText", "text": text }] }))?;
                }
                // The spike never lets Codex change anything or reach outside the repository.
                "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
                    client.respond(id, json!({ "decision": "decline" }))?;
                }
                _ => client.respond_error(id, &format!("recon-spike does not handle {method}"))?,
            },
            Incoming::Notification { method, params } => match method.as_str() {
                "thread/tokenUsage/updated" => {
                    if let Some(last) = params.pointer("/tokenUsage/last") {
                        requests.push(Usage::from(last));
                    }
                }
                "item/agentMessage/delta" => {
                    answer.push_str(params.get("delta").and_then(Value::as_str).unwrap_or(""));
                }
                "item/completed" => {
                    let item = &params["item"];
                    match item.get("type").and_then(Value::as_str) {
                        // Keep only the last message: earlier ones are progress notes.
                        Some("agentMessage") => {
                            if let Some(text) = item.get("text").and_then(Value::as_str) {
                                answer = text.to_string();
                            }
                        }
                        Some("commandExecution") => {
                            let cmd = item.get("command").map(|c| c.to_string()).unwrap_or_default();
                            let out = item.get("aggregatedOutput").and_then(Value::as_str).unwrap_or("");
                            other_tools.push(format!("shell  {}  -> ≈{} tokens", clip(&cmd, 90), out.len() / 4));
                        }
                        Some("mcpToolCall") => {
                            let server = item.get("server").and_then(Value::as_str).unwrap_or("?");
                            let tool = item.get("tool").and_then(Value::as_str).unwrap_or("?");
                            other_tools.push(format!("mcp    {server}/{tool}"));
                        }
                        Some(kind @ ("webSearch" | "fileChange" | "collabAgentToolCall")) => {
                            other_tools.push(kind.to_string());
                        }
                        _ => {}
                    }
                }
                "error" => error = Some(params.to_string()),
                "turn/completed" => {
                    if let Some(e) = params.pointer("/turn/error").filter(|e| !e.is_null()) {
                        error = Some(e.to_string());
                    }
                    break;
                }
                _ => {}
            },
        }
    }
    let elapsed = t.elapsed();

    println!("\n--- answer\n{}\n", answer.trim());
    println!("--- tool calls");
    for line in tools.log.iter().chain(other_tools.iter()) {
        println!("  {line}");
    }
    if tools.log.is_empty() && other_tools.is_empty() {
        println!("  (none)");
    }
    println!("\n--- model requests (tokens)");
    println!("  {:>3}  {:>8}  {:>8}  {:>8}  {:>9}", "#", "input", "cached", "output", "reasoning");
    for (i, u) in requests.iter().enumerate() {
        println!("  {:>3}  {:>8}  {:>8}  {:>8}  {:>9}", i + 1, u.input, u.cached, u.output, u.reasoning);
    }
    let sum = |f: fn(&Usage) -> i64| requests.iter().map(f).sum::<i64>();
    let (input, cached, output) = (sum(|u| u.input), sum(|u| u.cached), sum(|u| u.output));
    println!(
        "\n--- total\n  first request input {}\n  input {} (of which cached {}, uncached {})\n  output {} (of which reasoning {})\n  tool results ≈{} tokens over {} calls\n  wall time {:.1} s",
        requests.first().map(|u| u.input).unwrap_or(0),
        input,
        cached,
        input - cached,
        output,
        sum(|u| u.reasoning),
        tools.result_tokens,
        tools.log.len() + other_tools.len(),
        elapsed.as_secs_f64(),
    );
    if let Some(e) = error {
        bail!("turn failed: {e}");
    }
    Ok(())
}

fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max { s.to_string() } else { format!("{}…", s.chars().take(max).collect::<String>()) }
}
