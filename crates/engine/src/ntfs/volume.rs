//! Reading the MFT of a live NTFS volume (Windows, requires Administrator).

use std::fs::{File, OpenOptions};
use std::io;
use std::mem::size_of;
use std::os::windows::fs::{FileExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;

use windows_sys::Win32::Foundation::{ERROR_MORE_DATA, HANDLE};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_NO_BUFFERING, FILE_READ_ATTRIBUTES,
};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl::{
    FSCTL_GET_NTFS_VOLUME_DATA, FSCTL_GET_RETRIEVAL_POINTERS, NTFS_VOLUME_DATA_BUFFER,
    STARTING_VCN_INPUT_BUFFER,
};

use super::record::{ATTR_DATA, apply_fixups, attributes};
use super::{AlignedBuf, CHUNK_BYTES, MftSource};

const SHARE_ALL: u32 = 0x1 | 0x2 | 0x4;

/// Concurrent unbuffered reads in flight. SSDs need queue depth > 1 to reach full speed;
/// each reader uses its own handle because I/O on one synchronous handle is serialised.
const READERS: usize = 4;

/// One physical extent of the `$MFT` data stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Extent {
    pub lcn: u64,
    pub clusters: u64,
}

pub struct NtfsVolume {
    letter: char,
    file: File,
    pub bytes_per_sector: u32,
    pub bytes_per_cluster: u32,
    pub record_size: u32,
    pub mft_valid_bytes: u64,
    pub mft_start_lcn: u64,
    pub total_clusters: u64,
    pub free_clusters: u64,
    pub extents: Vec<Extent>,
}

/// Open the raw volume for unbuffered reads (bypassing the system cache).
fn open_raw(letter: char) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .share_mode(SHARE_ALL)
        .custom_flags(FILE_FLAG_NO_BUFFERING)
        .open(format!(r"\\.\{letter}:"))
}

/// Unbuffered reads need sector-aligned offset, length and buffer address.
fn read_aligned(file: &File, sector: u32, offset: u64, len: usize) -> io::Result<AlignedBuf> {
    let sector = sector.max(512) as usize;
    let aligned = len.div_ceil(sector) * sector;
    let mut buf = AlignedBuf::zeroed(aligned);
    let mut done = 0;
    while done < aligned {
        let n = file.seek_read(&mut buf[done..], offset + done as u64)?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "short read from volume",
            ));
        }
        done += n;
    }
    buf.truncate(len);
    Ok(buf)
}

fn ioctl(handle: HANDLE, code: u32, input: &[u8], output: &mut [u8]) -> io::Result<u32> {
    let mut returned = 0u32;
    let ok = unsafe {
        DeviceIoControl(
            handle,
            code,
            input.as_ptr().cast(),
            input.len() as u32,
            output.as_mut_ptr().cast(),
            output.len() as u32,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(returned)
    }
}

/// Normalise "C", "C:", "C:\" or "\\.\C:" to a drive letter.
pub fn drive_letter(volume: &str) -> io::Result<char> {
    let v = volume
        .trim_start_matches(r"\\.\")
        .trim_start_matches(r"\\?\");
    let mut chars = v.chars();
    match (chars.next(), chars.as_str()) {
        (Some(c), rest) if c.is_ascii_alphabetic() && matches!(rest, "" | ":" | ":\\" | ":/") => {
            Ok(c.to_ascii_uppercase())
        }
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("not a drive letter: {volume:?}"),
        )),
    }
}

impl NtfsVolume {
    pub fn open(volume: &str) -> io::Result<Self> {
        let letter = drive_letter(volume)?;
        let file = open_raw(letter)?;
        let mut out = [0u8; size_of::<NTFS_VOLUME_DATA_BUFFER>()];
        ioctl(
            file.as_raw_handle() as HANDLE,
            FSCTL_GET_NTFS_VOLUME_DATA,
            &[],
            &mut out,
        )
        .map_err(|e| {
            io::Error::new(
                io::ErrorKind::Unsupported,
                format!("{letter}: is not an NTFS volume ({e})"),
            )
        })?;
        let data: NTFS_VOLUME_DATA_BUFFER =
            unsafe { std::ptr::read_unaligned(out.as_ptr().cast()) };
        let mut vol = NtfsVolume {
            letter,
            file,
            bytes_per_sector: data.BytesPerSector,
            bytes_per_cluster: data.BytesPerCluster,
            record_size: data.BytesPerFileRecordSegment,
            mft_valid_bytes: data.MftValidDataLength as u64,
            mft_start_lcn: data.MftStartLcn as u64,
            total_clusters: data.TotalClusters as u64,
            free_clusters: data.FreeClusters as u64,
            extents: Vec::new(),
        };
        vol.extents = match retrieval_pointers(letter) {
            Ok(e) if !e.is_empty() => e,
            _ => vol.extents_from_record_zero()?,
        };
        Ok(vol)
    }

    fn read_at(&self, offset: u64, len: usize) -> io::Result<AlignedBuf> {
        read_aligned(&self.file, self.bytes_per_sector, offset, len)
    }

    /// Decode the `$MFT` runlist from its own first record.
    fn extents_from_record_zero(&self) -> io::Result<Vec<Extent>> {
        let offset = self.mft_start_lcn * self.bytes_per_cluster as u64;
        let mut rec = self.read_at(offset, self.record_size as usize)?;
        apply_fixups(&mut rec).map_err(|e| {
            io::Error::new(io::ErrorKind::InvalidData, format!("MFT record 0: {e}"))
        })?;
        let runs = attributes(&rec)
            .find(|a| a.type_code == ATTR_DATA && a.name_len == 0 && a.non_resident)
            .and_then(|a| a.runs())
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "MFT record 0 has no $DATA runlist",
                )
            })?;
        Ok(runs
            .into_iter()
            .filter_map(|r| {
                Some(Extent {
                    lcn: r.lcn?,
                    clusters: r.length,
                })
            })
            .collect())
    }
}

/// Ask NTFS for the `$MFT` extents directly (handles MFTs whose runlist spills into extension records).
fn retrieval_pointers(letter: char) -> io::Result<Vec<Extent>> {
    let mft = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(SHARE_ALL)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(format!(r"{letter}:\$MFT"))?;
    let handle = mft.as_raw_handle() as HANDLE;
    let mut extents = Vec::new();
    let mut next_vcn = 0i64;
    let mut out = vec![0u8; 64 * 1024];
    loop {
        let input = STARTING_VCN_INPUT_BUFFER {
            StartingVcn: next_vcn,
        };
        let input_bytes = unsafe {
            std::slice::from_raw_parts(
                (&input as *const STARTING_VCN_INPUT_BUFFER).cast::<u8>(),
                size_of::<STARTING_VCN_INPUT_BUFFER>(),
            )
        };
        let more = match ioctl(handle, FSCTL_GET_RETRIEVAL_POINTERS, input_bytes, &mut out) {
            Ok(_) => false,
            Err(e) if e.raw_os_error() == Some(ERROR_MORE_DATA as i32) => true,
            Err(e) => return Err(e),
        };
        // RETRIEVAL_POINTERS_BUFFER: u32 ExtentCount, pad, i64 StartingVcn, then {i64 NextVcn, i64 Lcn}[].
        let count = u32::from_le_bytes(out[0..4].try_into().unwrap()) as usize;
        let mut vcn = i64::from_le_bytes(out[8..16].try_into().unwrap());
        for i in 0..count {
            let o = 16 + i * 16;
            let Some(pair) = out.get(o..o + 16) else {
                break;
            };
            let next = i64::from_le_bytes(pair[0..8].try_into().unwrap());
            let lcn = i64::from_le_bytes(pair[8..16].try_into().unwrap());
            if lcn >= 0 {
                extents.push(Extent {
                    lcn: lcn as u64,
                    clusters: (next - vcn) as u64,
                });
            }
            vcn = next;
        }
        if !more || count == 0 {
            return Ok(extents);
        }
        next_vcn = vcn;
    }
}

impl MftSource for NtfsVolume {
    fn record_size(&self) -> usize {
        self.record_size as usize
    }
    fn cluster_size(&self) -> u64 {
        self.bytes_per_cluster as u64
    }
    fn total_bytes_hint(&self) -> Option<u64> {
        (self.mft_valid_bytes > 0).then_some(self.mft_valid_bytes)
    }

    fn read_chunks(&mut self, sink: &mut dyn FnMut(u64, AlignedBuf) -> bool) -> io::Result<()> {
        use std::collections::BTreeMap;
        use std::sync::atomic::{AtomicUsize, Ordering};

        // Split the extents into read jobs, clipped to the valid part of the MFT.
        let cluster = self.bytes_per_cluster as u64;
        let max_chunk = (CHUNK_BYTES as u64 / cluster).max(1) * cluster;
        let mut jobs = Vec::new();
        let mut remaining = self.mft_valid_bytes;
        for ext in &self.extents {
            let (mut offset, mut left) = (ext.lcn * cluster, ext.clusters * cluster);
            while left > 0 && remaining > 0 {
                let len = left.min(max_chunk).min(remaining);
                jobs.push((offset, len as usize));
                offset += len;
                left -= len;
                remaining -= len;
            }
        }

        let next_job = AtomicUsize::new(0);
        let (tx, rx) =
            std::sync::mpsc::sync_channel::<(usize, io::Result<AlignedBuf>)>(READERS * 2);
        let (letter, sector, rs) = (
            self.letter,
            self.bytes_per_sector,
            self.record_size as usize,
        );
        let (jobs, next_job) = (&jobs, &next_job);
        std::thread::scope(|scope| -> io::Result<()> {
            for _ in 0..READERS.min(jobs.len()) {
                let tx = tx.clone();
                scope.spawn(move || {
                    let file = match open_raw(letter) {
                        Ok(f) => f,
                        Err(e) => return drop(tx.send((usize::MAX, Err(e)))),
                    };
                    loop {
                        let i = next_job.fetch_add(1, Ordering::Relaxed);
                        let Some(&(offset, len)) = jobs.get(i) else {
                            return;
                        };
                        let result = read_aligned(&file, sector, offset, len);
                        let failed = result.is_err();
                        if tx.send((i, result)).is_err() || failed {
                            return;
                        }
                    }
                });
            }
            drop(tx);

            // Reassemble in MFT order. Records may straddle jobs when clusters are smaller than records.
            let mut pending = BTreeMap::new();
            let mut want = 0usize;
            let mut record = 0u64;
            let mut carry: Vec<u8> = Vec::new();
            for (i, result) in rx {
                let buf =
                    result.inspect_err(|_| next_job.store(usize::MAX / 2, Ordering::Relaxed))?;
                pending.insert(i, buf);
                while let Some(mut buf) = pending.remove(&want) {
                    want += 1;
                    if !carry.is_empty() {
                        let mut joined = AlignedBuf::zeroed(carry.len() + buf.len());
                        joined[..carry.len()].copy_from_slice(&carry);
                        joined[carry.len()..].copy_from_slice(&buf);
                        carry.clear();
                        buf = joined;
                    }
                    let whole = buf.len() / rs * rs;
                    if whole < buf.len() {
                        carry.extend_from_slice(&buf[whole..]);
                        buf.truncate(whole);
                    }
                    if !buf.is_empty() {
                        let n = (buf.len() / rs) as u64;
                        if !sink(record, buf) {
                            next_job.store(usize::MAX / 2, Ordering::Relaxed);
                            return Ok(());
                        }
                        record += n;
                    }
                }
            }
            if want < jobs.len() {
                return Err(io::Error::other("MFT reader stopped early"));
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_drive_letters() {
        for v in ["c", "C:", r"C:\", r"\\.\C:", "c:/"] {
            assert_eq!(drive_letter(v).unwrap(), 'C', "{v}");
        }
        assert!(drive_letter(r"C:\Users").is_err());
        assert!(drive_letter("1:").is_err());
    }
}
