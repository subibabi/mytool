//! Multi-level pointer chains: `[[module+o0]+o1]+o2`.

use lodestone_core::{Error, Result};

use crate::source::MemorySource;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PtrWidth {
    P32,
    P64,
}

pub fn read_ptr(src: &dyn MemorySource, addr: u64, width: PtrWidth) -> Result<u64> {
    match width {
        PtrWidth::P32 => {
            let mut b = [0u8; 4];
            src.read(addr, &mut b)?;
            Ok(u64::from(u32::from_le_bytes(b)))
        }
        PtrWidth::P64 => {
            let mut b = [0u8; 8];
            src.read(addr, &mut b)?;
            Ok(u64::from_le_bytes(b))
        }
    }
}

fn overflow(base: u64, off: i64) -> Error {
    Error::Parse(format!("address overflow: {base:#x} + {off}"))
}

/// Resolve `offsets` starting from `module_base`. The first offset is added to
/// the module base; every later offset is added after dereferencing. Returns
/// the address of the final value (not its contents). Every hop is validated:
/// unreadable or null pointers fail the whole chain.
pub fn resolve_chain(
    src: &dyn MemorySource,
    module_base: u64,
    offsets: &[i64],
    width: PtrWidth,
) -> Result<u64> {
    let (first, rest) = offsets
        .split_first()
        .ok_or_else(|| Error::Parse("a pointer chain needs at least one offset".into()))?;
    let mut cur = module_base
        .checked_add_signed(*first)
        .ok_or_else(|| overflow(module_base, *first))?;
    for off in rest {
        let ptr = read_ptr(src, cur, width)?;
        if ptr == 0 {
            return Err(Error::NotFound(format!(
                "null pointer at {cur:#x} while resolving chain"
            )));
        }
        cur = ptr
            .checked_add_signed(*off)
            .ok_or_else(|| overflow(ptr, *off))?;
    }
    Ok(cur)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::SliceSource;

    #[test]
    fn resolves_multi_level_chain() {
        // base 0x1000; [0x1010] -> 0x1040; value lives at 0x1040+0x8.
        let mut mem = SliceSource::zeroed(0x1000, 0x100);
        mem.poke(0x1010, &0x1040u64.to_le_bytes()).unwrap();
        mem.poke(0x1048, &777i32.to_le_bytes()).unwrap();
        let addr = resolve_chain(&mem, 0x1000, &[0x10, 0x8], PtrWidth::P64).unwrap();
        assert_eq!(addr, 0x1048);
        let mut b = [0u8; 4];
        mem.read(addr, &mut b).unwrap();
        assert_eq!(i32::from_le_bytes(b), 777);
    }

    #[test]
    fn single_offset_is_a_static_address() {
        let mem = SliceSource::zeroed(0x1000, 0x100);
        assert_eq!(resolve_chain(&mem, 0x1000, &[0x20], PtrWidth::P64).unwrap(), 0x1020);
    }

    #[test]
    fn null_and_unreadable_hops_fail() {
        let mut mem = SliceSource::zeroed(0x1000, 0x100);
        // Null pointer at the first hop.
        assert!(resolve_chain(&mem, 0x1000, &[0x10, 0x8], PtrWidth::P64).is_err());
        // Pointer into unmapped memory: the *next* hop cannot be read.
        mem.poke(0x1010, &0xDEAD_0000u64.to_le_bytes()).unwrap();
        assert!(resolve_chain(&mem, 0x1000, &[0x10, 0x0, 0x4], PtrWidth::P64).is_err());
        assert!(resolve_chain(&mem, 0x1000, &[], PtrWidth::P64).is_err());
    }

    #[test]
    fn thirty_two_bit_pointers() {
        let mut mem = SliceSource::zeroed(0x1000, 0x100);
        mem.poke(0x1000, &0x1080u32.to_le_bytes()).unwrap();
        assert_eq!(resolve_chain(&mem, 0x1000, &[0x0, 0x4], PtrWidth::P32).unwrap(), 0x1084);
    }
}
