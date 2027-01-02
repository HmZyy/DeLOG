use super::*;
use crate::ui::{dialog, icons};

const ROW_HEIGHT: f32 = 30.0;

fn row_action(
    ui: &mut egui::Ui,
    icon: egui::ImageSource<'static>,
    label: &str,
    enabled: bool,
) -> bool {
    let image = sync_toolbar_icon(ui, icon).alt_text(label);
    let button = egui::Button::image(image).min_size(egui::Vec2::splat(ROW_HEIGHT));
    ui.add_enabled(enabled, button)
        .on_hover_text(label)
        .clicked()
}

impl SyncWindow {
    pub(super) fn edit_defaults(
        &mut self,
        ctx: &egui::Context,
        snapshot: &StoreSnapshot,
    ) -> Option<Vec<SyncField>> {
        let draft = self.defaults_draft.as_mut()?;
        let mut save = false;
        let mut cancel = false;
        let modal = dialog::modal(ctx, "sync-default-fields").show(ctx, |ui| {
            dialog::fixed_width(ui, dialog::WIDE);
            let mut additions = Vec::new();
            for source in self.sources.iter().filter(|s| s.included) {
                if let (Some(topic), Some(field)) = (source.topic, source.field) {
                    let entry = SyncField {
                        topic: topic_label(snapshot, topic),
                        field: field_label(snapshot, field),
                    };
                    if !draft.contains(&entry) && !additions.contains(&entry) {
                        additions.push(entry);
                    }
                }
            }
            let import = |ui: &mut egui::Ui| {
                ui.add_enabled(
                    !additions.is_empty(),
                    egui::Button::new("Add current selections").frame(false),
                )
                .on_hover_text("Append new fields from included sources")
                .on_disabled_hover_text("No new fields in the current selection")
                .clicked()
            };
            let add_current = if ui.available_width() >= dialog::FORM {
                ui.horizontal(|ui| {
                    ui.heading("Default sync fields");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), import)
                        .inner
                })
                .inner
            } else {
                ui.heading("Default sync fields");
                import(ui)
            };
            if add_current {
                draft.extend(additions);
            }
            ui.add_space(8.0);
            dialog::text(
                ui,
                "Each source uses the first match on opening. Names are case-sensitive.",
            );
            ui.add_space(8.0);
            let new_row = ui.make_persistent_id("focus-new-sync-field");
            let focus_new = ui.data_mut(|data| data.remove_temp::<()>(new_row).is_some());
            egui::ScrollArea::vertical()
                .max_height((ctx.content_rect().height() * 0.45).min(320.0))
                .show(ui, |ui| {
                    if draft.is_empty() {
                        dialog::hint(
                            ui,
                            "No defaults. Each source will use its first plottable field.",
                        );
                    }
                    let mut swap = None;
                    let mut remove = None;
                    let len = draft.len();
                    // Reserve three square buttons and the four gaps between the five controls.
                    let inputs = (ui.available_width()
                        - 3.0 * ROW_HEIGHT
                        - 4.0 * ui.spacing().item_spacing.x)
                        .max(0.0);
                    let topic_width = (inputs * 0.62).floor();
                    let field_width = inputs - topic_width;
                    if len > 0 {
                        ui.horizontal(|ui| {
                            let topic = ui.strong("Topic");
                            ui.add_space((topic_width - topic.rect.width()).max(0.0));
                            ui.strong("Field");
                        });
                    }
                    for (i, entry) in draft.iter_mut().enumerate() {
                        ui.horizontal(|ui| {
                            let mut focus_topic = focus_new && i + 1 == len;
                            for (name, width) in [
                                (&mut entry.topic, topic_width),
                                (&mut entry.field, field_width),
                            ] {
                                let input = ui.add(
                                    egui::TextEdit::singleline(name)
                                        .desired_width(width)
                                        .margin(egui::Margin::symmetric(8, 7)),
                                );
                                if focus_topic {
                                    input.request_focus();
                                    input.scroll_to_me(Some(egui::Align::Center));
                                    focus_topic = false;
                                } else if add_current && i + 1 == len {
                                    input.scroll_to_me(Some(egui::Align::Max));
                                }
                            }
                            if row_action(ui, icons::arrow_up(), "Move up", i > 0) {
                                swap = Some((i, i - 1));
                            }
                            if row_action(ui, icons::arrow_down(), "Move down", i + 1 < len) {
                                swap = Some((i, i + 1));
                            }
                            if row_action(ui, icons::trash(), "Remove field", true) {
                                remove = Some(i);
                            }
                        });
                    }
                    if let Some((a, b)) = swap {
                        draft.swap(a, b);
                    }
                    if let Some(i) = remove {
                        draft.remove(i);
                    }
                });
            let add =
                egui::Button::image_and_text(sync_toolbar_icon(ui, icons::plus()), "Add field")
                    .wrap_mode(egui::TextWrapMode::Extend)
                    .min_size(egui::vec2(0.0, ROW_HEIGHT));
            if ui.add(add).clicked() {
                draft.push(SyncField::default());
                ui.data_mut(|data| data.insert_temp(new_row, ()));
            }
            let valid = draft
                .iter()
                .all(|entry| !entry.topic.trim().is_empty() && !entry.field.trim().is_empty());
            if !valid {
                dialog::hint(ui, "Enter both names or remove the incomplete row.");
            }
            dialog::actions(ui, |ui| {
                save = dialog::primary(ui, valid, "Save defaults").clicked();
                cancel = dialog::secondary(ui, "Cancel").clicked();
            });
        });
        if save {
            let mut fields = self.defaults_draft.take()?;
            for entry in &mut fields {
                entry.topic = entry.topic.trim().to_owned();
                entry.field = entry.field.trim().to_owned();
            }
            self.defaults.clone_from(&fields);
            return Some(fields);
        }
        if cancel || modal.should_close() {
            self.defaults_draft = None;
        }
        None
    }
}
