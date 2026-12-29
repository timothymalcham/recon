//! Tree-sitter extraction. Each language walks its syntax tree once and emits
//! symbols, imports and references. The tree is dropped as soon as the walk ends.

mod js;
mod python;
mod rust;
pub mod sql;

use std::cell::RefCell;
use std::collections::HashMap;

use tree_sitter::{Node, Parser};

use crate::model::*;

pub const SIG_CAP: usize = 200;
pub const DOC_CAP: usize = 280;

pub struct Ctx<'a> {
    pub src: &'a [u8],
    pub out: FileExtract,
    stack: Vec<(usize, u32)>,
}

impl<'a> Ctx<'a> {
    pub fn text(&self, n: Node) -> &'a str {
        n.utf8_text(self.src).unwrap_or("")
    }

    pub fn field_text(&self, n: Node, field: &str) -> &'a str {
        n.child_by_field_name(field).map(|c| self.text(c)).unwrap_or("")
    }

    pub fn cur(&self) -> Option<u32> {
        self.stack.last().map(|s| s.1)
    }

    pub fn cur_kind(&self) -> Option<SymKind> {
        self.cur().map(|i| self.out.syms[i as usize].kind)
    }

    /// The innermost enclosing class.
    pub fn enclosing_class(&self) -> Option<u32> {
        self.stack.iter().rev().map(|s| s.1).find(|i| self.out.syms[*i as usize].kind == SymKind::Class)
    }

    /// The innermost enclosing function or method symbol.
    pub fn enclosing_fn(&self) -> Option<u32> {
        self.stack
            .iter()
            .rev()
            .map(|s| s.1)
            .find(|i| matches!(self.out.syms[*i as usize].kind, SymKind::Function | SymKind::Method))
    }

    /// True when no symbol encloses the current node, or only modules do.
    pub fn at_module_level(&self) -> bool {
        self.stack.iter().all(|s| self.out.syms[s.1 as usize].kind == SymKind::Module)
    }

    /// Adds a symbol. With `scope` set, later nodes inside `node` are attributed to it.
    #[allow(clippy::too_many_arguments)]
    pub fn add_sym(
        &mut self,
        node: Node,
        kind: SymKind,
        name: &str,
        sig: String,
        doc: String,
        flags: u8,
        scope: bool,
    ) -> u32 {
        let idx = self.out.syms.len() as u32;
        self.out.syms.push(Sym {
            kind,
            name: name.to_string(),
            parent: self.cur(),
            sig,
            doc,
            extra: String::new(),
            start_line: node.start_position().row as u32 + 1,
            end_line: node.end_position().row as u32 + 1,
            flags,
        });
        if scope {
            self.stack.push((node.id(), idx));
        }
        idx
    }

    pub fn add_ref(&mut self, kind: RefKind, name: &str, qual: &str, node: Node) {
        if name.is_empty() {
            return;
        }
        self.out.refs.push(Ref {
            from: self.cur(),
            kind,
            name: name.to_string(),
            qual: qual.to_string(),
            line: node.start_position().row as u32 + 1,
            count: 1,
        });
    }

    /// Notes a place that seems to ask something of a database table. The
    /// same thing asked twice in one function is one entry.
    pub fn add_ask(&mut self, how: AskHow, name: &str, verb: &str, access: u8, node: Node) {
        if name.is_empty() || name.len() > 80 {
            return;
        }
        let from = self.cur();
        if let Some(same) = self.out.asks.iter_mut().rev().take(40).find(|a| a.from == from && a.how == how && a.name == name && a.verb == verb) {
            same.access |= access;
            return;
        }
        let line = node.start_position().row as u32 + 1;
        self.out.asks.push(Ask { from, how, name: name.to_string(), verb: verb.to_string(), access, line });
    }

    /// Notes the tables named in a piece of SQL.
    pub fn add_sql(&mut self, sql: &str, node: Node) {
        for (name, access) in sql::tables(sql) {
            self.add_ask(AskHow::Table, &name, "sql", access, node);
        }
    }

    pub fn add_import(&mut self, module: &str, name: &str, alias: &str, flags: u8, node: Node) {
        self.out.imports.push(Import {
            module: module.to_string(),
            name: name.to_string(),
            alias: alias.to_string(),
            flags,
            line: node.start_position().row as u32 + 1,
        });
    }

    /// Source text from the start of `node` to the start of `body`, on one line.
    pub fn sig(&self, node: Node, body: Option<Node>) -> String {
        let end = body.map(|b| b.start_byte()).unwrap_or(node.end_byte());
        let raw = std::str::from_utf8(&self.src[node.start_byte()..end]).unwrap_or("");
        collapse(raw, SIG_CAP)
    }
}

pub trait Visitor {
    /// Inspect one node. Return false to skip its children.
    fn visit(&mut self, n: Node, cx: &mut Ctx) -> bool;
}

fn walk<V: Visitor>(root: Node, cx: &mut Ctx, v: &mut V) {
    let mut cursor = root.walk();
    loop {
        let descend = v.visit(cursor.node(), cx);
        if descend && cursor.goto_first_child() {
            continue;
        }
        loop {
            if cx.stack.last().map(|s| s.0) == Some(cursor.node().id()) {
                cx.stack.pop();
            }
            if cursor.goto_next_sibling() {
                break;
            }
            if !cursor.goto_parent() {
                return;
            }
        }
    }
}

/// Collapses runs of whitespace and truncates on a char boundary.
pub fn collapse(s: &str, cap: usize) -> String {
    let mut out = String::with_capacity(s.len().min(cap + 4));
    let mut space = false;
    for ch in s.chars() {
        if ch.is_whitespace() {
            space = !out.is_empty();
            continue;
        }
        if space {
            out.push(' ');
            space = false;
        }
        if out.len() + ch.len_utf8() > cap {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    let trimmed = out.trim_end_matches(|c| c == '{' || c == ':' || c == ' ').len();
    out.truncate(trimmed);
    out
}

/// First paragraph of a doc comment, markers stripped.
pub fn clean_doc(lines: impl Iterator<Item = String>) -> String {
    let mut out = String::new();
    for line in lines {
        let l = line
            .trim()
            .trim_start_matches("///")
            .trim_start_matches("//!")
            .trim_start_matches("/**")
            .trim_end_matches("*/")
            .trim_start_matches('*')
            .trim();
        if l.is_empty() {
            if out.is_empty() {
                continue;
            }
            break;
        }
        if l.starts_with('@') || l.starts_with("# ") {
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(l);
        if out.len() >= DOC_CAP {
            break;
        }
    }
    collapse(&out, DOC_CAP)
}

/// Keeps a receiver or path only when it is a short dotted/scoped name.
pub fn simple_qual(s: &str) -> &str {
    let ok = s.len() <= 64
        && !s.is_empty()
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'$' | b'?'));
    if ok { s } else { "" }
}

thread_local! {
    static PARSERS: RefCell<HashMap<Lang, Parser>> = RefCell::new(HashMap::new());
}

fn with_parser<T>(lang: Lang, f: impl FnOnce(&mut Parser) -> T) -> T {
    PARSERS.with(|p| {
        let mut map = p.borrow_mut();
        let parser = map.entry(lang).or_insert_with(|| {
            let mut parser = Parser::new();
            let language: tree_sitter::Language = match lang {
                Lang::Rust => tree_sitter_rust::LANGUAGE.into(),
                Lang::Python => tree_sitter_python::LANGUAGE.into(),
                Lang::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
                Lang::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
                Lang::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
            };
            parser.set_language(&language).expect("grammar ABI matches the tree-sitter runtime");
            parser
        });
        f(parser)
    })
}

pub fn extract(lang: Lang, src: &[u8]) -> FileExtract {
    let tree = with_parser(lang, |p| p.parse(src, None));
    let mut cx = Ctx { src, out: FileExtract::default(), stack: Vec::new() };
    cx.out.loc = src.iter().filter(|b| **b == b'\n').count() as u32 + 1;
    if src.starts_with(b"#!") {
        cx.out.flags |= F_ENTRY;
    }
    if let Some(tree) = tree {
        let root = tree.root_node();
        match lang {
            Lang::Rust => walk(root, &mut cx, &mut rust::RustV::default()),
            Lang::Python => walk(root, &mut cx, &mut python::PyV::default()),
            _ => walk(root, &mut cx, &mut js::JsV::default()),
        }
    }
    let mut out = cx.out;
    dedupe_refs(&mut out.refs);
    out
}

/// Debug helper: the syntax tree as an S-expression.
pub fn dump(lang: Lang, src: &[u8]) -> String {
    with_parser(lang, |p| p.parse(src, None)).map(|t| t.root_node().to_sexp()).unwrap_or_default()
}

/// One row per distinct (enclosing symbol, kind, name, qualifier), with a count.
fn dedupe_refs(refs: &mut Vec<Ref>) {
    let mut seen: HashMap<(Option<u32>, RefKind, String, String), usize> = HashMap::new();
    let mut out: Vec<Ref> = Vec::with_capacity(refs.len());
    for r in refs.drain(..) {
        let key = (r.from, r.kind, r.name.clone(), r.qual.clone());
        match seen.get(&key) {
            Some(&i) => out[i].count += 1,
            None => {
                seen.insert(key, out.len());
                out.push(r);
            }
        }
    }
    *refs = out;
}
