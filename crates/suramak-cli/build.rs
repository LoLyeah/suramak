//! Link the macOS runtime rpaths the CLI binary needs when it is shipped in the
//! app bundle, and embed Windows CLI resources (manifest + VERSIONINFO).
//!
//! **Swift runtime (M10B).** The release build compiles the CLI with
//! `speech-transcriber` (the same Swift bridge as the app), which makes the
//! binary depend on `@rpath/libswift_Concurrency.dylib`. macOS's other Swift
//! dylibs are referenced by absolute path, but the back-deployed concurrency
//! runtime is not — without `/usr/lib/swift` on the rpath list dyld aborts the
//! process at launch. The app crate carries the same line for its binary; see
//! `crates/suramak-ui/build.rs` for the full story (v0.3.0 shipped broken
//! without it).
//!
//! **Parakeet (M16F).** With the `parakeet` feature the CLI links
//! `@rpath/libsherpa-onnx-c-api.dylib`. In the packaged app (`make-app.sh` copies
//! the CLI into `Contents/MacOS`) that library lives in `Contents/Frameworks`,
//! so the binary needs `@executable_path/../Frameworks` exactly like the app
//! binary. Emitted only for macOS builds with the feature on; every other build
//! links exactly as before.
//!
//! **Windows (M14e).** Validates that `packaging/windows/suramak-cli.rc` and
//! `packaging/windows/suramak-cli.manifest` match `CARGO_PKG_VERSION` on every
//! target, and embeds the Windows resources (UTF-8 `activeCodePage`,
//! `longPathAware`, `VERSIONINFO`) when targeting Windows.

fn main() {
    macos_rpaths();
    linux_parakeet_rpath();
    windows_sherpa_delayload();
    windows_resources();
}

fn macos_rpaths() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    println!("cargo:rustc-link-arg-bins=-Wl,-rpath,/usr/lib/swift");
    if std::env::var_os("CARGO_FEATURE_PARAKEET").is_some() {
        println!("cargo:rustc-link-arg-bins=-Wl,-rpath,@executable_path/../Frameworks");
    }
}

/// Linux + `parakeet` (M28.1): resolve bundled `libsherpa-onnx-c-api.so` and
/// `libonnxruntime.so` sitting beside `suramak-cli` via `$ORIGIN`.
fn linux_parakeet_rpath() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("linux") {
        return;
    }
    if std::env::var_os("CARGO_FEATURE_PARAKEET").is_none() {
        return;
    }
    println!("cargo:rustc-link-arg-bins=-Wl,--disable-new-dtags");
    println!("cargo:rustc-link-arg-bins=-Wl,-rpath,$ORIGIN");
}

/// Windows + `parakeet` / `vulkan`: delay-load `sherpa-onnx-c-api.dll` and
/// `vulkan-1.dll` so `suramak-cli.exe` stays 100% static-CRT (`+crt-static`)
/// and launches cleanly on GPU-less hosts or machines without Vulkan ICDs.
fn windows_sherpa_delayload() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let parakeet = std::env::var_os("CARGO_FEATURE_PARAKEET").is_some();
    let vulkan = std::env::var_os("CARGO_FEATURE_VULKAN").is_some();
    if !parakeet && !vulkan {
        return;
    }
    if parakeet {
        println!("cargo:rustc-link-arg-bins=/DELAYLOAD:sherpa-onnx-c-api.dll");
    }
    if vulkan {
        println!("cargo:rustc-link-arg-bins=/DELAYLOAD:vulkan-1.dll");
    }
    println!("cargo:rustc-link-lib=delayimp");
}

fn windows_resources() {
    let crate_dir =
        std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets it"));
    let packaging = crate_dir.join("../../packaging/windows");
    let rc = packaging.join("suramak-cli.rc");
    let manifest = packaging.join("suramak-cli.manifest");

    for path in [&rc, &manifest] {
        println!("cargo:rerun-if-changed={}", path.display());
    }

    let version = std::env::var("CARGO_PKG_VERSION").expect("cargo sets it");
    check_version_matches(&rc, &manifest, &version);

    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_resource::compile(&rc, embed_resource::NONE)
            .manifest_required()
            .unwrap_or_else(|err| panic!("M14e: cannot embed the Windows CLI resources: {err}"));
    }
}

/// Asserts that `suramak-cli.rc` and `suramak-cli.manifest` state the same
/// version as Cargo.
fn check_version_matches(rc: &std::path::Path, manifest: &std::path::Path, version: &str) {
    let rc_text = std::fs::read_to_string(rc)
        .unwrap_or_else(|err| panic!("M14e: cannot read {}: {err}", rc.display()));
    let rc_normalized = rc_text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut parts = version.split('.');
    let numeric = |part: Option<&str>| -> u64 {
        part.and_then(|p| p.parse::<u64>().ok())
            .unwrap_or_else(|| panic!("M14e: CARGO_PKG_VERSION {version:?} is not a.b.c"))
    };
    let (major, minor, patch) = (
        numeric(parts.next()),
        numeric(parts.next()),
        numeric(parts.next()),
    );
    let expected_rc = [
        format!("FILEVERSION {major},{minor},{patch},0"),
        format!("PRODUCTVERSION {major},{minor},{patch},0"),
        format!("VALUE \"FileVersion\", \"{version}\""),
        format!("VALUE \"ProductVersion\", \"{version}\""),
    ];
    for needle in expected_rc {
        assert!(
            rc_normalized.contains(&needle),
            "M14e: packaging/windows/suramak-cli.rc is out of date — expected {needle:?} \
             (CARGO_PKG_VERSION = {version}). Update the VERSIONINFO block."
        );
    }

    let manifest_text = std::fs::read_to_string(manifest)
        .unwrap_or_else(|err| panic!("M14e: cannot read {}: {err}", manifest.display()));
    let expected_manifest = format!("version=\"{major}.{minor}.{patch}.0\"");
    assert!(
        manifest_text.contains(&expected_manifest),
        "M14e: packaging/windows/suramak-cli.manifest is out of date — expected \
         {expected_manifest:?} (CARGO_PKG_VERSION = {version})."
    );
}
