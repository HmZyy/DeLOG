//! Tiled plot workspace.

pub(crate) mod image_pane;

use std::collections::HashSet;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use std::time::Instant;

#[cfg(feature = "scripting")]
use delog_api::control::{AnnotationInfo, PlotInfo};
use delog_cache::CacheManager;
use delog_core::identity::{FieldId, TopicId};
use delog_core::snapshot::StoreSnapshot;

use crate::map::mercator;
use crate::map::provider::{MapProviderId, provider};
use crate::map::worker::{MapScopeId, TileFailureClass, TileManager, TileRequest};
use crate::plotting::axes;
use crate::plotting::gpu::{self, GpuBridge, PaneView, VehicleDraw};
use crate::plotting::hover::{self, HoverTarget};
use crate::plotting::legend;
use crate::plotting::plot::{
    GhostTrace, PlotPane, TraceMode, TraceRef, ViewX, draw_zoom_drag_overlay,
};
use crate::scene3d::camera::OrbitCamera;
use crate::scene3d::frame::SceneFrame;
use crate::scene3d::trail::{self, TrailMode};
use crate::scene3d::vehicle;
use crate::ui::components;
use crate::ui::dialog;

use self::image_pane::{ImagePane, TopicDrop};

pub type TileTree = egui_tiles::Tree<Pane>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InspectorTrace {
    pub field: FieldId,
    pub label: String,
    pub color: egui::Color32,
}

#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)]
pub enum Pane {
    Plot(PlotPane),
    Scene3D(Scene3dPane),
    Image(ImagePane),
}

#[derive(Debug, Clone)]
pub struct Scene3dPane {
    pub(crate) map_scope: MapScopeId,
    pub camera: OrbitCamera,
    pub tracked_vehicle: Option<usize>,
    pub(crate) scene_frame: SceneFrame,
    pub trail_mode: TrailMode,
    pub(crate) map_selection: Option<(MapProviderId, [u64; 3])>,
    pub(crate) map_generation: u64,
    pub(crate) map_tiles: Vec<(crate::map::provider::TileId, i32)>,
}

impl Scene3dPane {
    fn update_map_selection(&mut self, selection: Option<(MapProviderId, [u64; 3])>) -> u64 {
        if self.map_selection != selection {
            self.map_selection = selection;
            self.map_generation = self.map_generation.wrapping_add(1).max(1);
            self.map_tiles.clear();
        } else if selection.is_none() {
            self.map_tiles.clear();
        }
        self.map_generation
    }

    fn update_visible_map_tiles(&mut self, desired: Vec<crate::map::provider::TileId>) {
        self.map_tiles = desired
            .into_iter()
            .enumerate()
            .map(|(priority, id)| (id, priority as i32))
            .collect();
    }
}

impl Default for Scene3dPane {
    fn default() -> Self {
        static NEXT_SCOPE: AtomicU64 = AtomicU64::new(1);
        Self {
            map_scope: MapScopeId(NEXT_SCOPE.fetch_add(1, Ordering::Relaxed)),
            camera: OrbitCamera::default(),
            tracked_vehicle: None,
            scene_frame: SceneFrame::default(),
            trail_mode: TrailMode::default(),
            map_selection: None,
            map_generation: 0,
            map_tiles: Vec::new(),
        }
    }
}

impl Default for Pane {
    fn default() -> Self {
        Self::Plot(PlotPane::default())
    }
}

#[derive(Debug, Clone, Copy)]
pub enum SplitDirection {
    Horizontal,
    Vertical,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropEdge {
    Left,
    Right,
    Top,
    Bottom,
}

#[derive(Clone, Copy)]
struct PlotDebug {
    plot_rect: egui::Rect,
    x_range: (f32, f32),
    y_range: (f64, f64),
    y_query_us: f32,
    paint_us: f32,
}

impl DropEdge {
    fn from_pos(rect: egui::Rect, pos: egui::Pos2) -> Option<Self> {
        if !rect.contains(pos) {
            return None;
        }

        let edge_w = (rect.width() * 0.18).clamp(24.0, 72.0);
        let edge_h = (rect.height() * 0.18).clamp(24.0, 72.0);
        let distances = [
            (Self::Left, pos.x - rect.left(), edge_w),
            (Self::Right, rect.right() - pos.x, edge_w),
            (Self::Top, pos.y - rect.top(), edge_h),
            (Self::Bottom, rect.bottom() - pos.y, edge_h),
        ];
        distances
            .into_iter()
            .filter(|(_, distance, limit)| *distance <= *limit)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(edge, _, _)| edge)
    }

    fn split_direction(self) -> SplitDirection {
        match self {
            Self::Left | Self::Right => SplitDirection::Horizontal,
            Self::Top | Self::Bottom => SplitDirection::Vertical,
        }
    }

    fn insert_before(self) -> bool {
        matches!(self, Self::Left | Self::Top)
    }
}

#[derive(Clone)]
pub struct Workspace {
    pub tree: TileTree,
    pub focused: Option<egui_tiles::TileId>,
    /// Widest Y-axis gutter any plot pane needed last frame; every pane uses at
    /// least this much left margin so stacked plots stay vertically aligned even
    /// when their Y ranges differ wildly.
    pub shared_y_gutter: f32,
    /// Legend visibility seeded into newly created panes; the per-pane toggle
    /// overrides it afterwards.
    pub default_show_legend: bool,
}

impl Workspace {
    pub fn new() -> Self {
        Self::new_for(crate::shell::windows::WindowId::MAIN)
    }

    pub fn new_for(window: crate::shell::windows::WindowId) -> Self {
        let mut tiles = egui_tiles::Tiles::default();
        let root = tiles.insert_pane(Pane::Plot(PlotPane::default()));
        Self {
            tree: egui_tiles::Tree::new(egui::Id::new(("plot_workspace", window.0)), root, tiles),
            focused: None,
            shared_y_gutter: 0.0,
            default_show_legend: true,
        }
    }

    pub fn placeholder() -> Self {
        Self {
            tree: egui_tiles::Tree::empty("plot_workspace_placeholder"),
            focused: None,
            shared_y_gutter: 0.0,
            default_show_legend: true,
        }
    }

    pub fn focused_first_field(&self) -> Option<FieldId> {
        let tile_id = self.focused_plot_id()?;
        match self.tree.tiles.get(tile_id) {
            Some(egui_tiles::Tile::Pane(Pane::Plot(pane))) => pane.traces.first().map(|t| t.field),
            _ => None,
        }
    }

    pub fn focused_plot_id(&self) -> Option<egui_tiles::TileId> {
        self.focused.filter(|&tile_id| {
            matches!(
                self.tree.tiles.get(tile_id),
                Some(egui_tiles::Tile::Pane(Pane::Plot(_)))
            )
        })
    }

    pub fn repair_focus(&mut self) {
        let Some(focused) = self.focused else {
            return;
        };
        if self.tree.tiles.get(focused).is_some() {
            return;
        }
        self.focused = self.deterministic_plot_fallback();
    }

    fn deterministic_plot_fallback(&self) -> Option<egui_tiles::TileId> {
        self.tree
            .tiles
            .iter()
            .filter_map(|(tile_id, tile)| {
                matches!(tile, egui_tiles::Tile::Pane(Pane::Plot(_))).then_some(*tile_id)
            })
            .min_by_key(|tile_id| tile_id.0)
    }

    #[cfg(test)]
    pub fn focused_fields(&self) -> Vec<FieldId> {
        let Some(tile_id) = self.focused_plot_id() else {
            return Vec::new();
        };
        match self.tree.tiles.get(tile_id) {
            Some(egui_tiles::Tile::Pane(Pane::Plot(pane))) => pane.fields().collect(),
            _ => Vec::new(),
        }
    }

    pub fn inspector_traces(&self, snapshot: &StoreSnapshot) -> Vec<InspectorTrace> {
        fn visit(
            workspace: &Workspace,
            snapshot: &StoreSnapshot,
            tile_id: egui_tiles::TileId,
            traces: &mut Vec<InspectorTrace>,
        ) {
            match workspace.tree.tiles.get(tile_id) {
                Some(egui_tiles::Tile::Pane(Pane::Plot(pane))) => {
                    traces.extend(pane.visible_traces().map(|trace| {
                        let canonical = legend::trace_label(snapshot, trace.field);
                        InspectorTrace {
                            field: trace.field,
                            label: trace.display_label(&canonical).to_owned(),
                            color: trace.color32(),
                        }
                    }));
                }
                Some(egui_tiles::Tile::Pane(Pane::Scene3D(_) | Pane::Image(_))) | None => {}
                Some(egui_tiles::Tile::Container(container)) => {
                    let children = container.children_vec();
                    for child in children {
                        visit(workspace, snapshot, child, traces);
                    }
                }
            }
        }

        let mut traces = Vec::new();
        if let Some(root) = self.tree.root() {
            visit(self, snapshot, root, &mut traces);
        }
        traces
    }

    pub fn fields(&self) -> impl Iterator<Item = FieldId> + '_ {
        self.plot_panes().flat_map(PlotPane::fields)
    }

    pub fn map_scopes(&self) -> Vec<MapScopeId> {
        self.tree
            .tiles
            .iter()
            .filter_map(|(_, tile)| match tile {
                egui_tiles::Tile::Pane(Pane::Scene3D(pane)) => Some(pane.map_scope),
                _ => None,
            })
            .collect()
    }

    pub fn resolve_ghosts(&mut self, snapshot: &StoreSnapshot) -> usize {
        let mut resolved = 0;
        for pane in self.plot_panes_mut() {
            let ghosts = std::mem::take(&mut pane.ghosts);
            for ghost in ghosts {
                if let Some(field) = resolve_ghost(snapshot, &ghost) {
                    if !pane.traces.iter().any(|t| t.field == field) {
                        pane.traces.push(TraceRef {
                            field,
                            color: ghost.color,
                            width_px: ghost.width_px,
                            mode: ghost.mode,
                            visible: ghost.visible,
                            label_override: None,
                            #[cfg(feature = "scripting")]
                            owner: None,
                        });
                        apply_ghost_text_state(pane, &ghost, field);
                        resolved += 1;
                    }
                } else {
                    pane.ghosts.push(ghost);
                }
            }
        }
        resolved
    }

    pub fn reconnect_images(&mut self, snapshot: &StoreSnapshot) {
        for tile in self.tree.tiles.tiles_mut() {
            if let egui_tiles::Tile::Pane(Pane::Image(pane)) = tile {
                pane.reconnect(snapshot);
            }
        }
    }

    pub fn prune_removed_fields(&mut self, snapshot: &StoreSnapshot) -> Vec<FieldId> {
        let mut removed = Vec::new();
        for pane in self.plot_panes_mut() {
            let mut i = 0;
            while i < pane.traces.len() {
                let field = pane.traces[i].field;
                if snapshot.is_field_live(field) {
                    i += 1;
                } else if let Some(replacement) = resolve_recreated_rerun_field(snapshot, field) {
                    if pane.traces.iter().any(|t| t.field == replacement) {
                        pane.traces.remove(i);
                    } else {
                        pane.traces[i].field = replacement;
                        rebind_text_state(pane, field, replacement);
                        i += 1;
                    }
                } else if let Some(ghost) = rerun_ghost_from_removed_trace(snapshot, pane, i) {
                    pane.traces.remove(i);
                    pane.add_ghost(ghost);
                    removed.push(field);
                } else {
                    pane.traces.remove(i);
                    removed.push(field);
                }
            }
        }
        removed
    }

    pub fn add_trace_to_first_plot(&mut self, field: FieldId) -> bool {
        if self.plot_panes().next().is_none()
            && let Some(root) = self.tree.root()
        {
            self.split_plot_at(root, SplitDirection::Horizontal, true);
        }
        self.plot_panes_mut()
            .next()
            .is_some_and(|pane| pane.add_trace(field))
    }

    pub fn all_plot_legends_visible(&self) -> bool {
        self.plot_panes().all(|pane| pane.show_legend)
    }

    pub fn set_all_plot_legends(&mut self, visible: bool) {
        self.default_show_legend = visible;
        for pane in self.plot_panes_mut() {
            pane.show_legend = visible;
        }
    }

    pub fn equalize_plot_heights(&mut self) {
        let container_ids = self
            .tree
            .tiles
            .iter()
            .filter_map(|(id, tile)| matches!(tile, egui_tiles::Tile::Container(_)).then_some(*id))
            .collect::<Vec<_>>();
        for id in container_ids {
            let Some(egui_tiles::Tile::Container(container)) = self.tree.tiles.get_mut(id) else {
                continue;
            };
            match container {
                egui_tiles::Container::Linear(linear) => {
                    for child in linear.children.clone() {
                        linear.shares.set_share(child, 1.0);
                    }
                }
                egui_tiles::Container::Grid(grid) => {
                    for share in &mut grid.col_shares {
                        *share = 1.0;
                    }
                    for share in &mut grid.row_shares {
                        *share = 1.0;
                    }
                }
                egui_tiles::Container::Tabs(_) => {}
            }
        }
    }

    pub fn split_plot(
        &mut self,
        tile_id: egui_tiles::TileId,
        direction: SplitDirection,
    ) -> Option<egui_tiles::TileId> {
        self.split_plot_at(tile_id, direction, false)
    }

    pub fn split_plot_with_traces(
        &mut self,
        tile_id: egui_tiles::TileId,
        edge: DropEdge,
        fields: &[FieldId],
    ) -> Vec<FieldId> {
        if fields.is_empty() {
            return Vec::new();
        }
        let Some(new_pane) =
            self.split_plot_at(tile_id, edge.split_direction(), edge.insert_before())
        else {
            return Vec::new();
        };
        fields
            .iter()
            .copied()
            .filter(|&field| self.add_trace_to_plot(new_pane, field))
            .collect()
    }

    pub fn apply_legend_move(&mut self, mv: LegendMove) -> FieldId {
        let field = mv.trace.field;
        let mut trace = mv.trace;
        // Resolve (creating, for an edge drop) the target before touching the
        // source, so a trace is never removed without a landing pane.
        let Some(target) = (match mv.edge {
            None => Some(mv.target),
            Some(edge) => {
                self.split_plot_at(mv.target, edge.split_direction(), edge.insert_before())
            }
        }) else {
            return field;
        };
        let mut landed = false;
        if let Some(egui_tiles::Tile::Pane(Pane::Plot(dst))) = self.tree.tiles.get_mut(target) {
            // A moved trace joins the target's palette sequence rather than
            // carrying its old color across.
            trace.color = delog_render::palette::trace_color(dst.traces.len()).to_srgb_f32();
            dst.add_trace_ref(trace);
            landed = true;
        }
        // Same-pane center drop resolves to the source itself; leave it untouched.
        if landed && mv.source != target {
            if let Some(egui_tiles::Tile::Pane(Pane::Plot(src))) =
                self.tree.tiles.get_mut(mv.source)
            {
                src.remove_trace(field);
            }
            // Drop the source pane if the move emptied it.
            if self
                .tree
                .tiles
                .get(mv.source)
                .is_some_and(|t| matches!(t, egui_tiles::Tile::Pane(Pane::Plot(p)) if p.is_empty()))
            {
                self.close_plot(mv.source);
            }
        }
        field
    }

    pub fn scene_pane_id(&self) -> Option<egui_tiles::TileId> {
        self.tree.tiles.iter().find_map(|(id, tile)| {
            matches!(tile, egui_tiles::Tile::Pane(Pane::Scene3D(_))).then_some(*id)
        })
    }

    pub fn toggle_scene_pane(&mut self) {
        if let Some(id) = self.scene_pane_id() {
            let previous_focus = self.focused;
            let closing_root = self.tree.root() == Some(id);
            self.tree.remove_recursively(id);
            if closing_root || self.tree.tiles.tiles().next().is_none() {
                *self = Self::new();
                self.focused = previous_focus;
            }
            self.repair_focus();
            return;
        }
        let pane = self
            .tree
            .tiles
            .insert_pane(Pane::Scene3D(Scene3dPane::default()));
        match self
            .tree
            .root()
            .and_then(|root| self.attach_split(root, pane, SplitDirection::Horizontal, false))
        {
            Some(_) => {}
            None => self.tree.root = Some(pane),
        }
        self.focused = Some(pane);
    }

    pub fn open_image(
        &mut self,
        topic: TopicId,
        name: &str,
        at: Option<(egui_tiles::TileId, DropEdge)>,
    ) {
        let pane = Pane::Image(ImagePane::new(Some(topic), name));
        let pane = self.tree.tiles.insert_pane(pane);
        let attached = match at {
            Some((tile, edge)) => {
                self.attach_split(tile, pane, edge.split_direction(), edge.insert_before())
            }
            None => match (self.last_image(), self.tree.root()) {
                (Some(image), _) => self.attach_split(image, pane, SplitDirection::Vertical, false),
                (None, Some(root)) => {
                    self.attach_split(root, pane, SplitDirection::Horizontal, false)
                }
                (None, None) => None,
            },
        };
        if attached.is_none() {
            self.tree.root = Some(pane);
        }
        self.tree.make_active(|id, _| id == pane);
        self.focused = Some(pane);
    }

    fn last_image(&self) -> Option<egui_tiles::TileId> {
        let mut pending: Vec<_> = self.tree.root().into_iter().collect();
        while let Some(id) = pending.pop() {
            match self.tree.tiles.get(id) {
                Some(egui_tiles::Tile::Pane(Pane::Image(_))) => return Some(id),
                Some(egui_tiles::Tile::Container(container)) => {
                    pending.extend(container.children())
                }
                _ => {}
            }
        }
        None
    }

    pub fn show_image(&mut self, topic: TopicId, name: &str) {
        let open = self.tree.tiles.iter().find_map(|(id, tile)| match tile {
            egui_tiles::Tile::Pane(Pane::Image(pane)) if pane.topic == Some(topic) => Some(*id),
            _ => None,
        });
        match open {
            Some(tile) => {
                self.tree.make_active(|id, _| id == tile);
                self.focused = Some(tile);
            }
            None => self.open_image(topic, name, None),
        }
    }

    pub fn drop_image(&mut self, drop: TopicDrop, name: &str) {
        let TopicDrop { tile, edge, topic } = drop;
        if edge.is_none()
            && let Some(egui_tiles::Tile::Pane(Pane::Image(pane))) = self.tree.tiles.get_mut(tile)
        {
            pane.replace(topic, name);
            self.focused = Some(tile);
            return;
        }
        let at = match edge {
            None if self.last_image().is_some() => None,
            edge => Some((tile, edge.unwrap_or(DropEdge::Right))),
        };
        self.open_image(topic, name, at);
    }

    pub fn focused_image(&self) -> Option<TopicId> {
        match self.tree.tiles.get(self.focused?) {
            Some(egui_tiles::Tile::Pane(Pane::Image(pane))) => pane.topic,
            _ => None,
        }
    }

    pub fn step_target(&self, snapshot: &StoreSnapshot, t_us: i64, forward: bool) -> i64 {
        match self.focused_image() {
            Some(topic) => image_pane::image_step_target(snapshot, topic, t_us, forward),
            None => crate::plotting::timeline::step_target(
                snapshot,
                self.focused_first_field(),
                t_us,
                forward,
            ),
        }
    }

    fn has_plot_or_image(&self) -> bool {
        self.tree
            .tiles
            .tiles()
            .any(|tile| matches!(tile, egui_tiles::Tile::Pane(Pane::Plot(_) | Pane::Image(_))))
    }

    fn split_plot_at(
        &mut self,
        tile_id: egui_tiles::TileId,
        direction: SplitDirection,
        before: bool,
    ) -> Option<egui_tiles::TileId> {
        let new_pane = self.tree.tiles.insert_pane(Pane::Plot(PlotPane {
            show_legend: self.default_show_legend,
            ..PlotPane::default()
        }));
        self.attach_split(tile_id, new_pane, direction, before)
    }

    fn attach_split(
        &mut self,
        tile_id: egui_tiles::TileId,
        new_pane: egui_tiles::TileId,
        direction: SplitDirection,
        before: bool,
    ) -> Option<egui_tiles::TileId> {
        let kind = match direction {
            SplitDirection::Horizontal => egui_tiles::ContainerKind::Horizontal,
            SplitDirection::Vertical => egui_tiles::ContainerKind::Vertical,
        };

        if self.tree.root() == Some(tile_id) {
            let children = ordered_pair(tile_id, new_pane, before);
            let root = self
                .tree
                .tiles
                .insert_container(egui_tiles::Container::new(kind, children));
            self.tree.root = Some(root);
            return Some(new_pane);
        }

        if let Some(parent_id) = self.tree.tiles.parent_of(tile_id) {
            // `Some(index)` = pane removed from parent; wrap it in a new `kind`
            // container and put it back at `index`.
            let wrap_at = {
                let Some(egui_tiles::Tile::Container(parent)) = self.tree.tiles.get_mut(parent_id)
                else {
                    return None;
                };

                if parent.kind() == kind {
                    match parent {
                        egui_tiles::Container::Linear(linear) => {
                            let index = linear
                                .children
                                .iter()
                                .position(|id| *id == tile_id)
                                .map_or(linear.children.len(), |i| i + usize::from(!before));
                            linear.children.insert(index, new_pane);
                        }
                        egui_tiles::Container::Tabs(tabs) => {
                            tabs.add_child(new_pane);
                            tabs.set_active(new_pane);
                        }
                        egui_tiles::Container::Grid(grid) => grid.add_child(new_pane),
                    }
                    None
                } else {
                    parent.remove_child(tile_id)
                }
            };

            if let Some(index) = wrap_at {
                let children = ordered_pair(tile_id, new_pane, before);
                let replacement = self
                    .tree
                    .tiles
                    .insert_container(egui_tiles::Container::new(kind, children));
                if let Some(egui_tiles::Tile::Container(parent)) =
                    self.tree.tiles.get_mut(parent_id)
                {
                    // Insert at `index`; appending would shuffle the pane to
                    // the end of the parent.
                    insert_child_at(parent, index, replacement);
                    if let egui_tiles::Container::Linear(linear) = parent {
                        linear.shares.replace_with(tile_id, replacement);
                    }
                    if let egui_tiles::Container::Tabs(tabs) = parent {
                        tabs.set_active(replacement);
                    }
                }
            }
            return Some(new_pane);
        }

        None
    }

    fn add_trace_to_plot(&mut self, tile_id: egui_tiles::TileId, field: FieldId) -> bool {
        let Some(egui_tiles::Tile::Pane(Pane::Plot(pane))) = self.tree.tiles.get_mut(tile_id)
        else {
            return false;
        };
        pane.add_trace(field)
    }

    pub fn close_plot(&mut self, tile_id: egui_tiles::TileId) -> Vec<FieldId> {
        let previous_focus = self.focused;
        let closing_root = self.tree.root() == Some(tile_id);
        let removed = self.tree.remove_recursively(tile_id);
        if closing_root || !self.has_plot_or_image() {
            *self = Self::new();
            self.focused = previous_focus;
        }
        self.repair_focus();
        removed
            .into_iter()
            .flat_map(fields_from_removed_tile)
            .collect()
    }

    pub(crate) fn plot_panes(&self) -> impl Iterator<Item = &PlotPane> + '_ {
        self.tree.tiles.tiles().filter_map(|tile| match tile {
            egui_tiles::Tile::Pane(Pane::Plot(pane)) => Some(pane),
            egui_tiles::Tile::Pane(Pane::Scene3D(_) | Pane::Image(_))
            | egui_tiles::Tile::Container(_) => None,
        })
    }

    pub(crate) fn plot_panes_mut(&mut self) -> impl Iterator<Item = &mut PlotPane> + '_ {
        self.tree.tiles.tiles_mut().filter_map(|tile| match tile {
            egui_tiles::Tile::Pane(Pane::Plot(pane)) => Some(pane),
            egui_tiles::Tile::Pane(Pane::Scene3D(_) | Pane::Image(_))
            | egui_tiles::Tile::Container(_) => None,
        })
    }

    #[cfg(feature = "scripting")]
    pub(crate) fn plot_pane_mut(&mut self, tile: egui_tiles::TileId) -> Option<&mut PlotPane> {
        match self.tree.tiles.get_mut(tile)? {
            egui_tiles::Tile::Pane(Pane::Plot(pane)) => Some(pane),
            egui_tiles::Tile::Pane(Pane::Scene3D(_) | Pane::Image(_))
            | egui_tiles::Tile::Container(_) => None,
        }
    }

    fn plot_tiles_in_order(&self) -> Vec<egui_tiles::TileId> {
        let mut plots: Vec<egui_tiles::TileId> = self
            .tree
            .tiles
            .iter()
            .filter_map(|(id, tile)| {
                matches!(tile, egui_tiles::Tile::Pane(Pane::Plot(_))).then_some(*id)
            })
            .collect();
        plots.sort_by_key(|id| id.0);
        plots
    }

    #[cfg(feature = "scripting")]
    pub fn plot_infos(&self, window: u64) -> Vec<PlotInfo> {
        self.plot_tiles_in_order()
            .into_iter()
            .enumerate()
            .map(|(index, tile)| PlotInfo {
                window,
                tile: tile.0,
                index,
                label: format!("Plot {}", index + 1),
            })
            .collect()
    }

    #[cfg(feature = "scripting")]
    pub fn annotation_infos(&self, window: u64) -> Vec<AnnotationInfo> {
        let mut infos = Vec::new();
        for tile in self.plot_tiles_in_order() {
            if let Some(egui_tiles::Tile::Pane(Pane::Plot(pane))) = self.tree.tiles.get(tile) {
                infos.extend(annotation_infos_for_pane(window, tile.0, pane));
            }
        }
        infos
    }

    pub fn annotation_rows(&self) -> Vec<crate::plotting::annotations::toolbar::AnnotationRow> {
        let mut rows = Vec::new();
        for (index, tile) in self.plot_tiles_in_order().into_iter().enumerate() {
            let Some(egui_tiles::Tile::Pane(Pane::Plot(pane))) = self.tree.tiles.get(tile) else {
                continue;
            };
            let plot_label = format!("Plot {}", index + 1);
            rows.extend(pane.annotations.items().iter().map(|annot| {
                crate::plotting::annotations::toolbar::AnnotationRow {
                    window: 0,
                    pane: tile.0,
                    plot_label: plot_label.clone(),
                    id: annot.id,
                    kind: annot.geom.kind(),
                    color: annot.style.color32(),
                }
            }));
        }
        rows
    }

    pub fn apply_annotation_action(
        &mut self,
        action: crate::plotting::annotations::toolbar::ToolbarAction,
    ) {
        use crate::plotting::annotations::toolbar::ToolbarAction;
        match action {
            ToolbarAction::Edit { pane, id, .. } => {
                let tile = egui_tiles::TileId(pane);
                let Some(egui_tiles::Tile::Pane(Pane::Plot(plot))) = self.tree.tiles.get_mut(tile)
                else {
                    return;
                };
                if plot.annotations.get(id).is_none() {
                    return;
                }
                if plot.annotations.editing != Some(id) {
                    crate::plotting::annotations::edit::close_editor(&mut plot.annotations);
                }
                plot.annotations.selected = Some(id);
                plot.annotations.editing = Some(id);
                self.focused = Some(tile);
                self.tree.make_active(|candidate, _| candidate == tile);
                self.enforce_single_annotation_editor();
            }
            ToolbarAction::Remove { pane, id, .. } => {
                for tile in self.plot_tiles_in_order() {
                    if tile.0 != pane {
                        continue;
                    }
                    if let Some(egui_tiles::Tile::Pane(Pane::Plot(plot))) =
                        self.tree.tiles.get_mut(tile)
                    {
                        plot.annotations.remove(id);
                    }
                }
            }
            ToolbarAction::RemoveAll => {
                for tile in self.plot_tiles_in_order() {
                    if let Some(egui_tiles::Tile::Pane(Pane::Plot(plot))) =
                        self.tree.tiles.get_mut(tile)
                    {
                        plot.annotations.clear();
                    }
                }
            }
        }
    }

    pub fn enforce_single_annotation_editor(&mut self) {
        let open: Vec<egui_tiles::TileId> = self
            .tree
            .tiles
            .iter()
            .filter_map(|(id, tile)| match tile {
                egui_tiles::Tile::Pane(Pane::Plot(pane)) => {
                    pane.annotations.editing.is_some().then_some(*id)
                }
                _ => None,
            })
            .collect();
        if open.len() < 2 {
            return;
        }
        let keep = self
            .focused
            .filter(|id| open.contains(id))
            .unwrap_or_else(|| open.iter().min_by_key(|id| id.0).copied().unwrap());
        for id in open {
            if id == keep {
                continue;
            }
            if let Some(egui_tiles::Tile::Pane(Pane::Plot(pane))) = self.tree.tiles.get_mut(id) {
                crate::plotting::annotations::edit::close_editor(&mut pane.annotations);
            }
        }
    }

    pub fn close_all_annotation_editors(&mut self) {
        for pane in self.plot_panes_mut() {
            crate::plotting::annotations::edit::close_editor(&mut pane.annotations);
        }
    }
}

impl Default for Workspace {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(feature = "scripting")]
pub(crate) fn annotation_infos_for_pane(
    window: u64,
    tile: u64,
    pane: &PlotPane,
) -> Vec<AnnotationInfo> {
    pane.annotations
        .items()
        .iter()
        .enumerate()
        .map(|(index, annotation)| AnnotationInfo {
            window,
            tile,
            id: annotation.id,
            index,
            kind: annotation.geom.kind().to_script(),
            geometry: annotation.geom.to_script(),
            label: annotation.label.clone(),
            color: annotation.style.color,
            owner: annotation.owner.as_ref().map(|owner| owner.name.clone()),
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WorkspaceImageAction {
    CopyPlot { rect: egui::Rect },
    ExportPlot { rect: egui::Rect },
}

impl WorkspaceImageAction {
    #[cfg(test)]
    pub fn rect(self) -> egui::Rect {
        match self {
            Self::CopyPlot { rect } | Self::ExportPlot { rect } => rect,
        }
    }
}

#[derive(Clone)]
pub struct LegendMove {
    pub source: egui_tiles::TileId,
    pub target: egui_tiles::TileId,
    pub edge: Option<DropEdge>,
    pub trace: TraceRef,
}

#[derive(Default)]
pub struct WorkspaceActions {
    pub split: Option<(egui_tiles::TileId, SplitDirection)>,
    pub edge_drop: Option<(egui_tiles::TileId, DropEdge, Vec<FieldId>)>,
    pub legend_move: Option<LegendMove>,
    pub close: Option<egui_tiles::TileId>,
    pub remove_trace: Vec<FieldId>,
    pub focus: Option<egui_tiles::TileId>,
    pub scrub_to: Option<i64>,
    pub image: Option<WorkspaceImageAction>,
    pub logs: Vec<crate::ui::logging::PendingLog>,
    pub topic_drop: Option<TopicDrop>,
    /// Manual X-view change (pan/zoom/reset); unlocks live-tail mode.
    pub view_changed: bool,
    pub view_moved: bool,
    pub open_vehicle_config: bool,
    pub open_scene_settings: bool,
    pub export_kml: bool,
    /// Widest Y gutter any pane needed; fed into `Workspace::shared_y_gutter`.
    pub max_y_gutter: f32,
}

pub struct PlotServices<'a> {
    pub frame: &'a eframe::Frame,
    pub snapshot: &'a Arc<StoreSnapshot>,
    pub metrics: &'a Arc<delog_core::metrics::MetricsRegistry>,
    pub gpu: &'a mut GpuBridge,
    pub frames: &'a mut crate::imaging::loader::FrameLoader,
    pub session: &'a crate::session::session::Session,
    pub tile_manager: Option<&'a mut TileManager>,
    pub tile_manager_error: Option<&'a str>,
    pub caches: &'a mut CacheManager,
    pub view: &'a mut Option<ViewX>,
    pub origin_us: i64,
    pub hover_mode: &'a mut delog_core::field_view::SampleMode,
    /// When set, Alt+hover holds a sample until the cursor crosses to the next.
    pub snap_playhead: &'a mut bool,
    /// Shared measurement marker time.
    pub marker_us: &'a mut Option<i64>,
    pub armed_tool: &'a mut Option<crate::plotting::annotations::place::ArmedTool>,
    pub render_tuning: crate::config::settings::RenderTuning,
    pub scene3d: crate::config::settings::Scene3dSettings,
    /// Playhead cursor time; `None` before any data loads.
    pub playhead_us: Option<i64>,
    pub playing: bool,
    pub lock_readouts: bool,
    pub alt_held: bool,
    pub vehicles: &'a [crate::scene3d::vehicle::VehicleConfig],
    /// Render-space trajectories (points + per-point timestamps), parallel to
    /// `vehicles`.
    pub trajectories: &'a [crate::scene3d::vehicle::VehicleTrajectory],
    /// Vehicle revision the cached trajectories were built at; lets the GPU
    /// upload only appended tail points.
    pub traj_generation: u64,
    pub shared_y_gutter: f32,
    pub plot_display: crate::config::settings::PlotDisplay,
    pub markers: &'a [crate::plotting::markers::Marker],
    pub window: crate::shell::windows::WindowId,
    pub allow_image_export: bool,
}

pub struct Behavior<'a> {
    services: PlotServices<'a>,
    actions: WorkspaceActions,
}

impl<'a> Behavior<'a> {
    pub fn new(services: PlotServices<'a>) -> Self {
        Self {
            services,
            actions: WorkspaceActions::default(),
        }
    }

    pub fn into_actions(self) -> WorkspaceActions {
        self.actions
    }
}

impl egui_tiles::Behavior<Pane> for Behavior<'_> {
    fn pane_ui(
        &mut self,
        ui: &mut egui::Ui,
        tile_id: egui_tiles::TileId,
        pane: &mut Pane,
    ) -> egui_tiles::UiResponse {
        // Wraps the whole callback (incl. the plot drop-zone, which sits outside
        // `pane_total`). `workspace_tree − Σ pane_ui` isolates egui_tiles' own
        // layout/tab/drag cost; `Σ pane_ui − Σ pane_total` is our per-pane
        // wrapper.
        let _pane_ui = self.services.metrics.scope("pane_ui");
        let window = self.services.window.0;
        let (response, dropped) =
            image_pane::topic_drop_zone(ui, window, tile_id, |ui| match pane {
                Pane::Plot(pane) => self.plot_ui(ui, tile_id, pane),
                Pane::Scene3D(pane) => self.scene_ui(ui, tile_id, pane),
                Pane::Image(pane) => self.image_ui(ui, tile_id, pane),
            });
        self.actions.topic_drop = self.actions.topic_drop.or(dropped);
        response
    }

    fn tab_title_for_pane(&mut self, pane: &Pane) -> egui::WidgetText {
        match pane {
            Pane::Plot(pane) if pane.is_empty() => "Plot".into(),
            Pane::Plot(pane) => {
                let count = pane.traces.len() + pane.ghosts.len();
                format!("Plot ({count})").into()
            }
            Pane::Scene3D(_) => "3D View".into(),
            Pane::Image(pane) => pane.topic_name.as_str().into(),
        }
    }

    fn tab_title_for_tile(
        &mut self,
        tiles: &egui_tiles::Tiles<Pane>,
        tile_id: egui_tiles::TileId,
    ) -> egui::WidgetText {
        match tiles.get(tile_id) {
            Some(egui_tiles::Tile::Pane(pane)) => self.tab_title_for_pane(pane),
            Some(egui_tiles::Tile::Container(_)) | None => "".into(),
        }
    }

    fn is_tab_closable(
        &self,
        tiles: &egui_tiles::Tiles<Pane>,
        tile_id: egui_tiles::TileId,
    ) -> bool {
        tiles.len() > 1 && tiles.get_pane(&tile_id).is_some()
    }

    fn on_tab_close(
        &mut self,
        tiles: &mut egui_tiles::Tiles<Pane>,
        tile_id: egui_tiles::TileId,
    ) -> bool {
        if let Some(Pane::Plot(pane)) = tiles.get_pane(&tile_id) {
            for field in pane.fields().collect::<Vec<_>>() {
                self.services.caches.unpin(field);
                self.actions.remove_trace.push(field);
            }
        }
        true
    }

    fn simplification_options(&self) -> egui_tiles::SimplificationOptions {
        egui_tiles::SimplificationOptions {
            prune_empty_tabs: true,
            prune_empty_containers: true,
            prune_single_child_tabs: true,
            prune_single_child_containers: true,
            all_panes_must_have_tabs: false,
            join_nested_linear_containers: true,
        }
    }
}

impl Behavior<'_> {
    fn scene_ui(
        &mut self,
        ui: &mut egui::Ui,
        tile_id: egui_tiles::TileId,
        pane: &mut Scene3dPane,
    ) -> egui_tiles::UiResponse {
        let _scene_pane = self.services.metrics.scope("scene_pane");
        let rect = ui.available_rect_before_wrap();
        let response = ui.allocate_rect(rect, egui::Sense::click_and_drag());
        if response.clicked() || response.drag_started() || response.secondary_clicked() {
            self.actions.focus = Some(tile_id);
        }

        const SENS: f32 = 0.008;
        if response.dragged_by(egui::PointerButton::Primary) {
            let d = response.drag_delta();
            pane.camera.orbit(-d.x * SENS, d.y * SENS);
        }
        if response.hovered() {
            let scroll = ui.input(|i| i.smooth_scroll_delta.y);
            if scroll != 0.0 {
                pane.camera.zoom_with_max(
                    (0.9985_f32).powf(scroll),
                    self.services.scene3d.resolved_max_camera_distance_m(),
                );
            }
        }
        if response.double_clicked() {
            // Preserve the followed target; reset only the orbit offset.
            let target = pane.camera.target;
            pane.camera = OrbitCamera {
                target,
                ..OrbitCamera::default()
            };
        }

        let snapshot = self.services.snapshot;
        let playhead = self.services.playhead_us;
        let trail_mode = pane.trail_mode;
        let trail_window = self
            .services
            .view
            .as_ref()
            .map(|view| (view.min_us, view.max_us));
        let position_references: Vec<_> = {
            let _t = self.services.metrics.scope("scene_gpsref");
            self.services
                .vehicles
                .iter()
                .map(|v| {
                    vehicle::position_reference(
                        snapshot,
                        v,
                        self.services.scene3d.resolved_reference_alt_step_m(),
                    )
                })
                .collect()
        };
        let references: Vec<_> = position_references.iter().map(|r| r.origin).collect();
        pane.scene_frame.update(&references);
        let transforms: Vec<_> = references
            .iter()
            .map(|&reference| pane.scene_frame.transform(reference))
            .collect();
        let poses: Vec<Option<vehicle::Pose>> = {
            let _t = self.services.metrics.scope("scene_poses");
            self.services
                .vehicles
                .iter()
                .enumerate()
                .map(|(i, v)| match (v.show, playhead) {
                    (true, Some(t)) => vehicle::pose_at_with_position_reference(
                        snapshot,
                        v,
                        position_references[i],
                        t,
                    )
                    .map(|pose| pose.transformed(transforms[i])),
                    _ => None,
                })
                .collect()
        };

        let vehicle_count = self.services.vehicles.len();
        if vehicle_count == 0 {
            pane.tracked_vehicle = None;
        } else {
            let fallback = first_visible_vehicle(&poses).unwrap_or(0);
            let tracked = pane
                .tracked_vehicle
                .filter(|&i| i < vehicle_count)
                .unwrap_or(fallback);
            pane.tracked_vehicle = Some(tracked);
        }

        // If the tracked vehicle has no pose, fall back to the first visible
        // pose, then origin.
        let tracked = pane
            .tracked_vehicle
            .and_then(|i| poses.get(i).and_then(|p| p.as_ref()))
            .or_else(|| poses.iter().flatten().next())
            .map(|p| p.pos);
        pane.camera.target = tracked.unwrap_or(glam::Vec3::ZERO);

        let scene_reference = pane.scene_frame.reference;
        let provider_id = self.services.scene3d.map_provider;
        let tiles_timer = self.services.metrics.scope("scene_tiles");
        let ready_tiles = if let (Some(manager), Some(anchor), Some(map_provider)) = (
            self.services.tile_manager.as_deref_mut(),
            scene_reference,
            provider(provider_id),
        ) {
            let selection = (provider_id, anchor.map(f64::to_bits));
            pane.update_map_selection(Some(selection));
            let ppp = ui.ctx().pixels_per_point();
            let viewport = [
                (rect.width() * ppp).round().max(1.0) as u32,
                (rect.height() * ppp).round().max(1.0) as u32,
            ];
            let aspect = viewport[0] as f32 / viewport[1] as f32;
            let (_, inverse_relative) = pane
                .camera
                .view_proj_and_inverse(aspect, self.services.scene3d.resolved_far_clip_m());
            let inverse = glam::DMat4::from_translation(pane.camera.eye().as_dvec3())
                * inverse_relative.as_dmat4();
            let visible = mercator::visible_tiles(
                inverse,
                viewport,
                [anchor[0], anchor[1]],
                map_provider.zoom_range(),
                delog_render::MAP_TILE_CAPACITY,
            );
            pane.update_visible_map_tiles(visible.tiles);
            let desired: HashSet<_> = pane.map_tiles.iter().map(|(id, _)| *id).collect();
            manager.set_desired(pane.map_scope, provider_id, pane.map_generation, desired);
            for (id, priority) in pane.map_tiles.iter().copied() {
                manager.request(TileRequest {
                    scope: pane.map_scope,
                    provider: provider_id,
                    id,
                    corners: mercator::tile_corners_render(id, anchor),
                    priority,
                    generation: pane.map_generation,
                });
            }
            manager.poll(pane.map_scope)
        } else {
            if let Some(manager) = self.services.tile_manager.as_deref_mut() {
                manager.set_desired(
                    pane.map_scope,
                    provider_id,
                    pane.map_generation,
                    std::iter::empty(),
                );
            }
            pane.update_map_selection(None);
            Vec::new()
        };
        drop(tiles_timer);

        let draws: Vec<VehicleDraw> = self
            .services
            .vehicles
            .iter()
            .enumerate()
            .filter_map(|(i, v)| {
                let pose = poses[i]?;
                let traj = self.services.trajectories.get(i);
                let points: &[[f32; 3]] = traj.map_or(&[], |t| t.points.as_slice());
                // The full path stays resident on the GPU, so toggling never
                // re-uploads.
                let visible = match traj {
                    Some(t) if v.show_path => {
                        trail::trail_range(&t.times_us, trail_mode, playhead, trail_window)
                    }
                    _ => 0..0,
                };
                Some(VehicleDraw {
                    key: i as u32,
                    model: v.model.has_mesh().then_some(&v.model),
                    model_matrix: pose.model_matrix(v.scale).to_cols_array_2d(),
                    normal_matrix: glam::Mat4::from_mat3(pose.rot).to_cols_array_2d(),
                    color: legend::color32_to_srgb(v.color),
                    path_color: legend::color32_to_srgb(v.path_color),
                    trajectory: points,
                    trajectory_transform: pane
                        .scene_frame
                        .transform(traj.and_then(|t| t.reference)),
                    traj_generation: self.services.traj_generation,
                    visible,
                })
            })
            .collect();

        let map_tile_selection = gpu::MapTileSelection {
            scope: pane.map_scope,
            epoch: self
                .services
                .tile_manager
                .as_deref()
                .map_or(0, |manager| manager.status().epoch),
            provider: provider_id,
            generation: pane.map_generation,
            current_tiles: pane.map_tiles.clone(),
            enabled: pane.map_selection.is_some(),
        };
        let rendered = {
            let _t = self.services.metrics.scope("3d_frame");
            self.services.gpu.render_scene(
                self.services.frame,
                ui,
                rect,
                &pane.camera,
                self.services.scene3d,
                map_tile_selection.clone(),
                &ready_tiles,
                &draws,
                self.services.metrics,
            )
        };
        if let Some(tex) = rendered {
            ui.painter().image(
                tex,
                rect,
                egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                egui::Color32::WHITE,
            );
        } else {
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "3D view unavailable",
                egui::FontId::proportional(14.0),
                ui.visuals().weak_text_color(),
            );
        }

        if vehicle_count >= 2 {
            tracked_vehicle_picker(ui, rect, pane, self.services.vehicles);
        }

        if provider_id != MapProviderId::None {
            let map_status = self
                .services
                .tile_manager
                .as_deref()
                .map(TileManager::status);
            let message = scene_map_overlay(
                scene_reference.is_some(),
                self.services.tile_manager_error,
                map_status
                    .as_ref()
                    .and_then(|status| status.failure.as_ref().map(|failure| failure.class)),
                self.services
                    .gpu
                    .map_selection_has_current_imagery(self.services.frame, &map_tile_selection),
            );
            scene_map_status(ui, rect, message.as_deref());
        }

        let overlay = scene_overlay_buttons(ui, rect, pane.trail_mode);
        if overlay.vehicle_config {
            self.actions.open_vehicle_config = true;
        }
        if overlay.scene_settings {
            self.actions.open_scene_settings = true;
        }
        if overlay.toggle_trail {
            pane.trail_mode = pane.trail_mode.next();
        }
        if overlay.export_kml {
            self.actions.export_kml = true;
        }

        if response.drag_started_by(egui::PointerButton::Middle) {
            egui_tiles::UiResponse::DragStarted
        } else {
            egui_tiles::UiResponse::None
        }
    }

    fn plot_ui(
        &mut self,
        ui: &mut egui::Ui,
        tile_id: egui_tiles::TileId,
        pane: &mut PlotPane,
    ) -> egui_tiles::UiResponse {
        let frame_style = egui::Frame::default();
        let mut tile_response = egui_tiles::UiResponse::None;

        // A legend middle-drag is in flight: bypass the `FieldDrag` drop zone.
        // egui's `take_payload` removes the payload before downcasting, so a
        // `dnd_drop_zone::<FieldDrag>` over the pointer would consume (and
        // discard) our `LegendTraceDrag` on release before we could read it.
        if egui::DragAndDrop::has_payload_of_type::<legend::LegendTraceDrag>(ui.ctx()) {
            let response = ui
                .scope(|ui| {
                    tile_response = self.plot_body(ui, tile_id, pane);
                })
                .response;
            if let Some(drag) = response.dnd_release_payload::<legend::LegendTraceDrag>() {
                let pointer = response.ctx.input(|i| i.pointer.interact_pos());
                let edge = pointer.and_then(|pos| DropEdge::from_pos(response.rect, pos));
                if !(drag.source == tile_id && edge.is_none()) {
                    self.actions.legend_move = Some(LegendMove {
                        source: drag.source,
                        target: tile_id,
                        edge,
                        trace: drag.trace.clone(),
                    });
                }
            }
            return tile_response;
        }

        let (response, dropped) =
            ui.dnd_drop_zone::<crate::plotting::browser::FieldDrag, ()>(frame_style, |ui| {
                tile_response = self.plot_body(ui, tile_id, pane);
            });
        let dropped =
            dropped.and_then(|drag| drag.accepted_by(self.services.window.0).map(<[_]>::to_vec));

        if let Some(fields) = dropped {
            let pointer = response.response.ctx.input(|i| i.pointer.interact_pos());
            if let Some(edge) =
                pointer.and_then(|pos| DropEdge::from_pos(response.response.rect, pos))
            {
                self.actions.edge_drop = Some((tile_id, edge, fields.clone()));
            } else {
                for &field in fields.iter() {
                    if pane.add_trace(field) {
                        self.services.caches.request(field, self.services.snapshot);
                    }
                }
            }
        }

        tile_response
    }

    fn plot_body(
        &mut self,
        ui: &mut egui::Ui,
        tile_id: egui_tiles::TileId,
        pane: &mut PlotPane,
    ) -> egui_tiles::UiResponse {
        let _pane_total = self.services.metrics.scope("pane_total");
        let outer = ui.available_rect_before_wrap();
        let response = ui.allocate_rect(outer, egui::Sense::click_and_drag());
        if response.clicked() || response.drag_started() || response.secondary_clicked() {
            self.actions.focus = Some(tile_id);
        }
        let tile_response = if response.drag_started_by(egui::PointerButton::Middle) {
            egui_tiles::UiResponse::DragStarted
        } else {
            egui_tiles::UiResponse::None
        };
        // Hoisted above every early return so a pending editor always has a
        // modal that can clear it, even for a pane with no traces or view.
        crate::plotting::annotations::edit::editor(
            ui.ctx(),
            egui::Id::new(("plot_annotation", self.services.window.0, tile_id)),
            &mut pane.annotations,
            self.services.origin_us,
        );
        // Use the widest gutter any pane needed last frame, but never below this
        // pane's own need so labels never clip.
        let shared_gutter = self.services.shared_y_gutter;
        let make_plot_rect =
            |ui: &egui::Ui, y_range: (f64, f64), y_unit: Option<&str>| -> (egui::Rect, f32) {
                let plot_height = (outer.height() - axes::X_GUTTER).max(1.0);
                let own_gutter = axes::y_gutter(ui, y_range, y_unit, plot_height);
                let gutter = shared_gutter.max(own_gutter);
                let rect = egui::Rect::from_min_max(
                    egui::pos2(outer.left() + gutter, outer.top() + 4.0),
                    egui::pos2(outer.right() - 4.0, outer.bottom() - axes::X_GUTTER),
                );
                (rect, own_gutter)
            };

        if pane.is_empty() {
            // Draw an empty frame reusing the shared X range so the pane pans
            // and zooms with the rest; neutral 0..1 fallback otherwise.
            let y_range = (0.0, 1.0);
            let (plot_rect, own_gutter) = make_plot_rect(ui, y_range, None);
            self.actions.max_y_gutter = self.actions.max_y_gutter.max(own_gutter);
            self.handle_plot_interaction(&response, plot_rect);
            self.handle_zoom_drag(&response, plot_rect, pane);
            let x_range = (*self.services.view)
                .map(|view| view.seconds(self.services.origin_us))
                .unwrap_or((0.0, 1.0));
            if plot_rect.width() > 8.0 {
                axes::draw(ui, plot_rect, x_range, y_range, None);
            }
            pane.context_target = None;
            self.plot_context_menu(tile_id, &response, pane);
            self.plot_info_window(ui, tile_id, pane, None);
            return tile_response;
        }

        let Some(view) = *self.services.view else {
            let (plot_rect, own_gutter) = make_plot_rect(ui, (0.0, 1.0), None);
            self.actions.max_y_gutter = self.actions.max_y_gutter.max(own_gutter);
            self.handle_plot_interaction(&response, plot_rect);
            self.handle_zoom_drag(&response, plot_rect, pane);
            pane.context_target = None;
            self.plot_context_menu(tile_id, &response, pane);
            self.plot_info_window(ui, tile_id, pane, None);
            return tile_response;
        };
        let pane_setup_timer = self.services.metrics.scope("pane_setup");
        let mut x_range = view.seconds(self.services.origin_us);
        let y_start = Instant::now();
        let mut y_range = gpu::visible_y_range(
            self.services.caches,
            pane,
            x_range.0,
            x_range.1,
            self.services.render_tuning,
        );
        let mut y_query_us = y_start.elapsed().as_secs_f32() * 1_000_000.0;
        let y_unit = y_unit(self.services.snapshot.as_ref(), pane);
        let (mut plot_rect, own_gutter) = make_plot_rect(ui, y_range, y_unit.as_deref());
        self.actions.max_y_gutter = self.actions.max_y_gutter.max(own_gutter);
        let view_before_interaction = *self.services.view;
        // Marker drag takes priority over panning so a grab near the marker
        // moves it instead of scrolling the view.
        let annot_view = PaneView {
            rect: plot_rect,
            x_range,
            y_range,
        };
        let annot_active = crate::plotting::annotations::interact::interact(
            ui,
            &response,
            annot_view,
            self.services.origin_us,
            &mut pane.annotations,
            self.services.armed_tool,
            tile_id.0,
        );
        if response.secondary_clicked()
            && let Some(pos) = response.interact_pointer_pos()
        {
            let tf = crate::plotting::annotations::PlotTransform::new(
                annot_view,
                self.services.origin_us,
            );
            pane.context_target =
                crate::plotting::annotations::interact::context_target(&pane.annotations, &tf, pos);
            if pane.context_target.is_some() {
                pane.annotations.selected = pane.context_target;
            }
        }
        if !annot_active {
            self.handle_plot_interaction(&response, plot_rect);
        }
        self.handle_zoom_drag(&response, plot_rect, pane);
        // Ctrl+hover scrubs an existing marker to the cursor.
        if self.marker_us(pane).is_some()
            && ui.input(|i| i.modifiers.ctrl)
            && let Some(pos) = response.hover_pos()
            && plot_rect.contains(pos)
        {
            let frac = ((pos.x - plot_rect.left()) / plot_rect.width().max(1.0)).clamp(0.0, 1.0);
            let t_sec = x_range.0 as f64 + frac as f64 * (x_range.1 - x_range.0) as f64;
            let mut t_us = self.services.origin_us + (t_sec * 1e6).round() as i64;
            if let Some(range) = self.services.snapshot.global_time_range() {
                t_us = t_us.clamp(range.min_us, range.max_us);
            }
            self.set_marker_us(pane, Some(t_us));
        }
        if *self.services.view != view_before_interaction
            && let Some(view) = *self.services.view
        {
            x_range = view.seconds(self.services.origin_us);
            let y_start = Instant::now();
            y_range = gpu::visible_y_range(
                self.services.caches,
                pane,
                x_range.0,
                x_range.1,
                self.services.render_tuning,
            );
            y_query_us += y_start.elapsed().as_secs_f32() * 1_000_000.0;
            let (rect, own_gutter) = make_plot_rect(ui, y_range, y_unit.as_deref());
            plot_rect = rect;
            self.actions.max_y_gutter = self.actions.max_y_gutter.max(own_gutter);
        }
        drop(pane_setup_timer);

        if !self.services.gpu.is_available() || plot_rect.width() <= 8.0 {
            pane.context_target = None;
            self.plot_context_menu(tile_id, &response, pane);
            self.plot_info_window(ui, tile_id, pane, None);
            return tile_response;
        }

        let pane_axes_timer = self.services.metrics.scope("pane_axes");
        axes::draw(ui, plot_rect, x_range, y_range, y_unit.as_deref());
        drop(pane_axes_timer);
        let pview = PaneView {
            rect: plot_rect,
            x_range,
            y_range,
        };
        // Inter-marker region shading, painted behind the traces so it reads as
        // a background band. The last region stops at the
        // log's final timestamp rather than the pane edge.
        if self.services.plot_display.marker_shade_regions
            && let Some(range) = self.services.snapshot.global_time_range()
        {
            hover::draw_marker_regions(
                ui,
                pview,
                self.services.origin_us,
                self.services.markers,
                range.max_us,
                self.services.plot_display.marker_shade_opacity,
            );
        }
        let paint_start = Instant::now();
        self.services.gpu.render_pane(
            ui,
            self.services.frame,
            self.services.caches,
            pane,
            pview,
            self.services.render_tuning,
            self.services.metrics,
        );
        let paint_us = paint_start.elapsed().as_secs_f32() * 1_000_000.0;
        // Timers (ms): auto-Y range query and the CPU paint/encode prep.
        self.services.metrics.record("yquery", y_query_us / 1_000.0);
        self.services
            .metrics
            .record("plot_paint_cpu", paint_us / 1_000.0);
        let debug = PlotDebug {
            plot_rect,
            x_range,
            y_range,
            y_query_us,
            paint_us,
        };

        let pane_overlay_timer = self.services.metrics.scope("pane_overlay");
        let annot_preview = self.services.armed_tool.as_ref().and_then(|tool| {
            let pos = response.hover_pos()?;
            let tf =
                crate::plotting::annotations::PlotTransform::new(pview, self.services.origin_us);
            tf.rect().contains(pos).then(|| {
                crate::plotting::annotations::place::preview(tool, tile_id.0, tf.to_data(pos))
            })?
        });
        crate::plotting::annotations::draw::draw(
            ui,
            pview,
            self.services.origin_us,
            &pane.annotations,
            annot_preview,
        );
        if let Some(anchor_us) = pane.zoom_drag_anchor_us
            && let Some(p) = response.interact_pointer_pos()
        {
            draw_zoom_drag_overlay(
                ui,
                plot_rect,
                zoom_drag_anchor_x(view, plot_rect, anchor_us),
                p.x,
            );
        }
        self.plot_context_menu(tile_id, &response, pane);

        // Measurement marker (delta cursor): a dashed second
        // vertical with a ΔT readout vs the playhead. The per-trace ΔY computed
        // here is routed to either the legend or the value readout per the
        // `marker_delta_readout` setting. Both need a playhead to reference.
        let marker_deltas = match (self.marker_us(pane), self.services.playhead_us) {
            (Some(marker_us), Some(playhead)) => {
                hover::draw_marker(ui, pview, self.services.origin_us, marker_us, playhead);
                hover::marker_deltas(
                    self.services.snapshot.as_ref(),
                    pane,
                    marker_us,
                    playhead,
                    *self.services.hover_mode,
                )
            }
            _ => std::collections::HashMap::new(),
        };
        let no_deltas = std::collections::HashMap::new();
        let (legend_deltas, readout_deltas) = match self.services.plot_display.marker_delta_readout
        {
            crate::config::settings::MarkerDeltaReadout::Legend => (&marker_deltas, &no_deltas),
            crate::config::settings::MarkerDeltaReadout::Hover => (&no_deltas, &marker_deltas),
        };

        hover::draw_session_markers(
            ui,
            pview,
            self.services.origin_us,
            self.services.markers,
            &self.services.plot_display,
        );

        // String fields drawn as labels at each sample's timestamp.
        crate::plotting::text_overlay::draw(
            ui,
            &response,
            pview,
            self.services.origin_us,
            self.services.snapshot.as_ref(),
            &pane.traces,
            &mut pane.text_offsets,
            &pane.text_filters,
            crate::plotting::text_overlay::TextLabelStyle {
                cap: self.services.plot_display.text_label_cap,
                bottom_up: self.services.plot_display.text_labels_bottom_up,
                spacing_px: self.services.plot_display.text_label_spacing,
                line_width: self.services.plot_display.text_line_width,
                line_opacity: self.services.plot_display.text_line_opacity,
            },
        );

        // Playhead cursor + value readout on every pane. During
        // playback the hover tooltip is suppressed, so every pane (including the
        // hovered one) shows the playhead readout. While alt-scrubbing the
        // hovered pane keeps its hover tooltip and only the others read out.
        if let Some(t_us) = self.services.playhead_us {
            let hovered = response
                .hover_pos()
                .is_some_and(|pos| plot_rect.contains(pos));
            let alt = self.services.alt_held;
            let readout = playhead_readout(
                self.services.playing,
                self.services.lock_readouts,
                alt,
                hovered,
            )
            .then_some(*self.services.hover_mode);
            hover::draw_playhead(
                ui,
                HoverTarget {
                    id: egui::Id::new(("playhead", self.services.window.0, tile_id)),
                    view: pview,
                },
                self.services.snapshot.as_ref(),
                pane,
                self.services.origin_us,
                t_us,
                readout,
                readout_deltas,
                self.services.plot_display.hover_show_field_name,
                self.services.plot_display.hover_show_time,
                self.services.plot_display.hover_opacity,
            );
        }

        if pane.show_tooltip && !ui.ctx().any_popup_open() {
            // Alt+hover drags the playhead along with the cursor. With
            // snap enabled it lands on the nearest data point instead, so the
            // playhead holds a sample until the cursor crosses to the next one.
            if self.services.alt_held
                && let Some(pos) = response.hover_pos()
                && plot_rect.contains(pos)
            {
                let frac = (pos.x - plot_rect.left()) / plot_rect.width().max(1.0);
                let t_sec = x_range.0 as f64 + frac as f64 * (x_range.1 - x_range.0) as f64;
                let cursor_us = self.services.origin_us + (t_sec * 1e6).round() as i64;
                let target = if *self.services.snap_playhead {
                    hover::nearest_sample_us(self.services.snapshot.as_ref(), pane, cursor_us)
                        .unwrap_or(cursor_us)
                } else {
                    cursor_us
                };
                self.actions.scrub_to = Some(target);
            }

            let _ = hover::draw(
                ui,
                HoverTarget {
                    id: egui::Id::new(("plot_hover", self.services.window.0, tile_id)),
                    view: pview,
                },
                &response,
                self.services.snapshot.as_ref(),
                pane,
                self.services.origin_us,
                *self.services.hover_mode,
                hover_tooltip_shown(self.services.playing, self.services.lock_readouts),
                readout_deltas,
                self.services.plot_display.hover_show_field_name,
                self.services.plot_display.hover_show_time,
                self.services.plot_display.hover_opacity,
            );
        }

        if pane.show_legend {
            let labels: Vec<_> = pane
                .traces
                .iter()
                .map(|t| {
                    (
                        t.field,
                        legend::trace_label(self.services.snapshot.as_ref(), t.field),
                    )
                })
                .collect();
            let outcome = legend::ui(
                ui,
                egui::Id::new(("plot_legend", self.services.window.0, tile_id)),
                plot_rect,
                self.services.plot_display.legend_position,
                self.services.plot_display.legend_opacity,
                pane,
                tile_id,
                &labels,
                legend_deltas,
                self.services.snapshot.as_ref(),
            );
            if let Some(removed) = outcome.removed {
                pane.remove_trace(removed);
                self.services.caches.unpin(removed);
                self.actions.remove_trace.push(removed);
            }
            if let Some(field) = outcome.rename {
                let canonical = legend::trace_label(self.services.snapshot.as_ref(), field);
                let text = pane
                    .trace_mut(field)
                    .and_then(|t| t.label_override.clone())
                    .unwrap_or(canonical);
                pane.rename = Some(crate::plotting::plot::RenameDialog { field, text });
            }
            if let Some(index) = outcome.removed_ghost {
                pane.remove_ghost(index);
            }
        }

        plot_rename_dialog(ui.ctx(), self.services.window, tile_id, pane);

        self.plot_info_window(ui, tile_id, pane, Some(debug));
        drop(pane_overlay_timer);
        tile_response
    }

    fn plot_context_menu(
        &mut self,
        tile_id: egui_tiles::TileId,
        response: &egui::Response,
        pane: &mut PlotPane,
    ) {
        response.context_menu(|ui| {
            crate::ui::components::dense_rows(ui);
            if let Some(target) = pane.context_target {
                if ui
                    .add(egui::Button::image_and_text(
                        menu_icon(ui, crate::ui::icons::pencil()),
                        "Edit",
                    ))
                    .clicked()
                {
                    pane.annotations.editing = Some(target);
                    ui.close();
                }
                if ui
                    .add(egui::Button::image_and_text(
                        menu_icon(ui, crate::ui::icons::trash()),
                        "Delete",
                    ))
                    .clicked()
                {
                    pane.annotations.remove(target);
                    ui.close();
                }
                return;
            }
            if ui
                .add(egui::Button::image_and_text(
                    menu_icon(ui, crate::ui::icons::trash()),
                    "Clear all traces",
                ))
                .clicked()
            {
                for field in pane.fields().collect::<Vec<_>>() {
                    self.services.caches.unpin(field);
                    self.actions.remove_trace.push(field);
                }
                pane.clear();
                ui.close();
            }

            ui.menu_image_text_button(
                menu_icon(ui, crate::ui::icons::ban()),
                "Remove trace",
                |ui| {
                    crate::ui::components::dense_rows(ui);
                    let entries: Vec<_> = pane
                        .traces
                        .iter()
                        .map(|t| {
                            (
                                t.field,
                                legend::trace_label(self.services.snapshot.as_ref(), t.field),
                                t.color32(),
                            )
                        })
                        .collect();
                    let ghosts: Vec<(usize, String, egui::Color32)> = pane
                        .ghosts
                        .iter()
                        .enumerate()
                        .map(|(index, g)| {
                            (
                                index,
                                format!("{}.{} (missing)", g.topic, g.field),
                                g.display_color32(),
                            )
                        })
                        .collect();
                    if entries.is_empty() && ghosts.is_empty() {
                        ui.add_enabled(false, egui::Button::new("No traces"));
                    }
                    for (field, label, color) in entries {
                        let clicked = ui
                            .horizontal(|ui| {
                                components::color_swatch(ui, color, 12.0);
                                ui.button(label).clicked()
                            })
                            .inner;
                        if clicked {
                            pane.remove_trace(field);
                            self.services.caches.unpin(field);
                            self.actions.remove_trace.push(field);
                            ui.close();
                        }
                    }
                    for (index, label, color) in ghosts {
                        let clicked = ui
                            .horizontal(|ui| {
                                components::color_swatch(ui, color, 12.0);
                                ui.button(label).clicked()
                            })
                            .inner;
                        if clicked {
                            pane.remove_ghost(index);
                            ui.close();
                        }
                    }
                },
            );

            ui.menu_image_text_button(
                menu_icon(ui, crate::ui::icons::pencil()),
                "Edit trace",
                |ui| {
                    crate::ui::components::dense_rows(ui);
                    let entries: Vec<_> = pane
                        .traces
                        .iter()
                        .map(|t| {
                            (
                                t.field,
                                legend::trace_label(self.services.snapshot.as_ref(), t.field),
                                t.color32(),
                            )
                        })
                        .collect();
                    let ghost_labels: Vec<(usize, String)> = pane
                        .ghosts
                        .iter()
                        .enumerate()
                        .map(|(index, g)| (index, format!("{}.{} (missing)", g.topic, g.field)))
                        .collect();
                    if entries.is_empty() && ghost_labels.is_empty() {
                        ui.add_enabled(false, egui::Button::new("No traces"));
                    }
                    for (field, label, color) in entries {
                        let Some(trace) = pane.trace_mut(field) else {
                            continue;
                        };
                        ui.menu_button(label, |ui| {
                            crate::ui::components::dense_rows(ui);
                            ui.horizontal(|ui| {
                                let mut color = color;
                                if egui::color_picker::color_edit_button_srgba(
                                    ui,
                                    &mut color,
                                    egui::color_picker::Alpha::Opaque,
                                )
                                .changed()
                                {
                                    trace.color = legend::color32_to_srgb(color);
                                }
                                ui.weak("Color / mode");
                            });
                            for mode in TraceMode::ALL {
                                ui.radio_value(&mut trace.mode, mode, mode.label());
                            }
                            ui.add(
                                egui::Slider::new(&mut trace.width_px, 1.0..=12.0)
                                    .text("Width")
                                    .suffix(" px"),
                            );
                        });
                    }
                    for (index, label) in ghost_labels {
                        let Some(ghost) = pane.ghosts.get_mut(index) else {
                            continue;
                        };
                        ui.menu_button(label, |ui| {
                            crate::ui::components::dense_rows(ui);
                            ui.horizontal(|ui| {
                                let mut color = ghost.color32();
                                if egui::color_picker::color_edit_button_srgba(
                                    ui,
                                    &mut color,
                                    egui::color_picker::Alpha::Opaque,
                                )
                                .changed()
                                {
                                    ghost.color = legend::color32_to_srgb(color);
                                }
                                ui.weak("Color / mode");
                            });
                            for mode in TraceMode::ALL {
                                ui.radio_value(&mut ghost.mode, mode, mode.label());
                            }
                            ui.add(
                                egui::Slider::new(&mut ghost.width_px, 1.0..=12.0)
                                    .text("Width")
                                    .suffix(" px"),
                            );
                        });
                    }
                },
            );

            ui.separator();

            if self.services.allow_image_export {
                if ui
                    .add(egui::Button::image_and_text(
                        menu_icon(ui, crate::ui::icons::copy()),
                        "Copy Image",
                    ))
                    .clicked()
                {
                    self.actions.image = Some(WorkspaceImageAction::CopyPlot {
                        rect: response.rect,
                    });
                    ui.close();
                }
                if ui
                    .add(egui::Button::image_and_text(
                        menu_icon(ui, crate::ui::icons::export()),
                        "Export PNG...",
                    ))
                    .clicked()
                {
                    self.actions.image = Some(WorkspaceImageAction::ExportPlot {
                        rect: response.rect,
                    });
                    ui.close();
                }

                ui.separator();
            }

            if ui
                .add(egui::Button::image_and_text(
                    menu_icon(ui, crate::ui::icons::columns()),
                    "Split horizontally",
                ))
                .clicked()
            {
                self.actions.split = Some((tile_id, SplitDirection::Horizontal));
                ui.close();
            }
            if ui
                .add(egui::Button::image_and_text(
                    menu_icon(ui, crate::ui::icons::rows()),
                    "Split vertically",
                ))
                .clicked()
            {
                self.actions.split = Some((tile_id, SplitDirection::Vertical));
                ui.close();
            }

            ui.separator();

            ui.checkbox(&mut pane.show_legend, "Show legend");
            ui.checkbox(&mut pane.show_tooltip, "Show tooltip");

            if ui
                .add(egui::Button::image_and_text(
                    menu_icon(ui, crate::ui::icons::info()),
                    "Plot Info",
                ))
                .clicked()
            {
                pane.show_info = true;
                ui.close();
            }

            ui.separator();

            if ui
                .add(egui::Button::image_and_text(
                    menu_icon(ui, crate::ui::icons::close()),
                    "Close",
                ))
                .clicked()
            {
                self.actions.close = Some(tile_id);
                ui.close();
            }
        });
    }

    /// Open state lives on the pane so it survives across frames.
    fn plot_info_window(
        &mut self,
        ui: &egui::Ui,
        tile_id: egui_tiles::TileId,
        pane: &mut PlotPane,
        debug: Option<PlotDebug>,
    ) {
        if !pane.show_info {
            return;
        }
        let mut open = pane.show_info;
        egui::Window::new("Plot Info")
            .id(egui::Id::new((
                "plot-info",
                self.services.window.0,
                tile_id,
            )))
            .open(&mut open)
            .collapsible(false)
            .default_pos(ui.ctx().content_rect().center())
            .pivot(egui::Align2::CENTER_CENTER)
            .resizable(true)
            .default_width(320.0)
            .show(ui.ctx(), |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    self.debug_ui(ui, pane, debug);
                });
            });
        pane.show_info = open;
    }

    fn debug_ui(&mut self, ui: &mut egui::Ui, pane: &PlotPane, debug: Option<PlotDebug>) {
        ui.label(format!("traces: {}", pane.traces.len()));
        ui.label(format!("ghost traces: {}", pane.ghosts.len()));
        ui.label(format!("visible traces: {}", pane.visible_traces().count()));

        if let Some(debug) = debug {
            ui.separator();
            ui.label(format!(
                "plot rect: {:.0} x {:.0} px",
                debug.plot_rect.width(),
                debug.plot_rect.height()
            ));
            ui.label(format!(
                "visible x: {:.3} .. {:.3} s",
                debug.x_range.0, debug.x_range.1
            ));
            ui.label(format!(
                "visible y: {:.4} .. {:.4}",
                debug.y_range.0, debug.y_range.1
            ));
            ui.label(format!("yquery: {:.1} us", debug.y_query_us));
            ui.label(format!("paint encode: {:.1} us", debug.paint_us));
        }

        ui.separator();
        for trace in &pane.traces {
            let label = legend::trace_label(self.services.snapshot.as_ref(), trace.field);
            ui.collapsing(label, |ui| {
                ui.label(format!("field id: {}", trace.field.0));
                ui.label(format!("mode: {}", trace.mode.label()));
                ui.label(format!("width: {:.1} px", trace.width_px));
                ui.label(format!("visible: {}", trace.visible));

                let cache_status = if self.services.caches.is_ready(trace.field) {
                    "ready"
                } else if self.services.caches.is_building(trace.field) {
                    "building"
                } else {
                    "missing"
                };
                ui.label(format!("cache: {cache_status}"));
                ui.label(format!(
                    "cache cpu: {}",
                    format_bytes(self.services.caches.field_mem(trace.field).cache_cpu)
                ));
                ui.label(format!(
                    "gpu: {}",
                    format_bytes(
                        self.services
                            .gpu
                            .field_gpu_bytes(self.services.frame, trace.field)
                    )
                ));

                if let Some(cache) = self.services.caches.get(trace.field) {
                    ui.label(format!("samples: {}", cache.samples()));
                    if let Some(debug) = debug {
                        let (a, b) = cache.index_range(debug.x_range.0, debug.x_range.1);
                        ui.label(format!("visible samples: {}", b.saturating_sub(a)));
                    }
                }
            });
        }
    }

    fn handle_plot_interaction(&mut self, response: &egui::Response, rect: egui::Rect) {
        let Some(mut view) = *self.services.view else {
            return;
        };

        if response.double_clicked() {
            if let Some(range) = self.services.snapshot.global_time_range() {
                *self.services.view = Some(ViewX::from_range(range));
                self.actions.view_changed = true;
                self.actions.view_moved = true;
            }
            return;
        }

        let mut changed = false;
        if response.dragged_by(egui::PointerButton::Primary) {
            gpu::apply_pan(&mut view, response.drag_delta().x, rect.width());
            changed = true;
            self.actions.view_moved = true;
        }

        if response.hovered() {
            let scroll = response.ctx.input(|i| i.smooth_scroll_delta.y);
            if scroll != 0.0 {
                let cursor_frac = response
                    .hover_pos()
                    .map(|p| (p.x - rect.left()) / rect.width().max(1.0))
                    .unwrap_or(0.5);
                gpu::apply_zoom(&mut view, cursor_frac, scroll);
                changed = true;
            }
        }

        if changed {
            self.actions.view_changed = true;
        }
        *self.services.view = Some(view);
    }

    /// The effective measurement marker time is always shared across plot panes.
    fn marker_us(&self, _pane: &PlotPane) -> Option<i64> {
        *self.services.marker_us
    }

    /// Set or clear the shared measurement marker.
    fn set_marker_us(&mut self, _pane: &mut PlotPane, value: Option<i64>) {
        *self.services.marker_us = value;
    }

    /// Right-button drag zooms the shared X view to the dragged window. The
    /// zoom applies on release; a plain right-click never sets the anchor and so
    /// still opens the context menu.
    fn handle_zoom_drag(
        &mut self,
        response: &egui::Response,
        rect: egui::Rect,
        pane: &mut PlotPane,
    ) {
        let Some(view) = *self.services.view else {
            return;
        };
        if response.drag_started_by(egui::PointerButton::Secondary)
            && let Some(p) = response.interact_pointer_pos()
            && rect.contains(p)
        {
            let frac = ((p.x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0) as f64;
            pane.zoom_drag_anchor_us = Some(view.min_us + (frac * view.span_us() as f64) as i64);
        }
        if response.drag_stopped_by(egui::PointerButton::Secondary)
            && let Some(anchor_us) = pane.zoom_drag_anchor_us.take()
            && let Some(p) = response.interact_pointer_pos()
        {
            let anchor_x = zoom_drag_anchor_x(view, rect, anchor_us);
            if let Some(new_view) =
                gpu::zoom_drag_view(view, rect.left(), rect.width(), anchor_x, p.x)
            {
                *self.services.view = Some(new_view);
                self.actions.view_changed = true;
                self.actions.view_moved = true;
            }
        }
    }
}

fn scene_map_overlay(
    reference_available: bool,
    manager_error: Option<&str>,
    failure: Option<TileFailureClass>,
    cached: bool,
) -> Option<std::borrow::Cow<'static, str>> {
    if !reference_available {
        Some("Map unavailable: no georeference".into())
    } else if manager_error.is_some() || failure == Some(TileFailureClass::Cache) {
        Some("Map cache error".into())
    } else if failure == Some(TileFailureClass::NetworkTransient) && cached {
        Some("Map tiles offline - showing cached imagery".into())
    } else {
        None
    }
}

fn scene_map_status(ui: &egui::Ui, rect: egui::Rect, message: Option<&str>) {
    if let Some(message) = message {
        ui.painter().text(
            rect.center_bottom() - egui::vec2(0.0, 12.0),
            egui::Align2::CENTER_BOTTOM,
            message,
            egui::FontId::proportional(13.0),
            ui.visuals().warn_fg_color,
        );
    }
}

fn apply_ghost_text_state(pane: &mut PlotPane, ghost: &GhostTrace, field: FieldId) {
    if let Some(filter) = ghost.text_filter.as_ref() {
        pane.text_filters.insert(field, filter.clone());
    }
    for &(time_us, offset) in &ghost.text_offsets {
        pane.text_offsets.insert((field, time_us), offset);
    }
}

fn rebind_text_state(pane: &mut PlotPane, old_field: FieldId, new_field: FieldId) {
    if let Some(filter) = pane.text_filters.remove(&old_field) {
        pane.text_filters.insert(new_field, filter);
    }

    let offsets: Vec<_> = pane
        .text_offsets
        .iter()
        .filter_map(|(&(field, time_us), &offset)| {
            (field == old_field).then_some((time_us, offset))
        })
        .collect();
    for (time_us, offset) in offsets {
        pane.text_offsets.remove(&(old_field, time_us));
        pane.text_offsets.insert((new_field, time_us), offset);
    }
}

const fn playhead_readout(playing: bool, locked: bool, alt: bool, hovered: bool) -> bool {
    playing || locked || (alt && !hovered)
}

const fn hover_tooltip_shown(playing: bool, locked: bool) -> bool {
    !playing && !locked
}

fn zoom_drag_anchor_x(view: ViewX, rect: egui::Rect, anchor_us: i64) -> f32 {
    let frac = (anchor_us - view.min_us) as f64 / view.span_us() as f64;
    rect.left() + frac as f32 * rect.width()
}

fn plot_rename_dialog(
    ctx: &egui::Context,
    window: crate::shell::windows::WindowId,
    tile_id: egui_tiles::TileId,
    pane: &mut PlotPane,
) {
    if pane.rename.is_none() {
        return;
    }
    let mut apply = false;
    let mut cancel = false;
    let modal = dialog::modal(ctx, ("rename_trace", window.0, tile_id)).show(ctx, |ui| {
        dialog::fixed_width(ui, dialog::NARROW);
        dialog::header(ui, "Rename trace", "");
        let Some(rename) = pane.rename.as_mut() else {
            return;
        };
        let edit = dialog::field(ui, "Name", |ui| dialog::text_field(ui, &mut rename.text));
        edit.request_focus();
        if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            apply = true;
        }
        dialog::actions(ui, |ui| {
            if dialog::primary(ui, true, "Rename").clicked() {
                apply = true;
            }
            if dialog::secondary(ui, "Cancel").clicked() {
                cancel = true;
            }
        });
    });
    if modal.should_close() {
        cancel = true;
    }
    if apply {
        let field = pane.rename.as_ref().map(|d| d.field);
        let value = pane
            .rename
            .as_ref()
            .map(|d| crate::plotting::plot::rename_value(&d.text));
        if let (Some(field), Some(value)) = (field, value)
            && let Some(trace) = pane.trace_mut(field)
        {
            trace.label_override = value;
        }
        pane.rename = None;
    } else if cancel {
        pane.rename = None;
    }
}

fn take_text_state(pane: &mut PlotPane, field: FieldId) -> (Option<String>, Vec<(i64, f32)>) {
    let filter = pane.text_filters.remove(&field);
    let offsets: Vec<_> = pane
        .text_offsets
        .iter()
        .filter_map(|(&(offset_field, time_us), &offset)| {
            (offset_field == field).then_some((time_us, offset))
        })
        .collect();
    for &(time_us, _) in &offsets {
        pane.text_offsets.remove(&(field, time_us));
    }
    (filter, offsets)
}

fn rerun_ghost_from_removed_trace(
    snapshot: &StoreSnapshot,
    pane: &mut PlotPane,
    trace_index: usize,
) -> Option<GhostTrace> {
    let trace = pane.traces.get(trace_index).cloned()?;
    let field = snapshot
        .fields
        .get(trace.field.index())
        .filter(|field| field.id == trace.field && field.removed)?;
    let topic = snapshot.topic(field.topic)?;
    let source = snapshot.source(topic.entry.source)?;
    if !source.entry.removed || !is_rerun_source(&source.entry.label) {
        return None;
    }
    let (text_filter, text_offsets) = take_text_state(pane, trace.field);
    Some(GhostTrace {
        source: Some(source.entry.label.clone()),
        topic: topic.entry.name.clone(),
        field: field.name.clone(),
        color: trace.color,
        width_px: trace.width_px,
        mode: trace.mode,
        visible: trace.visible,
        text_filter,
        text_offsets,
    })
}

fn resolve_ghost(snapshot: &StoreSnapshot, ghost: &GhostTrace) -> Option<FieldId> {
    match ghost.source.as_deref() {
        Some(source) => resolve_source_field(snapshot, source, &ghost.topic, &ghost.field),
        None => resolve_source_agnostic(snapshot, &ghost.topic, &ghost.field),
    }
}

fn resolve_source_agnostic(
    snapshot: &StoreSnapshot,
    topic_name: &str,
    field_name: &str,
) -> Option<FieldId> {
    let mut found = None;
    for source in snapshot.sources.iter().filter(|s| !s.entry.removed) {
        for topic_id in source.topics.iter().copied() {
            let topic = snapshot.topic(topic_id)?;
            if topic.entry.removed || topic.entry.name != topic_name {
                continue;
            }
            for field in snapshot
                .fields
                .iter()
                .filter(|f| f.topic == topic_id && !f.removed && f.name == field_name)
            {
                if found.is_some() {
                    return None;
                }
                found = Some(field.id);
            }
        }
    }
    found
}

fn resolve_source_field(
    snapshot: &StoreSnapshot,
    source_label: &str,
    topic_name: &str,
    field_name: &str,
) -> Option<FieldId> {
    for source in snapshot
        .sources
        .iter()
        .filter(|source| !source.entry.removed && source.entry.label == source_label)
    {
        for topic_id in source.topics.iter().copied() {
            let topic = snapshot.topic(topic_id)?;
            if topic.entry.removed || topic.entry.name != topic_name {
                continue;
            }
            if let Some(field) = snapshot
                .fields
                .iter()
                .find(|f| f.topic == topic_id && !f.removed && f.name == field_name)
            {
                return Some(field.id);
            }
        }
    }
    None
}

fn is_rerun_source(label: &str) -> bool {
    label.starts_with("script:") || label.starts_with("dataflow:")
}

fn resolve_recreated_rerun_field(snapshot: &StoreSnapshot, old_field: FieldId) -> Option<FieldId> {
    let field = snapshot
        .fields
        .get(old_field.index())
        .filter(|field| field.id == old_field && field.removed)?;
    let topic = snapshot.topic(field.topic)?;
    let source = snapshot.source(topic.entry.source)?;
    let source_label = source.entry.label.as_str();
    let topic_name = topic.entry.name.as_str();
    let field_name = field.name.as_str();
    if !source.entry.removed || !is_rerun_source(source_label) {
        return None;
    }
    resolve_source_field(snapshot, source_label, topic_name, field_name)
}

fn y_unit(snapshot: &StoreSnapshot, pane: &PlotPane) -> Option<String> {
    let field = pane.traces.first()?.field;
    let entry = snapshot
        .fields
        .get(field.index())
        .filter(|f| f.id == field)?;
    let store = snapshot.topic(entry.topic)?.store.as_ref()?;
    store.schema.field_by_name(&entry.name)?.unit.clone()
}

/// Insert `child` at `index` in any container kind (clamped to the child
/// count). `Container::add_child` only appends.
fn insert_child_at(container: &mut egui_tiles::Container, index: usize, child: egui_tiles::TileId) {
    match container {
        egui_tiles::Container::Linear(linear) => {
            let index = index.min(linear.children.len());
            linear.children.insert(index, child);
        }
        egui_tiles::Container::Tabs(tabs) => {
            let index = index.min(tabs.children.len());
            tabs.children.insert(index, child);
        }
        egui_tiles::Container::Grid(grid) => grid.insert_at(index, child),
    }
}

fn ordered_pair(
    existing: egui_tiles::TileId,
    new_pane: egui_tiles::TileId,
    before: bool,
) -> Vec<egui_tiles::TileId> {
    if before {
        vec![new_pane, existing]
    } else {
        vec![existing, new_pane]
    }
}

fn fields_from_removed_tile(tile: egui_tiles::Tile<Pane>) -> Vec<FieldId> {
    match tile {
        egui_tiles::Tile::Pane(Pane::Plot(pane)) => pane.fields().collect(),
        egui_tiles::Tile::Pane(Pane::Scene3D(_) | Pane::Image(_))
        | egui_tiles::Tile::Container(_) => Vec::new(),
    }
}

fn first_visible_vehicle(poses: &[Option<vehicle::Pose>]) -> Option<usize> {
    poses.iter().position(Option::is_some)
}

fn tracked_vehicle_picker(
    ui: &mut egui::Ui,
    scene_rect: egui::Rect,
    pane: &mut Scene3dPane,
    vehicles: &[vehicle::VehicleConfig],
) {
    let id = ui.make_persistent_id("scene-tracked-vehicle");
    egui::Area::new(id)
        .order(egui::Order::Background)
        .fixed_pos(scene_rect.min + egui::vec2(8.0, 8.0))
        .show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.weak("Track");
                    let selected = pane
                        .tracked_vehicle
                        .and_then(|i| vehicles.get(i).map(|v| v.label.as_str()))
                        .unwrap_or("Vehicle");
                    egui::ComboBox::from_id_salt("scene-tracked-vehicle-combo")
                        .selected_text(selected)
                        .show_ui(ui, |ui| {
                            if vehicles.is_empty() {
                                ui.weak(crate::ui::empty::no_items("vehicles"));
                            }
                            for (i, vehicle) in vehicles.iter().enumerate() {
                                let label = if vehicle.show {
                                    vehicle.label.clone()
                                } else {
                                    format!("{} (hidden)", vehicle.label)
                                };
                                ui.selectable_value(&mut pane.tracked_vehicle, Some(i), label);
                            }
                        });
                });
            });
        });
}

/// Which scene-overlay button was clicked this frame.
#[derive(Default)]
struct SceneOverlayClicks {
    vehicle_config: bool,
    scene_settings: bool,
    toggle_trail: bool,
    export_kml: bool,
}

const GEAR_TOOLTIP: &str = "Configure vehicles. Right-click for 3D view settings";

fn trail_mode_button(mode: TrailMode) -> (egui::ImageSource<'static>, &'static str) {
    match mode {
        TrailMode::ToPlayhead => (
            crate::ui::icons::route_to_playhead(),
            "Trails: up to playhead",
        ),
        TrailMode::VisibleWindow => (crate::ui::icons::route_window(), "Trails: visible window"),
        TrailMode::Full => (crate::ui::icons::route(), "Trails: full path"),
    }
}

fn scene_overlay_buttons(
    ui: &mut egui::Ui,
    scene_rect: egui::Rect,
    trail_mode: TrailMode,
) -> SceneOverlayClicks {
    let id = ui.make_persistent_id("scene-overlay-buttons");
    let mut clicks = SceneOverlayClicks::default();
    egui::Area::new(id)
        .order(egui::Order::Background)
        .fixed_pos(scene_rect.right_top() + egui::vec2(-8.0, 8.0))
        .pivot(egui::Align2::RIGHT_TOP)
        .show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.horizontal(|ui| {
                    let gear =
                        components::icon_button(ui, crate::ui::icons::gear(), GEAR_TOOLTIP, false);
                    clicks.vehicle_config = gear.clicked();
                    clicks.scene_settings = gear.secondary_clicked();
                    let (trail_icon, trail_tooltip) = trail_mode_button(trail_mode);
                    clicks.toggle_trail =
                        components::icon_button(ui, trail_icon, trail_tooltip, false).clicked();
                    clicks.export_kml = components::icon_button(
                        ui,
                        crate::ui::icons::earth(),
                        "Export trajectories to KML",
                        false,
                    )
                    .clicked();
                });
            });
        });
    clicks
}

/// A 16px menu icon tinted to the current text colour (the bundled SVGs are
/// authored white, so the tint multiply colours them).
fn menu_icon(ui: &egui::Ui, src: egui::ImageSource<'static>) -> egui::Image<'static> {
    egui::Image::new(src)
        .fit_to_exact_size(egui::vec2(16.0, 16.0))
        .tint(ui.visuals().text_color())
}

fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    const GIB: f64 = MIB * 1024.0;
    let b = bytes as f64;
    if b >= GIB {
        format!("{:.2} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.2} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.1} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests;
