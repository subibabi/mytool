//! `lodestone`: inspect saves and read/write game state through profiles.
//!
//! ```text
//! lodestone inspect <save>
//! lodestone get <profile> <attr>
//! lodestone set <profile> <attr> <value>
//! lodestone history | undo | rollback <snapshot-id>
//! ```

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::{anyhow, bail, Context, Result};
use clap::{Parser, Subcommand};

use lodestone_adapters::Registry;
use lodestone_core::fsutil::safe_join;
use lodestone_core::hash::sha256_hex;
use lodestone_core::ops::{self, WriteOpts};
use lodestone_core::suggest::suggest_tag;
use lodestone_core::{AttrType, Attribute, EngineAdapter, Profile, SnapshotId, Target, Value, Workspace};
use lodestone_saves::SaveFile;

#[derive(Parser)]
#[command(
    name = "lodestone",
    version,
    about = "Universal single-player game-state tool",
    long_about = "Inspect save files and read/write game state through profiles.\n\
                  Every write is verified, backed up first, and journaled so it can be undone.\n\
                  For single-player games only."
)]
struct Cli {
    /// Directory for backups and the undo journal
    #[arg(long, global = true, env = "LODESTONE_HOME", value_name = "DIR")]
    home: Option<PathBuf>,

    /// Show human labels for adult-rated attributes (hidden by default)
    #[arg(long, global = true)]
    adult_labels: bool,

    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Sniff a save file and list every value in it
    Inspect {
        /// Save file (JSON or INI, optionally gzip/zlib-wrapped)
        save: PathBuf,
        /// Machine-readable output
        #[arg(long)]
        json: bool,
        /// Maximum rows to show
        #[arg(long, default_value_t = 200)]
        limit: usize,
    },
    /// Read one attribute through a profile
    Get {
        profile: PathBuf,
        /// `entity.attribute`, or a bare attribute id if it is unique
        attr: String,
        /// Use this save file instead of the binding's `file:`
        #[arg(long)]
        save: Option<PathBuf>,
        /// Game directory that bindings' `file:` paths are relative to (default: the profile's directory)
        #[arg(long)]
        root: Option<PathBuf>,
    },
    /// Write one attribute through a profile (verified, backed up, journaled)
    Set {
        profile: PathBuf,
        attr: String,
        /// New value (or, with --add, the amount to add)
        #[arg(allow_negative_numbers = true)]
        value: String,
        #[arg(long)]
        save: Option<PathBuf>,
        #[arg(long)]
        root: Option<PathBuf>,
        /// Add the value to the current one instead of replacing it
        #[arg(long)]
        add: bool,
        /// Allow values outside the profile's range
        #[arg(long)]
        force: bool,
        /// Validate and show the change without writing anything
        #[arg(long)]
        dry_run: bool,
    },
    /// List recorded edits
    History {
        #[arg(long)]
        game: Option<String>,
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Undo the most recent edit that has not been undone
    Undo {
        #[arg(long)]
        game: Option<String>,
    },
    /// Restore a file from any backup snapshot
    Rollback {
        /// Snapshot id, as printed by `set` and `history`
        snapshot: String,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(&cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

struct Ctx<'a> {
    home: Option<&'a Path>,
    show_adult: bool,
}

fn run(cli: &Cli) -> Result<()> {
    let ctx = Ctx {
        home: cli.home.as_deref(),
        show_adult: cli.adult_labels,
    };
    match &cli.cmd {
        Cmd::Inspect { save, json, limit } => cmd_inspect(save, *json, *limit),
        Cmd::Get {
            profile,
            attr,
            save,
            root,
        } => cmd_get(&ctx, profile, attr, save.as_deref(), root.as_deref()),
        Cmd::Set {
            profile,
            attr,
            value,
            save,
            root,
            add,
            force,
            dry_run,
        } => cmd_set(
            &ctx,
            profile,
            attr,
            value,
            save.as_deref(),
            root.as_deref(),
            WriteOpts {
                add: *add,
                force: *force,
                dry_run: *dry_run,
            },
        ),
        Cmd::History { game, limit } => cmd_history(&ctx, game.as_deref(), *limit),
        Cmd::Undo { game } => cmd_undo(&ctx, game.as_deref()),
        Cmd::Rollback { snapshot } => cmd_rollback(&ctx, snapshot),
    }
}

// ------------------------------------------------------------- plumbing --

fn open_workspace(home: Option<&Path>) -> Result<Workspace> {
    let root = home
        .map(Path::to_path_buf)
        .unwrap_or_else(Workspace::default_root);
    Workspace::open(&root)
        .with_context(|| format!("opening the Lodestone workspace at {}", root.display()))
}

struct Loaded {
    profile: Profile,
    root: PathBuf,
    game: String,
}

fn load_profile(path: &Path, root: Option<&Path>) -> Result<Loaded> {
    let profile = Profile::from_path(path)
        .with_context(|| format!("loading profile {}", path.display()))?;
    let root = match root {
        Some(r) => r.to_path_buf(),
        None => match path.parent() {
            Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
            _ => PathBuf::from("."),
        },
    };
    let game = profile.game_key();
    Ok(Loaded {
        profile,
        root,
        game,
    })
}

fn save_path_for(root: &Path, attr: &Attribute, save: Option<&Path>) -> Result<PathBuf> {
    if let Some(p) = save {
        return Ok(p.to_path_buf());
    }
    match attr.bind.locator.file() {
        Some(f) => Ok(safe_join(root, f)?),
        None => bail!("no save file: pass --save <FILE> or set `file:` in the attribute's binding"),
    }
}

/// The attribute with its binding's `file:` cleared, because the resolved save
/// path is passed to the adapter as the target instead.
fn without_file(attr: &Attribute) -> Attribute {
    let mut a = attr.clone();
    a.bind.locator = a.bind.locator.clone().with_file(None);
    a
}

struct Attached {
    registry: Registry,
    index: usize,
    session: lodestone_core::Session,
}

impl Attached {
    fn adapter(&self) -> Result<&dyn EngineAdapter> {
        self.registry
            .adapter(self.index)
            .ok_or_else(|| anyhow!("adapter disappeared from the registry"))
    }
}

fn attach(ws: &Arc<Workspace>, game: &str, root: &Path, save: &Path) -> Result<Attached> {
    let mut registry = Registry::with_defaults(Arc::clone(ws), game);
    let target = Target::for_save(root, save);
    match registry.attach_best(&target) {
        Ok((index, session)) => Ok(Attached {
            registry,
            index,
            session,
        }),
        Err(e) => {
            // The save layer knows *why* a file is unusable; surface that first.
            SaveFile::open(save).with_context(|| format!("cannot edit {}", save.display()))?;
            Err(e.into())
        }
    }
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let head: String = s.chars().take(max.saturating_sub(3)).collect();
        format!("{head}...")
    }
}

/// `YYYY-MM-DD HH:MM:SSZ` from epoch milliseconds (Howard Hinnant's civil-from-days).
fn fmt_utc(ms: u64) -> String {
    let secs = (ms / 1000) as i64;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (h, m, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if mo <= 2 { y + 1 } else { y };
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{m:02}:{s:02}Z")
}

// ------------------------------------------------------------- commands --

fn cmd_inspect(save: &Path, json: bool, limit: usize) -> Result<()> {
    let file = SaveFile::open(save).with_context(|| format!("opening {}", save.display()))?;
    let size = std::fs::metadata(save)?.len();
    let leaves = file.doc().leaves(1_000_000);
    let shown = &leaves[..leaves.len().min(limit)];
    let sniff = file.sniff();
    let envelope = if sniff.wrappers.is_empty() {
        "none".to_string()
    } else {
        sniff
            .wrappers
            .iter()
            .map(|w| w.name())
            .collect::<Vec<_>>()
            .join(" > ")
    };

    if json {
        let rows: Vec<serde_json::Value> = shown
            .iter()
            .map(|l| {
                let tag = suggest_tag(&l.name, matches!(l.value, Value::Bool(_)))
                    .map(|t| t.to_string());
                serde_json::json!({
                    "location": l.display,
                    "type": AttrType::of(&l.value).to_string(),
                    "value": l.value,
                    "suggested_tag": tag,
                })
            })
            .collect();
        let confidence: f64 = format!("{:.2}", sniff.confidence.get())
            .parse()
            .unwrap_or(0.0);
        let doc = serde_json::json!({
            "file": save.display().to_string(),
            "bytes": size,
            "sha256": file.original_sha256(),
            "envelope": envelope,
            "format": file.format().name(),
            "confidence": confidence,
            "text_exact_roundtrip": file.is_text_exact(),
            "entropy_bits_per_byte": sniff.entropy,
            "value_count": leaves.len(),
            "values": rows,
        });
        println!("{}", serde_json::to_string_pretty(&doc)?);
        return Ok(());
    }

    println!("file:        {}", save.display());
    println!("size:        {size} bytes");
    println!("sha256:      {}", file.original_sha256());
    println!("envelope:    {envelope}");
    println!(
        "format:      {} (confidence {})",
        file.format().name(),
        sniff.confidence
    );
    println!(
        "round-trip:  {}",
        if file.is_text_exact() {
            "byte-exact"
        } else {
            "semantic only (cosmetic details may be normalized on write)"
        }
    );
    println!("entropy:     {:.2} bits/byte", sniff.entropy);
    println!("values:      {}", leaves.len());
    println!();
    println!(
        "{:<34} {:<14} {:<26} {}",
        "LOCATION", "TYPE", "VALUE", "SUGGESTED TAG"
    );
    for l in shown {
        let tag = suggest_tag(&l.name, matches!(l.value, Value::Bool(_)))
            .map(|t| t.to_string())
            .unwrap_or_default();
        println!(
            "{:<34} {:<14} {:<26} {}",
            truncate(&l.display, 34),
            AttrType::of(&l.value).to_string(),
            truncate(&l.value.to_string(), 26),
            tag
        );
    }
    if leaves.len() > shown.len() {
        println!("... {} more (raise --limit)", leaves.len() - shown.len());
    }
    Ok(())
}

fn cmd_get(
    ctx: &Ctx,
    profile_path: &Path,
    spec: &str,
    save: Option<&Path>,
    root: Option<&Path>,
) -> Result<()> {
    let loaded = load_profile(profile_path, root)?;
    let (entity, attr) = loaded.profile.resolve(spec)?;
    let file = save_path_for(&loaded.root, attr, save)?;
    let ws = Arc::new(open_workspace(ctx.home)?);
    let attached = attach(&ws, &loaded.game, &loaded.root, &file)?;
    let attr_run = without_file(attr);
    let value = ops::read_attribute(attached.adapter()?, &attached.session, &attr_run)?;
    println!(
        "{}.{} = {}   # {} [{}]",
        entity.id,
        attr.id,
        value,
        attr.display_label(ctx.show_adult),
        attr.ty
    );
    Ok(())
}

fn cmd_set(
    ctx: &Ctx,
    profile_path: &Path,
    spec: &str,
    value: &str,
    save: Option<&Path>,
    root: Option<&Path>,
    opts: WriteOpts,
) -> Result<()> {
    let loaded = load_profile(profile_path, root)?;
    let (entity, attr) = loaded.profile.resolve(spec)?;
    let file = save_path_for(&loaded.root, attr, save)?;
    let input = attr
        .parse_input(value)
        .with_context(|| format!("interpreting `{value}` as {}", attr.ty))?;
    let ws = Arc::new(open_workspace(ctx.home)?);
    let attached = attach(&ws, &loaded.game, &loaded.root, &file)?;
    let attr_run = without_file(attr);
    let qualified = format!("{}.{}", entity.id, attr.id);
    let label = attr.display_label(ctx.show_adult);

    let outcome = ops::write_attribute(
        attached.adapter()?,
        &attached.session,
        &attr_run,
        input,
        opts,
    )?;

    if opts.dry_run {
        println!(
            "dry run: {qualified} ({label}): {} -> {} (nothing written)",
            outcome.previous, outcome.next
        );
        return Ok(());
    }
    if outcome.previous == outcome.next {
        println!("{qualified} ({label}) is already {}; nothing to do", outcome.next);
        return Ok(());
    }
    let undo = outcome
        .undo
        .ok_or_else(|| anyhow!("the adapter returned no undo record"))?;
    let seq = ws.journal.append_op(&loaded.game, Some(qualified.as_str()), &undo)?;
    println!("{qualified} ({label}): {} -> {}", outcome.previous, outcome.next);
    if let Some(r) = &undo.restore {
        println!("backup:  {}", r.snapshot);
    }
    println!("journal: #{seq}");
    Ok(())
}

fn cmd_history(ctx: &Ctx, game: Option<&str>, limit: usize) -> Result<()> {
    let ws = open_workspace(ctx.home)?;
    let entries = ws.journal.history(game)?;
    if entries.is_empty() {
        println!("no edits recorded yet");
        return Ok(());
    }
    let start = entries.len().saturating_sub(limit);
    for (e, reverted) in &entries[start..] {
        println!(
            "#{:<4} {}  {:<20} {:<22} {} -> {}{}",
            e.seq,
            fmt_utc(e.ts_ms),
            truncate(&e.game, 20),
            truncate(e.attr.as_deref().unwrap_or("-"), 22),
            e.undo.previous,
            e.undo.applied,
            if *reverted { "  [reverted]" } else { "" }
        );
        if let Some(r) = &e.undo.restore {
            println!("       backup: {}", r.snapshot);
        }
    }
    Ok(())
}

fn cmd_undo(ctx: &Ctx, game: Option<&str>) -> Result<()> {
    let ws = open_workspace(ctx.home)?;
    let entry = ws
        .journal
        .last_active(game)?
        .ok_or_else(|| anyhow!("nothing to undo"))?;
    let restore = entry
        .undo
        .restore
        .clone()
        .ok_or_else(|| anyhow!("edit #{} has no snapshot to restore", entry.seq))?;
    let current = std::fs::read(&restore.file)
        .with_context(|| format!("reading {}", restore.file.display()))?;
    if sha256_hex(&current) != restore.post_sha256 {
        bail!(
            "{} changed after edit #{} (the game or another edit touched it), so restoring the \
             old snapshot would discard those changes. Put the value back with `lodestone set` \
             (it was {}), or force a whole-file restore with `lodestone rollback {}`",
            restore.file.display(),
            entry.seq,
            entry.undo.previous,
            restore.snapshot
        );
    }
    let report = ws
        .vault
        .restore(&restore.snapshot, Some(restore.file.as_path()))?;
    ws.journal
        .append_revert(&entry.game, entry.seq, "snapshot-restore")?;
    println!(
        "undid #{}: restored {} from {}",
        entry.seq,
        report.dest.display(),
        restore.snapshot
    );
    Ok(())
}

fn cmd_rollback(ctx: &Ctx, snapshot: &str) -> Result<()> {
    let ws = open_workspace(ctx.home)?;
    let id = SnapshotId::parse(snapshot)?;
    let report = ws.vault.restore(&id, None)?;
    if report.changed {
        println!("restored {} ({} bytes) from {id}", report.dest.display(), report.bytes);
    } else {
        println!("{} already matches {id}; nothing to do", report.dest.display());
    }
    if let Some(pre) = &report.pre_rollback {
        println!("the file it replaced was saved as {}", pre.id);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_formatting() {
        assert_eq!(fmt_utc(0), "1970-01-01 00:00:00Z");
        assert_eq!(fmt_utc(1_000_000_000_000), "2001-09-09 01:46:40Z");
        assert_eq!(fmt_utc(1_709_164_800_000), "2024-02-29 00:00:00Z");
    }

    #[test]
    fn truncation() {
        assert_eq!(truncate("short", 10), "short");
        assert_eq!(truncate("abcdefghijkl", 8), "abcde...");
    }
}
