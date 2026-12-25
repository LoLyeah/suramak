//! M30.5: Portable library backup and cross-device migration archive
//! (`.suramak-backup`).
//!
//! Exports a consistent SQLite snapshot (via [`Store::backup_to`] /
//! `VACUUM INTO`), `settings.toml` (when present), and optionally the kept
//! audio under `recordings/` and `audio/` into a single ZIP archive carrying a
//! versioned `manifest.json` with exact byte counts and SHA-256 digests.
//!
//! Deliberately excluded from every backup:
//! - Downloaded models (`models/` — multi-hundred MB, re-downloadable via pins)
//! - Runtime IPC / lock / log files (`ipc.json`, `suramak.lock`, `suramak.log`)
//! - OS keychain / Credential Manager / Android Keystore secrets (API keys
//!   never live in `settings.toml` and are never written into backup archives)
//!
//! Restore validates the entire archive (manifest schema, safe relative paths,
//! exact byte counts, and SHA-256 checksums for every entry) before touching
//! the destination `data_dir`, then delegates database replacement to
//! [`Store::restore_from`] (`PRAGMA integrity_check`, schema-version gate,
//! WAL/SHM cleanup, and atomic replace).

use std::collections::HashSet;
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::fs_util;
use crate::store::{Store, SCHEMA_VERSION};
use crate::SuramakError;

/// Archive manifest format tag.
pub const BACKUP_FORMAT: &str = "suramak-backup";
/// Current archive manifest schema version.
pub const BACKUP_FORMAT_VERSION: u32 = 1;
/// Manifest filename inside the ZIP archive.
pub const MANIFEST_ENTRY: &str = "manifest.json";
/// Database filename inside the ZIP archive.
pub const DB_ENTRY: &str = "suramak.db";
/// Settings filename inside the ZIP archive.
pub const SETTINGS_ENTRY: &str = "settings.toml";
/// Maximum `manifest.json` size allowed inside a backup archive (4 MiB).
const MAX_MANIFEST_BYTES: u64 = 4 * 1024 * 1024;
/// Maximum single extracted archive entry size (8 GiB zip-bomb ceiling).
const MAX_ENTRY_BYTES: u64 = 8 * 1024 * 1024 * 1024;

/// One verified file entry listed inside `manifest.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupEntry {
    /// Forward-slash relative path inside the archive (`suramak.db`,
    /// `settings.toml`, `recordings/...`, `audio/...`).
    pub path: String,
    pub bytes: u64,
    pub sha256: String,
}

/// Top-level `manifest.json` stored inside every `.suramak-backup` archive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupManifest {
    pub format: String,
    pub version: u32,
    pub app_version: String,
    pub schema_version: i64,
    pub created_at: DateTime<Utc>,
    pub include_audio: bool,
    pub transcript_count: usize,
    pub entries: Vec<BackupEntry>,
}

/// Options controlling [`create_backup`].
#[derive(Debug, Clone, Copy, Default)]
pub struct BackupOptions {
    /// Include regular files under `data_dir/recordings/` and `data_dir/audio/`.
    pub include_audio: bool,
    /// Allow replacing an existing file at `archive_path`.
    pub overwrite: bool,
}

/// Summary returned after creating a backup archive.
#[derive(Debug, Clone)]
pub struct BackupSummary {
    pub archive_path: PathBuf,
    pub archive_bytes: u64,
    pub manifest: BackupManifest,
}

/// Options controlling [`restore_backup`].
#[derive(Debug, Clone, Copy, Default)]
pub struct RestoreOptions {
    /// Permit replacing an existing `suramak.db` in `data_dir`.
    pub overwrite_existing: bool,
}

/// Summary returned after restoring a backup archive into `data_dir`.
#[derive(Debug, Clone)]
pub struct RestoreSummary {
    pub data_dir: PathBuf,
    pub manifest: BackupManifest,
    pub restored_audio_files: usize,
    pub restored_settings: bool,
    pub transcript_count: usize,
}

/// Creates a portable `.suramak-backup` archive from `data_dir` at `archive_path`.
pub fn create_backup(
    data_dir: &Path,
    archive_path: &Path,
    options: BackupOptions,
) -> Result<BackupSummary, SuramakError> {
    if archive_path.exists() && !options.overwrite {
        return Err(SuramakError::Backup(format!(
            "refusing to overwrite existing backup {}",
            archive_path.display()
        )));
    }
    let db_path = data_dir.join(DB_ENTRY);
    if !db_path.is_file() {
        return Err(SuramakError::Backup(format!(
            "no library database found at {}",
            db_path.display()
        )));
    }

    if let Some(parent) = archive_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }

    // Stage the consistent SQLite snapshot via VACUUM INTO in a unique temp dir.
    let stage_dir = std::env::temp_dir().join(format!("suramak-backup-stage-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&stage_dir)?;
    let _stage_cleanup = TempDirGuard(stage_dir.clone());

    let staged_db = stage_dir.join(DB_ENTRY);
    let store = Store::open(&db_path)?;
    let transcript_count = store.list_transcripts()?.len();
    store.backup_to(&staged_db)?;
    drop(store);

    // Build the exact list of `(archive_rel_path, source_disk_path)` files.
    let mut planned: Vec<(String, PathBuf)> = vec![(DB_ENTRY.to_string(), staged_db)];

    let settings_file = data_dir.join(SETTINGS_ENTRY);
    if settings_file.is_file() {
        planned.push((SETTINGS_ENTRY.to_string(), settings_file));
    }

    if options.include_audio {
        for folder in ["recordings", "audio"] {
            let root = data_dir.join(folder);
            if root.is_dir() {
                collect_audio_files(&root, folder, &mut planned)?;
            }
        }
    }
    // Keep archive entry ordering deterministic.
    planned[1..].sort_by(|a, b| a.0.cmp(&b.0));

    // Write into a sibling `.part` file and atomically rename on completion.
    let part_path = temp_sibling_path(archive_path, "part");
    let write_result = (|| -> Result<BackupManifest, SuramakError> {
        let out_file = File::create(&part_path)?;
        let mut zip = ZipWriter::new(out_file);
        let file_opts =
            SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

        let mut entries = Vec::with_capacity(planned.len());
        for (rel_path, disk_path) in &planned {
            validate_archive_entry_path(rel_path)?;
            zip.start_file(rel_path, file_opts)
                .map_err(|err| SuramakError::Zip(format!("write {rel_path}: {err}")))?;
            let (bytes, sha256) = copy_and_hash(disk_path, &mut zip)?;
            entries.push(BackupEntry {
                path: rel_path.clone(),
                bytes,
                sha256,
            });
        }

        let manifest = BackupManifest {
            format: BACKUP_FORMAT.to_string(),
            version: BACKUP_FORMAT_VERSION,
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            schema_version: SCHEMA_VERSION,
            created_at: Utc::now(),
            include_audio: options.include_audio,
            transcript_count,
            entries,
        };

        let manifest_bytes = serde_json::to_vec_pretty(&manifest)?;
        zip.start_file(MANIFEST_ENTRY, file_opts)
            .map_err(|err| SuramakError::Zip(format!("write {MANIFEST_ENTRY}: {err}")))?;
        zip.write_all(&manifest_bytes)?;

        let mut file = zip
            .finish()
            .map_err(|err| SuramakError::Zip(format!("finish backup zip: {err}")))?;
        file.flush()?;
        file.sync_all()?;
        Ok(manifest)
    })();

    let manifest = match write_result {
        Ok(manifest) => manifest,
        Err(err) => {
            let _ = std::fs::remove_file(&part_path);
            return Err(err);
        }
    };

    replace_file_with_backup(&part_path, archive_path)?;
    let archive_bytes = std::fs::metadata(archive_path)?.len();

    Ok(BackupSummary {
        archive_path: archive_path.to_path_buf(),
        archive_bytes,
        manifest,
    })
}

/// Validates a `.suramak-backup` archive (manifest, safe paths, exact sizes,
/// and SHA-256 digests of every listed entry) and returns its parsed manifest.
pub fn inspect_backup(archive_path: &Path) -> Result<BackupManifest, SuramakError> {
    let file = File::open(archive_path).map_err(|err| {
        SuramakError::Backup(format!("cannot open {}: {err}", archive_path.display()))
    })?;
    let mut archive = ZipArchive::new(file)
        .map_err(|err| SuramakError::Backup(format!("invalid backup archive: {err}")))?;
    validate_and_read_manifest(&mut archive)
}

/// Validates `archive_path` completely and restores its database, optional
/// settings, and optional audio files into `data_dir`.
///
/// The caller must not hold an open [`Store`] on `data_dir/suramak.db`.
pub fn restore_backup(
    archive_path: &Path,
    data_dir: &Path,
    options: RestoreOptions,
) -> Result<RestoreSummary, SuramakError> {
    let target_db = data_dir.join(DB_ENTRY);
    if target_db.exists() && !options.overwrite_existing {
        return Err(SuramakError::Backup(format!(
            "library database already exists at {} — pass overwrite/force to replace it",
            target_db.display()
        )));
    }

    let file = File::open(archive_path).map_err(|err| {
        SuramakError::Backup(format!("cannot open {}: {err}", archive_path.display()))
    })?;
    let mut archive = ZipArchive::new(file)
        .map_err(|err| SuramakError::Backup(format!("invalid backup archive: {err}")))?;

    // Read and validate manifest schema & paths first (without double-reading
    // every entry — streaming SHA-256 + bounded extraction verifies each entry
    // in a single pass below before touching any live file).
    let manifest = read_and_validate_manifest_header(&mut archive)?;

    std::fs::create_dir_all(data_dir)?;
    let stage_dir = data_dir.join(format!(".restore-staging-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&stage_dir)?;
    let _stage_cleanup = TempDirGuard(stage_dir.clone());

    // Single-pass bounded extract + size + SHA-256 verification into staging.
    for entry in &manifest.entries {
        if entry.bytes > MAX_ENTRY_BYTES {
            return Err(SuramakError::Backup(format!(
                "archive entry {} exceeds maximum size limit ({} bytes)",
                entry.path, entry.bytes
            )));
        }
        let mut zf = archive.by_name(&entry.path).map_err(|err| {
            SuramakError::Backup(format!("missing archive entry {}: {err}", entry.path))
        })?;
        let dest = stage_dir.join(relative_os_path(&entry.path)?);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut out = File::create(&dest)?;
        let mut limited = zf.by_ref().take(entry.bytes.saturating_add(1));
        let (bytes, sha) = stream_and_hash(&mut limited, &mut out)?;
        out.flush()?;
        if bytes != entry.bytes {
            return Err(SuramakError::Backup(format!(
                "size mismatch extracting {}: expected {}, got {bytes}",
                entry.path, entry.bytes
            )));
        }
        if sha != entry.sha256 {
            return Err(SuramakError::ChecksumMismatch {
                expected: entry.sha256.clone(),
                actual: sha,
            });
        }
    }

    // 1. Validate settings.toml BEFORE touching the target database so a bad
    //    settings file fails cleanly without altering `data_dir`.
    let staged_settings = stage_dir.join(SETTINGS_ENTRY);
    let validated_settings_raw = if staged_settings.is_file() {
        let raw = std::fs::read_to_string(&staged_settings)?;
        let _: crate::settings::Settings = toml::from_str(&raw).map_err(|err| {
            SuramakError::Backup(format!("backup settings.toml is invalid: {err}"))
        })?;
        Some(raw)
    } else {
        None
    };

    // 2. Database first: `Store::restore_from` checks `PRAGMA integrity_check`,
    //    schema compatibility, cleans stale `-wal`/`-shm`, and atomically swaps.
    let staged_db = stage_dir.join(DB_ENTRY);
    Store::restore_from(&staged_db, &target_db)?;

    // 3. Settings (optional): atomic swap with sibling backup + rollback.
    let mut restored_settings = false;
    if let Some(raw) = validated_settings_raw {
        let target_settings = data_dir.join(SETTINGS_ENTRY);
        let tmp_settings = temp_sibling_path(&target_settings, "restore-tmp");
        std::fs::write(&tmp_settings, raw.as_bytes())?;
        replace_file_with_backup(&tmp_settings, &target_settings)?;
        restored_settings = true;
    }

    // 4. Audio files (optional): same-filesystem atomic swap into `recordings/` & `audio/`.
    let mut restored_audio_files = 0usize;
    for entry in &manifest.entries {
        if entry.path.starts_with("recordings/") || entry.path.starts_with("audio/") {
            let rel = relative_os_path(&entry.path)?;
            let src = stage_dir.join(&rel);
            let dst = data_dir.join(&rel);
            if let Some(parent) = dst.parent() {
                std::fs::create_dir_all(parent)?;
            }
            replace_file_with_backup(&src, &dst)?;
            restored_audio_files += 1;
        }
    }

    // 5. Open the restored store to run forward migrations, remap cross-machine
    //    audio paths into `data_dir`, and verify readability + FTS5 health.
    let store = Store::open(&target_db)?;
    let _ = store.remap_audio_paths(data_dir);
    let transcript_count = store.transcript_count()?;
    drop(store);

    Ok(RestoreSummary {
        data_dir: data_dir.to_path_buf(),
        manifest,
        restored_audio_files,
        restored_settings,
        transcript_count,
    })
}

/// Atomically replaces `dst` with `src`, moving any existing `dst` to a sibling
/// `.bak` first and rolling it back if the swap fails (zero data-loss window).
fn replace_file_with_backup(src: &Path, dst: &Path) -> Result<(), SuramakError> {
    let backup = if dst.exists() {
        let bak = temp_sibling_path(dst, "bak");
        fs_util::rename_with_retry(dst, &bak)?;
        Some(bak)
    } else {
        None
    };
    match fs_util::rename_with_retry(src, dst) {
        Ok(()) => {
            if let Some(bak) = backup {
                let _ = std::fs::remove_file(bak);
            }
            Ok(())
        }
        Err(err) => {
            if let Some(bak) = backup {
                let _ = fs_util::rename_with_retry(&bak, dst);
            }
            Err(err.into())
        }
    }
}

fn read_and_validate_manifest_header<R: Read + io::Seek>(
    archive: &mut ZipArchive<R>,
) -> Result<BackupManifest, SuramakError> {
    let manifest: BackupManifest = {
        let mut mf = archive
            .by_name(MANIFEST_ENTRY)
            .map_err(|_| SuramakError::Backup(format!("archive is missing {MANIFEST_ENTRY}")))?;
        let mut raw_bytes = Vec::new();
        mf.by_ref()
            .take(MAX_MANIFEST_BYTES.saturating_add(1))
            .read_to_end(&mut raw_bytes)
            .map_err(|err| SuramakError::Backup(format!("cannot read {MANIFEST_ENTRY}: {err}")))?;
        if (raw_bytes.len() as u64) > MAX_MANIFEST_BYTES {
            return Err(SuramakError::Backup(format!(
                "{MANIFEST_ENTRY} exceeds maximum size of {MAX_MANIFEST_BYTES} bytes"
            )));
        }
        let raw = String::from_utf8(raw_bytes)
            .map_err(|err| SuramakError::Backup(format!("malformed {MANIFEST_ENTRY}: {err}")))?;
        serde_json::from_str(&raw)
            .map_err(|err| SuramakError::Backup(format!("malformed {MANIFEST_ENTRY}: {err}")))?
    };

    if manifest.format != BACKUP_FORMAT {
        return Err(SuramakError::Backup(format!(
            "unsupported backup format {:?} (expected {BACKUP_FORMAT:?})",
            manifest.format
        )));
    }
    if manifest.version != BACKUP_FORMAT_VERSION {
        return Err(SuramakError::Backup(format!(
            "unsupported backup version {} (this build supports v{BACKUP_FORMAT_VERSION})",
            manifest.version
        )));
    }
    if manifest.schema_version > SCHEMA_VERSION {
        return Err(SuramakError::Backup(format!(
            "backup is schema v{}, this build supports up to v{SCHEMA_VERSION}",
            manifest.schema_version
        )));
    }

    let mut seen = HashSet::new();
    let mut has_db = false;
    for entry in &manifest.entries {
        validate_archive_entry_path(&entry.path)?;
        if !seen.insert(entry.path.clone()) {
            return Err(SuramakError::Backup(format!(
                "duplicate entry in manifest: {}",
                entry.path
            )));
        }
        if entry.path == DB_ENTRY {
            has_db = true;
        }
    }

    if !has_db {
        return Err(SuramakError::Backup(format!(
            "backup manifest does not include {DB_ENTRY}"
        )));
    }

    Ok(manifest)
}

fn validate_and_read_manifest<R: Read + io::Seek>(
    archive: &mut ZipArchive<R>,
) -> Result<BackupManifest, SuramakError> {
    let manifest = read_and_validate_manifest_header(archive)?;
    for entry in &manifest.entries {
        if entry.bytes > MAX_ENTRY_BYTES {
            return Err(SuramakError::Backup(format!(
                "archive entry {} exceeds maximum size limit ({} bytes)",
                entry.path, entry.bytes
            )));
        }
        let mut zf = archive.by_name(&entry.path).map_err(|_| {
            SuramakError::Backup(format!(
                "manifest lists {} but the archive does not contain it",
                entry.path
            ))
        })?;
        let mut limited = zf.by_ref().take(entry.bytes.saturating_add(1));
        let mut sink = io::sink();
        let (bytes, sha) = stream_and_hash(&mut limited, &mut sink)?;
        if bytes != entry.bytes {
            return Err(SuramakError::Backup(format!(
                "entry {} size mismatch: manifest says {}, archive has {bytes}",
                entry.path, entry.bytes
            )));
        }
        if sha != entry.sha256 {
            return Err(SuramakError::ChecksumMismatch {
                expected: entry.sha256.clone(),
                actual: sha,
            });
        }
    }

    Ok(manifest)
}

/// Validates that an archive entry path is safe, relative, normalized with
/// forward slashes, and restricted to the allowed backup namespaces.
fn validate_archive_entry_path(rel: &str) -> Result<(), SuramakError> {
    if rel.is_empty()
        || rel.starts_with('/')
        || rel.ends_with('/')
        || rel.contains('\\')
        || rel.contains('\0')
        || rel.contains(':')
    {
        return Err(SuramakError::Backup(format!(
            "unsafe archive entry path: {rel:?}"
        )));
    }
    let path = Path::new(rel);
    for comp in path.components() {
        match comp {
            Component::Normal(_) => {}
            _ => {
                return Err(SuramakError::Backup(format!(
                    "path traversal rejected in archive entry: {rel:?}"
                )))
            }
        }
    }
    let allowed = rel == DB_ENTRY
        || rel == SETTINGS_ENTRY
        || rel.starts_with("recordings/")
        || rel.starts_with("audio/");
    if !allowed {
        return Err(SuramakError::Backup(format!(
            "disallowed archive entry path: {rel:?}"
        )));
    }
    Ok(())
}

fn relative_os_path(rel: &str) -> Result<PathBuf, SuramakError> {
    validate_archive_entry_path(rel)?;
    let mut out = PathBuf::new();
    for seg in rel.split('/') {
        out.push(seg);
    }
    Ok(out)
}

fn collect_audio_files(
    dir: &Path,
    prefix: &str,
    out: &mut Vec<(String, PathBuf)>,
) -> Result<(), SuramakError> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let meta = std::fs::symlink_metadata(entry.path())?;
        if meta.file_type().is_symlink() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        // Skip transient partial/temp files.
        if name.ends_with(".part") || name.ends_with(".tmp") || name.starts_with('.') {
            continue;
        }
        let rel = format!("{prefix}/{name}");
        if meta.is_dir() {
            collect_audio_files(&entry.path(), &rel, out)?;
        } else if meta.is_file() {
            out.push((rel, entry.path()));
        }
    }
    Ok(())
}

fn copy_and_hash<W: Write>(path: &Path, writer: &mut W) -> Result<(u64, String), SuramakError> {
    let mut file = File::open(path)?;
    stream_and_hash(&mut file, writer)
}

fn stream_and_hash<R: Read, W: Write>(
    reader: &mut R,
    writer: &mut W,
) -> Result<(u64, String), SuramakError> {
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        writer.write_all(&buf[..n])?;
        total = total.saturating_add(n as u64);
    }
    let digest = format!("{:x}", hasher.finalize());
    Ok((total, digest))
}

fn temp_sibling_path(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path
        .file_name()
        .map(|s| s.to_os_string())
        .unwrap_or_else(|| std::ffi::OsString::from("suramak-backup"));
    name.push(format!(".{}.{suffix}", Uuid::new_v4().simple()));
    path.with_file_name(name)
}

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::SearchOptions;
    use crate::settings::{LangMode, Settings};
    use crate::transcript::{Segment, Source, Transcript};

    fn seed_data_dir(dir: &Path) -> Uuid {
        std::fs::create_dir_all(dir.join("recordings")).unwrap();
        std::fs::create_dir_all(dir.join("models")).unwrap();
        std::fs::write(
            dir.join("recordings").join("take-1.opus"),
            b"OggS-test-audio",
        )
        .unwrap();
        std::fs::write(
            dir.join("models").join("ggml-tiny.bin"),
            b"huge-model-bytes",
        )
        .unwrap();
        std::fs::write(dir.join("ipc.json"), b"{\"token\":\"secret-ipc\"}").unwrap();

        let mut settings = Settings::default();
        settings.asr.language = LangMode::Fixed("id".to_string());
        settings.storage.keep_audio = true;
        settings.save(&dir.join(SETTINGS_ENTRY)).unwrap();

        let store = Store::open(&dir.join(DB_ENTRY)).unwrap();
        let transcript = Transcript::new(
            "Jakarta sync".to_string(),
            Source::File {
                name: "jakarta.wav".to_string(),
            },
            "turbo-q5-0".to_string(),
            Some("id".to_string()),
            None,
            vec![
                Segment {
                    idx: 0,
                    start_ms: 0,
                    end_ms: 2_000,
                    text: "Selamat pagi Suramak.".to_string(),
                },
                Segment {
                    idx: 1,
                    start_ms: 2_000,
                    end_ms: 4_500,
                    text: "Portable backup keeps search intact.".to_string(),
                },
            ],
        );
        let id = transcript.id;
        store.insert_transcript(&transcript).unwrap();
        id
    }

    #[test]
    fn backup_and_restore_round_trips_db_settings_audio_and_fts_without_models_or_ipc() {
        let src = tempfile::tempdir().unwrap();
        let id = seed_data_dir(src.path());

        let archive_dir = tempfile::tempdir().unwrap();
        let archive = archive_dir.path().join("export.suramak-backup");

        let summary = create_backup(
            src.path(),
            &archive,
            BackupOptions {
                include_audio: true,
                overwrite: false,
            },
        )
        .expect("create backup");
        assert_eq!(summary.manifest.transcript_count, 1);
        assert!(summary.manifest.include_audio);
        assert!(summary
            .manifest
            .entries
            .iter()
            .any(|e| e.path == "recordings/take-1.opus"));
        // Models and IPC descriptors must NEVER be archived.
        assert!(!summary
            .manifest
            .entries
            .iter()
            .any(|e| e.path.contains("models") || e.path.contains("ipc.json")));

        let inspected = inspect_backup(&archive).expect("inspect backup");
        assert_eq!(inspected, summary.manifest);

        // Restore into a brand-new destination data_dir.
        let dst = tempfile::tempdir().unwrap();
        let restored = restore_backup(
            &archive,
            dst.path(),
            RestoreOptions {
                overwrite_existing: false,
            },
        )
        .expect("restore backup");
        assert_eq!(restored.transcript_count, 1);
        assert!(restored.restored_settings);
        assert_eq!(restored.restored_audio_files, 1);

        // Verify restored DB, transcript, FTS5 search, settings, and audio bytes.
        let store = Store::open(&dst.path().join(DB_ENTRY)).unwrap();
        let loaded = store.get_transcript(id).expect("transcript exists");
        assert_eq!(loaded.title, "Jakarta sync");
        assert_eq!(loaded.segments.len(), 2);

        assert!(
            store.search_index_consistent().expect("fts consistency"),
            "FTS5 index must be consistent after restore"
        );
        let hits = store
            .search_hits("Suramak", SearchOptions::default())
            .expect("fts5 search after restore");
        assert!(
            !hits.hits.is_empty(),
            "FTS5 index must be searchable after restore"
        );

        let restored_settings = Settings::load(&dst.path().join(SETTINGS_ENTRY)).unwrap();
        assert_eq!(
            restored_settings.asr.language,
            LangMode::Fixed("id".to_string())
        );
        assert!(restored_settings.storage.keep_audio);
        assert_eq!(
            std::fs::read(dst.path().join("recordings").join("take-1.opus")).unwrap(),
            b"OggS-test-audio"
        );
        assert!(!dst.path().join("models").exists());
        assert!(!dst.path().join("ipc.json").exists());
    }

    #[test]
    fn backup_excludes_audio_when_include_audio_is_false_and_refuses_overwrite() {
        let src = tempfile::tempdir().unwrap();
        seed_data_dir(src.path());
        let archive_dir = tempfile::tempdir().unwrap();
        let archive = archive_dir.path().join("lite.suramak-backup");

        let summary = create_backup(src.path(), &archive, BackupOptions::default()).unwrap();
        assert!(!summary.manifest.include_audio);
        assert!(!summary
            .manifest
            .entries
            .iter()
            .any(|e| e.path.starts_with("recordings/") || e.path.starts_with("audio/")));

        let err = create_backup(src.path(), &archive, BackupOptions::default())
            .expect_err("must refuse overwriting existing backup");
        assert!(err.to_string().contains("refusing to overwrite"), "{err}");
    }

    #[test]
    fn inspect_and_restore_reject_corrupt_checksum_and_path_traversal() {
        let dir = tempfile::tempdir().unwrap();
        let bad_zip = dir.path().join("corrupt.suramak-backup");

        // 1. Tampered checksum.
        {
            let file = File::create(&bad_zip).unwrap();
            let mut zip = ZipWriter::new(file);
            let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
            zip.start_file(DB_ENTRY, opts).unwrap();
            zip.write_all(b"not-real-db").unwrap();
            let manifest = BackupManifest {
                format: BACKUP_FORMAT.to_string(),
                version: BACKUP_FORMAT_VERSION,
                app_version: "0.11.0".to_string(),
                schema_version: SCHEMA_VERSION,
                created_at: Utc::now(),
                include_audio: false,
                transcript_count: 0,
                entries: vec![BackupEntry {
                    path: DB_ENTRY.to_string(),
                    bytes: 11,
                    sha256: "0".repeat(64),
                }],
            };
            zip.start_file(MANIFEST_ENTRY, opts).unwrap();
            zip.write_all(&serde_json::to_vec(&manifest).unwrap())
                .unwrap();
            zip.finish().unwrap();
        }
        let err = inspect_backup(&bad_zip).expect_err("corrupt sha256 must fail");
        assert!(
            matches!(err, SuramakError::ChecksumMismatch { .. }),
            "{err}"
        );

        // 2. Path traversal entry in manifest.
        let traversal_zip = dir.path().join("traversal.suramak-backup");
        {
            let file = File::create(&traversal_zip).unwrap();
            let mut zip = ZipWriter::new(file);
            let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
            let manifest = BackupManifest {
                format: BACKUP_FORMAT.to_string(),
                version: BACKUP_FORMAT_VERSION,
                app_version: "0.11.0".to_string(),
                schema_version: SCHEMA_VERSION,
                created_at: Utc::now(),
                include_audio: false,
                transcript_count: 0,
                entries: vec![BackupEntry {
                    path: "../escape.txt".to_string(),
                    bytes: 0,
                    sha256: String::new(),
                }],
            };
            zip.start_file(MANIFEST_ENTRY, opts).unwrap();
            zip.write_all(&serde_json::to_vec(&manifest).unwrap())
                .unwrap();
            zip.finish().unwrap();
        }
        let err = inspect_backup(&traversal_zip).expect_err("traversal must be rejected");
        assert!(err.to_string().contains("traversal"), "{err}");
    }

    #[test]
    fn restore_refuses_existing_db_without_overwrite_flag() {
        let src = tempfile::tempdir().unwrap();
        seed_data_dir(src.path());
        let archive_dir = tempfile::tempdir().unwrap();
        let archive = archive_dir.path().join("export.suramak-backup");
        create_backup(src.path(), &archive, BackupOptions::default()).unwrap();

        let err = restore_backup(&archive, src.path(), RestoreOptions::default())
            .expect_err("must refuse replacing existing library without force");
        assert!(err.to_string().contains("already exists"), "{err}");
    }

    #[test]
    fn restore_rejects_entry_exceeding_declared_size_and_remaps_audio_paths() {
        // 1. Zip-bomb / mismatched-size guard: declared bytes=4, actual entry has 16 bytes.
        let dir = tempfile::tempdir().unwrap();
        let bad_zip = dir.path().join("oversized.suramak-backup");
        {
            let file = File::create(&bad_zip).unwrap();
            let mut zip = ZipWriter::new(file);
            let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
            let payload = b"0123456789abcdef";
            let sha = format!("{:x}", Sha256::digest(payload));
            let manifest = BackupManifest {
                format: BACKUP_FORMAT.to_string(),
                version: BACKUP_FORMAT_VERSION,
                app_version: "0.12.1".to_string(),
                schema_version: SCHEMA_VERSION,
                created_at: Utc::now(),
                include_audio: false,
                transcript_count: 0,
                entries: vec![BackupEntry {
                    path: DB_ENTRY.to_string(),
                    bytes: 4,
                    sha256: sha,
                }],
            };
            zip.start_file(MANIFEST_ENTRY, opts).unwrap();
            zip.write_all(&serde_json::to_vec(&manifest).unwrap())
                .unwrap();
            zip.start_file(DB_ENTRY, opts).unwrap();
            zip.write_all(payload).unwrap();
            zip.finish().unwrap();
        }
        let target = tempfile::tempdir().unwrap();
        let err = restore_backup(
            &bad_zip,
            target.path(),
            RestoreOptions {
                overwrite_existing: true,
            },
        )
        .expect_err("oversized zip entry must be rejected");
        assert!(
            err.to_string().contains("exceeds declared size")
                || err.to_string().contains("size mismatch"),
            "{err}"
        );

        // 2. Cross-machine audio path remapping on restore.
        let src = tempfile::tempdir().unwrap();
        let rec_dir = src.path().join("recordings");
        std::fs::create_dir_all(&rec_dir).unwrap();
        let rec_file = rec_dir.join("meeting-remap.wav");
        std::fs::write(&rec_file, b"RIFF0000WAVE").unwrap();
        let store = Store::open(&src.path().join("suramak.db")).unwrap();
        let t = Transcript::new(
            "Remap".to_string(),
            Source::File {
                name: "meeting-remap.wav".to_string(),
            },
            "tiny".to_string(),
            Some("en".to_string()),
            Some(rec_file.clone()),
            vec![Segment {
                idx: 0,
                start_ms: 0,
                end_ms: 1_000,
                text: "hello".to_string(),
            }],
        );
        store.insert_transcript(&t).unwrap();
        drop(store);

        let archive = dir.path().join("portable.suramak-backup");
        create_backup(
            src.path(),
            &archive,
            BackupOptions {
                include_audio: true,
                overwrite: true,
            },
        )
        .unwrap();

        let dst = tempfile::tempdir().unwrap();
        restore_backup(
            &archive,
            dst.path(),
            RestoreOptions {
                overwrite_existing: true,
            },
        )
        .unwrap();
        let restored = Store::open(&dst.path().join("suramak.db"))
            .unwrap()
            .get_transcript(t.id)
            .unwrap();
        assert_eq!(
            restored.audio_path,
            Some(dst.path().join("recordings").join("meeting-remap.wav"))
        );
    }
}
