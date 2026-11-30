//! The probe's per-tick report: one UDP datagram per controller tick.
//!
//! Little-endian layout:
//!
//! | Bytes | Field |
//! | --- | --- |
//! | 4 | magic `SLO1` |
//! | 4 | `seq`, tick number since the probe started |
//! | 2 | `n`, number of non-empty buckets |
//! | 6 × n | `(bucket index: u16, count: u32)` |
//!
//! Buckets use [`crate::bucket_index`], so the probe and the scheduler agree
//! on what each count means. The largest datagram is about 3 KB.

use crate::window::{Histogram, NR_BUCKETS};

pub const MAGIC: [u8; 4] = *b"SLO1";
const HEADER: usize = 10;
const PAIR: usize = 6;

/// Largest valid datagram, for sizing receive buffers.
pub const MAX_DATAGRAM: usize = HEADER + PAIR * NR_BUCKETS;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TickReport {
    pub seq: u32,
    pub hist: Histogram,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WireError {
    Short,
    BadMagic,
    BadLength,
    BadBucket(u16),
}

impl std::fmt::Display for WireError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WireError::Short => write!(f, "datagram shorter than the header"),
            WireError::BadMagic => write!(f, "not an scx_slo probe report"),
            WireError::BadLength => write!(f, "length does not match the bucket count"),
            WireError::BadBucket(i) => write!(f, "bucket index {i} out of range"),
        }
    }
}

impl std::error::Error for WireError {}

/// Encode one tick. Counts above `u32::MAX` saturate.
pub fn encode(seq: u32, hist: &Histogram) -> Vec<u8> {
    let pairs: Vec<(usize, u64)> = hist.nonzero().collect();
    let mut out = Vec::with_capacity(HEADER + PAIR * pairs.len());
    out.extend_from_slice(&MAGIC);
    out.extend_from_slice(&seq.to_le_bytes());
    out.extend_from_slice(&(pairs.len() as u16).to_le_bytes());
    for (idx, count) in pairs {
        out.extend_from_slice(&(idx as u16).to_le_bytes());
        out.extend_from_slice(&(count.min(u32::MAX as u64) as u32).to_le_bytes());
    }
    out
}

pub fn decode(buf: &[u8]) -> Result<TickReport, WireError> {
    if buf.len() < HEADER {
        return Err(WireError::Short);
    }
    if buf[..4] != MAGIC {
        return Err(WireError::BadMagic);
    }
    let seq = u32::from_le_bytes(buf[4..8].try_into().unwrap());
    let n = u16::from_le_bytes(buf[8..10].try_into().unwrap()) as usize;
    if buf.len() != HEADER + PAIR * n {
        return Err(WireError::BadLength);
    }
    let mut counts = vec![0u64; NR_BUCKETS];
    for pair in buf[HEADER..].as_chunks::<PAIR>().0 {
        let idx = u16::from_le_bytes(pair[..2].try_into().unwrap());
        let count = u32::from_le_bytes(pair[2..].try_into().unwrap());
        let slot = counts
            .get_mut(idx as usize)
            .ok_or(WireError::BadBucket(idx))?;
        *slot += count as u64;
    }
    Ok(TickReport {
        seq,
        hist: Histogram::from_counts(counts),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let mut h = Histogram::new();
        for v in [10_000u64, 10_500, 250_000, 250_000, 9_000_000] {
            h.record(v);
        }
        let buf = encode(42, &h);
        assert_eq!(buf.len(), HEADER + PAIR * 4);
        let r = decode(&buf).unwrap();
        assert_eq!(r.seq, 42);
        assert_eq!(r.hist, h);
    }

    #[test]
    fn empty_tick() {
        let buf = encode(7, &Histogram::new());
        assert_eq!(buf.len(), HEADER);
        let r = decode(&buf).unwrap();
        assert_eq!(r.hist.total(), 0);
    }

    #[test]
    fn full_histogram_fits() {
        let counts: Vec<u64> = (0..NR_BUCKETS as u64).map(|i| i + 1).collect();
        let h = Histogram::from_counts(counts);
        let buf = encode(1, &h);
        assert_eq!(buf.len(), MAX_DATAGRAM);
        assert_eq!(decode(&buf).unwrap().hist, h);
    }

    #[test]
    fn rejects_garbage() {
        assert_eq!(decode(b"SLO"), Err(WireError::Short));
        assert_eq!(decode(b"XXXX\0\0\0\0\0\0"), Err(WireError::BadMagic));
        let mut buf = encode(1, &Histogram::new());
        buf[8] = 1; // claims one pair, carries none
        assert_eq!(decode(&buf), Err(WireError::BadLength));
        let mut bad = MAGIC.to_vec();
        bad.extend_from_slice(&[0, 0, 0, 0, 1, 0]);
        bad.extend_from_slice(&(NR_BUCKETS as u16).to_le_bytes());
        bad.extend_from_slice(&1u32.to_le_bytes());
        assert_eq!(decode(&bad), Err(WireError::BadBucket(NR_BUCKETS as u16)));
    }
}
