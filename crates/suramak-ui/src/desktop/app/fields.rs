//! The one text field of the desktop: a filled well with an outline that is
//! visible without hovering (WCAG 1.4.11 asks 3:1 for it) and a 2 px focus ring.

use egui::{vec2, CornerRadius, Margin, Response, Stroke, StrokeKind};

use crate::theme::Tokens;
use suramak_ui::deck::type_scale::desktop as ty;

/// The height of a single-line field.
pub const HEIGHT: f32 = 30.0;

/// Options of [`field`]. `label` is what a screen reader announces.
pub struct Field<'a> {
    pub label: &'a str,
    pub hint: &'a str,
    pub width: f32,
    pub password: bool,
    pub mono: bool,
    /// Room kept free at the right end for a symbol.
    pub trailing: f32,
}

impl<'a> Field<'a> {
    pub fn new(label: &'a str, width: f32) -> Self {
        Self {
            label,
            hint: "",
            width,
            password: false,
            mono: false,
            trailing: 0.0,
        }
    }

    pub fn hint(mut self, hint: &'a str) -> Self {
        self.hint = hint;
        self
    }

    pub fn password(mut self) -> Self {
        self.password = true;
        self
    }

    pub fn trailing(mut self, width: f32) -> Self {
        self.trailing = width;
        self
    }

    pub fn mono(mut self) -> Self {
        self.mono = true;
        self
    }
}

/// A single-line text field.
pub fn field(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    id_salt: impl std::hash::Hash,
    text: &mut String,
    options: Field<'_>,
) -> Response {
    let edit = egui::TextEdit::singleline(text)
        .id_salt(id_salt)
        .frame(false)
        .password(options.password)
        .font(if options.mono { ty::mono() } else { ty::body() })
        .text_color(tokens.ink)
        .hint_text(egui::RichText::new(options.hint).color(tokens.ink_faint))
        .vertical_align(egui::Align::Center)
        .margin(Margin {
            left: 8,
            right: 8 + options.trailing as i8,
            ..Margin::ZERO
        });
    let backdrop = ui.painter().add(egui::Shape::Noop);
    let response = ui.add_sized(vec2(options.width, HEIGHT), edit);
    finish(ui, tokens, backdrop, &response, options.label);
    response
}

/// A multi-line text field of `rows` lines.
pub fn area(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    id_salt: impl std::hash::Hash,
    text: &mut String,
    rows: usize,
    options: Field<'_>,
) -> Response {
    let edit = egui::TextEdit::multiline(text)
        .id_salt(id_salt)
        .frame(false)
        .desired_width(options.width)
        .desired_rows(rows)
        .font(if options.mono { ty::mono() } else { ty::body() })
        .text_color(tokens.ink)
        .hint_text(egui::RichText::new(options.hint).color(tokens.ink_faint))
        .margin(Margin::symmetric(8, 6));
    let backdrop = ui.painter().add(egui::Shape::Noop);
    let response = ui.add(edit);
    finish(ui, tokens, backdrop, &response, options.label);
    response
}

fn finish(
    ui: &egui::Ui,
    tokens: &Tokens,
    backdrop: egui::layers::ShapeIdx,
    response: &Response,
    label: &str,
) {
    let radius = CornerRadius::same(tokens.radius.control);
    let stroke = if response.has_focus() {
        Stroke::new(tokens.stroke.focus, tokens.accent)
    } else {
        Stroke::new(tokens.stroke.hairline, tokens.control_border)
    };
    ui.painter().set(
        backdrop,
        egui::Shape::Rect(egui::epaint::RectShape::new(
            response.rect,
            radius,
            tokens.card,
            stroke,
            StrokeKind::Inside,
        )),
    );
    response.ctx.accesskit_node_builder(response.id, |node| {
        node.set_label(label);
    });
}
