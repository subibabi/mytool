//! Backup Vault and undo journal.

use std::fs;
use std::path::{Path, PathBuf};

use lodestone_core::{
    BackupVault, Error, FileRestore, Journal, Locator, SnapshotId, Undo, Value, Workspace,
};

fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(rd) = fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                out.extend(files_under(&p));
            } else {
                out.push(p);
            }
        }
    }
    out
}

#[test]
fn snapshot_then_restore_returns_the_exact_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let vault = BackupVault::open(dir.path().join("vault")).unwrap();
    let file = dir.path().join("save.dat");
    fs::write(&file, b"original bytes").unwrap();

    let snap = vault.snapshot_file("my game!", &file, "before edit").unwrap();
    assert_eq!(snap.game, "my_game_"); // sanitized into one safe path component
    assert_eq!(snap.size, 14);
    assert_eq!(snap.note, "before edit");
    assert!(snap.original_path.is_absolute());

    fs::write(&file, b"corrupted by a bad edit").unwrap();
    let report = vault.restore(&snap.id, None).unwrap();
    assert!(report.changed);
    assert_eq!(fs::read(&file).unwrap(), b"original bytes");

    // The corrupted file was itself snapshotted, so the rollback can be rolled back.
    let pre = report.pre_rollback.expect("replaced content must be preserved");
    vault.restore(&pre.id, None).unwrap();
    assert_eq!(fs::read(&file).unwrap(), b"corrupted by a bad edit");
}

#[test]
fn restoring_identical_content_is_a_no_op() {
    let dir = tempfile::tempdir().unwrap();
    let vault = BackupVault::open(dir.path().join("vault")).unwrap();
    let file = dir.path().join("a.sav");
    fs::write(&file, b"same").unwrap();
    let snap = vault.snapshot_file("g", &file, "").unwrap();
    let report = vault.restore(&snap.id, None).unwrap();
    assert!(!report.changed);
    assert!(report.pre_rollback.is_none());
}

#[test]
fn restore_can_target_a_different_path_and_recreate_deleted_files() {
    let dir = tempfile::tempdir().unwrap();
    let vault = BackupVault::open(dir.path().join("vault")).unwrap();
    let file = dir.path().join("a.sav");
    fs::write(&file, b"precious").unwrap();
    let snap = vault.snapshot_file("g", &file, "").unwrap();

    fs::remove_file(&file).unwrap();
    vault.restore(&snap.id, None).unwrap();
    assert_eq!(fs::read(&file).unwrap(), b"precious");

    let elsewhere = dir.path().join("copy").join("b.sav");
    vault.restore(&snap.id, Some(elsewhere.as_path())).unwrap();
    assert_eq!(fs::read(&elsewhere).unwrap(), b"precious");
}

#[test]
fn identical_content_is_stored_once_and_compressed() {
    let dir = tempfile::tempdir().unwrap();
    let vault_dir = dir.path().join("vault");
    let vault = BackupVault::open(&vault_dir).unwrap();
    let file = dir.path().join("big.sav");
    fs::write(&file, vec![0u8; 100 * 1024]).unwrap();

    let a = vault.snapshot_file("g", &file, "first").unwrap();
    let b = vault.snapshot_file("g", &file, "second").unwrap();
    assert_ne!(a.id, b.id);
    assert_eq!(a.sha256, b.sha256);
    assert!(a.stored_size < a.size / 10, "zstd should crush 100 KiB of zeros");

    let blobs = files_under(&vault_dir.join("objects"));
    assert_eq!(blobs.len(), 1, "content-addressed: one blob for two snapshots");
    let listed = vault.list("g").unwrap();
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0].id, a.id); // oldest first
    assert_eq!(listed[1].id, b.id);
}

#[test]
fn a_corrupted_blob_is_detected_and_never_written_out() {
    let dir = tempfile::tempdir().unwrap();
    let vault_dir = dir.path().join("vault");
    let vault = BackupVault::open(&vault_dir).unwrap();
    let file = dir.path().join("a.sav");
    fs::write(&file, b"good data that matters").unwrap();
    let snap = vault.snapshot_file("g", &file, "").unwrap();
    vault.verify(&snap.id).unwrap();

    let blob = files_under(&vault_dir.join("objects")).remove(0);
    fs::write(&blob, b"this is not a zstd frame").unwrap();
    assert!(vault.verify(&snap.id).is_err());

    fs::write(&file, b"current").unwrap();
    assert!(vault.restore(&snap.id, None).is_err());
    assert_eq!(fs::read(&file).unwrap(), b"current", "failed restore must not touch the file");
}

#[test]
fn a_damaged_blob_is_healed_by_the_next_snapshot_of_the_same_content() {
    let dir = tempfile::tempdir().unwrap();
    let vault_dir = dir.path().join("vault");
    let vault = BackupVault::open(&vault_dir).unwrap();
    let file = dir.path().join("a.sav");
    fs::write(&file, b"abc").unwrap();
    let first = vault.snapshot_file("g", &file, "").unwrap();
    let blob = files_under(&vault_dir.join("objects")).remove(0);
    fs::write(&blob, b"junk").unwrap();
    assert!(vault.verify(&first.id).is_err());

    let second = vault.snapshot_file("g", &file, "").unwrap();
    vault.verify(&second.id).unwrap();
    vault.verify(&first.id).unwrap(); // same blob, now intact again
}

#[test]
fn snapshot_ids_cannot_escape_the_vault() {
    let dir = tempfile::tempdir().unwrap();
    let vault = BackupVault::open(dir.path().join("vault")).unwrap();
    for bad in [
        "../../etc/passwd",
        "game/../../x",
        "/abs/0000000000000001-abcdef012345",
        "game",
        "game/0000000000000001-ZZZZZZZZZZZZ",
        "",
    ] {
        assert!(SnapshotId::parse(bad).is_err(), "{bad:?} should be rejected");
    }
    let missing = SnapshotId::parse("game/0000000000000001-abcdef012345").unwrap();
    assert!(matches!(vault.get(&missing), Err(Error::NotFound(_))));
}

fn undo_for(file: &Path, snapshot: SnapshotId, prev: i64, applied: i64) -> Undo {
    Undo {
        locator: Locator::Json {
            path: "$.party.gold".into(),
            file: None,
        },
        previous: Value::Int(prev),
        applied: Value::Int(applied),
        restore: Some(FileRestore {
            snapshot,
            file: file.to_path_buf(),
            post_sha256: "0".repeat(64),
        }),
    }
}

#[test]
fn journal_tracks_active_and_reverted_edits() {
    let dir = tempfile::tempdir().unwrap();
    let vault = BackupVault::open(dir.path().join("vault")).unwrap();
    let journal = Journal::open(dir.path().join("journal.jsonl")).unwrap();
    let file = dir.path().join("a.sav");
    fs::write(&file, b"x").unwrap();
    let s1 = vault.snapshot_file("g1", &file, "").unwrap();
    let s2 = vault.snapshot_file("g2", &file, "").unwrap();

    assert!(journal.last_active(None).unwrap().is_none());
    let n1 = journal.append_op("g1", Some("player.gold"), &undo_for(&file, s1.id.clone(), 120, 500)).unwrap();
    let n2 = journal.append_op("g2", Some("player.hp"), &undo_for(&file, s2.id.clone(), 5, 9)).unwrap();
    assert_eq!((n1, n2), (1, 2));

    assert_eq!(journal.last_active(None).unwrap().unwrap().seq, 2);
    assert_eq!(journal.last_active(Some("g1")).unwrap().unwrap().seq, 1);

    journal.append_revert("g2", 2, "snapshot-restore").unwrap();
    assert_eq!(journal.last_active(None).unwrap().unwrap().seq, 1);
    assert!(journal.last_active(Some("g2")).unwrap().is_none());

    let history = journal.history(None).unwrap();
    assert_eq!(history.len(), 2);
    assert!(!history[0].1);
    assert!(history[1].1, "op 2 must be flagged reverted");
    assert_eq!(history[0].0.undo.restore.as_ref().unwrap().snapshot, s1.id);
    assert_eq!(history[0].0.undo.previous, Value::Int(120));

    // Durable: a fresh handle sees the same records.
    let reopened = Journal::open(dir.path().join("journal.jsonl")).unwrap();
    assert_eq!(reopened.records().unwrap().len(), 3);
}

#[test]
fn journal_survives_a_torn_final_line() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("journal.jsonl");
    let vault = BackupVault::open(dir.path().join("vault")).unwrap();
    let file = dir.path().join("a.sav");
    fs::write(&file, b"x").unwrap();
    let s = vault.snapshot_file("g", &file, "").unwrap();

    let journal = Journal::open(&path).unwrap();
    journal.append_op("g", None, &undo_for(&file, s.id.clone(), 1, 2)).unwrap();
    // Simulate a crash mid-write.
    let mut text = fs::read_to_string(&path).unwrap();
    text.push_str("{\"kind\":\"op\",\"seq\":2,\"ts_ms\":");
    fs::write(&path, text).unwrap();

    assert_eq!(journal.records().unwrap().len(), 1);
    let seq = journal.append_op("g", None, &undo_for(&file, s.id.clone(), 2, 3)).unwrap();
    assert_eq!(seq, 2);
    assert_eq!(journal.records().unwrap().len(), 2);
}

#[test]
fn workspace_wires_vault_and_journal_together() {
    let dir = tempfile::tempdir().unwrap();
    let ws = Workspace::open(dir.path().join("home")).unwrap();
    let file = dir.path().join("a.sav");
    fs::write(&file, b"v1").unwrap();
    let snap = ws.vault.snapshot_file("g", &file, "").unwrap();
    fs::write(&file, b"v2").unwrap();
    ws.journal.append_op("g", Some("a.b"), &undo_for(&file, snap.id.clone(), 1, 2)).unwrap();

    let entry = ws.journal.last_active(Some("g")).unwrap().unwrap();
    let restore = entry.undo.restore.unwrap();
    ws.vault.restore(&restore.snapshot, Some(restore.file.as_path())).unwrap();
    assert_eq!(fs::read(&file).unwrap(), b"v1");
}
