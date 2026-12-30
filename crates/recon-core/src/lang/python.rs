use tree_sitter::Node;

use super::{Ctx, DOC_CAP, Visitor, collapse, simple_qual, sql};
use crate::model::*;

#[derive(Default)]
pub struct PyV {
    /// Locals made by calling something, `x = Thing(...)`: the function they
    /// are in, their name and what was called. A method called on one is
    /// recorded against what was called, so the resolver can try it as a class.
    made: Vec<(Option<u32>, String, String)>,
    /// Locals that hold a row, or a query for rows: the function they are in,
    /// their name and the model they came from, `user = session.get(User, id)`.
    rows: Vec<(Option<u32>, String, String)>,
    /// The file imports from `django.urls`, so `path(...)` is a URL pattern.
    django: bool,
}

/// Decorators that register the function under them at a path.
const VERBS: &[&str] = &["get", "post", "put", "delete", "patch", "head", "options", "websocket", "route", "api_route"];

/// What asks a model for rows, in Django, SQLAlchemy, SQLModel and Peewee.
const READING: &[&str] = &[
    "get", "aget", "filter", "filter_by", "exclude", "all", "first", "afirst", "last", "alast", "one", "one_or_none", "scalar", "scalars", "values",
    "values_list", "order_by", "count", "acount", "exists", "aexists", "select", "select_related", "prefetch_related", "annotate", "aggregate",
    "latest", "earliest", "in_bulk", "iterator", "only", "defer", "distinct", "dates", "datetimes", "get_or_none", "get_by_id", "get_or_404",
    "first_or_404", "refresh_from_db", "query", "where", "join", "limit", "find", "find_one", "fetch", "paginate",
];
/// What changes a model's rows.
const CHANGING: &[&str] = &[
    "save", "asave", "delete", "adelete", "create", "acreate", "bulk_create", "abulk_create", "bulk_update", "abulk_update", "update", "aupdate",
    "update_or_create", "aupdate_or_create", "get_or_create", "aget_or_create", "insert", "insert_many", "replace",
];

/// What a chain of calls does, taken together: `filter(...).delete()` changes.
fn access_of(verbs: &[&str]) -> u8 {
    if verbs.iter().any(|v| CHANGING.contains(v)) {
        let both = verbs.iter().any(|v| v.contains("get_or_create"));
        WRITES | if both { READS } else { 0 }
    } else if verbs.iter().any(|v| READING.contains(v)) {
        READS
    } else {
        0
    }
}

/// Whether what was called gives back the model it was called on, or rows of
/// it: `Entry(...)`, `Entry.objects.current()`, `Item.model_validate(...)`.
/// Not `Entry.next_feed()`, which could give back anything.
fn gives_rows(called: &str) -> bool {
    const COPIES: &[&str] = &["model_validate", "model_construct", "model_copy", "validate", "parse_obj", "from_orm", "construct", "copy"];
    let last = called.rsplit('.').next().unwrap_or("");
    names_class(last) || called.contains(".objects.") || READING.contains(&last) || CHANGING.contains(&last) || COPIES.contains(&last)
}

/// Whether part of a dotted name is written the way classes are.
fn names_class(name: &str) -> bool {
    name.split('.').any(|s| s.starts_with(|c: char| c.is_ascii_uppercase()) && s.bytes().any(|b| b.is_ascii_lowercase()))
}

/// The calls made on what `call` gives back: `where`, `limit` for the inner
/// call of `query(User).where(x).limit(1)`.
fn called_on<'a>(cx: &Ctx<'a>, call: Node) -> Vec<&'a str> {
    let (mut out, mut cur) = (Vec::new(), call);
    while let Some(p) = cur.parent() {
        match p.kind() {
            "attribute" if p.child_by_field_name("object") == Some(cur) => {
                if p.parent().is_some_and(|c| c.kind() == "call" && c.child_by_field_name("function") == Some(p)) {
                    out.push(cx.field_text(p, "attribute"));
                }
            }
            "call" if p.child_by_field_name("function") == Some(cur) => {}
            "subscript" if p.child_by_field_name("value") == Some(cur) => {}
            "await" | "parenthesized_expression" => {}
            _ => break,
        }
        cur = p;
    }
    out
}

impl PyV {
    /// What a local holds, when that is known: a model, or the call that
    /// made it (`Entry.objects.get`).
    fn held(&self, cx: &Ctx, name: &str) -> Option<&str> {
        let scope = cx.enclosing_fn();
        let of = |list: &'_ [(Option<u32>, String, String)]| list.iter().rposition(|m| m.0 == scope && m.1 == name);
        match of(&self.rows) {
            Some(i) => Some(self.rows[i].2.as_str()),
            None => of(&self.made).map(|i| self.made[i].2.trim_end_matches("()")).filter(|m| gives_rows(m)),
        }
    }

    /// The model whose rows an expression gives: `session.get(User, id)`,
    /// `session.exec(select(User)).first()`, or a local that holds the same.
    fn rows_of(&self, cx: &Ctx, mut n: Node) -> Option<String> {
        for _ in 0..12 {
            n = match n.kind() {
                "await" | "parenthesized_expression" => n.named_child(0)?,
                "subscript" => n.child_by_field_name("value")?,
                "identifier" => return self.held(cx, cx.text(n)).filter(|h| names_class(h)).map(str::to_string),
                "call" => {
                    let f = n.child_by_field_name("function")?;
                    let name = if f.kind() == "attribute" { cx.field_text(f, "attribute") } else { cx.text(f) };
                    let first = arguments(cx, n).0.first().copied();
                    let direct = matches!(name, "select" | "query" | "get" | "get_object_or_404" | "get_list_or_404" | "aget_object_or_404");
                    match first {
                        Some(a) if direct && matches!(a.kind(), "identifier" | "attribute") && names_class(cx.text(a)) => {
                            return Some(simple_qual(cx.text(a)).to_string()).filter(|m| !m.is_empty());
                        }
                        Some(a) if matches!(name, "exec" | "execute" | "scalar" | "scalars" | "scalar_one" | "list" | "get_object_or_404") => a,
                        _ if f.kind() == "attribute" => {
                            let whole = simple_qual(cx.text(f));
                            if names_class(whole) {
                                return gives_rows(whole).then(|| whole.to_string());
                            }
                            // `rows.order_by("x")` gives rows of the same model.
                            f.child_by_field_name("object").filter(|_| READING.contains(&name))?
                        }
                        _ => return None,
                    }
                }
                _ => return None,
            };
        }
        None
    }

    fn hold_rows(&mut self, cx: &Ctx, left: Node, right: Option<Node>) {
        if left.kind() != "identifier" {
            return;
        }
        let (scope, name) = (cx.enclosing_fn(), cx.text(left).to_string());
        let model = right.and_then(|r| self.rows_of(cx, r)).filter(|m| m.len() <= 60);
        self.rows.retain(|m| !(m.0 == scope && m.1 == name));
        if let Some(model) = model {
            self.rows.push((scope, name, model));
        }
    }

    /// Notes what a call asks of a table, in any of the ways it can say so.
    fn ask(&self, cx: &mut Ctx, call: Node, f: Node) {
        let after = called_on(cx, call);
        let (callee, owner) = match f.kind() {
            "identifier" => (cx.text(f), None),
            "attribute" => (cx.field_text(f, "attribute"), f.child_by_field_name("object")),
            _ => return,
        };
        let args = arguments(cx, call).0;
        if sql::takes_sql(callee)
            && let Some(text) = args.first().filter(|a| matches!(a.kind(), "string" | "concatenated_string"))
        {
            let raw = cx.text(*text).trim_start_matches(|c: char| c.is_ascii_alphabetic() || c == '(' || c.is_whitespace());
            cx.add_sql(raw.trim_matches(['"', '\'']), call);
        }
        self.ask_passed(cx, call, callee, owner, &args, &after);
        // The rest is about a whole chain, judged once, at its last call.
        if !after.is_empty() {
            return;
        }
        let mut verbs = Vec::new();
        let mut cur = call;
        let root = loop {
            match cur.kind() {
                "call" => {
                    let Some(f) = cur.child_by_field_name("function") else { return };
                    match f.kind() {
                        "attribute" => {
                            verbs.push(cx.field_text(f, "attribute"));
                            let Some(o) = f.child_by_field_name("object") else { return };
                            cur = o;
                        }
                        "identifier" if cx.text(f) == "super" => break "super()",
                        _ => return,
                    }
                }
                "subscript" | "await" | "parenthesized_expression" => {
                    let Some(inner) = cur.named_child(0) else { return };
                    cur = inner;
                }
                "attribute" if cx.text(cur).contains('(') => {
                    let Some(o) = cur.child_by_field_name("object") else { return };
                    cur = o;
                }
                "identifier" | "attribute" => break simple_qual(cx.text(cur)),
                _ => return,
            }
        };
        let Some(&verb) = verbs.last() else { return };
        let access = access_of(&verbs);
        let (head, rest) = root.split_once('.').unwrap_or((root, ""));
        if matches!(head, "self" | "cls" | "super()") {
            if access != 0 && (rest.is_empty() || rest.starts_with("__class__")) {
                cx.add_ask(AskHow::Chain, root, verb, access, call);
            }
            return;
        }
        match self.held(cx, head).map(str::to_string) {
            Some(held) => {
                if access != 0 && rest.is_empty() && names_class(&held) {
                    cx.add_ask(AskHow::Held, &held, verb, access, call);
                }
            }
            None if names_class(root) => cx.add_ask(AskHow::Chain, root, verb, access, call),
            None => {}
        }
    }

    /// `select(Item)`, `session.add(item)`, `get_object_or_404(Entry, pk=1)`.
    fn ask_passed(&self, cx: &mut Ctx, call: Node, callee: &str, owner: Option<Node>, args: &[Node], after: &[&str]) {
        let session = owner.is_some_and(|o| {
            let text = simple_qual(cx.text(o));
            let last = text.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
            last.contains("session") || last == "db" || self.held(cx, text).is_some_and(|h| h.to_ascii_lowercase().contains("session"))
        });
        // (what it does, whether a row will do or only the model itself)
        let (mut access, rows) = match callee {
            "select" | "select_from" | "outerjoin" | "join" => (READS, false),
            "query" | "get" if session => (READS, false),
            "get_object_or_404" | "get_list_or_404" | "aget_object_or_404" | "aget_list_or_404" => (READS, true),
            "add" | "add_all" | "merge" if session => (WRITES, true),
            "delete" if session => (WRITES, true),
            "insert" | "update" | "delete" => (WRITES, false),
            _ => return,
        };
        // `db.query(User).filter(...).delete()`.
        if callee == "query" && access_of(after) & WRITES != 0 {
            access = WRITES;
        }
        for arg in args.iter().take(8) {
            let mut c = arg.walk();
            let each: Vec<Node> = if matches!(arg.kind(), "list" | "tuple") { arg.named_children(&mut c).take(8).collect() } else { vec![*arg] };
            for a in each {
                let text = match a.kind() {
                    "identifier" | "attribute" => simple_qual(cx.text(a)),
                    // `session.add(Item(title="x"))`.
                    "call" if rows => simple_qual(cx.field_text(a, "function")),
                    _ => "",
                };
                let head = text.split('.').next().unwrap_or("");
                let name = match self.held(cx, head) {
                    Some(held) if rows && head == text => held.to_string(),
                    Some(_) => continue,
                    None => text.to_string(),
                };
                if names_class(&name) {
                    cx.add_ask(AskHow::Passed, &name, callee, access, call);
                }
            }
        }
    }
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
                    self.ask(cx, n, f);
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
                    self.hold_rows(cx, left, Some(right));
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
                        // The kind of view says what it does with the rows. A
                        // form's `Meta` names the table and does neither.
                        let mut up = n.parent();
                        while up.is_some_and(|p| p.kind() != "class_definition") {
                            up = up.and_then(|p| p.parent());
                        }
                        let bases = up.map(|k| cx.field_text(k, "superclasses")).unwrap_or("");
                        let access = if ["CreateView", "UpdateView", "DeleteView", "ViewSet"].iter().any(|v| bases.contains(v)) {
                            READS | WRITES
                        } else if bases.contains("View") {
                            READS
                        } else {
                            0
                        };
                        cx.add_ask(AskHow::Passed, class, "model", access, n);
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
            // `for user in session.exec(select(User)): session.delete(user)`.
            "for_statement" => {
                if let Some(left) = n.child_by_field_name("left") {
                    self.hold_rows(cx, left, n.child_by_field_name("right"));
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

/// A URL given as a regular expression, written as other routes are: what
/// stands for a value by its name, and the rest as it is in the URL.
fn spelled(pattern: &str) -> String {
    let mut out = String::new();
    let chars: Vec<char> = pattern.chars().collect();
    let mut at = 0;
    let value = |name: &str, out: &mut String| {
        // Two things in a row that have no name are one value.
        if name != "value" || !out.ends_with("{value}") {
            out.push_str(&format!("{{{name}}}"));
        }
    };
    while at < chars.len() {
        match chars[at] {
            '\\' => {
                at += 1;
                match chars.get(at) {
                    Some('d' | 'w' | 's' | 'D' | 'W' | 'S') => value("value", &mut out),
                    Some('A' | 'Z' | 'b' | 'B') | None => {}
                    Some(c) => out.push(*c),
                }
            }
            '[' => {
                at += 1;
                // A bracket that comes first is one of the characters.
                at += usize::from(chars.get(at) == Some(&'^'));
                at += usize::from(chars.get(at) == Some(&']'));
                while at < chars.len() && chars[at] != ']' {
                    at += if chars[at] == '\\' { 2 } else { 1 };
                }
                value("value", &mut out);
            }
            '(' => {
                let start = at + 1;
                let (mut depth, mut set) = (1, false);
                at += 1;
                while at < chars.len() {
                    match chars[at] {
                        '\\' => at += 1,
                        '[' => set = true,
                        ']' => set = false,
                        '(' if !set => depth += 1,
                        ')' if !set => depth -= 1,
                        _ => {}
                    }
                    if depth == 0 {
                        break;
                    }
                    at += 1;
                }
                let inner: String = chars[start.min(chars.len())..at.min(chars.len())].iter().collect();
                let plain = inner.strip_prefix("?:").unwrap_or(&inner);
                if let Some((name, _)) = inner.strip_prefix("?P<").and_then(|rest| rest.split_once('>')) {
                    value(name, &mut out);
                } else if plain.contains('|') && plain.chars().all(|c| c.is_alphanumeric() || matches!(c, '|' | '_' | '-')) {
                    value(plain, &mut out);
                } else if !plain.starts_with('?') {
                    value("value", &mut out);
                }
            }
            '.' if matches!(chars.get(at + 1), Some('*' | '+')) => value("value", &mut out),
            '^' | '$' | '*' | '+' | '?' => {}
            '{' => {
                // So many of what is before it.
                while at < chars.len() && chars[at] != '}' {
                    at += 1;
                }
            }
            c => out.push(c),
        }
        at += 1;
    }
    out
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
            let path = path.trim_start_matches('^').trim_end_matches('$');
            let path = if cx.text(f) == "path" { path.to_string() } else { spelled(path) };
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

#[cfg(test)]
mod tests {
    use super::spelled;

    #[test]
    fn a_url_given_as_a_pattern_is_written_as_others_are() {
        for (pattern, url) in [
            (r"archive/(?P<year>[0-9]{4})/", "archive/{year}/"),
            (r"(?P<lang>[a-z-]+)/(?P<version>[\w.-]+)/search/", "{lang}/{version}/search/"),
            (r"(?P<series>(?:\d{1,2}\.[0-2]|\d{4}))/roadmap/", "{series}/roadmap/"),
            (r"(.*)/index/", "{value}/index/"),
            (r"([0-9a-z_.-]+)/(tarball|wheel)/", "{value}/{tarball|wheel}/"),
            (r"[a-z-]+/[\w.-]+/internals/team/", "{value}/{value}/internals/team/"),
            (r"models/(?P<app>[^.]+)\.(?P<model>[^/]+)/?", "models/{app}.{model}/"),
            (r"feed\.xml", "feed.xml"),
            ("about/", "about/"),
            ("", ""),
            // One that is not finished does no harm.
            (r"a/(?P<b", "a/"),
        ] {
            assert_eq!(spelled(pattern), url, "{pattern}");
        }
    }
}
