//! Guessing how well data compresses by running LZ4 over samples, like Compactor does.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;
use std::time::{Duration, Instant};

use super::{Codec, Plan, plan::DirPath};
use crate::CancelToken;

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

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Estimate {
    /// Bytes likely to be freed.
    pub saving: u64,
    /// Logical bytes the estimate covers.
    pub bytes: u64,
}

/// Predict the saving for a whole plan by sampling at evenly spaced positions of all its data
/// laid end to end, so large files weigh as much as they should. Reads at most a few megabytes
/// and gives up after `limit`. `None` when nothing could be read.
pub fn estimate(
    plan: &Plan,
    codec: Codec,
    limit: Duration,
    cancel: &CancelToken,
) -> Option<Estimate> {
    const SAMPLES: u64 = 384;
    let start = Instant::now();
    let total = plan.bytes;
    if total == 0 {
        return None;
    }
    let chunk = codec.chunk() as u64;
    let step = (total / SAMPLES).max(1);
    // Visit the positions in a scattered order: a time-out then still covers every part.
    let mut spots: Vec<(usize, u64)> = Vec::new();
    let (mut pos, mut want) = (0u64, step / 2);
    for (i, file) in plan.files.iter().enumerate() {
        while want < pos + file.size && spots.len() < SAMPLES as usize {
            spots.push((i, (want - pos) / chunk * chunk));
            want += step;
        }
        pos += file.size;
    }
    let n = spots.len();
    let stride = (1..n).rev().find(|s| gcd(*s, n) == 1 && *s <= n * 5 / 8);
    let mut dir = DirPath::default();
    let (mut raw, mut small) = (0u64, 0u64);
    let mut buf = vec![0u8; chunk as usize];
    let mut out = Vec::new();
    for k in 0..n {
        if cancel.is_cancelled() || start.elapsed() > limit {
            break;
        }
        let (i, offset) = spots[k * stride.unwrap_or(1) % n];
        let path = plan.path(&plan.files[i], &mut dir);
        if let Ok(read) = read_at(&path, offset, &mut buf)
            && read > 0
        {
            raw += read as u64;
            small += compressed_len(&buf[..read], &mut out) as u64;
        }
    }
    (raw > 0).then(|| {
        let ratio = small as f64 / raw as f64;
        Estimate {
            saving: (total as f64 * (1.0 - ratio)) as u64,
            bytes: total,
        }
    })
}

fn gcd(a: usize, b: usize) -> usize {
    if b == 0 { a } else { gcd(b, a % b) }
}

fn read_at(path: &Path, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // Never follow a link or block on a pipe that replaced the scanned file.
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let mut file = options.open(path)?;
    file.seek(SeekFrom::Start(offset))?;
    read_up_to(&mut file, buf)
}
