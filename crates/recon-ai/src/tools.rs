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
/// How many of the functions that write a table, and how many of those that
/// read it, are listed. The rest are counted.
const TABLE_USERS: (usize, usize) = (8, 5);
/// The same for the entry points that come to it. Asked which routes write a
/// table and shown six of ten, the model spent five more lookups after the
/// other four and did not find them all, so most tables are listed whole.
const TABLE_WAYS: (usize, usize) = (12, 6);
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
        one("search", "Find symbols by name, by a word inside a name, or by doc comment. For a database table's name, also what reads and writes it: functions, and the routes and programs that reach it.", "query", "Words to look for."),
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
                let mut out: String = hits.iter().map(|h| format!("{}  {}:{}\n", h.sig, h.path, h.line)).collect();
                // A database table is seldom a symbol, so what touches one of
                // that name is said here.
                if let Some(table) = table_named(key) {
                    out.push_str(&table_said(store, table)?);
                }
                if out.is_empty() { "No symbols match.".to_string() } else { out }
            }
            "outline" => query::outline(store, key, OUTLINE_TOKENS)?,
            "neighbors" => query::neighbors(store, key, NEIGHBORS_PER_SIDE)?,
            "trace" => query::trace(store, key, TRACE_DEPTH, TRACE_TOKENS)?,
            _ => query::read(store, &self.root, key, READ_LINES)?,
        })
    }
}

/// The word of a search that may name a table: the only word there is, or
/// the only one left of "routes that write the Booking table".
fn table_named(query: &str) -> Option<&str> {
    const AROUND: [&str; 24] = [
        "table", "tables", "database", "db", "model", "route", "routes", "endpoint", "endpoints", "function", "functions", "read", "reads", "write", "writes",
        "which", "what", "that", "the", "a", "to", "from", "and", "or",
    ];
    let mut words = query.split_whitespace().map(|w| w.trim_matches(|c: char| !c.is_alphanumeric() && c != '_')).filter(|w| !w.is_empty());
    let (first, more) = (words.next()?, words.clone().next().is_some());
    if !more {
        return Some(first);
    }
    let mut left = std::iter::once(first).chain(words).filter(|w| !AROUND.contains(&w.to_ascii_lowercase().as_str()));
    let named = left.next()?;
    left.next().is_none().then_some(named)
}

/// What touches a table, and which entry points come to it, each with the
/// function it starts in and the one that touches the table, so that an
/// answer can cite both without looking further. Empty if nothing touches a
/// table of that name.
fn table_said(store: &Store, table: &str) -> Result<String> {
    if query::touchers(store, table)?.is_empty() {
        return Ok(String::new());
    }
    let reach = query::reach_table(store, table)?;
    let mut out = String::new();
    // The functions that entry points come to say more than seeds and tools.
    let ends: Vec<i64> = reach.ways.iter().map(|w| w.way.target).collect();
    for (what, bit, most) in [("written", WRITES, TABLE_USERS.0), ("read", READS, TABLE_USERS.1), ("used", 0, TABLE_USERS.1)] {
        let mut by: Vec<_> = reach.touchers.iter().filter(|t| if bit == 0 { t.access == 0 } else { t.access & bit != 0 }).collect();
        by.sort_by_key(|t| !ends.contains(&t.node));
        if by.is_empty() {
            continue;
        }
        let named: Vec<String> = by.iter().take(most).map(|t| format!("{} ({}:{})", t.name, t.path, t.line)).collect();
        let more = if by.len() > most { format!(" (+{} more)", by.len() - most) } else { String::new() };
        out.push_str(&format!("table {table} is {what} by {}{more}\n", named.join(", ")));
    }
    let (writing, other): (Vec<_>, Vec<_>) = reach.ways.iter().partition(|w| w.access & WRITES != 0);
    for (what, ways, most) in [("write it", writing, TABLE_WAYS.0), ("read or use it and do not write it", other, TABLE_WAYS.1)] {
        if ways.is_empty() {
            continue;
        }
        out.push_str(&format!("routes and programs that {what}: {}\n", ways.len()));
        for w in ways.iter().take(most) {
            let hops = &w.way.hops;
            let (Some(first), Some(last)) = (hops.first(), hops.last()) else { continue };
            let end = if hops.len() > 1 { format!(" \u{2192} {}", last.name) } else { String::new() };
            out.push_str(&format!("  {}  {} ({}:{}){end}\n", w.way.entry.name, first.name, first.path, first.line));
        }
        if ways.len() > most {
            out.push_str(&format!("  (+{} more; no lookup lists them, but the user has them all on the page of that table)\n", ways.len() - most));
        }
    }
    if reach.ways.is_empty() {
        out.push_str("no route or program is known to reach it\n");
    }
    if reach.maybe > 0 {
        out.push_str(&format!("{} more may reach it (name match)\n", reach.maybe));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_table_is_picked_out_of_a_search() {
        assert_eq!(table_named("Booking"), Some("Booking"));
        // A table may be called what is otherwise a word around one.
        assert_eq!(table_named("model"), Some("model"));
        assert_eq!(table_named("routes that write the `Booking` table"), Some("Booking"));
        assert_eq!(table_named("booking confirm handler"), None);
        assert_eq!(table_named("read table"), None);
        assert_eq!(table_named("  "), None);
    }
}
