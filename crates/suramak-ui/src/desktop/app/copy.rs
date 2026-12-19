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

    /// The platform's name as user-facing copy ("macOS", "Windows", "Linux").
    // Used by the copy tests, which exercise all three variants from any host.
    #[cfg_attr(not(test), allow(dead_code))]
    pub const fn name(self) -> &'static str {
        match self {
            Platform::MacOs => "macOS",
            Platform::Windows => "Windows",
            Platform::Linux => "Linux",
        }
    }
}

/// What "System" appearance means on each platform — the caption under the
/// Theme row.
///
/// macOS and Windows both report a light/dark preference to the app and follow
/// it live (winit's `Window::theme`); Linux desktops only sometimes report one,
/// and `theme::effective_theme` pins an unreported System to Light, so the
/// Linux sentence says exactly that instead of promising a live follow.
pub fn theme_caption(platform: Platform) -> &'static str {
    match platform {
        Platform::MacOs => {
            "System follows the macOS light/dark setting live; Light or Dark forces this app's \
             appearance. Applied when you press Save."
        }
        Platform::Windows => {
            // Shorter than the macOS sentence on purpose: the Windows fonts
            // measure wider, and at the 900\u00d7600 minimum pane the longer
            // variant let row 0 of this caption cross the pane edge
            // (m14e's wrap test caught it).
            "The Windows light/dark setting is followed live; Light or Dark forces this app's \
             appearance. Applied when you press Save."
        }
        Platform::Linux => {
            // M20A: the caption wraps in the field column (491 pt at the
            // 900×600 minimum) under the bundled Inter; the older, longer
            // sentence left "Save." alone on a third line. Same facts — the
            // pinned phrases the copy tests require stay — in fewer words:
            // the M14e Windows rule, applied to the Linux variant.
            "Linux follows the desktop theme when the desktop reports one and falls back to \
             Light; Light or Dark forces this app's appearance. Applied when you press Save."
        }
    }
}

/// [`theme_caption`] for this build.
pub fn theme_caption_here() -> &'static str {
    theme_caption(Platform::current())
}

/// Platform-aware shortcut hint for merging the focused segment with the next.
pub fn merge_separator_hint(platform: Platform) -> &'static str {
    match platform {
        Platform::MacOs => "used by ⌘⇧M and the row's Merge",
        Platform::Windows | Platform::Linux => "used by Ctrl+Shift+M and the row's Merge",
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
        (Platform::MacOs, true) => {
            "On by default. The packaged app checks for a new version in the background (about \
             once a day) and installs it in place — Sparkle shows the release notes and asks \
             before installing. Off: only Check for Updates… checks."
        }
        (Platform::Windows, true) => {
            "On by default. Checks the Ed25519-signed GitHub Releases manifest about once a day \
             and verifies SHA-256 before installing (Inno Setup) or opening the verified portable \
             zip in Explorer."
        }
        (Platform::MacOs | Platform::Windows, false) => {
            "On by default, but this build was compiled without the `updates` feature. The \
             setting is persisted and takes effect in release builds that include the updater."
        }
        (Platform::Linux, _) => {
            "On by default, but in-app updates are currently macOS and Windows only. The setting \
             is persisted and takes effect on supported release builds."
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Platform; 3] = [Platform::MacOs, Platform::Windows, Platform::Linux];

    #[test]
    fn every_platform_gets_its_own_theme_sentence() {
        for platform in ALL {
            let caption = theme_caption(platform);
            assert!(
                caption.contains(platform.name()),
                "{platform:?}: the caption must name this platform, got {caption:?}"
            );
            // …and must never name a different OS (the Windows bug: a macOS
            // sentence rendered on Windows hardware).
            for other in ALL.iter().filter(|other| **other != platform) {
                assert!(
                    !caption.contains(other.name()),
                    "{platform:?}: the caption names {} — cross-platform copy leaked: {caption:?}",
                    other.name()
                );
            }
            // The rest of the sentence is shared (one resolver, not three
            // hand-written copies that can drift).
            assert!(caption.contains("forces this app's appearance"));
            assert!(caption.contains("Applied when you press Save."));
        }
    }

    #[test]
    fn the_linux_caption_promises_only_what_the_resolver_does() {
        let caption = theme_caption(Platform::Linux);
        assert!(
            caption.contains("when the desktop reports one") && caption.contains("falls back to"),
            "Linux has no guaranteed live follow — the caption must say so: {caption:?}"
        );
    }

    #[test]
    fn this_build_resolves_to_its_own_platform() {
        let here = Platform::current();
        assert_eq!(theme_caption_here(), theme_caption(here));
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
