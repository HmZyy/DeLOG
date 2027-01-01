use egui::{Align, Color32, CornerRadius, Layout, Margin, Response, RichText, Stroke, Ui, vec2};

use super::{components::icon_button_sized, icons};

pub const NARROW: f32 = 380.0;
pub const FORM: f32 = 440.0;
pub const WIDE: f32 = 580.0;

const MODAL_MIN: f32 = 520.0;
const MODAL_MAX: f32 = 960.0;
const RADIUS: u8 = 6;
const CELL_PADDING: f32 = 8.0;
const LABEL_WIDTH: f32 = 92.0;
const MARGIN: i8 = 16;
const WINDOW_RADIUS: u8 = 10;
const SCREEN_GAP: f32 = 24.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Hint,
    Info,
    Ok,
    Warn,
    Error,
}

pub fn frame(ctx: &egui::Context) -> egui::Frame {
    egui::Frame::popup(&ctx.global_style())
        .inner_margin(Margin::same(MARGIN))
        .corner_radius(CornerRadius::same(WINDOW_RADIUS))
}

pub fn modal(ctx: &egui::Context, id: impl std::hash::Hash) -> egui::Modal {
    egui::Modal::new(egui::Id::new(id)).frame(frame(ctx))
}

pub fn fixed_width(ui: &mut Ui, width: f32) {
    let screen = ui.ctx().content_rect().width() - 2.0 * (f32::from(MARGIN) + SCREEN_GAP);
    ui.set_width(width.min(screen.max(200.0)));
}

pub fn modal_width(ui: &mut Ui) {
    let screen = ui.ctx().content_rect().width();
    ui.set_width((screen * 0.8).clamp(MODAL_MIN, MODAL_MAX));
}

pub fn header(ui: &mut Ui, title: &str, detail: &str) {
    ui.horizontal(|ui| {
        ui.heading(title);
        if !detail.is_empty() {
            let detail = RichText::new(detail).color(hint_color(ui));
            ui.add(egui::Label::new(detail).truncate());
        }
    });
    ui.add_space(8.0);
}

pub fn quiet_close(ui: &mut Ui, tooltip: &str) -> Response {
    ui.scope(|ui| {
        let inactive = &mut ui.visuals_mut().widgets.inactive;
        inactive.weak_bg_fill = Color32::TRANSPARENT;
        inactive.bg_stroke = Stroke::NONE;
        icon_button_sized(
            ui,
            icons::close(),
            tooltip,
            false,
            vec2(26.0, 26.0),
            vec2(15.0, 15.0),
        )
    })
    .inner
}

pub fn escape_pressed(ctx: &egui::Context) -> bool {
    !egui::Popup::is_any_open(ctx) && ctx.input(|i| i.key_pressed(egui::Key::Escape))
}

pub fn text(ui: &mut Ui, text: impl Into<String>) {
    let color = body_color(ui);
    ui.add(egui::Label::new(RichText::new(text).color(color)).wrap());
}

pub fn hint(ui: &mut Ui, text: impl Into<String>) {
    let color = hint_color(ui);
    ui.add(egui::Label::new(RichText::new(text).color(color)).wrap());
}

pub fn field<R>(ui: &mut Ui, label: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.horizontal(|ui| {
        let size = vec2(LABEL_WIDTH, ui.spacing().interact_size.y);
        ui.allocate_ui_with_layout(size, Layout::left_to_right(Align::Center), |ui| {
            ui.set_min_width(LABEL_WIDTH);
            ui.label(RichText::new(label).color(hint_color(ui)));
        });
        add(ui)
    })
    .inner
}

pub fn text_field(ui: &mut Ui, value: &mut String) -> Response {
    let width = ui.available_width();
    let height = ui.spacing().interact_size.y;
    ui.add_sized(
        [width, height],
        egui::TextEdit::singleline(value)
            .vertical_align(Align::Center)
            .margin(Margin::symmetric(8, 4)),
    )
}

pub fn outlined<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    egui::Frame::new()
        .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
        .corner_radius(CornerRadius::same(RADIUS))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            add(ui)
        })
        .inner
}

pub fn table_header(ui: &mut Ui, widths: &[f32], titles: &[&str]) {
    let fill = ui.visuals().faint_bg_color;
    let corners = CornerRadius {
        nw: RADIUS,
        ne: RADIUS,
        ..CornerRadius::ZERO
    };
    cells(ui, 26.0, widths, Some((fill, corners)), |ui, column| {
        ui.label(titles[column]);
    });
}

pub fn table_row(ui: &mut Ui, height: f32, widths: &[f32], add: impl FnMut(&mut Ui, usize)) {
    cells(ui, height, widths, None, add);
}

fn cells(
    ui: &mut Ui,
    height: f32,
    widths: &[f32],
    fill: Option<(Color32, CornerRadius)>,
    mut add: impl FnMut(&mut Ui, usize),
) {
    let line = ui.visuals().widgets.noninteractive.bg_stroke;
    let (rect, _) = ui.allocate_exact_size(vec2(widths.iter().sum(), height), egui::Sense::hover());
    match fill {
        Some((fill, corners)) => {
            ui.painter().rect_filled(rect, corners, fill);
        }
        None => {
            ui.painter().hline(rect.x_range(), rect.top(), line);
        }
    }
    let mut left = rect.left();
    for (column, width) in widths.iter().enumerate() {
        let cell = egui::Rect::from_min_size(egui::pos2(left, rect.top()), vec2(*width, height));
        if column > 0 {
            ui.painter().vline(left, cell.y_range(), line);
        }
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .id_salt(column)
                .max_rect(cell.shrink2(vec2(CELL_PADDING, 0.0)))
                .layout(Layout::left_to_right(Align::Center)),
        );
        add(&mut child, column);
        left += width;
    }
}

pub fn notice(ui: &mut Ui, tone: Tone, message: &str) {
    let visuals = ui.visuals();
    let weak = visuals.weak_text_color();
    let plain = visuals.text_color();
    let (icon, tint, color) = match tone {
        Tone::Hint => (icons::info(), weak, weak),
        Tone::Info => (icons::info(), visuals.hyperlink_color, plain),
        Tone::Ok => (icons::check(), visuals.hyperlink_color, plain),
        Tone::Warn => (
            icons::circle_alert(),
            visuals.warn_fg_color,
            visuals.warn_fg_color,
        ),
        Tone::Error => (
            icons::circle_alert(),
            visuals.error_fg_color,
            visuals.error_fg_color,
        ),
    };
    ui.horizontal_top(|ui| {
        ui.add(
            egui::Image::new(icon)
                .tint(tint)
                .fit_to_exact_size(vec2(14.4, 14.4)),
        );
        ui.add(egui::Label::new(RichText::new(message).color(color)).wrap());
    });
}

pub fn actions<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.add_space(8.0);
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), ui.spacing().interact_size.y),
        Layout::right_to_left(Align::Center),
        add,
    )
    .inner
}

pub fn primary(ui: &mut Ui, enabled: bool, label: impl Into<String>) -> Response {
    let (fill, text) = primary_colors(ui.visuals());
    filled(ui, enabled, label.into(), fill, text)
}

fn primary_colors(visuals: &egui::Visuals) -> (Color32, Color32) {
    let text = if visuals.dark_mode {
        Color32::WHITE
    } else {
        visuals.strong_text_color()
    };
    (visuals.selection.bg_fill, text)
}

pub fn danger(ui: &mut Ui, enabled: bool, label: impl Into<String>) -> Response {
    let fill = ui
        .visuals()
        .error_fg_color
        .lerp_to_gamma(Color32::BLACK, 0.34);
    filled(ui, enabled, label.into(), fill, Color32::WHITE)
}

pub fn danger_quiet(ui: &mut Ui, label: impl Into<String>) -> Response {
    let color = ui.visuals().error_fg_color;
    let text = body_color(ui).lerp_to_gamma(color, 0.6);
    ui.scope(|ui| {
        ui.visuals_mut().override_text_color = Some(text);
        ui.add(button(label.into()))
    })
    .inner
}

pub fn secondary(ui: &mut Ui, label: impl Into<String>) -> Response {
    ui.add(button(label.into()))
}

fn filled(ui: &mut Ui, enabled: bool, label: String, fill: Color32, text: Color32) -> Response {
    ui.scope(|ui| {
        let ring = strong(ui);
        let widgets = &mut ui.visuals_mut().widgets;
        for (state, mix) in [
            (&mut widgets.inactive, 0.0),
            (&mut widgets.hovered, 0.12),
            (&mut widgets.active, 0.22),
        ] {
            state.weak_bg_fill = fill.lerp_to_gamma(text, mix);
            state.fg_stroke.color = text;
        }
        widgets.hovered.bg_stroke = Stroke::new(1.0, ring);
        ui.add_enabled(enabled, button(label))
    })
    .inner
}

fn button(label: String) -> egui::Button<'static> {
    egui::Button::new(label)
        .wrap_mode(egui::TextWrapMode::Extend)
        .min_size(vec2(72.0, 0.0))
}

pub fn strong(ui: &Ui) -> Color32 {
    ui.visuals().strong_text_color()
}

pub fn body_color(ui: &Ui) -> Color32 {
    ui.visuals().text_color()
}

pub fn hint_color(ui: &Ui) -> Color32 {
    ui.visuals().weak_text_color()
}

pub struct Confirm<'a> {
    pub title: &'a str,
    pub message: &'a str,
    pub confirm: &'a str,
    pub cancel: &'a str,
}

impl Confirm<'_> {
    pub fn show(&self, ctx: &egui::Context) -> Option<bool> {
        let mut decision = None;
        let response = modal(ctx, ("confirm", self.title)).show(ctx, |ui| {
            fixed_width(ui, NARROW);
            header(ui, self.title, "");
            text(ui, self.message);
            actions(ui, |ui| {
                if danger(ui, true, self.confirm).clicked() {
                    decision = Some(true);
                }
                if secondary(ui, self.cancel).clicked() {
                    decision = Some(false);
                }
            });
        });
        if decision.is_none() && response.should_close() {
            decision = Some(false);
        }
        decision
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(ctx: &egui::Context, events: Vec<egui::Event>) -> Option<bool> {
        let confirm = Confirm {
            title: "Delete script?",
            message: "This cannot be undone.",
            confirm: "Delete",
            cancel: "Cancel",
        };
        let mut decision = None;
        let input = egui::RawInput {
            events,
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                vec2(800.0, 600.0),
            )),
            ..Default::default()
        };
        let _ = ctx.run_ui(input, |ui| decision = confirm.show(ui.ctx()));
        decision
    }

    fn key(key: egui::Key) -> Vec<egui::Event> {
        vec![egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]
    }

    #[test]
    fn escape_cancels_and_enter_never_confirms() {
        let ctx = egui::Context::default();
        egui_extras::install_image_loaders(&ctx);
        for _ in 0..3 {
            assert_eq!(frame(&ctx, Vec::new()), None);
        }
        assert_eq!(frame(&ctx, key(egui::Key::Enter)), None);
        assert_eq!(frame(&ctx, key(egui::Key::Escape)), Some(false));
    }

    #[test]
    fn button_text_is_readable_in_every_theme() {
        fn luminance(color: Color32) -> f32 {
            let c = egui::Rgba::from(color);
            0.2126 * c.r() + 0.7152 * c.g() + 0.0722 * c.b()
        }
        fn contrast(a: Color32, b: Color32) -> f32 {
            let (a, b) = (luminance(a), luminance(b));
            (a.max(b) + 0.05) / (a.min(b) + 0.05)
        }
        for theme in crate::ui::theme::ThemeChoice::ALL {
            let ctx = egui::Context::default();
            theme.apply(&ctx);
            let _ = ctx.run_ui(egui::RawInput::default(), |ui| {
                let visuals = ui.visuals();
                let fill = visuals.error_fg_color.lerp_to_gamma(Color32::BLACK, 0.34);
                let (primary, primary_text) = primary_colors(visuals);
                for (name, text, back) in [
                    ("danger", Color32::WHITE, fill),
                    ("primary", primary_text, primary),
                    ("body", body_color(ui), visuals.window_fill),
                ] {
                    let ratio = contrast(text, back);
                    assert!(ratio >= 4.5, "{} {name}: {ratio:.2}", theme.label());
                }
            });
        }
    }
}
