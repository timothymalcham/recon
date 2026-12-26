//! Where code leaves the process: a call into a known database, network,
//! filesystem, queue or process library. A flow stops at these.
//!
//! Recognised from the import a call goes through, never from a method name
//! alone, so `cache.get()` is not mistaken for an HTTP request. The lists are
//! deliberately short and conservative; a missing library means a flow runs on
//! past it, not that it is drawn wrong.

use super::{ImportRow, RefRow};
use crate::model::Family;
use crate::pack::tokens;

#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Boundary {
    Database = 1,
    Network = 2,
    Filesystem = 3,
    Queue = 4,
    Process = 5,
}

impl Boundary {
    pub fn from_u8(v: u8) -> Boundary {
        match v {
            1 => Boundary::Database,
            2 => Boundary::Network,
            3 => Boundary::Filesystem,
            4 => Boundary::Queue,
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
    let (table, path) = match fam {
        Family::Rust => (RUST, path),
        Family::Python => (PYTHON, path),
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
    }
}
