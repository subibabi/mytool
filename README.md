# Lodestone

A universal single-player game-state tool, built around one idea: **use the safest channel
that can do the job** (save file → engine/script API → emulator memory → native memory → code patch).
This first drop implements the bottom rung end to end: the data model, the adapter contract,
the save pipeline for JSON/INI, the Backup Vault, the undo journal, a value scanner, and a CLI.

Single-player only. There is no anti-cheat handling of any kind in this tree, and no kernel code.

## Layout

| Crate | What it holds |
|---|---|
| `crates/core` | `EngineAdapter` trait and its types (`Locator`, `Value`, `WriteMode`, `Undo`, `Caps`, `Candidate`, `Confidence`); entity → attribute → value model + YAML profiles; Backup Vault (content-addressed, zstd); undo journal; `ops` (attribute-level read/write) |
| `crates/saves` | Save pipeline: sniff → unwrap → parse → serialize → verify → backup → atomic write. JSON (order/indent preserving), INI (byte-preserving), BOM/gzip/zlib envelopes |
| `crates/adapters` | `FileAdapter` (JSON/INI via the pipeline), engine fingerprinting, detect-only placeholders for unbuilt bridges, `Registry` |
| `crates/scanner` | Iterative value scans, AOB signatures, pointer chains over a `MemorySource` (OS backends are deliberately not here yet) |
| `crates/cli` | the `lodestone` binary |

## Build and test

```sh
cargo test --workspace
cargo build --release          # binary: target/release/lodestone
```

Needs Rust 1.74+ and a C compiler (the `zstd` crate builds libzstd).

## Try it

```sh
cp -r samples /tmp/game && cp profiles/example-rpg.yaml /tmp/game/profile.yaml
export LODESTONE_HOME=/tmp/lodestone-home

lodestone inspect /tmp/game/slot1.json
lodestone get  /tmp/game/profile.yaml player.gold
lodestone set  /tmp/game/profile.yaml player.gold 99999
lodestone set  /tmp/game/profile.yaml player.gold -500 --add --dry-run
lodestone set  /tmp/game/profile.yaml settings.fullscreen false
lodestone history
lodestone undo                 # byte-exact restore of the previous file
lodestone rollback <snapshot-id>
```

`profiles/example-vn.yaml` is the Ren'Py sample from the design doc. It deserializes into the
model (see `crates/core/tests/profile.rs`), but its bindings need the in-process Ren'Py agent,
which is not built yet, so the CLI reports that instead of guessing.

## Safety properties (all covered by tests)

* Nothing is written until the exact bytes about to be written have been re-parsed and shown to
  contain precisely the edited document.
* A verified snapshot of the original is in the vault *before* the file is replaced; writes are
  temp-file + fsync + rename, followed by a read-back check that auto-restores on mismatch.
* If the file changed on disk since it was opened (game running, cloud sync), the write is refused.
* Writes never create new keys/fields, never change an integer field into a float, and refuse
  whole-document replacement.
* `undo` only restores a snapshot if the file still has the hash produced by that edit; otherwise
  it refuses rather than discard newer changes.
* Profile `file:` paths cannot be absolute or contain `..`. Snapshot ids are validated and cannot
  address anything outside the vault. Decompression is capped (bomb guard).
* Adult-rated attributes are masked in CLI output unless `--adult-labels` is given.

## Not built yet (on the roadmap)

Ren'Py / RPG Maker / Unity / Unreal / GameMaker / Godot bridges (placeholders detect these engines
and say so), encrypted-save codecs, native process memory backends, the anti-cheat sentinel and
online-mode guard that must precede them, Frida/agent hooks, the GUI.
