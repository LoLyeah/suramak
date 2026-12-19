# M18.2 Report — Quote Card (Selected Segment → Local PNG)

**Plan / Workorder:** `docs/PLAN-M15-M18.md` §M18.2 · `docs/WORKORDER-M18B.md`  
**Status:** Verified — desktop renderer, export sheet wiring, and unit tests implemented and verified green on Windows (`cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and 1,593 passing workspace tests).

---

## 1. Renderer Contract (`suramak-ui/src/deck/quote_card.rs`)

The quote-card renderer is a **pure off-screen rasterizer** built on the existing `egui` + Deck token stack (`deck::theme`, `deck::type_scale`, `deck::material`, `deck::snapshot`) with **no new dependencies** and **no hidden I/O**:

- **Input:** `QuoteCard<'a> { title: &'a str, attribution: Option<&'a str>, body: &'a str, theme: AppTheme }`
- **Desktop entry point:** `pub const DESKTOP_CARD_WIDTH: f32 = 600.0;` and `pub fn render_desktop(card: &QuoteCard<'_>) -> Shot`, rasterizing at `CARD_SCALE = 2.0` → **`1200` physical pixels wide** with auto height clamped to `[CARD_MIN_HEIGHT, CARD_MAX_HEIGHT]` (`[320.0, 1100.0]` pt → `[640, 2200]` px).
- **Android compatibility:** `CARD_WIDTH = 540.0` (`1080` px) and `render(card, width)` remain intact for the existing Android M22B share/export path; no new Android UI was added.
- **Layout & clipping safety:**
  - Card height reserves the full vertical stack (`margin * 2.0 + 24.0 + title + 18.0 + attribution_h + 22.0 + body + 20.0 + 44.0`) so medium and long quotes never collide with the footer hairline or `"SURAMAK · ON-DEVICE"` mark.
  - When an excerpt exceeds `CARD_MAX_HEIGHT`, `body_galley` is clipped above `divider_y - 8.0` via `painter.with_clip_rect(...)` so text never bleeds into the footer.
- **Unicode & Indonesian text:** Uses `egui` font shaping (`theme::install_fonts`) with word-wrapping on arbitrary UTF-8 strings (Indonesian prose, diacritics, typographic quotes, long unbroken words, and emoji-free text) without CJK-only line-break assumptions or panics.
- **Explicit write separation:** `render` / `render_desktop` only return an in-memory `Shot` pixel buffer; `write_png(path, &shot)` is called strictly by the background worker after the user confirms saving.

---

## 2. Output-Location Policy & Desktop UI (`desktop/app/export.rs`, `app/mod.rs`, `runtime.rs`)

- **Default destination:** `default_quote_card_dest(title)` targets `~/Pictures/Suramak/<stem>-quote.png` (via `directories::UserDirs::picture_dir()`), falling back to `<data_dir>/quotes/<stem>-quote.png` if the OS has no Pictures directory.
- **Save dialog:**
  - **macOS & Windows:** `Save as…` opens a native `rfd::FileDialog` filtered to `*.png`, pre-populated with the suggested filename and `~/Pictures/Suramak/` (or `~/Pictures/` when the subfolder does not yet exist — no directory is created unless the user actually saves).
  - **Linux:** Uses the editable `Image destination` path field (no `rfd` dependency).
- **Controls & Accessibility:**
  - Keyboard-reachable editor trigger opens the export sheet focused on the chosen segment (`AppState::open_quote_card`).
  - Inside the `Quote card (PNG)` section of the export sheet: `Include speaker attribution` checkbox, `Light | Dark` theme toggle, `Image destination` field, `Save as…` (macOS/Windows), `Save PNG` confirmation button, and an inline status/result line announcing saving, saved filename, or error.

---

## 3. Confirmation & Cancellation Path

- Opening the export sheet, toggling Light/Dark or speaker attribution, or cancelling `Save as…` writes **nothing** to disk, creates **no** directories, and emits **zero** `Effect::SaveQuoteCard` events.
- Only clicking `Save PNG` emits `Effect::SaveQuoteCard { transcript_id, segment_idx, include_speakers, dark_theme, dest }` and sets `quote_card.saving = true`.
- The background worker renders off-screen and writes the PNG; both success and error return through `AppState::on_quote_card_saved`, clearing `quote_card.saving = false` so a failed or cancelled action never leaves a spinner stuck.

---

## 4. Test & Golden Coverage

Pure unit tests in `crates/suramak-ui/src/deck/quote_card.rs` and `crates/suramak-ui/src/desktop/app/export.rs`:

1. `a_card_renders_real_pixels_in_both_themes` — Dark/Light rendering at `CARD_WIDTH`, non-empty pixels, distinct theme backgrounds.
2. `a_long_indonesian_quote_makes_a_taller_card_and_never_panics` — Auto-height growth on Indonesian prose + diacritics/quotes/long words.
3. `two_renders_of_the_same_card_are_pixel_identical` — Deterministic software rasterization.
4. `desktop_card_renders_1200px_wide_in_light_and_dark` — `render_desktop` produces `1200` px wide cards in Light and Dark with distinct pixels; optionally writes `tests/ui-desktop/shots/quote-light.png` and `quote-dark.png` **only** when `SURAMAK_UPDATE_SHOTS=1` (zero filesystem writes in normal test runs).
5. `desktop_card_supports_plain_and_speaker_attributed_segments` — Plain (`attribution: None`) vs speaker-labelled (`attribution: Some("Pembicara 1 — Sari")`) rendering.
6. `desktop_card_clamps_long_paragraphs_and_handles_indonesian_diacritics` — Multi-paragraph Indonesian text with diacritics clamps cleanly at `CARD_MAX_HEIGHT * CARD_SCALE` without panicking or overlapping the footer.
7. `quote_card_section_emits_effect_only_on_explicit_confirm` — Verifies passive export-sheet rendering / cancellation emits zero effects and leaves `saving == false`, while explicit confirmation emits the exact `Effect::SaveQuoteCard`.

---

## 5. Audiogram Gate (Restated — Not Started)

Per `docs/WORKORDER-M18B.md`, **no audiogram or video encoding code has been started or added**:

- Zero video muxers, encoders, FFmpeg bindings, or new dependencies were introduced.
- Any future audiogram feature remains behind a separate investigation gate (packaging weight, codec/container licensing, render speed on CPU-only laptops, and export cancellation) and is explicitly out of scope for M18.2.
