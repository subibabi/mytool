//! A workspace bundles the Backup Vault and the undo journal under one directory.

use std::fs;
use std::path::PathBuf;

use crate::error::{IoContext, Result};
use crate::journal::Journal;
use crate::vault::BackupVault;

#[derive(Debug)]
pub struct Workspace {
    pub root: PathBuf,
    pub vault: BackupVault,
    pub journal: Journal,
}

impl Workspace {
    pub fn open(root: impl Into<PathBuf>) -> Result<Workspace> {
        let root = root.into();
        fs::create_dir_all(&root).at(&root)?;
        let vault = BackupVault::open(root.join("vault"))?;
        let journal = Journal::open(root.join("journal.jsonl"))?;
        Ok(Workspace {
            root,
            vault,
            journal,
        })
    }

    /// `$LODESTONE_HOME`, else the platform's per-user data directory.
    pub fn default_root() -> PathBuf {
        if let Some(p) = std::env::var_os("LODESTONE_HOME") {
            return PathBuf::from(p);
        }
        #[cfg(target_os = "windows")]
        {
            if let Some(p) = std::env::var_os("APPDATA") {
                return PathBuf::from(p).join("lodestone");
            }
        }
        #[cfg(target_os = "macos")]
        {
            if let Some(h) = std::env::var_os("HOME") {
                return PathBuf::from(h).join("Library/Application Support/lodestone");
            }
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            if let Some(x) = std::env::var_os("XDG_DATA_HOME") {
                return PathBuf::from(x).join("lodestone");
            }
            if let Some(h) = std::env::var_os("HOME") {
                return PathBuf::from(h).join(".local/share/lodestone");
            }
        }
        PathBuf::from(".lodestone")
    }
}
