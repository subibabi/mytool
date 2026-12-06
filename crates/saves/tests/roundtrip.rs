//! Save pipeline: round trips, verification, backup-before-write, conflict detection.

use std::fs;
use std::path::{Path, PathBuf};

use lodestone_core::{BackupVault, Error, Locator, Value};
use lodestone_saves::{wrap, Format, SaveFile, Wrapper};

const JSON_SAVE: &str = include_str!("../../../samples/slot1.json");
const INI_SAVE: &str = include_str!("../../../samples/settings.ini");

fn gold() -> Locator {
    Locator::Json {
        path: "$.party.gold".into(),
        file: None,
    }
}

fn ini(section: &str, key: &str) -> Locator {
    Locator::Ini {
        section: section.into(),
        key: key.into(),
        file: None,
    }
}

fn write_sample(dir: &Path, name: &str, text: &str) -> PathBuf {
    let p = dir.join(name);
    fs::write(&p, text).unwrap();
    p
}

fn lines(s: &str) -> Vec<&str> {
    s.lines().collect()
}

// ------------------------------------------------------------- round trip --

#[test]
fn json_roundtrip_without_edits_is_byte_exact() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_sample(dir.path(), "slot1.json", JSON_SAVE);
    let save = SaveFile::open(&path).unwrap();

    assert_eq!(save.format(), Format::Json);
    assert!(save.sniff().wrappers.is_empty());
    assert!(save.is_text_exact());
    assert!(!save.is_dirty());
    assert_eq!(String::from_utf8(save.serialize().unwrap()).unwrap(), JSON_SAVE);
    save.verify(&save.serialize().unwrap()).unwrap();
}

#[test]
fn json_edit_changes_exactly_one_line_and_keeps_everything_else() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_sample(dir.path(), "slot1.json", JSON_SAVE);
    let mut save = SaveFile::open(&path).unwrap();

    let previous = save.set(&gold(), &Value::Int(99_999)).unwrap();
    assert_eq!(previous, Value::Int(120));
    assert!(save.is_dirty());

    let bytes = save.serialize().unwrap();
    save.verify(&bytes).unwrap();
    let after = String::from_utf8(bytes).unwrap();

    let (before_lines, after_lines) = (lines(JSON_SAVE), lines(&after));
    assert_eq!(before_lines.len(), after_lines.len());
    let changed: Vec<_> = before_lines
        .iter()
        .zip(&after_lines)
        .filter(|(a, b)| a != b)
        .collect();
    assert_eq!(changed.len(), 1, "only the gold line may change: {changed:?}");
    assert!(changed[0].1.contains("\"gold\": 99999"));
    assert!(after.ends_with('\n'), "trailing newline preserved");

    // Key order, other numbers (3.5 stays a float, 2.0 stays 2.0) and nested data survive.
    assert_eq!(after.replace("99999", "120"), JSON_SAVE);
}

#[test]
fn json_values_keep_their_types() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_sample(dir.path(), "slot1.json", JSON_SAVE);
    let mut save = SaveFile::open(&path).unwrap();
    let luck = Locator::Json {
        path: "$.actors[0].luck".into(),
        file: None,
    };
    assert_eq!(save.get(&luck).unwrap(), Value::Float(3.5));
    // An int written into a float field stays a float.
    save.set(&luck, &Value::Int(4)).unwrap();
    assert_eq!(save.get(&luck).unwrap(), Value::Float(4.0));
    assert!(String::from_utf8(save.serialize().unwrap()).unwrap().contains("\"luck\": 4.0"));
    // A fractional value cannot silently turn an integer field into a float.
    assert!(save.set(&gold(), &Value::Float(1.5)).is_err());
    // Wrong kind, missing path, and whole-document replacement are all refused.
    assert!(save.set(&gold(), &Value::Str("lots".into())).is_err());
    let missing = Locator::Json {
        path: "$.party.platinum".into(),
        file: None,
    };
    assert!(matches!(save.set(&missing, &Value::Int(1)), Err(Error::NotFound(_))));
    let whole = Locator::Json {
        path: "$".into(),
        file: None,
    };
    assert!(save.set(&whole, &Value::Int(1)).is_err());
}

#[test]
fn json_lists_can_be_replaced_for_unlock_all() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_sample(dir.path(), "slot1.json", JSON_SAVE);
    let mut save = SaveFile::open(&path).unwrap();
    let cg = Locator::Json {
        path: "$.gallery.cg".into(),
        file: None,
    };
    let all: Vec<Value> = (1..=12).map(|n| Value::Str(format!("cg_{n:02}"))).collect();
    save.set(&cg, &Value::List(all.clone())).unwrap();
    assert_eq!(save.get(&cg).unwrap(), Value::List(all));
    save.verify(&save.serialize().unwrap()).unwrap();
}

#[test]
fn ini_roundtrip_without_edits_is_byte_exact_including_crlf() {
    let dir = tempfile::tempdir().unwrap();
    for text in [INI_SAVE.to_string(), INI_SAVE.replace('\n', "\r\n")] {
        let path = write_sample(dir.path(), "settings.ini", &text);
        let save = SaveFile::open(&path).unwrap();
        assert_eq!(save.format(), Format::Ini);
        assert!(save.is_text_exact());
        assert_eq!(String::from_utf8(save.serialize().unwrap()).unwrap(), text);
    }
}

#[test]
fn ini_edit_touches_only_the_value_and_keeps_style() {
    let dir = tempfile::tempdir().unwrap();
    let crlf = INI_SAVE.replace('\n', "\r\n");
    let path = write_sample(dir.path(), "settings.ini", &crlf);
    let mut save = SaveFile::open(&path).unwrap();

    assert_eq!(save.get(&ini("Game", "Fullscreen")).unwrap(), Value::Bool(true));
    save.set(&ini("Game", "Fullscreen"), &Value::Bool(false)).unwrap(); // `yes` -> `no`
    save.set(&ini("Game", "MusicVolume"), &Value::Int(35)).unwrap();
    save.set(&ini("Game", "PlayerName"), &Value::Str("Mira".into())).unwrap(); // stays quoted
    save.set(&ini("Cheats", "DebugMenu"), &Value::Bool(true)).unwrap();

    let bytes = save.serialize().unwrap();
    save.verify(&bytes).unwrap();
    let after = String::from_utf8(bytes).unwrap();
    let expected = crlf
        .replace("Fullscreen = yes", "Fullscreen = no")
        .replace("MusicVolume = 80", "MusicVolume = 35")
        .replace("PlayerName = \"Hero\"", "PlayerName = \"Mira\"")
        .replace("DebugMenu = false", "DebugMenu = true");
    assert_eq!(after, expected);
    assert!(after.contains("; Lodestone sample settings file\r\n"), "comments survive");
}

#[test]
fn ini_refuses_to_invent_keys() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_sample(dir.path(), "settings.ini", INI_SAVE);
    let mut save = SaveFile::open(&path).unwrap();
    assert!(matches!(
        save.set(&ini("Game", "GodMode"), &Value::Bool(true)),
        Err(Error::NotFound(_))
    ));
    assert!(!save.is_dirty());
}

#[test]
fn bom_and_gzip_envelopes_are_preserved_on_write() {
    let dir = tempfile::tempdir().unwrap();

    // UTF-8 BOM
    let mut bom = vec![0xEF, 0xBB, 0xBF];
    bom.extend_from_slice(JSON_SAVE.as_bytes());
    let bom_path = dir.path().join("bom.json");
    fs::write(&bom_path, &bom).unwrap();
    let save = SaveFile::open(&bom_path).unwrap();
    assert_eq!(save.sniff().wrappers, vec![Wrapper::Utf8Bom]);
    assert_eq!(save.serialize().unwrap(), bom, "BOM file round-trips byte-exactly");

    // gzip(JSON), edited and committed through the vault
    let gz = Wrapper::Gzip.wrap(JSON_SAVE.as_bytes()).unwrap();
    let gz_path = dir.path().join("slot1.sav");
    fs::write(&gz_path, &gz).unwrap();
    let vault = BackupVault::open(dir.path().join("vault")).unwrap();
    let mut save = SaveFile::open(&gz_path).unwrap();
    assert_eq!(save.sniff().wrappers, vec![Wrapper::Gzip]);
    assert_eq!(save.format(), Format::Json);
    save.set(&gold(), &Value::Int(777)).unwrap();
    save.commit(&vault, "gz-game", "edit gold").unwrap().expect("dirty save commits");

    let on_disk = fs::read(&gz_path).unwrap();
    assert_eq!(on_disk[..2], [0x1f_u8, 0x8b_u8], "still gzip on disk");
    let (layers, inner) = wrap::peel(&on_disk).unwrap();
    assert_eq!(layers, vec![Wrapper::Gzip]);
    assert_eq!(String::from_utf8(inner).unwrap(), JSON_SAVE.replace("\"gold\": 120", "\"gold\": 777"));
    assert_eq!(SaveFile::open(&gz_path).unwrap().get(&gold()).unwrap(), Value::Int(777));
}

// ------------------------------------------------------------ sniff/open --

#[test]
fn unrecognized_files_are_refused_with_a_reason() {
    let dir = tempfile::tempdir().unwrap();

    let broken = write_sample(dir.path(), "broken.json", "{\"party\": {\"gold\": ");
    let err = SaveFile::open(&broken).unwrap_err();
    assert!(matches!(err, Error::Unsupported(_)));
    assert!(err.to_string().contains("looks like JSON"), "{err}");

    let binary = dir.path().join("blob.sav");
    let junk: Vec<u8> = (0..2048u32).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect();
    fs::write(&binary, junk).unwrap();
    assert!(matches!(SaveFile::open(&binary), Err(Error::Unsupported(_))));

    assert!(SaveFile::open(&dir.path().join("missing.json")).is_err());
}

// ------------------------------------------------- backup / verify / write --

#[test]
fn commit_backs_up_first_and_rollback_restores_the_exact_original_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_sample(dir.path(), "slot1.json", JSON_SAVE);
    let vault = BackupVault::open(dir.path().join("vault")).unwrap();

    let mut save = SaveFile::open(&path).unwrap();
    save.set(&gold(), &Value::Int(1)).unwrap();
    let report = save
        .commit(&vault, "my-game", "edit gold")
        .unwrap()
        .expect("changed save must be written");

    assert_ne!(fs::read_to_string(&path).unwrap(), JSON_SAVE);
    assert!(!save.is_dirty());
    assert_eq!(report.snapshot.game, "my-game");
    assert_eq!(report.snapshot.note, "edit gold");
    assert_ne!(report.pre_sha256, report.post_sha256);
    assert_eq!(vault.read(&report.snapshot.id).unwrap(), JSON_SAVE.as_bytes());
    assert_eq!(vault.list("my-game").unwrap().len(), 1);

    // Rollback: byte-identical to the original.
    vault.restore(&report.snapshot.id, None).unwrap();
    assert_eq!(fs::read(&path).unwrap(), JSON_SAVE.as_bytes());

    // No temp files left behind.
    let stray: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains("lodestone-tmp"))
        .collect();
    assert!(stray.is_empty());
}

#[test]
fn commit_with_no_effective_change_writes_and_snapshots_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_sample(dir.path(), "slot1.json", JSON_SAVE);
    let vault = BackupVault::open(dir.path().join("vault")).unwrap();
    let mut save = SaveFile::open(&path).unwrap();
    save.set(&gold(), &Value::Int(120)).unwrap(); // same value
    assert!(!save.is_dirty());
    assert!(save.commit(&vault, "g", "noop").unwrap().is_none());
    assert!(vault.list("g").unwrap().is_empty());
    assert_eq!(fs::read_to_string(&path).unwrap(), JSON_SAVE);
}

#[test]
fn commit_detects_a_concurrent_change_and_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_sample(dir.path(), "slot1.json", JSON_SAVE);
    let vault = BackupVault::open(dir.path().join("vault")).unwrap();

    let mut save = SaveFile::open(&path).unwrap();
    save.set(&gold(), &Value::Int(5)).unwrap();

    // The game (or a cloud sync) rewrites the file after we opened it.
    let theirs = JSON_SAVE.replace("\"gems\": 5", "\"gems\": 50");
    fs::write(&path, &theirs).unwrap();

    let err = save.commit(&vault, "g", "edit").unwrap_err();
    assert!(matches!(err, Error::Conflict(_)), "{err}");
    assert_eq!(fs::read_to_string(&path).unwrap(), theirs, "their data must be untouched");
    assert!(vault.list("g").unwrap().is_empty());
}

#[test]
fn consecutive_commits_chain_and_each_has_its_own_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_sample(dir.path(), "slot1.json", JSON_SAVE);
    let vault = BackupVault::open(dir.path().join("vault")).unwrap();

    let mut save = SaveFile::open(&path).unwrap();
    save.set(&gold(), &Value::Int(200)).unwrap();
    let first = save.commit(&vault, "g", "one").unwrap().unwrap();
    save.set(&gold(), &Value::Int(300)).unwrap();
    let second = save.commit(&vault, "g", "two").unwrap().unwrap();

    assert_eq!(first.post_sha256, second.pre_sha256, "second edit starts from the first result");
    assert_eq!(vault.list("g").unwrap().len(), 2);
    assert_eq!(SaveFile::open(&path).unwrap().get(&gold()).unwrap(), Value::Int(300));

    // Walk back through history.
    vault.restore(&second.snapshot.id, None).unwrap();
    assert_eq!(SaveFile::open(&path).unwrap().get(&gold()).unwrap(), Value::Int(200));
    vault.restore(&first.snapshot.id, None).unwrap();
    assert_eq!(fs::read(&path).unwrap(), JSON_SAVE.as_bytes());
}

#[test]
fn verify_rejects_output_that_does_not_match_the_edited_document() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_sample(dir.path(), "slot1.json", JSON_SAVE);
    let mut save = SaveFile::open(&path).unwrap();
    save.set(&gold(), &Value::Int(42)).unwrap();

    // Bytes from the *unedited* file must not pass verification for the edited doc.
    assert!(matches!(save.verify(JSON_SAVE.as_bytes()), Err(Error::Verify(_))));
    // Truncated output must not pass either.
    let good = save.serialize().unwrap();
    assert!(matches!(save.verify(&good[..good.len() / 2]), Err(Error::Verify(_)) | Err(Error::Unsupported(_))));
    // A different envelope must not pass.
    let gz = Wrapper::Gzip.wrap(&good).unwrap();
    assert!(matches!(save.verify(&gz), Err(Error::Verify(_))));
    // The genuine output does.
    save.verify(&good).unwrap();
}
