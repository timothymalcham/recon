use tree_sitter::Node;

use super::{Ctx, DOC_CAP, Visitor, collapse, simple_qual};
use crate::model::*;

#[derive(Default)]
pub struct PyV {
    /// Locals made by calling something, `x = Thing(...)`: the function they
    /// are in, their name and what was called. A method called on one is
    /// recorded against what was called, so the resolver can try it as a class.
    made: Vec<(Option<u32>, String, String)>,
    /// The file imports from `django.urls`, so `path(...)` is a URL pattern.
    django: bool,
}

/// Decorators that register the function under them at a path.
const VERBS: &[&str] = &["get", "post", "put", "delete", "patch", "head", "options", "websocket", "route", "api_route"];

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
                let idx = cx.add_sym(n, kind, &name, sig, doc, flags, true);
                decorated_routes(cx, n, idx);
                // A parameter whose type is written is an instance of it:
                // `def read(session: Session)`, then `session.exec(...)`.
                if let Some(params) = n.child_by_field_name("parameters") {
                    let mut c = params.walk();
                    for p in params.named_children(&mut c) {
                        if !matches!(p.kind(), "typed_parameter" | "typed_default_parameter") {
                            continue;
                        }
                        let name = p.child_by_field_name("name").or(p.named_child(0)).filter(|x| x.kind() == "identifier");
                        let ty = p.child_by_field_name("type").map(|t| type_name(cx.text(t))).unwrap_or("");
                        if let Some(name) = name
                            && !ty.is_empty()
                        {
                            self.made.push((Some(idx), cx.text(name).to_string(), format!("{ty}()")));
                        }
                    }
                }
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
                if module.starts_with("django.urls") || module.starts_with("django.conf.urls") {
                    self.django = true;
                }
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
                    route_call(cx, n, f, self.django);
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
                    let called = holds(cx, n, right);
                    if !called.is_empty() && called.len() <= 60 {
                        self.made.push((scope, name.to_string(), format!("{called}()")));
                    }
                }
                // `model = Entry` in a class body is how a Django view or form
                // says which table it works on; the framework then does
                // `Entry.objects.all()` for it. Recorded as that call.
                if cx.cur_kind() == Some(SymKind::Class)
                    && let (Some(left), Some(right)) = (n.child_by_field_name("left"), n.child_by_field_name("right"))
                    && cx.text(left) == "model"
                    && matches!(right.kind(), "identifier" | "attribute")
                {
                    let class = simple_qual(cx.text(right));
                    if !class.is_empty() && class.len() <= 50 {
                        cx.add_ref(RefKind::Method, "all", &format!("{class}.objects"), n);
                    }
                }
                // Module-level names: `app = FastAPI()`, `DEFAULTS = {...}`.
                let top = cx.cur().is_none()
                    && n.parent().and_then(|p| p.parent()).map(|g| g.kind()) == Some("module");
                // A router made with a prefix: `router = APIRouter(prefix="/users")`.
                if let (Some(left), Some(right)) = (n.child_by_field_name("left"), n.child_by_field_name("right"))
                    && left.kind() == "identifier"
                    && right.kind() == "call"
                    && let Some(prefix) = arguments(cx, right).1.iter().find(|(k, _)| matches!(*k, "prefix" | "url_prefix")).map(|(_, v)| prefix_of(cx, *v))
                    && prefix.starts_with(['/', '{'])
                {
                    add_route(cx, RouteKind::Prefix, "", &prefix, "", cx.text(left), None, n);
                }
                if top {
                    if let Some(left) = n.child_by_field_name("left") {
                        if left.kind() == "identifier" {
                            let name = cx.text(left).to_string();
                            let sig = collapse(cx.text(n).lines().next().unwrap_or(""), 100);
                            let idx = cx.add_sym(n, SymKind::Variable, &name, sig, String::new(), visibility(&name), true);
                            // What the name holds, for the files that use it:
                            // `engine = create_engine(url)`, `Db = Annotated[Session, ...]`.
                            if let Some(right) = n.child_by_field_name("right") {
                                cx.out.syms[idx as usize].extra = holds(cx, n, right).to_string();
                            }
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

/// Types that say nothing about where a value came from.
const PLAIN: &[&str] = &[
    "str", "int", "float", "bool", "bytes", "dict", "list", "set", "tuple", "Any", "object", "None", "Callable", "Self",
];

/// The class an annotation names: `Session`, `"Session"`, `Session | None`,
/// `Optional[Session]`, `Annotated[Session, Depends(get_db)]`. Empty for
/// anything else.
fn type_name(text: &str) -> &str {
    let mut t = text.trim().trim_matches(['"', '\'']).trim();
    if let Some(rest) = t.strip_suffix("None").map(str::trim_end).and_then(|r| r.strip_suffix('|')) {
        t = rest.trim();
    }
    for wrap in ["Optional[", "typing.Optional[", "Annotated[", "typing.Annotated[", "t.Annotated[", "t.Optional["] {
        if let Some(inner) = t.strip_prefix(wrap).and_then(|r| r.strip_suffix(']')) {
            return type_name(inner.split(',').next().unwrap_or(""));
        }
    }
    let t = simple_qual(t);
    if t.len() > 60 || t.contains(':') || t.contains('$') || t.contains('?') || PLAIN.contains(&t) { "" } else { t }
}

/// What an assignment's left side now holds: the type written for it, the
/// thing called to make it, or the type it is another name for.
fn holds<'a>(cx: &Ctx<'a>, assignment: Node, right: Node) -> &'a str {
    if let Some(ty) = assignment.child_by_field_name("type") {
        let t = type_name(cx.text(ty));
        if !t.is_empty() {
            return t;
        }
    }
    match right.kind() {
        "call" => simple_qual(cx.field_text(right, "function")),
        "subscript" if cx.field_text(right, "value").ends_with("Annotated") => type_name(cx.text(right)),
        _ => "",
    }
}

#[allow(clippy::too_many_arguments)]
fn add_route(cx: &mut Ctx, kind: RouteKind, method: &str, path: &str, target: &str, owner: &str, sym: Option<u32>, at: Node) {
    cx.out.routes.push(RouteFact {
        kind,
        method: method.to_string(),
        path: path.to_string(),
        target: target.to_string(),
        owner: simple_qual(owner).to_string(),
        sym,
        line: at.start_position().row as u32 + 1,
    });
}

/// A string literal's text, when it is one plain string: no f-string
/// parts, no implicit concatenation.
fn str_lit(cx: &Ctx, n: Node) -> Option<String> {
    if n.kind() != "string" {
        return None;
    }
    let mut c = n.walk();
    if n.named_children(&mut c).any(|ch| ch.kind() == "interpolation") {
        return None;
    }
    let raw = cx.text(n).trim_start_matches(|c: char| c.is_ascii_alphabetic());
    let raw = raw.strip_prefix("\"\"\"").and_then(|r| r.strip_suffix("\"\"\"")).or_else(|| raw.strip_prefix("'''").and_then(|r| r.strip_suffix("'''"))).unwrap_or_else(|| {
        let q = raw.chars().next().filter(|c| matches!(c, '"' | '\'')).unwrap_or('"');
        raw.strip_prefix(q).and_then(|r| r.strip_suffix(q)).unwrap_or(raw)
    });
    (raw.len() <= 200 && !raw.contains('\n')).then(|| raw.to_string())
}

/// A prefix as written. One that is not written out, `prefix=settings.API`,
/// is given as the name it is taken from, in braces, so the path says that
/// something comes before it and does not pretend to know what.
fn prefix_of(cx: &Ctx, n: Node) -> String {
    str_lit(cx, n).unwrap_or_else(|| match simple_qual(cx.text(n)) {
        "" => "{\u{2026}}".to_string(),
        name => format!("{{{name}}}"),
    })
}

/// A call's arguments: those given by position, and those given by name.
fn arguments<'t, 'a>(cx: &Ctx<'a>, call: Node<'t>) -> (Vec<Node<'t>>, Vec<(&'a str, Node<'t>)>) {
    let (mut by_place, mut by_name) = (Vec::new(), Vec::new());
    if let Some(args) = call.child_by_field_name("arguments") {
        let mut c = args.walk();
        for a in args.named_children(&mut c) {
            match a.kind() {
                "keyword_argument" => {
                    if let (Some(k), Some(v)) = (a.child_by_field_name("name"), a.child_by_field_name("value")) {
                        by_name.push((cx.text(k), v));
                    }
                }
                "comment" => {}
                _ => by_place.push(a),
            }
        }
    }
    (by_place, by_name)
}

/// `methods=["GET", "POST"]` as `GET,POST`.
fn methods_of(cx: &Ctx, by_name: &[(&str, Node)]) -> Option<String> {
    let list = by_name.iter().find(|(k, _)| *k == "methods")?.1;
    let mut c = list.walk();
    let found: Vec<String> = list.named_children(&mut c).filter_map(|m| str_lit(cx, m)).map(|m| m.to_ascii_uppercase()).collect();
    (!found.is_empty()).then(|| found.join(","))
}

/// `@app.get("/items/{id}")`, `@bp.route("/x", methods=["POST"])` over a function.
fn decorated_routes(cx: &mut Ctx, def: Node, sym: u32) {
    let Some(parent) = def.parent().filter(|p| p.kind() == "decorated_definition") else { return };
    let mut c = parent.walk();
    let decorators: Vec<Node> = parent.children(&mut c).filter(|d| d.kind() == "decorator").collect();
    for d in decorators {
        let Some(call) = d.named_child(0).filter(|e| e.kind() == "call") else { continue };
        let Some(f) = call.child_by_field_name("function").filter(|f| f.kind() == "attribute") else { continue };
        let verb = cx.field_text(f, "attribute");
        if !VERBS.contains(&verb) {
            continue;
        }
        let (by_place, by_name) = arguments(cx, call);
        let path = by_place.first().and_then(|a| str_lit(cx, *a)).or_else(|| by_name.iter().find(|(k, _)| matches!(*k, "path" | "rule")).and_then(|(_, v)| str_lit(cx, *v)));
        // `@mock.patch("pkg.thing")` has the shape of a route and is not one.
        let Some(path) = path.filter(|p| p.is_empty() || p.starts_with('/')) else { continue };
        let method = match verb {
            "route" | "api_route" => methods_of(cx, &by_name).unwrap_or_else(|| "GET".to_string()),
            "websocket" => "WS".to_string(),
            v => v.to_ascii_uppercase(),
        };
        add_route(cx, RouteKind::Route, &method, &path, "", cx.field_text(f, "object"), Some(sym), d);
    }
}

/// A view as a URL pattern names it: `views.index`, `Detail.as_view()`,
/// `login_required(views.edit)`.
fn view_name<'a>(cx: &Ctx<'a>, n: Node, depth: u8) -> &'a str {
    match n.kind() {
        "identifier" | "attribute" => simple_qual(cx.text(n)),
        "call" if depth < 3 => {
            let Some(f) = n.child_by_field_name("function") else { return "" };
            if f.kind() == "attribute" && cx.field_text(f, "attribute") == "as_view" {
                return f.child_by_field_name("object").map(|o| view_name(cx, o, depth + 1)).unwrap_or("");
            }
            // A wrapper: the view is what it was given.
            arguments(cx, n).0.first().map(|a| view_name(cx, *a, depth + 1)).unwrap_or("")
        }
        _ => "",
    }
}

/// Routes declared by a call: Django's `path("x/", view)` and `include`,
/// `app.include_router(router, prefix="/x")`, `app.add_url_rule("/x", view_func=f)`.
fn route_call(cx: &mut Ctx, n: Node, f: Node, django: bool) {
    match f.kind() {
        "identifier" if django && matches!(cx.text(f), "path" | "re_path" | "url") => {
            let (by_place, by_name) = arguments(cx, n);
            let Some(path) = by_place.first().and_then(|a| str_lit(cx, *a)) else { return };
            let Some(view) = by_place.get(1).copied().or_else(|| by_name.iter().find(|(k, _)| *k == "view").map(|(_, v)| *v)) else { return };
            // A regular expression's anchors are not part of the path.
            let path = path.trim_start_matches('^').trim_end_matches('$').to_string();
            let included = (view.kind() == "call" && cx.field_text(view, "function") == "include").then(|| arguments(cx, view).0).and_then(|a| a.first().copied());
            match included {
                Some(what) => {
                    // `include("blog.urls")`, `include(("blog.urls", "blog"))`, `include(router.urls)`.
                    let what = if matches!(what.kind(), "tuple" | "list") { what.named_child(0).unwrap_or(what) } else { what };
                    let target = str_lit(cx, what).map(|m| format!("={m}")).unwrap_or_else(|| view_name(cx, what, 0).to_string());
                    if target.len() > 1 {
                        add_route(cx, RouteKind::Mount, "", &path, &target, "", None, n);
                    }
                }
                None => {
                    let target = view_name(cx, view, 0);
                    if !target.is_empty() {
                        add_route(cx, RouteKind::Route, "", &path, target, "", None, n);
                    }
                }
            }
        }
        "attribute" => {
            let (what, owner) = (cx.field_text(f, "attribute"), cx.field_text(f, "object"));
            match what {
                "include_router" | "register_blueprint" => {
                    let (by_place, by_name) = arguments(cx, n);
                    let Some(target) = by_place.first().map(|a| view_name(cx, *a, 3)).filter(|t| !t.is_empty()) else { return };
                    let prefix = by_name.iter().find(|(k, _)| matches!(*k, "prefix" | "url_prefix")).map(|(_, v)| prefix_of(cx, *v)).unwrap_or_default();
                    add_route(cx, RouteKind::Mount, "", &prefix, target, owner, None, n);
                }
                "add_url_rule" | "add_api_route" => {
                    let (by_place, by_name) = arguments(cx, n);
                    let Some(path) = by_place.first().and_then(|a| str_lit(cx, *a)).filter(|p| p.is_empty() || p.starts_with('/')) else { return };
                    let named = by_name.iter().find(|(k, _)| matches!(*k, "view_func" | "endpoint")).map(|(_, v)| *v);
                    // Flask: (rule, endpoint name, view). FastAPI: (path, endpoint).
                    let placed = if what == "add_url_rule" { by_place.get(2) } else { by_place.get(1) }.copied();
                    let Some(target) = named.or(placed).map(|v| view_name(cx, v, 0)).filter(|t| !t.is_empty()) else { return };
                    let method = methods_of(cx, &by_name).unwrap_or_else(|| "GET".to_string());
                    add_route(cx, RouteKind::Route, &method, &path, target, owner, None, n);
                }
                _ => {}
            }
        }
        _ => {}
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
