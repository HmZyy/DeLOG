use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, Mutex};

use delog_cache::{CacheManager, GapBehavior, TraceCache, TraceGeometry};
use delog_core::identity::FieldId;
use delog_core::metrics::MetricsRegistry;
use delog_render::{
    BufferManager, GAP_CONNECT, GAP_CUT, GAP_DOTTED, GAP_FORCE_DASH, GpuErrorHub, Grid3dPipeline,
    GridUniform, LinePipeline, MAP_TILE_CAPACITY, MapTileDrawGroups, MapTilePipeline,
    MapTileUniform, MapTileUpload, MeshGpu, MeshPipeline, MeshUniform, MinMaxColPipeline,
    PlotUniform, RenderContext, ScatterPipeline, Scene3dTarget, SkyPipeline, SkyUniform,
    StepPipeline, Traj3dPipeline, Traj3dUniform, UniformRing, UploadStat,
};
use eframe::{egui_wgpu, wgpu};

use crate::config::settings::{GapMode, RenderTuning, Scene3dSettings};
use crate::map::provider::{MapProviderId, TileId};
use crate::map::worker::{MapScopeId, ReadyTile};
use crate::plotting::compare::CompareMode;
use crate::plotting::plot::{PlotPane, TraceMode, ViewX};
use crate::scene3d::camera::OrbitCamera;
use crate::scene3d::models;
use crate::scene3d::vehicle::ModelKind;

#[derive(Clone, Debug)]
pub struct MapTileSelection {
    pub scope: MapScopeId,
    pub epoch: u64,
    pub provider: MapProviderId,
    pub generation: u64,
    /// Exactly the tiles visible in the current camera footprint, in priority order.
    pub current_tiles: Vec<(TileId, i32)>,
    pub enabled: bool,
}

pub struct VehicleDraw<'a> {
    pub key: u32,
    pub model: Option<&'a ModelKind>,
    pub model_matrix: [[f32; 4]; 4],
    pub normal_matrix: [[f32; 4]; 4],
    pub color: [f32; 4],
    pub path_color: [f32; 4],
    /// Render-space `[x,y,z]` trajectory points; NaN = gap. Full resident path.
    pub trajectory: &'a [[f32; 3]],
    pub trajectory_transform: glam::DMat4,
    /// Build-time config generation; a mismatch forces a full re-upload, a match
    /// lets a grown path upload only its appended tail.
    pub traj_generation: u64,
    /// Points to draw this frame (within trajectory len); the rest stays resident.
    pub visible: std::ops::Range<u32>,
}

/// Plot rect + data window shared by the GPU and the egui axes so labels line
/// up with the rendered lines.
#[derive(Clone, Copy)]
pub struct PaneView {
    pub rect: egui::Rect,
    pub x_range: (f32, f32),
    pub y_range: (f64, f64),
}

/// A trace prepared for the synchronization preview. The cached samples keep
/// their committed effective times; `preview_delta_us` is applied only by the
/// plot uniform.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PreparedYRange {
    pub origin: f64,
    pub min: f64,
    pub max: f64,
}

impl PreparedYRange {
    pub fn new(origin: f64, min: f64, max: f64) -> Option<Self> {
        (origin.is_finite() && min.is_finite() && max.is_finite() && max >= min).then_some(Self {
            origin,
            min,
            max,
        })
    }

    pub fn padded(self) -> Self {
        let Some((min, max)) = padded_relative_range(self.origin, self.min, self.max) else {
            return Self {
                origin: 0.0,
                min: -1.0,
                max: 1.0,
            };
        };
        Self { min, max, ..self }
    }

    pub fn span(self) -> f64 {
        self.max - self.min
    }

    pub fn relative_to(self, origin: f64) -> Option<Self> {
        let offset = self.origin - origin;
        Self::new(origin, offset + self.min, offset + self.max)
    }

    pub fn cache_lower(self, cache_origin: f64) -> f64 {
        (self.origin - cache_origin) + self.min
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SyncTrace {
    pub field: FieldId,
    pub preview_delta_us: i64,
    pub color: [f32; 4],
    /// Semantic-absolute range represented relative to a stable origin.
    pub y_range: PreparedYRange,
    /// Optional normalized vertical lane `(top, bottom)` in the plot callback.
    pub lane: Option<(f32, f32)>,
}

#[derive(Clone, Copy, Debug)]
pub struct GpuBridge {
    available: bool,
    /// True when the render target gamma-encodes the shader's linear output
    /// (sRGB) vs raw write (UNORM); selects the trace-colour conversion.
    srgb_target: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GpuSummary {
    pub buffer_count: usize,
    pub gpu_bytes: u64,
}

impl GpuBridge {
    pub fn from_creation_context(cc: &eframe::CreationContext<'_>) -> Self {
        let Some(render_state) = &cc.wgpu_render_state else {
            return Self {
                available: false,
                srgb_target: false,
            };
        };

        let ctx = RenderContext::new(
            Arc::new(render_state.device.clone()),
            Arc::new(render_state.queue.clone()),
        );
        let srgb_target = render_state.target_format.is_srgb();
        let scene = SceneResources::new(ctx.clone());
        let resources = PlotCallbackResources::new(ctx, render_state.target_format);
        {
            let mut renderer = render_state.renderer.write();
            renderer.callback_resources.insert(resources);
            renderer.callback_resources.insert(scene);
        }

        Self {
            available: true,
            srgb_target,
        }
    }

    pub fn is_available(&self) -> bool {
        self.available
    }

    pub fn begin_plot_frame(&self, frame: &eframe::Frame) {
        if !self.available {
            return;
        }
        let Some(render_state) = frame.wgpu_render_state() else {
            return;
        };
        let mut renderer = render_state.renderer.write();
        if let Some(res) = renderer
            .callback_resources
            .get_mut::<PlotCallbackResources>()
        {
            res.next_uniform_slot = 0;
        }
    }

    pub fn retain_plotted_buffers(&self, frame: &eframe::Frame, plotted: &[FieldId]) {
        if !self.available {
            return;
        }
        let Some(render_state) = frame.wgpu_render_state() else {
            return;
        };
        let mut renderer = render_state.renderer.write();
        if let Some(res) = renderer
            .callback_resources
            .get_mut::<PlotCallbackResources>()
        {
            res.retain_buffers(plotted);
        }
    }

    /// Prepare a private synchronization preview without changing shared plot
    /// state or rebuilding caches with draft source offsets.
    #[allow(clippy::too_many_arguments)]
    pub fn sync_plot_callback(
        &self,
        ui: &egui::Ui,
        frame: &eframe::Frame,
        caches: &mut CacheManager,
        rect: egui::Rect,
        traces: &[SyncTrace],
        view: ViewX,
    ) -> Option<egui::PaintCallback> {
        if !self.available || traces.is_empty() || rect.width() < 2.0 || rect.height() < 2.0 {
            return None;
        }
        let render_state = frame.wgpu_render_state()?;
        let ppp = ui.ctx().pixels_per_point();
        let mut renderer = render_state.renderer.write();
        let res = renderer
            .callback_resources
            .get_mut::<PlotCallbackResources>()?;
        let base_slot = res.next_uniform_slot;
        res.next_uniform_slot += traces.len() as u32;
        res.ensure_uniform_capacity(res.next_uniform_slot);
        let mut items = Vec::with_capacity(traces.len());

        for (index, trace) in traces.iter().enumerate() {
            let Some(cache) = caches.get(trace.field) else {
                continue;
            };
            let shift_s = trace.preview_delta_us as f64 * 1e-6;
            if !shift_s.is_finite() || shift_s < f32::MIN as f64 || shift_s > f32::MAX as f64 {
                continue;
            }
            let shift_s = shift_s as f32;
            let x = sync_x_bounds(view, cache.origin_us);
            let Some((y_scale, y_lower)) = sync_y_axis(trace.y_range, cache.y_origin()) else {
                continue;
            };
            let Some(lane) = trace.lane else {
                continue;
            };
            let lane_height = rect.height() * (lane.1 - lane.0).max(0.0);
            let viewport_px = [(rect.width() * ppp).max(1.0), (lane_height * ppp).max(1.0)];
            let slot = base_slot + index as u32;
            res.uniforms.write(
                slot,
                &PlotUniform::from_view_with_x_shift(
                    x,
                    (0.0, 1.0),
                    viewport_px,
                    1.5,
                    shader_color(trace.color, self.srgb_target),
                    shift_s,
                )
                .with_y_axis(y_scale, y_lower),
            );
            if cache.xy.len() < 4 {
                continue;
            }
            res.buffers.sync(trace.field, &cache.xy, false);
            items.push(DrawItem {
                field: trace.field,
                slot,
                kind: DrawKind::SyncLine {
                    samples: (cache.xy.len() / 2) as u32,
                },
                lane: Some(lane),
            });
        }
        (!items.is_empty())
            .then(|| egui_wgpu::Callback::new_paint_callback(rect, ScenePaintCallback { items }))
    }

    /// Drop map state belonging to 3D panes that no longer exist in the
    /// workspace. Call before rendering any scene panes for the frame.
    pub fn retain_map_scopes(&self, frame: &eframe::Frame, live: &[MapScopeId]) {
        if !self.available {
            return;
        }
        let Some(render_state) = frame.wgpu_render_state() else {
            return;
        };
        let mut renderer = render_state.renderer.write();
        if let Some(res) = renderer.callback_resources.get_mut::<SceneResources>() {
            res.retain_map_scopes(live);
        }
    }

    /// Whether the exact current selection has imagery resident for drawing.
    pub fn map_selection_has_current_imagery(
        &self,
        frame: &eframe::Frame,
        selection: &MapTileSelection,
    ) -> bool {
        if !self.available {
            return false;
        }
        let Some(render_state) = frame.wgpu_render_state() else {
            return false;
        };
        let renderer = render_state.renderer.read();
        renderer
            .callback_resources
            .get::<SceneResources>()
            .is_some_and(|resources| resources.selection_has_current_imagery(selection))
    }

    /// Call once per frame.
    pub fn drain_gpu_errors(&self, frame: &eframe::Frame) -> Vec<String> {
        if !self.available {
            return Vec::new();
        }
        let Some(render_state) = frame.wgpu_render_state() else {
            return Vec::new();
        };
        let renderer = render_state.renderer.read();
        let Some(res) = renderer.callback_resources.get::<PlotCallbackResources>() else {
            return Vec::new();
        };
        res.errors.lock().unwrap().drain(res.ctx.device())
    }

    pub fn field_gpu_bytes(&self, frame: &eframe::Frame, field: FieldId) -> u64 {
        if !self.available {
            return 0;
        }
        let Some(render_state) = frame.wgpu_render_state() else {
            return 0;
        };
        let renderer = render_state.renderer.read();
        let Some(res) = renderer.callback_resources.get::<PlotCallbackResources>() else {
            return 0;
        };
        res.buffers
            .field_mem(field)
            .gpu
            .saturating_add(res.col_buffers.field_mem(field).gpu)
            .saturating_add(res.win_buffers.field_mem(field).gpu)
    }

    pub fn summary(&self, frame: &eframe::Frame) -> GpuSummary {
        if !self.available {
            return GpuSummary::default();
        }
        let Some(render_state) = frame.wgpu_render_state() else {
            return GpuSummary::default();
        };
        let renderer = render_state.renderer.read();
        let Some(res) = renderer.callback_resources.get::<PlotCallbackResources>() else {
            return GpuSummary::default();
        };
        GpuSummary {
            buffer_count: res.buffers.buffer_count()
                + res.col_buffers.buffer_count()
                + res.win_buffers.buffer_count(),
            gpu_bytes: res
                .buffers
                .total_gpu_bytes()
                .saturating_add(res.col_buffers.total_gpu_bytes())
                .saturating_add(res.win_buffers.total_gpu_bytes()),
        }
    }

    /// The caller supplies the X/Y ranges so the egui axes share them exactly.
    #[allow(clippy::too_many_arguments)]
    pub fn render_pane(
        &self,
        ui: &mut egui::Ui,
        frame: &eframe::Frame,
        caches: &mut CacheManager,
        pane: &PlotPane,
        view: PaneView,
        tuning: crate::config::settings::RenderTuning,
        metrics: &Arc<MetricsRegistry>,
    ) {
        let plot_rect = view.rect;
        if !self.available || plot_rect.width() < 2.0 || plot_rect.height() < 2.0 {
            return;
        }
        let Some(render_state) = frame.wgpu_render_state() else {
            return;
        };

        let ppp = ui.ctx().pixels_per_point();
        let viewport_px = pane_viewport_px(plot_rect, ppp);
        let (x0, x1) = view.x_range;
        let (y0, y1) = view.y_range;

        let mut items = Vec::new();
        let mut upload_bytes = 0u64;
        let mut full_uploads = 0u64;
        {
            let mut renderer = render_state.renderer.write();
            let Some(res) = renderer
                .callback_resources
                .get_mut::<PlotCallbackResources>()
            else {
                return;
            };
            let scope = GpuErrorHub::open(res.ctx.device());
            if res.metrics.is_none() {
                res.metrics = Some(Arc::clone(metrics));
            }
            let dotted = tuning.gap_mode == GapMode::Dotted;
            // Connect and Dotted both draw a bridge across gaps in the decimated
            // path (solid vs dashed); Cut leaves them blank.
            let bridged = tuning.gap_mode != GapMode::Cut;
            let slots_per_trace: u32 = if bridged { 2 } else { 1 };
            let base_slot = res.next_uniform_slot;
            res.next_uniform_slot += pane.traces.len() as u32 * slots_per_trace;
            res.ensure_uniform_capacity(res.next_uniform_slot);
            let plot_w = viewport_px[0];

            for (slot, trace) in pane.visible_traces().enumerate() {
                let slot = base_slot + slot as u32 * slots_per_trace;
                let Some(cache) = caches.get(trace.field) else {
                    continue;
                };
                let gap_mode = trace_gap_mode(trace.mode, tuning.gap_mode);
                let gap_threshold = if cache.median_dt <= 0.0 {
                    0.0
                } else {
                    tuning.gap_factor * cache.median_dt
                };
                let y_span = (y1 - y0).max(f64::MIN_POSITIVE);
                let y_scale = (2.0 / y_span) as f32;
                let y_min = (y0 - cache.y_origin()) as f32;
                res.uniforms.write(
                    slot,
                    &PlotUniform::from_view(
                        (x0, x1),
                        (0.0, 1.0),
                        viewport_px,
                        trace.width_px,
                        shader_color(trace.color, self.srgb_target),
                    )
                    .with_y_axis(y_scale, y_min)
                    .with_aa(tuning.line_aa_px)
                    .with_gap(gap_mode_u32(gap_mode), gap_threshold),
                );
                if bridged && trace.mode == TraceMode::Line {
                    let bridge_mode = if dotted { GAP_FORCE_DASH } else { GAP_CONNECT };
                    res.uniforms.write(
                        slot + 1,
                        &PlotUniform::from_view(
                            (x0, x1),
                            (0.0, 1.0),
                            viewport_px,
                            trace.width_px,
                            shader_color(trace.color, self.srgb_target),
                        )
                        .with_y_axis(y_scale, y_min)
                        .with_aa(tuning.line_aa_px)
                        .with_gap(bridge_mode, 0.0),
                    );
                }

                let kind = match trace.mode {
                    TraceMode::Line => {
                        // Decimate when the window packs > decimate_threshold samples/px.
                        let (a, b) = cache.index_range(x0, x1);
                        let visible = b.saturating_sub(a) as f32;
                        if plot_w >= 1.0 && visible / plot_w > tuning.decimate_threshold {
                            let width = plot_w as usize;
                            // Empty-column runs spanning at most the gap threshold
                            // are slow sampling, not missing data; bridge them.
                            let max_bridge_run = if gap_threshold <= 0.0 {
                                usize::MAX
                            } else {
                                (gap_threshold * width as f32 / (x1 - x0)) as usize
                            };
                            // Skip the per-frame decimation + upload when the same
                            // view over unchanged data already produced the
                            // resident columns (static/paused views go ~free).
                            let key = ColKey {
                                x0: x0.to_bits(),
                                x1: x1.to_bits(),
                                width: width as u32,
                                mode: gap_mode_u32(tuning.gap_mode),
                                threshold: gap_threshold.to_bits(),
                                len: cache.samples(),
                            };
                            if res.col_params.get(&trace.field) != Some(&key) {
                                let cols = cache.minmax_columns(x0, x1, width, max_bridge_run);
                                let stat = res.col_buffers.sync(trace.field, &cols, true);
                                upload_bytes += stat.bytes;
                                full_uploads += stat.full_upload as u64;
                                res.col_params.insert(trace.field, key);
                                if bridged {
                                    let bxy = cache.dotted_bridge_xy(x0, x1, &cols);
                                    if bxy.is_empty() {
                                        res.bridge_buffers.remove(trace.field);
                                    } else {
                                        res.bridge_buffers.sync(trace.field, &bxy, true);
                                    }
                                }
                            }
                            DrawKind::Columns {
                                count: width as u32,
                            }
                        } else {
                            let stat = res.sync_window(
                                trace.field,
                                cache,
                                (x0, x1),
                                gap_mode,
                                gap_threshold,
                            );
                            upload_bytes += stat.bytes;
                            full_uploads += stat.full_upload as u64;
                            DrawKind::Line {
                                samples: res.win_buffers.samples(trace.field) as u32,
                            }
                        }
                    }
                    TraceMode::Scatter => {
                        res.buffers.sync(trace.field, &cache.xy, false);
                        DrawKind::Scatter {
                            samples: res.buffers.samples(trace.field) as u32,
                        }
                    }
                    TraceMode::Step => {
                        let stat =
                            res.sync_window(trace.field, cache, (x0, x1), gap_mode, gap_threshold);
                        upload_bytes += stat.bytes;
                        full_uploads += stat.full_upload as u64;
                        DrawKind::Step {
                            samples: res.win_buffers.samples(trace.field) as u32,
                        }
                    }
                };

                if kind.is_drawable() {
                    items.push(DrawItem {
                        field: trace.field,
                        slot,
                        kind,
                        lane: None,
                    });
                    if bridged && matches!(kind, DrawKind::Columns { .. }) {
                        let bridge = DrawKind::Bridge {
                            samples: res.bridge_buffers.samples(trace.field) as u32,
                        };
                        if bridge.is_drawable() {
                            items.push(DrawItem {
                                field: trace.field,
                                slot: slot + 1,
                                kind: bridge,
                                lane: None,
                            });
                        }
                    }
                    if matches!(kind, DrawKind::Line { .. }) {
                        let points = DrawKind::Points {
                            samples: res.iso_buffers.samples(trace.field) as u32,
                        };
                        if points.is_drawable() {
                            items.push(DrawItem {
                                field: trace.field,
                                slot,
                                kind: points,
                                lane: None,
                            });
                        }
                    }
                }
            }
            res.errors.get_mut().unwrap().close(scope);
        }

        if upload_bytes > 0 {
            metrics.record("upload_bytes", upload_bytes as f32);
        }
        if full_uploads > 0 {
            metrics.add("gpu_full_uploads", full_uploads);
        }

        if items.is_empty() {
            return;
        }
        ui.painter().add(egui_wgpu::Callback::new_paint_callback(
            plot_rect,
            ScenePaintCallback { items },
        ));
    }

    /// The offscreen pass is submitted on our own queue during `update()`, so
    /// the texture is ready before eframe paints this frame.
    #[allow(clippy::too_many_arguments)]
    pub fn render_scene(
        &self,
        frame: &eframe::Frame,
        ui: &egui::Ui,
        rect: egui::Rect,
        camera: &OrbitCamera,
        scene3d: Scene3dSettings,
        map_selection: MapTileSelection,
        ready_tiles: &[ReadyTile],
        vehicles: &[VehicleDraw],
        metrics: &Arc<MetricsRegistry>,
    ) -> Option<egui::TextureId> {
        if !self.available {
            return None;
        }
        let render_state = frame.wgpu_render_state()?;
        let ppp = ui.ctx().pixels_per_point();
        let px_w = (rect.width() * ppp).round().max(1.0) as u32;
        let px_h = (rect.height() * ppp).round().max(1.0) as u32;
        let device = render_state.device.clone();
        let mut renderer = {
            let _t = metrics.scope("scene_lock");
            render_state.renderer.write()
        };

        // Clone the resolved view to end the resource borrow, so the
        // texture-registration below can borrow the renderer mutably.
        let (view, resized, existing) = {
            let res = renderer.callback_resources.get_mut::<SceneResources>()?;
            let resized = res.target.width() != px_w || res.target.height() != px_h;
            if resized {
                let _t = metrics.scope("scene_resize");
                res.target.resize(px_w, px_h);
            }

            let uniform_timer = metrics.scope("scene_uniforms");
            // f64 inverse: f32 is ill-conditioned far from the origin and crawls the grid.
            let (vp, inv) = camera
                .view_proj_and_inverse(px_w as f32 / px_h as f32, scene3d.resolved_far_clip_m());
            let vp_cols = vp.to_cols_array_2d();
            let (fade_start, fade_end) = scene3d.resolved_fog_m();
            // Level tracks height above the y=0 ground so orbiting low doesn't shimmer
            // into a fine mesh; lod lets the shader draw three decades at once.
            let (level, lod) = scene3d.resolved_grid(camera.eye().y);
            res.grid.set_uniform(
                &res.ctx,
                &GridUniform::new(
                    vp_cols,
                    inv.to_cols_array_2d(),
                    camera.eye().to_array(),
                    level,
                    fade_start,
                    fade_end,
                    scene3d.fog_enabled,
                    lod,
                )
                .with_opacity(scene3d.resolved_grid_opacity()),
            );
            res.ctx.queue().write_buffer(
                &res.axis_gizmo.uniform,
                0,
                bytemuck::bytes_of(&Traj3dUniform::new(vp_cols, res.axis_gizmo.color)),
            );
            let sky_on = scene3d.show_sky;
            if sky_on {
                res.sky
                    .set_uniform(&res.ctx, &SkyUniform::new(inv.to_cols_array_2d()));
            }
            drop(uniform_timer);
            {
                let _t = metrics.scope("scene_veh_prep");
                res.prepare_vehicles(vp_cols, camera.eye().to_array(), vehicles);
            }
            if res.metrics.is_none() {
                res.metrics = Some(Arc::clone(metrics));
                res.map_tiles.set_metrics(Arc::clone(metrics));
            }
            let uploads_before = res.map_tiles.upload_count();
            let allocs_before = res.map_tiles.allocation_count();
            let map_timer = metrics.scope("scene_map_prep");
            let visible_map_tiles = res.prepare_map_tiles(
                MapTileUniform::new(
                    vp_cols,
                    camera.eye().to_array(),
                    tile_fog_rgb(sky_on),
                    scene3d.fog_enabled.then(|| scene3d.resolved_fog_m()),
                ),
                &map_selection,
                ready_tiles,
            );
            drop(map_timer);
            metrics.record(
                "map_tile_uploads",
                (res.map_tiles.upload_count() - uploads_before) as f32,
            );
            metrics.record(
                "map_tile_allocs",
                (res.map_tiles.allocation_count() - allocs_before) as f32,
            );
            metrics.record(
                "map_tiles_resident",
                res.map_tiles.resident_tile_count() as f32,
            );

            let encode_timer = metrics.scope("scene_encode");
            let clear = wgpu::Color {
                r: f64::from(SCENE_CLEAR_RGB[0]),
                g: f64::from(SCENE_CLEAR_RGB[1]),
                b: f64::from(SCENE_CLEAR_RGB[2]),
                a: 1.0,
            };
            let mut enc =
                res.ctx
                    .device()
                    .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                        label: Some("delog-scene-encoder"),
                    });
            {
                let mut pass = res.target.begin_pass(&mut enc, clear);
                if sky_on {
                    res.sky.draw(&mut pass);
                }
                res.map_tiles.draw_visible(&mut pass, &visible_map_tiles);
                if scene3d.show_grid {
                    res.grid.draw(&mut pass);
                }
                if scene3d.show_axes {
                    res.traj
                        .draw(&mut pass, &res.axis_gizmo.bind, 0..res.axis_gizmo.count);
                }
                res.draw_vehicles(&mut pass, vehicles);
            }
            drop(encode_timer);
            {
                let _t = metrics.scope("scene_submit");
                res.ctx.queue().submit([enc.finish()]);
            }
            (res.target.resolve_view().clone(), resized, res.texture_id)
        };

        let texture_timer = metrics.scope("scene_texture");
        let id = match existing {
            Some(id) => {
                if resized {
                    renderer.update_egui_texture_from_wgpu_texture(
                        &device,
                        &view,
                        wgpu::FilterMode::Linear,
                        id,
                    );
                }
                id
            }
            None => renderer.register_native_texture(&device, &view, wgpu::FilterMode::Linear),
        };
        if existing != Some(id) {
            renderer
                .callback_resources
                .get_mut::<SceneResources>()?
                .texture_id = Some(id);
        }
        drop(texture_timer);
        Some(id)
    }
}

pub fn visible_y_range(
    caches: &mut CacheManager,
    pane: &PlotPane,
    x0: f32,
    x1: f32,
    tuning: RenderTuning,
) -> (f64, f64) {
    let mut min = f64::INFINITY;
    let mut max = f64::NEG_INFINITY;
    for trace in pane.visible_traces() {
        if let Some(cache) = caches.get(trace.field) {
            let geometry = match trace.mode {
                TraceMode::Line => TraceGeometry::Linear,
                TraceMode::Scatter => TraceGeometry::Points,
                TraceMode::Step => TraceGeometry::Step,
            };
            let gap_threshold = if cache.median_dt <= 0.0 {
                0.0
            } else {
                tuning.gap_factor * cache.median_dt
            };
            let gaps = match trace_gap_mode(trace.mode, tuning.gap_mode) {
                GapMode::Connect => GapBehavior::Connect,
                GapMode::Cut => GapBehavior::Cut {
                    threshold: gap_threshold,
                },
                GapMode::Dotted => GapBehavior::Dotted {
                    threshold: gap_threshold,
                },
            };
            let mm = cache.visible_y_range(x0, x1, geometry, gaps);
            if mm.is_finite() {
                let origin = cache.y_origin();
                min = min.min(mm.min as f64 + origin);
                max = max.max(mm.max as f64 + origin);
            }
        }
    }
    if !(min.is_finite() && max.is_finite()) {
        return (-1.0, 1.0);
    }
    padded_y_range(min, max)
}

pub fn padded_y_range(min: f64, max: f64) -> (f64, f64) {
    padded_relative_range(0.0, min, max).unwrap_or((-1.0, 1.0))
}

const MIN_DRAWABLE_SPAN: f64 = 1e-36;
const ROUNDING_STEPS: f64 = 8.0;

fn padded_relative_range(origin: f64, min: f64, max: f64) -> Option<(f64, f64)> {
    if !min.is_finite() || !max.is_finite() || max < min {
        return None;
    }
    let span = max - min;
    if !span.is_finite() {
        return None;
    }
    let magnitude = (origin + min).abs().max((origin + max).abs()).min(1.0);
    let padded = if span <= (ROUNDING_STEPS * f64::EPSILON * magnitude).max(MIN_DRAWABLE_SPAN) {
        (min - 1.0, max + 1.0)
    } else {
        let pad = span * 0.05;
        (min - pad, max + pad)
    };
    (padded.0.is_finite() && padded.1.is_finite() && padded.1 > padded.0).then_some(padded)
}

fn sync_y_axis(range: PreparedYRange, cache_origin: f64) -> Option<(f32, f32)> {
    let span = range.span();
    let scale = (2.0 / span) as f32;
    let lower = range.cache_lower(cache_origin) as f32;
    (span.is_finite() && span > 0.0 && scale.is_finite() && lower.is_finite())
        .then_some((scale, lower))
}

/// sRGB target gamma-encodes the shader output, so emit linear; UNORM writes
/// raw, so emit sRGB as-is. Keeps the trace identical to its legend swatch.
fn shader_color(srgb: [f32; 4], srgb_target: bool) -> [f32; 4] {
    if srgb_target {
        [
            srgb_to_linear(srgb[0]),
            srgb_to_linear(srgb[1]),
            srgb_to_linear(srgb[2]),
            srgb[3],
        ]
    } else {
        srgb
    }
}

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

#[derive(Clone, Copy)]
enum DrawKind {
    Line {
        samples: u32,
    },
    /// Synchronization preview using the full resident trace buffer.
    SyncLine {
        samples: u32,
    },
    Scatter {
        samples: u32,
    },
    Step {
        samples: u32,
    },
    /// `count` per-pixel min/max columns.
    Columns {
        count: u32,
    },
    /// Dotted-gap bridge segments, drawn through the line pipeline.
    Bridge {
        samples: u32,
    },
    /// Gap-isolated samples, drawn through the scatter pipeline so they stay
    /// visible when every adjacent segment is cut.
    Points {
        samples: u32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PipelineKind {
    Line,
    Scatter,
    Step,
    Columns,
}

fn line_window_xy(xy: &[f32], a: usize, b: usize) -> Vec<f32> {
    let samples = xy.len() / 2;
    let a = a.min(samples);
    let b = b.min(samples);
    if a >= b {
        return Vec::new();
    }
    let mut out = Vec::with_capacity((b - a) * 2);
    for p in xy[2 * a..2 * b].chunks_exact(2) {
        if p[0].is_finite() && p[1].is_finite() {
            out.extend_from_slice(p);
        }
    }
    out
}

/// Samples of a NaN-stripped window whose x-distance to BOTH neighbours
/// exceeds `threshold` (or that have no neighbour). The line shader cuts every
/// segment touching such a sample, so without a point draw the data would be
/// invisible. Threshold 0 means delta detection is off: nothing is isolated.
fn isolated_points_xy(xy: &[f32], threshold: f32) -> Vec<f32> {
    if threshold <= 0.0 {
        return Vec::new();
    }
    let n = xy.len() / 2;
    let mut out = Vec::new();
    for i in 0..n {
        let gap_left = i == 0 || xy[2 * i] - xy[2 * (i - 1)] > threshold;
        let gap_right = i + 1 == n || xy[2 * (i + 1)] - xy[2 * i] > threshold;
        if gap_left && gap_right {
            out.extend_from_slice(&[xy[2 * i], xy[2 * i + 1]]);
        }
    }
    out
}

fn pane_viewport_px(rect: egui::Rect, ppp: f32) -> [f32; 2] {
    let px = |v: f32| (v * ppp).round();
    [
        (px(rect.max.x) - px(rect.min.x)).max(1.0),
        (px(rect.max.y) - px(rect.min.y)).max(1.0),
    ]
}

fn trace_gap_mode(trace: TraceMode, mode: GapMode) -> GapMode {
    match trace {
        TraceMode::Step => GapMode::Connect,
        TraceMode::Line | TraceMode::Scatter => mode,
    }
}

fn gap_mode_u32(mode: GapMode) -> u32 {
    match mode {
        GapMode::Connect => GAP_CONNECT,
        GapMode::Cut => GAP_CUT,
        GapMode::Dotted => GAP_DOTTED,
    }
}

/// Consecutive same-pipeline runs in draw order (one `set_pipeline` each).
/// Order-preserving so trace overlap (z-order) is unchanged.
fn pipeline_runs(kinds: impl Iterator<Item = PipelineKind>) -> Vec<(PipelineKind, u32)> {
    let mut runs: Vec<(PipelineKind, u32)> = Vec::new();
    for kind in kinds {
        match runs.last_mut() {
            Some((last, count)) if *last == kind => *count += 1,
            _ => runs.push((kind, 1)),
        }
    }
    runs
}

impl DrawKind {
    fn pipeline(self) -> PipelineKind {
        match self {
            DrawKind::Line { .. } | DrawKind::SyncLine { .. } => PipelineKind::Line,
            DrawKind::Scatter { .. } => PipelineKind::Scatter,
            DrawKind::Step { .. } => PipelineKind::Step,
            DrawKind::Columns { .. } => PipelineKind::Columns,
            DrawKind::Bridge { .. } => PipelineKind::Line,
            DrawKind::Points { .. } => PipelineKind::Scatter,
        }
    }

    fn is_drawable(self) -> bool {
        match self {
            DrawKind::Line { samples } | DrawKind::SyncLine { samples } => samples >= 2,
            DrawKind::Scatter { samples } => samples >= 1,
            DrawKind::Step { samples } => samples >= 2,
            DrawKind::Columns { count } => count >= 1,
            DrawKind::Bridge { samples } => samples >= 2,
            DrawKind::Points { samples } => samples >= 1,
        }
    }
}

struct DrawItem {
    field: FieldId,
    slot: u32,
    kind: DrawKind,
    lane: Option<(f32, f32)>,
}

struct PlotCallbackResources {
    ctx: RenderContext,
    line: LinePipeline,
    scatter: ScatterPipeline,
    step: StepPipeline,
    minmax: MinMaxColPipeline,
    /// Interleaved `[x,y]` trace buffers (full path).
    buffers: BufferManager,
    /// `[x,min,max]` column buffers (decimated path).
    col_buffers: BufferManager,
    /// Interleaved `[x,y]` buffers holding only the visible window per field
    /// (raw `Line` path); sized to what's on screen, not the full trace.
    win_buffers: BufferManager,
    /// NaN-separated dotted-gap bridge segments per field (Dotted mode only).
    bridge_buffers: BufferManager,
    /// Gap-isolated samples per field, drawn as points (Cut/Dotted raw path).
    iso_buffers: BufferManager,
    uniforms: UniformRing,
    next_uniform_slot: u32,
    line_binds: HashMap<FieldId, wgpu::BindGroup>,
    sync_line_binds: HashMap<FieldId, wgpu::BindGroup>,
    scatter_binds: HashMap<FieldId, wgpu::BindGroup>,
    step_binds: HashMap<FieldId, wgpu::BindGroup>,
    col_binds: HashMap<FieldId, wgpu::BindGroup>,
    bridge_binds: HashMap<FieldId, wgpu::BindGroup>,
    iso_binds: HashMap<FieldId, wgpu::BindGroup>,
    /// Memoizes the decimated columns resident in `col_buffers` per field, so a
    /// static view skips the per-frame `minmax_columns` recompute and upload.
    col_params: HashMap<FieldId, ColKey>,
    /// Memoizes the window resident in `win_buffers` per field, so a static view
    /// skips the per-frame slice upload (mirrors `col_params`).
    win_params: HashMap<FieldId, WinKey>,
    /// Mutex only satisfies the `Sync` bound; never contended (render thread only).
    errors: Mutex<GpuErrorHub>,
    metrics: Option<Arc<MetricsRegistry>>,
}

/// Identifies the decimated columns currently resident for a field. A match
/// means the same view over unchanged data, so the GPU buffer is already
/// correct and `minmax_columns` can be skipped entirely.
#[derive(Clone, Copy, PartialEq, Eq)]
struct ColKey {
    x0: u32,
    x1: u32,
    width: u32,
    mode: u32,
    /// Effective gap threshold bits; drives the empty-run bridging cap.
    threshold: u32,
    len: usize,
}

/// Identifies the raw-line sample window currently resident for a field. A
/// match means the same visible window over unchanged data, so the windowed
/// GPU buffer is already correct and the slice upload can be skipped.
#[derive(Clone, Copy, PartialEq, Eq)]
struct WinKey {
    a: usize,
    b: usize,
    len: usize,
    /// Effective gap threshold bits; drives isolated-point extraction.
    threshold: u32,
    mode: u32,
}

impl PlotCallbackResources {
    fn sync_window(
        &mut self,
        field: FieldId,
        cache: &TraceCache,
        (x0, x1): (f32, f32),
        gap_mode: GapMode,
        gap_threshold: f32,
    ) -> UploadStat {
        let (a, b) = cache.finite_window(x0, x1);
        let key = WinKey {
            a,
            b,
            len: cache.samples(),
            threshold: gap_threshold.to_bits(),
            mode: gap_mode_u32(gap_mode),
        };
        if self.win_params.get(&field) == Some(&key) {
            return UploadStat::default();
        }
        let line_xy = line_window_xy(&cache.xy, a, b);
        let stat = self.win_buffers.sync(field, &line_xy, true);
        if line_xy.is_empty() {
            self.win_buffers.remove(field);
        }
        self.win_params.insert(field, key);
        // Only Cut removes gap segments, so only Cut can
        // strand a lone sample; Connect/Dotted keep it on
        // the (solid/dashed) line.
        let iso = if gap_mode == GapMode::Cut {
            isolated_points_xy(&line_xy, gap_threshold)
        } else {
            Vec::new()
        };
        if iso.is_empty() {
            self.iso_buffers.remove(field);
        } else {
            self.iso_buffers.sync(field, &iso, true);
        }
        stat
    }

    fn new(ctx: RenderContext, color_format: wgpu::TextureFormat) -> Self {
        let line = LinePipeline::new(&ctx, color_format);
        let scatter = ScatterPipeline::new(&ctx, color_format);
        let step = StepPipeline::new(&ctx, color_format);
        let minmax = MinMaxColPipeline::new(&ctx, color_format);
        let buffers = BufferManager::new(ctx.clone());
        let col_buffers = BufferManager::new(ctx.clone());
        let win_buffers = BufferManager::new(ctx.clone());
        let bridge_buffers = BufferManager::new(ctx.clone());
        let iso_buffers = BufferManager::new(ctx.clone());
        let uniforms = UniformRing::new(ctx.clone(), 8);
        Self {
            ctx,
            line,
            scatter,
            step,
            minmax,
            buffers,
            col_buffers,
            win_buffers,
            bridge_buffers,
            iso_buffers,
            uniforms,
            next_uniform_slot: 0,
            line_binds: HashMap::new(),
            sync_line_binds: HashMap::new(),
            scatter_binds: HashMap::new(),
            step_binds: HashMap::new(),
            col_binds: HashMap::new(),
            bridge_binds: HashMap::new(),
            iso_binds: HashMap::new(),
            col_params: HashMap::new(),
            win_params: HashMap::new(),
            errors: Mutex::new(GpuErrorHub::new()),
            metrics: None,
        }
    }

    fn ensure_uniform_capacity(&mut self, needed: u32) {
        if needed > self.uniforms.capacity() {
            self.uniforms = UniformRing::new(self.ctx.clone(), needed.next_power_of_two());
        }
    }

    fn retain_buffers(&mut self, plotted: &[FieldId]) {
        let stale: Vec<FieldId> = self
            .buffers
            .fields()
            .chain(self.col_buffers.fields())
            .chain(self.win_buffers.fields())
            .chain(self.bridge_buffers.fields())
            .chain(self.iso_buffers.fields())
            .filter(|f| !plotted.contains(f))
            .collect();
        for field in stale {
            self.buffers.remove(field);
            self.col_buffers.remove(field);
            self.col_params.remove(&field);
            self.win_buffers.remove(field);
            self.win_params.remove(&field);
            self.bridge_buffers.remove(field);
            self.iso_buffers.remove(field);
        }
    }
}

struct SceneTraj {
    uniform: wgpu::Buffer,
    /// Holds the only reference to the points buffer, keeping it alive.
    bind: wgpu::BindGroup,
    count: u32,
    color: [f32; 4],
}

struct VehicleGpu {
    mesh_uniform: wgpu::Buffer,
    mesh_bind: wgpu::BindGroup,
    traj_points: wgpu::Buffer,
    traj_capacity: u32,
    traj_count: u32,
    /// Config generation of the resident points; a mismatch forces a full
    /// re-upload, a match lets a longer path upload only its appended tail.
    traj_generation: u64,
    traj_uniform: wgpu::Buffer,
    traj_bind: wgpu::BindGroup,
}

pub const SCENE_CLEAR_RGB: [f32; 3] = [0.07, 0.078, 0.10];

pub fn tile_fog_rgb(sky_enabled: bool) -> [f32; 3] {
    if sky_enabled {
        delog_render::HORIZON_RGB
    } else {
        SCENE_CLEAR_RGB
    }
}

struct SceneResources {
    ctx: RenderContext,
    target: Scene3dTarget,
    sky: SkyPipeline,
    grid: Grid3dPipeline,
    map_tiles: MapTilePipeline,
    map_tile_cache: HashMap<MapScopeId, HashMap<u64, ReadyTile>>,
    map_tile_selections: HashMap<MapScopeId, MapTileSelection>,
    map_tile_resident_signatures: HashMap<u64, u64>,
    map_tile_last_seen: HashMap<u64, u64>,
    map_tile_clock: u64,
    map_tile_epoch: u64,
    traj: Traj3dPipeline,
    mesh: MeshPipeline,
    /// Decoded meshes by model kind (lazy; built on first use).
    model_cache: HashMap<ModelKind, MeshGpu>,
    vehicles: HashMap<u32, VehicleGpu>,
    /// Vertical world Y-axis line (the up axis the ground grid can't draw).
    axis_gizmo: SceneTraj,
    texture_id: Option<egui::TextureId>,
    metrics: Option<Arc<MetricsRegistry>>,
}

impl SceneResources {
    fn new(ctx: RenderContext) -> Self {
        // Start at 1×1; the first `render_scene` resizes to the pane.
        let target = Scene3dTarget::new(ctx.clone(), 1, 1);
        let sky = SkyPipeline::new(
            &ctx,
            target.color_format(),
            target.depth_format(),
            target.sample_count(),
        );
        let grid = Grid3dPipeline::new(
            &ctx,
            target.color_format(),
            target.depth_format(),
            target.sample_count(),
        );
        let map_tiles = MapTilePipeline::new(
            &ctx,
            target.color_format(),
            target.depth_format(),
            target.sample_count(),
        );
        let traj = Traj3dPipeline::new(
            &ctx,
            target.color_format(),
            target.depth_format(),
            target.sample_count(),
        );
        let mesh = MeshPipeline::new(
            &ctx,
            target.color_format(),
            target.depth_format(),
            target.sample_count(),
        );

        // Vertical Y (Up) axis, green - completes the axes gizmo.
        let y_axis = vec![[0.0, 0.0, 0.0], [0.0, 12.0, 0.0]];
        let axis_gizmo = SceneTraj::new(&ctx, &traj, &y_axis, [0.25, 0.9, 0.3, 1.0]);

        Self {
            ctx,
            target,
            sky,
            grid,
            map_tiles,
            map_tile_cache: HashMap::new(),
            map_tile_selections: HashMap::new(),
            map_tile_resident_signatures: HashMap::new(),
            map_tile_last_seen: HashMap::new(),
            map_tile_clock: 0,
            map_tile_epoch: 0,
            traj,
            mesh,
            model_cache: HashMap::new(),
            vehicles: HashMap::new(),
            axis_gizmo,
            texture_id: None,
            metrics: None,
        }
    }

    fn model_mesh(&mut self, kind: &ModelKind) -> &MeshGpu {
        self.model_cache
            .entry(kind.clone())
            .or_insert_with(|| MeshGpu::upload(&self.ctx, &models::mesh_for(kind)))
    }

    fn retain_map_scopes(&mut self, live: &[MapScopeId]) {
        let live: std::collections::HashSet<_> = live.iter().copied().collect();
        self.map_tile_cache.retain(|scope, _| live.contains(scope));
        self.map_tile_selections
            .retain(|scope, _| live.contains(scope));

        // Recompute the complete residency union immediately. This both drops
        // signatures for dead scopes and lets the surviving panes consume any
        // quota released by them before the first scene render of this frame.
        self.admit_map_tiles(&std::collections::HashSet::new(), None);
    }

    fn selection_has_current_imagery(&self, selection: &MapTileSelection) -> bool {
        self.map_tile_cache
            .get(&selection.scope)
            .is_some_and(|cache| {
                cache.iter().any(|(key, tile)| {
                    self.map_tiles.contains(*key)
                        && map_tile_matches(selection, tile)
                        && map_tile_is_current(selection, tile)
                })
            })
    }

    /// Prepare GPU buffers + uniforms for the frame's vehicles (before the
    /// pass): upload each mesh once, (re)grow trajectory buffers, write uniforms.
    fn prepare_vehicles(
        &mut self,
        vp_cols: [[f32; 4]; 4],
        cam_pos: [f32; 3],
        vehicles: &[VehicleDraw],
    ) {
        // Light from upper front-right; ambient keeps shadowed faces readable.
        let light = glam::Vec3::new(0.4, 1.0, 0.6).normalize().to_array();
        for v in vehicles {
            if let Some(model) = v.model {
                self.model_mesh(model);
            }

            let needed = v.trajectory.len() as u32;
            let mut realloc = false;
            let entry = self.vehicles.entry(v.key);
            let vg = match entry {
                std::collections::hash_map::Entry::Occupied(o) => {
                    let vg = o.into_mut();
                    if needed > vg.traj_capacity {
                        // Grow geometrically (power-of-two) so appends are
                        // usually tail-only uploads; only a boundary reallocs.
                        let cap = needed.next_power_of_two();
                        vg.traj_points = new_points_buffer(&self.ctx, cap, "delog-veh-traj-points");
                        vg.traj_capacity = cap;
                        vg.traj_bind =
                            self.traj
                                .bind_group(&self.ctx, &vg.traj_points, &vg.traj_uniform);
                        realloc = true;
                    }
                    vg
                }
                std::collections::hash_map::Entry::Vacant(slot) => {
                    let cap = needed.max(1).next_power_of_two();
                    let mesh_uniform = new_uniform_buffer(
                        &self.ctx,
                        std::mem::size_of::<MeshUniform>() as u64,
                        "delog-veh-mesh-uniform",
                    );
                    let mesh_bind = self.mesh.bind_group(&self.ctx, &mesh_uniform);
                    let traj_points = new_points_buffer(&self.ctx, cap, "delog-veh-traj-points");
                    let traj_uniform = new_uniform_buffer(
                        &self.ctx,
                        std::mem::size_of::<Traj3dUniform>() as u64,
                        "delog-veh-traj-uniform",
                    );
                    let traj_bind = self.traj.bind_group(&self.ctx, &traj_points, &traj_uniform);
                    realloc = true;
                    slot.insert(VehicleGpu {
                        mesh_uniform,
                        mesh_bind,
                        traj_points,
                        traj_capacity: cap,
                        traj_count: 0,
                        traj_generation: v.traj_generation,
                        traj_uniform,
                        traj_bind,
                    })
                }
            };

            // Trajectory upload: full re-upload only when the buffer was just
            // (re)allocated or the config generation changed; otherwise the path
            // is append-only, so write just the new tail - and skip entirely
            // when unchanged. Avoids re-converting/re-uploading the whole path
            // every frame (the cost decimation used to hide).
            let full = realloc || vg.traj_generation != v.traj_generation || needed < vg.traj_count;
            if full && needed > 0 {
                let pts = points_to_vec4(v.trajectory);
                self.ctx
                    .queue()
                    .write_buffer(&vg.traj_points, 0, bytemuck::cast_slice(&pts));
            } else if !full && needed > vg.traj_count {
                let start = vg.traj_count as usize;
                let tail = points_to_vec4(&v.trajectory[start..]);
                let offset = start as u64 * std::mem::size_of::<[f32; 4]>() as u64;
                self.ctx
                    .queue()
                    .write_buffer(&vg.traj_points, offset, bytemuck::cast_slice(&tail));
            }
            vg.traj_count = needed;
            vg.traj_generation = v.traj_generation;
            self.ctx.queue().write_buffer(
                &vg.traj_uniform,
                0,
                bytemuck::bytes_of(&Traj3dUniform::new(
                    (glam::Mat4::from_cols_array_2d(&vp_cols).as_dmat4() * v.trajectory_transform)
                        .as_mat4()
                        .to_cols_array_2d(),
                    v.path_color,
                )),
            );
            self.ctx.queue().write_buffer(
                &vg.mesh_uniform,
                0,
                bytemuck::bytes_of(&MeshUniform::new(
                    vp_cols,
                    v.model_matrix,
                    v.normal_matrix,
                    light,
                    v.color,
                    cam_pos,
                    0.28,
                )),
            );
        }
    }

    /// Draw the frame's vehicles inside the scene pass: trajectory line then
    /// the posed mesh. Buffers must be prepared via [`Self::prepare_vehicles`].
    fn draw_vehicles(&self, pass: &mut wgpu::RenderPass<'_>, vehicles: &[VehicleDraw]) {
        for v in vehicles {
            let Some(vg) = self.vehicles.get(&v.key) else {
                continue;
            };
            self.traj.draw(
                pass,
                &vg.traj_bind,
                v.visible.start.min(vg.traj_count)..v.visible.end.min(vg.traj_count),
            );
            if let Some(mesh) = v.model.and_then(|model| self.model_cache.get(model)) {
                self.mesh.draw(pass, &vg.mesh_bind, mesh);
            }
        }
    }

    fn prepare_map_tiles(
        &mut self,
        view: MapTileUniform,
        selection: &MapTileSelection,
        ready: &[ReadyTile],
    ) -> MapTileDrawGroups {
        let metrics = self.metrics.clone();
        if let Some(metrics) = metrics.as_ref() {
            metrics.record("map_ready_len", ready.len() as f32);
        }
        self.map_tiles.set_uniform(&view);
        if self.map_tile_epoch != selection.epoch {
            self.map_tile_epoch = selection.epoch;
            self.map_tile_cache.clear();
            self.map_tile_selections.clear();
            self.map_tile_resident_signatures.clear();
            self.map_tile_last_seen.clear();
        }
        if !selection.enabled {
            self.map_tile_cache.remove(&selection.scope);
            self.map_tile_selections.remove(&selection.scope);
            self.admit_map_tiles(&std::collections::HashSet::new(), Some(selection.scope));
            return MapTileDrawGroups::default();
        }
        self.map_tile_selections
            .insert(selection.scope, selection.clone());
        let selection_changed = self
            .map_tile_cache
            .get(&selection.scope)
            .into_iter()
            .flat_map(HashMap::values)
            .any(|tile| {
                tile.provider != selection.provider || tile.generation != selection.generation
            });
        if selection_changed {
            self.map_tile_cache.remove(&selection.scope);
        }
        self.map_tile_clock += 1;
        let clock = self.map_tile_clock;
        let scan_timer = metrics.as_ref().map(|m| m.scope("map_scan"));
        let changed = {
            let cache = self.map_tile_cache.entry(selection.scope).or_default();
            let mut changed = std::collections::HashSet::new();
            for tile in ready
                .iter()
                .filter(|tile| map_tile_matches(selection, tile))
            {
                let key = map_tile_key(tile);
                let signature = map_tile_signature(tile);
                if self.map_tile_resident_signatures.get(&key) != Some(&signature) {
                    changed.insert(key);
                }
                cache.insert(key, tile.clone());
            }
            cache.retain(|_, tile| map_tile_matches(selection, tile));
            for (key, tile) in cache.iter() {
                if map_tile_is_current(selection, tile) {
                    self.map_tile_last_seen.insert(*key, clock);
                }
            }
            let mut stale: Vec<(u64, u64)> = cache
                .iter()
                .filter(|(_, tile)| !map_tile_is_current(selection, tile))
                .map(|(key, _)| (self.map_tile_last_seen.get(key).copied().unwrap_or(0), *key))
                .collect();
            if stale.len() > MAP_TILE_CAPACITY {
                stale.sort_unstable();
                for (_, key) in stale.drain(..stale.len() - MAP_TILE_CAPACITY) {
                    cache.remove(&key);
                    self.map_tile_last_seen.remove(&key);
                }
            }
            changed
        };
        drop(scan_timer);
        self.admit_map_tiles(&changed, Some(selection.scope));
        let visible_timer = metrics.as_ref().map(|m| m.scope("map_visible"));
        let cache = &self.map_tile_cache[&selection.scope];
        let mut visible = MapTileDrawGroups::default();
        for (key, tile) in cache {
            if !self.map_tiles.contains(*key) {
                continue;
            }
            if map_tile_is_current(selection, tile) {
                visible.current.push(*key);
            } else {
                visible.fallback.push(*key);
            }
        }
        visible.fallback.sort_unstable();
        visible.current.sort_unstable();
        drop(visible_timer);
        visible
    }

    fn admit_map_tiles(
        &mut self,
        changed: &std::collections::HashSet<u64>,
        active_scope: Option<MapScopeId>,
    ) {
        let metrics = self.metrics.clone();
        let order_timer = metrics.as_ref().map(|m| m.scope("map_order"));
        let mut scopes: Vec<_> = self.map_tile_selections.keys().copied().collect();
        scopes.sort_by_key(|scope| scope.0);
        // Above capacity, not every scope can own a slot. Keep the pane being
        // rendered first so it always retains one usable current tile; normal
        // <=128 deterministic quota allocation is unchanged.
        prioritize_active_scope(&mut scopes, active_scope);
        let scope_count = scopes.len().max(1);
        let base_quota = MAP_TILE_CAPACITY / scope_count;
        let remainder = MAP_TILE_CAPACITY % scope_count;
        let mut order = Vec::with_capacity(MAP_TILE_CAPACITY);
        for (index, scope) in scopes.iter().enumerate() {
            let quota = base_quota + usize::from(index < remainder);
            let selection = &self.map_tile_selections[scope];
            let empty = HashMap::new();
            let cache = self.map_tile_cache.get(scope).unwrap_or(&empty);
            order.extend(scope_admission_order(
                selection,
                cache,
                &self.map_tile_last_seen,
                quota,
            ));
        }
        let admitted: std::collections::HashSet<_> = order.iter().copied().collect();
        let caches = &self.map_tile_cache;
        self.map_tile_last_seen
            .retain(|key, _| caches.values().any(|cache| cache.contains_key(key)));
        drop(order_timer);

        let evict_timer = metrics.as_ref().map(|m| m.scope("map_evict"));
        self.map_tiles.retain(order.iter().copied());
        self.map_tile_resident_signatures
            .retain(|key, _| admitted.contains(key));
        drop(evict_timer);

        if let Some(metrics) = metrics.as_ref() {
            metrics.record("map_order_len", order.len() as f32);
        }
        let upload_timer = metrics.as_ref().map(|m| m.scope("map_upload"));
        for key in order {
            let tile = self
                .map_tile_cache
                .values()
                .find_map(|cache| cache.get(&key))
                .expect("admitted tile cached");
            if self.map_tiles.contains(key) && !changed.contains(&key) {
                continue;
            }
            if let Err(error) = self.map_tiles.upload(MapTileUpload {
                key,
                rgba: &tile.rgba,
                corners: tile.corners,
            }) {
                tracing::error!(%error, key, "capacity-aware map tile admission failed");
            } else {
                self.map_tile_resident_signatures
                    .insert(key, map_tile_signature(tile));
            }
        }
        drop(upload_timer);
    }
}

fn prioritize_active_scope(scopes: &mut [MapScopeId], active_scope: Option<MapScopeId>) {
    if scopes.len() > MAP_TILE_CAPACITY
        && let Some(active) = active_scope
        && let Some(index) = scopes.iter().position(|scope| *scope == active)
    {
        scopes.swap(0, index);
    }
}

fn scope_admission_order(
    selection: &MapTileSelection,
    cache: &HashMap<u64, ReadyTile>,
    last_seen: &HashMap<u64, u64>,
    quota: usize,
) -> Vec<u64> {
    let ready_by_id: HashMap<_, _> = cache.iter().map(|(key, tile)| (tile.id, *key)).collect();
    let mut current = selection.current_tiles.clone();
    current.sort_by_key(|(id, priority)| (*priority, id.zoom, id.y, id.x));
    let mut order = Vec::with_capacity(quota);
    let mut admitted = std::collections::HashSet::new();
    for (id, _) in current {
        if order.len() == quota {
            break;
        }
        if let Some(key) = ready_by_id.get(&id)
            && admitted.insert(*key)
        {
            order.push(*key);
        }
    }
    let mut stale: Vec<_> = cache
        .iter()
        .filter(|(key, tile)| !admitted.contains(*key) && !map_tile_is_current(selection, tile))
        .collect();
    stale.sort_by_key(|(key, _)| {
        (
            std::cmp::Reverse(last_seen.get(key).copied().unwrap_or(0)),
            **key,
        )
    });
    let mut covered: Vec<TileId> = Vec::new();
    for (key, tile) in stale {
        if order.len() == quota {
            break;
        }
        if covered
            .iter()
            .any(|other| tiles_overlap_at_different_zooms(*other, tile.id))
        {
            continue;
        }
        covered.push(tile.id);
        if admitted.insert(*key) {
            order.push(*key);
        }
    }
    order
}

fn tiles_overlap_at_different_zooms(a: TileId, b: TileId) -> bool {
    let (coarse, fine) = if a.zoom <= b.zoom { (a, b) } else { (b, a) };
    let delta = fine.zoom - coarse.zoom;
    let normalize_x = |id: TileId| {
        1_u32
            .checked_shl(u32::from(id.zoom))
            .map_or(id.x, |world_width| id.x % world_width)
    };
    delta < 32
        && normalize_x(fine).checked_shr(delta as u32) == Some(normalize_x(coarse))
        && fine.y.checked_shr(delta as u32) == Some(coarse.y)
}

fn map_tile_matches(selection: &MapTileSelection, tile: &ReadyTile) -> bool {
    selection.enabled
        && tile.scope == selection.scope
        && tile.epoch == selection.epoch
        && tile.provider == selection.provider
        && tile.generation == selection.generation
}

fn map_tile_is_current(selection: &MapTileSelection, tile: &ReadyTile) -> bool {
    selection.current_tiles.iter().any(|(id, _)| *id == tile.id)
}

fn map_tile_key(tile: &ReadyTile) -> u64 {
    let mut hasher = DefaultHasher::new();
    tile.scope.hash(&mut hasher);
    tile.epoch.hash(&mut hasher);
    tile.provider.hash(&mut hasher);
    tile.generation.hash(&mut hasher);
    tile.id.hash(&mut hasher);
    hasher.finish()
}

fn map_tile_signature(tile: &ReadyTile) -> u64 {
    let mut hasher = DefaultHasher::new();
    tile.scope.hash(&mut hasher);
    tile.epoch.hash(&mut hasher);
    tile.provider.hash(&mut hasher);
    tile.generation.hash(&mut hasher);
    tile.id.zoom.hash(&mut hasher);
    tile.id.x.hash(&mut hasher);
    tile.id.y.hash(&mut hasher);
    tile.rgba.hash(&mut hasher);
    for corner in tile.corners {
        for coordinate in corner {
            coordinate.to_bits().hash(&mut hasher);
        }
    }
    hasher.finish()
}

fn new_points_buffer(ctx: &RenderContext, count: u32, label: &str) -> wgpu::Buffer {
    ctx.device().create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: (count as u64) * std::mem::size_of::<[f32; 4]>() as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

/// Pad render-space `[x,y,z]` points to the vec4 layout the line shader reads.
fn points_to_vec4(pts: &[[f32; 3]]) -> Vec<[f32; 4]> {
    pts.iter().map(|p| [p[0], p[1], p[2], 1.0]).collect()
}

fn new_uniform_buffer(ctx: &RenderContext, size: u64, label: &str) -> wgpu::Buffer {
    ctx.device().create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

impl SceneTraj {
    fn new(
        ctx: &RenderContext,
        pipeline: &Traj3dPipeline,
        pts: &[[f32; 3]],
        color: [f32; 4],
    ) -> Self {
        let data = points_to_vec4(pts);
        let points = new_points_buffer(ctx, data.len() as u32, "delog-scene-traj-points");
        ctx.queue()
            .write_buffer(&points, 0, bytemuck::cast_slice(&data));
        let uniform = new_uniform_buffer(
            ctx,
            std::mem::size_of::<Traj3dUniform>() as u64,
            "delog-scene-traj-uniform",
        );
        let bind = pipeline.bind_group(ctx, &points, &uniform);
        Self {
            uniform,
            bind,
            count: pts.len() as u32,
            color,
        }
    }
}

struct ScenePaintCallback {
    items: Vec<DrawItem>,
}

impl egui_wgpu::CallbackTrait for ScenePaintCallback {
    fn prepare(
        &self,
        _device: &wgpu::Device,
        _queue: &wgpu::Queue,
        _screen_descriptor: &egui_wgpu::ScreenDescriptor,
        _egui_encoder: &mut wgpu::CommandEncoder,
        callback_resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        if let Some(res) = callback_resources.get_mut::<PlotCallbackResources>() {
            // Rebuild bind groups against the (possibly grown) buffers.
            let PlotCallbackResources {
                ctx,
                line,
                scatter,
                step,
                minmax,
                buffers,
                col_buffers,
                win_buffers,
                bridge_buffers,
                iso_buffers,
                uniforms,
                next_uniform_slot: _,
                line_binds,
                sync_line_binds,
                scatter_binds,
                step_binds,
                col_binds,
                bridge_binds,
                iso_binds,
                col_params: _,
                win_params: _,
                errors,
                metrics: _,
            } = res;
            // Capture bind-group creation errors.
            let scope = GpuErrorHub::open(ctx.device());
            for item in &self.items {
                match item.kind {
                    DrawKind::Line { .. } => {
                        if let Some(buf) = win_buffers.buffer(item.field) {
                            line_binds.insert(item.field, line.bind_group(ctx, buf, uniforms));
                        }
                    }
                    DrawKind::SyncLine { .. } => {
                        if let Some(buf) = buffers.buffer(item.field) {
                            sync_line_binds.insert(item.field, line.bind_group(ctx, buf, uniforms));
                        }
                    }
                    DrawKind::Scatter { .. } => {
                        if let Some(buf) = buffers.buffer(item.field) {
                            scatter_binds
                                .insert(item.field, scatter.bind_group(ctx, buf, uniforms));
                        }
                    }
                    DrawKind::Step { .. } => {
                        if let Some(buf) = win_buffers.buffer(item.field) {
                            step_binds.insert(item.field, step.bind_group(ctx, buf, uniforms));
                        }
                    }
                    DrawKind::Columns { .. } => {
                        if let Some(buf) = col_buffers.buffer(item.field) {
                            col_binds.insert(item.field, minmax.bind_group(ctx, buf, uniforms));
                        }
                    }
                    DrawKind::Bridge { .. } => {
                        if let Some(buf) = bridge_buffers.buffer(item.field) {
                            bridge_binds.insert(item.field, line.bind_group(ctx, buf, uniforms));
                        }
                    }
                    DrawKind::Points { .. } => {
                        if let Some(buf) = iso_buffers.buffer(item.field) {
                            iso_binds.insert(item.field, scatter.bind_group(ctx, buf, uniforms));
                        }
                    }
                }
            }
            errors.get_mut().unwrap().close(scope);
        }
        Vec::new()
    }

    fn paint(
        &self,
        info: egui::PaintCallbackInfo,
        render_pass: &mut wgpu::RenderPass<'static>,
        callback_resources: &egui_wgpu::CallbackResources,
    ) {
        let Some(res) = callback_resources.get::<PlotCallbackResources>() else {
            return;
        };

        // CPU cost of recording this pane's draw commands (`gpu_encode`); the
        // guard drops at the end of the callback.
        let _encode_timer = res.metrics.as_ref().map(|m| m.scope("gpu_encode"));

        let viewport = info.viewport_in_pixels();
        if viewport.width_px <= 0 || viewport.height_px <= 0 {
            return;
        }
        let clip = info.clip_rect_in_pixels();
        let Some((sx, sy, sw, sh)) = intersect_scissor_rect(
            (
                viewport.left_px,
                viewport.top_px,
                viewport.width_px,
                viewport.height_px,
            ),
            (clip.left_px, clip.top_px, clip.width_px, clip.height_px),
            info.screen_size_px,
        ) else {
            return;
        };

        render_pass.set_viewport(
            viewport.left_px.max(0) as f32,
            viewport.top_px.max(0) as f32,
            viewport.width_px as f32,
            viewport.height_px as f32,
            0.0,
            1.0,
        );
        render_pass.set_scissor_rect(sx, sy, sw, sh);

        // Batched encoding: one set_pipeline per same-pipeline run in
        // draw order; each trace then only rebinds its bind group with its
        // dynamic uniform offset.
        let runs = pipeline_runs(self.items.iter().map(|i| i.kind.pipeline()));
        let mut next = 0usize;
        for (kind, count) in runs {
            match kind {
                PipelineKind::Line => res.line.bind(render_pass),
                PipelineKind::Scatter => res.scatter.bind(render_pass),
                PipelineKind::Step => res.step.bind(render_pass),
                PipelineKind::Columns => res.minmax.bind(render_pass),
            }
            for item in &self.items[next..next + count as usize] {
                if let Some((top, bottom)) = item.lane {
                    let lane_top = viewport.top_px
                        + (viewport.height_px as f32 * top.clamp(0.0, 1.0)).round() as i32;
                    let lane_bottom = viewport.top_px
                        + (viewport.height_px as f32 * bottom.clamp(0.0, 1.0)).round() as i32;
                    let lane_height = lane_bottom.saturating_sub(lane_top);
                    let Some((lsx, lsy, lsw, lsh)) = intersect_scissor_rect(
                        (viewport.left_px, lane_top, viewport.width_px, lane_height),
                        (clip.left_px, clip.top_px, clip.width_px, clip.height_px),
                        info.screen_size_px,
                    ) else {
                        continue;
                    };
                    render_pass.set_viewport(
                        viewport.left_px.max(0) as f32,
                        lane_top.max(0) as f32,
                        viewport.width_px as f32,
                        lane_height as f32,
                        0.0,
                        1.0,
                    );
                    render_pass.set_scissor_rect(lsx, lsy, lsw, lsh);
                }
                let offset = res.uniforms.dynamic_offset(item.slot);
                match item.kind {
                    DrawKind::Line { samples } => {
                        if let Some(bind) = res.line_binds.get(&item.field) {
                            res.line.draw_trace(render_pass, bind, offset, samples);
                        }
                    }
                    DrawKind::SyncLine { samples } => {
                        if let Some(bind) = res.sync_line_binds.get(&item.field) {
                            res.line.draw_trace(render_pass, bind, offset, samples);
                        }
                    }
                    DrawKind::Scatter { samples } => {
                        if let Some(bind) = res.scatter_binds.get(&item.field) {
                            res.scatter.draw_trace(render_pass, bind, offset, samples);
                        }
                    }
                    DrawKind::Step { samples } => {
                        if let Some(bind) = res.step_binds.get(&item.field) {
                            res.step.draw_trace(render_pass, bind, offset, samples);
                        }
                    }
                    DrawKind::Columns { count } => {
                        if let Some(bind) = res.col_binds.get(&item.field) {
                            res.minmax.draw_trace(render_pass, bind, offset, count);
                        }
                    }
                    DrawKind::Bridge { samples } => {
                        if let Some(bind) = res.bridge_binds.get(&item.field) {
                            res.line.draw_trace(render_pass, bind, offset, samples);
                        }
                    }
                    DrawKind::Points { samples } => {
                        if let Some(bind) = res.iso_binds.get(&item.field) {
                            res.scatter.draw_trace(render_pass, bind, offset, samples);
                        }
                    }
                }
            }
            next += count as usize;
        }
    }
}

fn intersect_scissor_rect(
    viewport: (i32, i32, i32, i32),
    clip: (i32, i32, i32, i32),
    screen: [u32; 2],
) -> Option<(u32, u32, u32, u32)> {
    if viewport.2 <= 0 || viewport.3 <= 0 || clip.2 <= 0 || clip.3 <= 0 {
        return None;
    }
    let left = viewport.0.max(clip.0).max(0);
    let top = viewport.1.max(clip.1).max(0);
    let right = (viewport.0 + viewport.2)
        .min(clip.0 + clip.2)
        .min(screen[0] as i32);
    let bottom = (viewport.1 + viewport.3)
        .min(clip.1 + clip.3)
        .min(screen[1] as i32);
    (right > left && bottom > top).then_some((
        left as u32,
        top as u32,
        (right - left) as u32,
        (bottom - top) as u32,
    ))
}

pub(crate) fn sync_lane_fractions(count: usize, mode: CompareMode) -> Vec<(f32, f32)> {
    if count == 0 {
        return Vec::new();
    }
    match mode {
        CompareMode::Overlay => vec![(0.0, 1.0); count],
        CompareMode::Stacked => (0..count)
            .map(|index| {
                let top = index as f32 / count as f32;
                let bottom = (index + 1) as f32 / count as f32;
                (top, bottom)
            })
            .collect(),
    }
}

pub fn sync_lane_rects(rect: egui::Rect, traces: &[SyncTrace]) -> Vec<egui::Rect> {
    traces
        .iter()
        .map(|trace| {
            let (top, bottom) = trace
                .lane
                .expect("synchronization trace lane should be prepared");
            egui::Rect::from_min_max(
                egui::pos2(rect.left(), rect.top() + top * rect.height()),
                egui::pos2(rect.right(), rect.top() + bottom * rect.height()),
            )
        })
        .collect()
}

pub fn sync_x_bounds(view: ViewX, cache_origin_us: i64) -> (f32, f32) {
    view.seconds(cache_origin_us)
}

pub fn sync_active_trace_at(lanes: &[egui::Rect], pointer: egui::Pos2) -> Option<usize> {
    lanes
        .iter()
        .position(|lane| crate::plotting::axes::usable_plot_rect(*lane) && lane.contains(pointer))
}

/// Convert an egui drag delta and a wheel scroll into [`ViewX`] updates,
/// mapping screen pixels to the data window. Pure so it stays unit-testable.
pub fn apply_pan(view: &mut ViewX, drag_dx_px: f32, rect_width_px: f32) {
    if rect_width_px <= 0.0 {
        return;
    }
    let span = view.span_us() as f64;
    let delta = -(drag_dx_px as f64 / rect_width_px as f64) * span;
    view.pan_us(delta.round() as i64);
}

/// Zoom about the cursor. `cursor_frac` is the cursor's 0..1 position across the
/// plot width; `scroll` is the wheel delta (positive = zoom in).
pub fn apply_zoom(view: &mut ViewX, cursor_frac: f32, scroll: f32) {
    if scroll == 0.0 {
        return;
    }
    let focus = view.min_us + (view.span_us() as f64 * cursor_frac.clamp(0.0, 1.0) as f64) as i64;
    let factor = (1.0015_f64).powf(-scroll as f64);
    view.zoom_at(focus, factor);
}

const MIN_ZOOM_DRAG_PX: f32 = 3.0;

/// X view for a right-drag zoom between two pixel x-positions within the plot
/// rect. None when the drag is too small to act on.
pub fn zoom_drag_view(
    view: ViewX,
    rect_left: f32,
    rect_width: f32,
    x_a: f32,
    x_b: f32,
) -> Option<ViewX> {
    if rect_width <= 0.0 || (x_a - x_b).abs() <= MIN_ZOOM_DRAG_PX {
        return None;
    }
    let span = view.span_us() as f64;
    let time_at = |x: f32| {
        let frac = ((x - rect_left) / rect_width).clamp(0.0, 1.0) as f64;
        view.min_us + (frac * span) as i64
    };
    let (a, b) = (time_at(x_a), time_at(x_b));
    Some(ViewX::new(a.min(b), a.max(b)))
}

#[cfg(test)]
mod tests;
