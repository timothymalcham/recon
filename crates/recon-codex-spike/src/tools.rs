//! The four tools the model gets, answered from the index. Every limit on what
//! reaches the model is enforced here, not requested in the prompt.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::Result;
use recon_core::query;
use recon_core::store::Store;
use serde_json::{Value, json};

const MAX_CALLS: usize = 6;
const MAX_RESULT_TOKENS: usize = 8_000;
const SEARCH_HITS: usize = 8;
const OUTLINE_TOKENS: usize = 500;
const NEIGHBORS_PER_SIDE: usize = 10;
const READ_LINES: usize = 60;
const MAX_ITEMS: usize = 3;
const TRACE_DEPTH: usize = 4;
const TRACE_TOKENS: usize = 500;

pub struct Tools {
    store: Store,
    root: PathBuf,
    /// Calls already answered in this thread, so a repeat costs a pointer, not the content.
    seen: HashMap<String, usize>,
    calls: usize,
    pub result_tokens: usize,
    /// One line per call, for the report.
    pub log: Vec<String>,
}

/// Tool definitions sent on `thread/start`. Descriptions are terse because the
/// model pays for them on every request. Every tool but `search` takes up to
/// three items, so one round trip can settle several lookups.
pub fn specs() -> Value {
    let one = |name: &str, description: &str, arg: &str, arg_doc: &str| {
        let items = if name == "search" {
            json!({ "type": "string", "description": arg_doc })
        } else {
            json!({ "type": "array", "items": { "type": "string" }, "maxItems": MAX_ITEMS, "description": arg_doc })
        };
        json!({
            "type": "function",
            "name": name,
            "description": description,
            "inputSchema": {
                "type": "object",
                "properties": { arg: items },
                "required": [arg],
                "additionalProperties": false,
            },
        })
    };
    json!([
        one("search", "Find symbols by name, by a word inside a name, or by doc comment.", "query", "Words to look for."),
        one("trace", "The call tree below a function, several levels deep.", "symbols", "Names, or Type::method."),
        one("neighbors", "What a symbol calls and what calls it.", "symbols", "Names, or Type::method."),
        one("outline", "What a file defines: signatures with line numbers.", "paths", "File paths relative to the repository root."),
        one("read", "Source for a symbol or a line span, at most 60 lines each.", "targets", "Names, Type::method, or path:start-end."),
    ])
}

impl Tools {
    pub fn open(db: &Path, root: &Path) -> Result<Tools> {
        Ok(Tools {
            store: Store::open(db)?,
            root: root.to_path_buf(),
            seen: HashMap::new(),
            calls: 0,
            result_tokens: 0,
            log: Vec::new(),
        })
    }

    pub fn call(&mut self, name: &str, args: &Value) -> String {
        let field = match name {
            "search" => "query",
            "trace" | "neighbors" => "symbols",
            "outline" => "paths",
            "read" => "targets",
            _ => return format!("There is no tool named {name}."),
        };
        let items: Vec<String> = match args.get(field) {
            Some(Value::String(s)) => vec![s.trim().to_string()],
            Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).map(|s| s.trim().to_string()).collect(),
            _ => Vec::new(),
        };
        let items: Vec<String> = items.into_iter().filter(|s| !s.is_empty()).take(MAX_ITEMS).collect();
        let text = if items.is_empty() {
            format!("Missing argument: {field}.")
        } else if self.calls >= MAX_CALLS || self.result_tokens >= MAX_RESULT_TOKENS {
            "Tool budget for this question is used up. Answer now from what you have.".to_string()
        } else {
            self.calls += 1;
            let mut out = String::new();
            for item in &items {
                let id = format!("{name} {item}");
                if !out.is_empty() {
                    out.push('\n');
                }
                match self.seen.get(&id) {
                    Some(n) => out.push_str(&format!("{item}: already shown in tool call {n}.\n")),
                    None => {
                        self.seen.insert(id, self.calls);
                        out.push_str(&self.run(name, item).unwrap_or_else(|e| format!("Not found: {e}.\n")));
                    }
                }
            }
            out
        };
        let tokens = query::approx_tokens(&text);
        self.result_tokens += tokens;
        self.log.push(format!("{name} {}  -> ≈{tokens} tokens", items.join(", ")));
        text
    }

    fn run(&self, name: &str, key: &str) -> Result<String> {
        Ok(match name {
            "search" => {
                let hits = query::search(&self.store, key, SEARCH_HITS)?;
                if hits.is_empty() {
                    return Ok("No symbols match.".to_string());
                }
                hits.iter().map(|h| format!("{}  {}:{}\n", h.sig, h.path, h.line)).collect()
            }
            "outline" => query::outline(&self.store, key, OUTLINE_TOKENS)?,
            "neighbors" => query::neighbors(&self.store, key, NEIGHBORS_PER_SIDE)?,
            "trace" => query::trace(&self.store, key, TRACE_DEPTH, TRACE_TOKENS)?,
            _ => query::read(&self.store, &self.root, key, READ_LINES)?,
        })
    }
}
