//! The file adapter, driven through the `EngineAdapter` trait and the registry.

use std::fs;
use std::sync::Arc;

use lodestone_adapters::{FileAdapter, Registry};
use lodestone_core::ops::{self, WriteOpts};
use lodestone_core::{
    Caps, Confidence, EngineAdapter, Error, Locator, Profile, Target, Value, WriteMode, Workspace,
};

const JSON_SAVE: &str = include_str!("../../../samples/slot1.json");
const PROFILE: &str = include_str!("../../../profiles/example-rpg.yaml");

struct Fixture {
    _dir: tempfile::TempDir,
    save: std::path::PathBuf,
    ws: Arc<Workspace>,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let save = dir.path().join("slot1.json");
    fs::write(&save, JSON_SAVE).unwrap();
    let ws = Arc::new(Workspace::open(dir.path().join("home")).unwrap());
    Fixture { _dir: dir, save, ws }
}

fn gold() -> Locator {
    Locator::Json {
        path: "$.party.gold".into(),
        file: None,
    }
}

#[test]
fn detects_json_saves_and_ignores_everything_else() {
    let fx = fixture();
    let adapter = FileAdapter::new(fx.ws.clone(), "g");
    let root = fx.save.parent().unwrap();
    assert!(adapter.detect(&Target::for_save(root, &fx.save)) >= Confidence::HIGH);
    assert_eq!(adapter.detect(&Target::for_dir(root)), Confidence::NONE);

    let junk = root.join("junk.bin");
    fs::write(&junk, [0u8, 159, 146, 150, 0, 1, 2, 3]).unwrap();
    assert_eq!(adapter.detect(&Target::for_save(root, &junk)), Confidence::NONE);
    assert_eq!(adapter.capabilities(), Caps::READ | Caps::WRITE | Caps::ENUMERATE | Caps::WATCH);
}

#[test]
fn read_write_and_undo_through_the_trait() {
    let fx = fixture();
    let root = fx.save.parent().unwrap().to_path_buf();
    let mut adapter = FileAdapter::new(fx.ws.clone(), "g");
    let session = adapter.attach(&Target::for_save(&root, &fx.save)).unwrap();

    assert_eq!(adapter.read(&session, &gold()).unwrap(), Value::Int(120));

    let undo = adapter.write(&session, &gold(), Value::Int(500), WriteMode::Set).unwrap();
    assert_eq!(undo.previous, Value::Int(120));
    assert_eq!(undo.applied, Value::Int(500));
    let restore = undo.restore.clone().expect("a real change records how to restore");
    assert_eq!(adapter.read(&session, &gold()).unwrap(), Value::Int(500));

    // Add and Clamp modes resolve against the current value.
    adapter.write(&session, &gold(), Value::Int(-100), WriteMode::Add).unwrap();
    assert_eq!(adapter.read(&session, &gold()).unwrap(), Value::Int(400));
    adapter
        .write(&session, &gold(), Value::Int(9_999_999), WriteMode::Clamp { min: Some(0.0), max: Some(1000.0) })
        .unwrap();
    assert_eq!(adapter.read(&session, &gold()).unwrap(), Value::Int(1000));

    // Freezing a file value is meaningless and refused.
    let err = adapter
        .write(&session, &gold(), Value::Int(1), WriteMode::Freeze { interval_ms: 100 })
        .unwrap_err();
    assert!(matches!(err, Error::Unsupported(_)));

    // The first write's snapshot is the original file, byte for byte.
    assert_eq!(fx.ws.vault.read(&restore.snapshot).unwrap(), JSON_SAVE.as_bytes());
    assert_eq!(fx.ws.vault.list("g").unwrap().len(), 3);
}

#[test]
fn a_write_that_changes_nothing_has_no_snapshot() {
    let fx = fixture();
    let root = fx.save.parent().unwrap().to_path_buf();
    let mut adapter = FileAdapter::new(fx.ws.clone(), "g");
    let session = adapter.attach(&Target::for_save(&root, &fx.save)).unwrap();
    let undo = adapter.write(&session, &gold(), Value::Int(120), WriteMode::Set).unwrap();
    assert!(undo.restore.is_none());
    assert!(fx.ws.vault.list("g").unwrap().is_empty());
}

#[test]
fn enumerate_suggests_tags_for_what_it_finds() {
    let fx = fixture();
    let root = fx.save.parent().unwrap().to_path_buf();
    let mut adapter = FileAdapter::new(fx.ws.clone(), "g");
    let session = adapter.attach(&Target::for_save(&root, &fx.save)).unwrap();
    let found = adapter.enumerate(&session);

    let by = |display: &str| found.iter().find(|c| c.display == display).unwrap_or_else(|| panic!("{display} not enumerated"));
    assert_eq!(by("$.party.gold").suggested_tag.as_ref().unwrap().as_str(), "currency.soft");
    assert_eq!(by("$.actors[0].hp").suggested_tag.as_ref().unwrap().as_str(), "stat.hp");
    assert_eq!(by("$.npcs.aya.corruption").suggested_tag.as_ref().unwrap().as_str(), "stat.alignment.corruption");
    assert_eq!(by("$.npcs.aya.affection").suggested_tag.as_ref().unwrap().as_str(), "relationship.affection");
    assert_eq!(by("$.npcs.aya.met").suggested_tag.as_ref().unwrap().as_str(), "flag.misc");
    assert_eq!(by("$.gallery.cg").current, Value::List(vec!["cg_01".into(), "cg_02".into()]));
    assert!(by("$.flags.route").suggested_tag.is_none());
    assert!(by("$.party.gold").confidence > by("$.flags.route").confidence);
}

#[test]
fn bindings_with_file_paths_cannot_escape_the_game_directory() {
    let fx = fixture();
    let root = fx.save.parent().unwrap().to_path_buf();
    let mut adapter = FileAdapter::new(fx.ws.clone(), "g");
    let session = adapter.attach(&Target::for_dir(&root)).unwrap();

    let ok = Locator::Json { path: "$.party.gold".into(), file: Some("slot1.json".into()) };
    assert_eq!(adapter.read(&session, &ok).unwrap(), Value::Int(120));

    for evil in ["../slot1.json", "/etc/passwd", "a/../../x"] {
        let l = Locator::Json { path: "$.x".into(), file: Some(evil.into()) };
        assert!(matches!(adapter.read(&session, &l), Err(Error::Safety(_))), "{evil}");
    }
    // No file named and none attached.
    assert!(matches!(adapter.read(&session, &gold()), Err(Error::NotFound(_))));
}

#[test]
fn watch_yields_the_current_value_first() {
    let fx = fixture();
    let root = fx.save.parent().unwrap().to_path_buf();
    let mut adapter = FileAdapter::new(fx.ws.clone(), "g");
    let session = adapter.attach(&Target::for_save(&root, &fx.save)).unwrap();
    let mut stream = adapter.watch(&session, &gold());
    assert_eq!(stream.next(), Some(Value::Int(120)));
}

#[test]
fn profile_driven_ops_decode_coerce_and_enforce_ranges() {
    let fx = fixture();
    let root = fx.save.parent().unwrap().to_path_buf();
    let profile = Profile::from_yaml_str(PROFILE).unwrap();
    let (_, gold_attr) = profile.resolve("player.gold").unwrap();
    let (_, luck_attr) = profile.resolve("player.luck").unwrap();
    // The CLI clears `file:` and passes the path as the target; do the same.
    let strip = |a: &lodestone_core::Attribute| {
        let mut a = a.clone();
        a.bind.locator = a.bind.locator.clone().with_file(None);
        a
    };
    let (gold_attr, luck_attr) = (strip(gold_attr), strip(luck_attr));

    let mut adapter = FileAdapter::new(fx.ws.clone(), "g");
    let session = adapter.attach(&Target::for_save(&root, &fx.save)).unwrap();

    assert_eq!(ops::read_attribute(&adapter, &session, &gold_attr).unwrap(), Value::Int(120));
    assert_eq!(ops::read_attribute(&adapter, &session, &luck_attr).unwrap(), Value::Float(3.5));

    // Out of range is rejected and nothing is written...
    let too_much = gold_attr.parse_input("1000000").unwrap();
    assert!(matches!(
        ops::write_attribute(&adapter, &session, &gold_attr, too_much.clone(), WriteOpts::default()),
        Err(Error::OutOfRange { .. })
    ));
    assert_eq!(fs::read_to_string(&fx.save).unwrap(), JSON_SAVE);
    // ...unless forced.
    let forced = ops::write_attribute(&adapter, &session, &gold_attr, too_much, WriteOpts { force: true, ..WriteOpts::default() }).unwrap();
    assert_eq!(forced.next, Value::Int(1_000_000));

    // Dry runs compute the result but never touch the file.
    let before = fs::read_to_string(&fx.save).unwrap();
    let dry = ops::write_attribute(&adapter, &session, &gold_attr, Value::Int(50), WriteOpts { add: true, dry_run: true, force: true }).unwrap();
    assert_eq!((dry.previous.clone(), dry.next.clone()), (Value::Int(1_000_000), Value::Int(1_000_050)));
    assert!(dry.undo.is_none());
    assert_eq!(fs::read_to_string(&fx.save).unwrap(), before);

    // Int input is coerced to the float attribute.
    let luck = ops::write_attribute(&adapter, &session, &luck_attr, Value::Int(10), WriteOpts::default()).unwrap();
    assert_eq!(luck.next, Value::Float(10.0));
    assert_eq!(ops::read_attribute(&adapter, &session, &luck_attr).unwrap(), Value::Float(10.0));
}

#[test]
fn registry_attaches_the_file_adapter_and_reports_unbuilt_bridges_honestly() {
    let fx = fixture();
    let root = fx.save.parent().unwrap().to_path_buf();
    let mut registry = Registry::with_defaults(fx.ws.clone(), "g");

    let target = Target::for_save(&root, &fx.save);
    let ranked = registry.rank(&target);
    assert_eq!(ranked[0].name, "save.file");
    let (idx, session) = registry.attach_best(&target).unwrap();
    assert_eq!(registry.name(idx), Some("save.file"));
    assert_eq!(session.adapter, "save.file");

    // A Ren'Py-looking directory is detected, but its bridge is not built yet.
    let renpy = tempfile::tempdir().unwrap();
    fs::create_dir_all(renpy.path().join("renpy")).unwrap();
    fs::create_dir_all(renpy.path().join("game")).unwrap();
    fs::write(renpy.path().join("game").join("script.rpyc"), b"x").unwrap();
    let target = Target::for_dir(renpy.path());
    let ranked = registry.rank(&target);
    assert_eq!(ranked[0].name, "planned.renpy");
    let err = registry.attach_best(&target).unwrap_err();
    assert!(matches!(err, Error::Unsupported(_)));
    assert!(err.to_string().contains("not implemented"), "{err}");
}
