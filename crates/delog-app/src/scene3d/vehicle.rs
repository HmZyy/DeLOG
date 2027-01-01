//! Vehicle configuration + pose/trajectory resolution for the 3D view.
//!
//! `sample_at` returns the raw stored value, so the schema multiplier is
//! applied here to get engineering units.

use std::path::PathBuf;

use delog_core::field_view::{FieldView, SampleMode, array_row_as_f64};
use delog_core::identity::{FieldId, SourceId};
use delog_core::snapshot::StoreSnapshot;
use delog_core::store::TopicStore;
use egui::Color32;
use glam::{Mat3, Mat4, Quat, Vec3};

use crate::scene3d::geo;
use crate::scene3d::reference::{first_valid_fix_by_time, first_valid_gps_fix};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ModelKind {
    None,
    Quad,
    FixedWing,
    DeltaWing,
    Cone,
    Sphere,
    Cube,
    CustomGlb(PathBuf),
}

impl ModelKind {
    pub const PRESETS: [ModelKind; 7] = [
        ModelKind::None,
        ModelKind::Quad,
        ModelKind::FixedWing,
        ModelKind::DeltaWing,
        ModelKind::Cone,
        ModelKind::Sphere,
        ModelKind::Cube,
    ];

    pub fn label(&self) -> &str {
        match self {
            ModelKind::None => "None",
            ModelKind::Quad => "Quad",
            ModelKind::FixedWing => "Fixed-wing",
            ModelKind::DeltaWing => "Delta-wing",
            ModelKind::Cone => "Cone",
            ModelKind::Sphere => "Sphere",
            ModelKind::Cube => "Cube",
            ModelKind::CustomGlb(_) => "Custom GLB",
        }
    }

    pub fn has_mesh(&self) -> bool {
        !matches!(self, ModelKind::None)
    }

    /// Mesh→body correction: meshes are authored Y-up (glTF), body frame is
    /// X-forward/Z-down. Quad/Delta-wing have the nose along mesh −Z (extra
    /// −90° about up); the rest along mesh +X.
    pub fn orientation_offset(&self) -> Mat3 {
        let base = Mat3::from_rotation_x(-std::f32::consts::FRAC_PI_2);
        match self {
            ModelKind::Quad | ModelKind::DeltaWing => {
                base * Mat3::from_rotation_y(-std::f32::consts::FRAC_PI_2)
            }
            ModelKind::None
            | ModelKind::FixedWing
            | ModelKind::Cone
            | ModelKind::Sphere
            | ModelKind::Cube
            | ModelKind::CustomGlb(_) => base,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GeoRef {
    pub lat_deg: f64,
    pub lon_deg: f64,
    pub alt_m: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NedReference {
    Manual(GeoRef),
    /// Read from lat/lon/alt columns (first valid sample).
    Fields {
        lat: FieldId,
        lon: FieldId,
        alt: FieldId,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum PosMapping {
    /// Already-local NED metres. `reference` is captured for geo-referencing
    /// only; it does not move a single vehicle's local render.
    Ned {
        north: FieldId,
        east: FieldId,
        down: FieldId,
        reference: Option<NedReference>,
    },
    Enu {
        east: FieldId,
        north: FieldId,
        up: FieldId,
        reference: Option<NedReference>,
    },
    /// Geodetic → NED about the first valid fix.
    Gps {
        lat: FieldId,
        lon: FieldId,
        alt: FieldId,
        /// degE7 integers (×1e-7 → degrees).
        lat_lon_dege7: bool,
        /// millimetres (×1e-3 → metres).
        alt_mm: bool,
        /// Fixed vertical offset, metres, up-positive.
        alt_offset_m: f64,
    },
}

impl PosMapping {
    /// Extra GPS unit scales `(lat_lon, alt)` on top of the schema multiplier:
    /// `1e-7` for degE7 lat/lon, `1e-3` for mm alt.
    pub(super) fn gps_unit_scales(lat_lon_dege7: bool, alt_mm: bool) -> (f64, f64) {
        (
            if lat_lon_dege7 { 1e-7 } else { 1.0 },
            if alt_mm { 1e-3 } else { 1.0 },
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum OriMapping {
    Static,
    /// Intrinsic Z-Y-X Euler (yaw-pitch-roll), body→NED.
    Euler {
        roll: FieldId,
        pitch: FieldId,
        yaw: FieldId,
        degrees: bool,
    },
    /// Hamilton quaternion, body→NED, w-first.
    Quat {
        w: FieldId,
        x: FieldId,
        y: FieldId,
        z: FieldId,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VehicleOwner {
    pub name: String,
    pub generation: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VehicleRuntime {
    pub id: u64,
    pub owner: Option<VehicleOwner>,
}

impl VehicleRuntime {
    pub fn unassigned() -> Self {
        Self { id: 0, owner: None }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct VehicleConfig {
    pub runtime: VehicleRuntime,
    pub source: SourceId,
    pub label: String,
    pub show: bool,
    pub show_path: bool,
    pub pos: PosMapping,
    pub ori: OriMapping,
    pub model: ModelKind,
    pub color: Color32,
    pub path_color: Color32,
    pub scale: f32,
}

pub fn assign_runtime_id(config: &mut VehicleConfig, next_id: &mut u64) -> Result<(), String> {
    if config.runtime.id != 0 {
        return Ok(());
    }
    let id = (*next_id).max(1);
    let following = id
        .checked_add(1)
        .ok_or_else(|| "vehicle runtime ID space is exhausted".to_string())?;
    config.runtime.id = id;
    *next_id = following;
    Ok(())
}

pub fn assign_runtime_ids(configs: &mut [VehicleConfig], next_id: &mut u64) -> Result<(), String> {
    for config in configs {
        assign_runtime_id(config, next_id)?;
    }
    Ok(())
}

/// Render-space pose. `rot` already includes the mesh→body correction, so it
/// applies to mesh vertices as-is.
#[derive(Clone, Copy, Debug)]
pub struct Pose {
    pub pos: Vec3,
    pub rot: Mat3,
}

impl Pose {
    pub fn transformed(self, transform: glam::DMat4) -> Self {
        Self {
            pos: transform.transform_point3(self.pos.as_dvec3()).as_vec3(),
            rot: glam::DMat3::from_mat4(transform).as_mat3() * self.rot,
        }
    }

    pub fn model_matrix(&self, scale: f32) -> Mat4 {
        Mat4::from_translation(self.pos)
            * Mat4::from_mat3(self.rot)
            * Mat4::from_scale(Vec3::splat(scale))
    }
}

fn field_multiplier(snapshot: &StoreSnapshot, field: FieldId) -> f64 {
    let Some(entry) = snapshot.fields.get(field.index()) else {
        return 1.0;
    };
    snapshot
        .topic_store(entry.topic)
        .and_then(|store| store.schema.field_by_name(&entry.name))
        .map(|f| f.multiplier)
        .unwrap_or(1.0)
}

pub(super) fn read_eng(view: &FieldView<'_>, mult: f64, t_us: i64) -> Option<f64> {
    view.sample_at(t_us, SampleMode::Prev)?
        .value
        .as_f64()
        .map(|v| v * mult)
}

pub(super) fn open<'a>(
    snapshot: &'a StoreSnapshot,
    field: FieldId,
) -> Option<(FieldView<'a>, f64)> {
    let view = FieldView::new(snapshot, field).ok()?;
    Some((view, field_multiplier(snapshot, field)))
}

pub(super) fn field_topic_range(snapshot: &StoreSnapshot, field: FieldId) -> Option<(i64, i64)> {
    let topic_id = snapshot.fields.get(field.index())?.topic;
    let store = snapshot.topic_store(topic_id)?;
    let source_id = snapshot.topic(topic_id)?.entry.source;
    let offset = snapshot
        .source(source_id)
        .map(|s| s.entry.offset_us)
        .unwrap_or(0);
    let range = store.time_range()?.offset(offset)?;
    Some((range.min_us, range.max_us))
}

fn position_topic_range(snapshot: &StoreSnapshot, pos: &PosMapping) -> Option<(i64, i64)> {
    let anchor = match pos {
        PosMapping::Ned { north, .. } => *north,
        PosMapping::Enu { east, .. } => *east,
        PosMapping::Gps { lat, .. } => *lat,
    };
    field_topic_range(snapshot, anchor)
}

fn position_at(
    snapshot: &StoreSnapshot,
    pos: &PosMapping,
    gps_ref: Option<(f64, f64, f64)>,
    t_us: i64,
) -> Option<Vec3> {
    match pos {
        PosMapping::Ned {
            north,
            east,
            down,
            reference: _, // no effect on local render
        } => {
            let (nv, nm) = open(snapshot, *north)?;
            let (ev, em) = open(snapshot, *east)?;
            let (dv, dm) = open(snapshot, *down)?;
            let ned = Vec3::new(
                read_eng(&nv, nm, t_us)? as f32,
                read_eng(&ev, em, t_us)? as f32,
                read_eng(&dv, dm, t_us)? as f32,
            );
            Some(geo::ned_to_render(ned))
        }
        PosMapping::Enu {
            east, north, up, ..
        } => {
            let (ev, em) = open(snapshot, *east)?;
            let (nv, nm) = open(snapshot, *north)?;
            let (uv, um) = open(snapshot, *up)?;
            let enu = Vec3::new(
                read_eng(&ev, em, t_us)? as f32,
                read_eng(&nv, nm, t_us)? as f32,
                read_eng(&uv, um, t_us)? as f32,
            );
            Some(geo::enu_to_render(enu))
        }
        PosMapping::Gps {
            lat,
            lon,
            alt,
            lat_lon_dege7,
            alt_mm,
            alt_offset_m,
        } => {
            let (rlat, rlon, ralt) = gps_ref?;
            let (ll_scale, alt_scale) = PosMapping::gps_unit_scales(*lat_lon_dege7, *alt_mm);
            let (lav, lam) = open(snapshot, *lat)?;
            let (lov, lom) = open(snapshot, *lon)?;
            let (alv, alm) = open(snapshot, *alt)?;
            let la = (read_eng(&lav, lam, t_us)? * ll_scale).to_radians();
            let lo = (read_eng(&lov, lom, t_us)? * ll_scale).to_radians();
            let al = read_eng(&alv, alm, t_us)? * alt_scale;
            let ned = geo::geodetic_to_ned(la, lo, al, rlat, rlon, ralt).as_vec3();
            Some(geo::ned_to_render(ned) + Vec3::new(0.0, *alt_offset_m as f32, 0.0))
        }
    }
}

fn read_f32(snapshot: &StoreSnapshot, field: FieldId, t_us: i64) -> Option<f32> {
    let (view, mult) = open(snapshot, field)?;
    read_eng(&view, mult, t_us).map(|x| x as f32)
}

/// Falls back to level attitude (identity body→NED) when samples can't be read.
fn orientation_at(snapshot: &StoreSnapshot, ori: &OriMapping, t_us: i64) -> Mat3 {
    let read = |f: FieldId| read_f32(snapshot, f, t_us);
    match ori {
        OriMapping::Static => geo::ned_to_render_mat3(),
        OriMapping::Euler {
            roll,
            pitch,
            yaw,
            degrees,
        } => {
            let conv = if *degrees {
                |d: f32| d.to_radians()
            } else {
                |r: f32| r
            };
            match (read(*roll), read(*pitch), read(*yaw)) {
                (Some(r), Some(p), Some(y)) => {
                    geo::body_to_render_rot(geo::euler_to_quat(conv(r), conv(p), conv(y)))
                }
                _ => geo::ned_to_render_mat3(),
            }
        }
        OriMapping::Quat { w, x, y, z } => match (read(*w), read(*x), read(*y), read(*z)) {
            (Some(qw), Some(qx), Some(qy), Some(qz)) => {
                let q = Quat::from_xyzw(qx, qy, qz, qw);
                if q.length_squared() > 1e-6 {
                    geo::body_to_render_rot(q.normalize())
                } else {
                    geo::ned_to_render_mat3()
                }
            }
            _ => geo::ned_to_render_mat3(),
        },
    }
}

#[cfg(test)]
pub fn pose_at(snapshot: &StoreSnapshot, config: &VehicleConfig, t_us: i64) -> Option<Pose> {
    let gps_ref = gps_reference(snapshot, config);
    pose_at_with_ref(snapshot, config, gps_ref, t_us)
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct PositionReference {
    pub origin: Option<[f64; 3]>,
    pub start_us: Option<i64>,
}

pub(crate) fn position_reference(
    snapshot: &StoreSnapshot,
    config: &VehicleConfig,
    alt_step_m: Option<f64>,
) -> PositionReference {
    if alt_step_m.is_some() && matches!(config.pos, PosMapping::Gps { .. }) {
        let fix = first_valid_gps_fix(snapshot, &config.pos, alt_step_m);
        return PositionReference {
            origin: fix.map(|(_, (lat, lon, alt))| [lat, lon, alt]),
            start_us: fix.map(|(t_us, _)| t_us),
        };
    }
    PositionReference {
        origin: geodetic_reference(snapshot, config),
        start_us: None,
    }
}

pub(crate) fn pose_at_with_position_reference(
    snapshot: &StoreSnapshot,
    config: &VehicleConfig,
    reference: PositionReference,
    t_us: i64,
) -> Option<Pose> {
    if reference.start_us.is_some_and(|start| t_us < start) {
        return None;
    }
    pose_at_with_ref(
        snapshot,
        config,
        reference.origin.map(|[lat, lon, alt]| (lat, lon, alt)),
        t_us,
    )
}

/// GPS reference is supplied by the caller so it can be resolved once and
/// reused across frames instead of re-scanning for the first fix per call.
/// Ignored for NED- and ENU-mapped vehicles.
pub(crate) fn pose_at_with_ref(
    snapshot: &StoreSnapshot,
    config: &VehicleConfig,
    gps_ref: Option<(f64, f64, f64)>,
    t_us: i64,
) -> Option<Pose> {
    let pos = position_at(snapshot, &config.pos, gps_ref, t_us)?;
    let rot = orientation_at(snapshot, &config.ori, t_us) * config.model.orientation_offset();
    Some(Pose { pos, rot })
}

pub(crate) fn gps_reference(
    snapshot: &StoreSnapshot,
    config: &VehicleConfig,
) -> Option<(f64, f64, f64)> {
    first_valid_gps_fix(snapshot, &config.pos, None).map(|(_, fix)| fix)
}

const MAX_TRAJECTORY_POINTS: usize = 4000;

pub(super) struct PositionRows<'a> {
    pub(super) store: &'a TopicStore,
    col_indices: [usize; 3],
    multipliers: [f64; 3],
    pub(super) offset_us: i64,
}

pub(super) fn position_row_source<'a>(
    snapshot: &'a StoreSnapshot,
    pos: &PosMapping,
) -> Option<PositionRows<'a>> {
    let fields = match pos {
        PosMapping::Ned {
            north, east, down, ..
        } => [*north, *east, *down],
        PosMapping::Enu {
            east, north, up, ..
        } => [*east, *north, *up],
        PosMapping::Gps { lat, lon, alt, .. } => [*lat, *lon, *alt],
    };
    let entries = fields.map(|field| snapshot.fields.get(field.index()).filter(|e| e.id == field));
    let [Some(a), Some(b), Some(c)] = entries else {
        return None;
    };
    if a.topic != b.topic || a.topic != c.topic {
        return None;
    }

    let store = snapshot.topic_store(a.topic)?;
    let source = snapshot.topic(a.topic)?.entry.source;
    let offset_us = snapshot.source(source)?.entry.offset_us;
    let names = [&a.name, &b.name, &c.name];
    let mut col_indices = [0; 3];
    let mut multipliers = [1.0; 3];
    for (idx, name) in names.into_iter().enumerate() {
        let col_index = store.schema.field_index(name)?;
        col_indices[idx] = col_index;
        multipliers[idx] = store.schema.field(col_index)?.multiplier;
    }

    Some(PositionRows {
        store,
        col_indices,
        multipliers,
        offset_us,
    })
}

pub(super) fn row_value(
    rows: &PositionRows<'_>,
    chunk: &delog_core::chunk::Chunk,
    col: usize,
    row: usize,
) -> Option<f64> {
    let value =
        array_row_as_f64(chunk.cols[rows.col_indices[col]].as_ref(), row) * rows.multipliers[col];
    value.is_finite().then_some(value)
}

fn position_from_row(
    pos: &PosMapping,
    rows: &PositionRows<'_>,
    gps_ref: Option<(f64, f64, f64)>,
    chunk: &delog_core::chunk::Chunk,
    row: usize,
) -> Option<Vec3> {
    match pos {
        PosMapping::Ned { .. } => {
            let ned = Vec3::new(
                row_value(rows, chunk, 0, row)? as f32,
                row_value(rows, chunk, 1, row)? as f32,
                row_value(rows, chunk, 2, row)? as f32,
            );
            Some(geo::ned_to_render(ned))
        }
        PosMapping::Enu { .. } => {
            let enu = Vec3::new(
                row_value(rows, chunk, 0, row)? as f32,
                row_value(rows, chunk, 1, row)? as f32,
                row_value(rows, chunk, 2, row)? as f32,
            );
            Some(geo::enu_to_render(enu))
        }
        PosMapping::Gps {
            lat_lon_dege7,
            alt_mm,
            alt_offset_m,
            ..
        } => {
            let (rlat, rlon, ralt) = gps_ref?;
            let (ll_scale, alt_scale) = PosMapping::gps_unit_scales(*lat_lon_dege7, *alt_mm);
            let la = (row_value(rows, chunk, 0, row)? * ll_scale).to_radians();
            let lo = (row_value(rows, chunk, 1, row)? * ll_scale).to_radians();
            let al = row_value(rows, chunk, 2, row)? * alt_scale;
            let ned = geo::geodetic_to_ned(la, lo, al, rlat, rlon, ralt).as_vec3();
            Some(geo::ned_to_render(ned) + Vec3::new(0.0, *alt_offset_m as f32, 0.0))
        }
    }
}

fn build_trajectory_from_rows(
    snapshot: &StoreSnapshot,
    config: &VehicleConfig,
    reference: PositionReference,
) -> Option<VehicleTrajectory> {
    let rows = position_row_source(snapshot, &config.pos)?;
    let total_rows = usize::try_from(rows.store.rows).ok()?;
    if total_rows == 0 {
        return Some(VehicleTrajectory::default());
    }

    let gps_ref = reference.origin.map(|[lat, lon, alt]| (lat, lon, alt));
    // Full-resolution path in stored (append) order: no decimation, so vertices
    // never move between rebuilds (fixes the old jiggle) and the GPU upload only
    // writes the new tail. Canonical µs time rides alongside (`chunk.t`, not the
    // f32 cache) so the path can be clipped to the playhead at draw time.
    let mut points = Vec::with_capacity(total_rows);
    let mut times_us = Vec::with_capacity(total_rows);
    for chunk in rows.store.chunks.iter() {
        for row in 0..chunk.len() {
            // Merged timelines include rows belonging only to other signals.
            // Nulls and NaNs both represent absent samples (as in FieldView).
            // Partial fixes and infinities still pass through and break the path.
            if rows
                .col_indices
                .iter()
                .all(|&col| array_row_as_f64(chunk.cols[col].as_ref(), row).is_nan())
            {
                continue;
            }
            let t = chunk.t.value(row).checked_add(rows.offset_us)?;
            times_us.push(t);
            if reference.start_us.is_some_and(|start| t < start) {
                points.push([f32::NAN; 3]);
                continue;
            }
            match position_from_row(&config.pos, &rows, gps_ref, chunk, row) {
                Some(p) => points.push([p.x, p.y, p.z]),
                None => points.push([f32::NAN, f32::NAN, f32::NAN]),
            }
        }
    }

    Some(VehicleTrajectory {
        points,
        times_us,
        reference: reference.origin,
    })
}

fn build_trajectory_by_time(
    snapshot: &StoreSnapshot,
    config: &VehicleConfig,
    reference: PositionReference,
) -> VehicleTrajectory {
    let Some((t0, t1)) = position_topic_range(snapshot, &config.pos) else {
        return VehicleTrajectory::default();
    };
    let gps_ref = reference.origin.map(|[lat, lon, alt]| (lat, lon, alt));
    let span = (t1 - t0).max(1);
    let steps = (span / 50_000).clamp(2, MAX_TRAJECTORY_POINTS as i64) as usize; // ~20 Hz cap
    let mut points = Vec::with_capacity(steps);
    let mut times_us = Vec::with_capacity(steps);
    for i in 0..steps {
        let t = t0 + span * i as i64 / (steps as i64 - 1);
        times_us.push(t);
        if reference.start_us.is_some_and(|start| t < start) {
            points.push([f32::NAN; 3]);
            continue;
        }
        match position_at(snapshot, &config.pos, gps_ref, t) {
            Some(p) => points.push([p.x, p.y, p.z]),
            None => points.push([f32::NAN, f32::NAN, f32::NAN]),
        }
    }
    VehicleTrajectory {
        points,
        times_us,
        reference: reference.origin,
    }
}

#[derive(Debug, Default, Clone)]
pub struct VehicleTrajectory {
    pub reference: Option<[f64; 3]>,
    /// NaN = gap, so the line shader breaks there.
    pub points: Vec<[f32; 3]>,
    /// Canonical µs timestamp, 1:1 with `points`.
    pub times_us: Vec<i64>,
}

pub fn build_trajectory(
    snapshot: &StoreSnapshot,
    config: &VehicleConfig,
    alt_step_m: Option<f64>,
) -> VehicleTrajectory {
    let reference = position_reference(snapshot, config, alt_step_m);
    build_trajectory_from_rows(snapshot, config, reference)
        .unwrap_or_else(|| build_trajectory_by_time(snapshot, config, reference))
}

/// Raw geodetic sample: canonical µs time + WGS84 degrees/metres.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct GeodeticSample {
    pub t_us: i64,
    pub lat_deg: f64,
    pub lon_deg: f64,
    pub alt_m: f64,
}

/// Full-resolution geodetic rows for a GPS-mapped vehicle, in stored order.
/// Inner `None` = gap (invalid row or pre-fix `(0, 0)`); outer `None` = not a
/// GPS mapping or the position columns can't be resolved.
pub(crate) fn geodetic_rows(
    snapshot: &StoreSnapshot,
    config: &VehicleConfig,
) -> Option<Vec<Option<GeodeticSample>>> {
    let PosMapping::Gps {
        lat_lon_dege7,
        alt_mm,
        alt_offset_m,
        ..
    } = &config.pos
    else {
        return None;
    };
    let rows = position_row_source(snapshot, &config.pos)?;
    let (ll_scale, alt_scale) = PosMapping::gps_unit_scales(*lat_lon_dege7, *alt_mm);
    let total_rows = usize::try_from(rows.store.rows).ok()?;
    let mut out = Vec::with_capacity(total_rows);
    for chunk in rows.store.chunks.iter() {
        for row in 0..chunk.len() {
            let sample = || -> Option<GeodeticSample> {
                let lat_deg = row_value(&rows, chunk, 0, row)? * ll_scale;
                let lon_deg = row_value(&rows, chunk, 1, row)? * ll_scale;
                let alt_m = row_value(&rows, chunk, 2, row)? * alt_scale + alt_offset_m;
                (lat_deg != 0.0 || lon_deg != 0.0).then_some(GeodeticSample {
                    t_us: chunk.t.value(row),
                    lat_deg,
                    lon_deg,
                    alt_m,
                })
            };
            out.push(sample());
        }
    }
    Some(out)
}

/// Resolve a NED- or ENU-mapped vehicle's geodetic origin to `(lat_rad, lon_rad, alt_m)`.
pub(crate) fn ned_reference_origin(
    snapshot: &StoreSnapshot,
    config: &VehicleConfig,
) -> Option<(f64, f64, f64)> {
    let (PosMapping::Ned { reference, .. } | PosMapping::Enu { reference, .. }) = &config.pos
    else {
        return None;
    };
    match reference.as_ref()? {
        NedReference::Manual(geo_ref) => Some((
            geo_ref.lat_deg.to_radians(),
            geo_ref.lon_deg.to_radians(),
            geo_ref.alt_m,
        )),
        NedReference::Fields { lat, lon, alt } => {
            first_valid_fix_by_time(snapshot, *lat, *lon, *alt, 1.0, 1.0, None).map(|(_, fix)| fix)
        }
    }
}

/// Resolve the geodetic anchor used to place map imagery for a vehicle.
/// GPS mappings use their first valid fix; NED and ENU mappings use their configured
/// manual or field-backed reference.
pub(crate) fn geodetic_reference(
    snapshot: &StoreSnapshot,
    config: &VehicleConfig,
) -> Option<[f64; 3]> {
    let reference = match config.pos {
        PosMapping::Gps { .. } => gps_reference(snapshot, config),
        PosMapping::Ned { .. } | PosMapping::Enu { .. } => ned_reference_origin(snapshot, config),
    }?;
    Some([reference.0, reference.1, reference.2])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use arrow::array::{ArrayRef, Float64Array};
    use arrow::datatypes::DataType;
    use delog_core::chunk::Chunk;
    use delog_core::identity::IdentityRegistry;
    use delog_core::schema::{FieldSchema, TopicSchema};
    use delog_core::store::TopicStore;

    use arrow::array::Int64Array;

    #[test]
    fn vehicle_runtime_defaults_to_an_unassigned_unowned_entry() {
        let runtime = VehicleRuntime::unassigned();

        assert_eq!(runtime.id, 0);
        assert_eq!(runtime.owner, None);
    }

    fn ned_snapshot(
        times: Vec<i64>,
        n: Vec<f64>,
        e: Vec<f64>,
        d: Vec<f64>,
    ) -> (StoreSnapshot, [FieldId; 3]) {
        let mut id = IdentityRegistry::new();
        let src = id.add_source("veh");
        let topic = id.add_topic(src, "POS").unwrap();
        let fnf = id.add_field(topic, "N").unwrap();
        let fef = id.add_field(topic, "E").unwrap();
        let fdf = id.add_field(topic, "D").unwrap();
        let schema = Arc::new(
            TopicSchema::new(
                "POS",
                [
                    FieldSchema::new("N", DataType::Float64, Some("m"), 1.0).unwrap(),
                    FieldSchema::new("E", DataType::Float64, Some("m"), 1.0).unwrap(),
                    FieldSchema::new("D", DataType::Float64, Some("m"), 1.0).unwrap(),
                ],
            )
            .unwrap(),
        );
        let cols: Vec<ArrayRef> = vec![
            Arc::new(Float64Array::from(n)),
            Arc::new(Float64Array::from(e)),
            Arc::new(Float64Array::from(d)),
        ];
        let chunk = Arc::new(Chunk::try_new(Int64Array::from(times), cols, &schema).unwrap());
        let store = Arc::new(TopicStore::from_chunks(Arc::clone(&schema), [chunk]).unwrap());
        let snap = StoreSnapshot::from_registry(&id, [(topic, store)], 0).unwrap();
        (snap, [fnf, fef, fdf])
    }

    // Raw Lat/Lng/Alt columns, no schema multiplier: unit interpretation is up
    // to the vehicle config.
    fn gps_snapshot(
        times: Vec<i64>,
        lat: Vec<f64>,
        lon: Vec<f64>,
        alt: Vec<f64>,
    ) -> (StoreSnapshot, [FieldId; 3]) {
        nullable_gps_snapshot(
            times,
            lat.into_iter().map(Some).collect(),
            lon.into_iter().map(Some).collect(),
            alt.into_iter().map(Some).collect(),
        )
    }

    fn nullable_gps_snapshot(
        times: Vec<i64>,
        lat: Vec<Option<f64>>,
        lon: Vec<Option<f64>>,
        alt: Vec<Option<f64>>,
    ) -> (StoreSnapshot, [FieldId; 3]) {
        let mut id = IdentityRegistry::new();
        let src = id.add_source("veh");
        let topic = id.add_topic(src, "GPS").unwrap();
        let flat = id.add_field(topic, "Lat").unwrap();
        let flon = id.add_field(topic, "Lng").unwrap();
        let falt = id.add_field(topic, "Alt").unwrap();
        let schema = Arc::new(
            TopicSchema::new(
                "GPS",
                [
                    FieldSchema::new("Lat", DataType::Float64, Some("deg"), 1.0).unwrap(),
                    FieldSchema::new("Lng", DataType::Float64, Some("deg"), 1.0).unwrap(),
                    FieldSchema::new("Alt", DataType::Float64, Some("m"), 1.0).unwrap(),
                ],
            )
            .unwrap(),
        );
        let cols: Vec<ArrayRef> = vec![
            Arc::new(Float64Array::from(lat)),
            Arc::new(Float64Array::from(lon)),
            Arc::new(Float64Array::from(alt)),
        ];
        let chunk = Arc::new(Chunk::try_new(Int64Array::from(times), cols, &schema).unwrap());
        let store = Arc::new(TopicStore::from_chunks(Arc::clone(&schema), [chunk]).unwrap());
        let snap = StoreSnapshot::from_registry(&id, [(topic, store)], 0).unwrap();
        (snap, [flat, flon, falt])
    }

    #[test]
    fn gps_unit_scales_select_dege7_and_mm_factors() {
        assert_eq!(PosMapping::gps_unit_scales(false, false), (1.0, 1.0));
        assert_eq!(PosMapping::gps_unit_scales(true, true), (1e-7, 1e-3));
        assert_eq!(PosMapping::gps_unit_scales(true, false), (1e-7, 1.0));
    }

    #[test]
    fn gps_reference_applies_dege7_and_mm_unit_scales() {
        // ArduPilot-style raw integers: lat/lon in degE7, alt in mm.
        let (snap, [lat, lon, alt]) = gps_snapshot(
            vec![0],
            vec![473_977_418.0], // 47.3977418°
            vec![85_503_580.0],  //  8.5503580°
            vec![408_000.0],     // 408 m, stored as mm
        );
        let (ll, am) = PosMapping::gps_unit_scales(true, true);
        let (_, (rlat, rlon, ralt)) =
            first_valid_fix_by_time(&snap, lat, lon, alt, ll, am, None).unwrap();
        assert!(
            (rlat.to_degrees() - 47.397_741_8).abs() < 1e-6,
            "{}",
            rlat.to_degrees()
        );
        assert!(
            (rlon.to_degrees() - 8.550_358_0).abs() < 1e-6,
            "{}",
            rlon.to_degrees()
        );
        assert!((ralt - 408.0).abs() < 1e-3, "{ralt}");
    }

    #[test]
    fn gps_reference_without_flags_uses_raw_degrees_and_metres() {
        let (snap, [lat, lon, alt]) =
            gps_snapshot(vec![0], vec![47.397_741_8], vec![8.550_358_0], vec![408.0]);
        let (ll, am) = PosMapping::gps_unit_scales(false, false);
        let (_, (rlat, _, ralt)) =
            first_valid_fix_by_time(&snap, lat, lon, alt, ll, am, None).unwrap();
        assert!((rlat.to_degrees() - 47.397_741_8).abs() < 1e-6);
        assert!((ralt - 408.0).abs() < 1e-3);
    }

    #[test]
    fn geodetic_reference_uses_gps_first_fix() {
        let (snap, fields) = gps_snapshot(vec![0], vec![47.0], vec![8.0], vec![400.0]);
        let reference = geodetic_reference(&snap, &gps_config(fields, 20.0)).unwrap();
        assert!((reference[0].to_degrees() - 47.0).abs() < 1e-9);
        assert!((reference[1].to_degrees() - 8.0).abs() < 1e-9);
        assert!((reference[2] - 400.0).abs() < 1e-9);
    }

    #[test]
    fn geodetic_reference_uses_manual_ned_origin_and_missing_reference_falls_back_to_none() {
        let (snap, fields) = ned_snapshot(vec![0], vec![0.0], vec![0.0], vec![0.0]);
        assert!(geodetic_reference(&snap, &ned_config(fields)).is_none());
        let mut config = ned_config(fields);
        let PosMapping::Ned { reference, .. } = &mut config.pos else {
            unreachable!("ned_config always creates a NED position mapping")
        };
        *reference = Some(NedReference::Manual(GeoRef {
            lat_deg: 48.0,
            lon_deg: 2.0,
            alt_m: 35.0,
        }));
        let reference = geodetic_reference(&snap, &config).unwrap();
        assert!((reference[0].to_degrees() - 48.0).abs() < 1e-9);
        assert!((reference[1].to_degrees() - 2.0).abs() < 1e-9);
        assert_eq!(reference[2], 35.0);
    }

    fn gps_config(fields: [FieldId; 3], alt_offset_m: f64) -> VehicleConfig {
        VehicleConfig {
            runtime: VehicleRuntime::unassigned(),
            source: SourceId(0),
            label: "v".into(),
            show: true,
            show_path: true,
            pos: PosMapping::Gps {
                lat: fields[0],
                lon: fields[1],
                alt: fields[2],
                lat_lon_dege7: false,
                alt_mm: false,
                alt_offset_m,
            },
            ori: OriMapping::Static,
            model: ModelKind::Cone,
            color: Color32::WHITE,
            path_color: Color32::WHITE,
            scale: 1.0,
        }
    }

    #[test]
    fn gps_alt_offset_raises_render_height_and_positive_is_up() {
        // A +100 m alt offset must raise render +Y: altitude is up-positive, in metres.
        let (snap, f) = gps_snapshot(vec![0], vec![47.0], vec![8.0], vec![400.0]);
        let pose = pose_at(&snap, &gps_config(f, 100.0), 0).unwrap();
        assert!(
            pose.pos.x.abs() < 1e-3 && pose.pos.z.abs() < 1e-3,
            "{:?}",
            pose.pos
        );
        assert!(
            (pose.pos.y - 100.0).abs() < 1e-3,
            "up offset, got {:?}",
            pose.pos
        );
    }

    #[test]
    fn initial_zero_gps_filter_stops_at_the_first_valid_fix() {
        let (snap, f) = gps_snapshot(
            vec![0, 100_000, 200_000, 300_000, 400_000],
            vec![0.0, 47.0, 47.0, 0.0, 0.0],
            vec![8.0, 0.0, 8.0, 8.0, 0.0],
            vec![400.0; 5],
        );
        let config = gps_config(f, 0.0);
        let reference = position_reference(&snap, &config, Some(50.0));
        assert_eq!(reference.start_us, Some(200_000));
        for t in [400_000, 100_000, 300_000, 0, 200_000] {
            assert_eq!(
                pose_at_with_position_reference(&snap, &config, reference, t).is_some(),
                t >= 200_000,
            );
        }
        let trajectory = build_trajectory(&snap, &config, Some(50.0));
        assert_eq!(
            trajectory.times_us,
            vec![0, 100_000, 200_000, 300_000, 400_000]
        );
        assert!(trajectory.points[..2].iter().all(|p| p[0].is_nan()));
        assert!(
            trajectory.points[2..]
                .iter()
                .flatten()
                .all(|v| v.is_finite())
        );
        assert!(Vec3::from_array(trajectory.points[2]).length() < 0.001);
    }

    #[test]
    fn initial_zero_gps_filter_skips_nonfinite_samples_before_the_first_fix() {
        let (snap, f) = gps_snapshot(
            vec![0, 100_000, 200_000, 300_000],
            vec![0.0, f64::NAN, 47.0, 47.0],
            vec![8.0, 8.0, 8.0, 8.0],
            vec![400.0, 400.0, f64::NAN, 410.0],
        );
        let config = gps_config(f, 0.0);
        let reference = position_reference(&snap, &config, Some(50.0));
        assert_eq!(reference.start_us, Some(300_000));
        assert_eq!(reference.origin.map(|o| o[2]), Some(410.0));
        assert!(reference.origin.unwrap().iter().all(|v| v.is_finite()));
    }

    #[test]
    fn altitude_step_before_the_estimator_settles_moves_the_origin_past_it() {
        let times: Vec<i64> = (0..25).map(|i| 7_693_965 + i * 40_000).collect();
        let alt: Vec<f64> = (0..25)
            .map(|i| {
                if i < 19 {
                    -0.36 - i as f64 * 0.04
                } else {
                    500.85
                }
            })
            .collect();
        let (snap, f) = gps_snapshot(
            times.clone(),
            vec![43.827_188_1; 25],
            vec![2.738_144_2; 25],
            alt,
        );
        let config = gps_config(f, 0.0);

        let settled = position_reference(&snap, &config, Some(50.0));
        assert_eq!(settled.start_us, Some(times[19]));
        assert_eq!(settled.origin.map(|o| o[2]), Some(500.85));

        let trajectory = build_trajectory(&snap, &config, Some(50.0));
        assert!(trajectory.points[..19].iter().all(|p| p[1].is_nan()));
        assert!(
            trajectory.points[19..]
                .iter()
                .all(|p| p[1].abs() < 0.001 && p[1].is_finite())
        );

        let raw = position_reference(&snap, &config, None);
        assert_eq!(raw.start_us, None);
        assert_eq!(raw.origin.map(|o| o[2]), Some(-0.36));
        let raw_trajectory = build_trajectory(&snap, &config, None);
        assert!((raw_trajectory.points[24][1] - 501.21).abs() < 0.01);
    }

    #[test]
    fn altitude_step_after_the_vehicle_leaves_the_pad_keeps_the_original_origin() {
        let times: Vec<i64> = (0..40).map(|i| i * 100_000).collect();
        let lat: Vec<f64> = (0..40).map(|i| 43.0 + i as f64 * 0.000_1).collect();
        let alt: Vec<f64> = (0..40)
            .map(|i| if i < 30 { 100.0 } else { 900.0 })
            .collect();
        let (snap, f) = gps_snapshot(times, lat, vec![2.0; 40], alt);
        let config = gps_config(f, 0.0);
        let reference = position_reference(&snap, &config, Some(50.0));
        assert_eq!(reference.start_us, Some(0));
        assert_eq!(reference.origin.map(|o| o[2]), Some(100.0));
    }

    #[test]
    fn altitude_jump_threshold_decides_whether_the_step_moves_the_origin() {
        let times: Vec<i64> = (0..25).map(|i| 7_693_965 + i * 40_000).collect();
        let alt: Vec<f64> = (0..25)
            .map(|i| if i < 19 { -0.36 } else { 500.85 })
            .collect();
        let (snap, f) = gps_snapshot(
            times.clone(),
            vec![43.827_188_1; 25],
            vec![2.738_144_2; 25],
            alt,
        );
        let config = gps_config(f, 0.0);
        for (threshold, expected_start, expected_alt) in [
            (50.0, Some(times[19]), 500.85),
            (400.0, Some(times[19]), 500.85),
            (600.0, Some(times[0]), -0.36),
        ] {
            let reference = position_reference(&snap, &config, Some(threshold));
            assert_eq!(reference.start_us, expected_start, "at {threshold} m");
            assert_eq!(
                reference.origin.map(|o| o[2]),
                Some(expected_alt),
                "at {threshold} m",
            );
        }
    }

    #[test]
    fn initial_zero_gps_filter_can_be_disabled() {
        let (snap, f) = gps_snapshot(
            vec![0, 100_000],
            vec![0.0, 47.0],
            vec![8.0, 8.0],
            vec![400.0; 2],
        );
        let config = gps_config(f, 0.0);
        let reference = position_reference(&snap, &config, None);
        assert!(pose_at_with_position_reference(&snap, &config, reference, 0).is_some());
        let trajectory = build_trajectory(&snap, &config, None);
        assert!(trajectory.points.iter().flatten().all(|v| v.is_finite()));
    }

    #[test]
    fn initial_zero_gps_filter_waits_when_no_valid_fix_exists() {
        let (snap, f) = gps_snapshot(
            vec![0, 100_000],
            vec![0.0, 47.0],
            vec![8.0, 0.0],
            vec![400.0; 2],
        );
        let config = gps_config(f, 0.0);
        let reference = position_reference(&snap, &config, Some(50.0));
        assert_eq!(reference.origin, None);
        assert!(pose_at_with_position_reference(&snap, &config, reference, 100_000).is_none());
        let trajectory = build_trajectory(&snap, &config, Some(50.0));
        assert!(trajectory.points.iter().all(|p| p[0].is_nan()));
    }

    #[test]
    fn initial_zero_gps_filter_leaves_ned_positions_unchanged() {
        let (snap, f) = ned_snapshot(
            vec![0, 100_000, 200_000],
            vec![0.0, 10.0, 0.0],
            vec![0.0; 3],
            vec![0.0; 3],
        );
        let config = ned_config(f);
        let reference = position_reference(&snap, &config, Some(50.0));
        assert!(pose_at_with_position_reference(&snap, &config, reference, 0).is_some());
        let trajectory = build_trajectory(&snap, &config, Some(50.0));
        assert_eq!(
            trajectory.points,
            vec![[0.0, 0.0, 0.0], [0.0, 0.0, -10.0], [0.0, 0.0, 0.0]]
        );
    }

    fn enu_config(fields: [FieldId; 3], reference: Option<NedReference>) -> VehicleConfig {
        VehicleConfig {
            pos: PosMapping::Enu {
                east: fields[0],
                north: fields[1],
                up: fields[2],
                reference,
            },
            ..ned_config(fields)
        }
    }

    #[test]
    fn enu_positions_match_the_same_track_in_ned() {
        let times = vec![0, 100_000];
        let (ned, n) = ned_snapshot(
            times.clone(),
            vec![10.0, 11.0],
            vec![20.0, 22.0],
            vec![-30.0, -33.0],
        );
        let (enu, e) = ned_snapshot(times, vec![20.0, 22.0], vec![10.0, 11.0], vec![30.0, 33.0]);
        let ned_config = ned_config(n);
        let enu_config = enu_config(e, None);

        let pose = pose_at(&enu, &enu_config, 100_000).unwrap();
        assert_eq!(pose.pos, Vec3::new(22.0, 33.0, -11.0));
        assert_eq!(pose.pos, pose_at(&ned, &ned_config, 100_000).unwrap().pos);

        let trajectory = build_trajectory(&enu, &enu_config, None);
        assert_eq!(
            trajectory.points,
            vec![[20.0, 30.0, -10.0], [22.0, 33.0, -11.0]]
        );
        assert_eq!(
            trajectory.points,
            build_trajectory(&ned, &ned_config, None).points
        );
    }

    #[test]
    fn enu_geodetic_reference_uses_the_configured_origin() {
        let (snap, f) = ned_snapshot(vec![0], vec![0.0], vec![0.0], vec![0.0]);
        assert!(geodetic_reference(&snap, &enu_config(f, None)).is_none());
        let manual = NedReference::Manual(GeoRef {
            lat_deg: 48.0,
            lon_deg: 2.0,
            alt_m: 35.0,
        });
        let reference = geodetic_reference(&snap, &enu_config(f, Some(manual))).unwrap();
        assert!((reference[0].to_degrees() - 48.0).abs() < 1e-9);
        assert!((reference[1].to_degrees() - 2.0).abs() < 1e-9);
        assert_eq!(reference[2], 35.0);
    }

    #[test]
    fn shared_frame_aligns_gps_vehicles_with_different_first_fixes() {
        let (first, f) = gps_snapshot(
            vec![0, 1_000_000],
            vec![47.0, 47.01],
            vec![8.0, 8.01],
            vec![300.0, 450.0],
        );
        let (second, g) = gps_snapshot(vec![0], vec![47.01], vec![8.01], vec![450.0]);
        let a = gps_config(f, 0.0);
        let b = gps_config(g, 0.0);
        let frame = crate::scene3d::frame::SceneFrame {
            reference: geodetic_reference(&first, &a),
        };
        let a_pose = pose_at(&first, &a, 1_000_000).unwrap();
        let b_pose = pose_at(&second, &b, 0)
            .unwrap()
            .transformed(frame.transform(geodetic_reference(&second, &b)));
        assert!((a_pose.pos - b_pose.pos).length() < 0.01);
    }

    #[test]
    fn shared_frame_aligns_referenced_ned_with_gps() {
        let (gps, f) = gps_snapshot(
            vec![0, 1_000_000],
            vec![47.0, 47.0],
            vec![8.0, 8.0],
            vec![300.0, 450.0],
        );
        let (ned, g) = ned_snapshot(vec![0], vec![0.0], vec![0.0], vec![-50.0]);
        let a = gps_config(f, 0.0);
        let mut b = ned_config(g);
        if let PosMapping::Ned { reference, .. } = &mut b.pos {
            *reference = Some(NedReference::Manual(GeoRef {
                lat_deg: 47.0,
                lon_deg: 8.0,
                alt_m: 400.0,
            }));
        }
        let frame = crate::scene3d::frame::SceneFrame {
            reference: geodetic_reference(&gps, &a),
        };
        let a_pose = pose_at(&gps, &a, 1_000_000).unwrap();
        let b_pose = pose_at(&ned, &b, 0)
            .unwrap()
            .transformed(frame.transform(geodetic_reference(&ned, &b)));
        assert!((a_pose.pos - b_pose.pos).length() < 0.001);
        assert!((b_pose.pos.y - 150.0).abs() < 0.001);
    }

    #[test]
    fn shared_frame_rotates_vehicle_attitude() {
        let frame = crate::scene3d::frame::SceneFrame {
            reference: Some([0.0, 0.0, 0.0]),
        };
        let pose = Pose {
            pos: Vec3::ZERO,
            rot: Mat3::IDENTITY,
        }
        .transformed(frame.transform(Some([0.0, std::f64::consts::FRAC_PI_2, 0.0])));
        assert!((pose.rot * Vec3::Y - Vec3::X).length() < 1e-6);
    }

    #[test]
    fn shared_frame_keeps_trajectory_aligned_when_the_scene_origin_changes() {
        let (snap, f) = gps_snapshot(
            vec![0, 1_000_000],
            vec![47.0, 47.0],
            vec![8.0, 8.0],
            vec![400.0, 450.0],
        );
        let config = gps_config(f, 20.0);
        let trajectory = build_trajectory(&snap, &config, None);
        for altitude in [300.0, 350.0] {
            let frame = crate::scene3d::frame::SceneFrame {
                reference: Some([47.0_f64.to_radians(), 8.0_f64.to_radians(), altitude]),
            };
            let transform = frame.transform(trajectory.reference);
            let point = transform
                .transform_point3(Vec3::from_array(trajectory.points[1]).as_dvec3())
                .as_vec3();
            assert!((point.y - (470.0 - altitude) as f32).abs() < 0.001);
            let pose = pose_at(&snap, &config, 1_000_000)
                .unwrap()
                .transformed(frame.transform(geodetic_reference(&snap, &config)));
            assert!((point - pose.pos).length() < 0.001);
        }
    }

    fn ned_config(fields: [FieldId; 3]) -> VehicleConfig {
        VehicleConfig {
            runtime: VehicleRuntime::unassigned(),
            source: SourceId(0),
            label: "v".into(),
            show: true,
            show_path: true,
            pos: PosMapping::Ned {
                north: fields[0],
                east: fields[1],
                down: fields[2],
                reference: None,
            },
            ori: OriMapping::Static,
            model: ModelKind::Cone,
            color: Color32::WHITE,
            path_color: Color32::WHITE,
            scale: 1.0,
        }
    }

    #[test]
    fn none_model_is_a_preset_that_draws_no_mesh() {
        assert!(ModelKind::PRESETS.contains(&ModelKind::None));
        assert!(!ModelKind::None.has_mesh());
        for kind in [
            ModelKind::Quad,
            ModelKind::FixedWing,
            ModelKind::DeltaWing,
            ModelKind::Cone,
            ModelKind::Sphere,
            ModelKind::Cube,
            ModelKind::CustomGlb("x.glb".into()),
        ] {
            assert!(kind.has_mesh(), "{}", kind.label());
        }
    }

    #[test]
    fn model_orientation_offsets_map_mesh_axes_to_body_axes() {
        // Each offset is a proper rotation: mesh-up (+Y) → body-up (−Z), authored
        // nose → body +X (nose is mesh −Z for Quad/Delta, mesh +X for the rest).
        for kind in [
            ModelKind::Quad,
            ModelKind::FixedWing,
            ModelKind::DeltaWing,
            ModelKind::Cone,
            ModelKind::Sphere,
            ModelKind::Cube,
            ModelKind::CustomGlb("x.glb".into()),
        ] {
            let m = kind.orientation_offset();
            let label = kind.label();
            assert!((m.determinant() - 1.0).abs() < 1e-6, "{label}");
            assert!(
                (m * Vec3::Y - Vec3::NEG_Z).length() < 1e-6,
                "{label}: mesh up should map to body up (−Z)"
            );
            let nose = match kind {
                ModelKind::Quad | ModelKind::DeltaWing => Vec3::NEG_Z,
                _ => Vec3::X,
            };
            assert!(
                (m * nose - Vec3::X).length() < 1e-6,
                "{label}: nose should map to body +X"
            );
        }
    }

    #[test]
    fn level_attitude_renders_models_upright_facing_north() {
        // Static = level attitude: mesh-up ends render-up (+Y), nose ends render north (−Z).
        let (snap, f) = ned_snapshot(vec![0], vec![0.0], vec![0.0], vec![0.0]);
        for kind in [ModelKind::Quad, ModelKind::FixedWing, ModelKind::Cone] {
            let config = VehicleConfig {
                model: kind.clone(),
                ..ned_config(f)
            };
            let rot = pose_at(&snap, &config, 0).unwrap().rot;
            assert!(
                (rot * Vec3::Y - Vec3::Y).length() < 1e-5,
                "{}: mesh up should render up",
                kind.label()
            );
            let nose = match kind {
                ModelKind::Quad | ModelKind::DeltaWing => Vec3::NEG_Z,
                _ => Vec3::X,
            };
            assert!(
                (rot * nose - Vec3::NEG_Z).length() < 1e-5,
                "{}: nose should render north (−Z)",
                kind.label()
            );
        }
    }

    #[test]
    fn ned_pose_maps_to_render_space() {
        // N=10, E=20, D=-5 → render (E, −D, −N) = (20, 5, −10).
        let (snap, f) = ned_snapshot(vec![0], vec![10.0], vec![20.0], vec![-5.0]);
        let pose = pose_at(&snap, &ned_config(f), 0).unwrap();
        assert!(
            (pose.pos - Vec3::new(20.0, 5.0, -10.0)).length() < 1e-4,
            "{:?}",
            pose.pos
        );
    }

    #[test]
    fn trajectory_follows_the_path_in_render_space() {
        // A straight line north 0→100 m over 0..2 s.
        let (snap, f) = ned_snapshot(
            vec![0, 1_000_000, 2_000_000],
            vec![0.0, 50.0, 100.0],
            vec![0.0, 0.0, 0.0],
            vec![0.0, 0.0, 0.0],
        );
        let traj = build_trajectory(&snap, &ned_config(f), None).points;
        assert!(traj.len() >= 2);
        // North maps to render −Z, so z should sweep 0 → −100.
        let first = traj.first().unwrap();
        let last = traj.last().unwrap();
        assert!(first[2].abs() < 1.0, "start near origin, got {first:?}");
        assert!(
            (last[2] + 100.0).abs() < 2.0,
            "end near −100 Z, got {last:?}"
        );
    }

    #[test]
    fn trajectory_emits_one_timestamp_per_point_in_nondecreasing_order() {
        let (snap, f) = ned_snapshot(
            vec![0, 1_000_000, 2_000_000],
            vec![0.0, 50.0, 100.0],
            vec![0.0, 0.0, 0.0],
            vec![0.0, 0.0, 0.0],
        );
        let traj = build_trajectory(&snap, &ned_config(f), None);
        assert_eq!(
            traj.points.len(),
            traj.times_us.len(),
            "1:1 point/time alignment"
        );
        assert_eq!(traj.times_us, vec![0, 1_000_000, 2_000_000]);
        assert!(
            traj.times_us.windows(2).all(|w| w[0] <= w[1]),
            "row-order path has non-decreasing timestamps",
        );
    }

    #[test]
    fn trajectory_timestamps_include_the_source_offset() {
        let (mut snap, f) = ned_snapshot(
            vec![1_784_120_700_000_000, 1_784_120_800_000_000],
            vec![0.0, 10.0],
            vec![0.0, 0.0],
            vec![0.0, 0.0],
        );
        let mut sources = snap.sources.to_vec();
        sources[0].entry.offset_us = -1_784_120_623_158_000;
        snap.sources = Arc::from(sources);

        let traj = build_trajectory(&snap, &ned_config(f), None);

        assert_eq!(traj.times_us, vec![76_842_000, 176_842_000]);
    }

    #[test]
    fn trajectory_partition_point_clips_prefix_at_a_mid_time() {
        let (snap, f) = ned_snapshot(
            vec![0, 1_000_000, 2_000_000],
            vec![0.0, 50.0, 100.0],
            vec![0.0, 0.0, 0.0],
            vec![0.0, 0.0, 0.0],
        );
        let traj = build_trajectory(&snap, &ned_config(f), None);
        // Playhead exactly on the middle sample includes the first two points.
        let visible = traj.times_us.partition_point(|&t| t <= 1_000_000);
        assert_eq!(visible, 2);
        // Before the first sample: nothing flown yet.
        assert_eq!(traj.times_us.partition_point(|&t| t <= -1), 0);
        // At/after the last sample: the full path.
        assert_eq!(
            traj.times_us.partition_point(|&t| t <= 2_000_000),
            traj.points.len()
        );
    }

    #[test]
    fn trajectory_connects_sparse_gps_samples_and_keeps_playhead_times() {
        // Other signals contribute rows between each GPS fix in a merged export.
        let (snap, fields) = nullable_gps_snapshot(
            vec![0, 1_000_000, 2_000_000, 3_000_000, 4_000_000],
            vec![None, Some(47.0), Some(f64::NAN), Some(47.001), None],
            vec![None, Some(8.0), Some(f64::NAN), Some(8.0), None],
            vec![None, Some(400.0), Some(f64::NAN), Some(400.0), None],
        );
        let traj = build_trajectory(&snap, &gps_config(fields, 0.0), None);
        assert_eq!(traj.times_us, vec![1_000_000, 3_000_000]);
        assert_eq!(traj.points.len(), 2);
        assert!(traj.points.iter().flatten().all(|v| v.is_finite()));
        assert!(traj.points[0][2].abs() < 0.01);
        assert!((traj.points[1][2] + 111.18).abs() < 0.1);
        assert_eq!(traj.times_us.partition_point(|&t| t <= 2_000_000), 1);
    }

    #[test]
    fn trajectory_preserves_partial_and_nonfinite_gps_gaps() {
        let (snap, fields) = nullable_gps_snapshot(
            vec![0, 1_000_000, 2_000_000, 3_000_000, 4_000_000],
            vec![
                Some(47.0),
                Some(47.001),
                Some(f64::NAN),
                Some(f64::INFINITY),
                Some(47.004),
            ],
            vec![Some(8.0), None, Some(f64::NAN), Some(8.0), Some(8.0)],
            vec![
                Some(400.0),
                Some(400.0),
                Some(400.0),
                Some(400.0),
                Some(400.0),
            ],
        );
        let traj = build_trajectory(&snap, &gps_config(fields, 0.0), None);
        assert_eq!(
            traj.times_us,
            vec![0, 1_000_000, 2_000_000, 3_000_000, 4_000_000]
        );
        assert_eq!(traj.points.len(), 5);
        assert!(traj.points[0].iter().all(|v| v.is_finite()));
        assert!(traj.points[1..4].iter().flatten().all(|v| v.is_nan()));
        assert!(traj.points[4].iter().all(|v| v.is_finite()));
    }

    #[test]
    fn trajectory_uses_position_rows_without_time_resampling_duplicates() {
        // A 10 Hz live position topic should contribute its actual rows once.
        // Resampling at a fixed time interval duplicates Prev samples and makes
        // long live paths increasingly expensive to rebuild as chunks accrue.
        let (snap, f) = ned_snapshot(
            vec![0, 100_000, 200_000],
            vec![0.0, 10.0, 20.0],
            vec![0.0, 0.0, 0.0],
            vec![0.0, 0.0, 0.0],
        );
        let traj = build_trajectory(&snap, &ned_config(f), None).points;
        assert_eq!(traj.len(), 3);
        assert!((traj[0][2] - 0.0).abs() < 1e-4, "{traj:?}");
        assert!((traj[1][2] + 10.0).abs() < 1e-4, "{traj:?}");
        assert!((traj[2][2] + 20.0).abs() < 1e-4, "{traj:?}");
    }

    #[test]
    fn geodetic_rows_returns_raw_samples_with_alt_offset() {
        let (snap, f) = gps_snapshot(
            vec![0, 1_000_000, 2_000_000],
            vec![47.5, 47.500_1, 47.500_2],
            vec![8.25, 8.25, 8.25],
            vec![400.0, 401.0, 402.0],
        );
        let rows = geodetic_rows(&snap, &gps_config(f, 10.0)).unwrap();
        assert_eq!(rows.len(), 3);
        let s = rows[1].unwrap();
        assert_eq!(s.t_us, 1_000_000);
        assert!((s.lat_deg - 47.500_1).abs() < 1e-9);
        assert!((s.lon_deg - 8.25).abs() < 1e-9);
        assert!(
            (s.alt_m - 411.0).abs() < 1e-9,
            "alt_offset applied, got {}",
            s.alt_m
        );
    }

    #[test]
    fn geodetic_rows_marks_zero_fixes_as_gaps() {
        let (snap, f) = gps_snapshot(
            vec![0, 1_000_000],
            vec![0.0, 47.5],
            vec![0.0, 8.25],
            vec![0.0, 400.0],
        );
        let rows = geodetic_rows(&snap, &gps_config(f, 0.0)).unwrap();
        assert!(rows[0].is_none(), "zero fix should be a gap");
        assert!(rows[1].is_some());
    }

    #[test]
    fn geodetic_rows_is_none_for_ned_mappings() {
        let (snap, f) = ned_snapshot(vec![0], vec![1.0], vec![2.0], vec![3.0]);
        assert!(geodetic_rows(&snap, &ned_config(f)).is_none());
    }

    #[test]
    fn ned_reference_origin_resolves_manual_reference() {
        let (snap, f) = ned_snapshot(vec![0], vec![0.0], vec![0.0], vec![0.0]);
        let mut config = ned_config(f);
        config.pos = PosMapping::Ned {
            north: f[0],
            east: f[1],
            down: f[2],
            reference: Some(NedReference::Manual(GeoRef {
                lat_deg: 47.5,
                lon_deg: 8.25,
                alt_m: 400.0,
            })),
        };
        let (lat, lon, alt) = ned_reference_origin(&snap, &config).unwrap();
        assert!((lat.to_degrees() - 47.5).abs() < 1e-9);
        assert!((lon.to_degrees() - 8.25).abs() < 1e-9);
        assert!((alt - 400.0).abs() < 1e-9);
    }

    #[test]
    fn ned_reference_origin_resolves_fields_reference() {
        let (snap, [flat, flon, falt]) = gps_snapshot(vec![0], vec![47.5], vec![8.25], vec![400.0]);
        let f = [flat, flon, falt];
        let config = VehicleConfig {
            pos: PosMapping::Ned {
                north: f[0],
                east: f[1],
                down: f[2],
                reference: Some(NedReference::Fields {
                    lat: flat,
                    lon: flon,
                    alt: falt,
                }),
            },
            ..gps_config(f, 0.0)
        };
        let (lat, _, alt) = ned_reference_origin(&snap, &config).unwrap();
        assert!((lat.to_degrees() - 47.5).abs() < 1e-9);
        assert!((alt - 400.0).abs() < 1e-9);
    }

    #[test]
    fn ned_reference_origin_is_none_without_reference() {
        let (snap, f) = ned_snapshot(vec![0], vec![0.0], vec![0.0], vec![0.0]);
        assert!(ned_reference_origin(&snap, &ned_config(f)).is_none());
    }
}
