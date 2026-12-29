//! Queries over a finished [`Tree`]: paged/sorted children, ancestors, extensions, search.

use std::cmp::Ordering;
use std::collections::HashMap;

use crate::progress::CancelToken;
use crate::tree::Tree;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortKey {
    #[default]
    Size,
    Allocated,
    Name,
    Modified,
    Items,
    Files,
    Folders,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NodeFilter {
    #[default]
    All,
    Dirs,
    Files,
}

#[derive(Debug, Clone, Copy)]
pub struct ChildrenQuery {
    pub parent: u32,
    pub sort: SortKey,
    /// True = largest / Z→A / newest first.
    pub descending: bool,
    pub filter: NodeFilter,
    pub offset: usize,
    pub limit: usize,
}

impl Default for ChildrenQuery {
    fn default() -> Self {
        ChildrenQuery {
            parent: 0,
            sort: SortKey::Size,
            descending: true,
            filter: NodeFilter::All,
            offset: 0,
            limit: usize::MAX,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ChildrenPage {
    /// Number of children matching the filter (before offset/limit).
    pub total: usize,
    pub nodes: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionStat {
    pub extension: String,
    pub size: u64,
    pub allocated: u64,
    pub files: u64,
}

#[derive(Debug, Clone)]
pub struct SearchOptions {
    /// Maximum hits returned (after sorting by size, largest first).
    pub limit: usize,
    /// Maximum hits kept while scanning; further matches are still counted.
    pub match_cap: usize,
    pub cancel: Option<CancelToken>,
}

impl Default for SearchOptions {
    fn default() -> Self {
        SearchOptions {
            limit: 300,
            match_cap: 20_000,
            cancel: None,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct SearchResults {
    /// Hits sorted by size descending, truncated to `limit`.
    pub hits: Vec<u32>,
    /// Number of nodes whose name matched (exact unless cancelled early).
    pub matches: u64,
    /// Number of nodes whose name was examined.
    pub examined: u64,
    pub truncated: bool,
    pub cancelled: bool,
}

impl Tree {
    /// Children in the requested order/filter, without pagination.
    pub fn children_sorted_by(
        &self,
        parent: u32,
        sort: SortKey,
        descending: bool,
        filter: NodeFilter,
    ) -> Vec<u32> {
        let mut kids: Vec<u32> = self
            .children(parent)
            .filter(|&i| match filter {
                NodeFilter::All => true,
                NodeFilter::Dirs => self.node(i).is_dir,
                NodeFilter::Files => !self.node(i).is_dir,
            })
            .collect();
        kids.sort_unstable_by(|&a, &b| {
            let ord = self.compare_nodes(a, b, sort);
            let ord = if descending { ord.reverse() } else { ord };
            ord.then_with(|| self.node(a).name.cmp(&self.node(b).name))
                .then_with(|| a.cmp(&b))
        });
        kids
    }

    /// One page of children for the tree/table UI (lazy, one level at a time).
    pub fn children_page(&self, q: &ChildrenQuery) -> ChildrenPage {
        let all = self.children_sorted_by(q.parent, q.sort, q.descending, q.filter);
        let total = all.len();
        let nodes = all.into_iter().skip(q.offset).take(q.limit).collect();
        ChildrenPage { total, nodes }
    }

    fn compare_nodes(&self, a: u32, b: u32, sort: SortKey) -> Ordering {
        let (na, nb) = (self.node(a), self.node(b));
        match sort {
            SortKey::Size => na.size.cmp(&nb.size),
            SortKey::Allocated => na.allocated.cmp(&nb.allocated),
            SortKey::Name => na.name.cmp(&nb.name),
            SortKey::Modified => na.modified.cmp(&nb.modified),
            SortKey::Items => {
                let ia = na.files + na.dirs + u64::from(na.is_dir);
                let ib = nb.files + nb.dirs + u64::from(nb.is_dir);
                ia.cmp(&ib)
            }
            SortKey::Files => na.files.cmp(&nb.files),
            SortKey::Folders => na.dirs.cmp(&nb.dirs),
        }
    }

    /// Ancestors of `idx` from the root down to (but excluding) `idx`.
    pub fn ancestors(&self, idx: u32) -> Vec<u32> {
        let mut out = Vec::new();
        let mut cur = self.node(idx).parent;
        while cur != crate::tree::NONE {
            out.push(cur);
            if cur == self.root {
                break;
            }
            cur = self.node(cur).parent;
        }
        out.reverse();
        out
    }

    /// The chain from the root to `idx`, inclusive.
    pub fn path_nodes(&self, idx: u32) -> Vec<u32> {
        let mut out = self.ancestors(idx);
        out.push(idx);
        out
    }

    /// Per-extension totals for the subtree at `idx`, largest logical size first.
    pub fn extensions(&self, idx: u32) -> Vec<ExtensionStat> {
        let mut map: HashMap<String, ExtensionStat> = HashMap::new();
        let mut stack = vec![idx];
        while let Some(i) = stack.pop() {
            let node = self.node(i);
            if node.is_dir {
                stack.extend(self.children(i).filter(|&c| !self.node(c).is_removed()));
                continue;
            }
            let ext = node.extension().unwrap_or_default();
            let stat = map.entry(ext.clone()).or_insert_with(|| ExtensionStat {
                extension: ext,
                size: 0,
                allocated: 0,
                files: 0,
            });
            stat.size += node.size;
            stat.allocated += node.allocated;
            stat.files += 1;
        }
        let mut stats: Vec<ExtensionStat> = map.into_values().collect();
        stats.sort_unstable_by(|a, b| {
            b.size
                .cmp(&a.size)
                .then_with(|| b.allocated.cmp(&a.allocated))
                .then_with(|| a.extension.cmp(&b.extension))
        });
        stats
    }

    /// Case-insensitive substring search over names in the subtree at `root`.
    /// Exhaustive unless cancelled; hits are sorted by size (largest first).
    pub fn search(&self, root: u32, query: &str, opts: &SearchOptions) -> SearchResults {
        let mut out = SearchResults::default();
        if query.is_empty() {
            return out;
        }
        let ascii = query.is_ascii();
        let needle_lower = if ascii {
            None
        } else {
            Some(query.to_lowercase())
        };
        let limit = opts.limit.max(0);
        let match_cap = opts.match_cap.max(1);
        // Iterative DFS over the subtree in pre-order.
        let mut stack = vec![root];
        while let Some(n) = stack.pop() {
            if let Some(cancel) = &opts.cancel
                && cancel.is_cancelled()
            {
                out.cancelled = true;
                break;
            }
            out.examined += 1;
            let name = &self.node(n).name;
            let matched = if ascii {
                contains_ascii_ignore_case(name.as_bytes(), query.as_bytes())
            } else {
                name.to_lowercase()
                    .contains(needle_lower.as_deref().unwrap_or(""))
            };
            if matched {
                out.matches += 1;
                if out.hits.len() < match_cap {
                    out.hits.push(n);
                }
            }
            let mut kids: Vec<u32> = self.children(n).collect();
            kids.reverse();
            stack.extend(kids);
        }
        // Largest first, deterministic ties.
        out.hits.sort_unstable_by(|&a, &b| self.rank_key_desc(a, b));
        if out.hits.len() > limit {
            out.hits.truncate(limit);
        }
        out.truncated = (out.matches as usize) > out.hits.len();
        out
    }

    fn rank_key_desc(&self, a: u32, b: u32) -> Ordering {
        let (na, nb) = (self.node(a), self.node(b));
        nb.size
            .cmp(&na.size)
            .then_with(|| na.name.cmp(&nb.name))
            .then_with(|| a.cmp(&b))
    }
}

/// ASCII case-insensitive substring test (no allocation).
fn contains_ascii_ignore_case(hay: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    if needle.len() > hay.len() {
        return false;
    }
    hay.windows(needle.len())
        .any(|w| w.iter().zip(needle).all(|(a, b)| a.eq_ignore_ascii_case(b)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::Node;

    fn sample() -> Tree {
        let mut t = Tree::with_root("/");
        let a = t.push(0, Node::new("Alpha", true));
        let b = t.push(0, Node::new("beta", true));
        let mut f1 = Node::new("one.TXT", false);
        f1.size = 100;
        f1.allocated = 4096;
        f1.modified = 30;
        t.push(a, f1);
        let mut f2 = Node::new("two.txt", false);
        f2.size = 500;
        f2.allocated = 4096;
        f2.modified = 10;
        t.push(a, f2);
        let mut f3 = Node::new("three.log", false);
        f3.size = 300;
        f3.allocated = 4096;
        f3.modified = 20;
        t.push(b, f3);
        t.compute_totals();
        t
    }

    #[test]
    fn children_sort_filter_and_page() {
        let t = sample();
        let a = t.find("/Alpha").unwrap();
        let page = t.children_page(&ChildrenQuery {
            parent: a,
            sort: SortKey::Size,
            descending: true,
            filter: NodeFilter::All,
            offset: 0,
            limit: 1,
        });
        assert_eq!(page.total, 2);
        assert_eq!(page.nodes.len(), 1);
        assert_eq!(t.node(page.nodes[0]).name.as_ref(), "two.txt");

        let names = |q: &ChildrenQuery| -> Vec<String> {
            t.children_page(q)
                .nodes
                .iter()
                .map(|&i| t.node(i).name.to_string())
                .collect()
        };
        assert_eq!(
            names(&ChildrenQuery {
                parent: a,
                sort: SortKey::Size,
                descending: false,
                filter: NodeFilter::All,
                offset: 0,
                limit: 10
            }),
            ["one.TXT", "two.txt"]
        );
        assert_eq!(
            names(&ChildrenQuery {
                parent: 0,
                sort: SortKey::Name,
                descending: false,
                filter: NodeFilter::Dirs,
                offset: 0,
                limit: 10
            }),
            ["Alpha", "beta"]
        );
        assert_eq!(
            names(&ChildrenQuery {
                parent: 0,
                sort: SortKey::Modified,
                descending: false,
                filter: NodeFilter::All,
                offset: 0,
                limit: 10
            }),
            ["Alpha", "beta"]
        );
    }

    #[test]
    fn ancestors_and_path_nodes() {
        let t = sample();
        let f = t.find("/Alpha/two.txt").unwrap();
        let a = t.find("/Alpha").unwrap();
        assert_eq!(t.ancestors(f), vec![0, a]);
        assert_eq!(t.path_nodes(f), vec![0, a, f]);
        assert_eq!(t.ancestors(0), Vec::<u32>::new());
    }

    #[test]
    fn extensions_aggregate_by_lowercase_name() {
        let t = sample();
        let a = t.find("/Alpha").unwrap();
        let stats = t.extensions(a);
        assert_eq!(stats.len(), 1);
        assert_eq!(stats[0].extension, "txt");
        assert_eq!(stats[0].files, 2);
        assert_eq!(stats[0].size, 600);
        let all = t.extensions(0);
        let exts: Vec<&str> = all.iter().map(|s| s.extension.as_str()).collect();
        assert_eq!(exts, ["txt", "log"]);
    }

    #[test]
    fn search_matches_case_insensitively_and_sorts_by_size() {
        let t = sample();
        let res = t.search(0, "TXT", &SearchOptions::default());
        assert_eq!(res.matches, 2);
        assert_eq!(res.hits.len(), 2);
        assert_eq!(t.node(res.hits[0]).name.as_ref(), "two.txt");
        assert!(res.examined >= 6);

        let res = t.search(
            0,
            "a",
            &SearchOptions {
                limit: 1,
                ..Default::default()
            },
        );
        // Alpha and beta (ASCII case-insensitive), largest size first.
        assert_eq!(res.matches, 2);
        assert_eq!(res.hits.len(), 1);
        assert!(res.truncated);
        assert_eq!(t.node(res.hits[0]).name.as_ref(), "Alpha");

        let empty = t.search(0, "", &SearchOptions::default());
        assert_eq!(empty.examined, 0);
        assert!(empty.hits.is_empty());
    }

    #[test]
    fn search_respects_cancel_and_unicode() {
        let t = sample();
        let cancel = CancelToken::new();
        cancel.cancel();
        let res = t.search(
            0,
            "txt",
            &SearchOptions {
                cancel: Some(cancel),
                ..Default::default()
            },
        );
        assert!(res.cancelled);
        assert_eq!(res.matches, 0);

        let mut u = Tree::with_root("/");
        let mut f = Node::new("Übersicht.txt", false);
        f.size = 5;
        u.push(0, f);
        u.compute_totals();
        let res = u.search(0, "über", &SearchOptions::default());
        assert_eq!(res.matches, 1);
        assert_eq!(res.hits.len(), 1);
    }
}
