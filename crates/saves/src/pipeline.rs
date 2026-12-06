//! The save pipeline: sniff → unwrap → parse → (edit) → serialize → verify →
//! backup → atomic write → read-back check.
//!
//! [`SaveFile`] owns one save through that whole life. The two safety rules are
//! enforced here, not left to callers:
//!
//! 1. Nothing is written until the bytes we are about to write have been
//!    re-parsed and shown to contain exactly the edited document.
//! 2. A verified snapshot of the original bytes is in the Backup Vault
//!    *before* the file is replaced.

use std::fs;
use std::path::{Path, PathBuf};

use lodestone_core::fsutil::atomic_write;
use lodestone_core::hash::sha256_hex;
use lodestone_core::{BackupVault, Error, IoContext, Locator, Result, SnapshotMeta, Value};

use crate::document::Document;
use crate::sniff::{sniff_bytes, Format, Sniff};
use crate::wrap::reapply;

/// Saves larger than this are refused outright.
pub const MAX_SAVE_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct CommitReport {
    pub path: PathBuf,
    pub snapshot: SnapshotMeta,
    pub pre_sha256: String,
    pub post_sha256: String,
    pub bytes_written: usize,
}

#[derive(Debug)]
pub struct SaveFile {
    path: PathBuf,
    sniff: Sniff,
    doc: Document,
    original_sha256: String,
    text_exact: bool,
    dirty: bool,
}

impl SaveFile {
    /// Stages 1–3: read, sniff (peeling envelope layers), parse.
    pub fn open(path: &Path) -> Result<SaveFile> {
        let meta = fs::metadata(path).at(path)?;
        if meta.len() > MAX_SAVE_BYTES {
            return Err(Error::Safety(format!(
                "{} is {} bytes; refusing to load saves over {} MiB",
                path.display(),
                meta.len(),
                MAX_SAVE_BYTES >> 20
            )));
        }
        let raw = fs::read(path).at(path)?;
        let (info, inner) = sniff_bytes(&raw)?;
        if info.format == Format::Unknown {
            return Err(Error::Unsupported(format!(
                "{}: unrecognized save format ({})",
                path.display(),
                info.notes.join("; ")
            )));
        }
        let text = std::str::from_utf8(&inner).map_err(|e| {
            Error::Parse(format!("{}: payload is not valid UTF-8: {e}", path.display()))
        })?;
        let doc = Document::parse(info.format, text)?;
        // Can we reproduce this exact text from the parsed model?
        let text_exact = doc.serialize()? == text;
        Ok(SaveFile {
            path: path.to_path_buf(),
            sniff: info,
            doc,
            original_sha256: sha256_hex(&raw),
            text_exact,
            dirty: false,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn sniff(&self) -> &Sniff {
        &self.sniff
    }

    pub fn format(&self) -> Format {
        self.sniff.format
    }

    pub fn doc(&self) -> &Document {
        &self.doc
    }

    /// True when parse → serialize reproduces the payload text byte-for-byte.
    /// When false, edits are still verified semantically but cosmetic details
    /// (float spelling, string escapes) may be normalized.
    pub fn is_text_exact(&self) -> bool {
        self.text_exact
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn original_sha256(&self) -> &str {
        &self.original_sha256
    }

    pub fn get(&self, loc: &Locator) -> Result<Value> {
        self.doc.get(loc)
    }

    /// Edit in memory. Returns the previous value. Nothing touches disk until `commit`.
    pub fn set(&mut self, loc: &Locator, new: &Value) -> Result<Value> {
        let previous = self.doc.set(loc, new)?;
        // Compare what is *stored* before and after, so rewriting a value with an
        // equivalent one (e.g. `true` onto an integer flag already at 1) is not an edit.
        if self.doc.get(loc)? != previous {
            self.dirty = true;
        }
        Ok(previous)
    }

    /// Stage 4: serialize the document and re-apply the envelope layers.
    pub fn serialize(&self) -> Result<Vec<u8>> {
        let text = self.doc.serialize()?;
        reapply(text.into_bytes(), &self.sniff.wrappers)
    }

    /// Stage 5: verify. Re-run sniff + parse on exactly the bytes we intend to
    /// write and require the same envelope, the same format, and the same data
    /// as the in-memory document.
    pub fn verify(&self, bytes: &[u8]) -> Result<()> {
        let (info, inner) = sniff_bytes(bytes)?;
        if info.wrappers != self.sniff.wrappers {
            return Err(Error::Verify(
                "envelope layers changed during re-serialization".into(),
            ));
        }
        if info.format != self.sniff.format {
            return Err(Error::Verify(format!(
                "format changed from {} to {}",
                self.sniff.format.name(),
                info.format.name()
            )));
        }
        let text = std::str::from_utf8(&inner)
            .map_err(|e| Error::Verify(format!("output is not valid UTF-8: {e}")))?;
        let reparsed = Document::parse(info.format, text)
            .map_err(|e| Error::Verify(format!("output does not re-parse: {e}")))?;
        if !self.doc.same_content(&reparsed) {
            return Err(Error::Verify(
                "re-parsed output differs from the edited document".into(),
            ));
        }
        Ok(())
    }

    /// Stages 4–7: serialize, verify, check for concurrent changes, snapshot the
    /// original into the vault (and prove the snapshot is readable), atomically
    /// replace the file, then read it back. If the read-back differs, the
    /// original is restored automatically.
    ///
    /// Returns `Ok(None)` when nothing changed (no write, no snapshot).
    pub fn commit(
        &mut self,
        vault: &BackupVault,
        game: &str,
        note: &str,
    ) -> Result<Option<CommitReport>> {
        if !self.dirty {
            return Ok(None);
        }
        let bytes = self.serialize()?;
        self.verify(&bytes)?;

        let current = fs::read(&self.path).at(&self.path)?;
        let pre_sha256 = sha256_hex(&current);
        if pre_sha256 != self.original_sha256 {
            return Err(Error::Conflict(format!(
                "{} changed on disk since it was opened (is the game running, or a cloud \
                 sync active?). Nothing was written.",
                self.path.display()
            )));
        }

        let snapshot = vault.snapshot_bytes(game, &self.path, &current, note)?;
        vault.verify(&snapshot.id)?;

        atomic_write(&self.path, &bytes)?;

        let written = fs::read(&self.path).at(&self.path)?;
        if written != bytes {
            let _ = vault.restore(&snapshot.id, Some(self.path.as_path()));
            return Err(Error::Verify(
                "read-back after write did not match; the original file was restored".into(),
            ));
        }

        let post_sha256 = sha256_hex(&written);
        self.original_sha256 = post_sha256.clone();
        self.dirty = false;
        Ok(Some(CommitReport {
            path: snapshot.original_path.clone(),
            snapshot,
            pre_sha256,
            post_sha256,
            bytes_written: bytes.len(),
        }))
    }
}
