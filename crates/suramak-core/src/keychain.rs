use crate::SuramakError;

/// Retrieves the OpenAI API key from the OS keychain (macOS/Windows) or environment.
///
/// On Linux, only the `SURAMAK_OPENAI_API_KEY` environment variable is consulted.
pub fn get_api_key() -> Result<String, SuramakError> {
    // Try env var first on all platforms.
    if let Ok(key) = std::env::var("SURAMAK_OPENAI_API_KEY") {
        if !key.is_empty() {
            return Ok(key);
        }
    }

    // Smoke harnesses must never reach the OS keychain. On a headless macOS CI
    // runner the keychain access prompt can never be answered, so the read
    // blocks forever and the app looks hung (the M2 scripted smoke: last log
    // line `get password from entry`, then silence until the 150 s kill).
    // In smoke mode polish simply reads as "not configured".
    if in_smoke_mode() {
        return Err(SuramakError::ApiKeyNotSet);
    }

    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        read_entry("Suramak", "polish")
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    Err(SuramakError::ApiKeyNotSet)
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn map_keyring_read(res: Result<String, keyring::Error>) -> Result<String, SuramakError> {
    match res {
        Ok(pw) if !pw.is_empty() => Ok(pw),
        Ok(_) | Err(keyring::Error::NoEntry) => Err(SuramakError::ApiKeyNotSet),
        Err(e) => Err(SuramakError::Keychain(e.to_string())),
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn read_entry(service: &str, user: &str) -> Result<String, SuramakError> {
    let entry =
        keyring::Entry::new(service, user).map_err(|e| SuramakError::Keychain(e.to_string()))?;
    map_keyring_read(entry.get_password())
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn write_entry(service: &str, user: &str, key: &str) -> Result<(), SuramakError> {
    let entry =
        keyring::Entry::new(service, user).map_err(|e| SuramakError::Keychain(e.to_string()))?;
    entry
        .set_password(key)
        .map_err(|e| SuramakError::Keychain(e.to_string()))
}

#[cfg(all(test, windows))]
fn delete_entry(service: &str, user: &str) -> Result<(), SuramakError> {
    let entry =
        keyring::Entry::new(service, user).map_err(|e| SuramakError::Keychain(e.to_string()))?;
    match entry.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(SuramakError::Keychain(e.to_string())),
    }
}

/// Stores the OpenAI API key in the OS keychain (macOS/Windows only).
///
/// On Linux this is a no-op because the keyring crate is not available;
/// use the `SURAMAK_OPENAI_API_KEY` environment variable instead.
pub fn set_api_key(key: &str) -> Result<(), SuramakError> {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        write_entry("Suramak", "polish", key)
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = key;
        Err(SuramakError::Keychain(
            "keychain not available on Linux; set SURAMAK_OPENAI_API_KEY instead".to_string(),
        ))
    }
}

/// Whether any smoke-harness variable is set (`SURAMAK_SMOKE_*`).
///
/// Smoke runs (CI + the Xvfb suites) must stay keychain-free — see
/// [`get_api_key`].
fn in_smoke_mode() -> bool {
    std::env::vars_os().any(|(name, _)| is_smoke_var(&name.to_string_lossy()))
}

/// Pure prefix check behind [`in_smoke_mode`] (tested without touching env).
fn is_smoke_var(name: &str) -> bool {
    name.starts_with("SURAMAK_SMOKE")
}

#[cfg(test)]
mod tests {
    use super::is_smoke_var;

    #[test]
    fn the_smoke_var_family_is_recognised() {
        assert!(is_smoke_var("SURAMAK_SMOKE_SECS"));
        assert!(is_smoke_var("SURAMAK_SMOKE_JOB"));
        assert!(is_smoke_var("SURAMAK_SMOKE_MODELS"));
        assert!(is_smoke_var("SURAMAK_SMOKE_QUIT_ANSWER"));
        assert!(!is_smoke_var("SURAMAK_OPENAI_API_KEY"));
        assert!(!is_smoke_var("HOME"));
    }

    #[cfg(any(target_os = "macos", target_os = "windows"))]
    #[test]
    fn keyring_read_error_mapping_distinguishes_absent_from_failure() {
        use super::{map_keyring_read, SuramakError};

        assert_eq!(
            map_keyring_read(Ok("sk-test".to_string())).unwrap(),
            "sk-test"
        );
        assert!(matches!(
            map_keyring_read(Ok(String::new())),
            Err(SuramakError::ApiKeyNotSet)
        ));
        assert!(matches!(
            map_keyring_read(Err(keyring::Error::NoEntry)),
            Err(SuramakError::ApiKeyNotSet)
        ));
        let access_err = keyring::Error::PlatformFailure(Box::new(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "access denied",
        )));
        assert!(matches!(
            map_keyring_read(Err(access_err)),
            Err(SuramakError::Keychain(msg)) if msg.contains("access denied")
        ));
    }

    #[cfg(windows)]
    #[test]
    fn windows_credential_manager_roundtrips_and_deletes_test_entry() {
        use super::{delete_entry, read_entry, write_entry, SuramakError};

        const TEST_SERVICE: &str = "Suramak-Test";
        let test_user = format!("m14d-test-{}", std::process::id());

        struct Cleanup<'a>(&'a str, &'a str);
        impl Drop for Cleanup<'_> {
            fn drop(&mut self) {
                let _ = delete_entry(self.0, self.1);
            }
        }
        let _guard = Cleanup(TEST_SERVICE, &test_user);
        let _ = delete_entry(TEST_SERVICE, &test_user);

        assert!(matches!(
            read_entry(TEST_SERVICE, &test_user),
            Err(SuramakError::ApiKeyNotSet)
        ));

        write_entry(TEST_SERVICE, &test_user, "sk-test-m14d-first").expect("write test credential");
        assert_eq!(
            read_entry(TEST_SERVICE, &test_user).expect("read test credential"),
            "sk-test-m14d-first"
        );

        write_entry(TEST_SERVICE, &test_user, "sk-test-m14d-updated")
            .expect("overwrite test credential");
        assert_eq!(
            read_entry(TEST_SERVICE, &test_user).expect("read updated test credential"),
            "sk-test-m14d-updated"
        );

        // Windows Credential Manager enforces CRED_MAX_CREDENTIAL_BLOB_SIZE (2560 bytes UTF-16).
        let oversized = "x".repeat(3000);
        assert!(
            matches!(
                write_entry(TEST_SERVICE, &test_user, &oversized),
                Err(SuramakError::Keychain(_))
            ),
            "oversized credential must map to SuramakError::Keychain"
        );

        delete_entry(TEST_SERVICE, &test_user).expect("delete test credential");
        assert!(matches!(
            read_entry(TEST_SERVICE, &test_user),
            Err(SuramakError::ApiKeyNotSet)
        ));
        delete_entry(TEST_SERVICE, &test_user)
            .expect("deleting an absent credential should succeed via NoEntry mapping");
    }
}
