//! TypeScript, TSX and JavaScript share one visitor; their grammars use the
//! same node names for everything extracted here.

use tree_sitter::Node;

use super::{Ctx, Visitor, clean_doc, collapse, simple_qual, sql};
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

    /// Notes what a function's parameters hold. `(req, res)` is how every
    /// Node server hands a handler the reply it must send; a parameter with a
    /// class for its type is an instance of it; any other parameter hides
    /// whatever its name meant outside.
    fn params(&mut self, cx: &Ctx, list: &[(Node, Option<Node>)]) {
        let scope = cx.enclosing_fn();
        for (name, _) in list {
            let name = cx.text(*name);
            self.made.retain(|m| !(m.0 == scope && m.1 == name));
        }
        let named = |i: usize| list.get(i).map(|p| cx.text(p.0)).unwrap_or("");
        let replies = matches!(named(0), "req" | "request" | "_req" | "_request" | "_")
            && matches!(named(1), "res" | "response" | "reply" | "resp");
        for (i, (name, ty)) in list.iter().enumerate() {
            if replies && i == 1 {
                self.made.push((scope, cx.text(*name).to_string(), REPLY.to_string()));
            } else if let Some(ty) = ty.and_then(|t| t.named_child(0)).filter(|t| t.kind() == "type_identifier") {
                self.made.push((scope, cx.text(*name).to_string(), format!("{}()", cx.text(ty))));
            }
        }
    }
}

/// Records that a class keeps an instance of `ty` in `this.<name>`: a typed
/// field, or a constructor parameter that is also a field, which is how
/// NestJS and Angular hand a class what it depends on.
fn class_field(cx: &mut Ctx, name: &str, ty: Option<Node>) {
    let Some(ty) = ty.and_then(|t| t.named_child(0)).filter(|t| t.kind() == "type_identifier") else { return };
    let ty = cx.text(ty);
    if let Some(class) = cx.enclosing_class() {
        let extra = &mut cx.out.syms[class as usize].extra;
        if extra.len() < 1500 && is_plain_name(name) {
            extra.push_str(&format!("{name}:{ty};"));
        }
    }
}

/// What a handler's reply parameter is recorded as holding.
const REPLY: &str = "$reply()";

/// The name a chain of calls starts from: `res` in `res.status(404).json(x)`.
fn chain_root(mut n: Node) -> Option<Node> {
    for _ in 0..6 {
        n = match n.kind() {
            "call_expression" => n.child_by_field_name("function")?,
            "member_expression" => n.child_by_field_name("object")?,
            "identifier" => return Some(n),
            _ => return None,
        };
    }
    None
}

/// What a module-level name holds, for the files that use it: the type
/// written for it, else the class or function called to make it.
fn holds<'a>(cx: &Ctx<'a>, declarator: Node, value: Option<Node>) -> &'a str {
    let named = |t: Node| match t.kind() {
        "type_identifier" | "nested_type_identifier" => simple_qual(cx.text(t)),
        "generic_type" => t.child_by_field_name("name").map(|n| simple_qual(cx.text(n))).unwrap_or(""),
        _ => "",
    };
    if let Some(t) = declarator.child_by_field_name("type").and_then(|t| t.named_child(0)) {
        let t = named(t);
        if !t.is_empty() {
            return t;
        }
    }
    let mut v = value;
    for _ in 0..4 {
        let Some(n) = v else { return "" };
        match n.kind() {
            "await_expression" | "parenthesized_expression" | "non_null_expression" => v = n.named_child(0),
            "as_expression" | "satisfies_expression" => {
                let t = n.named_child(1).map(named).unwrap_or("");
                if !t.is_empty() {
                    return t;
                }
                v = n.named_child(0);
            }
            "new_expression" => return simple_qual(cx.field_text(n, "constructor")),
            "call_expression" => return simple_qual(cx.field_text(n, "function")),
            _ => return "",
        }
    }
    ""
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
                    let idx = cx.add_sym(n, SymKind::Method, name, sig, doc, flags, true);
                    controller_routes(cx, n, idx);
                }
            }
            "public_field_definition" | "field_definition" => {
                // Class property holding a function: `handle = () => { ... }`.
                let name = cx.field_text(n, "name").to_string();
                let name = if name.is_empty() { cx.field_text(n, "property").to_string() } else { name };
                let value = n.child_by_field_name("value");
                if value.is_none_or(|v| !is_fn(v.kind())) {
                    class_field(cx, &name, n.child_by_field_name("type"));
                }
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
            "formal_parameters" => {
                let mut c = n.walk();
                let list: Vec<(Node, Option<Node>)> = n
                    .named_children(&mut c)
                    .filter_map(|p| match p.kind() {
                        "identifier" => Some((p, None)),
                        "required_parameter" | "optional_parameter" => {
                            let name = p.child_by_field_name("pattern").filter(|x| x.kind() == "identifier")?;
                            Some((name, p.child_by_field_name("type")))
                        }
                        "assignment_pattern" => p.child_by_field_name("left").filter(|x| x.kind() == "identifier").map(|x| (x, None)),
                        _ => None,
                    })
                    .collect();
                self.params(cx, &list);
                // `constructor(private readonly users: UsersService)`.
                let mut c = n.walk();
                let fields: Vec<Node> = n
                    .named_children(&mut c)
                    .filter(|p| p.kind() == "required_parameter")
                    .filter(|p| {
                        let mut c = p.walk();
                        p.children(&mut c).any(|k| matches!(k.kind(), "accessibility_modifier" | "readonly"))
                    })
                    .collect();
                for p in fields {
                    if let Some(name) = p.child_by_field_name("pattern").filter(|x| x.kind() == "identifier") {
                        class_field(cx, cx.text(name), p.child_by_field_name("type"));
                    }
                }
            }
            "arrow_function" => {
                // `res => res.json()`: one parameter, written without brackets.
                if let Some(p) = n.child_by_field_name("parameter").filter(|p| p.kind() == "identifier") {
                    self.params(cx, &[(p, None)]);
                }
            }
            "variable_declarator" => {
                if let Some(name) = n.child_by_field_name("name") {
                    self.assign(cx, name, n.child_by_field_name("value"));
                    router_prefix(cx, n, name);
                }
                declarator(cx, n)
            }
            "assignment_expression" => {
                if let Some(left) = n.child_by_field_name("left") {
                    let right = n.child_by_field_name("right");
                    self.assign(cx, left, right);
                    // CommonJS: `exports.list = function (req, res) {}`.
                    if left.kind() == "member_expression"
                        && matches!(cx.field_text(left, "object"), "exports" | "module.exports")
                        && cx.at_module_level()
                        && let Some(f) = right.filter(|r| is_fn(r.kind()))
                    {
                        let name = cx.field_text(left, "property");
                        if is_plain_name(name) {
                            let sig = cx.sig(n, f.child_by_field_name("body"));
                            let doc = doc_before(cx, n.parent().unwrap_or(n));
                            cx.add_sym(n, SymKind::Function, name, sig.trim_end_matches("=>").trim_end().to_string(), doc, F_EXPORTED, true);
                        }
                    }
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
                ask(cx, n, f);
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
                            match loaded(cx, n) {
                                // `dynamic(() => import("./Form"))`: what is
                                // loaded is run by whatever renders the result,
                                // so the code around the loader calls it.
                                Some(member) => {
                                    let alias = format!("import@{}", n.start_position().row + 1);
                                    cx.add_import(&spec, "*", &alias, 0, n);
                                    cx.add_ref(RefKind::Call, member, &alias, n);
                                }
                                None => cx.add_import(&spec, "", "", 0, n),
                            }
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
                        let held = |o: Node| self.made.iter().find(|m| m.0 == scope && m.1 == cx.text(o)).map(|m| m.2.as_str());
                        let made = match obj {
                            Some(o) if o.kind() == "identifier" => held(o),
                            // `res.status(200).json(x)` is still the reply.
                            Some(o) if o.kind() == "call_expression" => chain_root(o).and_then(held).filter(|h| *h == REPLY),
                            _ => None,
                        };
                        let qual = made.or(obj.map(|o| member_qual(cx, o))).unwrap_or("");
                        cx.add_ref(RefKind::Method, cx.field_text(f, "property"), qual, n);
                        // After the call is recorded, so that it belongs to
                        // the code around it and not to the handler it registers.
                        route_call(cx, n, f);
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

/// Notes the tables a call names in its text: SQL, or a query builder's
/// `selectFrom("Booking")`. Prisma and model classes are known from the call
/// itself, once it is resolved.
fn ask(cx: &mut Ctx, call: Node, f: Node) {
    let callee = match f.kind() {
        "identifier" => cx.text(f),
        "member_expression" => cx.field_text(f, "property"),
        _ => return,
    };
    let access = match callee {
        "selectFrom" => READS,
        "insertInto" | "updateTable" | "deleteFrom" => WRITES,
        _ if sql::takes_sql(callee) => 0,
        _ => return,
    };
    let Some(args) = call.child_by_field_name("arguments") else { return };
    // `` sql`SELECT ...` `` is given its text without brackets.
    let first = if args.kind() == "template_string" { args } else { args.named_child(0).unwrap_or(args) };
    if !matches!(first.kind(), "string" | "template_string") {
        return;
    }
    let text = unquote(cx.text(first));
    if access == 0 {
        return cx.add_sql(text, call);
    }
    // `selectFrom("public.Booking as b")`.
    let table = text.split_whitespace().next().unwrap_or("").rsplit('.').next().unwrap_or("");
    if !table.is_empty() && table.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        cx.add_ask(AskHow::Table, table, "kysely", access, call);
    }
}

/// Methods that register a handler at a path on an Express-style router.
const VERBS: &[&str] = &["get", "post", "put", "delete", "patch", "all", "head", "options"];
/// Things with a `get(path, ...)` that make requests instead of answering them.
const CLIENTS: &[&str] = &["axios", "http", "https", "$", "jQuery", "superagent", "got", "ky", "cy", "nock", "request", "agent", "supertest"];
/// What a server is usually called when it is handed to a file that imports no framework.
const SERVERS: &[&str] = &["app", "router", "server", "fastify", "routes"];

fn is_framework(module: &str) -> bool {
    matches!(
        module,
        "express" | "koa" | "@koa/router" | "koa-router" | "fastify" | "hono" | "restify" | "polka" | "itty-router" | "@hapi/hapi" | "router" | "express-promise-router" | "elysia"
    ) || module.starts_with("hono/")
        || module.starts_with("@hono/")
        || module.starts_with("@fastify/")
}

/// Whether `owner.get('/x', ...)` in this file registers a route: the file
/// uses a server framework, or the owner has a server's usual name.
fn serves(cx: &Ctx, owner: &str) -> bool {
    let last = owner.rsplit('.').next().unwrap_or("");
    if last.is_empty() || CLIENTS.contains(&last) {
        return false;
    }
    SERVERS.contains(&last) || cx.out.imports.iter().any(|i| is_framework(&i.module))
}

/// A string literal's text: quoted, or a template with nothing substituted.
fn js_str(cx: &Ctx, n: Node) -> Option<String> {
    match n.kind() {
        "string" => Some(unquote(cx.text(n)).to_string()),
        "template_string" => {
            let mut c = n.walk();
            let plain = !n.named_children(&mut c).any(|k| k.kind() == "template_substitution");
            plain.then(|| unquote(cx.text(n)).to_string())
        }
        _ => None,
    }
    .filter(|s| s.len() <= 200 && !s.contains('\n'))
}

fn call_args<'t>(call: Node<'t>) -> Vec<Node<'t>> {
    let Some(args) = call.child_by_field_name("arguments") else { return Vec::new() };
    let mut c = args.walk();
    args.named_children(&mut c).filter(|k| k.kind() != "comment").collect()
}

#[allow(clippy::too_many_arguments)]
fn add_route(cx: &mut Ctx, kind: RouteKind, method: &str, path: &str, target: &str, owner: &str, sym: Option<u32>, at: Node) {
    cx.out.routes.push(RouteFact {
        kind,
        method: method.to_string(),
        path: path.to_string(),
        target: target.to_string(),
        owner: owner.to_string(),
        sym,
        line: at.start_position().row as u32 + 1,
    });
}

/// Decorators that make a controller's method answer a request, as NestJS has them.
const DECORATED: &[&str] = &["Get", "Post", "Put", "Delete", "Patch", "All", "Head", "Options"];

/// What a decorator calls, and with what: `@Get(':id')` is `Get` and its arguments.
fn decorator_call<'t, 'a>(cx: &Ctx<'a>, d: Node<'t>) -> Option<(&'a str, Vec<Node<'t>>)> {
    let call = d.named_child(0).filter(|c| c.kind() == "call_expression")?;
    let f = call.child_by_field_name("function").filter(|f| f.kind() == "identifier")?;
    Some((cx.text(f), call_args(call)))
}

/// The path a route decorator is given: none, a string, the first of a
/// list, or the `path` of an options object. None when it is not written out.
fn decorator_path(cx: &Ctx, args: &[Node]) -> Option<String> {
    let Some(first) = args.first() else { return Some(String::new()) };
    let one = |n: Node| if n.kind() == "array" { n.named_child(0).and_then(|s| js_str(cx, s)) } else { js_str(cx, n) };
    if first.kind() != "object" {
        return one(*first);
    }
    let mut c = first.walk();
    let path = first.named_children(&mut c).find(|p| p.kind() == "pair" && unquote(cx.field_text(*p, "key")) == "path");
    match path {
        Some(pair) => pair.child_by_field_name("value").and_then(one),
        None => Some(String::new()),
    }
}

/// `@Get(':id')` over a method of a class marked `@Controller('users')`.
fn controller_routes(cx: &mut Ctx, method: Node, sym: u32) {
    let mut found: Vec<(&str, Option<String>, Node)> = Vec::new();
    let mut prev = method.prev_named_sibling();
    while let Some(p) = prev {
        match p.kind() {
            "decorator" => {
                if let Some((name, args)) = decorator_call(cx, p).filter(|d| DECORATED.contains(&d.0)) {
                    found.push((name, decorator_path(cx, &args), p));
                }
            }
            "comment" => {}
            _ => break,
        }
        prev = p.prev_named_sibling();
    }
    if found.is_empty() {
        return;
    }
    // The class's own decorators sit on it, or on the `export` in front of it.
    let Some(class) = method.parent().and_then(|body| body.parent()) else { return };
    let mut prefix: Option<String> = None;
    for holder in [Some(class), class.parent().filter(|p| p.kind() == "export_statement")].into_iter().flatten() {
        let mut c = holder.walk();
        let decorators: Vec<Node> = holder.children(&mut c).filter(|d| d.kind() == "decorator").collect();
        for d in decorators {
            if let Some((_, args)) = decorator_call(cx, d).filter(|d| d.0 == "Controller") {
                prefix = decorator_path(cx, &args);
            }
        }
    }
    let Some(prefix) = prefix else { return };
    for (verb, path, at) in found {
        let Some(path) = path else { continue };
        let segs: Vec<&str> = prefix.split('/').chain(path.split('/')).filter(|s| !s.is_empty()).collect();
        let method = if verb == "All" { "ANY".to_string() } else { verb.to_ascii_uppercase() };
        add_route(cx, RouteKind::Route, &method, &format!("/{}", segs.join("/")), "", "", Some(sym), at);
    }
}

/// The `prefix` an options object gives: `{ prefix: '/v1' }`.
fn prefix_option(cx: &Ctx, obj: Node) -> Option<String> {
    if obj.kind() != "object" {
        return None;
    }
    let mut c = obj.walk();
    obj.named_children(&mut c)
        .filter(|p| p.kind() == "pair" && unquote(cx.field_text(*p, "key")) == "prefix")
        .find_map(|p| p.child_by_field_name("value").and_then(|v| js_str(cx, v)))
        .filter(|p| p.starts_with('/'))
}

/// `const router = new Router({ prefix: '/users' })`.
fn router_prefix(cx: &mut Ctx, n: Node, name: Node) {
    let Some(value) = n.child_by_field_name("value").filter(|v| matches!(v.kind(), "new_expression" | "call_expression")) else { return };
    if name.kind() != "identifier" {
        return;
    }
    if let Some(prefix) = call_args(value).first().and_then(|a| prefix_option(cx, *a)) {
        add_route(cx, RouteKind::Prefix, "", &prefix, "", cx.text(name), None, n);
    }
}

/// Routes declared by a call on a router: `app.get('/x', handler)`,
/// `router.route('/x').get(a).post(b)`, `app.use('/api', router)`,
/// `fastify.register(routes, { prefix: '/v1' })`.
fn route_call(cx: &mut Ctx, n: Node, f: Node) {
    let prop = cx.field_text(f, "property");
    let Some(obj) = f.child_by_field_name("object") else { return };
    let args = call_args(n);
    if VERBS.contains(&prop) {
        let (path, owner, handlers) = match obj.kind() {
            "identifier" | "member_expression" => {
                let Some(path) = args.first().and_then(|a| js_str(cx, *a)) else { return };
                (path, obj, &args[1..])
            }
            "call_expression" => {
                // Down a chain of verbs to the `.route('/x')` it began with.
                let mut cur = obj;
                let mut found = None;
                for _ in 0..8 {
                    let Some(cf) = cur.child_by_field_name("function").filter(|cf| cf.kind() == "member_expression") else { break };
                    let Some(below) = cf.child_by_field_name("object") else { break };
                    let cprop = cx.field_text(cf, "property");
                    if cprop == "route" {
                        found = call_args(cur).first().and_then(|a| js_str(cx, *a)).map(|p| (p, below));
                        break;
                    }
                    if !VERBS.contains(&cprop) || below.kind() != "call_expression" {
                        break;
                    }
                    cur = below;
                }
                let Some((path, owner)) = found else { return };
                (path, owner, &args[..])
            }
            _ => return,
        };
        let owner = member_qual(cx, owner);
        let Some(last) = handlers.last().copied() else { return };
        if !path.starts_with('/') || !serves(cx, owner) {
            return;
        }
        let method = if prop == "all" { "ANY".to_string() } else { prop.to_ascii_uppercase() };
        // A wrapper around the handler: what it was given is the handler.
        let inner = if last.kind() == "call_expression" {
            let given = call_args(last);
            given.iter().rev().find(|a| is_fn(a.kind())).or(given.first().filter(|_| given.len() == 1)).copied()
        } else {
            Some(last)
        };
        match inner {
            Some(h) if is_fn(h.kind()) => {
                // The handler has no name of its own, so it takes the route's:
                // what it calls is then its own, and it can be walked from.
                let name: String = format!("{method} {path}").chars().take(80).collect();
                let sig = cx.sig(n, h.child_by_field_name("body"));
                let sym = cx.add_sym(h, SymKind::Function, &name, sig.trim_end_matches("=>").trim_end().to_string(), String::new(), 0, true);
                add_route(cx, RouteKind::Route, &method, &path, "", owner, Some(sym), n);
            }
            Some(h) if matches!(h.kind(), "identifier" | "member_expression") => {
                let target = simple_qual(cx.text(h));
                if !target.is_empty() {
                    add_route(cx, RouteKind::Route, &method, &path, target, owner, None, n);
                }
            }
            _ => {}
        }
        return;
    }
    let owner = member_qual(cx, obj);
    // What a mount names: a router by its name, or a module required in place.
    let mounted = |cx: &Ctx, a: Node| -> Option<String> {
        match a.kind() {
            "identifier" | "member_expression" => Some(simple_qual(cx.text(a)).to_string()).filter(|t| !t.is_empty()),
            "call_expression" if cx.field_text(a, "function") == "require" => string_arg(cx, a).map(|m| format!("={m}")),
            _ => None,
        }
    };
    match prop {
        "use" | "route" if args.len() >= 2 => {
            let (Some(path), Some(last)) = (js_str(cx, args[0]), args.last()) else { return };
            if path.starts_with('/') && serves(cx, owner) && let Some(target) = mounted(cx, *last) {
                add_route(cx, RouteKind::Mount, "", &path, &target, owner, None, n);
            }
        }
        "register" if args.len() >= 2 => {
            if serves(cx, owner) && let (Some(target), Some(prefix)) = (mounted(cx, args[0]), prefix_option(cx, args[1])) {
                add_route(cx, RouteKind::Mount, "", &prefix, &target, owner, None, n);
            }
        }
        _ => {}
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

/// What a loader takes from the module it loads: `() => import("./a")` takes
/// the default export, and `() => import("./a").then((m) => m.Form)` takes
/// `Form`. None for an `import()` that is not the whole of a loader, since
/// what the code around it does with the module is not known.
fn loaded<'a>(cx: &Ctx<'a>, import: Node) -> Option<&'a str> {
    let is_body = |n: Node| n.parent().is_some_and(|p| p.kind() == "arrow_function" && p.child_by_field_name("body") == Some(n));
    if is_body(import) {
        return Some("default");
    }
    // `import("./a").then((m) => m.Form)`, or `({ default: m.Form })`.
    let then = import.parent().filter(|p| p.kind() == "member_expression" && cx.field_text(*p, "property") == "then")?;
    let call = then.parent().filter(|c| c.kind() == "call_expression" && is_body(*c))?;
    let picker = call.child_by_field_name("arguments")?.named_child(0).filter(|f| f.kind() == "arrow_function")?;
    let mut body = picker.child_by_field_name("body")?;
    if body.kind() == "parenthesized_expression" {
        body = body.named_child(0)?;
    }
    if body.kind() == "object" {
        let mut c = body.walk();
        body = body
            .named_children(&mut c)
            .find(|pair| pair.kind() == "pair" && cx.field_text(*pair, "key") == "default")
            .and_then(|pair| pair.child_by_field_name("value"))?;
    }
    (body.kind() == "member_expression" && body.child_by_field_name("object").is_some_and(|o| o.kind() == "identifier"))
        .then(|| cx.field_text(body, "property"))
        .filter(|name| !name.is_empty())
}

/// The expression inside a cast or brackets: `forwardRef(Inner) as Shape`.
fn uncast(mut n: Node) -> Node {
    while matches!(n.kind(), "as_expression" | "satisfies_expression" | "parenthesized_expression" | "non_null_expression") {
        match n.named_child(0) {
            Some(inner) => n = inner,
            None => break,
        }
    }
    n
}

/// A function that takes a component and gives one back, by its name:
/// `forwardRef`, `memo`, `observer`, and anything called `withSomething`.
fn wraps_component(callee: &str) -> bool {
    let last = callee.rsplit('.').next().unwrap_or(callee);
    let last = last.split('<').next().unwrap_or(last);
    matches!(last, "forwardRef" | "memo" | "observer") || last.strip_prefix("with").is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_uppercase()))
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
    let bare = value.map(uncast);
    match bare.filter(|v| is_fn(v.kind())) {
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
            let call = bare.filter(|v| v.kind() == "call_expression");
            let passed = call
                .and_then(|v| v.child_by_field_name("arguments"))
                .and_then(|args| args.named_child(0))
                .filter(|first| first.kind() == "identifier")
                .map(|first| cx.text(first));
            let wrapped = passed.filter(|inner| cx.out.syms.iter().any(|s| s.kind == SymKind::Function && s.name == *inner));
            if let Some(inner) = wrapped {
                cx.add_sym(n, SymKind::Function, &name, collapse(cx.text(stmt), super::SIG_CAP), doc, flags, true);
                cx.add_ref(RefKind::Call, inner, "", n);
                return;
            }
            let raw = cx.text(stmt).split('=').next().unwrap_or("");
            let idx = cx.add_sym(n, SymKind::Variable, &name, collapse(raw, 100), doc, flags, true);
            cx.out.syms[idx as usize].extra = holds(cx, n, value).to_string();
            // `memo(Table)` where `Table` is imported, or is written further
            // down: the name stays a variable, and rendering it runs `Table`.
            if let (Some(inner), Some(call)) = (passed, call)
                && wraps_component(cx.field_text(call, "function"))
            {
                cx.add_ref(RefKind::Call, inner, "", n);
            }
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
