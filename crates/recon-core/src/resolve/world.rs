//! The symbols of the loaded languages, held in memory while references are
//! resolved.
//!
//! Built to be small: a repository the size of vscode has half a million
//! symbols, and the watcher keeps this table alive between edits. Every name
//! is stored once and referred to by number. A file's symbols sit in one array
//! in declaration order, found from a symbol id by binary search over the
//! files' id ranges. Each file carries two short sorted lists for finding a
//! name at file level or inside a parent, in place of a hash map per scope.

use std::collections::{HashMap, HashSet};
use std::hash::BuildHasher;
use std::rc::Rc;

use anyhow::{Result, bail};
use hashbrown::{DefaultHashBuilder, HashTable};

use super::{Outcome, OwnerCache, is_common};
use crate::model::*;
use crate::store::Store;

pub struct FileInfo {
    pub path: String,
    pub lang: Lang,
}

/// A symbol as the resolvers see it. Cheap to copy: the strings are borrowed.
#[derive(Clone, Copy)]
pub struct SymInfo<'a> {
    pub file: i64,
    pub parent: Option<i64>,
    pub kind: SymKind,
    pub name: &'a str,
    pub flags: u8,
    pub extra: &'a str,
}

#[derive(Clone, Copy)]
pub struct ImportRow<'a> {
    pub module: &'a str,
    pub name: &'a str,
    pub alias: &'a str,
    pub flags: u8,
}

/// A name's number in `Names`.
type Atom = u32;

/// Every distinct string once. Names repeat heavily (`new`, `render`,
/// `./types`), and a number is a sixth the size of a `String`. The text sits
/// end to end in one buffer and the lookup table holds only numbers, so a
/// name costs its own length plus about ten bytes.
struct Names {
    text: String,
    /// Where each name ends in `text`. A name starts where the one before ends.
    ends: Vec<u32>,
    table: HashTable<Atom>,
    hasher: DefaultHashBuilder,
}

fn name_at<'a>(text: &'a str, ends: &[u32], a: Atom) -> &'a str {
    let start = if a == 0 { 0 } else { ends[a as usize - 1] as usize };
    &text[start..ends[a as usize] as usize]
}

impl Names {
    fn new() -> Names {
        let mut n =
            Names { text: String::new(), ends: Vec::new(), table: HashTable::new(), hasher: DefaultHashBuilder::default() };
        n.intern("");
        n
    }

    fn intern(&mut self, s: &str) -> Atom {
        let Names { text, ends, table, hasher } = self;
        let hash = hasher.hash_one(s);
        if let Some(&a) = table.find(hash, |&a| name_at(text, ends, a) == s) {
            return a;
        }
        let a = ends.len() as Atom;
        text.push_str(s);
        ends.push(u32::try_from(text.len()).expect("the names of one repository fit in 4 GB"));
        table.insert_unique(hash, a, |&a| hasher.hash_one(name_at(text, ends, a)));
        a
    }

    /// The number of a name already seen. A name never seen names nothing.
    fn get(&self, s: &str) -> Option<Atom> {
        self.table.find(self.hasher.hash_one(s), |&a| name_at(&self.text, &self.ends, a) == s).copied()
    }

    fn text(&self, a: Atom) -> &str {
        name_at(&self.text, &self.ends, a)
    }
}

const NO_PARENT: u32 = u32::MAX;

#[derive(Clone, Copy)]
struct Sym {
    /// Position of the enclosing symbol in the same file, or `NO_PARENT`.
    parent: u32,
    name: Atom,
    extra: Atom,
    kind: SymKind,
    flags: u8,
}

/// One file's symbols. Symbol id = `base` + position.
struct Block {
    file: i64,
    base: i64,
    syms: Box<[Sym]>,
    /// File-level symbols as (name, position), sorted.
    top: Box<[(Atom, u32)]>,
    /// Nested symbols as (parent position, name, position), sorted.
    kids: Box<[(u32, Atom, u32)]>,
}

struct Import {
    module: Atom,
    name: Atom,
    alias: Atom,
    flags: u8,
}

/// A file's symbols while its rows are still arriving.
struct Building {
    file: i64,
    base: i64,
    fam: usize,
    syms: Vec<Sym>,
}

pub struct World {
    pub files: HashMap<i64, FileInfo>,
    pub by_path: HashMap<String, i64>,
    /// Symbol-id range of each loaded file: (first id, count).
    pub ranges: HashMap<i64, (i64, i64)>,
    /// Families whose symbols are in memory. Resolution never crosses families.
    pub loaded: Vec<Family>,
    /// Base-class references per class symbol: (qualifier, name).
    pub extends: HashMap<i64, Vec<(String, String)>>,
    names: Names,
    /// First symbol id of each block, ascending. Parallel to `blocks`.
    bases: Vec<i64>,
    blocks: Vec<Block>,
    /// Method symbols by name, one map per language family.
    methods: [HashMap<Atom, Vec<i64>>; 3],
    imports: HashMap<i64, Box<[Import]>>,
    /// Position of each file when all are ordered by path. See `settle`.
    rank: HashMap<i64, u32>,
    /// Method lists that gained members since they were last put in order.
    touched: HashSet<(usize, Atom)>,
    all_unsorted: bool,
}

/// The entries of a sorted (name, position) list that carry one name.
fn with_name(list: &[(Atom, u32)], name: Atom) -> &[(Atom, u32)] {
    let lo = list.partition_point(|e| e.0 < name);
    let len = list[lo..].partition_point(|e| e.0 == name);
    &list[lo..lo + len]
}

impl World {
    /// Loads the symbols and imports of the given language families.
    pub fn load(store: &Store, families: &[Family]) -> Result<World> {
        let c = &store.conn;
        let mut w = World {
            files: HashMap::new(),
            by_path: HashMap::new(),
            ranges: HashMap::new(),
            loaded: families.to_vec(),
            extends: HashMap::new(),
            names: Names::new(),
            bases: Vec::new(),
            blocks: Vec::new(),
            methods: Default::default(),
            imports: HashMap::new(),
            rank: HashMap::new(),
            touched: HashSet::new(),
            all_unsorted: true,
        };
        let mut stmt = c.prepare("SELECT id, path, lang, sym_base, sym_count FROM files")?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let id: i64 = r.get(0)?;
            let path: String = r.get(1)?;
            let lang = Lang::from_u8(r.get(2)?);
            w.by_path.insert(path.clone(), id);
            w.files.insert(id, FileInfo { path, lang });
            if families.contains(&lang.family()) {
                w.ranges.insert(id, (r.get(3)?, r.get(4)?));
            }
        }
        if families.len() == Family::ALL.len() {
            // One pass over the table. Ids are handed out a file at a time, so
            // in id order each file's rows arrive together.
            let mut stmt = c.prepare("SELECT id, file_id, parent_id, kind, name, flags, extra FROM symbols ORDER BY id")?;
            let mut rows = stmt.query([])?;
            let mut cur: Option<Building> = None;
            while let Some(r) = rows.next()? {
                let file: i64 = r.get(1)?;
                if cur.as_ref().is_none_or(|b| b.file != file) {
                    if let Some(done) = cur.take() {
                        w.finish(done);
                    }
                    cur = w.begin(file);
                }
                if let Some(b) = &mut cur {
                    w.push_row(b, r)?;
                }
            }
            if let Some(done) = cur.take() {
                w.finish(done);
            }
            let mut stmt = c.prepare("SELECT file_id, data FROM file_head")?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                let file: i64 = r.get(0)?;
                let blob = r.get_ref(1)?.as_blob()?;
                w.add_head(file, crate::pack::unpack_head(blob)?);
            }
        } else {
            let mut ids: Vec<i64> = w.ranges.keys().copied().collect();
            ids.sort_unstable();
            for id in ids {
                w.load_file_rows(store, id)?;
            }
        }
        Ok(w)
    }

    fn begin(&self, file: i64) -> Option<Building> {
        let &(base, count) = self.ranges.get(&file)?;
        let fam = self.files.get(&file)?.lang.family() as usize;
        Some(Building { file, base, fam, syms: Vec::with_capacity(count.max(0) as usize) })
    }

    fn push_row(&mut self, b: &mut Building, r: &rusqlite::Row) -> Result<()> {
        let id: i64 = r.get(0)?;
        if id - b.base != b.syms.len() as i64 {
            bail!("the symbols of file {} do not form one run of ids; the index needs rebuilding", b.file);
        }
        let parent = match r.get::<_, Option<i64>>(2)? {
            Some(p) if p >= b.base && p < id => (p - b.base) as u32,
            _ => NO_PARENT,
        };
        let kind = SymKind::from_u8(r.get(3)?);
        let name = self.names.intern(r.get_ref(4)?.as_str()?);
        let extra = self.names.intern(r.get_ref(6)?.as_str_or_null()?.unwrap_or(""));
        if kind == SymKind::Method {
            self.methods[b.fam].entry(name).or_default().push(id);
            if !self.all_unsorted {
                self.touched.insert((b.fam, name));
            }
        }
        b.syms.push(Sym { parent, name, extra, kind, flags: r.get(5)? });
        Ok(())
    }

    fn finish(&mut self, b: Building) {
        // A file with no symbols needs no block, and two such files could
        // share a first id.
        if b.syms.is_empty() {
            return;
        }
        let mut top = Vec::new();
        let mut kids = Vec::new();
        for (i, s) in b.syms.iter().enumerate() {
            if s.parent == NO_PARENT {
                top.push((s.name, i as u32));
            } else {
                kids.push((s.parent, s.name, i as u32));
            }
        }
        top.sort_unstable();
        kids.sort_unstable();
        let at = self.bases.partition_point(|x| *x < b.base);
        self.bases.insert(at, b.base);
        self.blocks.insert(
            at,
            Block { file: b.file, base: b.base, syms: b.syms.into(), top: top.into(), kids: kids.into() },
        );
    }

    fn add_head(&mut self, file: i64, head: crate::pack::Head) {
        let Some(&(base, _)) = self.ranges.get(&file) else { return };
        if !head.imports.is_empty() {
            let rows: Vec<Import> = head
                .imports
                .iter()
                .map(|i| Import {
                    module: self.names.intern(&i.module),
                    name: self.names.intern(&i.name),
                    alias: self.names.intern(&i.alias),
                    flags: i.flags,
                })
                .collect();
            self.imports.insert(file, rows.into());
        }
        for (idx, qual, name) in head.extends {
            self.extends.entry(base + idx as i64).or_default().push((qual, name));
        }
    }

    fn load_file_rows(&mut self, store: &Store, file: i64) -> Result<()> {
        let Some(mut b) = self.begin(file) else { return Ok(()) };
        let mut stmt = store.conn.prepare_cached(
            "SELECT id, file_id, parent_id, kind, name, flags, extra FROM symbols WHERE id >= ?1 AND id < ?2 ORDER BY id",
        )?;
        let mut rows = stmt.query([b.base, b.base + b.syms.capacity() as i64])?;
        while let Some(r) = rows.next()? {
            self.push_row(&mut b, r)?;
        }
        self.finish(b);
        self.add_head(file, store.head(file)?);
        Ok(())
    }

    /// Forgets one file's symbols and imports.
    pub fn drop_file(&mut self, file: i64, forget_file: bool) {
        if let Some((base, count)) = self.ranges.remove(&file) {
            let at = self.bases.binary_search(&base).ok().filter(|i| self.blocks[*i].file == file);
            if let Some(i) = at {
                self.bases.remove(i);
                let b = self.blocks.remove(i);
                if let Some(fam) = self.files.get(&file).map(|f| f.lang.family() as usize) {
                    for (pos, s) in b.syms.iter().enumerate().filter(|(_, s)| s.kind == SymKind::Method) {
                        let id = b.base + pos as i64;
                        if let Some(v) = self.methods[fam].get_mut(&s.name) {
                            v.retain(|m| *m != id);
                            if v.is_empty() {
                                self.methods[fam].remove(&s.name);
                            }
                        }
                    }
                }
            }
            for id in base..base + count {
                self.extends.remove(&id);
            }
        }
        self.imports.remove(&file);
        if forget_file {
            if let Some(f) = self.files.remove(&file) {
                self.by_path.remove(&f.path);
            }
        }
    }

    /// Brings one file up to date with the index after it was rewritten.
    pub fn reload_file(&mut self, store: &Store, file: i64) -> Result<()> {
        self.drop_file(file, true);
        let row = store
            .conn
            .prepare_cached("SELECT path, lang, sym_base, sym_count FROM files WHERE id = ?1")?
            .query_row([file], |r| {
                Ok((r.get::<_, String>(0)?, Lang::from_u8(r.get(1)?), r.get::<_, i64>(2)?, r.get::<_, i64>(3)?))
            });
        let Ok((path, lang, base, count)) = row else { return Ok(()) };
        self.by_path.insert(path.clone(), file);
        self.files.insert(file, FileInfo { path, lang });
        if self.loaded.contains(&lang.family()) {
            self.ranges.insert(file, (base, count));
            self.load_file_rows(store, file)?;
        }
        Ok(())
    }

    /// Puts everything that is searched in order into an order that depends
    /// only on the files themselves: by path, then by position in the file.
    /// Row ids record the order things happened to be written in, which
    /// differs between a fresh build and an index that was updated in place,
    /// so nothing may be chosen by id. Call after loading or patching.
    pub fn settle(&mut self) {
        let mut paths: Vec<(&str, i64)> = self.files.iter().map(|(id, f)| (f.path.as_str(), *id)).collect();
        paths.sort_unstable();
        let rank: HashMap<i64, u32> = paths.iter().enumerate().map(|(i, (_, id))| (*id, i as u32)).collect();
        self.rank = rank;

        let mut methods = std::mem::take(&mut self.methods);
        if self.all_unsorted {
            for list in methods.iter_mut().flat_map(|m| m.values_mut()).filter(|l| l.len() > 1) {
                list.sort_by_cached_key(|id| self.key(*id));
            }
        } else {
            for (fam, name) in &self.touched {
                if let Some(list) = methods[*fam].get_mut(name) {
                    list.sort_by_cached_key(|id| self.key(*id));
                }
            }
        }
        self.methods = methods;
        self.touched.clear();
        self.all_unsorted = false;
    }

    /// Where a symbol sorts among all symbols: by file path, then by position.
    pub fn key(&self, sym: i64) -> u64 {
        let Some((b, pos)) = self.block_of(sym) else { return u64::MAX };
        let file = self.rank.get(&b.file).copied().unwrap_or(u32::MAX) as u64;
        (file << 32) | pos as u64
    }

    /// Files accepted by `keep`, ordered by path.
    pub fn files_by_path(&self, keep: impl Fn(&FileInfo) -> bool) -> Vec<(i64, &str)> {
        let mut out: Vec<(i64, &str)> =
            self.files.iter().filter(|(_, f)| keep(f)).map(|(id, f)| (*id, f.path.as_str())).collect();
        out.sort_unstable_by_key(|(_, path)| *path);
        out
    }

    /// The block holding a symbol, and the symbol's position in it.
    fn block_of(&self, id: i64) -> Option<(&Block, usize)> {
        let i = self.bases.partition_point(|b| *b <= id).checked_sub(1)?;
        let b = &self.blocks[i];
        let pos = (id - b.base) as usize;
        (pos < b.syms.len()).then_some((b, pos))
    }

    fn block_of_file(&self, file: i64) -> Option<&Block> {
        let &(base, _) = self.ranges.get(&file)?;
        let b = &self.blocks[self.bases.binary_search(&base).ok()?];
        (b.file == file).then_some(b)
    }

    pub fn try_sym(&self, id: i64) -> Option<SymInfo<'_>> {
        let (b, pos) = self.block_of(id)?;
        let s = b.syms[pos];
        Some(SymInfo {
            file: b.file,
            parent: (s.parent != NO_PARENT).then(|| b.base + s.parent as i64),
            kind: s.kind,
            name: self.names.text(s.name),
            flags: s.flags,
            extra: self.names.text(s.extra),
        })
    }

    /// A symbol the index handed out. Panics on an id that is not loaded.
    pub fn sym(&self, id: i64) -> SymInfo<'_> {
        self.try_sym(id).expect("symbol id from the loaded index")
    }

    /// File-level symbols called `name`, in declaration order.
    pub fn top_named<'a>(&'a self, file: i64, name: &str) -> impl Iterator<Item = i64> + use<'a> {
        let hit = self.names.get(name).and_then(|a| self.block_of_file(file).map(|b| (b.base, with_name(&b.top, a))));
        hit.into_iter().flat_map(|(base, list)| list.iter().map(move |e| base + e.1 as i64))
    }

    pub fn top_sym(&self, file: i64, name: &str) -> Option<i64> {
        self.top_named(file, name).next()
    }

    /// Every file-level symbol of a file, in no particular order.
    pub fn top_ids(&self, file: i64) -> impl Iterator<Item = i64> + use<'_> {
        self.block_of_file(file).into_iter().flat_map(|b| b.top.iter().map(move |e| b.base + e.1 as i64))
    }

    /// The first symbol called `name` declared directly inside `parent`.
    pub fn child(&self, parent: i64, name: &str) -> Option<i64> {
        let a = self.names.get(name)?;
        let (b, pos) = self.block_of(parent)?;
        let key = (pos as u32, a);
        let e = b.kids.get(b.kids.partition_point(|e| (e.0, e.1) < key))?;
        ((e.0, e.1) == key).then(|| b.base + e.2 as i64)
    }

    /// The symbols declared directly inside `parent`, as (name, id). Where a
    /// name is declared more than once, the earliest comes first.
    pub fn children_of(&self, parent: i64) -> impl Iterator<Item = (&str, i64)> + use<'_> {
        let hit = self.block_of(parent).map(|(b, pos)| {
            let pos = pos as u32;
            let lo = b.kids.partition_point(|e| e.0 < pos);
            let len = b.kids[lo..].partition_point(|e| e.0 == pos);
            (b, &b.kids[lo..lo + len])
        });
        hit.into_iter().flat_map(move |(b, list)| list.iter().map(move |e| (self.names.text(e.1), b.base + e.2 as i64)))
    }

    pub fn imports_of(&self, file: i64) -> impl Iterator<Item = ImportRow<'_>> + Clone + use<'_> {
        self.imports.get(&file).map(|v| &v[..]).unwrap_or(&[]).iter().map(|i| ImportRow {
            module: self.names.text(i.module),
            name: self.names.text(i.name),
            alias: self.names.text(i.alias),
            flags: i.flags,
        })
    }

    /// Enclosing symbols, innermost first, starting with `from` itself.
    pub fn ancestors(&self, from: Option<i64>) -> impl Iterator<Item = (i64, SymInfo<'_>)> {
        let mut cur = from;
        std::iter::from_fn(move || {
            let id = cur?;
            let s = self.try_sym(id)?;
            cur = s.parent;
            Some((id, s))
        })
    }

    pub fn enclosing(&self, from: Option<i64>, pred: impl Fn(SymKind) -> bool) -> Option<i64> {
        self.ancestors(from).find(|(_, s)| pred(s.kind)).map(|(id, _)| id)
    }

    /// A name visible from a nested scope: an item declared inside an enclosing
    /// function. Class bodies do not put their members in scope.
    pub fn nested(&self, from: Option<i64>, name: &str) -> Option<i64> {
        self.ancestors(from)
            .filter(|(_, s)| {
                !matches!(s.kind, SymKind::Class | SymKind::Interface | SymKind::Impl | SymKind::Trait | SymKind::Module)
            })
            .find_map(|(id, _)| self.child(id, name))
    }

    /// Last-resort lookup of a method by name alone. `only` restricts the
    /// candidates; the distinct owners per name are computed once and cached,
    /// because a popular name can have thousands of definitions.
    pub fn by_name(
        &self,
        fam: Family,
        name: &str,
        only: Option<&dyn Fn(i64) -> bool>,
        owner_of: &dyn Fn(i64) -> i64,
        visible: &HashSet<i64>,
        cache: &OwnerCache,
    ) -> Outcome {
        let key = (name.to_string(), only.is_some());
        let owners = match cache.borrow().get(&key) {
            Some(hit) => hit.clone(),
            None => {
                let named: &[i64] = self
                    .names
                    .get(name)
                    .and_then(|a| self.methods[fam as usize].get(&a))
                    .map(|v| v.as_slice())
                    .unwrap_or(&[]);
                let mut seen: HashSet<i64> = HashSet::new();
                let mut list = Vec::new();
                for &m in named {
                    if only.is_none_or(|f| f(m)) {
                        // Several impls of one type may each define the method; count owners once.
                        let o = owner_of(m);
                        if seen.insert(o) {
                            list.push((o, m));
                        }
                    }
                }
                Rc::new(list)
            }
        };
        if !cache.borrow().contains_key(&key) {
            cache.borrow_mut().insert(key, owners.clone());
        }
        if owners.is_empty() {
            return Outcome::External;
        }
        if is_common(name) {
            return Outcome::Common;
        }
        if owners.len() == 1 {
            return Outcome::Edge(owners[0].1, super::Prov::Heuristic);
        }
        let mut hit = None;
        for (o, m) in owners.iter() {
            if visible.contains(o) {
                if hit.is_some() {
                    return Outcome::Ambiguous;
                }
                hit = Some(*m);
            }
        }
        match hit {
            Some(m) => Outcome::Edge(m, super::Prov::Heuristic),
            None => Outcome::Ambiguous,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_stored_once_and_found_again() {
        let mut n = Names::new();
        let render = n.intern("render");
        let new = n.intern("new");
        assert_ne!(render, new);
        assert_eq!(n.intern("render"), render);
        assert_eq!(n.text(render), "render");
        assert_eq!(n.text(new), "new");
        let empty = n.intern("");
        assert_eq!(n.text(empty), "");
        assert_eq!(n.get("never seen"), None);

        // Enough names to make the lookup table grow several times over.
        let ids: Vec<Atom> = (0..5000).map(|i| n.intern(&format!("name{i}"))).collect();
        for (i, id) in ids.iter().enumerate() {
            assert_eq!(n.text(*id), format!("name{i}"));
            assert_eq!(n.get(&format!("name{i}")), Some(*id));
        }
        assert_eq!(n.get("render"), Some(render));
        assert_eq!(n.get("new"), Some(new));
    }
}
