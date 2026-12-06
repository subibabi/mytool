//! Error type shared by every Lodestone crate.

use std::path::{Path, PathBuf};

use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("I/O error at {}: {}", .path.display(), .source)]
    IoAt {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("YAML error: {0}")]
    Yaml(#[from] serde_yaml::Error),

    #[error("parse error: {0}")]
    Parse(String),

    #[error("type mismatch: expected {expected}, got {got}")]
    Type { expected: String, got: String },

    #[error("value {value} is outside the allowed range [{min}, {max}]")]
    OutOfRange {
        value: String,
        min: String,
        max: String,
    },

    #[error("not found: {0}")]
    NotFound(String),

    #[error("unsupported: {0}")]
    Unsupported(String),

    #[error("verification failed: {0}")]
    Verify(String),

    #[error("backup vault: {0}")]
    Vault(String),

    #[error("invalid profile: {0}")]
    Profile(String),

    #[error("conflict: {0}")]
    Conflict(String),

    #[error("refused for safety: {0}")]
    Safety(String),
}

impl Error {
    pub fn type_mismatch(expected: impl Into<String>, got: impl Into<String>) -> Error {
        Error::Type {
            expected: expected.into(),
            got: got.into(),
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// Attach a path to an `io::Result`.
pub trait IoContext<T> {
    fn at(self, path: &Path) -> Result<T>;
}

impl<T> IoContext<T> for std::io::Result<T> {
    fn at(self, path: &Path) -> Result<T> {
        self.map_err(|source| Error::IoAt {
            path: path.to_path_buf(),
            source,
        })
    }
}
