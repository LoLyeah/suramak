use directories::ProjectDirs;
use std::path::PathBuf;

use crate::SuramakError;

fn project_dirs() -> Result<ProjectDirs, SuramakError> {
    ProjectDirs::from("dev", "suramak", "Suramak").ok_or(SuramakError::NoDataDir)
}

/// Returns the application data directory (platform-specific).
///
/// If `SURAMAK_DATA_DIR` is set and non-empty, it takes precedence on every
/// platform (allowing hermetic tests and portable installs without touching
/// `%LOCALAPPDATA%\Suramak`).
///
/// On Android, if `SURAMAK_DATA_DIR` is unset, the directory is supplied by
/// the shell (the `crate::android` seam); `directories::ProjectDirs` has no
/// Android backend, so without the seam this would always fail there.
pub fn data_dir() -> Result<PathBuf, SuramakError> {
    if let Some(dir) = env_dir_override(std::env::var_os("SURAMAK_DATA_DIR").as_deref()) {
        return Ok(dir);
    }
    #[cfg(target_os = "android")]
    if let Some(dir) = crate::android::data_dir_override() {
        return Ok(dir);
    }
    platform_data_dir()
}

fn env_dir_override(value: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    let raw = value?;
    if raw.is_empty() {
        return None;
    }
    if let Some(s) = raw.to_str() {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            return None;
        }
        return Some(PathBuf::from(trimmed));
    }
    Some(PathBuf::from(raw))
}

/// The desktop data directory for the target platform.
///
/// Windows (M14b): `%LOCALAPPDATA%\Suramak` — deliberately **not** what
/// `ProjectDirs::data_dir()` returns there (`%APPDATA%` = Roaming, plus
/// `\suramak\Suramak\data`). Models are hundreds of megabytes and must not
/// roam with a domain profile, and the SQLite library must not sit in a
/// roamed/synced profile (PLAN §Packaging). One directory for everything the
/// app owns: `models\`, `audio\`, `recordings\`, `suramak.db`, `settings.toml`.
#[cfg(windows)]
fn platform_data_dir() -> Result<PathBuf, SuramakError> {
    if let Some(dir) = windows_data_dir(std::env::var_os("LOCALAPPDATA").as_deref()) {
        return Ok(dir);
    }
    // No `%LOCALAPPDATA%` (never in a normal interactive logon): `directories`'
    // *local* app-data root — still non-roaming, unlike `data_dir()`.
    Ok(project_dirs()?.data_local_dir().to_path_buf())
}

#[cfg(not(windows))]
fn platform_data_dir() -> Result<PathBuf, SuramakError> {
    Ok(project_dirs()?.data_dir().to_path_buf())
}

/// The Windows data-directory rule, as a pure function: `<LOCALAPPDATA>\Suramak`.
///
/// `None` when the variable is absent or empty — the caller then falls back to
/// `directories`' local root. Pure (the value is passed in, never read here) so
/// the rule — including non-ASCII and spaced user profiles — is unit-tested on
/// every host, not only on Windows.
#[cfg(any(windows, test))]
pub(crate) fn windows_data_dir(local_app_data: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    let root = local_app_data.filter(|value| !value.is_empty())?;
    Some(PathBuf::from(root).join("Suramak"))
}

/// Returns the models directory (`data_dir/models/`).
pub fn models_dir() -> Result<PathBuf, SuramakError> {
    Ok(data_dir()?.join("models"))
}

/// Returns the local SLM models directory (`data_dir/models/slm/`).
pub fn slm_models_dir() -> Result<PathBuf, SuramakError> {
    Ok(models_dir()?.join("slm"))
}

/// Returns the managed local SLM runtime directory (`data_dir/runtime/slm/`, M30.4).
///
/// Stores the optional, SHA-256-verified upstream `llama.cpp` sidecar binary and
/// its co-located shared libraries isolated from `suramak`/`suramak-cli`.
pub fn slm_runtime_dir() -> Result<PathBuf, SuramakError> {
    Ok(data_dir()?.join("runtime").join("slm"))
}

/// Returns the audio recordings directory (`data_dir/audio/`).
pub fn audio_dir() -> Result<PathBuf, SuramakError> {
    Ok(data_dir()?.join("audio"))
}

/// Returns the microphone-recordings directory (`data_dir/recordings/`).
///
/// This is where kept recordings land when `settings.storage.keep_audio` is on
/// (M3); with `keep_audio` off they go to the system temp dir and are deleted
/// after the transcript is saved.
pub fn recordings_dir() -> Result<PathBuf, SuramakError> {
    Ok(data_dir()?.join("recordings"))
}

/// Returns the path to the SQLite database file.
pub fn db_path() -> Result<PathBuf, SuramakError> {
    Ok(data_dir()?.join("suramak.db"))
}

/// Returns the path to the settings TOML file.
pub fn settings_path() -> Result<PathBuf, SuramakError> {
    Ok(data_dir()?.join("settings.toml"))
}

/// Returns the path to the desktop shared-queue IPC descriptor (`data_dir/ipc.json`, M21 #8).
pub fn ipc_path() -> Result<PathBuf, SuramakError> {
    Ok(data_dir()?.join("ipc.json"))
}

/// Creates all required directories, returning the data dir path.
pub fn ensure_dirs() -> Result<PathBuf, SuramakError> {
    let dir = data_dir()?;
    std::fs::create_dir_all(&dir)?;
    std::fs::create_dir_all(models_dir()?)?;
    std::fs::create_dir_all(audio_dir()?)?;
    Ok(dir)
}

/// Returns `true` if `path` appears to live inside a OneDrive-managed folder on Windows.
///
/// Detects `%OneDrive%`, `%OneDriveConsumer%`, and `%OneDriveCommercial%` root
/// prefixes as well as `OneDrive` (or `OneDrive - …`) path components
/// case-insensitively on Windows. Always returns `false` off Windows.
pub fn is_onedrive_managed(path: &std::path::Path) -> bool {
    #[cfg(windows)]
    {
        let roots = [
            std::env::var_os("OneDrive"),
            std::env::var_os("OneDriveConsumer"),
            std::env::var_os("OneDriveCommercial"),
        ];
        let root_refs: Vec<&std::ffi::OsStr> = roots.iter().flatten().map(AsRef::as_ref).collect();
        is_onedrive_managed_with_roots(path, &root_refs)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        false
    }
}

#[cfg(any(windows, test))]
pub(crate) fn is_onedrive_managed_with_roots(
    path: &std::path::Path,
    roots: &[&std::ffi::OsStr],
) -> bool {
    let path_segs = normalized_windows_segments(path);
    if path_segs.is_empty() {
        return false;
    }
    for root in roots {
        if root.is_empty() {
            continue;
        }
        let root_segs = normalized_windows_segments(std::path::Path::new(root));
        if !root_segs.is_empty() && path_segs.starts_with(&root_segs) {
            return true;
        }
    }
    path_segs
        .iter()
        .any(|seg| seg == "onedrive" || seg.starts_with("onedrive - "))
}

#[cfg(any(windows, test))]
fn normalized_windows_segments(path: &std::path::Path) -> Vec<String> {
    let raw = path.to_string_lossy();
    if raw.trim().is_empty() {
        return Vec::new();
    }
    let stripped = raw
        .strip_prefix(r"\\?\UNC\")
        .or_else(|| raw.strip_prefix(r"\\?\"))
        .unwrap_or(&raw);
    stripped
        .split(['\\', '/'])
        .filter(|seg| !seg.is_empty() && *seg != ".")
        .map(|seg| seg.to_lowercase())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// M14b: the Windows rule is `<LOCALAPPDATA>\Suramak` — one component, no
    /// `\data` tail (the shape `ProjectDirs` would have produced), and every
    /// derived path hangs off it.
    #[test]
    fn windows_data_dir_is_local_app_data_plus_suramak() {
        let local = std::ffi::OsStr::new(r"C:\Users\owner\AppData\Local");
        let dir = windows_data_dir(Some(local)).expect("a non-empty root resolves");
        assert_eq!(dir, PathBuf::from(local).join("Suramak"));
        assert!(
            !dir.ends_with("data"),
            "no `\\data` component — {dir:?} must be the app root itself"
        );
    }

    /// PLAN §Testing: non-ASCII user names, spaces, and paths over 260 chars
    /// (the manifest declares `longPathAware`; the rule must not truncate).
    #[test]
    fn windows_data_dir_keeps_non_ascii_spaces_and_long_paths() {
        let non_ascii = std::ffi::OsStr::new(r"C:\Users\Dzikrī\AppData\Local");
        assert_eq!(
            windows_data_dir(Some(non_ascii)),
            Some(PathBuf::from(non_ascii).join("Suramak"))
        );

        let spaced = std::ffi::OsStr::new(r"C:\Users\Dzikri A\AppData\Local");
        assert_eq!(
            windows_data_dir(Some(spaced)),
            Some(PathBuf::from(spaced).join("Suramak"))
        );

        let deep = format!(r"C:\Users\owner\{}\AppData\Local", "x".repeat(300));
        let dir = windows_data_dir(Some(std::ffi::OsStr::new(&deep))).expect("long path resolves");
        assert!(
            dir.to_string_lossy().len() > 260,
            "the rule must not truncate a long root: {dir:?}"
        );
        assert!(dir.ends_with("Suramak"));
    }

    /// An absent or empty `%LOCALAPPDATA%` is `None` — the caller falls back to
    /// `directories`' *local* root rather than inventing a path.
    #[test]
    fn windows_data_dir_refuses_an_absent_or_empty_root() {
        assert_eq!(windows_data_dir(None), None);
        assert_eq!(windows_data_dir(Some(std::ffi::OsStr::new(""))), None);
    }

    /// The real environment: on Windows every path the app uses sits under
    /// `%LOCALAPPDATA%\Suramak`, and none of them is a roaming (`%APPDATA%`)
    /// path. This is the test the CI `windows` job runs (`-p suramak-core`).
    #[cfg(windows)]
    #[test]
    fn the_resolved_paths_are_local_and_never_roaming() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let local = std::env::var_os("LOCALAPPDATA").expect("%LOCALAPPDATA% in a Windows logon");
        let data = data_dir().expect("data dir resolves");
        assert_eq!(data, PathBuf::from(&local).join("Suramak"));
        assert_eq!(models_dir().unwrap(), data.join("models"));
        assert_eq!(slm_models_dir().unwrap(), data.join("models").join("slm"));
        assert_eq!(audio_dir().unwrap(), data.join("audio"));
        assert_eq!(recordings_dir().unwrap(), data.join("recordings"));
        assert_eq!(db_path().unwrap(), data.join("suramak.db"));
        assert_eq!(settings_path().unwrap(), data.join("settings.toml"));
        assert_eq!(ipc_path().unwrap(), data.join("ipc.json"));
        let text = data.to_string_lossy();
        assert!(
            !text.contains("Roaming") && !text.contains(r"\suramak\Suramak"),
            "not the ProjectDirs roaming shape: {text}"
        );
    }

    #[test]
    fn suramak_data_dir_override_controls_data_and_db_paths() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        struct EnvGuard(Option<std::ffi::OsString>);
        impl Drop for EnvGuard {
            fn drop(&mut self) {
                match &self.0 {
                    Some(prev) => std::env::set_var("SURAMAK_DATA_DIR", prev),
                    None => std::env::remove_var("SURAMAK_DATA_DIR"),
                }
            }
        }
        let _guard = EnvGuard(std::env::var_os("SURAMAK_DATA_DIR"));

        let temp = tempfile::tempdir().expect("tempdir");
        std::env::set_var("SURAMAK_DATA_DIR", temp.path());
        assert_eq!(data_dir().unwrap(), temp.path());
        assert_eq!(db_path().unwrap(), temp.path().join("suramak.db"));
        assert_eq!(settings_path().unwrap(), temp.path().join("settings.toml"));
        assert_eq!(models_dir().unwrap(), temp.path().join("models"));

        // Empty or whitespace-only override falls back to platform default.
        assert_eq!(env_dir_override(None), None);
        assert_eq!(env_dir_override(Some(std::ffi::OsStr::new(""))), None);
        assert_eq!(env_dir_override(Some(std::ffi::OsStr::new("   "))), None);
    }

    #[test]
    fn onedrive_detection_matches_env_prefixes_and_components_case_insensitively() {
        let consumer = std::ffi::OsStr::new(r"C:\Users\Dzikrī\OneDrive");
        let commercial = std::ffi::OsStr::new(r"D:\SyncRoot\Corp");
        let roots = [consumer, commercial];

        assert!(is_onedrive_managed_with_roots(
            std::path::Path::new(r"c:\users\dzikrī\onedrive\Documents\Suramak\suramak.db"),
            &roots
        ));
        assert!(is_onedrive_managed_with_roots(
            std::path::Path::new(r"\\?\C:\Users\Dzikrī\OneDrive\Suramak"),
            &roots
        ));
        assert!(is_onedrive_managed_with_roots(
            std::path::Path::new(r"d:/syncroot/corp/Suramak/suramak.db"),
            &roots
        ));
        assert!(is_onedrive_managed_with_roots(
            std::path::Path::new(r"E:\Other\OneDrive\Suramak"),
            &[]
        ));
        assert!(is_onedrive_managed_with_roots(
            std::path::Path::new(r"C:\Users\owner\OneDrive - Contoso\Suramak"),
            &[]
        ));

        // Non-OneDrive paths and lookalike names must not false-positive.
        assert!(!is_onedrive_managed_with_roots(
            std::path::Path::new(r"C:\Users\Dzikrī\OneDriveBackup\Suramak"),
            &roots
        ));
        assert!(!is_onedrive_managed_with_roots(
            std::path::Path::new(r"C:\Users\Dzikrī\AppData\Local\Suramak\suramak.db"),
            &roots
        ));
        assert!(!is_onedrive_managed_with_roots(
            std::path::Path::new(""),
            &roots
        ));
    }

    #[cfg(windows)]
    #[test]
    fn is_onedrive_managed_checks_live_windows_env_and_local_app_data() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        struct OneDriveGuard(Option<std::ffi::OsString>);
        impl Drop for OneDriveGuard {
            fn drop(&mut self) {
                match &self.0 {
                    Some(prev) => std::env::set_var("OneDriveCommercial", prev),
                    None => std::env::remove_var("OneDriveCommercial"),
                }
            }
        }
        let _guard = OneDriveGuard(std::env::var_os("OneDriveCommercial"));
        std::env::set_var("OneDriveCommercial", r"D:\WorkSync\Acme");

        assert!(is_onedrive_managed(std::path::Path::new(
            r"d:\worksync\acme\Suramak\suramak.db"
        )));
        assert!(is_onedrive_managed(std::path::Path::new(
            r"C:\Users\owner\OneDrive\Suramak"
        )));
        assert!(!is_onedrive_managed(std::path::Path::new(
            r"C:\Users\owner\AppData\Local\Suramak\suramak.db"
        )));
    }
}
