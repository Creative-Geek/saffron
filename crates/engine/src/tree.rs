//! Flat arena representation of a scanned directory tree.
//!
//! Nodes live in one `Vec<Node>` linked by index; this keeps multi-million-entry scans compact
//! and lets the finished tree be shared behind an `Arc` without copying. Adapted from
//! `treemap-cli` (MIT, see `THIRD_PARTY_NOTICES.md`).

use std::collections::HashMap;

pub const NONE: u32 = u32::MAX;

/// Windows FILETIME ticks (100 ns) between 1601-01-01 and 1970-01-01.
pub const FILETIME_UNIX_EPOCH: u64 = 116_444_736_000_000_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub name: Box<str>,
    pub parent: u32,
    pub first_child: u32,
    pub next_sibling: u32,
    /// Logical size in bytes. For directories: sum over the subtree.
    pub size: u64,
    /// Allocated (on-disk) size in bytes. For directories: sum over the subtree.
    pub allocated: u64,
    /// Last modification time as a Windows FILETIME (0 = unknown).
    pub modified: u64,
    /// Win32 `FILE_ATTRIBUTE_*` flags.
    pub attributes: u32,
    pub is_dir: bool,
    /// Number of files in the subtree (1 for a file entry).
    pub files: u64,
    /// Number of directories in the subtree, excluding this node.
    pub dirs: u64,
    /// Total hard links of the underlying file; >1 means other paths share its data.
    pub link_count: u16,
    /// Full path override for this node (used by merged multi-folder trees and CSV imports);
    /// when set, `Tree::path` anchors at this node and appends descendants below it.
    pub path_override: Option<Box<str>>,
}

/// Attribute bit no file system uses: deleted since the scan. See [`Tree::remove`].
pub(crate) const REMOVED: u32 = 1 << 31;

impl Node {
    /// Deleted since the scan. Entries inside a removed folder are not marked themselves.
    pub fn is_removed(&self) -> bool {
        self.attributes & REMOVED != 0
    }

    pub fn new(name: impl Into<Box<str>>, is_dir: bool) -> Self {
        Node {
            name: name.into(),
            parent: NONE,
            first_child: NONE,
            next_sibling: NONE,
            size: 0,
            allocated: 0,
            modified: 0,
            attributes: 0,
            is_dir,
            files: 0,
            dirs: 0,
            link_count: 1,
            path_override: None,
        }
    }

    /// Modification time as seconds since the Unix epoch, if known.
    pub fn modified_unix(&self) -> Option<f64> {
        (self.modified != 0)
            .then(|| (self.modified as f64 - FILETIME_UNIX_EPOCH as f64) / 10_000_000.0)
    }

    /// Lower-cased extension of a file name, without the dot. `None` for directories and
    /// names without an extension (leading dot files such as `.gitignore` have none).
    pub fn extension(&self) -> Option<String> {
        if self.is_dir {
            return None;
        }
        let dot = self.name.rfind('.')?;
        (dot > 0 && dot + 1 < self.name.len()).then(|| self.name[dot + 1..].to_lowercase())
    }
}

pub fn unix_to_filetime(secs: i64, nanos: u32) -> u64 {
    let ticks = secs as i128 * 10_000_000 + nanos as i128 / 100 + FILETIME_UNIX_EPOCH as i128;
    ticks.clamp(0, u64::MAX as i128) as u64
}

#[derive(Debug, Clone, Default)]
pub struct Tree {
    pub nodes: Vec<Node>,
    pub root: u32,
}

pub struct Children<'a> {
    tree: &'a Tree,
    next: u32,
}

impl Iterator for Children<'_> {
    type Item = u32;

    fn next(&mut self) -> Option<u32> {
        let cur = self.next;
        if cur == NONE {
            return None;
        }
        self.next = self.tree.nodes[cur as usize].next_sibling;
        Some(cur)
    }
}

/// What follows folder `start` in `path`, ignoring case and the kind of slash.
fn strip_path_prefix<'a>(path: &'a str, start: &str) -> Option<&'a str> {
    let start = start.trim_end_matches(['\\', '/']);
    let mut rest = path.chars();
    for want in start.chars() {
        let got = rest.next()?;
        let slash = |c| c == '\\' || c == '/';
        if got != want
            && !got.to_lowercase().eq(want.to_lowercase())
            && !(slash(got) && slash(want))
        {
            return None;
        }
    }
    let rest = rest.as_str();
    (rest.is_empty() || rest.starts_with(['\\', '/'])).then_some(rest)
}

impl Tree {
    pub fn with_root(name: impl Into<Box<str>>) -> Self {
        let mut root = Node::new(name, true);
        root.attributes = 0x10; // FILE_ATTRIBUTE_DIRECTORY
        Tree {
            nodes: vec![root],
            root: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    pub fn node(&self, idx: u32) -> &Node {
        &self.nodes[idx as usize]
    }

    pub fn node_mut(&mut self, idx: u32) -> &mut Node {
        &mut self.nodes[idx as usize]
    }

    /// Append a node as the first child of `parent` and return its index.
    pub fn push(&mut self, parent: u32, mut node: Node) -> u32 {
        let idx = self.nodes.len() as u32;
        node.parent = parent;
        node.next_sibling = self.nodes[parent as usize].first_child;
        self.nodes[parent as usize].first_child = idx;
        self.nodes.push(node);
        idx
    }

    /// Link an already-stored node under `parent`.
    pub fn link(&mut self, parent: u32, child: u32) {
        self.nodes[child as usize].parent = parent;
        self.nodes[child as usize].next_sibling = self.nodes[parent as usize].first_child;
        self.nodes[parent as usize].first_child = child;
    }

    pub fn children(&self, idx: u32) -> Children<'_> {
        Children {
            tree: self,
            next: self.nodes[idx as usize].first_child,
        }
    }

    /// Children sorted by logical size (largest first), ties broken by name then index.
    pub fn sorted_children(&self, idx: u32) -> Vec<u32> {
        let mut kids: Vec<u32> = self.children(idx).collect();
        kids.sort_unstable_by(|&a, &b| {
            let (na, nb) = (self.node(a), self.node(b));
            nb.size
                .cmp(&na.size)
                .then_with(|| na.name.cmp(&nb.name))
                .then_with(|| a.cmp(&b))
        });
        kids
    }

    /// Full path of a node. Directories other than a drive root have no trailing separator.
    /// A node with [`Node::path_override`] anchors the path from that full path.
    pub fn path(&self, idx: u32) -> String {
        let mut tail: Vec<&str> = Vec::new();
        let mut cur = idx;
        while cur != NONE {
            let n = &self.nodes[cur as usize];
            if let Some(base) = n.path_override.as_deref() {
                let mut out = base.to_string();
                let sep = if base.contains('\\') {
                    '\\'
                } else if base.contains('/') {
                    '/'
                } else {
                    std::path::MAIN_SEPARATOR
                };
                for part in tail.iter().rev() {
                    if !out.is_empty() && !out.ends_with(['\\', '/']) {
                        out.push(sep);
                    }
                    out.push_str(part);
                }
                return out;
            }
            tail.push(&n.name);
            cur = n.parent;
        }
        let root_name = &*self.node(self.root).name;
        let sep = if root_name.contains('\\') || root_name.ends_with(':') {
            '\\'
        } else {
            std::path::MAIN_SEPARATOR
        };
        let mut out = String::new();
        for part in tail.iter().rev() {
            if !out.is_empty() && !out.ends_with(['\\', '/']) {
                out.push(sep);
            }
            out.push_str(part);
        }
        out
    }

    /// Resolve a path (absolute, or relative to the root) to a node.
    /// Case does not have to match, like NTFS under Win32, but an exact match wins.
    pub fn find(&self, path: &str) -> Option<u32> {
        let root = self.node(self.root);
        let below_root = strip_path_prefix(path, &root.name).unwrap_or(path);
        self.descend(self.root, below_root).or_else(|| {
            // Folders scanned together carry their own full paths.
            (0..self.nodes.len() as u32).find_map(|i| {
                let start = self.node(i).path_override.as_deref()?;
                self.descend(i, strip_path_prefix(path, start)?)
            })
        })
    }

    fn descend(&self, from: u32, path: &str) -> Option<u32> {
        let mut cur = from;
        for part in path
            .split(['\\', '/'])
            .filter(|p| !p.is_empty() && *p != ".")
        {
            cur = self
                .children(cur)
                .find(|&c| &*self.node(c).name == part)
                .or_else(|| {
                    let lower = part.to_lowercase();
                    self.children(cur)
                        .find(|&c| self.node(c).name.to_lowercase() == lower)
                })?;
        }
        Some(cur)
    }

    /// Nodes of the subtree rooted at `idx` in pre-order (parents before children).
    pub fn preorder(&self, idx: u32) -> Vec<u32> {
        let mut out = Vec::new();
        let mut stack = vec![idx];
        while let Some(n) = stack.pop() {
            out.push(n);
            // Push children in reverse so they are visited in sibling order.
            let mut kids: Vec<u32> = self.children(n).collect();
            kids.reverse();
            stack.extend(kids);
        }
        out
    }

    /// Roll file sizes and counts up into every directory.
    /// Directory `size`/`allocated` must hold only their *own* contribution beforehand
    /// (walkers and the MFT builder leave them at zero).
    pub fn compute_totals(&mut self) {
        let order = self.preorder(self.root);
        for &idx in order.iter().rev() {
            let n = &mut self.nodes[idx as usize];
            if !n.is_dir {
                n.files = 1;
                n.dirs = 0;
            }
            let (size, alloc, files, dirs, is_dir, parent) =
                (n.size, n.allocated, n.files, n.dirs, n.is_dir, n.parent);
            if parent != NONE && idx != self.root {
                let p = &mut self.nodes[parent as usize];
                p.size += size;
                p.allocated += alloc;
                p.files += files;
                p.dirs += dirs + is_dir as u64;
            }
        }
    }

    /// Set new on-disk sizes for files and adjust the totals of the folders above them.
    pub fn set_allocated(&mut self, updates: &[(u32, u64)]) {
        // Folder totals are adjusted once per folder, not once per file.
        let mut folders: HashMap<u32, i64> = HashMap::new();
        for &(idx, allocated) in updates {
            let Some(node) = self.nodes.get_mut(idx as usize).filter(|n| !n.is_dir) else {
                continue;
            };
            let old = std::mem::replace(&mut node.allocated, allocated);
            if node.parent != NONE && !node.is_removed() {
                *folders.entry(node.parent).or_default() += allocated as i64 - old as i64;
            }
        }
        for (mut folder, change) in folders {
            while folder != NONE {
                let node = &mut self.nodes[folder as usize];
                node.allocated = node.allocated.saturating_add_signed(change);
                if node.is_removed() {
                    break;
                }
                folder = node.parent;
            }
        }
    }

    /// Take deleted entries out of the totals of the folders above them. They stay in the tree,
    /// marked, with the sizes they had. Returns what each folder above lost, as (size,
    /// allocated). Entries that are gone already are skipped.
    pub fn remove(&mut self, entries: &[u32]) -> HashMap<u32, (u64, u64)> {
        let mut lost: HashMap<u32, (u64, u64)> = HashMap::new();
        for &entry in entries {
            if entry == self.root || entry as usize >= self.nodes.len() || self.is_gone(entry) {
                continue;
            }
            let node = &mut self.nodes[entry as usize];
            node.attributes |= REMOVED;
            let (size, allocated, files) = (node.size, node.allocated, node.files);
            let dirs = node.dirs + u64::from(node.is_dir);
            let mut folder = node.parent;
            while folder != NONE {
                let node = &mut self.nodes[folder as usize];
                node.size = node.size.saturating_sub(size);
                node.allocated = node.allocated.saturating_sub(allocated);
                node.files = node.files.saturating_sub(files);
                node.dirs = node.dirs.saturating_sub(dirs);
                let total = lost.entry(folder).or_default();
                total.0 += size;
                total.1 += allocated;
                folder = node.parent;
            }
        }
        lost
    }

    /// Whether `idx` or a folder around it was removed.
    fn is_gone(&self, mut idx: u32) -> bool {
        while let Some(node) = self.nodes.get(idx as usize) {
            if node.is_removed() {
                return true;
            }
            idx = node.parent;
        }
        false
    }

    /// Restrict the tree to the subtree at `idx`, re-rooting it. The new root keeps its full
    /// path as its name.
    pub fn subtree(&self, idx: u32) -> Tree {
        let order = self.preorder(idx);
        let mut remap: HashMap<u32, u32> = HashMap::with_capacity(order.len());
        let mut out = Tree {
            nodes: Vec::with_capacity(order.len()),
            root: 0,
        };
        for (new, &old) in order.iter().enumerate() {
            remap.insert(old, new as u32);
            let mut n = self.nodes[old as usize].clone();
            n.first_child = NONE;
            n.next_sibling = NONE;
            out.nodes.push(n);
        }
        out.nodes[0].name = self.path(idx).into();
        out.nodes[0].parent = NONE;
        for &old in order.iter().skip(1).rev() {
            let parent = remap[&self.nodes[old as usize].parent];
            out.link(parent, remap[&old]);
        }
        out
    }

    /// The `n` largest files in the subtree at `idx`.
    pub fn top_files(&self, idx: u32, n: usize) -> Vec<u32> {
        self.top_by(idx, n, |node| !node.is_dir)
    }

    /// The `n` largest directories below `idx`.
    pub fn top_dirs(&self, idx: u32, n: usize) -> Vec<u32> {
        self.top_by(idx, n, |node| node.is_dir)
            .into_iter()
            .filter(|&i| i != idx)
            .collect()
    }

    fn top_by(&self, idx: u32, n: usize, pred: impl Fn(&Node) -> bool) -> Vec<u32> {
        let mut hits: Vec<u32> = self
            .preorder(idx)
            .into_iter()
            .filter(|&i| pred(self.node(i)))
            .collect();
        let n = n.min(hits.len());
        if n == 0 {
            return Vec::new();
        }
        hits.select_nth_unstable_by(n - 1, |&a, &b| self.rank_desc(a, b));
        hits.truncate(n);
        hits.sort_unstable_by(|&a, &b| self.rank_desc(a, b));
        hits
    }

    fn rank_desc(&self, a: u32, b: u32) -> std::cmp::Ordering {
        let (na, nb) = (self.node(a), self.node(b));
        nb.size
            .cmp(&na.size)
            .then_with(|| na.name.cmp(&nb.name))
            .then_with(|| a.cmp(&b))
    }
}

/// Combine several scanned trees under a synthetic root for multi-folder scans. Each part is
/// `(full_root_path, tree)`; its scanned root becomes a top-level child displaying the full
/// path and carrying that path as [`Node::path_override`] so node paths stay correct.
pub fn merge_trees(label: &str, parts: Vec<(String, Tree)>) -> Tree {
    let mut out = Tree::with_root(label);
    let mut total_size = 0u64;
    let mut total_alloc = 0u64;
    let mut total_files = 0u64;
    let mut total_dirs = 0u64;
    for (full_path, tree) in parts {
        let root = tree.root;
        let nr = tree.node(root);
        total_size += nr.size;
        total_alloc += nr.allocated;
        total_files += nr.files;
        total_dirs += nr.dirs + u64::from(nr.is_dir);
        let order = tree.preorder(root);
        let mut remap: HashMap<u32, u32> = HashMap::with_capacity(order.len());
        for old in order {
            let mut node = tree.node(old).clone();
            node.first_child = NONE;
            node.next_sibling = NONE;
            node.parent = NONE;
            let parent_new = if old == root {
                node.name = full_path.clone().into_boxed_str();
                node.path_override = Some(full_path.clone().into_boxed_str());
                out.root
            } else {
                let old_parent = tree.node(old).parent;
                *remap.get(&old_parent).expect("parent mapped before child")
            };
            let new_idx = out.push(parent_new, node);
            remap.insert(old, new_idx);
        }
    }
    {
        let r = out.node_mut(out.root);
        r.size = total_size;
        r.allocated = total_alloc;
        r.files = total_files;
        r.dirs = total_dirs;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Tree {
        let mut t = Tree::with_root("/");
        let a = t.push(0, Node::new("a", true));
        let mut f1 = Node::new("one.txt", false);
        f1.size = 100;
        f1.allocated = 4096;
        t.push(a, f1);
        let mut f2 = Node::new("two.bin", false);
        f2.size = 300;
        f2.allocated = 4096;
        t.push(0, f2);
        let mut d = Node::new("empty", true);
        d.attributes = 0x10;
        t.push(0, d);
        t.compute_totals();
        t
    }

    #[test]
    fn totals_paths_and_find() {
        let t = sample();
        let root = t.node(0);
        assert_eq!(
            (root.size, root.allocated, root.files, root.dirs),
            (400, 8192, 2, 2)
        );
        let a = t.find("/a").unwrap();
        let one = t.find("a/one.txt").unwrap();
        let sep = std::path::MAIN_SEPARATOR;
        assert_eq!(t.path(a), "/a");
        assert_eq!(t.path(one), format!("/a{sep}one.txt"));
        assert!(t.find("/A/ONE.TXT").is_some(), "find is case-insensitive");
        assert_eq!(t.preorder(0).len(), 5);

        let mut w = Tree::with_root("C:\\");
        let d = w.push(0, Node::new("Users", true));
        w.push(d, Node::new("readme.txt", false));
        let f = w.find("C:\\Users\\readme.txt").unwrap_or(d);
        assert_eq!(w.path(f), "C:\\Users\\readme.txt");

        // Merged multi-folder trees use path_override; either slash direction resolves.
        let mut m = Tree::with_root("Multiple folders");
        let mut anchor = Node::new("Proj", true);
        anchor.path_override = Some("C:\\data\\Proj".into());
        let a = m.push(0, anchor);
        let alpha = m.push(a, Node::new("Alpha", true));
        let file = m.push(alpha, Node::new("a.txt", false));
        assert_eq!(m.path(file), "C:\\data\\Proj\\Alpha\\a.txt");
        assert_eq!(m.find("C:\\data\\Proj/Alpha/a.txt"), Some(file));
        assert_eq!(m.find("c:/data/proj/alpha/a.txt"), Some(file));
    }

    #[test]
    fn find_prefers_exact_case_and_needs_whole_folder_names() {
        let mut t = Tree::with_root("/data");
        let lower = t.push(0, Node::new("readme", false));
        let upper = t.push(0, Node::new("README", false));
        assert_eq!(t.find("/data/README"), Some(upper));
        assert_eq!(t.find("/data/readme"), Some(lower));
        assert!(t.find("/DATA/ReadMe").is_some());
        assert_eq!(t.find("/data"), Some(0));
        assert_eq!(t.find("/datareadme"), None);
    }

    #[test]
    fn new_allocations_reach_every_parent() {
        let mut t = sample();
        let one = t.find("/a/one.txt").unwrap();
        let two = t.find("/two.bin").unwrap();
        t.set_allocated(&[(one, 0), (two, 8192), (999, 5), (0, 5)]);
        let a = t.find("/a").unwrap();
        assert_eq!(t.node(a).allocated, 0);
        assert_eq!(t.node(0).allocated, 8192);
        assert_eq!(t.node(0).size, 400);
    }

    #[test]
    fn sorted_children_orders_by_size_then_name() {
        let t = sample();
        let kids = t.sorted_children(0);
        let names: Vec<&str> = kids.iter().map(|&i| t.node(i).name.as_ref()).collect();
        assert_eq!(names, ["two.bin", "a", "empty"]);
    }

    #[test]
    fn subtree_reroots_and_keeps_path_name() {
        let t = sample();
        let a = t.find("/a").unwrap();
        let sub = t.subtree(a);
        assert_eq!(sub.node(0).name.as_ref(), "/a");
        assert_eq!(sub.node(0).size, 100);
        assert_eq!(sub.node(0).files, 1);
        assert!(sub.find("/a/one.txt").is_some());
        assert_eq!(sub.preorder(0).len(), 2);
    }

    #[test]
    fn top_files_and_dirs() {
        let t = sample();
        let files = t.top_files(0, 5);
        let names: Vec<&str> = files.iter().map(|&i| t.node(i).name.as_ref()).collect();
        assert_eq!(names, ["two.bin", "one.txt"]);
        let dirs = t.top_dirs(0, 5);
        let names: Vec<&str> = dirs.iter().map(|&i| t.node(i).name.as_ref()).collect();
        assert_eq!(names, ["a", "empty"]);
        assert_eq!(t.top_files(0, 1).len(), 1);
    }

    #[test]
    fn extension_and_filetime_helpers() {
        let mut f = Node::new("archive.TAR.GZ", false);
        assert_eq!(f.extension().as_deref(), Some("gz"));
        f.name = ".gitignore".into();
        assert_eq!(f.extension(), None);
        let mut d = Node::new("folder.txt", true);
        assert_eq!(d.extension(), None);
        d.is_dir = false;
        d.name = "x".into();
        assert_eq!(d.extension(), None);
        assert_eq!(unix_to_filetime(0, 0), FILETIME_UNIX_EPOCH);
        let n = Node::new("x", false);
        assert_eq!(n.modified_unix(), None);
    }

    #[test]
    fn removed_entries_leave_the_totals_once() {
        let mut t = Tree::with_root("/r");
        let a = t.push(0, Node::new("a", true));
        let b = t.push(a, Node::new("b", true));
        let mut file = |parent, name: &str, size| {
            let mut n = Node::new(name, false);
            (n.size, n.allocated) = (size, size * 2);
            t.push(parent, n)
        };
        let one = file(b, "one.txt", 10);
        let two = file(b, "two.txt", 5);
        file(0, "top.txt", 1);
        t.compute_totals();
        assert_eq!(
            (t.node(0).size, t.node(0).files, t.node(0).dirs),
            (16, 3, 2)
        );

        let lost = t.remove(&[one, one, 999, 0]);
        assert_eq!(lost[&a], (10, 20));
        assert_eq!((t.node(b).size, t.node(b).files), (5, 1));
        assert_eq!((t.node(0).size, t.node(0).allocated), (6, 12));
        assert_eq!(t.node(one).size, 10);
        assert_eq!(t.extensions(0)[0].size, 6);
        // A folder that lost something already, and what is still in it afterwards.
        assert_eq!(t.remove(&[a, two])[&0], (5, 10));
        assert_eq!((t.node(0).size, t.node(0).files, t.node(0).dirs), (1, 1, 0));
        t.set_allocated(&[(two, 0), (one, 0)]);
        assert_eq!(t.node(0).allocated, 2);
    }
}
