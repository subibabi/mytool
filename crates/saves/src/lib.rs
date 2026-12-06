//! # lodestone-saves
//!
//! The save-file pipeline for JSON and INI saves (with BOM / gzip / zlib
//! envelopes): **sniff → unwrap → parse → serialize → verify → backup →
//! atomic write**. See [`SaveFile`].
//!
//! Encrypted or proprietary formats plug in later as additional codecs; this
//! crate never brute-forces keys, and a save it cannot recognize is reported as
//! unsupported rather than guessed at.

pub mod document;
pub mod ini;
pub mod jsonpath;
pub mod pipeline;
pub mod sniff;
pub mod wrap;

pub use document::{Document, Indent, JsonDoc, Leaf};
pub use ini::{IniDoc, IniEntry};
pub use pipeline::{CommitReport, SaveFile, MAX_SAVE_BYTES};
pub use sniff::{sniff_bytes, Format, Sniff};
pub use wrap::Wrapper;
