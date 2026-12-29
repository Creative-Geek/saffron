//! Guessing how well a file compresses by running LZ4 over samples, like Compactor does.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};

/// Sample size when judging a single file.
const BLOCK: usize = 8 << 10;

fn compressed_len(data: &[u8], out: &mut Vec<u8>) -> usize {
    out.resize(lz4_flex::block::get_maximum_output_size(data.len()), 0);
    lz4_flex::block::compress_into(data, out).map_or(data.len(), |n| n.min(data.len()))
}

/// Estimated compressed share (0 to 1) of one open file, from evenly spread samples.
pub(super) fn sample_file(mut file: &File, len: u64) -> io::Result<f32> {
    let blocks = len.div_ceil(BLOCK as u64);
    // Everything up to 256 KiB, then slowly more: 1 GiB reads about 800 KiB.
    let wanted = blocks.min(32 + (len >> 24)).min(256);
    let (mut raw, mut small) = (0usize, 0usize);
    let mut buf = vec![0u8; BLOCK];
    let mut out = Vec::new();
    for i in 0..wanted {
        file.seek(SeekFrom::Start(blocks * i / wanted * BLOCK as u64))?;
        let n = read_up_to(file, &mut buf)?;
        if n == 0 {
            break;
        }
        raw += n;
        small += compressed_len(&buf[..n], &mut out);
    }
    Ok(if raw == 0 {
        1.0
    } else {
        small as f32 / raw as f32
    })
}

fn read_up_to(mut file: impl Read, buf: &mut [u8]) -> io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match file.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(n)
}
