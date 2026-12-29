//! Plain data produced by extraction and consumed by the store and resolver.

use std::path::Path;

#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Lang {
    Rust = 1,
    Python = 2,
    TypeScript = 3,
    Tsx = 4,
    JavaScript = 5,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub enum Family {
    Rust,
    Python,
    Js,
}

impl Lang {
    pub fn from_path(p: &Path) -> Option<Lang> {
        let name = p.file_name()?.to_str()?;
        if name.ends_with(".d.ts") || name.ends_with(".min.js") {
            return None;
        }
        Some(match p.extension()?.to_str()? {
            "rs" => Lang::Rust,
            "py" => Lang::Python,
            "ts" | "mts" | "cts" => Lang::TypeScript,
            "tsx" => Lang::Tsx,
            "js" | "jsx" | "mjs" | "cjs" => Lang::JavaScript,
            _ => return None,
        })
    }

    pub fn from_u8(v: u8) -> Lang {
        match v {
            1 => Lang::Rust,
            2 => Lang::Python,
            3 => Lang::TypeScript,
            4 => Lang::Tsx,
            _ => Lang::JavaScript,
        }
    }

    pub fn family(self) -> Family {
        match self {
            Lang::Rust => Family::Rust,
            Lang::Python => Family::Python,
            _ => Family::Js,
        }
    }
}

impl Family {
    pub const ALL: [Family; 3] = [Family::Rust, Family::Python, Family::Js];

    pub fn label(self) -> &'static str {
        match self {
            Family::Rust => "Rust",
            Family::Python => "Python",
            Family::Js => "TS/JS",
        }
    }
}

#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum SymKind {
    Module = 1,
    Function = 2,
    Method = 3,
    Struct = 4,
    Enum = 5,
    Trait = 6,
    Impl = 7,
    Class = 8,
    Interface = 9,
    TypeAlias = 10,
    Const = 11,
    Variable = 12,
    Macro = 13,
}

impl SymKind {
    pub fn from_u8(v: u8) -> SymKind {
        use SymKind::*;
        match v {
            1 => Module,
            2 => Function,
            3 => Method,
            4 => Struct,
            5 => Enum,
            6 => Trait,
            7 => Impl,
            8 => Class,
            9 => Interface,
            10 => TypeAlias,
            11 => Const,
            12 => Variable,
            _ => Macro,
        }
    }

    pub fn label(self) -> &'static str {
        use SymKind::*;
        match self {
            Module => "mod",
            Function => "fn",
            Method => "method",
            Struct => "struct",
            Enum => "enum",
            Trait => "trait",
            Impl => "impl",
            Class => "class",
            Interface => "interface",
            TypeAlias => "type",
            Const => "const",
            Variable => "var",
            Macro => "macro",
        }
    }

    /// Kinds that can own methods.
    pub fn is_type(self) -> bool {
        use SymKind::*;
        matches!(self, Struct | Enum | Trait | Class | Interface | TypeAlias)
    }
}

pub const F_EXPORTED: u8 = 1;
pub const F_TEST: u8 = 2;
pub const F_DEFAULT: u8 = 4;
/// On a file: it runs as a program (`if __name__ == "__main__"`, a `#!` line).
pub const F_ENTRY: u8 = 8;

pub const I_REEXPORT: u8 = 1;

#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum RefKind {
    /// `foo()` or `a::b::foo()`.
    Call = 1,
    /// `recv.foo()`.
    Method = 2,
    /// `new Foo()`, `Foo { .. }`.
    New = 3,
    /// `<Foo />`.
    Jsx = 4,
    Extends = 5,
    Implements = 6,
}

impl RefKind {
    pub fn from_u8(v: u8) -> RefKind {
        use RefKind::*;
        match v {
            1 => Call,
            2 => Method,
            3 => New,
            4 => Jsx,
            5 => Extends,
            _ => Implements,
        }
    }
}

/// How an edge was derived. Lower is stronger.
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Prov {
    /// Followed through the language's own scoping rules to one definition.
    Resolved = 1,
    /// `self.x()` / `this.x()` found on the enclosing type or its bases, or a
    /// method found on the class a local was made from (`x = Thing(); x.go()`).
    SelfType = 2,
    /// The type resolved but the member did not; the edge points at the type.
    TypeLevel = 3,
    /// Matched by name alone. Never claimed as fact.
    Heuristic = 4,
}

#[derive(Debug, Clone)]
pub struct Sym {
    pub kind: SymKind,
    pub name: String,
    /// Index of the enclosing symbol within the same file.
    pub parent: Option<u32>,
    pub sig: String,
    pub doc: String,
    /// Language-specific detail. For a Rust impl: `type_path|trait_path`.
    pub extra: String,
    pub start_line: u32,
    pub end_line: u32,
    pub flags: u8,
}

#[derive(Debug, Clone)]
pub struct Import {
    /// Rust: path prefix (`crate::a::b`). Python: dotted module (`a.b`, `..x`).
    /// JS: module specifier (`./x`, `@scope/pkg`). Empty for a local re-export.
    pub module: String,
    /// Imported item. `*` for a glob or namespace, empty for the module itself.
    pub name: String,
    /// Local binding name.
    pub alias: String,
    pub flags: u8,
    pub line: u32,
}

#[derive(Debug, Clone)]
pub struct Ref {
    /// Index of the enclosing symbol within the same file, if any.
    pub from: Option<u32>,
    pub kind: RefKind,
    pub name: String,
    /// Path prefix (`a::b`) or receiver (`self`, `this`, `os.path`). May be empty.
    pub qual: String,
    pub line: u32,
    pub count: u32,
}

/// What code does to a table, as bits. Neither means that it asks something
/// of the table and what it asks is not known.
pub const READS: u8 = 1;
pub const WRITES: u8 = 2;

/// How a place in the code names a database table.
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum AskHow {
    /// The table itself, written out: SQL, or `selectFrom("Booking")`.
    Table = 1,
    /// Calls on a model, or on something of its own: `Entry.objects.filter()`.
    Chain = 2,
    /// Calls on a local that holds a row or a query: `entry.save()`.
    Held = 3,
    /// A model or a row given to a function: `session.get(Item, id)`.
    Passed = 4,
}

impl AskHow {
    pub fn from_u8(v: u8) -> AskHow {
        match v {
            1 => AskHow::Table,
            2 => AskHow::Chain,
            3 => AskHow::Held,
            _ => AskHow::Passed,
        }
    }
}

/// A place that seems to ask something of a database table. Each file is read
/// on its own, so the name is only what is written; the resolver follows it
/// to a model, and drops it when it leads to none.
#[derive(Debug, Clone, PartialEq)]
pub struct Ask {
    /// Index of the enclosing symbol within the same file, if any.
    pub from: Option<u32>,
    pub how: AskHow,
    /// `Entry.objects`, `self`, `Item`; for a table written out, its name.
    pub name: String,
    /// The first thing asked of it; for a table written out, what it was
    /// written in (`sql`, `kysely`).
    pub verb: String,
    pub access: u8,
    pub line: u32,
}

#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RouteKind {
    /// A URL and what answers it.
    Route = 1,
    /// Another file's routes, or another router's, placed under a prefix:
    /// Django's `include`, `app.use('/api', router)`, `include_router`.
    Mount = 2,
    /// A prefix a router was made with: `APIRouter(prefix="/users")`.
    Prefix = 3,
}

impl RouteKind {
    pub fn from_u8(v: u8) -> RouteKind {
        match v {
            1 => RouteKind::Route,
            2 => RouteKind::Mount,
            _ => RouteKind::Prefix,
        }
    }
}

/// Something a file says about the URLs the program answers. Each file is
/// read on its own; the facts are joined into whole paths afterwards.
#[derive(Debug, Clone, PartialEq)]
pub struct RouteFact {
    pub kind: RouteKind,
    /// `GET`, `POST`, several joined with commas, or empty when the
    /// framework does not say (Django).
    pub method: String,
    /// The path as written, or for a mount or prefix the prefix.
    pub path: String,
    /// A route's handler as written (`views.index`) when it is not a symbol
    /// of this file. A mount's target: a name in this file, or a module
    /// named in a string, written with a leading `=` (`=blog.urls`, `=./api`).
    pub target: String,
    /// What the route was registered on (`app`, `router`), or what a prefix belongs to.
    pub owner: String,
    /// The handler, when it is a symbol of this file: its index.
    pub sym: Option<u32>,
    pub line: u32,
}

#[derive(Debug, Default)]
pub struct FileExtract {
    pub syms: Vec<Sym>,
    pub imports: Vec<Import>,
    pub refs: Vec<Ref>,
    pub routes: Vec<RouteFact>,
    pub asks: Vec<Ask>,
    pub loc: u32,
    /// File-level flags found while parsing (`F_ENTRY`).
    pub flags: u8,
}
