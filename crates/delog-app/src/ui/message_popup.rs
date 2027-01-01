//! Centered info/error message popups with an OK button (egui-native).

use super::dialog::{self, Tone};

pub struct MessagePopup {
    title: String,
    text: String,
    error: bool,
}

impl MessagePopup {
    pub fn info(title: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            text: text.into(),
            error: false,
        }
    }

    pub fn error(title: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            text: text.into(),
            error: true,
        }
    }

    /// Draw the popup centered on screen. Returns `false` once dismissed
    /// (OK button, title-bar close or Escape).
    pub fn show(&self, ctx: &egui::Context, id: egui::Id) -> bool {
        let mut dismissed = false;
        egui::Window::new(&self.title)
            .id(id)
            .title_bar(false)
            .frame(dialog::frame(ctx))
            .collapsible(false)
            .resizable(false)
            .default_pos(ctx.content_rect().center())
            .pivot(egui::Align2::CENTER_CENTER)
            .show(ctx, |ui| {
                dialog::fixed_width(ui, dialog::FORM);
                dialog::header(ui, &self.title, "");
                let tone = if self.error { Tone::Error } else { Tone::Info };
                dialog::notice(ui, tone, &self.text);
                dialog::actions(ui, |ui| {
                    if dialog::primary(ui, true, "OK").clicked() {
                        dismissed = true;
                    }
                });
            });
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            dismissed = true;
        }
        !dismissed
    }
}

/// Draw every queued popup, dropping the ones that were dismissed.
pub fn show_all(popups: &mut Vec<MessagePopup>, ctx: &egui::Context) {
    if ctx.memory(|memory| memory.top_modal_layer().is_some()) {
        return;
    }
    let mut index = 0usize;
    popups.retain(|popup| {
        let id = egui::Id::new(("message-popup", index));
        index += 1;
        popup.show(ctx, id)
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_frame(ctx: &egui::Context, input: egui::RawInput, popup: &MessagePopup) -> bool {
        let mut open = true;
        let _ = ctx.run_ui(input, |ui| {
            open = popup.show(ui.ctx(), egui::Id::new("test-popup"));
        });
        open
    }

    fn escape_press() -> egui::RawInput {
        let mut input = egui::RawInput::default();
        input.events.push(egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        input
    }

    #[test]
    fn popup_stays_open_without_interaction() {
        let ctx = egui::Context::default();
        let popup = MessagePopup::info("KML export", "exported 1 vehicle trajectory");
        assert!(run_frame(&ctx, egui::RawInput::default(), &popup));
    }

    #[test]
    fn popups_wait_for_an_open_modal_dialog() {
        let ctx = egui::Context::default();
        let mut popups = vec![MessagePopup::error("KML export", "boom")];
        let mut pass = |input, modal: bool| {
            let _ = ctx.run_ui(input, |ui| {
                if modal {
                    egui::Modal::new(egui::Id::new("modal")).show(ui.ctx(), |ui| ui.label("x"));
                }
                show_all(&mut popups, ui.ctx());
            });
            popups.len()
        };
        pass(egui::RawInput::default(), true);
        assert_eq!(pass(escape_press(), true), 1);
        pass(egui::RawInput::default(), false);
        assert_eq!(pass(escape_press(), false), 0);
    }

    #[test]
    fn escape_dismisses_info_and_error_popups() {
        let ctx = egui::Context::default();
        let info = MessagePopup::info("KML export", "done");
        assert!(!run_frame(&ctx, escape_press(), &info));
        let error = MessagePopup::error("KML export", "boom");
        assert!(!run_frame(&ctx, escape_press(), &error));
    }
}
