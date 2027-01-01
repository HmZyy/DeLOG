use super::*;
use delog_core::identity::IdentityRegistry;

#[test]
fn layout_error_messages_remain_stable() {
    let cases = [
        (
            LayoutError::from(std::io::Error::other("denied")),
            "layout IO error: denied",
        ),
        (
            LayoutError::from(serde_json::Error::io(std::io::Error::other("bad token"))),
            "layout JSON error: bad token",
        ),
        (
            LayoutError::UnsupportedVersion(99),
            "unsupported layout version 99",
        ),
        (
            LayoutError::NoStorageDir,
            "no layout storage directory available",
        ),
        (
            LayoutError::MissingVersion,
            "layout JSON is missing `delog_layout`",
        ),
    ];
    for (error, expected) in cases {
        assert_eq!(error.to_string(), expected);
        assert_eq!(error.clone().to_string(), expected);
    }
}

#[test]
fn layout_error_sources_are_typed_and_cloneable() {
    fn assert_error_and_clone<T: std::error::Error + Clone>() {}
    assert_error_and_clone::<LayoutError>();

    let json = decode_doc("{").unwrap_err();
    assert!(
        std::error::Error::source(&json)
            .unwrap()
            .downcast_ref::<serde_json::Error>()
            .is_some()
    );
    assert_eq!(json.clone().to_string(), json.to_string());

    let temp = tempfile::tempdir().unwrap();
    let not_a_directory = temp.path().join("not-a-directory");
    fs::write(&not_a_directory, "file").unwrap();
    let io = list_layouts_in(&not_a_directory).unwrap_err();
    assert!(
        std::error::Error::source(&io)
            .unwrap()
            .downcast_ref::<std::io::Error>()
            .is_some()
    );
    assert_eq!(io.clone().to_string(), io.to_string());

    let missing_parent = LayoutError::MissingParent;
    assert_eq!(
        missing_parent.to_string(),
        "layout IO error: layout path has no parent"
    );
    assert!(std::error::Error::source(&missing_parent).is_none());
}

#[test]
fn app_settings_round_trip_through_settings_json() {
    let path = std::env::temp_dir().join(format!(
        "delog-settings-rt-{}-{}.json",
        std::process::id(),
        std::thread::current().name().unwrap_or("settings")
    ));
    let mut settings = AppSettings::default();
    settings.show_fps = true;
    settings.render_mode = crate::config::settings::RenderMode::Continuous;
    settings.theme = crate::ui::theme::ThemeChoice::Light;
    settings.scene3d.map_provider = crate::map::provider::MapProviderId::BingSatellite;
    settings.scene3d.tile_cache_limit_bytes = 8 * 1024 * 1024 * 1024;
    settings.marker_value_colors.color_for("10");
    settings.marker_value_colors.color_for("18");

    save_app_settings_at(&path, &settings).expect("save settings");
    let loaded = load_app_settings_at(&path);
    let _ = fs::remove_file(&path);

    assert_eq!(loaded, settings);
}

#[test]
fn load_app_settings_defaults_when_file_missing() {
    let missing = std::env::temp_dir().join(format!(
        "delog-settings-missing-{}-{}.json",
        std::process::id(),
        std::thread::current().name().unwrap_or("settings")
    ));
    let _ = fs::remove_file(&missing);
    assert_eq!(load_app_settings_at(&missing), AppSettings::default());
}

#[test]
fn fallible_layout_listing_distinguishes_an_empty_scan_from_an_io_failure() {
    let temp = tempfile::tempdir().expect("temporary layout root");
    let empty = temp.path().join("empty");

    assert_eq!(list_layouts_in(&empty).unwrap(), Vec::<String>::new());

    let not_a_directory = temp.path().join("not-a-directory");
    fs::write(&not_a_directory, "file where a directory is required").unwrap();
    assert!(matches!(
        list_layouts_in(&not_a_directory),
        Err(LayoutError::Io(_))
    ));
}

#[test]
fn sanitize_layout_name_blocks_paths() {
    assert_eq!(sanitize_name("../bad/name"), "bad_name");
    assert_eq!(sanitize_name(""), "default");
    assert_eq!(sanitize_name("ap-attitude_1"), "ap-attitude_1");
}

#[test]
fn plot_field_ref_has_no_source_in_json() {
    let trace = TraceLayout {
        field: FieldRef {
            topic: "ATT".into(),
            field: "Roll".into(),
        },
        color: [1.0, 0.0, 0.0, 1.0],
        width_px: 1.5,
        mode: TraceModeLayout::Line,
        visible: true,
    };
    let json = serde_json::to_string(&trace).unwrap();
    assert!(json.contains("\"topic\":\"ATT\""));
    assert!(!json.contains("source"));
}

#[test]
fn export_import_doc_round_trips_through_json_file() {
    let path = std::env::temp_dir().join(format!(
        "delog-layout-test-{}-{}.json",
        std::process::id(),
        std::thread::current().name().unwrap_or("layout")
    ));
    let doc = empty_doc("portable");

    export_doc(&path, &doc).expect("export should write JSON");
    let imported = import_doc(&path).expect("import should read JSON");
    let _ = fs::remove_file(&path);

    assert_eq!(imported.delog_layout, LAYOUT_VERSION);
    assert_eq!(imported.name, "portable");
    let json = serde_json::to_string(&imported).unwrap();
    assert!(!json.contains("\"source\""));
}

#[test]
fn legacy_layout_with_settings_key_still_decodes_ignoring_it() {
    let doc = decode_doc(
        r#"{
            "delog_layout": 1,
            "name": "legacy",
            "playback": {"speed": 1.0, "follow_live": false},
            "workspace": {
                "root": {
                    "plot": {"traces": [], "show_legend": true, "show_tooltip": true}
                }
            },
            "vehicles": [],
            "settings": {"theme": "light", "show_fps": true, "render_mode": "continuous"}
        }"#,
    )
    .expect("legacy layout with settings key should decode");
    assert_eq!(doc.name, "legacy");
}

#[test]
fn missing_version_is_rejected_by_decoder() {
    match decode_doc(r#"{"name":"missing"}"#) {
        Err(LayoutError::MissingVersion) => {}
        Ok(_) => panic!("expected missing version, got successful decode"),
        Err(err) => panic!("expected missing version, got {err}"),
    }
}

#[test]
fn legacy_vehicle_layout_without_show_path_defaults_to_visible_path() {
    let layout: VehicleLayout = serde_json::from_str(
        r#"{
            "label": "Rover",
            "show": true,
            "model": "cone",
            "color": [1, 2, 3, 255],
            "path_color": [4, 5, 6, 255],
            "scale": 1.0,
            "position": {"ned": {
                "north": {"topic": "LOCAL_POSITION_NED", "field": "x"},
                "east": {"topic": "LOCAL_POSITION_NED", "field": "y"},
                "down": {"topic": "LOCAL_POSITION_NED", "field": "z"},
                "reference": null
            }},
            "orientation": "static"
        }"#,
    )
    .expect("legacy vehicle layout should decode");

    assert!(layout.show_path);
}

#[test]
fn enu_vehicle_round_trips_through_layout_json() {
    let snapshot = snapshot_with_topics(&[
        ("other", "POSE", &["x", "y", "z", "lat", "lon", "alt"]),
        ("log", "POSE", &["x", "y", "z", "lat", "lon", "alt"]),
    ]);
    let source = snapshot
        .sources
        .iter()
        .find(|source| source.entry.label == "log")
        .unwrap();
    let topic = source.topics[0];
    let id = |name: &str| {
        snapshot
            .fields
            .iter()
            .find(|field| field.topic == topic && field.name == name)
            .unwrap()
            .id
    };
    for reference in [
        None,
        Some(NedReference::Manual(GeoRef {
            lat_deg: 48.0,
            lon_deg: 2.0,
            alt_m: 35.0,
        })),
        Some(NedReference::Fields {
            lat: id("lat"),
            lon: id("lon"),
            alt: id("alt"),
        }),
    ] {
        let cfg = VehicleConfig {
            runtime: crate::scene3d::vehicle::VehicleRuntime::unassigned(),
            source: source.entry.id,
            label: "Vehicle".to_owned(),
            show: true,
            show_path: true,
            pos: PosMapping::Enu {
                east: id("x"),
                north: id("y"),
                up: id("z"),
                reference,
            },
            ori: OriMapping::Static,
            model: ModelKind::Cone,
            color: Color32::from_rgb(1, 2, 3),
            path_color: Color32::from_rgb(4, 5, 6),
            scale: 1.5,
        };

        let layout = vehicle_config_to_layout(&cfg, &snapshot).expect("vehicle should serialize");
        let json = serde_json::to_value(&layout).unwrap();
        assert_eq!(json["position"]["enu"]["east"]["field"], "x");
        assert_eq!(json["position"]["enu"]["north"]["field"], "y");
        assert_eq!(json["position"]["enu"]["up"]["field"], "z");

        let layout: VehicleLayout = serde_json::from_value(json).unwrap();
        let resolved = vehicle_config_from_layout_for_source(&layout, &snapshot, source.entry.id)
            .expect("vehicle should resolve");
        assert_eq!(resolved, cfg);
    }
}

#[test]
fn vehicle_layout_helpers_round_trip_static_ned_vehicle() {
    let snapshot = snapshot_with_topics(&[("log", "LOCAL_POSITION_NED", &["x", "y", "z"])]);
    let source = snapshot
        .sources
        .iter()
        .find(|s| !s.entry.removed)
        .unwrap()
        .entry
        .id;
    let mut fields = snapshot
        .fields
        .iter()
        .filter(|f| !f.removed)
        .map(|f| (f.name.as_str(), f.id))
        .collect::<std::collections::HashMap<_, _>>();
    let north = fields.remove("x").unwrap();
    let east = fields.remove("y").unwrap();
    let down = fields.remove("z").unwrap();

    let cfg = VehicleConfig {
        runtime: crate::scene3d::vehicle::VehicleRuntime::unassigned(),
        source,
        label: "Vehicle".to_owned(),
        show: true,
        show_path: true,
        pos: PosMapping::Ned {
            north,
            east,
            down,
            reference: None,
        },
        ori: OriMapping::Static,
        model: ModelKind::Cone,
        color: Color32::from_rgb(1, 2, 3),
        path_color: Color32::from_rgb(4, 5, 6),
        scale: 1.5,
    };

    let layout = vehicle_config_to_layout(&cfg, &snapshot).expect("vehicle should serialize");
    let resolved = vehicle_config_from_layout(&layout, &snapshot).expect("vehicle should resolve");

    assert_eq!(resolved, cfg);

    for model in ModelKind::PRESETS {
        let cfg = VehicleConfig {
            model: model.clone(),
            ..cfg.clone()
        };
        let layout = vehicle_config_to_layout(&cfg, &snapshot)
            .unwrap_or_else(|| panic!("{} should serialize", model.label()));
        let json = serde_json::to_string(&layout.model).expect("model should encode");
        let expected = match model {
            ModelKind::None => r#""none""#,
            ModelKind::Quad => r#""quad""#,
            ModelKind::FixedWing => r#""fixed_wing""#,
            ModelKind::DeltaWing => r#""delta_wing""#,
            ModelKind::Cone => r#""cone""#,
            ModelKind::Sphere => r#""sphere""#,
            ModelKind::Cube => r#""cube""#,
            ModelKind::CustomGlb(_) => unreachable!("presets carry no path"),
        };
        assert_eq!(json, expected);
        let resolved = vehicle_config_from_layout(&layout, &snapshot)
            .unwrap_or_else(|| panic!("{} should resolve", model.label()));
        assert_eq!(resolved.model, model, "{json}");
    }
}

#[test]
fn a_vehicle_owner_round_trips_by_name_and_restores_generation_zero() {
    let snapshot = snapshot_with_topics(&[("log", "LOCAL_POSITION_NED", &["x", "y", "z"])]);
    let source = snapshot.sources[0].entry.id;
    let mut fields = snapshot.fields.iter().map(|field| field.id);
    let mut config = VehicleConfig {
        runtime: crate::scene3d::vehicle::VehicleRuntime::unassigned(),
        source,
        label: "Vehicle".to_owned(),
        show: true,
        show_path: true,
        pos: PosMapping::Ned {
            north: fields.next().unwrap(),
            east: fields.next().unwrap(),
            down: fields.next().unwrap(),
            reference: None,
        },
        ori: OriMapping::Static,
        model: ModelKind::Cone,
        color: Color32::WHITE,
        path_color: Color32::WHITE,
        scale: 1.0,
    };
    config.runtime.owner = Some(crate::scene3d::vehicle::VehicleOwner {
        name: "flight.py".to_owned(),
        generation: 7,
    });

    let layout = vehicle_config_to_layout(&config, &snapshot).unwrap();
    assert_eq!(layout.owner.as_deref(), Some("flight.py"));
    let restored = vehicle_config_from_layout(&layout, &snapshot).unwrap();

    assert_eq!(restored.runtime.id, 0);
    assert_eq!(restored.runtime.owner.unwrap().generation, 0);
}

#[test]
fn vehicle_config_from_layout_for_source_resolves_duplicate_topic_fields() {
    let snapshot = snapshot_with_topics(&[
        ("flight_a", "LOCAL_POSITION_NED", &["x", "y", "z"]),
        ("flight_b", "LOCAL_POSITION_NED", &["x", "y", "z"]),
    ]);
    let second_source = snapshot
        .sources
        .iter()
        .find(|source| source.entry.label == "flight_b")
        .map(|source| source.entry.id)
        .expect("second source should exist");
    let layout = VehicleLayout {
        owner: None,
        label: "Rover".to_owned(),
        show: true,
        show_path: true,
        model: ModelLayout::Cone,
        color: [255, 255, 255, 255],
        path_color: [0, 0, 0, 255],
        scale: 2.0,
        position: PosLayout::Ned {
            north: FieldRef {
                topic: "LOCAL_POSITION_NED".to_owned(),
                field: "x".to_owned(),
            },
            east: FieldRef {
                topic: "LOCAL_POSITION_NED".to_owned(),
                field: "y".to_owned(),
            },
            down: FieldRef {
                topic: "LOCAL_POSITION_NED".to_owned(),
                field: "z".to_owned(),
            },
            reference: None,
        },
        orientation: OriLayout::Static,
    };

    let cfg = vehicle_config_from_layout_for_source(&layout, &snapshot, second_source)
        .expect("vehicle should resolve for selected source");

    assert_eq!(cfg.source, second_source);
    let PosMapping::Ned {
        north, east, down, ..
    } = cfg.pos
    else {
        panic!("expected NED mapping");
    };
    for field in [north, east, down] {
        let topic = snapshot
            .fields
            .get(field.index())
            .and_then(|field| snapshot.topic(field.topic))
            .expect("field topic should exist");
        assert_eq!(topic.entry.source, second_source);
    }
}

#[test]
fn one_loaded_source_resolves_topic_field_without_source() {
    let (snapshot, field) = snapshot_with_sources(&[("flight_a", "ATT", "Roll")]);
    let mut resolver = Resolver {
        snapshot: &snapshot,
        choices: &HashMap::new(),
        diagnostics: Vec::new(),
        ambiguities: BTreeMap::new(),
        unresolved: BTreeSet::new(),
        warnings: Vec::new(),
    };

    let got = resolver.resolve(&FieldRef {
        topic: "ATT".into(),
        field: "Roll".into(),
    });

    assert_eq!(got, Some(field[0]));
    assert!(resolver.ambiguities.is_empty());
}

#[test]
fn duplicate_topic_field_across_sources_is_ambiguous() {
    let (snapshot, _) =
        snapshot_with_sources(&[("flight_a", "ATT", "Roll"), ("flight_b", "ATT", "Roll")]);
    let mut resolver = Resolver {
        snapshot: &snapshot,
        choices: &HashMap::new(),
        diagnostics: Vec::new(),
        ambiguities: BTreeMap::new(),
        unresolved: BTreeSet::new(),
        warnings: Vec::new(),
    };

    let got = resolver.resolve(&FieldRef {
        topic: "ATT".into(),
        field: "Roll".into(),
    });

    assert_eq!(got, None);
    let ambiguity = resolver.ambiguities.values().next().unwrap();
    assert_eq!(ambiguity.candidates.len(), 2);
    assert_eq!(ambiguity.candidates[0].label, "flight_a");
    assert_eq!(ambiguity.candidates[1].label, "flight_b");
}

fn snapshot_with_sources(entries: &[(&str, &str, &str)]) -> (StoreSnapshot, Vec<FieldId>) {
    let mut ids = IdentityRegistry::new();
    let mut fields = Vec::new();
    for (source, topic, field) in entries {
        let source = ids.add_source(*source);
        let topic = ids.add_topic(source, *topic).unwrap();
        fields.push(ids.add_field(topic, *field).unwrap());
    }
    (
        StoreSnapshot::from_registry(&ids, [], 0).expect("identity snapshot"),
        fields,
    )
}

fn snapshot_with_topics(entries: &[(&str, &str, &[&str])]) -> StoreSnapshot {
    let mut ids = IdentityRegistry::new();
    let mut sources = std::collections::HashMap::new();
    for (source, topic, fields) in entries {
        let source_id = *sources
            .entry(*source)
            .or_insert_with(|| ids.add_source(*source));
        let topic = ids.add_topic(source_id, *topic).unwrap();
        for field in *fields {
            ids.add_field(topic, *field).unwrap();
        }
    }
    StoreSnapshot::from_registry(&ids, [], 0).expect("identity snapshot")
}

fn empty_doc(name: &str) -> LayoutDoc {
    LayoutDoc {
        delog_layout: LAYOUT_VERSION,
        name: name.into(),
        playback: PlaybackLayout {
            speed: 1.0,
            follow_live: false,
        },
        workspace: WorkspaceLayout {
            root: LayoutNode::Plot {
                traces: Vec::new(),
                show_legend: true,
                show_tooltip: true,
                annotations: Vec::new(),
            },
        },
        windows: Vec::new(),
        vehicles: Vec::new(),
    }
}

fn doc_with_annotation() -> LayoutDoc {
    let mut doc = empty_doc("annotated");
    doc.workspace.root = LayoutNode::Plot {
        traces: Vec::new(),
        show_legend: true,
        show_tooltip: true,
        annotations: vec![AnnotationLayout {
            kind: "rect".into(),
            points: vec![[0.0, -1.0], [1_000_000.0, 1.0]],
            y: None,
            label: "vibration burst".into(),
            color: [1.0, 0.0, 0.0, 1.0],
            stroke_px: 1.5,
            fill_opacity: 0.2,
            font_px: 11.0,
            arrow: false,
            owner: None,
        }],
    };
    doc
}

#[test]
fn annotations_survive_a_layout_round_trip() {
    let doc = doc_with_annotation();
    let json = doc_json(&doc).unwrap();
    let back = decode_doc(&json).unwrap();
    let LayoutNode::Plot { annotations, .. } = &back.workspace.root else {
        panic!("expected a plot root");
    };
    assert_eq!(annotations.len(), 1);
    assert_eq!(annotations[0].label, "vibration burst");
    assert_eq!(annotations[0].kind, "rect");
}

#[test]
fn a_layout_written_before_annotations_existed_still_decodes() {
    let json = r#"{
        "delog_layout": 2,
        "name": "legacy",
        "playback": { "speed": 1.0, "follow_live": false },
        "workspace": { "root": { "plot": { "traces": [], "show_legend": true, "show_tooltip": true } } },
        "vehicles": []
    }"#;
    let doc = decode_doc(json).expect("a v2 document without annotations must load");
    let LayoutNode::Plot { annotations, .. } = &doc.workspace.root else {
        panic!("expected a plot root");
    };
    assert!(annotations.is_empty());
}

fn scene_layout(tail: &str) -> TrailModeLayout {
    let camera = r#""camera":{"yaw":0.0,"pitch":0.0,"distance":1.0},"tracked_vehicle":null"#;
    serde_json::from_str::<SceneLayout>(&format!("{{{camera}{tail}}}"))
        .expect("scene layout should decode")
        .trail_mode
}

#[test]
fn scene_layouts_decode_each_trail_mode() {
    assert_eq!(
        scene_layout(r#","trail_mode":"to_playhead""#),
        TrailModeLayout::ToPlayhead
    );
    assert_eq!(
        scene_layout(r#","trail_mode":"visible_window""#),
        TrailModeLayout::VisibleWindow
    );
    assert_eq!(
        scene_layout(r#","trail_mode":"full""#),
        TrailModeLayout::Full
    );
}

#[test]
fn scene_layouts_saved_with_the_old_boolean_keep_their_trail_choice() {
    assert_eq!(
        scene_layout(r#","trail_to_playhead":true"#),
        TrailModeLayout::ToPlayhead
    );
    assert_eq!(
        scene_layout(r#","trail_to_playhead":false"#),
        TrailModeLayout::Full
    );
    assert_eq!(scene_layout(""), TrailModeLayout::ToPlayhead);
}

#[test]
fn scene_layouts_re_encode_the_trail_mode_by_name() {
    let scene = SceneLayout {
        camera: CameraLayout {
            yaw: 0.0,
            pitch: 0.0,
            distance: 1.0,
        },
        tracked_vehicle: None,
        trail_mode: TrailModeLayout::VisibleWindow,
    };
    let json = serde_json::to_string(&scene).expect("scene layout should encode");
    assert!(
        json.contains(r#""trail_mode":"visible_window""#),
        "expected a named trail mode, got {json}"
    );
}

#[test]
fn a_v1_document_migrates_to_v2_with_no_extended_windows() {
    let v1 = r#"{
        "delog_layout": 1,
        "name": "test",
        "playback": { "speed": 1.0, "follow_live": false },
        "workspace": { "root": { "plot": { "traces": [] } } },
        "vehicles": []
    }"#;

    let doc = decode_doc(v1).expect("a v1 document should migrate");

    assert_eq!(doc.delog_layout, 2);
    assert!(doc.windows.is_empty());
}

#[test]
fn a_v2_window_saved_without_an_id_still_decodes() {
    let json = r#"{
        "delog_layout": 2,
        "name": "old-v2",
        "playback": { "speed": 1.0, "follow_live": false },
        "workspace": { "root": { "plot": { "traces": [] } } },
        "windows": [
            {
                "title": "DeLOG \u00b7 Window 1",
                "size": [800.0, 600.0],
                "root": { "plot": { "traces": [] } }
            }
        ],
        "vehicles": []
    }"#;

    let doc = decode_doc(json).expect("a v2 document without window ids should decode");

    assert_eq!(doc.windows.len(), 1);
    assert_eq!(doc.windows[0].id, None);
}

#[test]
fn extended_windows_round_trip_through_the_document() {
    let doc = LayoutDoc {
        delog_layout: LAYOUT_VERSION,
        name: "test".to_owned(),
        playback: PlaybackLayout {
            speed: 1.0,
            follow_live: false,
        },
        workspace: WorkspaceLayout {
            root: LayoutNode::Plot {
                traces: Vec::new(),
                show_legend: true,
                show_tooltip: true,
                annotations: Vec::new(),
            },
        },
        windows: vec![WindowLayout {
            id: None,
            title: "DeLOG · Window 1".to_owned(),
            size: [1600.0, 900.0],
            root: LayoutNode::Plot {
                traces: Vec::new(),
                show_legend: true,
                show_tooltip: true,
                annotations: Vec::new(),
            },
        }],
        vehicles: Vec::new(),
    };

    let json = doc_json(&doc).expect("a document should encode");
    let decoded = decode_doc(&json).expect("a v2 document should decode");

    assert_eq!(decoded.windows.len(), 1);
    assert_eq!(decoded.windows[0].title, "DeLOG · Window 1");
    assert_eq!(decoded.windows[0].size, [1600.0, 900.0]);
}

#[test]
fn an_unknown_version_is_still_rejected() {
    let v99 = r#"{ "delog_layout": 99, "name": "x" }"#;

    assert!(matches!(
        decode_doc(v99),
        Err(LayoutError::UnsupportedVersion(99))
    ));
}
