//! In-app update manifests, Ed25519 verification, and asset download.
//!
//! Pure contracts (signature verification, manifest validation, semver
//! comparison, install-mode detection, check interval) compile and are tested
//! on every platform. On Windows release builds with the `updates` feature,
//! `suramak-ui` drives [`check_for_update`] and [`download_and_verify_asset`]
//! on a background thread. On Android (M31.2), `suramak-android` drives
//! [`check_for_android_update`] when the user enables update checks or triggers
//! a manual check — strictly read-only, opening GitHub Releases in the browser
//! with SHA-256 verification guidance (no APK self-installer).

use std::cmp::Ordering;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use ring::signature::{UnparsedPublicKey, ED25519};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Published manifest URL for Windows x86_64 releases.
pub const WINDOWS_MANIFEST_URL: &str =
    "https://github.com/LoLyeah/suramak/releases/latest/download/update-windows-x86_64.json";

/// Published detached Ed25519 signature URL (base64-encoded 64-byte signature).
pub const WINDOWS_MANIFEST_SIG_URL: &str =
    "https://github.com/LoLyeah/suramak/releases/latest/download/update-windows-x86_64.json.sig";

/// Published manifest URL for Android arm64-v8a releases (M31.2).
pub const ANDROID_MANIFEST_URL: &str =
    "https://github.com/LoLyeah/suramak/releases/latest/download/update-android-arm64-v8a.json";

/// Published detached Ed25519 signature URL for Android releases (M31.2).
pub const ANDROID_MANIFEST_SIG_URL: &str =
    "https://github.com/LoLyeah/suramak/releases/latest/download/update-android-arm64-v8a.json.sig";

/// GitHub Releases landing page for manual verification and download.
pub const RELEASES_PAGE_URL: &str = "https://github.com/LoLyeah/suramak/releases";

/// Only GitHub Releases page URLs under this prefix are accepted for browser handoff.
pub const ALLOWED_RELEASE_PAGE_PREFIX: &str = "https://github.com/LoLyeah/suramak/releases/";

/// Only download URLs under this exact GitHub Releases prefix are accepted.
pub const ALLOWED_DOWNLOAD_PREFIX: &str = "https://github.com/LoLyeah/suramak/releases/download/";

/// Shipped placeholder public key (matches macOS `updates.rs` sentinel).
/// Base64-decodes to `SURAMAK-PLACEHOLDER-ED25519-KEY!` (32 bytes).
/// Until replaced at build time via `SURAMAK_WINDOWS_UPDATE_PUBKEY`, signature
/// verification refuses with [`UpdateError::PlaceholderKey`] so unconfigured
/// builds stay safely dormant.
pub const PLACEHOLDER_PUBLIC_ED_KEY: &str = "U1VSQU1BSy1QTEFDRUhPTERFUi1FRDI1NTE5LUtFWSE=";

/// Default background check cadence: once every 24 hours.
pub const AUTO_CHECK_INTERVAL_SECS: i64 = 86_400;

/// Schema version understood by this client.
pub const MANIFEST_SCHEMA_V1: u32 = 1;

/// Maximum manifest payload size (1 MiB) and signature size (4 KiB).
const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;
const MAX_SIG_BYTES: u64 = 4096;

fn read_bounded(mut reader: impl Read, limit: u64, label: &str) -> Result<Vec<u8>, UpdateError> {
    let mut buf = Vec::new();
    reader
        .by_ref()
        .take(limit.saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|err| UpdateError::Network(err.to_string()))?;
    if (buf.len() as u64) > limit {
        return Err(UpdateError::InvalidManifest(format!(
            "{label} exceeds maximum allowed size of {limit} bytes"
        )));
    }
    Ok(buf)
}

/// One downloadable Windows release artifact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateAsset {
    pub url: String,
    pub sha256: String,
    pub bytes: u64,
}

/// Signed release manifest published alongside each Windows release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowsUpdateManifest {
    pub schema: u32,
    pub version: String,
    pub tag: String,
    pub published_at: String,
    pub notes_md: String,
    pub installer: UpdateAsset,
    pub portable: UpdateAsset,
}

/// Signed release manifest published alongside each Android release (M31.2).
///
/// The Android app never downloads or installs an APK itself (no
/// `REQUEST_INSTALL_PACKAGES` permission); it only verifies this manifest's
/// Ed25519 signature, compares versions, and hands [`Self::release_url`] to
/// the system browser alongside the APK's SHA-256 for manual verification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AndroidUpdateManifest {
    pub schema: u32,
    pub version: String,
    pub tag: String,
    pub published_at: String,
    pub notes_md: String,
    pub release_url: String,
    pub apk: UpdateAsset,
}

/// How the running Windows app was installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallKind {
    /// Installed via Inno Setup (`unins000.exe` beside `suramak.exe`).
    Installer,
    /// Portable `.zip` extraction.
    Portable,
}

impl InstallKind {
    pub fn as_str(self) -> &'static str {
        match self {
            InstallKind::Installer => "installer",
            InstallKind::Portable => "portable",
        }
    }
}

/// Persisted client-side updater state (`<data_dir>/update-state.json`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateState {
    #[serde(default)]
    pub last_check_unix: Option<i64>,
    #[serde(default)]
    pub skipped_version: Option<String>,
}

impl UpdateState {
    /// Loads update state; missing or unreadable files return default state.
    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    /// Atomically persists update state.
    pub fn save(&self, path: &Path) -> Result<(), UpdateError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|err| UpdateError::Io(err.to_string()))?;
        }
        let text = serde_json::to_string_pretty(self)
            .map_err(|err| UpdateError::InvalidManifest(err.to_string()))?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, text.as_bytes()).map_err(|err| UpdateError::Io(err.to_string()))?;
        crate::fs_util::rename_with_retry(&tmp, path).map_err(|err| {
            let _ = std::fs::remove_file(&tmp);
            UpdateError::Io(err.to_string())
        })
    }
}

/// Errors produced by manifest verification, update checks, and downloads.
#[derive(Debug, thiserror::Error, PartialEq, Eq, Clone)]
pub enum UpdateError {
    #[error("updater public key is still the placeholder — updates are disabled in this build")]
    PlaceholderKey,
    #[error("invalid base64 public key or signature: {0}")]
    InvalidKeyOrSignature(String),
    #[error("update manifest Ed25519 signature verification failed")]
    SignatureMismatch,
    #[error("invalid update manifest: {0}")]
    InvalidManifest(String),
    #[error("update asset URL is outside the allowed release host: {0}")]
    DisallowedUrl(String),
    #[error("network error while checking for updates: {0}")]
    Network(String),
    #[error("downloaded update size mismatch: expected {expected} bytes, got {actual} bytes")]
    SizeMismatch { expected: u64, actual: u64 },
    #[error("downloaded update SHA-256 mismatch: expected {expected}, got {actual}")]
    ChecksumMismatch { expected: String, actual: String },
    #[error("I/O error: {0}")]
    Io(String),
}

/// Detects whether `exe_dir` holds an Inno Setup installation or a portable zip.
pub fn detect_install_kind(exe_dir: &Path) -> InstallKind {
    if exe_dir.join("unins000.exe").exists() {
        InstallKind::Installer
    } else {
        InstallKind::Portable
    }
}

/// Returns `true` if enough time has elapsed since the last background check.
pub fn should_auto_check(last_check_unix: Option<i64>, now_unix: i64) -> bool {
    match last_check_unix {
        None => true,
        Some(last) => now_unix.saturating_sub(last) >= AUTO_CHECK_INTERVAL_SECS,
    }
}

/// Parses a `major.minor.patch` semver triple (optional leading `v`).
pub fn parse_semver(version: &str) -> Option<(u64, u64, u64)> {
    let trimmed = version.trim();
    let core = trimmed.strip_prefix('v').unwrap_or(trimmed);
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch_part = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    let patch = patch_part.parse::<u64>().ok()?;
    Some((major, minor, patch))
}

/// Compares two `major.minor.patch` semver strings.
pub fn compare_semver(a: &str, b: &str) -> Option<Ordering> {
    Some(parse_semver(a)?.cmp(&parse_semver(b)?))
}

/// Returns `true` strictly when `remote` is a higher semver than `current`.
pub fn is_newer(remote: &str, current: &str) -> bool {
    compare_semver(remote, current) == Some(Ordering::Greater)
}

/// Verifies a raw payload against a base64 Ed25519 signature and public key.
pub fn verify_ed25519_signature(
    payload: &[u8],
    sig_b64: &str,
    pubkey_b64: &str,
) -> Result<(), UpdateError> {
    let pubkey_b64 = pubkey_b64.trim();
    if pubkey_b64.is_empty() || pubkey_b64 == PLACEHOLDER_PUBLIC_ED_KEY {
        return Err(UpdateError::PlaceholderKey);
    }
    let pubkey_bytes = BASE64_STANDARD
        .decode(pubkey_b64)
        .map_err(|err| UpdateError::InvalidKeyOrSignature(err.to_string()))?;
    if pubkey_bytes.len() != 32 {
        return Err(UpdateError::InvalidKeyOrSignature(format!(
            "expected 32-byte Ed25519 public key, got {} bytes",
            pubkey_bytes.len()
        )));
    }
    let sig_bytes = BASE64_STANDARD
        .decode(sig_b64.trim())
        .map_err(|err| UpdateError::InvalidKeyOrSignature(err.to_string()))?;
    if sig_bytes.len() != 64 {
        return Err(UpdateError::InvalidKeyOrSignature(format!(
            "expected 64-byte Ed25519 signature, got {} bytes",
            sig_bytes.len()
        )));
    }
    UnparsedPublicKey::new(&ED25519, &pubkey_bytes)
        .verify(payload, &sig_bytes)
        .map_err(|_| UpdateError::SignatureMismatch)
}

fn validate_asset(label: &str, asset: &UpdateAsset) -> Result<(), UpdateError> {
    if !asset.url.starts_with(ALLOWED_DOWNLOAD_PREFIX) {
        return Err(UpdateError::DisallowedUrl(asset.url.clone()));
    }
    if asset.sha256.len() != 64 || !asset.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(UpdateError::InvalidManifest(format!(
            "{label}.sha256 must be a 64-character hex digest"
        )));
    }
    if asset.bytes == 0 {
        return Err(UpdateError::InvalidManifest(format!(
            "{label}.bytes must be greater than zero"
        )));
    }
    let filename = asset.url.rsplit('/').next().unwrap_or("");
    if filename.is_empty()
        || filename.contains("..")
        || filename.contains('\\')
        || filename.contains('?')
    {
        return Err(UpdateError::DisallowedUrl(asset.url.clone()));
    }
    Ok(())
}

/// Verifies the Ed25519 signature FIRST, then parses and validates the manifest.
pub fn parse_and_validate_manifest(
    payload: &[u8],
    sig_b64: &str,
    pubkey_b64: &str,
) -> Result<WindowsUpdateManifest, UpdateError> {
    verify_ed25519_signature(payload, sig_b64, pubkey_b64)?;
    let manifest: WindowsUpdateManifest = serde_json::from_slice(payload)
        .map_err(|err| UpdateError::InvalidManifest(err.to_string()))?;
    if manifest.schema != MANIFEST_SCHEMA_V1 {
        return Err(UpdateError::InvalidManifest(format!(
            "unsupported schema version {} (expected {MANIFEST_SCHEMA_V1})",
            manifest.schema
        )));
    }
    if parse_semver(&manifest.version).is_none() {
        return Err(UpdateError::InvalidManifest(format!(
            "invalid semver version {:?}",
            manifest.version
        )));
    }
    validate_asset("installer", &manifest.installer)?;
    validate_asset("portable", &manifest.portable)?;
    Ok(manifest)
}

/// Verifies the Ed25519 signature FIRST, then parses and validates the Android
/// update manifest (M31.2).
pub fn parse_and_validate_android_manifest(
    payload: &[u8],
    sig_b64: &str,
    pubkey_b64: &str,
) -> Result<AndroidUpdateManifest, UpdateError> {
    verify_ed25519_signature(payload, sig_b64, pubkey_b64)?;
    let manifest: AndroidUpdateManifest = serde_json::from_slice(payload)
        .map_err(|err| UpdateError::InvalidManifest(err.to_string()))?;
    if manifest.schema != MANIFEST_SCHEMA_V1 {
        return Err(UpdateError::InvalidManifest(format!(
            "unsupported schema version {} (expected {MANIFEST_SCHEMA_V1})",
            manifest.schema
        )));
    }
    if parse_semver(&manifest.version).is_none() {
        return Err(UpdateError::InvalidManifest(format!(
            "invalid semver version {:?}",
            manifest.version
        )));
    }
    if !is_allowed_release_page_url(&manifest.release_url) {
        return Err(UpdateError::DisallowedUrl(manifest.release_url));
    }
    validate_asset("apk", &manifest.apk)?;
    if !manifest.apk.url.ends_with(".apk") {
        return Err(UpdateError::InvalidManifest(
            "apk.url must point to an .apk release asset".to_string(),
        ));
    }
    Ok(manifest)
}

/// Returns `true` strictly for GitHub Releases pages under this repository.
pub fn is_allowed_release_page_url(url: &str) -> bool {
    let trimmed = url.trim();
    (trimmed == RELEASES_PAGE_URL || trimmed.starts_with(ALLOWED_RELEASE_PAGE_PREFIX))
        && !trimmed.contains("..")
        && !trimmed.contains('\\')
        && !trimmed.chars().any(char::is_whitespace)
}

/// Fetches, verifies, and checks the published Android update manifest against
/// `current_version`. Returns `Ok(Some(manifest))` strictly when a newer
/// Ed25519-verified release exists. Returns [`UpdateError::PlaceholderKey`]
/// before opening any network connection when `pubkey_b64` is unset or the
/// shipped placeholder.
pub fn check_for_android_update(
    current_version: &str,
    pubkey_b64: &str,
) -> Result<Option<AndroidUpdateManifest>, UpdateError> {
    if pubkey_b64.trim().is_empty() || pubkey_b64.trim() == PLACEHOLDER_PUBLIC_ED_KEY {
        return Err(UpdateError::PlaceholderKey);
    }
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(15))
        .user_agent(format!("Suramak-Android/{current_version}"))
        .build()
        .map_err(|err| UpdateError::Network(err.to_string()))?;

    let resp = client
        .get(ANDROID_MANIFEST_URL)
        .send()
        .map_err(|err| UpdateError::Network(err.to_string()))?
        .error_for_status()
        .map_err(|err| UpdateError::Network(err.to_string()))?;
    let payload = read_bounded(resp, MAX_MANIFEST_BYTES, "android update manifest")?;

    let sig_resp = client
        .get(ANDROID_MANIFEST_SIG_URL)
        .send()
        .map_err(|err| UpdateError::Network(err.to_string()))?
        .error_for_status()
        .map_err(|err| UpdateError::Network(err.to_string()))?;
    let sig_bytes = read_bounded(sig_resp, MAX_SIG_BYTES, "android update signature")?;
    let sig_b64 = String::from_utf8(sig_bytes)
        .map_err(|err| UpdateError::InvalidKeyOrSignature(err.to_string()))?;

    let manifest = parse_and_validate_android_manifest(&payload, &sig_b64, pubkey_b64)?;
    if is_newer(&manifest.version, current_version) {
        Ok(Some(manifest))
    } else {
        Ok(None)
    }
}

/// Derives the local destination file name from an allowlisted asset URL.
pub fn asset_filename(asset: &UpdateAsset) -> Result<String, UpdateError> {
    if !asset.url.starts_with(ALLOWED_DOWNLOAD_PREFIX) {
        return Err(UpdateError::DisallowedUrl(asset.url.clone()));
    }
    let name = asset
        .url
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty() && !s.contains("..") && !s.contains('\\'))
        .ok_or_else(|| UpdateError::DisallowedUrl(asset.url.clone()))?;
    Ok(name.to_string())
}

/// Fetches, verifies, and checks the published Windows update manifest against
/// `current_version`. Returns `Ok(Some(manifest))` strictly when a newer
/// verified release exists.
pub fn check_for_update(
    current_version: &str,
    pubkey_b64: &str,
) -> Result<Option<WindowsUpdateManifest>, UpdateError> {
    if pubkey_b64.trim().is_empty() || pubkey_b64.trim() == PLACEHOLDER_PUBLIC_ED_KEY {
        return Err(UpdateError::PlaceholderKey);
    }
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(20))
        .user_agent(format!("Suramak/{current_version}"))
        .build()
        .map_err(|err| UpdateError::Network(err.to_string()))?;

    let resp = client
        .get(WINDOWS_MANIFEST_URL)
        .send()
        .map_err(|err| UpdateError::Network(err.to_string()))?
        .error_for_status()
        .map_err(|err| UpdateError::Network(err.to_string()))?;
    let payload = read_bounded(resp, MAX_MANIFEST_BYTES, "windows update manifest")?;

    let sig_resp = client
        .get(WINDOWS_MANIFEST_SIG_URL)
        .send()
        .map_err(|err| UpdateError::Network(err.to_string()))?
        .error_for_status()
        .map_err(|err| UpdateError::Network(err.to_string()))?;
    let sig_bytes = read_bounded(sig_resp, MAX_SIG_BYTES, "windows update signature")?;
    let sig_b64 = String::from_utf8(sig_bytes)
        .map_err(|err| UpdateError::InvalidKeyOrSignature(err.to_string()))?;

    let manifest = parse_and_validate_manifest(&payload, &sig_b64, pubkey_b64)?;
    if is_newer(&manifest.version, current_version) {
        Ok(Some(manifest))
    } else {
        Ok(None)
    }
}

/// Downloads `asset` into `dest_dir`, verifies exact byte length and SHA-256,
/// and atomically renames the `.part` file into place.
pub fn download_and_verify_asset(
    asset: &UpdateAsset,
    dest_dir: &Path,
    mut on_progress: impl FnMut(u64, u64),
) -> Result<PathBuf, UpdateError> {
    validate_asset("asset", asset)?;
    let filename = asset_filename(asset)?;
    std::fs::create_dir_all(dest_dir).map_err(|err| UpdateError::Io(err.to_string()))?;

    let final_path = dest_dir.join(&filename);
    let part_path = dest_dir.join(format!("{filename}.part"));

    let client = reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .tcp_keepalive(Duration::from_secs(20))
        .user_agent("Suramak-Updater")
        .build()
        .map_err(|err| UpdateError::Network(err.to_string()))?;

    let resp = client
        .get(&asset.url)
        .send()
        .map_err(|err| UpdateError::Network(err.to_string()))?
        .error_for_status()
        .map_err(|err| UpdateError::Network(err.to_string()))?;

    let total = resp.content_length().unwrap_or(asset.bytes);
    let mut file =
        std::fs::File::create(&part_path).map_err(|err| UpdateError::Io(err.to_string()))?;
    let mut hasher = Sha256::new();
    let mut downloaded: u64 = 0;

    crate::download::stream_with_idle_timeout(resp, Duration::from_secs(30), |chunk| {
        if let Some(bytes) = chunk {
            file.write_all(bytes)?;
            hasher.update(bytes);
            downloaded += bytes.len() as u64;
            on_progress(downloaded, total);
        }
        Ok(())
    })
    .map_err(|err| match err {
        crate::SuramakError::Io(io_err) if io_err.kind() == std::io::ErrorKind::TimedOut => {
            UpdateError::Network(io_err.to_string())
        }
        other => UpdateError::Network(other.to_string()),
    })?;
    file.flush()
        .map_err(|err| UpdateError::Io(err.to_string()))?;
    drop(file);

    if downloaded != asset.bytes {
        let _ = std::fs::remove_file(&part_path);
        return Err(UpdateError::SizeMismatch {
            expected: asset.bytes,
            actual: downloaded,
        });
    }

    let actual_sha = format!("{:x}", hasher.finalize());
    let expected_sha = asset.sha256.to_ascii_lowercase();
    if actual_sha != expected_sha {
        let _ = std::fs::remove_file(&part_path);
        return Err(UpdateError::ChecksumMismatch {
            expected: expected_sha,
            actual: actual_sha,
        });
    }

    crate::fs_util::rename_with_retry(&part_path, &final_path).map_err(|err| {
        let _ = std::fs::remove_file(&part_path);
        UpdateError::Io(err.to_string())
    })?;
    Ok(final_path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::rand::SystemRandom;
    use ring::signature::{Ed25519KeyPair, KeyPair};

    fn test_keypair() -> (Ed25519KeyPair, String) {
        let rng = SystemRandom::new();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).expect("generate ed25519");
        let pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).expect("parse pkcs8");
        let pub_b64 = BASE64_STANDARD.encode(pair.public_key().as_ref());
        (pair, pub_b64)
    }

    fn sample_manifest() -> WindowsUpdateManifest {
        WindowsUpdateManifest {
            schema: MANIFEST_SCHEMA_V1,
            version: "0.10.0".to_string(),
            tag: "v0.10.0".to_string(),
            published_at: "2026-12-25T00:00:00Z".to_string(),
            notes_md: "## Added\n- Parakeet on Windows".to_string(),
            installer: UpdateAsset {
                url: "https://github.com/LoLyeah/suramak/releases/download/v0.10.0/Suramak-v0.10.0-windows-x86_64-setup.exe".to_string(),
                sha256: "a".repeat(64),
                bytes: 42_000_000,
            },
            portable: UpdateAsset {
                url: "https://github.com/LoLyeah/suramak/releases/download/v0.10.0/suramak-v0.10.0-windows-x86_64.zip".to_string(),
                sha256: "b".repeat(64),
                bytes: 40_000_000,
            },
        }
    }

    #[test]
    fn placeholder_key_is_rejected_safely() {
        let decoded = BASE64_STANDARD
            .decode(PLACEHOLDER_PUBLIC_ED_KEY)
            .expect("placeholder must be valid base64");
        assert_eq!(decoded.len(), 32);
        let err = verify_ed25519_signature(
            b"{}",
            &BASE64_STANDARD.encode([0u8; 64]),
            PLACEHOLDER_PUBLIC_ED_KEY,
        )
        .unwrap_err();
        assert_eq!(err, UpdateError::PlaceholderKey);
    }

    #[test]
    fn signed_manifest_verifies_and_tamper_fails() {
        let (pair, pub_b64) = test_keypair();
        let payload = serde_json::to_vec(&sample_manifest()).unwrap();
        let sig_b64 = BASE64_STANDARD.encode(pair.sign(&payload).as_ref());

        let parsed = parse_and_validate_manifest(&payload, &sig_b64, &pub_b64).unwrap();
        assert_eq!(parsed.version, "0.10.0");

        let mut tampered = payload.clone();
        tampered.push(b' ');
        assert_eq!(
            parse_and_validate_manifest(&tampered, &sig_b64, &pub_b64).unwrap_err(),
            UpdateError::SignatureMismatch
        );
    }

    #[test]
    fn disallowed_download_url_is_rejected_even_when_signed() {
        let (pair, pub_b64) = test_keypair();
        let mut manifest = sample_manifest();
        manifest.installer.url = "https://evil.example.com/setup.exe".to_string();
        let payload = serde_json::to_vec(&manifest).unwrap();
        let sig_b64 = BASE64_STANDARD.encode(pair.sign(&payload).as_ref());

        assert!(matches!(
            parse_and_validate_manifest(&payload, &sig_b64, &pub_b64),
            Err(UpdateError::DisallowedUrl(_))
        ));
    }

    #[test]
    fn semver_comparison_handles_v_prefix_and_numeric_order() {
        assert!(is_newer("0.10.0", "0.9.0"));
        assert!(is_newer("v0.9.1", "0.9.0"));
        assert!(is_newer("1.0.0", "0.99.99"));
        assert!(!is_newer("0.9.0", "0.9.0"));
        assert!(!is_newer("0.8.9", "0.9.0"));
        assert!(!is_newer("not-a-version", "0.9.0"));
    }

    #[test]
    fn install_kind_and_check_interval_behave_as_specified() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(detect_install_kind(dir.path()), InstallKind::Portable);
        std::fs::write(dir.path().join("unins000.exe"), b"stub").unwrap();
        assert_eq!(detect_install_kind(dir.path()), InstallKind::Installer);

        assert!(should_auto_check(None, 1_000));
        assert!(!should_auto_check(
            Some(1_000),
            1_000 + AUTO_CHECK_INTERVAL_SECS - 1
        ));
        assert!(should_auto_check(
            Some(1_000),
            1_000 + AUTO_CHECK_INTERVAL_SECS
        ));
    }

    #[test]
    fn update_state_roundtrips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("update-state.json");
        assert_eq!(UpdateState::load(&path), UpdateState::default());
        let state = UpdateState {
            last_check_unix: Some(1_700_000_000),
            skipped_version: Some("0.9.5".to_string()),
        };
        state.save(&path).unwrap();
        assert_eq!(UpdateState::load(&path), state);
    }

    fn sample_android_manifest() -> AndroidUpdateManifest {
        AndroidUpdateManifest {
            schema: MANIFEST_SCHEMA_V1,
            version: "0.12.0".to_string(),
            tag: "v0.12.0".to_string(),
            published_at: "2026-12-25T00:00:00Z".to_string(),
            notes_md: "## Added\n- Android update notice".to_string(),
            release_url: "https://github.com/LoLyeah/suramak/releases/tag/v0.12.0".to_string(),
            apk: UpdateAsset {
                url: "https://github.com/LoLyeah/suramak/releases/download/v0.12.0/suramak-0.12.0-android-arm64-v8a.apk".to_string(),
                sha256: "c".repeat(64),
                bytes: 34_000_000,
            },
        }
    }

    #[test]
    fn signed_android_manifest_verifies_and_rejects_tamper_and_bad_urls() {
        let (pair, pub_b64) = test_keypair();
        let manifest = sample_android_manifest();
        let payload = serde_json::to_vec(&manifest).unwrap();
        let sig_b64 = BASE64_STANDARD.encode(pair.sign(&payload).as_ref());

        let parsed = parse_and_validate_android_manifest(&payload, &sig_b64, &pub_b64).unwrap();
        assert_eq!(parsed.version, "0.12.0");
        assert!(is_allowed_release_page_url(&parsed.release_url));

        // Tampered payload fails Ed25519 verification.
        let mut tampered = payload.clone();
        tampered.push(b' ');
        assert_eq!(
            parse_and_validate_android_manifest(&tampered, &sig_b64, &pub_b64).unwrap_err(),
            UpdateError::SignatureMismatch
        );

        // Placeholder key is refused before any network I/O.
        assert_eq!(
            check_for_android_update("0.11.0", PLACEHOLDER_PUBLIC_ED_KEY).unwrap_err(),
            UpdateError::PlaceholderKey
        );

        // Disallowed release_url is rejected even when validly signed.
        let mut bad_release = manifest.clone();
        bad_release.release_url = "https://evil.example.com/releases/tag/v0.12.0".to_string();
        let payload = serde_json::to_vec(&bad_release).unwrap();
        let sig_b64 = BASE64_STANDARD.encode(pair.sign(&payload).as_ref());
        assert!(matches!(
            parse_and_validate_android_manifest(&payload, &sig_b64, &pub_b64),
            Err(UpdateError::DisallowedUrl(_))
        ));

        // Non-APK asset is rejected even when validly signed.
        let mut bad_apk = manifest;
        bad_apk.apk.url =
            "https://github.com/LoLyeah/suramak/releases/download/v0.12.0/suramak.zip".to_string();
        let payload = serde_json::to_vec(&bad_apk).unwrap();
        let sig_b64 = BASE64_STANDARD.encode(pair.sign(&payload).as_ref());
        assert!(matches!(
            parse_and_validate_android_manifest(&payload, &sig_b64, &pub_b64),
            Err(UpdateError::InvalidManifest(_))
        ));
    }
}
