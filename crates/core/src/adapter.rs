//! The adapter contract and the types it speaks.

use std::fmt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use bitflags::bitflags;
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::locator::Locator;
use crate::model::{AttrType, Tag};
use crate::value::Value;
use crate::vault::SnapshotId;

/// A stream of observed values. Iterators may block while waiting for change.
pub type Stream<T> = Box<dyn Iterator<Item = T> + Send>;

// ----------------------------------------------------------- Confidence --

/// How sure an adapter or heuristic is, in `0.0..=1.0`.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Confidence(f32);

impl Confidence {
    pub const NONE: Confidence = Confidence(0.0);
    pub const LOW: Confidence = Confidence(0.25);
    pub const MEDIUM: Confidence = Confidence(0.5);
    pub const HIGH: Confidence = Confidence(0.9);
    pub const CERTAIN: Confidence = Confidence(1.0);

    /// Clamps into range; NaN becomes 0.
    pub fn new(v: f32) -> Confidence {
        if v.is_nan() {
            Confidence(0.0)
        } else {
            Confidence(v.clamp(0.0, 1.0))
        }
    }

    pub fn get(self) -> f32 {
        self.0
    }

    pub fn is_some(self) -> bool {
        self.0 > 0.0
    }
}

impl fmt::Display for Confidence {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:.2}", self.0)
    }
}

// ----------------------------------------------------------------- Caps --

bitflags! {
    /// What an adapter can do.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub struct Caps: u32 {
        const READ      = 1 << 0;
        const WRITE     = 1 << 1;
        const FREEZE    = 1 << 2;
        const WATCH     = 1 << 3;
        const ENUMERATE = 1 << 4;
        const HOOK      = 1 << 5;
        const CALL      = 1 << 6;
    }
}

impl fmt::Display for Caps {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_empty() {
            return write!(f, "none");
        }
        let names: Vec<&str> = self.iter_names().map(|(n, _)| n).collect();
        write!(f, "{}", names.join("|"))
    }
}

// --------------------------------------------------------------- Target --

/// What an adapter is pointed at: a game directory, save files, a process.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Target {
    pub root: PathBuf,
    pub save_files: Vec<PathBuf>,
    pub pid: Option<u32>,
}

impl Target {
    pub fn for_dir(root: impl Into<PathBuf>) -> Target {
        Target {
            root: root.into(),
            save_files: Vec::new(),
            pid: None,
        }
    }

    pub fn for_save(root: impl Into<PathBuf>, save: impl Into<PathBuf>) -> Target {
        Target {
            root: root.into(),
            save_files: vec![save.into()],
            pid: None,
        }
    }
}

// -------------------------------------------------------------- Session --

static SESSION_COUNTER: AtomicU64 = AtomicU64::new(0);

/// An attached adapter instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    pub id: String,
    pub adapter: String,
    pub target: Target,
}

impl Session {
    pub fn new(adapter: impl Into<String>, target: Target) -> Session {
        let n = SESSION_COUNTER.fetch_add(1, Ordering::Relaxed);
        Session {
            id: format!("{}-{}", std::process::id(), n),
            adapter: adapter.into(),
            target,
        }
    }
}

// ------------------------------------------------------------ Candidate --

/// A value an adapter found while enumerating, with a suggested identity.
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub locator: Locator,
    pub name: String,
    pub display: String,
    pub ty: AttrType,
    pub current: Value,
    pub suggested_tag: Option<Tag>,
    pub confidence: Confidence,
}

// ------------------------------------------------------------ WriteMode --

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum WriteMode {
    /// Replace the value.
    Set,
    /// Add a numeric delta to the current value.
    Add,
    /// Replace the value after clamping it into the bounds.
    Clamp { min: Option<f64>, max: Option<f64> },
    /// Keep re-asserting the value. Needs `Caps::FREEZE`.
    Freeze { interval_ms: u64 },
}

impl WriteMode {
    /// Compute the single value this mode would store, given the previous value
    /// and the requested one. `Freeze` is continuous and cannot be resolved.
    pub fn resolve(&self, previous: &Value, requested: Value) -> Result<Value> {
        match self {
            WriteMode::Set => Ok(requested),
            WriteMode::Add => add_values(previous, &requested),
            WriteMode::Clamp { min, max } => clamp_value(requested, *min, *max),
            WriteMode::Freeze { .. } => Err(Error::Unsupported(
                "freeze is continuous; it cannot be resolved to a single value".into(),
            )),
        }
    }
}

fn add_values(prev: &Value, delta: &Value) -> Result<Value> {
    match (prev, delta) {
        (Value::Int(a), Value::Int(b)) => a.checked_add(*b).map(Value::Int).ok_or_else(|| {
            Error::OutOfRange {
                value: format!("{a} + {b}"),
                min: i64::MIN.to_string(),
                max: i64::MAX.to_string(),
            }
        }),
        (a, b) => match (a.as_f64(), b.as_f64()) {
            (Some(x), Some(y)) => {
                let s = x + y;
                if s.is_finite() {
                    Ok(Value::Float(s))
                } else {
                    Err(Error::OutOfRange {
                        value: format!("{x} + {y}"),
                        min: "-inf".into(),
                        max: "inf".into(),
                    })
                }
            }
            _ => Err(Error::type_mismatch(
                "numbers",
                format!("{} + {}", a.type_name(), b.type_name()),
            )),
        },
    }
}

fn clamp_value(v: Value, min: Option<f64>, max: Option<f64>) -> Result<Value> {
    if let (Some(lo), Some(hi)) = (min, max) {
        if lo > hi {
            return Err(Error::Parse(format!("invalid clamp bounds [{lo}, {hi}]")));
        }
    }
    match v {
        Value::Int(i) => {
            let mut x = i;
            if let Some(lo) = min {
                x = x.max(lo.ceil() as i64);
            }
            if let Some(hi) = max {
                x = x.min(hi.floor() as i64);
            }
            Ok(Value::Int(x))
        }
        Value::Float(f) => {
            let mut x = f;
            if let Some(lo) = min {
                x = x.max(lo);
            }
            if let Some(hi) = max {
                x = x.min(hi);
            }
            Ok(Value::Float(x))
        }
        other => Err(Error::type_mismatch("number", other.type_name())),
    }
}

// ----------------------------------------------------------------- Undo --

/// Where to restore a file-backed write from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRestore {
    /// Snapshot of the file taken *before* the write.
    pub snapshot: SnapshotId,
    pub file: PathBuf,
    /// SHA-256 of the file right after the write. If the file still has this
    /// hash, restoring the snapshot cannot discard anyone else's changes.
    pub post_sha256: String,
}

/// Everything needed to reverse one write. `previous` and `applied` are the
/// raw stored values (after any codec encoding).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Undo {
    pub locator: Locator,
    pub previous: Value,
    pub applied: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restore: Option<FileRestore>,
}

// ---------------------------------------------------------- EngineAdapter --

/// The contract every bridge implements: save files, in-process agents,
/// emulators, native memory, CDP, and so on.
pub trait EngineAdapter {
    /// How likely this adapter can drive the target (0.0 = not at all).
    fn detect(&self, t: &Target) -> Confidence;
    fn capabilities(&self) -> Caps;
    fn attach(&mut self, t: &Target) -> Result<Session>;
    /// Variables, switches and collections worth offering to the user.
    fn enumerate(&self, s: &Session) -> Vec<Candidate>;
    fn read(&self, s: &Session, l: &Locator) -> Result<Value>;
    fn write(&self, s: &Session, l: &Locator, v: Value, m: WriteMode) -> Result<Undo>;
    fn watch(&self, s: &Session, l: &Locator) -> Stream<Value>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confidence_clamps() {
        assert_eq!(Confidence::new(7.0).get(), 1.0);
        assert_eq!(Confidence::new(-1.0).get(), 0.0);
        assert_eq!(Confidence::new(f32::NAN).get(), 0.0);
        assert!(Confidence::HIGH > Confidence::MEDIUM);
    }

    #[test]
    fn caps_display() {
        assert_eq!((Caps::READ | Caps::WRITE).to_string(), "READ|WRITE");
        assert_eq!(Caps::empty().to_string(), "none");
    }

    #[test]
    fn write_modes_resolve() {
        let prev = Value::Int(10);
        assert_eq!(WriteMode::Set.resolve(&prev, Value::Int(3)).unwrap(), Value::Int(3));
        assert_eq!(WriteMode::Add.resolve(&prev, Value::Int(-4)).unwrap(), Value::Int(6));
        assert_eq!(
            WriteMode::Add.resolve(&Value::Float(1.5), Value::Int(1)).unwrap(),
            Value::Float(2.5)
        );
        let clamp = WriteMode::Clamp { min: Some(0.0), max: Some(99.0) };
        assert_eq!(clamp.resolve(&prev, Value::Int(500)).unwrap(), Value::Int(99));
        assert!(WriteMode::Freeze { interval_ms: 10 }.resolve(&prev, Value::Int(1)).is_err());
        assert!(WriteMode::Add.resolve(&Value::Int(i64::MAX), Value::Int(1)).is_err());
    }
}
