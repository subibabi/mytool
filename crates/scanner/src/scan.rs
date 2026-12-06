//! Cheat-Engine-style iterative value scanning.
//!
//! A first scan collects candidate addresses; each next scan filters them
//! against the new memory contents. Scanning is aligned to the value width
//! (relative to each region's base) and little-endian. Big-endian emulator
//! address spaces will get their own decoder.

use lodestone_core::{Error, Result};

use crate::source::MemorySource;

const CHUNK: usize = 1 << 20; // multiple of every value width
const MAX_HITS: usize = 5_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanType {
    I8,
    I16,
    I32,
    I64,
    F32,
    F64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Cell {
    Int(i64),
    Float(f64),
}

impl Cell {
    pub fn as_f64(self) -> f64 {
        match self {
            Cell::Int(i) => i as f64,
            Cell::Float(f) => f,
        }
    }
}

impl ScanType {
    pub fn width(self) -> usize {
        match self {
            ScanType::I8 => 1,
            ScanType::I16 => 2,
            ScanType::I32 | ScanType::F32 => 4,
            ScanType::I64 | ScanType::F64 => 8,
        }
    }

    pub fn is_float(self) -> bool {
        matches!(self, ScanType::F32 | ScanType::F64)
    }

    /// Decode `b` (exactly `width()` bytes, little-endian).
    pub fn decode(self, b: &[u8]) -> Cell {
        match self {
            ScanType::I8 => Cell::Int(i64::from(b[0] as i8)),
            ScanType::I16 => Cell::Int(i64::from(i16::from_le_bytes([b[0], b[1]]))),
            ScanType::I32 => Cell::Int(i64::from(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))),
            ScanType::I64 => Cell::Int(i64::from_le_bytes([
                b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
            ])),
            ScanType::F32 => Cell::Float(f64::from(f32::from_le_bytes([b[0], b[1], b[2], b[3]]))),
            ScanType::F64 => Cell::Float(f64::from_le_bytes([
                b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
            ])),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Filter {
    /// Keep everything (first scan of an unknown value).
    Unknown,
    /// Equal to this value.
    Exact(f64),
    /// Within `tolerance` of `value`; for floats displayed as rounded integers.
    Approx { value: f64, tolerance: f64 },
    Between(f64, f64),
    // The remaining filters compare against the value seen in the previous scan.
    Changed,
    Unchanged,
    Increased,
    Decreased,
    IncreasedBy(f64),
    DecreasedBy(f64),
}

impl Filter {
    fn needs_previous(&self) -> bool {
        matches!(
            self,
            Filter::Changed
                | Filter::Unchanged
                | Filter::Increased
                | Filter::Decreased
                | Filter::IncreasedBy(_)
                | Filter::DecreasedBy(_)
        )
    }
}

fn matches_filter(filter: &Filter, ty: ScanType, now: Cell, prev: Option<Cell>) -> bool {
    let n = now.as_f64();
    if !n.is_finite() && !matches!(filter, Filter::Unknown) {
        return false;
    }
    match filter {
        Filter::Unknown => true,
        Filter::Exact(target) => match now {
            Cell::Int(i) => target.fract() == 0.0 && i == *target as i64,
            Cell::Float(_) => {
                if ty == ScanType::F32 {
                    (n as f32) == (*target as f32)
                } else {
                    n == *target
                }
            }
        },
        Filter::Approx { value, tolerance } => (n - value).abs() <= *tolerance,
        Filter::Between(lo, hi) => n >= *lo && n <= *hi,
        _ => {
            let Some(p) = prev else {
                return false;
            };
            let p = p.as_f64();
            match filter {
                Filter::Changed => n != p,
                Filter::Unchanged => n == p,
                Filter::Increased => n > p,
                Filter::Decreased => n < p,
                Filter::IncreasedBy(d) => (n - p - d).abs() < 1e-6,
                Filter::DecreasedBy(d) => (p - n - d).abs() < 1e-6,
                _ => false,
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hit {
    pub addr: u64,
    /// Value at the last scan, the baseline for relative filters.
    pub prev: Cell,
}

#[derive(Debug, Clone)]
pub struct Scan {
    ty: ScanType,
    hits: Vec<Hit>,
}

impl Scan {
    /// First scan over every writable region. Relative filters are rejected
    /// because there is no previous value yet.
    pub fn first(src: &dyn MemorySource, ty: ScanType, filter: &Filter) -> Result<Scan> {
        if filter.needs_previous() {
            return Err(Error::Parse(
                "changed/unchanged/increased/decreased filters need a previous scan".into(),
            ));
        }
        let w = ty.width();
        let mut hits = Vec::new();
        for region in src.regions()? {
            if !region.writable {
                continue;
            }
            let mut offset: u64 = 0;
            while offset < region.len {
                let n = ((region.len - offset) as usize).min(CHUNK);
                let mut buf = vec![0u8; n];
                let addr = region.base + offset;
                // Pages can vanish between enumeration and read; skip them.
                if src.read(addr, &mut buf).is_ok() {
                    let mut i = 0;
                    while i + w <= n {
                        let cell = ty.decode(&buf[i..i + w]);
                        if matches_filter(filter, ty, cell, None) {
                            if hits.len() >= MAX_HITS {
                                return Err(Error::Safety(format!(
                                    "more than {MAX_HITS} candidates; narrow the first scan"
                                )));
                            }
                            hits.push(Hit {
                                addr: addr + i as u64,
                                prev: cell,
                            });
                        }
                        i += w;
                    }
                }
                offset += n as u64;
            }
        }
        Ok(Scan { ty, hits })
    }

    /// Re-read every candidate and keep those that pass. Surviving hits take the
    /// new value as their baseline. Returns how many remain.
    pub fn next(&mut self, src: &dyn MemorySource, filter: &Filter) -> Result<usize> {
        let mut buf = vec![0u8; self.ty.width()];
        let mut kept = Vec::new();
        for hit in &self.hits {
            if src.read(hit.addr, &mut buf).is_err() {
                continue;
            }
            let now = self.ty.decode(&buf);
            if matches_filter(filter, self.ty, now, Some(hit.prev)) {
                kept.push(Hit {
                    addr: hit.addr,
                    prev: now,
                });
            }
        }
        self.hits = kept;
        Ok(self.hits.len())
    }

    pub fn hits(&self) -> &[Hit] {
        &self.hits
    }

    pub fn len(&self) -> usize {
        self.hits.len()
    }

    pub fn is_empty(&self) -> bool {
        self.hits.is_empty()
    }

    pub fn scan_type(&self) -> ScanType {
        self.ty
    }
}

/// A game shows `120`; the underlying number might be an int or a float that
/// rounds to it. These are the first-scan attempts worth trying, in order.
pub fn candidates_for_display(shown: f64) -> Vec<(ScanType, Filter)> {
    let mut out = Vec::new();
    if shown.fract() == 0.0 {
        out.push((ScanType::I32, Filter::Exact(shown)));
        out.push((ScanType::I64, Filter::Exact(shown)));
        out.push((ScanType::I16, Filter::Exact(shown)));
    }
    let tolerance = if shown.fract() == 0.0 { 0.5 } else { 0.01 };
    out.push((ScanType::F32, Filter::Approx { value: shown, tolerance }));
    out.push((ScanType::F64, Filter::Approx { value: shown, tolerance }));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::SliceSource;

    fn put_i32(src: &mut SliceSource, addr: u64, v: i32) {
        src.poke(addr, &v.to_le_bytes()).unwrap();
    }

    #[test]
    fn finds_a_value_by_narrowing_across_changes() {
        // "Gold" lives at 0x1040. Decoys hold the same initial number.
        let mut mem = SliceSource::zeroed(0x1000, 0x200);
        put_i32(&mut mem, 0x1040, 120); // the real one
        put_i32(&mut mem, 0x1080, 120); // decoy that never changes
        put_i32(&mut mem, 0x10C0, 120); // decoy that changes to something else

        let mut scan = Scan::first(&mem, ScanType::I32, &Filter::Exact(120.0)).unwrap();
        assert_eq!(scan.len(), 3);

        // The player spends 20 gold; the decoy at 0x10C0 changes unrelatedly.
        put_i32(&mut mem, 0x1040, 100);
        put_i32(&mut mem, 0x10C0, 7);
        assert_eq!(scan.next(&mem, &Filter::Exact(100.0)).unwrap(), 1);
        assert_eq!(scan.hits()[0].addr, 0x1040);
    }

    #[test]
    fn relative_filters_track_the_previous_scan() {
        let mut mem = SliceSource::zeroed(0x2000, 0x40);
        put_i32(&mut mem, 0x2000, 10);
        put_i32(&mut mem, 0x2004, 10);
        put_i32(&mut mem, 0x2008, 10);
        let mut scan = Scan::first(&mem, ScanType::I32, &Filter::Between(1.0, 1000.0)).unwrap();
        assert_eq!(scan.len(), 3);

        put_i32(&mut mem, 0x2000, 15); // +5
        put_i32(&mut mem, 0x2004, 4); // -6
        assert_eq!(scan.next(&mem, &Filter::Changed).unwrap(), 2);
        assert_eq!(scan.next(&mem, &Filter::Unchanged).unwrap(), 2);

        put_i32(&mut mem, 0x2000, 20); // +5 again
        put_i32(&mut mem, 0x2004, 9); // +5 again
        assert_eq!(scan.next(&mem, &Filter::IncreasedBy(5.0)).unwrap(), 2);
        put_i32(&mut mem, 0x2000, 19);
        assert_eq!(scan.next(&mem, &Filter::Decreased).unwrap(), 1);
        assert_eq!(scan.hits()[0].addr, 0x2000);
    }

    #[test]
    fn first_scan_rejects_relative_filters() {
        let mem = SliceSource::zeroed(0, 16);
        assert!(Scan::first(&mem, ScanType::I32, &Filter::Changed).is_err());
    }

    #[test]
    fn float_values_found_by_approximate_display() {
        let mut mem = SliceSource::zeroed(0x3000, 0x40);
        mem.poke(0x3010, &99.6f32.to_le_bytes()).unwrap();
        // The UI shows "100"; try each plausible interpretation.
        let mut found = Vec::new();
        for (ty, filter) in candidates_for_display(100.0) {
            let scan = Scan::first(&mem, ty, &filter).unwrap();
            if scan.hits().iter().any(|h| h.addr == 0x3010) {
                found.push(ty);
            }
        }
        assert!(found.contains(&ScanType::F32));
        assert!(!found.contains(&ScanType::I32));
    }

    #[test]
    fn decode_handles_signed_and_float_types() {
        assert_eq!(ScanType::I8.decode(&[0xFF]), Cell::Int(-1));
        assert_eq!(ScanType::I16.decode(&[0x00, 0x80]), Cell::Int(-32768));
        assert_eq!(ScanType::I32.decode(&(-5i32).to_le_bytes()), Cell::Int(-5));
        assert_eq!(ScanType::F64.decode(&2.5f64.to_le_bytes()), Cell::Float(2.5));
    }
}
