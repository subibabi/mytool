//! Where scanned bytes come from. OS process backends (Windows
//! `ReadProcessMemory`, Linux `process_vm_readv`, macOS `mach_vm_read`) and
//! emulator bridges implement [`MemorySource`]; [`SliceSource`] is an in-memory
//! implementation used for tests and offline analysis of memory dumps.

use lodestone_core::{Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Region {
    pub base: u64,
    pub len: u64,
    pub writable: bool,
}

pub trait MemorySource {
    /// Readable regions worth scanning.
    fn regions(&self) -> Result<Vec<Region>>;
    /// Fill `buf` from `addr`. Fails if any byte is unreadable.
    fn read(&self, addr: u64, buf: &mut [u8]) -> Result<()>;
}

fn unreadable(addr: u64) -> Error {
    Error::NotFound(format!("unreadable memory at {addr:#x}"))
}

#[derive(Debug, Clone)]
pub struct SliceSource {
    base: u64,
    data: Vec<u8>,
}

impl SliceSource {
    pub fn new(base: u64, data: Vec<u8>) -> SliceSource {
        SliceSource { base, data }
    }

    pub fn zeroed(base: u64, len: usize) -> SliceSource {
        SliceSource {
            base,
            data: vec![0; len],
        }
    }

    pub fn len(&self) -> usize {
        self.data.len()
    }

    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    fn offset(&self, addr: u64, len: usize) -> Result<usize> {
        let off = addr.checked_sub(self.base).ok_or_else(|| unreadable(addr))? as usize;
        let end = off.checked_add(len).ok_or_else(|| unreadable(addr))?;
        if end > self.data.len() {
            return Err(unreadable(addr));
        }
        Ok(off)
    }

    /// Simulate the target program changing its memory.
    pub fn poke(&mut self, addr: u64, bytes: &[u8]) -> Result<()> {
        let off = self.offset(addr, bytes.len())?;
        self.data[off..off + bytes.len()].copy_from_slice(bytes);
        Ok(())
    }
}

impl MemorySource for SliceSource {
    fn regions(&self) -> Result<Vec<Region>> {
        Ok(vec![Region {
            base: self.base,
            len: self.data.len() as u64,
            writable: true,
        }])
    }

    fn read(&self, addr: u64, buf: &mut [u8]) -> Result<()> {
        let off = self.offset(addr, buf.len())?;
        buf.copy_from_slice(&self.data[off..off + buf.len()]);
        Ok(())
    }
}
