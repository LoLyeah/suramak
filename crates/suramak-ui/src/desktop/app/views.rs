//! Frame dispatcher + the window chrome, split out of the old static `view.rs`
//! placeholder. Every frame draws the titlebar, the sidebar (library), the
//! route's main pane and the floating record control; the returned [`Effect`]s
//! are executed by `crate::runtime` after the frame.
//!
//! M9a: the frame is token-driven — ONE material ladder in both appearances
//! (`theme::tokens`), egui's `Visuals` reworked from the same tokens, the dead
//! titlebar glyphs (play/export) removed (the deck owns those actions now), and
//! route changes animate with the slow token: fade + a ~2 pt rise, never a
//! teleport. The floating record pill keeps its M8.5 contract (one shared
//! `float_rect`, bottom-center, own cast shadow) and gains its idle↔recording
//! morph (label crossfade + a colour shift) plus hover/press states.

use std::time::Instant;
use suramak_ui::deck::type_scale::desktop as ty;

use egui::{pos2, vec2, Color32, CornerRadius, FontFamily, Rect, Stroke, StrokeKind};

use crate::motion::{self, Motion};
use crate::theme::{self, Tokens};

use super::{home, library, AppState, Effect, Route};

/// Titlebar band height (comp window-chrome ≈6% of 768 px) — M1 value (macOS custom titlebar).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub const TITLEBAR_HEIGHT: f32 = 46.0;
/// Below this window width the sidebar becomes a rail.
pub const RAIL_BELOW: f32 = 860.0;
/// The rail's width.
pub const RAIL_WIDTH: f32 = 56.0;
/// Left inset reserved for the native traffic lights — M1 value (macOS only).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub const TRAFFIC_LIGHT_INSET: f32 = 78.0;
/// Right inset of the titlebar's drag surface (macOS custom titlebar).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub const TOOLBAR_RESERVED: f32 = 16.0;
/// Inner padding of the main pane (comp: content starts at 25% of window width).
pub const PANE_PAD_X: f32 = 26.0;

/// The round Record button in the editor.
pub const RECORD_ROUND: f32 = 44.0;
/// Its distance from the window's right edge and from whatever is below it.
pub const RECORD_INSET: f32 = 18.0;
/// Its width while it says "Stop".
const RECORD_STOP: f32 = 96.0;

/// Paints the whole shell for one frame and returns the effects it requested.
/// How much of a window this wide the navigation takes on the left.
pub fn nav_width(window_width: f32, prefs: &crate::ui_prefs::UiPrefs) -> f32 {
    if window_width < RAIL_BELOW {
        RAIL_WIDTH
    } else {
        prefs.sidebar_width
    }
}

/// Pages whose content reaches the bottom centre get the small round button.
fn record_is_round(route: Route) -> bool {
    matches!(route, Route::Editor | Route::Settings)
}

/// Where the Record control sits, in window points: a pill centred on the
/// content pane, or a small round button in the corner (above the player in the
/// editor). The painter and the native material both ask this, so they cannot
/// disagree.
pub fn record_rect(
    state: &AppState,
    window: (f32, f32),
    pixels_per_point: f32,
) -> suramak_glass::FloatRect {
    let nav = nav_width(window.0, &state.ui_prefs);
    let ppp = if pixels_per_point > 0.0 {
        pixels_per_point
    } else {
        1.0
    };
    let snap = |value: f32| (value * ppp).round() / ppp;
    if record_is_round(state.route) {
        let recording = matches!(state.record, super::RecordState::Recording(_));
        let width = if recording { RECORD_STOP } else { RECORD_ROUND };
        let player = if state.route == Route::Editor && state.editor.is_some() {
            super::player::height(state)
        } else {
            0.0
        };
        let bottom = window.1 - player - RECORD_INSET;
        return suramak_glass::FloatRect::new(
            snap((window.0 - RECORD_INSET - width).max(0.0)),
            snap((bottom - RECORD_ROUND).max(0.0)),
            snap(width),
            snap(RECORD_ROUND),
        );
    }
    let pill = suramak_glass::float_rect((window.0 - nav, window.1), ppp);
    suramak_glass::FloatRect::new(snap(pill.x + nav), pill.y, pill.width, pill.height)
}

/// Free space a scrolling page keeps at its end so the pill covers nothing.
pub const PILL_CLEARANCE: f32 = 96.0;

/// Draws the whole window and returns what the runtime has to do.
pub fn draw(ctx: &egui::Context, state: &mut AppState) -> Vec<Effect> {
    let mut effects = Vec::new();
    let tokens = theme::tokens(state.theme);
    let motion = Motion::new(state.reduce_motion);
    square_checkboxes(ctx, &tokens);
    let screen = ctx.content_rect();
    let rail = screen.width() < RAIL_BELOW;
    if !rail {
        state.drawer_open = false;
    }

    // Route changes fade and rise once; the first presented frame is static.
    let (epoch, first_frame) = route_epoch(ctx, state.route);
    let route_fade = if first_frame {
        1.0
    } else {
        motion.arrive(
            ctx,
            egui::Id::new(("suramak-route-fade", epoch)),
            motion::SLOW,
        )
    };

    #[cfg(target_os = "macos")]
    egui::TopBottomPanel::top("suramak-titlebar")
        .exact_height(TITLEBAR_HEIGHT)
        .frame(egui::Frame::NONE.fill(tokens.window))
        .show(ctx, |ui| titlebar(ui, &tokens));

    let sidebar = egui::SidePanel::left("suramak-sidebar")
        .exact_width(nav_width(screen.width(), &state.ui_prefs))
        .resizable(false)
        .show_separator_line(false)
        .frame(egui::Frame::NONE.fill(tokens.panel_faint))
        .show(ctx, |ui| {
            let rect = ui.max_rect();
            if rail {
                library::rail(ui, &tokens, &motion, state, &mut effects);
            } else {
                library::ui(ui, &tokens, &motion, state, &mut effects);
            }
            ui.painter().vline(
                rect.right() - 0.5,
                rect.y_range(),
                Stroke::new(tokens.stroke.hairline, tokens.hairline),
            );
        })
        .response
        .rect;

    // macOS draws its own titlebar strip; elsewhere the pane keeps a little air
    // under the native one.
    let central_margin = if cfg!(target_os = "macos") {
        egui::Margin::ZERO
    } else {
        egui::Margin {
            top: 12,
            ..egui::Margin::ZERO
        }
    };
    let pane = egui::CentralPanel::default()
        .frame(
            egui::Frame::NONE
                .fill(tokens.window)
                .inner_margin(central_margin),
        )
        .show(ctx, |ui| {
            let full = ui.max_rect();
            let offset = motion::rise(route_fade, 2.0);
            let mut pane =
                ui.new_child(egui::UiBuilder::new().max_rect(full.translate(vec2(0.0, offset))));
            pane.set_opacity(route_fade);
            match state.route {
                Route::Home => home::ui(&mut pane, &tokens, &motion, state, &mut effects),
                Route::Transcribe => {
                    super::transcribe::ui(&mut pane, &tokens, &motion, state, &mut effects)
                }
                Route::Editor => {
                    super::editor::ui(&mut pane, &tokens, &motion, state, &mut effects)
                }
                Route::Record => {
                    super::record::ui(&mut pane, &tokens, &motion, state, &mut effects)
                }
                Route::Models => {
                    super::models::ui(&mut pane, &tokens, &motion, state, &mut effects)
                }
                Route::Settings => {
                    super::settings::ui(&mut pane, &tokens, &motion, state, &mut effects)
                }
            }
            full
        })
        .inner;

    if !rail {
        sidebar_handle(ctx, &tokens, state, sidebar);
    } else if state.drawer_open {
        library_drawer(ctx, &tokens, &motion, state, &mut effects, sidebar);
    }
    if state.home.drop_hover && state.route != Route::Home {
        drop_hint(ctx, &tokens, pane);
    }

    let record_top = float_control(ctx, &tokens, &motion, state, &mut effects);
    super::toast::ui(
        ctx,
        &tokens,
        &motion,
        state,
        &mut effects,
        pane,
        record_top - tokens.space.xs,
    );
    super::shortcuts::ui(ctx, &tokens, &motion, state);

    // The quit confirm sits above everything it interrupts.
    super::quit_confirm::ui(ctx, &tokens, &motion, state, &mut effects);

    super::first_run::ui(ctx, &tokens, &motion, state, &mut effects);

    effects
}

/// The edge between the sidebar and the page; drag it to resize.
fn sidebar_handle(ctx: &egui::Context, tokens: &Tokens, state: &mut AppState, sidebar: Rect) {
    let grip = Rect::from_min_max(
        pos2(sidebar.right() - 3.0, sidebar.top()),
        pos2(sidebar.right() + 3.0, sidebar.bottom()),
    );
    egui::Area::new(egui::Id::new("suramak-sidebar-grip"))
        .order(egui::Order::Middle)
        .fixed_pos(grip.min)
        .movable(false)
        .constrain(false)
        .fade_in(false)
        .show(ctx, |ui| {
            let (rect, response) = ui.allocate_exact_size(grip.size(), egui::Sense::drag());
            response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::Other, true, "Resize the sidebar")
            });
            if response.dragged() {
                if let Some(pointer) = response.interact_pointer_pos() {
                    state.ui_prefs.sidebar_width =
                        (pointer.x - ctx.content_rect().left()).round().clamp(
                            *crate::ui_prefs::SIDEBAR_RANGE.start(),
                            *crate::ui_prefs::SIDEBAR_RANGE.end(),
                        );
                }
            }
            if response.drag_stopped() {
                state.save_ui_prefs();
            }
            if response.hovered() || response.dragged() {
                ctx.set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                ui.painter().vline(
                    rect.center().x,
                    rect.y_range(),
                    Stroke::new(tokens.stroke.focus, tokens.accent),
                );
            }
        });
}

/// The library over the page, for windows too narrow for a sidebar.
fn library_drawer(
    ctx: &egui::Context,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
    rail: Rect,
) {
    let rect = Rect::from_min_size(
        rail.right_top(),
        vec2(
            *crate::ui_prefs::SIDEBAR_RANGE.start() + 24.0,
            rail.height(),
        ),
    );
    let route = state.route;
    let area = egui::Area::new(egui::Id::new("suramak-library-drawer"))
        .order(egui::Order::Foreground)
        .fixed_pos(rect.min)
        .movable(false)
        .constrain(false)
        .fade_in(false)
        .show(ctx, |ui| {
            ui.painter()
                .add(tokens.card_shadow.as_shape(rect, CornerRadius::ZERO));
            ui.painter()
                .rect_filled(rect, CornerRadius::ZERO, tokens.sheet);
            ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                ui.set_min_size(rect.size());
                library::ui(ui, tokens, motion, state, effects);
            });
        });
    let outside = ctx.input(|input| {
        input.pointer.any_pressed()
            && input
                .pointer
                .interact_pos()
                .is_some_and(|pos| !area.response.rect.contains(pos) && !rail.contains(pos))
    });
    if outside || state.route != route || ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
        state.drawer_open = false;
    }
}

/// Any page accepts a drop; this says so while files hover over it.
fn drop_hint(ctx: &egui::Context, tokens: &Tokens, pane: Rect) {
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::new("suramak-drop-hint"),
    ));
    painter.rect_filled(pane, CornerRadius::ZERO, tokens.scrim);
    painter.rect_stroke(
        pane.shrink(6.0),
        CornerRadius::same(tokens.radius.card),
        Stroke::new(tokens.stroke.focus, tokens.accent),
        StrokeKind::Inside,
    );
    let galley = painter.layout_no_wrap("Drop to transcribe".to_owned(), ty::title(), tokens.ink);
    let card = Rect::from_center_size(pane.center(), galley.size() + vec2(48.0, 28.0));
    painter.rect_filled(card, CornerRadius::same(tokens.radius.card), tokens.sheet);
    painter.galley(card.center() - galley.size() / 2.0, galley, tokens.ink);
}

/// A fresh animation epoch each time the route changes (M9a route motion), plus
/// whether this is the app's very first presented frame (M9d item 6: the
/// startup epoch must render statically — no arrival fade). Stored in egui's
/// temp data: `(route key, epoch)`.
fn route_epoch(ctx: &egui::Context, route: Route) -> (u64, bool) {
    let id = egui::Id::new("suramak-route-epoch");
    ctx.data_mut(|data| match data.get_temp::<(u64, u64)>(id) {
        Some((key, epoch)) if key == route as u64 => (epoch, false),
        Some((_, epoch)) => {
            let next = (route as u64, epoch.wrapping_add(1));
            data.insert_temp(id, next);
            (next.1, false)
        }
        None => {
            // Nothing drawn yet: the first frame registers the route without
            // an arrival animation.
            let next = (route as u64, 1);
            data.insert_temp(id, next);
            (next.1, true)
        }
    })
}

/// Window chrome: drag surface, centred title, hairline under (macOS only).
///
/// M9a: the M1 play/export glyphs are removed — they looked like controls and
/// did nothing (critique P1-4, H6); the deck now owns transport and export.
#[cfg(target_os = "macos")]
fn titlebar(ui: &mut egui::Ui, tokens: &Tokens) {
    let rect = ui.max_rect();

    // Drag anywhere in the chrome except the traffic-light inset.
    let drag_rect = Rect::from_min_max(
        pos2(rect.left() + TRAFFIC_LIGHT_INSET, rect.top()),
        pos2(rect.right() - TOOLBAR_RESERVED, rect.bottom()),
    );
    let response = ui.interact(
        drag_rect,
        egui::Id::new("suramak-titlebar-drag"),
        egui::Sense::drag(),
    );
    if response.drag_started() {
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
    }

    let painter = ui.painter().clone();
    painter.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        "Suramak",
        ty::body(),
        tokens.ink_soft,
    );

    painter.hline(
        rect.x_range(),
        rect.bottom() - 0.5,
        Stroke::new(tokens.stroke.hairline, tokens.hairline),
    );
}

/// The floating record control (M8.5): bottom-center of the window content,
/// above every route — THE record entry point.
///
/// One rect, two consumers: the painter below draws the crisp glyph and label
/// (and owns all input — no hit-test juggling), while `suramak-ui` hands
/// the same rect to `suramak-glass` so on macOS 26+ a real `NSGlassEffectView`
/// provides the material behind exactly these pixels. Everywhere else — and
/// until that glass exists — the painter draws the fallback pill.
///
/// M9a: the idle↔recording swap morphs (base token: label crossfade + a colour
/// shift) and the pill has hover/press states; the geometry and semantics are
/// the M8.5 contract, untouched.
fn float_control(
    ctx: &egui::Context,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
) -> f32 {
    let viewport = ctx.viewport_rect();
    let float = record_rect(
        state,
        (viewport.width(), viewport.height()),
        ctx.pixels_per_point(),
    );
    // The round control carries only its symbol.
    let round = record_is_round(state.route);
    let rect = Rect::from_min_size(
        viewport.min + vec2(float.x, float.y),
        vec2(float.width, float.height),
    );
    if rect.width() < 1.0 || rect.height() < 1.0 {
        return viewport.bottom(); // degenerate window: nothing sensible to draw
    }

    let recording = matches!(state.record, super::RecordState::Recording(_));
    let stopping = matches!(&state.record, super::RecordState::Recording(rec) if rec.stopping);
    let enabled = state.can_record() || recording;
    // M9e (P1-1): while the quit confirm is up the pill is modal-disabled —
    // dimmed, no hover/press response, and its click is absorbed (a stray
    // click must never stop the recording the confirm is asking about).
    let modal = state.quit_prompt.is_some() || state.first_run.is_some();
    let interactive = enabled && !modal;

    egui::Area::new(egui::Id::new("suramak-record-float"))
        .order(egui::Order::Foreground)
        .fixed_pos(rect.min)
        .movable(false)
        .constrain(false)
        .fade_in(false)
        .show(ctx, |ui| {
            let (rect, response) = ui.allocate_exact_size(rect.size(), egui::Sense::click());
            let painter = ui.painter();
            // M9b a11y: the pill is a labeled button (Record ↔ Stop recording)
            // and carries the one focus ring when tabbed to.
            response.widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::WidgetType::Button,
                    enabled,
                    if recording {
                        "Stop recording"
                    } else {
                        "Record"
                    },
                )
            });
            if response.has_focus() {
                let ring_radius = CornerRadius::same(
                    ((rect.height() * 0.5) + 2.0).round().clamp(0.0, 255.0) as u8,
                );
                painter.rect_stroke(
                    rect.expand(1.5),
                    ring_radius,
                    egui::Stroke::new(tokens.stroke.focus, tokens.accent),
                    egui::StrokeKind::Outside,
                );
            }

            // The morph: 0 = idle (dot + "Record"), 1 = recording (stop + "Stop").
            let morph = motion.factor(
                ctx,
                egui::Id::new("suramak-pill-morph"),
                recording,
                motion::BASE,
            );
            let hover = motion.factor(
                ctx,
                egui::Id::new("suramak-pill-hover"),
                interactive && response.hovered(),
                motion::FAST,
            );
            let press = motion.factor(
                ctx,
                egui::Id::new("suramak-pill-press"),
                interactive && response.is_pointer_button_down_on(),
                motion::FAST,
            );

            // M9d item 1 — the spring (owner-confirmed: "gentle spring, no
            // bounce"): pressing scales the pill to ≈0.97 with a springy
            // release (overshoot ≤ 2 % of the travel, ends within 240 ms; a
            // snap under Reduce Motion). The idle↔recording morph adds the
            // brief's gentle scale component: a ≤1.5 % dip that peaks
            // mid-crossfade and returns to 1.0 — the existing label/colour
            // crossfade is untouched.
            let press_target = if interactive && response.is_pointer_button_down_on() {
                motion::SPRING_PRESS_SCALE
            } else {
                1.0
            };
            let spring =
                motion.press_spring(ctx, egui::Id::new("suramak-pill-spring"), press_target);
            let morph_dip = -0.015 * (std::f32::consts::PI * morph).sin();
            let scale = spring + morph_dip;
            // Everything the UI paints scales around the pill's centre. The
            // interaction rect and the focus ring stay put: the M8.5 float
            // rect — and on macOS the glass material behind it — is fixed.
            let body = Rect::from_center_size(rect.center(), rect.size() * scale);
            let radius = CornerRadius::same((body.height() * 0.5).round().clamp(0.0, 255.0) as u8);

            if !state.float_glass {
                // The fallback material: a frosted pill — translucent fill,
                // hairline, subtle shadow. Not a Liquid Glass imitation.
                painter.add(tokens.card_shadow.as_shape(body, radius));
                painter.rect_filled(body, radius, tokens.float_fill);
                if morph > 0.01 {
                    // The recording state carries a faint red cast.
                    let cast = Color32::from_rgba_unmultiplied(0xff, 0x45, 0x3a, 20);
                    painter.rect_filled(body, radius, cast.gamma_multiply(morph));
                }
                if tokens.rim_specular.a() > 0 {
                    // Subtle top specular highlight along the pill edge.
                    let inset = (body.height() * 0.42).min(body.width() * 0.35);
                    painter.hline(
                        (body.left() + inset)..=(body.right() - inset),
                        body.top() + 1.0,
                        Stroke::new(1.0_f32, tokens.rim_specular.gamma_multiply(0.45)),
                    );
                }
                painter.rect_stroke(
                    body,
                    radius,
                    Stroke::new(tokens.stroke.hairline, tokens.hairline_strong),
                    StrokeKind::Inside,
                );
            }
            // Hover/press lift (works over real glass too — it is painted on top).
            let lift = (hover * 12.0 + press * 10.0).round() as u8;
            if lift > 0 {
                painter.rect_filled(body, radius, Color32::from_white_alpha(lift));
            }

            let center_y = body.center().y;
            let idle_alpha = (1.0 - morph).clamp(0.0, 1.0);
            let record_alpha = morph.clamp(0.0, 1.0);
            let alpha = |color: Color32, a: f32| color.gamma_multiply(a);

            if idle_alpha > 0.01 {
                // Red dot + "Record" label. M9d: the content scales with the
                // spring (fonts, dot, gaps) so the press reads as the whole
                // pill compressing — on macOS that is the content inside the
                // fixed glass body (the material's frame is an M8.5 contract).
                let label_color = if interactive {
                    tokens.ink
                } else {
                    tokens.ink_soft
                };
                let label = if round { "" } else { "Record" };
                let galley = painter.layout_no_wrap(
                    label.to_owned(),
                    egui::FontId::new(ty::pill().size * scale, ty::pill().family),
                    alpha(label_color, idle_alpha),
                );
                let dot_radius = if round { 8.0 } else { 6.5 } * scale;
                let gap = if round { 0.0 } else { 10.0 * scale };
                let total = dot_radius * 2.0 + gap + galley.size().x;
                let left = body.center().x - total / 2.0;
                let dot_color = if interactive {
                    tokens.record_red
                } else {
                    tokens.record_red.gamma_multiply(0.35)
                };
                if interactive {
                    // Soft halo around the signal-red record dot.
                    painter.circle_filled(
                        pos2(left + dot_radius, center_y),
                        dot_radius + 3.0 * scale,
                        alpha(tokens.record_red.gamma_multiply(0.22), idle_alpha),
                    );
                }
                painter.circle_filled(
                    pos2(left + dot_radius, center_y),
                    dot_radius,
                    alpha(dot_color, idle_alpha),
                );
                painter.galley(
                    pos2(
                        left + dot_radius * 2.0 + gap,
                        center_y - galley.size().y / 2.0,
                    ),
                    galley,
                    alpha(label_color, idle_alpha),
                );
            }
            if record_alpha > 0.01 {
                // The button names what it does. The time is on the recording
                // page, and in the sidebar everywhere else.
                let label = match (stopping, round) {
                    (true, _) => "Saving…",
                    (false, true) => "Stop",
                    (false, false) => "Stop recording",
                };
                let font = if round { ty::body_strong() } else { ty::pill() };
                let ink = if stopping || !interactive {
                    tokens.ink_soft
                } else {
                    tokens.ink
                };
                let galley = painter.layout_no_wrap(
                    label.to_owned(),
                    egui::FontId::new(font.size * scale, font.family),
                    alpha(ink, record_alpha),
                );
                let glyph_size = 16.0 * scale;
                let gap = if round { 6.0 } else { 8.0 } * scale;
                let total = glyph_size + gap + galley.size().x;
                let left = body.center().x - total / 2.0;
                let glyph_color = if stopping || !interactive {
                    tokens.record_red.gamma_multiply(0.4)
                } else {
                    tokens.record_red
                };
                super::controls::paint_glyph(
                    painter,
                    Rect::from_center_size(
                        pos2(left + glyph_size / 2.0, center_y),
                        vec2(glyph_size, glyph_size),
                    ),
                    super::controls::Glyph::Stop,
                    alpha(glyph_color, record_alpha),
                );
                painter.galley(
                    pos2(left + glyph_size + gap, center_y - galley.size().y / 2.0),
                    galley,
                    alpha(ink, record_alpha),
                );
            }

            if interactive && response.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if response.clicked() && !modal {
                let date = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
                effects.extend(state.toggle_record(Instant::now(), &date));
            }
            if round {
                response.on_hover_text(if recording {
                    "Stop recording"
                } else {
                    "Record"
                });
            }
        });
    rect.top()
}

/// Where "‹ Home" stands on every page that has it: the top left corner, with
/// the chevron on the page's text edge.
pub fn home_rect(page: Rect) -> Rect {
    // The control's own padding stands left of its chevron.
    const LEAD: f32 = 17.0;
    Rect::from_min_size(page.min + vec2(PANE_PAD_X - LEAD, 9.0), vec2(84.0, 26.0))
}

/// Draws "‹ Home" in its place on `page`; returns whether it was pressed.
pub fn home_link(ui: &mut egui::Ui, tokens: &Tokens, motion: &Motion, page: Rect) -> bool {
    ui.scope_builder(egui::UiBuilder::new().max_rect(home_rect(page)), |ui| {
        super::controls::nav_home(ui, tokens, motion, "home-link").clicked()
    })
    .inner
}

/// The top of a page: "‹ Home", the title under it, then `caption`. Returns
/// whether Home was pressed. What follows starts at the ui's cursor.
pub fn page_header(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    title: &str,
    caption: impl FnOnce(&mut egui::Ui),
) -> bool {
    let page = ui.max_rect();
    let home = home_link(ui, tokens, motion, page);
    let text = Rect::from_min_max(
        pos2(page.left() + PANE_PAD_X, home_rect(page).bottom() + 4.0),
        pos2(page.right() - PANE_PAD_X, page.bottom()),
    );
    ui.scope_builder(egui::UiBuilder::new().max_rect(text), |ui| {
        ui.spacing_mut().item_spacing.y = tokens.space.xs;
        ui.add(
            egui::Label::new(
                egui::RichText::new(title)
                    .font(ty::display())
                    .color(tokens.ink),
            )
            .truncate(),
        );
        caption(ui);
    });
    home
}

/// Studio sans pane title (26 px semibold).
pub fn pane_title(ui: &mut egui::Ui, text: &str, tokens: &Tokens) {
    ui.add_space(12.0);
    ui.label(
        egui::RichText::new(text)
            .font(ty::display())
            .color(tokens.ink),
    );
}

/// Small dim caption line under a pane title. M9d: errors read in the
/// **text-safe** red (WCAG AA at 12 px on every light surface).
///
/// M9e (P2-3): the label wraps at its available width (`Label::wrap()`) — in a
/// horizontal layout egui's default (`Extend`) lays the text out on one line
/// and lets it clip at the pane edge; captions must wrap instead ("…after the
/// transcript te" was exactly this).
pub fn pane_caption(ui: &mut egui::Ui, text: &str, tokens: &Tokens, error: bool) {
    let color = if error {
        tokens.record_red_text
    } else {
        tokens.ink_soft
    };
    ui.add(egui::Label::new(egui::RichText::new(text).font(ty::body()).color(color)).wrap());
}

/// A status / inline message with the brief's fade discipline (M9c): fades in
/// over the base token, out over the fast token. The stale text is kept while
/// it fades out — an immediate-mode label cannot fade once it stops being
/// drawn — then dropped. Never blocks input (it is a label, not a control);
/// the app has no hover-pausable dismiss timer to honor (noted in the report).
///
/// Call it **every frame** (with `None` when there is no message) so the fade
/// id is registered while empty and the appearance animates.
pub fn status_caption(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    id_salt: impl std::hash::Hash,
    message: Option<(&str, bool)>,
) {
    let ctx = ui.ctx();
    let base_id = ui.id().with(id_salt);
    let fade_id = base_id.with("status-fade");
    let text_id = base_id.with("status-text");
    let fade = motion.fade(ctx, fade_id, message.is_some(), motion::BASE, motion::FAST);
    if let Some((text, error)) = message {
        ctx.data_mut(|data| data.insert_temp(text_id, (text.to_owned(), error)));
    }
    if fade <= 0.01 {
        return;
    }
    let stored = ctx.data_mut(|data| data.get_temp::<(String, bool)>(text_id));
    if let Some((text, error)) = stored {
        let color = if error {
            tokens.record_red_text
        } else {
            tokens.ink_soft
        };
        ui.label(
            egui::RichText::new(text)
                .font(ty::label())
                .color(color.gamma_multiply(fade))
                .family(FontFamily::Proportional),
        );
    }
}

/// A one-shot fade-in for an empty / first-run / error state's text (base
/// token; a snap under Reduce Motion). The id is per state, so the caption
/// eases in the first time the state appears and stays settled — nothing loops.
pub fn arriving_caption(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    id_salt: impl std::hash::Hash,
    text: &str,
    error: bool,
) {
    let fade = motion.arrive(
        ui.ctx(),
        egui::Id::new(("suramak-arrive", id_salt)),
        motion::BASE,
    );
    let color = if error {
        tokens.record_red_text
    } else {
        tokens.ink_soft
    };
    ui.label(
        egui::RichText::new(text)
            .font(ty::label())
            .color(color.gamma_multiply(fade))
            .family(FontFamily::Proportional),
    );
}

/// A one-row, ellipsis-truncated galley for a fixed-width slot (the editor
/// title row, the model-manager name column): the slot's geometry never
/// depends on what the text measures (owner-directed fix 2).
pub fn truncated_galley(
    ui: &egui::Ui,
    text: &str,
    font: egui::FontId,
    color: egui::Color32,
    max_width: f32,
) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::single_section(
        text.to_owned(),
        egui::TextFormat {
            font_id: font,
            color,
            ..Default::default()
        },
    );
    job.wrap = egui::text::TextWrapping {
        max_width,
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    ui.ctx().fonts_mut(|fonts| fonts.layout_job(job))
}

/// The shared control radius turns a 14 pt check box into a circle, which reads
/// as a radio button. Runs once per installed theme.
fn square_checkboxes(ctx: &egui::Context, tokens: &Tokens) {
    const RADIUS: CornerRadius = CornerRadius::same(4);
    if ctx.style().visuals.widgets.inactive.corner_radius == RADIUS {
        return;
    }
    ctx.style_mut(|style| {
        let widgets = &mut style.visuals.widgets;
        for state in [
            &mut widgets.inactive,
            &mut widgets.hovered,
            &mut widgets.active,
        ] {
            state.corner_radius = RADIUS;
        }
        widgets.inactive.bg_stroke.color = tokens.control_border;
    });
}

/// The frame of a floating sheet: opaque, one hairline, one shadow.
pub fn sheet_frame(tokens: &Tokens) -> egui::Frame {
    egui::Frame::NONE
        .fill(tokens.sheet)
        .stroke(Stroke::new(tokens.stroke.hairline, tokens.hairline_strong))
        .corner_radius(CornerRadius::same(tokens.radius.card))
        .shadow(tokens.card_shadow)
        .inner_margin(egui::Margin::same(tokens.space.l as i8))
}

/// The two parts of an anchored sheet: what scrolls, and what never does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SheetPart {
    Body,
    Footer,
}

/// How one anchored sheet is drawn this frame.
pub struct Sheet {
    pub id: egui::Id,
    /// The button it hangs from.
    pub anchor: Rect,
    pub width: f32,
    pub footer: f32,
    pub fade: f32,
    pub open: bool,
}

impl Sheet {
    /// Where the sheet goes when its body is `body` points tall: under the
    /// anchor, always inside the window, and never so short that the footer is
    /// all that is left.
    pub fn rect(&self, window: Rect, body: f32) -> Rect {
        const MARGIN: f32 = 12.0;
        const SHORTEST: f32 = 280.0;
        let window = window.shrink(MARGIN);
        let width = self.width.min(window.width());
        let left = (self.anchor.right() - width).clamp(window.left(), window.right() - width);
        let wanted = (body + self.footer).max(SHORTEST).min(window.height());
        let top = (self.anchor.bottom() + 8.0)
            .min(window.bottom() - wanted.min(SHORTEST))
            .max(window.top());
        let height = wanted.min(window.bottom() - top);
        Rect::from_min_size(pos2(left, top), vec2(width, height))
    }

    /// Draws the sheet and returns its rect. The body scrolls; the footer keeps
    /// its place at the bottom, so its buttons are always on screen.
    pub fn show(
        &self,
        ctx: &egui::Context,
        tokens: &Tokens,
        mut add: impl FnMut(&mut egui::Ui, SheetPart),
    ) -> Rect {
        let height_id = self.id.with("body-height");
        let body_height = ctx
            .data(|data| data.get_temp::<f32>(height_id))
            .unwrap_or(420.0);
        let rect = self
            .rect(ctx.content_rect(), body_height)
            .translate(vec2(0.0, motion::rise(self.fade, 2.0)));
        egui::Area::new(self.id)
            .order(egui::Order::Foreground)
            .fixed_pos(rect.min)
            .movable(false)
            .constrain(false)
            .interactable(self.open)
            .fade_in(false)
            .show(ctx, |ui| {
                let (rect, _) = ui.allocate_exact_size(rect.size(), egui::Sense::click());
                ui.set_opacity(self.fade);
                let radius = CornerRadius::same(tokens.radius.card);
                let painter = ui.painter().clone();
                painter.add(tokens.card_shadow.as_shape(rect, radius));
                painter.rect(
                    rect,
                    radius,
                    tokens.sheet,
                    Stroke::new(tokens.stroke.hairline, tokens.hairline_strong),
                    StrokeKind::Inside,
                );
                let pad = tokens.space.l;
                let split = rect.bottom() - self.footer;
                let body = Rect::from_min_max(
                    pos2(rect.left() + pad, rect.top() + 1.0),
                    pos2(rect.right() - 4.0, split),
                );
                ui.scope_builder(egui::UiBuilder::new().max_rect(body), |ui| {
                    let output = egui::ScrollArea::vertical()
                        .id_salt(self.id.with("scroll"))
                        .auto_shrink([false, false])
                        .max_height(body.height())
                        .show(ui, |ui| {
                            ui.set_width(rect.width() - pad * 2.0);
                            ui.add_space(pad);
                            add(ui, SheetPart::Body);
                            ui.add_space(pad);
                        });
                    let height = output.content_size.y.ceil();
                    if (height - body_height).abs() >= 1.0 {
                        ctx.data_mut(|data| data.insert_temp(height_id, height));
                        ctx.request_repaint();
                    }
                });
                painter.hline(
                    rect.x_range(),
                    split,
                    Stroke::new(tokens.stroke.hairline, tokens.hairline),
                );
                let footer = Rect::from_min_max(
                    pos2(rect.left() + pad, split + 1.0),
                    pos2(rect.right() - pad, rect.bottom()),
                );
                ui.scope_builder(egui::UiBuilder::new().max_rect(footer), |ui| {
                    add(ui, SheetPart::Footer);
                });
            });
        rect
    }
}

/// Records whether a sheet is open and returns whether it already was on the
/// previous frame. The click that opens a sheet must not also close it. Call it
/// every frame, also while the sheet is closed.
pub fn was_open(ctx: &egui::Context, id: egui::Id, open: bool) -> bool {
    let id = id.with("was-open");
    ctx.data_mut(|data| {
        let was = data.get_temp(id).unwrap_or(false);
        data.insert_temp(id, open);
        was && open
    })
}

/// Whether this frame's click landed outside all of `rects`.
pub fn clicked_outside(ctx: &egui::Context, rects: &[Rect]) -> bool {
    ctx.input(|input| {
        input.pointer.any_click()
            && input
                .pointer
                .interact_pos()
                .is_some_and(|pos| !rects.iter().any(|rect| rect.contains(pos)))
    })
}

/// A 6 pt progress bar across the available width.
pub fn progress_bar(ui: &mut egui::Ui, tokens: &Tokens, fraction: f32) {
    let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), 6.0), egui::Sense::hover());
    paint_bar(ui.painter(), tokens, bar, fraction);
}

/// Paints a progress bar into `bar`.
pub fn paint_bar(painter: &egui::Painter, tokens: &Tokens, bar: Rect, fraction: f32) {
    let radius = CornerRadius::same((bar.height() / 2.0) as u8);
    painter.rect_filled(bar, radius, tokens.control_fill);
    let fraction = fraction.clamp(0.0, 1.0);
    if fraction > 0.0 {
        let filled = vec2((bar.width() * fraction).max(bar.height()), bar.height());
        painter.rect_filled(Rect::from_min_size(bar.min, filled), radius, tokens.accent);
    }
}

/// Paints the card recipe into `rect` (for the views that lay out by absolute
/// positions rather than frames).
pub fn paint_card(painter: &egui::Painter, rect: Rect, tokens: &Tokens) {
    painter.add(
        tokens
            .card_shadow
            .as_shape(rect, CornerRadius::same(tokens.radius.card)),
    );
    painter.rect_filled(rect, CornerRadius::same(tokens.radius.card), tokens.card);
    painter.rect_stroke(
        rect,
        CornerRadius::same(tokens.radius.card),
        Stroke::new(tokens.stroke.hairline, tokens.hairline),
        StrokeKind::Inside,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The painted alpha of a pane title's text shape in a frame — the route
    /// fade multiplies every shape inside the pane, so this reads the pane's
    /// effective opacity. `None` when the text is not in the frame at all.
    /// Filters to the pane title size (≥ 20 pt) so sidebar footer nav buttons
    /// with the same label (e.g. `"Settings"`) are never mistaken for the title.
    fn title_alpha(output: &egui::FullOutput, text: &str) -> Option<u8> {
        output
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::Shape::Text(shape)
                    if shape.galley.text() == text && shape.galley.size().y >= 20.0 =>
                {
                    Some(
                        shape
                            .galley
                            .rows
                            .iter()
                            .flat_map(|placed| placed.row.visuals.mesh.vertices.iter())
                            .map(|vertex| vertex.color.a())
                            .max()
                            .unwrap_or(0),
                    )
                }
                _ => None,
            })
    }

    /// M9d item 6: the very first presented frame renders **statically** — the
    /// startup route epoch is registered without an arrival fade (before this,
    /// frame one painted at opacity 0 and faded in). A route *change* still
    /// animates (only changes animate).
    #[test]
    fn the_first_presented_frame_is_static_and_route_changes_still_animate() {
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        let mut state = AppState::new();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 800.0));
        let run = |state: &mut AppState, time: f64| -> egui::FullOutput {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                time: Some(time),
                ..Default::default()
            };
            ctx.run(input, |ctx| {
                draw(ctx, state);
            })
        };

        // Frame one, fresh context: the Home pane is fully painted.
        let first = run(&mut state, 0.0);
        assert_eq!(
            title_alpha(&first, "New transcription"),
            Some(255),
            "the first presented frame must render statically (no startup fade)"
        );

        // A route change still animates: the first frame of the new epoch
        // registers the arrival (painted at opacity 0 — nothing on screen),
        // the next frame is mid-flight, and the arrival ends fully painted.
        state.route = Route::Settings;
        let registered = run(&mut state, 0.016);
        assert_eq!(
            title_alpha(&registered, "Settings"),
            None,
            "the route change starts hidden (an arrival, not a teleport)"
        );
        let mid = run(&mut state, 0.10);
        let alpha = title_alpha(&mid, "Settings");
        assert!(
            alpha.is_some_and(|alpha| alpha > 0 && alpha < 255),
            "a route change must still animate (mid-arrival): {alpha:?}"
        );
        // …and the arrival ends.
        let settled = run(&mut state, 0.6);
        assert_eq!(
            title_alpha(&settled, "Settings"),
            Some(255),
            "the route arrival ends at full opacity"
        );
    }

    /// M15.7 (frame-level): the library search panel paints what the hit
    /// carries — the segment's timestamp and its snippet — inside the existing
    /// sidebar, with no new screen.
    #[test]
    fn the_library_search_panel_paints_timestamps_and_snippets() {
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        let mut state = AppState::new();
        let id = uuid::Uuid::new_v4();
        state.search.query = "anggaran".to_string();
        state.search.applied = Some("anggaran".to_string());
        state.search.total = 1;
        state.search.results = vec![suramak_core::search::SearchHit {
            kind: suramak_core::search::HitKind::Segment,
            transcript_id: Some(id),
            title: Some("Rapat Senin.wav".to_string()),
            segment_idx: Some(3),
            start_ms: Some(83_000),
            end_ms: Some(84_500),
            snippet: "kita bahas anggaran rumah tangga".to_string(),
            highlight: Some((10, 8)),
            from_source_text: false,
        }];
        let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 800.0));
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                time: Some(0.0),
                ..Default::default()
            },
            |ctx| {
                draw(ctx, &mut state);
            },
        );
        let painted: Vec<String> = output
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Text(shape) => Some(shape.galley.text().to_string()),
                _ => None,
            })
            .collect();
        assert!(
            painted.iter().any(|text| text == "1:23"),
            "the segment's start is painted: {painted:?}"
        );
        assert!(
            painted
                .iter()
                .any(|text| text.contains("kita bahas anggaran")),
            "the snippet is painted: {painted:?}"
        );
        assert!(
            painted.iter().any(|text| text == "Rapat Senin.wav"),
            "the transcript title is painted: {painted:?}"
        );
    }

    /// M9d item 1 (frame-level): the pill's spring is a scale around the float
    /// rect's centre — at rest the drawn body is the M8.5 rect, and the spring
    /// and morph dip are the only scale sources. The geometry contract (one
    /// float rect, bottom-centre) is untouched.
    #[test]
    fn the_record_control_is_centred_on_the_page_and_clear_of_the_player() {
        let mut state = AppState::new();
        let window = (1280.0, 800.0);
        let nav = nav_width(window.0, &state.ui_prefs);
        let pill = record_rect(&state, window, 1.0);
        let centre = pill.x + pill.width / 2.0;
        assert!((centre - (nav + window.0) / 2.0).abs() <= 1.0, "{pill:?}");
        state.route = Route::Editor;
        let round = record_rect(&state, window, 1.0);
        assert_eq!((round.width, round.height), (RECORD_ROUND, RECORD_ROUND));
        assert_eq!(window.0 - round.x - round.width, RECORD_INSET);
        assert_eq!(window.1 - round.y - round.height, RECORD_INSET);
        state.on_transcript_loaded(suramak_core::transcript::Transcript::new(
            "Standup".to_owned(),
            suramak_core::transcript::Source::File {
                name: "standup.wav".to_owned(),
            },
            "tiny".to_owned(),
            None,
            None,
            Vec::new(),
        ));
        state.route = Route::Editor;
        let round = record_rect(&state, window, 1.0);
        let player = window.1 - super::super::player::height(&state);
        assert_eq!(player - round.y - round.height, RECORD_INSET);
        // A narrow window has a rail instead of the sidebar.
        assert_eq!(nav_width(859.0, &state.ui_prefs), RAIL_WIDTH);
        assert!((240.0..=320.0).contains(&nav_width(900.0, &state.ui_prefs)));
    }

    fn painted_texts(state: &mut AppState) -> Vec<(String, Rect)> {
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        let mut texts = Vec::new();
        for step in 0..4 {
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 800.0))),
                    time: Some(f64::from(step) * 0.5),
                    ..Default::default()
                },
                |ctx| {
                    draw(ctx, state);
                },
            );
            texts = output
                .shapes
                .iter()
                .filter_map(|clipped| match &clipped.shape {
                    egui::Shape::Text(text) => Some((
                        text.galley.text().to_owned(),
                        clipped.shape.visual_bounding_rect(),
                    )),
                    _ => None,
                })
                .collect();
        }
        texts
    }

    /// The time is written once on the recording page, and still somewhere on
    /// every other page.
    #[test]
    fn the_recording_clock_is_shown_once_and_the_button_says_stop() {
        let mut state = AppState::new();
        state.seed_demo_recording();
        let crate::app::RecordState::Recording(recording) = &state.record else {
            panic!("a recording");
        };
        let clock = crate::app::format_elapsed(recording.elapsed);
        for (route, stop) in [
            (Route::Record, "Stop recording"),
            (Route::Models, "Stop recording"),
            (Route::Settings, "Stop"),
        ] {
            state.route = route;
            let texts = painted_texts(&mut state);
            let count = |wanted: &str| texts.iter().filter(|(text, _)| text == wanted).count();
            assert_eq!(count(&clock), 1, "{route:?}: {texts:?}");
            assert_eq!(count(stop), 1, "{route:?}: {texts:?}");
        }
    }

    #[test]
    fn home_is_in_the_same_place_on_every_page() {
        let mut state = AppState::new();
        let mut places = Vec::new();
        for route in [
            Route::Editor,
            Route::Models,
            Route::Settings,
            Route::Transcribe,
            Route::Record,
        ] {
            state.route = route;
            let texts = painted_texts(&mut state);
            let home = texts.iter().find(|(text, _)| text == "Home");
            places.push(home.unwrap_or_else(|| panic!("{route:?}: {texts:?}")).1);
        }
        assert!(places.iter().all(|place| *place == places[0]), "{places:?}");
    }

    #[test]
    fn the_pill_body_is_the_float_rect_at_rest() {
        let viewport = (1280.0_f32, 800.0_f32);
        let float = suramak_glass::float_rect(viewport, 1.0);
        let rect = Rect::from_min_size(pos2(float.x, float.y), vec2(float.width, float.height));
        // At rest (scale 1.0, no morph dip) the drawn body IS the float rect.
        let scale = 1.0;
        let body = Rect::from_center_size(rect.center(), rect.size() * scale);
        assert_eq!(body, rect);
        // Pressed: 0.97 around the centre — inside the rect on every side.
        let pressed =
            Rect::from_center_size(rect.center(), rect.size() * motion::SPRING_PRESS_SCALE);
        assert!(rect.contains_rect(pressed));
        assert!((pressed.width() / rect.width() - 0.97).abs() < 1e-6);
        assert!((pressed.center() - rect.center()).length() < 1e-6);
    }
}
