//! Compact per-file storage. A file's references, imports and symbol text are
//! each packed into one compressed blob instead of one row per item, which is
//! what keeps the index well under the size of the source it describes.
//!
//! Also here: the two fingerprints and the name filter that let an update work
//! out which other files a change can affect without reading their references.

use std::collections::HashMap;

use anyhow::{Result, anyhow, bail};

use crate::model::*;

const RAW: u8 = 0;
const ZSTD: u8 = 1;
/// Below this size compression saves nothing worth the frame header.
const MIN_COMPRESS: usize = 96;

#[derive(Default)]
struct Writer {
    buf: Vec<u8>,
    strings: HashMap<String, u32>,
    table: Vec<u8>,
}

impl Writer {
    fn uint(&mut self, mut v: u64) {
        while v >= 0x80 {
            self.buf.push(v as u8 | 0x80);
            v >>= 7;
        }
        self.buf.push(v as u8);
    }

    /// Writes a string as an index into this blob's string table.
    fn str(&mut self, s: &str) {
        let next = self.strings.len() as u32;
        let idx = match self.strings.get(s) {
            Some(&i) => i,
            None => {
                self.strings.insert(s.to_string(), next);
                put_uint(&mut self.table, s.len() as u64);
                self.table.extend_from_slice(s.as_bytes());
                next
            }
        };
        self.uint(idx as u64);
    }

    fn finish(self) -> Vec<u8> {
        let mut raw = Vec::with_capacity(self.table.len() + self.buf.len() + 8);
        put_uint(&mut raw, self.strings.len() as u64);
        raw.extend_from_slice(&self.table);
        raw.extend_from_slice(&self.buf);
        seal(&raw)
    }
}

fn put_uint(buf: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        buf.push(v as u8 | 0x80);
        v >>= 7;
    }
    buf.push(v as u8);
}

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
    strings: Vec<&'a str>,
}

impl<'a> Reader<'a> {
    fn new(buf: &'a [u8]) -> Result<Reader<'a>> {
        let mut r = Reader { buf, pos: 0, strings: Vec::new() };
        let n = r.uint()? as usize;
        r.strings.reserve(n);
        for _ in 0..n {
            let len = r.uint()? as usize;
            let end = r.pos.checked_add(len).filter(|e| *e <= buf.len()).ok_or_else(|| anyhow!("truncated blob"))?;
            r.strings.push(std::str::from_utf8(&buf[r.pos..end])?);
            r.pos = end;
        }
        Ok(r)
    }

    fn uint(&mut self) -> Result<u64> {
        let mut v = 0u64;
        let mut shift = 0;
        loop {
            let b = *self.buf.get(self.pos).ok_or_else(|| anyhow!("truncated blob"))?;
            self.pos += 1;
            v |= ((b & 0x7f) as u64) << shift;
            if b & 0x80 == 0 {
                return Ok(v);
            }
            shift += 7;
            if shift > 63 {
                bail!("corrupt blob");
            }
        }
    }

    fn str(&mut self) -> Result<&'a str> {
        let i = self.uint()? as usize;
        self.strings.get(i).copied().ok_or_else(|| anyhow!("corrupt blob"))
    }
}

fn seal(raw: &[u8]) -> Vec<u8> {
    if raw.len() >= MIN_COMPRESS {
        if let Ok(z) = zstd::bulk::compress(raw, 3) {
            if z.len() + 6 < raw.len() {
                let mut out = Vec::with_capacity(z.len() + 6);
                out.push(ZSTD);
                put_uint(&mut out, raw.len() as u64);
                out.extend_from_slice(&z);
                return out;
            }
        }
    }
    let mut out = Vec::with_capacity(raw.len() + 1);
    out.push(RAW);
    out.extend_from_slice(raw);
    out
}

fn open(blob: &[u8]) -> Result<Vec<u8>> {
    match blob.first() {
        // An absent blob reads as empty: no strings, no items.
        None => Ok(vec![0, 0, 0]),
        Some(&RAW) => Ok(blob[1..].to_vec()),
        Some(&ZSTD) => {
            let mut pos = 1;
            let mut len = 0u64;
            let mut shift = 0;
            loop {
                let b = *blob.get(pos).ok_or_else(|| anyhow!("truncated blob"))?;
                pos += 1;
                len |= ((b & 0x7f) as u64) << shift;
                if b & 0x80 == 0 {
                    break;
                }
                shift += 7;
            }
            Ok(zstd::bulk::decompress(&blob[pos..], len as usize)?)
        }
        Some(t) => bail!("unknown blob encoding {t}"),
    }
}

/// What other files need from a file without reading its references: its
/// imports and its base-class references.
#[derive(Default)]
pub struct Head {
    pub imports: Vec<Import>,
    /// (index of the class symbol within the file, qualifier, base name).
    pub extends: Vec<(u32, String, String)>,
}

pub fn pack_head(ex: &FileExtract) -> Vec<u8> {
    let mut w = Writer::default();
    w.uint(ex.imports.len() as u64);
    for i in &ex.imports {
        w.str(&i.module);
        w.str(&i.name);
        w.str(&i.alias);
        w.uint(i.flags as u64);
        w.uint(i.line as u64);
    }
    let ext: Vec<&Ref> = ex
        .refs
        .iter()
        .filter(|r| matches!(r.kind, RefKind::Extends | RefKind::Implements) && r.from.is_some())
        .collect();
    w.uint(ext.len() as u64);
    for r in ext {
        w.uint(r.from.unwrap_or(0) as u64);
        w.str(&r.qual);
        w.str(&r.name);
    }
    w.finish()
}

pub fn unpack_head(blob: &[u8]) -> Result<Head> {
    let raw = open(blob)?;
    let mut r = Reader::new(&raw)?;
    let mut head = Head::default();
    for _ in 0..r.uint()? {
        head.imports.push(Import {
            module: r.str()?.to_string(),
            name: r.str()?.to_string(),
            alias: r.str()?.to_string(),
            flags: r.uint()? as u8,
            line: r.uint()? as u32,
        });
    }
    for _ in 0..r.uint()? {
        head.extends.push((r.uint()? as u32, r.str()?.to_string(), r.str()?.to_string()));
    }
    Ok(head)
}

pub fn pack_refs(refs: &[Ref]) -> Vec<u8> {
    let mut w = Writer::default();
    w.uint(refs.len() as u64);
    let mut prev = 0i64;
    for r in refs {
        w.uint(r.from.map(|f| f as u64 + 1).unwrap_or(0));
        w.uint(r.kind as u64);
        w.str(&r.name);
        w.str(&r.qual);
        // Lines mostly rise; a zigzag delta keeps them to one byte.
        let d = r.line as i64 - prev;
        prev = r.line as i64;
        w.uint(((d << 1) ^ (d >> 63)) as u64);
        w.uint(r.count as u64);
    }
    w.finish()
}

pub fn unpack_refs(blob: &[u8]) -> Result<Vec<Ref>> {
    let raw = open(blob)?;
    let mut r = Reader::new(&raw)?;
    let n = r.uint()? as usize;
    let mut out = Vec::with_capacity(n);
    let mut prev = 0i64;
    for _ in 0..n {
        let from = r.uint()?;
        let kind = RefKind::from_u8(r.uint()? as u8);
        let name = r.str()?.to_string();
        let qual = r.str()?.to_string();
        let z = r.uint()?;
        prev += (z >> 1) as i64 ^ -((z & 1) as i64);
        out.push(Ref {
            from: from.checked_sub(1).map(|f| f as u32),
            kind,
            name,
            qual,
            line: prev as u32,
            count: r.uint()? as u32,
        });
    }
    Ok(out)
}

/// Signature and doc comment of every symbol in a file, in symbol order.
pub fn pack_text(syms: &[Sym]) -> Vec<u8> {
    let mut raw = Vec::new();
    put_uint(&mut raw, 0); // no string table: this text rarely repeats
    put_uint(&mut raw, syms.len() as u64);
    for s in syms {
        for t in [&s.sig, &s.doc] {
            put_uint(&mut raw, t.len() as u64);
            raw.extend_from_slice(t.as_bytes());
        }
    }
    seal(&raw)
}

pub fn unpack_text(blob: &[u8]) -> Result<Vec<(String, String)>> {
    let raw = open(blob)?;
    let mut r = Reader::new(&raw)?;
    let n = r.uint()? as usize;
    let mut out = Vec::with_capacity(n);
    let take = |r: &mut Reader| -> Result<String> {
        let len = r.uint()? as usize;
        let end = r.pos.checked_add(len).filter(|e| *e <= raw.len()).ok_or_else(|| anyhow!("truncated blob"))?;
        let s = std::str::from_utf8(&raw[r.pos..end])?.to_string();
        r.pos = end;
        Ok(s)
    };
    for _ in 0..n {
        out.push((take(&mut r)?, take(&mut r)?));
    }
    Ok(out)
}

/// Identifier-like pieces of a path, receiver chain or type expression.
pub fn tokens(s: &str) -> impl Iterator<Item = &str> {
    s.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
        .filter(|t| !t.is_empty() && !t.as_bytes()[0].is_ascii_digit())
}

pub fn name_hash(s: &str) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in s.bytes() {
        h = (h ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3);
    }
    // FNV alone leaves the high bits weak; finish with a mixer.
    h ^= h >> 33;
    h = h.wrapping_mul(0xff51_afd7_ed55_8ccd);
    h ^ (h >> 33)
}

/// Bits per distinct name. With three probes this gives about a 2% chance
/// that a file is resolved again without needing it.
const BLOOM_BITS_PER_NAME: usize = 9;

fn bloom_bits(h: u64, bits: u64) -> [u64; 3] {
    let (a, b) = (h & 0xffff_ffff, (h >> 32) | 1);
    [a % bits, a.wrapping_add(b) % bits, a.wrapping_add(b.wrapping_mul(2)) % bits]
}

/// A Bloom filter over every name a file refers to: called names, receiver and
/// path segments, import paths and bindings, and the types named in its
/// declarations. It answers "could this file be affected by a change to the
/// name X" with no false negatives.
pub fn mentions(ex: &FileExtract) -> Vec<u8> {
    let mut hashes: Vec<u64> = Vec::new();
    let mut add = |s: &str| hashes.extend(tokens(s).map(name_hash));
    for r in &ex.refs {
        add(&r.name);
        add(&r.qual);
    }
    for i in &ex.imports {
        add(&i.module);
        add(&i.name);
        add(&i.alias);
    }
    for s in &ex.syms {
        add(&s.extra);
    }
    for a in &ex.asks {
        add(&a.name);
        add(&a.verb);
    }
    hashes.sort_unstable();
    hashes.dedup();
    let mut bloom = vec![0u8; (hashes.len() * BLOOM_BITS_PER_NAME).div_ceil(8).clamp(4, 1 << 15)];
    let bits = bloom.len() as u64 * 8;
    for h in hashes {
        for bit in bloom_bits(h, bits) {
            bloom[(bit / 8) as usize] |= 1 << (bit % 8);
        }
    }
    bloom
}

pub fn mentions_any(bloom: &[u8], hashes: &[u64]) -> bool {
    if bloom.is_empty() {
        return false;
    }
    let bits = bloom.len() as u64 * 8;
    hashes.iter().any(|h| bloom_bits(*h, bits).iter().all(|bit| bloom[(bit / 8) as usize] & (1 << (bit % 8)) != 0))
}

/// Fingerprints of what a file declares.
///
/// `shape` covers which symbols exist and how they nest. While it is unchanged
/// the file keeps its symbol ids, so edges pointing into it stay valid.
///
/// `surface` adds everything other files resolve through: declared types,
/// visibility, imports and base classes. While it is unchanged, an edit can
/// only have altered what this file itself calls.
pub fn fingerprints(ex: &FileExtract) -> ([u8; 8], [u8; 8]) {
    let mut shape = blake3::Hasher::new();
    let mut surface = blake3::Hasher::new();
    let field = |h: &mut blake3::Hasher, s: &str| {
        h.update(&(s.len() as u32).to_le_bytes());
        h.update(s.as_bytes());
    };
    for s in &ex.syms {
        let head = [s.kind as u8, 0, 0, 0];
        let parent = s.parent.map(|p| p + 1).unwrap_or(0).to_le_bytes();
        for h in [&mut shape, &mut surface] {
            h.update(&head);
            h.update(&parent);
            field(h, &s.name);
        }
        field(&mut surface, &s.extra);
        surface.update(&[s.flags]);
    }
    surface.update(&[0xff, ex.flags]);
    for i in &ex.imports {
        field(&mut surface, &i.module);
        field(&mut surface, &i.name);
        field(&mut surface, &i.alias);
        surface.update(&[i.flags]);
    }
    for r in ex.refs.iter().filter(|r| matches!(r.kind, RefKind::Extends | RefKind::Implements)) {
        surface.update(&r.from.map(|p| p + 1).unwrap_or(0).to_le_bytes());
        field(&mut surface, &r.qual);
        field(&mut surface, &r.name);
    }
    let cut = |h: blake3::Hasher| {
        let mut out = [0u8; 8];
        out.copy_from_slice(&h.finalize().as_bytes()[..8]);
        out
    };
    (cut(shape), cut(surface))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refs_round_trip() {
        let refs: Vec<Ref> = (0..300)
            .map(|i| Ref {
                from: if i % 7 == 0 { None } else { Some(i % 11) },
                kind: RefKind::from_u8((i % 6 + 1) as u8),
                name: format!("name_{}", i % 40),
                qual: if i % 3 == 0 { String::new() } else { format!("self.field{}", i % 5) },
                line: if i % 50 == 0 { 3 } else { 10 + i * 2 },
                count: 1 + i % 3,
            })
            .collect();
        let blob = pack_refs(&refs);
        let back = unpack_refs(&blob).unwrap();
        assert_eq!(back.len(), refs.len());
        for (a, b) in refs.iter().zip(&back) {
            assert_eq!((a.from, a.kind, &a.name, &a.qual, a.line, a.count), (b.from, b.kind, &b.name, &b.qual, b.line, b.count));
        }
        assert!(blob.len() < refs.len() * 4, "packed refs should be a few bytes each, got {}", blob.len());
        assert!(unpack_refs(&[]).unwrap().is_empty());
    }

    #[test]
    fn mentions_have_no_false_negatives() {
        let mut ex = FileExtract::default();
        for i in 0..500 {
            ex.refs.push(Ref {
                from: None,
                kind: RefKind::Method,
                name: format!("method{i}"),
                qual: format!("self.field{i}.inner"),
                line: 1,
                count: 1,
            });
        }
        let bloom = mentions(&ex);
        for i in 0..500 {
            assert!(mentions_any(&bloom, &[name_hash(&format!("method{i}"))]));
            assert!(mentions_any(&bloom, &[name_hash(&format!("field{i}"))]));
        }
        let misses = (0..2000).filter(|i| mentions_any(&bloom, &[name_hash(&format!("absent{i}"))])).count();
        assert!(misses < 100, "false-positive rate too high: {misses}/2000");
    }
}
