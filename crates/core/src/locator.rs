//! Locators say *where* a value lives. A locator is serialized flat with an
//! `adapter` tag, so profile bindings read naturally:
//!
//! ```yaml
//! bind: {adapter: save.json, file: slot1.json, path: "$.party.gold"}
//! ```

use std::fmt;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Endian {
    #[default]
    Little,
    Big,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "adapter")]
pub enum Locator {
    /// A node inside a JSON save. `path` is `$.a.b[0]`, `a.b[0]` or an RFC 6901 pointer.
    #[serde(rename = "save.json")]
    Json {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        file: Option<String>,
    },
    /// A `key = value` line inside an INI file. Use an empty `section` for global keys.
    #[serde(rename = "save.ini")]
    Ini {
        section: String,
        key: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        file: Option<String>,
    },
    /// Ren'Py store variable (needs the in-process Ren'Py agent).
    #[serde(rename = "renpy.store")]
    RenpyStore { path: String },
    /// Ren'Py `persistent.*` attribute.
    #[serde(rename = "renpy.persistent")]
    RenpyPersistent { path: String },
    #[serde(rename = "rpgmaker.switch")]
    RpgMakerSwitch { id: u32 },
    #[serde(rename = "rpgmaker.variable")]
    RpgMakerVariable { id: u32 },
    /// `[[module+offsets[0]]+offsets[1]]+...`
    #[serde(rename = "memory.chain")]
    MemoryChain { module: String, offsets: Vec<i64> },
    /// Array-of-bytes signature, IDA style (`48 8B 05 ?? ?? ?? ??`).
    #[serde(rename = "memory.aob")]
    MemorySignature {
        pattern: String,
        #[serde(default)]
        rip_relative: bool,
        #[serde(default)]
        offset: i64,
    },
    #[serde(rename = "registry")]
    Registry {
        hive: String,
        key: String,
        value: String,
    },
    /// Guest address inside an emulator.
    #[serde(rename = "emu.address")]
    EmuAddress {
        space: String,
        address: u64,
        #[serde(default)]
        endian: Endian,
    },
}

impl Locator {
    pub fn adapter_id(&self) -> &'static str {
        match self {
            Locator::Json { .. } => "save.json",
            Locator::Ini { .. } => "save.ini",
            Locator::RenpyStore { .. } => "renpy.store",
            Locator::RenpyPersistent { .. } => "renpy.persistent",
            Locator::RpgMakerSwitch { .. } => "rpgmaker.switch",
            Locator::RpgMakerVariable { .. } => "rpgmaker.variable",
            Locator::MemoryChain { .. } => "memory.chain",
            Locator::MemorySignature { .. } => "memory.aob",
            Locator::Registry { .. } => "registry",
            Locator::EmuAddress { .. } => "emu.address",
        }
    }

    /// The save file this locator names, if it names one.
    pub fn file(&self) -> Option<&str> {
        match self {
            Locator::Json { file, .. } | Locator::Ini { file, .. } => file.as_deref(),
            _ => None,
        }
    }

    /// Replace (or clear) the file this locator names. No-op for locators
    /// that do not address a file.
    pub fn with_file(mut self, new_file: Option<String>) -> Locator {
        match &mut self {
            Locator::Json { file, .. } | Locator::Ini { file, .. } => *file = new_file,
            _ => {}
        }
        self
    }
}

impl fmt::Display for Locator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Locator::Json { path, .. } => write!(f, "save.json:{path}"),
            Locator::Ini { section, key, .. } => write!(f, "save.ini:[{section}]{key}"),
            Locator::RenpyStore { path } => write!(f, "renpy.store:{path}"),
            Locator::RenpyPersistent { path } => write!(f, "renpy.persistent:{path}"),
            Locator::RpgMakerSwitch { id } => write!(f, "rpgmaker.switch:{id}"),
            Locator::RpgMakerVariable { id } => write!(f, "rpgmaker.variable:{id}"),
            Locator::MemoryChain { module, offsets } => {
                write!(f, "memory.chain:{module}")?;
                for o in offsets {
                    write!(f, "+{o:#x}")?;
                }
                Ok(())
            }
            Locator::MemorySignature { pattern, .. } => write!(f, "memory.aob:{pattern}"),
            Locator::Registry { hive, key, value } => write!(f, "registry:{hive}\\{key}\\{value}"),
            Locator::EmuAddress { space, address, .. } => {
                write!(f, "emu.address:{space}@{address:#x}")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn with_file_only_touches_file_locators() {
        let l = Locator::Json {
            path: "$.a".into(),
            file: Some("x.json".into()),
        };
        assert_eq!(l.file(), Some("x.json"));
        assert_eq!(l.clone().with_file(None).file(), None);
        let s = Locator::RenpyStore { path: "store.x".into() };
        assert_eq!(s.clone().with_file(Some("y".into())), s);
    }
}
