//! M31.2 — Android lightweight update check host.
//!
//! Strictly read-only: checks the Ed25519-signed GitHub Releases manifest on a
//! background thread, compares semver, and surfaces a calm Settings notice
//! pointing to GitHub Releases with SHA-256 verification guidance. Never
//! downloads or installs an APK and requires no `REQUEST_INSTALL_PACKAGES`
//! permission.
//!
//! Privacy / offline invariants:
//! - Disabled by default (`settings.updates.check_android_updates == false`);
//!   when disabled, [`AndroidUpdateHost::maybe_auto_check`] makes zero network
//!   calls.
//! - When `SURAMAK_ANDROID_UPDATE_PUBKEY` is unset or the placeholder sentinel,
//!   both automatic and manual checks stay dormant with zero network calls.
//! - Offline failures during automatic checks are silent no-ops.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;

use suramak_core::updates::{
    check_for_android_update, should_auto_check, AndroidUpdateManifest, UpdateError, UpdateState,
    PLACEHOLDER_PUBLIC_ED_KEY,
};
use suramak_ui::deck::compact::{CompactUpdateNotice, CompactUpdateStatus};

/// Build-time Ed25519 public key (base64, 32 bytes) for verifying Android
/// release manifests. Falls back to the placeholder sentinel so unconfigured
/// builds stay safely dormant with zero network traffic.
pub fn compiled_pubkey() -> &'static str {
    option_env!("SURAMAK_ANDROID_UPDATE_PUBKEY").unwrap_or(PLACEHOLDER_PUBLIC_ED_KEY)
}

pub fn pubkey_is_configured(pubkey: &str) -> bool {
    let trimmed = pubkey.trim();
    !trimmed.is_empty() && trimmed != PLACEHOLDER_PUBLIC_ED_KEY
}

type CheckFn =
    dyn Fn(&str, &str) -> Result<Option<AndroidUpdateManifest>, UpdateError> + Send + Sync;

struct CheckOutcome {
    manual: bool,
    checked_unix: i64,
    result: Result<Option<AndroidUpdateManifest>, UpdateError>,
}

/// Process-local Android release-check controller owned by [`crate::compact_host::CompactHost`].
pub struct AndroidUpdateHost {
    state_path: PathBuf,
    pubkey: String,
    current_version: String,
    in_flight: Arc<AtomicBool>,
    tx: Sender<CheckOutcome>,
    rx: Receiver<CheckOutcome>,
    check_fn: Arc<CheckFn>,
}

impl AndroidUpdateHost {
    /// Production host reading `update-state.json` under the app's `filesDir`
    /// and checking GitHub Releases against the build-time Ed25519 public key.
    pub fn production(root: &Path) -> Self {
        Self::with_checker(
            root.join("update-state.json"),
            compiled_pubkey().to_string(),
            env!("CARGO_PKG_VERSION").to_string(),
            Arc::new(check_for_android_update),
        )
    }

    /// Host-testable constructor with an injectable check closure (zero network).
    pub fn with_checker(
        state_path: PathBuf,
        pubkey: String,
        current_version: String,
        check_fn: Arc<CheckFn>,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            state_path,
            pubkey,
            current_version,
            in_flight: Arc::new(AtomicBool::new(false)),
            tx,
            rx,
            check_fn,
        }
    }

    /// Starts a background release check only when:
    /// 1. `enabled` is `true` (opt-in setting),
    /// 2. a non-placeholder Ed25519 public key is compiled in,
    /// 3. no check is already in flight, and
    /// 4. at least 24 hours have elapsed since the last completed check.
    ///
    /// Returns `true` iff a background check was spawned.
    pub fn maybe_auto_check(&mut self, enabled: bool, now_unix: i64) -> bool {
        if !enabled || !pubkey_is_configured(&self.pubkey) {
            return false;
        }
        let state = UpdateState::load(&self.state_path);
        if !should_auto_check(state.last_check_unix, now_unix) {
            return false;
        }
        self.spawn_check(false, now_unix)
    }

    /// Runs a user-initiated release check from Settings → Updates.
    ///
    /// When the build has no configured release public key, returns
    /// [`CompactUpdateStatus::Unconfigured`] immediately without touching the
    /// network.
    pub fn check_now(&mut self, now_unix: i64) -> CompactUpdateStatus {
        if !pubkey_is_configured(&self.pubkey) {
            return CompactUpdateStatus::Unconfigured;
        }
        let _ = self.spawn_check(true, now_unix);
        CompactUpdateStatus::Checking
    }

    /// Non-blocking poll for any completed background check.
    pub fn poll(&mut self) -> Option<CompactUpdateStatus> {
        let mut latest = None;
        while let Ok(outcome) = self.rx.try_recv() {
            latest = self.handle_outcome(outcome).or(latest);
        }
        latest
    }

    /// Whether a background release check is currently running.
    pub fn is_in_flight(&self) -> bool {
        self.in_flight.load(Ordering::Acquire)
    }

    fn spawn_check(&mut self, manual: bool, checked_unix: i64) -> bool {
        if self
            .in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return false;
        }
        let tx = self.tx.clone();
        let in_flight = Arc::clone(&self.in_flight);
        let check_fn = Arc::clone(&self.check_fn);
        let current = self.current_version.clone();
        let pubkey = self.pubkey.clone();
        let spawned = std::thread::Builder::new()
            .name("suramak-android-update-check".to_string())
            .spawn(move || {
                let result = (check_fn)(&current, &pubkey);
                in_flight.store(false, Ordering::Release);
                let _ = tx.send(CheckOutcome {
                    manual,
                    checked_unix,
                    result,
                });
            });
        if spawned.is_err() {
            self.in_flight.store(false, Ordering::Release);
            return false;
        }
        true
    }

    fn handle_outcome(&self, outcome: CheckOutcome) -> Option<CompactUpdateStatus> {
        match outcome.result {
            Ok(Some(manifest)) => {
                self.record_check_time(outcome.checked_unix);
                log::info!(
                    "android updates: verified newer release v{} ({})",
                    manifest.version,
                    manifest.release_url
                );
                Some(CompactUpdateStatus::Available(CompactUpdateNotice {
                    version: manifest.version,
                    tag: manifest.tag,
                    release_url: manifest.release_url,
                    apk_sha256: manifest.apk.sha256,
                    apk_bytes: manifest.apk.bytes,
                    notes_md: manifest.notes_md,
                }))
            }
            Ok(None) => {
                self.record_check_time(outcome.checked_unix);
                log::info!("android updates: up to date (v{})", self.current_version);
                outcome.manual.then_some(CompactUpdateStatus::UpToDate)
            }
            Err(UpdateError::PlaceholderKey) => {
                outcome.manual.then_some(CompactUpdateStatus::Unconfigured)
            }
            Err(UpdateError::Network(err)) => {
                log::info!("android updates: offline or unreachable ({err})");
                outcome.manual.then(|| {
                    CompactUpdateStatus::Offline(
                        "Could not reach GitHub Releases — offline?".to_string(),
                    )
                })
            }
            Err(err) => {
                log::warn!("android updates: manifest rejected ({err})");
                outcome.manual.then(|| {
                    CompactUpdateStatus::Offline(
                        "Release manifest failed signature verification.".to_string(),
                    )
                })
            }
        }
    }

    fn record_check_time(&self, checked_unix: i64) {
        let mut state = UpdateState::load(&self.state_path);
        state.last_check_unix = Some(checked_unix);
        let _ = state.save(&self.state_path);
    }
}

pub fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;

    use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
    use base64::Engine;
    use ring::rand::SystemRandom;
    use ring::signature::{Ed25519KeyPair, KeyPair};
    use suramak_core::updates::{
        is_newer, parse_and_validate_android_manifest, UpdateAsset, AUTO_CHECK_INTERVAL_SECS,
        MANIFEST_SCHEMA_V1,
    };

    use super::*;

    fn test_keypair() -> (Ed25519KeyPair, String) {
        let rng = SystemRandom::new();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).expect("ed25519");
        let pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).expect("pkcs8");
        let pub_b64 = BASE64_STANDARD.encode(pair.public_key().as_ref());
        (pair, pub_b64)
    }

    fn signed_manifest_bytes(pair: &Ed25519KeyPair, version: &str) -> (Vec<u8>, String) {
        let manifest = AndroidUpdateManifest {
            schema: MANIFEST_SCHEMA_V1,
            version: version.to_string(),
            tag: format!("v{version}"),
            published_at: "2026-12-25T00:00:00Z".to_string(),
            notes_md: "## Added\n- Android update check".to_string(),
            release_url: format!("https://github.com/LoLyeah/suramak/releases/tag/v{version}"),
            apk: UpdateAsset {
                url: format!(
                    "https://github.com/LoLyeah/suramak/releases/download/v{version}/suramak-{version}-android-arm64-v8a.apk"
                ),
                sha256: "d".repeat(64),
                bytes: 36_000_000,
            },
        };
        let payload = serde_json::to_vec(&manifest).expect("json");
        let sig_b64 = BASE64_STANDARD.encode(pair.sign(&payload).as_ref());
        (payload, sig_b64)
    }

    fn wait_idle(host: &mut AndroidUpdateHost) -> Option<CompactUpdateStatus> {
        let mut result = None;
        for _ in 0..100 {
            if let Some(status) = host.poll() {
                result = Some(status);
            }
            if !host.in_flight.load(Ordering::Acquire) {
                if let Some(status) = host.poll() {
                    result = Some(status);
                }
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        result
    }

    #[test]
    fn disabled_setting_triggers_zero_network_calls() {
        let dir = std::env::temp_dir().join(format!("suramak-upd-off-{}", uuid::Uuid::new_v4()));
        let (_, pub_b64) = test_keypair();
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_ref = Arc::clone(&calls);
        let mut host = AndroidUpdateHost::with_checker(
            dir.join("update-state.json"),
            pub_b64,
            "0.11.0".to_string(),
            Arc::new(move |_, _| {
                calls_ref.fetch_add(1, Ordering::SeqCst);
                Ok(None)
            }),
        );
        assert!(!host.maybe_auto_check(false, 1_700_000_000));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn placeholder_key_stays_dormant_with_zero_network_calls() {
        let dir = std::env::temp_dir().join(format!("suramak-upd-ph-{}", uuid::Uuid::new_v4()));
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_ref = Arc::clone(&calls);
        let mut host = AndroidUpdateHost::with_checker(
            dir.join("update-state.json"),
            PLACEHOLDER_PUBLIC_ED_KEY.to_string(),
            "0.11.0".to_string(),
            Arc::new(move |_, _| {
                calls_ref.fetch_add(1, Ordering::SeqCst);
                Ok(None)
            }),
        );
        assert!(!host.maybe_auto_check(true, 1_700_000_000));
        assert_eq!(
            host.check_now(1_700_000_000),
            CompactUpdateStatus::Unconfigured
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn offline_auto_check_is_graceful_noop_while_manual_reports_offline() {
        let dir = std::env::temp_dir().join(format!("suramak-upd-net-{}", uuid::Uuid::new_v4()));
        let (_, pub_b64) = test_keypair();
        let mut host = AndroidUpdateHost::with_checker(
            dir.join("update-state.json"),
            pub_b64,
            "0.11.0".to_string(),
            Arc::new(|_, _| Err(UpdateError::Network("dns failed".to_string()))),
        );

        assert!(host.maybe_auto_check(true, 1_700_000_000));
        assert_eq!(
            wait_idle(&mut host),
            None,
            "background offline failure must stay silent"
        );

        assert_eq!(host.check_now(1_700_000_010), CompactUpdateStatus::Checking);
        assert!(matches!(
            wait_idle(&mut host),
            Some(CompactUpdateStatus::Offline(_))
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn signed_manifest_surfaces_notice_and_honors_daily_cadence() {
        let dir = std::env::temp_dir().join(format!("suramak-upd-ok-{}", uuid::Uuid::new_v4()));
        let (pair, pub_b64) = test_keypair();
        let (payload, sig_b64) = signed_manifest_bytes(&pair, "0.12.0");
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_ref = Arc::clone(&calls);

        let mut host = AndroidUpdateHost::with_checker(
            dir.join("update-state.json"),
            pub_b64,
            "0.11.0".to_string(),
            Arc::new(move |current, pubkey| {
                calls_ref.fetch_add(1, Ordering::SeqCst);
                let manifest = parse_and_validate_android_manifest(&payload, &sig_b64, pubkey)?;
                if is_newer(&manifest.version, current) {
                    Ok(Some(manifest))
                } else {
                    Ok(None)
                }
            }),
        );

        assert!(host.maybe_auto_check(true, 1_700_000_000));
        let status = wait_idle(&mut host);
        match status {
            Some(CompactUpdateStatus::Available(notice)) => {
                assert_eq!(notice.version, "0.12.0");
                assert_eq!(
                    notice.release_url,
                    "https://github.com/LoLyeah/suramak/releases/tag/v0.12.0"
                );
                assert_eq!(notice.short_sha256(), "dddddddddddd");
            }
            other => panic!("expected Available, got {other:?}"),
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // Within 24 h: automatic check does not hit the network again.
        assert!(!host.maybe_auto_check(true, 1_700_000_000 + AUTO_CHECK_INTERVAL_SECS - 1));
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // After 24 h: automatic check runs again.
        assert!(host.maybe_auto_check(true, 1_700_000_000 + AUTO_CHECK_INTERVAL_SECS));
        let _ = wait_idle(&mut host);
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tampered_manifest_is_rejected_and_never_surfaces_update() {
        let dir = std::env::temp_dir().join(format!("suramak-upd-bad-{}", uuid::Uuid::new_v4()));
        let (pair, pub_b64) = test_keypair();
        let (mut payload, sig_b64) = signed_manifest_bytes(&pair, "0.12.0");
        payload.push(b' ');

        let mut host = AndroidUpdateHost::with_checker(
            dir.join("update-state.json"),
            pub_b64,
            "0.11.0".to_string(),
            Arc::new(move |current, pubkey| {
                let manifest = parse_and_validate_android_manifest(&payload, &sig_b64, pubkey)?;
                if is_newer(&manifest.version, current) {
                    Ok(Some(manifest))
                } else {
                    Ok(None)
                }
            }),
        );

        assert_eq!(host.check_now(1_700_000_000), CompactUpdateStatus::Checking);
        match wait_idle(&mut host) {
            Some(CompactUpdateStatus::Offline(msg)) => {
                assert!(msg.contains("signature verification"), "{msg}");
            }
            other => panic!("expected verification failure notice, got {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
