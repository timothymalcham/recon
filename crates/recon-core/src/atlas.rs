//! The repository as one tree of packages, directories and files, with the
//! dependencies between its files. The map draws this tree a level at a time
//! and sums the dependencies up to whatever is on screen.
//!
//! Built from the index alone, with no model.

use std::collections::{BTreeMap, HashMap};

use anyhow::Result;

use crate::model::*;
use crate::project::PackageKind;
use crate::store::Store;

/// A container shows the packages inside it directly, skipping the
/// directories in between, while there are no more than this many. Past it
/// the directories come first and the packages are found inside them, so a
/// workspace of hundreds of crates does not open as hundreds of boxes.
pub const HOIST_MAX: usize = 40;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NodeKind {
    Root,
    Package(PackageKind),
    Dir,
    File,
}

pub struct Node {
    /// Repository-relative path. Empty for the root.
    pub path: String,
    /// What to call it inside its parent: a package's own name, a file name,
    /// or the directories that lead to the first one with a choice in it.
    pub name: String,
    pub kind: NodeKind,
    pub parent: Option<u32>,
    /// Largest first, test-only last: the order the eye should meet them in.
    pub children: Vec<u32>,
    pub files: u32,
    pub loc: u64,
    pub symbols: u64,
    /// The language most of its lines are written in.
    pub lang: Family,
    /// Everything inside is test code.
    pub tests: bool,
    /// The file's id in the index, for a file.
    pub file: Option<i64>,
}

/// Imports and calls from one node into another, summed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Link {
    pub from: u32,
    pub to: u32,
    /// Uses the index has established.
    pub weight: u64,
    /// Further uses matched by name alone. A link with only these may be a
    /// coincidence of names.
    pub guess: u64,
}

/// Sums file-level links into links between the nodes that stand for them.
fn sum_links(deps: &[Link], stand_in: impl Fn(u32) -> Option<u32>) -> Vec<Link> {
    let mut sums: HashMap<(u32, u32), (u64, u64)> = HashMap::new();
    for d in deps {
        let (Some(from), Some(to)) = (stand_in(d.from), stand_in(d.to)) else { continue };
        if from != to {
            let sum = sums.entry((from, to)).or_default();
            sum.0 += d.weight;
            sum.1 += d.guess;
        }
    }
    let mut links: Vec<Link> = sums.into_iter().map(|((from, to), (weight, guess))| Link { from, to, weight, guess }).collect();
    links.sort_unstable_by_key(|l| (std::cmp::Reverse(l.weight), std::cmp::Reverse(l.guess), l.from, l.to));
    links
}

pub struct Atlas {
    /// The root is node 0.
    pub nodes: Vec<Node>,
    /// Dependencies between file nodes.
    deps: Vec<Link>,
    by_path: HashMap<String, u32>,
}

struct FileRec {
    id: i64,
    path: String,
    loc: u64,
    syms: u64,
    test: bool,
    lang: Family,
}

struct Builder<'a> {
    files: &'a [FileRec],
    packages: &'a HashMap<String, (String, PackageKind)>,
    nodes: Vec<Node>,
    loc_by_lang: Vec<[u64; 3]>,
}

impl Atlas {
    pub fn load(store: &Store) -> Result<Atlas> {
        let c = &store.conn;
        let packages: HashMap<String, (String, PackageKind)> = c
            .prepare_cached("SELECT dir, name, kind FROM packages")?
            .query_map([], |r| Ok((r.get::<_, String>(0)?, (r.get(1)?, PackageKind::from_u8(r.get(2)?)))))?
            .collect::<rusqlite::Result<_>>()?;
        let mut files: Vec<FileRec> = c
            .prepare_cached("SELECT id, path, loc, sym_count, flags, lang FROM files")?
            .query_map([], |r| {
                Ok(FileRec {
                    id: r.get(0)?,
                    path: r.get(1)?,
                    loc: r.get::<_, i64>(2)? as u64,
                    syms: r.get::<_, i64>(3)? as u64,
                    test: r.get::<_, u8>(4)? & F_TEST != 0,
                    lang: Lang::from_u8(r.get(5)?).family(),
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        files.sort_by(|a, b| a.path.cmp(&b.path));

        let mut b = Builder { files: &files, packages: &packages, nodes: Vec::new(), loc_by_lang: Vec::new() };
        let root = b.push(String::new(), String::new(), NodeKind::Root, None);
        b.fill(root, String::new(), (0..files.len() as u32).collect());
        let nodes = b.nodes;

        let by_path: HashMap<String, u32> = nodes.iter().enumerate().map(|(i, n)| (n.path.clone(), i as u32)).collect();
        let node_of: HashMap<i64, u32> = nodes.iter().enumerate().filter_map(|(i, n)| Some((n.file?, i as u32))).collect();
        let mut deps = Vec::new();
        let mut stmt = c.prepare_cached("SELECT src_file, dst_file, weight, guess FROM file_deps")?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let (Some(&from), Some(&to)) = (node_of.get(&r.get(0)?), node_of.get(&r.get(1)?)) else { continue };
            if from != to {
                deps.push(Link { from, to, weight: r.get::<_, i64>(2)? as u64, guess: r.get::<_, i64>(3)? as u64 });
            }
        }
        deps.sort_unstable_by_key(|d| (d.from, d.to));
        Ok(Atlas { nodes, deps, by_path })
    }

    pub fn root(&self) -> &Node {
        &self.nodes[0]
    }

    pub fn find(&self, path: &str) -> Option<u32> {
        self.by_path.get(path.trim_matches('/')).copied()
    }

    /// The node a path leads to, even when the map has no node of its own for
    /// it: the path stops partway along a run of directories shown as one
    /// node, or names a directory shown as part of its package.
    pub fn locate(&self, path: &str) -> Option<u32> {
        let path = path.trim_matches('/');
        if let Some(n) = self.find(path) {
            return Some(n);
        }
        let prefix = format!("{path}/");
        let along = (0..self.nodes.len() as u32).find(|&i| {
            let n = &self.nodes[i as usize];
            n.kind != NodeKind::File
                && n.path.starts_with(&prefix)
                && n.parent.is_some_and(|p| !self.nodes[p as usize].path.starts_with(&prefix))
        });
        // Or the path is a directory folded into the package above it (a
        // crate's `src`): what shows its files is that package.
        along.or_else(|| {
            let has_files = self.nodes.iter().any(|n| n.kind == NodeKind::File && n.path.starts_with(&prefix));
            let mut at = path;
            while has_files && let Some((up, _)) = at.rsplit_once('/') {
                if let Some(n) = self.find(up) {
                    return Some(n);
                }
                at = up;
            }
            None
        })
    }

    /// For every node, the node that stands for it on screen: itself when
    /// every container above it is open, otherwise the outermost closed one.
    pub fn shown(&self, open: impl Fn(u32) -> bool) -> Vec<u32> {
        let mut shown = vec![0u32; self.nodes.len()];
        // Parents are always created before their children.
        for i in 1..self.nodes.len() {
            let parent = self.nodes[i].parent.expect("only the root has no parent");
            shown[i] = if shown[parent as usize] == parent && (parent == 0 || open(parent)) { i as u32 } else { shown[parent as usize] };
        }
        shown
    }

    /// Dependencies between the nodes on screen, strongest first.
    pub fn lift(&self, shown: &[u32]) -> Vec<Link> {
        sum_links(&self.deps, |n| Some(shown[n as usize]))
    }

    /// Dependencies between the children of one container, strongest first.
    pub fn links_inside(&self, container: u32) -> Vec<Link> {
        // Each node under the container stands for the child it sits in;
        // everything else stands for nothing.
        const NONE: u32 = u32::MAX;
        let mut rep = vec![NONE; self.nodes.len()];
        for i in 1..self.nodes.len() {
            let parent = self.nodes[i].parent.expect("only the root has no parent");
            rep[i] = if parent == container { i as u32 } else { rep[parent as usize] };
        }
        sum_links(&self.deps, |n| Some(rep[n as usize]).filter(|&r| r != NONE))
    }
}

impl Builder<'_> {
    fn push(&mut self, path: String, name: String, kind: NodeKind, parent: Option<u32>) -> u32 {
        self.nodes.push(Node {
            path,
            name,
            kind,
            parent,
            children: Vec::new(),
            files: 0,
            loc: 0,
            symbols: 0,
            lang: Family::Rust,
            tests: true,
            file: None,
        });
        self.loc_by_lang.push([0; 3]);
        self.nodes.len() as u32 - 1
    }

    /// The outermost package directory strictly between `prefix` and the file.
    fn package_above<'p>(&self, prefix: &str, path: &'p str) -> Option<&'p str> {
        path[prefix.len()..]
            .match_indices('/')
            .map(|(at, _)| &path[..prefix.len() + at])
            .find(|dir| self.packages.contains_key(*dir))
    }

    /// Creates the nodes below `node` from the contents of `dir`, which holds
    /// exactly `members`. `dir` is the node's own path unless the node is a
    /// package that shows the contents of its one source directory.
    fn fill(&mut self, node: u32, dir: String, members: Vec<u32>) {
        let prefix = if dir.is_empty() { String::new() } else { format!("{dir}/") };
        let files = self.files;

        let mut inside: Vec<&str> = members.iter().filter_map(|&f| self.package_above(&prefix, &files[f as usize].path)).collect();
        inside.sort_unstable();
        inside.dedup();
        let hoist = !inside.is_empty() && inside.len() <= HOIST_MAX;

        // Child path → its files. Sorted, so the tree does not depend on the
        // order the index happens to list files in.
        let mut groups: BTreeMap<String, Vec<u32>> = BTreeMap::new();
        let mut leaves: Vec<u32> = Vec::new();
        for &f in &members {
            let file_path = &files[f as usize].path;
            let package = if hoist { self.package_above(&prefix, file_path) } else { None };
            match (package, file_path[prefix.len()..].split_once('/')) {
                (Some(dir), _) => groups.entry(dir.to_string()).or_default().push(f),
                (None, Some((seg, _))) => groups.entry(format!("{prefix}{seg}")).or_default().push(f),
                (None, None) => leaves.push(f),
            }
        }

        // A package whose files all sit in one directory (`src`) shows the
        // files, not a box with one box in it.
        if matches!(self.nodes[node as usize].kind, NodeKind::Package(_)) && leaves.is_empty() && groups.len() == 1 {
            let (only, group) = groups.pop_first().expect("one group");
            if !self.packages.contains_key(&only) && self.nodes[node as usize].path == dir {
                return self.fill(node, only, group);
            }
            groups.insert(only, group);
        }

        let mut children: Vec<u32> = Vec::new();
        for (mut dir, group) in groups {
            // A directory holding nothing but one directory is shown as that
            // directory, unless it is a package in its own right.
            while !self.packages.contains_key(&dir) {
                let mut next: Option<&str> = None;
                let single = group.iter().all(|&f| match files[f as usize].path[dir.len() + 1..].split_once('/') {
                    Some((seg, _)) => *next.get_or_insert(seg) == seg,
                    None => false,
                });
                match next {
                    Some(seg) if single => dir = format!("{dir}/{seg}"),
                    _ => break,
                }
            }
            let (name, kind) = match self.packages.get(&dir) {
                Some((name, kind)) => (name.clone(), NodeKind::Package(*kind)),
                None => (dir[prefix.len()..].to_string(), NodeKind::Dir),
            };
            let child = self.push(dir.clone(), name, kind, Some(node));
            self.fill(child, dir, group);
            children.push(child);
        }
        for f in leaves {
            let rec = &files[f as usize];
            let child = self.push(rec.path.clone(), rec.path[prefix.len()..].to_string(), NodeKind::File, Some(node));
            let n = &mut self.nodes[child as usize];
            n.files = 1;
            n.loc = rec.loc;
            n.symbols = rec.syms;
            n.lang = rec.lang;
            n.tests = rec.test;
            n.file = Some(rec.id);
            self.loc_by_lang[child as usize][rec.lang as usize] = rec.loc;
            children.push(child);
        }

        let mut by_lang = [0u64; 3];
        let (mut count, mut loc, mut symbols, mut tests) = (0, 0, 0, true);
        for &c in &children {
            let n = &self.nodes[c as usize];
            count += n.files;
            loc += n.loc;
            symbols += n.symbols;
            tests &= n.tests;
            for (sum, part) in by_lang.iter_mut().zip(self.loc_by_lang[c as usize]) {
                *sum += part;
            }
        }
        children.sort_by(|&a, &b| {
            let (a, b) = (&self.nodes[a as usize], &self.nodes[b as usize]);
            (a.tests, std::cmp::Reverse(a.loc), &a.path).cmp(&(b.tests, std::cmp::Reverse(b.loc), &b.path))
        });
        let n = &mut self.nodes[node as usize];
        n.children = children;
        n.files = count;
        n.loc = loc;
        n.symbols = symbols;
        n.tests = tests && count > 0;
        n.lang = Family::ALL[(0..3).max_by_key(|i| (by_lang[*i], std::cmp::Reverse(*i))).unwrap_or(0)];
        self.loc_by_lang[node as usize] = by_lang;
    }
}

/// One symbol of a file, for the map's innermost level.
pub struct SymNode {
    pub id: i64,
    /// Position of the enclosing symbol in the same list.
    pub parent: Option<usize>,
    pub kind: SymKind,
    pub name: String,
    pub line: u32,
    pub end_line: u32,
    pub flags: u8,
}

/// A reference from one symbol of a file to another symbol of the same file.
pub struct SymLink {
    pub from: usize,
    pub to: usize,
    pub count: u32,
    /// Lowest (most certain) provenance among the references summed here.
    pub prov: u8,
}

pub struct FileView {
    /// In declaration order.
    pub syms: Vec<SymNode>,
    pub links: Vec<SymLink>,
}

/// The symbols of one file and the references between them.
pub fn file_view(store: &Store, file: i64) -> Result<FileView> {
    let c = &store.conn;
    let (base, count): (i64, i64) =
        c.prepare_cached("SELECT sym_base, sym_count FROM files WHERE id = ?1")?.query_row([file], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let mut syms = Vec::with_capacity(count.max(0) as usize);
    let mut stmt = c.prepare_cached(
        "SELECT id, parent_id, kind, name, start_line, end_line, flags FROM symbols WHERE id >= ?1 AND id < ?2 ORDER BY id",
    )?;
    let mut rows = stmt.query([base, base + count])?;
    while let Some(r) = rows.next()? {
        let id: i64 = r.get(0)?;
        syms.push(SymNode {
            id,
            parent: r.get::<_, Option<i64>>(1)?.filter(|p| *p >= base && *p < id).map(|p| (p - base) as usize),
            kind: SymKind::from_u8(r.get(2)?),
            name: r.get(3)?,
            line: r.get(4)?,
            end_line: r.get(5)?,
            flags: r.get(6)?,
        });
    }
    let mut sums: BTreeMap<(usize, usize), (u32, u8)> = BTreeMap::new();
    let mut stmt = c.prepare_cached("SELECT src_sym, dst_sym, prov, count FROM edges WHERE src_sym >= ?1 AND src_sym < ?2")?;
    let mut rows = stmt.query([base, base + count])?;
    while let Some(r) = rows.next()? {
        let (src, dst): (i64, i64) = (r.get(0)?, r.get(1)?);
        if dst < base || dst >= base + count || dst == src {
            continue;
        }
        let e = sums.entry(((src - base) as usize, (dst - base) as usize)).or_insert((0, u8::MAX));
        e.0 += r.get::<_, u32>(3)?;
        e.1 = e.1.min(r.get(2)?);
    }
    let links = sums.into_iter().map(|((from, to), (count, prov))| SymLink { from, to, count, prov }).collect();
    Ok(FileView { syms, links })
}

/// The names of the longest functions and types in a file, longest first.
pub fn largest_in(store: &Store, file: i64, most: usize) -> Result<Vec<String>> {
    let c = &store.conn;
    let (base, count): (i64, i64) =
        c.prepare_cached("SELECT sym_base, sym_count FROM files WHERE id = ?1")?.query_row([file], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let mut stmt = c.prepare_cached(
        "SELECT name FROM symbols WHERE id >= ?1 AND id < ?2 AND parent_id IS NULL GROUP BY name ORDER BY MAX(end_line - start_line) DESC, name LIMIT ?3",
    )?;
    let names = stmt.query_map((base, base + count, most as i64), |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    Ok(names)
}
