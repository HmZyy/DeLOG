use std::sync::Arc;

use arrow::array::{ArrayRef, Float64Array, Int32Array, Int64Array};
use arrow::datatypes::DataType;
use delog_core::chunk::Chunk;
use delog_core::diagnostics::{Diag, DiagRecord};
use delog_core::identity::IdentityRegistry;
use delog_core::schema::{FieldSchema, TopicProvenance, TopicSchema};
use delog_core::snapshot::StoreSnapshot;
use delog_core::store::TopicStore;

use super::*;
use crate::shell::windows::{ExtendedWindow, WindowId};

#[test]
fn headless_graph_loading_preserves_text_boundary() {
    assert_eq!(
        load_headless_graph("missing", None).unwrap_err(),
        "application data directory is unavailable"
    );
    let dir = tempfile::tempdir().unwrap();
    let error = load_headless_graph("missing", Some(dir.path().to_path_buf())).unwrap_err();
    assert!(error.starts_with(&format!(
        "failed to read '{}': ",
        dir.path().join("missing.json").display()
    )));
}

#[test]
fn data_browser_toggle_from_main_changes_only_main_state() {
    let mut main_collapsed = true;
    let mut main_focus_filter = false;
    let mut windows = vec![
        ExtendedWindow::new(WindowId(1)),
        ExtendedWindow::new(WindowId(2)),
    ];
    windows[1].browser.collapsed = true;

    toggle_data_browser_for_window(
        WindowId::MAIN,
        &mut main_collapsed,
        &mut main_focus_filter,
        &mut windows,
    );

    assert!(!main_collapsed);
    assert!(main_focus_filter);
    assert!(!windows[0].browser.collapsed);
    assert!(windows[1].browser.collapsed);

    toggle_data_browser_for_window(
        WindowId::MAIN,
        &mut main_collapsed,
        &mut main_focus_filter,
        &mut windows,
    );
    assert!(main_collapsed);
    assert!(!main_focus_filter);
}

#[test]
fn data_browser_toggle_from_extended_changes_only_that_window() {
    let mut main_collapsed = false;
    let mut main_focus_filter = true;
    let mut windows = vec![
        ExtendedWindow::new(WindowId(1)),
        ExtendedWindow::new(WindowId(2)),
    ];
    windows[0].browser.focus_filter = true;
    windows[1].browser.collapsed = true;

    toggle_data_browser_for_window(
        WindowId(1),
        &mut main_collapsed,
        &mut main_focus_filter,
        &mut windows,
    );

    assert!(windows[0].browser.collapsed);
    assert!(!windows[0].browser.focus_filter);
    assert!(windows[1].browser.collapsed);
    assert!(!windows[1].browser.focus_filter);
    assert!(!main_collapsed);
    assert!(main_focus_filter);
}

#[test]
fn opening_an_extended_browser_requests_its_filter_focus() {
    let mut main_collapsed = false;
    let mut main_focus_filter = false;
    let mut windows = vec![
        ExtendedWindow::new(WindowId(1)),
        ExtendedWindow::new(WindowId(2)),
    ];
    windows[0].browser.collapsed = true;

    toggle_data_browser_for_window(
        WindowId(1),
        &mut main_collapsed,
        &mut main_focus_filter,
        &mut windows,
    );

    assert!(!windows[0].browser.collapsed);
    assert!(windows[0].browser.focus_filter);
    assert!(!windows[1].browser.focus_filter);
}

#[test]
fn stale_extended_browser_origin_does_not_fall_back_to_main() {
    let mut main_collapsed = false;
    let mut main_focus_filter = true;
    let mut windows = vec![
        ExtendedWindow::new(WindowId(1)),
        ExtendedWindow::new(WindowId(2)),
    ];
    windows[1].browser.collapsed = true;

    toggle_data_browser_for_window(
        WindowId(99),
        &mut main_collapsed,
        &mut main_focus_filter,
        &mut windows,
    );

    assert!(!main_collapsed);
    assert!(main_focus_filter);
    assert!(!windows[0].browser.collapsed);
    assert!(windows[1].browser.collapsed);
    assert!(!windows[0].browser.focus_filter);
    assert!(!windows[1].browser.focus_filter);
}

#[test]
fn active_native_loads_schedule_reactive_mode_polling() {
    let ctx = egui::Context::default();
    let (repaints, repaint_requests) = mpsc::channel();
    ctx.set_request_repaint_callback(move |request| {
        repaints.send(request.delay).unwrap();
    });

    keep_active_loads_repainting(&ctx, false);
    assert!(repaint_requests.try_recv().is_err());
    keep_active_loads_repainting(&ctx, true);

    let delay = repaint_requests
        .recv_timeout(Duration::from_secs(1))
        .expect("an active parser schedules another UI poll");
    assert!(delay <= Duration::from_millis(50));
}

#[test]
fn auto_open_diagnostics_only_fires_for_newer_seqs_when_enabled() {
    // First diagnostic ever seen opens the dock.
    assert!(should_auto_open_diagnostics(true, None, 0));
    // A strictly newer seq opens it again.
    assert!(should_auto_open_diagnostics(true, Some(3), 4));
    // The same (or older) seq does not - avoids reopening after the user closes.
    assert!(!should_auto_open_diagnostics(true, Some(4), 4));
    assert!(!should_auto_open_diagnostics(true, Some(5), 4));
    // Disabled never opens, even for a brand-new diagnostic.
    assert!(!should_auto_open_diagnostics(false, None, 0));
    assert!(!should_auto_open_diagnostics(false, Some(3), 9));
}

#[test]
fn combined_load_state_keeps_parser_label_separate_without_duplicates() {
    let state = combined_load_state(
        true,
        vec![
            "flight.bin".to_owned(),
            "running raw.py on flight.bin".to_owned(),
        ],
        Some("running raw.py on flight.bin"),
    );

    assert_eq!(state.native_labels, vec!["flight.bin"]);
    assert_eq!(
        state.parser_label.as_deref(),
        Some("running raw.py on flight.bin")
    );
    assert!(state.parser_active);
}

#[test]
fn combined_load_state_is_active_for_parser_only_work() {
    let state = combined_load_state(false, Vec::new(), Some("running raw.py on sample.dat"));

    assert!(state.active);
    assert!(state.native_labels.is_empty());
    assert_eq!(
        state.parser_label.as_deref(),
        Some("running raw.py on sample.dat")
    );
    assert!(state.parser_active);
}

#[test]
fn timeline_range_uses_empty_session_placeholder_without_data() {
    assert_eq!(
        timeline_range_for_ui(None),
        TimeRange::new(0, 10_000_000).unwrap()
    );
}

#[test]
fn fit_to_view_defaults_on_for_new_sessions() {
    const { assert!(DEFAULT_FIT_VIEW_ALL) };
}

#[test]
fn data_browser_panel_stays_at_its_opening_width_across_idle_frames() {
    let ctx = egui::Context::default();
    egui_extras::install_image_loaders(&ctx);
    crate::ui::theme::ThemeChoice::CatppuccinMocha.apply(&ctx);
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1_200.0, 800.0),
        )),
        ..Default::default()
    };
    let model = BrowserModel::default();
    let mut query = String::new();
    let mut filter_cache = BrowserFilterCache::default();
    let mut selection = browser::Selection::default();
    let mut offset_dialog = None;
    let mut widths = Vec::new();

    for _ in 0..48 {
        let mut width = 0.0;
        let _ = ctx.run_ui(input.clone(), |ui| {
            width = data_browser_panel(ui.spacing().text_edit_width)
                .show_inside(ui, |ui| {
                    browser::ui(
                        ui,
                        crate::shell::windows::WindowId::MAIN.id_salt(),
                        crate::shell::windows::WindowId::MAIN.0,
                        0,
                        &model,
                        &mut query,
                        &mut filter_cache,
                        &mut selection,
                        &mut offset_dialog,
                    );
                })
                .response
                .rect
                .width();
        });
        widths.push(width);
    }

    assert_eq!(
        widths[0], 280.0,
        "browser did not open at its default width"
    );
    assert!(
        widths.iter().all(|width| *width == widths[0]),
        "browser grew across idle frames: {widths:?}"
    );
}

#[test]
fn central_workspace_frame_removes_only_the_left_margin() {
    let style = egui::Style::default();
    let standard = egui::Frame::central_panel(&style);
    let workspace = central_workspace_frame(&style);

    assert_eq!(workspace.inner_margin.left, 0);
    assert_eq!(workspace.inner_margin.right, standard.inner_margin.right);
    assert_eq!(workspace.inner_margin.top, standard.inner_margin.top);
    assert_eq!(workspace.inner_margin.bottom, standard.inner_margin.bottom);
}

#[test]
fn collapsed_data_browser_reserves_standard_margin_on_both_sides() {
    let style = egui::Style::default();
    let tokens = crate::ui::design_tokens::DesignTokens::from_style(&style);

    assert_eq!(
        collapsed_data_browser_width(&style),
        tokens.space_sm + tokens.control_height + tokens.space_sm,
    );
}

#[test]
fn clear_current_layout_resets_layout_and_vehicle_state() {
    let mut workspace = Workspace::new();
    let mut playback = Playback {
        speed: 2.0,
        follow_live: true,
        ..Playback::default()
    };
    let mut view = Some(ViewX::new(10, 20));
    let mut view_fitted = true;
    let mut fit_view_all = false;
    let mut marker_us = Some(42);
    let mut markers = crate::plotting::markers::Markers::new();
    markers.add_at(42);
    let mut vehicles = vec![crate::scene3d::vehicle::VehicleConfig {
        runtime: crate::scene3d::vehicle::VehicleRuntime::unassigned(),
        source: delog_core::identity::SourceId(0),
        label: "Vehicle".into(),
        show: true,
        show_path: true,
        pos: crate::scene3d::vehicle::PosMapping::Ned {
            north: delog_core::identity::FieldId(0),
            east: delog_core::identity::FieldId(1),
            down: delog_core::identity::FieldId(2),
            reference: None,
        },
        ori: crate::scene3d::vehicle::OriMapping::Static,
        model: crate::scene3d::vehicle::ModelKind::Cone,
        color: egui::Color32::WHITE,
        path_color: egui::Color32::WHITE,
        scale: 1.0,
    }];
    let mut vehicle_dialog = crate::session::vehicle_dialog::VehicleDialog::default();
    vehicle_dialog.open = true;
    let mut vehicle_revision = 7;
    let mut traj_dirty = false;
    let mut windows = vec![crate::shell::windows::ExtendedWindow::new(
        crate::shell::windows::WindowId(1),
    )];

    DelogApp::clear_current_layout_state(
        &mut workspace,
        &mut windows,
        &mut playback,
        &mut view,
        &mut view_fitted,
        &mut fit_view_all,
        &mut marker_us,
        &mut markers,
        &mut vehicles,
        &mut vehicle_dialog,
        &mut vehicle_revision,
        &mut traj_dirty,
    );

    assert!(workspace.focused_first_field().is_none());
    assert!(
        windows.is_empty(),
        "clearing the layout closes every extended window"
    );
    assert_eq!(playback.speed, 1.0);
    assert!(!playback.follow_live);
    assert_eq!(view, None);
    assert!(!view_fitted);
    assert_eq!(fit_view_all, DEFAULT_FIT_VIEW_ALL);
    assert_eq!(marker_us, None);
    assert!(markers.as_slice().is_empty());
    assert!(vehicles.is_empty());
    assert!(!vehicle_dialog.open);
    assert_eq!(vehicle_revision, 8);
    assert!(traj_dirty);
}

#[test]
fn empty_stat_formats_as_a_dash() {
    assert_eq!(format_stat(f64::NAN), "-");
}

#[test]
fn built_in_parser_labels_match_the_file_open_with_menu() {
    assert_eq!(
        BUILT_IN_PARSER_PRESENTATIONS,
        &[
            ("ardupilot-bin", "ArduPilot"),
            ("ulog", "PX4"),
            ("tlog", "MAVLink"),
            ("parquet", "Parquet"),
            ("mcap", "MCAP"),
            ("csv", "CSV"),
        ]
    );
    assert_eq!(parser_label("ardupilot-bin"), "ArduPilot");
    assert_eq!(parser_label("ulog"), "PX4");
    assert_eq!(parser_label("tlog"), "MAVLink");
    assert_eq!(parser_label("parquet"), "Parquet");
    assert_eq!(parser_label("csv"), "CSV");
}

fn paths(names: &[&str]) -> Vec<std::path::PathBuf> {
    names.iter().map(std::path::PathBuf::from).collect()
}

#[test]
fn csv_extension_routes_to_the_import_queue() {
    assert_eq!(
        split_csv_paths(paths(&["a.csv", "b.CSV", "c.ulg"]), None),
        (paths(&["a.csv", "b.CSV"]), paths(&["c.ulg"]))
    );
}

#[test]
fn open_with_csv_routes_every_file_to_the_import_queue() {
    assert_eq!(
        split_csv_paths(paths(&["x.txt", "y"]), Some("csv")),
        (paths(&["x.txt", "y"]), Vec::new())
    );
}

#[test]
fn open_with_another_parser_never_routes_to_the_import_queue() {
    assert_eq!(
        split_csv_paths(paths(&["a.csv"]), Some("ulog")),
        (Vec::new(), paths(&["a.csv"]))
    );
}

fn enabled_presentation(
    command: commands::AppCommand,
    label: &str,
) -> commands::CommandPresentation {
    commands::CommandPresentation {
        command,
        label: label.to_owned(),
        shortcut: None,
        availability: commands::CommandAvailability::Enabled,
        selected: None,
    }
}

#[test]
fn non_static_palette_entries_have_variant_specific_search_metadata() {
    use commands::AppCommand;
    use delog_core::field_view::SampleMode;

    let entries = DelogApp::command_palette_entries(vec![
        enabled_presentation(AppCommand::OpenWithBuiltInParser("ulog".into()), "PX4"),
        enabled_presentation(AppCommand::OpenWithParser("shared".into()), "shared"),
        enabled_presentation(AppCommand::RunScript("shared".into()), "shared"),
        enabled_presentation(AppCommand::RunSequence("shared".into()), "shared"),
        enabled_presentation(AppCommand::LoadNamedLayout("shared".into()), "shared"),
        enabled_presentation(AppCommand::DisconnectLink(0), "udp://127.0.0.1:14550"),
        enabled_presentation(AppCommand::ToggleShellEmphasis, "Emphasize live workflows"),
        enabled_presentation(AppCommand::FitAll, "Fit all plots"),
        enabled_presentation(
            AppCommand::SetCursorSampling(SampleMode::Linear),
            "Cursor sampling: Linear",
        ),
    ]);

    for (command, search_terms, subtitle) in [
        (
            AppCommand::DisconnectLink(0),
            "live link disconnect connection endpoint",
            "Header › Live link",
        ),
        (
            AppCommand::ToggleShellEmphasis,
            "shell emphasis workflow offline live",
            "Header › Workflow emphasis",
        ),
        (
            AppCommand::FitAll,
            "fit all plots reset zoom range",
            "View › Plot range",
        ),
        (
            AppCommand::SetCursorSampling(SampleMode::Linear),
            "cursor sampling interpolation previous next linear",
            "Analyze › Cursor sampling",
        ),
    ] {
        let entry = entries
            .iter()
            .find(|entry| entry.command == command)
            .expect("variant should remain in the palette");
        assert!(
            entry.search_text.contains(search_terms),
            "missing {search_terms:?} in {:?}",
            entry.search_text
        );
        assert_eq!(entry.subtitle.as_deref(), Some(subtitle));
    }

    for excluded in [
        AppCommand::RunScript("shared".into()),
        AppCommand::RunSequence("shared".into()),
        AppCommand::LoadNamedLayout("shared".into()),
        AppCommand::OpenWithParser("shared".into()),
        AppCommand::OpenWithBuiltInParser("ulog".into()),
    ] {
        assert!(
            !entries.iter().any(|entry| entry.command == excluded),
            "{excluded:?} should be reachable by its own shortcut, not by name in the palette"
        );
    }

    for (query, command) in [
        ("disconnect endpoint", AppCommand::DisconnectLink(0)),
        ("workflow emphasis", AppCommand::ToggleShellEmphasis),
        ("reset zoom range", AppCommand::FitAll),
        (
            "interpolation linear",
            AppCommand::SetCursorSampling(SampleMode::Linear),
        ),
    ] {
        let ranked = command_palette::ranked_entries(query, &entries);
        assert_eq!(ranked.first().map(|entry| &entry.command), Some(&command));
    }
}

#[test]
fn name_backed_dynamic_commands_stay_out_of_the_palette() {
    use commands::AppCommand;

    let entries = DelogApp::command_palette_entries(vec![
        enabled_presentation(AppCommand::OpenWithBuiltInParser("shared".into()), "shared"),
        enabled_presentation(AppCommand::OpenWithParser("shared".into()), "shared"),
        enabled_presentation(AppCommand::RunScript("shared".into()), "shared"),
        enabled_presentation(AppCommand::RunSequence("shared".into()), "shared"),
        enabled_presentation(AppCommand::LoadNamedLayout("shared".into()), "shared"),
        enabled_presentation(AppCommand::DisconnectLink(0), "shared"),
    ]);

    assert_eq!(
        entries
            .iter()
            .map(|entry| entry.command.clone())
            .collect::<Vec<_>>(),
        vec![AppCommand::DisconnectLink(0)],
        "typing a script, parser or layout name must not surface it in the palette"
    );
    let ranked = command_palette::ranked_entries("disconnect endpoint", &entries);
    assert_eq!(
        ranked.first().map(|entry| &entry.command),
        Some(&AppCommand::DisconnectLink(0))
    );
}

#[test]
fn export_command_opens_data_export_through_resetting_api() {
    let source = include_str!("mod.rs");
    let export_action = source
        .split("CommandId::ExportData =>")
        .nth(1)
        .expect("the command dispatcher should expose data export")
        .split("CommandId::ExportDiagnostics")
        .next()
        .expect("data export should precede diagnostics export");

    assert!(export_action.contains("self.data_export.open()"));
    assert!(!export_action.contains("self.data_export.open = true;"));
}

#[test]
fn field_stats_tabs_use_egui_dock() {
    let source = include_str!("mod.rs");
    let field_stats_window = source
        .split("fn show_field_stats_window")
        .nth(1)
        .expect("field stats window should exist")
        .split("fn stats_grid")
        .next()
        .expect("field stats window should precede stats grid");

    assert!(field_stats_window.contains("egui_dock::DockArea::new"));
    assert!(source.contains("impl egui_dock::TabViewer for FieldStatsTabViewer"));
    assert!(!field_stats_window.contains("selectable_label"));
}

#[test]
fn field_stats_window_is_a_resizable_multi_field_table() {
    let source = include_str!("mod.rs");
    let field_stats = source
        .split("fn show_field_stats_window")
        .nth(1)
        .expect("field stats window should exist")
        .split("fn field_time_range")
        .next()
        .expect("field stats helpers should precede field range helper");

    let window_constructor = ["egui::Window", "::new(\"Field stats\")"].concat();
    assert!(field_stats.contains(&window_constructor));
    assert!(field_stats.contains(".default_width(900.0)"));
    assert!(field_stats.contains(".resizable(true)"));
    assert!(field_stats.contains("fn stats_table"));
    assert!(field_stats.contains("ScrollArea::horizontal"));
    for heading in [
        "Name", "Samples", "Min", "Max", "Mean", "Std dev", "Missing", "Rate",
    ] {
        assert!(field_stats.contains(&format!("ui.strong(\"{heading}\")")));
    }
}

#[test]
fn field_stats_rows_use_topic_dot_field_labels_and_per_field_state() {
    let source = include_str!("mod.rs");
    let rows = source
        .split("fn field_stats_rows")
        .nth(1)
        .expect("field stats row builder should exist")
        .split("fn stats_table")
        .next()
        .expect("row builder should precede table renderer");

    assert!(rows.contains("crate::plotting::legend::trace_label(snapshot, field)"));
    assert!(rows.contains(".result_for(field)"));
    assert!(rows.contains(".error_for(field)"));
}

#[test]
fn diagnostics_export_doc_includes_source_labels_and_counts() {
    let mut identity = IdentityRegistry::new();
    let source = identity.add_source("flight");
    let snapshot = StoreSnapshot::from_registry(&identity, [], 7).unwrap();
    let doc = diagnostics_export_doc(
        vec![DiagRecord {
            seq: 42,
            diag: Diag::warning("ulog-dropout", "dropout")
                .with_source(source)
                .at_time(1_000_000)
                .at_byte(99),
            count: 3,
        }],
        &snapshot,
    );

    let json = serde_json::to_value(&doc).unwrap();
    let record = &json["records"][0];
    assert_eq!(json["delog_diagnostics"], 1);
    assert_eq!(record["seq"], 42);
    assert_eq!(record["count"], 3);
    assert_eq!(record["severity"], "warning");
    assert_eq!(record["code"], "ulog-dropout");
    assert_eq!(record["source_id"], source.0);
    assert_eq!(record["source_label"], "flight");
    assert_eq!(record["time_us"], 1_000_000);
    assert_eq!(record["byte_offset"], 99);
    assert_eq!(record["message"], "dropout");
}

#[test]
fn profiling_export_doc_carries_metrics_resources_and_traces() {
    let metrics = delog_core::metrics::MetricsRegistry::new();
    metrics.record("upload_bytes", 4096.0);
    metrics.add("gpu_full_uploads", 2);
    let snapshot = PerformanceSnapshot {
        metrics: metrics.snapshot(),
        resources: ResourceSummary {
            gpu_buffer_count: 3,
            gpu_bytes: 1024,
            cache_ready_count: 1,
            cache_cpu_bytes: 2048,
        },
        traces: vec![TraceSummary {
            label: "GPS.alt".into(),
            samples: Some(1000),
            visible_samples: Some(500),
            cache_cpu_bytes: 8000,
            gpu_bytes: 8000,
        }],
    };

    let doc = profiling_export_doc(&snapshot, 123);
    let json = serde_json::to_value(&doc).unwrap();

    assert_eq!(json["delog_profiling"], 1);
    assert_eq!(json["exported_at_unix_ms"], 123);
    assert_eq!(json["resources"]["gpu_buffer_count"], 3);
    assert_eq!(json["resources"]["cache_cpu_bytes"], 2048);

    // Metrics come through sorted by name (snapshot() guarantees it).
    let names: Vec<&str> = json["metrics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["gpu_full_uploads", "upload_bytes"]);
    let upload = &json["metrics"][1];
    assert_eq!(upload["name"], "upload_bytes");
    assert_eq!(upload["last"], 4096.0);
    let full = &json["metrics"][0];
    assert_eq!(full["counter"], 2);

    assert_eq!(json["traces"][0]["label"], "GPS.alt");
    assert_eq!(json["traces"][0]["visible_samples"], 500);
}

#[test]
fn field_metadata_includes_schema_rows_and_effective_range() {
    let mut identity = IdentityRegistry::new();
    let source = identity.add_source("flight");
    identity.set_source_offset_us(source, 250);
    let topic = identity.add_topic(source, "GPS").unwrap();
    let lat = identity.add_field(topic, "Lat").unwrap();
    identity.add_field(topic, "Alt").unwrap();

    let schema = Arc::new(
        TopicSchema::new(
            "GPS",
            [
                FieldSchema::new("Lat", DataType::Int32, Some("deg"), 1e-7)
                    .unwrap()
                    .with_description("latitude"),
                FieldSchema::new("Alt", DataType::Float64, Some("m"), 1.0).unwrap(),
            ],
        )
        .unwrap()
        .with_provenance(TopicProvenance::new("flight-a", "ATT").unwrap()),
    );
    let chunk = Arc::new(
        Chunk::try_new(
            Int64Array::from(vec![1_000, 2_000, 3_000]),
            vec![
                Arc::new(Int32Array::from(vec![1, 2, 3])) as ArrayRef,
                Arc::new(Float64Array::from(vec![10.0, 11.0, 12.0])) as ArrayRef,
            ],
            &schema,
        )
        .unwrap(),
    );
    let store = Arc::new(TopicStore::from_chunks(schema, [chunk]).unwrap());
    let snapshot = StoreSnapshot::from_registry(&identity, [(topic, store)], 9).unwrap();

    let meta = field_metadata(&snapshot, lat).unwrap();

    assert_eq!(meta.title, "flight / GPS.Lat");
    assert_eq!(meta.source_label, "flight");
    assert_eq!(meta.topic_name, "GPS");
    assert_eq!(meta.original_source.as_deref(), Some("flight-a"));
    assert_eq!(meta.original_topic.as_deref(), Some("ATT"));
    assert_eq!(meta.field_name, "Lat");
    assert_eq!(meta.dtype, "i32");
    assert_eq!(meta.unit.as_deref(), Some("deg"));
    assert_eq!(meta.description.as_deref(), Some("latitude"));
    assert_eq!(meta.multiplier, 1e-7);
    assert_eq!(meta.rows, 3);
    assert_eq!(meta.source_offset_us, 250);
    assert_eq!(meta.range, TimeRange::new(1_250, 3_250));
}

#[test]
fn field_metadata_reports_original_sources_for_imported_topic_collisions() {
    let snapshot = crate::session::session::tests::structured_round_trip_snapshot();
    let metadata_for = |topic_name: &str| {
        let topic = snapshot
            .topics
            .iter()
            .find(|topic| topic.entry.name == topic_name)
            .unwrap();
        let roll = snapshot
            .fields
            .iter()
            .find(|field| field.topic == topic.entry.id && field.name == "Roll")
            .unwrap();
        field_metadata(&snapshot, roll.id).unwrap()
    };

    let primary = metadata_for("ATT[0]");
    assert_eq!(primary.source_label, "structured-metadata");
    assert_eq!(primary.topic_name, "ATT[0]");
    assert_eq!(primary.original_source.as_deref(), Some("flight-a"));
    assert_eq!(primary.original_topic.as_deref(), Some("ATT"));
    assert_eq!(primary.dtype, "f32");
    assert_eq!(primary.unit.as_deref(), Some("deg"));
    assert_eq!(primary.description.as_deref(), Some("roll angle"));
    assert_eq!(primary.multiplier, 0.01);
    assert_eq!(primary.rows, 2);
    assert_eq!(primary.source_offset_us, 0);
    assert_eq!(primary.range, TimeRange::new(1_100, 2_100));

    let secondary = metadata_for("ATT[1]");
    assert_eq!(secondary.source_label, "structured-metadata");
    assert_eq!(secondary.topic_name, "ATT[1]");
    assert_eq!(secondary.original_source.as_deref(), Some("flight-b"));
    assert_eq!(secondary.original_topic.as_deref(), Some("ATT"));
    assert_eq!(secondary.description.as_deref(), Some("secondary roll"));
    assert_eq!(secondary.rows, 3);
    assert_eq!(secondary.range, TimeRange::new(1_300, 3_300));
}

fn shape_contains_text(shape: &egui::epaint::Shape, expected: &str) -> bool {
    match shape {
        egui::epaint::Shape::Text(text) => text.galley.job.text == expected,
        egui::epaint::Shape::Vec(shapes) => shapes
            .iter()
            .any(|shape| shape_contains_text(shape, expected)),
        _ => false,
    }
}

#[test]
fn imported_provenance_is_rendered_in_the_existing_field_metadata_window() {
    let snapshot = crate::session::session::tests::structured_round_trip_snapshot();
    let topic = snapshot
        .topics
        .iter()
        .find(|topic| topic.entry.name == "ATT[0]")
        .unwrap();
    let roll = snapshot
        .fields
        .iter()
        .find(|field| field.topic == topic.entry.id && field.name == "Roll")
        .unwrap();
    let mut selected = Some(roll.id);
    let ctx = egui::Context::default();
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1_200.0, 800.0),
        )),
        ..Default::default()
    };

    let _ = ctx.run_ui(input.clone(), |ui| {
        show_field_metadata_window(ui.ctx(), &snapshot, &mut selected);
    });
    let output = ctx.run_ui(input, |ui| {
        show_field_metadata_window(ui.ctx(), &snapshot, &mut selected);
    });

    for expected in ["Original source", "flight-a", "Original topic", "ATT"] {
        assert!(
            output
                .shapes
                .iter()
                .any(|clipped| shape_contains_text(&clipped.shape, expected)),
            "field metadata window should render {expected:?}"
        );
    }
}

#[test]
fn source_metadata_windows_stay_open_side_by_side_and_drop_removed_sources() {
    let mut identity = IdentityRegistry::new();
    let first = identity.add_source("flight-a");
    let second = identity.add_source("flight-b");
    let snapshot = StoreSnapshot::from_registry(&identity, [], 1).unwrap();
    let mut open_sources = vec![first, second];
    let ctx = egui::Context::default();
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1_200.0, 800.0),
        )),
        ..Default::default()
    };

    let mut output = None;
    for _ in 0..3 {
        output = Some(ctx.run_ui(input.clone(), |ui| {
            show_source_metadata_windows(ui.ctx(), &snapshot, &mut open_sources);
        }));
    }
    let output = output.unwrap();
    for expected in ["Source Metadata - flight-a", "Source Metadata - flight-b"] {
        assert!(
            output
                .shapes
                .iter()
                .any(|clipped| shape_contains_text(&clipped.shape, expected)),
            "should render {expected:?}"
        );
    }
    assert_eq!(open_sources, vec![first, second]);

    identity.remove_source(first);
    let snapshot = StoreSnapshot::from_registry(&identity, [], 2).unwrap();
    let _ = ctx.run_ui(input, |ui| {
        show_source_metadata_windows(ui.ctx(), &snapshot, &mut open_sources);
    });
    assert_eq!(open_sources, vec![second]);
}

fn source_with_params(
    identity: &mut IdentityRegistry,
    label: &str,
    params: &[(&str, &str)],
) -> delog_core::identity::SourceId {
    let source = identity.add_source(label);
    identity.set_source_metadata(
        source,
        delog_core::identity::SourceMetadata {
            params: params
                .iter()
                .map(|(name, value)| delog_core::identity::SourceParam {
                    name: (*name).to_owned(),
                    ty: "float".to_owned(),
                    value: (*value).to_owned(),
                    default: None,
                })
                .collect(),
            auto_markers: Vec::new(),
        },
    );
    source
}

fn painted_texts(output: &egui::FullOutput) -> Vec<String> {
    fn collect(shape: &egui::epaint::Shape, out: &mut Vec<String>) {
        match shape {
            egui::epaint::Shape::Text(text) => out.push(text.galley.job.text.clone()),
            egui::epaint::Shape::Vec(shapes) => shapes.iter().for_each(|s| collect(s, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    for clipped in &output.shapes {
        collect(&clipped.shape, &mut out);
    }
    out
}

#[test]
fn parameters_tab_compares_against_another_loaded_source() {
    let mut identity = IdentityRegistry::new();
    let here = source_with_params(
        &mut identity,
        "flight-a",
        &[("ANGLE_MAX", "4500"), ("SAME_PARAM", "1"), ("ONLY_A", "7")],
    );
    let other = source_with_params(
        &mut identity,
        "flight-b",
        &[
            ("ANGLE_MAX", "3000"),
            ("SAME_PARAM", "1.0"),
            ("ONLY_B", "8"),
        ],
    );
    let snapshot = StoreSnapshot::from_registry(&identity, [], 1).unwrap();
    let mut open_sources = vec![here];
    let ctx = egui::Context::default();
    crate::ui::theme::ThemeChoice::CatppuccinMocha.apply(&ctx);
    ctx.data_mut(|d| {
        d.insert_temp(
            egui::Id::new(("source_metadata_tab", here.0)),
            SourceMetaTab::Parameters,
        );
        d.insert_temp(egui::Id::new(("source_param_compare", here.0)), Some(other));
    });
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1_200.0, 800.0),
        )),
        ..Default::default()
    };

    let mut output = None;
    for _ in 0..3 {
        output = Some(ctx.run_ui(input.clone(), |ui| {
            show_source_metadata_windows(ui.ctx(), &snapshot, &mut open_sources);
        }));
    }
    let output = output.unwrap();
    let texts = painted_texts(&output);

    for expected in ["ANGLE_MAX", "4500", "3000", "ONLY_A", "ONLY_B", "flight-b"] {
        assert!(
            texts.iter().any(|text| text == expected),
            "compare view should render {expected:?}, got {texts:?}"
        );
    }
    assert!(
        !texts.iter().any(|text| text == "SAME_PARAM"),
        "identical parameters are hidden by default"
    );
    assert!(texts.iter().any(|text| text.contains("1 differ")));
    let filter_row = painted_text_center_y(&output, "Filter parameters...");
    let compare_row = painted_text_center_y(&output, "Differences only");
    assert!(
        (filter_row - compare_row).abs() < 2.0,
        "compare controls share the filter row: {filter_row} vs {compare_row}"
    );

    let (filter, combo) = ctx.viewport(|viewport| {
        let widgets = &viewport.this_pass.widgets;
        let filter = widgets
            .get(egui::Id::new(("source_param_filter", here.0)))
            .expect("filter should be laid out")
            .rect;
        let combo = widgets
            .layers()
            .flat_map(|(_, rects)| rects.iter())
            .filter(|widget| {
                widget.sense.senses_click()
                    && widget.rect.left() >= filter.right()
                    && (widget.rect.center().y - filter.center().y).abs() < 2.0
            })
            .max_by(|a, b| a.rect.right().total_cmp(&b.rect.right()))
            .expect("compare dropdown should sit right of the filter")
            .rect;
        (filter, combo)
    });
    assert!(
        (filter.height() - combo.height()).abs() < 0.5,
        "filter {filter:?} and compare dropdown {combo:?} should be the same height"
    );
    let filter_frame = output
        .shapes
        .iter()
        .filter_map(|clipped| match &clipped.shape {
            egui::epaint::Shape::Rect(rect) => Some(rect.rect),
            _ => None,
        })
        .find(|rect| (rect.left() - filter.left()).abs() < 2.0 && rect.contains(filter.center()))
        .expect("filter frame should be painted");
    assert!(
        (filter_frame.height() - combo.height()).abs() < 2.0,
        "painted filter frame {filter_frame:?} should match compare dropdown {combo:?}"
    );
}

#[test]
fn parameters_tab_hides_compare_when_no_other_source_has_parameters() {
    let mut identity = IdentityRegistry::new();
    let here = source_with_params(&mut identity, "flight-a", &[("ANGLE_MAX", "4500")]);
    identity.add_source("flight-without-params");
    let snapshot = StoreSnapshot::from_registry(&identity, [], 1).unwrap();
    let mut open_sources = vec![here];
    let ctx = egui::Context::default();
    crate::ui::theme::ThemeChoice::CatppuccinMocha.apply(&ctx);
    ctx.data_mut(|d| {
        d.insert_temp(
            egui::Id::new(("source_metadata_tab", here.0)),
            SourceMetaTab::Parameters,
        );
    });
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1_200.0, 800.0),
        )),
        ..Default::default()
    };

    let mut output = None;
    for _ in 0..3 {
        output = Some(ctx.run_ui(input.clone(), |ui| {
            show_source_metadata_windows(ui.ctx(), &snapshot, &mut open_sources);
        }));
    }
    let output = output.unwrap();
    let texts = painted_texts(&output);

    assert!(texts.iter().any(|text| text == "ANGLE_MAX"));
    assert!(
        !texts.iter().any(|text| text == "Compare with..."),
        "compare dropdown should not be shown, got {texts:?}"
    );
    let filter = ctx
        .viewport(|viewport| {
            viewport
                .this_pass
                .widgets
                .get(egui::Id::new(("source_param_filter", here.0)))
                .map(|widget| widget.rect)
        })
        .expect("filter should be laid out");
    let control_height = ctx.global_style().spacing.interact_size.y;
    assert!(
        (filter.height() - control_height).abs() < 0.5,
        "filter {filter:?} keeps the control height {control_height}"
    );
}

fn painted_text_center_y(output: &egui::FullOutput, expected: &str) -> f32 {
    fn find(shape: &egui::epaint::Shape, expected: &str) -> Option<f32> {
        match shape {
            egui::epaint::Shape::Text(text) if text.galley.job.text == expected => {
                Some(text.visual_bounding_rect().center().y)
            }
            egui::epaint::Shape::Vec(shapes) => shapes.iter().find_map(|s| find(s, expected)),
            _ => None,
        }
    }
    output
        .shapes
        .iter()
        .find_map(|clipped| find(&clipped.shape, expected))
        .unwrap_or_else(|| panic!("{expected:?} should be painted"))
}

#[test]
fn provisional_visible_stats_reconstructs_absolute_minmax() {
    let mut identity = IdentityRegistry::new();
    let source = identity.add_source("flight");
    let topic = identity.add_topic(source, "BARO").unwrap();
    let field = identity.add_field(topic, "Alt").unwrap();
    let schema = Arc::new(
        TopicSchema::new(
            "BARO",
            [FieldSchema::new("Alt", DataType::Int32, Some("cm"), 0.01).unwrap()],
        )
        .unwrap(),
    );
    let chunk = Arc::new(
        Chunk::try_new(
            Int64Array::from(vec![0, 1_000_000, 2_000_000]),
            vec![Arc::new(Int32Array::from(vec![10_000, 10_100, 10_200])) as ArrayRef],
            &schema,
        )
        .unwrap(),
    );
    let store = Arc::new(TopicStore::from_chunks(schema, [chunk]).unwrap());
    let snapshot = StoreSnapshot::from_registry(&identity, [(topic, store)], 0).unwrap();
    let cache = delog_cache::TraceCache::build(
        &snapshot,
        field,
        0,
        0,
        &delog_core::metrics::MetricsRegistry::new(),
    )
    .unwrap();

    assert_eq!(
        provisional_visible_stats(&cache, ViewX::new(1_000_000, 2_000_000)),
        Some((101.0, 102.0))
    );
}

#[test]
fn source_metadata_tabs_use_egui_dock() {
    let source = include_str!("mod.rs");
    let source_metadata = source
        .split("fn show_source_metadata_window(")
        .nth(1)
        .expect("source metadata window should exist")
        .split("fn show_source_metadata_tab")
        .next()
        .expect("source metadata window should precede tab renderer");

    assert!(source_metadata.contains("egui_dock::DockArea::new"));
    assert!(source.contains("impl egui_dock::TabViewer for SourceMetadataTabViewer"));
    assert!(!source_metadata.contains("selectable_value"));
}

#[test]
fn source_metadata_tables_use_resizable_table_builders() {
    let source = include_str!("mod.rs");
    let source_metadata = source
        .split("fn show_source_metadata_tab")
        .nth(1)
        .expect("source metadata tab renderer should exist")
        .split("fn show_field_stats_window")
        .next()
        .expect("source metadata should precede field stats");

    assert!(source_metadata.contains("source_metadata_summary_table"));
    assert!(source_metadata.contains("source_metadata_params_table"));
    assert!(source_metadata.contains("source_metadata_markers_table"));
    assert!(source_metadata.contains("source_metadata_params_diff_table"));
    assert_eq!(source_metadata.matches("TableBuilder::new(ui)").count(), 4);
    assert_eq!(source_metadata.matches(".resizable(true)").count(), 4);
    assert!(source_metadata.matches("Column::remainder()").count() >= 4);
    assert!(!source_metadata.contains("egui::Grid::new"));
}

#[test]
fn tile_cache_repaints_on_clear_submission_and_while_action_is_pending() {
    assert!(tile_cache_needs_repaint(true, false));
    assert!(tile_cache_needs_repaint(false, true));
    assert!(!tile_cache_needs_repaint(false, false));
}

fn command_for_shortcut(
    key: egui::Key,
    command_modifier: bool,
) -> Option<crate::shell::app::commands::CommandId> {
    shortcut_for_key(key, command_modifier).map(|(command, _)| command)
}

#[test]
fn keyboard_shortcuts_produce_registry_commands() {
    use crate::shell::app::commands::CommandId;

    assert_eq!(
        command_for_shortcut(egui::Key::Space, false),
        Some(CommandId::TogglePlayback)
    );
    assert_eq!(
        command_for_shortcut(egui::Key::S, true),
        Some(CommandId::SaveLayout)
    );
    assert_eq!(
        command_for_shortcut(egui::Key::L, true),
        Some(CommandId::LoadLayout)
    );
    assert_eq!(
        command_for_shortcut(egui::Key::M, false),
        Some(CommandId::AddMarker)
    );
    assert_eq!(
        command_for_shortcut(egui::Key::Equals, false),
        Some(CommandId::EqualizePlots)
    );
    assert!(SHORTCUT_KEYS.contains(&egui::Key::Equals));
    assert_eq!(
        command_for_shortcut(egui::Key::K, false),
        None,
        "Ctrl+K was retired in favour of the Ctrl+R run palette"
    );
    assert_eq!(command_for_shortcut(egui::Key::K, true), None);
    assert!(!SHORTCUT_KEYS.contains(&egui::Key::K));
    assert_eq!(CommandId::RunScript.spec().shortcut, None);
    assert_eq!(
        command_for_shortcut(egui::Key::T, true),
        Some(CommandId::ToggleScene3d)
    );
    assert_eq!(command_for_shortcut(egui::Key::T, false), None);
    assert!(SHORTCUT_KEYS.contains(&egui::Key::T));
    assert_eq!(
        command_for_shortcut(egui::Key::R, true),
        Some(CommandId::RunPalette)
    );
    assert_eq!(command_for_shortcut(egui::Key::R, false), None);
    assert!(SHORTCUT_KEYS.contains(&egui::Key::R));
    assert_eq!(CommandId::RunPalette.spec().shortcut, Some("Ctrl+R"));
}

fn press(key: egui::Key) -> Vec<egui::Event> {
    vec![
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        },
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: false,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        },
    ]
}

#[test]
fn the_run_palette_offers_every_runnable_kind_before_any_item() {
    let labels: Vec<_> = RunPaletteDialog::kind_items()
        .into_iter()
        .map(|item| item.label)
        .collect();
    assert_eq!(labels, ["Script", "Parser", "Dataflow", "Sequence"]);

    let mut dialog = RunPaletteDialog::default();
    dialog.open();
    assert!(dialog.kinds.open, "the kind picker opens first");
    assert!(!dialog.items.open, "no item picker before a kind is chosen");
    assert_eq!(dialog.kind, None);

    let ctx = egui::Context::default();
    let items = RunPaletteDialog::kind_items();
    let mut pick = |events| {
        let mut picked = None;
        let _ = ctx.run_ui(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ui| picked = dialog.kinds.handle_key(ui.ctx(), &items),
        );
        picked
    };
    assert_eq!(pick(press(egui::Key::ArrowDown)), None);
    assert_eq!(pick(press(egui::Key::Enter)), Some(RunKind::Parser));
}

#[test]
fn choosing_a_kind_opens_a_second_palette_holding_only_that_kinds_items() {
    let mut dialog = RunPaletteDialog::default();
    dialog.open();
    dialog.choose(
        RunKind::Sequence,
        vec!["startup".to_owned(), "teardown".to_owned()],
    );
    assert_eq!(dialog.kind, Some(RunKind::Sequence));
    assert!(dialog.items.open);
    let labels: Vec<_> = dialog
        .name_items()
        .into_iter()
        .map(|item| item.label)
        .collect();
    assert_eq!(labels, ["startup", "teardown"]);
    assert_eq!(
        dialog.kind.map(RunKind::search_hint),
        Some("Search sequences…")
    );
    assert_eq!(
        dialog.kind.map(RunKind::empty_hint),
        Some(crate::ui::empty::no_saved("sequences"))
    );

    let ctx = egui::Context::default();
    let items = dialog.name_items();
    let mut picked = None;
    let mut frame = |dialog: &mut RunPaletteDialog, events| {
        let _ = ctx.run_ui(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ui| picked = dialog.items.handle_key(ui.ctx(), &items),
        );
    };
    frame(&mut dialog, Vec::new());
    frame(&mut dialog, press(egui::Key::Enter));
    assert_eq!(picked.as_deref(), Some("startup"));
}

#[test]
fn the_keystroke_that_picks_a_kind_never_also_picks_its_first_item() {
    let ctx = egui::Context::default();
    let mut dialog = RunPaletteDialog::default();
    dialog.open();
    let kinds = RunPaletteDialog::kind_items();

    let frame = |dialog: &mut RunPaletteDialog, events: Vec<egui::Event>| {
        let mut ran = None;
        let _ = ctx.run_ui(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ui| {
                if dialog.kinds.open
                    && let Some(kind) = dialog.kinds.handle_key(ui.ctx(), &kinds)
                {
                    dialog.choose(kind, vec!["first".to_owned(), "second".to_owned()]);
                }
                if dialog.items.open {
                    let names = dialog.name_items();
                    ran = dialog.items.handle_key(ui.ctx(), &names);
                }
            },
        );
        ran
    };

    assert_eq!(frame(&mut dialog, Vec::new()), None);
    assert_eq!(
        frame(&mut dialog, press(egui::Key::Enter)),
        None,
        "the Enter that chose the kind must not fall through to the item list"
    );
    assert_eq!(dialog.kind, Some(RunKind::Script));
    assert!(dialog.items.open, "the item palette should be waiting");
    assert_eq!(
        frame(&mut dialog, press(egui::Key::Enter)),
        Some("first".to_owned())
    );
}

#[test]
fn reopening_the_run_palette_returns_to_the_kind_picker() {
    let mut dialog = RunPaletteDialog::default();
    dialog.open();
    dialog.choose(RunKind::Dataflow, vec!["fusion".to_owned()]);
    dialog.open();
    assert!(dialog.kinds.open);
    assert!(!dialog.items.open, "the item picker must not stay open");
    assert_eq!(dialog.kind, None);
    assert!(dialog.names.is_empty());
}

#[test]
fn the_command_palette_opens_on_ctrl_shift_p_not_ctrl_k() {
    const VIEWPORT_ACTIONS: &str = include_str!("viewport_actions.rs");
    let toggle = VIEWPORT_ACTIONS
        .split("should_toggle_palette(")
        .next()
        .expect("the palette toggle should exist");
    let shortcut = toggle
        .rsplit("let palette_shortcut = ")
        .next()
        .expect("the palette shortcut should be read from input");

    assert!(shortcut.contains("input.modifiers.command"));
    assert!(shortcut.contains("input.modifiers.shift"));
    assert!(shortcut.contains("egui::Key::P"));
    assert!(
        !shortcut.contains("egui::Key::K"),
        "the palette lives on Ctrl+Shift+P, not Ctrl+K"
    );
}

#[test]
fn dock_commands_share_one_mapping_for_toggle_and_open_only_routes() {
    use crate::shell::app::commands::CommandId;

    let expected = [
        (CommandId::OpenDiagnostics, AppDockTab::Diagnostics),
        (CommandId::OpenPerformance, AppDockTab::Performance),
        (CommandId::OpenMarkers, AppDockTab::Markers),
        (CommandId::OpenLogging, AppDockTab::Logging),
    ];
    for (command, dock) in expected {
        assert_eq!(dock_for_command(command), Some(dock));
    }
    #[cfg(feature = "scripting")]
    assert_eq!(
        dock_for_command(CommandId::OpenScripting),
        Some(AppDockTab::ScriptingConsole)
    );
    assert_eq!(dock_for_command(CommandId::OpenDataFlow), None);
}

#[test]
fn open_source_ids_lists_every_kind_of_source_and_skips_removed_ones() {
    use delog_core::identity::SourceKind;

    let mut identity = IdentityRegistry::new();
    let file = identity.add_source("flight.ulg");
    let live = identity.add_source_with_kind("udp:14550", SourceKind::Live);
    let derived = identity.add_source_with_kind("script:calc", SourceKind::Derived);
    let dropped = identity.add_source("stale.bin");
    identity.remove_source(dropped);
    let snapshot = StoreSnapshot::from_registry(&identity, [], 1).unwrap();

    assert_eq!(open_source_ids(&snapshot), vec![file, live, derived]);
}

#[test]
fn modifier_and_function_shortcuts_fire_while_a_widget_owns_the_keyboard() {
    for (key, command_modifier) in [
        (egui::Key::S, true),
        (egui::Key::L, true),
        (egui::Key::R, true),
        (egui::Key::E, true),
        (egui::Key::T, true),
        (egui::Key::O, true),
        (egui::Key::F1, false),
        (egui::Key::F2, false),
        (egui::Key::F3, false),
        (egui::Key::F9, false),
        (egui::Key::F12, false),
    ] {
        let (_, scope) = shortcut_for_key(key, command_modifier)
            .unwrap_or_else(|| panic!("{key:?} should map to a command"));
        assert!(
            scope.allows(true),
            "{key:?} cannot be typed, so a focused text field must not swallow it"
        );
    }
}

#[test]
fn typed_shortcuts_stay_dormant_while_a_widget_owns_the_keyboard() {
    for key in [
        egui::Key::Space,
        egui::Key::M,
        egui::Key::Equals,
        egui::Key::Home,
        egui::Key::End,
        egui::Key::ArrowLeft,
        egui::Key::ArrowRight,
    ] {
        let (_, scope) = shortcut_for_key(key, false)
            .unwrap_or_else(|| panic!("{key:?} should map to a command"));
        assert!(
            !scope.allows(true),
            "{key:?} is text or caret input while a field is focused"
        );
        assert!(
            scope.allows(false),
            "{key:?} should fire when nothing is focused"
        );
    }
}

#[test]
fn shortcut_dispatch_gates_on_scope_rather_than_on_focus_alone() {
    const VIEWPORT_ACTIONS: &str = include_str!("viewport_actions.rs");

    assert!(
        !VIEWPORT_ACTIONS.contains("if !wants_keyboard && !self.command_palette.is_open()"),
        "a focused widget must not disable every shortcut"
    );
    assert!(VIEWPORT_ACTIONS.contains("scope.allows(wants_keyboard)"));
}

#[test]
fn a_focused_filter_field_types_text_yet_still_lets_modifier_shortcuts_through() {
    fn frame(
        ctx: &egui::Context,
        text: &mut String,
        focus: bool,
        events: Vec<egui::Event>,
    ) -> (Vec<commands::CommandId>, bool) {
        let modifiers = events
            .iter()
            .find_map(|event| match event {
                egui::Event::Key { modifiers, .. } => Some(*modifiers),
                _ => None,
            })
            .unwrap_or_default();
        let mut dispatched = Vec::new();
        let mut owned_keyboard = false;
        let _ = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(900.0, 700.0),
                )),
                modifiers,
                events,
                ..Default::default()
            },
            |ui| {
                let wants_keyboard = ui.ctx().egui_wants_keyboard_input();
                owned_keyboard = wants_keyboard;
                dispatched = ui.ctx().input(|input| {
                    SHORTCUT_KEYS
                        .iter()
                        .copied()
                        .filter(|key| input.key_pressed(*key))
                        .filter_map(|key| shortcut_for_key(key, input.modifiers.command))
                        .filter(|(_, scope)| scope.allows(wants_keyboard))
                        .map(|(command, _)| command)
                        .collect()
                });
                let response = ui.add(egui::TextEdit::singleline(text));
                if focus {
                    response.request_focus();
                }
            },
        );
        (dispatched, owned_keyboard)
    }

    fn key(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    let ctx = egui::Context::default();
    let mut text = String::new();
    frame(&ctx, &mut text, true, Vec::new());
    assert!(
        ctx.egui_wants_keyboard_input(),
        "the field should own the keyboard once focused"
    );

    let (typed, typing_owned_keyboard) = frame(
        &ctx,
        &mut text,
        false,
        vec![
            key(egui::Key::Space, egui::Modifiers::NONE),
            egui::Event::Text(" ".to_owned()),
        ],
    );
    assert!(typing_owned_keyboard, "the field still owns the keyboard");
    assert_eq!(text, " ", "space belongs to the focused field");
    assert!(
        typed.is_empty(),
        "space must not toggle playback while typing"
    );

    let (opened, open_owned_keyboard) = frame(
        &ctx,
        &mut text,
        false,
        vec![key(egui::Key::O, egui::Modifiers::COMMAND)],
    );
    assert!(open_owned_keyboard, "the field still owns the keyboard");
    assert_eq!(text, " ", "Ctrl+O types nothing");
    assert_eq!(opened, vec![commands::CommandId::Open]);

    let (logging, logging_owned_keyboard) = frame(
        &ctx,
        &mut text,
        false,
        vec![key(egui::Key::F12, egui::Modifiers::NONE)],
    );
    assert!(logging_owned_keyboard, "the field still owns the keyboard");
    assert_eq!(logging, vec![commands::CommandId::OpenLogging]);
}
