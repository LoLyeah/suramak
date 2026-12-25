//! Global hotkeys (M16B) — **Carbon `RegisterEventHotKey`**, hand-written FFI.
//!
//! ## Why Carbon (and what it costs)
//!
//! `RegisterEventHotKey` is the one macOS global-hotkey API that needs **no TCC
//! permission**: the chord is intercepted by the window server / Carbon event
//! dispatcher before the focused app sees it (so the other app never receives
//! the keystroke either). It requires the process's **main thread with a running
//! event loop** — the winit loop is exactly that, and the registration entry
//! point refuses to run anywhere else.
//!
//! Media-key chords (play/pause, volume) are **not** Carbon hotkeys: they need a
//! `CGEventTap` plus the Input Monitoring permission and are out of scope here
//! (regular keys only). See `docs/reports/M16b-hotkey-hud-macos.md`.
//!
//! ## Marshalling
//!
//! Carbon calls [`hotkey_event_handler`] on the main thread inside the Carbon
//! event dispatch. The handler never touches egui or AppKit state: it invokes
//! the closure the caller registered, and the app's closure posts the existing
//! M12 `EventLoopProxy` wake (`EventLoopProxy::send_event`, asynchronous and
//! non-blocking). A synchronous dispatch here would deadlock against the egui
//! context lock — the same rule the M12 repaint wake documents.
//!
//! ## Shape
//!
//! [`HotkeyChord`] is the platform-neutral chord value (parse/display here,
//! serde in the UI's `HudSettings`). [`HotkeyRegistration`] is the state
//! machine: it owns exactly zero or one live registration, `change()` unregisters
//! the old chord **before** registering the new one and restores the old chord
//! when the new one is refused, and `Drop` unregisters. The state machine is
//! generic over [`HotkeyBackend`] so the host tests exercise every transition
//! with a fake backend; the real backend is Carbon on macOS and an
//! `Unsupported` stub everywhere else.

use std::fmt;
use std::sync::Arc;

/// A key a global hotkey can use. Letters and Space cover the product's chord
/// set; function/media keys are deliberately absent (media keys need a
/// CGEventTap + Input Monitoring — out of scope for M16.2/M16.3-macOS).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum HotkeyKey {
    /// An ASCII letter, normalised to uppercase.
    Letter(char),
    /// The space bar.
    Space,
}

impl HotkeyKey {
    /// The key's display label (`R`, `Space`).
    pub fn label(self) -> String {
        match self {
            HotkeyKey::Letter(letter) => letter.to_string(),
            HotkeyKey::Space => "Space".to_string(),
        }
    }

    /// The Carbon virtual key code (`kVK_ANSI_*` / `kVK_Space`), when the key is
    /// one this crate accepts.
    #[cfg(target_os = "macos")]
    fn carbon_code(self) -> Option<u32> {
        Some(match self {
            // HIToolbox/Events.h `kVK_ANSI_*`. The ANSI map is not alphabetical:
            // A=0x00, S=0x01, D=0x02, F=0x03, H=0x04, G=0x05, Z=0x06, X=0x07,
            // C=0x08, V=0x09, B=0x0B, Q=0x0C, W=0x0D, E=0x0E, R=0x0F, Y=0x10,
            // T=0x11, O=0x1F, U=0x20, I=0x22, P=0x23, L=0x25, J=0x26, K=0x28,
            // N=0x2D, M=0x2E.
            HotkeyKey::Letter('A') => 0x00,
            HotkeyKey::Letter('S') => 0x01,
            HotkeyKey::Letter('D') => 0x02,
            HotkeyKey::Letter('F') => 0x03,
            HotkeyKey::Letter('H') => 0x04,
            HotkeyKey::Letter('G') => 0x05,
            HotkeyKey::Letter('Z') => 0x06,
            HotkeyKey::Letter('X') => 0x07,
            HotkeyKey::Letter('C') => 0x08,
            HotkeyKey::Letter('V') => 0x09,
            HotkeyKey::Letter('B') => 0x0B,
            HotkeyKey::Letter('Q') => 0x0C,
            HotkeyKey::Letter('W') => 0x0D,
            HotkeyKey::Letter('E') => 0x0E,
            HotkeyKey::Letter('R') => 0x0F,
            HotkeyKey::Letter('Y') => 0x10,
            HotkeyKey::Letter('T') => 0x11,
            HotkeyKey::Letter('O') => 0x1F,
            HotkeyKey::Letter('U') => 0x20,
            HotkeyKey::Letter('I') => 0x22,
            HotkeyKey::Letter('P') => 0x23,
            HotkeyKey::Letter('L') => 0x25,
            HotkeyKey::Letter('J') => 0x26,
            HotkeyKey::Letter('K') => 0x28,
            HotkeyKey::Letter('N') => 0x2D,
            HotkeyKey::Letter('M') => 0x2E,
            HotkeyKey::Space => 0x31, // kVK_Space
            HotkeyKey::Letter(_) => return None,
        })
    }
}

/// One global-hotkey chord. At least one of Command, Option or Control is
/// required: a Shift-only global chord would fire on ordinary typing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HotkeyChord {
    pub key: HotkeyKey,
    pub command: bool,
    pub shift: bool,
    pub option: bool,
    pub control: bool,
}

/// Desktop platform whose global-hotkey conventions apply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyPlatform {
    MacOs,
    Windows,
    Linux,
}

impl HotkeyPlatform {
    /// The platform this binary targets.
    pub const fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::MacOs
        } else if cfg!(target_os = "windows") {
            Self::Windows
        } else {
            Self::Linux
        }
    }
}

/// The shipped macOS default: **⌘⇧Space**. Chosen over ⌘⇧R because that chord is
/// Safari's Reader and Chrome's hard reload — a global hotkey would steal it
/// from both (the reason is in [`advisory_collision`] and the Settings caption).
pub const DEFAULT_HOTKEY: HotkeyChord = HotkeyChord {
    key: HotkeyKey::Space,
    command: true,
    shift: true,
    option: false,
    control: false,
};

/// Default global hotkey on Windows and Linux: **Ctrl+Shift+Space**.
pub const DEFAULT_HOTKEY_DESKTOP: HotkeyChord = HotkeyChord {
    key: HotkeyKey::Space,
    command: false,
    shift: true,
    option: false,
    control: true,
};

/// Default global hotkey for `platform`.
pub const fn default_hotkey_for(platform: HotkeyPlatform) -> HotkeyChord {
    match platform {
        HotkeyPlatform::MacOs => DEFAULT_HOTKEY,
        HotkeyPlatform::Windows | HotkeyPlatform::Linux => DEFAULT_HOTKEY_DESKTOP,
    }
}

/// Default global hotkey for the current build target.
pub const fn default_hotkey() -> HotkeyChord {
    default_hotkey_for(HotkeyPlatform::current())
}

/// Pure X11 session probe: `true` iff a non-empty X11 `DISPLAY` is set and
/// `WAYLAND_DISPLAY` is absent or empty.
pub fn detect_x11_session(display: Option<&str>, wayland_display: Option<&str>) -> bool {
    let has_display = display.is_some_and(|v| !v.trim().is_empty());
    let has_wayland = wayland_display.is_some_and(|v| !v.trim().is_empty());
    has_display && !has_wayland
}

/// Pure Wayland session probe: `true` iff `WAYLAND_DISPLAY` is non-empty or
/// `XDG_SESSION_TYPE` equals `"wayland"` (case-insensitive).
pub fn detect_wayland_session(
    wayland_display: Option<&str>,
    xdg_session_type: Option<&str>,
) -> bool {
    wayland_display.is_some_and(|v| !v.trim().is_empty())
        || xdg_session_type.is_some_and(|v| v.trim().eq_ignore_ascii_case("wayland"))
}

/// Selected Linux global-hotkey backend for the active display session (M31.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinuxHotkeySession {
    /// Pure X11 (`x11rb` `GrabKey` / `UngrabKey`).
    X11,
    /// Native Wayland via `org.freedesktop.portal.GlobalShortcuts` (permission-aware,
    /// no privileged `uinput`).
    WaylandPortal,
    /// Headless session or Wayland desktop without `GlobalShortcuts` portal.
    Unsupported,
}

/// Pure Linux session selector combining display variables and portal presence.
pub fn select_linux_hotkey_session(
    display: Option<&str>,
    wayland_display: Option<&str>,
    xdg_session_type: Option<&str>,
    portal_available: bool,
) -> LinuxHotkeySession {
    if detect_x11_session(display, wayland_display) {
        LinuxHotkeySession::X11
    } else if detect_wayland_session(wayland_display, xdg_session_type) && portal_available {
        LinuxHotkeySession::WaylandPortal
    } else {
        LinuxHotkeySession::Unsupported
    }
}

/// Formats `chord` as a Freedesktop XDG Shortcuts Specification v1
/// `preferred_trigger` string for `xdg-desktop-portal` `GlobalShortcuts`
/// (e.g. `CTRL+SHIFT+space`, `LOGO+ALT+k`).
pub fn xdg_portal_trigger(chord: HotkeyChord) -> String {
    let mut parts: Vec<String> = Vec::with_capacity(5);
    if chord.control {
        parts.push("CTRL".to_string());
    }
    if chord.option {
        parts.push("ALT".to_string());
    }
    if chord.shift {
        parts.push("SHIFT".to_string());
    }
    if chord.command {
        parts.push("LOGO".to_string());
    }
    let key = match chord.key {
        HotkeyKey::Space => "space".to_string(),
        HotkeyKey::Letter(ch) => ch.to_ascii_lowercase().to_string(),
    };
    parts.push(key);
    parts.join("+")
}

/// Whether global hotkeys are supported in the current runtime session.
///
/// - macOS: `true` (Carbon `RegisterEventHotKey`)
/// - Windows: `true` (Win32 `RegisterHotKey`)
/// - Linux: `true` on X11 (`DISPLAY` set and `WAYLAND_DISPLAY` unset) OR on
///   Wayland when `org.freedesktop.portal.GlobalShortcuts` is available on the
///   session D-Bus; `false` on headless sessions or Wayland desktops without
///   the `GlobalShortcuts` portal.
pub fn hotkey_runtime_supported() -> bool {
    match HotkeyPlatform::current() {
        HotkeyPlatform::MacOs | HotkeyPlatform::Windows => true,
        HotkeyPlatform::Linux => {
            #[cfg(target_os = "linux")]
            {
                platform::detect_linux_session() != LinuxHotkeySession::Unsupported
            }
            #[cfg(not(target_os = "linux"))]
            {
                let display = std::env::var("DISPLAY").ok();
                let wayland = std::env::var("WAYLAND_DISPLAY").ok();
                detect_x11_session(display.as_deref(), wayland.as_deref())
            }
        }
    }
}

/// X11 modifier bitmask constants (standard X11 wire protocol `ModMask` bits).
pub const X11_MOD_SHIFT: u16 = 0x0001;
pub const X11_MOD_LOCK: u16 = 0x0002;
pub const X11_MOD_CONTROL: u16 = 0x0004;
pub const X11_MOD_ALT: u16 = 0x0008;
pub const X11_MOD_NUM_LOCK: u16 = 0x0010;
pub const X11_MOD_SUPER: u16 = 0x0040;
/// Relevant non-lock modifier bits checked on X11 `KeyPress` events.
pub const X11_MOD_MASK_RELEVANT: u16 =
    X11_MOD_SHIFT | X11_MOD_CONTROL | X11_MOD_ALT | X11_MOD_SUPER;

/// Maps a [`HotkeyKey`] to its standard X11 keysym (`XK_space` or lowercase ASCII).
pub const fn x11_keysym(key: HotkeyKey) -> u32 {
    match key {
        HotkeyKey::Space => 0x0020,
        HotkeyKey::Letter(ch) => ch.to_ascii_lowercase() as u32,
    }
}

/// Maps a [`HotkeyChord`]'s modifiers to X11 `ModMask` bits (`CONTROL`, `SHIFT`,
/// `Mod1` = Alt, `Mod4` = Super).
pub const fn x11_mod_bits(chord: HotkeyChord) -> u16 {
    let mut bits = 0u16;
    if chord.shift {
        bits |= X11_MOD_SHIFT;
    }
    if chord.control {
        bits |= X11_MOD_CONTROL;
    }
    if chord.option {
        bits |= X11_MOD_ALT;
    }
    if chord.command {
        bits |= X11_MOD_SUPER;
    }
    bits
}

/// Expands a base X11 modifier mask into the 4 lock-mask permutations so
/// `GrabKey` still fires when CapsLock (`LockMask`) and/or NumLock (`Mod2Mask`)
/// are toggled.
pub const fn x11_lock_variants(base: u16) -> [u16; 4] {
    [
        base,
        base | X11_MOD_LOCK,
        base | X11_MOD_NUM_LOCK,
        base | X11_MOD_LOCK | X11_MOD_NUM_LOCK,
    ]
}

impl Default for HotkeyChord {
    fn default() -> Self {
        DEFAULT_HOTKEY
    }
}

/// Why a chord could not be parsed. Messages name the accepted grammar so the
/// Settings field can show them verbatim.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ChordError {
    #[error("a hotkey needs a modifier and a key (for example ⌘⇧Space)")]
    Empty,
    #[error("unknown modifier {0:?} — use cmd, shift, opt or ctrl")]
    UnknownModifier(String),
    #[error("a hotkey needs a key (for example ⌘⇧Space)")]
    MissingKey,
    #[error("a hotkey can only have one key (got {0:?} and {1:?})")]
    MultipleKeys(String, String),
    #[error("unsupported key {0:?} — use a letter A–Z or Space")]
    UnsupportedKey(String),
    #[error("a global hotkey needs ⌘, ⌥ or ⌃ — Shift alone would fire while typing")]
    ShiftOnly,
    #[error("a hotkey needs at least one of ⌘, ⌥ or ⌃")]
    NoModifier,
}

impl HotkeyChord {
    /// Parses the Settings grammar: modifier tokens (`cmd`/`command`/`⌘`,
    /// `shift`/`⇧`, `opt`/`option`/`alt`/`⌥`, `ctrl`/`control`/`⌃`) plus one
    /// letter or `space`, separated by `+` or whitespace. Modifier glyphs may
    /// also be written compactly (`⌘⇧R`). Case-insensitive.
    pub fn parse(text: &str) -> Result<Self, ChordError> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err(ChordError::Empty);
        }

        // Split on '+' and whitespace; compact glyph runs ("⌘⇧R") are peeled
        // one glyph at a time because they contain no separator.
        let mut tokens: Vec<String> = Vec::new();
        for chunk in trimmed
            .split(['+', ' '])
            .filter(|part| !part.trim().is_empty())
        {
            let mut rest = chunk.trim();
            while let Some(glyph) = rest.chars().next() {
                if matches!(glyph, '⌘' | '⇧' | '⌥' | '⌃') {
                    tokens.push(glyph.to_string());
                    rest = &rest[glyph.len_utf8()..];
                } else {
                    break;
                }
            }
            if !rest.is_empty() {
                tokens.push(rest.to_string());
            }
        }

        let mut chord = HotkeyChord {
            key: HotkeyKey::Space, // placeholder; `key` is set exactly once below
            command: false,
            shift: false,
            option: false,
            control: false,
        };
        let mut key: Option<(HotkeyKey, String)> = None;

        for token in tokens {
            match token.to_ascii_lowercase().as_str() {
                "cmd" | "command" | "⌘" => chord.command = true,
                "shift" | "⇧" => chord.shift = true,
                "opt" | "option" | "alt" | "⌥" => chord.option = true,
                "ctrl" | "control" | "⌃" => chord.control = true,
                "space" | "spacebar" => {
                    set_key(&mut key, HotkeyKey::Space, &token)?;
                }
                other => {
                    let mut chars = other.chars();
                    match (chars.next(), chars.next()) {
                        (Some(letter), None) if letter.is_ascii_alphabetic() => {
                            set_key(
                                &mut key,
                                HotkeyKey::Letter(letter.to_ascii_uppercase()),
                                &token,
                            )?;
                        }
                        _ => {
                            // A glyph token we already peeled would not reach
                            // here; anything else is either an unknown modifier
                            // or an unsupported key.
                            if looks_like_modifier(other) {
                                return Err(ChordError::UnknownModifier(token));
                            }
                            return Err(ChordError::UnsupportedKey(token));
                        }
                    }
                }
            }
        }

        let Some((key, _)) = key else {
            return Err(ChordError::MissingKey);
        };
        chord.key = key;
        chord.validate()?;
        Ok(chord)
    }

    /// The chord's grammar rules beyond parsing (also applied by `parse`).
    pub fn validate(&self) -> Result<(), ChordError> {
        if let HotkeyKey::Letter(letter) = self.key {
            if !letter.is_ascii_alphabetic() || letter.is_ascii_lowercase() {
                return Err(ChordError::UnsupportedKey(letter.to_string()));
            }
        }
        if !(self.command || self.option || self.control) {
            return if self.shift {
                Err(ChordError::ShiftOnly)
            } else {
                Err(ChordError::NoModifier)
            };
        }
        Ok(())
    }

    /// The modifier run in macOS glyph order (`⌘⇧`).
    pub fn modifiers_label(&self) -> String {
        let mut label = String::new();
        if self.control {
            label.push('⌃');
        }
        if self.option {
            label.push('⌥');
        }
        if self.shift {
            label.push('⇧');
        }
        if self.command {
            label.push('⌘');
        }
        label
    }

    /// Modifier prefix formatted for `platform` (`⇧⌘` on macOS, `Ctrl+Shift+`
    /// on Windows/Linux).
    pub fn modifiers_label_for(&self, platform: HotkeyPlatform) -> String {
        if platform == HotkeyPlatform::MacOs {
            return self.modifiers_label();
        }
        let mut parts: Vec<&'static str> = Vec::new();
        if self.control {
            parts.push("Ctrl");
        }
        if self.option {
            parts.push("Alt");
        }
        if self.shift {
            parts.push("Shift");
        }
        if self.command {
            parts.push(match platform {
                HotkeyPlatform::Windows => "Win",
                HotkeyPlatform::Linux => "Super",
                HotkeyPlatform::MacOs => "Cmd",
            });
        }
        if parts.is_empty() {
            String::new()
        } else {
            format!("{}+", parts.join("+"))
        }
    }

    /// The full displayed chord (`⌘⇧Space`).
    pub fn label(&self) -> String {
        format!("{}{}", self.modifiers_label(), self.key.label())
    }

    /// Full chord label formatted for `platform` (`⇧⌘Space` on macOS,
    /// `Ctrl+Shift+Space` on Windows/Linux).
    pub fn label_for(&self, platform: HotkeyPlatform) -> String {
        format!("{}{}", self.modifiers_label_for(platform), self.key.label())
    }

    /// The canonical Settings spelling (`cmd+shift+space`, `cmd+shift+r`).
    pub fn canonical(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if self.command {
            parts.push("cmd".to_string());
        }
        if self.shift {
            parts.push("shift".to_string());
        }
        if self.option {
            parts.push("opt".to_string());
        }
        if self.control {
            parts.push("ctrl".to_string());
        }
        match self.key {
            HotkeyKey::Letter(letter) => parts.push(letter.to_ascii_lowercase().to_string()),
            HotkeyKey::Space => parts.push("space".to_string()),
        }
        parts.join("+")
    }
}

impl fmt::Display for HotkeyChord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.label())
    }
}

fn looks_like_modifier(token: &str) -> bool {
    matches!(
        token,
        "fn" | "function" | "hyper" | "meh" | "super" | "win" | "meta"
    )
}

fn set_key(
    slot: &mut Option<(HotkeyKey, String)>,
    key: HotkeyKey,
    original: &str,
) -> Result<(), ChordError> {
    if let Some((_, previous)) = slot {
        return Err(ChordError::MultipleKeys(
            previous.clone(),
            original.to_string(),
        ));
    }
    *slot = Some((key, original.to_string()));
    Ok(())
}

/// A chord the **system** owns on `platform`. Registration refuses these
/// before touching the OS hotkey API, with the owner named so Settings can say why.
pub fn reserved_by_system_for(
    chord: &HotkeyChord,
    platform: HotkeyPlatform,
) -> Option<&'static str> {
    use HotkeyKey::{Letter, Space};
    match platform {
        HotkeyPlatform::MacOs => match (
            chord.key,
            chord.command,
            chord.shift,
            chord.option,
            chord.control,
        ) {
            // Spotlight.
            (Space, true, false, false, false) => Some("Spotlight search"),
            // Emoji & Symbols / Character Viewer.
            (Space, true, false, false, true) => Some("Emoji & Symbols"),
            // Log Out (the confirming variant; ⌘⌥⇧Q logs out immediately and is
            // not expressible with this key set because it needs Q — it is).
            (Letter('Q'), true, true, false, false) => Some("Log Out"),
            // Force Quit is ⌘⌥Esc — Escape is not an accepted key here.
            _ => None,
        },
        HotkeyPlatform::Windows => match (
            chord.key,
            chord.command,
            chord.shift,
            chord.option,
            chord.control,
        ) {
            // Win+L locks the workstation; Win+D toggles desktop; Win+Space
            // switches input language; Win+E opens Explorer; Win+R opens Run;
            // Win+V opens clipboard history; Win+Shift+S opens Snipping Tool.
            (Letter('L'), true, false, false, false) => Some("Windows Lock Screen (Win+L)"),
            (Letter('D'), true, false, false, false) => Some("Windows Show Desktop (Win+D)"),
            (Space, true, false, false, false) => Some("Windows Input Switcher (Win+Space)"),
            (Letter('E'), true, false, false, false) => Some("Windows File Explorer (Win+E)"),
            (Letter('R'), true, false, false, false) => Some("Windows Run (Win+R)"),
            (Letter('V'), true, false, false, false) => Some("Windows Clipboard History (Win+V)"),
            (Letter('S'), true, true, false, false) => Some("Windows Snipping Tool (Win+Shift+S)"),
            _ => None,
        },
        HotkeyPlatform::Linux => None,
    }
}

/// A chord the **system** owns. Registration refuses these before touching
/// Carbon, with the owner named so Settings can say why.
pub fn reserved_by_system(chord: &HotkeyChord) -> Option<&'static str> {
    reserved_by_system_for(chord, HotkeyPlatform::MacOs)
}

/// A chord **Suramak's own menu or desktop shortcuts** own on `platform`.
/// A global hotkey on one of these would intercept Suramak's own actions everywhere.
pub fn reserved_by_app_for(chord: &HotkeyChord, platform: HotkeyPlatform) -> Option<&'static str> {
    use HotkeyKey::Letter;
    match platform {
        HotkeyPlatform::MacOs => match (
            chord.key,
            chord.command,
            chord.shift,
            chord.option,
            chord.control,
        ) {
            (Letter('Q'), true, false, false, false) => Some("Suramak's Quit (⌘Q)"),
            (Letter('W'), true, false, false, false) => Some("Suramak's Close Window (⌘W)"),
            (Letter('H'), true, false, false, false) => Some("Suramak's Hide (⌘H)"),
            (Letter('M'), true, false, false, false) => Some("Suramak's Minimize (⌘M)"),
            _ => None,
        },
        HotkeyPlatform::Windows | HotkeyPlatform::Linux => match (
            chord.key,
            chord.command,
            chord.shift,
            chord.option,
            chord.control,
        ) {
            (Letter('Q'), false, false, false, true) => Some("Suramak's Quit (Ctrl+Q)"),
            (Letter('R'), false, false, false, true) => Some("Suramak's Record (Ctrl+R)"),
            (Letter('E'), false, false, false, true) => Some("Suramak's Export (Ctrl+E)"),
            (Letter('S'), false, true, false, true) => Some("Suramak's Save (Ctrl+Shift+S)"),
            (Letter('M'), false, true, false, true) => Some("Suramak's Models (Ctrl+Shift+M)"),
            (Letter('Z'), false, false, false, true) => Some("Suramak's Undo (Ctrl+Z)"),
            (Letter('Z'), false, true, false, true) => Some("Suramak's Redo (Ctrl+Shift+Z)"),
            _ => None,
        },
    }
}

/// A chord **Suramak's own menu** owns (winit's standard macOS app menu). A
/// global hotkey on one of these would intercept the menu shortcut everywhere.
pub fn reserved_by_app(chord: &HotkeyChord) -> Option<&'static str> {
    reserved_by_app_for(chord, HotkeyPlatform::MacOs)
}

/// Common **application** shortcuts on `platform` that a global chord would
/// shadow. Not a registration refusal (another app may not even be installed):
/// Settings shows this as an advisory next to the chord field.
pub fn advisory_collision_for(
    chord: &HotkeyChord,
    platform: HotkeyPlatform,
) -> Option<&'static str> {
    use HotkeyKey::Letter;
    match platform {
        HotkeyPlatform::MacOs => match (
            chord.key,
            chord.command,
            chord.shift,
            chord.option,
            chord.control,
        ) {
            (Letter('R'), true, true, false, false) => {
                Some("Safari's Reader and Chrome's hard reload (⌘⇧R)")
            }
            (Letter('S'), true, true, false, false) => Some("Save As (⌘⇧S) in most apps"),
            (Letter('V'), true, true, false, false) => Some("Paste and Match Style (⌘⇧V)"),
            (Letter('T'), true, true, false, false) => Some("Reopen Tab (⌘⇧T) in browsers"),
            _ => None,
        },
        HotkeyPlatform::Windows | HotkeyPlatform::Linux => match (
            chord.key,
            chord.command,
            chord.shift,
            chord.option,
            chord.control,
        ) {
            (Letter('R'), false, true, false, true) => {
                Some("Hard reload (Ctrl+Shift+R) in browsers")
            }
            (Letter('V'), false, true, false, true) => {
                Some("Paste without formatting (Ctrl+Shift+V)")
            }
            (Letter('T'), false, true, false, true) => {
                Some("Reopen Tab (Ctrl+Shift+T) in browsers")
            }
            _ => None,
        },
    }
}

/// Common **application** shortcuts that a global chord would shadow. Not a
/// registration refusal (another app may not even be installed): the Settings
/// section shows this as an advisory next to the chord field.
pub fn advisory_collision(chord: &HotkeyChord) -> Option<&'static str> {
    advisory_collision_for(chord, HotkeyPlatform::MacOs)
}

/// Errors from chord validation and hotkey registration.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HotkeyError {
    /// Global hotkeys require macOS Carbon, Windows `RegisterHotKey`, Linux X11,
    /// or Linux Wayland with `xdg-desktop-portal` `GlobalShortcuts`; this
    /// build/session cannot register one.
    #[error(
        "global hotkeys are not supported in this session (requires Carbon, RegisterHotKey, Linux X11, or Wayland GlobalShortcuts portal)"
    )]
    Unsupported,
    /// Carbon must be called on the OS main thread with a running event loop.
    #[error("global hotkeys must be registered on the OS main thread")]
    NotMainThread,
    /// The chord is parsed but invalid for a global hotkey.
    #[error("invalid hotkey: {0}")]
    Invalid(#[from] ChordError),
    /// The system owns this chord (see [`reserved_by_system`]).
    #[error("{chord} is reserved by the system ({owner})")]
    Reserved {
        chord: HotkeyChord,
        owner: &'static str,
    },
    /// Suramak's own menu owns this chord (see [`reserved_by_app`]).
    #[error("{chord} is used by {owner}")]
    AppReserved {
        chord: HotkeyChord,
        owner: &'static str,
    },
    /// Carbon reported `eventHotKeyExistsErr`: another registration (this app
    /// or another) already owns the chord.
    #[error("{chord} is already registered — choose a different chord")]
    Conflict { chord: HotkeyChord },
    /// A Carbon call returned a non-zero `OSStatus`.
    #[error("Carbon call {call} failed (OSStatus {status})")]
    Carbon { call: &'static str, status: i32 },
    /// A Win32 hotkey call failed with an unexpected error code.
    #[error("Win32 call {call} failed (code 0x{code:08x})")]
    Win32 { call: &'static str, code: u32 },
    /// An X11 protocol call failed while grabbing or listening for a hotkey.
    #[error("X11 call {call} failed ({detail})")]
    X11 { call: &'static str, detail: String },
    /// An `xdg-desktop-portal` `GlobalShortcuts` D-Bus call failed or was denied.
    #[error("Wayland GlobalShortcuts portal {call} failed ({detail})")]
    Portal { call: &'static str, detail: String },
}

/// The closure a hotkey fires. It must only post to the event loop (the M12
/// `EventLoopProxy` wake) — never block, never touch egui.
pub type HotkeyHandler = Arc<dyn Fn() + Send + Sync + 'static>;

/// One backend registration handle. Opaque to callers; the fake backend in the
/// tests uses a counter.
#[doc(hidden)]
pub trait HotkeyBackend {
    type Handle: Copy + PartialEq + fmt::Debug;

    fn register(
        &mut self,
        chord: HotkeyChord,
        handler: HotkeyHandler,
    ) -> Result<Self::Handle, HotkeyError>;

    fn unregister(&mut self, handle: Self::Handle);
}

/// A live global hotkey. At most one chord is registered at a time; changing
/// the chord unregisters the old one first (OS hotkey APIs have no atomic
/// replace) and restores it if the new chord is refused. Dropping the value
/// unregisters.
pub struct HotkeyRegistration<B: HotkeyBackend = platform::Platform> {
    backend: B,
    handler: HotkeyHandler,
    platform: HotkeyPlatform,
    current: Option<(HotkeyChord, B::Handle)>,
}

impl<B: HotkeyBackend> HotkeyRegistration<B> {
    #[allow(dead_code)]
    fn with_backend(backend: B, handler: HotkeyHandler) -> Self {
        Self::with_backend_for(backend, handler, HotkeyPlatform::MacOs)
    }

    fn with_backend_for(backend: B, handler: HotkeyHandler, platform: HotkeyPlatform) -> Self {
        Self {
            backend,
            handler,
            platform,
            current: None,
        }
    }

    /// The chord currently registered, if any.
    pub fn chord(&self) -> Option<HotkeyChord> {
        self.current.as_ref().map(|(chord, _)| *chord)
    }

    /// Registers `chord`, replacing the current one. The old registration is
    /// removed **before** the new one is attempted; if the new chord is
    /// refused (system-reserved, already registered, invalid), the old chord is
    /// re-registered so a failed Settings edit never disables dictation.
    pub fn change(&mut self, chord: HotkeyChord) -> Result<(), HotkeyError> {
        chord.validate()?;
        if let Some(owner) = reserved_by_system_for(&chord, self.platform) {
            return Err(HotkeyError::Reserved { chord, owner });
        }
        if let Some(owner) = reserved_by_app_for(&chord, self.platform) {
            return Err(HotkeyError::AppReserved { chord, owner });
        }
        if self.chord() == Some(chord) {
            return Ok(());
        }
        let previous = self.current.take();
        if let Some((_, handle)) = previous {
            self.backend.unregister(handle);
        }
        match self.backend.register(chord, Arc::clone(&self.handler)) {
            Ok(handle) => {
                self.current = Some((chord, handle));
                Ok(())
            }
            Err(err) => {
                // Best-effort restore: a backend that cannot re-register the
                // old chord leaves dictation unbound and the error says why.
                if let Some((old_chord, _)) = previous {
                    if let Ok(handle) = self.backend.register(old_chord, Arc::clone(&self.handler))
                    {
                        self.current = Some((old_chord, handle));
                    }
                }
                Err(err)
            }
        }
    }

    /// Unregisters. Idempotent (an empty slot is a no-op) and also run by
    /// `Drop`, so every teardown path — HUD disabled, chord changed, app quit —
    /// releases the OS hotkey registration exactly once.
    pub fn unregister(mut self) {
        self.clear();
    }

    fn clear(&mut self) {
        if let Some((_, handle)) = self.current.take() {
            self.backend.unregister(handle);
        }
    }
}

impl<B: HotkeyBackend> Drop for HotkeyRegistration<B> {
    fn drop(&mut self) {
        self.clear();
    }
}

/// Registers `chord` with the platform backend (Carbon on macOS,
/// `RegisterHotKey` on Windows). On unsupported platforms it returns
/// [`HotkeyError::Unsupported`] without side effects. The handler may be
/// called from a background message-pump thread on Windows.
pub fn register_hotkey(
    chord: HotkeyChord,
    handler: HotkeyHandler,
) -> Result<HotkeyRegistration, HotkeyError> {
    let mut registration = HotkeyRegistration::with_backend_for(
        platform::Platform::new(),
        handler,
        HotkeyPlatform::current(),
    );
    registration.change(chord)?;
    Ok(registration)
}

#[cfg(target_os = "macos")]
mod platform {
    //! Hand-written Carbon bindings. No crate: `Carbon.framework` has shipped
    //! `RegisterEventHotKey` since Mac OS X 10.0 and the ABI below is the
    //! documented `CarbonEvents.h` shape.
    use std::ffi::c_void;
    use std::ptr;
    use std::sync::{Mutex, OnceLock};

    use super::{HotkeyChord, HotkeyError, HotkeyHandler};

    type OsStatus = i32;
    type EventRef = *mut c_void;
    type EventTargetRef = *mut c_void;
    type EventHandlerRef = *mut c_void;
    type EventHandlerCallRef = *mut c_void;
    type EventHotKeyRef = *mut c_void;

    /// `EventHotKeyID { OSType signature; UInt32 id; }`.
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct EventHotKeyID {
        signature: u32,
        id: u32,
    }

    /// `EventTypeSpec { UInt32 eventClass; UInt32 eventKind; }`.
    #[repr(C)]
    struct EventTypeSpec {
        event_class: u32,
        event_kind: u32,
    }

    type EventHandlerProcPtr =
        Option<unsafe extern "C" fn(EventHandlerCallRef, EventRef, *mut c_void) -> OsStatus>;

    #[link(name = "Carbon", kind = "framework")]
    unsafe extern "C" {
        fn GetApplicationEventTarget() -> EventTargetRef;
        fn RegisterEventHotKey(
            in_hot_key_code: u32,
            in_hot_key_modifiers: u32,
            in_hot_key_id: EventHotKeyID,
            in_target: EventTargetRef,
            in_options: u32,
            out_ref: *mut EventHotKeyRef,
        ) -> OsStatus;
        fn UnregisterEventHotKey(in_hot_key: EventHotKeyRef) -> OsStatus;
        fn InstallEventHandler(
            in_target: EventTargetRef,
            in_handler: EventHandlerProcPtr,
            in_num_types: usize,
            in_list: *const EventTypeSpec,
            in_user_data: *mut c_void,
            out_ref: *mut EventHandlerRef,
        ) -> OsStatus;
        fn RemoveEventHandler(in_handler: EventHandlerRef) -> OsStatus;
    }

    // CarbonEvents.h `kEventClassKeyboard` / `kEventHotKeyPressed`.
    const K_EVENT_CLASS_KEYBOARD: u32 = fourcc(*b"keyb");
    const K_EVENT_HOT_KEY_PRESSED: u32 = 5;
    // Carbon modifier masks (Events.h): cmdKey, shiftKey, optionKey, controlKey.
    const CMD_KEY: u32 = 0x0100;
    const SHIFT_KEY: u32 = 0x0200;
    const OPTION_KEY: u32 = 0x0800;
    const CONTROL_KEY: u32 = 0x1000;
    /// `eventHotKeyExistsErr` (CarbonEvents.h) — the chord is already owned.
    const EVENT_HOT_KEY_EXISTS_ERR: i32 = -9878;
    /// Four-char signature for this app's one hotkey (`'SurK'`).
    const SIGNATURE: u32 = fourcc(*b"SurK");

    const fn fourcc(bytes: [u8; 4]) -> u32 {
        u32::from_be_bytes(bytes)
    }

    /// The single Carbon callback slot. A `Mutex` (not a lock-free cell) is
    /// deliberate: the callback runs on the main thread, registration and
    /// teardown run on the main thread too, so contention is nil and the
    /// `Mutex` keeps the unsafety in one place.
    static HANDLER: Mutex<Option<HotkeyHandler>> = Mutex::new(None);
    /// Serialises registration/teardown if a caller ever gets clever; the
    /// manager itself already holds one slot.
    static REGISTRATION: OnceLock<Mutex<()>> = OnceLock::new();

    fn registration_lock() -> &'static Mutex<()> {
        REGISTRATION.get_or_init(|| Mutex::new(()))
    }

    unsafe extern "C" fn hotkey_event_handler(
        _call: EventHandlerCallRef,
        _event: EventRef,
        _user_data: *mut c_void,
    ) -> OsStatus {
        let handler = HANDLER.lock().ok().and_then(|slot| slot.clone());
        if let Some(handler) = handler {
            // The handler is ours (a non-blocking EventLoopProxy send). A panic
            // must never unwind through Carbon's C frames.
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| handler()));
        }
        0
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Handle {
        hotkey: usize,
        event_handler: usize,
    }

    pub struct Platform {
        _private: (),
    }

    impl Platform {
        pub fn new() -> Self {
            Self { _private: () }
        }
    }

    impl Default for Platform {
        fn default() -> Self {
            Self::new()
        }
    }

    impl super::HotkeyBackend for Platform {
        type Handle = Handle;

        fn register(
            &mut self,
            chord: HotkeyChord,
            handler: HotkeyHandler,
        ) -> Result<Self::Handle, HotkeyError> {
            if objc2::MainThreadMarker::new().is_none() {
                return Err(HotkeyError::NotMainThread);
            }
            let code = chord.key.carbon_code().ok_or_else(|| {
                HotkeyError::Invalid(super::ChordError::UnsupportedKey(chord.key.label()))
            })?;
            let mut modifiers = 0u32;
            if chord.command {
                modifiers |= CMD_KEY;
            }
            if chord.shift {
                modifiers |= SHIFT_KEY;
            }
            if chord.option {
                modifiers |= OPTION_KEY;
            }
            if chord.control {
                modifiers |= CONTROL_KEY;
            }

            let _guard = registration_lock()
                .lock()
                .map_err(|_| HotkeyError::Carbon {
                    call: "hotkey registration lock",
                    status: -1,
                })?;
            if HANDLER.lock().map(|slot| slot.is_some()).unwrap_or(false) {
                return Err(HotkeyError::Conflict { chord });
            }
            if let Ok(mut slot) = HANDLER.lock() {
                *slot = Some(handler);
            }

            let spec = EventTypeSpec {
                event_class: K_EVENT_CLASS_KEYBOARD,
                event_kind: K_EVENT_HOT_KEY_PRESSED,
            };
            let mut event_handler: EventHandlerRef = ptr::null_mut();
            let status = unsafe {
                InstallEventHandler(
                    GetApplicationEventTarget(),
                    Some(hotkey_event_handler),
                    1,
                    &spec,
                    ptr::null_mut(),
                    &mut event_handler,
                )
            };
            if status != 0 {
                clear_handler();
                return Err(HotkeyError::Carbon {
                    call: "InstallEventHandler",
                    status,
                });
            }

            let mut hotkey: EventHotKeyRef = ptr::null_mut();
            let id = EventHotKeyID {
                signature: SIGNATURE,
                id: 1,
            };
            let status = unsafe {
                RegisterEventHotKey(
                    code,
                    modifiers,
                    id,
                    GetApplicationEventTarget(),
                    0,
                    &mut hotkey,
                )
            };
            if status != 0 {
                unsafe {
                    RemoveEventHandler(event_handler);
                }
                clear_handler();
                return if status == EVENT_HOT_KEY_EXISTS_ERR {
                    Err(HotkeyError::Conflict { chord })
                } else {
                    Err(HotkeyError::Carbon {
                        call: "RegisterEventHotKey",
                        status,
                    })
                };
            }

            Ok(Handle {
                hotkey: hotkey as usize,
                event_handler: event_handler as usize,
            })
        }

        fn unregister(&mut self, handle: Self::Handle) {
            let _guard = registration_lock().lock();
            unsafe {
                UnregisterEventHotKey(handle.hotkey as EventHotKeyRef);
                RemoveEventHandler(handle.event_handler as EventHandlerRef);
            }
            clear_handler();
        }
    }

    // `kEventClassKeyboard` is the class for hotkey presses; `kEventKind` 5 is
    // `kEventHotKeyPressed` (CarbonEvents.h).

    fn clear_handler() {
        if let Ok(mut slot) = HANDLER.lock() {
            *slot = None;
        }
    }
}

#[cfg(target_os = "windows")]
mod platform {
    //! Windows global hotkey backend built on `RegisterHotKey` and a dedicated
    //! message-pump thread (`GetMessageW` -> `WM_HOTKEY`).
    //!
    //! Win32 binds `RegisterHotKey(None, ...)` to the calling thread's message
    //! queue. Pumping on a dedicated worker thread avoids depending on the host
    //! event loop's lifecycle and keeps `register` / `unregister` deterministic
    //! in headless unit tests.

    use std::collections::HashMap;
    use std::panic::{catch_unwind, AssertUnwindSafe};
    use std::sync::mpsc::{self, Receiver, Sender};
    use std::thread::{self, JoinHandle};

    use windows::Win32::Foundation::{ERROR_HOTKEY_ALREADY_REGISTERED, LPARAM, WPARAM};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
        MOD_SHIFT, MOD_WIN, VK_SPACE,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetMessageW, PeekMessageW, PostThreadMessageW, MSG, PM_NOREMOVE, WM_APP, WM_HOTKEY, WM_QUIT,
    };

    use super::{HotkeyChord, HotkeyError, HotkeyHandler, HotkeyKey};

    const WM_HOTKEY_CMD: u32 = WM_APP + 1;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Handle(i32);

    enum Command {
        Register {
            id: i32,
            chord: HotkeyChord,
            handler: HotkeyHandler,
            reply: mpsc::SyncSender<Result<(), HotkeyError>>,
        },
        Unregister {
            id: i32,
            reply: mpsc::SyncSender<()>,
        },
    }

    struct Worker {
        thread_id: u32,
        cmd_tx: Sender<Command>,
        join: Option<JoinHandle<()>>,
    }

    pub struct Platform {
        next_id: i32,
        worker: Option<Worker>,
    }

    impl Platform {
        pub fn new() -> Self {
            Self {
                next_id: 1,
                worker: None,
            }
        }

        fn ensure_worker(&mut self) -> Result<&Worker, HotkeyError> {
            if self.worker.is_none() {
                let (cmd_tx, cmd_rx) = mpsc::channel();
                let (ready_tx, ready_rx) = mpsc::sync_channel(1);
                let join = thread::Builder::new()
                    .name("suramak-hotkey".to_string())
                    .spawn(move || pump_thread(ready_tx, cmd_rx))
                    .map_err(|_| HotkeyError::Win32 {
                        call: "thread::spawn",
                        code: 0,
                    })?;
                let thread_id = ready_rx.recv().map_err(|_| HotkeyError::Win32 {
                    call: "PeekMessageW",
                    code: 0,
                })?;
                self.worker = Some(Worker {
                    thread_id,
                    cmd_tx,
                    join: Some(join),
                });
            }
            Ok(self.worker.as_ref().expect("worker initialized above"))
        }
    }

    impl Default for Platform {
        fn default() -> Self {
            Self::new()
        }
    }

    impl Drop for Platform {
        fn drop(&mut self) {
            if let Some(mut worker) = self.worker.take() {
                unsafe {
                    let _ = PostThreadMessageW(worker.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
                }
                drop(worker.cmd_tx);
                if let Some(join) = worker.join.take() {
                    let _ = join.join();
                }
            }
        }
    }

    impl super::HotkeyBackend for Platform {
        type Handle = Handle;

        fn register(
            &mut self,
            chord: HotkeyChord,
            handler: HotkeyHandler,
        ) -> Result<Self::Handle, HotkeyError> {
            let id = self.next_id;
            self.next_id = self.next_id.wrapping_add(1).max(1);
            let worker = self.ensure_worker()?;
            let (reply_tx, reply_rx) = mpsc::sync_channel(1);
            worker
                .cmd_tx
                .send(Command::Register {
                    id,
                    chord,
                    handler,
                    reply: reply_tx,
                })
                .map_err(|_| HotkeyError::Win32 {
                    call: "cmd_tx.send",
                    code: 0,
                })?;
            unsafe {
                let _ = PostThreadMessageW(worker.thread_id, WM_HOTKEY_CMD, WPARAM(0), LPARAM(0));
            }
            reply_rx.recv().map_err(|_| HotkeyError::Win32 {
                call: "RegisterHotKey",
                code: 0,
            })??;
            Ok(Handle(id))
        }

        fn unregister(&mut self, handle: Self::Handle) {
            let Some(worker) = self.worker.as_ref() else {
                return;
            };
            let (reply_tx, reply_rx) = mpsc::sync_channel(1);
            if worker
                .cmd_tx
                .send(Command::Unregister {
                    id: handle.0,
                    reply: reply_tx,
                })
                .is_ok()
            {
                unsafe {
                    let _ =
                        PostThreadMessageW(worker.thread_id, WM_HOTKEY_CMD, WPARAM(0), LPARAM(0));
                }
                let _ = reply_rx.recv();
            }
        }
    }

    fn chord_to_win32(chord: HotkeyChord) -> (HOT_KEY_MODIFIERS, u32) {
        let mut mods = MOD_NOREPEAT;
        if chord.command {
            mods |= MOD_WIN;
        }
        if chord.shift {
            mods |= MOD_SHIFT;
        }
        if chord.option {
            mods |= MOD_ALT;
        }
        if chord.control {
            mods |= MOD_CONTROL;
        }
        let vk = match chord.key {
            HotkeyKey::Letter(ch) => u32::from(ch.to_ascii_uppercase() as u8),
            HotkeyKey::Space => u32::from(VK_SPACE.0),
        };
        (mods, vk)
    }

    fn drain_commands(cmd_rx: &Receiver<Command>, active: &mut HashMap<i32, HotkeyHandler>) {
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                Command::Register {
                    id,
                    chord,
                    handler,
                    reply,
                } => {
                    let (mods, vk) = chord_to_win32(chord);
                    let result = unsafe { RegisterHotKey(None, id, mods, vk) };
                    let mapped = match result {
                        Ok(()) => {
                            active.insert(id, handler);
                            Ok(())
                        }
                        Err(err) => {
                            if err.code() == ERROR_HOTKEY_ALREADY_REGISTERED.to_hresult() {
                                Err(HotkeyError::Conflict { chord })
                            } else {
                                Err(HotkeyError::Win32 {
                                    call: "RegisterHotKey",
                                    code: err.code().0 as u32,
                                })
                            }
                        }
                    };
                    let _ = reply.send(mapped);
                }
                Command::Unregister { id, reply } => {
                    active.remove(&id);
                    unsafe {
                        let _ = UnregisterHotKey(None, id);
                    }
                    let _ = reply.send(());
                }
            }
        }
    }

    fn pump_thread(ready_tx: mpsc::SyncSender<u32>, cmd_rx: Receiver<Command>) {
        let mut msg = MSG::default();
        // Force creation of this thread's message queue before publishing the
        // thread ID so PostThreadMessageW cannot race startup.
        unsafe {
            let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
        }
        let tid = unsafe { GetCurrentThreadId() };
        if ready_tx.send(tid).is_err() {
            return;
        }

        let mut active: HashMap<i32, HotkeyHandler> = HashMap::new();
        loop {
            drain_commands(&cmd_rx, &mut active);
            let ret = unsafe { GetMessageW(&mut msg, None, 0, 0) };
            if ret.0 <= 0 {
                break;
            }
            if msg.message == WM_HOTKEY_CMD {
                drain_commands(&cmd_rx, &mut active);
            } else if msg.message == WM_HOTKEY {
                let id = msg.wParam.0 as i32;
                if let Some(handler) = active.get(&id).cloned() {
                    let _ = catch_unwind(AssertUnwindSafe(|| handler()));
                }
            }
        }

        for id in active.keys().copied() {
            unsafe {
                let _ = UnregisterHotKey(None, id);
            }
        }
    }
}

#[cfg(target_os = "linux")]
mod platform {
    //! Linux global hotkey backend:
    //! - X11 sessions: pure-Rust `x11rb` (`GrabKey` / `UngrabKey` across
    //!   CapsLock + NumLock modifier variants).
    //! - Native Wayland sessions (M31.4): permission-aware
    //!   `org.freedesktop.portal.GlobalShortcuts` over session D-Bus (`zbus`,
    //!   zero privileged `uinput`).
    //! - Headless or Wayland desktops without the `GlobalShortcuts` portal
    //!   honestly return [`HotkeyError::Unsupported`].

    use std::collections::HashMap;
    use std::panic::{catch_unwind, AssertUnwindSafe};
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::Arc;
    use std::thread::{self, JoinHandle};

    use x11rb::connection::Connection;
    use x11rb::errors::ReplyError;
    use x11rb::protocol::xproto::{
        ClientMessageEvent, ConnectionExt, CreateWindowAux, EventMask, GrabMode, ModMask,
        WindowClass,
    };
    use x11rb::protocol::{ErrorKind, Event};
    use x11rb::rust_connection::RustConnection;
    use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};

    use super::{
        detect_wayland_session, select_linux_hotkey_session, x11_keysym, x11_lock_variants,
        x11_mod_bits, xdg_portal_trigger, HotkeyChord, HotkeyError, HotkeyHandler,
        LinuxHotkeySession, X11_MOD_MASK_RELEVANT,
    };

    const PORTAL_DEST: &str = "org.freedesktop.portal.Desktop";
    const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
    const PORTAL_IFACE: &str = "org.freedesktop.portal.GlobalShortcuts";
    const REQUEST_IFACE: &str = "org.freedesktop.portal.Request";
    const SESSION_IFACE: &str = "org.freedesktop.portal.Session";
    const SHORTCUT_ID: &str = "dictate";

    static PORTAL_TOKEN_SEQ: AtomicU64 = AtomicU64::new(1);

    /// Checks whether `org.freedesktop.portal.GlobalShortcuts` is exposed on the
    /// active session D-Bus (version >= 1). Fails fast to `false` when no session
    /// bus or portal daemon is running.
    fn portal_global_shortcuts_available() -> bool {
        let Ok(conn) = zbus::blocking::Connection::session() else {
            return false;
        };
        let Ok(proxy) = zbus::blocking::Proxy::new(&conn, PORTAL_DEST, PORTAL_PATH, PORTAL_IFACE)
        else {
            return false;
        };
        matches!(proxy.get_property::<u32>("version"), Ok(ver) if ver >= 1)
    }

    pub(super) fn detect_linux_session() -> LinuxHotkeySession {
        let display = std::env::var("DISPLAY").ok();
        let wayland = std::env::var("WAYLAND_DISPLAY").ok();
        let xdg_type = std::env::var("XDG_SESSION_TYPE").ok();
        let portal_ok = if detect_wayland_session(wayland.as_deref(), xdg_type.as_deref()) {
            portal_global_shortcuts_available()
        } else {
            false
        };
        select_linux_hotkey_session(
            display.as_deref(),
            wayland.as_deref(),
            xdg_type.as_deref(),
            portal_ok,
        )
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Handle(u64);

    struct ActiveX11Grab {
        conn: Arc<RustConnection>,
        root: u32,
        keycode: u8,
        base_mods: u16,
        wake_win: u32,
        wake_atom: u32,
        join: Option<JoinHandle<()>>,
    }

    impl ActiveX11Grab {
        fn teardown(&mut self) {
            for mods in x11_lock_variants(self.base_mods) {
                let _ = self
                    .conn
                    .ungrab_key(self.keycode, self.root, ModMask::from(mods));
            }
            let wake_msg = ClientMessageEvent::new(32, self.wake_win, self.wake_atom, [0u32; 5]);
            let _ = self
                .conn
                .send_event(false, self.wake_win, EventMask::NO_EVENT, wake_msg);
            let _ = self.conn.flush();
            if let Some(join) = self.join.take() {
                let _ = join.join();
            }
            let _ = self.conn.destroy_window(self.wake_win);
            let _ = self.conn.flush();
        }
    }

    struct ActivePortalSession {
        conn: Option<zbus::blocking::Connection>,
        session_handle: String,
        stop: Arc<AtomicBool>,
        join: Option<JoinHandle<()>>,
    }

    impl ActivePortalSession {
        fn teardown(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            if let Some(conn) = self.conn.take() {
                if let Ok(session_proxy) = zbus::blocking::Proxy::new(
                    &conn,
                    PORTAL_DEST,
                    self.session_handle.as_str(),
                    SESSION_IFACE,
                ) {
                    let _: Result<(), _> = session_proxy.call("Close", &());
                }
                let _ = conn.close();
            }
            if let Some(join) = self.join.take() {
                let _ = join.join();
            }
        }
    }

    enum ActiveBackend {
        X11(ActiveX11Grab),
        Portal(ActivePortalSession),
    }

    struct ActiveGrab {
        id: u64,
        backend: ActiveBackend,
    }

    impl ActiveGrab {
        fn teardown(&mut self) {
            match &mut self.backend {
                ActiveBackend::X11(grab) => grab.teardown(),
                ActiveBackend::Portal(session) => session.teardown(),
            }
        }
    }

    pub struct Platform {
        next_id: u64,
        active: Option<ActiveGrab>,
    }

    impl Platform {
        pub fn new() -> Self {
            Self {
                next_id: 1,
                active: None,
            }
        }
    }

    impl Default for Platform {
        fn default() -> Self {
            Self::new()
        }
    }

    impl Drop for Platform {
        fn drop(&mut self) {
            if let Some(mut grab) = self.active.take() {
                grab.teardown();
            }
        }
    }

    fn resolve_keycode(conn: &RustConnection, keysym: u32) -> Result<u8, HotkeyError> {
        let setup = conn.setup();
        let min_kc = setup.min_keycode;
        let max_kc = setup.max_keycode;
        let count = max_kc.saturating_sub(min_kc).saturating_add(1);
        let reply = conn
            .get_keyboard_mapping(min_kc, count)
            .map_err(|err| HotkeyError::X11 {
                call: "GetKeyboardMapping",
                detail: err.to_string(),
            })?
            .reply()
            .map_err(|err| HotkeyError::X11 {
                call: "GetKeyboardMapping",
                detail: err.to_string(),
            })?;
        let per = usize::from(reply.keysyms_per_keycode);
        if per == 0 {
            return Err(HotkeyError::X11 {
                call: "GetKeyboardMapping",
                detail: "keysyms_per_keycode is 0".to_string(),
            });
        }
        let upper = if (b'a' as u32..=b'z' as u32).contains(&keysym) {
            keysym - 32
        } else {
            keysym
        };
        for idx in 0..usize::from(count) {
            let start = idx * per;
            let end = (start + per).min(reply.keysyms.len());
            if reply.keysyms[start..end]
                .iter()
                .any(|sym| *sym == keysym || *sym == upper)
            {
                return Ok(min_kc + idx as u8);
            }
        }
        Err(HotkeyError::X11 {
            call: "GetKeyboardMapping",
            detail: format!("no X11 keycode mapped for keysym 0x{keysym:x}"),
        })
    }

    fn portal_request_path(
        conn: &zbus::blocking::Connection,
        token: &str,
    ) -> Result<String, HotkeyError> {
        let unique = conn.unique_name().ok_or_else(|| HotkeyError::Portal {
            call: "unique_name",
            detail: "D-Bus connection has no unique name".to_string(),
        })?;
        let sender = unique.as_str().trim_start_matches(':').replace('.', "_");
        Ok(format!(
            "/org/freedesktop/portal/desktop/request/{sender}/{token}"
        ))
    }

    fn extract_session_handle(results: &HashMap<String, OwnedValue>) -> Option<String> {
        let val = results.get("session_handle")?;
        if let Ok(s) = String::try_from(val.clone()) {
            return Some(s);
        }
        OwnedObjectPath::try_from(val.clone())
            .ok()
            .map(|p| p.as_str().to_string())
    }

    fn register_wayland_portal(
        chord: HotkeyChord,
        handler: HotkeyHandler,
    ) -> Result<ActivePortalSession, HotkeyError> {
        let conn = zbus::blocking::Connection::session().map_err(|err| HotkeyError::Portal {
            call: "Connection::session",
            detail: err.to_string(),
        })?;
        let portal = zbus::blocking::Proxy::new(&conn, PORTAL_DEST, PORTAL_PATH, PORTAL_IFACE)
            .map_err(|err| HotkeyError::Portal {
                call: "Proxy::new",
                detail: err.to_string(),
            })?;

        let pid = std::process::id();
        let seq = PORTAL_TOKEN_SEQ.fetch_add(1, Ordering::Relaxed);
        let create_token = format!("suramak_create_{pid}_{seq}");
        let session_token = format!("suramak_session_{pid}_{seq}");
        let create_req_path = portal_request_path(&conn, &create_token)?;

        // Subscribe to CreateSession Response before invoking the method.
        let create_req =
            zbus::blocking::Proxy::new(&conn, PORTAL_DEST, create_req_path.as_str(), REQUEST_IFACE)
                .map_err(|err| HotkeyError::Portal {
                    call: "Request proxy (CreateSession)",
                    detail: err.to_string(),
                })?;
        let mut create_responses =
            create_req
                .receive_signal("Response")
                .map_err(|err| HotkeyError::Portal {
                    call: "receive_signal(CreateSession.Response)",
                    detail: err.to_string(),
                })?;

        let mut create_opts: HashMap<&str, Value<'_>> = HashMap::new();
        create_opts.insert("handle_token", Value::from(create_token.as_str()));
        create_opts.insert("session_handle_token", Value::from(session_token.as_str()));

        let _: OwnedObjectPath = portal
            .call("CreateSession", &(create_opts,))
            .map_err(|err| HotkeyError::Portal {
                call: "CreateSession",
                detail: err.to_string(),
            })?;

        let create_msg = create_responses.next().ok_or_else(|| HotkeyError::Portal {
            call: "CreateSession.Response",
            detail: "portal closed before replying to CreateSession".to_string(),
        })?;
        let (code, results): (u32, HashMap<String, OwnedValue>) =
            create_msg
                .body()
                .deserialize()
                .map_err(|err| HotkeyError::Portal {
                    call: "CreateSession.Response.deserialize",
                    detail: err.to_string(),
                })?;
        if code != 0 {
            return Err(HotkeyError::Portal {
                call: "CreateSession",
                detail: format!("portal refused session (response code {code})"),
            });
        }
        let session_handle =
            extract_session_handle(&results).ok_or_else(|| HotkeyError::Portal {
                call: "CreateSession",
                detail: "portal reply omitted session_handle".to_string(),
            })?;
        let session_obj_path =
            ObjectPath::try_from(session_handle.as_str()).map_err(|err| HotkeyError::Portal {
                call: "session_handle",
                detail: err.to_string(),
            })?;

        // Subscribe to Activated before binding shortcuts so early presses are not missed.
        let mut activated =
            portal
                .receive_signal("Activated")
                .map_err(|err| HotkeyError::Portal {
                    call: "receive_signal(Activated)",
                    detail: err.to_string(),
                })?;

        let bind_token = format!("suramak_bind_{pid}_{seq}");
        let bind_req_path = portal_request_path(&conn, &bind_token)?;
        let bind_req =
            zbus::blocking::Proxy::new(&conn, PORTAL_DEST, bind_req_path.as_str(), REQUEST_IFACE)
                .map_err(|err| HotkeyError::Portal {
                call: "Request proxy (BindShortcuts)",
                detail: err.to_string(),
            })?;
        let mut bind_responses =
            bind_req
                .receive_signal("Response")
                .map_err(|err| HotkeyError::Portal {
                    call: "receive_signal(BindShortcuts.Response)",
                    detail: err.to_string(),
                })?;

        let trigger = xdg_portal_trigger(chord);
        let mut shortcut_opts: HashMap<&str, Value<'_>> = HashMap::new();
        shortcut_opts.insert("description", Value::from("Toggle Suramak dictation HUD"));
        shortcut_opts.insert("preferred_trigger", Value::from(trigger.as_str()));
        let shortcuts: Vec<(&str, HashMap<&str, Value<'_>>)> = vec![(SHORTCUT_ID, shortcut_opts)];
        let mut bind_opts: HashMap<&str, Value<'_>> = HashMap::new();
        bind_opts.insert("handle_token", Value::from(bind_token.as_str()));

        let _: OwnedObjectPath = portal
            .call(
                "BindShortcuts",
                &(session_obj_path, shortcuts, "", bind_opts),
            )
            .map_err(|err| HotkeyError::Portal {
                call: "BindShortcuts",
                detail: err.to_string(),
            })?;

        let bind_msg = bind_responses.next().ok_or_else(|| HotkeyError::Portal {
            call: "BindShortcuts.Response",
            detail: "portal closed before replying to BindShortcuts".to_string(),
        })?;
        let (bind_code, _): (u32, HashMap<String, OwnedValue>) = bind_msg
            .body()
            .deserialize()
            .map_err(|err| HotkeyError::Portal {
                call: "BindShortcuts.Response.deserialize",
                detail: err.to_string(),
            })?;
        if bind_code != 0 {
            if let Ok(session_proxy) = zbus::blocking::Proxy::new(
                &conn,
                PORTAL_DEST,
                session_handle.as_str(),
                SESSION_IFACE,
            ) {
                let _: Result<(), _> = session_proxy.call("Close", &());
            }
            let detail = if bind_code == 1 {
                "user denied or cancelled the desktop shortcut permission prompt".to_string()
            } else {
                format!("portal rejected shortcut binding (response code {bind_code})")
            };
            return Err(HotkeyError::Portal {
                call: "BindShortcuts",
                detail,
            });
        }

        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let expected_session = session_handle.clone();
        let join = thread::Builder::new()
            .name("suramak-hotkey-wayland".to_string())
            .spawn(move || {
                for msg in activated.by_ref() {
                    if thread_stop.load(Ordering::Relaxed) {
                        break;
                    }
                    if let Ok((sig_session, shortcut_id, _timestamp, _options)) = msg
                        .body()
                        .deserialize::<(OwnedObjectPath, String, u64, HashMap<String, OwnedValue>)>(
                        )
                    {
                        if sig_session.as_str() == expected_session && shortcut_id == SHORTCUT_ID {
                            let _ = catch_unwind(AssertUnwindSafe(|| handler()));
                        }
                    }
                }
            })
            .map_err(|err| HotkeyError::Portal {
                call: "thread::spawn",
                detail: err.to_string(),
            })?;

        Ok(ActivePortalSession {
            conn: Some(conn),
            session_handle,
            stop,
            join: Some(join),
        })
    }

    fn register_x11(
        chord: HotkeyChord,
        handler: HotkeyHandler,
    ) -> Result<ActiveX11Grab, HotkeyError> {
        let (conn, screen_num) = RustConnection::connect(None).map_err(|err| HotkeyError::X11 {
            call: "connect",
            detail: err.to_string(),
        })?;
        let conn = Arc::new(conn);
        let root = conn.setup().roots[screen_num].root;
        let keycode = resolve_keycode(&conn, x11_keysym(chord.key))?;
        let base_mods = x11_mod_bits(chord);

        let mut grabbed = Vec::with_capacity(4);
        for mods in x11_lock_variants(base_mods) {
            let cookie = conn
                .grab_key(
                    false,
                    root,
                    ModMask::from(mods),
                    keycode,
                    GrabMode::ASYNC,
                    GrabMode::ASYNC,
                )
                .map_err(|err| HotkeyError::X11 {
                    call: "GrabKey",
                    detail: err.to_string(),
                })?;
            match cookie.check() {
                Ok(()) => grabbed.push(mods),
                Err(ReplyError::X11Error(err)) if err.error_kind == ErrorKind::Access => {
                    for prev in grabbed {
                        let _ = conn.ungrab_key(keycode, root, ModMask::from(prev));
                    }
                    let _ = conn.flush();
                    return Err(HotkeyError::Conflict { chord });
                }
                Err(err) => {
                    for prev in grabbed {
                        let _ = conn.ungrab_key(keycode, root, ModMask::from(prev));
                    }
                    let _ = conn.flush();
                    return Err(HotkeyError::X11 {
                        call: "GrabKey",
                        detail: err.to_string(),
                    });
                }
            }
        }

        let wake_win = conn.generate_id().map_err(|err| HotkeyError::X11 {
            call: "generate_id",
            detail: err.to_string(),
        })?;
        conn.create_window(
            0,
            wake_win,
            root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_ONLY,
            0,
            &CreateWindowAux::new(),
        )
        .map_err(|err| HotkeyError::X11 {
            call: "CreateWindow",
            detail: err.to_string(),
        })?;
        let wake_atom = conn
            .intern_atom(false, b"SURAMAK_HOTKEY_WAKE")
            .map_err(|err| HotkeyError::X11 {
                call: "InternAtom",
                detail: err.to_string(),
            })?
            .reply()
            .map_err(|err| HotkeyError::X11 {
                call: "InternAtom",
                detail: err.to_string(),
            })?
            .atom;
        conn.flush().map_err(|err| HotkeyError::X11 {
            call: "flush",
            detail: err.to_string(),
        })?;

        let thread_conn = Arc::clone(&conn);
        let join = thread::Builder::new()
            .name("suramak-hotkey-x11".to_string())
            .spawn(move || {
                while let Ok(event) = thread_conn.wait_for_event() {
                    match event {
                        Event::ClientMessage(msg)
                            if msg.window == wake_win && msg.type_ == wake_atom =>
                        {
                            break;
                        }
                        Event::KeyPress(ev)
                            if ev.detail == keycode
                                && (u16::from(ev.state) & X11_MOD_MASK_RELEVANT) == base_mods =>
                        {
                            let _ = catch_unwind(AssertUnwindSafe(|| handler()));
                        }
                        _ => {}
                    }
                }
            })
            .map_err(|err| HotkeyError::X11 {
                call: "thread::spawn",
                detail: err.to_string(),
            })?;

        Ok(ActiveX11Grab {
            conn,
            root,
            keycode,
            base_mods,
            wake_win,
            wake_atom,
            join: Some(join),
        })
    }

    impl super::HotkeyBackend for Platform {
        type Handle = Handle;

        fn register(
            &mut self,
            chord: HotkeyChord,
            handler: HotkeyHandler,
        ) -> Result<Self::Handle, HotkeyError> {
            let backend = match detect_linux_session() {
                LinuxHotkeySession::X11 => ActiveBackend::X11(register_x11(chord, handler)?),
                LinuxHotkeySession::WaylandPortal => {
                    ActiveBackend::Portal(register_wayland_portal(chord, handler)?)
                }
                LinuxHotkeySession::Unsupported => return Err(HotkeyError::Unsupported),
            };
            let id = self.next_id;
            self.next_id = self.next_id.wrapping_add(1).max(1);
            self.active = Some(ActiveGrab { id, backend });
            Ok(Handle(id))
        }

        fn unregister(&mut self, handle: Self::Handle) {
            if let Some(mut grab) = self.active.take() {
                if grab.id == handle.0 {
                    grab.teardown();
                } else {
                    self.active = Some(grab);
                }
            }
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
mod platform {
    //! Honest stub: this target has no global hotkey backend wired yet. The
    //! manager's state machine is still compiled and tested, and real
    //! registration returns [`HotkeyError::Unsupported`].

    use super::{HotkeyChord, HotkeyError, HotkeyHandler};

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Handle(());

    pub struct Platform {
        _private: (),
    }

    impl Platform {
        pub fn new() -> Self {
            Self { _private: () }
        }
    }

    impl Default for Platform {
        fn default() -> Self {
            Self::new()
        }
    }

    impl super::HotkeyBackend for Platform {
        type Handle = Handle;

        fn register(
            &mut self,
            _chord: HotkeyChord,
            _handler: HotkeyHandler,
        ) -> Result<Self::Handle, HotkeyError> {
            Err(HotkeyError::Unsupported)
        }

        fn unregister(&mut self, _handle: Self::Handle) {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    fn chord(text: &str) -> HotkeyChord {
        HotkeyChord::parse(text).expect("chord parses")
    }

    #[test]
    fn the_default_is_command_shift_space() {
        let default = HotkeyChord::default();
        // Apple's modifier order is ⌃⌥⇧⌘ (the prose in the workorder writes the
        // chord as ⌘⇧Space; both spell the same registration).
        assert_eq!(default.label(), "⇧⌘Space");
        assert_eq!(default.canonical(), "cmd+shift+space");
        assert_eq!(reserved_by_system(&default), None);
        assert_eq!(reserved_by_app(&default), None);
        assert_eq!(advisory_collision(&default), None);
    }

    #[test]
    fn the_settings_grammar_accepts_tokens_spaces_and_glyphs() {
        for text in [
            "cmd+shift+space",
            "⌘⇧Space",
            "CMD + SHIFT + SPACE",
            "  command shift space  ",
            "Shift+Cmd+Space",
        ] {
            assert_eq!(chord(text), DEFAULT_HOTKEY, "{text:?}");
        }
        assert_eq!(
            chord("⌘⇧R"),
            HotkeyChord {
                key: HotkeyKey::Letter('R'),
                command: true,
                shift: true,
                option: false,
                control: false,
            }
        );
        assert_eq!(chord("ctrl+opt+space").label(), "⌃⌥Space");
    }

    #[test]
    fn display_and_canonical_round_trip() {
        for text in [
            "cmd+shift+space",
            "cmd+shift+r",
            "ctrl+opt+a",
            "ctrl+shift+z",
        ] {
            let parsed = chord(text);
            assert_eq!(HotkeyChord::parse(&parsed.label()).unwrap(), parsed);
            assert_eq!(HotkeyChord::parse(&parsed.canonical()).unwrap(), parsed);
        }
    }

    #[test]
    fn shift_alone_is_not_a_global_chord() {
        let err = HotkeyChord::parse("shift+r").expect_err("shift-only is refused");
        assert_eq!(err, ChordError::ShiftOnly);
        assert!(err.to_string().contains("Shift alone"));
    }

    #[test]
    fn malformed_chords_report_the_grammar() {
        assert_eq!(HotkeyChord::parse(""), Err(ChordError::Empty));
        assert_eq!(HotkeyChord::parse("cmd+shift"), Err(ChordError::MissingKey));
        assert!(matches!(
            HotkeyChord::parse("cmd+r+s"),
            Err(ChordError::MultipleKeys(..))
        ));
        assert!(matches!(
            HotkeyChord::parse("hyper+r"),
            Err(ChordError::UnknownModifier(_))
        ));
        assert!(matches!(
            HotkeyChord::parse("cmd+escape"),
            Err(ChordError::UnsupportedKey(_))
        ));
        assert!(matches!(
            HotkeyChord::parse("cmd+1"),
            Err(ChordError::UnsupportedKey(_))
        ));
        assert_eq!(HotkeyChord::parse("r"), Err(ChordError::NoModifier));
    }

    #[test]
    fn system_and_app_reserved_chords_are_named() {
        assert_eq!(
            reserved_by_system(&chord("cmd+space")),
            Some("Spotlight search")
        );
        assert_eq!(
            reserved_by_system(&chord("ctrl+cmd+space")),
            Some("Emoji & Symbols")
        );
        assert_eq!(reserved_by_system(&chord("cmd+shift+q")), Some("Log Out"));
        assert_eq!(
            reserved_by_app(&chord("cmd+q")),
            Some("Suramak's Quit (⌘Q)")
        );
        assert_eq!(
            reserved_by_app(&chord("cmd+w")),
            Some("Suramak's Close Window (⌘W)")
        );
        // The chord the workorder offered as the alternative default really is
        // shadowed by two mainstream apps — the advisory says which.
        let reader = advisory_collision(&chord("cmd+shift+r")).expect("advisory");
        assert!(reader.contains("Safari's Reader"), "{reader}");
        assert!(reader.contains("Chrome"), "{reader}");
    }

    // ---- the registration state machine, with a fake Carbon ----------------

    #[derive(Default)]
    struct FakeBackend {
        log: Arc<Mutex<Vec<String>>>,
        next: u64,
        /// Return `Conflict` when this chord is registered.
        conflict: Option<HotkeyChord>,
        /// The most recently stored handler, for `press()` from a test clone.
        handler: Arc<Mutex<Option<HotkeyHandler>>>,
        unregisters: Arc<AtomicUsize>,
    }

    impl FakeBackend {
        fn with_conflict(conflict: HotkeyChord) -> Self {
            Self {
                conflict: Some(conflict),
                ..Self::default()
            }
        }
    }

    impl HotkeyBackend for FakeBackend {
        type Handle = u64;

        fn register(
            &mut self,
            chord: HotkeyChord,
            handler: HotkeyHandler,
        ) -> Result<Self::Handle, HotkeyError> {
            self.log
                .lock()
                .unwrap()
                .push(format!("register {}", chord.canonical()));
            if self.conflict == Some(chord) {
                return Err(HotkeyError::Conflict { chord });
            }
            self.next += 1;
            *self.handler.lock().unwrap() = Some(handler);
            Ok(self.next)
        }

        fn unregister(&mut self, handle: Self::Handle) {
            self.log
                .lock()
                .unwrap()
                .push(format!("unregister {handle}"));
            self.unregisters.fetch_add(1, Ordering::SeqCst);
            *self.handler.lock().unwrap() = None;
        }
    }

    fn fake() -> (HotkeyRegistration<FakeBackend>, Arc<Mutex<Vec<String>>>) {
        let backend = FakeBackend::default();
        let log = Arc::clone(&backend.log);
        (
            HotkeyRegistration::with_backend(backend, Arc::new(|| {})),
            log,
        )
    }

    #[test]
    fn a_chord_can_be_registered_and_changed_with_a_clean_unregister_first() {
        let (mut registration, log) = fake();
        assert_eq!(registration.chord(), None);
        registration.change(chord("cmd+shift+space")).unwrap();
        assert_eq!(registration.chord(), Some(chord("cmd+shift+space")));
        assert_eq!(log.lock().unwrap().as_slice(), ["register cmd+shift+space"]);

        registration.change(chord("cmd+shift+r")).unwrap();
        assert_eq!(registration.chord(), Some(chord("cmd+shift+r")));
        let log = log.lock().unwrap().clone();
        assert_eq!(
            log,
            [
                "register cmd+shift+space",
                "unregister 1",
                "register cmd+shift+r"
            ],
            "the old chord is unregistered before the new one is attempted"
        );
    }

    #[test]
    fn changing_to_the_same_chord_is_a_no_op() {
        let (mut registration, log) = fake();
        let chord = chord("cmd+shift+space");
        registration.change(chord).unwrap();
        log.lock().unwrap().clear();
        registration.change(chord).unwrap();
        assert!(log.lock().unwrap().is_empty());
    }

    #[test]
    fn a_refused_change_restores_the_previous_chord() {
        let backend = FakeBackend::with_conflict(chord("cmd+shift+k"));
        let log = Arc::clone(&backend.log);
        let mut registration = HotkeyRegistration::with_backend(backend, Arc::new(|| {}));
        registration.change(chord("cmd+shift+space")).unwrap();
        log.lock().unwrap().clear();

        let err = registration
            .change(chord("cmd+shift+k"))
            .expect_err("the conflicting chord is refused");
        assert_eq!(
            err,
            HotkeyError::Conflict {
                chord: chord("cmd+shift+k")
            }
        );
        assert_eq!(
            registration.chord(),
            Some(chord("cmd+shift+space")),
            "the previous chord is re-registered"
        );
        assert_eq!(
            log.lock().unwrap().as_slice(),
            [
                "unregister 1",
                "register cmd+shift+k",
                "register cmd+shift+space"
            ]
        );
    }

    #[test]
    fn system_and_app_reserved_chords_never_reach_the_backend() {
        let (mut registration, log) = fake();
        let err = registration.change(chord("cmd+space")).unwrap_err();
        assert!(matches!(err, HotkeyError::Reserved { .. }));
        let err = registration.change(chord("cmd+q")).unwrap_err();
        assert!(matches!(err, HotkeyError::AppReserved { .. }));
        assert!(log.lock().unwrap().is_empty());
    }

    #[test]
    fn unregister_releases_the_backend_once_and_drop_is_idempotent() {
        let backend = FakeBackend::default();
        let unregisters = Arc::clone(&backend.unregisters);
        let log = Arc::clone(&backend.log);
        {
            let mut registration = HotkeyRegistration::with_backend(backend, Arc::new(|| {}));
            registration.change(chord("cmd+shift+space")).unwrap();
            registration.unregister();
            assert_eq!(unregisters.load(Ordering::SeqCst), 1);
            // The value has been consumed; nothing else can run.
        }
        assert_eq!(unregisters.load(Ordering::SeqCst), 1);
        assert_eq!(
            log.lock().unwrap().as_slice().last().unwrap(),
            "unregister 1"
        );
    }

    #[test]
    fn dropping_a_live_registration_unregisters_it() {
        let backend = FakeBackend::default();
        let unregisters = Arc::clone(&backend.unregisters);
        {
            let mut registration = HotkeyRegistration::with_backend(backend, Arc::new(|| {}));
            registration.change(chord("cmd+shift+space")).unwrap();
            assert_eq!(unregisters.load(Ordering::SeqCst), 0);
        }
        assert_eq!(unregisters.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn the_handler_is_the_one_the_caller_passed_and_press_fires_it() {
        let backend = FakeBackend::default();
        let slot = Arc::clone(&backend.handler);
        let fired = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&fired);
        let mut registration = HotkeyRegistration::with_backend(
            backend,
            Arc::new(move || {
                counter.fetch_add(1, Ordering::SeqCst);
            }),
        );
        registration.change(chord("cmd+shift+space")).unwrap();
        // Fire the exact closure the backend stored (the Carbon handler does
        // the same thing from its C callback).
        let handler = slot.lock().unwrap().clone().expect("handler registered");
        handler();
        assert_eq!(fired.load(Ordering::SeqCst), 1);
        assert_eq!(registration.chord(), Some(chord("cmd+shift+space")));
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    #[test]
    fn registration_reports_unsupported_off_macos_and_windows() {
        match register_hotkey(chord("ctrl+shift+space"), Arc::new(|| {})) {
            Ok(_) => panic!("no global hotkey backend on this platform"),
            Err(err) => {
                assert_eq!(err, HotkeyError::Unsupported);
                assert!(err.to_string().contains("not supported"));
            }
        }
    }

    #[test]
    fn platform_labels_and_defaults_match_os_conventions() {
        assert_eq!(
            default_hotkey_for(HotkeyPlatform::MacOs).canonical(),
            "cmd+shift+space"
        );
        assert_eq!(
            default_hotkey_for(HotkeyPlatform::Windows).canonical(),
            "shift+ctrl+space"
        );
        assert_eq!(
            default_hotkey_for(HotkeyPlatform::Linux).canonical(),
            "shift+ctrl+space"
        );

        let desktop = DEFAULT_HOTKEY_DESKTOP;
        assert_eq!(desktop.label_for(HotkeyPlatform::MacOs), "⌃⇧Space");
        assert_eq!(
            desktop.label_for(HotkeyPlatform::Windows),
            "Ctrl+Shift+Space"
        );
        assert_eq!(desktop.label_for(HotkeyPlatform::Linux), "Ctrl+Shift+Space");

        let win_chord = chord("cmd+option+k");
        assert_eq!(win_chord.label_for(HotkeyPlatform::MacOs), "⌥⌘K");
        assert_eq!(win_chord.label_for(HotkeyPlatform::Windows), "Alt+Win+K");
    }

    #[test]
    fn windows_reserved_chords_reject_before_backend_and_allow_spotlight_chord() {
        let backend = FakeBackend::default();
        let log = Arc::clone(&backend.log);
        let mut reg =
            HotkeyRegistration::with_backend_for(backend, Arc::new(|| {}), HotkeyPlatform::Windows);

        // Windows shell shortcuts and Suramak desktop shortcuts are rejected.
        for blocked in ["cmd+l", "cmd+shift+s", "ctrl+q", "ctrl+r", "ctrl+shift+m"] {
            let err = reg.change(chord(blocked)).unwrap_err();
            assert!(
                matches!(
                    err,
                    HotkeyError::Reserved { .. } | HotkeyError::AppReserved { .. }
                ),
                "{blocked} should be refused on Windows, got {err:?}"
            );
        }
        assert!(log.lock().unwrap().is_empty());

        // Advisory collisions still register on Windows, with Windows phrasing.
        assert!(
            advisory_collision_for(&chord("ctrl+shift+r"), HotkeyPlatform::Windows)
                .unwrap()
                .contains("Ctrl+Shift+R")
        );
        // `cmd+space` is not Spotlight on Windows (it is Win+Space input switcher).
        assert!(
            reserved_by_system_for(&chord("cmd+space"), HotkeyPlatform::Windows)
                .unwrap()
                .contains("Win+Space")
        );

        reg.change(DEFAULT_HOTKEY_DESKTOP).unwrap();
        assert_eq!(reg.chord(), Some(DEFAULT_HOTKEY_DESKTOP));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_hotkey_registers_detects_conflict_and_unregisters() {
        let candidates = ["ctrl+alt+shift+k", "ctrl+alt+shift+j", "ctrl+alt+shift+y"];
        let mut chosen = None;
        let mut first_reg = None;
        for candidate in candidates {
            let c = chord(candidate);
            match register_hotkey(c, Arc::new(|| {})) {
                Ok(reg) => {
                    chosen = Some(c);
                    first_reg = Some(reg);
                    break;
                }
                Err(HotkeyError::Conflict { .. }) => continue,
                Err(err) => panic!("unexpected RegisterHotKey failure for {candidate}: {err}"),
            }
        }
        let target = chosen.expect("at least one test hotkey chord should be available");
        let first = first_reg.unwrap();
        assert_eq!(first.chord(), Some(target));

        let err = match register_hotkey(target, Arc::new(|| {})) {
            Ok(_) => panic!("duplicate registration of {target} must conflict"),
            Err(err) => err,
        };
        assert_eq!(err, HotkeyError::Conflict { chord: target });

        first.unregister();

        let re_registered =
            register_hotkey(target, Arc::new(|| {})).expect("unregistered chord should be free");
        assert_eq!(re_registered.chord(), Some(target));
        re_registered.unregister();
    }

    #[test]
    fn x11_session_detection_and_modifier_mapping_are_accurate() {
        // Pure X11 session supported; Wayland, XWayland, and headless report false.
        assert!(detect_x11_session(Some(":0"), None));
        assert!(detect_x11_session(Some(":99"), Some("")));
        assert!(!detect_x11_session(None, None));
        assert!(!detect_x11_session(Some(""), None));
        assert!(!detect_x11_session(None, Some("wayland-0")));
        assert!(!detect_x11_session(Some(":0"), Some("wayland-0")));

        // Keysym & modifier bits for Ctrl+Shift+Space and Super+Alt+K.
        assert_eq!(x11_keysym(HotkeyKey::Space), 0x0020);
        assert_eq!(x11_keysym(HotkeyKey::Letter('K')), b'k' as u32);
        let default_bits = x11_mod_bits(DEFAULT_HOTKEY_DESKTOP);
        assert_eq!(default_bits, X11_MOD_CONTROL | X11_MOD_SHIFT);
        let variants = x11_lock_variants(default_bits);
        assert_eq!(
            variants,
            [
                X11_MOD_CONTROL | X11_MOD_SHIFT,
                X11_MOD_CONTROL | X11_MOD_SHIFT | X11_MOD_LOCK,
                X11_MOD_CONTROL | X11_MOD_SHIFT | X11_MOD_NUM_LOCK,
                X11_MOD_CONTROL | X11_MOD_SHIFT | X11_MOD_LOCK | X11_MOD_NUM_LOCK,
            ]
        );
        let super_alt = x11_mod_bits(chord("cmd+option+k"));
        assert_eq!(super_alt, X11_MOD_SUPER | X11_MOD_ALT);

        #[cfg(any(target_os = "macos", target_os = "windows"))]
        assert!(hotkey_runtime_supported());
    }

    #[test]
    fn wayland_portal_session_selection_and_xdg_trigger_formatting() {
        assert!(detect_wayland_session(Some("wayland-0"), None));
        assert!(detect_wayland_session(None, Some("wayland")));
        assert!(detect_wayland_session(None, Some("Wayland")));
        assert!(!detect_wayland_session(None, Some("x11")));
        assert!(!detect_wayland_session(Some(""), None));

        // Pure X11 chooses X11 even if portal is absent.
        assert_eq!(
            select_linux_hotkey_session(Some(":0"), None, Some("x11"), false),
            LinuxHotkeySession::X11
        );
        // Wayland with portal available chooses WaylandPortal (even under XWayland DISPLAY).
        assert_eq!(
            select_linux_hotkey_session(Some(":0"), Some("wayland-0"), Some("wayland"), true),
            LinuxHotkeySession::WaylandPortal
        );
        // Wayland without portal daemon stays honestly Unsupported.
        assert_eq!(
            select_linux_hotkey_session(Some(":0"), Some("wayland-0"), Some("wayland"), false),
            LinuxHotkeySession::Unsupported
        );
        // Headless without DISPLAY or WAYLAND_DISPLAY stays Unsupported.
        assert_eq!(
            select_linux_hotkey_session(None, None, None, true),
            LinuxHotkeySession::Unsupported
        );

        // XDG Shortcuts Specification v1 preferred_trigger syntax.
        assert_eq!(
            xdg_portal_trigger(DEFAULT_HOTKEY_DESKTOP),
            "CTRL+SHIFT+space"
        );
        assert_eq!(xdg_portal_trigger(DEFAULT_HOTKEY), "SHIFT+LOGO+space");
        assert_eq!(xdg_portal_trigger(chord("cmd+option+k")), "ALT+LOGO+k");
        assert_eq!(
            xdg_portal_trigger(chord("ctrl+alt+shift+r")),
            "CTRL+ALT+SHIFT+r"
        );
    }
}
