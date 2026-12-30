use std::collections::HashMap;

use tree_sitter::Node;

use super::{Ctx, Visitor, clean_doc, simple_qual, sql};
use crate::model::*;

/// Longest receiver chain kept as a type hint (`self.a.b.c`).
const MAX_CHAIN: usize = 96;

#[derive(Default)]
pub struct RustV {
    /// Declared types of locals, per enclosing function symbol. Rust has no
    /// type inference here: only what the source states outright is recorded
    /// (parameter types, `let x: T`, `let x = T::new(..)`, `let x = T { .. }`).
    envs: HashMap<u32, HashMap<String, String>>,
}

impl Visitor for RustV {
    fn visit(&mut self, n: Node, cx: &mut Ctx) -> bool {
        match n.kind() {
            "function_item" | "function_signature_item" => {
                let kind = match cx.cur_kind() {
                    Some(SymKind::Impl | SymKind::Trait) => SymKind::Method,
                    _ => SymKind::Function,
                };
                if let Some(idx) = def(cx, n, kind, n.child_by_field_name("body")) {
                    if let Some(ret) = n.child_by_field_name("return_type").and_then(|t| norm_type(cx.text(t))) {
                        cx.out.syms[idx as usize].extra = format!("->{ret}");
                    }
                    self.bind_params(cx, n, idx);
                }
            }
            "let_declaration" => self.bind_let(cx, n),
            "let_condition" => self.bind_if_let(cx, n),
            "struct_item" | "union_item" => {
                let body = n.child_by_field_name("body");
                if let Some(idx) = def(cx, n, SymKind::Struct, body) {
                    if let Some(body) = body.filter(|b| b.kind() == "field_declaration_list") {
                        cx.out.syms[idx as usize].extra = field_types(cx, body);
                    }
                }
            }
            "enum_item" => drop(def(cx, n, SymKind::Enum, n.child_by_field_name("body"))),
            "trait_item" => drop(def(cx, n, SymKind::Trait, n.child_by_field_name("body"))),
            "macro_definition" => drop(def(cx, n, SymKind::Macro, None)),
            "type_item" => {
                if !matches!(cx.cur_kind(), Some(SymKind::Impl | SymKind::Trait)) {
                    def(cx, n, SymKind::TypeAlias, None);
                }
            }
            "const_item" | "static_item" => {
                if cx.at_module_level() {
                    def(cx, n, SymKind::Const, n.child_by_field_name("value"));
                }
            }
            "mod_item" => match n.child_by_field_name("body") {
                Some(body) => drop(def(cx, n, SymKind::Module, Some(body))),
                None => return false,
            },
            "impl_item" => {
                let ty = strip_generics(cx.field_text(n, "type"));
                let tr = strip_generics(cx.field_text(n, "trait"));
                let name = ty.rsplit("::").next().unwrap_or("").to_string();
                let sig = cx.sig(n, n.child_by_field_name("body"));
                let idx = cx.add_sym(n, SymKind::Impl, &name, sig, String::new(), 0, true);
                cx.out.syms[idx as usize].extra = format!("{ty}|{tr}");
            }
            "use_declaration" => {
                let flags = if has_child(n, "visibility_modifier") { I_REEXPORT } else { 0 };
                if let Some(arg) = n.child_by_field_name("argument") {
                    let before = cx.out.imports.len();
                    parse_use(cx, arg, "", flags);
                    let inline = inline_mods(cx, n);
                    if !inline.is_empty() {
                        let own = cx.out.imports.split_off(before);
                        cx.out.imports.extend(own.into_iter().filter_map(|i| seen_from_file(i, &inline)));
                    }
                }
                return false;
            }
            // `extern crate a as b` binds a name exactly as `use a as b` does.
            "extern_crate_declaration" => {
                let flags = if has_child(n, "visibility_modifier") { I_REEXPORT } else { 0 };
                let name = cx.field_text(n, "name").to_string();
                let alias = match cx.field_text(n, "alias") {
                    "" => name.clone(),
                    a => a.to_string(),
                };
                if !name.is_empty() && alias != "_" {
                    cx.add_import("", &name, &alias, flags, n);
                }
                return false;
            }
            "call_expression" => {
                if let Some(f) = n.child_by_field_name("function") {
                    if let Some((kind, name, qual)) = self.callee(cx, f) {
                        cx.add_ref(kind, &name, &qual, n);
                        if sql::takes_sql(&name)
                            && let Some(text) = n.child_by_field_name("arguments").and_then(|a| str_in(cx, a))
                        {
                            cx.add_sql(text, n);
                        }
                    }
                }
            }
            "struct_expression" => {
                let path = strip_generics(cx.field_text(n, "name"));
                let (qual, name) = split_path(&path);
                if name != "Self" {
                    cx.add_ref(RefKind::New, name, qual, n);
                }
            }
            "macro_invocation" => {
                let mut c = n.walk();
                let name = cx.field_text(n, "macro").rsplit("::").next().unwrap_or("");
                for child in n.children(&mut c) {
                    if child.kind() == "token_tree" {
                        // `query!("SELECT ...")`, or the SQL itself: `sql!(SELECT ...)`.
                        if sql::takes_sql(name) {
                            let bare = cx.text(child).trim_matches(['(', ')', '{', '}', '[', ']']).trim();
                            cx.add_sql(str_in(cx, child).unwrap_or(bare), n);
                        }
                        scan_tokens(cx, child);
                    }
                }
                return false;
            }
            "line_comment" | "block_comment" | "string_literal" | "raw_string_literal" => return false,
            _ => {}
        }
        true
    }
}

impl RustV {
    fn env(&self, cx: &Ctx) -> Option<&HashMap<String, String>> {
        self.envs.get(&cx.enclosing_fn()?)
    }

    fn bind_params(&mut self, cx: &Ctx, func: Node, idx: u32) {
        let Some(params) = func.child_by_field_name("parameters") else { return };
        let mut env = HashMap::new();
        let mut c = params.walk();
        for p in params.named_children(&mut c).filter(|p| p.kind() == "parameter") {
            let name = cx.field_text(p, "pattern");
            if let Some(ty) = p.child_by_field_name("type").and_then(|t| norm_type(cx.text(t))) {
                env.insert(name.trim_start_matches("mut ").to_string(), format!("@{ty}"));
            }
        }
        if !env.is_empty() {
            self.envs.insert(idx, env);
        }
    }

    fn bind_let(&mut self, cx: &Ctx, n: Node) {
        let Some(func) = cx.enclosing_fn() else { return };
        let Some(pat) = n.child_by_field_name("pattern").filter(|p| p.kind() == "identifier") else { return };
        let name = cx.text(pat).to_string();
        let ty = match n.child_by_field_name("type") {
            Some(t) => norm_type(cx.text(t)).map(|t| format!("@{t}")),
            None => n.child_by_field_name("value").and_then(|v| self.chain(cx, v)),
        };
        let env = self.envs.entry(func).or_default();
        match ty {
            Some(ty) => {
                env.insert(name, ty);
            }
            // An untyped rebinding shadows whatever the name meant before.
            None => {
                env.remove(&name);
            }
        }
    }

    /// `if let Some(x) = expr` / `while let Ok(x) = expr`: `x` has the type
    /// inside whatever `expr` produces.
    fn bind_if_let(&mut self, cx: &Ctx, n: Node) {
        let Some(func) = cx.enclosing_fn() else { return };
        let Some(pat) = n.child_by_field_name("pattern").filter(|p| p.kind() == "tuple_struct_pattern") else {
            return;
        };
        if !matches!(cx.field_text(pat, "type"), "Some" | "Ok") {
            return;
        }
        let mut c = pat.walk();
        let names: Vec<Node> = pat.named_children(&mut c).filter(|k| k.kind() == "identifier").collect();
        let (Some(value), [name]) = (n.child_by_field_name("value"), names.as_slice()) else { return };
        if let Some(chain) = self.chain(cx, value) {
            self.envs.entry(func).or_default().insert(cx.text(*name).to_string(), chain);
        }
    }

    /// An expression as a chain the resolver can type by following declarations:
    /// a base (`self`, `@Type`, `!path::to::fn`) then `.field` and `.method()`
    /// steps. None when the expression's type is not stated anywhere nearby.
    fn chain(&self, cx: &Ctx, n: Node) -> Option<String> {
        let out = match n.kind() {
            "self" => "self".to_string(),
            "identifier" => self.env(cx)?.get(cx.text(n))?.clone(),
            "field_expression" => {
                let base = self.chain(cx, n.child_by_field_name("value")?)?;
                let field = n.child_by_field_name("field").filter(|f| f.kind() == "field_identifier")?;
                format!("{base}.{}", cx.text(field))
            }
            "call_expression" => {
                let mut f = n.child_by_field_name("function")?;
                if f.kind() == "generic_function" {
                    f = f.child_by_field_name("function")?;
                }
                match f.kind() {
                    "field_expression" => {
                        let base = self.chain(cx, f.child_by_field_name("value")?)?;
                        format!("{base}.{}()", cx.field_text(f, "field"))
                    }
                    "identifier" | "scoped_identifier" => {
                        let path = strip_generics(cx.text(f));
                        if simple_qual(&path).is_empty() {
                            return None;
                        }
                        format!("!{path}")
                    }
                    _ => return None,
                }
            }
            "struct_expression" => format!("@{}", norm_type(cx.field_text(n, "name"))?),
            "try_expression" | "await_expression" | "parenthesized_expression" => {
                self.chain(cx, n.named_child(0)?)?
            }
            "reference_expression" | "unary_expression" => {
                self.chain(cx, n.named_child((n.named_child_count() as u32).checked_sub(1)?)?)?
            }
            _ => return None,
        };
        (out.len() <= MAX_CHAIN).then_some(out)
    }

    fn callee(&self, cx: &Ctx, f: Node) -> Option<(RefKind, String, String)> {
        match f.kind() {
            "identifier" => Some((RefKind::Call, cx.text(f).to_string(), String::new())),
            "scoped_identifier" => {
                let name = cx.field_text(f, "name").to_string();
                let qual = strip_generics(cx.field_text(f, "path"));
                Some((RefKind::Call, name, simple_qual(&qual).to_string()))
            }
            "field_expression" => {
                let name = cx.field_text(f, "field").to_string();
                let qual = f.child_by_field_name("value").and_then(|r| self.chain(cx, r)).unwrap_or_default();
                Some((RefKind::Method, name, qual))
            }
            "generic_function" => self.callee(cx, f.child_by_field_name("function")?),
            _ => None,
        }
    }
}

/// Reduces a written type to the path whose methods a call would reach:
/// references, `dyn`/`impl`, smart pointers, locks, `Option` and `Result` are
/// peeled, generics dropped. Peeling `Option<T>` to `T` is deliberate: code
/// reaches the `T` through `?`, `unwrap` or `if let`, which the resolver treats
/// as steps that leave the type unchanged.
/// Returns None for anything that is not a plain named type.
pub fn norm_type(text: &str) -> Option<String> {
    let mut t = text.trim();
    loop {
        t = t.trim_start();
        if let Some(r) = t.strip_prefix('&') {
            t = r;
        } else if t.starts_with('\'') {
            t = t.split_once(char::is_whitespace)?.1;
        } else if let Some(r) = ["mut ", "dyn ", "impl "].iter().find_map(|k| t.strip_prefix(k)) {
            t = r;
        } else {
            break;
        }
    }
    if let Some(i) = t.find('<') {
        let head = t[..i].rsplit("::").next().unwrap_or("").trim();
        if matches!(
            head,
            "Box" | "Arc" | "Rc" | "Pin" | "Ref" | "RefMut" | "Cow" | "MutexGuard" | "Option" | "Result"
                | "Mutex" | "RwLock" | "RefCell"
        ) {
            let inner = &t[i + 1..t.rfind('>').filter(|e| *e > i)?];
            let mut depth = 0i32;
            let end = inner
                .char_indices()
                .find(|(_, c)| match c {
                    '<' | '(' | '[' => {
                        depth += 1;
                        false
                    }
                    '>' | ')' | ']' => {
                        depth -= 1;
                        false
                    }
                    ',' => depth == 0,
                    _ => false,
                })
                .map(|(i, _)| i)
                .unwrap_or(inner.len());
            let first = inner[..end].trim();
            // `Cow<'a, T>`: skip the lifetime argument.
            let arg = if first.starts_with('\'') { inner[end..].trim_start_matches(',').trim() } else { first };
            return norm_type(arg);
        }
    }
    let path = strip_generics(t);
    let path = path.split('+').next().unwrap_or("");
    let last = path.rsplit("::").next().unwrap_or("");
    let plain = !path.is_empty() && path.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b':');
    // One or two letters is a generic parameter, not a type to look up.
    let named = last.starts_with(|c: char| c.is_ascii_uppercase()) && (last.len() > 2 || path.contains("::"));
    (plain && named).then(|| path.to_string())
}

/// `name:Type;name:Type` for the fields whose type is a plain named type.
fn field_types(cx: &Ctx, body: Node) -> String {
    let mut out = String::new();
    let mut c = body.walk();
    for f in body.named_children(&mut c).filter(|f| f.kind() == "field_declaration") {
        let Some(ty) = f.child_by_field_name("type").and_then(|t| norm_type(cx.text(t))) else { continue };
        if out.len() + ty.len() > 1500 {
            break;
        }
        if !out.is_empty() {
            out.push(';');
        }
        out.push_str(cx.field_text(f, "name"));
        out.push(':');
        out.push_str(&ty);
    }
    out
}

fn def(cx: &mut Ctx, n: Node, kind: SymKind, body: Option<Node>) -> Option<u32> {
    let name = cx.field_text(n, "name").to_string();
    if name.is_empty() {
        return None;
    }
    let (doc, test) = doc_and_attrs(cx, n);
    let mut flags = if has_child(n, "visibility_modifier") { F_EXPORTED } else { 0 };
    if test || (kind == SymKind::Module && name == "tests") {
        flags |= F_TEST;
    }
    let sig = cx.sig(n, body);
    Some(cx.add_sym(n, kind, &name, sig, doc, flags, true))
}

fn has_child(n: Node, kind: &str) -> bool {
    let mut c = n.walk();
    n.children(&mut c).any(|ch| ch.kind() == kind)
}

/// Doc comments and attributes sit before the item as siblings.
fn doc_and_attrs(cx: &Ctx, n: Node) -> (String, bool) {
    let mut lines: Vec<String> = Vec::new();
    let mut test = false;
    let mut prev = n.prev_sibling();
    while let Some(p) = prev {
        match p.kind() {
            "line_comment" | "block_comment" => {
                let t = cx.text(p);
                if t.starts_with("///") || t.starts_with("/**") {
                    lines.push(t.to_string());
                } else {
                    break;
                }
            }
            "attribute_item" => {
                let t = cx.text(p);
                if t.contains("test") || t.contains("bench") {
                    test = true;
                }
            }
            _ => break,
        }
        prev = p.prev_sibling();
    }
    lines.reverse();
    let doc = clean_doc(lines.iter().flat_map(|l| l.lines().map(str::to_string)));
    (doc, test)
}

/// `Vec<T>` → `Vec`, `a::B<T>::c` → `a::B::c`, whitespace removed.
pub fn strip_generics(s: &str) -> String {
    let s = referred(s);
    let mut out = String::with_capacity(s.len());
    let mut depth = 0u32;
    for ch in s.chars() {
        match ch {
            '<' => depth += 1,
            '>' => depth = depth.saturating_sub(1),
            c if depth == 0 && !c.is_whitespace() => out.push(c),
            _ => {}
        }
    }
    while out.ends_with("::") {
        out.truncate(out.len() - 2);
    }
    out
}

/// The type a reference is to: `Sink` for `&'a mut Sink`, `Any` for `&dyn Any`.
fn referred(mut s: &str) -> &str {
    loop {
        s = s.trim_start();
        if let Some(rest) = s.strip_prefix('&') {
            s = rest.trim_start();
            if let Some(rest) = s.strip_prefix('\'') {
                s = rest.trim_start_matches(|c: char| c.is_alphanumeric() || c == '_');
            }
        } else if let Some(rest) = ["mut ", "dyn "].iter().find_map(|w| s.strip_prefix(w)) {
            s = rest;
        } else {
            return s;
        }
    }
}

#[test]
fn a_reference_is_called_by_what_it_is_to() {
    for (written, name) in [("&'a mut S", "S"), ("&mut Sink<W>", "Sink"), ("&'_ dyn fmt::Any", "fmt::Any"), ("Box<dyn Sink>", "Box"), ("mutex::Mutex<T>", "mutex::Mutex"), ("dynamic", "dynamic")] {
        assert_eq!(strip_generics(written), name);
    }
}

fn split_path(path: &str) -> (&str, &str) {
    match path.rfind("::") {
        Some(i) => (&path[..i], &path[i + 2..]),
        None => ("", path),
    }
}

fn join(prefix: &str, rest: &str) -> String {
    if prefix.is_empty() {
        rest.to_string()
    } else if rest.is_empty() {
        prefix.to_string()
    } else {
        format!("{prefix}::{rest}")
    }
}

/// The modules written out in this file that a node is in, outermost first.
fn inline_mods(cx: &Ctx, n: Node) -> Vec<String> {
    let mut out = Vec::new();
    let mut at = n.parent();
    while let Some(p) = at {
        if p.kind() == "mod_item" {
            out.push(cx.field_text(p, "name").to_string());
        }
        at = p.parent();
    }
    out.reverse();
    out
}

/// An import inside a module of the file, as it would be written at the top
/// of the file, which is where imports are read from: the `super` of
/// `mod tests` is the file itself, and not what the file is in. None if it
/// brings in only what the file has already.
fn seen_from_file(mut import: Import, inline: &[String]) -> Option<Import> {
    let mut segs: Vec<&str> = import.module.split("::").filter(|s| !s.is_empty()).collect();
    if segs.first() == Some(&"self") {
        segs.remove(0);
    } else if segs.first() != Some(&"super") {
        return Some(import);
    }
    let up = segs.iter().take_while(|s| **s == "super").count();
    let path: Vec<&str> = if up > inline.len() {
        segs[inline.len()..].to_vec()
    } else {
        let kept = inline[..inline.len() - up].iter().map(String::as_str);
        std::iter::once("self").chain(kept).chain(segs[up..].iter().copied()).collect()
    };
    if path == ["self"] && (import.name == "*" || import.name == import.alias) {
        return None;
    }
    import.module = path.join("::");
    Some(import)
}

fn parse_use(cx: &mut Ctx, n: Node, prefix: &str, flags: u8) {
    match n.kind() {
        "use_list" => {
            let mut c = n.walk();
            let kids: Vec<Node> = n.named_children(&mut c).collect();
            for k in kids {
                parse_use(cx, k, prefix, flags);
            }
        }
        "scoped_use_list" => {
            let path = strip_generics(cx.field_text(n, "path"));
            let next = join(prefix, &path);
            if let Some(list) = n.child_by_field_name("list") {
                parse_use(cx, list, &next, flags);
            }
        }
        "use_wildcard" => {
            let path = n.named_child(0).map(|c| strip_generics(cx.text(c))).unwrap_or_default();
            cx.add_import(&join(prefix, &path), "*", "", flags, n);
        }
        "use_as_clause" => {
            let path = join(prefix, &strip_generics(cx.field_text(n, "path")));
            let alias = cx.field_text(n, "alias");
            let (module, name) = split_path(&path);
            if alias != "_" {
                cx.add_import(module, name, alias, flags, n);
            }
        }
        _ => {
            let text = strip_generics(cx.text(n));
            if text == "self" {
                let (module, name) = split_path(prefix);
                cx.add_import(module, name, name, flags, n);
            } else {
                let path = join(prefix, &text);
                let (module, name) = split_path(&path);
                cx.add_import(module, name, name, flags, n);
            }
        }
    }
}

/// Macro bodies are unparsed token trees. Recover the calls that are plainly
/// visible in them: `name(`, `a::b::name(` and `.name(`.
/// The first string among a call's or a macro's arguments, without its quotes.
fn str_in<'a>(cx: &Ctx<'a>, args: Node) -> Option<&'a str> {
    let mut c = args.walk();
    let s = args.named_children(&mut c).find(|k| matches!(k.kind(), "string_literal" | "raw_string_literal"))?;
    Some(cx.text(s).trim_start_matches(['b', 'r', '#']).trim_end_matches('#').trim_matches('"'))
}

fn scan_tokens(cx: &mut Ctx, tt: Node) {
    let mut c = tt.walk();
    let kids: Vec<Node> = tt.children(&mut c).collect();
    for (i, k) in kids.iter().enumerate() {
        if k.kind() == "token_tree" {
            scan_tokens(cx, *k);
            continue;
        }
        if k.kind() != "identifier" {
            continue;
        }
        let Some(next) = kids.get(i + 1) else { continue };
        if next.kind() != "token_tree" || !cx.text(*next).starts_with('(') {
            continue;
        }
        let name = cx.text(*k);
        let prev = if i > 0 { cx.text(kids[i - 1]) } else { "" };
        if prev == "." {
            let recv = if i > 1 { cx.text(kids[i - 2]) } else { "" };
            let qual = if recv == "self" { "self" } else { "" };
            cx.add_ref(RefKind::Method, name, qual, *k);
        } else if prev == "::" {
            let mut segs: Vec<&str> = Vec::new();
            let mut j = i;
            while j >= 2 && cx.text(kids[j - 1]) == "::" {
                let seg = kids[j - 2];
                if !matches!(seg.kind(), "identifier" | "crate" | "self" | "super") {
                    break;
                }
                segs.push(cx.text(seg));
                j -= 2;
            }
            segs.reverse();
            cx.add_ref(RefKind::Call, name, &segs.join("::"), *k);
        } else {
            cx.add_ref(RefKind::Call, name, "", *k);
        }
    }
}
