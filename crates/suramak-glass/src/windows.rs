//! Windows: the real DWM system-backdrop wiring — **compile-checked only** (M4).
//!
//! Same contract as the macOS path: `apply(window, config)` runs once, on the
//! main thread, after winit created the window and before the first frame. All
//! calls below are DWM (`dwmapi.dll`); the winit/wgpu half of transparency (a
//! `transparent` window attribute plus a premultiplied-alpha swapchain — PLAN §1
//! steps 7–8) lives in `suramak-ui`, exactly like the macOS split.
//!
//! ## What is set, with exact DW values (WORKORDER-M4 §2)
//!
//! | call | attribute | value |
//! |---|---|---|
//! | `DwmSetWindowAttribute` | `DWMWA_USE_IMMERSIVE_DARK_MODE` (**20**) | `TRUE` (`BOOL` = 1) — dark titlebar/frame chrome |
//! | `DwmSetWindowAttribute` | `DWMWA_SYSTEMBACKDROP_TYPE` (**38**) | `DWMSBT_MAINWINDOW` (**2**, Mica) for [`GlassMode::Auto`], `DWMSBT_TRANSIENTWINDOW` (**3**, Acrylic) for [`GlassMode::Always`] |
//! | `DwmExtendFrameIntoClientArea` | — | margins `-1` on all four sides ("sheet of glass": extend the frame over the whole client area) |
//!
//! The backdrop attribute needs Windows 11 22H2+; older builds reject it with
//! `E_INVALIDARG`, which surfaces as [`GlassError::BackdropFailed`] — the caller
//! (`suramak-ui`) keeps running with the opaque shell, same as the macOS
//! `NSVisualEffectView` fallback story. Dark mode and the frame extension are
//! best-effort (documented, never fatal).
//!
//! No runtime claims: no Windows machine has executed this path. It is verified
//! by `cargo check -p suramak-glass --target x86_64-pc-windows-msvc` from Linux
//! and by review of the call shapes above (see `docs/reports/M4.md`).
//!
//! M8.5: the floating record control gets no DWM material — the UI paints its
//! fallback pill on Windows ([`Handle::float_glass_available`] is `false`).

use core::ffi::c_void;

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::core::BOOL;
use windows::Win32::Foundation::{FALSE, HWND, TRUE};
use windows::Win32::Graphics::Dwm::{
    DwmExtendFrameIntoClientArea, DwmSetWindowAttribute, DWMSBT_MAINWINDOW, DWMSBT_TRANSIENTWINDOW,
    DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_ROUND,
};
use windows::Win32::UI::Controls::MARGINS;
use winit::window::Window;

use crate::{
    FloatRect, GlassConfig, GlassError, GlassMode, ThemeMode, WindowsBackdrop, WindowsMaterial,
};

#[repr(C)]
struct OsVersionInfoW {
    dw_os_version_info_size: u32,
    dw_major_version: u32,
    dw_minor_version: u32,
    dw_build_number: u32,
    dw_platform_id: u32,
    sz_csd_version: [u16; 128],
}

#[link(name = "ntdll")]
unsafe extern "system" {
    fn RtlGetVersion(lp_version_information: *mut OsVersionInfoW) -> i32;
}

/// Reads the true Windows build number via `ntdll!RtlGetVersion` (unaffected by
/// compatibility manifests). Returns `None` if the call fails.
pub(crate) fn os_build_number() -> Option<u32> {
    let mut info = OsVersionInfoW {
        dw_os_version_info_size: core::mem::size_of::<OsVersionInfoW>() as u32,
        dw_major_version: 0,
        dw_minor_version: 0,
        dw_build_number: 0,
        dw_platform_id: 0,
        sz_csd_version: [0; 128],
    };
    let status = unsafe { RtlGetVersion(&mut info) };
    (status == 0).then_some(info.dw_build_number)
}

/// The Windows handle: stores the `HWND` so live appearance changes update
/// `DWMWA_USE_IMMERSIVE_DARK_MODE`; no floating glass (the UI's painted pill
/// is the fallback — M8.5).
pub struct Handle {
    hwnd: Option<isize>,
}

impl Handle {
    fn from_hwnd(hwnd: HWND) -> Self {
        Self {
            hwnd: Some(hwnd.0 as isize),
        }
    }

    fn empty() -> Self {
        Self { hwnd: None }
    }

    fn hwnd(&self) -> Option<HWND> {
        self.hwnd.map(|raw| HWND(raw as *mut c_void))
    }

    /// Whether DWM chrome or backdrop was applied to a live `HWND`.
    pub fn is_applied(&self) -> bool {
        self.hwnd.is_some()
    }

    /// No-op: the UI's painted pill is the fallback material (M8.5).
    pub fn set_float_rect(&mut self, _rect: Option<FloatRect>) {}

    /// Always `false` — no per-control material on this platform.
    pub fn float_glass_available(&self) -> bool {
        false
    }

    /// Updates `DWMWA_USE_IMMERSIVE_DARK_MODE` on the native Win32 frame when
    /// the resolved Light/Dark appearance changes (M14c).
    ///
    /// `ThemeMode::System` leaves the current attribute untouched; `suramak-ui`
    /// resolves `System` via winit's `Window::theme()` before calling here.
    pub fn set_appearance(&mut self, mode: ThemeMode) {
        let Some(hwnd) = self.hwnd() else {
            return;
        };
        let dark: BOOL = match mode {
            ThemeMode::Dark => TRUE,
            ThemeMode::Light => FALSE,
            ThemeMode::System => return,
        };
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                core::ptr::from_ref(&dark).cast::<c_void>(),
                size_of_val(&dark) as u32,
            );
        }
    }

    /// No-op (M9e): the AppKit terminate veto has no Windows equivalent wired
    /// up; the window-close path is handled in the app itself.
    pub fn set_terminate_veto(
        &mut self,
        _veto: Option<Box<dyn Fn() -> bool + Send + Sync + 'static>>,
    ) {
    }
}

fn extract_hwnd(window: &Window) -> Result<HWND, GlassError> {
    let handle = window.window_handle().map_err(GlassError::NoWindowHandle)?;
    let RawWindowHandle::Win32(win32) = handle.as_raw() else {
        return Err(GlassError::UnsupportedHandle);
    };
    Ok(HWND(win32.hwnd.get() as *mut c_void))
}

fn apply_dark_and_corners(hwnd: HWND, material: WindowsMaterial) {
    // Immersive dark mode (DWMWA_USE_IMMERSIVE_DARK_MODE = 20): best-effort so
    // older builds simply keep their default frame chrome.
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            core::ptr::from_ref(&TRUE).cast::<c_void>(),
            size_of_val(&TRUE) as u32,
        );
    }
    // Rounded corners (DWMWA_WINDOW_CORNER_PREFERENCE = 33, DWMWCP_ROUND = 2):
    // Windows 11 (build >= 22000) only; best-effort.
    if material != WindowsMaterial::Unsupported {
        let corner = DWMWCP_ROUND.0;
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                core::ptr::from_ref(&corner).cast::<c_void>(),
                size_of_val(&corner) as u32,
            );
        }
    }
}

/// Applies Win32 frame chrome (rounded corners on Win11 + dark titlebar support)
/// without enabling a DWM backdrop or extending the frame into the client area.
/// Safe for opaque DX12/Vulkan swapchains (`CompositeAlphaMode::Opaque`).
pub fn apply_chrome(window: &Window) -> Result<Handle, GlassError> {
    let hwnd = extract_hwnd(window)?;
    let material = os_build_number()
        .map(WindowsMaterial::for_build)
        .unwrap_or(WindowsMaterial::Unsupported);
    apply_dark_and_corners(hwnd, material);
    Ok(Handle::from_hwnd(hwnd))
}

/// Applies the DWM backdrop, rounded corners, immersive dark mode, and frame
/// extension to `window` (when running on Win11 22H2+ and a transparent surface
/// is active).
pub fn apply(window: &Window, config: GlassConfig) -> Result<Handle, GlassError> {
    if config.mode == GlassMode::Never {
        return Ok(Handle::empty());
    }
    let hwnd = extract_hwnd(window)?;
    let material = os_build_number()
        .map(WindowsMaterial::for_build)
        .unwrap_or(WindowsMaterial::Unsupported);
    apply_dark_and_corners(hwnd, material);

    if material != WindowsMaterial::BackdropCapable {
        return Ok(Handle::from_hwnd(hwnd));
    }

    // System backdrop (DWMWA_SYSTEMBACKDROP_TYPE = 38, payload i32):
    // Mica (DWMSBT_MAINWINDOW = 2) for Auto, Acrylic (DWMSBT_TRANSIENTWINDOW = 3)
    // for Always — the policy lives in `WindowsBackdrop::for_mode`.
    let backdrop = match WindowsBackdrop::for_mode(config.mode) {
        WindowsBackdrop::Mica => DWMSBT_MAINWINDOW.0,
        WindowsBackdrop::Acrylic => DWMSBT_TRANSIENTWINDOW.0,
    };
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            core::ptr::from_ref(&backdrop).cast::<c_void>(),
            size_of_val(&backdrop) as u32,
        )
    }
    .map_err(|err| GlassError::BackdropFailed(err.code().0))?;

    // Sheet of glass: -1 on every side is the documented "extend to the whole
    // client area" value. The DWM frame (including the band the egui chrome
    // strip draws over) is composited with the backdrop, so the material shows
    // behind the transparent render surface across the full window.
    let margins = MARGINS {
        cxLeftWidth: -1,
        cxRightWidth: -1,
        cyTopHeight: -1,
        cyBottomHeight: -1,
    };
    unsafe { DwmExtendFrameIntoClientArea(hwnd, &margins) }
        .map_err(|err| GlassError::BackdropFailed(err.code().0))?;

    Ok(Handle::from_hwnd(hwnd))
}

/// Queries Windows client-area animation preference (`SPI_GETCLIENTAREAANIMATION`).
/// Returns `true` when animations are disabled (reduced motion requested).
pub(crate) fn reduce_motion() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{
        SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    };

    let mut animations_enabled: BOOL = TRUE;
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some(core::ptr::from_mut(&mut animations_enabled).cast::<c_void>()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    if ok.is_err() {
        return false;
    }
    !animations_enabled.as_bool()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rtl_get_version_returns_nonzero_build_on_windows() {
        let build = os_build_number().expect("RtlGetVersion should succeed on Windows");
        assert!(build > 0, "expected a positive Windows build number");
    }

    #[test]
    fn reduce_motion_query_does_not_panic() {
        let _ = reduce_motion();
    }
}
