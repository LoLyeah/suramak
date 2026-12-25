//! Platform-resolved copy (M14e) — the **one** place a sentence that names the
//! operating system is written.
//!
//! The owner's Windows finding: Settings said *"System follows the macOS
//! light/dark setting live"* on Windows. The cause was copy written once for
//! the Mac and never resolved per platform. The fix is a resolver, not a second
//! sentence in a second branch: every platform-aware caption is a function of
//! [`Platform`], and [`Platform::current`] is the only thing that reads the
//! compile target. Tests can therefore check **all three** variants from any
//! host (a `cfg!`-only branch would leave the Windows sentence untested on CI,
//! which is exactly how the wrong word shipped).

/// The desktop platforms this app ships on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    MacOs,
    Windows,
    Linux,
}

impl Platform {
    /// The platform this build runs on.
    pub const fn current() -> Self {
        if cfg!(target_os = "macos") {
            Platform::MacOs
        } else if cfg!(target_os = "windows") {
            Platform::Windows
        } else {
            Platform::Linux
        }
    }
}

/// Platform-aware shortcut hint for merging the focused segment with the next.
pub fn merge_separator_hint(platform: Platform) -> &'static str {
    match platform {
        Platform::MacOs => "used by ⌘⇧M and by Join with next",
        Platform::Windows | Platform::Linux => "used by Ctrl+Shift+M and by Join with next",
    }
}

/// [`merge_separator_hint`] for this build.
pub fn merge_separator_hint_here() -> &'static str {
    merge_separator_hint(Platform::current())
}

/// Label for revealing the recordings folder in the platform file manager.
pub fn reveal_label(platform: Platform) -> &'static str {
    match platform {
        Platform::MacOs => "Show in Finder",
        Platform::Windows => "Show in Explorer",
        Platform::Linux => "Show in Files",
    }
}

/// [`reveal_label`] for this build.
pub fn reveal_label_here() -> &'static str {
    reveal_label(Platform::current())
}

/// Honest caption for the Settings → Updates section on each platform.
pub fn updates_caption(platform: Platform, compiled: bool) -> &'static str {
    match (platform, compiled) {
        (Platform::MacOs, true) => "You see what is new and decide before anything is installed.",
        (Platform::Windows, true) => {
            "Downloads are verified, and you decide before anything is installed."
        }
        (Platform::MacOs | Platform::Windows, false) => {
            "This version cannot update itself. Your choice is kept for one that can."
        }
        (Platform::Linux, _) => "On Linux, get new versions from the download page.",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_build_resolves_to_its_own_platform() {
        let here = Platform::current();
        assert_eq!(
            here == Platform::MacOs,
            cfg!(target_os = "macos"),
            "the resolver must follow the compile target"
        );
        assert_eq!(here == Platform::Windows, cfg!(target_os = "windows"));
        assert_eq!(
            here == Platform::Linux,
            cfg!(not(any(target_os = "macos", target_os = "windows")))
        );
    }

    #[test]
    fn merge_separator_hint_uses_platform_modifier() {
        assert!(merge_separator_hint(Platform::MacOs).contains("⌘⇧M"));
        for platform in [Platform::Windows, Platform::Linux] {
            let hint = merge_separator_hint(platform);
            assert!(hint.contains("Ctrl+Shift+M"), "got {hint:?}");
            assert!(!hint.contains('⌘'), "mac glyph leaked: {hint:?}");
        }
        assert_eq!(
            merge_separator_hint_here(),
            merge_separator_hint(Platform::current())
        );
    }
}
