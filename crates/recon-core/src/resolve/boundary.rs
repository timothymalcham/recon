//! Where code leaves the process: a call into a known database, network,
//! filesystem, queue or process library, or the reply a request handler
//! sends. A flow stops at these (a reply alone does not stop it).
//!
//! Recognised from the import a call goes through, never from a method name
//! alone, so `cache.get()` is not mistaken for an HTTP request. The lists are
//! deliberately short and conservative; a missing library means a flow runs on
//! past it, not that it is drawn wrong.
//!
//! A call seldom goes through the import itself. Web code reaches its
//! database through things made from the library somewhere else: a model
//! class (`Entry.objects.filter(...)`), an object every file shares
//! (`prisma.user.findMany()`), a parameter of the library's type
//! (`session: Session`). Each family's resolver follows those back to the
//! import (`door`), and the lists here then decide as before.

use super::{ImportRow, RefRow};
use crate::model::{Family, READS, WRITES};
use crate::pack::tokens;

#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Boundary {
    Database = 1,
    Network = 2,
    Filesystem = 3,
    Queue = 4,
    Process = 5,
    /// The reply to whoever made the request: a rendered page, JSON, a redirect.
    Response = 6,
}

/// What a name stands for when that leads outside the repository.
#[derive(Clone, Debug, PartialEq)]
pub enum Origin {
    /// Something of the library's own: the import, or a value made from it.
    Lib(String),
    /// A class of the repository that extends one of the library's.
    Model(String),
}

/// A boundary found by following a name back to a library.
pub struct Door {
    pub kind: Boundary,
    pub lib: &'static str,
    /// The call is the library's own code, so a method of the repository that
    /// happens to share its name is not what is being called.
    pub outside: bool,
    /// The database table asked for, and what is asked of it, when the call says.
    pub table: Option<(String, u8)>,
}

/// What an ORM's own method does to the rows of a table, in JavaScript.
pub fn js_access(method: &str) -> u8 {
    const CHANGING: &[&str] = &["create", "update", "delete", "upsert", "insert", "remove", "save", "destroy", "bulkCreate"];
    if method.starts_with("findOneAnd") || method.starts_with("findByIdAnd") {
        return READS | WRITES;
    }
    if CHANGING.iter().any(|c| method.starts_with(c)) { WRITES } else { READS }
}

/// What an ORM's model class or one of its instances is asked to do. A model
/// class is also plain data (`Item.model_validate(...)`), so only these count
/// when the call is on the class or an instance itself.
pub const PY_MODEL_VERBS: &[&str] = &[
    "save", "delete", "create", "get", "get_or_create", "update_or_create", "get_or_none", "get_by_id", "filter", "exclude",
    "all", "first", "select", "insert", "insert_many", "update", "bulk_create", "bulk_update", "refresh_from_db", "count",
    "exists", "asave", "adelete", "acreate", "aget", "find", "find_one", "fetch",
];

pub const JS_MODEL_VERBS: &[&str] = &[
    "find", "findOne", "findAll", "findByPk", "findById", "findOneBy", "findBy", "findAndCountAll", "create", "bulkCreate",
    "update", "destroy", "save", "remove", "count", "upsert", "query", "insert", "delete",
];

/// Prisma's own names for a query, and those it shares with everything else.
pub const PRISMA_ONLY: &[&str] = &[
    "findMany", "findUnique", "findUniqueOrThrow", "findFirst", "findFirstOrThrow", "createMany", "createManyAndReturn",
    "updateMany", "updateManyAndReturn", "deleteMany",
];
pub const PRISMA_SHARED: &[&str] = &["create", "update", "delete", "upsert", "count", "aggregate", "groupBy", "$transaction"];

/// What sends the reply in a Node handler, `(req, res) => res.json(...)`.
pub const REPLIES: &[&str] =
    &["send", "json", "jsonp", "render", "redirect", "end", "sendFile", "sendStatus", "download", "write", "view", "html"];

impl Boundary {
    pub fn from_u8(v: u8) -> Boundary {
        match v {
            1 => Boundary::Database,
            2 => Boundary::Network,
            3 => Boundary::Filesystem,
            4 => Boundary::Queue,
            6 => Boundary::Response,
            _ => Boundary::Process,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Boundary::Database => "database",
            Boundary::Network => "network",
            Boundary::Filesystem => "filesystem",
            Boundary::Queue => "queue",
            Boundary::Process => "process",
            Boundary::Response => "response",
        }
    }
}

use Boundary::*;

const RUST: &[(&str, Boundary)] = &[
    ("std::fs", Filesystem),
    ("tokio::fs", Filesystem),
    ("async_std::fs", Filesystem),
    ("smol::fs", Filesystem),
    ("fs_err", Filesystem),
    ("walkdir", Filesystem),
    ("memmap2", Filesystem),
    ("tempfile", Filesystem),
    // Sockets only: `std::net` also holds plain address types.
    ("std::net::TcpStream", Network),
    ("std::net::TcpListener", Network),
    ("std::net::UdpSocket", Network),
    ("tokio::net", Network),
    ("async_std::net::TcpStream", Network),
    ("async_std::net::TcpListener", Network),
    ("async_std::net::UdpSocket", Network),
    ("reqwest", Network),
    ("hyper", Network),
    ("ureq", Network),
    ("isahc", Network),
    ("surf", Network),
    ("tonic", Network),
    ("tungstenite", Network),
    ("tokio_tungstenite", Network),
    ("rusqlite", Database),
    ("sqlx", Database),
    ("diesel", Database),
    ("postgres", Database),
    ("tokio_postgres", Database),
    ("mongodb", Database),
    ("redis", Database),
    ("sled", Database),
    ("rocksdb", Database),
    ("sea_orm", Database),
    ("heed", Database),
    ("lapin", Queue),
    ("rdkafka", Queue),
    ("async_nats", Queue),
    // Starting a program, not `process::exit` or `ExitCode`.
    ("std::process::Command", Process),
    ("tokio::process::Command", Process),
    ("async_process::Command", Process),
    ("smol::process::Command", Process),
];

const PYTHON: &[(&str, Boundary)] = &[
    ("builtins.open", Filesystem),
    ("io.open", Filesystem),
    ("pathlib", Filesystem),
    ("shutil", Filesystem),
    ("tempfile", Filesystem),
    ("glob", Filesystem),
    ("os.remove", Filesystem),
    ("os.unlink", Filesystem),
    ("os.rename", Filesystem),
    ("os.replace", Filesystem),
    ("os.mkdir", Filesystem),
    ("os.makedirs", Filesystem),
    ("os.rmdir", Filesystem),
    ("os.listdir", Filesystem),
    ("os.scandir", Filesystem),
    ("os.walk", Filesystem),
    ("os.open", Filesystem),
    ("os.stat", Filesystem),
    ("os.chmod", Filesystem),
    ("os.symlink", Filesystem),
    ("requests", Network),
    ("httpx", Network),
    ("urllib.request", Network),
    ("urllib3", Network),
    ("aiohttp", Network),
    ("socket", Network),
    ("http.client", Network),
    ("websockets", Network),
    ("grpc", Network),
    ("smtplib", Network),
    ("sqlite3", Database),
    ("psycopg", Database),
    ("psycopg2", Database),
    ("asyncpg", Database),
    ("sqlalchemy", Database),
    ("pymongo", Database),
    ("motor", Database),
    ("redis", Database),
    ("MySQLdb", Database),
    ("pymysql", Database),
    ("oracledb", Database),
    ("peewee", Database),
    ("django.db", Database),
    ("django.shortcuts.get_object_or_404", Database),
    ("django.shortcuts.get_list_or_404", Database),
    ("sqlmodel", Database),
    ("flask_sqlalchemy", Database),
    ("mongoengine", Database),
    ("tortoise", Database),
    ("django.shortcuts.render", Response),
    ("django.shortcuts.redirect", Response),
    ("django.http.HttpResponse", Response),
    ("django.http.JsonResponse", Response),
    ("django.http.HttpResponseRedirect", Response),
    ("django.http.HttpResponsePermanentRedirect", Response),
    ("django.http.FileResponse", Response),
    ("django.http.StreamingHttpResponse", Response),
    ("django.template.response", Response),
    // A class-based view answers through the class it extends.
    ("django.views.generic", Response),
    ("django.views.View", Response),
    ("django.views.static.serve", Filesystem),
    ("rest_framework.views", Response),
    ("rest_framework.generics", Response),
    ("rest_framework.viewsets", Response),
    ("flask.views", Response),
    ("rest_framework.response", Response),
    ("flask.render_template", Response),
    ("flask.render_template_string", Response),
    ("flask.jsonify", Response),
    ("flask.redirect", Response),
    ("flask.send_file", Response),
    ("flask.send_from_directory", Response),
    ("flask.make_response", Response),
    ("flask.Response", Response),
    ("fastapi.responses", Response),
    ("fastapi.templating", Response),
    ("starlette.responses", Response),
    ("starlette.templating", Response),
    ("celery", Queue),
    ("kafka", Queue),
    ("pika", Queue),
    ("kombu", Queue),
    ("rq", Queue),
    ("subprocess", Process),
    ("os.system", Process),
    ("os.popen", Process),
    ("os.execv", Process),
    ("os.execve", Process),
    ("os.execvp", Process),
    ("os.kill", Process),
];

const JS: &[(&str, Boundary)] = &[
    ("fs", Filesystem),
    ("fs-extra", Filesystem),
    ("graceful-fs", Filesystem),
    ("glob", Filesystem),
    ("fast-glob", Filesystem),
    ("chokidar", Filesystem),
    ("http", Network),
    ("https", Network),
    ("http2", Network),
    ("net", Network),
    ("dgram", Network),
    ("axios", Network),
    ("node-fetch", Network),
    ("cross-fetch", Network),
    ("got", Network),
    ("ky", Network),
    ("undici", Network),
    ("superagent", Network),
    ("ws", Network),
    ("graphql-request", Network),
    ("global:fetch", Network),
    ("global:XMLHttpRequest", Network),
    ("global:WebSocket", Network),
    ("global:EventSource", Network),
    ("pg", Database),
    ("mysql", Database),
    ("mysql2", Database),
    ("mongodb", Database),
    ("mongoose", Database),
    ("@prisma/client", Database),
    ("knex", Database),
    ("kysely", Database),
    ("sequelize", Database),
    ("typeorm", Database),
    ("drizzle-orm", Database),
    ("redis", Database),
    ("ioredis", Database),
    ("better-sqlite3", Database),
    ("sqlite3", Database),
    ("@supabase/supabase-js", Database),
    ("postgres", Database),
    ("@vercel/postgres", Database),
    ("@neondatabase/serverless", Database),
    ("@libsql/client", Database),
    ("@planetscale/database", Database),
    ("next/server", Response),
    ("global:Response", Response),
    ("global:indexedDB", Database),
    ("bullmq", Queue),
    ("bull", Queue),
    ("kafkajs", Queue),
    ("amqplib", Queue),
    ("@aws-sdk/client-sqs", Queue),
    ("child_process", Process),
    ("execa", Process),
];

fn sep(fam: Family) -> &'static str {
    match fam {
        Family::Rust => "::",
        Family::Python => ".",
        Family::Js => "/",
    }
}

/// The full outside path an import binding stands for.
pub fn import_path(fam: Family, imp: &ImportRow) -> String {
    match fam {
        Family::Js => imp.module.to_string(),
        _ if imp.module.is_empty() => imp.name.to_string(),
        _ if imp.name.is_empty() || imp.name == "*" => imp.module.to_string(),
        _ => format!("{}{}{}", imp.module, sep(fam), imp.name),
    }
}

/// A reference as (leading name, the names after it). The leading name is what
/// an import binding or a global would be called.
pub fn split_ref<'a>(rf: &'a RefRow) -> (&'a str, Vec<&'a str>) {
    let mut parts: Vec<&str> = tokens(&rf.qual).collect();
    if parts.is_empty() && rf.kind == crate::model::RefKind::Method {
        // A method call on an expression the extractor could not name.
        return ("", Vec::new());
    }
    parts.push(&rf.name);
    let head = parts.remove(0);
    (head, parts)
}

/// Path of a call that goes through an import binding.
pub fn bound_path(fam: Family, import: &str, rest: &[&str]) -> String {
    if fam == Family::Js {
        return import.to_string();
    }
    let mut out = import.to_string();
    for r in rest {
        out.push_str(sep(fam));
        out.push_str(r);
    }
    out
}

/// Path of a call that goes through no import: a fully qualified path, a
/// built-in, or a global.
pub fn free_path(fam: Family, head: &str, rest: &[&str]) -> String {
    match fam {
        Family::Js => format!("global:{head}"),
        Family::Python if rest.is_empty() => format!("builtins.{head}"),
        _ => bound_path(fam, head, rest),
    }
}

/// The boundary a path crosses, with the library that marks it.
pub fn classify(fam: Family, path: &str) -> Option<(Boundary, &'static str)> {
    // Django's reply classes are imported from either of two modules.
    let short = path.strip_prefix("django.http.response.").map(|rest| format!("django.http.{rest}"));
    let (table, path) = match fam {
        Family::Rust => (RUST, path),
        Family::Python => (PYTHON, short.as_deref().unwrap_or(path)),
        Family::Js => (JS, path.strip_prefix("node:").unwrap_or(path)),
    };
    let s = sep(fam);
    table
        .iter()
        .find(|(prefix, _)| {
            path.strip_prefix(prefix).is_some_and(|rest| rest.is_empty() || rest.starts_with(s))
        })
        .map(|(prefix, kind)| (*kind, *prefix))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_on_segment_boundaries() {
        assert_eq!(classify(Family::Rust, "std::fs::File::open").map(|x| x.0), Some(Filesystem));
        assert_eq!(classify(Family::Rust, "std::fsx::thing"), None);
        assert_eq!(classify(Family::Python, "requests.get").map(|x| x.0), Some(Network));
        assert_eq!(classify(Family::Python, "os.path.join"), None);
        assert_eq!(classify(Family::Python, "builtins.open").map(|x| x.0), Some(Filesystem));
        assert_eq!(classify(Family::Js, "node:fs/promises").map(|x| x.0), Some(Filesystem));
        assert_eq!(classify(Family::Js, "fsevents"), None);
        assert_eq!(classify(Family::Js, "global:fetch").map(|x| x.0), Some(Network));
        assert_eq!(classify(Family::Python, "django.http.HttpResponse").map(|x| x.0), Some(Response));
        assert_eq!(classify(Family::Python, "django.http.HttpResponseNotAllowed"), None);
        assert_eq!(classify(Family::Python, "django.http.response.JsonResponse").map(|x| x.0), Some(Response));
        assert_eq!(classify(Family::Python, "sqlmodel.Session.add").map(|x| x.0), Some(Database));
    }
}
