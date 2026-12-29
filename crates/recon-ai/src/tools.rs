//! The six tools the model gets. Five are answered from the index; the
//! sixth, `show`, points at things on the user's map. Every limit on what
//! reaches the model is enforced here.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::Result;
use recon_core::model::{READS, WRITES};
use recon_core::query::{self, Place};
use recon_core::store::Store;
use serde_json::{Value, json};

pub const MAX_CALLS: usize = 6;
pub const MAX_RESULT_TOKENS: usize = 8_000;
const SEARCH_HITS: usize = 8;
/// How many of the functions that read, or write, a table are named.
const TABLE_USERS: usize = 8;
const OUTLINE_TOKENS: usize = 500;
const NEIGHBORS_PER_SIDE: usize = 10;
const READ_LINES: usize = 60;
const MAX_ITEMS: usize = 3;
const TRACE_DEPTH: usize = 4;
const TRACE_TOKENS: usize = 500;
/// `show` costs the model almost nothing, so it has its own small allowance
/// instead of using up a lookup.
const MAX_SHOWS: usize = 2;
const SHOW_ITEMS: usize = 8;

/// One tool call as it went: what was asked and exactly what was sent back.
#[derive(Clone, Debug)]
pub struct Call {
    pub name: String,
    pub items: Vec<String>,
    pub result: String,
    pub tokens: usize,
}

pub struct Tools {
    db: PathBuf,
    root: PathBuf,
    store: Option<Store>,
    /// What this thread has already been shown, so a repeat costs a pointer
    /// and not the content. Kept for the life of the thread.
    seen: HashMap<String, usize>,
    /// Lookups answered in the thread so far; a repeat points back by this number.
    answered: usize,
    calls: usize,
    shows: usize,
    result_tokens: usize,
    max_calls: usize,
    /// The calls of the question being answered.
    pub log: Vec<Call>,
}

/// Tool definitions sent on `thread/start`. Descriptions are terse because the
/// model pays for them on every request. Every lookup but `search` takes up
/// to three items, so one round trip can settle several.
pub fn specs() -> Value {
    let one = |name: &str, description: &str, arg: &str, arg_doc: &str| {
        let items = match name {
            "search" => json!({ "type": "string", "description": arg_doc }),
            "show" => json!({ "type": "array", "items": { "type": "string" }, "maxItems": SHOW_ITEMS, "description": arg_doc }),
            _ => json!({ "type": "array", "items": { "type": "string" }, "maxItems": MAX_ITEMS, "description": arg_doc }),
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
        one("show", "Point at places on the user's map, in the order the answer walks through them.", "places", "Names, Type::method, or paths."),
    ])
}

impl Tools {
    pub fn new(db: &Path, root: &Path) -> Tools {
        Tools {
            db: db.to_path_buf(),
            root: root.to_path_buf(),
            store: None,
            seen: HashMap::new(),
            answered: 0,
            calls: 0,
            shows: 0,
            result_tokens: 0,
            max_calls: MAX_CALLS,
            log: Vec::new(),
        }
    }

    /// Starts a new question: the allowance is whole again and the index is
    /// opened afresh, since it may have been rebuilt. What the thread has
    /// seen is kept.
    pub fn begin(&mut self, max_calls: usize) -> Result<()> {
        self.store = Some(Store::open_reader(&self.db)?);
        self.calls = 0;
        self.shows = 0;
        self.result_tokens = 0;
        self.max_calls = max_calls;
        self.log.clear();
        Ok(())
    }

    /// Starts a request that is given no lookups at all. The index is
    /// opened if there is one and need not be: what such a request is
    /// about was worked out before it was sent.
    pub fn begin_without_lookups(&mut self) {
        self.store = Store::open_reader(&self.db).ok();
        self.calls = 0;
        self.shows = 0;
        self.result_tokens = 0;
        self.max_calls = 0;
        self.log.clear();
    }

    /// Ends the question's lookups here: the next one is refused, and the
    /// model is told to answer from what it has.
    pub fn end_budget(&mut self) {
        self.max_calls = self.calls;
    }

    /// Forgets what the thread was shown, for when a new thread starts.
    pub fn forget(&mut self) {
        self.seen.clear();
        self.answered = 0;
    }

    pub fn result_tokens(&self) -> usize {
        self.result_tokens
    }

    pub fn store(&self) -> Option<&Store> {
        self.store.as_ref()
    }

    /// Answers one call. Returns the text for the model and, for `show`, the
    /// places to point at.
    pub fn call(&mut self, name: &str, args: &Value) -> (String, Vec<Place>) {
        let field = match name {
            "search" => "query",
            "trace" | "neighbors" => "symbols",
            "outline" => "paths",
            "read" => "targets",
            "show" => "places",
            _ => return (format!("There is no tool named {name}."), Vec::new()),
        };
        let most = if name == "show" { SHOW_ITEMS } else { MAX_ITEMS };
        let items: Vec<String> = match args.get(field) {
            Some(Value::String(s)) => vec![s.trim().to_string()],
            Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).map(|s| s.trim().to_string()).collect(),
            _ => Vec::new(),
        };
        let items: Vec<String> = items.into_iter().filter(|s| !s.is_empty()).take(most).collect();
        let mut places = Vec::new();
        let text = if items.is_empty() {
            format!("Missing argument: {field}.")
        } else if name == "show" {
            self.show(&items, &mut places)
        } else if self.calls >= self.max_calls || self.result_tokens >= MAX_RESULT_TOKENS {
            "Tool budget for this question is used up. Answer now from what you have.".to_string()
        } else {
            self.calls += 1;
            self.answered += 1;
            let mut out = String::new();
            for item in &items {
                let id = format!("{name} {item}");
                if !out.is_empty() {
                    out.push('\n');
                }
                match self.seen.get(&id) {
                    Some(n) => out.push_str(&format!("{item}: already shown in tool call {n}.\n")),
                    None => {
                        self.seen.insert(id, self.answered);
                        out.push_str(&self.run(name, item).unwrap_or_else(|e| format!("Not found: {e}.\n")));
                    }
                }
            }
            out
        };
        let tokens = query::approx_tokens(&text);
        self.result_tokens += tokens;
        self.log.push(Call { name: name.to_string(), items, result: text.clone(), tokens });
        (text, places)
    }

    fn show(&mut self, items: &[String], places: &mut Vec<Place>) -> String {
        if self.shows >= MAX_SHOWS {
            return "Already shown.".to_string();
        }
        self.shows += 1;
        let mut missing = Vec::new();
        for item in items {
            match self.store.as_ref().map(|s| query::place(s, item)) {
                Some(Ok(place)) => places.push(place),
                _ => missing.push(item.as_str()),
            }
        }
        if missing.is_empty() { "ok".to_string() } else { format!("ok; not on the map: {}", missing.join(", ")) }
    }

    fn run(&self, name: &str, key: &str) -> Result<String> {
        let Some(store) = &self.store else { anyhow::bail!("the index is not open") };
        Ok(match name {
            "search" => {
                let hits = query::search(store, key, SEARCH_HITS)?;
                // A database table is seldom a symbol, so what touches one of
                // that name is said here.
                let touching = if key.contains(char::is_whitespace) { Vec::new() } else { query::touchers(store, key)? };
                if hits.is_empty() && touching.is_empty() {
                    return Ok("No symbols match.".to_string());
                }
                let mut out: String = hits.iter().map(|h| format!("{}  {}:{}\n", h.sig, h.path, h.line)).collect();
                for (what, bit) in [("written", WRITES), ("read", READS)] {
                    let by: Vec<&str> = touching.iter().filter(|t| t.access & bit != 0).map(|t| t.name.as_str()).collect();
                    if !by.is_empty() {
                        let more = if by.len() > TABLE_USERS { format!(" (+{} more)", by.len() - TABLE_USERS) } else { String::new() };
                        out.push_str(&format!("table {key} is {what} by {}{more}\n", by[..by.len().min(TABLE_USERS)].join(", ")));
                    }
                }
                out
            }
            "outline" => query::outline(store, key, OUTLINE_TOKENS)?,
            "neighbors" => query::neighbors(store, key, NEIGHBORS_PER_SIDE)?,
            "trace" => query::trace(store, key, TRACE_DEPTH, TRACE_TOKENS)?,
            _ => query::read(store, &self.root, key, READ_LINES)?,
        })
    }
}
