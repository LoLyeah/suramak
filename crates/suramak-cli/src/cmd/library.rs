//! `library list|backup|inspect|restore`

use std::path::PathBuf;

use anyhow::{bail, Result};
use clap::Subcommand;
use suramak_core::backup::{self, BackupOptions, RestoreOptions};
use suramak_core::ipc::IpcClient;
use suramak_core::paths;
use suramak_core::store::Store;

#[derive(Subcommand)]
pub enum LibraryCmd {
    /// List stored transcripts (newest first)
    List,
    /// Export a portable `.suramak-backup` archive (SQLite snapshot + settings, optional audio)
    Backup {
        /// Destination archive path (e.g. `suramak-2026-12-24.suramak-backup`)
        out: PathBuf,
        /// Also include kept recordings (`recordings/`) and app-managed audio (`audio/`)
        #[arg(long)]
        include_audio: bool,
        /// Overwrite the destination file if it already exists
        #[arg(long)]
        overwrite: bool,
    },
    /// Verify a `.suramak-backup` archive's manifest and SHA-256 digests without modifying disk
    Inspect {
        /// Path to the `.suramak-backup` archive
        archive: PathBuf,
    },
    /// Restore a verified `.suramak-backup` archive into the local data directory
    Restore {
        /// Path to the `.suramak-backup` archive
        archive: PathBuf,
        /// Replace an existing library database and settings file in the data directory
        #[arg(long)]
        force: bool,
    },
}

pub fn run(cmd: LibraryCmd) -> Result<()> {
    match cmd {
        LibraryCmd::List => list(),
        LibraryCmd::Backup {
            out,
            include_audio,
            overwrite,
        } => backup_cmd(out, include_audio, overwrite),
        LibraryCmd::Inspect { archive } => inspect_cmd(archive),
        LibraryCmd::Restore { archive, force } => restore_cmd(archive, force),
    }
}

fn list() -> Result<()> {
    let db = paths::db_path()?;
    let store = Store::open(&db)?;
    let transcripts = store.list_transcripts()?;

    if transcripts.is_empty() {
        println!("no transcripts in the library ({})", db.display());
        return Ok(());
    }
    println!("{} transcript(s) in {}", transcripts.len(), db.display());
    println!(
        "{:<38} {:<17} {:<14} {:<6} TITLE",
        "ID", "CREATED (UTC)", "MODEL", "LANG"
    );
    for t in transcripts {
        println!(
            "{:<38} {:<17} {:<14} {:<6} {}",
            t.id,
            t.created_at.format("%Y-%m-%d %H:%M"),
            t.model,
            t.language.as_deref().unwrap_or("auto"),
            t.title
        );
    }
    Ok(())
}

fn backup_cmd(out: PathBuf, include_audio: bool, overwrite: bool) -> Result<()> {
    let data_dir = paths::data_dir()?;
    let summary = backup::create_backup(
        &data_dir,
        &out,
        BackupOptions {
            include_audio,
            overwrite,
        },
    )?;
    println!(
        "backup written: {} ({} bytes, {} transcript(s), {} file(s), schema v{}, audio={})",
        summary.archive_path.display(),
        summary.archive_bytes,
        summary.manifest.transcript_count,
        summary.manifest.entries.len(),
        summary.manifest.schema_version,
        if summary.manifest.include_audio {
            "included"
        } else {
            "excluded"
        }
    );
    Ok(())
}

fn inspect_cmd(archive: PathBuf) -> Result<()> {
    let manifest = backup::inspect_backup(&archive)?;
    println!("archive:          {}", archive.display());
    println!(
        "format:           {} v{}",
        manifest.format, manifest.version
    );
    println!("app version:      {}", manifest.app_version);
    println!("schema version:   v{}", manifest.schema_version);
    println!(
        "created (UTC):    {}",
        manifest.created_at.format("%Y-%m-%d %H:%M:%S UTC")
    );
    println!("transcripts:      {}", manifest.transcript_count);
    println!(
        "audio included:   {}",
        if manifest.include_audio { "yes" } else { "no" }
    );
    println!("verified entries: {}", manifest.entries.len());
    for entry in &manifest.entries {
        println!(
            "  - {:<40} {:>10} B  {}",
            entry.path,
            entry.bytes,
            &entry.sha256[..16]
        );
    }
    println!("ok (all SHA-256 digests verified)");
    Ok(())
}

fn restore_cmd(archive: PathBuf, force: bool) -> Result<()> {
    // Refuse to swap `suramak.db` while a live desktop GUI holds an open connection.
    if let Ok(ipc_path) = paths::ipc_path() {
        if let Some(client) = IpcClient::connect_live(&ipc_path) {
            bail!(
                "Suramak desktop GUI (pid {}) is currently running — quit Suramak before restoring a library backup",
                client.endpoint().pid
            );
        }
    }
    let data_dir = paths::data_dir()?;
    let summary = backup::restore_backup(
        &archive,
        &data_dir,
        RestoreOptions {
            overwrite_existing: force,
        },
    )?;
    println!(
        "backup restored into {}: {} transcript(s), settings={}, audio files={}",
        summary.data_dir.display(),
        summary.transcript_count,
        if summary.restored_settings {
            "restored"
        } else {
            "unchanged"
        },
        summary.restored_audio_files
    );
    Ok(())
}
