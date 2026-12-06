//! The file-only bridge: reads and edits JSON/INI saves through the save
//! pipeline. This is the safest rung of the risk ladder, with no process
//! access and no injection; every write is verified and backed up first.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use lodestone_core::fsutil::safe_join;
use lodestone_core::suggest::suggest_tag;
use lodestone_core::{
    AttrType, Candidate, Caps, Confidence, EngineAdapter, Error, FileRestore, Locator, Result,
    Session, Stream, Target, Undo, Value, WriteMode, Workspace,
};
use lodestone_saves::{Format, SaveFile};

#[derive(Clone)]
pub struct FileAdapter {
    ws: Arc<Workspace>,
    game: String,
}

impl FileAdapter {
    pub const NAME: &'static str = "save.file";

    /// `game` keys this adapter's backups in the vault.
    pub fn new(ws: Arc<Workspace>, game: impl Into<String>) -> FileAdapter {
        FileAdapter {
            ws,
            game: game.into(),
        }
    }

    fn resolve_file(&self, s: &Session, l: &Locator) -> Result<PathBuf> {
        if let Some(rel) = l.file() {
            return safe_join(&s.target.root, rel);
        }
        match s.target.save_files.as_slice() {
            [one] => Ok(one.clone()),
            [] => Err(Error::NotFound(
                "no save file: pass --save <FILE> or set `file:` in the binding".into(),
            )),
            many => Err(Error::Parse(format!(
                "{} save files are attached; set `file:` in the binding to choose one",
                many.len()
            ))),
        }
    }
}

impl EngineAdapter for FileAdapter {
    fn detect(&self, t: &Target) -> Confidence {
        let mut best = Confidence::NONE;
        for f in &t.save_files {
            let Ok(meta) = std::fs::metadata(f) else {
                continue;
            };
            if !meta.is_file() || meta.len() > 64 * 1024 * 1024 {
                continue;
            }
            if let Ok(save) = SaveFile::open(f) {
                let c = save.sniff().confidence;
                if save.format() != Format::Unknown && c > best {
                    best = c;
                }
            }
        }
        best
    }

    fn capabilities(&self) -> Caps {
        Caps::READ | Caps::WRITE | Caps::ENUMERATE | Caps::WATCH
    }

    fn attach(&mut self, t: &Target) -> Result<Session> {
        for f in &t.save_files {
            if !f.is_file() {
                return Err(Error::NotFound(format!("save file {}", f.display())));
            }
        }
        if t.save_files.is_empty() && !t.root.is_dir() {
            return Err(Error::NotFound(format!(
                "game directory {}",
                t.root.display()
            )));
        }
        Ok(Session::new(Self::NAME, t.clone()))
    }

    fn enumerate(&self, s: &Session) -> Vec<Candidate> {
        let mut out = Vec::new();
        let multi = s.target.save_files.len() > 1;
        for file in &s.target.save_files {
            let Ok(save) = SaveFile::open(file) else {
                continue;
            };
            let rel = if multi {
                Some(
                    file.strip_prefix(&s.target.root)
                        .unwrap_or(file.as_path())
                        .to_string_lossy()
                        .replace('\\', "/"),
                )
            } else {
                None
            };
            for leaf in save.doc().leaves(5000) {
                let ty = AttrType::of(&leaf.value);
                let tag = suggest_tag(&leaf.name, matches!(leaf.value, Value::Bool(_)));
                let confidence = if tag.is_some() {
                    Confidence::new(0.8)
                } else {
                    Confidence::new(0.3)
                };
                out.push(Candidate {
                    locator: leaf.locator.with_file(rel.clone()),
                    name: leaf.name,
                    display: leaf.display,
                    ty,
                    current: leaf.value,
                    suggested_tag: tag,
                    confidence,
                });
            }
        }
        out
    }

    fn read(&self, s: &Session, l: &Locator) -> Result<Value> {
        let file = self.resolve_file(s, l)?;
        SaveFile::open(&file)?.get(l)
    }

    fn write(&self, s: &Session, l: &Locator, v: Value, m: WriteMode) -> Result<Undo> {
        if matches!(m, WriteMode::Freeze { .. }) {
            return Err(Error::Unsupported(
                "the file adapter cannot freeze values (the game would overwrite them); \
                 edit the save once instead"
                    .into(),
            ));
        }
        let file = self.resolve_file(s, l)?;
        let mut save = SaveFile::open(&file)?;
        let previous = save.get(l)?;
        let applied = m.resolve(&previous, v)?;
        save.set(l, &applied)?;
        let note = format!("set {l}");
        let report = save.commit(&self.ws.vault, &self.game, &note)?;
        Ok(Undo {
            locator: l.clone(),
            previous,
            applied,
            restore: report.map(|r| FileRestore {
                snapshot: r.snapshot.id,
                file: r.path,
                post_sha256: r.post_sha256,
            }),
        })
    }

    /// Polls the file about twice a second and yields each distinct value. The
    /// stream ends if the value can no longer be read.
    fn watch(&self, s: &Session, l: &Locator) -> Stream<Value> {
        Box::new(PollWatch {
            adapter: self.clone(),
            session: s.clone(),
            locator: l.clone(),
            last: None,
            started: false,
            interval: Duration::from_millis(500),
        })
    }
}

struct PollWatch {
    adapter: FileAdapter,
    session: Session,
    locator: Locator,
    last: Option<Value>,
    started: bool,
    interval: Duration,
}

impl Iterator for PollWatch {
    type Item = Value;

    fn next(&mut self) -> Option<Value> {
        loop {
            if self.started {
                std::thread::sleep(self.interval);
            }
            self.started = true;
            match self.adapter.read(&self.session, &self.locator) {
                Ok(v) => {
                    if self.last.as_ref() != Some(&v) {
                        self.last = Some(v.clone());
                        return Some(v);
                    }
                }
                Err(_) => return None,
            }
        }
    }
}
