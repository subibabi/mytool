//! # lodestone-adapters
//!
//! Engine bridges behind the `EngineAdapter` trait.
//!
//! * [`file::FileAdapter`]: JSON/INI saves via the save pipeline (built)
//! * [`engines`]: engine fingerprinting, plus detect-only placeholders for the
//!   bridges on the roadmap (Ren'Py, RPG Maker, Unity, Unreal, GameMaker, Godot)
//! * [`registry::Registry`]: pick the best adapter for a target

pub mod engines;
pub mod file;
pub mod registry;

pub use engines::{detect_engines, Detection, EngineKind, PlannedAdapter};
pub use file::FileAdapter;
pub use registry::{Ranked, Registry};
