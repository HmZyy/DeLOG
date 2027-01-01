use crate::ui::dialog;
use egui_extras::{Column, TableBuilder};

use delog_core::analysis::{TransitionsError, field_value_transitions};
use delog_core::identity::FieldId;
use delog_core::snapshot::StoreSnapshot;

use crate::config::marker_colors::MarkerValueColors;

/// Above this cap a field is treated as continuous and refused.
const MAX_DISTINCT: usize = 64;

struct ValueRow {
    label: String,
    transitions: Vec<i64>,
    include: bool,
    name: String,
    color: [f32; 4],
}

/// (time, name, colour)
pub type MarkerSpec = (i64, String, [f32; 4]);

pub struct GenerateMarkersDialog {
    field: FieldId,
    title: String,
    rows: Vec<ValueRow>,
    error: Option<String>,
}

impl GenerateMarkersDialog {
    pub fn open(
        snapshot: &StoreSnapshot,
        field: FieldId,
        title: String,
        colors: &mut MarkerValueColors,
    ) -> Self {
        match field_value_transitions(snapshot, field, MAX_DISTINCT) {
            Ok(groups) => {
                let rows = groups
                    .into_iter()
                    .map(|g| ValueRow {
                        name: format!("Value {}", g.value_label),
                        color: colors.color_for(&g.value_label),
                        include: true,
                        label: g.value_label,
                        transitions: g.transitions,
                    })
                    .collect();
                Self {
                    field,
                    title,
                    rows,
                    error: None,
                }
            }
            Err(TransitionsError::TooManyValues(n)) => Self {
                field,
                title,
                rows: Vec::new(),
                error: Some(format!(
                    "{n}+ distinct values - too many to generate markers (limit {MAX_DISTINCT})."
                )),
            },
            Err(TransitionsError::FieldView(_)) => Self {
                field,
                title,
                rows: Vec::new(),
                error: Some("Could not read this field.".to_string()),
            },
        }
    }
}

fn color32_of(c: [f32; 4]) -> egui::Color32 {
    let u = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    egui::Color32::from_rgba_unmultiplied(u(c[0]), u(c[1]), u(c[2]), u(c[3]))
}

/// Clears `dialog` when closed or generated.
pub fn generate_markers_window(
    ctx: &egui::Context,
    dialog: &mut Option<GenerateMarkersDialog>,
) -> Vec<MarkerSpec> {
    let Some(d) = dialog.as_mut() else {
        return Vec::new();
    };
    let mut open = true;
    let mut generated: Option<Vec<MarkerSpec>> = None;
    egui::Window::new(format!("Generate markers - {}", d.title))
        .id(egui::Id::new(("generate_markers", d.field.0)))
        .title_bar(false)
        .frame(dialog::frame(ctx))
        .collapsible(false)
        .default_pos(ctx.content_rect().center())
        .pivot(egui::Align2::CENTER_CENTER)
        .resizable(true)
        .default_width(560.0)
        .show(ctx, |ui| {
            dialog::header(ui, "Generate markers", &d.title);
            if let Some(err) = &d.error {
                dialog::notice(ui, dialog::Tone::Error, err);
                return;
            }
            let total: usize = d
                .rows
                .iter()
                .filter(|r| r.include)
                .map(|r| r.transitions.len())
                .sum();

            if d.rows.is_empty() {
                dialog::hint(ui, "No repeated values to turn into markers.");
                return;
            }
            let body_font = egui::TextStyle::Body.resolve(ui.style());
            let row_height = ui.spacing().interact_size.y.max(body_font.size);
            let include_w = 28.0;
            let value_w = 110.0;
            let name_min_w = 140.0;
            let color_w = 48.0;
            let spacing = ui.spacing().item_spacing.x;
            ui.set_min_width(
                include_w
                    + value_w
                    + name_min_w
                    + color_w
                    + spacing * 5.0
                    + ui.spacing().scroll.bar_width,
            );

            TableBuilder::new(ui)
                .id_salt(("generate-markers-table", d.field.0))
                .striped(true)
                .resizable(true)
                .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
                .auto_shrink([false, false])
                .max_scroll_height(320.0)
                .column(Column::exact(include_w))
                .column(Column::initial(value_w).at_least(value_w).clip(true))
                .column(Column::remainder().at_least(name_min_w))
                .column(Column::exact(color_w))
                .header(row_height, |mut header| {
                    header.col(|_ui| {});
                    header.col(|ui| {
                        ui.strong("Value");
                    });
                    header.col(|ui| {
                        ui.strong("Name");
                    });
                    header.col(|ui| {
                        ui.strong("Color");
                    });
                })
                .body(|body| {
                    body.rows(row_height, d.rows.len(), |mut table_row| {
                        let row = &mut d.rows[table_row.index()];
                        table_row.col(|ui| {
                            ui.checkbox(&mut row.include, "");
                        });
                        table_row.col(|ui| {
                            ui.monospace(&row.label);
                        });
                        table_row.col(|ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut row.name)
                                    .desired_width(f32::INFINITY),
                            );
                        });
                        table_row.col(|ui| {
                            let mut c = color32_of(row.color);
                            if egui::color_picker::color_edit_button_srgba(
                                ui,
                                &mut c,
                                egui::color_picker::Alpha::Opaque,
                            )
                            .changed()
                            {
                                row.color = crate::plotting::legend::color32_to_srgb(c);
                            }
                        });
                    });
                });

            dialog::actions(ui, |ui| {
                if dialog::primary(ui, total > 0, format!("Generate {total} markers")).clicked() {
                    let mut specs = Vec::with_capacity(total);
                    for row in d.rows.iter().filter(|r| r.include) {
                        for &t in &row.transitions {
                            specs.push((t, row.name.clone(), row.color));
                        }
                    }
                    generated = Some(specs);
                }
                if dialog::secondary(ui, "Cancel").clicked() {
                    open = false;
                }
                dialog::hint(ui, format!("{} value(s)", d.rows.len()));
            });
        });

    if generated.is_some() || !open {
        *dialog = None;
    }
    generated.unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::{GenerateMarkersDialog, MarkerValueColors, ValueRow, generate_markers_window};

    fn dialog_with_rows() -> GenerateMarkersDialog {
        GenerateMarkersDialog {
            field: delog_core::identity::FieldId(1),
            title: "MODE.Mode".to_owned(),
            rows: vec![
                ValueRow {
                    label: "0".to_owned(),
                    transitions: vec![10, 20],
                    include: true,
                    name: "Value 0".to_owned(),
                    color: [1.0, 0.0, 0.0, 1.0],
                },
                ValueRow {
                    label: "1".to_owned(),
                    transitions: vec![30],
                    include: true,
                    name: "Value 1".to_owned(),
                    color: [0.0, 1.0, 0.0, 1.0],
                },
            ],
            error: None,
        }
    }

    fn painted(output: &egui::FullOutput) -> Vec<(String, egui::Rect)> {
        fn walk(shape: &egui::epaint::Shape, out: &mut Vec<(String, egui::Rect)>) {
            match shape {
                egui::epaint::Shape::Text(text) => {
                    out.push((text.galley.job.text.clone(), text.visual_bounding_rect()));
                }
                egui::epaint::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in &output.shapes {
            walk(&clipped.shape, &mut out);
        }
        out
    }

    #[test]
    fn marker_table_fills_the_window_width_at_the_default_size() {
        let ctx = egui::Context::default();
        crate::ui::theme::ThemeChoice::CatppuccinMocha.apply(&ctx);
        let mut dialog = Some(dialog_with_rows());
        let input = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1_400.0, 900.0),
            )),
            ..Default::default()
        };
        let _ = ctx.run_ui(input(), |ui| {
            generate_markers_window(ui.ctx(), &mut dialog);
        });
        let output = ctx.run_ui(input(), |ui| {
            generate_markers_window(ui.ctx(), &mut dialog);
        });

        let window = ctx
            .memory(|m| m.area_rect(egui::Id::new(("generate_markers", 1u32))))
            .expect("the dialog should be laid out");
        let texts = painted(&output);
        let color_left = texts
            .iter()
            .find(|(text, _)| text == "Color")
            .expect("the color header should be painted")
            .1
            .left();

        let trailing = window.right() - color_left;
        assert!(
            trailing < 80.0,
            "the table should reach the window edge, {trailing} points sit unused past Color"
        );
    }

    #[test]
    fn marker_table_gives_the_name_column_the_extra_width() {
        let ctx = egui::Context::default();
        crate::ui::theme::ThemeChoice::CatppuccinMocha.apply(&ctx);
        let mut dialog = Some(dialog_with_rows());
        let input = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1_000.0, 700.0),
            )),
            ..Default::default()
        };
        let _ = ctx.run_ui(input(), |ui| {
            generate_markers_window(ui.ctx(), &mut dialog);
        });
        let output = ctx.run_ui(input(), |ui| {
            generate_markers_window(ui.ctx(), &mut dialog);
        });

        let texts = painted(&output);
        let find = |label: &str| {
            texts
                .iter()
                .find(|(text, _)| text == label)
                .unwrap_or_else(|| panic!("{label} header should be painted, got {texts:?}"))
                .1
        };

        let value = find("Value");
        let name = find("Name");
        let color = find("Color");

        assert!(
            name.left() > value.left(),
            "columns should run Value then Name"
        );
        assert!(
            color.left() > name.left(),
            "Color should be the last column"
        );
        let value_w = name.left() - value.left();
        let name_w = color.left() - name.left();
        assert!(
            name_w > value_w * 2.0,
            "the name column should soak up the spare width (value {value_w}, name {name_w})"
        );
        assert!(
            texts.iter().any(|(text, _)| text == "Value 0"),
            "each row should render its editable name"
        );
    }

    #[test]
    fn generated_marker_colors_are_unique_for_all_supported_values() {
        use std::sync::Arc;

        use arrow::array::{ArrayRef, Int64Array};
        use arrow::datatypes::DataType;
        use delog_core::chunk::Chunk;
        use delog_core::identity::IdentityRegistry;
        use delog_core::schema::{FieldSchema, TopicSchema};
        use delog_core::snapshot::StoreSnapshot;
        use delog_core::store::TopicStore;

        let mut identity = IdentityRegistry::new();
        let source = identity.add_source("flight");
        let topic = identity.add_topic(source, "MODE").unwrap();
        let field = identity.add_field(topic, "mode").unwrap();
        let schema = Arc::new(
            TopicSchema::new(
                "MODE",
                [FieldSchema::new("mode", DataType::Int64, None::<String>, 1.0).unwrap()],
            )
            .unwrap(),
        );
        let values: Vec<i64> = (0..64).collect();
        let chunk = Arc::new(
            Chunk::try_new(
                Int64Array::from(values.clone()),
                vec![Arc::new(Int64Array::from(values)) as ArrayRef],
                &schema,
            )
            .unwrap(),
        );
        let store = Arc::new(TopicStore::from_chunks(schema, [chunk]).unwrap());
        let snapshot = StoreSnapshot::from_registry(&identity, [(topic, store)], 0).unwrap();
        let mut colors = MarkerValueColors::default();
        let dialog = GenerateMarkersDialog::open(&snapshot, field, "MODE.mode".into(), &mut colors);
        assert!(dialog.error.is_none());
        assert_eq!(dialog.rows.len(), 64);
        let colors: std::collections::HashSet<_> = dialog
            .rows
            .iter()
            .map(|row| super::color32_of(row.color))
            .collect();
        assert_eq!(colors.len(), 64, "different values must not reuse a color");
    }
}
