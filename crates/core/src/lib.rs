//! # lodestone-core
//!
//! The pieces every other crate builds on:
//!
//! * [`adapter`]: the `EngineAdapter` trait and its types (`Locator`, `Value`,
//!   `WriteMode`, `Undo`, `Caps`, `Candidate`, `Confidence`)
//! * [`model`]: entities → attributes → values, plus YAML profiles
//! * [`vault`] / [`journal`] / [`workspace`]: backups and undo
//! * [`ops`]: attribute-level read/write on top of any adapter

pub mod adapter;
pub mod error;
pub mod fsutil;
pub mod hash;
pub mod journal;
pub mod locator;
pub mod model;
pub mod ops;
pub mod suggest;
pub mod value;
pub mod vault;
pub mod workspace;

pub use adapter::{
    Candidate, Caps, Confidence, EngineAdapter, FileRestore, Session, Stream, Target, Undo,
    WriteMode,
};
pub use error::{Error, IoContext, Result};
pub use journal::{Journal, JournalRecord, OpEntry, RevertEntry};
pub use locator::{Endian, Locator};
pub use model::{
    AttrType, Attribute, Binding, Codec, ContentRating, Entity, EntityKind, Profile, Tag,
    Universe, WritePolicy,
};
pub use value::Value;
pub use vault::{BackupVault, RestoreReport, SnapshotId, SnapshotMeta};
pub use workspace::Workspace;
