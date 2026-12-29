//! Reading the `$MFT` data stream from an NTFS volume image file.
//!
//! This is portable (works on Linux/macOS/Windows): it parses the NTFS boot sector to find the
//! cluster size, MFT location and record size, reads `$MFT` record 0 to decode the MFT's own
//! data runs, then streams the raw records from those extents. Useful for testing the NTFS
//! parser against real volumes without Windows.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use super::record::{ATTR_DATA, apply_fixups, attributes};
use super::{AlignedBuf, CHUNK_BYTES, MftSource};

#[derive(Debug)]
pub struct NtfsImage {
    file: File,
    record_size: usize,
    cluster_size: u64,
    /// (LCN, cluster count) extents of the `$MFT` data stream, in VCN order.
    extents: Vec<(u64, u64)>,
}

fn le16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}

fn le64(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

fn invalid(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.into())
}

impl NtfsImage {
    pub fn open(path: &Path) -> io::Result<Self> {
        let mut file = File::open(path)?;
        let mut boot = [0u8; 512];
        file.read_exact(&mut boot)
            .map_err(|e| io::Error::new(e.kind(), format!("reading NTFS boot sector: {e}")))?;
        if &boot[3..11] != b"NTFS    " {
            return Err(invalid("not an NTFS volume image (missing NTFS OEM id)"));
        }
        let bytes_per_sector = le16(&boot, 0x0B) as u64;
        let sectors_per_cluster = boot[0x0D] as u64;
        if !(256..=4096).contains(&bytes_per_sector) || !bytes_per_sector.is_power_of_two() {
            return Err(invalid(format!(
                "implausible NTFS bytes per sector {bytes_per_sector}"
            )));
        }
        if sectors_per_cluster == 0 || !sectors_per_cluster.is_power_of_two() {
            return Err(invalid(format!(
                "implausible NTFS sectors per cluster {sectors_per_cluster}"
            )));
        }
        let cluster_size = bytes_per_sector * sectors_per_cluster;
        let mft_lcn = le64(&boot, 0x30);
        let clusters_per_record = boot[0x40] as i8;
        let record_size = if clusters_per_record > 0 {
            clusters_per_record as u64 * cluster_size
        } else if clusters_per_record < 0 {
            1u64 << ((-clusters_per_record) as u32)
        } else {
            return Err(invalid("implausible NTFS MFT record size code 0"));
        };
        if !(256..=65536).contains(&record_size) || !record_size.is_power_of_two() {
            return Err(invalid(format!(
                "implausible NTFS MFT record size {record_size}"
            )));
        }
        let record_size = record_size as usize;
        let mft_offset = mft_lcn
            .checked_mul(cluster_size)
            .ok_or_else(|| invalid("NTFS MFT offset overflow"))?;
        file.seek(SeekFrom::Start(mft_offset))?;
        let mut rec0 = vec![0u8; record_size];
        file.read_exact(&mut rec0)?;
        apply_fixups(&mut rec0).map_err(|e| invalid(format!("MFT record 0: {e}")))?;
        let attr = attributes(&rec0)
            .find(|a| a.type_code == ATTR_DATA && a.name_len == 0 && a.non_resident)
            .ok_or_else(|| invalid("MFT record 0 has no $DATA runlist"))?;
        let runs = attr
            .runs()
            .ok_or_else(|| invalid("MFT record 0 $DATA runlist is malformed"))?;
        let extents: Vec<(u64, u64)> = runs
            .into_iter()
            .filter_map(|r| Some((r.lcn?, r.length)))
            .filter(|&(_, len)| len > 0)
            .collect();
        if extents.is_empty() {
            return Err(invalid("MFT has no allocated extents"));
        }
        Ok(NtfsImage {
            file,
            record_size,
            cluster_size,
            extents,
        })
    }

    /// (LCN, cluster count) extents of the `$MFT` stream decoded from record 0.
    pub fn extents(&self) -> &[(u64, u64)] {
        &self.extents
    }
}

impl MftSource for NtfsImage {
    fn record_size(&self) -> usize {
        self.record_size
    }

    fn cluster_size(&self) -> u64 {
        self.cluster_size
    }

    fn total_bytes_hint(&self) -> Option<u64> {
        let total = self
            .extents
            .iter()
            .map(|&(_, clusters)| clusters.saturating_mul(self.cluster_size))
            .fold(0u64, u64::saturating_add);
        (total > 0).then_some(total)
    }

    fn read_chunks(&mut self, sink: &mut dyn FnMut(u64, AlignedBuf) -> bool) -> io::Result<()> {
        let rs = self.record_size;
        let cluster = self.cluster_size;
        let target_batch = (CHUNK_BYTES / rs).max(64) * rs;
        let mut pending: Vec<u8> = Vec::new();
        let mut next_record = 0u64;

        for &(lcn, clusters) in &self.extents {
            let offset = lcn
                .checked_mul(cluster)
                .ok_or_else(|| invalid("NTFS extent offset overflow"))?;
            let mut remaining = clusters
                .checked_mul(cluster)
                .ok_or_else(|| invalid("NTFS extent length overflow"))?;
            self.file.seek(SeekFrom::Start(offset))?;
            while remaining > 0 {
                let take = remaining.min(4 << 20) as usize;
                let start = pending.len();
                pending.resize(start + take, 0);
                self.file.read_exact(&mut pending[start..])?;
                remaining -= take as u64;
                if pending.len() >= target_batch {
                    let whole = pending.len() / rs * rs;
                    let mut buf = AlignedBuf::zeroed(whole);
                    buf[..whole].copy_from_slice(&pending[..whole]);
                    if !sink(next_record, buf) {
                        return Ok(());
                    }
                    next_record += (whole / rs) as u64;
                    pending.drain(..whole);
                }
            }
        }
        let whole = pending.len() / rs * rs;
        if whole > 0 {
            let mut buf = AlignedBuf::zeroed(whole);
            buf[..whole].copy_from_slice(&pending[..whole]);
            sink(next_record, buf);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_non_ntfs_file() {
        let p = std::env::temp_dir().join(format!("saffron-not-ntfs-{}.img", std::process::id()));
        std::fs::write(&p, vec![0u8; 4096]).unwrap();
        let err = NtfsImage::open(&p).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        let _ = std::fs::remove_file(&p);
    }
}
