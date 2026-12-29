//! Parsing of NTFS FILE records (MFT entries).
//!
//! Layout references: the public NTFS documentation of the Linux-NTFS project
//! ("NTFS Documentation", Richard Russon & Yuval Fledel) and Microsoft's
//! `FILE_RECORD_SEGMENT_HEADER` / `ATTRIBUTE_RECORD_HEADER` definitions.

use super::runlist::{Run, decode_runs};

pub const ATTR_STANDARD_INFORMATION: u32 = 0x10;
pub const ATTR_ATTRIBUTE_LIST: u32 = 0x20;
pub const ATTR_FILE_NAME: u32 = 0x30;
pub const ATTR_DATA: u32 = 0x80;
pub const ATTR_INDEX_ALLOCATION: u32 = 0xA0;
pub const ATTR_END: u32 = 0xFFFF_FFFF;

const RECORD_IN_USE: u16 = 0x0001;
const RECORD_IS_DIRECTORY: u16 = 0x0002;

/// `FILE_ATTRIBUTE_DIRECTORY` as stored by Win32.
pub const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;

pub const NAMESPACE_POSIX: u8 = 0;
pub const NAMESPACE_WIN32: u8 = 1;
pub const NAMESPACE_DOS: u8 = 2;
pub const NAMESPACE_WIN32_AND_DOS: u8 = 3;

/// The 48-bit record number of a file reference.
#[inline]
pub fn ref_to_record(file_ref: u64) -> u64 {
    file_ref & 0x0000_FFFF_FFFF_FFFF
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum RecordError {
    #[error("record does not start with FILE signature")]
    BadSignature,
    #[error("update sequence array is out of bounds")]
    BadUpdateSequence,
    #[error("torn write: update sequence number mismatch in sector {0}")]
    FixupMismatch(usize),
}

/// Apply the update sequence array ("fixups") in place.
///
/// The last two bytes of every 512-byte stride of the record are replaced on
/// disk by the update sequence number; the originals are kept in the array.
pub fn apply_fixups(buf: &mut [u8]) -> Result<(), RecordError> {
    if buf.len() < 48 || &buf[0..4] != b"FILE" {
        return Err(RecordError::BadSignature);
    }
    let usa_off = u16::from_le_bytes([buf[4], buf[5]]) as usize;
    let usa_count = u16::from_le_bytes([buf[6], buf[7]]) as usize;
    if usa_count == 0 || usa_off + usa_count * 2 > buf.len() || (usa_count - 1) * 512 > buf.len() {
        return Err(RecordError::BadUpdateSequence);
    }
    let usn = [buf[usa_off], buf[usa_off + 1]];
    for i in 1..usa_count {
        let pos = i * 512 - 2;
        if buf[pos..pos + 2] != usn {
            return Err(RecordError::FixupMismatch(i));
        }
        let src = usa_off + i * 2;
        buf[pos] = buf[src];
        buf[pos + 1] = buf[src + 1];
    }
    Ok(())
}

/// One `$FILE_NAME` attribute: a (parent directory, name) link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileName {
    pub parent: u64,
    pub namespace: u8,
    pub name: String,
}

/// Everything the scanner needs from a single FILE record.
///
/// Extension records (`base != 0`) carry attributes belonging to their base
/// record and are merged into it by the tree builder.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecordInfo {
    pub record: u64,
    /// Base record number for extension records, 0 for base records.
    pub base: u64,
    pub is_dir: bool,
    pub hard_links: u16,
    pub names: Vec<FileName>,
    /// Logical size of the unnamed `$DATA` stream, if present in this record.
    pub data_size: Option<u64>,
    /// On-disk bytes of all streams/indexes whose first extent is in this record.
    pub allocated: u64,
    /// `$STANDARD_INFORMATION` modification time (FILETIME).
    pub modified: Option<u64>,
    /// `$STANDARD_INFORMATION` Win32 attributes.
    pub attributes: Option<u32>,
    pub has_attribute_list: bool,
    /// Compressed with `compact /exe`: the content is in a `WofCompressedData` stream.
    pub wof: bool,
}

#[inline]
fn u16_at(b: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(o..o + 2)?.try_into().ok()?))
}
#[inline]
fn u32_at(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?))
}
#[inline]
fn u64_at(b: &[u8], o: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(o..o + 8)?.try_into().ok()?))
}

/// A raw view of one attribute inside a record.
pub struct Attribute<'a> {
    pub type_code: u32,
    pub non_resident: bool,
    pub flags: u16,
    pub name_len: u8,
    raw: &'a [u8],
}

impl<'a> Attribute<'a> {
    /// Resident value bytes.
    pub fn value(&self) -> Option<&'a [u8]> {
        if self.non_resident {
            return None;
        }
        let len = u32_at(self.raw, 0x10)? as usize;
        let off = u16_at(self.raw, 0x14)? as usize;
        self.raw.get(off..off + len)
    }
    pub fn starting_vcn(&self) -> u64 {
        if self.non_resident {
            u64_at(self.raw, 0x10).unwrap_or(0)
        } else {
            0
        }
    }
    /// Header-declared allocation of a non-resident stream (unreliable for sparse streams).
    pub fn allocated_bytes(&self) -> u64 {
        u64_at(self.raw, 0x28).unwrap_or(0)
    }
    pub fn data_size(&self) -> u64 {
        u64_at(self.raw, 0x30).unwrap_or(0)
    }
    /// Bytes of this extent that occupy clusters on disk: allocated runs x cluster size.
    ///
    /// Counting runs (rather than trusting the header's allocated/compressed size) is exact
    /// for sparse and compressed streams, e.g. `$BadClus:$Bad`, whose header claims the
    /// whole volume. Resident values live inside the MFT record and occupy nothing extra.
    pub fn on_disk_size(&self, cluster_size: u64) -> u64 {
        self.runs().map_or(0, |runs| {
            runs.iter()
                .filter(|r| r.lcn.is_some())
                .map(|r| r.length)
                .sum::<u64>()
                * cluster_size
        })
    }
    pub fn runs(&self) -> Option<Vec<Run>> {
        if !self.non_resident {
            return None;
        }
        let off = u16_at(self.raw, 0x20)? as usize;
        decode_runs(self.raw.get(off..)?)
    }
    pub fn name(&self) -> String {
        let off = u16_at(self.raw, 0x0A).unwrap_or(0) as usize;
        utf16(
            self.raw
                .get(off..off + self.name_len as usize * 2)
                .unwrap_or(&[]),
        )
    }
}

fn utf16(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    String::from_utf16_lossy(&units)
}

/// Iterate the attributes of a fixed-up record.
pub fn attributes(buf: &[u8]) -> impl Iterator<Item = Attribute<'_>> {
    let used = u32_at(buf, 0x18).map_or(0, |u| (u as usize).min(buf.len()));
    let mut off = u16_at(buf, 0x14).unwrap_or(0) as usize;
    std::iter::from_fn(move || {
        let type_code = u32_at(buf, off)?;
        if type_code == ATTR_END || off + 0x10 > used {
            return None;
        }
        let len = u32_at(buf, off + 4)? as usize;
        if len < 0x10 || off + len > used {
            return None;
        }
        let raw = &buf[off..off + len];
        off += len;
        Some(Attribute {
            type_code,
            non_resident: raw[8] != 0,
            name_len: raw[9],
            flags: u16_at(raw, 0x0C).unwrap_or(0),
            raw,
        })
    })
}

const WOF_STREAM: &str = "WofCompressedData";

/// Parse an already fixed-up FILE record. Returns `None` for records not in use.
pub fn parse_record(buf: &[u8], record: u64, cluster_size: u64) -> Option<RecordInfo> {
    let flags = u16_at(buf, 0x16)?;
    if flags & RECORD_IN_USE == 0 {
        return None;
    }
    let mut info = RecordInfo {
        record,
        base: ref_to_record(u64_at(buf, 0x20)?),
        is_dir: flags & RECORD_IS_DIRECTORY != 0,
        hard_links: u16_at(buf, 0x12)?,
        ..Default::default()
    };
    for attr in attributes(buf) {
        match attr.type_code {
            ATTR_STANDARD_INFORMATION => {
                if let Some(v) = attr.value() {
                    info.modified = u64_at(v, 0x08);
                    info.attributes = u32_at(v, 0x20);
                }
            }
            ATTR_ATTRIBUTE_LIST => info.has_attribute_list = true,
            ATTR_FILE_NAME => {
                if let Some(name) = attr.value().and_then(parse_file_name) {
                    info.names.push(name);
                }
            }
            ATTR_DATA => {
                if attr.name_len == 0 {
                    if !attr.non_resident {
                        info.data_size = Some(attr.value().map_or(0, |v| v.len() as u64));
                    } else if attr.starting_vcn() == 0 {
                        info.data_size = Some(attr.data_size());
                    }
                } else if attr.name_len == WOF_STREAM.len() as u8 && attr.name() == WOF_STREAM {
                    info.wof = true;
                }
                // Named streams (ADS, WofCompressedData, ...) occupy disk too.
                info.allocated += attr.on_disk_size(cluster_size);
            }
            ATTR_INDEX_ALLOCATION => info.allocated += attr.on_disk_size(cluster_size),
            _ => {}
        }
    }
    Some(info)
}

fn parse_file_name(v: &[u8]) -> Option<FileName> {
    let name_len = *v.get(0x40)? as usize;
    Some(FileName {
        parent: ref_to_record(u64_at(v, 0)?),
        namespace: *v.get(0x41)?,
        name: utf16(v.get(0x42..0x42 + name_len * 2)?),
    })
}

/// The Win32-visible names of a record: drop pure DOS 8.3 aliases when a long name exists
/// for the same parent, and collapse duplicates.
pub fn visible_names(names: &[FileName]) -> Vec<&FileName> {
    let mut out: Vec<&FileName> = Vec::with_capacity(names.len());
    for n in names {
        if n.namespace == NAMESPACE_DOS
            && names
                .iter()
                .any(|o| o.parent == n.parent && o.namespace != NAMESPACE_DOS)
        {
            continue;
        }
        if !out.iter().any(|o| o.parent == n.parent && o.name == n.name) {
            out.push(n);
        }
    }
    out
}

#[cfg(test)]
pub(crate) mod testutil {
    //! Builders for synthetic FILE records used across the test suite.

    pub const RECORD_SIZE: usize = 1024;

    pub struct RecordBuilder {
        buf: Vec<u8>,
        off: usize,
    }

    fn utf16(s: &str) -> Vec<u8> {
        s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect()
    }

    impl RecordBuilder {
        pub fn new(flags: u16) -> Self {
            let mut buf = vec![0u8; RECORD_SIZE];
            buf[0..4].copy_from_slice(b"FILE");
            buf[4..6].copy_from_slice(&0x30u16.to_le_bytes()); // USA offset
            buf[6..8].copy_from_slice(&3u16.to_le_bytes()); // USN + 2 sectors
            buf[0x12..0x14].copy_from_slice(&1u16.to_le_bytes());
            buf[0x14..0x16].copy_from_slice(&0x38u16.to_le_bytes());
            buf[0x16..0x18].copy_from_slice(&flags.to_le_bytes());
            buf[0x1C..0x20].copy_from_slice(&(RECORD_SIZE as u32).to_le_bytes());
            RecordBuilder { buf, off: 0x38 }
        }

        pub fn base(mut self, base: u64) -> Self {
            self.buf[0x20..0x28].copy_from_slice(&base.to_le_bytes());
            self
        }

        pub fn links(mut self, n: u16) -> Self {
            self.buf[0x12..0x14].copy_from_slice(&n.to_le_bytes());
            self
        }

        fn header(
            &mut self,
            type_code: u32,
            len: usize,
            non_resident: bool,
            name: &str,
            flags: u16,
        ) -> usize {
            let len = len.div_ceil(8) * 8;
            let o = self.off;
            self.buf[o..o + 4].copy_from_slice(&type_code.to_le_bytes());
            self.buf[o + 4..o + 8].copy_from_slice(&(len as u32).to_le_bytes());
            self.buf[o + 8] = non_resident as u8;
            self.buf[o + 9] = name.encode_utf16().count() as u8;
            self.buf[o + 0x0C..o + 0x0E].copy_from_slice(&flags.to_le_bytes());
            self.off += len;
            o
        }

        pub fn resident(mut self, type_code: u32, name: &str, value: &[u8]) -> Self {
            let name_bytes = utf16(name);
            let value_off = (0x18 + name_bytes.len()).div_ceil(8) * 8;
            let o = self.header(type_code, value_off + value.len(), false, name, 0);
            self.buf[o + 0x0A..o + 0x0C].copy_from_slice(&0x18u16.to_le_bytes());
            self.buf[o + 0x18..o + 0x18 + name_bytes.len()].copy_from_slice(&name_bytes);
            self.buf[o + 0x10..o + 0x14].copy_from_slice(&(value.len() as u32).to_le_bytes());
            self.buf[o + 0x14..o + 0x16].copy_from_slice(&(value_off as u16).to_le_bytes());
            self.buf[o + value_off..o + value_off + value.len()].copy_from_slice(value);
            self
        }

        /// Non-resident attribute; `compressed` = Some(bytes) marks it sparse with that allocation.
        #[allow(clippy::too_many_arguments)]
        pub fn non_resident(
            mut self,
            type_code: u32,
            name: &str,
            start_vcn: u64,
            allocated: u64,
            data_size: u64,
            compressed: Option<u64>,
            runs: &[u8],
        ) -> Self {
            let name_bytes = utf16(name);
            let hdr = if compressed.is_some() { 0x48 } else { 0x40 };
            let runs_off = (hdr + name_bytes.len()).div_ceil(8) * 8;
            let flags = if compressed.is_some() { 0x8000 } else { 0 };
            let o = self.header(type_code, runs_off + runs.len() + 1, true, name, flags);
            self.buf[o + 0x0A..o + 0x0C].copy_from_slice(&(hdr as u16).to_le_bytes());
            self.buf[o + hdr..o + hdr + name_bytes.len()].copy_from_slice(&name_bytes);
            self.buf[o + 0x10..o + 0x18].copy_from_slice(&start_vcn.to_le_bytes());
            self.buf[o + 0x20..o + 0x22].copy_from_slice(&(runs_off as u16).to_le_bytes());
            self.buf[o + 0x28..o + 0x30].copy_from_slice(&allocated.to_le_bytes());
            self.buf[o + 0x30..o + 0x38].copy_from_slice(&data_size.to_le_bytes());
            self.buf[o + 0x38..o + 0x40].copy_from_slice(&data_size.to_le_bytes());
            if let Some(c) = compressed {
                self.buf[o + 0x40..o + 0x48].copy_from_slice(&c.to_le_bytes());
            }
            self.buf[o + runs_off..o + runs_off + runs.len()].copy_from_slice(runs);
            self
        }

        pub fn std_info(self, modified: u64, attributes: u32) -> Self {
            let mut v = vec![0u8; 0x48];
            v[0x08..0x10].copy_from_slice(&modified.to_le_bytes());
            v[0x20..0x24].copy_from_slice(&attributes.to_le_bytes());
            self.resident(super::ATTR_STANDARD_INFORMATION, "", &v)
        }

        pub fn file_name(self, parent: u64, namespace: u8, name: &str) -> Self {
            let n = utf16(name);
            let mut v = vec![0u8; 0x42 + n.len()];
            v[0..8].copy_from_slice(&(parent | (1u64 << 48)).to_le_bytes());
            v[0x40] = name.encode_utf16().count() as u8;
            v[0x41] = namespace;
            v[0x42..].copy_from_slice(&n);
            self.resident(super::ATTR_FILE_NAME, "", &v)
        }

        /// Finish the record and apply on-disk fixup encoding (USN = 0x0001).
        pub fn build(mut self) -> Vec<u8> {
            let o = self.off;
            self.buf[o..o + 4].copy_from_slice(&super::ATTR_END.to_le_bytes());
            self.buf[0x18..0x1C].copy_from_slice(&((o + 8) as u32).to_le_bytes());
            let usn = [0x01, 0x00];
            self.buf[0x30..0x32].copy_from_slice(&usn);
            for i in 1..3 {
                let pos = i * 512 - 2;
                let (a, b) = (self.buf[pos], self.buf[pos + 1]);
                self.buf[0x30 + i * 2] = a;
                self.buf[0x31 + i * 2] = b;
                self.buf[pos..pos + 2].copy_from_slice(&usn);
            }
            self.buf
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testutil::*;
    use super::*;

    #[test]
    fn fixups_restore_sector_tails() {
        let mut rec = RecordBuilder::new(1)
            .file_name(5, NAMESPACE_WIN32, "x")
            .build();
        assert_eq!(&rec[510..512], &[1, 0]);
        apply_fixups(&mut rec).unwrap();
        assert_eq!(&rec[510..512], &[0, 0]);
    }

    #[test]
    fn torn_record_is_rejected() {
        let mut rec = RecordBuilder::new(1).build();
        rec[1022] = 0xEE;
        assert_eq!(apply_fixups(&mut rec), Err(RecordError::FixupMismatch(2)));
        assert_eq!(
            apply_fixups(&mut vec![0u8; 1024]),
            Err(RecordError::BadSignature)
        );
    }

    #[test]
    fn parses_resident_file() {
        let mut rec = RecordBuilder::new(1)
            .std_info(133_000_000_000_000_000, 0x20)
            .file_name(5, NAMESPACE_WIN32, "readme.md")
            .file_name(5, NAMESPACE_DOS, "README~1.MD")
            .resident(ATTR_DATA, "", b"hello")
            .build();
        apply_fixups(&mut rec).unwrap();
        let info = parse_record(&rec, 42, 4096).unwrap();
        assert_eq!(info.data_size, Some(5));
        assert_eq!(info.allocated, 0, "resident data lives inside the MFT");
        assert_eq!(info.modified, Some(133_000_000_000_000_000));
        assert_eq!(info.attributes, Some(0x20));
        let names = visible_names(&info.names);
        assert_eq!(names.len(), 1);
        assert_eq!(names[0].name, "readme.md");
        assert_eq!(names[0].parent, 5);
    }

    #[test]
    fn sizes_non_resident_sparse_and_named_streams() {
        let mut rec = RecordBuilder::new(1)
            .file_name(5, NAMESPACE_WIN32_AND_DOS, "big.vhd")
            .non_resident(
                ATTR_DATA,
                "",
                0,
                1 << 30,
                (1 << 30) - 7,
                Some(8192),
                &[0x11, 0x02, 0x10],
            )
            .non_resident(
                ATTR_DATA,
                "Zone.Identifier",
                0,
                4096,
                26,
                None,
                &[0x11, 0x01, 0x20],
            )
            .build();
        apply_fixups(&mut rec).unwrap();
        let info = parse_record(&rec, 7, 4096).unwrap();
        assert_eq!(info.data_size, Some((1 << 30) - 7));
        assert_eq!(info.allocated, 8192 + 4096);
    }

    #[test]
    fn files_compressed_by_windows_are_recognised() {
        let mut rec = RecordBuilder::new(1)
            .std_info(1, 0x620)
            .file_name(5, NAMESPACE_WIN32, "tool.exe")
            .non_resident(ATTR_DATA, "", 0, 65536, 60000, Some(0), &[0x01, 0x10])
            .non_resident(
                ATTR_DATA,
                "WofCompressedData",
                0,
                8192,
                8000,
                None,
                &[0x11, 0x02, 0x20],
            )
            .build();
        apply_fixups(&mut rec).unwrap();
        let info = parse_record(&rec, 7, 4096).unwrap();
        assert!(info.wof);
        assert_eq!((info.data_size, info.allocated), (Some(60000), 8192));
    }

    #[test]
    fn unused_record_is_skipped() {
        let mut rec = RecordBuilder::new(0).build();
        apply_fixups(&mut rec).unwrap();
        assert!(parse_record(&rec, 1, 4096).is_none());
    }

    #[test]
    fn continuation_extent_contributes_no_size() {
        let mut rec = RecordBuilder::new(1)
            .base(99)
            .non_resident(ATTR_DATA, "", 100, 0, 0, None, &[0x11, 0x01, 0x20])
            .build();
        apply_fixups(&mut rec).unwrap();
        let info = parse_record(&rec, 100, 4096).unwrap();
        assert_eq!(info.base, 99);
        assert_eq!(
            info.data_size, None,
            "only the first extent carries the stream size"
        );
        assert_eq!(info.allocated, 4096, "but every extent's clusters count");
    }
}
