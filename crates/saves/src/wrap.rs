//! Envelope layers: UTF-8 BOM, gzip, zlib. A save may be wrapped in several;
//! we peel them outermost-first, remember the order, and re-apply them
//! innermost-first when writing back.

use std::io::{Read, Write};

use flate2::read::{GzDecoder, ZlibDecoder};
use flate2::write::{GzEncoder, ZlibEncoder};
use flate2::Compression;
use lodestone_core::{Error, Result};

/// Refuse to inflate more than this (decompression-bomb guard).
pub const MAX_UNWRAPPED_BYTES: usize = 256 * 1024 * 1024;
/// Never peel more than this many layers.
pub const MAX_LAYERS: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wrapper {
    Utf8Bom,
    Gzip,
    Zlib,
}

const ALL: [Wrapper; 3] = [Wrapper::Utf8Bom, Wrapper::Gzip, Wrapper::Zlib];

fn read_limited<R: Read>(reader: R) -> Result<Option<Vec<u8>>> {
    let mut out = Vec::new();
    let mut limited = reader.take(MAX_UNWRAPPED_BYTES as u64 + 1);
    if limited.read_to_end(&mut out).is_err() {
        return Ok(None); // not actually this kind of stream
    }
    if out.len() > MAX_UNWRAPPED_BYTES {
        return Err(Error::Safety(format!(
            "decompressed data exceeds {} MiB; refusing (possible decompression bomb)",
            MAX_UNWRAPPED_BYTES >> 20
        )));
    }
    Ok(Some(out))
}

impl Wrapper {
    pub fn name(self) -> &'static str {
        match self {
            Wrapper::Utf8Bom => "utf8-bom",
            Wrapper::Gzip => "gzip",
            Wrapper::Zlib => "zlib",
        }
    }

    /// Peel this layer if `bytes` carries it. `Ok(None)` means "not this wrapper".
    pub fn try_unwrap(self, bytes: &[u8]) -> Result<Option<Vec<u8>>> {
        match self {
            Wrapper::Utf8Bom => {
                if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
                    Ok(Some(bytes[3..].to_vec()))
                } else {
                    Ok(None)
                }
            }
            Wrapper::Gzip => {
                if bytes.len() < 18 || bytes[0] != 0x1f || bytes[1] != 0x8b || bytes[2] != 0x08 {
                    return Ok(None);
                }
                read_limited(GzDecoder::new(bytes))
            }
            Wrapper::Zlib => {
                if bytes.len() < 6 {
                    return Ok(None);
                }
                let (cmf, flg) = (bytes[0], bytes[1]);
                let header = (u16::from(cmf) << 8) | u16::from(flg);
                if cmf & 0x0f != 8 || header % 31 != 0 {
                    return Ok(None);
                }
                read_limited(ZlibDecoder::new(bytes))
            }
        }
    }

    pub fn wrap(self, bytes: &[u8]) -> Result<Vec<u8>> {
        match self {
            Wrapper::Utf8Bom => {
                let mut v: Vec<u8> = vec![0xEF, 0xBB, 0xBF];
                v.extend_from_slice(bytes);
                Ok(v)
            }
            Wrapper::Gzip => {
                let mut enc = GzEncoder::new(Vec::new(), Compression::default());
                enc.write_all(bytes)?;
                Ok(enc.finish()?)
            }
            Wrapper::Zlib => {
                let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
                enc.write_all(bytes)?;
                Ok(enc.finish()?)
            }
        }
    }
}

/// Peel every recognizable layer. Returns the layers (outermost first) and the payload.
pub fn peel(bytes: &[u8]) -> Result<(Vec<Wrapper>, Vec<u8>)> {
    let mut layers = Vec::new();
    let mut current = bytes.to_vec();
    'outer: for _ in 0..MAX_LAYERS {
        for w in ALL {
            if let Some(inner) = w.try_unwrap(&current)? {
                layers.push(w);
                current = inner;
                continue 'outer;
            }
        }
        break;
    }
    Ok((layers, current))
}

/// Re-apply layers (given outermost first) around `inner`.
pub fn reapply(inner: Vec<u8>, layers: &[Wrapper]) -> Result<Vec<u8>> {
    let mut data = inner;
    for w in layers.iter().rev() {
        data = w.wrap(&data)?;
    }
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gzip_roundtrip() {
        let payload = b"{\"gold\": 120, \"pad\": \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"}".to_vec();
        let wrapped = Wrapper::Gzip.wrap(&payload).unwrap();
        let (layers, inner) = peel(&wrapped).unwrap();
        assert_eq!(layers, vec![Wrapper::Gzip]);
        assert_eq!(inner, payload);
    }

    #[test]
    fn stacked_layers_peel_in_order_and_reapply() {
        let payload = b"[Game]\nGold=120\n".to_vec();
        let z = Wrapper::Zlib.wrap(&payload).unwrap();
        let bom_z = Wrapper::Utf8Bom.wrap(&z).unwrap();
        let (layers, inner) = peel(&bom_z).unwrap();
        assert_eq!(layers, vec![Wrapper::Utf8Bom, Wrapper::Zlib]);
        assert_eq!(inner, payload);
        let again = reapply(inner, &layers).unwrap();
        let (layers2, inner2) = peel(&again).unwrap();
        assert_eq!(layers2, layers);
        assert_eq!(inner2, payload);
    }

    #[test]
    fn plain_text_is_not_wrapped() {
        let (layers, inner) = peel(b"{\"a\":1}").unwrap();
        assert!(layers.is_empty());
        assert_eq!(inner, b"{\"a\":1}");
    }

    #[test]
    fn corrupt_gzip_is_left_alone() {
        let mut junk = vec![0x1f, 0x8b, 0x08];
        junk.extend_from_slice(&[0xAA; 40]);
        let (layers, _) = peel(&junk).unwrap();
        assert!(layers.is_empty());
    }
}
