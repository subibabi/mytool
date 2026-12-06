//! End-to-end tests: run the real `lodestone` binary against copies of the samples.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

const SLOT1: &str = include_str!("../../../samples/slot1.json");
const SETTINGS: &str = include_str!("../../../samples/settings.ini");
const PROFILE: &str = include_str!("../../../profiles/example-rpg.yaml");
const VN_PROFILE: &str = include_str!("../../../profiles/example-vn.yaml");

struct Env {
    _dir: tempfile::TempDir,
    game: PathBuf,
    home: PathBuf,
}

impl Env {
    fn new() -> Env {
        let dir = tempfile::tempdir().unwrap();
        let game = dir.path().join("game");
        fs::create_dir_all(&game).unwrap();
        fs::write(game.join("slot1.json"), SLOT1).unwrap();
        fs::write(game.join("settings.ini"), SETTINGS).unwrap();
        fs::write(game.join("profile.yaml"), PROFILE).unwrap();
        fs::write(game.join("vn.yaml"), VN_PROFILE).unwrap();
        let home = dir.path().join("home");
        Env {
            _dir: dir,
            game,
            home,
        }
    }

    fn slot(&self) -> PathBuf {
        self.game.join("slot1.json")
    }

    fn ini(&self) -> PathBuf {
        self.game.join("settings.ini")
    }

    fn profile(&self) -> String {
        self.game.join("profile.yaml").display().to_string()
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_lodestone"))
            .arg("--home")
            .arg(&self.home)
            .args(args)
            .output()
            .expect("failed to launch lodestone")
    }

    /// Run and require success; returns stdout.
    fn ok(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(
            out.status.success(),
            "`lodestone {}` failed\nstdout: {}\nstderr: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// Run and require failure; returns stderr.
    fn fails(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(
            !out.status.success(),
            "`lodestone {}` should have failed\nstdout: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stdout)
        );
        String::from_utf8_lossy(&out.stderr).into_owned()
    }
}

fn slot_text(env: &Env) -> String {
    fs::read_to_string(env.slot()).unwrap()
}

#[test]
fn inspect_describes_a_save_and_suggests_tags() {
    let env = Env::new();
    let slot = env.slot().display().to_string();
    let out = env.ok(&["inspect", &slot]);
    assert!(out.contains("format:      json"), "{out}");
    assert!(out.contains("byte-exact"), "{out}");
    assert!(out.contains("$.party.gold"), "{out}");
    assert!(out.contains("currency.soft"), "{out}");
    assert!(out.contains("stat.hp"), "{out}");

    let ini = env.ini().display().to_string();
    let out = env.ok(&["inspect", &ini]);
    assert!(out.contains("format:      ini"), "{out}");
    assert!(out.contains("[Game] Difficulty"), "{out}");
    assert!(out.contains("meta.difficulty"), "{out}");

    // Machine-readable form parses as JSON and carries the same facts.
    let json = env.ok(&["inspect", &slot, "--json"]);
    let doc: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(doc["format"], "json");
    assert_eq!(doc["text_exact_roundtrip"], true);
    assert!(doc["values"].as_array().unwrap().iter().any(|v| v["location"] == "$.party.gold" && v["value"] == 120));
}

#[test]
fn inspect_refuses_garbage_with_a_reason() {
    let env = Env::new();
    let junk = env.game.join("junk.sav");
    fs::write(&junk, "{\"unterminated\": ").unwrap();
    let err = env.fails(&["inspect", &junk.display().to_string()]);
    assert!(err.contains("looks like JSON"), "{err}");
}

#[test]
fn get_reads_through_the_profile() {
    let env = Env::new();
    let p = env.profile();
    assert!(env.ok(&["get", &p, "player.gold"]).contains("player.gold = 120"));
    assert!(env.ok(&["get", &p, "gold"]).contains("player.gold = 120")); // bare unique id
    assert!(env.ok(&["get", &p, "player.luck"]).contains("player.luck = 3.5"));
    assert!(env.ok(&["get", &p, "aya.met"]).contains("aya.met = true"));
    assert!(env.ok(&["get", &p, "gallery.cg"]).contains("[\"cg_01\",\"cg_02\"]"));
    // INI-backed attributes, typed per the profile (`yes` -> bool, `80` -> int).
    assert!(env.ok(&["get", &p, "settings.difficulty"]).contains("settings.difficulty = normal"));
    assert!(env.ok(&["get", &p, "settings.fullscreen"]).contains("settings.fullscreen = true"));
    assert!(env.ok(&["get", &p, "settings.music_volume"]).contains("settings.music_volume = 80"));
    // --save overrides the binding's file; --root relocates relative bindings.
    let elsewhere = env.game.join("copy.json");
    fs::write(&elsewhere, SLOT1.replace("\"gold\": 120", "\"gold\": 7")).unwrap();
    assert!(env.ok(&["get", &p, "player.gold", "--save", &elsewhere.display().to_string()]).contains("player.gold = 7"));
    let game = env.game.display().to_string();
    assert!(env.ok(&["get", &p, "player.gold", "--root", &game]).contains("player.gold = 120"));

    assert!(env.fails(&["get", &p, "player.nope"]).contains("not found"));
}

#[test]
fn set_edits_one_value_backs_up_and_journals() {
    let env = Env::new();
    let p = env.profile();
    let out = env.ok(&["set", &p, "player.gold", "99999"]);
    assert!(out.contains("player.gold"), "{out}");
    assert!(out.contains("120 -> 99999"), "{out}");
    assert!(out.contains("backup:  example_json-rpg/"), "{out}");
    assert!(out.contains("journal: #1"), "{out}");

    // Exactly the one value changed; formatting and everything else are untouched.
    assert_eq!(slot_text(&env), SLOT1.replace("\"gold\": 120", "\"gold\": 99999"));
    assert!(env.ok(&["get", &p, "player.gold"]).contains("player.gold = 99999"));

    // Same value again: no write, no new journal entry.
    let again = env.ok(&["set", &p, "player.gold", "99999"]);
    assert!(again.contains("nothing to do"), "{again}");
    assert!(!again.contains("journal:"), "{again}");
}

#[test]
fn set_validates_before_writing() {
    let env = Env::new();
    let p = env.profile();

    let err = env.fails(&["set", &p, "player.gold", "9999999"]);
    assert!(err.contains("outside the allowed range"), "{err}");
    let err = env.fails(&["set", &p, "player.gold", "lots"]);
    assert!(err.contains("int"), "{err}");
    let err = env.fails(&["set", &p, "player.gold", "1.5"]);
    assert!(err.contains("int"), "{err}");
    let err = env.fails(&["set", &p, "settings.difficulty", "nightmare"]);
    assert!(err.contains("one of"), "{err}");
    let err = env.fails(&["set", &p, "aya.met", "maybe"]);
    assert!(err.contains("bool"), "{err}");
    assert_eq!(slot_text(&env), SLOT1, "failed validations must not touch the save");
    assert_eq!(fs::read_to_string(env.ini()).unwrap(), SETTINGS);

    // --force lifts the range check only.
    env.ok(&["set", &p, "player.gold", "9999999", "--force"]);
    assert!(slot_text(&env).contains("\"gold\": 9999999"));
}

#[test]
fn set_supports_add_negative_numbers_and_dry_run() {
    let env = Env::new();
    let p = env.profile();

    let dry = env.ok(&["set", &p, "player.gold", "50", "--add", "--dry-run"]);
    assert!(dry.contains("120 -> 170"), "{dry}");
    assert!(dry.contains("nothing written"), "{dry}");
    assert_eq!(slot_text(&env), SLOT1);
    assert_eq!(env.ok(&["history"]).trim(), "no edits recorded yet");

    env.ok(&["set", &p, "player.gold", "50", "--add"]);
    let out = env.ok(&["set", &p, "player.gold", "-70", "--add"]);
    assert!(out.contains("170 -> 100"), "{out}");
    assert!(slot_text(&env).contains("\"gold\": 100"));

    // Subtracting below the range minimum is rejected.
    let err = env.fails(&["set", &p, "player.gold", "-500", "--add"]);
    assert!(err.contains("outside the allowed range"), "{err}");
}

#[test]
fn ini_edits_keep_style_and_canonicalize_enums_and_bools() {
    let env = Env::new();
    let p = env.profile();
    env.ok(&["set", &p, "settings.difficulty", "HARD"]); // canonicalized to `hard`
    env.ok(&["set", &p, "settings.fullscreen", "false"]); // `yes` -> `no`, same style
    env.ok(&["set", &p, "settings.music_volume", "35"]);
    env.ok(&["set", &p, "settings.debug_menu", "on"]); // `false` -> `true`
    let expected = SETTINGS
        .replace("Difficulty = normal", "Difficulty = hard")
        .replace("Fullscreen = yes", "Fullscreen = no")
        .replace("MusicVolume = 80", "MusicVolume = 35")
        .replace("DebugMenu = false", "DebugMenu = true");
    assert_eq!(fs::read_to_string(env.ini()).unwrap(), expected);
    assert_eq!(slot_text(&env), SLOT1, "the JSON save was not involved");
}

#[test]
fn collections_are_set_from_lists() {
    let env = Env::new();
    let p = env.profile();
    env.ok(&["set", &p, "gallery.cg", "cg_01,cg_02,cg_03"]);
    assert!(env.ok(&["get", &p, "gallery.cg"]).contains("[\"cg_01\",\"cg_02\",\"cg_03\"]"));
    env.ok(&["set", &p, "gallery.cg", "[\"cg_01\"]"]);
    assert!(env.ok(&["get", &p, "gallery.cg"]).contains("[\"cg_01\"]"));
}

#[test]
fn adult_labels_are_hidden_unless_enabled() {
    let env = Env::new();
    let p = env.profile();
    let masked = env.ok(&["get", &p, "aya.corruption"]);
    assert!(masked.contains("aya.corruption = 3"), "{masked}");
    assert!(masked.contains("(adult attribute)"), "{masked}");
    assert!(!masked.contains("# Corruption"), "{masked}");

    let shown = env.ok(&["--adult-labels", "get", &p, "aya.corruption"]);
    assert!(shown.contains("# Corruption"), "{shown}");

    // Editing works the same either way; only the display label differs.
    let set = env.ok(&["set", &p, "aya.corruption", "10"]);
    assert!(set.contains("3 -> 10"), "{set}");
    assert!(set.contains("(adult attribute)"), "{set}");
}

#[test]
fn history_and_undo_walk_back_to_the_exact_original_bytes() {
    let env = Env::new();
    let p = env.profile();
    env.ok(&["set", &p, "player.gold", "500"]);
    let after_first = slot_text(&env);
    env.ok(&["set", &p, "player.gold", "900"]);

    let hist = env.ok(&["history"]);
    assert!(hist.contains("#1"), "{hist}");
    assert!(hist.contains("#2"), "{hist}");
    assert!(hist.contains("player.gold"), "{hist}");
    assert!(hist.contains("120 -> 500"), "{hist}");
    assert!(hist.contains("500 -> 900"), "{hist}");
    assert!(!hist.contains("[reverted]"), "{hist}");

    let out = env.ok(&["undo"]);
    assert!(out.contains("undid #2"), "{out}");
    assert_eq!(slot_text(&env), after_first);

    let out = env.ok(&["undo"]);
    assert!(out.contains("undid #1"), "{out}");
    assert_eq!(slot_text(&env), SLOT1, "byte-identical to the original");

    let hist = env.ok(&["history"]);
    assert_eq!(hist.matches("[reverted]").count(), 2, "{hist}");
    assert!(env.fails(&["undo"]).contains("nothing to undo"));
}

#[test]
fn undo_refuses_to_clobber_changes_made_after_the_edit() {
    let env = Env::new();
    let p = env.profile();
    env.ok(&["set", &p, "player.gold", "500"]);

    // The game (or the user) changes the file after our edit.
    let theirs = slot_text(&env).replace("\"gems\": 5", "\"gems\": 77");
    fs::write(env.slot(), &theirs).unwrap();

    let err = env.fails(&["undo"]);
    assert!(err.contains("changed after edit #1"), "{err}");
    assert!(err.contains("lodestone rollback"), "{err}");
    assert_eq!(slot_text(&env), theirs, "their change must survive a refused undo");
}

#[test]
fn rollback_restores_any_snapshot_and_keeps_what_it_replaced() {
    let env = Env::new();
    let p = env.profile();
    let out = env.ok(&["set", &p, "player.gold", "500"]);
    let snapshot = out
        .lines()
        .find_map(|l| l.strip_prefix("backup:"))
        .map(|s| s.trim().to_string())
        .expect("set prints the backup snapshot id");

    fs::write(env.slot(), "{\"totally\": \"different\"}").unwrap();
    let out = env.ok(&["rollback", &snapshot]);
    assert!(out.contains("restored"), "{out}");
    assert!(out.contains("saved as"), "the replaced file is preserved: {out}");
    assert_eq!(slot_text(&env), SLOT1, "the snapshot is the pre-edit original");

    // Rolling back to identical content is a no-op.
    assert!(env.ok(&["rollback", &snapshot]).contains("nothing to do"));
    // Malformed or path-traversing ids are rejected.
    assert!(!env.fails(&["rollback", "../../etc/passwd"]).is_empty());
    assert!(!env.fails(&["rollback", "game/0000000000000001-abcdef012345"]).is_empty());
}

#[test]
fn bindings_that_need_unbuilt_bridges_fail_clearly() {
    let env = Env::new();
    let vn = env.game.join("vn.yaml").display().to_string();
    let slot = env.slot().display().to_string();
    let err = env.fails(&["get", &vn, "player.gold", "--save", &slot]);
    assert!(err.contains("renpy.store"), "{err}");
    assert_eq!(slot_text(&env), SLOT1);
}

#[test]
fn unreadable_target_surfaces_the_real_reason() {
    let env = Env::new();
    let p = env.profile();
    let junk = env.game.join("broken.json");
    fs::write(&junk, "{\"party\": {").unwrap();
    let err = env.fails(&["get", &p, "player.gold", "--save", &junk.display().to_string()]);
    assert!(err.contains("looks like JSON"), "{err}");
    let err = env.fails(&["get", &p, "player.gold", "--save", &env.game.join("nope.json").display().to_string()]);
    assert!(!err.is_empty());
}

#[test]
fn profile_files_cannot_point_outside_the_game_directory() {
    let env = Env::new();
    let evil = PROFILE.replace("file: slot1.json, path: \"$.party.gold\"", "file: ../../outside.json, path: \"$.party.gold\"");
    assert_ne!(evil, PROFILE);
    let evil_path = env.game.join("evil.yaml");
    fs::write(&evil_path, evil).unwrap();
    let err = env.fails(&["get", &evil_path.display().to_string(), "player.gold"]);
    assert!(err.contains("escapes the game directory"), "{err}");
}
