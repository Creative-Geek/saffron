//! NTFS mapping pairs ("data runs") decoding.

/// A contiguous extent: `length` clusters starting at virtual cluster `vcn`.
/// `lcn == None` denotes a sparse (unallocated) run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Run {
    pub vcn: u64,
    pub lcn: Option<u64>,
    pub length: u64,
}

/// Decode a mapping-pairs array. Returns `None` if it is malformed.
pub fn decode_runs(mut bytes: &[u8]) -> Option<Vec<Run>> {
    let mut runs = Vec::new();
    let mut vcn = 0u64;
    let mut lcn = 0i64;
    while let Some(&header) = bytes.first() {
        if header == 0 {
            break;
        }
        let len_size = (header & 0x0F) as usize;
        let off_size = (header >> 4) as usize;
        if len_size == 0 || len_size > 8 || off_size > 8 || bytes.len() < 1 + len_size + off_size {
            return None;
        }
        let length = read_uint(&bytes[1..1 + len_size]);
        let run_lcn = if off_size == 0 {
            None
        } else {
            lcn = lcn.checked_add(read_int(&bytes[1 + len_size..1 + len_size + off_size]))?;
            if lcn < 0 {
                return None;
            }
            Some(lcn as u64)
        };
        runs.push(Run {
            vcn,
            lcn: run_lcn,
            length,
        });
        vcn = vcn.checked_add(length)?;
        bytes = &bytes[1 + len_size + off_size..];
    }
    Some(runs)
}

fn read_uint(b: &[u8]) -> u64 {
    b.iter().rev().fold(0u64, |acc, &x| (acc << 8) | x as u64)
}

fn read_int(b: &[u8]) -> i64 {
    let v = read_uint(b);
    let bits = b.len() * 8;
    if bits < 64 && b.last().is_some_and(|&x| x & 0x80 != 0) {
        (v | (!0u64 << bits)) as i64
    } else {
        v as i64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_relative_and_sparse_runs() {
        // 0x18 clusters @ 0x5634, then 0x10 sparse, then 0x08 @ -0x34 relative.
        let bytes = [0x21, 0x18, 0x34, 0x56, 0x01, 0x10, 0x11, 0x08, 0xCC, 0x00];
        let runs = decode_runs(&bytes).unwrap();
        assert_eq!(
            runs,
            [
                Run {
                    vcn: 0,
                    lcn: Some(0x5634),
                    length: 0x18
                },
                Run {
                    vcn: 0x18,
                    lcn: None,
                    length: 0x10
                },
                Run {
                    vcn: 0x28,
                    lcn: Some(0x5634 - 0x34),
                    length: 0x08
                },
            ]
        );
    }

    #[test]
    fn rejects_truncated() {
        assert!(decode_runs(&[0x21, 0x18]).is_none());
        assert_eq!(decode_runs(&[]).unwrap(), []);
    }
}
