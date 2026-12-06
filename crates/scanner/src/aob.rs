//! Array-of-bytes signatures, IDA style: `48 8B 05 ?? ?? ?? ?? 89`.
//! Signatures with wildcards survive minor game updates that shift addresses.

use lodestone_core::{Error, Result};

use crate::source::MemorySource;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pattern {
    bytes: Vec<u8>,
    /// `true` = this byte must match; `false` = wildcard.
    mask: Vec<bool>,
}

impl Pattern {
    pub fn parse(s: &str) -> Result<Pattern> {
        let mut bytes = Vec::new();
        let mut mask = Vec::new();
        for tok in s.split_whitespace() {
            if tok == "?" || tok == "??" {
                bytes.push(0);
                mask.push(false);
            } else if tok.len() == 2 {
                let b = u8::from_str_radix(tok, 16)
                    .map_err(|_| Error::Parse(format!("bad byte `{tok}` in pattern")))?;
                bytes.push(b);
                mask.push(true);
            } else {
                return Err(Error::Parse(format!("bad token `{tok}` in pattern")));
            }
        }
        if bytes.is_empty() {
            return Err(Error::Parse("empty pattern".into()));
        }
        if !mask.iter().any(|&m| m) {
            return Err(Error::Parse("a pattern needs at least one fixed byte".into()));
        }
        Ok(Pattern { bytes, mask })
    }

    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    /// Offsets of every match in `hay`.
    pub fn find_all(&self, hay: &[u8]) -> Vec<usize> {
        let m = self.bytes.len();
        if hay.len() < m {
            return Vec::new();
        }
        let anchor = self.mask.iter().position(|&x| x).unwrap_or(0);
        let mut out = Vec::new();
        for start in 0..=(hay.len() - m) {
            if hay[start + anchor] != self.bytes[anchor] {
                continue;
            }
            let ok = self
                .bytes
                .iter()
                .zip(&self.mask)
                .zip(&hay[start..start + m])
                .all(|((b, &fixed), h)| !fixed || b == h);
            if ok {
                out.push(start);
            }
        }
        out
    }

    pub fn find_first(&self, hay: &[u8]) -> Option<usize> {
        self.find_all(hay).into_iter().next()
    }
}

/// Resolve an x64 RIP-relative operand: the signature matched an instruction at
/// `instr_addr` whose 32-bit displacement sits `disp_offset` bytes in, and the
/// instruction is `instr_len` bytes long. Returns the address it refers to.
pub fn rip_relative_target(
    src: &dyn MemorySource,
    instr_addr: u64,
    disp_offset: usize,
    instr_len: usize,
) -> Result<u64> {
    let mut b = [0u8; 4];
    src.read(instr_addr + disp_offset as u64, &mut b)?;
    let disp = i64::from(i32::from_le_bytes(b));
    instr_addr
        .checked_add(instr_len as u64)
        .and_then(|next| next.checked_add_signed(disp))
        .ok_or_else(|| Error::Parse("RIP-relative target overflows the address space".into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::SliceSource;

    #[test]
    fn parses_and_matches_with_wildcards() {
        let p = Pattern::parse("48 8B 05 ?? ?? ?? ?? 89").unwrap();
        assert_eq!(p.len(), 8);
        let hay = [
            0x90, 0x48, 0x8B, 0x05, 0x10, 0x20, 0x30, 0x00, 0x89, 0x48, 0x8B, 0x05, 0, 0, 0, 0,
            0x89,
        ];
        assert_eq!(p.find_all(&hay), vec![1, 9]);
        assert_eq!(p.find_first(&hay), Some(1));
        assert!(p.find_first(&hay[..5]).is_none());
    }

    #[test]
    fn rejects_bad_patterns() {
        assert!(Pattern::parse("").is_err());
        assert!(Pattern::parse("?? ??").is_err());
        assert!(Pattern::parse("4G 00").is_err());
        assert!(Pattern::parse("123").is_err());
    }

    #[test]
    fn rip_relative_resolution() {
        // mov rax, [rip+0x100] at 0x1000, 7 bytes long -> target 0x1107.
        let mut mem = SliceSource::zeroed(0x1000, 0x200);
        mem.poke(0x1000, &[0x48, 0x8B, 0x05, 0x00, 0x01, 0x00, 0x00]).unwrap();
        assert_eq!(rip_relative_target(&mem, 0x1000, 3, 7).unwrap(), 0x1107);
        // Negative displacement.
        mem.poke(0x1010, &[0x48, 0x8B, 0x05, 0xF0, 0xFF, 0xFF, 0xFF]).unwrap();
        assert_eq!(rip_relative_target(&mem, 0x1010, 3, 7).unwrap(), 0x1017 - 16);
    }
}
