use delog_core::identity::{FieldId, SourceId, TopicId};
use delog_core::snapshot::StoreSnapshot;
use egui::Color32;

use crate::scene3d::vehicle::{
    GeoRef, ModelKind, NedReference, OriMapping, PosMapping, VehicleConfig, VehicleRuntime,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PosMode {
    Ned,
    Enu,
    Gps,
}

impl PosMode {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Ned => "Local NED",
            Self::Enu => "Local ENU",
            Self::Gps => "Global GPS",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum OriMode {
    Static,
    Euler,
    Quat,
}

#[derive(Clone)]
pub(super) struct Draft {
    pub(super) runtime: VehicleRuntime,
    pub(super) label: String,
    pub(super) show: bool,
    pub(super) show_path: bool,
    pub(super) source: Option<SourceId>,
    pub(super) pos_topic: Option<TopicId>,
    pub(super) pos_mode: PosMode,
    pub(super) north: Option<FieldId>,
    pub(super) east: Option<FieldId>,
    pub(super) down: Option<FieldId>,
    pub(super) up: Option<FieldId>,
    pub(super) lat: Option<FieldId>,
    pub(super) lon: Option<FieldId>,
    pub(super) alt: Option<FieldId>,
    /// degE7 integers (×1e-7 → degrees).
    pub(super) lat_lon_dege7: bool,
    /// millimetres (×1e-3 → metres).
    pub(super) alt_mm: bool,
    /// metres, up-positive.
    pub(super) alt_offset_m: f64,
    pub(super) ned_has_ref: bool,
    /// Reference from fixed values (true) or from columns (false).
    pub(super) ned_ref_manual: bool,
    pub(super) ref_lat: f64,
    pub(super) ref_lon: f64,
    pub(super) ref_alt: f64,
    pub(super) ref_lat_f: Option<FieldId>,
    pub(super) ref_lon_f: Option<FieldId>,
    pub(super) ref_alt_f: Option<FieldId>,
    pub(super) ori_topic: Option<TopicId>,
    pub(super) ori_mode: OriMode,
    pub(super) roll: Option<FieldId>,
    pub(super) pitch: Option<FieldId>,
    pub(super) yaw: Option<FieldId>,
    pub(super) euler_degrees: bool,
    pub(super) qw: Option<FieldId>,
    pub(super) qx: Option<FieldId>,
    pub(super) qy: Option<FieldId>,
    pub(super) qz: Option<FieldId>,
    pub(super) model: ModelKind,
    pub(super) custom_path: String,
    pub(super) color: Color32,
    pub(super) path_color: Color32,
    pub(super) scale: f32,
    pub(super) selected_profile: Option<String>,
}

impl Default for Draft {
    fn default() -> Self {
        Self {
            runtime: VehicleRuntime::unassigned(),
            label: "Vehicle".into(),
            show: true,
            show_path: true,
            source: None,
            pos_topic: None,
            pos_mode: PosMode::Ned,
            north: None,
            east: None,
            down: None,
            up: None,
            lat: None,
            lon: None,
            alt: None,
            lat_lon_dege7: false,
            alt_mm: false,
            alt_offset_m: 0.0,
            ned_has_ref: false,
            ned_ref_manual: false,
            ref_lat: 0.0,
            ref_lon: 0.0,
            ref_alt: 0.0,
            ref_lat_f: None,
            ref_lon_f: None,
            ref_alt_f: None,
            ori_topic: None,
            ori_mode: OriMode::Static,
            roll: None,
            pitch: None,
            yaw: None,
            euler_degrees: true,
            qw: None,
            qx: None,
            qy: None,
            qz: None,
            model: ModelKind::FixedWing,
            custom_path: String::new(),
            color: Color32::from_rgb(90, 170, 255),
            path_color: Color32::from_rgb(255, 170, 60),
            scale: 1.0,
            selected_profile: None,
        }
    }
}

impl Draft {
    pub(super) fn from_config(cfg: &VehicleConfig, snapshot: &StoreSnapshot) -> Self {
        let topic_of = |f: FieldId| field_topic(snapshot, f);
        let mut d = Draft {
            runtime: cfg.runtime.clone(),
            label: cfg.label.clone(),
            show: cfg.show,
            show_path: cfg.show_path,
            source: Some(cfg.source),
            model: cfg.model.clone(),
            custom_path: match &cfg.model {
                ModelKind::CustomGlb(p) => p.to_string_lossy().into_owned(),
                _ => String::new(),
            },
            color: cfg.color,
            path_color: cfg.path_color,
            scale: cfg.scale,
            ..Draft::default()
        };
        match &cfg.pos {
            PosMapping::Ned {
                north,
                east,
                down,
                reference,
            } => {
                d.pos_mode = PosMode::Ned;
                d.pos_topic = topic_of(*north);
                d.north = Some(*north);
                d.east = Some(*east);
                d.down = Some(*down);
                d.set_reference(reference.as_ref());
            }
            PosMapping::Enu {
                east,
                north,
                up,
                reference,
            } => {
                d.pos_mode = PosMode::Enu;
                d.pos_topic = topic_of(*east);
                d.east = Some(*east);
                d.north = Some(*north);
                d.up = Some(*up);
                d.set_reference(reference.as_ref());
            }
            PosMapping::Gps {
                lat,
                lon,
                alt,
                lat_lon_dege7,
                alt_mm,
                alt_offset_m,
            } => {
                d.pos_mode = PosMode::Gps;
                d.pos_topic = topic_of(*lat);
                d.lat = Some(*lat);
                d.lon = Some(*lon);
                d.alt = Some(*alt);
                d.lat_lon_dege7 = *lat_lon_dege7;
                d.alt_mm = *alt_mm;
                d.alt_offset_m = *alt_offset_m;
            }
        }
        match &cfg.ori {
            OriMapping::Static => d.ori_mode = OriMode::Static,
            OriMapping::Euler {
                roll,
                pitch,
                yaw,
                degrees,
            } => {
                d.ori_mode = OriMode::Euler;
                d.ori_topic = topic_of(*roll);
                d.roll = Some(*roll);
                d.pitch = Some(*pitch);
                d.yaw = Some(*yaw);
                d.euler_degrees = *degrees;
            }
            OriMapping::Quat { w, x, y, z } => {
                d.ori_mode = OriMode::Quat;
                d.ori_topic = topic_of(*w);
                d.qw = Some(*w);
                d.qx = Some(*x);
                d.qy = Some(*y);
                d.qz = Some(*z);
            }
        }
        d
    }

    #[allow(dead_code)]
    pub(super) fn apply_config_preserving_label(
        &mut self,
        cfg: &VehicleConfig,
        snapshot: &StoreSnapshot,
    ) {
        let previous_label = self.label.clone();
        *self = Draft::from_config(cfg, snapshot);
        self.label = previous_label;
    }

    fn set_reference(&mut self, reference: Option<&NedReference>) {
        match reference {
            None => {}
            Some(NedReference::Manual(r)) => {
                self.ned_has_ref = true;
                self.ned_ref_manual = true;
                self.ref_lat = r.lat_deg;
                self.ref_lon = r.lon_deg;
                self.ref_alt = r.alt_m;
            }
            Some(NedReference::Fields { lat, lon, alt }) => {
                self.ned_has_ref = true;
                self.ned_ref_manual = false;
                self.ref_lat_f = Some(*lat);
                self.ref_lon_f = Some(*lon);
                self.ref_alt_f = Some(*alt);
            }
        }
    }

    fn reference(&self) -> Option<NedReference> {
        if !self.ned_has_ref {
            None
        } else if self.ned_ref_manual {
            Some(NedReference::Manual(GeoRef {
                lat_deg: self.ref_lat,
                lon_deg: self.ref_lon,
                alt_m: self.ref_alt,
            }))
        } else {
            Some(NedReference::Fields {
                lat: self.ref_lat_f?,
                lon: self.ref_lon_f?,
                alt: self.ref_alt_f?,
            })
        }
    }

    pub(super) fn is_incomplete(&self) -> bool {
        self.build().is_none()
    }

    pub(super) fn build(&self) -> Option<VehicleConfig> {
        let source = self.source?;
        let pos = match self.pos_mode {
            PosMode::Ned => PosMapping::Ned {
                north: self.north?,
                east: self.east?,
                down: self.down?,
                reference: self.reference(),
            },
            PosMode::Enu => PosMapping::Enu {
                east: self.east?,
                north: self.north?,
                up: self.up?,
                reference: self.reference(),
            },
            PosMode::Gps => PosMapping::Gps {
                lat: self.lat?,
                lon: self.lon?,
                alt: self.alt?,
                lat_lon_dege7: self.lat_lon_dege7,
                alt_mm: self.alt_mm,
                alt_offset_m: self.alt_offset_m,
            },
        };
        let ori = match self.ori_mode {
            OriMode::Static => OriMapping::Static,
            OriMode::Euler => OriMapping::Euler {
                roll: self.roll?,
                pitch: self.pitch?,
                yaw: self.yaw?,
                degrees: self.euler_degrees,
            },
            OriMode::Quat => OriMapping::Quat {
                w: self.qw?,
                x: self.qx?,
                y: self.qy?,
                z: self.qz?,
            },
        };
        let model = if let ModelKind::CustomGlb(_) = self.model {
            ModelKind::CustomGlb(self.custom_path.clone().into())
        } else {
            self.model.clone()
        };
        Some(VehicleConfig {
            runtime: self.runtime.clone(),
            source,
            label: self.label.clone(),
            show: self.show,
            show_path: self.show_path,
            pos,
            ori,
            model,
            color: self.color,
            path_color: self.path_color,
            scale: self.scale.max(0.01),
        })
    }
}

pub(super) fn field_topic(snapshot: &StoreSnapshot, field: FieldId) -> Option<TopicId> {
    snapshot.fields.get(field.index()).map(|f| f.topic)
}

pub(super) fn source_topics(snapshot: &StoreSnapshot, source: SourceId) -> Vec<(TopicId, String)> {
    let mut out = Vec::new();
    for src in snapshot.sources.iter() {
        if src.entry.id != source || src.entry.removed {
            continue;
        }
        for &topic_id in src.topics.iter() {
            if let Some(topic) = snapshot.topic(topic_id)
                && !topic.entry.removed
            {
                out.push((topic_id, topic.entry.name.clone()));
            }
        }
    }
    out.sort_by_key(|(_, name)| name.to_ascii_lowercase());
    out
}

pub(super) fn topic_fields(snapshot: &StoreSnapshot, topic: TopicId) -> Vec<(FieldId, String)> {
    snapshot
        .fields
        .iter()
        .filter(|f| f.topic == topic && !f.removed)
        .map(|f| (f.id, f.name.clone()))
        .collect()
}

pub(super) fn general_summary(draft: &Draft, source_name: Option<&str>) -> String {
    let source = source_name.unwrap_or("No source");
    format!("{source} \u{b7} {}", draft.model.label())
}

pub(super) fn position_summary(draft: &Draft, topic_name: Option<&str>) -> String {
    let mut parts = Vec::new();
    match draft.pos_mode {
        PosMode::Ned | PosMode::Enu => {
            parts.push(draft.pos_mode.label().to_owned());
            if let Some(topic) = topic_name {
                parts.push(topic.to_owned());
            }
            if draft.ned_has_ref {
                parts.push("georeferenced".to_owned());
            }
        }
        PosMode::Gps => {
            parts.push(draft.pos_mode.label().to_owned());
            if let Some(topic) = topic_name {
                parts.push(topic.to_owned());
            }
            if draft.lat_lon_dege7 {
                parts.push("degE7".to_owned());
            }
            if draft.alt_mm {
                parts.push("mm".to_owned());
            }
        }
    }
    parts.join(" \u{b7} ")
}

pub(super) fn orientation_summary(draft: &Draft, topic_name: Option<&str>) -> String {
    let mut parts = Vec::new();
    match draft.ori_mode {
        OriMode::Static => return "Static".to_owned(),
        OriMode::Euler => parts.push("Euler".to_owned()),
        OriMode::Quat => parts.push("Quaternion".to_owned()),
    }
    if let Some(topic) = topic_name {
        parts.push(topic.to_owned());
    }
    if draft.ori_mode == OriMode::Euler {
        parts.push(
            if draft.euler_degrees {
                "degrees"
            } else {
                "radians"
            }
            .to_owned(),
        );
    }
    parts.join(" \u{b7} ")
}
