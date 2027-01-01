//! Windows: per-file compression through the Windows Overlay Filter (WOF), as `compact /exe`.

use std::collections::HashSet;
use std::fs::{File, FileTimes, Metadata, OpenOptions, TryLockError};
use std::io;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl::*;

use super::{
    Backend, Codec, Context, FileResult, Operation, Plan, Storage, plan, worth_compressing,
};
use crate::jobs::Control;
use crate::walk::win::{compressed_size, wide};

const FILE_READ_ONLY_VOLUME: u32 = 0x0008_0000;
const WOF_CURRENT_VERSION: u32 = 1;
const WOF_PROVIDER_FILE: u32 = 2;
const FILE_PROVIDER_CURRENT_VERSION: u32 = 1;

/// The root of the volume holding `path`, NUL-terminated.
fn volume_root(path: &Path) -> Option<Vec<u16>> {
    let mut root = vec![0u16; 32768];
    // SAFETY: both buffers are valid for the lengths passed.
    let ok =
        unsafe { GetVolumePathNameW(wide(path).as_ptr(), root.as_mut_ptr(), root.len() as u32) };
    root.truncate(root.iter().position(|&c| c == 0)? + 1);
    (ok != 0).then_some(root)
}

pub fn support(path: &Path) -> Result<Backend, String> {
    let network = || Err("Files on a network drive can't be compressed".to_string());
    // Before anything that waits for the server.
    if path.to_string_lossy().starts_with(r"\\") && !path.to_string_lossy().starts_with(r"\\?\") {
        return network();
    }
    let unknown = || "This drive could not be checked".to_string();
    let root = volume_root(path).ok_or_else(unknown)?;
    let mut name = [0u16; 32];
    let mut flags = 0u32;
    // SAFETY: the buffers are valid for the lengths passed.
    let ok = unsafe {
        GetVolumeInformationW(
            root.as_ptr(),
            null_mut(),
            0,
            null_mut(),
            null_mut(),
            &mut flags,
            name.as_mut_ptr(),
            name.len() as u32,
        )
    };
    if ok == 0 {
        return Err(unknown());
    }
    let end = name.iter().position(|&c| c == 0).unwrap_or(name.len());
    let name = String::from_utf16_lossy(&name[..end]);
    // SAFETY: root is NUL-terminated.
    if unsafe { GetDriveTypeW(root.as_ptr()) } == 4 {
        return network();
    }
    if name != "NTFS" {
        return Err(format!("{name} drives don't support this. It needs NTFS."));
    }
    if flags & FILE_READ_ONLY_VOLUME != 0 {
        return Err("This drive is read-only".into());
    }
    Ok(Backend::Wof)
}

pub fn free_space(_path: &Path) -> Option<u64> {
    // Sizes are known per file, which is more exact than free space.
    None
}

pub fn size_on_disk(path: &Path) -> Option<u64> {
    compressed_size(path)
}

pub fn prepare_folders(_plan: &Plan, _operation: Operation, _control: &Control) {}

fn has_seek_penalty(root: &[u16]) -> Option<bool> {
    let mut volume = [0u16; 64];
    // SAFETY: root is NUL-terminated and volume is writable for its length.
    let ok = unsafe {
        GetVolumeNameForVolumeMountPointW(root.as_ptr(), volume.as_mut_ptr(), volume.len() as u32)
    };
    let end = volume.iter().position(|&c| c == 0)?;
    if ok == 0 || end == 0 {
        return None;
    }
    // Without the trailing backslash this names the volume itself, not its root folder.
    let name = String::from_utf16_lossy(&volume[..end - 1]);
    let file = OpenOptions::new()
        .access_mode(0)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(name)
        .ok()?;
    let query = STORAGE_PROPERTY_QUERY {
        PropertyId: StorageDeviceSeekPenaltyProperty,
        QueryType: PropertyStandardQuery,
        AdditionalParameters: [0],
    };
    // SAFETY: a plain C struct.
    let mut result: DEVICE_SEEK_PENALTY_DESCRIPTOR = unsafe { std::mem::zeroed() };
    let mut bytes = 0;
    // SAFETY: the pointers and sizes describe the two structs above.
    let ok = unsafe {
        DeviceIoControl(
            file.as_raw_handle(),
            IOCTL_STORAGE_QUERY_PROPERTY,
            (&raw const query).cast(),
            size_of_val(&query) as u32,
            (&raw mut result).cast(),
            size_of_val(&result) as u32,
            &mut bytes,
            null_mut(),
        )
    };
    let needed = std::mem::offset_of!(DEVICE_SEEK_PENALTY_DESCRIPTOR, IncursSeekPenalty) + 1;
    (ok != 0 && bytes as usize >= needed).then_some(result.IncursSeekPenalty)
}

pub fn drive(path: &Path) -> (String, Storage) {
    let Some(root) = volume_root(path) else {
        return (String::new(), Storage::Hdd);
    };
    let storage = if has_seek_penalty(&root) == Some(false) {
        Storage::Ssd
    } else {
        Storage::Hdd
    };
    (String::from_utf16_lossy(&root).to_lowercase(), storage)
}

/// Files of one task to work on at once. Other tasks add theirs, up to what the processor can
/// take. Hard disks get fewer, because every file is a seek; LZX is slow enough for two.
pub fn worker_count(roots: &[PathBuf], operation: Operation) -> usize {
    let lzx = matches!(
        operation,
        Operation::Compress {
            codec: Codec::Lzx,
            ..
        }
    );
    let cpus = std::thread::available_parallelism().map_or(1, usize::from);
    let volumes: Option<HashSet<Vec<u16>>> = roots.iter().map(|p| volume_root(p)).collect();
    let fast =
        |volumes: HashSet<Vec<u16>>| volumes.iter().all(|v| has_seek_penalty(v) == Some(false));
    let most = match volumes.is_some_and(fast) {
        true => 4,
        false if lzx => 2,
        false => 1,
    };
    cpus.min(most)
}

fn classify(error: io::Error) -> FileResult {
    match error.raw_os_error().map(|code| code as u32) {
        Some(ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND | ERROR_DELETE_PENDING) => {
            FileResult::Gone
        }
        Some(
            ERROR_SHARING_VIOLATION
            | ERROR_LOCK_VIOLATION
            | ERROR_USER_MAPPED_FILE
            | ERROR_SHARING_PAUSED,
        ) => FileResult::InUse,
        Some(ERROR_ACCESS_DENIED | ERROR_PRIVILEGE_NOT_HELD) => FileResult::Denied,
        Some(ERROR_COMPRESSION_NOT_BENEFICIAL) => FileResult::Incompressible,
        Some(ERROR_DISK_FULL | ERROR_HANDLE_DISK_FULL) => {
            FileResult::Fatal("The drive is full".into())
        }
        Some(ERROR_WRITE_PROTECT) => FileResult::Fatal("The drive is read-only".into()),
        Some(ERROR_INVALID_FUNCTION | ERROR_NOT_SUPPORTED) => {
            FileResult::Fatal("This drive does not support Windows file compression".into())
        }
        _ => FileResult::Failed(error),
    }
}

pub fn process(path: &Path, context: &Context) -> FileResult {
    // Checked again here because this is the last stop before a file is changed.
    if plan::in_system_folder(&path.to_string_lossy()) {
        return FileResult::Special;
    }
    let file = match OpenOptions::new()
        .access_mode(FILE_READ_DATA | FILE_WRITE_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ)
        // A link that replaced the file since the scan is opened itself, not its target.
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
    {
        Ok(file) => file,
        Err(e) => return classify(e),
    };
    match file.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => return FileResult::InUse,
        Err(TryLockError::Error(e)) => return classify(e),
    }
    // Everything below looks at the open, locked file, not at what the scan saw.
    let result = file
        .metadata()
        .and_then(|meta| process_open(path, &file, &meta, context));
    result.unwrap_or_else(classify)
}

fn process_open(
    path: &Path,
    file: &File,
    meta: &Metadata,
    context: &Context,
) -> io::Result<FileResult> {
    const SPECIAL: u32 = FILE_ATTRIBUTE_READONLY
        | FILE_ATTRIBUTE_SYSTEM
        | FILE_ATTRIBUTE_TEMPORARY
        | FILE_ATTRIBUTE_COMPRESSED
        | FILE_ATTRIBUTE_ENCRYPTED
        | FILE_ATTRIBUTE_OFFLINE
        | FILE_ATTRIBUTE_RECALL_ON_OPEN
        | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS;
    let attributes = meta.file_attributes();
    if !meta.is_file() {
        return Ok(FileResult::Special);
    }
    let compressed = is_compressed(file)?;
    if let Operation::Compress { .. } = context.operation {
        if compressed {
            return Ok(FileResult::Already);
        }
        if attributes & (SPECIAL | FILE_ATTRIBUTE_SPARSE_FILE | FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return Ok(FileResult::Special);
        }
        if meta.len() == 0 {
            return Ok(FileResult::Incompressible);
        }
    } else if !compressed {
        return Ok(FileResult::Already);
    }
    if let Some(id) = hard_link_id(file)?
        && !context.claim(id)
    {
        return Ok(FileResult::Already);
    }

    let before = compressed_size(path).unwrap_or(meta.len());
    let changed = match context.operation {
        Operation::Compress { codec, .. } => {
            let (size, modified) = (meta.len(), meta.last_write_time());
            if context.known.contains(path, size, modified, codec) {
                return Ok(FileResult::Incompressible);
            }
            let changed = worth_compressing(file, size)? && set_backing(file, codec)?;
            if !changed {
                context.known.insert(path, size, modified, codec);
            }
            changed
        }
        Operation::Uncompress => {
            control_code(file, FSCTL_DELETE_EXTERNAL_BACKING, &[], &mut [])?;
            true
        }
    };
    // Reading and rewriting the data is not a use or an edit of the file.
    let mut times = FileTimes::new();
    if let Ok(t) = meta.accessed() {
        times = times.set_accessed(t);
    }
    if let Ok(t) = meta.modified() {
        times = times.set_modified(t);
    }
    let _ = file.set_times(times);
    if !changed {
        return Ok(FileResult::Incompressible);
    }
    let after = compressed_size(path).unwrap_or(before);
    Ok(FileResult::Changed { before, after })
}

/// Volume and file number of a file with more than one name.
fn hard_link_id(file: &File) -> io::Result<Option<(u64, u64)>> {
    // SAFETY: a plain C struct filled in for an open handle.
    let info = unsafe {
        let mut info: BY_HANDLE_FILE_INFORMATION = std::mem::zeroed();
        if GetFileInformationByHandle(file.as_raw_handle(), &mut info) == 0 {
            return Err(io::Error::last_os_error());
        }
        info
    };
    let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
    Ok((info.nNumberOfLinks > 1).then_some((u64::from(info.dwVolumeSerialNumber), index)))
}

/// Run a file system control on an open file, returning the bytes written to `output`.
fn control_code(file: &File, code: u32, input: &[u32], output: &mut [u32]) -> io::Result<usize> {
    let mut returned = 0;
    // SAFETY: both buffers are valid for the sizes passed; empty ones are passed as null.
    let ok = unsafe {
        DeviceIoControl(
            file.as_raw_handle(),
            code,
            if input.is_empty() {
                null()
            } else {
                input.as_ptr().cast()
            },
            size_of_val(input) as u32,
            if output.is_empty() {
                null_mut()
            } else {
                output.as_mut_ptr().cast()
            },
            size_of_val(output) as u32,
            &mut returned,
            null_mut(),
        )
    };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(returned as usize)
    }
}

/// Whether the file is compressed by WOF's file provider (and not, say, part of a WIM image).
fn is_compressed(file: &File) -> io::Result<bool> {
    let mut backing = [0u32; 16];
    match control_code(file, FSCTL_GET_EXTERNAL_BACKING, &[], &mut backing) {
        Ok(len) => Ok(len >= 8 && backing[1] == WOF_PROVIDER_FILE),
        Err(e) if e.raw_os_error() == Some(ERROR_OBJECT_NOT_EXTERNALLY_BACKED as i32) => Ok(false),
        Err(e) => Err(e),
    }
}

/// Compress the file. False when Windows found that it would not get smaller.
fn set_backing(file: &File, codec: Codec) -> io::Result<bool> {
    let algorithm = match codec {
        Codec::Xpress4k => 0,
        Codec::Lzx => 1,
        Codec::Xpress8k => 2,
        Codec::Xpress16k => 3,
        Codec::Lzo | Codec::Zstd => {
            return Err(io::Error::other("not a Windows compression method"));
        }
    };
    // WOF_EXTERNAL_INFO followed by FILE_PROVIDER_EXTERNAL_INFO_V1.
    let info = [
        WOF_CURRENT_VERSION,
        WOF_PROVIDER_FILE,
        FILE_PROVIDER_CURRENT_VERSION,
        algorithm,
        0,
    ];
    match control_code(file, FSCTL_SET_EXTERNAL_BACKING, &info, &mut []) {
        Ok(_) => Ok(true),
        Err(e) if e.raw_os_error() == Some(ERROR_COMPRESSION_NOT_BENEFICIAL as i32) => Ok(false),
        Err(e) => Err(e),
    }
}
