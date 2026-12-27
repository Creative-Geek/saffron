//! "What is using the space?" report for `saffron-cli report`, as text or JSON.

use std::cell::OnceCell;
use std::fmt::Write as _;

use saffron_engine::disk::DiskInfo;
use saffron_engine::{NONE, Scan, SearchOptions, Tree};
use serde_json::{Value, json};

use crate::{fmt_bytes, fmt_count};

/// Folder names that usually hold data a tool can create again, or that people clear out.
const RECURRING: [&str; 20] = [
    "node_modules",
    "target",
    "__pycache__",
    ".venv",
    "venv",
    "site-packages",
    ".cache",
    "Cache",
    "Caches",
    ".npm",
    ".gradle",
    ".m2",
    "DerivedData",
    "Downloads",
    "Temp",
    "tmp",
    ".Trash",
    "$Recycle.Bin",
    "Windows.old",
    "WinSxS",
];

/// Most `--search` matches listed.
const SEARCH_HITS: usize = 50;

/// Unreadable and skipped paths listed in the text report; JSON carries all that were kept.
const TEXT_PATHS: usize = 8;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum By {
    Allocated,
    Size,
}

pub struct Options {
    pub by: By,
    pub depth: usize,
    pub per_folder: usize,
    pub min_size: Option<u64>,
    pub top_files: usize,
    pub types: usize,
    pub search: Option<String>,
}

pub struct Report<'a> {
    pub scan: &'a Scan,
    /// Folder the report describes: the scan root or a `--path` below it.
    pub focus: u32,
    pub opts: Options,
    /// Disk holding the scanned folder; absent for snapshots and MFT files.
    pub disk: Option<DiskInfo>,
    /// The scan covers a whole disk, so used space can be compared with what was found.
    pub whole_disk: bool,
    /// The command-line target, for the follow-up hint.
    pub target: String,
    /// Latest file modification time (FILETIME) at or below each node, filled on first use.
    pub newest: OnceCell<Vec<u64>>,
}

struct Item {
    node: u32,
    /// Path relative to the parent item; several names when single-child folders are joined.
    name: String,
    children: Vec<Item>,
    /// Children too small to list: (entries, logical bytes, bytes on disk).
    omitted: (u64, u64, u64),
}

struct Recurring {
    name: &'static str,
    places: u64,
    size: u64,
    allocated: u64,
    largest: u32,
}

impl Report<'_> {
    fn tree(&self) -> &Tree {
        &self.scan.tree
    }

    fn weight(&self, id: u32) -> u64 {
        let n = self.tree().node(id);
        match self.opts.by {
            By::Allocated => n.allocated,
            By::Size => n.size,
        }
    }

    fn pick(&self, size: u64, allocated: u64) -> u64 {
        match self.opts.by {
            By::Allocated => allocated,
            By::Size => size,
        }
    }

    /// Unix time of the most recently modified file at or below `id`.
    fn newest(&self, id: u32) -> Option<f64> {
        let newest = self.newest.get_or_init(|| {
            let tree = self.tree();
            let mut newest = vec![0u64; tree.len()];
            for i in tree.preorder(tree.root).into_iter().rev() {
                let n = tree.node(i);
                if !n.is_dir {
                    newest[i as usize] = n.modified;
                }
                if n.parent != NONE {
                    let p = n.parent as usize;
                    newest[p] = newest[p].max(newest[i as usize]);
                }
            }
            newest
        });
        let mut node = self.tree().node(id).clone();
        node.modified = newest[id as usize];
        (node.modified != 0).then(|| node.modified_unix()).flatten()
    }

    /// Search hits ranked like the rest of the report, honouring an explicit `--min-size`.
    fn search(&self, query: &str) -> (u64, Vec<u32>) {
        let options = SearchOptions {
            limit: usize::MAX,
            ..Default::default()
        };
        let res = self.tree().search(self.focus, query, &options);
        let min = self.opts.min_size.unwrap_or(0);
        let mut hits = res.hits;
        hits.retain(|&i| self.weight(i) >= min);
        hits.sort_by_key(|&i| std::cmp::Reverse(self.weight(i)));
        hits.truncate(SEARCH_HITS);
        (res.matches, hits)
    }

    fn threshold(&self) -> u64 {
        self.opts
            .min_size
            .unwrap_or_else(|| (self.weight(self.focus) / 100).max(1))
    }

    fn sorted_children(&self, id: u32) -> Vec<u32> {
        let mut kids: Vec<u32> = self.tree().children(id).collect();
        kids.sort_unstable_by(|&a, &b| {
            self.weight(b)
                .cmp(&self.weight(a))
                .then_with(|| self.tree().node(a).name.cmp(&self.tree().node(b).name))
        });
        kids
    }

    fn breakdown(&self, id: u32, name: String, depth: usize) -> Item {
        let tree = self.tree();
        let mut node = id;
        let mut name = name;
        // `a/b/c` on one line while a folder is little more than its one big subfolder.
        while node != self.focus {
            let Some(&big) = self.sorted_children(node).first() else {
                break;
            };
            let rest = self.weight(node).saturating_sub(self.weight(big));
            if !tree.node(big).is_dir || rest >= self.threshold() || rest > self.weight(node) / 20 {
                break;
            }
            name.push('/');
            name.push_str(&tree.node(big).name);
            node = big;
        }
        let mut item = Item {
            node,
            name,
            children: Vec::new(),
            omitted: (0, 0, 0),
        };
        if !tree.node(node).is_dir || depth >= self.opts.depth {
            return item;
        }
        for child in self.sorted_children(node) {
            if self.weight(child) >= self.threshold() && item.children.len() < self.opts.per_folder
            {
                let name = tree.node(child).name.to_string();
                item.children.push(self.breakdown(child, name, depth + 1));
            } else {
                let n = tree.node(child);
                item.omitted.0 += 1;
                item.omitted.1 += n.size;
                item.omitted.2 += n.allocated;
            }
        }
        item
    }

    fn largest_files(&self) -> Vec<u32> {
        let tree = self.tree();
        let mut files: Vec<u32> = tree
            .preorder(self.focus)
            .into_iter()
            .filter(|&i| !tree.node(i).is_dir)
            .collect();
        let n = self.opts.top_files.min(files.len());
        if n == 0 {
            return Vec::new();
        }
        let order = |a: &u32, b: &u32| self.weight(*b).cmp(&self.weight(*a)).then(a.cmp(b));
        files.select_nth_unstable_by(n - 1, order);
        files.truncate(n);
        files.sort_unstable_by(order);
        files
    }

    /// Totals per well-known folder name. A folder inside another of the same name is already
    /// part of the outer one; different names can still overlap each other.
    fn recurring(&self) -> Vec<Recurring> {
        let tree = self.tree();
        let mut found: Vec<Recurring> = RECURRING
            .iter()
            .map(|&name| Recurring {
                name,
                places: 0,
                size: 0,
                allocated: 0,
                largest: NONE,
            })
            .collect();
        let mut stack = vec![(self.focus, 0u32)];
        while let Some((id, mut inside)) = stack.pop() {
            let n = tree.node(id);
            if let Some(k) = RECURRING
                .iter()
                .position(|name| name.eq_ignore_ascii_case(&n.name))
                && inside & (1 << k) == 0
            {
                inside |= 1 << k;
                let r = &mut found[k];
                r.places += 1;
                r.size += n.size;
                r.allocated += n.allocated;
                if r.largest == NONE || self.weight(id) > self.weight(r.largest) {
                    r.largest = id;
                }
            }
            stack.extend(
                tree.children(id)
                    .filter(|&c| tree.node(c).is_dir)
                    .map(|c| (c, inside)),
            );
        }
        found.retain(|r| r.places > 0 && self.pick(r.size, r.allocated) >= self.threshold());
        found.sort_by_key(|r| std::cmp::Reverse(self.pick(r.size, r.allocated)));
        found
    }

    fn file_types(&self) -> Vec<saffron_engine::ExtensionStat> {
        let mut types = self.tree().extensions(self.focus);
        types.sort_by_key(|e| std::cmp::Reverse(self.pick(e.size, e.allocated)));
        types.truncate(self.opts.types);
        types
    }

    /// Used space on the disk that the scan did not find.
    fn unaccounted(&self) -> Option<u64> {
        let disk = self.disk?;
        if !self.whole_disk || self.focus != self.tree().root {
            return None;
        }
        let gap = disk
            .used()
            .saturating_sub(self.tree().node(self.focus).allocated);
        (gap > 1 << 30 && gap > disk.used() / 20).then_some(gap)
    }

    fn method(&self) -> &'static str {
        match self.scan.method.as_str() {
            "mft" => "NTFS master file table",
            "mft-file" => "MFT dump or NTFS image",
            "csv" => "saved snapshot",
            _ => "directory walk",
        }
    }

    fn notes(&self) -> Vec<String> {
        let mut notes = Vec::new();
        if self.scan.errors > 0 {
            let admin = if cfg!(windows) {
                "from an Administrator terminal"
            } else {
                "with sudo"
            };
            notes.push(format!(
                "{} could not be read, so that size is missing from every total. Running {admin} may include it.",
                counted(self.scan.errors, "item", "items")
            ));
        }
        if self.scan.method.as_str() == "csv" {
            notes.push(
                "Read from a saved snapshot: it shows the disk as it was when saved. It does not keep disk capacity, or what that scan skipped or could not read; see the live report for those."
                    .into(),
            );
        }
        if cfg!(windows) && self.whole_disk && self.scan.method.as_str() == "walk" {
            notes.push(
                "Scanned folder by folder. From an Administrator terminal a whole NTFS drive is read from its file table: faster, and it includes protected folders."
                    .into(),
            );
        }
        if !self.scan.skipped_mounts.is_empty() {
            notes.push(
                "Other filesystems mounted below this folder are not included (scan them on their own, or pass --no-one-fs)."
                    .into(),
            );
        }
        if let Some(gap) = self.unaccounted() {
            notes.push(format!(
                "{} of the used space on this disk was not found by the scan (unreadable folders, filesystem bookkeeping, snapshots, or deleted files still held open).",
                fmt_bytes(gap)
            ));
        }
        if self.scan.cancelled {
            notes.push("The scan was cancelled; totals are partial.".into());
        }
        notes
    }

    pub fn text(&self) -> String {
        let tree = self.tree();
        let focus = tree.node(self.focus);
        let total = self.weight(self.focus);
        let pct = |w: u64| {
            if total == 0 {
                0.0
            } else {
                w as f64 * 100.0 / total as f64
            }
        };
        let mut out = String::new();
        let o = &mut out;
        let _ = writeln!(o, "Saffron disk report: {}", tree.path(self.focus));
        if let Some(d) = self.disk {
            let _ = writeln!(
                o,
                "Disk:    {} total, {} used ({:.1}%), {} free",
                fmt_bytes(d.total),
                fmt_bytes(d.used()),
                d.used_pct(),
                fmt_bytes(d.free)
            );
        }
        let _ = writeln!(
            o,
            "Found:   {} on disk, {} logical, {} files, {} folders",
            fmt_bytes(focus.allocated),
            fmt_bytes(focus.size),
            fmt_count(focus.files),
            fmt_count(focus.dirs)
        );
        let _ = writeln!(
            o,
            "Method:  {}, {:.1} s",
            self.method(),
            self.scan.elapsed.as_secs_f64()
        );
        let _ = writeln!(
            o,
            "Sizes below are {}. 1 KB = 1024 bytes.",
            match self.opts.by {
                By::Allocated => "space used on disk",
                By::Size => "logical file sizes",
            }
        );

        let notes = self.notes();
        if !notes.is_empty() {
            let _ = writeln!(o, "\nNotes");
            for n in &notes {
                let _ = writeln!(o, "  - {n}");
            }
            for (label, paths) in [
                ("Unreadable", &self.scan.unreadable),
                ("Not included", &self.scan.skipped_mounts),
            ] {
                if paths.is_empty() {
                    continue;
                }
                let _ = writeln!(o, "  {label}:");
                for p in paths.iter().take(TEXT_PATHS) {
                    let _ = writeln!(o, "    {p}");
                }
                if paths.len() > TEXT_PATHS {
                    let _ = writeln!(o, "    ... more in --json output");
                }
            }
        }

        let _ = writeln!(
            o,
            "\nWhere the space is: entries of at least {}, {}, folders end with /\n       size  share  newest change",
            fmt_bytes(self.threshold()),
            counted(self.opts.depth as u64, "level", "levels")
        );
        let root = self.breakdown(self.focus, tree.path(self.focus), 0);
        self.write_item(o, &root, 0, &pct);

        let files = self.largest_files();
        if !files.is_empty() {
            let _ = writeln!(o, "\nLargest files (size, last modified, path)");
            for id in files {
                let _ = writeln!(
                    o,
                    "  {:>9}  {}  {}",
                    fmt_bytes(self.weight(id)),
                    date(tree.node(id).modified_unix()),
                    tree.path(id)
                );
            }
        }

        let recurring = self.recurring();
        if !recurring.is_empty() {
            let _ = writeln!(
                o,
                "\nCommon cache/build/download folders, summed by name (may overlap; a name alone does not make a folder safe to delete)"
            );
            for r in recurring {
                let _ = writeln!(
                    o,
                    "  {:>9}  {} in {} place{}, largest: {}",
                    fmt_bytes(self.pick(r.size, r.allocated)),
                    r.name,
                    fmt_count(r.places),
                    if r.places == 1 { "" } else { "s" },
                    tree.path(r.largest)
                );
            }
        }

        let types = self.file_types();
        if !types.is_empty() {
            let _ = writeln!(o, "\nFile types");
            for e in types {
                let ext = if e.extension.is_empty() {
                    "(no extension)".to_string()
                } else {
                    format!(".{}", e.extension)
                };
                let _ = writeln!(
                    o,
                    "  {:>9}  {:>5.1}%  {} files  {ext}",
                    fmt_bytes(self.pick(e.size, e.allocated)),
                    pct(self.pick(e.size, e.allocated)),
                    fmt_count(e.files)
                );
            }
        }

        if let Some(q) = &self.opts.search {
            let (matches, hits) = self.search(q);
            let _ = writeln!(
                o,
                "\nSearch {q:?}: {} matches, listing the {} largest (folders may contain one another)",
                fmt_count(matches),
                hits.len()
            );
            for id in hits {
                let _ = writeln!(
                    o,
                    "  {:>9}  {}{}",
                    fmt_bytes(self.weight(id)),
                    tree.path(id),
                    if tree.node(id).is_dir { "/" } else { "" }
                );
            }
        }

        let biggest = root
            .children
            .iter()
            .find(|c| tree.node(c.node).is_dir)
            .map(|c| c.node);
        if let Some(big) = biggest {
            let _ = writeln!(o, "\nLook inside a folder:");
            let _ = writeln!(
                o,
                "  saffron-cli report {} --path {}",
                quoted(&self.target),
                quoted(&tree.path(big))
            );
            if self.scan.elapsed.as_secs() >= 3 {
                let _ = writeln!(
                    o,
                    "  (add --save scan.csv to this run, then report scan.csv to skip rescanning)"
                );
            }
        }
        out
    }

    fn write_item(&self, o: &mut String, item: &Item, level: usize, pct: &dyn Fn(u64) -> f64) {
        let is_dir = self.tree().node(item.node).is_dir;
        let slash = if is_dir && !item.name.ends_with(['/', '\\']) {
            "/"
        } else {
            ""
        };
        let _ = writeln!(
            o,
            "  {:>9}  {:>5.1}%  {}  {}{}{slash}",
            fmt_bytes(self.weight(item.node)),
            pct(self.weight(item.node)),
            date(self.newest(item.node)),
            "  ".repeat(level),
            item.name
        );
        for child in &item.children {
            self.write_item(o, child, level + 1, pct);
        }
        let (count, size, allocated) = item.omitted;
        let weight = self.pick(size, allocated);
        // Under a folder with nothing listed, the line would only repeat the folder's size.
        if count > 0 && !item.children.is_empty() && weight >= self.threshold() {
            let _ = writeln!(
                o,
                "  {:>9}  {:>5.1}%  {:10}  {}({} in {}{slash})",
                fmt_bytes(weight),
                pct(weight),
                "",
                "  ".repeat(level + 1),
                counted(count, "smaller item", "smaller items"),
                // The last name is enough to tell which folder the line closes.
                item.name
                    .trim_end_matches(['/', '\\'])
                    .rsplit(['/', '\\'])
                    .next()
                    .unwrap_or_default()
            );
        }
    }

    fn entry_json(&self, id: u32) -> Value {
        let tree = self.tree();
        let n = tree.node(id);
        json!({
            "path": tree.path(id),
            "type": if n.is_dir { "folder" } else { "file" },
            "size": n.size,
            "allocated": n.allocated,
            "modified_unix": n.modified_unix().map(|t| t as i64),
        })
    }

    fn item_json(&self, item: &Item) -> Value {
        let n = self.tree().node(item.node);
        let mut v = self.entry_json(item.node);
        if n.is_dir {
            v["files"] = json!(n.files);
            v["folders"] = json!(n.dirs);
            v["newest_file_unix"] = json!(self.newest(item.node).map(|t| t as i64));
        }
        if !item.children.is_empty() {
            v["children"] = item.children.iter().map(|c| self.item_json(c)).collect();
        }
        let (count, size, allocated) = item.omitted;
        if count > 0 {
            v["omitted"] = json!({ "entries": count, "size": size, "allocated": allocated });
        }
        v
    }

    pub fn json(&self) -> String {
        let tree = self.tree();
        let focus = tree.node(self.focus);
        let root = self.breakdown(self.focus, tree.path(self.focus), 0);
        let mut v = json!({
            "schema": 1,
            "path": tree.path(self.focus),
            "method": self.scan.method.as_str(),
            "elapsed_ms": self.scan.elapsed.as_millis() as u64,
            "ranked_by": match self.opts.by { By::Allocated => "allocated", By::Size => "size" },
            "min_size": self.threshold(),
            "disk": self.disk.map(|d| json!({ "total": d.total, "used": d.used(), "free": d.free })),
            "totals": {
                "size": focus.size,
                "allocated": focus.allocated,
                "files": focus.files,
                "folders": focus.dirs,
            },
            "notes": self.notes(),
            "unreadable": { "count": self.scan.errors, "paths": self.scan.unreadable },
            "skipped_mounts": self.scan.skipped_mounts,
            "tree": self.item_json(&root),
            "largest_files": self.largest_files().into_iter().map(|i| self.entry_json(i)).collect::<Vec<_>>(),
            "recurring_folders": self.recurring().iter().map(|r| json!({
                "name": r.name,
                "places": r.places,
                "size": r.size,
                "allocated": r.allocated,
                "largest": tree.path(r.largest),
            })).collect::<Vec<_>>(),
            "file_types": self.file_types().iter().map(|e| json!({
                "extension": e.extension,
                "files": e.files,
                "size": e.size,
                "allocated": e.allocated,
            })).collect::<Vec<_>>(),
        });
        if let Some(q) = &self.opts.search {
            let (matches, hits) = self.search(q);
            v["search"] = json!({
                "query": q,
                "matches": matches,
                "hits": hits.iter().map(|&i| self.entry_json(i)).collect::<Vec<_>>(),
            });
        }
        let mut out = serde_json::to_string_pretty(&v).unwrap_or_default();
        out.push('\n');
        out
    }
}

fn counted(n: u64, one: &str, many: &str) -> String {
    format!("{} {}", fmt_count(n), if n == 1 { one } else { many })
}

fn quoted(s: &str) -> String {
    if s.contains([' ', '$', '(', ')', '&', '\'']) {
        format!("\"{s}\"")
    } else {
        s.to_string()
    }
}

/// `YYYY-MM-DD` (UTC) from Unix seconds, using the days-to-civil-date algorithm.
fn date(unix: Option<f64>) -> String {
    let Some(secs) = unix else {
        return "----------".into();
    };
    let z = (secs as i64).div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}
