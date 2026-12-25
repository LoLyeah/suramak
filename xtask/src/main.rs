//! Workspace maintenance tasks (`cargo xtask ...`):
//!
//! * `cargo xtask doctor` — verifies build prerequisites (`rustc`, `cmake`,
//!   `LIBCLANG_PATH` on Windows, optional Vulkan/NDK toolchains).
//! * `cargo xtask check-versions` — checks workspace version consistency across
//!   `Cargo.toml` and `android/app/build.gradle.kts`.
//! * `cargo xtask manifest <windows|android> ...` — builds a release update
//!   manifest directly with `suramak_core::updates` structs so CI scripts and
//!   runtime parsers can never drift on schema.

use std::env;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};
use suramak_core::updates::{
    AndroidUpdateManifest, UpdateAsset, WindowsUpdateManifest, ALLOWED_DOWNLOAD_PREFIX,
    ALLOWED_RELEASE_PAGE_PREFIX, MANIFEST_SCHEMA_V1,
};

fn main() -> Result<()> {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("doctor") => run_doctor(),
        Some("check-versions") => run_check_versions(&workspace_root()),
        Some("manifest") => run_manifest(&args[1..]),
        _ => {
            eprintln!("Usage: cargo xtask <doctor | check-versions | manifest>");
            Ok(())
        }
    }
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf()
}

fn run_doctor() -> Result<()> {
    let mut ok = true;
    for tool in ["rustc", "cargo", "cmake"] {
        match Command::new(tool).arg("--version").output() {
            Ok(out) if out.status.success() => {
                let line = String::from_utf8_lossy(&out.stdout);
                let first = line.lines().next().unwrap_or("").trim();
                println!("[ok]   {tool}: {first}");
            }
            _ => {
                println!("[fail] {tool}: not found on PATH");
                ok = false;
            }
        }
    }

    if cfg!(target_os = "windows") {
        let libclang = env::var_os("LIBCLANG_PATH").map(PathBuf::from);
        let found = libclang
            .as_ref()
            .is_some_and(|dir| dir.join("libclang.dll").is_file());
        if found {
            println!(
                "[ok]   LIBCLANG_PATH: {}",
                libclang.as_ref().unwrap().display()
            );
        } else {
            println!(
                "[warn] LIBCLANG_PATH: not set to a directory containing libclang.dll \
                 (required by whisper-rs-sys bindgen on Windows; see docs/windows.md)"
            );
        }
    }

    if let Some(ndk) = env::var_os("ANDROID_NDK_HOME").or_else(|| env::var_os("ANDROID_NDK_ROOT")) {
        println!("[ok]   Android NDK: {}", PathBuf::from(ndk).display());
    } else {
        println!("[info] Android NDK: not configured (only needed for Android builds)");
    }

    if !ok {
        bail!("one or more required build tools are missing");
    }
    Ok(())
}

fn extract_gradle_version_name(contents: &str) -> Option<String> {
    for line in contents.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("versionName") {
            let value = rest.trim().trim_start_matches('=').trim();
            if let Some(inner) = value.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
                return Some(inner.to_string());
            }
        }
    }
    None
}

fn run_check_versions(root: &Path) -> Result<()> {
    let cargo_version = env!("CARGO_PKG_VERSION");
    println!("Cargo workspace version: {cargo_version}");

    let gradle_path = root.join("android/app/build.gradle.kts");
    if gradle_path.is_file() {
        let gradle = fs::read_to_string(&gradle_path)
            .with_context(|| format!("reading {}", gradle_path.display()))?;
        let gradle_version = extract_gradle_version_name(&gradle)
            .context("could not find versionName in android/app/build.gradle.kts")?;
        println!("Android versionName:     {gradle_version}");
        if gradle_version != cargo_version {
            bail!(
                "version mismatch: Cargo.toml has {cargo_version}, \
                 android/app/build.gradle.kts has {gradle_version}"
            );
        }
    }
    println!("[ok] versions are aligned");
    Ok(())
}

fn sha256_file(path: &Path) -> Result<(String, u64)> {
    let mut file = fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total += n as u64;
    }
    let hex = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    Ok((hex, total))
}

fn build_asset(tag: &str, path: &Path) -> Result<UpdateAsset> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .context("asset path has no valid UTF-8 filename")?;
    let (sha256, bytes) = sha256_file(path)?;
    Ok(UpdateAsset {
        url: format!("{ALLOWED_DOWNLOAD_PREFIX}{tag}/{name}"),
        sha256,
        bytes,
    })
}

fn build_windows_manifest(
    tag: &str,
    installer_path: &Path,
    portable_path: &Path,
    notes_md: String,
    published_at: String,
) -> Result<WindowsUpdateManifest> {
    let version = tag.trim_start_matches('v').to_string();
    Ok(WindowsUpdateManifest {
        schema: MANIFEST_SCHEMA_V1,
        version,
        tag: tag.to_string(),
        published_at,
        notes_md,
        installer: build_asset(tag, installer_path)?,
        portable: build_asset(tag, portable_path)?,
    })
}

fn build_android_manifest(
    tag: &str,
    apk_path: &Path,
    notes_md: String,
    published_at: String,
) -> Result<AndroidUpdateManifest> {
    let version = tag.trim_start_matches('v').to_string();
    Ok(AndroidUpdateManifest {
        schema: MANIFEST_SCHEMA_V1,
        version,
        tag: tag.to_string(),
        published_at,
        notes_md,
        release_url: format!("{ALLOWED_RELEASE_PAGE_PREFIX}tag/{tag}"),
        apk: build_asset(tag, apk_path)?,
    })
}

fn run_manifest(args: &[String]) -> Result<()> {
    let Some(platform) = args.first().map(String::as_str) else {
        bail!(
            "Usage:\n  cargo xtask manifest windows <tag> <installer> <portable> <out.json>\n  \
             cargo xtask manifest android <tag> <apk> <out.json>"
        );
    };
    let published_at = chrono::Utc::now().to_rfc3339();
    match platform {
        "windows" => {
            if args.len() < 5 {
                bail!("windows manifest requires <tag> <installer> <portable> <out.json>");
            }
            let manifest = build_windows_manifest(
                &args[1],
                Path::new(&args[2]),
                Path::new(&args[3]),
                String::new(),
                published_at,
            )?;
            let json = serde_json::to_string_pretty(&manifest)?;
            fs::write(&args[4], json)?;
        }
        "android" => {
            if args.len() < 4 {
                bail!("android manifest requires <tag> <apk> <out.json>");
            }
            let manifest =
                build_android_manifest(&args[1], Path::new(&args[2]), String::new(), published_at)?;
            let json = serde_json::to_string_pretty(&manifest)?;
            fs::write(&args[3], json)?;
        }
        other => bail!("unknown manifest platform '{other}' (expected 'windows' or 'android')"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gradle_version_name_parses_kotlin_dsl() {
        let sample = r#"
            defaultConfig {
                versionCode = 12
                versionName = "0.12.1"
            }
        "#;
        assert_eq!(
            extract_gradle_version_name(sample).as_deref(),
            Some("0.12.1")
        );
    }

    #[test]
    fn generated_manifests_conform_to_core_updates_schema() {
        let dir = env::temp_dir().join(format!("suramak-xtask-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let installer = dir.join("Suramak-v0.13.0-windows-x86_64-setup.exe");
        let portable = dir.join("suramak-v0.13.0-windows-x86_64.zip");
        let apk = dir.join("suramak-0.13.0-android-arm64-v8a.apk");
        fs::write(&installer, b"installer-bytes").unwrap();
        fs::write(&portable, b"portable-bytes").unwrap();
        fs::write(&apk, b"apk-bytes").unwrap();

        let win = build_windows_manifest(
            "v0.13.0",
            &installer,
            &portable,
            "## Notes".to_string(),
            "2026-12-25T00:00:00Z".to_string(),
        )
        .unwrap();
        let win_bytes = serde_json::to_vec(&win).unwrap();
        let parsed_win: WindowsUpdateManifest = serde_json::from_slice(&win_bytes).unwrap();
        assert_eq!(parsed_win.schema, MANIFEST_SCHEMA_V1);
        assert_eq!(parsed_win.version, "0.13.0");
        assert_eq!(parsed_win.installer.bytes, 15);
        assert!(parsed_win
            .installer
            .url
            .starts_with(ALLOWED_DOWNLOAD_PREFIX));

        let android = build_android_manifest(
            "v0.13.0",
            &apk,
            "## Notes".to_string(),
            "2026-12-25T00:00:00Z".to_string(),
        )
        .unwrap();
        assert!(suramak_core::updates::is_allowed_release_page_url(
            &android.release_url
        ));
        assert_eq!(android.apk.bytes, 9);

        let _ = fs::remove_dir_all(&dir);
    }
}
