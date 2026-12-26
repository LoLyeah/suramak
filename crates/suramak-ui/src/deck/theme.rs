//! Theme tokens + typography (M9a): ONE material ladder, TWO appearances.
//!
//! Typography follows the direction contract (`.impeccable/surface-brief-body.md`)
//! with one M20A amendment: macOS keeps the system faces (SF Pro / New York /
//! SF Mono, loaded from `/System/Library/Fonts` at runtime); every other
//! platform loads the five bundled OFL statics under `assets/fonts/` (Inter
//! 400/500/600, Newsreader 400, Geist Mono 400) so the phone no longer renders
//! egui's 2019 fallbacks. See [`crate::deck::fonts`] for the table.
//!
//! The M9a token ladder replaces the ad-hoc palette:
//!
//! * `window`  — the base: transparent on macOS (the real `NSGlassEffectView`
//!   material shows through), an opaque platform tone on Linux/Windows where
//!   no glass exists. The titlebar, sidebar and the main pane sit on it.
//! * `panel`   — ONE translucent fill: the control-deck band and popup chrome.
//! * `card`    — ONE card recipe: fill + single hairline + soft shadow.
//!
//! Everything else (ink, hairlines, accent + tint, record red, control-state
//! deltas, waveform greys, the pill fallback) is a token too, authored in BOTH
//! light and dark. `install` reworks egui's `Visuals` fully from the tokens so
//! no stock near-black (`extreme_bg_color = gray(10)`) or flat-white fill can
//! ever appear — the transcript rows in particular are transparent by design
//! (the P0-2 root cause: `text_edit_bg_color` and `extreme_bg_color` both come
//! from the ladder, never from egui's defaults).

use egui::epaint::Shadow;
use egui::{Color32, CornerRadius, Stroke, ThemePreference, Visuals};

use suramak_core::settings::Appearance;

use crate::deck::material::MaterialBackend;

use egui::FontData;
use egui::{FontDefinitions, FontFamily};
use std::sync::Arc;

/// New York (serif) family name; always registered (falls back to proportional).
pub const SERIF_FAMILY: &str = "suramak-serif";
/// Carbon's `SansMedium`: Inter Medium 500 on Android/Windows/Linux; SF Pro on
/// macOS, whose variable system face has no static Medium instance to load.
pub const SANS_MEDIUM_FAMILY: &str = "SansMedium";
/// Carbon's `SansSemiBold`: Inter SemiBold 600 (SF Pro on macOS — see above).
pub const SANS_SEMIBOLD_FAMILY: &str = "SansSemiBold";

/// The resolved appearance the app draws with (System has been decided).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppTheme {
    Light,
    Dark,
}

/// The OS-reported theme, decoupled from winit so the resolution rule is
/// unit-testable headless.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemTheme {
    Light,
    Dark,
}

/// The effective theme for a setting + the OS's reported theme.
///
/// `System` follows the OS; `None` (the OS did not report one) falls back to
/// Light on Linux — the workorder's pinned rule for headless/X11 — and to Dark
/// elsewhere (the app's historic look; macOS always reports a theme in
/// practice).
pub fn effective_theme(setting: Appearance, system: Option<SystemTheme>) -> AppTheme {
    match setting {
        Appearance::Light => AppTheme::Light,
        Appearance::Dark => AppTheme::Dark,
        Appearance::System => match system {
            Some(SystemTheme::Light) => AppTheme::Light,
            Some(SystemTheme::Dark) => AppTheme::Dark,
            None if cfg!(target_os = "linux") => AppTheme::Light,
            None => AppTheme::Dark,
        },
    }
}

/// The spacing scale (workorder §1: 4/8/12/16/24).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Space {
    pub xs: f32,
    pub s: f32,
    pub m: f32,
    pub l: f32,
    pub xl: f32,
}

pub const SPACE: Space = Space {
    xs: 4.0,
    s: 8.0,
    m: 12.0,
    l: 16.0,
    xl: 24.0,
};

/// Corner radii: deck / card / control / row.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Radii {
    pub deck: u8,
    pub card: u8,
    pub control: u8,
    pub row: u8,
}

pub const RADII: Radii = Radii {
    deck: 10,
    card: 12,
    control: 8,
    row: 6,
};

/// Stroke widths: the one hairline, a stronger band separator, the focus ring.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Strokes {
    pub hairline: f32,
    pub strong: f32,
    pub focus: f32,
}

pub const STROKES: Strokes = Strokes {
    hairline: 1.0,
    strong: 1.5,
    focus: 2.0,
};

/// The one elevation on light paper: 9 % black, close under the edge. The
/// hairline draws the edge; the shadow only lifts it.
const LIGHT_SHADOW: Shadow = Shadow {
    offset: [0, 3],
    blur: 12,
    spread: 0,
    color: Color32::from_black_alpha(22),
};

/// The same elevation on graphite, where a shadow needs more weight to show.
const DARK_SHADOW: Shadow = Shadow {
    offset: [0, 4],
    blur: 14,
    spread: 0,
    color: Color32::from_black_alpha(90),
};

/// The one material ladder + ink + state deltas, for one appearance.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tokens {
    // ---- ink ---------------------------------------------------------------
    /// Primary text.
    pub ink: Color32,
    /// Secondary text (captions, gutter timecodes).
    pub ink_soft: Color32,
    /// Faint text (hints, disabled labels).
    pub ink_faint: Color32,
    // ---- lines -------------------------------------------------------------
    /// The one hairline (card borders, separators, row dividers).
    pub hairline: Color32,
    /// Stronger hairline (band separators, hovered control borders).
    pub hairline_strong: Color32,
    // ---- accent ------------------------------------------------------------
    pub accent: Color32,
    pub accent_hover: Color32,
    pub accent_active: Color32,
    /// The faint accent wash: active-segment tint, selection backgrounds.
    pub accent_tint: Color32,
    /// Accent-coloured **text** — the hue that stays readable (≥ 4.5:1) on the
    /// accent tint as well as on every plain surface. `accent` itself is for
    /// fills and marks.
    pub accent_ink: Color32,
    /// The outline of a control the user types into or toggles. WCAG 1.4.11
    /// asks 3:1 for it; the hairlines are decoration and do not qualify.
    pub control_border: Color32,
    /// The record red — the dot, the pill's stop glyph, the recording accent.
    /// A non-text indicator (WCAG's 3:1 UI-component threshold applies).
    pub record_red: Color32,
    /// M9d: the **text-safe** record red — the 12 px `recording` word and every
    /// red caption. Clears WCAG AA for small text (≥ 4.5:1) on the light
    /// ladder's worst surface (the window tone); see the contrast test.
    pub record_red_text: Color32,
    /// Text/icon ink on an accent fill (white on the light ladder's deep blue,
    /// near-black on the dark ladder's light blue).
    pub on_accent: Color32,
    /// M14e: the **ready** green — the fast-engine readiness dot ("Available",
    /// "Installed"). A non-text indicator, so WCAG's 3:1 UI-component
    /// threshold applies (it clears it on every ladder's card surface).
    pub ok: Color32,
    /// M14e: the **attention** amber — "Needs permission" on the readiness
    /// list. A non-text indicator (3:1); the word beside it carries the ink.
    pub warn: Color32,
    // ---- material ladder ---------------------------------------------------
    /// Base level: transparent over real glass (macOS), opaque elsewhere.
    pub window: Color32,
    /// ONE translucent panel fill (deck band, popup chrome).
    pub panel: Color32,
    /// Faint panel-level wash (striped rows, quiet bands).
    pub panel_faint: Color32,
    /// ONE card fill (with [`Tokens::hairline`] + [`Tokens::card_shadow`]).
    pub card: Color32,
    pub card_shadow: Shadow,
    /// M14e: the **popup sheet's** fill — an OPAQUE surface, unlike `card`
    /// (the macOS ladder's card is a glass wash and let the page bleed through
    /// the dropdown; the owner's "it cluttered" report). #fff / #1c1c1e family.
    pub sheet: Color32,
    /// M14e: the sheet's backdrop scrim — the page behind a popup is dimmed so
    /// the list reads above it (egui has no blur; a dim is the honest ceiling).
    pub scrim: Color32,
    // ---- M20B frost material ----------------------------------------------
    /// The veil gradient's top stop: white at 4.5 % (dark) / 62 % (light),
    /// painted over [`Tokens::card`]/[`Tokens::sheet`]. Zero under
    /// [`MaterialBackend::SystemGlass`](crate::deck::material::MaterialBackend).
    pub frost_veil_top: Color32,
    /// The veil gradient's bottom stop: white at 1.2 % (dark) / 38 % (light).
    pub frost_veil_bottom: Color32,
    /// The 1 px specular arc over the top edge + upper corner tangents:
    /// white 13 % (dark) / 75 % (light).
    pub rim_specular: Color32,
    /// The 1 px perimeter hairline: white 6 % (dark) / black 7 % (light).
    pub rim_hairline: Color32,
    /// The 64×64 micro-grain's per-texel alpha: 1.8 % (dark) / 1.2 % (light).
    /// A scalar, not a colour: the texture is white/black noise at this alpha.
    pub frost_grain_alpha: f32,
    /// The dock scrim's top stop: 0 % (the fade starts clear).
    pub dock_scrim_top: Color32,
    /// The dock scrim's bottom stop: the opaque window base at 92 %.
    pub dock_scrim_bottom: Color32,
    // ---- control-state deltas ---------------------------------------------
    /// Secondary control, rest.
    pub control_fill: Color32,
    /// Secondary control, hovered.
    pub control_fill_hover: Color32,
    /// Secondary control, pressed / open.
    pub control_fill_active: Color32,
    /// Tertiary/row hover wash.
    pub surface_hover: Color32,
    /// Tertiary/row pressed wash.
    pub surface_active: Color32,
    /// Selected-row / selection fill (the same as [`Tokens::accent_tint`] in
    /// the current ladder; kept as its own token so the two can diverge).
    pub selection_bg: Color32,
    /// Disabled state: everything is multiplied by this.
    pub disabled_alpha: f32,
    // ---- waveform ----------------------------------------------------------
    pub wave: Color32,
    pub wave_dim: Color32,
    // ---- speaker badges/lane (M16I) ---------------------------------------
    /// The six fixed speaker hues, indexed by `speakers.color_slot`. Authored
    /// per ladder; the contrast test asserts 3:1 against the card (the bar) and
    /// 4.5:1 for ink on the 12 % chip wash (the numeral) on both ladders.
    pub speaker: [Color32; 6],
    // ---- floating record control ------------------------------------------
    /// The fallback pill's fill (M8.5; the real material stands behind it on
    /// macOS 26+).
    pub float_fill: Color32,
    // ---- scale -------------------------------------------------------------
    pub space: Space,
    pub radius: Radii,
    pub stroke: Strokes,
}

/// A percentage of 255, rounded — the one notation the M20B frost tokens are
/// authored in (the plan states them as percentages of white/black).
fn percent(value: f32) -> u8 {
    (value * 2.55).round() as u8
}

/// The token ladder for one appearance, on this platform.
///
/// The M20B frost layer is capability-gated: on macOS the real AppKit material
/// sits behind the window, so [`MaterialBackend::detect`] selects `SystemGlass`
/// and every frost alpha is zeroed ([`tokens_for`]); the painted recipe only
/// runs where the platform has no system backdrop (Android/Windows/Linux).
pub fn tokens(theme: AppTheme) -> Tokens {
    tokens_for(theme, MaterialBackend::detect())
}

/// The token ladder for an explicit material backend. Pure and portable, so
/// the tests (and the material-kit goldens) can exercise both capabilities on
/// one host: `PaintedFrost` keeps the authored alphas, `SystemGlass` zeroes
/// them so no painted veil sits over the real optical material.
pub fn tokens_for(theme: AppTheme, backend: MaterialBackend) -> Tokens {
    #[cfg(target_os = "macos")]
    let mut tokens = macos_ladder(theme);
    #[cfg(not(target_os = "macos"))]
    let mut tokens = desktop_ladder(theme);
    backend.apply(&mut tokens);
    tokens
}

/// The macOS ladder: real material behind a transparent surface — translucent
/// washes and dark-or-light system ink. (M9a: the window is no longer pinned
/// to DarkAqua — `suramak-glass` clears/sets NSAppearance per this ladder.)
///
/// M9d: split out of [`tokens`] as a **pure, portable** function so the
/// contrast test can exercise the macOS values from any platform (the
/// platform only decides *which* ladder [`tokens`] picks).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))] // used by the contrast test off-macOS
pub fn macos_ladder(theme: AppTheme) -> Tokens {
    let space = SPACE;
    let radius = RADII;
    let stroke = STROKES;
    match theme {
        AppTheme::Light => Tokens {
            ink: Color32::from_rgb(0x18, 0x18, 0x1a),
            ink_soft: Color32::from_rgb(0x54, 0x53, 0x59),
            ink_faint: Color32::from_rgb(0x62, 0x61, 0x68),
            hairline: Color32::from_black_alpha(26),
            hairline_strong: Color32::from_black_alpha(58),
            accent: Color32::from_rgb(0x1e, 0x60, 0xd8),
            accent_hover: Color32::from_rgb(0x2e, 0x70, 0xe6),
            accent_active: Color32::from_rgb(0x17, 0x4d, 0xb3),
            accent_tint: Color32::from_rgba_unmultiplied(0x1e, 0x60, 0xd8, 34),
            accent_ink: Color32::from_rgb(0x17, 0x4c, 0xb0),
            control_border: Color32::from_rgb(0x7f, 0x7d, 0x7a),
            record_red: Color32::from_rgb(0xdc, 0x33, 0x28),
            record_red_text: Color32::from_rgb(0xa8, 0x23, 0x1c),
            on_accent: Color32::WHITE,
            ok: Color32::from_rgb(0x1a, 0x63, 0x35),
            warn: Color32::from_rgb(0x7d, 0x51, 0x00),
            window: Color32::TRANSPARENT,
            panel: Color32::from_white_alpha(110),
            panel_faint: Color32::from_white_alpha(64),
            card: Color32::from_white_alpha(165),
            sheet: Color32::from_rgb(0xff, 0xff, 0xff),
            scrim: Color32::from_black_alpha(72),
            // M20B: the plan's percentages. The macOS ladder authors them too
            // (the tokens exist per ladder); `SystemGlass` zeroes them at
            // runtime, so nothing paints over the NSGlassEffectView.
            frost_veil_top: Color32::from_white_alpha(percent(62.0)),
            frost_veil_bottom: Color32::from_white_alpha(percent(38.0)),
            rim_specular: Color32::from_white_alpha(percent(75.0)),
            rim_hairline: Color32::from_black_alpha(percent(7.0)),
            frost_grain_alpha: 0.012,
            dock_scrim_top: Color32::TRANSPARENT,
            // 92 % of the warm-paper light base (#f3f1ec): `window` itself is
            // TRANSPARENT here (the real material shows through), and a scrim
            // has to be paintable when the backend is forced to PaintedFrost.
            dock_scrim_bottom: Color32::from_rgba_unmultiplied(0xf3, 0xf1, 0xec, percent(92.0)),
            card_shadow: LIGHT_SHADOW,
            control_fill: Color32::from_white_alpha(140),
            control_fill_hover: Color32::from_white_alpha(184),
            control_fill_active: Color32::from_white_alpha(96),
            surface_hover: Color32::from_black_alpha(14),
            surface_active: Color32::from_black_alpha(26),
            selection_bg: Color32::from_rgba_unmultiplied(0x1e, 0x60, 0xd8, 34),
            disabled_alpha: 0.45,
            wave: Color32::from_rgb(0x50, 0x4f, 0x56),
            wave_dim: Color32::from_rgb(0x9a, 0x98, 0x9e),
            speaker: [
                Color32::from_rgb(0x1e, 0x60, 0xd8), // accent blue
                Color32::from_rgb(0x9e, 0x59, 0x00), // amber
                Color32::from_rgb(0x0d, 0x70, 0x68), // teal
                Color32::from_rgb(0x74, 0x39, 0x96), // plum
                Color32::from_rgb(0x56, 0x61, 0x00), // olive
                Color32::from_rgb(0xac, 0x2b, 0x59), // rose
            ],
            float_fill: Color32::from_white_alpha(200),
            space,
            radius,
            stroke,
        },
        AppTheme::Dark => Tokens {
            ink: Color32::from_rgb(0xf2, 0xf1, 0xee),
            ink_soft: Color32::from_rgb(0xac, 0xab, 0xb2),
            ink_faint: Color32::from_rgb(0x9b, 0x9a, 0xa3),
            hairline: Color32::from_white_alpha(26),
            hairline_strong: Color32::from_white_alpha(58),
            accent: Color32::from_rgb(0x5b, 0x9b, 0xff),
            accent_hover: Color32::from_rgb(0x78, 0xae, 0xff),
            accent_active: Color32::from_rgb(0x43, 0x85, 0xf0),
            accent_tint: Color32::from_rgba_unmultiplied(0x5b, 0x9b, 0xff, 42),
            accent_ink: Color32::from_rgb(0x8a, 0xb8, 0xff),
            control_border: Color32::from_rgb(0x79, 0x78, 0x82),
            record_red: Color32::from_rgb(0xff, 0x45, 0x3a),
            record_red_text: Color32::from_rgb(0xff, 0x7d, 0x74),
            on_accent: Color32::from_rgb(0x11, 0x11, 0x14),
            ok: Color32::from_rgb(0x4c, 0xd9, 0x7b),
            warn: Color32::from_rgb(0xe8, 0xaa, 0x42),
            window: Color32::TRANSPARENT,
            panel: Color32::from_white_alpha(18),
            panel_faint: Color32::from_white_alpha(9),
            card: Color32::from_white_alpha(28),
            sheet: Color32::from_rgb(0x24, 0x24, 0x28),
            scrim: Color32::from_black_alpha(130),
            frost_veil_top: Color32::from_white_alpha(percent(4.5)),
            frost_veil_bottom: Color32::from_white_alpha(percent(1.2)),
            rim_specular: Color32::from_white_alpha(percent(13.0)),
            rim_hairline: Color32::from_white_alpha(percent(6.0)),
            frost_grain_alpha: 0.018,
            dock_scrim_top: Color32::TRANSPARENT,
            dock_scrim_bottom: Color32::from_rgba_unmultiplied(0x14, 0x14, 0x16, percent(92.0)),
            card_shadow: DARK_SHADOW,
            control_fill: Color32::from_white_alpha(24),
            control_fill_hover: Color32::from_white_alpha(40),
            control_fill_active: Color32::from_white_alpha(52),
            surface_hover: Color32::from_white_alpha(18),
            surface_active: Color32::from_white_alpha(30),
            selection_bg: Color32::from_rgba_unmultiplied(0x5b, 0x9b, 0xff, 42),
            disabled_alpha: 0.45,
            wave: Color32::from_rgb(0xb4, 0xb3, 0xba),
            wave_dim: Color32::from_rgb(0x68, 0x67, 0x6f),
            speaker: [
                Color32::from_rgb(0x5b, 0x9b, 0xff),
                Color32::from_rgb(0xe8, 0xa8, 0x45),
                Color32::from_rgb(0x45, 0xc9, 0xb6),
                Color32::from_rgb(0xc1, 0x94, 0xff),
                Color32::from_rgb(0xb0, 0xc9, 0x55),
                Color32::from_rgb(0xfa, 0x7b, 0x98),
            ],
            float_fill: Color32::from_white_alpha(22),
            space,
            radius,
            stroke,
        },
    }
}

/// The opaque desktop ladder (Linux/Windows — glass is a macOS-only no-op):
/// the ladder's tones are carried by the tokens themselves, both appearances.
///
/// M9d: split out of [`tokens`] like [`macos_ladder`] — pure and portable, so
/// the contrast test can exercise both ladders on any platform.
#[cfg_attr(target_os = "macos", allow(dead_code))] // used by the contrast test on macOS
pub fn desktop_ladder(theme: AppTheme) -> Tokens {
    let space = SPACE;
    let radius = RADII;
    let stroke = STROKES;
    match theme {
        AppTheme::Light => Tokens {
            ink: Color32::from_rgb(0x18, 0x18, 0x1a),
            ink_soft: Color32::from_rgb(0x54, 0x53, 0x59),
            ink_faint: Color32::from_rgb(0x62, 0x61, 0x68),
            hairline: Color32::from_black_alpha(26),
            hairline_strong: Color32::from_black_alpha(58),
            accent: Color32::from_rgb(0x1e, 0x60, 0xd8),
            accent_hover: Color32::from_rgb(0x2e, 0x70, 0xe6),
            accent_active: Color32::from_rgb(0x17, 0x4d, 0xb3),
            accent_tint: Color32::from_rgba_unmultiplied(0x1e, 0x60, 0xd8, 34),
            accent_ink: Color32::from_rgb(0x17, 0x4c, 0xb0),
            control_border: Color32::from_rgb(0x7f, 0x7d, 0x7a),
            record_red: Color32::from_rgb(0xdc, 0x33, 0x28),
            record_red_text: Color32::from_rgb(0xa8, 0x23, 0x1c),
            on_accent: Color32::WHITE,
            ok: Color32::from_rgb(0x1a, 0x63, 0x35),
            warn: Color32::from_rgb(0x7d, 0x51, 0x00),
            window: Color32::from_rgb(0xf3, 0xf1, 0xec),
            panel: Color32::from_rgb(0xf9, 0xf8, 0xf5),
            panel_faint: Color32::from_rgb(0xea, 0xe7, 0xe0),
            card: Color32::from_rgb(0xff, 0xff, 0xff),
            sheet: Color32::from_rgb(0xff, 0xff, 0xff),
            scrim: Color32::from_black_alpha(60),
            frost_veil_top: Color32::from_white_alpha(percent(62.0)),
            frost_veil_bottom: Color32::from_white_alpha(percent(38.0)),
            rim_specular: Color32::from_white_alpha(percent(75.0)),
            rim_hairline: Color32::from_black_alpha(percent(7.0)),
            frost_grain_alpha: 0.012,
            dock_scrim_top: Color32::TRANSPARENT,
            dock_scrim_bottom: Color32::from_rgba_unmultiplied(0xf3, 0xf1, 0xec, percent(92.0)),
            card_shadow: LIGHT_SHADOW,
            control_fill: Color32::from_rgb(0xff, 0xff, 0xff),
            control_fill_hover: Color32::from_rgb(0xf1, 0xef, 0xea),
            control_fill_active: Color32::from_rgb(0xe5, 0xe2, 0xdb),
            surface_hover: Color32::from_black_alpha(12),
            surface_active: Color32::from_black_alpha(24),
            selection_bg: Color32::from_rgba_unmultiplied(0x1e, 0x60, 0xd8, 34),
            disabled_alpha: 0.45,
            wave: Color32::from_rgb(0x50, 0x4f, 0x56),
            wave_dim: Color32::from_rgb(0x9a, 0x98, 0x9e),
            speaker: [
                Color32::from_rgb(0x1e, 0x60, 0xd8), // accent blue
                Color32::from_rgb(0x9e, 0x59, 0x00), // amber
                Color32::from_rgb(0x0d, 0x70, 0x68), // teal
                Color32::from_rgb(0x74, 0x39, 0x96), // plum
                Color32::from_rgb(0x56, 0x61, 0x00), // olive
                Color32::from_rgb(0xac, 0x2b, 0x59), // rose
            ],
            float_fill: Color32::from_rgba_unmultiplied(0xff, 0xff, 0xff, 0xec),
            space,
            radius,
            stroke,
        },
        AppTheme::Dark => Tokens {
            ink: Color32::from_rgb(0xf2, 0xf1, 0xee),
            ink_soft: Color32::from_rgb(0xac, 0xab, 0xb2),
            ink_faint: Color32::from_rgb(0x9b, 0x9a, 0xa3),
            hairline: Color32::from_white_alpha(26),
            hairline_strong: Color32::from_white_alpha(58),
            accent: Color32::from_rgb(0x5b, 0x9b, 0xff),
            accent_hover: Color32::from_rgb(0x78, 0xae, 0xff),
            accent_active: Color32::from_rgb(0x43, 0x85, 0xf0),
            accent_tint: Color32::from_rgba_unmultiplied(0x5b, 0x9b, 0xff, 42),
            accent_ink: Color32::from_rgb(0x8a, 0xb8, 0xff),
            control_border: Color32::from_rgb(0x79, 0x78, 0x82),
            record_red: Color32::from_rgb(0xff, 0x45, 0x3a),
            record_red_text: Color32::from_rgb(0xff, 0x7d, 0x74),
            on_accent: Color32::from_rgb(0x11, 0x11, 0x14),
            ok: Color32::from_rgb(0x4c, 0xd9, 0x7b),
            warn: Color32::from_rgb(0xe8, 0xaa, 0x42),
            window: Color32::from_rgb(0x14, 0x14, 0x16),
            panel: Color32::from_rgb(0x1d, 0x1d, 0x21),
            panel_faint: Color32::from_rgb(0x19, 0x19, 0x1c),
            card: Color32::from_rgb(0x24, 0x24, 0x29),
            sheet: Color32::from_rgb(0x28, 0x28, 0x2e),
            scrim: Color32::from_black_alpha(140),
            frost_veil_top: Color32::from_white_alpha(percent(4.5)),
            frost_veil_bottom: Color32::from_white_alpha(percent(1.2)),
            rim_specular: Color32::from_white_alpha(percent(13.0)),
            rim_hairline: Color32::from_white_alpha(percent(6.0)),
            frost_grain_alpha: 0.018,
            dock_scrim_top: Color32::TRANSPARENT,
            dock_scrim_bottom: Color32::from_rgba_unmultiplied(0x14, 0x14, 0x16, percent(92.0)),
            card_shadow: DARK_SHADOW,
            control_fill: Color32::from_rgb(0x2b, 0x2b, 0x31),
            control_fill_hover: Color32::from_rgb(0x35, 0x35, 0x3d),
            control_fill_active: Color32::from_rgb(0x40, 0x40, 0x4a),
            surface_hover: Color32::from_white_alpha(16),
            surface_active: Color32::from_white_alpha(28),
            selection_bg: Color32::from_rgba_unmultiplied(0x5b, 0x9b, 0xff, 42),
            disabled_alpha: 0.45,
            wave: Color32::from_rgb(0xb4, 0xb3, 0xba),
            wave_dim: Color32::from_rgb(0x68, 0x67, 0x6f),
            speaker: [
                Color32::from_rgb(0x5b, 0x9b, 0xff),
                Color32::from_rgb(0xe8, 0xa8, 0x45),
                Color32::from_rgb(0x45, 0xc9, 0xb6),
                Color32::from_rgb(0xc1, 0x94, 0xff),
                Color32::from_rgb(0xb0, 0xc9, 0x55),
                Color32::from_rgb(0xfa, 0x7b, 0x98),
            ],
            float_fill: Color32::from_rgba_unmultiplied(0x26, 0x26, 0x2c, 0xe6),
            space,
            radius,
            stroke,
        },
    }
}

/// WCAG 2.x relative luminance of an sRGB colour (Rec. 709 weights on the
/// linearised channels) — the numerator/denominator of the contrast ratio.
#[allow(dead_code)] // the WCAG contrast artifact — exercised by the theme tests
pub fn relative_luminance(color: Color32) -> f32 {
    fn channel(value: u8) -> f32 {
        let c = f32::from(value) / 255.0;
        if c <= 0.03928 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }
    0.2126 * channel(color.r()) + 0.7152 * channel(color.g()) + 0.0722 * channel(color.b())
}

/// The WCAG 2.x contrast ratio of two opaque colours (1.0..=21.0; AA for small
/// text is ≥ 4.5:1, for large text and UI components ≥ 3:1).
#[allow(dead_code)] // the WCAG contrast artifact — exercised by the theme tests
pub fn contrast_ratio(a: Color32, b: Color32) -> f32 {
    let (la, lb) = (relative_luminance(a), relative_luminance(b));
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

/// `fg` composited over an opaque `bg` — the effective colour of a translucent
/// token (the macOS ladder's washes) on its surface. `Color32` stores
/// **premultiplied** alpha, so the stored channels are already multiplied by
/// the alpha; the composite is `fg + bg × (1 − α)`.
#[allow(dead_code)] // the WCAG contrast artifact — exercised by the theme tests
pub fn composite_over(fg: Color32, bg: Color32) -> Color32 {
    let alpha = f32::from(fg.a()) / 255.0;
    let over = |f: u8, b: u8| {
        (f32::from(f) + f32::from(b) * (1.0 - alpha))
            .round()
            .clamp(0.0, 255.0) as u8
    };
    Color32::from_rgb(
        over(fg.r(), bg.r()),
        over(fg.g(), bg.g()),
        over(fg.b(), bg.b()),
    )
}

/// Reworks egui's `Visuals` from the tokens — for BOTH theme slots, so no
/// matter how egui resolves its theme preference, stock fills cannot appear.
///
/// `reduce_motion` also zeroes egui's own widget animation time, so stock
/// widget fades follow the same Reduce Motion rule as the authored motion.
pub fn install(ctx: &egui::Context, theme: AppTheme, reduce_motion: bool) {
    let tokens = tokens(theme);
    let animation_time = if reduce_motion {
        0.0
    } else {
        crate::deck::motion::FAST
    };
    ctx.set_theme(match theme {
        AppTheme::Light => ThemePreference::Light,
        AppTheme::Dark => ThemePreference::Dark,
    });
    ctx.all_styles_mut(|style| {
        style.visuals = visuals(&tokens, theme);
        style.animation_time = animation_time;
        style.spacing.item_spacing = egui::vec2(tokens.space.s, tokens.space.s);
    });
}

/// The `Visuals` for one token ladder (pure, unit-tested).
pub fn visuals(tokens: &Tokens, theme: AppTheme) -> Visuals {
    let mut visuals = match theme {
        AppTheme::Light => Visuals::light(),
        AppTheme::Dark => Visuals::dark(),
    };

    // Panels / windows / popups: the ladder's panel + card levels.
    visuals.panel_fill = tokens.panel;
    visuals.window_fill = tokens.card;
    visuals.window_stroke = Stroke::new(tokens.stroke.hairline, tokens.hairline);
    visuals.window_corner_radius = CornerRadius::same(tokens.radius.card);
    visuals.menu_corner_radius = CornerRadius::same(tokens.radius.control);
    visuals.window_shadow = tokens.card_shadow;
    visuals.popup_shadow = tokens.card_shadow;
    visuals.faint_bg_color = tokens.panel_faint;

    // The P0-2 root cause: egui's stock `extreme_bg_color` (near-black in the
    // dark preset, flat white in the light one) must never paint anything.
    // Text edits are transparent by design; the row surface carries the state.
    visuals.extreme_bg_color = Color32::TRANSPARENT;
    visuals.text_edit_bg_color = Some(Color32::TRANSPARENT);
    visuals.code_bg_color = tokens.panel_faint;

    // Selection / accent.
    visuals.selection = egui::style::Selection {
        bg_fill: tokens.selection_bg,
        stroke: Stroke::new(tokens.stroke.hairline, tokens.accent),
    };
    visuals.hyperlink_color = tokens.accent;
    visuals.slider_trailing_fill = true;
    visuals.disabled_alpha = tokens.disabled_alpha;

    // Widget tiers: stock widgets (checkbox, slider, combo, TextEdit frame)
    // wear the ladder instead of egui's grey/teal defaults.
    let radius = CornerRadius::same(tokens.radius.control);
    visuals.widgets.noninteractive.bg_fill = tokens.panel;
    visuals.widgets.noninteractive.weak_bg_fill = tokens.panel;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(tokens.stroke.hairline, tokens.hairline);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, tokens.ink_soft);
    visuals.widgets.noninteractive.corner_radius = radius;

    visuals.widgets.inactive.bg_fill = tokens.control_fill;
    visuals.widgets.inactive.weak_bg_fill = tokens.control_fill;
    visuals.widgets.inactive.bg_stroke = Stroke::new(tokens.stroke.hairline, tokens.hairline);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, tokens.ink);
    visuals.widgets.inactive.corner_radius = radius;

    visuals.widgets.hovered.bg_fill = tokens.control_fill_hover;
    visuals.widgets.hovered.weak_bg_fill = tokens.control_fill_hover;
    visuals.widgets.hovered.bg_stroke = Stroke::new(tokens.stroke.hairline, tokens.hairline_strong);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.5_f32, tokens.ink);
    visuals.widgets.hovered.corner_radius = radius;

    visuals.widgets.active.bg_fill = tokens.control_fill_active;
    visuals.widgets.active.weak_bg_fill = tokens.control_fill_active;
    visuals.widgets.active.bg_stroke = Stroke::new(tokens.stroke.hairline, tokens.hairline_strong);
    visuals.widgets.active.fg_stroke = Stroke::new(1.5_f32, tokens.ink);
    visuals.widgets.active.corner_radius = radius;

    visuals.widgets.open.bg_fill = tokens.control_fill_active;
    visuals.widgets.open.weak_bg_fill = tokens.control_fill_active;
    visuals.widgets.open.bg_stroke = Stroke::new(tokens.stroke.hairline, tokens.hairline_strong);
    visuals.widgets.open.fg_stroke = Stroke::new(1.5_f32, tokens.ink);
    visuals.widgets.open.corner_radius = radius;

    visuals
}

/// Registers the font families on the egui context (once, at startup).
pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    register_fonts(&mut fonts);
    ctx.set_fonts(fonts);
}

/// Which faces a registration filled (the tests read this; every field is the
/// *effective* table, not the intent).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Registered {
    pub sans: bool,
    pub medium: bool,
    pub semibold: bool,
    pub serif: bool,
    pub mono: bool,
}

impl Registered {
    /// Every role resolves to a loaded face — the five bundled statics off
    /// macOS, the three system faces (plus SF Pro standing in for the weight
    /// roles) on it.
    pub fn all(&self) -> bool {
        self.sans && self.medium && self.semibold && self.serif && self.mono
    }
}

/// Applies the platform font table to `fonts`.
///
/// * **macOS** — SF Pro / New York / SF Mono from `/System/Library/Fonts`,
///   exactly as M9a did; a missing file keeps egui's stack (PLAN §1).
/// * **Android / Windows / Linux** — the five bundled statics: Inter 400 fills
///   `Proportional`, 500 and 600 fill the named weight families, Newsreader
///   fills the serif family, Geist Mono fills `Monospace`.
///
/// The weight families exist on BOTH platforms so a screen can ask for
/// `theme::sans_medium()` without a `cfg`: on macOS they resolve to SF Pro
/// (the system ships no static Medium/SemiBold face to load).
pub fn register_fonts(fonts: &mut FontDefinitions) -> Registered {
    let faces = platform_faces(fonts);
    debug_assert!(
        fonts
            .families
            .get(&FontFamily::Proportional)
            .is_some_and(|stack| !stack.is_empty()),
        "egui's default Proportional stack must be non-empty"
    );

    if let Some(id) = faces.sans {
        prepend_face(fonts, FontFamily::Proportional, id);
    }
    if let Some(id) = faces.mono {
        prepend_face(fonts, FontFamily::Monospace, id);
    }

    // The proportional stack AFTER the bundled/system sans was prepended: the
    // serif and weight families fall back through it, so a glyph the display
    // face does not carry lands on the sans of the same vintage (Inter off
    // macOS, SF Pro on it), not on egui's Ubuntu-Light.
    let proportional = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();

    // The serif family always exists: its own face first when present, then
    // the proportional stack so text still renders without the serif.
    let mut serif = Vec::new();
    if let Some(id) = faces.serif {
        serif.push(id.to_owned());
    }
    serif.extend(proportional.iter().cloned());
    fonts.families.insert(serif_family(), serif);

    // The named weight families, same shape: the weight face then the
    // proportional stack for glyphs the face does not carry.
    for (family, face) in [
        (SANS_MEDIUM_FAMILY, faces.medium.or(faces.sans)),
        (SANS_SEMIBOLD_FAMILY, faces.semibold.or(faces.sans)),
    ] {
        let mut stack = Vec::new();
        if let Some(id) = face {
            stack.push(id.to_owned());
        }
        stack.extend(proportional.iter().cloned());
        fonts
            .families
            .insert(FontFamily::Name(family.into()), stack);
    }

    Registered {
        sans: faces.sans.is_some(),
        medium: faces.medium.is_some(),
        semibold: faces.semibold.is_some(),
        serif: faces.serif.is_some(),
        mono: faces.mono.is_some(),
    }
}

/// The effective face ids for this platform, after the system files are read.
struct FaceIds {
    sans: Option<&'static str>,
    medium: Option<&'static str>,
    semibold: Option<&'static str>,
    serif: Option<&'static str>,
    mono: Option<&'static str>,
}

#[cfg(target_os = "macos")]
fn platform_faces(fonts: &mut FontDefinitions) -> FaceIds {
    use crate::deck::fonts::MACOS_SYSTEM;
    let [sans, serif, mono] = MACOS_SYSTEM;
    let sans_loaded = load_face(fonts, sans.id, sans.path);
    let serif_loaded = load_face(fonts, serif.id, serif.path);
    let mono_loaded = load_face(fonts, mono.id, mono.path);
    FaceIds {
        // SF Pro is the only proportional face the system ships, so the weight
        // roles resolve to it — no static Medium/SemiBold instance exists to
        // load, and the rendering is the unchanged M9a one.
        sans: sans_loaded.then_some(sans.id),
        medium: sans_loaded.then_some(sans.id),
        semibold: sans_loaded.then_some(sans.id),
        serif: serif_loaded.then_some(serif.id),
        mono: mono_loaded.then_some(mono.id),
    }
}

#[cfg(not(target_os = "macos"))]
fn platform_faces(fonts: &mut FontDefinitions) -> FaceIds {
    use crate::deck::fonts::{
        GEIST_MONO_REGULAR, INTER_MEDIUM, INTER_REGULAR, INTER_SEMIBOLD, NEWSREADER_REGULAR,
    };
    for face in crate::deck::fonts::bundled_faces() {
        fonts.font_data.insert(
            face.id.to_owned(),
            Arc::new(FontData::from_static(face.bytes)),
        );
    }
    FaceIds {
        sans: Some(INTER_REGULAR),
        medium: Some(INTER_MEDIUM),
        semibold: Some(INTER_SEMIBOLD),
        serif: Some(NEWSREADER_REGULAR),
        mono: Some(GEIST_MONO_REGULAR),
    }
}

/// The New York family (falls back to proportional when the system face is absent).
pub fn serif_family() -> FontFamily {
    FontFamily::Name(SERIF_FAMILY.into())
}

/// `SansMedium` — Inter Medium 500 off macOS, SF Pro on it.
pub fn sans_medium() -> FontFamily {
    FontFamily::Name(SANS_MEDIUM_FAMILY.into())
}

/// `SansSemiBold` — Inter SemiBold 600 off macOS, SF Pro on it.
pub fn sans_semibold() -> FontFamily {
    FontFamily::Name(SANS_SEMIBOLD_FAMILY.into())
}

fn prepend_face(fonts: &mut FontDefinitions, family: FontFamily, face: &str) {
    fonts
        .families
        .entry(family)
        .or_default()
        .insert(0, face.to_owned());
}

/// Loads one face from an absolute system path. Returns whether it loaded;
/// absent files are skipped silently (PLAN §1).
#[cfg(target_os = "macos")]
fn load_face(fonts: &mut FontDefinitions, name: &str, path: &str) -> bool {
    let Ok(bytes) = std::fs::read(path) else {
        return false; // absent (or unreadable) → egui defaults, silently
    };
    if !looks_like_font(&bytes) {
        tracing::warn!("{path} is not a TTF/OTF font — skipping");
        return false;
    }
    fonts
        .font_data
        .insert(name.to_owned(), Arc::new(FontData::from_owned(bytes)));
    true
}

/// sfnt magic sniff: epaint panics on unparseable font bytes, so only hand it
/// files that at least start like a font.
#[cfg(target_os = "macos")]
fn looks_like_font(bytes: &[u8]) -> bool {
    matches!(
        bytes.get(..4),
        Some(
            [0x00, 0x01, 0x00, 0x00]
                | [b'O', b'T', b'T', b'O']
                | [b't', b'r', b'u', b'e']
                | [b't', b't', b'c', b'f']
        )
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The stock egui fills the ladder must never leave behind (critique P0-1/
    /// P0-2: `extreme_bg_color = gray(10)` in the dark preset).
    const STOCK_DARK_EXTREME: Color32 = Color32::from_gray(10);
    const STOCK_LIGHT_EXTREME: Color32 = Color32::WHITE;
    const STOCK_DARK_PANEL: Color32 = Color32::from_gray(27);
    const STOCK_LIGHT_PANEL: Color32 = Color32::from_gray(248);

    #[test]
    fn effective_theme_follows_the_system_and_forced_modes_override() {
        use Appearance::{Dark, Light, System};
        assert_eq!(
            effective_theme(System, Some(SystemTheme::Dark)),
            AppTheme::Dark
        );
        assert_eq!(
            effective_theme(System, Some(SystemTheme::Light)),
            AppTheme::Light
        );
        // Forced modes ignore the system entirely.
        assert_eq!(
            effective_theme(Light, Some(SystemTheme::Dark)),
            AppTheme::Light
        );
        assert_eq!(
            effective_theme(Dark, Some(SystemTheme::Light)),
            AppTheme::Dark
        );
        // An unreported system theme: Light on Linux (the pinned rule), Dark
        // elsewhere.
        let expected = if cfg!(target_os = "linux") {
            AppTheme::Light
        } else {
            AppTheme::Dark
        };
        assert_eq!(effective_theme(System, None), expected);
    }

    #[test]
    fn both_appearances_author_the_full_ladder() {
        for theme in [AppTheme::Light, AppTheme::Dark] {
            let t = tokens(theme);
            // The ladder is authored in both appearances.
            assert_ne!(t.window, t.panel, "{theme:?}: window and panel differ");
            assert_ne!(t.panel, t.card, "{theme:?}: panel and card differ");
            assert_ne!(t.ink, t.ink_soft);
            assert_ne!(t.ink_soft, t.ink_faint);
            // M9d: the text-safe red is its own token, distinct from the dot red.
            assert_ne!(t.record_red, t.record_red_text);
            assert!(t.space.xs == 4.0 && t.space.xl == 24.0);
            assert!(t.radius.deck > 0 && t.radius.card > 0);
            // Control-state deltas are distinct at every step.
            assert_ne!(t.control_fill, t.control_fill_hover);
            assert_ne!(t.control_fill_hover, t.control_fill_active);
            assert_ne!(t.surface_hover, t.surface_active);
            assert!(t.disabled_alpha > 0.0 && t.disabled_alpha < 1.0);
        }
    }

    #[test]
    fn installing_visuals_never_leaves_stock_fills() {
        for theme in [AppTheme::Light, AppTheme::Dark] {
            let ctx = egui::Context::default();
            install(&ctx, theme, false);
            let visuals = ctx.style().visuals.clone();
            let t = tokens(theme);

            // No stock near-black / flat-white extremes.
            assert_ne!(visuals.extreme_bg_color, STOCK_DARK_EXTREME);
            assert_ne!(visuals.extreme_bg_color, STOCK_LIGHT_EXTREME);
            assert_eq!(
                visuals.extreme_bg_color,
                Color32::TRANSPARENT,
                "{theme:?}: text-edit extremes are transparent by design"
            );
            assert_eq!(visuals.text_edit_bg_color, Some(Color32::TRANSPARENT));
            assert_ne!(visuals.panel_fill, STOCK_DARK_PANEL);
            assert_ne!(visuals.panel_fill, STOCK_LIGHT_PANEL);
            assert_eq!(visuals.panel_fill, t.panel);
            assert_eq!(visuals.window_fill, t.card);
            assert_eq!(visuals.faint_bg_color, t.panel_faint);
            assert_eq!(visuals.selection.bg_fill, t.selection_bg);
            assert_eq!(visuals.widgets.hovered.weak_bg_fill, t.control_fill_hover);
            assert_eq!(visuals.widgets.active.weak_bg_fill, t.control_fill_active);
            assert!(visuals.slider_trailing_fill);
        }
    }

    #[test]
    fn switching_the_appearance_reinstalls_different_visuals() {
        let ctx = egui::Context::default();
        install(&ctx, AppTheme::Light, false);
        let light = ctx.style().visuals.clone();
        install(&ctx, AppTheme::Dark, false);
        let dark = ctx.style().visuals.clone();
        assert_ne!(light.panel_fill, dark.panel_fill);
        assert_ne!(light.window_fill, dark.window_fill);
        assert!(dark.dark_mode && !light.dark_mode);
        // The forced light ladder really is light, the dark one really is dark.
        assert!(light.panel_fill.r() > 200);
        assert!(dark.panel_fill.r() < 200);
    }

    #[test]
    fn reduce_motion_zeroes_the_stock_widget_animation_time() {
        let ctx = egui::Context::default();
        install(&ctx, AppTheme::Dark, false);
        assert_eq!(ctx.style().animation_time, crate::deck::motion::FAST);
        install(&ctx, AppTheme::Dark, true);
        assert_eq!(ctx.style().animation_time, 0.0);
    }

    // ---- M20A: the platform font table -------------------------------------

    /// Every family the Deck asks for exists, is non-empty, and references
    /// only faces that were actually inserted — so `set_fonts` cannot panic on
    /// a dangling key.
    #[test]
    fn the_platform_table_fills_every_family() {
        let mut fonts = FontDefinitions::default();
        let registered = register_fonts(&mut fonts);

        assert!(!fonts.families.is_empty());
        for (family, stack) in &fonts.families {
            assert!(!stack.is_empty(), "{family:?} must not be an empty stack");
            for id in stack {
                assert!(
                    fonts.font_data.contains_key(id),
                    "{family:?} references {id}, which was never inserted"
                );
            }
        }
        // The plan's family names are exact.
        assert!(fonts.families.contains_key(&serif_family()));
        assert!(fonts.families.contains_key(&sans_medium()));
        assert!(fonts.families.contains_key(&sans_semibold()));
        assert_eq!(SANS_MEDIUM_FAMILY, "SansMedium");
        assert_eq!(SANS_SEMIBOLD_FAMILY, "SansSemiBold");

        #[cfg(not(target_os = "macos"))]
        {
            use crate::deck::fonts::{
                GEIST_MONO_REGULAR, INTER_MEDIUM, INTER_REGULAR, INTER_SEMIBOLD, NEWSREADER_REGULAR,
            };
            assert!(registered.all(), "the five bundled faces all load");
            assert_eq!(
                fonts.families[&FontFamily::Proportional].first(),
                Some(&INTER_REGULAR.to_owned())
            );
            assert_eq!(
                fonts.families[&FontFamily::Monospace].first(),
                Some(&GEIST_MONO_REGULAR.to_owned())
            );
            assert_eq!(
                fonts.families[&serif_family()].first(),
                Some(&NEWSREADER_REGULAR.to_owned())
            );
            assert_eq!(
                fonts.families[&sans_medium()].first(),
                Some(&INTER_MEDIUM.to_owned())
            );
            assert_eq!(
                fonts.families[&sans_semibold()].first(),
                Some(&INTER_SEMIBOLD.to_owned())
            );
            // egui's own fallbacks remain behind the bundled face (emoji and
            // any glyph the subset does not carry).
            assert!(
                fonts.families[&FontFamily::Proportional].len() > 1,
                "the proportional stack keeps its fallbacks"
            );
            // The display/weight families fall back to the bundled sans
            // before egui's stack — a missing serif glyph must not turn into
            // Ubuntu-Light in the middle of a title.
            assert_eq!(
                fonts.families[&serif_family()].get(1),
                Some(&INTER_REGULAR.to_owned())
            );
            assert_eq!(
                fonts.families[&sans_medium()].get(1),
                Some(&INTER_REGULAR.to_owned())
            );
        }

        #[cfg(target_os = "macos")]
        {
            use crate::deck::fonts::{NEW_YORK, SF_MONO, SF_PRO};
            assert_eq!(
                fonts.families[&FontFamily::Proportional]
                    .first()
                    .map(String::as_str),
                registered.sans.then_some(SF_PRO),
            );
            assert_eq!(
                fonts.families[&FontFamily::Monospace]
                    .first()
                    .map(String::as_str),
                registered.mono.then_some(SF_MONO),
            );
            assert_eq!(
                fonts.families[&serif_family()].first().map(String::as_str),
                registered.serif.then_some(NEW_YORK),
            );
            // No static SF weight instances exist: the weight families fall
            // back to the one proportional face, exactly the M9a rendering.
            assert_eq!(
                fonts.families[&sans_medium()].first().map(String::as_str),
                registered.sans.then_some(SF_PRO),
            );
        }
    }

    /// Width of `text` in `family` at `size`, through egui's real layout.
    #[cfg(not(target_os = "macos"))]
    fn width(ctx: &egui::Context, family: FontFamily, size: f32, text: &str) -> f32 {
        ctx.fonts_mut(|fonts| {
            fonts
                .layout_no_wrap(
                    text.to_owned(),
                    egui::FontId::new(size, family),
                    Color32::WHITE,
                )
                .size()
                .x
        })
    }

    /// The faces that render are the ones the table installed: the bundled
    /// Inter covers the punctuation and Indonesian accents, and its metrics
    /// differ from egui's baked-in Ubuntu-Light (which is the bug M20A closes).
    #[test]
    fn the_installed_faces_are_the_ones_that_render() {
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        let _ = ctx.run(egui::RawInput::default(), |_| {});

        let body = egui::FontId::new(15.5, FontFamily::Proportional);
        let covered = "éñüß’“”—…€™→";
        assert!(
            ctx.fonts_mut(|fonts| fonts.has_glyphs(&body, covered)),
            "the proportional face must carry the Deck's punctuation and accents"
        );

        #[cfg(not(target_os = "macos"))]
        {
            // Stock egui (no install_fonts) renders Ubuntu-Light. The bundled
            // Inter must beat a different width, or nothing was installed.
            let stock = egui::Context::default();
            let _ = stock.run(egui::RawInput::default(), |_| {});
            let stock_width = width(&stock, FontFamily::Proportional, 20.0, "Hamburgefonstiv");
            let inter_width = width(&ctx, FontFamily::Proportional, 20.0, "Hamburgefonstiv");
            assert!(stock_width > 0.0 && inter_width > 0.0);
            assert!(
                (stock_width - inter_width).abs() > 0.5,
                "the bundled face must replace Ubuntu-Light (stock {stock_width}, installed {inter_width})"
            );
            // The weight families resolve to the real 500/600 statics: the
            // same string is wider as the weight rises.
            let regular = width(&ctx, FontFamily::Proportional, 15.0, "Hamburgefonstiv");
            let medium = width(&ctx, sans_medium(), 15.0, "Hamburgefonstiv");
            let semibold = width(&ctx, sans_semibold(), 15.0, "Hamburgefonstiv");
            assert!(
                medium > regular && semibold > medium,
                "weights must step: {regular} < {medium} < {semibold}"
            );
            // The serif is Newsreader, not a fallback to the sans: its
            // metrics differ from the proportional face at the same size.
            let serif = width(&ctx, serif_family(), 21.0, "No transcripts yet");
            let sans = width(&ctx, FontFamily::Proportional, 21.0, "No transcripts yet");
            assert!(
                (serif - sans).abs() > 0.5,
                "the serif family must resolve to its own face ({serif} vs {sans})"
            );
        }
    }

    // ---- M20A: the WCAG contrast artifact ----------------------------

    /// Every token pair that carries meaning, checked against WCAG 2.x AA on
    /// the opaque ladder: 4.5:1 for text on each surface and on the wash it
    /// sits on, 3:1 for control outlines, focus rings and marks.
    #[test]
    fn every_meaningful_token_pair_clears_wcag_aa() {
        let mut failures = Vec::new();
        for theme in [AppTheme::Light, AppTheme::Dark] {
            let t = desktop_ladder(theme);
            let mut check = |what: String, fg: Color32, bg: Color32, floor: f32| {
                let ratio = contrast_ratio(fg, bg);
                if ratio < floor {
                    failures.push(format!("{theme:?} {what}: {ratio:.2} < {floor}"));
                }
            };
            for (surface, bg) in [
                ("window", t.window),
                ("panel", t.panel),
                ("panel_faint", t.panel_faint),
                ("card", t.card),
                ("sheet", t.sheet),
                ("control_fill", t.control_fill),
            ] {
                for (name, fg) in [
                    ("ink", t.ink),
                    ("ink_soft", t.ink_soft),
                    ("ink_faint", t.ink_faint),
                    ("record_red_text", t.record_red_text),
                    ("ok", t.ok),
                    ("warn", t.warn),
                    ("accent_ink", t.accent_ink),
                ] {
                    check(format!("{name} on {surface}"), fg, bg, 4.5);
                }
                for (name, mark) in [
                    ("control_border", t.control_border),
                    ("accent", t.accent),
                    ("record_red", t.record_red),
                ] {
                    check(format!("{name} on {surface}"), mark, bg, 3.0);
                }
                let tint = composite_over(t.accent_tint, bg);
                check(
                    format!("accent_ink on tinted {surface}"),
                    t.accent_ink,
                    tint,
                    4.5,
                );
                check(format!("ink on tinted {surface}"), t.ink, tint, 4.5);
                for (name, tone) in [("error", t.record_red_text), ("warn", t.warn)] {
                    let wash = composite_over(tone.gamma_multiply(0.10), bg);
                    check(
                        format!("{name} on its wash over {surface}"),
                        tone,
                        wash,
                        4.5,
                    );
                }
            }
            check(
                "on_accent on accent".to_string(),
                t.on_accent,
                t.accent,
                4.5,
            );
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    /// The key text pairs must clear WCAG AA for small text (≥ 4.5:1) on
    /// **both** ladders (macOS translucent + desktop opaque) and both
    /// appearances. Each colour is composited over the surface it actually
    /// sits on; the translucent macOS window is composited over a documented
    /// worst-case backdrop (white in light, black in dark). The measured
    /// ratios print under `--nocapture` (the report's numbers).
    #[test]
    fn wcag_contrast_clears_the_small_text_threshold_on_both_ladders() {
        /// A named ladder builder — the test walks both.
        type Ladder = (&'static str, fn(AppTheme) -> Tokens);
        let ladders: [Ladder; 2] = [("macos", macos_ladder), ("desktop", desktop_ladder)];
        let mut measured: Vec<String> = Vec::new();
        for (ladder, build) in ladders {
            for theme in [AppTheme::Light, AppTheme::Dark] {
                let t = build(theme);
                let backdrop = match theme {
                    AppTheme::Light => Color32::WHITE,
                    AppTheme::Dark => Color32::BLACK,
                };
                let window = composite_over(t.window, backdrop);
                let panel = composite_over(t.panel, window);
                let card = composite_over(t.card, window);
                let pairs: [(&str, Color32, Color32); 9] = [
                    ("ink on window", t.ink, window),
                    ("ink on panel", t.ink, panel),
                    ("ink on card", t.ink, card),
                    ("ink_soft on window", t.ink_soft, window),
                    ("ink_soft on panel", t.ink_soft, panel),
                    ("ink_soft on card", t.ink_soft, card),
                    ("record_red_text on window", t.record_red_text, window),
                    ("record_red_text on panel", t.record_red_text, panel),
                    ("record_red_text on card", t.record_red_text, card),
                ];
                for (name, fg, bg) in pairs {
                    let ratio = contrast_ratio(fg, bg);
                    measured.push(format!("{ladder} {theme:?}: {name}: {ratio:.2}:1"));
                    assert!(
                        ratio >= 4.5,
                        "{ladder} {theme:?}: {name} = {ratio:.2}:1 — under the 4.5:1 small-text floor"
                    );
                }
                // The record dot stays a legible non-text indicator (≥ 3:1).
                let indicator = contrast_ratio(t.record_red, card);
                measured.push(format!(
                    "{ladder} {theme:?}: record_red dot on card: {indicator:.2}:1"
                ));
                assert!(
                    indicator >= 3.0,
                    "{ladder} {theme:?}: the record dot = {indicator:.2}:1 — under the 3:1 UI floor"
                );
                // M14e readiness chips: the green/amber dots are non-text
                // indicators too, and they sit on the card (the list) as well as
                // on the popup sheet — both must clear 3:1.
                for (name, color) in [("ok", t.ok), ("warn", t.warn)] {
                    for (surface, bg) in [("card", card), ("sheet", t.sheet)] {
                        let ratio = contrast_ratio(color, bg);
                        measured.push(format!(
                            "{ladder} {theme:?}: {name} dot on {surface}: {ratio:.2}:1"
                        ));
                        assert!(
                            ratio >= 3.0,
                            "{ladder} {theme:?}: the {name} dot on {surface} = {ratio:.2}:1 \
                             — under the 3:1 UI floor"
                        );
                    }
                }
            }
        }
        for line in &measured {
            println!("{line}");
        }
    }

    /// M16I: the six speaker slots clear the Deck's contrast rules on both
    /// ladders: the bar is a non-text indicator (≥ 3:1 against the card) and
    /// the badge numeral is small text on the 12 % chip wash (≥ 4.5:1). A slot
    /// that fails must not ship.
    #[test]
    fn every_speaker_slot_clears_the_badge_contrast_rules_on_both_ladders() {
        type Ladder = (&'static str, fn(AppTheme) -> Tokens);
        let ladders: [Ladder; 2] = [("macos", macos_ladder), ("desktop", desktop_ladder)];
        let mut measured: Vec<String> = Vec::new();
        for (ladder, build) in ladders {
            for theme in [AppTheme::Light, AppTheme::Dark] {
                let t = build(theme);
                let backdrop = match theme {
                    AppTheme::Light => Color32::WHITE,
                    AppTheme::Dark => Color32::BLACK,
                };
                let card = composite_over(t.card, backdrop);
                for (slot, color) in t.speaker.iter().enumerate() {
                    let bar = contrast_ratio(*color, card);
                    measured.push(format!(
                        "{ladder} {theme:?}: speaker {slot} bar on card: {bar:.2}:1"
                    ));
                    assert!(
                        bar >= 3.0,
                        "{ladder} {theme:?}: speaker slot {slot} = {bar:.2}:1 — under 3:1"
                    );
                    // The numeral sits on the 12 % chip wash over the card.
                    let chip = crate::deck::speakers::chip_fill(&t, slot as u8);
                    let wash = composite_over(chip, card);
                    let numeral = contrast_ratio(t.ink, wash);
                    measured.push(format!(
                        "{ladder} {theme:?}: speaker {slot} numeral on the 12 % wash: {numeral:.2}:1"
                    ));
                    assert!(
                        numeral >= 4.5,
                        "{ladder} {theme:?}: speaker slot {slot} numeral = {numeral:.2}:1 — under 4.5:1"
                    );
                }
                // The six slots are distinct colours (a badge must identify).
                for left in 0..6 {
                    for right in (left + 1)..6 {
                        assert_ne!(t.speaker[left], t.speaker[right]);
                    }
                }
            }
        }
        for line in &measured {
            println!("{line}");
        }
    }

    /// M20B: the frost layer exists on **both** ladders and every ink pair
    /// stays legible on the veiled fills. The veil is composited over the same
    /// worst-case backdrop the ladder test uses, at both gradient stops, so the
    /// 62 % light top stop cannot quietly wash out a caption.
    #[test]
    fn the_frost_tokens_exist_per_ladder_and_keep_ink_legible() {
        type Ladder = (&'static str, fn(AppTheme) -> Tokens);
        let ladders: [Ladder; 2] = [("macos", macos_ladder), ("desktop", desktop_ladder)];
        let mut measured: Vec<String> = Vec::new();
        for (ladder, build) in ladders {
            for theme in [AppTheme::Light, AppTheme::Dark] {
                let t = build(theme);
                // The authored percentages, pinned per appearance (the plan's
                // numbers; a drift fails here before a golden can hide it).
                let (veil_top, veil_bottom, specular, hairline, grain) = match theme {
                    AppTheme::Light => (
                        percent(62.0),
                        percent(38.0),
                        percent(75.0),
                        percent(7.0),
                        0.012,
                    ),
                    AppTheme::Dark => (
                        percent(4.5),
                        percent(1.2),
                        percent(13.0),
                        percent(6.0),
                        0.018,
                    ),
                };
                assert_eq!(t.frost_veil_top.a(), veil_top, "{ladder} {theme:?}");
                assert_eq!(t.frost_veil_bottom.a(), veil_bottom, "{ladder} {theme:?}");
                assert_eq!(t.rim_specular.a(), specular, "{ladder} {theme:?}");
                assert_eq!(t.rim_hairline.a(), hairline, "{ladder} {theme:?}");
                assert_eq!(t.frost_grain_alpha, grain, "{ladder} {theme:?}");
                assert_eq!(t.dock_scrim_top, Color32::TRANSPARENT);
                assert_eq!(t.dock_scrim_bottom.a(), percent(92.0), "{ladder} {theme:?}");
                assert!(
                    t.frost_veil_top.a() > t.frost_veil_bottom.a(),
                    "{ladder} {theme:?}: the veil must fall from top to bottom"
                );

                let backdrop = match theme {
                    AppTheme::Light => Color32::WHITE,
                    AppTheme::Dark => Color32::BLACK,
                };
                let window = composite_over(t.window, backdrop);
                let card = composite_over(t.card, window);
                let sheet = composite_over(t.sheet, window);
                for (surface, base) in [("card", card), ("sheet", sheet)] {
                    for (stop, veil) in [("top", t.frost_veil_top), ("bottom", t.frost_veil_bottom)]
                    {
                        let fill = composite_over(veil, base);
                        for (ink_name, ink) in [("ink", t.ink), ("ink_soft", t.ink_soft)] {
                            let ratio = contrast_ratio(ink, fill);
                            measured.push(format!(
                                "{ladder} {theme:?}: {ink_name} on the veiled {surface} {stop}: {ratio:.2}:1"
                            ));
                            assert!(
                                ratio >= 4.5,
                                "{ladder} {theme:?}: {ink_name} on the veiled {surface} \
                                 ({stop}) = {ratio:.2}:1 — under the 4.5:1 small-text floor"
                            );
                        }
                    }
                }
            }
        }
        for line in &measured {
            println!("{line}");
        }
    }

    /// The measured helper itself: known WCAG anchors (black/white = 21:1,
    /// a colour against itself = 1:1, the 4.5:1 boundary of the light text
    /// red) and the compositing rule.
    #[test]
    fn contrast_math_matches_the_wcag_anchors() {
        let black = Color32::BLACK;
        let white = Color32::WHITE;
        assert!((contrast_ratio(black, white) - 21.0).abs() < 0.01);
        assert!((contrast_ratio(black, black) - 1.0).abs() < 1e-6);
        // Order does not matter.
        let a = Color32::from_rgb(0x1c, 0x1f, 0x26);
        let b = Color32::from_rgb(0xf4, 0xf6, 0xfa);
        assert!((contrast_ratio(a, b) - contrast_ratio(b, a)).abs() < 1e-6);
        // An opaque colour composites to itself.
        assert_eq!(composite_over(a, white), a);
        // A half-transparent white over black is mid grey.
        assert_eq!(
            composite_over(Color32::from_white_alpha(128), black),
            Color32::from_rgb(128, 128, 128)
        );
        // The old light red was under the floor on the light card; the
        // text-safe variant clears it (the M9d fix, pinned here).
        let card = Color32::WHITE;
        assert!(contrast_ratio(Color32::from_rgb(0xe0, 0x35, 0x2b), card) < 4.5);
        assert!(contrast_ratio(Color32::from_rgb(0xc8, 0x28, 0x1e), card) >= 4.5);
    }

    /// Pins the Android screencap inspector palette and swapchain format to
    /// this module's `desktop_ladder` so Light/Dark mode rendering on Android
    /// and the emulator screencap gate cannot silently drift apart.
    #[test]
    fn android_screencap_inspector_and_surface_format_stay_in_lockstep_with_theme() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .expect("workspace root");
        let inspector =
            std::fs::read_to_string(root.join("tests/android-smoke/inspect_screencap.py"))
                .expect("read inspect_screencap.py");
        let light_win = desktop_ladder(AppTheme::Light).window;
        let dark_win = desktop_ladder(AppTheme::Dark).window;
        let light_tuple = format!(
            "(0x{:02X}, 0x{:02X}, 0x{:02X})",
            light_win.r(),
            light_win.g(),
            light_win.b()
        );
        let dark_tuple = format!(
            "(0x{:02X}, 0x{:02X}, 0x{:02X})",
            dark_win.r(),
            dark_win.g(),
            dark_win.b()
        );
        assert!(
            inspector.contains(&light_tuple),
            "inspect_screencap.py must include desktop_ladder(Light).window {light_tuple}"
        );
        assert!(
            inspector.contains(&dark_tuple),
            "inspect_screencap.py must include desktop_ladder(Dark).window {dark_tuple}"
        );

        let android_app =
            std::fs::read_to_string(root.join("crates/suramak-android-spike/src/app.rs"))
                .expect("read suramak-android-spike/src/app.rs");
        assert!(
            android_app.contains("egui_wgpu::preferred_framebuffer_format"),
            "Android surface must prefer egui_wgpu non-sRGB framebuffer format so Light Mode frost blending stays accurate"
        );
        assert!(
            !android_app.contains("wgpu::TextureFormat::is_srgb"),
            "Android surface must not force an sRGB framebuffer format"
        );
    }
}
