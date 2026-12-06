//! Undo journal: an append-only JSON-lines log of every write.
//!
//! The journal is a convenience index over the Backup Vault, not the source of
//! truth: an unreadable line is skipped rather than blocking new edits.

use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::adapter::Undo;
use crate::error::{Error, IoContext, Result};
use crate::vault::next_timestamp_ms;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OpEntry {
    pub seq: u64,
    pub ts_ms: u64,
    pub game: String,
    /// `entity.attribute`, when the write came from a profile.
    pub attr: Option<String>,
    pub undo: Undo,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevertEntry {
    pub seq: u64,
    pub ts_ms: u64,
    pub game: String,
    /// The `seq` of the op this reverts.
    pub of: u64,
    pub method: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum JournalRecord {
    Op(OpEntry),
    Revert(RevertEntry),
}

impl JournalRecord {
    pub fn seq(&self) -> u64 {
        match self {
            JournalRecord::Op(o) => o.seq,
            JournalRecord::Revert(r) => r.seq,
        }
    }
}

#[derive(Debug)]
pub struct Journal {
    path: PathBuf,
    lock: Mutex<()>,
}

impl Journal {
    pub fn open(path: impl Into<PathBuf>) -> Result<Journal> {
        let path = path.into();
        if let Some(dir) = path.parent() {
            if !dir.as_os_str().is_empty() {
                fs::create_dir_all(dir).at(dir)?;
            }
        }
        Ok(Journal {
            path,
            lock: Mutex::new(()),
        })
    }

    pub fn records(&self) -> Result<Vec<JournalRecord>> {
        let text = match fs::read_to_string(&self.path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => {
                return Err(Error::IoAt {
                    path: self.path.clone(),
                    source: e,
                })
            }
        };
        Ok(text
            .lines()
            .filter(|l| !l.trim().is_empty())
            .filter_map(|l| serde_json::from_str::<JournalRecord>(l).ok())
            .collect())
    }

    fn append(&self, make: impl FnOnce(u64, u64) -> JournalRecord) -> Result<u64> {
        let _guard = self
            .lock
            .lock()
            .map_err(|_| Error::Vault("journal lock poisoned".into()))?;
        let records = self.records()?;
        let seq = records.iter().map(|r| r.seq()).max().unwrap_or(0) + 1;
        let record = make(seq, next_timestamp_ms());
        let mut line = serde_json::to_string(&record)?;
        line.push('\n');

        // If a crash left a torn last line, start a fresh line first.
        let needs_newline = match fs::read(&self.path) {
            Ok(b) => !b.is_empty() && b.last() != Some(&b'\n'),
            Err(_) => false,
        };
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .at(&self.path)?;
        if needs_newline {
            f.write_all(b"\n").at(&self.path)?;
        }
        f.write_all(line.as_bytes()).at(&self.path)?;
        f.sync_data().at(&self.path)?;
        Ok(seq)
    }

    /// Record a write. Returns its sequence number.
    pub fn append_op(&self, game: &str, attr: Option<&str>, undo: &Undo) -> Result<u64> {
        let game = game.to_string();
        let attr = attr.map(str::to_string);
        let undo = undo.clone();
        self.append(move |seq, ts_ms| {
            JournalRecord::Op(OpEntry {
                seq,
                ts_ms,
                game,
                attr,
                undo,
            })
        })
    }

    /// Record that op `of` was reverted.
    pub fn append_revert(&self, game: &str, of: u64, method: &str) -> Result<u64> {
        let game = game.to_string();
        let method = method.to_string();
        self.append(move |seq, ts_ms| {
            JournalRecord::Revert(RevertEntry {
                seq,
                ts_ms,
                game,
                of,
                method,
            })
        })
    }

    /// Ops (oldest first) paired with whether they have been reverted.
    pub fn history(&self, game: Option<&str>) -> Result<Vec<(OpEntry, bool)>> {
        let records = self.records()?;
        let reverted: HashSet<u64> = records
            .iter()
            .filter_map(|r| match r {
                JournalRecord::Revert(v) => Some(v.of),
                JournalRecord::Op(_) => None,
            })
            .collect();
        Ok(records
            .into_iter()
            .filter_map(|r| match r {
                JournalRecord::Op(o) if game.map_or(true, |g| o.game == g) => {
                    let was_reverted = reverted.contains(&o.seq);
                    Some((o, was_reverted))
                }
                _ => None,
            })
            .collect())
    }

    /// The most recent op that has not been reverted.
    pub fn last_active(&self, game: Option<&str>) -> Result<Option<OpEntry>> {
        Ok(self
            .history(game)?
            .into_iter()
            .rev()
            .find(|(_, reverted)| !*reverted)
            .map(|(op, _)| op))
    }
}
