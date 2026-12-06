//! Profile deserialization: the YAML from the design doc must load into the model.

use std::fs;

use lodestone_core::{
    AttrType, ContentRating, Codec, EntityKind, Locator, Profile, Universe, Value,
};

const VN: &str = include_str!("../../../profiles/example-vn.yaml");
const RPG: &str = include_str!("../../../profiles/example-rpg.yaml");

#[test]
fn design_doc_profile_deserializes() {
    let p = Profile::from_yaml_str(VN).expect("example-vn.yaml should parse and validate");
    assert!(p.profile.starts_with("renpy/example-vn@sha256:"));
    assert_eq!(p.engine.as_deref(), Some("renpy"));
    assert_eq!(p.entities.len(), 3);
    assert_eq!(p.game_key(), "renpy_example-vn");

    // player.gold: tag, type, range, binding
    let (player, gold) = p.resolve("player.gold").unwrap();
    assert_eq!(player.kind, EntityKind::Player); // default when `kind` is omitted
    assert_eq!(gold.tag.as_str(), "currency.soft");
    assert_eq!(gold.tag.namespace(), "currency");
    assert_eq!(gold.ty, AttrType::Int);
    assert_eq!(gold.range, Some([0.0, 999_999.0]));
    assert_eq!(
        gold.bind.locator,
        Locator::RenpyStore {
            path: "store.money".into()
        }
    );
    assert_eq!(gold.bind.codec, Codec::Identity);
    assert_eq!(gold.rating, ContentRating::Everyone);

    // adult-rated attribute (bare id resolves because it is unique)
    let (_, corruption) = p.resolve("corruption").unwrap();
    assert_eq!(corruption.rating, ContentRating::Adult);
    assert_eq!(corruption.tag.as_str(), "stat.alignment.corruption");
    assert_eq!(corruption.display_label(false), "(adult attribute)");
    assert_eq!(corruption.display_label(true), "corruption");

    // npc entity
    let (aya, affection) = p.resolve("aya.affection").unwrap();
    assert_eq!(aya.kind, EntityKind::Npc);
    assert_eq!(affection.tag.as_str(), "relationship.affection");

    // collection with a `universe`
    let (gallery, cg) = p.resolve("gallery.cg").unwrap();
    assert_eq!(gallery.kind, EntityKind::Collection);
    assert_eq!(cg.ty, AttrType::Set(Box::new(AttrType::Str)));
    assert_eq!(
        cg.universe,
        Some(Universe::StaticAssets {
            glob: "images/cg_*".into()
        })
    );
    assert_eq!(
        cg.bind.locator,
        Locator::RenpyPersistent {
            path: "persistent.cg_seen".into()
        }
    );
}

#[test]
fn file_backed_profile_deserializes() {
    let p = Profile::from_yaml_str(RPG).expect("example-rpg.yaml should parse and validate");
    assert_eq!(p.entities.len(), 4);

    let (_, gold) = p.resolve("player.gold").unwrap();
    assert_eq!(
        gold.bind.locator,
        Locator::Json {
            path: "$.party.gold".into(),
            file: Some("slot1.json".into())
        }
    );

    let (_, diff) = p.resolve("settings.difficulty").unwrap();
    assert_eq!(diff.ty, AttrType::Enum);
    assert_eq!(diff.options, vec!["easy", "normal", "hard"]);
    assert_eq!(
        diff.bind.locator,
        Locator::Ini {
            section: "Game".into(),
            key: "Difficulty".into(),
            file: Some("settings.ini".into())
        }
    );

    let (_, luck) = p.resolve("luck").unwrap();
    assert_eq!(luck.ty, AttrType::Float);
}

#[test]
fn profile_roundtrips_through_yaml() {
    for src in [VN, RPG] {
        let p = Profile::from_yaml_str(src).unwrap();
        let again = Profile::from_yaml_str(&p.to_yaml().unwrap()).unwrap();
        assert_eq!(p, again);
    }
}

#[test]
fn codecs_and_policies_deserialize() {
    let yaml = r#"
profile: test/codec@1
entities:
  - id: player
    attributes:
      - id: speed
        tag: mechanic.speed
        type: float
        bind:
          adapter: memory.chain
          module: game.exe
          offsets: [1024, 16, 8]
          codec: {type: fixed_point, scale: 100}
          policy: {clamp: true, needs_restart: true}
"#;
    let p = Profile::from_yaml_str(yaml).unwrap();
    let (_, speed) = p.resolve("player.speed").unwrap();
    assert_eq!(
        speed.bind.locator,
        Locator::MemoryChain {
            module: "game.exe".into(),
            offsets: vec![1024, 16, 8]
        }
    );
    assert_eq!(speed.bind.codec, Codec::FixedPoint { scale: 100.0 });
    assert!(speed.bind.policy.clamp);
    assert!(speed.bind.policy.needs_restart);
    assert!(!speed.bind.policy.read_only);
    // 1.5 displayed is stored as 150.
    assert_eq!(
        speed.bind.codec.encode(Value::Float(1.5)).unwrap(),
        Value::Int(150)
    );
}

#[test]
fn invalid_profiles_are_rejected() {
    let bad_tag = "profile: x\nentities:\n  - id: a\n    attributes:\n      - id: b\n        tag: bogus.thing\n        type: int\n        bind: {adapter: save.json, path: x}\n";
    assert!(Profile::from_yaml_str(bad_tag).is_err());

    let bad_type = bad_tag.replace("bogus.thing", "stat.hp").replace("type: int", "type: quux");
    assert!(Profile::from_yaml_str(&bad_type).is_err());

    let bad_adapter = bad_tag.replace("bogus.thing", "stat.hp").replace("save.json", "nonsense");
    assert!(Profile::from_yaml_str(&bad_adapter).is_err());

    let reversed_range = bad_tag
        .replace("bogus.thing", "stat.hp")
        .replace("type: int", "type: int\n        range: [10, 1]");
    assert!(Profile::from_yaml_str(&reversed_range).is_err());

    let enum_without_options = bad_tag.replace("bogus.thing", "stat.hp").replace("type: int", "type: enum");
    assert!(Profile::from_yaml_str(&enum_without_options).is_err());

    let dup = "profile: x\nentities:\n  - id: a\n    attributes:\n      - {id: b, tag: stat.hp, type: int, bind: {adapter: save.json, path: x}}\n      - {id: b, tag: stat.mp, type: int, bind: {adapter: save.json, path: y}}\n";
    assert!(Profile::from_yaml_str(dup).is_err());

    // The control: the unmodified base with a valid tag loads.
    assert!(Profile::from_yaml_str(&bad_tag.replace("bogus.thing", "stat.hp")).is_ok());
}

#[test]
fn ambiguous_bare_ids_must_be_qualified() {
    let p = Profile::from_yaml_str(RPG).unwrap();
    // `corruption` exists once (aya), `affection` once, but make a profile with two `hp`.
    assert!(p.resolve("corruption").is_ok());
    let yaml = "profile: x\nentities:\n  - id: a\n    attributes:\n      - {id: hp, tag: stat.hp, type: int, bind: {adapter: save.json, path: x}}\n  - id: b\n    attributes:\n      - {id: hp, tag: stat.hp, type: int, bind: {adapter: save.json, path: y}}\n";
    let two = Profile::from_yaml_str(yaml).unwrap();
    assert!(two.resolve("hp").is_err());
    assert!(two.resolve("a.hp").is_ok());
    assert!(two.resolve("nope").is_err());
}

#[test]
fn universes_resolve_from_the_game_directory() {
    let p = Profile::from_yaml_str(VN).unwrap();
    let (_, cg) = p.resolve("gallery.cg").unwrap();
    let universe = cg.universe.as_ref().unwrap();

    let dir = tempfile::tempdir().unwrap();
    let images = dir.path().join("images");
    fs::create_dir_all(images.join("sub")).unwrap();
    for f in ["cg_01.png", "cg_02.webp", "bg_01.png", "sub/cg_03.png"] {
        fs::write(images.join(f), b"x").unwrap();
    }
    // `*` does not cross directories, so sub/cg_03 is not part of the universe.
    assert_eq!(universe.resolve(dir.path()).unwrap(), vec!["cg_01", "cg_02"]);

    let seq = Universe::Sequence {
        prefix: "cg_".into(),
        start: 1,
        end: 3,
        pad: 2,
    };
    assert_eq!(seq.resolve(dir.path()).unwrap(), vec!["cg_01", "cg_02", "cg_03"]);

    let list = Universe::List {
        items: vec!["a".into(), "b".into()],
    };
    assert_eq!(list.resolve(dir.path()).unwrap(), vec!["a", "b"]);
}
