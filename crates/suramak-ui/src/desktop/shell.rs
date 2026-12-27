//! Window + wgpu surface + manual egui wiring for the Suramak shell.
//!
//! M8.5: the shell also owns the window-material handle and keeps the floating
//! record control's glass glued to the shared `suramak_glass::float_rect`
//! (applied on creation, on every resize and after any geometry change).
//!
//! M9e: the shell also owns the **quit-veto bridge** — the state AppKit's
//! `applicationShouldTerminate:` consults (through `suramak-glass`) so Cmd-Q
//! during a recording can be cancelled and answered in-app.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

use egui_wgpu::wgpu;
use suramak_core::settings::{Appearance, GlassMode as SettingsGlassMode};
use winit::dpi::{LogicalSize, PhysicalSize};
use winit::event_loop::{ActiveEventLoop, EventLoopProxy};
use winit::window::{CursorIcon, Window, WindowAttributes};

use crate::app::{self, AppState};
use crate::framestats::FrameStats;
use crate::theme::{self, AppTheme};
use crate::UserEvent;

const WINDOW_TITLE: &str = "Suramak";
const INITIAL_SIZE: LogicalSize<f64> = LogicalSize::new(1280.0, 800.0);
const MIN_SIZE: LogicalSize<f64> = LogicalSize::new(720.0, 520.0);

/// M9e (P1-1): the quit-veto bridge.
///
/// `live` mirrors the recording state as of the last frame; `pending` records a
/// vetoed termination. The AppKit delegate callback (installed through
/// `suramak-glass`) reads `live` and sets `pending` — the app's frame loop
/// drains `pending` and runs the same quit funnel as the window-close path.
#[derive(Debug, Default)]
pub struct QuitVeto {
    live: AtomicBool,
    pending: AtomicBool,
}

impl QuitVeto {
    /// Keeps the recording state current (called once per frame).
    pub fn set_live(&self, live: bool) {
        self.live.store(live, Ordering::SeqCst);
    }

    /// Takes the pending vetoed-termination flag (one-shot).
    pub fn take_pending(&self) -> bool {
        self.pending.swap(false, Ordering::SeqCst)
    }

    /// The callback `suramak-glass` consults inside AppKit's
    /// `applicationShouldTerminate:`: `true` cancels the termination so the
    /// app can show its confirm. Records the request and wakes the loop (the
    /// egui repaint callback turns into `window.request_redraw()`).
    pub fn callback(
        self: &Arc<Self>,
        ctx: egui::Context,
    ) -> Box<dyn Fn() -> bool + Send + Sync + 'static> {
        let veto = Arc::clone(self);
        Box::new(move || {
            if veto.live.load(Ordering::SeqCst) {
                veto.pending.store(true, Ordering::SeqCst);
                ctx.request_repaint();
                true
            } else {
                false
            }
        })
    }
}

/// Everything that exists once the event loop resumes: the winit window, the
/// transparent wgpu surface, and the egui input/render pair.
pub struct Shell {
    pub window: Arc<Window>,
    pub egui_state: egui_winit::State,
    pub frames: u64,
    /// M9b: the per-state frame tally printed at exit under `SURAMAK_FRAME_STATS`
    /// (`FrameStats::summary`).
    pub frame_stats: FrameStats,
    pub adapter_info: String,
    pub backend: &'static str,
    pub config: wgpu::SurfaceConfiguration,
    /// App state (routes, job, editor, library) drawn every frame.
    pub app: AppState,
    /// The window-material handle (M8.5 / M14c): drives the floating record
    /// control's glass on macOS and the Win32 frame dark-mode attribute on
    /// Windows. `None` on Linux — the UI paints its fallback pill.
    glass: Option<suramak_glass::GlassHandle>,
    /// Whether transparent AppKit window material is active on this shell.
    glass_active: bool,
    /// Tracks whether the native glass/chrome appearance has been synced at
    /// least once for the current effective theme.
    glass_theme: Option<AppTheme>,
    /// M9e (P1-1): the quit-veto bridge (see [`QuitVeto`]). Installed into the
    /// AppKit delegate on macOS; on other platforms it exists but nothing ever
    /// sets `pending` (there is no menu Quit) — the window-close path handles
    /// quitting there.
    pub quit_veto: Arc<QuitVeto>,
    /// The window geometry the float rect was last applied for (physical
    /// width, height, scale-factor bits). The per-frame sync re-applies the
    /// rect whenever this changes — a scale-factor change can arrive without a
    /// `Resized` event.
    float_applied: Option<suramak_glass::FloatRect>,
    egui_ctx: egui::Context,
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    /// Kept so the Compact HUD (M16B) creates its surface from the same
    /// adapter/device instead of opening a second GPU device for one card.
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    queue: wgpu::Queue,
    renderer: egui_wgpu::Renderer,
}

/// The GPU objects the Compact HUD borrows from the main window (M16B). Cloning
/// a `wgpu` device/queue is a refcount bump; the HUD owns its own surface and
/// its own egui renderer, but not a second device.
pub(crate) struct GpuHandles {
    pub instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
}

impl GpuHandles {
    /// The surface format every Suramak window picks: sRGB when offered.
    pub fn pick_format(caps: &wgpu::SurfaceCapabilities) -> wgpu::TextureFormat {
        caps.formats
            .iter()
            .copied()
            .find(wgpu::TextureFormat::is_srgb)
            .unwrap_or(caps.formats[0])
    }
}

impl Shell {
    /// Creates the window, picks a wgpu adapter (explicit backend chain), wires
    /// egui, and applies the macOS material.
    ///
    /// M9b: the window is created **invisible** and shown right after the
    /// AccessKit adapter is created — `accesskit_winit` requires the adapter to
    /// exist before the window is first shown (it panics otherwise), which is
    /// also what makes the a11y tree live from the first frame.
    pub fn new(
        event_loop: &ActiveEventLoop,
        egui_ctx: &egui::Context,
        accesskit_proxy: Option<EventLoopProxy<UserEvent>>,
        glass_setting: SettingsGlassMode,
    ) -> Result<Self, String> {
        let glass_mode = glass_mode_from_settings(glass_setting);
        let want_transparent_glass = cfg!(target_os = "macos") && glass_enabled(glass_mode);
        let attributes: WindowAttributes = Window::default_attributes()
            .with_title(WINDOW_TITLE)
            .with_inner_size(INITIAL_SIZE)
            .with_min_inner_size(MIN_SIZE)
            .with_transparent(want_transparent_glass)
            .with_visible(false);
        let window = Arc::new(
            event_loop
                .create_window(attributes)
                .map_err(|err| format!("window creation failed: {err}"))?,
        );

        let init = init_wgpu(window.clone())?;
        let adapter_info = init.adapter.get_info();
        tracing::info!(
            backend = init.backend,
            adapter = %adapter_info.name,
            device_type = ?adapter_info.device_type,
            "wgpu adapter acquired"
        );

        let (device, queue) =
            pollster::block_on(init.adapter.request_device(&wgpu::DeviceDescriptor {
                label: Some("suramak-ui"),
                ..Default::default()
            }))
            .map_err(|err| format!("device request failed: {err}"))?;

        let caps = init.surface.get_capabilities(&init.adapter);
        if caps.formats.is_empty() {
            return Err("surface reported no texture formats".to_owned());
        }
        let format = caps
            .formats
            .iter()
            .copied()
            .find(wgpu::TextureFormat::is_srgb)
            .unwrap_or(caps.formats[0]);
        let alpha_mode = pick_alpha_mode(&caps.alpha_modes);
        let size = window.inner_size();
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode: wgpu::PresentMode::Fifo,
            desired_maximum_frame_latency: 2,
            alpha_mode,
            view_formats: Vec::new(),
        };
        init.surface.configure(&device, &config);
        tracing::info!(
            ?format,
            ?alpha_mode,
            "surface configured (clear color 0,0,0,0)"
        );

        let renderer =
            egui_wgpu::Renderer::new(&device, format, egui_wgpu::RendererOptions::default());
        let mut egui_state = egui_winit::State::new(
            egui_ctx.clone(),
            egui::ViewportId::ROOT,
            window.as_ref(),
            Some(window.scale_factor() as f32),
            None,
            None,
        );

        // M9b: AccessKit — the platform adapter starts here, before the window
        // is shown (its constructor requires that). VoiceOver / AT-SPI then see
        // the egui tree from the first frame; the adapter's action requests
        // arrive through the winit user event (`App::user_event`) and the tree
        // updates ride `handle_platform_output` below. On Linux the same wiring
        // is active (AT-SPI); it degrades silently on a headless machine.
        // The repaint wake below reuses this proxy (cloned — `EventLoopProxy`
        // is cheap and cloneable; `App` always supplies one, `None` survives
        // only in unit tests).
        let repaint_proxy = accesskit_proxy.clone();
        if let Some(proxy) = accesskit_proxy {
            egui_state.init_accesskit::<UserEvent>(event_loop, window.as_ref(), proxy);
            tracing::info!("accesskit adapter initialised");
        }
        window.set_visible(true);

        theme::install_fonts(egui_ctx);
        // A sane first ladder before `sync_appearance` runs (it resolves the
        // persisted appearance against the OS theme right after startup).
        theme::install(egui_ctx, AppTheme::Dark, false);

        // Wake the winit loop for egui-side repaint requests (worker events
        // arrive on the bridge thread and call `Context::request_repaint`).
        // M12: the wake is ASYNCHRONOUS — `EventLoopProxy::send_event` never
        // blocks. Calling `window.request_redraw()` directly from off-main
        // went through a synchronous main-thread dispatch while egui's context
        // lock was held, deadlocking the macOS CI smoke against a main thread
        // waiting for that lock (see `UserEvent` for the captured stack).
        // `None` (unit tests only) keeps the direct call — the callback never
        // fires off-thread there.
        match repaint_proxy {
            Some(proxy) => egui_ctx.set_request_repaint_callback(move |info| {
                // `debug`: every egui-side repaint request with its delay — the
                // frame-stats seam's companion when tracing why a frame came.
                tracing::debug!(delay = ?info.delay, "egui repaint requested");
                let _ = proxy.send_event(if info.delay.is_zero() {
                    UserEvent::Repaint
                } else {
                    UserEvent::RepaintAfter(info.delay)
                });
            }),
            None => {
                let window = window.clone();
                egui_ctx.set_request_repaint_callback(move |info| {
                    tracing::debug!(delay = ?info.delay, "egui repaint requested");
                    if info.delay.is_zero() {
                        window.request_redraw();
                    }
                });
            }
        }

        let mut glass = apply_glass(&window, glass_mode);
        let glass_active = cfg!(target_os = "macos")
            && glass_enabled(glass_mode)
            && glass
                .as_ref()
                .is_some_and(suramak_glass::GlassHandle::is_applied);

        // M9e (P1-1): install the quit veto (macOS: the AppKit delegate
        // method; elsewhere a no-op). The callback reads the recording state
        // and wakes the loop so the confirm paints.
        let quit_veto = Arc::new(QuitVeto::default());
        if let Some(handle) = glass.as_mut() {
            handle.set_terminate_veto(Some(quit_veto.callback(egui_ctx.clone())));
        }

        let mut shell = Self {
            window,
            egui_state,
            frames: 0,
            frame_stats: FrameStats::new(),
            adapter_info: format!(
                "{} ({:?}, driver {})",
                adapter_info.name, adapter_info.device_type, adapter_info.driver
            ),
            backend: init.backend,
            config,
            app: AppState::new(),
            glass,
            glass_active,
            glass_theme: None,
            quit_veto,
            float_applied: None,
            egui_ctx: egui_ctx.clone(),
            surface: init.surface,
            device,
            instance: init.instance,
            adapter: init.adapter,
            queue,
            renderer,
        };
        // M8.5: tell the painter whether a real material stands behind the
        // floating record control, then place that material at the shared
        // float rect (creates it on macOS 26+; no-op elsewhere).
        shell.app.float_glass = shell
            .glass
            .as_ref()
            .is_some_and(|glass| glass.float_glass_available());
        shell.sync_float_rect();
        Ok(shell)
    }

    /// The shared GPU objects for a second window (the Compact HUD, M16B).
    pub(crate) fn gpu_handles(&self) -> GpuHandles {
        GpuHandles {
            instance: self.instance.clone(),
            adapter: self.adapter.clone(),
            device: self.device.clone(),
            queue: self.queue.clone(),
        }
    }

    /// Reconfigures the surface after a resize; the floating record control's
    /// glass follows (M8.5) — bottom-centered, re-applied on every resize.
    pub fn resize(&mut self, size: PhysicalSize<u32>) {
        if size.width == 0 || size.height == 0 {
            return;
        }
        self.config.width = size.width;
        self.config.height = size.height;
        self.surface.configure(&self.device, &self.config);
        self.float_applied = None;
        // Applied immediately; the next frame's sync re-applies it with settled
        // AppKit bounds in case the views had not caught up with the resize yet.
        self.sync_float_rect();
    }

    /// Exercises winit's cursor and IME view hooks on the live window during
    /// smoke runs so any `NSWindow.contentView` / `WinitView` mismatch fails
    /// immediately in CI.
    pub fn exercise_smoke_window_view(&self) {
        self.window.set_cursor_visible(true);
        self.window.set_cursor(CursorIcon::Pointer);
        self.window.set_cursor(CursorIcon::Default);
        self.window.set_ime_allowed(false);
    }

    /// M14b (D2): bring the window to the front for a second launch — restore it
    /// if it is minimized, raise it, and give it keyboard focus.
    ///
    /// Runs on the main thread (`UserEvent::Activate` is drained by
    /// `App::user_event`), because winit allows window calls only there. The
    /// Windows foreground lock was already waived by the *exiting* process
    /// (`AllowSetForegroundWindow(ASFW_ANY)`), which is what lets this raise
    /// stick instead of flashing a taskbar button.
    // Only the Windows activation path constructs `UserEvent::Activate`, so off
    // Windows nothing calls this — it stays platform-neutral on purpose, so the
    // host build type-checks it (`set_minimized` / `focus_window` are cross-platform).
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn activate_window(&self) {
        self.window.set_minimized(false);
        self.window.focus_window();
        self.window.request_redraw();
    }

    /// M9a: resolve the effective appearance and apply it everywhere it
    /// matters — the egui token visuals, the macOS window + glass material
    /// (`suramak-glass::set_appearance`), and the Reduce Motion policy.
    ///
    /// `System` follows the OS theme live (winit `Window::theme()`; Linux
    /// System → Light is pinned in [`theme::effective_theme`]); forced modes
    /// override. Cheap and idempotent — called at startup, on
    /// `WindowEvent::ThemeChanged` and after every effect batch (a settings
    /// save lands through the same path); it only touches anything when the
    /// resolved theme or the Reduce Motion flag actually changed.
    pub fn sync_appearance(&mut self, setting: Appearance) {
        let system = match self.window.theme() {
            Some(winit::window::Theme::Light) => Some(theme::SystemTheme::Light),
            Some(winit::window::Theme::Dark) => Some(theme::SystemTheme::Dark),
            None => None,
        };
        let effective = theme::effective_theme(setting, system);
        // Read on the main thread; the settings screen's open/apply moments are
        // exactly when this runs (startup, settings save, system theme change).
        let reduce = suramak_glass::reduce_motion();
        let theme_changed = effective != self.app.theme;
        let glass_needs_sync = self.glass_theme != Some(effective);
        self.app.appearance = setting;
        if !theme_changed && reduce == self.app.reduce_motion && !glass_needs_sync {
            return;
        }
        self.app.theme = effective;
        self.app.reduce_motion = reduce;
        theme::install(&self.egui_ctx, effective, reduce);
        if let Some(glass) = self.glass.as_mut() {
            #[cfg(target_os = "windows")]
            let mode = match effective {
                AppTheme::Light => suramak_glass::ThemeMode::Light,
                AppTheme::Dark => suramak_glass::ThemeMode::Dark,
            };
            #[cfg(not(target_os = "windows"))]
            let mode = match setting {
                Appearance::System => suramak_glass::ThemeMode::System,
                Appearance::Light => suramak_glass::ThemeMode::Light,
                Appearance::Dark => suramak_glass::ThemeMode::Dark,
            };
            glass.set_appearance(mode);
        }
        self.glass_theme = Some(effective);
        tracing::info!(
            setting = ?setting,
            effective = ?effective,
            reduce_motion = reduce,
            "appearance applied"
        );
        self.window.request_redraw();
    }

    /// Re-applies the floating control's rect whenever the window's logical
    /// geometry changed (M8.5). Runs on every frame — the work is skipped while
    /// nothing changed, so this also catches scale-factor moves that arrive
    /// without a `Resized` event.
    fn sync_float_rect(&mut self) {
        let size = self.window.inner_size();
        let ppp = self.window.scale_factor() as f32;
        let ppp = if ppp > 0.0 { ppp } else { 1.0 };
        let rect = app::views::record_rect(
            &self.app,
            (size.width as f32 / ppp, size.height as f32 / ppp),
            ppp,
        );
        if self.float_applied == Some(rect) {
            return;
        }
        self.float_applied = Some(rect);
        if let Some(glass) = self.glass.as_mut() {
            glass.set_float_rect(Some(rect));
        }
    }

    /// Renders one frame; recoverable surface errors reconfigure and skip.
    /// Returns the effects the frame requested, presented or not.
    pub fn redraw_or_log(&mut self) -> Vec<app::Effect> {
        // Keep the floating control's material glued to the painted rect
        // (M8.5): cheap no-op unless the window geometry changed.
        self.sync_float_rect();
        // The pass runs before the surface is acquired, so the frame's effects
        // are real even when nothing could be presented: a click on the frame
        // that hit a lost surface still counts.
        let mut effects = Vec::new();
        match self.render(&mut effects) {
            Ok(()) => {}
            Err(wgpu::SurfaceError::Lost | wgpu::SurfaceError::Outdated) => {
                self.surface.configure(&self.device, &self.config);
                self.window.request_redraw();
            }
            Err(err) => tracing::warn!("frame skipped: {err}"),
        }
        effects
    }

    /// Contents of `build/smoke_ok.txt` on a successful smoke run.
    pub fn smoke_report(&self, frames: u64, secs: u64) -> String {
        format!(
            "suramak ui smoke ok\nframes={frames}\nsecs={secs}\n\
             adapter={}\nbackend={}\nalpha_mode={:?}\nsize={}x{}\npixels_per_point={}\n",
            self.adapter_info,
            self.backend,
            self.config.alpha_mode,
            self.config.width,
            self.config.height,
            egui_winit::pixels_per_point(&self.egui_ctx, &self.window),
        )
    }

    fn render(&mut self, effects: &mut Vec<app::Effect>) -> Result<(), wgpu::SurfaceError> {
        // M9e (P1-1): the AppKit veto reads this flag inside
        // `applicationShouldTerminate:` — keep it current as of this frame's
        // state (effects were applied before the frame started).
        self.quit_veto.set_live(self.app.needs_quit_check());
        let mut raw_input = self.egui_state.take_egui_input(&self.window);
        // M9b keyboard map: dispatched on the raw input BEFORE egui sees it — a
        // matched shortcut's key event is consumed here, so a focused widget,
        // egui's own focus movement and the keymap can never both act on one
        // press. The guard (a focused text edit) is read from the same focus
        // state the pass would see.
        let key_effects =
            app::keymap::dispatch(&self.egui_ctx, &mut self.app, &mut raw_input.events);
        let egui_ctx = self.egui_ctx.clone();
        let app = &mut self.app;
        // egui may run the UI closure more than once per frame (passes); the
        // last pass's effects win (assignment, not accumulation). The keyboard
        // effects were produced before the passes and are prepended after.
        let mut frame_effects = Vec::new();
        let full_output = egui_ctx.run(raw_input, |ctx| {
            frame_effects = app::views::draw(ctx, app);
        });
        effects.extend(key_effects);
        effects.extend(frame_effects);

        // Viewport commands first (they borrow `full_output`), then the moved
        // platform output.
        handle_viewport_commands(&self.window, &full_output);
        // macOS 27 + winit 0.30.13: the IME enable→disable round-trip crashes
        // inside `WinitView::set_ime_allowed` (SIGSEGV releasing the marked-text
        // cell, object literal `0x3`, crash 48A5EFA3 on the owner's Mac,
        // 2026-10-13 — see docs/PLAN-NOTES.md). Until winit is fixed, the app
        // never asks for IME: with `ime = None` every frame and the debounce
        // state left at its `false` default, egui-winit issues no
        // `set_ime_allowed` calls at all. en/id typing needs no IME (text
        // arrives as regular key events). Re-enable when upstream handles it.
        #[cfg(target_os = "macos")]
        let platform_output = {
            let mut output = full_output.platform_output;
            output.ime = None;
            output
        };
        #[cfg(not(target_os = "macos"))]
        let platform_output = full_output.platform_output;
        self.egui_state
            .handle_platform_output(&self.window, platform_output);
        let pixels_per_point = full_output.pixels_per_point;
        let paint_jobs = egui_ctx.tessellate(full_output.shapes, pixels_per_point);

        for (id, image_delta) in &full_output.textures_delta.set {
            self.renderer
                .update_texture(&self.device, &self.queue, *id, image_delta);
        }

        let screen_descriptor = egui_wgpu::ScreenDescriptor {
            size_in_pixels: [self.config.width, self.config.height],
            pixels_per_point,
        };

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("suramak-egui"),
            });
        let user_commands = self.renderer.update_buffers(
            &self.device,
            &self.queue,
            &mut encoder,
            &paint_jobs,
            &screen_descriptor,
        );

        self.window.pre_present_notify();
        let frame = self.surface.get_current_texture()?;
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let clear_color = if self.glass_active {
            wgpu::Color::TRANSPARENT
        } else {
            let base = theme::desktop_ladder(self.app.theme).window;
            wgpu::Color {
                r: f64::from(base.r()) / 255.0,
                g: f64::from(base.g()) / 255.0,
                b: f64::from(base.b()) / 255.0,
                a: 1.0,
            }
        };
        {
            let mut pass = encoder
                .begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("suramak-egui-pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            // Transparent clear on macOS so AppKit material shows
                            // through; opaque Deck window base on Windows/Linux.
                            load: wgpu::LoadOp::Clear(clear_color),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                })
                .forget_lifetime();
            self.renderer
                .render(&mut pass, &paint_jobs, &screen_descriptor);
        }
        self.queue
            .submit(user_commands.into_iter().chain(Some(encoder.finish())));
        frame.present();

        for id in &full_output.textures_delta.free {
            self.renderer.free_texture(id);
        }
        self.frames += 1;
        // M9b: attribute this presented frame to the visible state it was drawn
        // in (the `SURAMAK_FRAME_STATS` summary prints at exit).
        self.frame_stats.on_frame(&self.app, Instant::now());
        Ok(())
    }
}

/// `window.drag_window()` is how a winit-owned custom titlebar drags the window
/// (PLAN §1); the view asks for it via `ViewportCommand::StartDrag`.
fn handle_viewport_commands(window: &Window, output: &egui::FullOutput) {
    for viewport in output.viewport_output.values() {
        for command in &viewport.commands {
            if matches!(command, egui::ViewportCommand::StartDrag) {
                if let Err(err) = window.drag_window() {
                    tracing::warn!("drag_window failed: {err}");
                }
            }
        }
    }
}

pub(crate) struct WgpuInit {
    pub(crate) surface: wgpu::Surface<'static>,
    pub(crate) adapter: wgpu::Adapter,
    pub(crate) instance: wgpu::Instance,
    pub(crate) backend: &'static str,
}

/// Explicit backend chain (Vulkan → GL on Linux, Metal on macOS, DX12 → Vulkan
/// on Windows), overridable with `SURAMAK_WGPU_BACKENDS=vulkan,gl`. Each entry
/// is tried with a normal and a fallback (software) adapter request, and every
/// failure reason is printed — no silent "no adapter".
pub(crate) fn init_wgpu(window: Arc<Window>) -> Result<WgpuInit, String> {
    let mut attempts: Vec<String> = Vec::new();
    for (backends, backend_name) in backend_chain() {
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
            backends,
            ..Default::default()
        });
        let surface = match instance.create_surface(window.clone()) {
            Ok(surface) => surface,
            Err(err) => {
                attempts.push(format!("{backend_name}: create_surface failed: {err}"));
                continue;
            }
        };
        for force_fallback in [false, true] {
            let options = wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::None,
                force_fallback_adapter: force_fallback,
                compatible_surface: Some(&surface),
            };
            match pollster::block_on(instance.request_adapter(&options)) {
                Ok(adapter) => {
                    return Ok(WgpuInit {
                        surface,
                        adapter,
                        instance,
                        backend: backend_name,
                    });
                }
                Err(err) => attempts.push(format!(
                    "{backend_name}{}: request_adapter failed: {err}",
                    if force_fallback { " (fallback)" } else { "" }
                )),
            }
        }
    }
    Err(format!(
        "no wgpu adapter on any backend:\n  {}",
        attempts.join("\n  ")
    ))
}

fn backend_chain() -> Vec<(wgpu::Backends, &'static str)> {
    let default: &[(wgpu::Backends, &'static str)] = if cfg!(target_os = "macos") {
        &[(wgpu::Backends::METAL, "metal")]
    } else if cfg!(target_os = "windows") {
        &[
            (wgpu::Backends::DX12, "dx12"),
            (wgpu::Backends::VULKAN, "vulkan"),
        ]
    } else {
        &[
            (wgpu::Backends::VULKAN, "vulkan"),
            (wgpu::Backends::GL, "gl"),
        ]
    };

    if let Ok(spec) = std::env::var("SURAMAK_WGPU_BACKENDS") {
        let mut chain: Vec<(wgpu::Backends, &'static str)> = Vec::new();
        for part in spec.split(',') {
            match part.trim().to_ascii_lowercase().as_str() {
                "vulkan" => chain.push((wgpu::Backends::VULKAN, "vulkan")),
                "gl" | "gles" => chain.push((wgpu::Backends::GL, "gl")),
                "metal" => chain.push((wgpu::Backends::METAL, "metal")),
                "dx12" => chain.push((wgpu::Backends::DX12, "dx12")),
                "primary" => chain.push((wgpu::Backends::PRIMARY, "primary")),
                "all" => chain.push((wgpu::Backends::all(), "all")),
                "" => {}
                other => {
                    eprintln!("suramak: unknown SURAMAK_WGPU_BACKENDS entry {other:?} — ignoring")
                }
            }
        }
        if !chain.is_empty() {
            return chain;
        }
    }
    default.to_vec()
}

/// PLAN §1 step 7: `PostMultiplied` when the surface offers it, else
/// `PreMultiplied`, else whatever is available (Linux/Xvfb surfaces usually
/// offer only `Opaque`, which is fine — Linux is layout-truth only).
pub(crate) fn pick_alpha_mode(modes: &[wgpu::CompositeAlphaMode]) -> wgpu::CompositeAlphaMode {
    use wgpu::CompositeAlphaMode as Mode;
    [
        Mode::PostMultiplied,
        Mode::PreMultiplied,
        Mode::Inherit,
        Mode::Auto,
        Mode::Opaque,
    ]
    .into_iter()
    .find(|candidate| modes.contains(candidate))
    .unwrap_or(Mode::Opaque)
}

/// Maps persisted `settings.ui.glass` onto `suramak-glass`'s mode enum.
pub(crate) const fn glass_mode_from_settings(mode: SettingsGlassMode) -> suramak_glass::GlassMode {
    match mode {
        SettingsGlassMode::Auto => suramak_glass::GlassMode::Auto,
        SettingsGlassMode::Always => suramak_glass::GlassMode::Always,
        SettingsGlassMode::Never => suramak_glass::GlassMode::Never,
    }
}

/// Whether window glass material should be enabled for the resolved mode.
pub(crate) const fn glass_enabled(mode: suramak_glass::GlassMode) -> bool {
    !matches!(mode, suramak_glass::GlassMode::Never)
}

/// Applies the window material and hands back the handle that drives the
/// floating record control's glass (M8.5).
#[cfg(target_os = "macos")]
fn apply_glass(
    window: &Window,
    mode: suramak_glass::GlassMode,
) -> Option<suramak_glass::GlassHandle> {
    match suramak_glass::apply(window, suramak_glass::GlassConfig::new(mode)) {
        Ok(handle) => {
            if handle.is_applied() {
                tracing::info!(?mode, "AppKit window material applied");
            } else {
                tracing::info!(?mode, "AppKit window material disabled");
            }
            Some(handle)
        }
        Err(err) => {
            tracing::warn!("window material not applied: {err}");
            None
        }
    }
}

/// Windows: applies native Win32 frame chrome (rounded corners on Win11 +
/// live Light/Dark titlebar via `DWMWA_USE_IMMERSIVE_DARK_MODE`) without
/// enabling a transparent backdrop on an opaque DX12/Vulkan swapchain.
#[cfg(target_os = "windows")]
fn apply_glass(
    window: &Window,
    _mode: suramak_glass::GlassMode,
) -> Option<suramak_glass::GlassHandle> {
    match suramak_glass::apply_chrome(window) {
        Ok(handle) => {
            tracing::info!("Windows DWM frame chrome applied");
            Some(handle)
        }
        Err(err) => {
            tracing::warn!("Windows DWM frame chrome not applied: {err}");
            None
        }
    }
}

/// Linux: no window material, so no handle — the UI paints its fallback pill.
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn apply_glass(
    _window: &Window,
    _mode: suramak_glass::GlassMode,
) -> Option<suramak_glass::GlassHandle> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glass_mode_mapping_preserves_variants_and_never_disables_glass() {
        assert_eq!(
            glass_mode_from_settings(SettingsGlassMode::Auto),
            suramak_glass::GlassMode::Auto
        );
        assert_eq!(
            glass_mode_from_settings(SettingsGlassMode::Always),
            suramak_glass::GlassMode::Always
        );
        assert_eq!(
            glass_mode_from_settings(SettingsGlassMode::Never),
            suramak_glass::GlassMode::Never
        );
        assert!(glass_enabled(suramak_glass::GlassMode::Auto));
        assert!(glass_enabled(suramak_glass::GlassMode::Always));
        assert!(!glass_enabled(suramak_glass::GlassMode::Never));
    }

    #[test]
    fn shell_passes_configured_glass_mode_instead_of_default() {
        let source = include_str!("shell.rs");
        let code_before_tests = source.split("#[cfg(test)]").next().unwrap_or(source);
        assert!(
            code_before_tests.contains("suramak_glass::GlassConfig::new(mode)"),
            "apply_glass must forward the configured GlassMode via GlassConfig::new(mode)"
        );
        assert!(
            !code_before_tests
                .contains("suramak_glass::apply(window, suramak_glass::GlassConfig::default())"),
            "apply_glass must not hardcode GlassConfig::default()"
        );
        assert!(
            !code_before_tests.contains("suramak_glass::apply(window, 0"),
            "apply_glass must not hardcode 0 for suramak_glass::apply"
        );
    }

    /// M9e (P1-1): the veto bridge — the callback vetoes only while a
    /// recording is live, records the request, and the frame loop takes it
    /// exactly once. Without a recording the callback answers "proceed"
    /// (AppKit's `NSTerminateNow` — the pre-M9e behaviour).
    #[test]
    fn the_quit_veto_vetoes_only_a_live_recording_and_takes_pending_once() {
        let ctx = egui::Context::default();
        // Count the wakes: a veto must ask for a repaint (that is what makes
        // the confirm paint without any further input).
        let wakes = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let counter = Arc::clone(&wakes);
        ctx.set_request_repaint_callback(move |_| {
            counter.fetch_add(1, Ordering::SeqCst);
        });
        let veto = Arc::new(QuitVeto::default());
        let callback = veto.callback(ctx);

        assert!(
            !callback(),
            "no recording: the quit proceeds (NSTerminateNow)"
        );
        assert!(!veto.take_pending(), "nothing was recorded");
        assert_eq!(
            wakes.load(Ordering::SeqCst),
            0,
            "a proceeding quit does not wake"
        );

        veto.set_live(true);
        assert!(callback(), "live recording: the termination is cancelled");
        assert!(veto.take_pending(), "the request is recorded");
        assert!(!veto.take_pending(), "the pending flag is one-shot");
        assert_eq!(wakes.load(Ordering::SeqCst), 1, "the veto woke the loop");

        veto.set_live(false);
        assert!(!callback(), "the recording ended: the quit proceeds");
    }
}
