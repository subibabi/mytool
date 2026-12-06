//! Engine fingerprinting and the placeholder adapters for bridges that are
//! planned but not built yet. Detection works today; attaching reports clearly
//! that the bridge does not exist rather than pretending.

use std::path::{Path, PathBuf};

use lodestone_core::{
    Candidate, Caps, Confidence, EngineAdapter, Error, Locator, Result, Session, Stream, Target,
    Undo, Value, WriteMode,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum EngineKind {
    RenPy,
    RpgMakerMvMz,
    RpgMakerLegacy,
    UnityMono,
    UnityIl2Cpp,
    Unreal,
    GameMaker,
    Godot,
}

impl EngineKind {
    pub const ALL: [EngineKind; 8] = [
        EngineKind::RenPy,
        EngineKind::RpgMakerMvMz,
        EngineKind::RpgMakerLegacy,
        EngineKind::UnityMono,
        EngineKind::UnityIl2Cpp,
        EngineKind::Unreal,
        EngineKind::GameMaker,
        EngineKind::Godot,
    ];

    pub fn name(self) -> &'static str {
        match self {
            EngineKind::RenPy => "renpy",
            EngineKind::RpgMakerMvMz => "rpgmaker-mv-mz",
            EngineKind::RpgMakerLegacy => "rpgmaker-xp-vx-ace",
            EngineKind::UnityMono => "unity-mono",
            EngineKind::UnityIl2Cpp => "unity-il2cpp",
            EngineKind::Unreal => "unreal",
            EngineKind::GameMaker => "gamemaker",
            EngineKind::Godot => "godot",
        }
    }

    /// The first channel on the risk ladder this bridge will use.
    pub fn planned_channel(self) -> &'static str {
        match self {
            EngineKind::RenPy => "restricted-unpickler save editing, then a game/ script agent",
            EngineKind::RpgMakerMvMz => "LZString JSON saves, then NW.js DevTools",
            EngineKind::RpgMakerLegacy => "parse-only Ruby Marshal saves",
            EngineKind::UnityMono => "PlayerPrefs/save files, then a BepInEx agent",
            EngineKind::UnityIl2Cpp => "PlayerPrefs/save files, then a BepInEx IL2CPP agent",
            EngineKind::Unreal => "GVAS .sav files, then UE4SS",
            EngineKind::GameMaker => "ini/ds_map saves, then data.win patching",
            EngineKind::Godot => "user:// saves, then an autoload script",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Detection {
    pub kind: EngineKind,
    pub confidence: Confidence,
    pub evidence: Vec<String>,
}

struct Score {
    value: f32,
    evidence: Vec<String>,
}

impl Score {
    fn new() -> Score {
        Score {
            value: 0.0,
            evidence: Vec::new(),
        }
    }

    fn add(&mut self, amount: f32, why: &str) {
        self.value += amount;
        self.evidence.push(why.to_string());
    }
}

fn has(root: &Path, rel: &str) -> bool {
    root.join(rel).exists()
}

fn dir_has_ext(dir: &Path, exts: &[&str]) -> bool {
    match std::fs::read_dir(dir) {
        Ok(rd) => rd.flatten().any(|e| {
            e.path()
                .extension()
                .and_then(|x| x.to_str())
                .map_or(false, |x| exts.iter().any(|w| x.eq_ignore_ascii_case(w)))
        }),
        Err(_) => false,
    }
}

fn child_dirs(root: &Path) -> Vec<PathBuf> {
    match std::fs::read_dir(root) {
        Ok(rd) => rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect(),
        Err(_) => Vec::new(),
    }
}

/// Fingerprint the engines a game directory looks like, best match first.
pub fn detect_engines(root: &Path) -> Vec<Detection> {
    let mut found: Vec<(EngineKind, Score)> = Vec::new();

    // Ren'Py
    let mut s = Score::new();
    if root.join("renpy").is_dir() {
        s.add(0.5, "renpy/ runtime directory");
    }
    if dir_has_ext(&root.join("game"), &["rpa", "rpyc", "rpy"]) {
        s.add(0.4, "game/ contains .rpa/.rpyc/.rpy files");
    }
    found.push((EngineKind::RenPy, s));

    // RPG Maker MV / MZ
    let mut s = Score::new();
    if has(root, "www/data/System.json") || has(root, "data/System.json") {
        s.add(0.5, "data/System.json");
    }
    if ["www/js/rpg_core.js", "js/rpg_core.js", "www/js/rmmz_core.js", "js/rmmz_core.js"]
        .iter()
        .any(|p| has(root, p))
    {
        s.add(0.45, "rpg_core.js / rmmz_core.js");
    }
    found.push((EngineKind::RpgMakerMvMz, s));

    // RPG Maker XP / VX / Ace
    let mut s = Score::new();
    if ["Game.rgssad", "Game.rgss2a", "Game.rgss3a"]
        .iter()
        .any(|p| has(root, p))
    {
        s.add(0.5, "RGSS encrypted archive");
    }
    if has(root, "Game.ini") {
        s.add(0.2, "Game.ini");
    }
    if dir_has_ext(&root.join("Data"), &["rxdata", "rvdata", "rvdata2"]) {
        s.add(0.3, "Data/ contains .rxdata/.rvdata files");
    }
    found.push((EngineKind::RpgMakerLegacy, s));

    // Unity
    let data_dirs: Vec<PathBuf> = child_dirs(root)
        .into_iter()
        .filter(|d| {
            d.file_name()
                .map_or(false, |n| n.to_string_lossy().ends_with("_Data"))
                && ["globalgamemanagers", "data.unity3d", "level0"]
                    .iter()
                    .any(|f| d.join(f).exists())
        })
        .collect();
    let mut unity_base = 0.0f32;
    let mut unity_evidence: Vec<String> = Vec::new();
    if !data_dirs.is_empty() {
        unity_base += 0.4;
        unity_evidence.push("*_Data directory with Unity files".into());
    }
    if has(root, "UnityPlayer.dll") {
        unity_base += 0.2;
        unity_evidence.push("UnityPlayer.dll".into());
    }
    if unity_base > 0.0 {
        let mono = data_dirs
            .iter()
            .any(|d| d.join("Managed/Assembly-CSharp.dll").exists());
        let il2cpp = has(root, "GameAssembly.dll")
            || data_dirs.iter().any(|d| d.join("il2cpp_data").exists());
        let mut mono_score = Score::new();
        let mut il2_score = Score::new();
        mono_score.add(unity_base, "Unity runtime files");
        il2_score.add(unity_base, "Unity runtime files");
        mono_score.evidence.extend(unity_evidence.clone());
        il2_score.evidence.extend(unity_evidence);
        if mono {
            mono_score.add(0.4, "Managed/Assembly-CSharp.dll (Mono)");
        }
        if il2cpp {
            il2_score.add(0.4, "GameAssembly.dll / il2cpp_data (IL2CPP)");
        }
        if !mono && !il2cpp {
            mono_score.value -= 0.1; // runtime variant undetermined
            mono_score.add(0.0, "Mono vs IL2CPP undetermined");
        }
        if mono || !il2cpp {
            found.push((EngineKind::UnityMono, mono_score));
        }
        if il2cpp {
            found.push((EngineKind::UnityIl2Cpp, il2_score));
        }
    }

    // Unreal
    let mut s = Score::new();
    if child_dirs(root)
        .iter()
        .any(|d| d.join("Content").join("Paks").is_dir())
    {
        s.add(0.6, "Content/Paks directory");
    }
    if root.join("Engine").is_dir() {
        s.add(0.2, "Engine/ directory");
    }
    found.push((EngineKind::Unreal, s));

    // GameMaker
    let mut s = Score::new();
    if ["data.win", "game.unx", "game.ios"].iter().any(|p| has(root, p)) {
        s.add(0.8, "data.win / game.unx / game.ios");
    }
    found.push((EngineKind::GameMaker, s));

    // Godot
    let mut s = Score::new();
    if has(root, "project.godot") {
        s.add(0.8, "project.godot");
    }
    if dir_has_ext(root, &["pck"]) {
        s.add(0.7, ".pck package");
    }
    found.push((EngineKind::Godot, s));

    let mut out: Vec<Detection> = found
        .into_iter()
        .filter(|(_, s)| s.value > 0.0)
        .map(|(kind, s)| Detection {
            kind,
            confidence: Confidence::new(s.value.min(0.98)),
            evidence: s.evidence,
        })
        .collect();
    out.sort_by(|a, b| {
        b.confidence
            .partial_cmp(&a.confidence)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    out
}

/// Detect-only adapter for an engine whose bridge is planned but not built.
pub struct PlannedAdapter {
    kind: EngineKind,
}

impl PlannedAdapter {
    pub fn new(kind: EngineKind) -> PlannedAdapter {
        PlannedAdapter { kind }
    }

    fn unsupported(&self) -> Error {
        Error::Unsupported(format!(
            "the {} bridge is not implemented yet (planned first channel: {})",
            self.kind.name(),
            self.kind.planned_channel()
        ))
    }
}

impl EngineAdapter for PlannedAdapter {
    fn detect(&self, t: &Target) -> Confidence {
        detect_engines(&t.root)
            .into_iter()
            .find(|d| d.kind == self.kind)
            .map(|d| d.confidence)
            .unwrap_or(Confidence::NONE)
    }

    fn capabilities(&self) -> Caps {
        Caps::empty()
    }

    fn attach(&mut self, _t: &Target) -> Result<Session> {
        Err(self.unsupported())
    }

    fn enumerate(&self, _s: &Session) -> Vec<Candidate> {
        Vec::new()
    }

    fn read(&self, _s: &Session, _l: &Locator) -> Result<Value> {
        Err(self.unsupported())
    }

    fn write(&self, _s: &Session, _l: &Locator, _v: Value, _m: WriteMode) -> Result<Undo> {
        Err(self.unsupported())
    }

    fn watch(&self, _s: &Session, _l: &Locator) -> Stream<Value> {
        Box::new(std::iter::empty::<Value>())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn touch(root: &Path, rel: &str) {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, b"x").unwrap();
    }

    #[test]
    fn detects_rpg_maker_mv() {
        let d = tempfile::tempdir().unwrap();
        touch(d.path(), "www/data/System.json");
        touch(d.path(), "www/js/rpg_core.js");
        let found = detect_engines(d.path());
        assert_eq!(found[0].kind, EngineKind::RpgMakerMvMz);
        assert!(found[0].confidence >= Confidence::HIGH);
    }

    #[test]
    fn detects_renpy() {
        let d = tempfile::tempdir().unwrap();
        fs::create_dir_all(d.path().join("renpy")).unwrap();
        touch(d.path(), "game/script.rpyc");
        let found = detect_engines(d.path());
        assert_eq!(found[0].kind, EngineKind::RenPy);
    }

    #[test]
    fn detects_unity_il2cpp_and_mono() {
        let il2 = tempfile::tempdir().unwrap();
        touch(il2.path(), "Game_Data/globalgamemanagers");
        touch(il2.path(), "GameAssembly.dll");
        touch(il2.path(), "UnityPlayer.dll");
        assert_eq!(detect_engines(il2.path())[0].kind, EngineKind::UnityIl2Cpp);

        let mono = tempfile::tempdir().unwrap();
        touch(mono.path(), "Game_Data/globalgamemanagers");
        touch(mono.path(), "Game_Data/Managed/Assembly-CSharp.dll");
        assert_eq!(detect_engines(mono.path())[0].kind, EngineKind::UnityMono);
    }

    #[test]
    fn empty_directory_matches_nothing() {
        let d = tempfile::tempdir().unwrap();
        assert!(detect_engines(d.path()).is_empty());
    }

    #[test]
    fn planned_adapter_refuses_honestly() {
        let mut a = PlannedAdapter::new(EngineKind::RenPy);
        let err = a.attach(&Target::for_dir(".")).unwrap_err();
        assert!(err.to_string().contains("not implemented"));
        assert!(a.capabilities().is_empty());
    }
}
