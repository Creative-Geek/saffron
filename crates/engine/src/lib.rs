//! saffron scan engine.
//!
//! UI-agnostic Rust library: per-OS scan backends (Linux low-level walker, portable walker,
//! Windows raw NTFS MFT reader with walk fallback), a compact arena [`Tree`], hardlink /
//! sparse / compressed accounting, queries, search, extension aggregation and squarified
//! treemap layout. No GUI framework types live here.

pub mod compress;
pub mod csv;
pub mod delete;
pub mod disk;
pub mod jobs;
pub mod ntfs;
pub mod progress;
pub mod query;
#[cfg(test)]
mod testutil;
pub mod tree;
pub mod treemap;
pub mod walk;

use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub use ntfs::{HardLinks, MftStats};
pub use progress::{CancelToken, Progress, ProgressSnapshot};
pub use query::{
    ChildrenPage, ChildrenQuery, ExtensionStat, NodeFilter, SearchOptions, SearchResults, SortKey,
};
pub use tree::{NONE, Node, Tree, merge_trees};
pub use treemap::{LayoutOptions, Rect, Tile};
pub use walk::{WalkOptions, WalkOutput};

/// Which scan backend to use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Method {
    /// Raw MFT when possible (Windows + NTFS + Administrator), otherwise a directory walk.
    #[default]
    Auto,
    /// Require raw MFT reading.
    Mft,
    /// Always walk directories.
    Walk,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MethodUsed {
    /// Raw MFT of a live NTFS volume (Windows).
    Mft,
    /// Raw `$MFT` stream loaded from a dump/image file.
    MftFile,
    /// Directory walker (Linux fast path, portable fallback, or Windows fallback).
    Walk,
    /// Tree loaded from a Saffron CSV export file.
    Csv,
}

impl MethodUsed {
    pub fn as_str(self) -> &'static str {
        match self {
            MethodUsed::Mft => "mft",
            MethodUsed::MftFile => "mft-file",
            MethodUsed::Walk => "walk",
            MethodUsed::Csv => "csv",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ScanOptions {
    pub method: Method,
    pub hard_links: HardLinks,
    pub walk: WalkOptions,
    pub cancel: CancelToken,
    pub progress: Option<Progress>,
}

/// A finished (or cancelled, partial) scan.
#[derive(Debug, Clone)]
pub struct Scan {
    pub tree: Tree,
    pub method: MethodUsed,
    pub elapsed: Duration,
    /// Directories/files that could not be read (walk) or corrupt/unsupported MFT records.
    pub errors: u64,
    /// Paths behind the walk errors (first [`walk::NOTE_LIMIT`]; empty for MFT scans).
    pub unreadable: Vec<String>,
    /// Mounted filesystems below the root that the walk left out.
    pub skipped_mounts: Vec<String>,
    /// True when [`ScanOptions::cancel`] interrupted the scan; the tree is partial or empty.
    pub cancelled: bool,
    /// Why the MFT path was not taken when `Method::Auto` fell back to walking.
    pub fallback_reason: Option<String>,
    pub mft: Option<MftStats>,
}

fn absolute(path: &Path) -> io::Result<PathBuf> {
    let abs = std::path::absolute(path)?;
    let s = abs.to_string_lossy();
    Ok(match s.strip_prefix(r"\\?\") {
        Some(rest) => match rest.strip_prefix(r"UNC\") {
            Some(share) => PathBuf::from(format!(r"\\{share}")),
            None => PathBuf::from(rest),
        },
        None => abs,
    })
}

/// Scan a drive or directory using the selected backend.
pub fn scan(path: impl AsRef<Path>, opts: &ScanOptions) -> io::Result<Scan> {
    let start = Instant::now();
    let path = absolute(path.as_ref())?;
    let mut fallback_reason = None;

    if opts.method != Method::Walk {
        #[cfg(windows)]
        let auto_subdir = opts.method == Method::Auto && !is_volume_root_for_mft(&path);
        #[cfg(not(windows))]
        let auto_subdir = false;
        if auto_subdir {
            fallback_reason = Some(
                "subdirectory target: using directory walk (launch on a drive root such as C:\\ for MFT scanning)"
                    .into(),
            );
        } else {
            match scan_mft(&path, opts) {
                Ok((tree, stats, cancelled)) => {
                    if let Some(p) = &opts.progress {
                        p.finish();
                    }
                    return Ok(Scan {
                        tree,
                        method: MethodUsed::Mft,
                        elapsed: start.elapsed(),
                        errors: stats.records_corrupt,
                        unreadable: Vec::new(),
                        skipped_mounts: Vec::new(),
                        cancelled,
                        fallback_reason: None,
                        mft: Some(stats),
                    });
                }
                Err(e) if opts.method == Method::Mft => return Err(e),
                Err(e) => fallback_reason = Some(e.to_string()),
            }
        }
    }

    let out = walk::walk(&path, &opts.walk, &opts.cancel, opts.progress.as_ref())?;
    if let Some(p) = &opts.progress {
        p.finish();
    }
    Ok(Scan {
        tree: out.tree,
        method: MethodUsed::Walk,
        elapsed: start.elapsed(),
        errors: out.errors,
        unreadable: out.unreadable,
        skipped_mounts: out.skipped_mounts,
        cancelled: out.cancelled || opts.cancel.is_cancelled(),
        fallback_reason,
        mft: None,
    })
}

#[cfg(windows)]
/// `Method::Auto` only prefers whole-volume MFT scanning for a local drive root such as `C:\`;
/// for a subdirectory the directory walker reads just that subtree and is much faster, while
/// `Method::Mft` still forces a full MFT scan and subtree lookup.
fn is_volume_root_for_mft(path: &Path) -> bool {
    use std::path::{Component, Prefix};
    let mut comps = path.components();
    matches!(
        (comps.next(), comps.next(), comps.next()),
        (
            Some(Component::Prefix(p)),
            Some(Component::RootDir),
            None
        ) if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
    )
}

#[cfg(windows)]
fn scan_mft(path: &Path, opts: &ScanOptions) -> io::Result<(Tree, MftStats, bool)> {
    use std::path::{Component, Prefix};
    let letter = match path.components().next() {
        Some(Component::Prefix(p)) => match p.kind() {
            Prefix::Disk(l) | Prefix::VerbatimDisk(l) => (l as char).to_ascii_uppercase(),
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "MFT scanning needs a local drive letter path",
                ));
            }
        },
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "MFT scanning needs a local drive letter path",
            ));
        }
    };
    let volume = ntfs::volume::NtfsVolume::open(&letter.to_string()).map_err(|e| {
        if e.kind() == io::ErrorKind::PermissionDenied {
            io::Error::new(
                e.kind(),
                format!("reading the MFT requires Administrator rights ({e})"),
            )
        } else {
            e
        }
    })?;
    let root_name = format!("{letter}:\\");
    let (tree, stats, cancelled) = ntfs::scan_source_with(
        volume,
        &root_name,
        opts.hard_links,
        &opts.cancel,
        opts.progress.as_ref(),
    )?;
    let rel = path.to_string_lossy();
    if cancelled || rel.trim_end_matches('\\').len() <= 2 {
        return Ok((tree, stats, cancelled));
    }
    let idx = tree.find(&rel).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!("{} not found in the MFT", path.display()),
        )
    })?;
    Ok((tree.subtree(idx), stats, cancelled))
}

#[cfg(not(windows))]
fn scan_mft(_path: &Path, _opts: &ScanOptions) -> io::Result<(Tree, MftStats, bool)> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "live MFT scanning is only available on Windows",
    ))
}

/// Build a tree from a raw `$MFT` dump file (the `$MFT` data stream copied byte for byte).
/// Portable: works on any OS, useful for offline fixtures and tests.
pub fn load_mft(path: impl AsRef<Path>, root_name: &str, opts: &ScanOptions) -> io::Result<Scan> {
    let start = Instant::now();
    let source = ntfs::MftFile::open(path.as_ref())?;
    let (tree, stats, cancelled) = ntfs::scan_source_with(
        source,
        root_name,
        opts.hard_links,
        &opts.cancel,
        opts.progress.as_ref(),
    )?;
    if let Some(p) = &opts.progress {
        p.finish();
    }
    Ok(Scan {
        tree,
        method: MethodUsed::MftFile,
        elapsed: start.elapsed(),
        errors: stats.records_corrupt,
        unreadable: Vec::new(),
        skipped_mounts: Vec::new(),
        cancelled,
        fallback_reason: None,
        mft: Some(stats),
    })
}

/// Build a tree from an NTFS volume image file (e.g. a `.img` created with `mkntfs` or a
/// captured disk image). Portable: works on any OS with a readable image file.
pub fn load_mft_image(
    path: impl AsRef<Path>,
    root_name: &str,
    opts: &ScanOptions,
) -> io::Result<Scan> {
    let start = Instant::now();
    let source = ntfs::image::NtfsImage::open(path.as_ref())?;
    let (tree, stats, cancelled) = ntfs::scan_source_with(
        source,
        root_name,
        opts.hard_links,
        &opts.cancel,
        opts.progress.as_ref(),
    )?;
    if let Some(p) = &opts.progress {
        p.finish();
    }
    Ok(Scan {
        tree,
        method: MethodUsed::MftFile,
        elapsed: start.elapsed(),
        errors: stats.records_corrupt,
        unreadable: Vec::new(),
        skipped_mounts: Vec::new(),
        cancelled,
        fallback_reason: None,
        mft: Some(stats),
    })
}

/// True when `path` begins with an NTFS boot sector signature (e.g. a volume image).
pub fn is_ntfs_image(path: impl AsRef<Path>) -> bool {
    use std::io::Read;
    let Ok(mut f) = std::fs::File::open(path.as_ref()) else {
        return false;
    };
    let mut head = [0u8; 11];
    f.read_exact(&mut head).is_ok() && &head[3..11] == b"NTFS    "
}

/// Load a raw `$MFT` dump or an NTFS volume image, detected from the file header.
pub fn load_mft_auto(
    path: impl AsRef<Path>,
    root_name: &str,
    opts: &ScanOptions,
) -> io::Result<Scan> {
    let path = path.as_ref();
    if is_ntfs_image(path) {
        load_mft_image(path, root_name, opts)
    } else {
        load_mft(path, root_name, opts)
    }
}

/// Copy a live volume's `$MFT` to a raw dump file (Windows, Administrator).
#[cfg(windows)]
pub fn dump_mft(volume: &str, out: impl AsRef<Path>) -> io::Result<u64> {
    ntfs::dump_source(ntfs::volume::NtfsVolume::open(volume)?, out.as_ref())
}

#[cfg(not(windows))]
pub fn dump_mft(_volume: &str, _out: impl AsRef<Path>) -> io::Result<u64> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "MFT dumping is only available on Windows",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_root(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "saffron-engine-lib-{}-{}-{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn dot_hidden_files_and_folders_are_scanned_and_flagged() {
        #[cfg(unix)]
        {
            let root = temp_root("hidden");
            fs::create_dir_all(root.join(".hidden_dir")).unwrap();
            fs::write(root.join(".hidden_dir/inside.txt"), b"abc").unwrap();
            fs::write(root.join(".hidden_file"), b"hidden").unwrap();
            fs::write(root.join("visible.txt"), b"visible").unwrap();
            let opts = ScanOptions {
                method: Method::Walk,
                ..Default::default()
            };
            let scan = scan(&root, &opts).unwrap();
            let t = &scan.tree;
            let hd = t.find(".hidden_dir").expect("dot-folder is scanned");
            assert!(t.node(hd).is_dir);
            assert_ne!(t.node(hd).attributes & 0x2, 0, "dot-folder flagged hidden");
            let hf = t.find(".hidden_file").expect("dot-file is scanned");
            assert_ne!(t.node(hf).attributes & 0x2, 0, "dot-file flagged hidden");
            let inside = t.find(".hidden_dir/inside.txt").expect("child scanned");
            assert_eq!(t.node(inside).attributes & 0x2, 0, "child not hidden");
            let vis = t.find("visible.txt").expect("visible file scanned");
            assert_eq!(t.node(vis).attributes & 0x2, 0);
            let _ = fs::remove_dir_all(&root);
        }
    }

    #[test]
    fn scan_auto_walks_and_reports_fallback_on_non_windows() {
        let root = temp_root("scan");
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::write(root.join("sub/f.bin"), vec![0u8; 4096]).unwrap();
        let progress = Progress::new();
        let opts = ScanOptions {
            progress: Some(progress.clone()),
            ..Default::default()
        };
        let scan = scan(&root, &opts).unwrap();
        let _ = fs::remove_dir_all(&root);
        assert_eq!(scan.method, MethodUsed::Walk);
        assert!(!scan.cancelled);
        assert_eq!(scan.errors, 0);
        assert_eq!(scan.tree.node(scan.tree.root).files, 1);
        assert!(progress.snapshot().done);
        #[cfg(not(windows))]
        assert!(scan.fallback_reason.is_some());
    }

    #[cfg(windows)]
    #[test]
    fn auto_mft_only_for_drive_roots() {
        assert!(is_volume_root_for_mft(Path::new(r"C:\")));
        assert!(!is_volume_root_for_mft(Path::new(r"C:\Users\Test\Desktop")));
        // A subdirectory target uses the walker even when elevated; drive roots prefer MFT.
        let root = temp_root("autosub");
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::write(root.join("sub/f.txt"), b"hello").unwrap();
        let scan = scan(
            root.join("sub"),
            &ScanOptions {
                method: Method::Auto,
                ..Default::default()
            },
        )
        .unwrap();
        let _ = fs::remove_dir_all(&root);
        assert_eq!(scan.method, MethodUsed::Walk);
        assert!(scan.fallback_reason.is_some());
    }

    #[cfg(not(windows))]
    #[test]
    fn scan_mft_requires_windows() {
        let root = temp_root("mft");
        let opts = ScanOptions {
            method: Method::Mft,
            ..Default::default()
        };
        let err = scan(&root, &opts).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Unsupported);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cancelled_scan_sets_flag() {
        let root = temp_root("cancel");
        fs::write(root.join("x"), b"123").unwrap();
        let cancel = CancelToken::new();
        cancel.cancel();
        let opts = ScanOptions {
            method: Method::Walk,
            cancel,
            ..Default::default()
        };
        let scan = scan(&root, &opts).unwrap();
        let _ = fs::remove_dir_all(&root);
        assert!(scan.cancelled);
        assert_eq!(scan.tree.node(scan.tree.root).files, 0);
    }

    #[test]
    fn load_mft_rejects_garbage() {
        let root = temp_root("mftgarbage");
        let f = root.join("bad.mft");
        let mut bytes = vec![0u8; 1024];
        bytes[..10].copy_from_slice(b"not an mft");
        fs::write(&f, bytes).unwrap();
        let err = load_mft(&f, "C:\\", &ScanOptions::default()).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        let _ = fs::remove_dir_all(&root);
    }
}
