//! Stage 1: sniff. Peel envelope layers, then classify the payload.

use lodestone_core::{Confidence, Result};

use crate::wrap::{peel, Wrapper};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Json,
    Ini,
    Unknown,
}

impl Format {
    pub fn name(self) -> &'static str {
        match self {
            Format::Json => "json",
            Format::Ini => "ini",
            Format::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Sniff {
    /// Envelope layers, outermost first.
    pub wrappers: Vec<Wrapper>,
    pub format: Format,
    pub confidence: Confidence,
    /// Shannon entropy of the unwrapped payload, in bits per byte.
    pub entropy: f64,
    pub notes: Vec<String>,
}

/// Peel envelope layers and classify what is inside. Returns the diagnosis and
/// the unwrapped payload (so later stages need not decode twice).
pub fn sniff_bytes(raw: &[u8]) -> Result<(Sniff, Vec<u8>)> {
    let (wrappers, inner) = peel(raw)?;
    let entropy = shannon_entropy(&inner);
    let mut notes = Vec::new();
    let (format, confidence) = classify(&inner, entropy, &mut notes);
    Ok((
        Sniff {
            wrappers,
            format,
            confidence,
            entropy,
            notes,
        },
        inner,
    ))
}

fn classify(inner: &[u8], entropy: f64, notes: &mut Vec<String>) -> (Format, Confidence) {
    if inner.is_empty() {
        notes.push("file is empty".into());
        return (Format::Unknown, Confidence::NONE);
    }
    let text = match std::str::from_utf8(inner) {
        Ok(t) if !inner.contains(&0) => t,
        _ => {
            if entropy > 7.2 {
                notes.push(format!(
                    "binary with high entropy ({entropy:.2} bits/byte): likely encrypted, or \
                     compressed with an unsupported codec"
                ));
            } else {
                notes.push("binary data without a known header".into());
            }
            return (Format::Unknown, Confidence::NONE);
        }
    };

    let trimmed = text.trim();
    let mut json_error = None;
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        match serde_json::from_str::<serde_json::Value>(trimmed) {
            Ok(_) => return (Format::Json, Confidence::new(0.95)),
            Err(e) => json_error = Some(e.to_string()),
        }
    }
    if let Some(c) = ini_confidence(text) {
        return (Format::Ini, Confidence::new(c));
    }
    match json_error {
        Some(e) => notes.push(format!("looks like JSON but does not parse: {e}")),
        None => notes.push("text file in an unrecognized format".into()),
    }
    (Format::Unknown, Confidence::NONE)
}

fn ini_confidence(text: &str) -> Option<f32> {
    let (mut sections, mut pairs, mut other) = (0usize, 0usize, 0usize);
    for line in text.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with(';') || t.starts_with('#') {
            continue;
        }
        if t.starts_with('[') && t.ends_with(']') && t.len() > 2 {
            sections += 1;
        } else if let Some(eq) = t.find('=') {
            if t[..eq].trim().is_empty() {
                other += 1;
            } else {
                pairs += 1;
            }
        } else {
            other += 1;
        }
    }
    let meaningful = sections + pairs + other;
    if sections + pairs == 0 || other * 10 > meaningful {
        return None;
    }
    Some(if other == 0 && sections > 0 {
        0.9
    } else if other == 0 {
        0.7
    } else {
        0.5
    })
}

pub fn shannon_entropy(data: &[u8]) -> f64 {
    if data.is_empty() {
        return 0.0;
    }
    let mut counts = [0usize; 256];
    for &b in data {
        counts[b as usize] += 1;
    }
    let n = data.len() as f64;
    counts
        .iter()
        .filter(|&&c| c > 0)
        .map(|&c| {
            let p = c as f64 / n;
            -p * p.log2()
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sniff_str(s: &str) -> Sniff {
        sniff_bytes(s.as_bytes()).unwrap().0
    }

    #[test]
    fn detects_json_and_ini() {
        assert_eq!(sniff_str("{\"a\": 1}").format, Format::Json);
        assert_eq!(sniff_str("[1, 2, 3]").format, Format::Json);
        assert_eq!(sniff_str("[Game]\nGold = 5\n").format, Format::Ini);
        assert_eq!(sniff_str("Gold=5\nHp=9\n").format, Format::Ini);
    }

    #[test]
    fn ini_section_header_is_not_mistaken_for_a_json_array() {
        let s = sniff_str("[Game]\nDifficulty = hard\n");
        assert_eq!(s.format, Format::Ini);
    }

    #[test]
    fn broken_json_is_explained() {
        let s = sniff_str("{\"a\": ");
        assert_eq!(s.format, Format::Unknown);
        assert!(s.notes.iter().any(|n| n.contains("looks like JSON")));
    }

    #[test]
    fn random_bytes_are_unknown_with_entropy_note() {
        // Deterministic pseudo-random bytes (xorshift).
        let mut x: u64 = 0x9E3779B97F4A7C15;
        let data: Vec<u8> = (0..4096)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                (x >> 24) as u8
            })
            .collect();
        let (s, _) = sniff_bytes(&data).unwrap();
        assert_eq!(s.format, Format::Unknown);
        assert!(s.entropy > 7.5);
        assert!(s.notes.iter().any(|n| n.contains("entropy")));
    }

    #[test]
    fn entropy_bounds() {
        assert_eq!(shannon_entropy(&[]), 0.0);
        assert_eq!(shannon_entropy(&[7u8; 100]), 0.0);
        let two: Vec<u8> = (0..100).map(|i| (i % 2) as u8).collect();
        assert!((shannon_entropy(&two) - 1.0).abs() < 1e-9);
    }
}
