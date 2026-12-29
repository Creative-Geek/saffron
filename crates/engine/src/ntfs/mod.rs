//! Raw NTFS Master File Table scanning.
//!
//! Adapted from `treemap-cli` (MIT, see `THIRD_PARTY_NOTICES.md`).
//!
//! The MFT is read as one large sequential stream (from a live volume or from
//! a dump file), parsed in parallel, and turned into a [`Tree`]. This avoids
//! a per-directory system call, which is what makes the approach fast.

pub mod buf;
pub mod image;
pub mod record;
pub mod runlist;
#[cfg(windows)]
pub mod volume;

use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;

use rayon::prelude::*;

pub use buf::AlignedBuf;

use crate::progress::{CancelToken, Progress};
use crate::tree::{NONE, Node, Tree};
use record::{FILE_ATTRIBUTE_DIRECTORY, RecordInfo, apply_fixups, parse_record, visible_names};

/// MFT record number of the root directory.
pub const ROOT_RECORD: u64 = 5;

/// How files with several hard links are counted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HardLinks {
    /// Each link appears in the tree, but only the first carries the file's size,
    /// so totals equal real disk usage.
    #[default]
    CountOnce,
    /// Every link carries the full size (what per-path tools such as Explorer report).
    CountEach,
}

#[derive(Debug, Clone, Default)]
pub struct MftStats {
    pub record_size: u32,
    pub records_total: u64,
    pub records_in_use: u64,
    pub records_corrupt: u64,
    pub orphans: u64,
    pub bytes_read: u64,
    /// Wall time spent reading + parsing records, and building the tree.
    pub read_parse_time: std::time::Duration,
    pub build_time: std::time::Duration,
}

/// Parse a buffer holding consecutive raw MFT records, starting at `first_record`.
/// Fixups are applied in place. Corrupt records are counted, not fatal.
pub fn parse_chunk(
    buf: &mut [u8],
    record_size: usize,
    first_record: u64,
    cluster_size: u64,
) -> (Vec<RecordInfo>, u64) {
    let results: Vec<Result<Option<RecordInfo>, ()>> = buf
        .par_chunks_mut(record_size)
        .enumerate()
        .map(|(i, rec)| {
            if rec.len() < record_size || rec[..4] != *b"FILE" {
                // Never-used slots are zero-filled; a missing signature is not corruption.
                return Ok(None);
            }
            match apply_fixups(rec) {
                Ok(()) => Ok(parse_record(rec, first_record + i as u64, cluster_size)),
                Err(_) => Err(()),
            }
        })
        .collect();
    let corrupt = results.iter().filter(|r| r.is_err()).count() as u64;
    (
        results
            .into_iter()
            .filter_map(|r| r.ok().flatten())
            .collect(),
        corrupt,
    )
}

/// Fold extension records into their base records.
fn merge_extensions(records: Vec<RecordInfo>, max_record: u64) -> Vec<RecordInfo> {
    let mut index = vec![u32::MAX; max_record as usize + 1];
    let (mut bases, extensions): (Vec<_>, Vec<_>) = records.into_iter().partition(|r| r.base == 0);
    for (i, r) in bases.iter().enumerate() {
        index[r.record as usize] = i as u32;
    }
    for ext in extensions {
        let Some(&i) = index.get(ext.base as usize) else {
            continue;
        };
        if i == u32::MAX {
            continue;
        }
        let base = &mut bases[i as usize];
        base.names.extend(ext.names);
        base.allocated += ext.allocated;
        base.wof |= ext.wof;
        if base.data_size.is_none() {
            base.data_size = ext.data_size;
        }
    }
    bases
}

/// Build a tree from parsed records. `root_name` labels the volume root (e.g. `C:\`).
pub fn build_tree(
    records: Vec<RecordInfo>,
    root_name: &str,
    links: HardLinks,
    stats: &mut MftStats,
) -> Tree {
    let max_record = records
        .iter()
        .map(|r| r.record.max(r.base))
        .max()
        .unwrap_or(0);
    let records = merge_extensions(records, max_record);
    stats.records_in_use = records.len() as u64;

    let mut tree = Tree {
        nodes: Vec::with_capacity(records.len() + 1),
        root: 0,
    };
    let mut dir_node = vec![NONE; max_record as usize + 1];
    // (node index, parent record) for every node except the root.
    let mut pending: Vec<(u32, u64)> = Vec::with_capacity(records.len());

    let mut root = Node::new(root_name, true);
    root.attributes = FILE_ATTRIBUTE_DIRECTORY;
    tree.nodes.push(root);

    for rec in &records {
        if rec.record == ROOT_RECORD {
            let root = &mut tree.nodes[0];
            root.allocated = rec.allocated;
            root.modified = rec.modified.unwrap_or(0);
            root.attributes = rec.attributes.unwrap_or(0) | FILE_ATTRIBUTE_DIRECTORY;
            dir_node[ROOT_RECORD as usize] = 0;
            continue;
        }
        let names = visible_names(&rec.names);
        let link_count = names.len().min(u16::MAX as usize) as u16;
        for (i, fname) in names.iter().enumerate() {
            let mut node = Node::new(fname.name.as_str(), rec.is_dir);
            node.modified = rec.modified.unwrap_or(0);
            node.attributes = rec.attributes.unwrap_or(0)
                | if rec.is_dir {
                    FILE_ATTRIBUTE_DIRECTORY
                } else {
                    0
                };
            if rec.wof {
                // Windows hides how it stores these files and shows them as ordinary ones.
                const SPARSE: u32 = 0x200;
                const REPARSE_POINT: u32 = 0x400;
                node.attributes &= !(SPARSE | REPARSE_POINT);
            }
            node.link_count = link_count;
            if i == 0 || links == HardLinks::CountEach {
                node.size = if rec.is_dir {
                    0
                } else {
                    rec.data_size.unwrap_or(0)
                };
                node.allocated = rec.allocated;
            }
            let idx = tree.nodes.len() as u32;
            tree.nodes.push(node);
            if rec.is_dir && i == 0 {
                dir_node[rec.record as usize] = idx;
            }
            pending.push((idx, fname.parent));
        }
    }

    let mut orphan_dir = NONE;
    for (idx, parent) in pending {
        let p = dir_node.get(parent as usize).copied().unwrap_or(NONE);
        if p != NONE && p != idx {
            tree.link(p, idx);
        } else {
            if orphan_dir == NONE {
                orphan_dir = tree.push(0, Node::new("<orphaned>", true));
            }
            tree.link(orphan_dir, idx);
            stats.orphans += 1;
        }
    }
    tree.compute_totals();
    tree
}

/// Something that yields the raw MFT as consecutive record-aligned chunks.
pub trait MftSource {
    fn record_size(&self) -> usize;
    fn cluster_size(&self) -> u64;
    /// Expected total bytes of the MFT stream, when known, for determinate progress UI.
    fn total_bytes_hint(&self) -> Option<u64> {
        None
    }
    /// Call `sink(first_record, bytes)` for each chunk, in MFT order, until it returns false.
    fn read_chunks(&mut self, sink: &mut dyn FnMut(u64, AlignedBuf) -> bool) -> io::Result<()>;
}

/// Read a source with I/O on a background thread overlapped with parallel parsing.
pub fn scan_source<S: MftSource + Send>(
    source: S,
    root_name: &str,
    links: HardLinks,
) -> io::Result<(Tree, MftStats)> {
    let (tree, stats, _) = scan_source_with(source, root_name, links, &CancelToken::new(), None)?;
    Ok((tree, stats))
}

/// Like [`scan_source`], with cancellation and progress reporting.
/// Returns `(tree, stats, cancelled)`; on cancellation the tree is empty.
pub fn scan_source_with<S: MftSource + Send>(
    source: S,
    root_name: &str,
    links: HardLinks,
    cancel: &CancelToken,
    progress: Option<&Progress>,
) -> io::Result<(Tree, MftStats, bool)> {
    let record_size = source.record_size();
    let cluster_size = source.cluster_size();
    let mut stats = MftStats {
        record_size: record_size as u32,
        ..Default::default()
    };
    if let Some(p) = progress
        && let Some(total) = source.total_bytes_hint()
    {
        p.set_total_io_bytes(total);
    }
    let started = std::time::Instant::now();
    let (tx, rx) = std::sync::mpsc::sync_channel::<(u64, AlignedBuf)>(3);
    let mut records = Vec::new();
    let mut cancelled = false;
    std::thread::scope(|scope| -> io::Result<()> {
        let reader = scope.spawn(move || {
            let mut source = source;
            // Nobody receives any more once the scan is cancelled.
            source.read_chunks(&mut |first, buf| tx.send((first, buf)).is_ok())
        });
        for (first, mut buf) in rx {
            stats.bytes_read += buf.len() as u64;
            stats.records_total += (buf.len() / record_size) as u64;
            if let Some(p) = progress {
                p.add_io_bytes(buf.len() as u64);
            }
            if cancel.is_cancelled() {
                cancelled = true;
                break;
            }
            let (mut parsed, corrupt) = parse_chunk(&mut buf, record_size, first, cluster_size);
            stats.records_corrupt += corrupt;
            // Live progress while the MFT is still being read/parsed: approximate totals from
            // the records seen so far so the dialog shows moving file/size counters instead of
            // zeros for the whole read. The final exact totals replace these once the tree is
            // built below.
            if let Some(p) = progress {
                let (mut files, mut dirs, mut bytes, mut allocated) = (0u64, 0u64, 0u64, 0u64);
                for rec in &parsed {
                    let names = if rec.names.len() <= 1 {
                        rec.names.len() as u64
                    } else {
                        visible_names(&rec.names).len() as u64
                    };
                    if rec.base == 0 {
                        if rec.is_dir {
                            dirs = dirs.saturating_add(names);
                        } else {
                            files = files.saturating_add(names);
                        }
                    }
                    let mult = if links == HardLinks::CountEach && rec.base == 0 {
                        names.max(1)
                    } else {
                        1
                    };
                    if let Some(sz) = rec.data_size {
                        bytes = bytes.saturating_add(sz.saturating_mul(mult));
                    }
                    allocated = allocated.saturating_add(rec.allocated.saturating_mul(mult));
                }
                p.add_counts(files, dirs, bytes, allocated);
            }
            records.append(&mut parsed);
        }
        reader.join().expect("MFT reader thread panicked")
    })?;
    if cancelled || cancel.is_cancelled() {
        // Parts of a file table give no useful tree, and building one takes seconds.
        return Ok((Tree::with_root(root_name), stats, true));
    }
    if !records.iter().any(|r| r.record == ROOT_RECORD) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "MFT root directory record (5) not found",
        ));
    }
    stats.read_parse_time = started.elapsed();
    let started = std::time::Instant::now();
    let tree = build_tree(records, root_name, links, &mut stats);
    stats.build_time = started.elapsed();
    if let Some(p) = progress {
        let root = tree.node(tree.root);
        p.set_counts(root.files, root.dirs, root.size, root.allocated);
    }
    Ok((tree, stats, false))
}

pub(crate) const CHUNK_BYTES: usize = 16 << 20;

/// A raw MFT dump file (the `$MFT` data stream copied byte for byte).
pub struct MftFile {
    file: File,
    record_size: usize,
    cluster_size: u64,
}

impl MftFile {
    pub fn open(path: &Path) -> io::Result<Self> {
        let mut file = File::open(path)?;
        let mut head = [0u8; 0x20];
        file.read_exact(&mut head)?;
        if head[..4] != *b"FILE" {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "not an MFT dump: first record lacks FILE signature",
            ));
        }
        let record_size = u32::from_le_bytes(head[0x1C..0x20].try_into().unwrap()) as usize;
        if !(256..=65536).contains(&record_size) || !record_size.is_power_of_two() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("implausible MFT record size {record_size}"),
            ));
        }
        use std::io::Seek;
        file.rewind()?;
        let mut rec0 = vec![0u8; record_size];
        file.read_exact(&mut rec0)?;
        file.rewind()?;
        let cluster_size = infer_cluster_size(&mut rec0).unwrap_or(4096);
        Ok(MftFile {
            file,
            record_size,
            cluster_size,
        })
    }
}

/// A dump carries no volume geometry; recover the cluster size from `$MFT`'s own
/// first `$DATA` extent (header allocated bytes / clusters in its runlist).
fn infer_cluster_size(rec0: &mut [u8]) -> Option<u64> {
    apply_fixups(rec0).ok()?;
    let attr = record::attributes(rec0)
        .find(|a| a.type_code == record::ATTR_DATA && a.name_len == 0 && a.non_resident)?;
    let clusters: u64 = attr.runs()?.iter().map(|r| r.length).sum();
    let cluster = attr.allocated_bytes().checked_div(clusters)?;
    (cluster.is_power_of_two() && (512..=2 << 20).contains(&cluster)).then_some(cluster)
}

impl MftSource for MftFile {
    fn record_size(&self) -> usize {
        self.record_size
    }
    fn cluster_size(&self) -> u64 {
        self.cluster_size
    }
    fn total_bytes_hint(&self) -> Option<u64> {
        self.file
            .metadata()
            .ok()
            .map(|m| m.len())
            .filter(|&n| n > 0)
    }
    fn read_chunks(&mut self, sink: &mut dyn FnMut(u64, AlignedBuf) -> bool) -> io::Result<()> {
        let chunk = CHUNK_BYTES / self.record_size * self.record_size;
        let mut record = 0u64;
        loop {
            let mut buf = AlignedBuf::zeroed(chunk);
            let mut filled = 0;
            while filled < chunk {
                match self.file.read(&mut buf[filled..])? {
                    0 => break,
                    n => filled += n,
                }
            }
            buf.truncate(filled);
            if buf.is_empty() {
                return Ok(());
            }
            let n = (buf.len() / self.record_size) as u64;
            if !sink(record, buf) {
                return Ok(());
            }
            record += n;
        }
    }
}

/// Copy every chunk of a source to `out`, producing a dump loadable with [`MftFile`].
pub fn dump_source<S: MftSource>(mut source: S, out: &Path) -> io::Result<u64> {
    let mut file = io::BufWriter::new(File::create(out)?);
    let mut written = 0u64;
    let mut err = None;
    source.read_chunks(&mut |_, buf| {
        if err.is_none() {
            match file.write_all(&buf) {
                Ok(()) => written += buf.len() as u64,
                Err(e) => err = Some(e),
            }
        }
        err.is_none()
    })?;
    if let Some(e) = err {
        return Err(e);
    }
    file.flush()?;
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::record::testutil::*;
    use super::record::*;
    use super::*;

    fn data(size: u64) -> (u64, u64) {
        (size, size.div_ceil(4096) * 4096)
    }

    use crate::progress::{CancelToken, Progress};

    /// A small synthetic volume:
    /// root(5) / Users(30) / a.txt(40, 2 links: Users\a.txt and root\link.txt) / big.iso(41, data in extension 42)
    fn synthetic_mft() -> Vec<u8> {
        let mut recs: Vec<Vec<u8>> = (0..43).map(|_| vec![0u8; RECORD_SIZE]).collect();
        recs[0] = RecordBuilder::new(1)
            .file_name(5, NAMESPACE_WIN32_AND_DOS, "$MFT")
            .non_resident(
                ATTR_DATA,
                "",
                0,
                43 * 1024,
                43 * 1024,
                None,
                &[0x11, 0x0B, 0x60],
            )
            .build();
        recs[5] = RecordBuilder::new(3)
            .std_info(1, 0x16)
            .file_name(5, NAMESPACE_WIN32_AND_DOS, ".")
            .build();
        recs[30] = RecordBuilder::new(3)
            .file_name(5, NAMESPACE_WIN32, "Users")
            .file_name(5, NAMESPACE_DOS, "USERS~1")
            .non_resident(
                ATTR_INDEX_ALLOCATION,
                "$I30",
                0,
                4096,
                4096,
                None,
                &[0x11, 0x01, 0x30],
            )
            .build();
        let (s, a) = data(10_000);
        recs[40] = RecordBuilder::new(1)
            .links(2)
            .std_info(2, 0x20)
            .file_name(30, NAMESPACE_WIN32, "a.txt")
            .file_name(5, NAMESPACE_POSIX, "link.txt")
            .non_resident(ATTR_DATA, "", 0, a, s, None, &[0x11, 0x03, 0x40])
            .build();
        recs[41] = RecordBuilder::new(1)
            .file_name(30, NAMESPACE_WIN32, "big.iso")
            .resident(ATTR_ATTRIBUTE_LIST, "", &[0u8; 8])
            .build();
        recs[42] = RecordBuilder::new(1)
            .base(41)
            .non_resident(
                ATTR_DATA,
                "",
                0,
                1 << 20,
                1 << 20,
                None,
                &[0x21, 0x00, 0x01, 0x50],
            )
            .build();
        // A torn record and an orphan whose parent directory doesn't exist.
        let mut torn = RecordBuilder::new(1)
            .file_name(5, NAMESPACE_WIN32, "torn")
            .build();
        torn[1022] ^= 0xFF;
        recs[20] = torn;
        recs[21] = RecordBuilder::new(1)
            .file_name(999, NAMESPACE_WIN32, "lost.bin")
            .resident(ATTR_DATA, "", b"xyz")
            .build();
        recs.concat()
    }

    fn scan(bytes: &[u8], links: HardLinks) -> (Tree, MftStats) {
        let dir = std::env::temp_dir().join(format!(
            "treemap-test-{}-{:?}.mft",
            std::process::id(),
            links
        ));
        std::fs::write(&dir, bytes).unwrap();
        let out = scan_source(MftFile::open(&dir).unwrap(), "C:\\", links).unwrap();
        std::fs::remove_file(&dir).unwrap();
        out
    }

    #[test]
    fn builds_tree_with_hardlinks_extensions_and_orphans() {
        let (tree, stats) = scan(&synthetic_mft(), HardLinks::CountOnce);
        assert_eq!(stats.records_total, 43);
        assert_eq!(stats.records_corrupt, 1);
        assert_eq!(stats.orphans, 1);

        let users = tree.find("C:\\Users").unwrap();
        let a = tree.find("C:\\Users\\a.txt").unwrap();
        let link = tree.find("C:\\link.txt").unwrap();
        let big = tree.find("C:\\Users\\big.iso").unwrap();
        assert_eq!(tree.node(a).link_count, 2);
        // Exactly one of the two links carries the bytes.
        assert_eq!(tree.node(a).size + tree.node(link).size, 10_000);
        assert_eq!(
            tree.node(big).size,
            1 << 20,
            "size comes from the extension record"
        );
        assert!(
            tree.node(users).allocated >= 4096,
            "directory index allocation counted"
        );
        assert_eq!(
            tree.node(tree.root).size,
            43 * 1024 + 10_000 + (1 << 20) + 3
        );
        assert_eq!(tree.node(tree.root).files, 5);
        // $MFT occupies 11 clusters; the cluster size was inferred from it as 4096.
        assert_eq!(
            tree.node(tree.find("C:\\$MFT").unwrap()).allocated,
            11 * 4096
        );
        assert!(tree.find("C:\\<orphaned>\\lost.bin").is_some());
        assert!(tree.find("C:\\USERS~1").is_none(), "DOS alias hidden");
    }

    #[test]
    fn count_each_duplicates_link_sizes() {
        let (tree, _) = scan(&synthetic_mft(), HardLinks::CountEach);
        assert_eq!(
            tree.node(tree.root).size,
            43 * 1024 + 20_000 + (1 << 20) + 3
        );
    }

    #[test]
    fn rejects_missing_root() {
        let bytes = RecordBuilder::new(1)
            .file_name(5, NAMESPACE_WIN32, "x")
            .build();
        let path = std::env::temp_dir().join(format!("treemap-noroot-{}.mft", std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        assert!(scan_source(MftFile::open(&path).unwrap(), "C:\\", HardLinks::CountOnce).is_err());
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn scan_source_reports_progress_and_io_total() {
        let path = std::env::temp_dir().join(format!(
            "saffron-progress-{}-{}.mft",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::write(&path, synthetic_mft()).unwrap();
        let file_len = std::fs::metadata(&path).unwrap().len();
        let source = MftFile::open(&path).unwrap();
        let progress = Progress::new();
        let cancel = CancelToken::new();
        let (tree, stats, cancelled) = scan_source_with(
            source,
            "C:\\",
            HardLinks::CountOnce,
            &cancel,
            Some(&progress),
        )
        .unwrap();
        let snap = progress.snapshot();
        let root = tree.node(tree.root);
        assert!(!cancelled);
        assert_eq!(snap.files, root.files);
        assert_eq!(snap.dirs, root.dirs);
        assert_eq!(snap.bytes, root.size);
        assert_eq!(snap.allocated, root.allocated);
        assert_eq!(snap.io_bytes, stats.bytes_read);
        assert_eq!(snap.total_io_bytes, file_len);
        assert!(snap.total_io_bytes > 0 && snap.io_bytes > 0);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn cancelled_scan_stops_reading() {
        let dir = std::env::temp_dir().join(format!("treemap-cancel-{}.mft", std::process::id()));
        std::fs::write(&dir, synthetic_mft()).unwrap();
        let source = MftFile::open(&dir).unwrap();
        let progress = Progress::new();
        let cancel = CancelToken::new();
        cancel.cancel();
        let (tree, stats, cancelled) = scan_source_with(
            source,
            "C:\\",
            HardLinks::CountOnce,
            &cancel,
            Some(&progress),
        )
        .unwrap();
        std::fs::remove_file(&dir).unwrap();
        assert!(cancelled);
        // No chunks were parsed after cancellation; an empty partial tree is returned.
        assert!(tree.node(tree.root).files == 0);
        assert_eq!(stats.bytes_read, 43 * 1024);
    }

    #[test]
    fn cancelling_does_not_read_the_rest_of_the_drive() {
        /// Never ends unless told to.
        struct Endless(CancelToken);
        impl MftSource for Endless {
            fn record_size(&self) -> usize {
                RECORD_SIZE
            }
            fn cluster_size(&self) -> u64 {
                4096
            }
            fn read_chunks(
                &mut self,
                sink: &mut dyn FnMut(u64, AlignedBuf) -> bool,
            ) -> io::Result<()> {
                let mut n = 0;
                while sink(n, AlignedBuf::zeroed(RECORD_SIZE)) {
                    n += 1;
                    if n == 20 {
                        self.0.cancel();
                    }
                }
                Ok(())
            }
        }
        let cancel = CancelToken::new();
        let source = Endless(cancel.clone());
        let (_, _, cancelled) =
            scan_source_with(source, "C:\\", HardLinks::CountOnce, &cancel, None).unwrap();
        assert!(cancelled);
    }
}
