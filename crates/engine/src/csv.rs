//! CSV export/import of a [`Tree`].
//!
//! The format is RFC 4180 CSV with a header row and one row per tree node in pre-order:
//! `Depth,Path,Name,Type,Size,Allocated,Modified,Attributes,Files,Folders`. Folder rows carry
//! their subtree totals exactly as displayed by the UI; `Modified` is UTC ISO-8601
//! (`YYYY-MM-DDTHH:MM:SSZ`) or empty; `Attributes` is the Win32 attribute bitfield in decimal.
//! Imported nodes keep their exported full path via [`Node::path_override`].

use std::fs;
use std::io::{self, Write};
use std::path::Path;

use crate::tree::{FILETIME_UNIX_EPOCH, Node, Tree, unix_to_filetime};

const HEADER: &str = "Depth,Path,Name,Type,Size,Allocated,Modified,Attributes,Files,Folders";

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = y - if m <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let mp = if m > 2 { m - 3 } else { m + 9 } as u64;
    let doy = (153 * mp + 2) / 5 + d as u64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

fn format_modified(modified: u64) -> String {
    if modified == 0 {
        return String::new();
    }
    let secs = ((modified as i128 - FILETIME_UNIX_EPOCH as i128).div_euclid(10_000_000)) as i64;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

fn parse_modified(s: &str) -> Result<u64, String> {
    let s = s.trim();
    if s.is_empty() {
        return Ok(0);
    }
    let s = s.trim_end_matches('Z');
    let (date, time) = s
        .split_once(['T', ' '])
        .ok_or_else(|| format!("invalid Modified timestamp {s:?}"))?;
    let mut dp = date.split('-');
    let y: i64 = dp
        .next()
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| format!("invalid Modified date {date:?}"))?;
    let mo: u32 = dp
        .next()
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| format!("invalid Modified date {date:?}"))?;
    let d: u32 = dp
        .next()
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| format!("invalid Modified date {date:?}"))?;
    if dp.next().is_some() || !(1..=12).contains(&mo) || !(1..=31).contains(&d) {
        return Err(format!("invalid Modified date {date:?}"));
    }
    let mut tp = time.split(':');
    let hh: i64 = tp
        .next()
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| format!("invalid Modified time {time:?}"))?;
    let mm: i64 = tp
        .next()
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| format!("invalid Modified time {time:?}"))?;
    let ss: i64 = tp
        .next()
        .and_then(|v| v.split('.').next().and_then(|v| v.parse().ok()))
        .ok_or_else(|| format!("invalid Modified time {time:?}"))?;
    if tp.next().is_some()
        || !(0..24).contains(&hh)
        || !(0..60).contains(&mm)
        || !(0..=60).contains(&ss)
    {
        return Err(format!("invalid Modified time {time:?}"));
    }
    let days = days_from_civil(y, mo, d);
    let secs = days * 86_400 + hh * 3600 + mm * 60 + ss;
    Ok(unix_to_filetime(secs, 0))
}

fn push_field(out: &mut String, field: &str) {
    if field.contains([',', '"', '\n', '\r']) {
        out.push('"');
        for ch in field.chars() {
            if ch == '"' {
                out.push('"');
            }
            out.push(ch);
        }
        out.push('"');
    } else {
        out.push_str(field);
    }
}

fn push_row(out: &mut String, fields: &[String]) {
    for (i, f) in fields.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        push_field(out, f);
    }
    out.push_str("\r\n");
}

fn export_node(tree: &Tree, id: u32, depth: usize, out: &mut String) {
    let n = tree.node(id);
    let fields = vec![
        depth.to_string(),
        tree.path(id),
        n.name.to_string(),
        if n.is_dir { "Folder" } else { "File" }.to_string(),
        n.size.to_string(),
        n.allocated.to_string(),
        format_modified(n.modified),
        n.attributes.to_string(),
        n.files.to_string(),
        n.dirs.to_string(),
    ];
    push_row(out, &fields);
    for child in tree.children(id) {
        if !tree.node(child).is_removed() {
            export_node(tree, child, depth + 1, out);
        }
    }
}

/// Render a tree as CSV text (pre-order rows).
pub fn export_tree(tree: &Tree) -> String {
    let mut out = String::new();
    out.push_str(HEADER);
    out.push_str("\r\n");
    export_node(tree, tree.root, 0, &mut out);
    out
}

/// Write a tree's CSV export to `path`.
pub fn export_csv(tree: &Tree, path: impl AsRef<Path>) -> io::Result<()> {
    let text = export_tree(tree);
    let mut f = fs::File::create(path)?;
    f.write_all(text.as_bytes())
}

fn parse_records(text: &str) -> Result<Vec<Vec<String>>, String> {
    let mut records: Vec<Vec<String>> = Vec::new();
    let mut record: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut chars = text.chars().peekable();
    let mut any_field = false;
    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(ch);
            }
            continue;
        }
        match ch {
            '"' if field.is_empty() => {
                in_quotes = true;
                any_field = true;
            }
            ',' => {
                record.push(std::mem::take(&mut field));
                any_field = true;
            }
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                record.push(std::mem::take(&mut field));
                if any_field || record.len() > 1 {
                    records.push(std::mem::take(&mut record));
                }
                any_field = false;
            }
            '\n' => {
                record.push(std::mem::take(&mut field));
                if any_field || record.len() > 1 {
                    records.push(std::mem::take(&mut record));
                }
                any_field = false;
            }
            _ => {
                field.push(ch);
                any_field = true;
            }
        }
    }
    if in_quotes {
        return Err("unterminated quoted CSV field".into());
    }
    if any_field || !field.is_empty() || !record.is_empty() {
        record.push(field);
        records.push(record);
    }
    Ok(records)
}

fn field_index(header: &[String], name: &str) -> Result<usize, String> {
    header
        .iter()
        .position(|h| h.trim() == name)
        .ok_or_else(|| format!("CSV is missing the {name:?} column"))
}

fn get<'a>(rec: &'a [String], idx: usize) -> Result<&'a str, String> {
    rec.get(idx)
        .map(String::as_str)
        .ok_or_else(|| "CSV row has too few columns".to_string())
}

fn parse_u64(rec: &[String], idx: usize, name: &str) -> Result<u64, String> {
    get(rec, idx)?
        .trim()
        .parse::<u64>()
        .map_err(|_| format!("invalid {name} value {:?}", get(rec, idx).unwrap_or("")))
}

fn parse_u32(rec: &[String], idx: usize, name: &str) -> Result<u32, String> {
    get(rec, idx)?
        .trim()
        .parse::<u32>()
        .map_err(|_| format!("invalid {name} value {:?}", get(rec, idx).unwrap_or("")))
}

/// Parse CSV text produced by [`export_tree`] into a tree.
pub fn parse_csv(text: &str) -> Result<Tree, String> {
    let records = parse_records(text)?;
    let Some(header) = records.first() else {
        return Err("empty CSV file".into());
    };
    let header: Vec<String> = header.iter().map(|h| h.trim().to_string()).collect();
    let i_depth = field_index(&header, "Depth")?;
    let i_path = field_index(&header, "Path")?;
    let i_name = field_index(&header, "Name")?;
    let i_type = field_index(&header, "Type")?;
    let i_size = field_index(&header, "Size")?;
    let i_alloc = field_index(&header, "Allocated")?;
    let i_mod = field_index(&header, "Modified")?;
    let i_attr = field_index(&header, "Attributes")?;
    let i_files = field_index(&header, "Files")?;
    let i_folders = field_index(&header, "Folders")?;

    let mut tree: Option<Tree> = None;
    let mut stack: Vec<u32> = Vec::new();
    for (row_no, rec) in records.iter().enumerate().skip(1) {
        if rec.len() == 1 && rec[0].trim().is_empty() {
            continue;
        }
        let depth: usize = get(rec, i_depth)?
            .trim()
            .parse()
            .map_err(|_| format!("row {}: invalid Depth", row_no + 1))?;
        let name = get(rec, i_name)?;
        let path = get(rec, i_path)?;
        let is_dir = match get(rec, i_type)?.trim() {
            "Folder" | "Directory" | "Dir" => true,
            "File" => false,
            other => return Err(format!("row {}: unknown Type {other:?}", row_no + 1)),
        };
        let mut node = Node::new(name, is_dir);
        node.size = parse_u64(rec, i_size, "Size")?;
        node.allocated = parse_u64(rec, i_alloc, "Allocated")?;
        node.modified = parse_modified(get(rec, i_mod)?)?;
        node.attributes = parse_u32(rec, i_attr, "Attributes")? & !crate::tree::REMOVED;
        node.files = parse_u64(rec, i_files, "Files")?;
        node.dirs = parse_u64(rec, i_folders, "Folders")?;
        node.path_override = Some(path.into());

        if depth == 0 {
            if tree.is_some() {
                return Err(format!("row {}: multiple root rows", row_no + 1));
            }
            let mut t = Tree::with_root(name);
            let root = t.node_mut(0);
            root.first_child = crate::tree::NONE;
            root.next_sibling = crate::tree::NONE;
            root.size = node.size;
            root.allocated = node.allocated;
            root.modified = node.modified;
            root.attributes = node.attributes;
            root.files = node.files;
            root.dirs = node.dirs;
            root.is_dir = is_dir;
            root.path_override = node.path_override;
            stack.clear();
            stack.push(0);
            tree = Some(t);
        } else {
            let Some(t) = tree.as_mut() else {
                return Err(format!("row {}: child row before root row", row_no + 1));
            };
            if depth > stack.len() {
                return Err(format!(
                    "row {}: depth {depth} jumps past parent",
                    row_no + 1
                ));
            }
            let parent = stack[depth - 1];
            let idx = t.push(parent, node);
            stack.truncate(depth);
            stack.push(idx);
        }
    }
    tree.ok_or_else(|| "CSV has no data rows".to_string())
}

/// Read a CSV file produced by [`export_csv`] into a tree.
pub fn load_csv(path: impl AsRef<Path>) -> io::Result<Tree> {
    let text = fs::read_to_string(path)?;
    parse_csv(&text).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::Node;

    fn sample_tree() -> Tree {
        let mut t = Tree::with_root("/home/user");
        let d = t.push(0, Node::new("Docs", true));
        let mut f = Node::new("note.txt", false);
        f.size = 12;
        f.allocated = 4096;
        f.modified = unix_to_filetime(1_700_000_000, 0);
        f.attributes = 0x20;
        t.push(d, f);
        let mut big = Node::new("archive.tar", false);
        big.size = 2048;
        big.allocated = 4096;
        t.push(0, big);
        t.compute_totals();
        t
    }

    #[test]
    fn csv_roundtrip_preserves_tree_values() {
        let t = sample_tree();
        let text = export_tree(&t);
        assert!(text.starts_with("Depth,Path,Name,Type"));
        let back = parse_csv(&text).expect("parse");
        assert_eq!(back.len(), t.len());
        let root = back.root;
        assert_eq!(back.path(root), "/home/user");
        assert_eq!(back.node(root).size, t.node(0).size);
        assert_eq!(back.node(root).allocated, t.node(0).allocated);
        assert_eq!(back.node(root).files, t.node(0).files);
        assert_eq!(back.node(root).dirs, t.node(0).dirs);
        let note = back.find("/home/user/Docs/note.txt").expect("note path");
        assert_eq!(back.node(note).size, 12);
        assert_eq!(back.node(note).allocated, 4096);
        assert_eq!(back.node(note).attributes, 0x20);
        assert_eq!(
            back.node(note).modified_unix().map(|v| v.round() as i64),
            Some(1_700_000_000)
        );
        let docs = back.find("/home/user/Docs").expect("docs path");
        assert!(back.node(docs).is_dir);
        assert_eq!(back.node(docs).files, 1);
    }

    #[test]
    fn csv_escapes_commas_quotes_and_newlines() {
        let mut t = Tree::with_root("/x");
        let mut f = Node::new("a,\"b\"\nc.txt", false);
        f.size = 5;
        t.push(0, f);
        t.compute_totals();
        let text = export_tree(&t);
        let back = parse_csv(&text).unwrap();
        let names: Vec<String> = back
            .children(0)
            .map(|i| back.node(i).name.to_string())
            .collect();
        assert_eq!(names, vec!["a,\"b\"\nc.txt".to_string()]);
    }

    #[test]
    fn csv_rejects_malformed_input() {
        assert!(parse_csv("").is_err());
        assert!(parse_csv("Depth,Path\n0,x\n").is_err());
        assert!(parse_csv("Depth,Path,Name,Type,Size,Allocated,Modified,Attributes,Files,Folders\n1,a,b,File,0,0,,0,1,0\n").is_err());
        assert!(parse_csv("Depth,Path,Name,Type,Size,Allocated,Modified,Attributes,Files,Folders\n0,\"unterminated").is_err());
    }
}
