//! The SQLite index. One file per repository, holding structure only: source
//! text stays on disk and is read by span when needed.
//!
//! Edges and boundary marks are keyed by the symbol they start in. Code at
//! file level has no symbol, so it is keyed by the negated file id instead.
//!
//! Symbols are rows because they are looked up by name and id. Everything that
//! is only ever read a whole file at a time (references, imports, signatures
//! and docs) is one packed blob per file; see `pack`.

use std::collections::HashMap;
use std::path::Path;

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};

use crate::model::*;
use crate::pack;

/// SQLite's page cache, as it takes it: negative means kilobytes.
const CACHE_KB: i64 = -32_000;

pub const SCHEMA_VERSION: &str = "10";

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY, value TEXT) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS files(
  id INTEGER PRIMARY KEY, path TEXT NOT NULL, lang INTEGER NOT NULL,
  size INTEGER NOT NULL, mtime INTEGER NOT NULL, hash BLOB NOT NULL,
  loc INTEGER NOT NULL, flags INTEGER NOT NULL DEFAULT 0,
  sym_base INTEGER NOT NULL, sym_count INTEGER NOT NULL,
  shape BLOB NOT NULL, surface BLOB NOT NULL, stats BLOB);
CREATE TABLE IF NOT EXISTS file_head(file_id INTEGER PRIMARY KEY, mentions BLOB NOT NULL, data BLOB NOT NULL);
CREATE TABLE IF NOT EXISTS file_refs(file_id INTEGER PRIMARY KEY, data BLOB NOT NULL);
CREATE TABLE IF NOT EXISTS file_text(file_id INTEGER PRIMARY KEY, data BLOB NOT NULL);
CREATE TABLE IF NOT EXISTS symbols(
  id INTEGER PRIMARY KEY, file_id INTEGER NOT NULL, parent_id INTEGER,
  kind INTEGER NOT NULL, name TEXT NOT NULL, extra TEXT NOT NULL,
  start_line INTEGER NOT NULL, end_line INTEGER NOT NULL, flags INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS edges(
  src_sym INTEGER NOT NULL, dst_sym INTEGER NOT NULL, kind INTEGER NOT NULL,
  prov INTEGER NOT NULL, line INTEGER NOT NULL, count INTEGER NOT NULL,
  PRIMARY KEY(src_sym, dst_sym, kind)) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS edges_dst ON edges(dst_sym);
CREATE TABLE IF NOT EXISTS file_deps(
  src_file INTEGER NOT NULL, dst_file INTEGER NOT NULL, weight INTEGER NOT NULL,
  guess INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY(src_file, dst_file)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS boundaries(
  src_sym INTEGER NOT NULL, kind INTEGER NOT NULL, lib TEXT NOT NULL, line INTEGER NOT NULL,
  PRIMARY KEY(src_sym, kind)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS tables(
  src_sym INTEGER NOT NULL, name TEXT NOT NULL, access INTEGER NOT NULL, line INTEGER NOT NULL,
  PRIMARY KEY(src_sym, name)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS asks(
  file_id INTEGER NOT NULL, seq INTEGER NOT NULL, sym INTEGER, how INTEGER NOT NULL,
  name TEXT NOT NULL, verb TEXT NOT NULL, access INTEGER NOT NULL, line INTEGER NOT NULL,
  PRIMARY KEY(file_id, seq)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS routes(
  file_id INTEGER NOT NULL, seq INTEGER NOT NULL, kind INTEGER NOT NULL,
  method TEXT NOT NULL, path TEXT NOT NULL, target TEXT NOT NULL, owner TEXT NOT NULL,
  sym INTEGER, line INTEGER NOT NULL,
  PRIMARY KEY(file_id, seq)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS packages(
  dir TEXT PRIMARY KEY, name TEXT NOT NULL, kind INTEGER NOT NULL) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS entrypoints(
  id INTEGER PRIMARY KEY, kind INTEGER NOT NULL, name TEXT NOT NULL,
  file_id INTEGER NOT NULL, sym_id INTEGER, detail TEXT NOT NULL);
CREATE VIRTUAL TABLE IF NOT EXISTS symbols_fts USING fts5(
  name, words, doc, content='', contentless_delete=1, tokenize='unicode61', detail=column);
";

pub struct Store {
    pub conn: Connection,
}

#[derive(Debug, Clone)]
pub struct FileRow {
    pub id: i64,
    pub lang: Lang,
    pub size: i64,
    pub mtime: i64,
    pub hash: [u8; 16],
    pub sym_base: i64,
    pub sym_count: i64,
    pub shape: [u8; 8],
    pub surface: [u8; 8],
    pub flags: u8,
}

/// A file's packed blobs and fingerprints, built off the writer thread.
pub struct Packed {
    pub head: Vec<u8>,
    pub refs: Vec<u8>,
    pub text: Vec<u8>,
    pub mentions: Vec<u8>,
    pub shape: [u8; 8],
    pub surface: [u8; 8],
}

impl Packed {
    pub fn new(ex: &FileExtract) -> Packed {
        let (shape, surface) = pack::fingerprints(ex);
        Packed {
            head: pack::pack_head(ex),
            refs: pack::pack_refs(&ex.refs),
            text: pack::pack_text(&ex.syms),
            mentions: pack::mentions(ex),
            shape,
            surface,
        }
    }
}

pub struct NewFile<'a> {
    pub path: &'a str,
    pub lang: Lang,
    pub size: i64,
    pub mtime: i64,
    pub hash: [u8; 16],
    pub flags: u8,
}

pub struct Written {
    pub file_id: i64,
    pub sym_base: i64,
}

fn fixed<const N: usize>(v: Vec<u8>) -> [u8; N] {
    let mut out = [0u8; N];
    let n = v.len().min(N);
    out[..n].copy_from_slice(&v[..n]);
    out
}

impl Store {
    pub fn open(path: &Path) -> Result<Store> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut conn = Self::connect(path)?;
        // An index is a cache of the source. One written by another version of
        // the schema is thrown away and rebuilt rather than migrated.
        let found: Option<String> = conn
            .query_row("SELECT value FROM meta WHERE key = 'schema'", [], |r| r.get(0))
            .optional()
            .unwrap_or(None);
        let has_tables: bool =
            conn.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name = 'files')", [], |r| r.get(0))?;
        if has_tables && found.as_deref() != Some(SCHEMA_VERSION) {
            drop(conn);
            for ext in ["", "-wal", "-shm"] {
                let _ = std::fs::remove_file(format!("{}{ext}", path.display()));
            }
            conn = Self::connect(path)?;
        }
        conn.execute_batch(SCHEMA)?;
        conn.execute("INSERT OR IGNORE INTO meta(key, value) VALUES('schema', ?1)", [SCHEMA_VERSION])?;
        Ok(Store { conn })
    }

    /// Opens an existing index for reading only: no schema check, no writes,
    /// so it never waits on a run that is writing. For a second thread that
    /// draws from the index while the indexer keeps it up to date.
    pub fn open_reader(path: &Path) -> Result<Store> {
        let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        conn.pragma_update(None, "temp_store", "MEMORY")?;
        conn.pragma_update(None, "cache_size", -4_000)?;
        Ok(Store { conn })
    }

    fn connect(path: &Path) -> Result<Connection> {
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "temp_store", "MEMORY")?;
        // Cap SQLite's page cache so a large repository cannot grow it unbounded.
        conn.pragma_update(None, "cache_size", CACHE_KB)?;
        Ok(conn)
    }

    pub fn meta(&self, key: &str) -> Option<String> {
        self.conn.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0)).optional().unwrap_or(None)
    }

    pub fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute("INSERT OR REPLACE INTO meta(key, value) VALUES(?1, ?2)", [key, value])?;
        Ok(())
    }

    pub fn existing_files(&self) -> Result<HashMap<String, FileRow>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, path, lang, size, mtime, hash, sym_base, sym_count, shape, surface, flags FROM files")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(1)?,
                FileRow {
                    id: r.get(0)?,
                    lang: Lang::from_u8(r.get(2)?),
                    size: r.get(3)?,
                    mtime: r.get(4)?,
                    hash: fixed(r.get(5)?),
                    sym_base: r.get(6)?,
                    sym_count: r.get(7)?,
                    shape: fixed(r.get(8)?),
                    surface: fixed(r.get(9)?),
                    flags: r.get(10)?,
                },
            ))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn next_symbol_id(&self) -> Result<i64> {
        // Ranges are never reused, so the next id is past every range handed out.
        Ok(self.conn.query_row(
            "SELECT MAX(COALESCE((SELECT MAX(id) FROM symbols), 0),
                        COALESCE((SELECT MAX(sym_base + sym_count - 1) FROM files), 0)) + 1",
            [],
            |r| r.get(0),
        )?)
    }

    pub fn touch(&self, file_id: i64, size: i64, mtime: i64) -> Result<()> {
        self.conn
            .prepare_cached("UPDATE files SET size = ?2, mtime = ?3 WHERE id = ?1")?
            .execute(params![file_id, size, mtime])?;
        Ok(())
    }

    fn clear_symbols(&self, row: &FileRow) -> Result<()> {
        let c = &self.conn;
        let (lo, hi) = (row.sym_base, row.sym_base + row.sym_count);
        c.prepare_cached("DELETE FROM symbols_fts WHERE rowid >= ?1 AND rowid < ?2")?.execute([lo, hi])?;
        c.prepare_cached("DELETE FROM symbols WHERE id >= ?1 AND id < ?2")?.execute([lo, hi])?;
        self.clear_edges(row.id, lo, row.sym_count)
    }

    /// Removes the edges and boundary marks that start in one file.
    pub fn clear_edges(&self, file_id: i64, sym_base: i64, sym_count: i64) -> Result<()> {
        let c = &self.conn;
        // Two statements per table: joined with OR, SQLite scans the whole table.
        for table in ["edges", "boundaries", "tables"] {
            c.prepare_cached(&format!("DELETE FROM {table} WHERE src_sym >= ?1 AND src_sym < ?2"))?
                .execute([sym_base, sym_base + sym_count])?;
            c.prepare_cached(&format!("DELETE FROM {table} WHERE src_sym = ?1"))?.execute([-file_id])?;
        }
        Ok(())
    }

    /// Removes a file and everything derived from it.
    pub fn remove_file(&self, row: &FileRow) -> Result<()> {
        let c = &self.conn;
        self.clear_symbols(row)?;
        for sql in [
            "DELETE FROM file_head WHERE file_id = ?1",
            "DELETE FROM file_refs WHERE file_id = ?1",
            "DELETE FROM file_text WHERE file_id = ?1",
            "DELETE FROM file_deps WHERE src_file = ?1",
            "DELETE FROM routes WHERE file_id = ?1",
            "DELETE FROM asks WHERE file_id = ?1",
            "DELETE FROM files WHERE id = ?1",
        ] {
            c.prepare_cached(sql)?.execute([row.id])?;
        }
        Ok(())
    }

    /// Writes one file's extraction. A file whose symbols have the same shape as
    /// before keeps its symbol ids; otherwise it takes a fresh range from
    /// `next_sym`, which is advanced past the ids used.
    pub fn write_file(
        &self,
        existing: Option<&FileRow>,
        f: &NewFile,
        ex: &FileExtract,
        packed: &Packed,
        next_sym: &mut i64,
    ) -> Result<Written> {
        let c = &self.conn;
        let count = ex.syms.len() as i64;
        let base = match existing {
            Some(row) if row.shape == packed.shape && row.sym_count == count => row.sym_base,
            _ => {
                let b = *next_sym;
                *next_sym += count;
                b
            }
        };
        let file_id = match existing {
            Some(row) => {
                self.clear_symbols(row)?;
                c.prepare_cached(
                    "UPDATE files SET lang=?2, size=?3, mtime=?4, hash=?5, loc=?6, flags=?7,
                     sym_base=?8, sym_count=?9, shape=?10, surface=?11 WHERE id=?1",
                )?
                .execute(params![
                    row.id,
                    f.lang as u8,
                    f.size,
                    f.mtime,
                    &f.hash[..],
                    ex.loc,
                    f.flags,
                    base,
                    count,
                    &packed.shape[..],
                    &packed.surface[..]
                ])?;
                row.id
            }
            None => {
                c.prepare_cached(
                    "INSERT INTO files(path, lang, size, mtime, hash, loc, flags, sym_base, sym_count, shape, surface)
                     VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
                )?
                .execute(params![
                    f.path,
                    f.lang as u8,
                    f.size,
                    f.mtime,
                    &f.hash[..],
                    ex.loc,
                    f.flags,
                    base,
                    count,
                    &packed.shape[..],
                    &packed.surface[..]
                ])?;
                c.last_insert_rowid()
            }
        };
        {
            let mut ins = c.prepare_cached(
                "INSERT INTO symbols(id, file_id, parent_id, kind, name, extra, start_line, end_line, flags)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            )?;
            let mut fts = c.prepare_cached("INSERT INTO symbols_fts(rowid, name, words, doc) VALUES(?1,?2,?3,?4)")?;
            for (i, s) in ex.syms.iter().enumerate() {
                let id = base + i as i64;
                ins.execute(params![
                    id,
                    file_id,
                    s.parent.map(|p| base + p as i64),
                    s.kind as u8,
                    s.name,
                    s.extra,
                    s.start_line,
                    s.end_line,
                    s.flags
                ])?;
                if s.kind != SymKind::Impl {
                    fts.execute(params![id, s.name, split_words(&s.name), s.doc])?;
                }
            }
        }
        c.prepare_cached("INSERT OR REPLACE INTO file_head(file_id, mentions, data) VALUES(?1,?2,?3)")?
            .execute(params![file_id, packed.mentions, packed.head])?;
        c.prepare_cached("INSERT OR REPLACE INTO file_refs(file_id, data) VALUES(?1,?2)")?
            .execute(params![file_id, packed.refs])?;
        c.prepare_cached("INSERT OR REPLACE INTO file_text(file_id, data) VALUES(?1,?2)")?
            .execute(params![file_id, packed.text])?;
        if existing.is_some() {
            c.prepare_cached("DELETE FROM routes WHERE file_id = ?1")?.execute([file_id])?;
            c.prepare_cached("DELETE FROM asks WHERE file_id = ?1")?.execute([file_id])?;
        }
        if !ex.routes.is_empty() {
            let mut ins = c.prepare_cached(
                "INSERT INTO routes(file_id, seq, kind, method, path, target, owner, sym, line) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            )?;
            for (seq, r) in ex.routes.iter().enumerate() {
                ins.execute(params![file_id, seq as i64, r.kind as u8, r.method, r.path, r.target, r.owner, r.sym, r.line])?;
            }
        }
        if !ex.asks.is_empty() {
            let mut ins =
                c.prepare_cached("INSERT INTO asks(file_id, seq, sym, how, name, verb, access, line) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)")?;
            for (seq, a) in ex.asks.iter().enumerate() {
                ins.execute(params![file_id, seq as i64, a.from, a.how as u8, a.name, a.verb, a.access, a.line])?;
            }
        }
        Ok(Written { file_id, sym_base: base })
    }

    /// Whether any route is listed among the entry points.
    pub fn has_route_entries(&self) -> Result<bool> {
        Ok(self.conn.prepare_cached("SELECT EXISTS(SELECT 1 FROM entrypoints WHERE kind = 4)")?.query_row([], |r| r.get(0))?)
    }

    /// Whether a file says anything about the URLs the program answers.
    pub fn has_routes(&self, file_id: i64) -> Result<bool> {
        Ok(self.conn.prepare_cached("SELECT EXISTS(SELECT 1 FROM routes WHERE file_id = ?1)")?.query_row([file_id], |r| r.get(0))?)
    }

    /// The places in a file that seem to ask something of a database table.
    pub fn asks(&self, file_id: i64) -> Result<Vec<Ask>> {
        let mut stmt = self.conn.prepare_cached("SELECT sym, how, name, verb, access, line FROM asks WHERE file_id = ?1 ORDER BY seq")?;
        let rows = stmt.query_map([file_id], |r| {
            Ok(Ask { from: r.get(0)?, how: AskHow::from_u8(r.get(1)?), name: r.get(2)?, verb: r.get(3)?, access: r.get(4)?, line: r.get(5)? })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn head(&self, file_id: i64) -> Result<pack::Head> {
        let blob: Option<Vec<u8>> = self
            .conn
            .prepare_cached("SELECT data FROM file_head WHERE file_id = ?1")?
            .query_row([file_id], |r| r.get(0))
            .optional()?;
        pack::unpack_head(blob.as_deref().unwrap_or(&[]))
    }

    pub fn refs(&self, file_id: i64) -> Result<Vec<Ref>> {
        let blob: Option<Vec<u8>> = self
            .conn
            .prepare_cached("SELECT data FROM file_refs WHERE file_id = ?1")?
            .query_row([file_id], |r| r.get(0))
            .optional()?;
        pack::unpack_refs(blob.as_deref().unwrap_or(&[]))
    }

    /// (signature, doc) of every symbol in a file, in symbol-id order.
    pub fn text(&self, file_id: i64) -> Result<Vec<(String, String)>> {
        let blob: Option<Vec<u8>> = self
            .conn
            .prepare_cached("SELECT data FROM file_text WHERE file_id = ?1")?
            .query_row([file_id], |r| r.get(0))
            .optional()?;
        pack::unpack_text(blob.as_deref().unwrap_or(&[]))
    }

    /// Ids of the symbols with exactly this name. Goes through the full-text
    /// index, which already holds every name, instead of a second index.
    pub fn ids_named(&self, name: &str) -> Result<Vec<i64>> {
        let terms: Vec<String> = name
            .split(|c: char| !c.is_alphanumeric())
            .filter(|t| !t.is_empty())
            .map(|t| format!("name:\"{}\"", t.to_lowercase()))
            .collect();
        if terms.is_empty() {
            return Ok(Vec::new());
        }
        let mut stmt = self.conn.prepare_cached(
            "SELECT s.id FROM symbols_fts JOIN symbols s ON s.id = symbols_fts.rowid
             WHERE symbols_fts MATCH ?1 AND s.name = ?2 ORDER BY s.id",
        )?;
        let rows = stmt.query_map(params![terms.join(" AND "), name], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Files that depend on any of `targets`.
    pub fn dependents(&self, targets: &std::collections::HashSet<i64>) -> Result<Vec<i64>> {
        let mut out = Vec::new();
        if targets.is_empty() {
            return Ok(out);
        }
        let mut stmt = self.conn.prepare_cached("SELECT src_file, dst_file FROM file_deps")?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            if targets.contains(&r.get::<_, i64>(1)?) {
                out.push(r.get(0)?);
            }
        }
        Ok(out)
    }

    /// Repacks the file after a bulk load. Pages filled in key order by many
    /// small inserts are left about a sixth empty.
    ///
    /// The rebuilt copy goes through a temporary file. Temporary storage is
    /// otherwise kept in memory, which here would mean the whole database. The
    /// copy gets a page cache as large as the main one, so both are held small
    /// while it runs: copying is sequential and gains little from a cache.
    pub fn compact(&self) -> Result<()> {
        self.conn.execute_batch(&format!(
            "PRAGMA temp_store = FILE; PRAGMA cache_size = -4000; VACUUM;
             PRAGMA cache_size = {CACHE_KB}; PRAGMA temp_store = MEMORY;"
        ))?;
        Ok(())
    }

    pub fn count(&self, table: &str) -> Result<i64> {
        Ok(self.conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))?)
    }

    /// Bytes used per table and index, largest first. Empty when the dbstat
    /// module is unavailable.
    pub fn table_sizes(&self) -> Vec<(String, i64)> {
        let Ok(mut stmt) = self
            .conn
            .prepare("SELECT name, SUM(pgsize) FROM dbstat GROUP BY name ORDER BY 2 DESC")
        else {
            return Vec::new();
        };
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .map(|rows| rows.filter_map(|r| r.ok()).collect())
            .unwrap_or_default()
    }
}

/// Signatures and docs are stored per file, so looking several up reads each
/// file's blob once.
#[derive(Default)]
pub struct TextCache {
    files: HashMap<i64, (i64, Vec<(String, String)>)>,
}

impl TextCache {
    /// (signature, doc) for one symbol. Empty strings when the symbol is gone.
    pub fn get(&mut self, store: &Store, sym: i64) -> Result<(&str, &str)> {
        let file: Option<i64> = store
            .conn
            .prepare_cached("SELECT file_id FROM symbols WHERE id = ?1")?
            .query_row([sym], |r| r.get(0))
            .optional()?;
        let Some(file) = file else { return Ok(("", "")) };
        if !self.files.contains_key(&file) {
            let base: i64 = store
                .conn
                .prepare_cached("SELECT sym_base FROM files WHERE id = ?1")?
                .query_row([file], |r| r.get(0))?;
            self.files.insert(file, (base, store.text(file)?));
        }
        let (base, text) = &self.files[&file];
        Ok(text.get((sym - base) as usize).map(|(s, d)| (s.as_str(), d.as_str())).unwrap_or(("", "")))
    }
}

/// The extra words FTS would not find on its own: `parseConfigFile` →
/// `parse config file`. Names that only use `_` are already split by the
/// tokenizer, so they add nothing.
pub fn split_words(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 8);
    let mut prev_lower = false;
    let mut split = false;
    for ch in name.chars() {
        if ch == '_' || ch == '-' || ch == '$' {
            out.push(' ');
            prev_lower = false;
            continue;
        }
        if ch.is_uppercase() && prev_lower {
            out.push(' ');
            split = true;
        }
        prev_lower = ch.is_lowercase() || ch.is_ascii_digit();
        out.extend(ch.to_lowercase());
    }
    if split { out } else { String::new() }
}
