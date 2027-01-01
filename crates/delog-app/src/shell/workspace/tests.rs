use super::*;

#[test]
fn workspace_starts_with_one_plot_pane() {
    let workspace = Workspace::new();
    assert_eq!(workspace.plot_panes().count(), 1);
    assert!(workspace.fields().next().is_none());
}

#[test]
fn focused_fields_preserve_the_focused_plot_trace_order() {
    let mut workspace = Workspace::new();
    let pane = workspace.tree.root().unwrap();
    workspace.add_trace_to_first_plot(FieldId(7));
    workspace.add_trace_to_first_plot(FieldId(3));
    workspace.focused = Some(pane);

    assert_eq!(workspace.focused_fields(), vec![FieldId(7), FieldId(3)]);
}

#[test]
fn plot_context_menu_keeps_every_existing_action() {
    let source = include_str!("mod.rs");
    for label in [
        "Clear all traces",
        "Remove trace",
        "Edit trace",
        "Copy Image",
        "Export PNG...",
        "Split horizontally",
        "Split vertically",
        "Show legend",
        "Show tooltip",
        "Plot Info",
        "Close",
    ] {
        assert!(source.contains(label), "missing plot action: {label}");
    }
    assert!(
        !source.contains("Field stats"),
        "field stats moved to the global toolbar"
    );
}

#[test]
fn plot_body_hoists_the_annotation_editor_above_every_early_return() {
    let source = include_str!("mod.rs");
    let editor_call = source
        .find("crate::plotting::annotations::edit::editor(")
        .expect("plot_body should still call the annotation editor");
    let first_early_return = source
        .find("if pane.is_empty() {")
        .expect("plot_body should still have the empty-pane early return");
    assert!(
        editor_call < first_early_return,
        "the annotation editor must be called above every early return in \
         plot_body, so a pending editor always has a modal that can clear it \
         even for a pane with no traces or view"
    );
}

#[test]
fn every_context_menu_early_return_resets_the_stale_annotation_target() {
    let source = include_str!("mod.rs");
    let reset_before_menu = "pane.context_target = None;\n            self.plot_context_menu(tile_id, &response, pane);";
    assert_eq!(
        source.matches(reset_before_menu).count(),
        3,
        "every early return that skips recomputing pane.context_target must \
         null it immediately before opening the plot context menu, or a stale \
         annotation target from a prior frame leaks into a pane that never \
         recomputed it"
    );
}

#[test]
fn data_browser_and_legend_keep_contextual_actions() {
    let browser = include_str!("../../plotting/browser.rs");
    for label in [
        "Source metadata",
        "Remove source",
        "Set exact offset (us)",
        "Field metadata",
        "Field stats",
        "Generate markers",
    ] {
        assert!(browser.contains(label), "missing browser action: {label}");
    }
    let legend = include_str!("../../plotting/legend.rs");
    for label in ["Mode", "Rename", "Remove"] {
        assert!(legend.contains(label), "missing legend action: {label}");
    }
}

#[test]
fn workspace_image_actions_carry_plot_rects() {
    let rect = egui::Rect::from_min_size(egui::pos2(4.0, 8.0), egui::vec2(120.0, 80.0));

    let copy = WorkspaceImageAction::CopyPlot { rect };
    let export = WorkspaceImageAction::ExportPlot { rect };

    assert_eq!(copy.rect(), rect);
    assert_eq!(export.rect(), rect);
}

#[test]
fn prune_removed_fields_drops_traces_for_removed_sources() {
    let mut identity = delog_core::identity::IdentityRegistry::new();
    let keep_source = identity.add_source("keep");
    let drop_source = identity.add_source("drop");
    let keep_topic = identity.add_topic(keep_source, "POS").unwrap();
    let drop_topic = identity.add_topic(drop_source, "POS").unwrap();
    let keep_field = identity.add_field(keep_topic, "Alt").unwrap();
    let drop_field = identity.add_field(drop_topic, "Alt").unwrap();
    identity.remove_source(drop_source);
    let snapshot = StoreSnapshot::from_registry(&identity, [], 1).unwrap();

    let mut workspace = Workspace::new();
    assert!(workspace.add_trace_to_first_plot(keep_field));
    assert!(workspace.add_trace_to_first_plot(drop_field));

    let removed = workspace.prune_removed_fields(&snapshot);

    assert_eq!(removed, vec![drop_field]);
    assert_eq!(workspace.fields().collect::<Vec<_>>(), vec![keep_field]);
}

#[test]
fn prune_removed_fields_rebinds_script_traces_to_recreated_fields() {
    let mut identity = delog_core::identity::IdentityRegistry::new();
    let old_source = identity.add_source("script:calc");
    let old_topic = identity.add_topic(old_source, "Derived").unwrap();
    let old_field = identity.add_field(old_topic, "value").unwrap();
    identity.remove_source(old_source);
    let new_source = identity.add_source("script:calc");
    let new_topic = identity.add_topic(new_source, "Derived").unwrap();
    let new_field = identity.add_field(new_topic, "value").unwrap();
    let snapshot = StoreSnapshot::from_registry(&identity, [], 1).unwrap();

    let mut workspace = Workspace::new();
    assert!(workspace.add_trace_to_first_plot(old_field));
    {
        let pane = workspace.plot_panes_mut().next().unwrap();
        let trace = pane.trace_mut(old_field).unwrap();
        trace.color = [0.1, 0.2, 0.3, 0.4];
        trace.width_px = 3.0;
        trace.mode = TraceMode::Step;
        trace.visible = false;
        pane.text_filters.insert(old_field, "armed".into());
        pane.text_offsets.insert((old_field, 42), 0.75);
    }

    let removed = workspace.prune_removed_fields(&snapshot);

    assert!(removed.is_empty());
    assert_eq!(workspace.fields().collect::<Vec<_>>(), vec![new_field]);
    let pane = workspace.plot_panes().next().unwrap();
    assert_eq!(
        pane.traces[0],
        TraceRef {
            field: new_field,
            color: [0.1, 0.2, 0.3, 0.4],
            width_px: 3.0,
            mode: TraceMode::Step,
            visible: false,
            label_override: None,
            #[cfg(feature = "scripting")]
            owner: None,
        }
    );
    assert_eq!(pane.text_filters.get(&new_field).unwrap(), "armed");
    assert_eq!(pane.text_offsets.get(&(new_field, 42)), Some(&0.75));
    assert!(!pane.text_filters.contains_key(&old_field));
    assert!(
        !pane
            .text_offsets
            .keys()
            .any(|(field, _time)| *field == old_field)
    );
}

#[test]
fn prune_removed_fields_keeps_script_trace_until_recreated_field_appears() {
    let mut identity = delog_core::identity::IdentityRegistry::new();
    let old_source = identity.add_source("script:calc");
    let old_topic = identity.add_topic(old_source, "Derived").unwrap();
    let old_field = identity.add_field(old_topic, "value").unwrap();

    let mut workspace = Workspace::new();
    assert!(workspace.add_trace_to_first_plot(old_field));
    {
        let pane = workspace.plot_panes_mut().next().unwrap();
        let trace = pane.trace_mut(old_field).unwrap();
        trace.color = [0.4, 0.3, 0.2, 0.1];
        trace.width_px = 4.0;
        trace.mode = TraceMode::Scatter;
        trace.visible = false;
        pane.text_filters.insert(old_field, "armed".into());
        pane.text_offsets.insert((old_field, 42), 0.75);
    }

    identity.remove_source(old_source);
    let removed_snapshot = StoreSnapshot::from_registry(&identity, [], 1).unwrap();
    let removed = workspace.prune_removed_fields(&removed_snapshot);

    assert_eq!(removed, vec![old_field]);
    assert!(workspace.fields().next().is_none());
    {
        let pane = workspace.plot_panes().next().unwrap();
        assert_eq!(pane.ghosts.len(), 1);
        assert_eq!(pane.ghosts[0].source.as_deref(), Some("script:calc"));
        assert_eq!(pane.ghosts[0].topic, "Derived");
        assert_eq!(pane.ghosts[0].field, "value");
        assert_eq!(pane.ghosts[0].color, [0.4, 0.3, 0.2, 0.1]);
        assert_eq!(pane.ghosts[0].width_px, 4.0);
        assert_eq!(pane.ghosts[0].mode, TraceMode::Scatter);
        assert!(!pane.ghosts[0].visible);
        assert_eq!(pane.ghosts[0].text_filter.as_deref(), Some("armed"));
        assert_eq!(pane.ghosts[0].text_offsets, vec![(42, 0.75)]);
    }

    let new_source = identity.add_source("script:calc");
    let new_topic = identity.add_topic(new_source, "Derived").unwrap();
    let new_field = identity.add_field(new_topic, "value").unwrap();
    let recreated_snapshot = StoreSnapshot::from_registry(&identity, [], 2).unwrap();

    assert_eq!(workspace.resolve_ghosts(&recreated_snapshot), 1);

    let pane = workspace.plot_panes().next().unwrap();
    assert!(pane.ghosts.is_empty());
    assert_eq!(pane.traces.len(), 1);
    assert_eq!(
        pane.traces[0],
        TraceRef {
            field: new_field,
            color: [0.4, 0.3, 0.2, 0.1],
            width_px: 4.0,
            mode: TraceMode::Scatter,
            visible: false,
            label_override: None,
            #[cfg(feature = "scripting")]
            owner: None,
        }
    );
    assert_eq!(pane.text_filters.get(&new_field).unwrap(), "armed");
    assert_eq!(pane.text_offsets.get(&(new_field, 42)), Some(&0.75));
}

#[test]
fn prune_removed_fields_rebinds_dataflow_traces_to_recreated_fields() {
    let mut identity = delog_core::identity::IdentityRegistry::new();
    let old_source = identity.add_source("dataflow:g");
    let old_topic = identity.add_topic(old_source, "out").unwrap();
    let old_field = identity.add_field(old_topic, "alt").unwrap();
    identity.remove_source(old_source);
    let new_source = identity.add_source("dataflow:g");
    let new_topic = identity.add_topic(new_source, "out").unwrap();
    let new_field = identity.add_field(new_topic, "alt").unwrap();
    let snapshot = StoreSnapshot::from_registry(&identity, [], 1).unwrap();

    let mut workspace = Workspace::new();
    assert!(workspace.add_trace_to_first_plot(old_field));
    workspace
        .plot_panes_mut()
        .next()
        .unwrap()
        .trace_mut(old_field)
        .unwrap()
        .color = [0.1, 0.2, 0.3, 0.4];

    let removed = workspace.prune_removed_fields(&snapshot);

    assert!(removed.is_empty());
    assert_eq!(workspace.fields().collect::<Vec<_>>(), vec![new_field]);
    let pane = workspace.plot_panes().next().unwrap();
    assert_eq!(pane.traces[0].color, [0.1, 0.2, 0.3, 0.4]);
}

#[test]
fn a_dataflow_rerun_keeps_its_traces_through_the_relabel() {
    let mut identity = delog_core::identity::IdentityRegistry::new();
    let old_source = identity.add_source("dataflow:g");
    let old_topic = identity.add_topic(old_source, "out").unwrap();
    let old_field = identity.add_field(old_topic, "alt").unwrap();

    let mut workspace = Workspace::new();
    assert!(workspace.add_trace_to_first_plot(old_field));
    {
        let pane = workspace.plot_panes_mut().next().unwrap();
        let trace = pane.trace_mut(old_field).unwrap();
        trace.color = [0.4, 0.3, 0.2, 0.1];
        trace.width_px = 4.0;
        trace.mode = TraceMode::Scatter;
    }

    let new_source = identity.add_source("dataflow:g");
    let new_topic = identity.add_topic(new_source, "out").unwrap();
    let new_field = identity.add_field(new_topic, "alt").unwrap();
    identity.remove_source(old_source);
    let removed_snapshot = StoreSnapshot::from_registry(&identity, [], 1).unwrap();
    workspace.prune_removed_fields(&removed_snapshot);

    assert!(workspace.fields().next().is_none());
    assert_eq!(
        workspace.plot_panes().next().unwrap().ghosts[0]
            .source
            .as_deref(),
        Some("dataflow:g")
    );

    identity.relabel_source(new_source, "dataflow:g").unwrap();
    let relabelled_snapshot = StoreSnapshot::from_registry(&identity, [], 2).unwrap();
    assert_eq!(workspace.resolve_ghosts(&relabelled_snapshot), 1);

    let pane = workspace.plot_panes().next().unwrap();
    assert!(pane.ghosts.is_empty());
    assert_eq!(pane.traces.len(), 1);
    assert_eq!(pane.traces[0].field, new_field);
    assert_eq!(pane.traces[0].color, [0.4, 0.3, 0.2, 0.1]);
    assert_eq!(pane.traces[0].width_px, 4.0);
    assert_eq!(pane.traces[0].mode, TraceMode::Scatter);
}

#[test]
fn scene_pane_toggles_a_single_instance_on_and_off() {
    fn scene_count(w: &Workspace) -> usize {
        w.tree
            .tiles
            .tiles()
            .filter(|t| matches!(t, egui_tiles::Tile::Pane(Pane::Scene3D(_))))
            .count()
    }

    let mut workspace = Workspace::new();
    assert!(workspace.scene_pane_id().is_none());

    workspace.toggle_scene_pane();
    let id = workspace.scene_pane_id().expect("scene pane should exist");
    assert_eq!(scene_count(&workspace), 1);
    assert_eq!(workspace.plot_panes().count(), 1);

    workspace.toggle_scene_pane();
    assert!(workspace.scene_pane_id().is_none());
    assert_eq!(workspace.plot_panes().count(), 1);

    // A fresh show reuses the single-instance path (never two) with a new id.
    workspace.toggle_scene_pane();
    assert_eq!(scene_count(&workspace), 1);
    assert_ne!(workspace.scene_pane_id(), Some(id));
}

#[test]
fn closing_the_focused_plot_reassigns_focus_to_the_surviving_plot() {
    let mut workspace = Workspace::new();
    let closing = workspace.tree.root().unwrap();
    workspace.split_plot(closing, SplitDirection::Horizontal);
    let surviving = workspace
        .tree
        .tiles
        .iter()
        .find_map(|(id, tile)| {
            (*id != closing && matches!(tile, egui_tiles::Tile::Pane(Pane::Plot(_)))).then_some(*id)
        })
        .expect("split should create a surviving plot");
    workspace.focused = Some(closing);

    workspace.close_plot(closing);

    assert_eq!(workspace.focused, Some(surviving));
}

#[test]
fn focus_repair_chooses_the_lowest_surviving_plot_id() {
    let mut workspace = Workspace::new();
    let closing = workspace.tree.root().unwrap();
    workspace.split_plot(closing, SplitDirection::Horizontal);
    workspace.split_plot(closing, SplitDirection::Horizontal);
    let expected = workspace
        .tree
        .tiles
        .iter()
        .filter_map(|(id, tile)| {
            (*id != closing && matches!(tile, egui_tiles::Tile::Pane(Pane::Plot(_)))).then_some(*id)
        })
        .min_by_key(|id| id.0)
        .expect("two plots should survive");
    workspace.focused = Some(closing);
    workspace.tree.remove_recursively(closing);
    assert_eq!(workspace.deterministic_plot_fallback(), Some(expected));

    workspace.repair_focus();

    assert_eq!(workspace.focused, Some(expected));
}

#[test]
fn closing_the_focused_scene_reassigns_focus_to_the_surviving_plot() {
    let mut workspace = Workspace::new();
    let plot = workspace.tree.root().unwrap();
    workspace.toggle_scene_pane();
    let scene = workspace.scene_pane_id().expect("scene should be open");
    assert_eq!(workspace.focused, Some(scene));

    workspace.toggle_scene_pane();

    assert_eq!(workspace.focused, Some(plot));
}

#[test]
fn inspector_fallback_accepts_only_an_existing_focused_plot() {
    let mut workspace = Workspace::new();
    let plot = workspace.tree.root().unwrap();
    workspace.focused = Some(plot);
    assert_eq!(workspace.focused_plot_id(), Some(plot));

    workspace.toggle_scene_pane();
    assert!(workspace.focused_plot_id().is_none());

    workspace.focused = Some(egui_tiles::TileId::from_u64(u64::MAX));
    assert!(workspace.focused_plot_id().is_none());
}

#[test]
fn scene_splits_at_root_not_inside_the_focused_pane() {
    let mut workspace = Workspace::new();
    let pane1 = workspace.tree.root().unwrap();
    workspace.split_plot(pane1, SplitDirection::Vertical);
    let inner = workspace.tree.root().unwrap();

    // Focus the nested plot: the buggy path split here instead of globally.
    workspace.focused = Some(pane1);
    workspace.toggle_scene_pane();

    let scene = workspace.scene_pane_id().expect("scene pane should exist");
    let root = workspace.tree.root().unwrap();
    assert_eq!(
        workspace.tree.tiles.parent_of(scene),
        Some(root),
        "scene must sit directly under the root, beside the whole layout",
    );
    let Some(egui_tiles::Tile::Container(root_container)) = workspace.tree.tiles.get(root) else {
        panic!("root should be a container wrapping the layout and the scene");
    };
    assert_eq!(root_container.num_children(), 2);
    // The previous layout stays intact as a single sibling of the scene.
    assert_eq!(workspace.tree.tiles.parent_of(pane1), Some(inner));
}

#[test]
fn first_visible_vehicle_skips_missing_poses() {
    let poses = [
        None,
        Some(vehicle::Pose {
            pos: glam::Vec3::X,
            rot: glam::Mat3::IDENTITY,
        }),
        Some(vehicle::Pose {
            pos: glam::Vec3::Y,
            rot: glam::Mat3::IDENTITY,
        }),
    ];

    assert_eq!(first_visible_vehicle(&poses), Some(1));
    assert_eq!(first_visible_vehicle(&[None, None]), None);
}

#[test]
fn scene_map_overlay_only_reports_actionable_states() {
    assert_eq!(
        scene_map_overlay(false, None, None, false).as_deref(),
        Some("Map unavailable: no georeference")
    );
    assert_eq!(
        scene_map_overlay(true, None, Some(TileFailureClass::Cache), true).as_deref(),
        Some("Map cache error")
    );
    assert_eq!(
        scene_map_overlay(true, None, Some(TileFailureClass::NetworkTransient), true).as_deref(),
        Some("Map tiles offline - showing cached imagery")
    );
    assert_eq!(scene_map_overlay(true, None, None, true), None);
    assert_eq!(
        scene_map_overlay(true, Some("permission denied"), None, false).as_deref(),
        Some("Map cache error")
    );
    assert_eq!(
        scene_map_overlay(true, None, Some(TileFailureClass::NetworkTransient), false),
        None
    );
}

#[test]
fn scene_map_tracking_switch_preserves_frame_and_generation() {
    let mut pane = Scene3dPane::default();
    let references = [Some([0.5, 0.2, 100.0]), Some([0.6, 0.3, 200.0])];
    pane.scene_frame.update(&references);
    let anchor = pane.scene_frame.reference.unwrap();
    let selection = Some((MapProviderId::BingSatellite, anchor.map(f64::to_bits)));
    let generation = pane.update_map_selection(selection);
    let transform = pane.scene_frame.transform(references[1]);
    for tracked in [Some(0), Some(1), Some(0)] {
        pane.tracked_vehicle = tracked;
        pane.scene_frame.update(&references);
        assert_eq!(pane.scene_frame.reference, Some(anchor));
        assert_eq!(pane.scene_frame.transform(references[1]), transform);
        assert_eq!(pane.update_map_selection(selection), generation);
    }
}

#[test]
fn scene_map_selection_change_clears_current_tiles() {
    let tile = |zoom, x| crate::map::provider::TileId { zoom, x, y: 4 };
    let selection = Some((MapProviderId::BingSatellite, [0; 3]));
    let mut pane = Scene3dPane::default();
    let generation = pane.update_map_selection(selection);
    pane.update_visible_map_tiles(vec![tile(8, 1)]);
    pane.update_visible_map_tiles(vec![tile(9, 2)]);

    assert_eq!(pane.update_map_selection(selection), generation);
    assert_eq!(pane.map_tiles, vec![(tile(9, 2), 0)]);

    assert!(pane.update_map_selection(Some((MapProviderId::BingSatellite, [1; 3]))) > generation);
    assert!(pane.map_tiles.is_empty());
}

#[test]
fn visible_map_tiles_are_stored_in_priority_order() {
    let tile = |x| crate::map::provider::TileId { zoom: 8, x, y: 4 };
    let mut pane = Scene3dPane::default();
    pane.update_visible_map_tiles(vec![tile(3), tile(1), tile(2)]);
    assert_eq!(
        pane.map_tiles,
        vec![(tile(3), 0), (tile(1), 1), (tile(2), 2)]
    );
}

#[test]
fn scene_map_none_provider_or_reference_produces_no_selection() {
    let mut pane = Scene3dPane::default();
    pane.update_visible_map_tiles(vec![crate::map::provider::TileId {
        zoom: 8,
        x: 1,
        y: 1,
    }]);
    assert_eq!(pane.update_map_selection(None), 0);
    assert!(pane.map_selection.is_none());
    assert!(pane.map_tiles.is_empty());
}

#[test]
fn ghost_trace_resolves_when_matching_field_loads() {
    let mut workspace = Workspace::new();
    let root = workspace.tree.root().unwrap();
    let Some(egui_tiles::Tile::Pane(Pane::Plot(pane))) = workspace.tree.tiles.get_mut(root) else {
        panic!("root should be a plot");
    };
    pane.add_ghost(crate::plotting::plot::GhostTrace {
        source: None,
        topic: "ATT".into(),
        field: "Roll".into(),
        color: [1.0, 0.0, 0.0, 1.0],
        width_px: 2.0,
        mode: TraceMode::Step,
        visible: false,
        text_filter: None,
        text_offsets: Vec::new(),
    });

    let mut ids = delog_core::identity::IdentityRegistry::new();
    let source = ids.add_source("flight");
    let topic = ids.add_topic(source, "ATT").unwrap();
    let field = ids.add_field(topic, "Roll").unwrap();
    let snapshot = StoreSnapshot::from_registry(&ids, [], 0).unwrap();

    assert_eq!(workspace.resolve_ghosts(&snapshot), 1);
    let pane = match workspace.tree.tiles.get(root).unwrap() {
        egui_tiles::Tile::Pane(Pane::Plot(pane)) => pane,
        _ => panic!("root should remain a plot"),
    };
    assert!(pane.ghosts.is_empty());
    assert_eq!(pane.traces.len(), 1);
    assert_eq!(pane.traces[0].field, field);
    assert_eq!(pane.traces[0].mode, TraceMode::Step);
    assert!(!pane.traces[0].visible);
}

#[test]
fn ghost_trace_stays_missing_when_field_is_ambiguous() {
    let mut workspace = Workspace::new();
    let root = workspace.tree.root().unwrap();
    let Some(egui_tiles::Tile::Pane(Pane::Plot(pane))) = workspace.tree.tiles.get_mut(root) else {
        panic!("root should be a plot");
    };
    pane.add_ghost(crate::plotting::plot::GhostTrace {
        source: None,
        topic: "ATT".into(),
        field: "Roll".into(),
        color: [0.0, 1.0, 0.0, 1.0],
        width_px: 1.0,
        mode: TraceMode::Line,
        visible: true,
        text_filter: None,
        text_offsets: Vec::new(),
    });

    let mut ids = delog_core::identity::IdentityRegistry::new();
    for source_name in ["left", "right"] {
        let source = ids.add_source(source_name);
        let topic = ids.add_topic(source, "ATT").unwrap();
        ids.add_field(topic, "Roll").unwrap();
    }
    let snapshot = StoreSnapshot::from_registry(&ids, [], 0).unwrap();

    assert_eq!(workspace.resolve_ghosts(&snapshot), 0);
    let pane = match workspace.tree.tiles.get(root).unwrap() {
        egui_tiles::Tile::Pane(Pane::Plot(pane)) => pane,
        _ => panic!("root should remain a plot"),
    };
    assert!(pane.traces.is_empty());
    assert_eq!(pane.ghosts.len(), 1);
    assert_eq!(pane.ghosts[0].topic, "ATT");
    assert_eq!(pane.ghosts[0].field, "Roll");
}

#[test]
fn split_root_adds_a_second_plot_pane_under_linear_root() {
    let mut workspace = Workspace::new();
    let root = workspace.tree.root().unwrap();

    workspace.split_plot(root, SplitDirection::Horizontal);

    assert_eq!(workspace.plot_panes().count(), 2);
    let root = workspace.tree.root().unwrap();
    let Some(egui_tiles::Tile::Container(container)) = workspace.tree.tiles.get(root) else {
        panic!("root should be a container after split");
    };
    assert_eq!(container.kind(), egui_tiles::ContainerKind::Horizontal);
    assert_eq!(container.num_children(), 2);
}

#[test]
fn split_child_with_new_direction_wraps_the_pane() {
    let mut workspace = Workspace::new();
    let root = workspace.tree.root().unwrap();
    workspace.split_plot(root, SplitDirection::Horizontal);
    let first_pane = workspace
        .tree
        .tiles
        .iter()
        .find_map(|(id, tile)| matches!(tile, egui_tiles::Tile::Pane(_)).then_some(*id))
        .unwrap();

    workspace.split_plot(first_pane, SplitDirection::Vertical);

    assert_eq!(workspace.plot_panes().count(), 3);
    assert!(workspace.tree.tiles.tiles().any(|tile| matches!(
        tile,
        egui_tiles::Tile::Container(container)
            if container.kind() == egui_tiles::ContainerKind::Vertical
                && container.num_children() == 2
    )));
}

#[test]
fn cross_direction_split_keeps_the_wrapped_pane_in_its_slot() {
    // Root vertical: pane 1 on top, pane 2 on the bottom.
    let mut workspace = Workspace::new();
    let pane1 = workspace.tree.root().unwrap();
    workspace.split_plot(pane1, SplitDirection::Vertical);

    let root = workspace.tree.root().unwrap();
    let top_children = match workspace.tree.tiles.get(root) {
        Some(egui_tiles::Tile::Container(c)) => c.children_vec(),
        _ => panic!("root should be a vertical container"),
    };
    assert_eq!(top_children[0], pane1, "pane 1 starts on top");

    // Split the TOP pane horizontally: the new horizontal wrapper must
    // stay in the top slot, not get appended to the bottom.
    workspace.split_plot(pane1, SplitDirection::Horizontal);

    let children = match workspace.tree.tiles.get(root) {
        Some(egui_tiles::Tile::Container(c)) => c.children_vec(),
        _ => panic!("root should still be a vertical container"),
    };
    assert_eq!(children.len(), 2);
    let Some(egui_tiles::Tile::Container(wrapper)) = workspace.tree.tiles.get(children[0]) else {
        panic!("the top slot should hold the new horizontal wrapper");
    };
    assert_eq!(wrapper.kind(), egui_tiles::ContainerKind::Horizontal);
    assert!(wrapper.has_child(pane1), "pane 1 stays inside its wrapper");
    assert_eq!(children[1], top_children[1], "pane 2 stays on the bottom");
}

#[test]
fn edge_drop_splits_root_and_adds_all_dropped_traces_to_new_pane() {
    let mut workspace = Workspace::new();
    let root = workspace.tree.root().unwrap();

    let added = workspace.split_plot_with_traces(root, DropEdge::Left, &[FieldId(7), FieldId(9)]);
    assert_eq!(added, vec![FieldId(7), FieldId(9)]);

    let root = workspace.tree.root().unwrap();
    let Some(egui_tiles::Tile::Container(container)) = workspace.tree.tiles.get(root) else {
        panic!("root should be a container after edge split");
    };
    assert_eq!(container.kind(), egui_tiles::ContainerKind::Horizontal);
    let children = container.children_vec();
    let new_pane = children[0];
    let Some(egui_tiles::Tile::Pane(Pane::Plot(pane))) = workspace.tree.tiles.get(new_pane) else {
        panic!("left child should be the new plot pane");
    };
    assert_eq!(
        pane.fields().collect::<Vec<_>>(),
        vec![FieldId(7), FieldId(9)]
    );

    let before = workspace.plot_panes().count();
    assert!(
        workspace
            .split_plot_with_traces(new_pane, DropEdge::Right, &[])
            .is_empty()
    );
    assert_eq!(workspace.plot_panes().count(), before);
}

#[test]
fn set_all_plot_legends_updates_existing_and_future_plots() {
    let mut workspace = Workspace::new();
    let root = workspace.tree.root().unwrap();
    workspace.split_plot(root, SplitDirection::Horizontal);

    workspace.set_all_plot_legends(false);
    let root = workspace.tree.root().unwrap();
    workspace.split_plot(root, SplitDirection::Vertical);
    assert!(workspace.plot_panes().all(|pane| !pane.show_legend));

    workspace.set_all_plot_legends(true);
    let root = workspace.tree.root().unwrap();
    workspace.split_plot(root, SplitDirection::Vertical);
    assert!(workspace.plot_panes().all(|pane| pane.show_legend));
}

#[test]
fn all_plot_legends_visible_requires_every_plot() {
    let mut workspace = Workspace::new();
    let root = workspace.tree.root().unwrap();
    workspace.split_plot(root, SplitDirection::Horizontal);
    assert!(workspace.all_plot_legends_visible());

    workspace.plot_panes_mut().next().unwrap().show_legend = false;

    assert!(!workspace.all_plot_legends_visible());
}

#[test]
fn equalize_plot_heights_resets_vertical_split_shares() {
    let mut workspace = Workspace::new();
    let root = workspace.tree.root().unwrap();
    workspace.split_plot(root, SplitDirection::Vertical);
    let root = workspace.tree.root().unwrap();
    let Some(egui_tiles::Tile::Container(egui_tiles::Container::Linear(linear))) =
        workspace.tree.tiles.get_mut(root)
    else {
        panic!("root should be a linear split");
    };
    assert_eq!(linear.dir, egui_tiles::LinearDir::Vertical);
    let children = linear.children.clone();
    linear.shares.set_share(children[0], 4.0);
    linear.shares.set_share(children[1], 1.0);

    workspace.equalize_plot_heights();

    let Some(egui_tiles::Tile::Container(egui_tiles::Container::Linear(linear))) =
        workspace.tree.tiles.get(root)
    else {
        panic!("root should remain a linear split");
    };
    assert_eq!(linear.shares[children[0]], 1.0);
    assert_eq!(linear.shares[children[1]], 1.0);
}

#[test]
fn equalize_plot_heights_resets_horizontal_split_shares() {
    let mut workspace = Workspace::new();
    let root = workspace.tree.root().unwrap();
    workspace.split_plot(root, SplitDirection::Horizontal);
    let root = workspace.tree.root().unwrap();
    let Some(egui_tiles::Tile::Container(egui_tiles::Container::Linear(linear))) =
        workspace.tree.tiles.get_mut(root)
    else {
        panic!("root should be a linear split");
    };
    assert_eq!(linear.dir, egui_tiles::LinearDir::Horizontal);
    let children = linear.children.clone();
    linear.shares.set_share(children[0], 1.0);
    linear.shares.set_share(children[1], 6.0);

    workspace.equalize_plot_heights();

    let Some(egui_tiles::Tile::Container(egui_tiles::Container::Linear(linear))) =
        workspace.tree.tiles.get(root)
    else {
        panic!("root should remain a linear split");
    };
    assert_eq!(linear.shares[children[0]], 1.0);
    assert_eq!(linear.shares[children[1]], 1.0);
}

#[test]
fn equalize_plot_heights_resets_grid_row_shares() {
    let mut tiles = egui_tiles::Tiles::default();
    let panes = (0..4)
        .map(|_| tiles.insert_pane(Pane::Plot(PlotPane::default())))
        .collect::<Vec<_>>();
    let root = tiles.insert_container(egui_tiles::Container::new(
        egui_tiles::ContainerKind::Grid,
        panes,
    ));
    let mut workspace = Workspace {
        tree: egui_tiles::Tree::new("plot_workspace", root, tiles),
        focused: None,
        shared_y_gutter: 0.0,
        default_show_legend: true,
    };
    let Some(egui_tiles::Tile::Container(egui_tiles::Container::Grid(grid))) =
        workspace.tree.tiles.get_mut(root)
    else {
        panic!("root should be a grid");
    };
    grid.row_shares = vec![3.0, 1.0];

    workspace.equalize_plot_heights();

    let Some(egui_tiles::Tile::Container(egui_tiles::Container::Grid(grid))) =
        workspace.tree.tiles.get(root)
    else {
        panic!("root should remain a grid");
    };
    assert_eq!(grid.row_shares, vec![1.0, 1.0]);
}

#[test]
fn equalize_plot_heights_resets_grid_column_shares() {
    let mut tiles = egui_tiles::Tiles::default();
    let panes = (0..4)
        .map(|_| tiles.insert_pane(Pane::Plot(PlotPane::default())))
        .collect::<Vec<_>>();
    let root = tiles.insert_container(egui_tiles::Container::new(
        egui_tiles::ContainerKind::Grid,
        panes,
    ));
    let mut workspace = Workspace {
        tree: egui_tiles::Tree::new("plot_workspace", root, tiles),
        focused: None,
        shared_y_gutter: 0.0,
        default_show_legend: true,
    };
    let Some(egui_tiles::Tile::Container(egui_tiles::Container::Grid(grid))) =
        workspace.tree.tiles.get_mut(root)
    else {
        panic!("root should be a grid");
    };
    grid.col_shares = vec![1.0, 4.0];

    workspace.equalize_plot_heights();

    let Some(egui_tiles::Tile::Container(egui_tiles::Container::Grid(grid))) =
        workspace.tree.tiles.get(root)
    else {
        panic!("root should remain a grid");
    };
    assert_eq!(grid.col_shares, vec![1.0, 1.0]);
}

#[test]
fn equalize_plot_heights_descends_into_multiple_columns() {
    let mut tiles = egui_tiles::Tiles::default();
    let left_a = tiles.insert_pane(Pane::Plot(PlotPane::default()));
    let left_b = tiles.insert_pane(Pane::Plot(PlotPane::default()));
    let right_a = tiles.insert_pane(Pane::Plot(PlotPane::default()));
    let right_b = tiles.insert_pane(Pane::Plot(PlotPane::default()));
    let left = tiles.insert_container(egui_tiles::Container::new(
        egui_tiles::ContainerKind::Vertical,
        vec![left_a, left_b],
    ));
    let right = tiles.insert_container(egui_tiles::Container::new(
        egui_tiles::ContainerKind::Vertical,
        vec![right_a, right_b],
    ));
    let root = tiles.insert_container(egui_tiles::Container::new(
        egui_tiles::ContainerKind::Horizontal,
        vec![left, right],
    ));
    let mut workspace = Workspace {
        tree: egui_tiles::Tree::new("plot_workspace", root, tiles),
        focused: None,
        shared_y_gutter: 0.0,
        default_show_legend: true,
    };
    for (id, first, second) in [(left, left_a, left_b), (right, right_a, right_b)] {
        let Some(egui_tiles::Tile::Container(egui_tiles::Container::Linear(linear))) =
            workspace.tree.tiles.get_mut(id)
        else {
            panic!("column should be a linear split");
        };
        linear.shares.set_share(first, 2.0);
        linear.shares.set_share(second, 5.0);
    }

    workspace.equalize_plot_heights();

    for (id, first, second) in [(left, left_a, left_b), (right, right_a, right_b)] {
        let Some(egui_tiles::Tile::Container(egui_tiles::Container::Linear(linear))) =
            workspace.tree.tiles.get(id)
        else {
            panic!("column should remain a linear split");
        };
        assert_eq!(linear.shares[first], 1.0);
        assert_eq!(linear.shares[second], 1.0);
    }
}

#[test]
fn drop_edge_prefers_the_nearest_edge_inside_the_threshold() {
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(200.0, 100.0));
    assert_eq!(
        DropEdge::from_pos(rect, egui::pos2(3.0, 50.0)),
        Some(DropEdge::Left)
    );
    assert_eq!(
        DropEdge::from_pos(rect, egui::pos2(197.0, 50.0)),
        Some(DropEdge::Right)
    );
    assert_eq!(DropEdge::from_pos(rect, rect.center()), None);
}

#[test]
fn close_plot_removes_its_fields_and_keeps_a_workspace_alive() {
    let mut workspace = Workspace::new();
    let root = workspace.tree.root().unwrap();
    let Some(egui_tiles::Tile::Pane(Pane::Plot(pane))) = workspace.tree.tiles.get_mut(root) else {
        panic!("root should start as a pane");
    };
    pane.add_trace(FieldId(42));

    let removed = workspace.close_plot(root);

    assert_eq!(removed, vec![FieldId(42)]);
    assert_eq!(workspace.plot_panes().count(), 1);
    assert!(workspace.fields().next().is_none());
}

fn plot_tile_ids(ws: &Workspace) -> Vec<egui_tiles::TileId> {
    ws.tree
        .tiles
        .iter()
        .filter_map(|(id, tile)| match tile {
            egui_tiles::Tile::Pane(Pane::Plot(_)) => Some(*id),
            _ => None,
        })
        .collect()
}

fn seed_trace(ws: &mut Workspace, tile: egui_tiles::TileId, trace: TraceRef) {
    if let Some(egui_tiles::Tile::Pane(Pane::Plot(p))) = ws.tree.tiles.get_mut(tile) {
        p.add_trace_ref(trace);
    } else {
        panic!("tile is not a plot pane");
    }
}

fn trace_of(ws: &Workspace, tile: egui_tiles::TileId, field: FieldId) -> Option<TraceRef> {
    match ws.tree.tiles.get(tile) {
        Some(egui_tiles::Tile::Pane(Pane::Plot(p))) => {
            p.traces.iter().find(|t| t.field == field).cloned()
        }
        _ => None,
    }
}

#[test]
fn inspector_flattens_visible_trace_instances_in_layout_order() {
    let mut identity = delog_core::identity::IdentityRegistry::new();
    let source = identity.add_source("flight");
    let topic = identity.add_topic(source, "ATT").unwrap();
    let roll = identity.add_field(topic, "Roll").unwrap();
    let pitch = identity.add_field(topic, "Pitch").unwrap();
    let snapshot = delog_core::snapshot::StoreSnapshot::from_registry(&identity, [], 0).unwrap();
    let mut workspace = Workspace::new();
    let first = workspace.tree.root().unwrap();
    seed_trace(
        &mut workspace,
        first,
        TraceRef {
            field: roll,
            color: [1.0, 0.0, 0.0, 1.0],
            width_px: 1.5,
            mode: TraceMode::Line,
            visible: true,
            label_override: Some("Bank".to_owned()),
            #[cfg(feature = "scripting")]
            owner: None,
        },
    );
    seed_trace(
        &mut workspace,
        first,
        TraceRef {
            field: pitch,
            color: [0.0, 1.0, 0.0, 1.0],
            width_px: 1.5,
            mode: TraceMode::Line,
            visible: false,
            label_override: None,
            #[cfg(feature = "scripting")]
            owner: None,
        },
    );
    workspace.split_plot(first, SplitDirection::Horizontal);
    let second = plot_tile_ids(&workspace)
        .into_iter()
        .find(|tile| *tile != first)
        .unwrap();
    seed_trace(
        &mut workspace,
        second,
        TraceRef {
            field: roll,
            color: [0.0, 0.0, 1.0, 1.0],
            width_px: 1.5,
            mode: TraceMode::Line,
            visible: true,
            label_override: None,
            #[cfg(feature = "scripting")]
            owner: None,
        },
    );

    let traces = workspace.inspector_traces(&snapshot);

    assert_eq!(traces.len(), 2);
    assert_eq!(traces[0].field, roll);
    assert_eq!(traces[0].label, "Bank");
    assert_eq!(traces[0].color, egui::Color32::RED);
    assert_eq!(traces[1].field, roll);
    assert_eq!(traces[1].label, "ATT.Roll");
    assert_eq!(traces[1].color, egui::Color32::BLUE);
}

#[test]
fn legend_move_edge_recolors_and_removes_emptied_source() {
    let mut ws = Workspace::new();
    let source = ws.tree.root().unwrap();
    seed_trace(
        &mut ws,
        source,
        TraceRef {
            field: FieldId(3),
            color: [0.2, 0.4, 0.6, 1.0],
            width_px: 5.0,
            mode: TraceMode::Step,
            visible: false,
            label_override: Some("renamed".to_string()),
            #[cfg(feature = "scripting")]
            owner: None,
        },
    );
    let trace = trace_of(&ws, source, FieldId(3)).unwrap();

    let returned = ws.apply_legend_move(LegendMove {
        source,
        target: source,
        edge: Some(DropEdge::Right),
        trace,
    });
    assert_eq!(returned, FieldId(3));

    // The emptied source pane is dropped.
    assert!(!plot_tile_ids(&ws).contains(&source));
    let holders: Vec<_> = plot_tile_ids(&ws)
        .into_iter()
        .filter(|id| trace_of(&ws, *id, FieldId(3)).is_some())
        .collect();
    assert_eq!(holders.len(), 1);
    let moved = trace_of(&ws, holders[0], FieldId(3)).unwrap();
    // width/mode/name travel; color is reassigned to the new pane's slot 0.
    assert_eq!(moved.width_px, 5.0);
    assert_eq!(moved.mode, TraceMode::Step);
    assert!(!moved.visible);
    assert_eq!(moved.label_override.as_deref(), Some("renamed"));
    assert_eq!(
        moved.color,
        delog_render::palette::trace_color(0).to_srgb_f32()
    );
}

#[test]
fn legend_move_center_recolors_to_target_palette_slot() {
    let mut ws = Workspace::new();
    let source = ws.tree.root().unwrap();
    seed_trace(
        &mut ws,
        source,
        TraceRef {
            field: FieldId(5),
            color: [0.9, 0.1, 0.1, 1.0],
            width_px: 3.0,
            mode: TraceMode::Step,
            visible: true,
            label_override: Some("keep".to_string()),
            #[cfg(feature = "scripting")]
            owner: None,
        },
    );
    ws.split_plot(source, SplitDirection::Horizontal);
    let target = plot_tile_ids(&ws)
        .into_iter()
        .find(|id| *id != source)
        .unwrap();
    for field in [FieldId(1), FieldId(2)] {
        seed_trace(
            &mut ws,
            target,
            TraceRef {
                field,
                color: [0.0, 0.0, 0.0, 1.0],
                width_px: 1.0,
                mode: TraceMode::Line,
                visible: true,
                label_override: None,
                #[cfg(feature = "scripting")]
                owner: None,
            },
        );
    }
    let trace = trace_of(&ws, source, FieldId(5)).unwrap();

    ws.apply_legend_move(LegendMove {
        source,
        target,
        edge: None,
        trace,
    });

    let moved = trace_of(&ws, target, FieldId(5)).unwrap();
    // Target already held 2 traces, so the moved one takes palette slot 2.
    assert_eq!(
        moved.color,
        delog_render::palette::trace_color(2).to_srgb_f32()
    );
    assert_eq!(moved.width_px, 3.0);
    assert_eq!(moved.mode, TraceMode::Step);
    assert_eq!(moved.label_override.as_deref(), Some("keep"));
}

#[test]
fn legend_move_keeps_source_when_traces_remain() {
    let mut ws = Workspace::new();
    let source = ws.tree.root().unwrap();
    for field in [FieldId(1), FieldId(2)] {
        seed_trace(
            &mut ws,
            source,
            TraceRef {
                field,
                color: [0.1, 0.1, 0.1, 1.0],
                width_px: 1.0,
                mode: TraceMode::Line,
                visible: true,
                label_override: None,
                #[cfg(feature = "scripting")]
                owner: None,
            },
        );
    }
    ws.split_plot(source, SplitDirection::Horizontal);
    let target = plot_tile_ids(&ws)
        .into_iter()
        .find(|id| *id != source)
        .unwrap();
    let trace = trace_of(&ws, source, FieldId(1)).unwrap();

    ws.apply_legend_move(LegendMove {
        source,
        target,
        edge: None,
        trace,
    });

    // Source still holds its other trace and stays alive.
    assert!(plot_tile_ids(&ws).contains(&source));
    assert!(trace_of(&ws, source, FieldId(1)).is_none());
    assert!(trace_of(&ws, source, FieldId(2)).is_some());
    assert!(trace_of(&ws, target, FieldId(1)).is_some());
}

#[test]
fn legend_move_center_into_pane_with_same_field_dedups_and_keeps_target() {
    let mut ws = Workspace::new();
    let source = ws.tree.root().unwrap();
    seed_trace(
        &mut ws,
        source,
        TraceRef {
            field: FieldId(1),
            color: [1.0, 0.0, 0.0, 1.0],
            width_px: 2.0,
            mode: TraceMode::Line,
            visible: true,
            label_override: Some("A".to_string()),
            #[cfg(feature = "scripting")]
            owner: None,
        },
    );
    ws.split_plot(source, SplitDirection::Horizontal);
    let target = plot_tile_ids(&ws)
        .into_iter()
        .find(|id| *id != source)
        .unwrap();
    seed_trace(
        &mut ws,
        target,
        TraceRef {
            field: FieldId(1),
            color: [0.0, 1.0, 0.0, 1.0],
            width_px: 8.0,
            mode: TraceMode::Scatter,
            visible: true,
            label_override: Some("B".to_string()),
            #[cfg(feature = "scripting")]
            owner: None,
        },
    );
    let moved = trace_of(&ws, source, FieldId(1)).unwrap();

    ws.apply_legend_move(LegendMove {
        source,
        target,
        edge: None,
        trace: moved,
    });

    assert!(trace_of(&ws, source, FieldId(1)).is_none());
    let kept = trace_of(&ws, target, FieldId(1)).unwrap();
    assert_eq!(kept.label_override.as_deref(), Some("B"));
    assert_eq!(kept.width_px, 8.0);
}

#[test]
fn opening_an_annotation_editor_closes_the_others() {
    use crate::plotting::annotations::{DataPos, Kind};

    let mut workspace = Workspace::new();
    let first = workspace.tree.root().unwrap();
    workspace.split_plot(first, SplitDirection::Horizontal);
    let second = workspace
        .tree
        .tiles
        .iter()
        .filter(|(id, tile)| **id != first && matches!(tile, egui_tiles::Tile::Pane(Pane::Plot(_))))
        .map(|(id, _)| *id)
        .next()
        .expect("the split should have produced a second plot");

    let open_editor = |workspace: &mut Workspace, tile| {
        let Some(egui_tiles::Tile::Pane(Pane::Plot(pane))) = workspace.tree.tiles.get_mut(tile)
        else {
            panic!("expected a plot pane");
        };
        let id = pane
            .annotations
            .add(Kind::Rect, DataPos { t_us: 0, y: 0.0 }, 1_000_000, 10.0);
        pane.annotations.editing = Some(id);
    };
    open_editor(&mut workspace, first);
    open_editor(&mut workspace, second);

    let editing = |workspace: &Workspace, tile| {
        let Some(egui_tiles::Tile::Pane(Pane::Plot(pane))) = workspace.tree.tiles.get(tile) else {
            panic!("expected a plot pane");
        };
        pane.annotations.editing
    };

    workspace.focused = Some(second);
    workspace.enforce_single_annotation_editor();

    assert_eq!(editing(&workspace, first), None);
    assert!(editing(&workspace, second).is_some());
}

#[test]
fn a_single_open_annotation_editor_is_left_alone() {
    use crate::plotting::annotations::{DataPos, Kind};

    let mut workspace = Workspace::new();
    let first = workspace.tree.root().unwrap();
    let Some(egui_tiles::Tile::Pane(Pane::Plot(pane))) = workspace.tree.tiles.get_mut(first) else {
        panic!("expected a plot pane");
    };
    let id = pane
        .annotations
        .add(Kind::Rect, DataPos { t_us: 0, y: 0.0 }, 1_000_000, 10.0);
    pane.annotations.editing = Some(id);

    workspace.focused = None;
    workspace.enforce_single_annotation_editor();

    let Some(egui_tiles::Tile::Pane(Pane::Plot(pane))) = workspace.tree.tiles.get(first) else {
        panic!("expected a plot pane");
    };
    assert_eq!(pane.annotations.editing, Some(id));
}

#[test]
fn opening_annotation_editors_without_a_focused_pane_keeps_the_lowest_tile_id() {
    use crate::plotting::annotations::{DataPos, Kind};

    let mut workspace = Workspace::new();
    let first = workspace.tree.root().unwrap();
    workspace.split_plot(first, SplitDirection::Horizontal);
    workspace.split_plot(first, SplitDirection::Horizontal);
    let plots: Vec<egui_tiles::TileId> = workspace
        .tree
        .tiles
        .iter()
        .filter_map(|(id, tile)| {
            matches!(tile, egui_tiles::Tile::Pane(Pane::Plot(_))).then_some(*id)
        })
        .collect();
    assert_eq!(
        plots.len(),
        3,
        "two splits from one root should produce three plots"
    );
    let expected = *plots.iter().min_by_key(|id| id.0).unwrap();

    let open_editor = |workspace: &mut Workspace, tile| {
        let Some(egui_tiles::Tile::Pane(Pane::Plot(pane))) = workspace.tree.tiles.get_mut(tile)
        else {
            panic!("expected a plot pane");
        };
        let id = pane
            .annotations
            .add(Kind::Rect, DataPos { t_us: 0, y: 0.0 }, 1_000_000, 10.0);
        pane.annotations.editing = Some(id);
    };
    for &tile in &plots {
        open_editor(&mut workspace, tile);
    }

    let editing = |workspace: &Workspace, tile| {
        let Some(egui_tiles::Tile::Pane(Pane::Plot(pane))) = workspace.tree.tiles.get(tile) else {
            panic!("expected a plot pane");
        };
        pane.annotations.editing
    };

    workspace.focused = None;
    workspace.enforce_single_annotation_editor();

    for &tile in &plots {
        if tile == expected {
            assert!(
                editing(&workspace, tile).is_some(),
                "the lowest tile id should keep its editor open"
            );
        } else {
            assert_eq!(
                editing(&workspace, tile),
                None,
                "non-minimal tiles should have their editor closed"
            );
        }
    }
}

fn three_plot_workspace() -> (Workspace, Vec<egui_tiles::TileId>) {
    let mut workspace = Workspace::new();
    let first = workspace.tree.root().unwrap();
    workspace.split_plot(first, SplitDirection::Horizontal);
    workspace.split_plot(first, SplitDirection::Vertical);
    let mut plots: Vec<egui_tiles::TileId> = workspace
        .tree
        .tiles
        .iter()
        .filter(|(_, tile)| matches!(tile, egui_tiles::Tile::Pane(Pane::Plot(_))))
        .map(|(id, _)| *id)
        .collect();
    plots.sort_by_key(|id| id.0);
    assert_eq!(plots.len(), 3);
    (workspace, plots)
}

fn seed_annotation(
    workspace: &mut Workspace,
    tile: egui_tiles::TileId,
    kind: crate::plotting::annotations::Kind,
) -> u64 {
    use crate::plotting::annotations::DataPos;
    let Some(egui_tiles::Tile::Pane(Pane::Plot(pane))) = workspace.tree.tiles.get_mut(tile) else {
        panic!("expected a plot pane");
    };
    pane.annotations
        .add(kind, DataPos { t_us: 0, y: 0.0 }, 1_000_000, 10.0)
}

fn annotation_count(workspace: &Workspace, tile: egui_tiles::TileId) -> usize {
    let Some(egui_tiles::Tile::Pane(Pane::Plot(pane))) = workspace.tree.tiles.get(tile) else {
        panic!("expected a plot pane");
    };
    pane.annotations.items().len()
}

#[test]
fn annotation_rows_are_labelled_in_tile_id_order() {
    use crate::plotting::annotations::Kind;

    let (mut workspace, plots) = three_plot_workspace();
    for tile in &plots {
        seed_annotation(&mut workspace, *tile, Kind::Rect);
    }

    let rows = workspace.annotation_rows();
    assert_eq!(rows.len(), 3);
    assert_eq!(
        rows.iter().map(|r| r.pane).collect::<Vec<_>>(),
        plots.iter().map(|id| id.0).collect::<Vec<_>>(),
        "rows must follow tile-id order, not the tile map's hash order"
    );
    assert_eq!(
        rows.iter()
            .map(|r| r.plot_label.as_str())
            .collect::<Vec<_>>(),
        vec!["Plot 1", "Plot 2", "Plot 3"]
    );
}

#[test]
fn annotation_rows_carry_kind_and_repeat_ids_across_plots() {
    use crate::plotting::annotations::Kind;

    let (mut workspace, plots) = three_plot_workspace();
    let first_id = seed_annotation(&mut workspace, plots[0], Kind::HLine);
    let second_id = seed_annotation(&mut workspace, plots[1], Kind::Text);

    let rows = workspace.annotation_rows();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].id, first_id);
    assert_eq!(rows[1].id, second_id);
    assert_eq!(rows[0].id, rows[1].id, "ids are per pane, so they repeat");
    assert_eq!(rows[0].kind, Kind::HLine);
    assert_eq!(rows[1].kind, Kind::Text);
    assert_ne!(rows[0].pane, rows[1].pane);
}

#[test]
fn removing_one_annotation_leaves_the_same_id_in_other_plots() {
    use crate::plotting::annotations::Kind;
    use crate::plotting::annotations::toolbar::ToolbarAction;

    let (mut workspace, plots) = three_plot_workspace();
    let id = seed_annotation(&mut workspace, plots[0], Kind::Rect);
    seed_annotation(&mut workspace, plots[1], Kind::Rect);

    workspace.apply_annotation_action(ToolbarAction::Remove {
        window: 0,
        pane: plots[0].0,
        id,
    });

    assert_eq!(annotation_count(&workspace, plots[0]), 0);
    assert_eq!(
        annotation_count(&workspace, plots[1]),
        1,
        "the same id in another plot must survive"
    );
}

#[test]
fn editing_an_annotation_from_the_list_targets_its_plot_and_closes_other_editors() {
    use crate::plotting::annotations::{Kind, toolbar::ToolbarAction};

    let (mut workspace, plots) = three_plot_workspace();
    for tile in &plots {
        seed_annotation(&mut workspace, *tile, Kind::Rect);
    }
    for tile in [plots[0], plots[1]] {
        workspace.apply_annotation_action(ToolbarAction::Edit {
            window: 0,
            pane: tile.0,
            id: 0,
        });
    }
    workspace.enforce_single_annotation_editor();

    assert_eq!(workspace.focused, Some(plots[1]));
    for tile in &plots {
        let Some(egui_tiles::Tile::Pane(Pane::Plot(pane))) = workspace.tree.tiles.get(*tile) else {
            panic!("expected a plot pane");
        };
        assert_eq!(pane.annotations.editing, (*tile == plots[1]).then_some(0));
        if *tile == plots[1] {
            assert_eq!(pane.annotations.selected, Some(0));
        }
        assert_eq!(pane.annotations.items().len(), 1);
    }
}

#[test]
fn remove_all_clears_every_plot() {
    use crate::plotting::annotations::Kind;
    use crate::plotting::annotations::toolbar::ToolbarAction;

    let (mut workspace, plots) = three_plot_workspace();
    for tile in &plots {
        seed_annotation(&mut workspace, *tile, Kind::Ellipse);
        seed_annotation(&mut workspace, *tile, Kind::Segment);
    }

    workspace.apply_annotation_action(ToolbarAction::RemoveAll);

    for tile in &plots {
        assert_eq!(annotation_count(&workspace, *tile), 0);
    }
    assert!(workspace.annotation_rows().is_empty());
}

fn scene_overlay_probe(with_window: bool) -> (egui::Context, egui::Rect) {
    let scene_rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(600.0, 400.0));
    let vehicles = vec![vehicle::VehicleConfig {
        runtime: vehicle::VehicleRuntime::unassigned(),
        source: delog_core::identity::SourceId(0),
        label: "Vehicle #1".into(),
        show: true,
        show_path: true,
        pos: vehicle::PosMapping::Ned {
            north: delog_core::identity::FieldId(0),
            east: delog_core::identity::FieldId(1),
            down: delog_core::identity::FieldId(2),
            reference: None,
        },
        ori: vehicle::OriMapping::Static,
        model: vehicle::ModelKind::Cone,
        color: egui::Color32::WHITE,
        path_color: egui::Color32::WHITE,
        scale: 1.0,
    }];
    let mut pane = Scene3dPane::default();
    let ctx = egui::Context::default();

    for _ in 0..3 {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 800.0),
            )),
            ..Default::default()
        };
        let _ = ctx.run_ui(input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                ui.allocate_space(ui.available_size());
            });
            if with_window {
                egui::Window::new("Vehicles")
                    .fixed_pos(egui::Pos2::ZERO)
                    .title_bar(false)
                    .resizable(false)
                    .show(ui.ctx(), |ui| {
                        ui.allocate_space(egui::vec2(620.0, 400.0));
                    });
            }
            tracked_vehicle_picker(ui, scene_rect, &mut pane, &vehicles);
            scene_overlay_buttons(ui, scene_rect, TrailMode::default());
        });
    }
    (ctx, scene_rect)
}

const OVERLAY_PROBES: [(f32, f32, &str); 2] = [
    (20.0, 20.0, "the tracked-vehicle picker"),
    (580.0, 20.0, "the scene overlay buttons"),
];

#[test]
fn scene_overlays_sit_under_floating_windows() {
    let (ctx, _) = scene_overlay_probe(true);

    let window_layer = ctx
        .layer_id_at(egui::pos2(300.0, 200.0))
        .expect("the window should own the middle of the scene");
    assert_eq!(window_layer.order, egui::Order::Middle);

    for (x, y, what) in OVERLAY_PROBES {
        let hit = ctx
            .layer_id_at(egui::pos2(x, y))
            .expect("something should be laid out at this corner");
        assert_eq!(
            hit, window_layer,
            "{what} covers a window that overlaps it; scene overlays belong under floating windows"
        );
    }
}

#[test]
fn scene_overlays_still_sit_above_the_scene_itself() {
    let (ctx, _) = scene_overlay_probe(false);

    for (x, y, what) in OVERLAY_PROBES {
        let hit = ctx
            .layer_id_at(egui::pos2(x, y))
            .expect("something should be laid out at this corner");
        assert_ne!(
            hit,
            egui::LayerId::background(),
            "{what} fell behind the scene; with no window over it, it must still be clickable"
        );
    }
}

#[test]
fn the_measuring_marker_follows_ctrl_hover_and_never_a_plain_drag() {
    const WORKSPACE: &str = include_str!("mod.rs");

    assert!(
        !WORKSPACE.contains("marker_drag"),
        "a primary drag over the marker must pan the plot, not grab the marker"
    );

    let scrub = WORKSPACE
        .split("if self.marker_us(pane).is_some()")
        .nth(1)
        .expect("ctrl+hover marker scrubbing should still be wired");
    let scrub = &scrub[..scrub
        .find("set_marker_us")
        .expect("the ctrl+hover branch should move the marker")];
    assert!(scrub.contains("i.modifiers.ctrl"));
    assert!(scrub.contains("response.hover_pos()"));
}

#[test]
fn locking_readouts_pins_them_to_the_playhead_like_playback_does() {
    assert!(!playhead_readout(false, false, false, true));
    assert!(!playhead_readout(false, false, false, false));
    assert!(playhead_readout(true, false, false, true));

    assert!(playhead_readout(false, true, false, true));
    assert!(playhead_readout(false, true, false, false));
}

#[test]
fn locking_readouts_stops_hover_from_opening_its_own() {
    assert!(hover_tooltip_shown(false, false));
    assert!(!hover_tooltip_shown(true, false));
    assert!(!hover_tooltip_shown(false, true));
    assert!(!hover_tooltip_shown(true, true));
}

#[test]
fn alt_scrubbing_still_reads_out_on_the_unhovered_panes_only() {
    assert!(playhead_readout(false, false, true, false));
    assert!(!playhead_readout(false, false, true, true));
}

fn scene_gear_click(button: egui::PointerButton) -> SceneOverlayClicks {
    let scene_rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(600.0, 400.0));
    let ctx = egui::Context::default();
    let mut clicks = SceneOverlayClicks::default();
    let mut frame = |events: Vec<egui::Event>| {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 800.0),
            )),
            events,
            ..Default::default()
        };
        let _ = ctx.run_ui(input, |ui| {
            clicks = scene_overlay_buttons(ui, scene_rect, TrailMode::default());
        });
    };

    for _ in 0..3 {
        frame(Vec::new());
    }

    let layer = ctx
        .layer_id_at(egui::pos2(580.0, 20.0))
        .expect("the overlay buttons should own the scene corner");
    let area = ctx
        .memory(|memory| memory.area_rect(layer.id))
        .expect("the overlay area should have been laid out");
    let gear = area.left_top() + egui::Vec2::splat(area.height() / 2.0);

    frame(vec![
        egui::Event::PointerMoved(gear),
        egui::Event::PointerButton {
            pos: gear,
            button,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        },
    ]);
    frame(vec![egui::Event::PointerButton {
        pos: gear,
        button,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    }]);
    clicks
}

#[test]
fn left_clicking_the_scene_gear_opens_the_vehicle_config() {
    let clicks = scene_gear_click(egui::PointerButton::Primary);
    assert!(clicks.vehicle_config);
    assert!(!clicks.scene_settings);
}

#[test]
fn right_clicking_the_scene_gear_opens_the_3d_view_settings() {
    let clicks = scene_gear_click(egui::PointerButton::Secondary);
    assert!(clicks.scene_settings);
    assert!(!clicks.vehicle_config);
}

#[test]
fn the_scene_gear_tooltip_advertises_both_of_its_clicks() {
    assert!(GEAR_TOOLTIP.contains("Configure vehicles"));
    assert!(GEAR_TOOLTIP.contains("Right-click"));
}

#[test]
fn each_trail_mode_gets_its_own_overlay_icon_and_tooltip() {
    let uri = |icon: egui::ImageSource<'static>| match icon {
        egui::ImageSource::Bytes { uri, .. } => uri.to_string(),
        _ => panic!("bundled icons are embedded bytes"),
    };
    let buttons: Vec<(String, &str)> = [
        TrailMode::ToPlayhead,
        TrailMode::VisibleWindow,
        TrailMode::Full,
    ]
    .into_iter()
    .map(|mode| {
        let (icon, tooltip) = trail_mode_button(mode);
        (uri(icon), tooltip)
    })
    .collect();

    let icons: HashSet<&String> = buttons.iter().map(|(icon, _)| icon).collect();
    let tooltips: HashSet<&str> = buttons.iter().map(|(_, tooltip)| *tooltip).collect();
    assert_eq!(
        icons.len(),
        3,
        "each mode needs its own icon, got {icons:?}"
    );
    assert_eq!(
        tooltips.len(),
        3,
        "each mode needs its own tooltip, got {tooltips:?}"
    );
}

#[test]
fn a_placeholder_workspace_holds_no_panes() {
    let placeholder = Workspace::placeholder();

    assert_eq!(placeholder.fields().count(), 0);
    assert!(placeholder.tree.root().is_none());
}

#[test]
fn an_image_opens_beside_the_plots_and_steps_by_frame_only_while_focused() {
    let (snapshot, topic) = image_pane::tests::image_snapshot(0, &[1000, 2000, 3000]);
    let mut workspace = Workspace::new();
    workspace.open_image(topic, "cam.image", None);
    assert_eq!(workspace.plot_panes().count(), 1);
    assert_eq!(workspace.focused_image(), Some(topic));
    assert_eq!(workspace.step_target(&snapshot, 1000, true), 2000);

    workspace.focused = Some(plot_tile_ids(&workspace)[0]);
    assert_eq!(workspace.focused_image(), None);
    let plain = crate::plotting::timeline::step_target(&snapshot, None, 1000, true);
    assert_eq!(workspace.step_target(&snapshot, 1000, true), plain);
}

#[test]
fn an_image_can_open_at_the_edge_of_a_plot() {
    let (_, topic) = image_pane::tests::image_snapshot(0, &[1000]);
    let mut workspace = Workspace::new();
    let plot = plot_tile_ids(&workspace)[0];
    workspace.open_image(topic, "cam.image", Some((plot, DropEdge::Left)));
    let root = workspace.tree.root().unwrap();
    let Some(egui_tiles::Tile::Container(container)) = workspace.tree.tiles.get(root) else {
        panic!("the root should be a split");
    };
    let children: Vec<_> = container.children().copied().collect();
    assert_eq!(children, [workspace.focused.unwrap(), plot]);
}

#[test]
fn closing_the_last_plot_keeps_an_open_image() {
    let (_, topic) = image_pane::tests::image_snapshot(0, &[1000]);
    let mut workspace = Workspace::new();
    workspace.open_image(topic, "cam.image", None);
    let image = workspace.focused.unwrap();
    workspace.close_plot(plot_tile_ids(&workspace)[0]);
    assert_eq!(workspace.focused_image(), Some(topic));
    workspace.close_plot(image);
    assert_eq!(workspace.plot_panes().count(), 1);
}

fn image_topics(workspace: &Workspace) -> Vec<TopicId> {
    let mut topics: Vec<_> = workspace
        .tree
        .tiles
        .tiles()
        .filter_map(|tile| match tile {
            egui_tiles::Tile::Pane(Pane::Image(pane)) => pane.topic,
            _ => None,
        })
        .collect();
    topics.sort();
    topics
}

fn children(workspace: &Workspace, tile: egui_tiles::TileId) -> Vec<egui_tiles::TileId> {
    match workspace.tree.tiles.get(tile) {
        Some(egui_tiles::Tile::Container(container)) => container.children().copied().collect(),
        _ => panic!("expected a split"),
    }
}

#[test]
fn showing_an_image_twice_focuses_the_pane_already_open() {
    let (left, right) = (TopicId(1), TopicId(2));
    let mut workspace = Workspace::new();
    workspace.show_image(left, "left");
    let first = workspace.focused;
    workspace.show_image(right, "right");
    assert_eq!(image_topics(&workspace), [left, right]);
    workspace.show_image(left, "left");
    assert_eq!(image_topics(&workspace), [left, right]);
    assert_eq!(workspace.focused, first);
}

#[test]
fn an_image_dropped_on_a_plot_splits_it_and_on_an_image_replaces_it() {
    let (left, right) = (TopicId(1), TopicId(2));
    let mut workspace = Workspace::new();
    let plot = plot_tile_ids(&workspace)[0];
    let drop = |tile, edge, topic| TopicDrop { tile, edge, topic };

    workspace.drop_image(drop(plot, None, left), "left");
    let image = workspace.focused.unwrap();
    let root = workspace.tree.root().unwrap();
    assert_eq!(children(&workspace, root), [plot, image]);

    workspace.drop_image(drop(image, None, right), "right");
    assert_eq!(image_topics(&workspace), [right]);
    assert_eq!(workspace.focused, Some(image));

    workspace.drop_image(drop(plot, Some(DropEdge::Left), left), "left");
    let edge = workspace.focused.unwrap();
    assert_eq!(children(&workspace, root), [edge, plot, image]);
}

#[test]
fn a_field_dropped_with_no_plot_open_gets_a_new_plot() {
    let mut workspace = Workspace::new();
    workspace.show_image(TopicId(1), "left");
    workspace.close_plot(plot_tile_ids(&workspace)[0]);
    assert_eq!(workspace.plot_panes().count(), 0);
    assert!(workspace.add_trace_to_first_plot(FieldId(7)));
    assert_eq!(workspace.plot_panes().count(), 1);
    assert_eq!(image_topics(&workspace), [TopicId(1)]);
}

#[test]
fn panes_take_image_topics_and_leave_fields_alone() {
    use crate::plotting::browser::{FieldDrag, TopicDrag};

    fn release(at: egui::Pos2, window: u64, fields: bool) -> (Option<TopicDrop>, bool) {
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
        let mut dropped = None;
        let mut field_dropped = false;
        for pressed in [true, false] {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                events: vec![
                    egui::Event::PointerMoved(at),
                    egui::Event::PointerButton {
                        pos: at,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ],
                ..Default::default()
            };
            let _ = ctx.run_ui(input, |ui| {
                if pressed && fields {
                    let fields = vec![FieldId(1)];
                    egui::DragAndDrop::set_payload(ui.ctx(), FieldDrag { origin: 0, fields });
                } else if pressed {
                    let topic = TopicId(5);
                    egui::DragAndDrop::set_payload(ui.ctx(), TopicDrag { origin: 0, topic });
                }
                let tile = egui_tiles::TileId::from_u64(9);
                let ((), drop) = image_pane::topic_drop_zone(ui, window, tile, |ui| {
                    let (_, drag) = ui.dnd_drop_zone::<FieldDrag, ()>(egui::Frame::new(), |ui| {
                        ui.allocate_rect(ui.max_rect(), egui::Sense::hover());
                    });
                    field_dropped |= drag.is_some();
                });
                dropped = dropped.or(drop);
            });
        }
        (dropped, field_dropped)
    }

    let middle = egui::pos2(400.0, 300.0);
    let drop = |edge| TopicDrop {
        tile: egui_tiles::TileId::from_u64(9),
        edge,
        topic: TopicId(5),
    };
    assert_eq!(release(middle, 0, false).0, Some(drop(None)));
    let left = egui::pos2(12.0, 300.0);
    assert_eq!(release(left, 0, false).0, Some(drop(Some(DropEdge::Left))));
    assert_eq!(release(middle, 3, false).0, None);
    assert_eq!(release(middle, 0, true), (None, true));
}

fn only_image(workspace: &Workspace) -> (Option<TopicId>, Option<String>) {
    let pane = workspace.tree.tiles.tiles().find_map(|tile| match tile {
        egui_tiles::Tile::Pane(Pane::Image(pane)) => Some(pane),
        _ => None,
    });
    let pane = pane.expect("the image pane should still be there");
    (pane.topic, pane.message())
}

#[test]
fn a_waiting_image_connects_when_a_matching_recording_opens() {
    use delog_core::identity::IdentityRegistry;
    use image_pane::tests::{add_recording, snapshot_of};
    let mut identity = IdentityRegistry::new();
    let mut workspace = Workspace::new();
    workspace.open_image(TopicId(50), "cam.image", None);
    workspace.reconnect_images(&snapshot_of(&identity));
    let waiting = (None, Some("Waiting for cam.image".to_owned()));
    assert_eq!(only_image(&workspace), waiting);

    add_recording(&mut identity, "plain", false);
    workspace.reconnect_images(&snapshot_of(&identity));
    assert_eq!(only_image(&workspace), waiting, "not an image topic");

    let (_, topic) = add_recording(&mut identity, "flight", true);
    workspace.reconnect_images(&snapshot_of(&identity));
    assert_eq!(only_image(&workspace).0, Some(topic));
}

#[test]
fn closing_a_recording_leaves_its_image_waiting_until_one_is_opened_again() {
    use delog_core::identity::IdentityRegistry;
    use image_pane::tests::{add_recording, snapshot_of};
    let mut identity = IdentityRegistry::new();
    let (other, _) = add_recording(&mut identity, "other", true);
    let (source, topic) = add_recording(&mut identity, "flight", true);
    let mut workspace = Workspace::new();
    workspace.open_image(topic, "cam.image", None);
    workspace.reconnect_images(&snapshot_of(&identity));
    assert_eq!(only_image(&workspace).0, Some(topic));

    identity.remove_source(source);
    for _ in 0..2 {
        workspace.reconnect_images(&snapshot_of(&identity));
        assert_eq!(
            only_image(&workspace),
            (None, Some("Waiting for cam.image".to_owned())),
            "it must not jump to the other open recording"
        );
    }

    let (_, reopened) = add_recording(&mut identity, "flight", true);
    workspace.reconnect_images(&snapshot_of(&identity));
    assert_eq!(only_image(&workspace).0, Some(reopened));
    identity.remove_source(other);
    workspace.reconnect_images(&snapshot_of(&identity));
    assert_eq!(only_image(&workspace).0, Some(reopened));
}

#[test]
fn closing_the_old_copy_of_a_recording_connects_to_the_one_already_reopened() {
    use delog_core::identity::IdentityRegistry;
    use image_pane::tests::{add_recording, snapshot_of};
    let mut identity = IdentityRegistry::new();
    add_recording(&mut identity, "other.mcap", true);
    let (old, topic) = add_recording(&mut identity, "flight.mcap", true);
    let mut workspace = Workspace::new();
    workspace.open_image(topic, "cam.image", None);
    workspace.reconnect_images(&snapshot_of(&identity));
    let (_, reopened) = add_recording(&mut identity, "flight.mcap", true);
    workspace.reconnect_images(&snapshot_of(&identity));
    assert_eq!(only_image(&workspace).0, Some(topic));
    identity.remove_source(old);
    workspace.reconnect_images(&snapshot_of(&identity));
    assert_eq!(only_image(&workspace).0, Some(reopened));
}

#[test]
fn more_images_stack_below_the_first_one() {
    let mut workspace = Workspace::new();
    let plot = plot_tile_ids(&workspace)[0];
    workspace.show_image(TopicId(1), "one");
    let first = workspace.focused.unwrap();
    let root = workspace.tree.root().unwrap();
    assert_eq!(children(&workspace, root), [plot, first]);
    let Some(egui_tiles::Tile::Container(egui_tiles::Container::Linear(row))) =
        workspace.tree.tiles.get_mut(root)
    else {
        panic!("expected a row");
    };
    row.shares.set_share(first, 3.0);

    workspace.show_image(TopicId(2), "two");
    let second = workspace.focused.unwrap();
    let column = children(&workspace, root)[1];
    assert_eq!(children(&workspace, root), [plot, column]);
    assert_eq!(
        workspace.tree.tiles.get_container(column).unwrap().kind(),
        egui_tiles::ContainerKind::Vertical
    );
    assert_eq!(children(&workspace, column), [first, second]);
    let Some(egui_tiles::Container::Linear(row)) = workspace.tree.tiles.get_container(root) else {
        panic!("expected a row");
    };
    assert_eq!(row.shares[column], 3.0, "the column keeps its width");

    workspace.drop_image(
        TopicDrop {
            tile: plot,
            edge: None,
            topic: TopicId(3),
        },
        "three",
    );
    let third = workspace.focused.unwrap();
    assert_eq!(children(&workspace, column), [first, second, third]);

    workspace.close_plot(second);
    workspace.show_image(TopicId(4), "four");
    let fourth = workspace.focused.unwrap();
    assert_eq!(children(&workspace, column), [first, third, fourth]);
}
