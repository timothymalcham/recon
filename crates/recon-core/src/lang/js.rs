//! TypeScript, TSX and JavaScript share one visitor; their grammars use the
//! same node names for everything extracted here.

use tree_sitter::Node;

use super::{Ctx, Visitor, clean_doc, collapse, simple_qual};
use crate::model::*;

#[derive(Default)]
pub struct JsV {
    /// Locals made with `new`, `const x = new Thing()`: the function they are
    /// in, their name and the class. A method called on one is recorded
    /// against the class, so the resolver can look for it there.
    made: Vec<(Option<u32>, String, String)>,
}

impl JsV {
    /// Notes what a local now holds: an instance of a class, or something unknown.
    fn assign(&mut self, cx: &Ctx, name: Node, value: Option<Node>) {
        if name.kind() != "identifier" {
            return;
        }
        let (scope, name) = (cx.enclosing_fn(), cx.text(name));
        self.made.retain(|m| !(m.0 == scope && m.1 == name));
        let class = value.filter(|v| v.kind() == "new_expression").and_then(|v| v.child_by_field_name("constructor"));
        if let Some(class) = class.filter(|c| c.kind() == "identifier") {
            self.made.push((scope, name.to_string(), format!("{}()", cx.text(class))));
        }
    }
}

impl Visitor for JsV {
    fn visit(&mut self, n: Node, cx: &mut Ctx) -> bool {
        match n.kind() {
            "function_declaration" | "generator_function_declaration" | "function_signature" => {
                def(cx, n, SymKind::Function, n.child_by_field_name("body"));
            }
            "class_declaration" | "abstract_class_declaration" => {
                def(cx, n, SymKind::Class, n.child_by_field_name("body"));
            }
            "interface_declaration" => def(cx, n, SymKind::Interface, n.child_by_field_name("body")),
            "type_alias_declaration" => def(cx, n, SymKind::TypeAlias, n.child_by_field_name("value")),
            "enum_declaration" => def(cx, n, SymKind::Enum, n.child_by_field_name("body")),
            "internal_module" | "module" => def(cx, n, SymKind::Module, n.child_by_field_name("body")),
            "method_definition" => {
                let name = cx.field_text(n, "name");
                if is_plain_name(name) {
                    let sig = cx.sig(n, n.child_by_field_name("body"));
                    let doc = doc_before(cx, n);
                    let flags = if name.starts_with('#') || cx.text(n).starts_with("private") { 0 } else { F_EXPORTED };
                    cx.add_sym(n, SymKind::Method, name, sig, doc, flags, true);
                }
            }
            "public_field_definition" | "field_definition" => {
                // Class property holding a function: `handle = () => { ... }`.
                let name = cx.field_text(n, "name").to_string();
                let name = if name.is_empty() { cx.field_text(n, "property").to_string() } else { name };
                let value = n.child_by_field_name("value");
                if let Some(v) = value.filter(|v| is_fn(v.kind())) {
                    if is_plain_name(&name) {
                        let sig = cx.sig(n, v.child_by_field_name("body"));
                        cx.add_sym(n, SymKind::Method, &name, sig, doc_before(cx, n), F_EXPORTED, true);
                    }
                } else if let Some(v) = value.filter(|v| v.kind() == "call_expression" && cx.text(*v).contains(".bind(this)")) {
                    // A method wrapped on the way in: `run = traced(this._run.bind(this))`.
                    // It is called as a method, and what it calls is what it wraps.
                    if is_plain_name(&name) {
                        let sig = cx.sig(n, Some(v));
                        cx.add_sym(n, SymKind::Method, &name, sig, doc_before(cx, n), F_EXPORTED, true);
                    }
                }
            }
            "variable_declarator" => {
                if let Some(name) = n.child_by_field_name("name") {
                    self.assign(cx, name, n.child_by_field_name("value"));
                }
                declarator(cx, n)
            }
            "assignment_expression" => {
                if let Some(left) = n.child_by_field_name("left") {
                    self.assign(cx, left, n.child_by_field_name("right"));
                }
            }
            "extends_clause" => {
                if let Some(v) = n.child_by_field_name("value") {
                    heritage(cx, v, RefKind::Extends);
                }
            }
            "class_heritage" | "implements_clause" | "extends_type_clause" => {
                let kind = if n.kind() == "implements_clause" { RefKind::Implements } else { RefKind::Extends };
                let mut c = n.walk();
                let kids: Vec<Node> = n.named_children(&mut c).collect();
                for k in kids {
                    heritage(cx, k, kind);
                }
            }
            "import_statement" => {
                import_statement(cx, n);
                return false;
            }
            "export_statement" => return export_statement(cx, n),
            "call_expression" => {
                let Some(f) = n.child_by_field_name("function") else { return true };
                match f.kind() {
                    "identifier" => {
                        let name = cx.text(f);
                        if name == "require" {
                            if let Some(spec) = string_arg(cx, n) {
                                cx.add_import(&spec, "", "", 0, n);
                            }
                        } else {
                            cx.add_ref(RefKind::Call, name, "", n);
                        }
                    }
                    "import" => {
                        if let Some(spec) = string_arg(cx, n) {
                            cx.add_import(&spec, "", "", 0, n);
                        }
                    }
                    "member_expression" => {
                        let obj = f.child_by_field_name("object");
                        // `run.bind(this)(x)`, `run.call(this, x)` and
                        // `run.apply(this, xs)` are calls to `run`.
                        if let Some(o) = obj.filter(|o| o.kind() == "identifier")
                            && matches!(cx.field_text(f, "property"), "bind" | "call" | "apply")
                        {
                            cx.add_ref(RefKind::Call, cx.text(o), "", n);
                            return true;
                        }
                        // `this.run.bind(this)` is a use of the method `run`.
                        if let Some(o) = obj.filter(|o| o.kind() == "member_expression")
                            && cx.field_text(f, "property") == "bind"
                        {
                            let qual = o.child_by_field_name("object").map(|q| member_qual(cx, q)).unwrap_or("");
                            cx.add_ref(RefKind::Method, cx.field_text(o, "property"), qual, n);
                            return true;
                        }
                        let scope = cx.enclosing_fn();
                        let made = obj
                            .filter(|o| o.kind() == "identifier")
                            .and_then(|o| self.made.iter().find(|m| m.0 == scope && m.1 == cx.text(o)))
                            .map(|m| m.2.as_str());
                        let qual = made.or(obj.map(|o| member_qual(cx, o))).unwrap_or("");
                        cx.add_ref(RefKind::Method, cx.field_text(f, "property"), qual, n);
                    }
                    _ => {}
                }
            }
            "new_expression" => {
                if let Some(c) = n.child_by_field_name("constructor") {
                    match c.kind() {
                        "identifier" => cx.add_ref(RefKind::New, cx.text(c), "", n),
                        "member_expression" => {
                            let qual = c.child_by_field_name("object").map(|o| member_qual(cx, o)).unwrap_or("");
                            cx.add_ref(RefKind::New, cx.field_text(c, "property"), qual, n);
                        }
                        _ => {}
                    }
                }
            }
            "jsx_opening_element" | "jsx_self_closing_element" => {
                if let Some(name) = n.child_by_field_name("name") {
                    let t = cx.text(name);
                    match name.kind() {
                        "identifier" if t.starts_with(|c: char| c.is_ascii_uppercase()) => {
                            cx.add_ref(RefKind::Jsx, t, "", n)
                        }
                        "member_expression" | "nested_identifier" => {
                            if let Some((q, last)) = t.rsplit_once('.') {
                                cx.add_ref(RefKind::Jsx, last, simple_qual(q), n);
                            }
                        }
                        _ => {}
                    }
                }
            }
            "comment" | "string" | "regex" => return false,
            _ => {}
        }
        true
    }
}

fn is_fn(kind: &str) -> bool {
    matches!(kind, "arrow_function" | "function_expression" | "function" | "generator_function")
}

fn is_plain_name(name: &str) -> bool {
    !name.is_empty() && !name.starts_with(['[', '"', '\'', '`']) && name.len() < 80
}

fn member_qual<'a>(cx: &Ctx<'a>, obj: Node) -> &'a str {
    match obj.kind() {
        "this" | "super" | "identifier" | "member_expression" => simple_qual(cx.text(obj)),
        _ => "",
    }
}

fn string_arg(cx: &Ctx, call: Node) -> Option<String> {
    let args = call.child_by_field_name("arguments")?;
    let first = args.named_child(0)?;
    (first.kind() == "string").then(|| unquote(cx.text(first)).to_string())
}

fn unquote(s: &str) -> &str {
    s.trim_matches(|c| c == '"' || c == '\'' || c == '`')
}

/// The statement that carries a declaration's `export` keyword and doc comment.
fn statement_of(n: Node) -> Node {
    let mut cur = n;
    while let Some(p) = cur.parent() {
        if matches!(p.kind(), "export_statement" | "lexical_declaration" | "variable_declaration") {
            cur = p;
        } else {
            break;
        }
    }
    cur
}

fn export_flags(cx: &Ctx, n: Node) -> u8 {
    let stmt = statement_of(n);
    if stmt.kind() != "export_statement" {
        return 0;
    }
    let mut c = stmt.walk();
    let default = stmt.children(&mut c).any(|ch| cx.text(ch) == "default");
    if default { F_EXPORTED | F_DEFAULT } else { F_EXPORTED }
}

fn doc_before(cx: &Ctx, n: Node) -> String {
    let stmt = statement_of(n);
    match stmt.prev_sibling() {
        Some(p) if p.kind() == "comment" && cx.text(p).starts_with("/**") => {
            clean_doc(cx.text(p).lines().map(str::to_string))
        }
        _ => String::new(),
    }
}

fn def(cx: &mut Ctx, n: Node, kind: SymKind, body: Option<Node>) {
    let flags = export_flags(cx, n);
    let mut name = cx.field_text(n, "name").to_string();
    if name.is_empty() {
        if flags & F_DEFAULT == 0 {
            return;
        }
        name = "default".to_string();
    }
    let name = unquote(&name).to_string();
    let sig = cx.sig(n, body);
    let doc = doc_before(cx, n);
    cx.add_sym(n, kind, &name, sig, doc, flags, true);
}

fn declarator(cx: &mut Ctx, n: Node) {
    let Some(name_node) = n.child_by_field_name("name") else { return };
    let value = n.child_by_field_name("value");

    // CommonJS: `const x = require('./y')` and `const { a, b } = require('./y')`.
    if let Some(v) = value.filter(|v| v.kind() == "call_expression" && cx.field_text(*v, "function") == "require") {
        if let Some(spec) = string_arg(cx, v) {
            match name_node.kind() {
                "identifier" => cx.add_import(&spec, "*", cx.text(name_node), 0, n),
                "object_pattern" => {
                    let mut c = name_node.walk();
                    let kids: Vec<Node> = name_node.named_children(&mut c).collect();
                    for k in kids {
                        match k.kind() {
                            "shorthand_property_identifier_pattern" => {
                                let t = cx.text(k);
                                cx.add_import(&spec, t, t, 0, n);
                            }
                            "pair_pattern" => {
                                cx.add_import(&spec, cx.field_text(k, "key"), cx.field_text(k, "value"), 0, n)
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        return;
    }

    if name_node.kind() != "identifier" || !cx.at_module_level() {
        return;
    }
    let name = cx.text(name_node).to_string();
    let flags = export_flags(cx, n);
    let doc = doc_before(cx, n);
    match value.filter(|v| is_fn(v.kind())) {
        Some(f) => {
            let stmt = statement_of(n);
            let end = f.child_by_field_name("body").map(|b| b.start_byte()).unwrap_or(f.end_byte());
            let raw = std::str::from_utf8(&cx.src[stmt.start_byte()..end]).unwrap_or("");
            let sig = collapse(raw.trim_end().trim_end_matches("=>"), super::SIG_CAP);
            cx.add_sym(n, SymKind::Function, &name, sig, doc, flags, true);
        }
        None => {
            let stmt = statement_of(n);
            // A function wrapped on its way out, `export const save =
            // traced(_save, "save")`, is still a function, and it calls what
            // it wraps. Only a function this file has already defined counts,
            // so that `const app = create(config)` stays a variable.
            let wrapped = value
                .filter(|v| v.kind() == "call_expression")
                .and_then(|v| v.child_by_field_name("arguments"))
                .and_then(|args| args.named_child(0))
                .filter(|first| first.kind() == "identifier")
                .map(|first| cx.text(first))
                .filter(|inner| cx.out.syms.iter().any(|s| s.kind == SymKind::Function && s.name == *inner));
            if let Some(inner) = wrapped {
                cx.add_sym(n, SymKind::Function, &name, collapse(cx.text(stmt), super::SIG_CAP), doc, flags, true);
                cx.add_ref(RefKind::Call, inner, "", n);
                return;
            }
            let raw = cx.text(stmt).split('=').next().unwrap_or("");
            cx.add_sym(n, SymKind::Variable, &name, collapse(raw, 100), doc, flags, true);
        }
    }
}

fn heritage(cx: &mut Ctx, n: Node, kind: RefKind) {
    match n.kind() {
        "identifier" | "type_identifier" => cx.add_ref(kind, cx.text(n), "", n),
        "member_expression" | "nested_type_identifier" => {
            if let Some((q, last)) = cx.text(n).rsplit_once('.') {
                cx.add_ref(kind, last, simple_qual(q), n);
            }
        }
        "generic_type" => {
            if let Some(name) = n.child_by_field_name("name") {
                heritage(cx, name, kind);
            }
        }
        _ => {}
    }
}

fn import_statement(cx: &mut Ctx, n: Node) {
    let spec = unquote(cx.field_text(n, "source")).to_string();
    let mut c = n.walk();
    let Some(clause) = n.children(&mut c).find(|ch| ch.kind() == "import_clause") else {
        cx.add_import(&spec, "", "", 0, n);
        return;
    };
    let mut c = clause.walk();
    let kids: Vec<Node> = clause.named_children(&mut c).collect();
    for k in kids {
        match k.kind() {
            "identifier" => cx.add_import(&spec, "default", cx.text(k), 0, n),
            "namespace_import" => {
                let alias = k.named_child(0).map(|a| cx.text(a)).unwrap_or("");
                cx.add_import(&spec, "*", alias, 0, n);
            }
            "named_imports" => {
                let mut c2 = k.walk();
                let specs: Vec<Node> = k.named_children(&mut c2).collect();
                for s in specs.into_iter().filter(|s| s.kind() == "import_specifier") {
                    let name = cx.field_text(s, "name");
                    let alias = cx.field_text(s, "alias");
                    cx.add_import(&spec, name, if alias.is_empty() { name } else { alias }, 0, n);
                }
            }
            _ => {}
        }
    }
}

/// Returns whether the walker should descend into the statement.
fn export_statement(cx: &mut Ctx, n: Node) -> bool {
    let source = n.child_by_field_name("source").map(|s| unquote(cx.text(s)).to_string());
    let mut c = n.walk();
    let kids: Vec<Node> = n.children(&mut c).collect();
    let clause = kids.iter().find(|k| k.kind() == "export_clause").copied();

    if let Some(clause) = clause {
        // `export { a, b as c }` and `export { a as b } from './m'`.
        let module = source.clone().unwrap_or_default();
        let mut c2 = clause.walk();
        let specs: Vec<Node> = clause.named_children(&mut c2).collect();
        for s in specs.into_iter().filter(|s| s.kind() == "export_specifier") {
            let name = cx.field_text(s, "name");
            let alias = cx.field_text(s, "alias");
            cx.add_import(&module, name, if alias.is_empty() { name } else { alias }, I_REEXPORT, n);
        }
        return false;
    }
    if let Some(module) = source {
        // `export * from './m'` and `export * as ns from './m'`.
        let ns = kids.iter().find(|k| k.kind() == "namespace_export").and_then(|k| k.named_child(0));
        match ns {
            Some(alias) => cx.add_import(&module, "*", cx.text(alias), I_REEXPORT, n),
            None => cx.add_import(&module, "*", "", I_REEXPORT, n),
        }
        return false;
    }
    if let Some(v) = n.child_by_field_name("value") {
        // `export default <expression>`.
        match v.kind() {
            "identifier" => {
                cx.add_import("", cx.text(v), "default", I_REEXPORT, n);
                return false;
            }
            k => {
                let kind = if is_fn(k) {
                    SymKind::Function
                } else if k == "class" {
                    SymKind::Class
                } else {
                    SymKind::Variable
                };
                let sig = cx.sig(n, v.child_by_field_name("body"));
                let doc = doc_before(cx, v);
                cx.add_sym(n, kind, "default", collapse(&sig, 120), doc, F_EXPORTED | F_DEFAULT, true);
            }
        }
    }
    true
}
