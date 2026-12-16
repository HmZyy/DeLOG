//! JSON-Schema channel definitions and streaming payload extraction.
//!
//! Each MCAP channel pairs a JSON Schema with JSON payloads. Schemas are
//! flattened recursively (`a.b.c`, `a[i]`, `a[i].b`) with local `$ref`
//! resolution; fixed-size scalar/object/nested arrays expand up to
//! [`MAX_ARRAY_LEN`]. Channels containing `contentEncoding: "base64"` are
//! flagged as media and skipped.
//!
//! Extraction streams each payload through `serde` using a prebuilt
//! [`WantedNode`] tree into a preallocated scratch slice, so payloads are never
//! materialized as `serde_json::Value` — keeping large blobs and unknown
//! properties from allocating.

use std::borrow::Cow;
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldSpec {
    pub key: String,
    pub dtype: FieldDtype,
}

/// Cap on fixed-size JSON array expansion so malformed or huge `maxItems`
/// schemas cannot blow up the column count.
const MAX_ARRAY_LEN: usize = 32;

/// Streaming extraction plan mirroring the flattened [`FieldSpec`] list.
#[derive(Debug, Clone)]
pub enum WantedNode {
    Scalar(usize),
    Object(HashMap<String, WantedNode>),
    Array(Vec<WantedNode>),
}

pub struct SchemaPlan {
    pub fields: Vec<FieldSpec>,
    pub wanted: WantedNode,
    /// True when the schema declares a base64 blob, i.e. this is a media
    /// channel rather than a scalar-signal channel.
    pub is_media: bool,
}

/// Derive the flattened field list and streaming extraction tree for a channel
/// from its JSON Schema.
pub fn plan_schema(data: &[u8]) -> Result<SchemaPlan, String> {
    let root: Value =
        serde_json::from_slice(data).map_err(|error| format!("schema is not JSON: {error}"))?;
    let mut fields = Vec::new();
    let mut is_media = false;
    let mut active_refs = Vec::new();
    let wanted = flatten_root(&root, &mut active_refs, &mut fields, &mut is_media)
        .unwrap_or_else(|| WantedNode::Object(HashMap::new()));
    Ok(SchemaPlan {
        fields,
        wanted,
        is_media,
    })
}

fn flatten_root(
    root: &Value,
    active_refs: &mut Vec<String>,
    fields: &mut Vec<FieldSpec>,
    is_media: &mut bool,
) -> Option<WantedNode> {
    let (resolved, pushed) = resolve_node(root, root, active_refs)?;
    let result = flatten_object(root, resolved, "", active_refs, fields, is_media);
    active_refs.truncate(active_refs.len() - pushed);
    result
}

/// Resolve chained local `$ref` pointers (`#/...` or `#`), returning the target
/// node and the number of ref strings pushed onto `active_refs`. Returns `None`
/// if a ref is external, missing, or cyclic.
fn resolve_node<'a>(
    root: &'a Value,
    mut spec: &'a Value,
    active_refs: &mut Vec<String>,
) -> Option<(&'a Value, usize)> {
    let mut pushed = 0;
    while let Some(ref_str) = spec.get("$ref").and_then(Value::as_str) {
        if !ref_str.starts_with('#') {
            active_refs.truncate(active_refs.len() - pushed);
            return None;
        }
        if active_refs.iter().any(|r| r == ref_str) {
            active_refs.truncate(active_refs.len() - pushed);
            return None;
        }
        let pointer = &ref_str[1..];
        let target = root.pointer(pointer)?;
        active_refs.push(ref_str.to_owned());
        pushed += 1;
        spec = target;
    }
    Some((spec, pushed))
}

fn flatten_node(
    root: &Value,
    spec: &Value,
    path: &str,
    active_refs: &mut Vec<String>,
    fields: &mut Vec<FieldSpec>,
    is_media: &mut bool,
) -> Option<WantedNode> {
    let (spec, pushed) = resolve_node(root, spec, active_refs)?;
    let out = flatten_resolved(root, spec, path, active_refs, fields, is_media);
    active_refs.truncate(active_refs.len() - pushed);
    out
}

fn flatten_resolved(
    root: &Value,
    spec: &Value,
    path: &str,
    active_refs: &mut Vec<String>,
    fields: &mut Vec<FieldSpec>,
    is_media: &mut bool,
) -> Option<WantedNode> {
    if spec.get("contentEncoding").and_then(Value::as_str) == Some("base64") {
        *is_media = true;
        return None;
    }

    // Handle single non-null branch in `anyOf` / `oneOf` (e.g. nullable `$ref`
    // or nullable scalar), or `allOf` with a single branch.
    if spec.get("type").is_none()
        && spec.get("properties").is_none()
        && spec.get("items").is_none()
        && let Some(sub) = unwrap_combinator(spec)
    {
        return flatten_node(root, sub, path, active_refs, fields, is_media);
    }

    if is_object_schema(spec) {
        return flatten_object(root, spec, path, active_refs, fields, is_media);
    }

    if is_array_schema(spec) {
        return flatten_array(root, spec, path, active_refs, fields, is_media);
    }

    if let Some(dtype) = scalar_dtype(spec) {
        let slot = fields.len();
        fields.push(FieldSpec {
            key: path.to_owned(),
            dtype,
        });
        return Some(WantedNode::Scalar(slot));
    }

    None
}

fn flatten_object(
    root: &Value,
    spec: &Value,
    path: &str,
    active_refs: &mut Vec<String>,
    fields: &mut Vec<FieldSpec>,
    is_media: &mut bool,
) -> Option<WantedNode> {
    let properties = spec.get("properties").and_then(Value::as_object)?;
    let mut map = HashMap::new();
    for (name, prop_spec) in properties {
        let child_path = if path.is_empty() {
            name.clone()
        } else {
            format!("{path}.{name}")
        };
        if let Some(child) =
            flatten_node(root, prop_spec, &child_path, active_refs, fields, is_media)
        {
            map.insert(name.clone(), child);
        }
    }
    if map.is_empty() {
        None
    } else {
        Some(WantedNode::Object(map))
    }
}

fn flatten_array(
    root: &Value,
    spec: &Value,
    path: &str,
    active_refs: &mut Vec<String>,
    fields: &mut Vec<FieldSpec>,
    is_media: &mut bool,
) -> Option<WantedNode> {
    let len = spec
        .get("maxItems")
        .or_else(|| spec.get("minItems"))
        .and_then(Value::as_u64)
        .and_then(|n| usize::try_from(n).ok())
        .filter(|&n| (1..=MAX_ARRAY_LEN).contains(&n))?;
    let items = spec.get("items")?;
    let mut elems = Vec::with_capacity(len);
    for index in 0..len {
        let child_path = format!("{path}[{index}]");
        let child = flatten_node(root, items, &child_path, active_refs, fields, is_media)?;
        elems.push(child);
    }
    Some(WantedNode::Array(elems))
}

fn is_object_schema(spec: &Value) -> bool {
    if schema_has_type(spec, "object") {
        return true;
    }
    spec.get("type").is_none() && spec.get("properties").is_some()
}

fn is_array_schema(spec: &Value) -> bool {
    if schema_has_type(spec, "array") {
        return true;
    }
    spec.get("type").is_none() && spec.get("items").is_some()
}

fn schema_has_type(spec: &Value, target: &str) -> bool {
    match spec.get("type") {
        Some(Value::String(name)) => name == target,
        Some(Value::Array(names)) => names.iter().any(|t| t.as_str() == Some(target)),
        _ => false,
    }
}

fn unwrap_combinator(spec: &Value) -> Option<&Value> {
    for key in ["anyOf", "oneOf"] {
        if let Some(branches) = spec.get(key).and_then(Value::as_array) {
            let mut non_null = branches.iter().filter(|b| !is_null_schema(b));
            let first = non_null.next()?;
            if non_null.next().is_none() {
                return Some(first);
            }
        }
    }
    if let Some(branches) = spec.get("allOf").and_then(Value::as_array)
        && branches.len() == 1
    {
        return Some(&branches[0]);
    }
    None
}

fn is_null_schema(spec: &Value) -> bool {
    spec.get("type").and_then(Value::as_str) == Some("null")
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
pub fn read_fields(data: &[u8], wanted: &WantedNode, out: &mut [Scalar]) -> Result<(), String> {
    for slot in out.iter_mut() {
        *slot = Scalar::Missing;
    }
    let mut deserializer = serde_json::Deserializer::from_slice(data);
    let WantedNode::Object(map) = wanted else {
        return Err("root schema is not an object".into());
    };
    ObjectSeed { wanted: map, out }
        .deserialize(&mut deserializer)
        .map_err(|error| error.to_string())
}

struct NodeSeed<'a> {
    node: &'a WantedNode,
    out: &'a mut [Scalar],
}

impl<'de> DeserializeSeed<'de> for NodeSeed<'_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        match self.node {
            WantedNode::Scalar(slot) => {
                self.out[*slot] = deserializer.deserialize_any(ScalarVisitor)?;
                Ok(())
            }
            WantedNode::Object(wanted) => deserializer.deserialize_any(NullableObjectVisitor {
                wanted,
                out: self.out,
            }),
            WantedNode::Array(elems) => deserializer.deserialize_any(NullableArrayVisitor {
                elems,
                out: self.out,
            }),
        }
    }
}

/// Top-level object seed (rejects `null` and non-objects).
struct ObjectSeed<'a> {
    wanted: &'a HashMap<String, WantedNode>,
    out: &'a mut [Scalar],
}

impl<'de> DeserializeSeed<'de> for ObjectSeed<'_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        deserializer.deserialize_map(ObjectVisitor {
            wanted: self.wanted,
            out: self.out,
        })
    }
}

struct ObjectVisitor<'a> {
    wanted: &'a HashMap<String, WantedNode>,
    out: &'a mut [Scalar],
}

impl<'de> Visitor<'de> for ObjectVisitor<'_> {
    type Value = ();

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a JSON object of channel fields")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        let ObjectVisitor { wanted, out } = self;
        while let Some(key) = map.next_key::<Cow<'de, str>>()? {
            if let Some(node) = wanted.get(key.as_ref()) {
                map.next_value_seed(NodeSeed { node, out })?;
            } else {
                // Skips the value without allocating it (base64 blobs,
                // unbounded arrays, unknown properties).
                map.next_value::<IgnoredAny>()?;
            }
        }
        Ok(())
    }
}

struct NullableObjectVisitor<'a> {
    wanted: &'a HashMap<String, WantedNode>,
    out: &'a mut [Scalar],
}

impl<'de> Visitor<'de> for NullableObjectVisitor<'_> {
    type Value = ();

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a JSON object or null")
    }

    fn visit_unit<E>(self) -> Result<(), E> {
        Ok(())
    }

    fn visit_none<E>(self) -> Result<(), E> {
        Ok(())
    }

    fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<(), A::Error> {
        ObjectVisitor {
            wanted: self.wanted,
            out: self.out,
        }
        .visit_map(map)
    }
}

struct NullableArrayVisitor<'a> {
    elems: &'a [WantedNode],
    out: &'a mut [Scalar],
}

impl<'de> Visitor<'de> for NullableArrayVisitor<'_> {
    type Value = ();

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a JSON array or null")
    }

    fn visit_unit<E>(self) -> Result<(), E> {
        Ok(())
    }

    fn visit_none<E>(self) -> Result<(), E> {
        Ok(())
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        for node in self.elems {
            if seq
                .next_element_seed(NodeSeed {
                    node,
                    out: self.out,
                })?
                .is_none()
            {
                return Ok(());
            }
        }
        while seq.next_element::<IgnoredAny>()?.is_some() {}
        Ok(())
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

    #[test]
    fn plan_keeps_all_scalar_fields_without_dropping_by_name() {
        let schema = br#"{"properties":{
            "rtc":{"type":"number"},
            "timestamp":{"type":"integer"},
            "value":{"type":"integer"},
            "unit":{"type":"string"},
            "exponent":{"type":"integer"}
        }}"#;
        let plan = plan_schema(schema).unwrap();
        let keys: Vec<&str> = plan.fields.iter().map(|f| f.key.as_str()).collect();
        assert_eq!(keys, ["exponent", "rtc", "timestamp", "unit", "value"]);
        assert!(!plan.is_media);
    }

    #[test]
    fn plan_flattens_nested_objects_and_arrays_recursively() {
        let schema = br#"{"type":"object","properties":{
            "a":{"type":"object","properties":{
                "b":{"type":"object","properties":{
                    "c":{"type":"number"}
                }}
            }},
            "pts":{"type":"array","maxItems":2,"items":{
                "type":"object","properties":{
                    "x":{"type":"number"},
                    "y":{"type":"integer"}
                }
            }},
            "grid":{"type":"array","maxItems":2,"items":{
                "type":"array","maxItems":2,"items":{"type":"integer"}
            }}
        }}"#;
        let plan = plan_schema(schema).unwrap();
        let keys: Vec<&str> = plan.fields.iter().map(|f| f.key.as_str()).collect();
        assert_eq!(
            keys,
            [
                "a.b.c",
                "grid[0][0]",
                "grid[0][1]",
                "grid[1][0]",
                "grid[1][1]",
                "pts[0].x",
                "pts[0].y",
                "pts[1].x",
                "pts[1].y",
            ]
        );
    }

    #[test]
    fn plan_resolves_local_refs_and_handles_cycles() {
        let schema = br##"{
            "$defs": {
                "Vec2": {
                    "type": "object",
                    "properties": {
                        "x": {"type": "number"},
                        "y": {"type": "number"}
                    }
                },
                "Node": {
                    "type": "object",
                    "properties": {
                        "id": {"type": "integer"},
                        "next": {"$ref": "#/$defs/Node"}
                    }
                }
            },
            "type": "object",
            "properties": {
                "left": {"$ref": "#/$defs/Vec2"},
                "right": {"$ref": "#/$defs/Vec2"},
                "head": {"$ref": "#/$defs/Node"}
            }
        }"##;
        let plan = plan_schema(schema).unwrap();
        let keys: Vec<&str> = plan.fields.iter().map(|f| f.key.as_str()).collect();
        assert_eq!(
            keys,
            ["head.id", "left.x", "left.y", "right.x", "right.y"]
        );
    }

    #[test]
    fn plan_unwraps_nullable_anyof_ref() {
        let schema = br##"{
            "$defs": {
                "Vec2": {
                    "type": "object",
                    "properties": {
                        "x": {"type": "number"}
                    }
                }
            },
            "type": "object",
            "properties": {
                "pos": {"anyOf": [{"$ref": "#/$defs/Vec2"}, {"type": "null"}]}
            }
        }"##;
        let plan = plan_schema(schema).unwrap();
        let keys: Vec<&str> = plan.fields.iter().map(|f| f.key.as_str()).collect();
        assert_eq!(keys, ["pos.x"]);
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
        let fields: Vec<(&str, FieldDtype)> = plan
            .fields
            .iter()
            .map(|f| (f.key.as_str(), f.dtype))
            .collect();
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
    fn read_fields_captures_nested_objects_and_arrays() {
        let schema = br#"{"type":"object","properties":{
            "a":{"type":"object","properties":{
                "b":{"type":"number"}
            }},
            "pts":{"type":"array","maxItems":2,"items":{
                "type":"object","properties":{
                    "x":{"type":"integer"},
                    "y":{"type":"integer"}
                }
            }},
            "missing":{"type":"number"}
        }}"#;
        let plan = plan_schema(schema).unwrap();
        let mut out = vec![Scalar::Missing; plan.fields.len()];

        read_fields(
            br#"{"a":{"b":1.5,"extra":{"deep":true}},"pts":[{"x":1,"y":2},{"x":3},{"x":9}],"blob":"AAAA"}"#,
            &plan.wanted,
            &mut out,
        )
        .unwrap();

        // Fields are sorted alphabetically: a.b, missing, pts[0].x, pts[0].y, pts[1].x, pts[1].y
        assert_eq!(
            out,
            [
                Scalar::Float(1.5),
                Scalar::Missing,
                Scalar::Int(1),
                Scalar::Int(2),
                Scalar::Int(3),
                Scalar::Missing,
            ]
        );
    }

    #[test]
    fn read_fields_treats_null_nested_objects_and_arrays_as_missing() {
        let schema = br#"{"type":"object","properties":{
            "a":{"type":"object","properties":{"b":{"type":"integer"}}},
            "arr":{"type":"array","maxItems":2,"items":{"type":"integer"}}
        }}"#;
        let plan = plan_schema(schema).unwrap();
        let mut out = vec![Scalar::Missing; plan.fields.len()];

        read_fields(br#"{"a":null,"arr":null}"#, &plan.wanted, &mut out).unwrap();
        assert_eq!(out, [Scalar::Missing, Scalar::Missing, Scalar::Missing]);
    }

    #[test]
    fn read_fields_rejects_non_objects() {
        let wanted = WantedNode::Object(HashMap::new());
        let mut out: Vec<Scalar> = Vec::new();
        assert!(read_fields(b"[1,2,3]", &wanted, &mut out).is_err());
    }

    #[test]
    fn unsigned_values_beyond_i64_become_floats() {
        let schema = br#"{"properties":{"big":{"type":"integer"}}}"#;
        let plan = plan_schema(schema).unwrap();
        let mut out = vec![Scalar::Missing; 1];
        read_fields(br#"{"big":18446744073709551615}"#, &plan.wanted, &mut out).unwrap();
        assert!(matches!(out[0], Scalar::Float(_)));
    }
}
