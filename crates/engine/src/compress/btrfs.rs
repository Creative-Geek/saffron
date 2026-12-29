//! Linux: compressing existing files on btrfs through its defragment ioctl.
//!
//! Rewriting a file stops it from sharing data with snapshots and reflinked copies, which can
//! *use* space, so files with shared data are left alone.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use crate::jobs::Control;

use super::{Backend, Codec, Context, FileResult, Operation, Plan, Storage, worth_compressing};

const BTRFS_MAGIC: i64 = 0x9123_683E;

const DEFRAG_RANGE: libc::c_ulong = 0x4030_9410;
const DEFRAG_COMPRESS: u64 = 1;
const DEFRAG_START_IO: u64 = 2;
const DEFRAG_NOCOMPRESS: u64 = 8;

#[repr(C)]
struct DefragArgs {
    start: u64,
    len: u64,
    flags: u64,
    extent_thresh: u32,
    compress_type: u32,
    unused: [u32; 4],
}

const FIEMAP: libc::c_ulong = 0xC020_660B;
const FIEMAP_FLAG_SYNC: u32 = 1;
const EXTENT_LAST: u32 = 0x1;
const EXTENT_ENCODED: u32 = 0x8;
const EXTENT_INLINE: u32 = 0x200;
const EXTENT_SHARED: u32 = 0x2000;
const EXTENTS: usize = 256;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Extent {
    logical: u64,
    physical: u64,
    length: u64,
    reserved64: [u64; 2],
    flags: u32,
    reserved: [u32; 3],
}

#[repr(C)]
struct Fiemap {
    start: u64,
    length: u64,
    flags: u32,
    mapped: u32,
    count: u32,
    reserved: u32,
    extents: [Extent; EXTENTS],
}

const GETFLAGS: libc::c_ulong = 0x8008_6601;
const NOCOW_FL: libc::c_long = 0x0080_0000;

fn statfs(path: &Path) -> io::Result<libc::statfs> {
    let path = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    // SAFETY: path is NUL-terminated and st is a plain C struct.
    unsafe {
        let mut st: libc::statfs = std::mem::zeroed();
        if libc::statfs(path.as_ptr(), &mut st) != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(st)
    }
}

/// Whether the running kernel is at least `major.minor`.
fn kernel_at_least(major: u32, minor: u32) -> bool {
    let release = std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default();
    let mut numbers = release
        .split(|c: char| !c.is_ascii_digit())
        .map(|n| n.parse::<u32>().unwrap_or(0));
    (numbers.next().unwrap_or(0), numbers.next().unwrap_or(0)) >= (major, minor)
}

pub fn support(path: &Path) -> Result<Backend, String> {
    let st = statfs(path).map_err(|e| format!("This drive could not be checked: {e}"))?;
    if st.f_type as i64 == BTRFS_MAGIC {
        return Ok(Backend::Btrfs {
            uncompress: kernel_at_least(6, 17),
        });
    }
    let name = match st.f_type as i64 {
        0xEF53 => "ext4",
        0x5846_5342 => "XFS",
        0x2FC1_2FC1 => return Err("ZFS sets compression for a whole dataset".into()),
        0xCA45_1A4E => "bcachefs",
        0xF2F5_2010 => "F2FS",
        0x0102_1994 => "In-memory",
        0x6969 | 0xFF53_4D42 | 0xFE53_4D42 => "Network",
        0x4D44 | 0x2011_BAB0 => "FAT",
        0x5346_544E | 0x7366_746E => "NTFS (on Linux)",
        _ => "These",
    };
    Err(format!(
        "{name} drives can't compress single files. On Linux this needs btrfs."
    ))
}

pub fn free_space(path: &Path) -> Option<u64> {
    let file = File::open(path).ok()?;
    // Freed space only shows after the pending writes are committed.
    // SAFETY: file is open.
    unsafe { libc::syncfs(file.as_raw_fd()) };
    let st = statfs(path).ok()?;
    Some(st.f_bfree as u64 * st.f_bsize as u64)
}

/// btrfs only tells the uncompressed size.
pub fn size_on_disk(_path: &Path) -> Option<u64> {
    None
}

const PROPERTY: &std::ffi::CStr = c"btrfs.compression";

fn set_property(path: &Path, codec: Option<Codec>) {
    let Ok(file) = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    else {
        return;
    };
    // SAFETY: file is open; the name is NUL-terminated and the value valid for its length.
    unsafe {
        match codec {
            Some(codec) => {
                let value = codec.id();
                libc::fsetxattr(
                    file.as_raw_fd(),
                    PROPERTY.as_ptr(),
                    value.as_ptr().cast(),
                    value.len(),
                    0,
                );
            }
            None => {
                libc::fremovexattr(file.as_raw_fd(), PROPERTY.as_ptr());
            }
        }
    }
}

/// Folders pass the property on to files created in them.
pub fn prepare_folders(plan: &Plan, operation: Operation, control: &Control) {
    let codec = match operation {
        Operation::Compress {
            codec,
            new_files: true,
        } => Some(codec),
        Operation::Compress { .. } => return,
        Operation::Uncompress => None,
    };
    for folder in plan.folders() {
        if control.is_stopped() {
            return;
        }
        set_property(&folder, codec);
    }
}

/// Subvolumes count as drives of their own but share the space, so all btrfs is one.
pub fn drive(_path: &Path) -> (String, Storage) {
    ("btrfs".into(), Storage::OneTask)
}

pub fn worker_count(_roots: &[PathBuf], _operation: Operation) -> usize {
    // The kernel compresses on all cores by itself; a second worker keeps small files flowing.
    std::thread::available_parallelism().map_or(1, |n| n.get().min(2))
}

fn classify(error: io::Error) -> FileResult {
    match error.raw_os_error() {
        Some(libc::ENOENT | libc::ENOTDIR | libc::ELOOP) => FileResult::Gone,
        Some(libc::EACCES | libc::EPERM) => FileResult::Denied,
        Some(libc::ETXTBSY | libc::EBUSY | libc::EAGAIN) => FileResult::InUse,
        Some(libc::ENOSPC | libc::EDQUOT) => FileResult::Fatal("The drive is full".into()),
        Some(libc::EROFS) => FileResult::Special,
        Some(libc::ENOTTY | libc::EOPNOTSUPP) => {
            FileResult::Fatal("This drive or Linux version does not support it".into())
        }
        _ => FileResult::Failed(error),
    }
}

pub fn process(path: &Path, context: &Context) -> FileResult {
    let result = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(path)
        .and_then(|file| process_open(path, &file, context));
    result.unwrap_or_else(classify)
}

fn process_open(path: &Path, file: &File, context: &Context) -> io::Result<FileResult> {
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Ok(FileResult::Special);
    }
    if meta.nlink() > 1 && !context.claim((meta.dev(), meta.ino())) {
        return Ok(FileResult::Already);
    }
    // Files marked "no copy on write" (often databases and VM disks) cannot be compressed.
    let mut flags: libc::c_long = 0;
    // SAFETY: file is open and flags is writable.
    if unsafe { libc::ioctl(file.as_raw_fd(), GETFLAGS as _, &mut flags) } == 0
        && flags & NOCOW_FL != 0
    {
        return Ok(FileResult::Special);
    }
    let extents = Extents::of(file)?;
    if extents.shared {
        return Ok(FileResult::Shared);
    }
    let (flags, codec) = match context.operation {
        Operation::Compress { codec, .. } => {
            if !extents.plain {
                return Ok(FileResult::Already);
            }
            let modified = (meta.mtime() as u64)
                .wrapping_mul(1_000_000_000)
                .wrapping_add(meta.mtime_nsec() as u64);
            if context.known.contains(path, meta.len(), modified, codec) {
                return Ok(FileResult::Incompressible);
            }
            if !worth_compressing(file, meta.len())? {
                context.known.insert(path, meta.len(), modified, codec);
                return Ok(FileResult::Incompressible);
            }
            let kind = match codec {
                Codec::Lzo => 2,
                Codec::Zstd => 3,
                _ => return Err(io::Error::other("not a btrfs compression method")),
            };
            (DEFRAG_COMPRESS, kind)
        }
        Operation::Uncompress => {
            set_property(path, None);
            if !extents.compressed {
                return Ok(FileResult::Already);
            }
            (DEFRAG_NOCOMPRESS, 0)
        }
    };
    let args = DefragArgs {
        start: 0,
        len: u64::MAX,
        flags: flags | DEFRAG_START_IO,
        extent_thresh: u32::MAX,
        compress_type: codec,
        unused: [0; 4],
    };
    // SAFETY: args matches struct btrfs_ioctl_defrag_range_args.
    if unsafe { libc::ioctl(file.as_raw_fd(), DEFRAG_RANGE as _, &args) } < 0 {
        return Err(io::Error::last_os_error());
    }
    // btrfs reports the uncompressed size for compressed files, so the saving is measured on the
    // whole drive instead.
    Ok(FileResult::Changed {
        before: 0,
        after: 0,
    })
}

#[derive(Debug, Default, PartialEq)]
struct Extents {
    /// Some data is stored uncompressed.
    plain: bool,
    compressed: bool,
    /// Some data is shared with a snapshot or a reflinked copy.
    shared: bool,
}

impl Extents {
    fn of(file: &File) -> io::Result<Self> {
        let mut out = Extents::default();
        let mut start = 0u64;
        loop {
            let mut map = Box::new(Fiemap {
                start,
                length: u64::MAX - start,
                flags: FIEMAP_FLAG_SYNC,
                mapped: 0,
                count: EXTENTS as u32,
                reserved: 0,
                extents: [Extent::default(); EXTENTS],
            });
            // SAFETY: map matches struct fiemap followed by `count` extents.
            if unsafe { libc::ioctl(file.as_raw_fd(), FIEMAP as _, &mut *map) } < 0 {
                return Err(io::Error::last_os_error());
            }
            let extents = &map.extents[..(map.mapped as usize).min(EXTENTS)];
            for e in extents {
                out.shared |= e.flags & EXTENT_SHARED != 0;
                if e.flags & EXTENT_ENCODED != 0 {
                    out.compressed = true;
                } else if e.flags & EXTENT_INLINE == 0 {
                    out.plain = true;
                }
            }
            match extents.last() {
                Some(last) if last.flags & EXTENT_LAST == 0 && !out.shared => {
                    start = last.logical + last.length;
                }
                _ => return Ok(out),
            }
        }
    }
}
