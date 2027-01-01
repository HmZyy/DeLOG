use delog_parsers::{CSV_DELIMITERS, CsvPreview, CsvTimeUnit, parse_timestamp_us};
use egui::scroll_area::ScrollBarVisibility;
use egui::text::{LayoutJob, TextWrapping};
use egui::{Align, Color32, FontId, Galley, Layout, Painter, Sense, Stroke, TextStyle, Vec2};
use std::sync::Arc;

use super::{CsvImportDraft, CsvImportEvent, CsvImportQueue, CsvTimeChoice};
use crate::plotting::timeline::format_utc;
use crate::ui::design_tokens::DesignTokens;
use crate::ui::{dialog, icons};

const UNITS: [(CsvTimeUnit, &str); 4] = [
    (CsvTimeUnit::Seconds, "s"),
    (CsvTimeUnit::Milliseconds, "ms"),
    (CsvTimeUnit::Microseconds, "µs"),
    (CsvTimeUnit::Nanoseconds, "ns"),
];
const EPOCH_FLOOR_US: i64 = 100_000_000_000_000;
const UNIT_QUESTION: &str = " - is the unit right?";
const SLOW_INTERVAL_US: f64 = 3_600_000_000.0;
const FAST_RATE_HZ: f64 = 100_000.0;
const MIN_COLUMN_WIDTH: f32 = 72.0;
const MAX_COLUMN_WIDTH: f32 = 220.0;
const CELL_PADDING: f32 = 8.0;
const HEADER_HEIGHT: f32 = 26.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckTone {
    Ok,
    Warn,
    Bad,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimeCheck {
    pub tone: CheckTone,
    pub text: String,
}

impl TimeCheck {
    fn new(tone: CheckTone, text: impl Into<String>) -> Self {
        Self {
            tone,
            text: text.into(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TimeHints {
    pub declared_unit: Option<CsvTimeUnit>,
    pub interval: Option<f64>,
}

impl TimeHints {
    pub fn of(preview: &CsvPreview, index: usize) -> Self {
        let suggested = preview.suggested_time().map(|(index, _)| index);
        Self {
            declared_unit: preview.declared_unit(index),
            interval: preview
                .sample_interval()
                .filter(|_| suggested == Some(index)),
        }
    }
}

pub fn time_check(
    samples: &[String],
    choice: CsvTimeChoice,
    unit: CsvTimeUnit,
    hints: TimeHints,
) -> TimeCheck {
    let check = sample_check(samples, choice, unit, hints);
    match hints.declared_unit {
        Some(declared) if declared != unit && check.tone != CheckTone::Bad => {
            let text = check
                .text
                .strip_suffix(UNIT_QUESTION)
                .unwrap_or(&check.text);
            let name = unit_name(declared);
            TimeCheck::new(
                CheckTone::Warn,
                format!("{text} - the column name says {name}"),
            )
        }
        _ => check,
    }
}

fn unit_name(unit: CsvTimeUnit) -> &'static str {
    UNITS
        .iter()
        .find(|(candidate, _)| *candidate == unit)
        .map_or("", |(_, name)| name)
}

fn sample_check(
    samples: &[String],
    choice: CsvTimeChoice,
    unit: CsvTimeUnit,
    hints: TimeHints,
) -> TimeCheck {
    if choice == CsvTimeChoice::RowNumber {
        return TimeCheck::new(CheckTone::Ok, "1 row = 1 s");
    }
    let times: Vec<i64> = samples
        .iter()
        .filter_map(|sample| parse_timestamp_us(sample.as_bytes(), unit))
        .collect();
    let Some(&first) = times.first() else {
        return TimeCheck::new(
            CheckTone::Bad,
            "No readable times in the sample rows - check the column and unit; rows without a time are skipped",
        );
    };
    let epoch = first >= EPOCH_FLOOR_US;
    if times.len() == 1 {
        let start = if epoch {
            format_utc(first)
        } else {
            duration(first as f64)
        };
        return TimeCheck::new(CheckTone::Ok, format!("Starts at {start}"));
    }
    let exact: Vec<f64> = if epoch {
        times.iter().map(|time| (time - first) as f64).collect()
    } else {
        samples
            .iter()
            .filter_map(|sample| sample.trim().parse::<f64>().ok())
            .filter(|value| value.is_finite())
            .map(|value| value * unit.micros_per_unit())
            .collect()
    };
    let mut steps: Vec<f64> = exact
        .windows(2)
        .map(|pair| (pair[1] - pair[0]).abs())
        .filter(|step| *step > 0.0)
        .collect();
    steps.sort_unstable_by(f64::total_cmp);
    let header_interval = hints.interval.map(|step| step * unit.micros_per_unit());
    let Some(interval) = header_interval.or_else(|| steps.get(steps.len() / 2).copied()) else {
        return TimeCheck::new(
            CheckTone::Warn,
            "The sample rows all share one time - is the unit right?",
        );
    };
    let span = exact.iter().copied().fold(f64::NEG_INFINITY, f64::max)
        - exact.iter().copied().fold(f64::INFINITY, f64::min);
    let rate = 1e6 / interval;
    let mut parts = Vec::new();
    if epoch {
        parts.push(format!("Starts {}", format_utc(first)));
        parts.push(format!("every {}", duration(interval)));
    } else {
        parts.push(format!("Every {}", duration(interval)));
    }
    parts.push(frequency(rate));
    if !epoch {
        parts.push(format!("{} rows span {}", times.len(), duration(span)));
    }
    let text = parts.join(" · ");
    let confirmed = hints.declared_unit == Some(unit);
    if confirmed && interval < 1.0 {
        TimeCheck::new(
            CheckTone::Warn,
            format!("{text} - finer than the 1 µs time resolution, so some samples share a time"),
        )
    } else if !confirmed && (interval >= SLOW_INTERVAL_US || rate > FAST_RATE_HZ) {
        TimeCheck::new(CheckTone::Warn, format!("{text}{UNIT_QUESTION}"))
    } else {
        TimeCheck::new(CheckTone::Ok, text)
    }
}

fn duration(us: f64) -> String {
    if us == 0.0 {
        return "0 s".to_owned();
    }
    let sign = if us < 0.0 { "-" } else { "" };
    let abs = us.abs();
    let (value, unit) = if abs < 0.9995 {
        (abs * 1e3, "ns")
    } else if abs < 1e3 {
        (abs, "µs")
    } else if abs < 1e6 {
        (abs / 1e3, "ms")
    } else if abs < 60e6 {
        (abs / 1e6, "s")
    } else if abs < 3600e6 {
        (abs / 60e6, "min")
    } else {
        (abs / 3600e6, "h")
    };
    format!("{sign}{} {unit}", significant(value))
}

fn frequency(hz: f64) -> String {
    if hz < 1e3 {
        format!("{} Hz", significant(hz))
    } else if hz < 1e6 {
        format!("{} kHz", significant(hz / 1e3))
    } else {
        format!("{} MHz", significant(hz / 1e6))
    }
}

fn significant(value: f64) -> String {
    if value == 0.0 || !value.is_finite() {
        return "0".to_owned();
    }
    let decimals = (2 - value.abs().log10().floor() as i32).max(0) as usize;
    let text = format!("{value:.decimals$}");
    if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        text
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Load,
    Skip,
    SkipRemaining,
}

#[derive(Default)]
struct Drawn {
    action: Option<Action>,
    selected_column: Option<egui::Id>,
}

pub fn show(queue: &mut CsvImportQueue, ctx: &egui::Context) -> Option<CsvImportEvent> {
    let draft = queue.current_mut()?;
    let popup_open = egui::Popup::is_any_open(ctx);
    let focused = ctx.memory(|memory| memory.focused());
    let mut drawn = Drawn::default();
    dialog::modal(ctx, "csv-import").show(ctx, |ui| {
        drawn = draw(ui, draft);
    });
    let (escape, enter) = ctx.input(|input| {
        (
            input.key_pressed(egui::Key::Escape),
            input.key_pressed(egui::Key::Enter),
        )
    });
    let enter_allowed = focused.is_none() || focused == drawn.selected_column;
    let mut action = drawn.action;
    if action.is_none() && !popup_open {
        if escape {
            action = Some(Action::Skip);
        } else if enter && enter_allowed && draft.config().is_some() {
            action = Some(Action::Load);
        }
    }
    match action? {
        Action::Load => queue.confirm(),
        Action::Skip => {
            queue.skip();
            None
        }
        Action::SkipRemaining => {
            queue.skip_remaining();
            None
        }
    }
}

pub(super) fn draft_check(draft: &CsvImportDraft) -> Option<TimeCheck> {
    let choice = draft.choice?;
    let samples: Vec<String> = match choice {
        CsvTimeChoice::Column(index) => draft
            .preview
            .rows
            .iter()
            .filter_map(|row| row.get(index))
            .map(|cell| draft.preview.number_text(cell))
            .collect(),
        CsvTimeChoice::RowNumber => Vec::new(),
    };
    let hints = match choice {
        CsvTimeChoice::Column(index) => TimeHints::of(&draft.preview, index),
        CsvTimeChoice::RowNumber => TimeHints::default(),
    };
    Some(time_check(&samples, choice, draft.unit, hints))
}

fn draw(ui: &mut egui::Ui, draft: &mut CsvImportDraft) -> Drawn {
    let tokens = DesignTokens::from_style(ui.style());
    dialog::modal_width(ui);
    let queued = draft.total > 1;
    let detail = if queued {
        format!(
            "{} of {} · {}",
            draft.position,
            draft.total,
            file_name(draft)
        )
    } else {
        file_name(draft)
    };
    dialog::header(ui, "Import CSV", &detail);

    ui.horizontal(|ui| {
        ui.label("Click the column that holds time.");
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            separator_combo(ui, draft);
            dialog::hint(ui, "Separator");
            ui.add_space(tokens.space_md);
            let count = draft.preview.header.len();
            let noun = if count == 1 { "column" } else { "columns" };
            dialog::hint(ui, format!("{count} {noun}"));
        });
    });
    ui.add_space(tokens.space_xs);

    let selected_column = preview_grid(ui, draft, &tokens);
    ui.add_space(tokens.space_xs);

    let mut row_numbers = draft.choice == Some(CsvTimeChoice::RowNumber);
    if ui
        .checkbox(
            &mut row_numbers,
            "No time column - number the rows (1 row = 1 s)",
        )
        .changed()
    {
        draft.choice = row_numbers.then_some(CsvTimeChoice::RowNumber);
    }
    ui.add_space(tokens.space_sm);

    dialog::field(ui, "Unit", |ui| {
        ui.add_enabled_ui(
            matches!(draft.choice, Some(CsvTimeChoice::Column(_))),
            |ui| {
                ui.spacing_mut().item_spacing.x = tokens.space_xs;
                for (unit, label) in UNITS {
                    ui.selectable_value(&mut draft.unit, unit, label);
                }
            },
        );
    });
    ui.add_space(tokens.space_xs);
    check_line(ui, draft);
    Drawn {
        action: footer(ui, draft, queued),
        selected_column,
    }
}

fn file_name(draft: &CsvImportDraft) -> String {
    draft
        .path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| draft.path.display().to_string())
}

fn delimiter_name(delimiter: u8) -> &'static str {
    match delimiter {
        b',' => "Comma",
        b';' => "Semicolon",
        b'\t' => "Tab",
        b'|' => "Pipe",
        _ => "Other",
    }
}

fn separator_combo(ui: &mut egui::Ui, draft: &mut CsvImportDraft) {
    let current = draft.preview.delimiter;
    let mut picked = None;
    egui::ComboBox::from_id_salt("csv-import-separator")
        .selected_text(delimiter_name(current))
        .show_ui(ui, |ui| {
            for delimiter in CSV_DELIMITERS {
                if ui
                    .selectable_label(delimiter == current, delimiter_name(delimiter))
                    .clicked()
                {
                    picked = Some(delimiter);
                }
            }
        });
    if let Some(delimiter) = picked.filter(|delimiter| *delimiter != current) {
        draft.set_delimiter(delimiter);
    }
}

struct GridStyle {
    header_font: FontId,
    cell_font: FontId,
    row_height: f32,
    text: Color32,
    weak: Color32,
    header_fill: Color32,
    hover_fill: Color32,
    focus: Color32,
    line: Stroke,
    accent: Color32,
    accent_fill: Color32,
}

impl GridStyle {
    fn new(ui: &egui::Ui, tokens: &DesignTokens) -> Self {
        let visuals = ui.visuals();
        Self {
            header_font: TextStyle::Body.resolve(ui.style()),
            cell_font: TextStyle::Monospace.resolve(ui.style()),
            row_height: tokens.dense_row_height,
            text: visuals.text_color(),
            weak: visuals.weak_text_color(),
            header_fill: visuals.faint_bg_color,
            hover_fill: visuals.widgets.hovered.weak_bg_fill,
            focus: visuals.widgets.hovered.fg_stroke.color,
            line: visuals.widgets.noninteractive.bg_stroke,
            accent: visuals.hyperlink_color,
            accent_fill: visuals.selection.bg_fill.gamma_multiply(0.35),
        }
    }
}

struct GridColumn {
    index: usize,
    width: f32,
    height: f32,
}

fn preview_grid(
    ui: &mut egui::Ui,
    draft: &mut CsvImportDraft,
    tokens: &DesignTokens,
) -> Option<egui::Id> {
    let style = GridStyle::new(ui, tokens);
    let widths: Vec<f32> = (0..draft.preview.header.len())
        .map(|index| column_width(ui, draft, index, &style, tokens))
        .collect();
    let height = HEADER_HEIGHT + style.row_height * draft.preview.rows.len().max(1) as f32;
    let total: f32 = widths.iter().sum();
    let grid_id = egui::Id::new(("csv-import-grid", draft.position, &draft.path));
    let mut selected_column = None;

    dialog::outlined(ui, |ui| {
        let visible = total.min(ui.available_width());
        let overflow = total > ui.available_width();
        if overflow {
            ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
        }
        egui::ScrollArea::horizontal()
            .id_salt(grid_id)
            .auto_shrink([true, true])
            .min_scrolled_width(visible)
            .max_width(visible)
            .scroll_bar_visibility(if overflow {
                ScrollBarVisibility::AlwaysVisible
            } else {
                ScrollBarVisibility::VisibleWhenNeeded
            })
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::ZERO;
                    for (index, width) in widths.iter().enumerate() {
                        let column = GridColumn {
                            index,
                            width: *width,
                            height,
                        };
                        if let Some(id) =
                            preview_column(ui, draft, &column, grid_id, &style, tokens)
                        {
                            selected_column = Some(id);
                        }
                    }
                });
            });
    });
    selected_column
}

fn column_width(
    ui: &egui::Ui,
    draft: &CsvImportDraft,
    index: usize,
    style: &GridStyle,
    tokens: &DesignTokens,
) -> f32 {
    let painter = ui.painter();
    let header = &draft.preview.header[index];
    let mut widest = painter
        .layout_no_wrap(header.clone(), style.header_font.clone(), style.text)
        .size()
        .x
        + tokens.icon_size
        + tokens.space_xs;
    for row in &draft.preview.rows {
        if let Some(cell) = row.get(index) {
            let cell_width = painter
                .layout_no_wrap(cell.clone(), style.cell_font.clone(), style.text)
                .size()
                .x;
            widest = widest.max(cell_width);
        }
    }
    (widest + CELL_PADDING * 2.0).clamp(MIN_COLUMN_WIDTH, MAX_COLUMN_WIDTH)
}

fn elided(
    painter: &Painter,
    text: &str,
    font: &FontId,
    color: Color32,
    max_width: f32,
) -> Arc<Galley> {
    let mut job = LayoutJob::simple_singleline(text.to_owned(), font.clone(), color);
    job.wrap = TextWrapping {
        max_width,
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    painter.layout_job(job)
}

fn reveal_selected(ui: &egui::Ui, grid_id: egui::Id, index: usize, rect: egui::Rect) {
    let key = grid_id.with("revealed");
    let revealed = ui.data(|data| data.get_temp::<usize>(key));
    if revealed != Some(index) {
        ui.scroll_to_rect(rect, None);
        ui.data_mut(|data| data.insert_temp(key, index));
    }
}

fn preview_column(
    ui: &mut egui::Ui,
    draft: &mut CsvImportDraft,
    column: &GridColumn,
    grid_id: egui::Id,
    style: &GridStyle,
    tokens: &DesignTokens,
) -> Option<egui::Id> {
    let GridColumn {
        index,
        width,
        height,
    } = *column;
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
    let selected = draft.choice == Some(CsvTimeChoice::Column(index));
    let focused = response.has_focus();
    let header_rect = egui::Rect::from_min_size(rect.min, Vec2::new(width, HEADER_HEIGHT));
    let painter = ui.painter_at(rect);
    if selected {
        reveal_selected(ui, grid_id, index, rect);
    }

    painter.rect_filled(header_rect, 0.0, style.header_fill);
    if selected {
        painter.rect_filled(rect, 0.0, style.accent_fill);
    } else if response.hovered() || focused {
        painter.rect_filled(rect, 0.0, style.hover_fill);
    }
    painter.line_segment(
        [header_rect.left_bottom(), header_rect.right_bottom()],
        style.line,
    );
    if index > 0 {
        painter.line_segment([rect.left_top(), rect.left_bottom()], style.line);
    }

    let mut text_left = rect.left() + CELL_PADDING;
    if selected {
        let icon_rect = egui::Rect::from_center_size(
            egui::pos2(text_left + tokens.icon_size * 0.4, header_rect.center().y),
            Vec2::splat(tokens.icon_size * 0.8),
        );
        egui::Image::new(icons::clock())
            .tint(style.accent)
            .paint_at(ui, icon_rect);
        text_left = icon_rect.right() + tokens.space_xs;
    }
    let header_color = if selected { style.accent } else { style.text };
    let header_galley = elided(
        &painter,
        &draft.preview.header[index],
        &style.header_font,
        header_color,
        rect.right() - CELL_PADDING - text_left,
    );
    let mut clipped = header_galley.elided;
    painter.galley(
        egui::pos2(
            text_left,
            header_rect.center().y - header_galley.size().y / 2.0,
        ),
        header_galley,
        header_color,
    );

    let cell_color = if selected { style.text } else { style.weak };
    for (row_index, row) in draft.preview.rows.iter().enumerate() {
        let top = header_rect.bottom() + style.row_height * row_index as f32;
        let cell_rect = egui::Rect::from_min_size(
            egui::pos2(rect.left(), top),
            Vec2::new(width, style.row_height),
        );
        if row_index > 0 {
            painter.line_segment(
                [cell_rect.left_top(), cell_rect.right_top()],
                Stroke::new(style.line.width, style.line.color.gamma_multiply(0.5)),
            );
        }
        let Some(cell) = row.get(index) else {
            continue;
        };
        let galley = elided(
            &painter,
            cell,
            &style.cell_font,
            cell_color,
            width - CELL_PADDING * 2.0,
        );
        clipped |= galley.elided;
        painter.galley(
            egui::pos2(
                rect.left() + CELL_PADDING,
                cell_rect.center().y - galley.size().y / 2.0,
            ),
            galley,
            cell_color,
        );
    }
    if selected || focused {
        let stroke_width = if focused { 2.0 } else { 1.0 };
        let color = if selected { style.accent } else { style.focus };
        painter.rect_stroke(
            rect,
            0.0,
            Stroke::new(stroke_width, color),
            egui::StrokeKind::Inside,
        );
    }

    let id = response.id;
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    let response = if clipped {
        response.on_hover_text(column_tooltip(draft, index))
    } else {
        response
    };
    if response.clicked() {
        draft.pick_column(index);
    }
    selected.then_some(id)
}

fn column_tooltip(draft: &CsvImportDraft, index: usize) -> String {
    let mut lines = vec![draft.preview.header[index].clone()];
    lines.extend(
        draft
            .preview
            .rows
            .iter()
            .filter_map(|row| row.get(index).cloned()),
    );
    lines.join("\n")
}

fn check_line(ui: &mut egui::Ui, draft: &CsvImportDraft) {
    let (tone, text) = match draft_check(draft) {
        None => (
            dialog::Tone::Hint,
            "Pick the time column to check its unit.".to_owned(),
        ),
        Some(check) => {
            let tone = match check.tone {
                CheckTone::Ok => dialog::Tone::Ok,
                CheckTone::Warn => dialog::Tone::Warn,
                CheckTone::Bad => dialog::Tone::Error,
            };
            (tone, check.text)
        }
    };
    dialog::notice(ui, tone, &text);
}

fn footer(ui: &mut egui::Ui, draft: &CsvImportDraft, queued: bool) -> Option<Action> {
    let mut action = None;
    dialog::actions(ui, |ui| {
        if dialog::primary(ui, draft.config().is_some(), "Load")
            .on_disabled_hover_text("Pick the time column first")
            .clicked()
        {
            action = Some(Action::Load);
        }
        let skip = if queued { "Skip" } else { "Cancel" };
        if dialog::secondary(ui, skip).clicked() {
            action = Some(Action::Skip);
        }
        if queued && dialog::secondary(ui, "Skip remaining").clicked() {
            action = Some(Action::SkipRemaining);
        }
    });
    action
}
