use tree_sitter::Node;

use super::{Ctx, DOC_CAP, Visitor, collapse, simple_qual};
use crate::model::*;

#[derive(Default)]
pub struct PyV {
    /// Locals made by calling something, `x = Thing(...)`: the function they
    /// are in, their name and what was called. A method called on one is
    /// recorded against what was called, so the resolver can try it as a class.
    made: Vec<(Option<u32>, String, String)>,
}

impl Visitor for PyV {
    fn visit(&mut self, n: Node, cx: &mut Ctx) -> bool {
        match n.kind() {
            "function_definition" => {
                let name = cx.field_text(n, "name").to_string();
                let kind = if cx.cur_kind() == Some(SymKind::Class) { SymKind::Method } else { SymKind::Function };
                let body = n.child_by_field_name("body");
                let mut flags = visibility(&name);
                if name.starts_with("test") {
                    flags |= F_TEST;
                }
                let sig = with_decorators(cx, n, cx.sig(n, body));
                let doc = body.map(|b| docstring(cx, b)).unwrap_or_default();
                cx.add_sym(n, kind, &name, sig, doc, flags, true);
            }
            "class_definition" => {
                let name = cx.field_text(n, "name").to_string();
                let body = n.child_by_field_name("body");
                let sig = with_decorators(cx, n, cx.sig(n, body));
                let doc = body.map(|b| docstring(cx, b)).unwrap_or_default();
                let mut flags = visibility(&name);
                if name.starts_with("Test") {
                    flags |= F_TEST;
                }
                cx.add_sym(n, SymKind::Class, &name, sig, doc, flags, true);
                if let Some(bases) = n.child_by_field_name("superclasses") {
                    let mut c = bases.walk();
                    for b in bases.named_children(&mut c) {
                        match b.kind() {
                            "identifier" => cx.add_ref(RefKind::Extends, cx.text(b), "", b),
                            "attribute" => {
                                let qual = simple_qual(cx.field_text(b, "object"));
                                cx.add_ref(RefKind::Extends, cx.field_text(b, "attribute"), qual, b);
                            }
                            _ => {}
                        }
                    }
                }
            }
            "import_statement" => {
                let mut c = n.walk();
                for ch in n.children_by_field_name("name", &mut c) {
                    match ch.kind() {
                        "aliased_import" => {
                            cx.add_import(cx.field_text(ch, "name"), "", cx.field_text(ch, "alias"), 0, n)
                        }
                        _ => {
                            let t = cx.text(ch);
                            cx.add_import(t, "", t, 0, n);
                        }
                    }
                }
                return false;
            }
            "import_from_statement" => {
                let module = cx.field_text(n, "module_name").to_string();
                let mut any = false;
                let mut c = n.walk();
                for ch in n.children_by_field_name("name", &mut c) {
                    any = true;
                    match ch.kind() {
                        "aliased_import" => {
                            cx.add_import(&module, cx.field_text(ch, "name"), cx.field_text(ch, "alias"), 0, n)
                        }
                        _ => {
                            let t = cx.text(ch);
                            cx.add_import(&module, t, t, 0, n);
                        }
                    }
                }
                if !any {
                    cx.add_import(&module, "*", "", 0, n);
                }
                return false;
            }
            "call" => {
                if let Some(f) = n.child_by_field_name("function") {
                    match f.kind() {
                        "identifier" => cx.add_ref(RefKind::Call, cx.text(f), "", n),
                        "attribute" => {
                            let obj = f.child_by_field_name("object");
                            let scope = cx.enclosing_fn();
                            let made = |name: &str| self.made.iter().find(|m| m.0 == scope && m.1 == name).map(|m| m.2.as_str());
                            let qual = match obj {
                                Some(o) if o.kind() == "call" && cx.field_text(o, "function") == "super" => "super()",
                                Some(o) if o.kind() == "identifier" => made(cx.text(o)).unwrap_or(simple_qual(cx.text(o))),
                                Some(o) if o.kind() == "attribute" => simple_qual(cx.text(o)),
                                _ => "",
                            };
                            cx.add_ref(RefKind::Method, cx.field_text(f, "attribute"), qual, n);
                        }
                        _ => {}
                    }
                }
            }
            "assignment" => {
                // The latest thing a local was made from, for calls on it further down.
                if let (Some(left), Some(right)) = (n.child_by_field_name("left"), n.child_by_field_name("right"))
                    && left.kind() == "identifier"
                {
                    let (scope, name) = (cx.enclosing_fn(), cx.text(left));
                    self.made.retain(|m| !(m.0 == scope && m.1 == name));
                    let called = if right.kind() == "call" { simple_qual(cx.field_text(right, "function")) } else { "" };
                    if !called.is_empty() && called.len() <= 60 {
                        self.made.push((scope, name.to_string(), format!("{called}()")));
                    }
                }
                // Module-level names: `app = FastAPI()`, `DEFAULTS = {...}`.
                let top = cx.cur().is_none()
                    && n.parent().and_then(|p| p.parent()).map(|g| g.kind()) == Some("module");
                if top {
                    if let Some(left) = n.child_by_field_name("left") {
                        if left.kind() == "identifier" {
                            let name = cx.text(left).to_string();
                            let sig = collapse(cx.text(n).lines().next().unwrap_or(""), 100);
                            cx.add_sym(n, SymKind::Variable, &name, sig, String::new(), visibility(&name), true);
                        }
                    }
                }
            }
            "if_statement" => {
                // `if __name__ == "__main__":` at module level marks a runnable file.
                if cx.cur().is_none() && n.parent().map(|p| p.kind()) == Some("module") {
                    let cond = cx.field_text(n, "condition");
                    if cond.contains("__name__") && cond.contains("__main__") {
                        cx.out.flags |= F_ENTRY;
                    }
                }
            }
            "comment" | "string" => return false,
            _ => {}
        }
        true
    }
}

fn visibility(name: &str) -> u8 {
    if name.starts_with('_') && !name.ends_with("__") { 0 } else { F_EXPORTED }
}

fn with_decorators(cx: &Ctx, n: Node, sig: String) -> String {
    let Some(parent) = n.parent().filter(|p| p.kind() == "decorated_definition") else {
        return sig;
    };
    let mut out = String::new();
    let mut c = parent.walk();
    for d in parent.children(&mut c).filter(|d| d.kind() == "decorator") {
        out.push_str(&collapse(cx.text(d), 80));
        out.push(' ');
    }
    out.push_str(&sig);
    out
}

fn docstring(cx: &Ctx, body: Node) -> String {
    let Some(first) = body.named_child(0) else { return String::new() };
    if first.kind() != "expression_statement" {
        return String::new();
    }
    let Some(s) = first.named_child(0).filter(|s| s.kind() == "string") else {
        return String::new();
    };
    let raw = cx.text(s).trim_start_matches(|c: char| c.is_ascii_alphabetic());
    let raw = raw.trim_matches(|c| c == '"' || c == '\'');
    let para = raw.trim().split("\n\n").next().unwrap_or("");
    collapse(para, DOC_CAP)
}
