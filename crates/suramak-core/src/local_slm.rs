//! M17.2–M17.3: Optional local SLM runtime (isolated subprocess) and offline
//! Polish backend.
//!
//! ## Architecture (M17a / M17b)
//!
//! Suramak already links `whisper-rs-sys` (`ggml` + `ggml-cpu`) statically with
//! `+crt-static` on Windows. Linking a second `llama.cpp` `ggml` build into the
//! same executable risks `LNK2005` duplicate-symbol collisions and ABI drift.
//! Running the local SLM in an isolated subprocess (`SURAMAK_SLM_BIN`, sibling
//! `suramak-slm`, or `llama-completion` / `llama-cli` on `PATH`):
//!
//! - Eliminates `ggml` symbol collisions and preserves `+crt-static` builds.
//! - Gives instant cancellation by killing the child process (`ChildGuard`).
//! - Guarantees 100% OS memory reclamation (1.8–2.7 GiB RSS) on `unload()` or
//!   process exit.
//! - Enforces **zero automatic fallback** to remote endpoints on any failure
//!   (missing model, corrupt GGUF, insufficient RAM, missing runtime binary, or
//!   cancellation).

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use crate::models::{slm_by_id, slm_file_state, slm_path, ModelFileState, SlmModelInfo};
use crate::polish::{
    build_segments_payload, parse_and_validate, AudioRequest, PolishBackend, PolishOutcome,
    TextCompletionBackend, AUDIO_UNSUPPORTED_NOTE, SYSTEM_PROMPT,
};
use crate::settings::PolishSettings;
use crate::transcript::Segment;
use crate::SuramakError;

/// Maximum segments per local polish chunk (keeps prefill bounded so cancel
/// stays responsive on CPU-only machines; see `docs/reports/M17a-slm-feasibility.md`).
pub const LOCAL_POLISH_CHUNK_SEGMENTS: usize = 8;

/// Poll interval while waiting on the local SLM child process.
const CANCEL_POLL_INTERVAL: Duration = Duration::from_millis(25);

/// GGUF magic header bytes (`"GGUF"`).
const GGUF_MAGIC: &[u8; 4] = b"GGUF";

/// Environment variable overriding the local SLM binary path.
pub const SLM_BIN_ENV: &str = "SURAMAK_SLM_BIN";

/// Canonical id used in Model Manager and CLI (`suramak-cli models download slm-runtime`).
pub const SLM_RUNTIME_ID: &str = "slm-runtime";

/// Pinned upstream `ggml-org/llama.cpp` release tag for the optional local SLM
/// sidecar runtime (M30.4, MIT license).
pub const SLM_RUNTIME_VERSION: &str = "b13710";

/// Archive format of a pinned [`SlmRuntimePackage`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlmRuntimeArchiveKind {
    Zip,
    TarGz,
}

/// A pinned upstream `llama.cpp` runtime sidecar archive for one target host (M30.4).
///
/// Downloaded on demand into [`crate::paths::slm_runtime_dir`] with exact byte-size
/// and SHA-256 verification before extraction. Keeps `suramak` / `suramak-cli`
/// `+crt-static` and `ggml`-isolated while eliminating the manual `llama-cli` hunt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlmRuntimePackage {
    /// Variant identifier (e.g. `"slm-runtime-win-vulkan"`, `"slm-runtime-macos-arm64"`).
    pub id: &'static str,
    pub display_name: &'static str,
    pub os: &'static str,
    pub arch: &'static str,
    /// Whether this package is the default choice for `(os, arch)`.
    pub is_default: bool,
    pub version: &'static str,
    pub license: &'static str,
    pub archive_name: &'static str,
    pub url: &'static str,
    pub size_bytes: u64,
    pub sha256: &'static str,
    pub archive_kind: SlmRuntimeArchiveKind,
    /// Executable filename expected after extraction (e.g. `llama-completion.exe`).
    pub binary_name: &'static str,
}

/// Pinned upstream `ggml-org/llama.cpp` `b13710` official release binaries (MIT).
///
/// Every byte size and SHA-256 digest was verified directly against the
/// `ggml-org/llama.cpp` `b13710` GitHub Release assets.
pub const SLM_RUNTIME_PACKAGES: &[SlmRuntimePackage] = &[
    SlmRuntimePackage {
        id: "slm-runtime-win-vulkan",
        display_name: "llama.cpp b13710 (Windows x64, Vulkan + CPU)",
        os: "windows",
        arch: "x86_64",
        is_default: true,
        version: SLM_RUNTIME_VERSION,
        license: "MIT",
        archive_name: "llama-b13710-bin-win-vulkan-x64.zip",
        url: "https://github.com/ggml-org/llama.cpp/releases/download/b13710/llama-b13710-bin-win-vulkan-x64.zip",
        size_bytes: 31_191_983,
        sha256: "0fc304dd213c509effb10065311497023d1e708f69e0a7aee3a666812d4fd0e4",
        archive_kind: SlmRuntimeArchiveKind::Zip,
        binary_name: "llama-completion.exe",
    },
    SlmRuntimePackage {
        id: "slm-runtime-win-cpu",
        display_name: "llama.cpp b13710 (Windows x64, CPU)",
        os: "windows",
        arch: "x86_64",
        is_default: false,
        version: SLM_RUNTIME_VERSION,
        license: "MIT",
        archive_name: "llama-b13710-bin-win-cpu-x64.zip",
        url: "https://github.com/ggml-org/llama.cpp/releases/download/b13710/llama-b13710-bin-win-cpu-x64.zip",
        size_bytes: 27_791_539,
        sha256: "bcb60afc6f5d6ef4bb534fc150429d91862a2d1596aa6a7994a03464664593b8",
        archive_kind: SlmRuntimeArchiveKind::Zip,
        binary_name: "llama-completion.exe",
    },
    SlmRuntimePackage {
        id: "slm-runtime-macos-arm64",
        display_name: "llama.cpp b13710 (macOS Apple Silicon, Metal)",
        os: "macos",
        arch: "aarch64",
        is_default: true,
        version: SLM_RUNTIME_VERSION,
        license: "MIT",
        archive_name: "llama-b13710-bin-macos-arm64.tar.gz",
        url: "https://github.com/ggml-org/llama.cpp/releases/download/b13710/llama-b13710-bin-macos-arm64.tar.gz",
        size_bytes: 17_924_224,
        sha256: "b7230e12bf630c17c6a152aed77c5c9f9e2e154203013c0e54d5c1be7febb55d",
        archive_kind: SlmRuntimeArchiveKind::TarGz,
        binary_name: "llama-completion",
    },
    SlmRuntimePackage {
        id: "slm-runtime-linux-cpu",
        display_name: "llama.cpp b13710 (Linux x64, CPU)",
        os: "linux",
        arch: "x86_64",
        is_default: true,
        version: SLM_RUNTIME_VERSION,
        license: "MIT",
        archive_name: "llama-b13710-bin-ubuntu-x64.tar.gz",
        url: "https://github.com/ggml-org/llama.cpp/releases/download/b13710/llama-b13710-bin-ubuntu-x64.tar.gz",
        size_bytes: 24_832_713,
        sha256: "6ba5cdcfdaba4168a839c376a87619314eaa0fa2722d8e2653572556d8387c1c",
        archive_kind: SlmRuntimeArchiveKind::TarGz,
        binary_name: "llama-completion",
    },
    SlmRuntimePackage {
        id: "slm-runtime-linux-vulkan",
        display_name: "llama.cpp b13710 (Linux x64, Vulkan)",
        os: "linux",
        arch: "x86_64",
        is_default: false,
        version: SLM_RUNTIME_VERSION,
        license: "MIT",
        archive_name: "llama-b13710-bin-ubuntu-vulkan-x64.tar.gz",
        url: "https://github.com/ggml-org/llama.cpp/releases/download/b13710/llama-b13710-bin-ubuntu-vulkan-x64.tar.gz",
        size_bytes: 29_525_853,
        sha256: "1dd42dd0b69bb98b264485ddcdd2b4c800de9323a975dc24252cf1055b9cc411",
        archive_kind: SlmRuntimeArchiveKind::TarGz,
        binary_name: "llama-completion",
    },
];

/// Returns the default pinned runtime package for `(os, arch)`.
pub fn runtime_package_for(os: &str, arch: &str) -> Option<&'static SlmRuntimePackage> {
    SLM_RUNTIME_PACKAGES
        .iter()
        .find(|p| p.os == os && p.arch == arch && p.is_default)
        .or_else(|| {
            SLM_RUNTIME_PACKAGES
                .iter()
                .find(|p| p.os == os && p.arch == arch)
        })
}

/// Returns the default pinned runtime package for the current desktop host.
pub fn current_host_runtime_package() -> Option<&'static SlmRuntimePackage> {
    runtime_package_for(std::env::consts::OS, std::env::consts::ARCH)
}

/// Resolves `"slm-runtime"` (current host default) or an explicit variant id.
pub fn runtime_package_by_id(id: &str) -> Option<&'static SlmRuntimePackage> {
    if id == SLM_RUNTIME_ID {
        return current_host_runtime_package();
    }
    SLM_RUNTIME_PACKAGES.iter().find(|p| p.id == id)
}

/// Candidate binary basenames checked in the managed runtime dir, next to the
/// current executable, and on `PATH`.
#[cfg(windows)]
const RUNTIME_BIN_NAMES: &[&str] = &["suramak-slm.exe", "llama-completion.exe", "llama-cli.exe"];

#[cfg(not(windows))]
const RUNTIME_BIN_NAMES: &[&str] = &["suramak-slm", "llama-completion", "llama-cli"];

/// Discovers the local SLM runtime executable on this host.
///
/// Search order:
/// 1. `SURAMAK_SLM_BIN` environment variable (if set and points to an existing file).
/// 2. Managed runtime directory (`<data_dir>/runtime/slm/`, M30.4).
/// 3. Sibling of the current executable (`suramak-slm`, `llama-completion`, `llama-cli`).
/// 4. `PATH` lookup for the same candidate names.
pub fn discover_runtime_binary() -> Option<PathBuf> {
    let env_bin = std::env::var_os(SLM_BIN_ENV);
    let managed_dir = crate::paths::slm_runtime_dir().ok();
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));
    let path_var = std::env::var_os("PATH");
    discover_runtime_binary_in(
        env_bin.as_deref(),
        managed_dir.as_deref(),
        exe_dir.as_deref(),
        path_var.as_deref(),
    )
}

/// Returns the installed managed runtime binary inside `managed_dir`, if present.
pub fn managed_runtime_binary(managed_dir: &Path) -> Option<PathBuf> {
    for name in RUNTIME_BIN_NAMES {
        let candidate = managed_dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    // Also tolerate a single nested release subdirectory (e.g. `llama-b13710/`).
    let entries = std::fs::read_dir(managed_dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            for name in RUNTIME_BIN_NAMES {
                let candidate = path.join(name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

fn discover_runtime_binary_in(
    env_bin: Option<&std::ffi::OsStr>,
    managed_dir: Option<&Path>,
    exe_dir: Option<&Path>,
    path_var: Option<&std::ffi::OsStr>,
) -> Option<PathBuf> {
    if let Some(raw) = env_bin.filter(|v| !v.is_empty()) {
        let candidate = PathBuf::from(raw);
        if candidate.is_file() {
            return Some(candidate);
        }
    }

    if let Some(dir) = managed_dir {
        if let Some(found) = managed_runtime_binary(dir) {
            return Some(found);
        }
    }

    if let Some(dir) = exe_dir {
        for name in RUNTIME_BIN_NAMES {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    if let Some(paths) = path_var {
        for dir in std::env::split_paths(paths) {
            for name in RUNTIME_BIN_NAMES {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }

    None
}

/// Downloads, SHA-256-verifies, and atomically installs a pinned local SLM
/// runtime sidecar package into `dest_dir` (typically [`crate::paths::slm_runtime_dir`]).
///
/// Returning `false` from `on_progress` cancels the download cleanly (leaving
/// `.part` for resume and never touching an existing installation).
pub fn install_slm_runtime_with_progress(
    pkg: &SlmRuntimePackage,
    dest_dir: &Path,
    on_progress: &mut dyn FnMut(u64, Option<u64>) -> bool,
) -> Result<PathBuf, SuramakError> {
    install_slm_runtime_from_url_with_progress(pkg, pkg.url, dest_dir, on_progress)
}

/// Same as [`install_slm_runtime_with_progress`] with an explicit URL (enables
/// hermetic local-server verification tests).
pub fn install_slm_runtime_from_url_with_progress(
    pkg: &SlmRuntimePackage,
    url: &str,
    dest_dir: &Path,
    on_progress: &mut dyn FnMut(u64, Option<u64>) -> bool,
) -> Result<PathBuf, SuramakError> {
    let parent = dest_dir.parent().unwrap_or(dest_dir);
    std::fs::create_dir_all(parent)?;

    // Archive + extracted binaries (~4× archive headroom to avoid partial fills).
    let headroom = pkg.size_bytes.saturating_mul(4);
    crate::download::check_space(parent, headroom)?;

    let archive_path = parent.join(format!(".{}.download", pkg.archive_name));
    if archive_path.is_file() {
        let _ = std::fs::remove_file(&archive_path);
    }

    let total = Some(pkg.size_bytes);
    crate::download::download_with_progress_checked(url, &archive_path, pkg.sha256, |done| {
        on_progress(done, total)
    })?;

    // Re-verify both exact byte length and SHA-256 on disk before extraction so
    // a corrupt or truncated archive can never touch `dest_dir`.
    if let Err(err) = crate::download::check_size(&archive_path, pkg.size_bytes)
        .and_then(|()| crate::download::verify_sha256(&archive_path, pkg.sha256))
    {
        let _ = std::fs::remove_file(&archive_path);
        return Err(err);
    }

    static STAGING_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = STAGING_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let staging = parent.join(format!(".slm-runtime-staging-{}-{seq}", std::process::id()));
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging)?;

    let extract_res = extract_runtime_archive(&archive_path, pkg.archive_kind, &staging);
    let _ = std::fs::remove_file(&archive_path);
    if let Err(err) = extract_res {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(err);
    }

    let staged_bin = staging.join(pkg.binary_name);
    if !staged_bin.is_file() {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(SuramakError::Zip(format!(
            "downloaded runtime archive '{}' is missing required binary '{}'",
            pkg.archive_name, pkg.binary_name
        )));
    }

    // Atomic directory swap (backup old dir on Windows/Unix so a failed rename
    // never loses a working install).
    let backup = parent.join(format!(".slm-runtime-old-{}-{seq}", std::process::id()));
    let _ = std::fs::remove_dir_all(&backup);
    let had_existing = dest_dir.exists();
    if had_existing {
        crate::fs_util::rename_with_retry(dest_dir, &backup)?;
    }
    if let Err(err) = crate::fs_util::rename_with_retry(&staging, dest_dir) {
        if had_existing {
            let _ = crate::fs_util::rename_with_retry(&backup, dest_dir);
        }
        let _ = std::fs::remove_dir_all(&staging);
        return Err(err.into());
    }
    if had_existing {
        let _ = std::fs::remove_dir_all(&backup);
    }

    Ok(dest_dir.join(pkg.binary_name))
}

/// Removes the managed local SLM runtime directory (and any leftover `.part`
/// archive next to it). Returns `true` if anything was deleted.
pub fn remove_slm_runtime(dest_dir: &Path) -> Result<bool, SuramakError> {
    let mut removed = false;
    if dest_dir.exists() {
        std::fs::remove_dir_all(dest_dir)?;
        removed = true;
    }
    if let Some(parent) = dest_dir.parent() {
        for pkg in SLM_RUNTIME_PACKAGES {
            let dl = parent.join(format!(".{}.download", pkg.archive_name));
            let part = crate::download::part_path(&dl);
            for path in [dl, part] {
                if path.is_file() {
                    let _ = std::fs::remove_file(&path);
                    removed = true;
                }
            }
        }
    }
    Ok(removed)
}

/// Validates a relative archive entry path (rejects absolute paths, drive
/// prefixes, and `..` traversal) and optionally strips a single leading
/// top-level release folder (e.g. `llama-b13710/`).
fn sanitize_archive_rel_path(
    raw: &Path,
    strip_prefix: Option<&str>,
) -> Result<Option<PathBuf>, SuramakError> {
    use std::path::Component;

    let mut clean = Vec::new();
    for component in raw.components() {
        match component {
            Component::Normal(part) => clean.push(part.to_os_string()),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(SuramakError::Zip(format!(
                    "unsafe path in runtime archive: {}",
                    raw.display()
                )));
            }
        }
    }
    if clean.is_empty() {
        return Ok(None);
    }
    if let Some(prefix) = strip_prefix {
        if clean.first().and_then(|s| s.to_str()) == Some(prefix) {
            clean.remove(0);
        }
    }
    if clean.is_empty() {
        return Ok(None);
    }
    let mut out = PathBuf::new();
    for part in clean {
        out.push(part);
    }
    Ok(Some(out))
}

/// Detects whether every entry in `paths` shares one single leading directory
/// component (like `llama-b13710/...` in upstream `.tar.gz` releases).
fn common_top_dir(paths: &[PathBuf]) -> Option<String> {
    use std::path::Component;
    let mut candidate: Option<String> = None;
    let mut saw_nested = false;
    for path in paths {
        let parts: Vec<String> = path
            .components()
            .filter_map(|c| match c {
                Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
                _ => None,
            })
            .collect();
        if parts.is_empty() {
            continue;
        }
        if parts.len() == 1 {
            // A root-level file (not a directory prefix) means archive is flat.
            if let Some(ref existing) = candidate {
                if existing != &parts[0] {
                    return None;
                }
            } else {
                candidate = Some(parts[0].clone());
            }
        } else {
            saw_nested = true;
            match &candidate {
                Some(existing) if existing == &parts[0] => {}
                None => candidate = Some(parts[0].clone()),
                _ => return None,
            }
        }
    }
    if saw_nested {
        candidate
    } else {
        None
    }
}

/// Extracts a verified `.zip` or `.tar.gz` runtime archive into `staging_dir`
/// with path-traversal protection and Unix executable/symlink preservation.
pub(crate) fn extract_runtime_archive(
    archive_path: &Path,
    kind: SlmRuntimeArchiveKind,
    staging_dir: &Path,
) -> Result<(), SuramakError> {
    match kind {
        SlmRuntimeArchiveKind::Zip => extract_runtime_zip(archive_path, staging_dir),
        SlmRuntimeArchiveKind::TarGz => extract_runtime_targz(archive_path, staging_dir),
    }
}

fn extract_runtime_zip(archive_path: &Path, staging_dir: &Path) -> Result<(), SuramakError> {
    let file = std::fs::File::open(archive_path)?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|err| SuramakError::Zip(format!("invalid runtime zip archive: {err}")))?;

    let mut raw_paths = Vec::with_capacity(archive.len());
    for i in 0..archive.len() {
        let entry = archive
            .by_index(i)
            .map_err(|err| SuramakError::Zip(err.to_string()))?;
        raw_paths.push(PathBuf::from(entry.name()));
    }
    let strip = common_top_dir(&raw_paths);

    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|err| SuramakError::Zip(err.to_string()))?;
        let Some(rel) = sanitize_archive_rel_path(Path::new(entry.name()), strip.as_deref())?
        else {
            continue;
        };
        let out_path = staging_dir.join(&rel);
        if entry.is_dir() {
            std::fs::create_dir_all(&out_path)?;
            continue;
        }
        if let Some(parent) = out_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut out = std::fs::File::create(&out_path)?;
        std::io::copy(&mut entry, &mut out)?;
        #[cfg(unix)]
        if let Some(mode) = entry.unix_mode() {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&out_path, std::fs::Permissions::from_mode(mode));
        }
    }
    Ok(())
}

fn extract_runtime_targz(archive_path: &Path, staging_dir: &Path) -> Result<(), SuramakError> {
    // First pass: collect entry paths to detect single top-level directory and
    // reject unsafe paths before writing a single byte.
    let raw_paths = {
        let file = std::fs::File::open(archive_path)?;
        let gz = flate2::read::GzDecoder::new(file);
        let mut tar = tar::Archive::new(gz);
        let mut paths = Vec::new();
        for entry in tar
            .entries()
            .map_err(|err| SuramakError::Zip(format!("invalid runtime tar.gz archive: {err}")))?
        {
            let entry = entry.map_err(|err| SuramakError::Zip(err.to_string()))?;
            let path = entry
                .path()
                .map_err(|err| SuramakError::Zip(err.to_string()))?
                .into_owned();
            // Reject traversal upfront.
            let _ = sanitize_archive_rel_path(&path, None)?;
            paths.push(path);
        }
        paths
    };
    let strip = common_top_dir(&raw_paths);

    let file = std::fs::File::open(archive_path)?;
    let gz = flate2::read::GzDecoder::new(file);
    let mut tar = tar::Archive::new(gz);
    for entry in tar
        .entries()
        .map_err(|err| SuramakError::Zip(format!("invalid runtime tar.gz archive: {err}")))?
    {
        let mut entry = entry.map_err(|err| SuramakError::Zip(err.to_string()))?;
        let raw_path = entry
            .path()
            .map_err(|err| SuramakError::Zip(err.to_string()))?
            .into_owned();
        let Some(rel) = sanitize_archive_rel_path(&raw_path, strip.as_deref())? else {
            continue;
        };
        let out_path = staging_dir.join(&rel);
        let entry_type = entry.header().entry_type();
        if entry_type.is_dir() {
            std::fs::create_dir_all(&out_path)?;
        } else if entry_type.is_file() {
            if let Some(parent) = out_path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let mut out = std::fs::File::create(&out_path)?;
            std::io::copy(&mut entry, &mut out)?;
            #[cfg(unix)]
            if let Ok(mode) = entry.header().mode() {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&out_path, std::fs::Permissions::from_mode(mode));
            }
        } else if entry_type.is_symlink() {
            if let Ok(Some(target)) = entry.link_name() {
                // Reject symlinks escaping `staging_dir`.
                let _ = sanitize_archive_rel_path(&target, None)?;
                #[cfg(unix)]
                {
                    if let Some(parent) = out_path.parent() {
                        std::fs::create_dir_all(parent)?;
                    }
                    let _ = std::fs::remove_file(&out_path);
                    std::os::unix::fs::symlink(&target, &out_path)?;
                }
            }
        }
    }
    Ok(())
}

/// Strips `<think>...</think>` reasoning blocks (case-insensitive) emitted by
/// reasoning-capable models such as Qwen3, returning trimmed output.
///
/// If a truncated `<think>` block has no closing `</think>`, everything from
/// `<think>` onward is dropped so raw reasoning text never leaks into transcripts
/// or notes.
pub fn strip_thinking_blocks(raw: &str) -> String {
    const OPEN: &str = "<think>";
    const CLOSE: &str = "</think>";

    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;

    loop {
        let lower = rest.to_ascii_lowercase();
        let Some(open_idx) = lower.find(OPEN) else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..open_idx]);
        let after_open = &rest[open_idx + OPEN.len()..];
        let after_open_lower = &lower[open_idx + OPEN.len()..];
        if let Some(close_idx) = after_open_lower.find(CLOSE) {
            rest = &after_open[close_idx + CLOSE.len()..];
        } else {
            // Unclosed thinking tag (e.g. token budget exhausted mid-thought).
            break;
        }
    }

    out.trim().to_string()
}

/// Cleans raw stdout from `llama-completion` / `llama-cli` subprocesses:
/// removes `<think>...</think>` blocks and strips trailing end-of-generation
/// markers (`[end of text]`, `<|im_end|>`, `<|eot_id|>`).
pub fn clean_slm_output(raw: &str) -> String {
    let mut cleaned = strip_thinking_blocks(raw);
    for suffix in ["[end of text]", "<|im_end|>", "<|eot_id|>"] {
        while let Some(stripped) = cleaned.strip_suffix(suffix) {
            cleaned = stripped.trim().to_string();
        }
    }
    cleaned
}

/// Verifies that the host has enough RAM to load `model` safely without paging.
pub fn check_ram_fit(model: &SlmModelInfo, host_ram_bytes: u64) -> Result<(), SuramakError> {
    if host_ram_bytes < model.min_ram_bytes {
        let needed_gb = model.min_ram_bytes as f64 / 1_000_000_000.0;
        let host_gb = host_ram_bytes as f64 / 1_000_000_000.0;
        return Err(SuramakError::Polish(format!(
            "out of memory for local model '{}': requires at least {needed_gb:.1} GB RAM \
             (host reports {host_gb:.1} GB) — choose a smaller model or switch backend",
            model.id
        )));
    }
    Ok(())
}

/// Physical thread budget for `llama.cpp` subprocesses.
///
/// M17a measured a `ggml_barrier` oversubscription cliff (0.60 tok/s at 4
/// threads on 2 physical cores), so we use physical cores rather than
/// hyperthreaded logical count when estimating threads.
pub fn recommended_threads() -> usize {
    crate::cpu::recommended_inference_threads()
}

fn write_private_temp_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(path)?;
    file.write_all(bytes)
}

/// Removes orphaned `suramak-slm-sys-*.txt` / `suramak-slm-usr-*.txt` prompt files
/// left behind by a hard-killed process.
pub fn sweep_orphaned_slm_prompts(dir: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut removed = 0usize;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if (name.starts_with("suramak-slm-sys-") || name.starts_with("suramak-slm-usr-"))
            && name.ends_with(".txt")
            && std::fs::remove_file(entry.path()).is_ok()
        {
            removed += 1;
        }
    }
    removed
}

/// Parameters for one local SLM completion invocation.
#[derive(Debug, Clone)]
pub struct SlmInvocation<'a> {
    pub model_path: &'a Path,
    pub context_tokens: u32,
    pub max_tokens: u32,
    pub threads: usize,
    pub system: &'a str,
    pub user: &'a str,
}

/// Seam for running a local SLM invocation (real subprocess in production,
/// deterministic fake in unit tests).
pub trait SlmProcessExecutor: Send + Sync {
    fn execute(
        &self,
        invocation: &SlmInvocation<'_>,
        cancel: &dyn Fn() -> bool,
    ) -> Result<String, SuramakError>;
}

/// RAII child guard: ensures the spawned SLM subprocess is always killed and
/// reaped on cancel, error, or drop so 100% of its RSS is returned to the OS.
struct ChildGuard {
    child: Option<Child>,
}

impl ChildGuard {
    fn new(child: Child) -> Self {
        Self { child: Some(child) }
    }

    fn try_wait(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
        match self.child.as_mut() {
            Some(child) => child.try_wait(),
            None => Ok(None),
        }
    }

    fn kill_and_reap(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    fn disarm(&mut self) {
        self.child = None;
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        self.kill_and_reap();
    }
}

/// Executes completions via an isolated `llama-completion` / `llama-cli` /
/// `suramak-slm` subprocess.
#[derive(Debug, Default)]
pub struct SubprocessSlmExecutor {
    binary: Option<PathBuf>,
}

impl SubprocessSlmExecutor {
    pub fn new() -> Self {
        Self { binary: None }
    }

    pub fn with_binary(binary: PathBuf) -> Self {
        Self {
            binary: Some(binary),
        }
    }

    fn resolve_binary(&self) -> Result<PathBuf, SuramakError> {
        if let Some(path) = &self.binary {
            if path.is_file() {
                return Ok(path.clone());
            }
            return Err(SuramakError::Polish(format!(
                "configured local SLM binary does not exist: {}",
                path.display()
            )));
        }
        discover_runtime_binary().ok_or_else(|| {
            SuramakError::Polish(
                "local SLM runtime binary not found — set SURAMAK_SLM_BIN or place \
                 suramak-slm / llama-completion / llama-cli next to suramak (no remote fallback)"
                    .to_string(),
            )
        })
    }
}

impl SlmProcessExecutor for SubprocessSlmExecutor {
    fn execute(
        &self,
        invocation: &SlmInvocation<'_>,
        cancel: &dyn Fn() -> bool,
    ) -> Result<String, SuramakError> {
        if cancel() {
            return Err(SuramakError::Cancelled);
        }
        let bin = self.resolve_binary()?;

        // Write system & user prompts to RAII-cleaned temp UTF-8 files so long
        // meeting transcripts never hit Windows's 32 KB CreateProcessW argv limit
        // and JSON quotes never risk OS/CRT argv-parsing surprises.
        struct TempPromptFile(PathBuf);
        impl Drop for TempPromptFile {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
            }
        }
        static PROMPT_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = PROMPT_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let pid = std::process::id();
        let sys_path = std::env::temp_dir().join(format!("suramak-slm-sys-{pid}-{seq}.txt"));
        let usr_path = std::env::temp_dir().join(format!("suramak-slm-usr-{pid}-{seq}.txt"));
        write_private_temp_file(&sys_path, invocation.system.as_bytes()).map_err(|err| {
            SuramakError::Polish(format!("failed to write SLM system prompt file: {err}"))
        })?;
        let _sys_guard = TempPromptFile(sys_path.clone());
        write_private_temp_file(&usr_path, invocation.user.as_bytes()).map_err(|err| {
            SuramakError::Polish(format!("failed to write SLM prompt file: {err}"))
        })?;
        let _usr_guard = TempPromptFile(usr_path.clone());

        let mut cmd = Command::new(&bin);
        cmd.arg("--model")
            .arg(invocation.model_path)
            .arg("--threads")
            .arg(invocation.threads.max(1).to_string())
            .arg("--ctx-size")
            .arg(invocation.context_tokens.to_string())
            .arg("--n-predict")
            .arg(invocation.max_tokens.to_string())
            .arg("--temp")
            .arg("0")
            .arg("--no-display-prompt")
            .arg("--single-turn")
            .arg("--system-prompt-file")
            .arg(&sys_path)
            .arg("--file")
            .arg(&usr_path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // CREATE_NO_WINDOW prevents flashing a console window from the GUI app.
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd.spawn().map_err(|err| {
            SuramakError::Polish(format!(
                "failed to start local SLM runtime '{}': {err}",
                bin.display()
            ))
        })?;

        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();

        const MAX_SLM_PIPE_BYTES: u64 = 16 * 1024 * 1024;
        const SLM_WALL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(300);

        let stdout_reader = std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(pipe) = stdout_pipe {
                let _ = pipe.take(MAX_SLM_PIPE_BYTES).read_to_end(&mut buf);
            }
            buf
        });
        let stderr_reader = std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(pipe) = stderr_pipe {
                let _ = pipe.take(MAX_SLM_PIPE_BYTES).read_to_end(&mut buf);
            }
            buf
        });

        let started_at = std::time::Instant::now();
        let mut guard = ChildGuard::new(child);
        let status = loop {
            if cancel() {
                guard.kill_and_reap();
                let _ = stdout_reader.join();
                let _ = stderr_reader.join();
                return Err(SuramakError::Cancelled);
            }
            if started_at.elapsed() >= SLM_WALL_TIMEOUT {
                guard.kill_and_reap();
                let _ = stdout_reader.join();
                let _ = stderr_reader.join();
                return Err(SuramakError::Polish(
                    "local SLM timed out after 300s — try a smaller model or shorter transcript"
                        .to_string(),
                ));
            }
            match guard.try_wait() {
                Ok(Some(status)) => {
                    guard.disarm();
                    break status;
                }
                Ok(None) => std::thread::sleep(CANCEL_POLL_INTERVAL),
                Err(err) => {
                    guard.kill_and_reap();
                    let _ = stdout_reader.join();
                    let _ = stderr_reader.join();
                    return Err(SuramakError::Polish(format!(
                        "failed while waiting on local SLM process: {err}"
                    )));
                }
            }
        };

        let stdout_bytes = stdout_reader.join().unwrap_or_default();
        let stderr_bytes = stderr_reader.join().unwrap_or_default();
        let stdout = String::from_utf8_lossy(&stdout_bytes).into_owned();
        let stderr = String::from_utf8_lossy(&stderr_bytes).into_owned();

        if !status.success() {
            let stderr_lower = stderr.to_ascii_lowercase();
            if stderr_lower.contains("out of memory")
                || stderr_lower.contains("failed to allocate")
                || stderr_lower.contains("bad_alloc")
            {
                return Err(SuramakError::Polish(format!(
                    "local SLM ran out of memory: {}",
                    stderr.trim()
                )));
            }
            let detail = stderr.trim();
            let reason = if detail.is_empty() {
                format!("local SLM process exited with {status}")
            } else {
                format!("local SLM process exited with {status}: {detail}")
            };
            return Err(SuramakError::Polish(reason));
        }

        Ok(clean_slm_output(&stdout))
    }
}

#[derive(Debug, Clone)]
struct LoadedSlm {
    info: &'static SlmModelInfo,
    path: PathBuf,
}

/// Bounded local SLM runtime holding at most one loaded model specification at
/// a time.
///
/// Calling [`LocalSlmRuntime::unload`] clears the active model immediately;
/// each inference executes inside an isolated subprocess that exits (or is
/// killed on cancel), guaranteeing zero lingering RSS.
pub struct LocalSlmRuntime {
    loaded: RwLock<Option<LoadedSlm>>,
    executor: Arc<dyn SlmProcessExecutor>,
}

impl LocalSlmRuntime {
    /// Creates a new unloaded runtime backed by [`SubprocessSlmExecutor`].
    pub fn new() -> Self {
        Self {
            loaded: RwLock::new(None),
            executor: Arc::new(SubprocessSlmExecutor::new()),
        }
    }

    /// Creates a new unloaded runtime backed by a custom [`SlmProcessExecutor`]
    /// (for tests or alternative runtime bridges).
    pub fn with_executor(executor: Arc<dyn SlmProcessExecutor>) -> Self {
        Self {
            loaded: RwLock::new(None),
            executor,
        }
    }

    /// Validates RAM fit, disk integrity, and GGUF header for `model_id`, then
    /// marks it loaded (replacing any previously loaded model).
    pub fn load(
        &self,
        model_id: &str,
        models_dir: &Path,
        host_ram_bytes: u64,
    ) -> Result<&'static SlmModelInfo, SuramakError> {
        let info = slm_by_id(model_id).ok_or_else(|| {
            SuramakError::ModelNotFound(format!("unknown local SLM model '{model_id}'"))
        })?;
        check_ram_fit(info, host_ram_bytes)?;

        let path = slm_path(models_dir, info);
        match slm_file_state(models_dir, info) {
            ModelFileState::Verified => {}
            ModelFileState::Absent => {
                return Err(SuramakError::Polish(format!(
                    "local model '{}' is not downloaded ({}) — download it in Model Manager \
                     (no automatic fallback to remote endpoint)",
                    info.id,
                    path.display()
                )));
            }
            ModelFileState::Partial => {
                return Err(SuramakError::Polish(format!(
                    "local model '{}' download is incomplete (.part present) — finish or \
                     re-download it in Model Manager",
                    info.id
                )));
            }
            ModelFileState::WrongSize => {
                return Err(SuramakError::Polish(format!(
                    "local model '{}' is corrupt or truncated (size mismatch at {}) — \
                     re-download it in Model Manager",
                    info.id,
                    path.display()
                )));
            }
        }

        verify_gguf_header(&path, info.id)?;

        let mut guard = self
            .loaded
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = Some(LoadedSlm { info, path });
        Ok(info)
    }

    /// Unloads the active local SLM model (if any).
    pub fn unload(&self) {
        let mut guard = self
            .loaded
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = None;
    }

    /// Returns the id of the currently loaded model, if any.
    pub fn loaded_model_id(&self) -> Option<&'static str> {
        self.loaded
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
            .map(|loaded| loaded.info.id)
    }

    /// Returns the manifest entry of the currently loaded model, if any.
    pub fn loaded_model(&self) -> Option<&'static SlmModelInfo> {
        self.loaded
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
            .map(|loaded| loaded.info)
    }

    /// Whether a local SLM model is currently loaded.
    pub fn is_loaded(&self) -> bool {
        self.loaded_model().is_some()
    }
}

impl Default for LocalSlmRuntime {
    fn default() -> Self {
        Self::new()
    }
}

impl TextCompletionBackend for LocalSlmRuntime {
    fn model_id(&self) -> &str {
        self.loaded_model_id().unwrap_or("unloaded")
    }

    fn context_tokens(&self) -> u32 {
        self.loaded_model()
            .map(|m| m.context_tokens)
            .unwrap_or(4096)
    }

    fn complete(
        &self,
        system: &str,
        user: &str,
        max_tokens: u32,
        cancel: &dyn Fn() -> bool,
    ) -> Result<String, SuramakError> {
        if cancel() {
            return Err(SuramakError::Cancelled);
        }
        let loaded = self
            .loaded
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .ok_or_else(|| {
                SuramakError::Polish(
                    "no local SLM model is loaded — load a downloaded model first \
                     (no automatic fallback to remote endpoint)"
                        .to_string(),
                )
            })?;

        let invocation = SlmInvocation {
            model_path: &loaded.path,
            context_tokens: loaded.info.context_tokens,
            max_tokens,
            threads: recommended_threads(),
            system,
            user,
        };
        let raw = self.executor.execute(&invocation, cancel)?;
        if cancel() {
            return Err(SuramakError::Cancelled);
        }
        Ok(strip_thinking_blocks(&raw))
    }
}

/// Verifies the 4-byte `"GGUF"` magic header at byte 0 of `path`.
fn verify_gguf_header(path: &Path, model_id: &str) -> Result<(), SuramakError> {
    let mut file = std::fs::File::open(path).map_err(|err| {
        SuramakError::Polish(format!(
            "cannot open local model '{model_id}' at {}: {err}",
            path.display()
        ))
    })?;
    let mut magic = [0u8; 4];
    file.read_exact(&mut magic).map_err(|err| {
        SuramakError::Polish(format!(
            "local model '{model_id}' is unreadable or truncated: {err}"
        ))
    })?;
    if &magic != GGUF_MAGIC {
        return Err(SuramakError::Polish(format!(
            "local model '{model_id}' is corrupt (invalid GGUF header) — re-download it in Model Manager"
        )));
    }
    Ok(())
}

/// Offline [`PolishBackend`] running chunked refinement over any local
/// [`TextCompletionBackend`] (typically [`LocalSlmRuntime`]).
pub struct LocalPolishBackend<'a> {
    backend: &'a dyn TextCompletionBackend,
}

impl<'a> LocalPolishBackend<'a> {
    pub fn new(backend: &'a dyn TextCompletionBackend) -> Self {
        Self { backend }
    }

    /// Runs chunked local refinement with cooperative cancellation and returns
    /// both the validated segments and any M17.3 fidelity warnings (dropped
    /// numbers or flipped English/Indonesian negations).
    pub fn polish_cancellable(
        &self,
        segments: &[Segment],
        _cfg: &PolishSettings,
        cancel: &dyn Fn() -> bool,
    ) -> Result<PolishOutcome, SuramakError> {
        if cancel() {
            return Err(SuramakError::Cancelled);
        }
        if segments.is_empty() {
            return Ok(PolishOutcome::plain(Vec::new()));
        }

        let mut polished = Vec::with_capacity(segments.len());
        for chunk in segments.chunks(LOCAL_POLISH_CHUNK_SEGMENTS) {
            if cancel() {
                return Err(SuramakError::Cancelled);
            }
            let user = build_segments_payload(chunk)?;
            let char_budget: usize = chunk.iter().map(|s| s.text.chars().count()).sum();
            let max_tokens = (char_budget / 2).clamp(256, 2048) as u32;
            let raw = self
                .backend
                .complete(SYSTEM_PROMPT, &user, max_tokens, cancel)?;
            let cleaned = strip_thinking_blocks(&raw);
            let validated = parse_and_validate(&cleaned, chunk)?;
            polished.extend(validated);
        }

        let notes = check_refinement_warnings(segments, &polished);
        Ok(PolishOutcome {
            segments: polished,
            notes,
        })
    }
}

impl PolishBackend for LocalPolishBackend<'_> {
    fn polish(
        &self,
        segments: &[Segment],
        cfg: &PolishSettings,
    ) -> Result<Vec<Segment>, SuramakError> {
        Ok(self.polish_cancellable(segments, cfg, &|| false)?.segments)
    }

    fn polish_with_audio(
        &self,
        segments: &[Segment],
        cfg: &PolishSettings,
        audio: AudioRequest,
    ) -> Result<PolishOutcome, SuramakError> {
        let mut notes = match audio {
            AudioRequest::Off => Vec::new(),
            AudioRequest::Unavailable { note } => vec![note],
            AudioRequest::Recording(_) => vec![AUDIO_UNSUPPORTED_NOTE.to_string()],
        };
        let outcome = self.polish_cancellable(segments, cfg, &|| false)?;
        notes.extend(outcome.notes);
        Ok(PolishOutcome {
            segments: outcome.segments,
            notes,
        })
    }
}

/// English and Indonesian negation tokens checked for accidental meaning flips
/// during local refinement (M17.3).
const NEGATION_WORDS: &[&str] = &[
    // English
    "not",
    "no",
    "never",
    "none",
    "nothing",
    "neither",
    "nor",
    "don't",
    "doesn't",
    "didn't",
    "won't",
    "wouldn't",
    "can't",
    "cannot",
    "couldn't",
    "shouldn't",
    "isn't",
    "aren't",
    "wasn't",
    "weren't",
    "haven't",
    "hasn't",
    "hadn't",
    // Indonesian
    "tidak",
    "tak",
    "bukan",
    "jangan",
    "belum",
    "tiada",
    "tanpa",
    "enggak",
    "nggak",
    "ga",
    "gak",
];

/// Inspects refined segments against their originals and returns human-readable
/// warnings whenever a number/digit sequence was dropped or English/Indonesian
/// negation polarity changed.
pub fn check_refinement_warnings(original: &[Segment], polished: &[Segment]) -> Vec<String> {
    let mut warnings = Vec::new();
    for (orig, pol) in original.iter().zip(polished.iter()) {
        let orig_nums = count_number_tokens(&orig.text);
        let pol_nums = count_number_tokens(&pol.text);
        let dropped: Vec<String> = orig_nums
            .iter()
            .filter(|(num, orig_count)| pol_nums.get(*num).copied().unwrap_or(0) < **orig_count)
            .map(|(num, _)| num.clone())
            .collect();
        if !dropped.is_empty() {
            warnings.push(format!(
                "segment {}: number(s) changed or dropped during refinement ({}) — review carefully",
                orig.idx,
                dropped.join(", ")
            ));
        }

        let orig_neg = count_negations(&orig.text);
        let pol_neg = count_negations(&pol.text);
        if orig_neg != pol_neg {
            warnings.push(format!(
                "segment {}: negation wording changed ({orig_neg} → {pol_neg}) — check that meaning was not flipped",
                orig.idx
            ));
        }
    }
    warnings
}

/// Extracts ASCII numeric tokens (digits with optional internal `.` or `,`
/// separators, e.g. `42`, `3.14`, `10,000`) and counts occurrences.
fn count_number_tokens(text: &str) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i].is_ascii_digit() {
            let start = i;
            i += 1;
            while i < chars.len() {
                if chars[i].is_ascii_digit()
                    || ((chars[i] == '.' || chars[i] == ',')
                        && i + 1 < chars.len()
                        && chars[i + 1].is_ascii_digit())
                {
                    i += 1;
                } else {
                    break;
                }
            }
            let token: String = chars[start..i].iter().collect();
            *counts.entry(token).or_insert(0) += 1;
        } else {
            i += 1;
        }
    }
    counts
}

/// Counts English and Indonesian negation words at word boundaries
/// (case-insensitive, preserving internal apostrophes like `can't`).
fn count_negations(text: &str) -> usize {
    let mut count = 0usize;
    let normalized = text.replace('\u{2019}', "'");
    let mut current = String::new();
    let flush = |word: &mut String, count: &mut usize| {
        if !word.is_empty() {
            let lower = word.to_ascii_lowercase();
            let trimmed = lower.trim_matches('\'');
            if NEGATION_WORDS.contains(&trimmed) {
                *count += 1;
            }
            word.clear();
        }
    };
    for ch in normalized.chars() {
        if ch.is_alphanumeric() || ch == '\'' {
            current.push(ch);
        } else {
            flush(&mut current, &mut count);
        }
    }
    flush(&mut current, &mut count);
    count
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::slm_by_id;
    use crate::settings::PolishBackendKind;
    use std::io::Write;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    fn temp_slm_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("suramak-local-slm-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Creates a sparse file of exact pinned `size_bytes` with a valid GGUF header.
    fn write_valid_sparse_gguf(dir: &Path, model: &SlmModelInfo) -> PathBuf {
        let path = slm_path(dir, model);
        let mut file = std::fs::File::create(&path).unwrap();
        file.write_all(GGUF_MAGIC).unwrap();
        file.set_len(model.size_bytes).unwrap();
        path
    }

    fn seg(idx: u32, text: &str) -> Segment {
        Segment {
            idx,
            start_ms: i64::from(idx) * 1_000,
            end_ms: i64::from(idx) * 1_000 + 900,
            text: text.to_string(),
        }
    }

    type ExecFn = Box<
        dyn Fn(&SlmInvocation<'_>, &dyn Fn() -> bool) -> Result<String, SuramakError> + Send + Sync,
    >;

    struct FakeExecutor {
        calls: AtomicUsize,
        handler: ExecFn,
    }

    impl FakeExecutor {
        fn new<F>(f: F) -> Arc<Self>
        where
            F: Fn(&SlmInvocation<'_>, &dyn Fn() -> bool) -> Result<String, SuramakError>
                + Send
                + Sync
                + 'static,
        {
            Arc::new(Self {
                calls: AtomicUsize::new(0),
                handler: Box::new(f),
            })
        }
    }

    impl SlmProcessExecutor for FakeExecutor {
        fn execute(
            &self,
            invocation: &SlmInvocation<'_>,
            cancel: &dyn Fn() -> bool,
        ) -> Result<String, SuramakError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            (self.handler)(invocation, cancel)
        }
    }

    #[test]
    fn clean_slm_output_strips_thinking_and_end_of_text_markers() {
        assert_eq!(
            clean_slm_output("<think>plan</think>{\"ok\":true} [end of text]\n"),
            "{\"ok\":true}"
        );
        assert_eq!(clean_slm_output("{\"ok\":true}<|im_end|>"), "{\"ok\":true}");
    }

    #[test]
    fn strip_thinking_blocks_handles_closed_multiple_case_and_unclosed() {
        assert_eq!(
            strip_thinking_blocks("<think>step 1\nstep 2</think>\n{\"ok\":true}"),
            "{\"ok\":true}"
        );
        assert_eq!(
            strip_thinking_blocks("<THINK>a</THINK>hello <think>b</think> world"),
            "hello  world"
        );
        assert_eq!(
            strip_thinking_blocks("prefix <think>cut off mid-thought"),
            "prefix"
        );
        assert_eq!(strip_thinking_blocks("plain answer"), "plain answer");
    }

    #[test]
    fn check_ram_fit_refuses_insufficient_memory_and_allows_sufficient_host() {
        let small = slm_by_id("qwen2.5-1.5b-q4").unwrap();
        let err = check_ram_fit(small, 2_000_000_000).unwrap_err();
        assert!(
            err.to_string().contains("out of memory"),
            "expected OOM message: {err}"
        );
        assert!(check_ram_fit(small, small.min_ram_bytes).is_ok());
        assert!(check_ram_fit(small, 16_000_000_000).is_ok());
    }

    #[test]
    fn runtime_load_refuses_missing_partial_wrong_size_corrupt_header_and_oom() {
        let dir = temp_slm_dir("errors");
        let model = slm_by_id("qwen2.5-1.5b-q4").unwrap();
        let runtime = LocalSlmRuntime::with_executor(FakeExecutor::new(|_, _| Ok("ok".into())));

        // Unknown id
        assert!(matches!(
            runtime.load("does-not-exist", &dir, 16_000_000_000),
            Err(SuramakError::ModelNotFound(_))
        ));

        // OOM before disk checks
        let oom = runtime
            .load(model.id, &dir, 1_000_000_000)
            .unwrap_err()
            .to_string();
        assert!(oom.contains("out of memory"), "{oom}");

        // Missing file
        let missing = runtime
            .load(model.id, &dir, 16_000_000_000)
            .unwrap_err()
            .to_string();
        assert!(missing.contains("not downloaded"), "{missing}");
        assert!(missing.contains("no automatic fallback"), "{missing}");

        // Partial .part file
        let dest = slm_path(&dir, model);
        let part = crate::download::part_path(&dest);
        std::fs::write(&part, b"half").unwrap();
        let partial = runtime
            .load(model.id, &dir, 16_000_000_000)
            .unwrap_err()
            .to_string();
        assert!(partial.contains("incomplete"), "{partial}");
        std::fs::remove_file(&part).unwrap();

        // Wrong size
        std::fs::write(&dest, b"GGUF-short").unwrap();
        let truncated = runtime
            .load(model.id, &dir, 16_000_000_000)
            .unwrap_err()
            .to_string();
        assert!(truncated.contains("size mismatch"), "{truncated}");

        // Exact size but bad GGUF magic
        let mut bad = std::fs::File::create(&dest).unwrap();
        bad.write_all(b"NOPE").unwrap();
        bad.set_len(model.size_bytes).unwrap();
        drop(bad);
        let bad_magic = runtime
            .load(model.id, &dir, 16_000_000_000)
            .unwrap_err()
            .to_string();
        assert!(bad_magic.contains("invalid GGUF header"), "{bad_magic}");
        assert!(!runtime.is_loaded());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn runtime_load_unload_and_cancel_mid_generation_work_with_zero_remote_fallback() {
        let dir = temp_slm_dir("lifecycle");
        let model = slm_by_id("qwen3-1.7b-q4").unwrap();
        write_valid_sparse_gguf(&dir, model);

        let cancel_flag = Arc::new(AtomicBool::new(false));
        let exec_cancel = Arc::clone(&cancel_flag);
        let exec = FakeExecutor::new(move |_inv, cancel| {
            if cancel() {
                return Err(SuramakError::Cancelled);
            }
            if exec_cancel.load(Ordering::SeqCst) {
                return Err(SuramakError::Cancelled);
            }
            Ok("<think>internal reasoning</think>hello local".to_string())
        });
        let runtime =
            LocalSlmRuntime::with_executor(Arc::clone(&exec) as Arc<dyn SlmProcessExecutor>);

        // Unloaded runtime refuses without touching any remote endpoint.
        let unloaded_err = runtime
            .complete("sys", "usr", 128, &|| false)
            .unwrap_err()
            .to_string();
        assert!(unloaded_err.contains("no local SLM model is loaded"));
        assert_eq!(exec.calls.load(Ordering::SeqCst), 0);

        // Load and run completion (thinking block stripped).
        let loaded = runtime.load(model.id, &dir, 16_000_000_000).unwrap();
        assert_eq!(loaded.id, model.id);
        assert!(runtime.is_loaded());
        assert_eq!(runtime.loaded_model_id(), Some(model.id));
        let out = runtime.complete("sys", "usr", 128, &|| false).unwrap();
        assert_eq!(out, "hello local");

        // Cancel mid-generation returns SuramakError::Cancelled.
        cancel_flag.store(true, Ordering::SeqCst);
        let err = runtime.complete("sys", "usr", 128, &|| false).unwrap_err();
        assert!(matches!(err, SuramakError::Cancelled), "{err:?}");

        // Cancel before invocation skips executor completely.
        let before = exec.calls.load(Ordering::SeqCst);
        let err = runtime.complete("sys", "usr", 128, &|| true).unwrap_err();
        assert!(matches!(err, SuramakError::Cancelled));
        assert_eq!(exec.calls.load(Ordering::SeqCst), before);

        // Unload clears state and subsequent call refuses cleanly.
        runtime.unload();
        assert!(!runtime.is_loaded());
        assert_eq!(runtime.loaded_model_id(), None);
        assert!(runtime.complete("sys", "usr", 128, &|| false).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn local_polish_chunks_at_eight_strips_think_and_reports_fidelity_warnings() {
        let dir = temp_slm_dir("polish");
        let model = slm_by_id("qwen2.5-1.5b-q4").unwrap();
        write_valid_sparse_gguf(&dir, model);

        let exec = FakeExecutor::new(|inv, _| {
            let input: serde_json::Value = serde_json::from_str(inv.user).unwrap();
            let segs = input["segments"].as_array().unwrap();
            assert!(segs.len() <= LOCAL_POLISH_CHUNK_SEGMENTS);
            let out: Vec<serde_json::Value> = segs
                .iter()
                .map(|s| {
                    let id = s["id"].as_u64().unwrap();
                    let text = s["text"].as_str().unwrap();
                    let modified = if id == 0 {
                        // Drop number `42` and flip negation `can't` -> `can`
                        "We can ship tomorrow.".to_string()
                    } else if id == 1 {
                        // Flip Indonesian negation `tidak`
                        "Kami setuju dengan jadwal itu.".to_string()
                    } else {
                        text.to_string()
                    };
                    serde_json::json!({ "id": id, "text": modified })
                })
                .collect();
            Ok(format!(
                "<think>checking</think>{}",
                serde_json::json!({ "segments": out })
            ))
        });
        let runtime =
            LocalSlmRuntime::with_executor(Arc::clone(&exec) as Arc<dyn SlmProcessExecutor>);
        runtime.load(model.id, &dir, 16_000_000_000).unwrap();

        // 10 segments -> 2 chunks (8 + 2).
        let mut segments = vec![
            seg(0, "We can't ship 42 units tomorrow."),
            seg(1, "Kami tidak setuju dengan jadwal itu."),
        ];
        for idx in 2..10 {
            segments.push(seg(idx, &format!("Segment {idx} stays intact.")));
        }

        let cfg = PolishSettings {
            backend: PolishBackendKind::LocalSlm,
            local_model_id: Some(model.id.to_string()),
            ..PolishSettings::default()
        };
        let backend = LocalPolishBackend::new(&runtime);
        let outcome = backend
            .polish_with_audio(&segments, &cfg, AudioRequest::Recording(dir.join("a.wav")))
            .unwrap();

        assert_eq!(
            exec.calls.load(Ordering::SeqCst),
            2,
            "10 segments = 2 chunks"
        );
        assert_eq!(outcome.segments.len(), 10);
        assert!(
            outcome.notes.iter().any(|n| n == AUDIO_UNSUPPORTED_NOTE),
            "audio request degrades with note: {:?}",
            outcome.notes
        );
        assert!(
            outcome
                .notes
                .iter()
                .any(|n| n.contains("segment 0") && n.contains("42")),
            "must flag dropped number 42: {:?}",
            outcome.notes
        );
        assert!(
            outcome
                .notes
                .iter()
                .any(|n| n.contains("segment 0") && n.contains("negation")),
            "must flag flipped EN negation: {:?}",
            outcome.notes
        );
        assert!(
            outcome
                .notes
                .iter()
                .any(|n| n.contains("segment 1") && n.contains("negation")),
            "must flag flipped ID negation: {:?}",
            outcome.notes
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn remote_backend_refuses_when_local_slm_is_selected() {
        let cfg = PolishSettings {
            base_url: "http://127.0.0.1:1/v1".to_string(),
            model: "gpt-4o-mini".to_string(),
            backend: PolishBackendKind::LocalSlm,
            local_model_id: Some("qwen2.5-1.5b-q4".to_string()),
            ..PolishSettings::default()
        };
        let err = crate::polish::OpenAiCompat::new()
            .unwrap()
            .polish(&[seg(0, "hello")], &cfg)
            .unwrap_err()
            .to_string();
        assert!(err.contains("refusing to fall back"), "{err}");
        assert!(crate::polish::RemoteCompletionBackend::new(cfg).is_err());
    }

    #[test]
    fn discover_runtime_binary_prefers_env_then_managed_then_sibling() {
        let dir = temp_slm_dir("discover");
        let managed = dir.join("managed");
        let sibling = dir.join("sibling");
        std::fs::create_dir_all(&managed).unwrap();
        std::fs::create_dir_all(&sibling).unwrap();

        let env_file = dir.join("custom-slm.bin");
        let managed_file = managed.join(RUNTIME_BIN_NAMES[1]);
        let sib_file = sibling.join(RUNTIME_BIN_NAMES[0]);
        std::fs::write(&env_file, b"x").unwrap();
        std::fs::write(&managed_file, b"m").unwrap();
        std::fs::write(&sib_file, b"y").unwrap();

        assert_eq!(
            discover_runtime_binary_in(
                Some(env_file.as_os_str()),
                Some(&managed),
                Some(&sibling),
                None
            ),
            Some(env_file.clone())
        );
        assert_eq!(
            discover_runtime_binary_in(None, Some(&managed), Some(&sibling), None),
            Some(managed_file)
        );
        assert_eq!(
            discover_runtime_binary_in(None, None, Some(&sibling), None),
            Some(sib_file)
        );
        assert_eq!(discover_runtime_binary_in(None, None, None, None), None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pinned_runtime_packages_cover_all_three_desktop_platforms_with_valid_pins() {
        for (os, arch) in [
            ("windows", "x86_64"),
            ("macos", "aarch64"),
            ("linux", "x86_64"),
        ] {
            let pkg = runtime_package_for(os, arch)
                .unwrap_or_else(|| panic!("missing default runtime package for {os}/{arch}"));
            assert_eq!(pkg.license, "MIT");
            assert_eq!(pkg.sha256.len(), 64);
            assert!(pkg.sha256.chars().all(|c| c.is_ascii_hexdigit()));
            assert!(pkg.size_bytes > 10_000_000);
            assert!(pkg
                .url
                .starts_with("https://github.com/ggml-org/llama.cpp/releases/download/"));
        }
        assert!(runtime_package_by_id(SLM_RUNTIME_ID).is_some());
    }

    #[test]
    fn extract_runtime_archive_supports_zip_targz_and_rejects_path_traversal() {
        use sha2::{Digest, Sha256};

        let dir = temp_slm_dir("archives");

        // 1. Build a flat .zip containing `llama-completion.exe` + a helper dll.
        let zip_path = dir.join("good.zip");
        {
            let file = std::fs::File::create(&zip_path).unwrap();
            let mut zw = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("llama-completion.exe", opts).unwrap();
            zw.write_all(b"fake-bin").unwrap();
            zw.start_file("ggml.dll", opts).unwrap();
            zw.write_all(b"fake-dll").unwrap();
            zw.finish().unwrap();
        }
        let zip_out = dir.join("zip-out");
        std::fs::create_dir_all(&zip_out).unwrap();
        extract_runtime_archive(&zip_path, SlmRuntimeArchiveKind::Zip, &zip_out).unwrap();
        assert_eq!(
            std::fs::read(zip_out.join("llama-completion.exe")).unwrap(),
            b"fake-bin"
        );
        assert_eq!(
            std::fs::read(zip_out.join("ggml.dll")).unwrap(),
            b"fake-dll"
        );

        // 2. Build a single-prefix .tar.gz (`llama-b13710/llama-completion`).
        let tgz_path = dir.join("good.tar.gz");
        {
            let file = std::fs::File::create(&tgz_path).unwrap();
            let gz = flate2::write::GzEncoder::new(file, flate2::Compression::fast());
            let mut tb = tar::Builder::new(gz);
            let payload = b"fake-unix-bin";
            let mut header = tar::Header::new_gnu();
            header.set_size(payload.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            tb.append_data(&mut header, "llama-b13710/llama-completion", &payload[..])
                .unwrap();
            tb.into_inner().unwrap().finish().unwrap();
        }
        let tgz_out = dir.join("tgz-out");
        std::fs::create_dir_all(&tgz_out).unwrap();
        extract_runtime_archive(&tgz_path, SlmRuntimeArchiveKind::TarGz, &tgz_out).unwrap();
        assert_eq!(
            std::fs::read(tgz_out.join("llama-completion")).unwrap(),
            b"fake-unix-bin"
        );

        // 3. Zip-slip traversal (`../escape.txt`) must be refused.
        let bad_zip = dir.join("bad.zip");
        {
            let file = std::fs::File::create(&bad_zip).unwrap();
            let mut zw = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("../escape.txt", opts).unwrap();
            zw.write_all(b"evil").unwrap();
            zw.finish().unwrap();
        }
        let bad_out = dir.join("bad-out");
        std::fs::create_dir_all(&bad_out).unwrap();
        let err = extract_runtime_archive(&bad_zip, SlmRuntimeArchiveKind::Zip, &bad_out)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("unsafe path"),
            "expected traversal error: {err}"
        );
        assert!(!dir.join("escape.txt").exists());

        // 4. End-to-end local HTTP download: corrupt sha256 fails cleanly, valid sha256 installs.
        let zip_bytes = std::fs::read(&zip_path).unwrap();
        let good_sha = format!("{:x}", Sha256::digest(&zip_bytes));
        let serve_once = |body: Vec<u8>| -> String {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            std::thread::spawn(move || {
                if let Ok((mut stream, _)) = listener.accept() {
                    let mut req_buf = [0u8; 1024];
                    let _ = stream.read(&mut req_buf);
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(header.as_bytes());
                    let _ = stream.write_all(&body);
                    let _ = stream.flush();
                }
            });
            format!("http://{addr}/runtime.zip")
        };

        let runtime_dir = dir.join("install-root").join("slm");
        let corrupt_pkg = SlmRuntimePackage {
            id: "test-corrupt",
            display_name: "test",
            os: "windows",
            arch: "x86_64",
            is_default: true,
            version: "test",
            license: "MIT",
            archive_name: "test.zip",
            url: "",
            size_bytes: zip_bytes.len() as u64,
            sha256: "0000000000000000000000000000000000000000000000000000000000000000",
            archive_kind: SlmRuntimeArchiveKind::Zip,
            binary_name: "llama-completion.exe",
        };
        let url_bad = serve_once(zip_bytes.clone());
        assert!(
            install_slm_runtime_from_url_with_progress(
                &corrupt_pkg,
                &url_bad,
                &runtime_dir,
                &mut |_, _| true
            )
            .is_err(),
            "corrupt checksum must be rejected"
        );
        assert!(
            !runtime_dir.exists(),
            "failed verification must not create runtime_dir"
        );

        let good_sha_static: &'static str = Box::leak(good_sha.into_boxed_str());
        let good_pkg = SlmRuntimePackage {
            sha256: good_sha_static,
            ..corrupt_pkg
        };
        let url_ok = serve_once(zip_bytes);
        let installed = install_slm_runtime_from_url_with_progress(
            &good_pkg,
            &url_ok,
            &runtime_dir,
            &mut |_, _| true,
        )
        .unwrap();
        assert_eq!(installed, runtime_dir.join("llama-completion.exe"));
        assert!(installed.is_file());
        assert!(remove_slm_runtime(&runtime_dir).unwrap());
        assert!(!runtime_dir.exists());
        assert!(!remove_slm_runtime(&runtime_dir).unwrap());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
