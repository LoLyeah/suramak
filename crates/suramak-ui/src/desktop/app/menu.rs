//! Popup menus: a "More" button's list of actions.
//!
//! egui's popup owns opening, closing (outside click, Esc) and focus; this
//! module draws the card and the rows in the app's tokens.

use egui::{pos2, vec2, Align2, CornerRadius, Response, Sense, Stroke};

use crate::app::controls;
use crate::theme::Tokens;
use suramak_ui::deck::type_scale::desktop as ty;

const ROW_HEIGHT: f32 = 28.0;

/// Opens under `button` and runs `rows` inside a card of `width`.
pub fn under(button: &Response, tokens: &Tokens, width: f32, rows: impl FnOnce(&mut egui::Ui)) {
    egui::Popup::menu(button)
        .align(egui::RectAlign::BOTTOM_END)
        .gap(4.0)
        .frame(frame(tokens))
        .show(|ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
            rows(ui);
        });
}

/// The same menu, opened by a secondary click on `target`.
pub fn context(target: &Response, tokens: &Tokens, width: f32, rows: impl FnOnce(&mut egui::Ui)) {
    egui::Popup::context_menu(target)
        .frame(frame(tokens))
        .show(|ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
            rows(ui);
        });
}

fn frame(tokens: &Tokens) -> egui::Frame {
    egui::Frame::NONE
        .fill(tokens.sheet)
        .stroke(Stroke::new(tokens.stroke.hairline, tokens.hairline_strong))
        .corner_radius(CornerRadius::same(tokens.radius.card))
        .shadow(tokens.card_shadow)
        .inner_margin(egui::Margin::same(5))
}

/// One action. `trailing` is a shortcut or a state word. Returns whether it was
/// chosen; the menu closes itself.
pub fn item(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    label: &str,
    trailing: &str,
    enabled: bool,
) -> bool {
    row(ui, tokens, label, trailing, enabled, tokens.ink, true)
}

/// An action that removes something: red ink, and the label names the object.
pub fn danger(ui: &mut egui::Ui, tokens: &Tokens, label: &str) -> bool {
    row(ui, tokens, label, "", true, tokens.record_red_text, true)
}

/// An on/off setting: a check mark carries the state. It is painted, because
/// the bundled faces have no "✓".
pub fn toggle(ui: &mut egui::Ui, tokens: &Tokens, label: &str, on: bool) -> bool {
    let right = ui.max_rect().right();
    let top = ui.cursor().top();
    let chosen = row(ui, tokens, label, "", true, tokens.ink, true);
    if on {
        controls::paint_glyph(
            ui.painter(),
            egui::Rect::from_center_size(
                pos2(right - 16.0, top + ROW_HEIGHT / 2.0),
                vec2(16.0, 16.0),
            ),
            controls::Glyph::Check,
            tokens.accent,
        );
    }
    chosen
}

/// A value the row steps through; the menu stays open so it can be pressed
/// again.
pub fn cycle(ui: &mut egui::Ui, tokens: &Tokens, label: &str, value: &str) -> bool {
    row(ui, tokens, label, value, true, tokens.ink, false)
}

pub fn separator(ui: &mut egui::Ui, tokens: &Tokens) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 9.0), Sense::hover());
    ui.painter().hline(
        rect.x_range().shrink(6.0),
        rect.center().y,
        Stroke::new(tokens.stroke.hairline, tokens.hairline),
    );
}

fn row(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    label: &str,
    trailing: &str,
    enabled: bool,
    ink: egui::Color32,
    closes: bool,
) -> bool {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_HEIGHT), sense);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label));
    if enabled && (response.hovered() || response.has_focus()) {
        ui.painter().rect_filled(
            rect,
            CornerRadius::same(tokens.radius.row),
            tokens.surface_hover,
        );
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(tokens.radius.row),
            Stroke::new(tokens.stroke.focus, tokens.accent),
            egui::StrokeKind::Inside,
        );
    }
    let ink = if enabled { ink } else { tokens.ink_faint };
    ui.painter().text(
        pos2(rect.left() + 8.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        ty::body(),
        ink,
    );
    if !trailing.is_empty() {
        ui.painter().text(
            pos2(rect.right() - 8.0, rect.center().y),
            Align2::RIGHT_CENTER,
            trailing,
            ty::meta(),
            tokens.ink_soft,
        );
    }
    let chosen = enabled && response.clicked();
    if chosen && closes {
        ui.close();
    }
    chosen
}
