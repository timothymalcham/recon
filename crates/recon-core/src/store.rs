//! The SQLite index. One file per repository, holding structure only: source
//! text stays on disk and is read by span when needed.

use std::path::Path;

use anyhow::Result;
use rusqlite::{Connection, params};

use crate::model::*;

pub const SCHEMA_VERSION: &str = "1";

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY, value TEXT) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS files(
  id INTEGER PRIMARY KEY, path TEXT NOT NULL UNIQUE, lang INTEGER NOT NULL,
  size INTEGER NOT NULL, mtime INTEGER NOT NULL, hash BLOB NOT NULL,
  loc INTEGER NOT NULL, flags INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS symbols(
  id INTEGER PRIMARY KEY, file_id INTEGER NOT NULL, parent_id INTEGER,
  kind INTEGER NOT NULL, name TEXT NOT NULL, sig TEXT NOT NULL, doc TEXT NOT NULL,
  extra TEXT NOT NULL, start_line INTEGER NOT NULL, end_line INTEGER NOT NULL,
  start_byte INTEGER NOT NULL, end_byte INTEGER NOT NULL, flags INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS symbols_file ON symbols(file_id);
CREATE INDEX IF NOT EXISTS symbols_name ON symbols(name);
CREATE TABLE IF NOT EXISTS imports(
  file_id INTEGER NOT NULL, module TEXT NOT NULL, name TEXT NOT NULL,
  alias TEXT NOT NULL, flags INTEGER NOT NULL, line INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS imports_file ON imports(file_id);
CREATE TABLE IF NOT EXISTS refs(
  file_id INTEGER NOT NULL, from_sym INTEGER, kind INTEGER NOT NULL,
  name TEXT NOT NULL, qual TEXT NOT NULL, line INTEGER NOT NULL, count INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS refs_file ON refs(file_id);
CREATE TABLE IF NOT EXISTS edges(
  src_file INTEGER NOT NULL, src_sym INTEGER, dst_sym INTEGER NOT NULL,
  kind INTEGER NOT NULL, prov INTEGER NOT NULL, line INTEGER NOT NULL, count INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS edges_src ON edges(src_sym);
CREATE INDEX IF NOT EXISTS edges_dst ON edges(dst_sym);
CREATE TABLE IF NOT EXISTS file_deps(
  src_file INTEGER NOT NULL, dst_file INTEGER NOT NULL, weight INTEGER NOT NULL,
  PRIMARY KEY(src_file, dst_file)) WITHOUT ROWID;
CREATE VIRTUAL TABLE IF NOT EXISTS symbols_fts USING fts5(
  name, words, doc, content='', contentless_delete=1, tokenize='unicode61');
";

pub struct Store {
    pub conn: Connection,
}

#[derive(Debug, Clone)]
pub struct FileRow {
    pub id: i64,
    pub size: i64,
    pub mtime: i64,
    pub hash: [u8; 16],
}

pub struct NewFile<'a> {
    pub path: &'a str,
    pub lang: Lang,
    pub size: i64,
    pub mtime: i64,
    pub hash: [u8; 16],
    pub flags: u8,
}

impl Store {
    pub fn open(path: &Path) -> Result<Store> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "temp_store", "MEMORY")?;
        // Cap SQLite's page cache so a large repository cannot grow it unbounded.
        conn.pragma_update(None, "cache_size", -32_000)?;
        conn.execute_batch(SCHEMA)?;
        conn.execute("INSERT OR IGNORE INTO meta(key, value) VALUES('schema', ?1)", [SCHEMA_VERSION])?;
        Ok(Store { conn })
    }

    pub fn existing_files(&self) -> Result<std::collections::HashMap<String, FileRow>> {
        let mut stmt = self.conn.prepare("SELECT id, path, size, mtime, hash FROM files")?;
        let rows = stmt.query_map([], |r| {
            let hash: Vec<u8> = r.get(4)?;
            let mut h = [0u8; 16];
            h.copy_from_slice(&hash[..16]);
            Ok((r.get::<_, String>(1)?, FileRow { id: r.get(0)?, size: r.get(2)?, mtime: r.get(3)?, hash: h }))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn next_symbol_id(&self) -> Result<i64> {
        Ok(self.conn.query_row("SELECT COALESCE(MAX(id), 0) + 1 FROM symbols", [], |r| r.get(0))?)
    }

    pub fn touch(&self, file_id: i64, size: i64, mtime: i64) -> Result<()> {
        self.conn
            .prepare_cached("UPDATE files SET size = ?2, mtime = ?3 WHERE id = ?1")?
            .execute(params![file_id, size, mtime])?;
        Ok(())
    }

    /// Removes everything derived from one file. The file row itself goes too
    /// when `drop_row` is set.
    pub fn clear_file(&self, file_id: i64, drop_row: bool) -> Result<()> {
        let c = &self.conn;
        c.prepare_cached("DELETE FROM symbols_fts WHERE rowid IN (SELECT id FROM symbols WHERE file_id = ?1)")?
            .execute([file_id])?;
        c.prepare_cached("DELETE FROM symbols WHERE file_id = ?1")?.execute([file_id])?;
        c.prepare_cached("DELETE FROM imports WHERE file_id = ?1")?.execute([file_id])?;
        c.prepare_cached("DELETE FROM refs WHERE file_id = ?1")?.execute([file_id])?;
        if drop_row {
            c.prepare_cached("DELETE FROM files WHERE id = ?1")?.execute([file_id])?;
        }
        Ok(())
    }

    /// Writes one file's extraction. `next_sym` is advanced past the ids used.
    pub fn write_file(
        &self,
        existing: Option<i64>,
        f: &NewFile,
        ex: &FileExtract,
        next_sym: &mut i64,
    ) -> Result<i64> {
        let c = &self.conn;
        let file_id = match existing {
            Some(id) => {
                self.clear_file(id, false)?;
                c.prepare_cached("UPDATE files SET lang=?2, size=?3, mtime=?4, hash=?5, loc=?6, flags=?7 WHERE id=?1")?
                    .execute(params![id, f.lang as u8, f.size, f.mtime, &f.hash[..], ex.loc, f.flags])?;
                id
            }
            None => {
                c.prepare_cached("INSERT INTO files(path, lang, size, mtime, hash, loc, flags) VALUES(?1,?2,?3,?4,?5,?6,?7)")?
                    .execute(params![f.path, f.lang as u8, f.size, f.mtime, &f.hash[..], ex.loc, f.flags])?;
                c.last_insert_rowid()
            }
        };
        let base = *next_sym;
        {
            let mut ins = c.prepare_cached(
                "INSERT INTO symbols(id, file_id, parent_id, kind, name, sig, doc, extra,
                 start_line, end_line, start_byte, end_byte, flags)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)",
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
                    s.sig,
                    s.doc,
                    s.extra,
                    s.start_line,
                    s.end_line,
                    s.start_byte,
                    s.end_byte,
                    s.flags
                ])?;
                if s.kind != SymKind::Impl {
                    fts.execute(params![id, s.name, split_words(&s.name), s.doc])?;
                }
            }
        }
        *next_sym = base + ex.syms.len() as i64;
        {
            let mut ins = c.prepare_cached(
                "INSERT INTO imports(file_id, module, name, alias, flags, line) VALUES(?1,?2,?3,?4,?5,?6)",
            )?;
            for i in &ex.imports {
                ins.execute(params![file_id, i.module, i.name, i.alias, i.flags, i.line])?;
            }
        }
        {
            let mut ins = c.prepare_cached(
                "INSERT INTO refs(file_id, from_sym, kind, name, qual, line, count) VALUES(?1,?2,?3,?4,?5,?6,?7)",
            )?;
            for r in &ex.refs {
                ins.execute(params![
                    file_id,
                    r.from.map(|p| base + p as i64),
                    r.kind as u8,
                    r.name,
                    r.qual,
                    r.line,
                    r.count
                ])?;
            }
        }
        Ok(file_id)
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

/// `parseConfigFile` / `parse_config_file` → `parse config file`, so a search
/// for one word of an identifier finds it.
pub fn split_words(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 8);
    let mut prev_lower = false;
    for ch in name.chars() {
        if ch == '_' || ch == '-' || ch == '$' {
            out.push(' ');
            prev_lower = false;
            continue;
        }
        if ch.is_uppercase() && prev_lower {
            out.push(' ');
        }
        prev_lower = ch.is_lowercase() || ch.is_ascii_digit();
        out.extend(ch.to_lowercase());
    }
    out
}
