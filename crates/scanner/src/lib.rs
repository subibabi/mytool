//! # lodestone-scanner
//!
//! Value discovery for when no profile exists yet:
//!
//! * [`scan`]: iterative value scans (exact / changed / unchanged / increased /
//!   decreased / between, int and float widths) over any [`source::MemorySource`]
//! * [`aob`]: IDA-style byte signatures and RIP-relative resolution
//! * [`pointer`]: multi-level pointer chain resolution
//!
//! OS-level backends (reading another process) are separate `MemorySource`
//! implementations and intentionally not part of this crate yet: they sit
//! behind the anti-cheat sentinel and online-mode guard on the roadmap.

pub mod aob;
pub mod pointer;
pub mod scan;
pub mod source;

pub use aob::{rip_relative_target, Pattern};
pub use pointer::{read_ptr, resolve_chain, PtrWidth};
pub use scan::{candidates_for_display, Cell, Filter, Hit, Scan, ScanType};
pub use source::{MemorySource, Region, SliceSource};
