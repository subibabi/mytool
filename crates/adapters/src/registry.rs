//! Adapter registry: rank adapters by detection confidence and attach the best
//! one that can actually read.

use std::sync::Arc;

use lodestone_core::{
    Caps, Confidence, EngineAdapter, Error, Result, Session, Target, Workspace,
};

use crate::engines::{EngineKind, PlannedAdapter};
use crate::file::FileAdapter;

struct Entry {
    name: String,
    adapter: Box<dyn EngineAdapter>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Ranked {
    pub index: usize,
    pub name: String,
    pub confidence: Confidence,
}

#[derive(Default)]
pub struct Registry {
    entries: Vec<Entry>,
}

impl Registry {
    pub fn new() -> Registry {
        Registry {
            entries: Vec::new(),
        }
    }

    /// The file adapter plus detect-only placeholders for every planned engine.
    pub fn with_defaults(ws: Arc<Workspace>, game: &str) -> Registry {
        let mut r = Registry::new();
        r.register(FileAdapter::NAME, Box::new(FileAdapter::new(ws, game)));
        for kind in EngineKind::ALL {
            r.register(
                format!("planned.{}", kind.name()),
                Box::new(PlannedAdapter::new(kind)),
            );
        }
        r
    }

    pub fn register(&mut self, name: impl Into<String>, adapter: Box<dyn EngineAdapter>) {
        self.entries.push(Entry {
            name: name.into(),
            adapter,
        });
    }

    /// Adapters that detect the target at all, best first.
    pub fn rank(&self, t: &Target) -> Vec<Ranked> {
        let mut ranked: Vec<Ranked> = self
            .entries
            .iter()
            .enumerate()
            .filter_map(|(index, e)| {
                let confidence = e.adapter.detect(t);
                if confidence.is_some() {
                    Some(Ranked {
                        index,
                        name: e.name.clone(),
                        confidence,
                    })
                } else {
                    None
                }
            })
            .collect();
        ranked.sort_by(|a, b| {
            b.confidence
                .partial_cmp(&a.confidence)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        ranked
    }

    pub fn adapter(&self, index: usize) -> Option<&dyn EngineAdapter> {
        self.entries.get(index).map(|e| e.adapter.as_ref())
    }

    pub fn name(&self, index: usize) -> Option<&str> {
        self.entries.get(index).map(|e| e.name.as_str())
    }

    /// Attach the highest-ranked adapter that can read. Placeholders for
    /// unbuilt bridges have no capabilities and are skipped.
    pub fn attach_best(&mut self, t: &Target) -> Result<(usize, Session)> {
        let ranked = self.rank(t);
        for r in &ranked {
            let caps = self.entries[r.index].adapter.capabilities();
            if !caps.contains(Caps::READ) {
                continue;
            }
            let session = self.entries[r.index].adapter.attach(t)?;
            return Ok((r.index, session));
        }
        Err(Error::Unsupported(format!(
            "no adapter can drive {}: the file adapter handles JSON and INI saves, and \
             {} engine bridge(s) were detected but are not implemented yet",
            t.root.display(),
            ranked.len()
        )))
    }
}
