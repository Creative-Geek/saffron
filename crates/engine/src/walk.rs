//! Directory walkers.
//!
//! On Linux the walker uses low-level fd-relative syscalls: `getdents64` to read directory
//! entries and `statx(AT_SYMLINK_NOFOLLOW)` on the directory fd, avoiding per-entry path
//! allocation and path re-resolution. Subdirectories are walked in parallel with rayon.
//!
//! Elsewhere (and as a fallback when `statx` is unavailable) a portable `std::fs::read_dir`
//! walker is used; on Windows it lists folders with their allocation sizes and asks
//! `GetCompressedFileSizeW` for sparse and compressed files.
//!
//! Semantics (all platforms): symlinks and special files (sockets, FIFOs, devices) are skipped
//! and occupy no space; Unix hard links are counted once (by `(dev, ino)`); `allocated` is
//! `st_blocks * 512` on Unix; directories carry their subtree totals after `compute_totals`.

use std::io;
use std::path::Path;

use crate::progress::{CancelToken, Progress};
use crate::tree::{Node, Tree};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WalkOptions {
    /// Unix: don't descend into other mounted filesystems.
    pub one_file_system: bool,
    /// Maximum directory depth below the root (`None` = unlimited, `Some(0)` = root only).
    pub max_depth: Option<usize>,
}

impl Default for WalkOptions {
    fn default() -> Self {
        WalkOptions {
            one_file_system: true,
            max_depth: None,
        }
    }
}

#[derive(Debug)]
pub struct WalkOutput {
    pub tree: Tree,
    pub errors: u64,
    /// Paths behind the first [`NOTE_LIMIT`] errors.
    pub unreadable: Vec<String>,
    /// Other filesystems mounted below the root that `one_file_system` left out.
    pub skipped_mounts: Vec<String>,
    pub cancelled: bool,
}

/// Most paths kept in each of [`WalkOutput::unreadable`] and [`WalkOutput::skipped_mounts`].
pub const NOTE_LIMIT: usize = 200;

fn note(list: &std::sync::Mutex<Vec<String>>, path: impl FnOnce() -> String) {
    let mut list = list.lock().unwrap_or_else(|e| e.into_inner());
    if list.len() < NOTE_LIMIT {
        list.push(path());
    }
}

fn take_notes(list: std::sync::Mutex<Vec<String>>) -> Vec<String> {
    let mut list = list.into_inner().unwrap_or_else(|e| e.into_inner());
    list.sort_unstable();
    list
}

/// Walk `root` (a directory) and build a [`Tree`].
pub fn walk(
    root: &Path,
    opts: &WalkOptions,
    cancel: &CancelToken,
    progress: Option<&Progress>,
) -> io::Result<WalkOutput> {
    #[cfg(target_os = "linux")]
    {
        match linux::walk(root, opts, cancel, progress) {
            Err(e) if e.raw_os_error() == Some(libc::ENOSYS) => {}
            other => return other,
        }
    }
    portable::walk(root, opts, cancel, progress)
}

struct Entry {
    node: Node,
    children: Vec<Entry>,
}

fn flatten(tree: &mut Tree, entry: Entry, parent: u32) {
    let idx = tree.nodes.len() as u32;
    tree.nodes.push(entry.node);
    if parent != crate::tree::NONE {
        tree.link(parent, idx);
    }
    for child in entry.children {
        flatten(tree, child, idx);
    }
}

fn root_entry(mut node: Node, children: Vec<Entry>) -> Entry {
    node.parent = crate::tree::NONE;
    node.first_child = crate::tree::NONE;
    node.next_sibling = crate::tree::NONE;
    Entry { node, children }
}

fn finish_tree(root: Entry) -> Tree {
    let mut tree = Tree {
        nodes: Vec::new(),
        root: 0,
    };
    flatten(&mut tree, root, crate::tree::NONE);
    tree.compute_totals();
    tree
}

// ── Linux: getdents64 + statx, fd-relative ───────────────────────────────────────────────────

#[cfg(target_os = "linux")]
mod linux {
    use std::collections::HashSet;
    use std::ffi::{CStr, CString};
    use std::io;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;
    use std::sync::Mutex;
    use std::sync::atomic::Ordering;

    use rayon::prelude::*;

    use super::{Entry, WalkOptions, WalkOutput, finish_tree, note, root_entry, take_notes};
    use crate::progress::{CancelToken, Progress};
    use crate::tree::{Node, unix_to_filetime};

    #[derive(Default, Clone, Copy)]
    struct Tally {
        files: u64,
        dirs: u64,
        bytes: u64,
        allocated: u64,
    }

    struct StatInfo {
        mode: u16,
        size: u64,
        blocks: u64,
        mtime_sec: i64,
        mtime_nsec: u32,
        nlink: u64,
        ino: u64,
        dev: u64,
    }

    /// Linux `makedev` encoding: lets us compare against nothing external, only internally.
    fn dev_id(major: u32, minor: u32) -> u64 {
        let maj = major as u64;
        let min = minor as u64;
        ((maj & 0xfff) << 8) | ((maj & !0xfff) << 32) | (min & 0xff) | ((min & !0xff) << 12)
    }

    fn statx_at(
        dir_fd: RawFd,
        name: *const libc::c_char,
        flags: libc::c_int,
    ) -> io::Result<StatInfo> {
        let mut stx: libc::statx = unsafe { std::mem::zeroed() };
        let rc = unsafe { libc::statx(dir_fd, name, flags, libc::STATX_BASIC_STATS, &mut stx) };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(StatInfo {
            mode: stx.stx_mode,
            size: stx.stx_size,
            blocks: stx.stx_blocks,
            mtime_sec: stx.stx_mtime.tv_sec as i64,
            mtime_nsec: stx.stx_mtime.tv_nsec as u32,
            nlink: stx.stx_nlink as u64,
            ino: stx.stx_ino,
            dev: dev_id(stx.stx_dev_major, stx.stx_dev_minor),
        })
    }

    fn open_dir_at(parent_fd: RawFd, name: &CStr) -> io::Result<OwnedFd> {
        let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC | libc::O_NOFOLLOW;
        let fd = unsafe { libc::openat(parent_fd, name.as_ptr(), flags) };
        if fd < 0 {
            Err(io::Error::last_os_error())
        } else {
            // SAFETY: fd is a fresh owned descriptor from openat.
            Ok(unsafe { OwnedFd::from_raw_fd(fd) })
        }
    }

    /// A directory's path as a chain of names on the recursion stack, only joined into a
    /// string when something has to be reported.
    struct Chain<'a> {
        parent: Option<&'a Chain<'a>>,
        name: &'a [u8],
    }

    impl Chain<'_> {
        fn path(&self) -> String {
            let mut parts = vec![self.name];
            let mut cur = self.parent;
            while let Some(c) = cur {
                parts.push(c.name);
                cur = c.parent;
            }
            let mut out = std::path::PathBuf::new();
            for part in parts.iter().rev() {
                out.push(std::ffi::OsStr::from_bytes(part));
            }
            out.to_string_lossy().into_owned()
        }

        fn join(&self, name: &[u8]) -> String {
            Chain {
                parent: Some(self),
                name,
            }
            .path()
        }
    }

    struct SharedCtx<'a> {
        opts: &'a WalkOptions,
        cancel: &'a CancelToken,
        progress: Option<&'a Progress>,
        errors: std::sync::atomic::AtomicU64,
        root_dev: u64,
        seen: Mutex<HashSet<(u64, u64)>>,
        unreadable: Mutex<Vec<String>>,
        skipped_mounts: Mutex<Vec<String>>,
    }

    impl SharedCtx<'_> {
        fn bump_error(&self) {
            self.errors.fetch_add(1, Ordering::Relaxed);
            if let Some(p) = self.progress {
                p.add_errors(1);
            }
        }
        fn flush(&self, t: &mut Tally) {
            if let Some(p) = self.progress {
                p.add_counts(t.files, t.dirs, t.bytes, t.allocated);
            }
            *t = Tally::default();
        }
    }

    pub(super) fn walk(
        root: &Path,
        opts: &WalkOptions,
        cancel: &CancelToken,
        progress: Option<&Progress>,
    ) -> io::Result<WalkOutput> {
        let c_root = CString::new(root.as_os_str().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL"))?;
        // Stat with flags 0: the root path may itself be a symlink to a directory.
        let root_st = statx_at(libc::AT_FDCWD, c_root.as_ptr(), 0)?;
        let ftype = root_st.mode & libc::S_IFMT as u16;
        if ftype != libc::S_IFDIR as u16 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} is not a directory", root.display()),
            ));
        }
        let open_flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC;
        let root_fd = unsafe { libc::open(c_root.as_ptr(), open_flags) };
        if root_fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: fresh descriptor.
        let root_fd = unsafe { OwnedFd::from_raw_fd(root_fd) };

        let ctx = SharedCtx {
            opts,
            cancel,
            progress,
            errors: std::sync::atomic::AtomicU64::new(0),
            root_dev: root_st.dev,
            seen: Mutex::new(HashSet::new()),
            unreadable: Mutex::new(Vec::new()),
            skipped_mounts: Mutex::new(Vec::new()),
        };
        let mut root_node = Node::new(root.to_string_lossy().into_owned(), true);
        root_node.modified = unix_to_filetime(root_st.mtime_sec, root_st.mtime_nsec);
        root_node.attributes = 0x10;
        root_node.link_count = root_st.nlink.min(u16::MAX as u64) as u16;
        let here = Chain {
            parent: None,
            name: root.as_os_str().as_bytes(),
        };
        let children = read_dir_fd(&ctx, root_fd.as_raw_fd(), 0, &here);
        drop(root_fd);
        let tree = finish_tree(root_entry(root_node, children));
        Ok(WalkOutput {
            tree,
            errors: ctx.errors.load(Ordering::Relaxed),
            unreadable: take_notes(ctx.unreadable),
            skipped_mounts: take_notes(ctx.skipped_mounts),
            cancelled: cancel.is_cancelled(),
        })
    }

    fn read_dir_fd(ctx: &SharedCtx<'_>, dir_fd: RawFd, depth: usize, here: &Chain) -> Vec<Entry> {
        if ctx.cancel.is_cancelled() || ctx.opts.max_depth.is_some_and(|m| depth >= m) {
            return Vec::new();
        }
        let mut files: Vec<Entry> = Vec::new();
        let mut dirs: Vec<(CString, Node)> = Vec::new();
        let mut tally = Tally::default();
        let mut buf = vec![0u8; 64 * 1024];
        let mut cancelled = false;

        'read: loop {
            if ctx.cancel.is_cancelled() {
                cancelled = true;
                break;
            }
            let n = unsafe {
                libc::syscall(
                    libc::SYS_getdents64,
                    dir_fd as libc::c_long,
                    buf.as_mut_ptr() as *mut libc::c_void,
                    buf.len() as libc::c_long,
                )
            };
            if n < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                ctx.bump_error();
                note(&ctx.unreadable, || here.path());
                break;
            }
            if n == 0 {
                break;
            }
            let n = n as usize;
            let mut off = 0usize;
            while off < n {
                if n - off < 19 {
                    ctx.bump_error();
                    break 'read;
                }
                let reclen = u16::from_ne_bytes([buf[off + 16], buf[off + 17]]) as usize;
                if reclen < 19 || off + reclen > n {
                    ctx.bump_error();
                    break 'read;
                }
                let name_start = off + 19;
                let name_area = &buf[name_start..off + reclen];
                let name_len = name_area
                    .iter()
                    .position(|&b| b == 0)
                    .unwrap_or(name_area.len());
                let name = &name_area[..name_len];
                // d_name is NUL-terminated inside the record when name_len < reclen; if a
                // malformed filesystem omitted the NUL, skip it rather than over-read.
                let has_nul = name_len < name_area.len();
                if has_nul && !name.is_empty() && name != b"." && name != b".." {
                    let ptr = name_area.as_ptr() as *const libc::c_char;
                    match statx_at(dir_fd, ptr, libc::AT_SYMLINK_NOFOLLOW) {
                        Err(_) => {
                            ctx.bump_error();
                            note(&ctx.unreadable, || here.join(name));
                        }
                        Ok(st) => {
                            let ftype = st.mode & libc::S_IFMT as u16;
                            if ftype == libc::S_IFDIR as u16 {
                                if ctx.opts.one_file_system && st.dev != ctx.root_dev {
                                    note(&ctx.skipped_mounts, || here.join(name));
                                } else {
                                    let mut node =
                                        Node::new(String::from_utf8_lossy(name).into_owned(), true);
                                    node.modified = unix_to_filetime(st.mtime_sec, st.mtime_nsec);
                                    node.attributes = 0x10
                                        | if name.starts_with(b".") {
                                            0x2 // FILE_ATTRIBUTE_HIDDEN: Unix dot-name
                                        } else {
                                            0
                                        };
                                    node.link_count = st.nlink.min(u16::MAX as u64) as u16;
                                    match CString::new(name) {
                                        Ok(cname) => {
                                            dirs.push((cname, node));
                                            tally.dirs += 1;
                                        }
                                        Err(_) => ctx.bump_error(),
                                    }
                                }
                            } else if ftype == libc::S_IFREG as u16 {
                                let mut node =
                                    Node::new(String::from_utf8_lossy(name).into_owned(), false);
                                node.modified = unix_to_filetime(st.mtime_sec, st.mtime_nsec);
                                if name.starts_with(b".") {
                                    node.attributes = 0x2; // FILE_ATTRIBUTE_HIDDEN: Unix dot-name
                                }
                                node.link_count = st.nlink.min(u16::MAX as u64) as u16;
                                let mut size = st.size;
                                let mut alloc = st.blocks.saturating_mul(512);
                                if st.nlink > 1 {
                                    let first = ctx
                                        .seen
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner())
                                        .insert((st.dev, st.ino));
                                    if !first {
                                        size = 0;
                                        alloc = 0;
                                    }
                                }
                                node.size = size;
                                node.allocated = alloc;
                                tally.files += 1;
                                tally.bytes += size;
                                tally.allocated += alloc;
                                files.push(Entry {
                                    node,
                                    children: Vec::new(),
                                });
                            }
                            // Symlinks, sockets, FIFOs, devices: skipped.
                        }
                    }
                }
                off += reclen;
                if tally.files + tally.dirs >= 2048 {
                    ctx.flush(&mut tally);
                    if ctx.cancel.is_cancelled() {
                        cancelled = true;
                        break 'read;
                    }
                }
            }
            ctx.flush(&mut tally);
        }
        ctx.flush(&mut tally);

        let mut out: Vec<Entry> = if cancelled {
            dirs.into_iter()
                .map(|(_, node)| Entry {
                    node,
                    children: Vec::new(),
                })
                .collect()
        } else {
            dirs.into_par_iter()
                .map(|(cname, node)| {
                    if ctx.cancel.is_cancelled() {
                        return Entry {
                            node,
                            children: Vec::new(),
                        };
                    }
                    match open_dir_at(dir_fd, &cname) {
                        Ok(child_fd) => {
                            let child = Chain {
                                parent: Some(here),
                                name: cname.to_bytes(),
                            };
                            let children =
                                read_dir_fd(ctx, child_fd.as_raw_fd(), depth + 1, &child);
                            Entry { node, children }
                        }
                        Err(_) => {
                            // Keep the directory node (like Explorer) with no children.
                            ctx.bump_error();
                            note(&ctx.unreadable, || here.join(cname.to_bytes()));
                            Entry {
                                node,
                                children: Vec::new(),
                            }
                        }
                    }
                })
                .collect()
        };
        out.append(&mut files);
        out
    }
}

// ── Portable walker (non-Linux, and Linux fallback if statx is missing) ────────────────────

mod portable {
    use std::fs;
    use std::io;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, Ordering};

    use rayon::prelude::*;

    #[cfg(windows)]
    use super::win;
    use super::{Entry, WalkOptions, WalkOutput, finish_tree, note, root_entry, take_notes};
    use crate::progress::{CancelToken, Progress};
    use crate::tree::Node;
    #[cfg(unix)]
    use crate::tree::unix_to_filetime;

    #[derive(Default, Clone, Copy)]
    struct Tally {
        files: u64,
        dirs: u64,
        bytes: u64,
        allocated: u64,
    }

    struct Ctx<'a> {
        opts: &'a WalkOptions,
        cancel: &'a CancelToken,
        progress: Option<&'a Progress>,
        errors: AtomicU64,
        #[cfg(windows)]
        cluster: u64,
        #[cfg(unix)]
        root_dev: u64,
        #[cfg(unix)]
        seen_inodes: Mutex<std::collections::HashSet<(u64, u64)>>,
        unreadable: Mutex<Vec<String>>,
        #[cfg(unix)]
        skipped_mounts: Mutex<Vec<String>>,
    }

    impl Ctx<'_> {
        fn bump_error(&self) {
            self.errors.fetch_add(1, Ordering::Relaxed);
            if let Some(p) = self.progress {
                p.add_errors(1);
            }
        }
        fn flush(&self, t: &mut Tally) {
            if let Some(p) = self.progress {
                p.add_counts(t.files, t.dirs, t.bytes, t.allocated);
            }
            *t = Tally::default();
        }
    }

    pub(super) fn walk(
        root: &Path,
        opts: &WalkOptions,
        cancel: &CancelToken,
        progress: Option<&Progress>,
    ) -> io::Result<WalkOutput> {
        let meta = fs::metadata(root)?;
        if !meta.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} is not a directory", root.display()),
            ));
        }
        let ctx = Ctx {
            opts,
            cancel,
            progress,
            errors: AtomicU64::new(0),
            #[cfg(windows)]
            cluster: win::cluster_size(root).unwrap_or(4096),
            #[cfg(unix)]
            root_dev: std::os::unix::fs::MetadataExt::dev(&meta),
            #[cfg(unix)]
            seen_inodes: Mutex::new(std::collections::HashSet::new()),
            unreadable: Mutex::new(Vec::new()),
            #[cfg(unix)]
            skipped_mounts: Mutex::new(Vec::new()),
        };
        let mut root_node = Node::new(root.to_string_lossy().into_owned(), true);
        fill_metadata(&ctx, &mut root_node, &meta);
        let children = read_dir(&ctx, root, 0);
        let tree = finish_tree(root_entry(root_node, children));
        Ok(WalkOutput {
            tree,
            errors: ctx.errors.load(Ordering::Relaxed),
            unreadable: take_notes(ctx.unreadable),
            #[cfg(unix)]
            skipped_mounts: take_notes(ctx.skipped_mounts),
            #[cfg(not(unix))]
            skipped_mounts: Vec::new(),
            cancelled: cancel.is_cancelled(),
        })
    }

    fn read_dir(ctx: &Ctx<'_>, dir: &Path, depth: usize) -> Vec<Entry> {
        if ctx.cancel.is_cancelled() || ctx.opts.max_depth.is_some_and(|m| depth >= m) {
            return Vec::new();
        }
        #[cfg(windows)]
        if let Some((files, dirs)) = list_windows(ctx, dir) {
            return with_subdirs(ctx, files, dirs, depth);
        }
        let iter = match fs::read_dir(dir) {
            Ok(it) => it,
            Err(_) => {
                ctx.bump_error();
                note(&ctx.unreadable, || dir.to_string_lossy().into_owned());
                return Vec::new();
            }
        };
        let mut files = Vec::new();
        let mut dirs = Vec::new();
        let mut tally = Tally::default();
        for item in iter {
            if ctx.cancel.is_cancelled() {
                break;
            }
            let Ok(item) = item else {
                ctx.bump_error();
                continue;
            };
            let Ok(ft) = item.file_type() else {
                ctx.bump_error();
                continue;
            };
            // Symlinks/junctions are not followed and occupy no meaningful space.
            if ft.is_symlink() {
                continue;
            }
            let Ok(meta) = item.metadata() else {
                ctx.bump_error();
                note(&ctx.unreadable, || {
                    item.path().to_string_lossy().into_owned()
                });
                continue;
            };
            let is_dir = ft.is_dir();
            if !is_dir && !ft.is_file() {
                continue; // sockets, FIFOs, devices
            }
            let mut node = Node::new(item.file_name().to_string_lossy().into_owned(), is_dir);
            fill_metadata(ctx, &mut node, &meta);
            if is_dir {
                if skip_dir(ctx, &meta) {
                    #[cfg(unix)]
                    note(&ctx.skipped_mounts, || {
                        item.path().to_string_lossy().into_owned()
                    });
                    continue;
                }
                dirs.push((item.path(), node));
                tally.dirs += 1;
            } else {
                account_file(ctx, &mut node, &meta, &item.path());
                tally.files += 1;
                tally.bytes += node.size;
                tally.allocated += node.allocated;
                files.push(Entry {
                    node,
                    children: Vec::new(),
                });
            }
            if tally.files + tally.dirs >= 2048 {
                ctx.flush(&mut tally);
            }
        }
        ctx.flush(&mut tally);

        with_subdirs(ctx, files, dirs, depth)
    }

    fn with_subdirs(
        ctx: &Ctx<'_>,
        mut files: Vec<Entry>,
        dirs: Vec<(PathBuf, Node)>,
        depth: usize,
    ) -> Vec<Entry> {
        let mut out: Vec<Entry> = dirs
            .into_par_iter()
            .map(|(path, node)| {
                let children = if ctx.cancel.is_cancelled() {
                    Vec::new()
                } else {
                    read_dir(ctx, &path, depth + 1)
                };
                Entry { node, children }
            })
            .collect();
        out.append(&mut files);
        out
    }

    /// The Windows listing with each file's allocation, which `std::fs::read_dir` leaves out.
    /// `None` when the drive does not offer it.
    #[cfg(windows)]
    fn list_windows(ctx: &Ctx<'_>, dir: &Path) -> Option<(Vec<Entry>, Vec<(PathBuf, Node)>)> {
        let mut files = Vec::new();
        let mut dirs = Vec::new();
        let mut tally = Tally::default();
        let listed = win::list_dir(dir, |item| {
            if ctx.cancel.is_cancelled() {
                return false;
            }
            // Links are not followed and occupy no meaningful space.
            if item.is_link {
                return true;
            }
            let is_dir = item.attributes & 0x10 != 0;
            let mut node = Node::new(item.name.to_string_lossy().into_owned(), is_dir);
            node.modified = item.modified;
            node.attributes = item.attributes;
            if is_dir {
                dirs.push((dir.join(&item.name), node));
                tally.dirs += 1;
            } else {
                // Files compressed with `compact /exe` look like ordinary files, except that
                // the listing says they occupy nothing.
                let hidden_saving = item.allocated == 0 && item.size > 0;
                node.size = item.size;
                node.allocated = allocated(ctx, &node, hidden_saving, || dir.join(&item.name));
                tally.files += 1;
                tally.bytes += node.size;
                tally.allocated += node.allocated;
                files.push(Entry {
                    node,
                    children: Vec::new(),
                });
            }
            if tally.files + tally.dirs >= 2048 {
                ctx.flush(&mut tally);
            }
            true
        });
        if listed.is_err() && files.is_empty() && dirs.is_empty() {
            return None;
        }
        if listed.is_err() {
            ctx.bump_error();
            note(&ctx.unreadable, || dir.to_string_lossy().into_owned());
        }
        ctx.flush(&mut tally);
        Some((files, dirs))
    }

    #[cfg(windows)]
    fn allocated(ctx: &Ctx, node: &Node, ask: bool, path: impl FnOnce() -> PathBuf) -> u64 {
        const SPARSE: u32 = 0x200;
        const REPARSE: u32 = 0x400;
        const COMPRESSED: u32 = 0x800;
        let used = if ask || node.attributes & (SPARSE | REPARSE | COMPRESSED) != 0 {
            win::compressed_size(&path()).unwrap_or(node.size)
        } else {
            node.size
        };
        used.div_ceil(ctx.cluster) * ctx.cluster
    }

    #[cfg(unix)]
    fn fill_metadata(_ctx: &Ctx, node: &mut Node, meta: &fs::Metadata) {
        use std::os::unix::fs::MetadataExt;
        node.modified = unix_to_filetime(meta.mtime(), meta.mtime_nsec() as u32);
        if meta.is_dir() {
            node.attributes = 0x10;
        }
        if node.name.starts_with('.') {
            node.attributes |= 0x2; // FILE_ATTRIBUTE_HIDDEN: Unix dot-name
        }
    }

    #[cfg(unix)]
    fn skip_dir(ctx: &Ctx, meta: &fs::Metadata) -> bool {
        use std::os::unix::fs::MetadataExt;
        ctx.opts.one_file_system && meta.dev() != ctx.root_dev
    }

    #[cfg(unix)]
    fn account_file(ctx: &Ctx, node: &mut Node, meta: &fs::Metadata, _path: &Path) {
        use std::os::unix::fs::MetadataExt;
        node.link_count = meta.nlink().min(u16::MAX as u64) as u16;
        if meta.nlink() > 1
            && !ctx
                .seen_inodes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert((meta.dev(), meta.ino()))
        {
            return; // Another link already carries this inode's size.
        }
        node.size = meta.len();
        node.allocated = meta.blocks() * 512;
    }

    #[cfg(windows)]
    fn fill_metadata(_ctx: &Ctx, node: &mut Node, meta: &fs::Metadata) {
        use std::os::windows::fs::MetadataExt;
        node.modified = meta.last_write_time();
        node.attributes = meta.file_attributes();
    }

    #[cfg(windows)]
    fn skip_dir(_ctx: &Ctx, _meta: &fs::Metadata) -> bool {
        false
    }

    #[cfg(windows)]
    fn account_file(ctx: &Ctx, node: &mut Node, meta: &fs::Metadata, path: &Path) {
        node.size = meta.len();
        node.allocated = allocated(ctx, node, false, || path.to_path_buf());
    }

    #[cfg(not(any(unix, windows)))]
    fn fill_metadata(_ctx: &Ctx, _node: &mut Node, _meta: &fs::Metadata) {}
    #[cfg(not(any(unix, windows)))]
    fn skip_dir(_ctx: &Ctx, _meta: &fs::Metadata) -> bool {
        false
    }
    #[cfg(not(any(unix, windows)))]
    fn account_file(_ctx: &Ctx, node: &mut Node, meta: &fs::Metadata, _path: &Path) {
        node.size = meta.len();
        node.allocated = meta.len();
    }
}

#[cfg(windows)]
pub(crate) mod win {
    use std::ffi::OsString;
    use std::io;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use std::path::{Component, Path};

    use windows_sys::Win32::Foundation::ERROR_NO_MORE_FILES;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FULL_DIR_INFO, FILE_LIST_DIRECTORY, FileFullDirectoryInfo,
        GetCompressedFileSizeW, GetDiskFreeSpaceW, GetFileInformationByHandleEx, INVALID_FILE_SIZE,
    };

    pub struct DirItem {
        pub name: OsString,
        pub size: u64,
        pub allocated: u64,
        pub modified: u64,
        pub attributes: u32,
        /// A symbolic link, junction or mount point.
        pub is_link: bool,
    }

    /// Call `each` for every entry of a folder until it returns false.
    pub fn list_dir(dir: &Path, mut each: impl FnMut(DirItem) -> bool) -> io::Result<()> {
        const REPARSE_POINT: u32 = 0x400;
        const NAME_SURROGATE: u32 = 0x2000_0000;
        const NAME_OFFSET: usize = std::mem::offset_of!(FILE_FULL_DIR_INFO, FileName);
        let handle = std::fs::OpenOptions::new()
            .access_mode(FILE_LIST_DIRECTORY)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(dir)?;
        // u64 keeps the records aligned.
        let mut buf = vec![0u64; 8 << 10];
        let size = size_of_val(&buf[..]);
        loop {
            // SAFETY: the handle is open and buf is writable for `size` bytes.
            let ok = unsafe {
                GetFileInformationByHandleEx(
                    handle.as_raw_handle(),
                    FileFullDirectoryInfo,
                    buf.as_mut_ptr().cast(),
                    size as u32,
                )
            };
            if ok == 0 {
                let error = io::Error::last_os_error();
                return match error.raw_os_error() {
                    Some(code) if code == ERROR_NO_MORE_FILES as i32 => Ok(()),
                    _ => Err(error),
                };
            }
            let mut offset = 0usize;
            loop {
                if offset + size_of::<FILE_FULL_DIR_INFO>() > size {
                    return Err(io::Error::from(io::ErrorKind::InvalidData));
                }
                // SAFETY: the record lies inside buf (checked above) and is 8-byte aligned, as
                // the system lays them out.
                let (info, name) = unsafe {
                    let at = buf.as_ptr().cast::<u8>().add(offset);
                    (&*at.cast::<FILE_FULL_DIR_INFO>(), at.add(NAME_OFFSET))
                };
                let len = info.FileNameLength as usize;
                if offset + NAME_OFFSET + len > size {
                    return Err(io::Error::from(io::ErrorKind::InvalidData));
                }
                // SAFETY: the name lies inside buf (checked above) and is 2-byte aligned.
                let name = unsafe { std::slice::from_raw_parts(name.cast::<u16>(), len / 2) };
                if name != [46] && name != [46, 46] {
                    let link = info.FileAttributes & REPARSE_POINT != 0
                        // For reparse points this field holds the tag.
                        && info.EaSize & NAME_SURROGATE != 0;
                    let more = each(DirItem {
                        name: OsString::from_wide(name),
                        size: info.EndOfFile as u64,
                        allocated: info.AllocationSize as u64,
                        modified: info.LastWriteTime as u64,
                        attributes: info.FileAttributes,
                        is_link: link,
                    });
                    if !more {
                        return Ok(());
                    }
                }
                if info.NextEntryOffset == 0 {
                    break;
                }
                offset += info.NextEntryOffset as usize;
            }
        }
    }

    /// NUL-terminated UTF-16, with the `\\?\` prefix when the path is too long for Win32.
    pub fn wide(p: &Path) -> Vec<u16> {
        let raw: Vec<u16> = p.as_os_str().encode_wide().collect();
        let prefix = if raw.len() < 240 || raw.starts_with(&[92, 92, 63, 92]) {
            ""
        } else if raw.starts_with(&[92, 92]) {
            r"\\?\UNC"
        } else {
            r"\\?\"
        };
        let raw = if prefix.ends_with('C') {
            &raw[1..]
        } else {
            &raw[..]
        };
        prefix
            .encode_utf16()
            .chain(raw.iter().copied())
            .chain(Some(0))
            .collect()
    }

    pub fn cluster_size(path: &Path) -> io::Result<u64> {
        let root: std::path::PathBuf = path
            .components()
            .take_while(|c| matches!(c, Component::Prefix(_) | Component::RootDir))
            .collect();
        let (mut spc, mut bps, mut free, mut total) = (0u32, 0u32, 0u32, 0u32);
        let ok = unsafe {
            GetDiskFreeSpaceW(
                wide(&root).as_ptr(),
                &mut spc,
                &mut bps,
                &mut free,
                &mut total,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(spc as u64 * bps as u64)
    }

    pub fn compressed_size(path: &Path) -> Option<u64> {
        let mut high = 0u32;
        let low = unsafe { GetCompressedFileSizeW(wide(path).as_ptr(), &mut high) };
        if low == INVALID_FILE_SIZE && io::Error::last_os_error().raw_os_error() != Some(0) {
            return None;
        }
        Some(((high as u64) << 32) | low as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    fn temp_root(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "saffron-engine-walk-{}-{}-{}",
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
    fn walks_a_temp_tree_and_matches_progress() {
        let root = temp_root("basic");
        fs::create_dir_all(root.join("a/b")).unwrap();
        fs::write(root.join("a/one.txt"), vec![0u8; 1000]).unwrap();
        fs::write(root.join("a/b/two.bin"), vec![0u8; 3000]).unwrap();
        fs::write(root.join("top.log"), b"hi").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("top.log"), root.join("link.log")).unwrap();

        let progress = Progress::new();
        let cancel = CancelToken::new();
        let out = walk(&root, &WalkOptions::default(), &cancel, Some(&progress)).unwrap();
        let snap = progress.snapshot();
        let _ = fs::remove_dir_all(&root);

        assert_eq!(out.errors, 0);
        assert!(!out.cancelled);
        let r = out.tree.node(out.tree.root);
        assert_eq!((r.size, r.files, r.dirs), (4002, 3, 2));
        assert!(r.allocated >= r.size);
        let b = out.tree.find("a/b").unwrap();
        assert_eq!(out.tree.node(b).size, 3000);
        assert_eq!((snap.files, snap.dirs, snap.bytes), (3, 2, 4002));
        assert_eq!(snap.allocated, r.allocated);
        // Symlink was skipped.
        assert!(out.tree.find("link.log").is_none());
    }

    #[cfg(windows)]
    #[test]
    fn windows_listing_matches_std() {
        let root = temp_root("list");
        for i in 0..700 {
            fs::write(
                root.join(format!("a rather long file name {i}.txt")),
                b"12345",
            )
            .unwrap();
        }
        fs::create_dir(root.join("sub")).unwrap();
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .args([root.join("junction"), root.join("sub")])
            .output()
            .unwrap();
        assert!(made.status.success());
        let mut seen = Vec::new();
        win::list_dir(&root, |item| {
            seen.push((
                item.name,
                item.attributes,
                item.size,
                item.modified,
                item.is_link,
            ));
            true
        })
        .unwrap();
        use std::os::windows::fs::MetadataExt;
        let mut expected: Vec<_> = fs::read_dir(&root)
            .unwrap()
            .map(|e| {
                let e = e.unwrap();
                let m = e.metadata().unwrap();
                let link = m.is_symlink();
                (
                    e.file_name(),
                    m.file_attributes(),
                    m.len(),
                    m.last_write_time(),
                    link,
                )
            })
            .collect();
        seen.sort();
        expected.sort();
        assert_eq!(seen, expected);
        assert!(win::list_dir(&root.join("missing"), |_| true).is_err());
        let out = walk(&root, &WalkOptions::default(), &CancelToken::new(), None).unwrap();
        assert_eq!(out.tree.node(0).files, 700);
        assert!(out.tree.find("junction").is_none());
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn hardlinks_count_once_and_sparse_files_report_blocks() {
        let root = temp_root("links");
        fs::write(root.join("orig.dat"), vec![1u8; 10_000]).unwrap();
        fs::hard_link(root.join("orig.dat"), root.join("hard.dat")).unwrap();
        // Sparse file with a hole: logical 1 MiB, allocated far less.
        let sparse = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(root.join("sparse.img"))
            .unwrap();
        sparse.set_len(1024 * 1024).unwrap();
        drop(sparse);

        let cancel = CancelToken::new();
        let out = walk(&root, &WalkOptions::default(), &cancel, None).unwrap();
        let _ = fs::remove_dir_all(&root);

        let orig = out.tree.find("orig.dat").unwrap();
        let hard = out.tree.find("hard.dat").unwrap();
        assert_eq!(out.tree.node(orig).link_count, 2);
        assert_eq!(out.tree.node(hard).link_count, 2);
        assert_eq!(
            out.tree.node(orig).size + out.tree.node(hard).size,
            10_000,
            "hardlink data counted once"
        );
        let sp = out.tree.node(out.tree.find("sparse.img").unwrap());
        assert_eq!(sp.size, 1024 * 1024);
        assert!(
            sp.allocated < sp.size / 4 || sp.allocated == 0,
            "sparse allocated {} should be much smaller than {}",
            sp.allocated,
            sp.size
        );
        let root_node = out.tree.node(out.tree.root);
        assert_eq!(root_node.files, 3);
        assert_eq!(root_node.size, 10_000 + 1024 * 1024);
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_directory_is_kept_and_counted_as_error() {
        use std::os::unix::fs::PermissionsExt;
        if unsafe { libc::geteuid() } == 0 {
            return; // root bypasses permission checks
        }
        let root = temp_root("perm");
        let locked = root.join("locked");
        fs::create_dir_all(&locked).unwrap();
        fs::write(locked.join("inside.txt"), b"x").unwrap();
        fs::write(root.join("ok.txt"), b"ok").unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();

        let cancel = CancelToken::new();
        let out = walk(&root, &WalkOptions::default(), &cancel, None).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        let _ = fs::remove_dir_all(&root);

        assert!(out.errors >= 1, "errors: {}", out.errors);
        let locked_id = out.tree.find("locked").expect("locked dir node kept");
        assert_eq!(out.tree.node(locked_id).size, 0);
        assert_eq!(out.tree.node(out.tree.root).files, 1);
    }

    #[test]
    fn max_depth_limits_descent() {
        let root = temp_root("depth");
        fs::create_dir_all(root.join("a/b/c")).unwrap();
        fs::write(root.join("a/b/c/deep.bin"), b"12345").unwrap();
        fs::write(root.join("a/one.txt"), b"12").unwrap();

        let cancel = CancelToken::new();
        let shallow = walk(
            &root,
            &WalkOptions {
                max_depth: Some(1),
                ..Default::default()
            },
            &cancel,
            None,
        )
        .unwrap();
        assert_eq!(shallow.tree.node(shallow.tree.root).files, 0);
        assert_eq!(shallow.tree.node(shallow.tree.root).dirs, 1);
        let one = walk(
            &root,
            &WalkOptions {
                max_depth: Some(2),
                ..Default::default()
            },
            &cancel,
            None,
        )
        .unwrap();
        assert_eq!(one.tree.node(one.tree.root).files, 1);
        assert_eq!(one.tree.node(one.tree.root).dirs, 2);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cancelled_scan_returns_partial_tree_quickly() {
        let root = temp_root("cancel");
        for i in 0..20 {
            fs::create_dir_all(root.join(format!("d{i}"))).unwrap();
            fs::write(root.join(format!("d{i}/f.txt")), b"x").unwrap();
        }
        let cancel = CancelToken::new();
        cancel.cancel();
        let out = walk(&root, &WalkOptions::default(), &cancel, None).unwrap();
        let _ = fs::remove_dir_all(&root);
        assert!(out.cancelled);
        assert_eq!(out.tree.node(out.tree.root).files, 0);
        assert_eq!(out.tree.len(), 1);
    }

    #[test]
    fn rejects_non_directory_root() {
        let root = temp_root("file");
        let file = root.join("f.txt");
        fs::write(&file, b"x").unwrap();
        let cancel = CancelToken::new();
        let err = walk(&file, &WalkOptions::default(), &cancel, None).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        let _ = fs::remove_dir_all(&root);
    }
}
