//! JSON-Schema channel definitions and streaming payload extraction.
//!
//! Each MCAP channel pairs a JSON Schema with JSON payloads. Top-level scalars
//! become DeLOG fields; a property that is a valued object
//! (`{"value": …, "unit": …, "exponent": …}`) contributes its `value` (plus
//! observed `unit` and `exponent` metadata); fixed-size scalar arrays expand
//! into `name[0]..name[N-1]`. Other nested objects/arrays and base64 blobs are
//! skipped. Extraction streams the payload through `serde` into a preallocated
//! scratch slice, so payloads are never materialized as `serde_json::Value` -
//! which keeps large base64 blobs from allocating.

use std::collections::HashMap;

use serde::de::{DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::Value;

/// A scalar JSON value captured for one field.
#[derive(Debug, Clone, PartialEq)]
pub enum Scalar {
    Missing,
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldDtype {
    Int,
    Float,
    Bool,
    Str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldKind {
    Scalar,
    Wrapped,
    ArrayElem,
}

#[derive(Debug, Clone)]
pub struct FieldSpec {
    pub key: String,
    pub dtype: FieldDtype,
    pub kind: FieldKind,
    /// For [`FieldKind::ArrayElem`], the source JSON property name and element index.
    pub array_source: Option<(String, usize)>,
}

/// Observed metadata for a wrapped field (`{"value": …, "unit": …, "exponent": …}`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WrappedMeta {
    pub seen: bool,
    pub unit: Option<String>,
    pub exponent: Option<i64>,
}

/// Properties dropped as clock/descriptor metadata rather than signals; MCAP
/// producers repeat them on every channel and they would bury the real signals.
const DROPPED_FIELDS: &[&str] = &["rtc", "timestamp", "unit", "exponent"];

/// Cap on fixed-size JSON array expansion so malformed or huge `maxItems`
/// schemas cannot blow up the column count.
const MAX_ARRAY_LEN: usize = 32;

pub struct SchemaPlan {
    pub fields: Vec<FieldSpec>,
    /// True when the schema declares a base64 blob, i.e. this is a media
    /// channel rather than a scalar-signal channel.
    pub is_media: bool,
}

/// How a top-level JSON key maps to slots in `out`.
pub enum WantedTarget {
    Scalar(usize),
    Wrapped(usize),
    Array { base_slot: usize, len: usize },
}

/// Derive the field list for a channel from its JSON Schema.
pub fn plan_schema(data: &[u8]) -> Result<SchemaPlan, String> {
    let root: Value =
        serde_json::from_slice(data).map_err(|error| format!("schema is not JSON: {error}"))?;
    let mut fields = Vec::new();
    let mut is_media = false;
    if let Some(properties) = root.get("properties").and_then(Value::as_object) {
        for (name, spec) in properties {
            if spec.get("contentEncoding").and_then(Value::as_str) == Some("base64") {
                is_media = true;
                continue;
            }
            if DROPPED_FIELDS.contains(&name.as_str()) {
                continue;
            }
            if let Some((dtype, wrapped)) = field_dtype(spec) {
                fields.push(FieldSpec {
                    key: name.clone(),
                    dtype,
                    kind: if wrapped {
                        FieldKind::Wrapped
                    } else {
                        FieldKind::Scalar
                    },
                    array_source: None,
                });
            } else if let Some((dtype, len)) = array_dtype(spec) {
                for index in 0..len {
                    fields.push(FieldSpec {
                        key: format!("{name}[{index}]"),
                        dtype,
                        kind: FieldKind::ArrayElem,
                        array_source: Some((name.clone(), index)),
                    });
                }
            }
        }
    }
    Ok(SchemaPlan { fields, is_media })
}

/// Build the key-lookup map for [`read_fields`] from a [`SchemaPlan`]'s fields.
pub fn build_wanted(fields: &[FieldSpec]) -> HashMap<String, WantedTarget> {
    let mut wanted = HashMap::new();
    let mut i = 0;
    while i < fields.len() {
        let spec = &fields[i];
        match spec.kind {
            FieldKind::Scalar => {
                wanted.insert(spec.key.clone(), WantedTarget::Scalar(i));
                i += 1;
            }
            FieldKind::Wrapped => {
                wanted.insert(spec.key.clone(), WantedTarget::Wrapped(i));
                i += 1;
            }
            FieldKind::ArrayElem => {
                let Some((ref source_name, _)) = spec.array_source else {
                    i += 1;
                    continue;
                };
                let base_slot = i;
                let mut len = 0;
                while i < fields.len()
                    && fields[i].kind == FieldKind::ArrayElem
                    && fields[i]
                        .array_source
                        .as_ref()
                        .is_some_and(|(n, _)| n == source_name)
                {
                    len += 1;
                    i += 1;
                }
                wanted.insert(source_name.clone(), WantedTarget::Array { base_slot, len });
            }
        }
    }
    wanted
}

/// Resolve a property to a scalar field, unwrapping a `{"value": …}` object
/// envelope when the signal wraps its payload.
fn field_dtype(spec: &Value) -> Option<(FieldDtype, bool)> {
    if spec.get("type").and_then(Value::as_str) == Some("object") {
        spec.get("properties")
            .and_then(|properties| properties.get("value"))
            .and_then(scalar_dtype)
            .map(|dtype| (dtype, true))
    } else {
        scalar_dtype(spec).map(|dtype| (dtype, false))
    }
}

/// Resolve a fixed-size scalar array property (`{"type": "array", "items": …, "maxItems": N}`).
fn array_dtype(spec: &Value) -> Option<(FieldDtype, usize)> {
    if spec.get("type").and_then(Value::as_str) != Some("array") {
        return None;
    }
    let len = spec
        .get("maxItems")
        .or_else(|| spec.get("minItems"))
        .and_then(Value::as_u64)
        .and_then(|n| usize::try_from(n).ok())
        .filter(|&n| (1..=MAX_ARRAY_LEN).contains(&n))?;
    let items = spec.get("items")?;
    let dtype = scalar_dtype(items)?;
    Some((dtype, len))
}

fn dtype_from_name(name: &str) -> Option<FieldDtype> {
    match name {
        "integer" => Some(FieldDtype::Int),
        "number" => Some(FieldDtype::Float),
        "boolean" => Some(FieldDtype::Bool),
        "string" => Some(FieldDtype::Str),
        _ => None,
    }
}

/// The scalar dtype a JSON Schema `type` names, which may be a single name or a
/// list. When a key mixes types, numeric wins so it stays plottable.
fn scalar_dtype(spec: &Value) -> Option<FieldDtype> {
    match spec.get("type")? {
        Value::String(name) => dtype_from_name(name),
        Value::Array(names) => ["number", "integer", "boolean", "string"]
            .into_iter()
            .find(|&name| names.iter().any(|t| t.as_str() == Some(name)))
            .and_then(dtype_from_name),
        _ => None,
    }
}

/// Extract the wanted fields from one JSON payload into `out`, which is sized to
/// the field list. Returns `Err` when the payload is not a JSON object. Slots
/// with no matching property are left [`Scalar::Missing`].
///
/// For [`WantedTarget::Wrapped`] slots, if `meta[slot].seen` is false, `unit`
/// and `exponent` are captured and `meta[slot].seen` is set to true.
pub fn read_fields(
    data: &[u8],
    wanted: &HashMap<String, WantedTarget>,
    out: &mut [Scalar],
    meta: &mut [WrappedMeta],
) -> Result<(), String> {
    for slot in out.iter_mut() {
        *slot = Scalar::Missing;
    }
    let mut deserializer = serde_json::Deserializer::from_slice(data);
    MessageSeed { wanted, out, meta }
        .deserialize(&mut deserializer)
        .map_err(|error| error.to_string())
}

struct MessageSeed<'a> {
    wanted: &'a HashMap<String, WantedTarget>,
    out: &'a mut [Scalar],
    meta: &'a mut [WrappedMeta],
}

impl<'de> DeserializeSeed<'de> for MessageSeed<'_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        deserializer.deserialize_map(MessageVisitor {
            wanted: self.wanted,
            out: self.out,
            meta: self.meta,
        })
    }
}

struct MessageVisitor<'a> {
    wanted: &'a HashMap<String, WantedTarget>,
    out: &'a mut [Scalar],
    meta: &'a mut [WrappedMeta],
}

impl<'de> Visitor<'de> for MessageVisitor<'_> {
    type Value = ();

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a JSON object of channel fields")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        let MessageVisitor { wanted, out, meta } = self;
        while let Some(key) = map.next_key::<&str>()? {
            match wanted.get(key) {
                Some(&WantedTarget::Scalar(index)) => {
                    out[index] = map.next_value_seed(ScalarSeed)?;
                }
                Some(&WantedTarget::Wrapped(index)) => {
                    let slot_meta = meta.get_mut(index);
                    out[index] = map.next_value_seed(WrappedSeed { meta: slot_meta })?;
                }
                Some(&WantedTarget::Array { base_slot, len }) => {
                    map.next_value_seed(ArraySeed {
                        out: &mut out[base_slot..base_slot + len],
                    })?;
                }
                None => {
                    // Skips the value without allocating it (base64 blobs, nested
                    // objects, unknown properties).
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        Ok(())
    }
}

struct ArraySeed<'a> {
    out: &'a mut [Scalar],
}

impl<'de> DeserializeSeed<'de> for ArraySeed<'_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        deserializer.deserialize_seq(ArrayVisitor { out: self.out })
    }
}

struct ArrayVisitor<'a> {
    out: &'a mut [Scalar],
}

impl<'de> Visitor<'de> for ArrayVisitor<'_> {
    type Value = ();

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a JSON array of scalar values")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        for slot in self.out.iter_mut() {
            match seq.next_element_seed(ScalarSeed)? {
                Some(val) => *slot = val,
                None => return Ok(()),
            }
        }
        while seq.next_element::<IgnoredAny>()?.is_some() {}
        Ok(())
    }
}

/// Reads the `value` of a `{"value": …, "unit": …, "exponent": …}` wrapper,
/// capturing `unit` and `exponent` on the first observation and ignoring them
/// afterwards. A wrapper without `value` stays [`Scalar::Missing`].
struct WrappedSeed<'a> {
    meta: Option<&'a mut WrappedMeta>,
}

impl<'de> DeserializeSeed<'de> for WrappedSeed<'_> {
    type Value = Scalar;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Scalar, D::Error> {
        deserializer.deserialize_map(WrappedVisitor { meta: self.meta })
    }
}

struct WrappedVisitor<'a> {
    meta: Option<&'a mut WrappedMeta>,
}

impl<'de> Visitor<'de> for WrappedVisitor<'_> {
    type Value = Scalar;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a signal wrapper object")
    }

    fn visit_map<A: MapAccess<'de>>(mut self, mut map: A) -> Result<Scalar, A::Error> {
        let mut value = Scalar::Missing;
        let capture = self.meta.as_ref().is_some_and(|m| !m.seen);
        let mut unit: Option<String> = None;
        let mut exponent: Option<i64> = None;
        while let Some(key) = map.next_key::<&str>()? {
            if key == "value" {
                value = map.next_value_seed(ScalarSeed)?;
            } else if capture && key == "unit" {
                if let Scalar::Str(s) = map.next_value_seed(ScalarSeed)? {
                    if !s.is_empty() && s != "withoutUnit" {
                        unit = Some(s);
                    }
                }
            } else if capture && key == "exponent" {
                if let Scalar::Int(e) = map.next_value_seed(ScalarSeed)? {
                    exponent = Some(e);
                }
            } else {
                map.next_value::<IgnoredAny>()?;
            }
        }
        if let Some(meta) = self.meta.as_deref_mut() {
            if !meta.seen {
                meta.unit = unit;
                meta.exponent = exponent;
                meta.seen = true;
            }
        }
        Ok(value)
    }
}

struct ScalarSeed;

impl<'de> DeserializeSeed<'de> for ScalarSeed {
    type Value = Scalar;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Scalar, D::Error> {
        deserializer.deserialize_any(ScalarVisitor)
    }
}

struct ScalarVisitor;

impl<'de> Visitor<'de> for ScalarVisitor {
    type Value = Scalar;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a JSON scalar")
    }

    fn visit_i64<E>(self, value: i64) -> Result<Scalar, E> {
        Ok(Scalar::Int(value))
    }

    fn visit_u64<E>(self, value: u64) -> Result<Scalar, E> {
        Ok(match i64::try_from(value) {
            Ok(value) => Scalar::Int(value),
            Err(_) => Scalar::Float(value as f64),
        })
    }

    fn visit_f64<E>(self, value: f64) -> Result<Scalar, E> {
        Ok(Scalar::Float(value))
    }

    fn visit_bool<E>(self, value: bool) -> Result<Scalar, E> {
        Ok(Scalar::Bool(value))
    }

    fn visit_str<E>(self, value: &str) -> Result<Scalar, E> {
        Ok(Scalar::Str(value.to_owned()))
    }

    fn visit_string<E>(self, value: String) -> Result<Scalar, E> {
        Ok(Scalar::Str(value))
    }

    fn visit_unit<E>(self) -> Result<Scalar, E> {
        Ok(Scalar::Missing)
    }

    fn visit_none<E>(self) -> Result<Scalar, E> {
        Ok(Scalar::Missing)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(key: &str, dtype: FieldDtype) -> FieldSpec {
        FieldSpec {
            key: key.into(),
            dtype,
            kind: FieldKind::Scalar,
            array_source: None,
        }
    }

    #[test]
    fn plan_keeps_scalar_signals_and_drops_metadata() {
        let schema = br#"{"properties":{
            "rtc":{"type":"number"},
            "value":{"type":"integer"},
            "unit":{"type":"string"}
        }}"#;
        let plan = plan_schema(schema).unwrap();
        let keys: Vec<&str> = plan.fields.iter().map(|f| f.key.as_str()).collect();
        assert_eq!(keys, ["value"]);
        assert_eq!(plan.fields[0].kind, FieldKind::Scalar);
        assert!(!plan.is_media);
    }

    #[test]
    fn plan_unwraps_valued_objects_and_keeps_other_objects_out() {
        let schema = br#"{"properties":{
            "speed":{"type":"object","properties":{
                "value":{"type":"number"},
                "unit":{"type":"string"},
                "exponent":{"type":"integer"}}},
            "mode":{"type":"object","properties":{
                "value":{"type":"string"},
                "unit":{"type":"string"}}},
            "clock":{"type":"object","properties":{
                "sec":{"type":"integer"},
                "nsec":{"type":"integer"}}}
        }}"#;
        let plan = plan_schema(schema).unwrap();
        let mut fields: Vec<(&str, FieldDtype, FieldKind)> = plan
            .fields
            .iter()
            .map(|f| (f.key.as_str(), f.dtype, f.kind))
            .collect();
        fields.sort_by_key(|f| f.0);
        assert_eq!(
            fields,
            [
                ("mode", FieldDtype::Str, FieldKind::Wrapped),
                ("speed", FieldDtype::Float, FieldKind::Wrapped)
            ]
        );
    }

    #[test]
    fn plan_expands_fixed_size_scalar_arrays() {
        let schema = br#"{"properties":{
            "tag":{"type":"array","items":{"type":"integer"},"maxItems":3},
            "unbounded":{"type":"array","items":{"type":"integer"}}
        }}"#;
        let plan = plan_schema(schema).unwrap();
        let keys: Vec<&str> = plan.fields.iter().map(|f| f.key.as_str()).collect();
        assert_eq!(keys, ["tag[0]", "tag[1]", "tag[2]"]);
    }

    #[test]
    fn plan_resolves_a_union_of_types_to_one_scalar() {
        let schema = br#"{"properties":{
            "mixed":{"type":["string","number"]},
            "flag":{"type":["boolean","string"]},
            "blob":{"type":["object","array"]}
        }}"#;
        let plan = plan_schema(schema).unwrap();
        let mut fields: Vec<(&str, FieldDtype)> = plan
            .fields
            .iter()
            .map(|f| (f.key.as_str(), f.dtype))
            .collect();
        fields.sort_by_key(|f| f.0);
        assert_eq!(
            fields,
            [("flag", FieldDtype::Bool), ("mixed", FieldDtype::Float)]
        );
    }

    #[test]
    fn plan_flags_base64_channels_as_media() {
        let schema = br#"{"properties":{
            "data":{"type":"string","contentEncoding":"base64"},
            "format":{"type":"string"}
        }}"#;
        let plan = plan_schema(schema).unwrap();
        assert!(plan.is_media);
        assert_eq!(plan.fields.len(), 1);
        assert_eq!(plan.fields[0].key, "format");
    }

    #[test]
    fn read_fields_captures_wanted_scalars_and_skips_others() {
        let specs = vec![
            spec("value", FieldDtype::Int),
            spec("name", FieldDtype::Str),
            spec("missing", FieldDtype::Float),
        ];
        let map = build_wanted(&specs);
        let mut out = vec![Scalar::Missing; specs.len()];
        let mut meta = vec![WrappedMeta::default(); specs.len()];

        read_fields(
            br#"{"value":7,"name":"hi","blob":"AAAA","big":1e30}"#,
            &map,
            &mut out,
            &mut meta,
        )
        .unwrap();

        assert_eq!(out[0], Scalar::Int(7));
        assert_eq!(out[1], Scalar::Str("hi".into()));
        assert_eq!(out[2], Scalar::Missing);
    }

    #[test]
    fn read_fields_rejects_non_objects() {
        let map = HashMap::new();
        let mut out: Vec<Scalar> = Vec::new();
        let mut meta: Vec<WrappedMeta> = Vec::new();
        assert!(read_fields(b"[1,2,3]", &map, &mut out, &mut meta).is_err());
    }

    #[test]
    fn unsigned_values_beyond_i64_become_floats() {
        let specs = vec![spec("big", FieldDtype::Int)];
        let map = build_wanted(&specs);
        let mut out = vec![Scalar::Missing; 1];
        let mut meta = vec![WrappedMeta::default(); 1];
        read_fields(br#"{"big":18446744073709551615}"#, &map, &mut out, &mut meta).unwrap();
        assert!(matches!(out[0], Scalar::Float(_)));
    }

    #[test]
    fn read_fields_unwraps_valued_objects_and_captures_unit_and_exponent() {
        let specs = vec![
            FieldSpec {
                key: "speed".into(),
                dtype: FieldDtype::Float,
                kind: FieldKind::Wrapped,
                array_source: None,
            },
            FieldSpec {
                key: "mode".into(),
                dtype: FieldDtype::Str,
                kind: FieldKind::Wrapped,
                array_source: None,
            },
            FieldSpec {
                key: "gone".into(),
                dtype: FieldDtype::Float,
                kind: FieldKind::Wrapped,
                array_source: None,
            },
        ];
        let map = build_wanted(&specs);
        let mut out = vec![Scalar::Missing; specs.len()];
        let mut meta = vec![WrappedMeta::default(); specs.len()];

        read_fields(
            br#"{"speed":{"value":12.5,"unit":"m/s","exponent":-1},
                 "mode":{"value":"auto","unit":"withoutUnit","exponent":0},
                 "gone":{"unit":"V"}}"#,
            &map,
            &mut out,
            &mut meta,
        )
        .unwrap();

        assert_eq!(out[0], Scalar::Float(12.5));
        assert_eq!(out[1], Scalar::Str("auto".into()));
        assert_eq!(out[2], Scalar::Missing);
        assert_eq!(meta[0].unit.as_deref(), Some("m/s"));
        assert_eq!(meta[0].exponent, Some(-1));
        assert_eq!(meta[1].unit, None);
        assert_eq!(meta[1].exponent, Some(0));
    }

    #[test]
    fn read_fields_expands_arrays() {
        let schema = br#"{"properties":{"tag":{"type":"array","items":{"type":"integer"},"maxItems":3}}}"#;
        let plan = plan_schema(schema).unwrap();
        let map = build_wanted(&plan.fields);
        let mut out = vec![Scalar::Missing; plan.fields.len()];
        let mut meta = vec![WrappedMeta::default(); plan.fields.len()];

        read_fields(br#"{"tag":[7,4,12,99]}"#, &map, &mut out, &mut meta).unwrap();
        assert_eq!(out, [Scalar::Int(7), Scalar::Int(4), Scalar::Int(12)]);
    }

    #[test]
    fn read_fields_treats_a_null_value_as_missing() {
        let specs = vec![FieldSpec {
            key: "speed".into(),
            dtype: FieldDtype::Float,
            kind: FieldKind::Wrapped,
            array_source: None,
        }];
        let map = build_wanted(&specs);
        let mut out = vec![Scalar::Missing; 1];
        let mut meta = vec![WrappedMeta::default(); 1];
        read_fields(
            br#"{"speed":{"value":null,"unit":"m/s"}}"#,
            &map,
            &mut out,
            &mut meta,
        )
        .unwrap();
        assert_eq!(out[0], Scalar::Missing);
    }
}
