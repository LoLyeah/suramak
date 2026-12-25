use std::ffi::OsString;
#[cfg(any(windows, test))]
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(any(windows, test))]
use std::time::Duration;

/// Windows Defender / Search Indexer backoff schedule (310 ms total across 5 retries).
#[cfg(windows)]
const RENAME_BACKOFF_MS: [u64; 5] = [10, 20, 40, 80, 160];

/// Renames `from` to `to`, retrying transient `PermissionDenied` errors on Windows.
///
/// On Windows, antivirus scanners and the search indexer frequently hold a brief
/// share-delete-denied handle on newly written files or directories, causing an
/// immediate `std::fs::rename` to fail with `ErrorKind::PermissionDenied`. Off
/// Windows, this is a single `std::fs::rename` call.
#[cfg(windows)]
pub fn rename_with_retry(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
    retry_on_permission_denied(&RENAME_BACKOFF_MS, || std::fs::rename(from, to))
}

/// Renames `from` to `to` (single `std::fs::rename` call off Windows).
#[cfg(not(windows))]
pub fn rename_with_retry(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
    std::fs::rename(from, to)
}

#[cfg(any(windows, test))]
fn is_transient_windows_lock_error(err: &io::Error) -> bool {
    if err.kind() == ErrorKind::PermissionDenied {
        return true;
    }
    // ERROR_ACCESS_DENIED (5), ERROR_SHARING_VIOLATION (32), ERROR_LOCK_VIOLATION (33).
    matches!(err.raw_os_error(), Some(5 | 32 | 33))
}

#[cfg(any(windows, test))]
fn retry_on_permission_denied(
    delays_ms: &[u64],
    mut op: impl FnMut() -> io::Result<()>,
) -> io::Result<()> {
    for &delay_ms in delays_ms {
        match op() {
            Ok(()) => return Ok(()),
            Err(err) if is_transient_windows_lock_error(&err) => {
                std::thread::sleep(Duration::from_millis(delay_ms));
            }
            Err(err) => return Err(err),
        }
    }
    op()
}

/// Atomically replaces `dest_dir` with `src_dir` using a sibling backup and rollback.
///
/// If `dest_dir` already exists, it is first moved to a unique sibling backup path
/// via [`rename_with_retry`], then `src_dir` is renamed to `dest_dir` via
/// [`rename_with_retry`]. If the second rename fails, the backup is restored back
/// to `dest_dir` before returning the error. On success, the backup is removed
/// best-effort.
pub fn replace_dir_atomic(
    src_dir: &std::path::Path,
    dest_dir: &std::path::Path,
) -> std::io::Result<()> {
    let backup = if std::fs::symlink_metadata(dest_dir).is_ok() {
        let backup = backup_sibling(dest_dir);
        rename_with_retry(dest_dir, &backup)?;
        Some(backup)
    } else {
        None
    };

    match rename_with_retry(src_dir, dest_dir) {
        Ok(()) => {
            if let Some(backup) = backup {
                if backup.is_dir() {
                    let _ = std::fs::remove_dir_all(&backup);
                } else {
                    let _ = std::fs::remove_file(&backup);
                }
            }
            Ok(())
        }
        Err(err) => {
            if let Some(backup) = backup {
                let _ = rename_with_retry(&backup, dest_dir);
            }
            Err(err)
        }
    }
}

/// Builds a unique sibling backup path `<dest_dir>.old.<pid>-<seq>`.
fn backup_sibling(dest_dir: &Path) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let mut name = dest_dir
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_else(|| OsString::from("dest"));
    name.push(format!(".old.{}-{seq}", std::process::id()));
    if dest_dir.file_name().is_some() {
        dest_dir.with_file_name(name)
    } else {
        PathBuf::from(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rename_with_retry_replaces_existing_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let from = dir.path().join("from.tmp");
        let to = dir.path().join("to.toml");
        std::fs::write(&to, b"old").unwrap();
        std::fs::write(&from, b"new").unwrap();

        rename_with_retry(&from, &to).expect("rename succeeds");
        assert!(!from.exists());
        assert_eq!(std::fs::read(&to).unwrap(), b"new");
    }

    #[test]
    fn retry_on_permission_denied_recovers_after_transient_failures() {
        let mut attempts = 0usize;
        let result = retry_on_permission_denied(&[1, 1, 1], || {
            attempts += 1;
            if attempts < 3 {
                Err(io::Error::new(ErrorKind::PermissionDenied, "locked"))
            } else {
                Ok(())
            }
        });
        assert!(result.is_ok());
        assert_eq!(attempts, 3);
    }

    #[test]
    fn retry_on_permission_denied_stops_on_other_errors_and_exhaustion() {
        let mut attempts = 0usize;
        let err = retry_on_permission_denied(&[1, 1], || {
            attempts += 1;
            Err(io::Error::new(ErrorKind::NotFound, "missing"))
        })
        .expect_err("non-permission error should return immediately");
        assert_eq!(err.kind(), ErrorKind::NotFound);
        assert_eq!(attempts, 1);

        let mut attempts = 0usize;
        let err = retry_on_permission_denied(&[1, 1], || {
            attempts += 1;
            Err(io::Error::new(ErrorKind::PermissionDenied, "still locked"))
        })
        .expect_err("exhausted retries should return final error");
        assert_eq!(err.kind(), ErrorKind::PermissionDenied);
        assert_eq!(attempts, 3);
    }

    #[test]
    fn retry_recovers_from_windows_sharing_and_lock_violations() {
        for raw_code in [32, 33] {
            let mut attempts = 0usize;
            let result = retry_on_permission_denied(&[1, 1, 1], || {
                attempts += 1;
                if attempts < 3 {
                    Err(io::Error::from_raw_os_error(raw_code))
                } else {
                    Ok(())
                }
            });
            assert!(result.is_ok(), "raw os error {raw_code} should be retried");
            assert_eq!(attempts, 3);
        }
    }

    #[test]
    fn replace_dir_atomic_creates_and_replaces_without_leaving_backups() {
        let root = tempfile::tempdir().expect("tempdir");
        let dest = root.path().join("model-encoder");

        let src1 = root.path().join("src1");
        std::fs::create_dir_all(&src1).unwrap();
        std::fs::write(src1.join("weights.bin"), b"v1").unwrap();
        replace_dir_atomic(&src1, &dest).expect("fresh install succeeds");
        assert!(!src1.exists());
        assert_eq!(std::fs::read(dest.join("weights.bin")).unwrap(), b"v1");

        let src2 = root.path().join("src2");
        std::fs::create_dir_all(&src2).unwrap();
        std::fs::write(src2.join("weights.bin"), b"v2").unwrap();
        std::fs::write(src2.join("extra.bin"), b"extra").unwrap();
        replace_dir_atomic(&src2, &dest).expect("replacement succeeds");
        assert!(!src2.exists());
        assert_eq!(std::fs::read(dest.join("weights.bin")).unwrap(), b"v2");
        assert_eq!(std::fs::read(dest.join("extra.bin")).unwrap(), b"extra");

        let entries: Vec<String> = std::fs::read_dir(root.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec!["model-encoder".to_string()]);
    }

    #[test]
    fn replace_dir_atomic_restores_backup_when_src_rename_fails() {
        let root = tempfile::tempdir().expect("tempdir");
        let dest = root.path().join("model-encoder");
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(dest.join("keep.bin"), b"original").unwrap();

        let missing_src = root.path().join("does-not-exist");
        let err = replace_dir_atomic(&missing_src, &dest)
            .expect_err("missing src_dir must fail second rename");
        assert_eq!(err.kind(), ErrorKind::NotFound);

        assert!(
            dest.is_dir(),
            "existing dest_dir must be restored after failure"
        );
        assert_eq!(std::fs::read(dest.join("keep.bin")).unwrap(), b"original");

        let entries: Vec<String> = std::fs::read_dir(root.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec!["model-encoder".to_string()]);
    }
}
