//! End-to-end: write a small repository to a temp folder, index it, and check
//! that the edges each language is expected to resolve are there with the right
//! provenance.

use std::fs;
use std::path::PathBuf;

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
    index::index(&root, &db, &IndexOptions { threads: 2 }).unwrap();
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

#[test]
fn reindex_only_reparses_changed_files() {
    let r = build("incr", &[("a.py", "def one():\n    pass\n"), ("b.py", "from a import one\n\ndef two():\n    one()\n")]);
    let db = r.root.join("index.db");
    let again = index::index(&r.root, &db, &IndexOptions { threads: 1 }).unwrap();
    assert_eq!(again.files_parsed, 0);

    fs::write(r.root.join("a.py"), "def one():\n    pass\n\ndef three():\n    pass\n").unwrap();
    let third = index::index(&r.root, &db, &IndexOptions { threads: 1 }).unwrap();
    assert_eq!(third.files_parsed, 1);
    assert_eq!(r.edge("two", "", "one"), Some(RESOLVED));

    fs::remove_file(r.root.join("a.py")).unwrap();
    let fourth = index::index(&r.root, &db, &IndexOptions { threads: 1 }).unwrap();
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

    // A symbol is read by name, and a read never returns more lines than its cap.
    let whole = query::read(&r.store, &r.root, "long", 60).unwrap();
    assert!(whole.contains("let d = 4;"), "{whole}");
    let capped = query::read(&r.store, &r.root, "long", 3).unwrap();
    assert!(capped.contains("let b = 2;") && !capped.contains("let c = 3;"), "{capped}");
    assert!(capped.contains("more lines"), "{capped}");
    // Only indexed files can be read.
    assert!(query::read(&r.store, &r.root, "../outside.txt:1-5", 60).is_err());
}
