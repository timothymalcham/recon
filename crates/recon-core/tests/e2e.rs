//! End-to-end: write a small repository to a temp folder, index it, and check
//! that the edges each language is expected to resolve are there with the right
//! provenance.

use std::fs;
use std::path::PathBuf;

use recon_core::atlas::Atlas;
use recon_core::index::{self, IndexOptions};
use recon_core::query;
use recon_core::store::Store;

struct Repo {
    root: PathBuf,
    store: Store,
}

fn build(name: &str, files: &[(&str, &str)]) -> Repo {
    let root = std::env::temp_dir().join(format!("recon-test-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    for (path, body) in files {
        let full = root.join(path);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, body).unwrap();
    }
    let db = root.join("index.db");
    index::index(&root, &db, &IndexOptions { threads: 2, ..Default::default() }).unwrap();
    Repo { store: Store::open(&db).unwrap(), root }
}

impl Repo {
    /// Provenance of the edge from `src` to `dst` (symbol names), if any.
    fn edge(&self, src: &str, dst_owner: &str, dst: &str) -> Option<u8> {
        self.store
            .conn
            .query_row(
                "SELECT e.prov FROM edges e
                 JOIN symbols s ON s.id = e.src_sym JOIN symbols d ON d.id = e.dst_sym
                 LEFT JOIN symbols p ON p.id = d.parent_id
                 WHERE s.name = ?1 AND d.name = ?3 AND COALESCE(p.name, '') = ?2",
                [src, dst_owner, dst],
                |r| r.get(0),
            )
            .ok()
    }

    fn file_dep(&self, src: &str, dst: &str) -> bool {
        self.store
            .conn
            .query_row(
                "SELECT 1 FROM file_deps d JOIN files a ON a.id = d.src_file JOIN files b ON b.id = d.dst_file
                 WHERE a.path = ?1 AND b.path = ?2",
                [src, dst],
                |_| Ok(()),
            )
            .is_ok()
    }
}

impl Drop for Repo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

const RESOLVED: u8 = 1;
const SELF_TYPE: u8 = 2;

#[test]
fn rust_follows_modules_declared_types_and_return_types() {
    let r = build(
        "rust",
        &[
            ("Cargo.toml", "[package]\nname = \"demo-app\"\n"),
            ("src/lib.rs", "pub mod store;\npub mod api;\npub use store::Store;\n"),
            (
                "src/store.rs",
                "pub struct Store { conn: Conn }\npub struct Conn;\n\
                 impl Conn { pub fn exec(&self) {} }\n\
                 impl Store {\n  pub fn open() -> Option<Store> { None }\n  pub fn conn(&self) -> &Conn { &self.conn }\n\
                 pub fn save(&self) { self.flush(); self.conn.exec(); }\n  fn flush(&self) {}\n}\n\
                 pub fn helper() {}\n",
            ),
            (
                "src/api.rs",
                "use crate::Store;\nuse crate::store::helper;\n\
                 pub fn by_param(s: &Store) { s.save(); helper(); }\n\
                 pub fn by_let() { let s = Store::open().unwrap(); s.save(); }\n\
                 pub fn by_chain(s: &Store) { s.conn().exec(); }\n\
                 pub fn in_macro(s: &Store) { println!(\"{:?}\", helper()); }\n",
            ),
        ],
    );
    // Through a `pub use` re-export and a `use` binding.
    assert_eq!(r.edge("by_param", "", "helper"), Some(RESOLVED));
    // Receiver typed by its parameter declaration.
    assert_eq!(r.edge("by_param", "Store", "save"), Some(RESOLVED));
    // Receiver typed by the return type of the call that produced it.
    assert_eq!(r.edge("by_let", "Store", "save"), Some(RESOLVED));
    assert_eq!(r.edge("by_chain", "Conn", "exec"), Some(RESOLVED));
    // `self.method()` and `self.field.method()`.
    assert_eq!(r.edge("save", "Store", "flush"), Some(SELF_TYPE));
    assert_eq!(r.edge("save", "Conn", "exec"), Some(RESOLVED));
    // A call visible inside a macro's token tree.
    assert_eq!(r.edge("in_macro", "", "helper"), Some(RESOLVED));
    assert!(r.file_dep("src/api.rs", "src/store.rs"));
}

#[test]
fn what_a_module_in_a_file_brings_in_is_seen_from_there() {
    let r = build(
        "inline",
        &[
            ("Cargo.toml", "[package]\nname = \"t\"\nversion = \"0.1.0\"\n"),
            ("src/main.rs", "mod part;\nmod other;\npub fn top() {}\nfn main() { part::own(); }\n"),
            ("src/other.rs", "pub fn far() {}\npub fn further() {}\n"),
            (
                "src/part.rs",
                "pub fn own() {}\n\nmod tests {\n    use super::*;\n    use super::own as mine;\n    use super::super::other::far;\n\n    fn check() { own(); far(); }\n    fn renamed() { mine(); }\n}\n",
            ),
        ],
    );
    // `super` in `mod tests` is the file, which is no use of what the file is in.
    assert!(!r.file_dep("src/part.rs", "src/main.rs"));
    assert!(r.file_dep("src/part.rs", "src/other.rs"));
    assert_eq!(r.edge("check", "", "own"), Some(RESOLVED));
    assert_eq!(r.edge("check", "", "far"), Some(RESOLVED));
    assert_eq!(r.edge("renamed", "", "own"), Some(RESOLVED));
}

#[test]
fn a_place_is_found_by_line_path_name_or_directory() {
    let r = build(
        "place",
        &[
            ("Cargo.toml", "[package]\nname = \"demo-app\"\n"),
            ("src/lib.rs", "pub mod store;\n"),
            (
                "src/store.rs",
                "pub struct Store;\n\
                 impl Store {\n  pub fn open() -> Option<Store> { None }\n\
                 pub fn save(&self) {\n    helper();\n  }\n}\n\
                 pub fn helper() {}\n",
            ),
        ],
    );
    let place = |what: &str| query::place(&r.store, what);
    // A line is placed in the function around it, not the impl block or the file.
    let by_line = place("src/store.rs:5").unwrap();
    assert_eq!((by_line.name.as_str(), by_line.path.as_str(), by_line.line), ("Store::save", "src/store.rs", 5));
    assert!(by_line.sym.is_some() && by_line.file.is_some());
    assert_eq!(place("src/store.rs:4-6").unwrap().sym, by_line.sym);
    // A name finds where the thing is defined; backticks from an answer are ignored.
    let by_name = place("`Store::save`").unwrap();
    assert_eq!((by_name.sym, by_name.line), (by_line.sym, 4));
    assert_eq!(place("helper").unwrap().line, 8);
    // A module path, as a model tends to write one.
    assert_eq!(place("store::helper").unwrap().line, 8);
    assert!(place("api::helper").is_err());
    // A file, and a line of one outside every symbol.
    let file = place("src/store.rs").unwrap();
    assert_eq!((file.name.as_str(), file.sym, file.line), ("store.rs", None, 0));
    assert_eq!(file.file, by_line.file);
    // A directory that holds indexed files has no file of its own.
    let dir = place("src/").unwrap();
    assert_eq!((dir.path.as_str(), dir.file, dir.sym), ("src", None, None));
    assert!(place("src/nothing.rs:3").is_err());
    assert!(place("no_such_thing").is_err());
}

#[test]
fn python_follows_imports_reexports_and_base_classes() {
    let r = build(
        "python",
        &[
            ("app/__init__.py", "from .models import User\n"),
            (
                "app/models.py",
                "class Base:\n    def save(self):\n        pass\n\n\
                 class User(Base):\n    def rename(self):\n        self.save()\n\n\
                 def make_user():\n    return User()\n",
            ),
            (
                "app/views.py",
                "from app import User\nfrom . import models\nfrom .models import make_user as mk\n\n\
                 def create():\n    mk()\n    models.make_user()\n    User()\n",
            ),
        ],
    );
    assert_eq!(r.edge("create", "", "make_user"), Some(RESOLVED));
    // `User` reaches views.py through the package's `__init__` re-export.
    assert_eq!(r.edge("create", "", "User"), Some(RESOLVED));
    // `self.save()` is found on the base class.
    assert_eq!(r.edge("rename", "Base", "save"), Some(SELF_TYPE));
    assert!(r.file_dep("app/views.py", "app/models.py"));
}

/// `x = Thing(); x.go()` is followed to `Thing.go`, but only when `Thing` is a
/// class and only from the assignment nearest above the call.
#[test]
fn python_follows_a_local_made_from_a_class() {
    let r = build(
        "python-locals",
        &[
            (
                "tool/runner.py",
                "class Runner:\n    def execute(self):\n        pass\n\n\
                 class Other:\n    def execute(self):\n        pass\n\n\
                 def pick():\n    return Runner()\n",
            ),
            (
                "tool/main.py",
                "from tool.runner import Runner, pick\nfrom tool import runner\n\n\
                 def direct():\n    r = Runner()\n    r.execute()\n\n\
                 def dotted():\n    r = runner.Other()\n    r.execute()\n\n\
                 def remade():\n    r = Runner()\n    r = pick()\n    r.execute()\n\n\
                 def handed(r):\n    r.execute()\n",
            ),
        ],
    );
    assert_eq!(r.edge("direct", "Runner", "execute"), Some(SELF_TYPE));
    assert_eq!(r.edge("direct", "Other", "execute"), None);
    assert_eq!(r.edge("dotted", "Other", "execute"), Some(SELF_TYPE));
    // `pick` is a function, so what it returns is not known: nothing is claimed as fact.
    assert_ne!(r.edge("remade", "Runner", "execute"), Some(SELF_TYPE));
    assert_ne!(r.edge("handed", "Runner", "execute"), Some(SELF_TYPE));
}

#[test]
fn typescript_follows_aliases_reexports_and_jsx() {
    let r = build(
        "ts",
        &[
            ("tsconfig.json", "{\n  // comment\n  \"compilerOptions\": { \"paths\": { \"@lib/*\": [\"./src/lib/*\"] }, },\n}\n"),
            ("src/lib/index.ts", "export * from './math';\nexport { default as Button } from './Button';\n"),
            ("src/lib/math.ts", "export function add(a: number, b: number) { return a + b; }\n"),
            ("src/lib/Button.tsx", "export default function Button() { return <button />; }\n"),
            (
                "src/app.tsx",
                "import { add, Button } from '@lib/index';\nimport * as math from './lib/math';\n\
                 export class Calc {\n  total() { return this.sum(); }\n  sum() { return add(1, 2) + math.add(3, 4); }\n}\n\
                 export const App = () => <Button />;\n",
            ),
        ],
    );
    // tsconfig path alias, then `export *` re-export.
    assert_eq!(r.edge("sum", "", "add"), Some(RESOLVED));
    assert_eq!(r.edge("total", "Calc", "sum"), Some(SELF_TYPE));
    // JSX use of a default export re-exported under a name.
    assert_eq!(r.edge("App", "", "Button"), Some(RESOLVED));
    assert!(r.file_dep("src/app.tsx", "src/lib/math.ts"));
}

/// A function called through `bind`, `call` or `apply` is still called.
#[test]
fn typescript_follows_bind_call_and_apply() {
    let r = build(
        "ts-bind",
        &[
            ("src/work.ts", "export function handler(this: unknown, input: string) {\n  return input;\n}\n\nexport function other() {}\n"),
            (
                "src/service.ts",
                "import { handler, other } from './work';\n\n\
                 export class Service {\n  create(input: string) {\n    return handler.bind(this)(input);\n  }\n\
                 \x20 again(input: string) {\n    return handler.call(this, input);\n  }\n\
                 \x20 none(items: string[]) {\n    return items.map(String).join();\n  }\n}\n",
            ),
        ],
    );
    assert_eq!(r.edge("create", "", "handler"), Some(RESOLVED));
    assert_eq!(r.edge("again", "", "handler"), Some(RESOLVED));
    assert_eq!(r.edge("none", "", "other"), None);

    // A method wrapped as it is assigned to a field is still a method: it
    // can be called, and it calls what it wraps.
    let w = build(
        "ts-wrapped",
        &[(
            "src/avail.ts",
            "function traced<T>(f: T, name: string): T {\n  return f;\n}\n\n\
             export class Avail {\n  async _forUsers(ids: number[]) {\n    return ids;\n  }\n\n\
             \x20 forUsers = traced(this._forUsers.bind(this), \"forUsers\");\n}\n\n\
             export class Slots {\n  constructor(private deps: { avail: Avail }) {}\n\n\
             \x20 list() {\n    return this.deps.avail.forUsers([1]);\n  }\n}\n",
        )],
    );
    // The same at the top of a file: `export const save = traced(_save)`.
    let m = build(
        "ts-wrapped-const",
        &[
            (
                "src/save.ts",
                "function traced<T>(f: T, name: string): T {\n  return f;\n}\n\n\
                 const _save = async (id: number) => {\n  return id;\n};\n\n\
                 export const save = traced(_save, \"save\");\n\nconst limits = { max: 3 };\nexport const app = traced(limits, \"app\");\n",
            ),
            ("src/use.ts", "import { save } from './save';\n\nexport function book() {\n  return save(1);\n}\n"),
        ],
    );
    assert_eq!(m.edge("book", "", "save"), Some(RESOLVED));
    assert_eq!(m.edge("save", "", "_save"), Some(RESOLVED));
    assert_eq!(m.edge("app", "", "limits"), None);

    assert_eq!(w.edge("forUsers", "Avail", "_forUsers"), Some(SELF_TYPE));
    assert!(w.edge("list", "Avail", "forUsers").is_some());
}

/// `const x = new Thing(); x.go()` is followed to `Thing.go`.
#[test]
fn typescript_follows_a_local_made_with_new() {
    let r = build(
        "ts-locals",
        &[
            ("src/queue.ts", "export class Queue {\n  push() {}\n}\n\nexport class Stack {\n  push() {}\n}\n"),
            (
                "src/main.ts",
                "import { Queue, Stack } from './queue';\n\n\
                 export function fill() {\n  const q = new Queue();\n  q.push();\n}\n\n\
                 export function swap() {\n  let s = new Queue();\n  s = new Stack();\n  s.push();\n}\n\n\
                 export function given(q) {\n  q.push();\n}\n",
            ),
        ],
    );
    assert_eq!(r.edge("fill", "Queue", "push"), Some(SELF_TYPE));
    assert_eq!(r.edge("fill", "Stack", "push"), None);
    assert_eq!(r.edge("swap", "Stack", "push"), Some(SELF_TYPE));
    assert_ne!(r.edge("given", "Queue", "push"), Some(SELF_TYPE));
}

#[test]
fn reindex_only_reparses_changed_files() {
    let r = build("incr", &[("a.py", "def one():\n    pass\n"), ("b.py", "from a import one\n\ndef two():\n    one()\n")]);
    let db = r.root.join("index.db");
    let again = index::index(&r.root, &db, &IndexOptions { threads: 1, ..Default::default() }).unwrap();
    assert_eq!((again.files_parsed, again.files_resolved), (0, 0));

    // Saved again with the same content: read, found unchanged, nothing resolved.
    std::thread::sleep(std::time::Duration::from_millis(20));
    fs::write(r.root.join("a.py"), "def one():\n    pass\n").unwrap();
    let touched = index::index(&r.root, &db, &IndexOptions { threads: 1, ..Default::default() }).unwrap();
    assert_eq!((touched.files_parsed, touched.files_resolved), (0, 0));

    fs::write(r.root.join("a.py"), "def one():\n    pass\n\ndef three():\n    pass\n").unwrap();
    let third = index::index(&r.root, &db, &IndexOptions { threads: 1, ..Default::default() }).unwrap();
    assert_eq!(third.files_parsed, 1);
    assert_eq!(r.edge("two", "", "one"), Some(RESOLVED));

    fs::remove_file(r.root.join("a.py")).unwrap();
    let fourth = index::index(&r.root, &db, &IndexOptions { threads: 1, ..Default::default() }).unwrap();
    assert_eq!(fourth.files_removed, 1);
    assert_eq!(r.edge("two", "", "one"), None);
}

#[test]
fn search_and_outline_stay_within_budget() {
    let r = build(
        "query",
        &[(
            "src/lib.rs",
            "/// Parses the config file.\npub fn parse_config_file() {}\n\npub struct Loader;\n\
             impl Loader {\n    /// Loads everything.\n    pub fn load_all(&self) {}\n    fn private_helper(&self) {}\n}\n",
        )],
    );
    // One word from inside a snake_case identifier finds it.
    let hits = query::search(&r.store, "config", 5).unwrap();
    assert_eq!(hits[0].name, "parse_config_file");
    let full = query::outline(&r.store, "src/lib.rs", 1000).unwrap();
    assert!(full.contains("Parses the config file."));
    let tight = query::outline(&r.store, "src/lib.rs", 40).unwrap();
    assert!(query::approx_tokens(&tight) <= 60, "{tight}");
    assert!(!tight.contains("Parses the config file."));
}

#[test]
fn trace_and_read_are_capped() {
    let r = build(
        "trace",
        &[
            ("Cargo.toml", "[package]\nname = \"demo\"\n"),
            (
                "src/lib.rs",
                "pub fn top() { middle(); }\nfn middle() { bottom(); }\nfn bottom() { leaf(); }\nfn leaf() {}\n\
                 pub fn long() {\n    let a = 1;\n    let b = 2;\n    let c = 3;\n    let d = 4;\n}\n",
            ),
        ],
    );
    // The tree goes down through every level the depth allows, indented by level.
    let tree = query::trace(&r.store, "top", 4, 500).unwrap();
    assert!(tree.contains("\n  middle  src/lib.rs:2\n    bottom  src/lib.rs:3\n      leaf  src/lib.rs:4\n"), "{tree}");
    let shallow = query::trace(&r.store, "top", 1, 500).unwrap();
    assert!(shallow.contains("middle") && !shallow.contains("bottom"), "{shallow}");

    // A function that calls more than eight others names the rest.
    let calls: String = (1..=12).map(|n| format!("step{n}(); ")).collect();
    let defs: String = (1..=12).map(|n| format!("fn step{n}() {{}}\n")).collect();
    let wide = build("trace-wide", &[("Cargo.toml", "[package]\nname = \"wide\"\n"), ("src/lib.rs", &format!("pub fn all() {{ {calls} }}\n{defs}"))]);
    let tree = query::trace(&wide.store, "all", 4, 500).unwrap();
    assert!(tree.contains("\n  step8  src/lib.rs:9\n"), "{tree}");
    assert!(tree.contains("(then calls, in order: step9, step10, step11, step12)"), "{tree}");
    // Methods of one type that follow one another are named under it once.
    let calls: String = (1..=11).map(|n| format!("b.with{n}(); ")).collect();
    let defs: String = (1..=11).map(|n| format!("    pub fn with{n}(&self) {{}}\n")).collect();
    let src = format!("pub struct B;\nimpl B {{\n{defs}}}\npub fn make(b: &B) {{ {calls} done(); }}\nfn done() {{}}\n");
    let grouped = build("trace-grouped", &[("Cargo.toml", "[package]\nname = \"grouped\"\n"), ("src/lib.rs", &src)]);
    let tree = query::trace(&grouped.store, "make", 4, 500).unwrap();
    assert!(tree.contains("(then calls, in order: B::{with9, with10, with11}, done)"), "{tree}");

    // A symbol is read by name, and a read never returns more lines than its cap.
    let whole = query::read(&r.store, &r.root, "long", 60).unwrap();
    assert!(whole.contains("let d = 4;"), "{whole}");
    let capped = query::read(&r.store, &r.root, "long", 3).unwrap();
    assert!(capped.contains("let b = 2;") && !capped.contains("let c = 3;"), "{capped}");
    assert!(capped.contains("more lines"), "{capped}");
    // Only indexed files can be read.
    assert!(query::read(&r.store, &r.root, "../outside.txt:1-5", 60).is_err());
}

/// A repository in its own folder, with index files kept beside it rather
/// than inside it.
struct Scratch {
    base: PathBuf,
    root: PathBuf,
}

impl Scratch {
    fn new(name: &str, files: &[(&str, &str)]) -> Scratch {
        let base = std::env::temp_dir().join(format!("recon-test-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let root = base.join("repo");
        let s = Scratch { base, root };
        for (path, body) in files {
            s.write(path, body);
        }
        s
    }

    fn write(&self, path: &str, body: &str) {
        let full = self.root.join(path);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, body).unwrap();
    }

    fn db(&self, name: &str) -> PathBuf {
        self.base.join(format!("{name}.db"))
    }

    /// What a from-scratch index of the files as they are now contains.
    fn fresh(&self) -> Vec<String> {
        let db = self.db("fresh");
        for ext in ["", "-wal", "-shm"] {
            let _ = fs::remove_file(format!("{}{ext}", db.display()));
        }
        index::index(&self.root, &db, &IndexOptions { threads: 1, ..Default::default() }).unwrap();
        query::snapshot(&Store::open(&db).unwrap()).unwrap()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

fn diff(have: &[String], want: &[String]) -> String {
    let (h, w): (std::collections::HashSet<_>, std::collections::HashSet<_>) = (have.iter().collect(), want.iter().collect());
    let mut out = String::new();
    for l in h.difference(&w) {
        out.push_str(&format!("\n  only after the update: {l}"));
    }
    for l in w.difference(&h) {
        out.push_str(&format!("\n  only in a fresh index: {l}"));
    }
    out
}

const MIXED: &[(&str, &str)] = &[
    ("Cargo.toml", "[package]\nname = \"demo\"\n"),
    ("src/lib.rs", "pub mod store;\npub mod api;\npub use store::Store;\n"),
    (
        "src/store.rs",
        "pub struct Store;\n\nimpl Store {\n    pub fn new() -> Store { Store }\n    pub fn save(&self) { self.flush(); }\n    fn flush(&self) {}\n}\n",
    ),
    ("src/api.rs", "use crate::Store;\n\npub fn handle() {\n    let s = Store::new();\n    s.save();\n    helper();\n}\n\nfn helper() {}\n"),
    ("src/main.rs", "fn main() {\n    demo::api::handle();\n}\n"),
    ("app/__init__.py", "from .models import *\n"),
    (
        "app/models.py",
        "class Base:\n    def save(self):\n        pass\n\n\nclass User(Base):\n    def rename(self):\n        self.save()\n",
    ),
    ("app/views.py", "from app import User\nfrom .util import load\n\n\ndef show():\n    u = User()\n    u.rename()\n    load()\n"),
    ("app/util.py", "def load():\n    pass\n"),
    ("web/index.ts", "export * from './math';\n"),
    ("web/math.ts", "export function add(a: number, b: number) { return a + b; }\n"),
    ("web/app.ts", "import { add } from './index';\n\nexport function total() { return add(1, 2); }\n"),
];

/// The mixed repository plus enough unrelated files in each language that an
/// edit touches a minority of them, so updates take the scoped path instead
/// of resolving a whole language again.
fn mixed(name: &str) -> Scratch {
    let s = Scratch::new(name, MIXED);
    for i in 0..10 {
        s.write(&format!("src/pad/p{i}.rs"), &format!("pub fn pad_{i}() {{}}\n"));
        s.write(&format!("app/pad/p{i}.py"), &format!("def pad_{i}():\n    pass\n"));
        s.write(&format!("web/pad/p{i}.ts"), &format!("export function pad{i}() {{}}\n"));
    }
    s
}

/// One change to the repository: files to write (None removes the file).
type Edit = (&'static str, &'static [(&'static str, Option<&'static str>)]);

const EDITS: &[Edit] = &[
    ("a body changes", &[("src/api.rs", Some("use crate::Store;\n\npub fn handle() {\n    let s = Store::new();\n    s.save();\n    helper();\n    helper();\n}\n\nfn helper() {}\n"))]),
    (
        "a method is added",
        &[("src/store.rs", Some("pub struct Store;\n\nimpl Store {\n    pub fn new() -> Store { Store }\n    pub fn save(&self) { self.flush(); }\n    fn flush(&self) {}\n    pub fn load(&self) {}\n}\n"))],
    ),
    (
        "a method is renamed",
        &[("src/store.rs", Some("pub struct Store;\n\nimpl Store {\n    pub fn new() -> Store { Store }\n    pub fn persist(&self) { self.flush(); }\n    fn flush(&self) {}\n    pub fn load(&self) {}\n}\n"))],
    ),
    (
        "a return type changes",
        &[("src/store.rs", Some("pub struct Store;\npub struct Handle;\n\nimpl Store {\n    pub fn new() -> Handle { Handle }\n    pub fn persist(&self) { self.flush(); }\n    fn flush(&self) {}\n    pub fn load(&self) {}\n}\n\nimpl Handle {\n    pub fn save(&self) {}\n}\n"))],
    ),
    (
        "a module is added",
        &[
            ("src/extra.rs", Some("pub fn helper() {}\n\npub fn more() { crate::api::handle(); }\n")),
            ("src/lib.rs", Some("pub mod store;\npub mod api;\npub mod extra;\npub use store::Store;\n")),
        ],
    ),
    ("a file is removed", &[("app/util.py", None)]),
    ("a base class is dropped", &[("app/models.py", Some("class Base:\n    def save(self):\n        pass\n\n\nclass User:\n    def rename(self):\n        self.save()\n"))]),
    (
        "a class appears behind a glob import",
        &[
            ("app/models.py", Some("class Base:\n    def save(self):\n        pass\n\n\nclass User:\n    def rename(self):\n        self.save()\n\n\nclass Group(Base):\n    pass\n")),
            ("app/views.py", Some("from app import User, Group\n\n\ndef show():\n    u = User()\n    u.rename()\n    Group()\n")),
        ],
    ),
    (
        "a re-export moves",
        &[
            ("web/other.ts", Some("export function add(a: number, b: number) { return b + a; }\n")),
            ("web/index.ts", Some("export { add } from './other';\n")),
        ],
    ),
    (
        "a file becomes runnable",
        &[("app/views.py", Some("from app import User, Group\n\n\ndef show():\n    u = User()\n    u.rename()\n    Group()\n\n\nif __name__ == \"__main__\":\n    show()\n"))],
    ),
    ("a file comes back", &[("app/util.py", Some("def load():\n    pass\n\n\ndef show():\n    load()\n"))]),
];

fn apply(s: &Scratch, edit: &Edit) -> Vec<PathBuf> {
    let mut touched = Vec::new();
    for (path, body) in edit.1 {
        match body {
            Some(b) => s.write(path, b),
            None => fs::remove_file(s.root.join(path)).unwrap(),
        }
        touched.push(s.root.join(path));
    }
    touched
}

#[test]
fn a_rescan_after_each_edit_matches_a_fresh_index() {
    let s = mixed("rescan");
    let db = s.db("kept");
    let opts = IndexOptions { threads: 1, ..Default::default() };
    index::index(&s.root, &db, &opts).unwrap();
    let store = Store::open(&db).unwrap();
    for edit in EDITS {
        apply(&s, edit);
        let report = index::index(&s.root, &db, &opts).unwrap();
        assert!(report.files_parsed + report.files_removed > 0, "{}: nothing noticed", edit.0);
        let (have, want) = (query::snapshot(&store).unwrap(), s.fresh());
        assert!(have == want, "after {}:{}", edit.0, diff(&have, &want));
    }
}

#[test]
fn updating_named_paths_matches_a_fresh_index() {
    let s = mixed("paths");
    let db = s.db("kept");
    let mut indexer = index::Indexer::open(&s.root, &db, IndexOptions { threads: 1, ..Default::default() }).unwrap();
    // Keep symbols in memory between updates, as the watcher does.
    indexer.keep_world = true;
    indexer.sync().unwrap();
    let store = Store::open(&db).unwrap();
    for edit in EDITS {
        let touched = apply(&s, edit);
        let report = indexer.update(&touched).unwrap().expect("source files only, no full walk needed");
        assert!(report.files_parsed + report.files_removed > 0, "{}: nothing noticed", edit.0);
        let (have, want) = (query::snapshot(&store).unwrap(), s.fresh());
        assert!(have == want, "after {}:{}", edit.0, diff(&have, &want));
    }
}

#[test]
fn a_body_edit_resolves_one_file() {
    let s = mixed("scope");
    let db = s.db("kept");
    let opts = IndexOptions { threads: 1, ..Default::default() };
    index::index(&s.root, &db, &opts).unwrap();
    apply(&s, &EDITS[0]);
    let report = index::index(&s.root, &db, &opts).unwrap();
    assert_eq!((report.files_parsed, report.files_resolved, report.full_resolve), (1, 1, false));
}

#[test]
fn a_new_definition_reaches_a_file_that_only_names_it() {
    // `a.py` imports a name that does not exist yet, so nothing in the index
    // ties it to `util.py`. Only the names it mentions can bring it back in.
    let s = Scratch::new(
        "mention",
        &[("pkg/a.py", "from pkg.util import later\n\n\ndef go():\n    later()\n"), ("pkg/util.py", "def now():\n    pass\n")],
    );
    for i in 0..10 {
        s.write(&format!("pkg/pad/p{i}.py"), &format!("def pad_{i}():\n    pass\n"));
    }
    let db = s.db("kept");
    let opts = IndexOptions { threads: 1, ..Default::default() };
    index::index(&s.root, &db, &opts).unwrap();
    let store = Store::open(&db).unwrap();
    let edge = |store: &Store| query::snapshot(store).unwrap().iter().any(|l| l.starts_with("edge pkg/a.py:4 ::go -> pkg/util.py"));
    assert!(!edge(&store));

    s.write("pkg/util.py", "def now():\n    pass\n\n\ndef later():\n    pass\n");
    let report = index::index(&s.root, &db, &opts).unwrap();
    assert_eq!((report.files_parsed, report.files_resolved, report.full_resolve), (1, 2, false));
    assert!(edge(&store));
    let (have, want) = (query::snapshot(&store).unwrap(), s.fresh());
    assert!(have == want, "{}", diff(&have, &want));
}

#[test]
fn entry_points_flows_and_the_map() {
    let s = Scratch::new(
        "flows",
        &[
            ("Cargo.toml", "[package]\nname = \"tool\"\n"),
            ("src/main.rs", "mod load;\n\nfn main() {\n    run();\n}\n\nfn run() {\n    load::read_config();\n}\n"),
            ("src/load.rs", "use std::fs;\n\npub fn read_config() -> String {\n    fs::read_to_string(\"config.toml\").unwrap_or_default()\n}\n"),
            ("scripts/fetch.py", "import requests\n\n\ndef fetch():\n    return requests.get(\"https://example.com\")\n\n\nif __name__ == \"__main__\":\n    fetch()\n"),
            ("web/package.json", "{\"name\": \"web\", \"main\": \"src/index.ts\"}\n"),
            ("web/src/index.ts", "import { readFileSync } from 'fs';\n\nexport function load() { return readFileSync('x'); }\n"),
        ],
    );
    let db = s.db("kept");
    index::index(&s.root, &db, &IndexOptions { threads: 1, ..Default::default() }).unwrap();
    let store = Store::open(&db).unwrap();

    let entries = query::entries(&store).unwrap();
    let listed: Vec<(&str, &str, &str)> = entries.iter().map(|e| (e.kind.label(), e.name.as_str(), e.path.as_str())).collect();
    assert_eq!(
        listed,
        vec![
            ("program", "scripts/fetch.py", "scripts/fetch.py"),
            ("program", "tool", "src/main.rs"),
            ("library", "web", "web/src/index.ts"),
        ]
    );

    // From the program's `main` down to the call that reads a file.
    let flows = query::flows(&store, query::find_start(&store, "tool").unwrap(), 5).unwrap();
    assert_eq!(flows.len(), 1);
    let names: Vec<&str> = flows[0].hops.iter().map(|h| h.name.as_str()).collect();
    assert_eq!(names, vec!["main", "run", "read_config"]);
    assert_eq!(flows[0].boundaries[0].0.label(), "filesystem");
    assert_eq!(flows[0].boundaries[0].1, "std::fs");
    assert_eq!(flows[0].name_matched, 0);
    // Each step knows the line it is called on, and the function's text can be read.
    let lines: Vec<u32> = flows[0].hops.iter().map(|h| h.via_line).collect();
    assert_eq!(lines, vec![0, 4, 8]);
    let last = &flows[0].hops[2];
    let file: i64 = store.conn.query_row("SELECT id FROM files WHERE path = ?1", [&last.path], |r| r.get(0)).unwrap();
    let src = query::source(&store, &s.root, file, last.sym, 2).unwrap();
    assert_eq!((src.path.as_str(), src.start, src.cut), ("src/load.rs", 3, 1));
    assert_eq!(src.lines[0], "pub fn read_config() -> String {");
    assert_eq!(flows[0].boundaries[0].2, 4);

    // A script starts at file level.
    let text = query::flows_text(&store, "scripts/fetch.py", 5).unwrap();
    assert!(text.contains("network (requests)") && text.contains("fetch  scripts/fetch.py:4"), "{text}");

    let top = query::map(&store, "").unwrap();
    let nodes: Vec<(&str, &str)> = top.nodes.iter().map(|n| (n.path.as_str(), n.name.as_str())).collect();
    assert!(nodes.contains(&("web", "web")) && nodes.contains(&("src", "src")) && nodes.contains(&("scripts", "scripts")), "{nodes:?}");
    let inside = query::map(&store, "src").unwrap();
    let (main, load) = (
        inside.nodes.iter().position(|n| n.path == "src/main.rs").unwrap(),
        inside.nodes.iter().position(|n| n.path == "src/load.rs").unwrap(),
    );
    assert!(inside.edges.iter().any(|e| e.from == main && e.to == load), "main.rs should depend on load.rs");
}

/// A crate's manifest says where each dependency comes from. A crate in the
/// repository that merely has the same name (a test fixture standing in for
/// the real one) is not it.
#[test]
fn rust_takes_a_crate_from_where_the_manifest_says() {
    let r = build(
        "rust-deps",
        &[
            ("Cargo.toml", "[workspace]\nmembers = [\"app\", \"store\", \"fixtures/kit\"]\n\n[workspace.dependencies]\nkit = { git = \"https://example.com/kit\" }\n"),
            (
                "app/Cargo.toml",
                "[package]\nname = \"app\"\n\n[dependencies]\nkit.workspace = true\ndisk = { path = \"../store\", package = \"store\" }\n",
            ),
            ("app/src/main.rs", "use kit::Canvas;\n\nfn main() {\n    kit::draw();\n    disk::open();\n}\n"),
            ("store/Cargo.toml", "[package]\nname = \"store\"\n"),
            ("store/src/lib.rs", "pub fn open() {}\n"),
            ("fixtures/kit/Cargo.toml", "[package]\nname = \"kit\"\n"),
            ("fixtures/kit/src/lib.rs", "pub struct Canvas;\n\npub fn draw() {}\n"),
            ("fixtures/kit/tests/it.rs", "#[test]\nfn draws() {\n    kit::draw();\n}\n"),
        ],
    );
    assert_eq!(r.edge("main", "", "draw"), None, "`kit` comes from outside the repository");
    assert!(!r.file_dep("app/src/main.rs", "fixtures/kit/src/lib.rs"));
    assert_eq!(r.edge("main", "", "open"), Some(1), "a dependency under another name is followed to its path");
    assert_eq!(r.edge("draws", "", "draw"), Some(1), "the stand-in's own tests still reach it");
}

/// The whole-repository tree the map is drawn from: what stands for what
/// when boxes are closed, and how file dependencies add up to them.
#[test]
fn the_atlas_sums_dependencies_to_what_is_on_screen() {
    let s = Scratch::new(
        "atlas",
        &[
            ("Cargo.toml", "[workspace]\nmembers = [\"crates/app\", \"crates/store\"]\n"),
            ("crates/app/Cargo.toml", "[package]\nname = \"app\"\n\n[dependencies]\nstore = { path = \"../store\" }\n"),
            ("crates/app/src/main.rs", "mod cli;\n\nfn main() {\n    cli::run();\n}\n"),
            ("crates/app/src/cli.rs", "pub fn run() {\n    store::open();\n    store::open();\n}\n"),
            ("crates/store/Cargo.toml", "[package]\nname = \"store\"\n"),
            ("crates/store/src/lib.rs", "pub struct Db;\n\nimpl Db {\n    pub fn get(&self) {}\n}\n\npub fn open() -> Db {\n    check();\n    Db\n}\n\nfn check() {}\n"),
        ],
    );
    let db = s.db("kept");
    index::index(&s.root, &db, &IndexOptions { threads: 1, ..Default::default() }).unwrap();
    let store = Store::open(&db).unwrap();
    let atlas = Atlas::load(&store).unwrap();

    // Both crates sit at the top, each showing the files of its `src` directly.
    let names = |n: u32| -> Vec<&str> { atlas.nodes[n as usize].children.iter().map(|&c| atlas.nodes[c as usize].path.as_str()).collect() };
    let (app, lib) = (atlas.find("crates/app").unwrap(), atlas.find("crates/store").unwrap());
    // Largest first.
    assert_eq!(names(0), vec!["crates/store", "crates/app"]);
    assert_eq!(names(app), vec!["crates/app/src/main.rs", "crates/app/src/cli.rs"]);
    assert_eq!(atlas.root().files, 3);
    assert_eq!(atlas.locate("crates/app/src"), Some(app), "a directory the map folds away leads to what shows it");

    // Everything closed: the files' dependencies are one link between the crates.
    let shown = atlas.shown(|_| false);
    let links = atlas.lift(&shown);
    assert_eq!(links.len(), 1, "{links:?}");
    assert_eq!((links[0].from, links[0].to), (app, lib));
    assert!(links[0].weight >= 2 && links[0].guess == 0, "{links:?}");

    // With `app` open its files stand for themselves, and the link starts at the file that makes the call.
    let shown = atlas.shown(|n| n == app);
    let cli = atlas.find("crates/app/src/cli.rs").unwrap();
    let main = atlas.find("crates/app/src/main.rs").unwrap();
    let links = atlas.lift(&shown);
    assert!(links.iter().any(|l| l.from == cli && l.to == lib), "{links:?}");
    assert!(links.iter().any(|l| l.from == main && l.to == cli), "{links:?}");
    assert_eq!(atlas.links_inside(app).iter().map(|l| (l.from, l.to)).collect::<Vec<_>>(), vec![(main, cli)]);

    // A file's own symbols, with members under their type.
    let file = atlas.nodes[atlas.find("crates/store/src/lib.rs").unwrap() as usize].file.unwrap();
    let view = recon_core::atlas::file_view(&store, file).unwrap();
    let name = |i: usize| view.syms[i].name.as_str();
    let get = view.syms.iter().position(|sym| sym.name == "get").unwrap();
    assert!(view.syms.iter().any(|sym| sym.name == "open" && sym.parent.is_none()));
    assert!(view.syms[get].parent.is_some_and(|p| name(p) == "Db"), "`get` belongs to Db");
    let calls: Vec<(&str, &str)> = view.links.iter().map(|l| (name(l.from), name(l.to))).collect();
    assert_eq!(calls, vec![("open", "check")]);
}

#[test]
fn the_watcher_follows_edits() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    let s = Scratch::new("watch", &[("a.py", "def one():\n    pass\n"), ("b.py", "def two():\n    pass\n")]);
    let db = s.db("kept");
    index::index(&s.root, &db, &IndexOptions { threads: 1, ..Default::default() }).unwrap();

    let stop = Arc::new(AtomicBool::new(false));
    let (tx, rx) = std::sync::mpsc::channel::<(usize, usize)>();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<()>();
    let handle = {
        let (root, db, stop) = (s.root.clone(), db.clone(), stop.clone());
        std::thread::spawn(move || {
            let mut indexer = index::Indexer::open(&root, &db, IndexOptions { threads: 1, ..Default::default() }).unwrap();
            ready_tx.send(()).unwrap();
            recon_core::watch::watch(&mut indexer, &Default::default(), &stop, |r| {
                let _ = tx.send((r.files_parsed, r.files_removed));
            })
            .unwrap();
        })
    };
    ready_rx.recv_timeout(Duration::from_secs(10)).unwrap();
    // Give the operating system a moment to start delivering events.
    std::thread::sleep(Duration::from_millis(500));

    s.write("b.py", "from a import one\n\n\ndef two():\n    one()\n");
    let (parsed, _) = rx.recv_timeout(Duration::from_secs(20)).expect("the edit should be picked up");
    assert_eq!(parsed, 1);
    let store = Store::open(&db).unwrap();
    let have = query::snapshot(&store).unwrap();
    assert!(have.iter().any(|l| l.starts_with("edge b.py:4 ::two -> a.py:1 ::one")), "{have:#?}");

    fs::remove_file(s.root.join("a.py")).unwrap();
    let (_, removed) = rx.recv_timeout(Duration::from_secs(20)).expect("the removal should be picked up");
    assert_eq!(removed, 1);
    let (have, want) = (query::snapshot(&store).unwrap(), s.fresh());
    assert!(have == want, "after the removal:{}", diff(&have, &want));

    stop.store(true, Ordering::Relaxed);
    handle.join().unwrap();
}
