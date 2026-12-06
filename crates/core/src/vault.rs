//! Backup Vault: content-addressed, zstd-compressed snapshots.
//!
//! Layout under the vault root:
//!
//! ```text
//! objects/ab/abcdef...64-hex.zst     compressed file contents, keyed by SHA-256 (deduplicated)
//! snapshots/<game>/<ts>-<sha12>.json  manifest: original path, hash, size, note, timestamp
//! ```
//!
//! Snapshot ids look like `my_game/0001764300000000-abcdef012345`.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::error::{Error, IoContext, Result};
use crate::fsutil::{absolutize, atomic_write};
use crate::hash::sha256_hex;

pub const ZSTD_LEVEL: i32 = 3;

/// Turn an arbitrary game name into a safe single path component.
pub fn sanitize_game(name: &str) -> String {
    let mapped: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed: String = mapped.trim_start_matches('.').chars().take(80).collect();
    if trimmed.is_empty() {
        "default".to_string()
    } else {
        trimmed
    }
}

/// Milliseconds since the epoch, strictly increasing within this process so
/// snapshot ids and journal entries have a total order.
pub(crate) fn next_timestamp_ms() -> u64 {
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let mut last = LAST.load(Ordering::Relaxed);
    loop {
        let next = now.max(last + 1);
        match LAST.compare_exchange(last, next, Ordering::SeqCst, Ordering::Relaxed) {
            Ok(_) => return next,
            Err(actual) => last = actual,
        }
    }
}

fn is_lower_hex(bytes: &[u8]) -> bool {
    bytes.iter().all(|c| matches!(*c, b'0'..=b'9' | b'a'..=b'f'))
}

// ----------------------------------------------------------- SnapshotId --

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct SnapshotId(String);

impl SnapshotId {
    fn make(game: &str, ts: u64, sha: &str) -> SnapshotId {
        SnapshotId(format!("{}/{:016}-{}", game, ts, &sha[..12]))
    }

    /// Validate and wrap an id string. Rejects anything that could escape the
    /// vault directory.
    pub fn parse(s: &str) -> Result<SnapshotId> {
        let bad = || Error::Vault(format!("malformed snapshot id `{s}`"));
        let (game, stamp) = s.split_once('/').ok_or_else(bad)?;
        let b = stamp.as_bytes();
        let stamp_ok = b.len() == 29
            && b[16] == b'-'
            && b[..16].iter().all(|c| c.is_ascii_digit())
            && is_lower_hex(&b[17..]);
        if game.is_empty() || sanitize_game(game) != game || !stamp_ok {
            return Err(bad());
        }
        Ok(SnapshotId(s.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn game(&self) -> &str {
        self.0.split('/').next().unwrap_or("")
    }

    fn stamp(&self) -> &str {
        self.0.split('/').nth(1).unwrap_or("")
    }
}

impl TryFrom<String> for SnapshotId {
    type Error = Error;
    fn try_from(s: String) -> Result<SnapshotId> {
        SnapshotId::parse(&s)
    }
}

impl From<SnapshotId> for String {
    fn from(id: SnapshotId) -> String {
        id.0
    }
}

impl std::fmt::Display for SnapshotId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

// -------------------------------------------------------- SnapshotMeta --

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotMeta {
    pub id: SnapshotId,
    pub game: String,
    pub original_path: PathBuf,
    pub sha256: String,
    pub size: u64,
    pub stored_size: u64,
    pub created_unix_ms: u64,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreReport {
    pub dest: PathBuf,
    /// If the destination held different content, it was snapshotted first so
    /// the rollback itself can be undone.
    pub pre_rollback: Option<SnapshotMeta>,
    pub bytes: u64,
    /// False when the destination already had the snapshot's exact content.
    pub changed: bool,
}

// ------------------------------------------------------------ the vault --

#[derive(Debug, Clone)]
pub struct BackupVault {
    root: PathBuf,
}

impl BackupVault {
    pub fn open(root: impl Into<PathBuf>) -> Result<BackupVault> {
        let root = root.into();
        for d in ["objects", "snapshots"] {
            let p = root.join(d);
            fs::create_dir_all(&p).at(&p)?;
        }
        Ok(BackupVault { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn blob_path(&self, sha: &str) -> PathBuf {
        self.root
            .join("objects")
            .join(&sha[..2])
            .join(format!("{sha}.zst"))
    }

    fn manifest_path(&self, id: &SnapshotId) -> PathBuf {
        self.root
            .join("snapshots")
            .join(id.game())
            .join(format!("{}.json", id.stamp()))
    }

    /// Snapshot a file on disk.
    pub fn snapshot_file(&self, game: &str, path: &Path, note: &str) -> Result<SnapshotMeta> {
        let bytes = fs::read(path).at(path)?;
        self.snapshot_bytes(game, path, &bytes, note)
    }

    /// Snapshot `bytes` that came from `original` (which need not still exist).
    pub fn snapshot_bytes(
        &self,
        game: &str,
        original: &Path,
        bytes: &[u8],
        note: &str,
    ) -> Result<SnapshotMeta> {
        let game = sanitize_game(game);
        let sha = sha256_hex(bytes);
        let blob = self.blob_path(&sha);

        // Reuse an existing blob only if it is intact; otherwise rewrite it.
        let stored_size = if blob.exists() && self.read_blob(&sha, bytes.len()).is_ok() {
            fs::metadata(&blob).at(&blob)?.len()
        } else {
            let packed = zstd::bulk::compress(bytes, ZSTD_LEVEL)
                .map_err(|e| Error::Vault(format!("compression failed: {e}")))?;
            atomic_write(&blob, &packed)?;
            packed.len() as u64
        };

        let ts = next_timestamp_ms();
        let id = SnapshotId::make(&game, ts, &sha);
        let meta = SnapshotMeta {
            id: id.clone(),
            game,
            original_path: absolutize(original),
            sha256: sha,
            size: bytes.len() as u64,
            stored_size,
            created_unix_ms: ts,
            note: note.to_string(),
        };
        let json = serde_json::to_vec_pretty(&meta)?;
        atomic_write(&self.manifest_path(&id), &json)?;
        Ok(meta)
    }

    /// All snapshots for a game, oldest first.
    pub fn list(&self, game: &str) -> Result<Vec<SnapshotMeta>> {
        let dir = self.root.join("snapshots").join(sanitize_game(game));
        if !dir.exists() {
            return Ok(Vec::new());
        }
        let mut metas = Vec::new();
        for entry in fs::read_dir(&dir).at(&dir)? {
            let entry = entry.at(&dir)?;
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let data = fs::read(&path).at(&path)?;
            let meta: SnapshotMeta = serde_json::from_slice(&data)?;
            metas.push(meta);
        }
        metas.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(metas)
    }

    pub fn get(&self, id: &SnapshotId) -> Result<SnapshotMeta> {
        let path = self.manifest_path(id);
        let data = match fs::read(&path) {
            Ok(d) => d,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(Error::NotFound(format!("snapshot {id}")))
            }
            Err(e) => return Err(Error::IoAt { path, source: e }),
        };
        let meta: SnapshotMeta = serde_json::from_slice(&data)?;
        if &meta.id != id {
            return Err(Error::Vault(format!("manifest for {id} names a different id")));
        }
        // The hash names a file on disk; never trust a manifest to name anything else.
        if meta.sha256.len() != 64 || !is_lower_hex(meta.sha256.as_bytes()) {
            return Err(Error::Vault(format!("manifest for {id} has a malformed hash")));
        }
        Ok(meta)
    }

    fn read_blob(&self, sha: &str, expected_size: usize) -> Result<Vec<u8>> {
        let path = self.blob_path(sha);
        let packed = fs::read(&path).at(&path)?;
        let corrupt = |why: String| Error::Vault(format!("corrupt blob {sha}: {why}"));
        let decoder = zstd::stream::read::Decoder::new(&packed[..])
            .map_err(|e| corrupt(e.to_string()))?;
        let mut out = Vec::with_capacity(expected_size.min(64 << 20));
        decoder
            .take(expected_size as u64 + 1)
            .read_to_end(&mut out)
            .map_err(|e| corrupt(e.to_string()))?;
        if out.len() != expected_size {
            return Err(corrupt(format!(
                "expected {expected_size} bytes, got {}",
                out.len()
            )));
        }
        if sha256_hex(&out) != sha {
            return Err(corrupt("hash mismatch".into()));
        }
        Ok(out)
    }

    /// Read a snapshot's bytes, verifying size and hash.
    pub fn read(&self, id: &SnapshotId) -> Result<Vec<u8>> {
        let meta = self.get(id)?;
        self.read_blob(&meta.sha256, meta.size as usize)
    }

    /// Check that a snapshot can be read back intact.
    pub fn verify(&self, id: &SnapshotId) -> Result<()> {
        self.read(id).map(|_| ())
    }

    /// Restore a snapshot to `dest` (default: where it came from). If the
    /// destination exists with different content it is snapshotted first, so a
    /// rollback can itself be rolled back.
    pub fn restore(&self, id: &SnapshotId, dest: Option<&Path>) -> Result<RestoreReport> {
        let meta = self.get(id)?;
        let data = self.read_blob(&meta.sha256, meta.size as usize)?;
        let dest: PathBuf = match dest {
            Some(p) => p.to_path_buf(),
            None => meta.original_path.clone(),
        };

        let mut pre_rollback = None;
        let mut changed = true;
        if dest.exists() {
            let current = fs::read(&dest).at(&dest)?;
            if sha256_hex(&current) == meta.sha256 {
                changed = false;
            } else {
                pre_rollback = Some(self.snapshot_bytes(
                    &meta.game,
                    &dest,
                    &current,
                    &format!("pre-rollback of {}", meta.id),
                )?);
            }
        }
        if changed {
            atomic_write(&dest, &data)?;
            let written = fs::read(&dest).at(&dest)?;
            if sha256_hex(&written) != meta.sha256 {
                return Err(Error::Verify(format!(
                    "{} does not match snapshot {} after restore",
                    dest.display(),
                    meta.id
                )));
            }
        }
        Ok(RestoreReport {
            dest,
            pre_rollback,
            bytes: meta.size,
            changed,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_is_a_single_safe_component() {
        assert_eq!(sanitize_game("my game!"), "my_game_");
        assert_eq!(sanitize_game("../../etc"), "_.._etc");
        assert_eq!(sanitize_game("..."), "default");
        assert_eq!(sanitize_game("renpy/example-vn"), "renpy_example-vn");
    }

    #[test]
    fn timestamps_strictly_increase() {
        let a = next_timestamp_ms();
        let b = next_timestamp_ms();
        assert!(b > a);
    }

    #[test]
    fn snapshot_id_parse_rejects_traversal() {
        assert!(SnapshotId::parse("../x/0000000000000001-abcdef012345").is_err());
        assert!(SnapshotId::parse("game/../0000000000000001-abcdef012345").is_err());
        assert!(SnapshotId::parse("game/0000000000000001-ABCDEF012345").is_err());
        assert!(SnapshotId::parse("game/0000000000000001-abcdef012345").is_ok());
    }
}
