use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use delog_core::parse_ctl::ParseCtl;
use prost_reflect::{DescriptorPool, MessageDescriptor};

use super::json;
use super::protobuf::schema::{DescriptorSetError, compile, decode_pool, embedded_type};
use super::scan::{ChannelEncoding, Scan, ScannedSchema};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchemaKind {
    Protobuf,
    Json,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaChannel {
    pub id: u16,
    pub kind: SchemaKind,
    pub topic: String,
    pub schema_name: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaRequest {
    pub file: String,
    pub channels: Vec<SchemaChannel>,
}

#[derive(Debug, Clone)]
pub struct SchemaAnswer {
    pub schemas: ImportedSchemas,
    pub types: BTreeMap<u16, String>,
}

impl SchemaAnswer {
    pub(crate) fn message(&self, channel: u16) -> Option<MessageDescriptor> {
        let name = self.types.get(&channel)?;
        self.schemas.pool.get_message_by_name(name)
    }

    pub(crate) fn json_schema(&self, channel: u16) -> Option<ScannedSchema> {
        let name = self.types.get(&channel)?;
        let index = self.schemas.json_names.iter().position(|n| n == name)?;
        Some(ScannedSchema {
            name: name.clone(),
            encoding: JSON_SCHEMA.to_owned(),
            data: self.schemas.json[index].data.clone(),
        })
    }
}

pub trait SchemaProvider: Send + Sync {
    fn request(&self, request: SchemaRequest, ctl: &ParseCtl) -> Option<SchemaAnswer>;
}

pub const JSON_SCHEMA: &str = "jsonschema";

pub fn channels_without_schema(scan: &Scan) -> Vec<SchemaChannel> {
    scan.channels
        .iter()
        .filter(|(_, channel)| channel.messages != Some(0))
        .filter_map(|(&id, channel)| {
            let schema = channel.schema.as_ref();
            let (kind, reason) = match channel.encoding() {
                ChannelEncoding::Protobuf => (SchemaKind::Protobuf, embedded_type(schema).err()?),
                ChannelEncoding::Json => (SchemaKind::Json, json_problem(schema)?),
                ChannelEncoding::Ros2 | ChannelEncoding::Other => return None,
            };
            Some(SchemaChannel {
                id,
                kind,
                topic: channel.topic.clone(),
                schema_name: schema.map_or_else(String::new, |s| s.name.clone()),
                reason,
            })
        })
        .collect()
}

fn json_problem(schema: Option<&ScannedSchema>) -> Option<String> {
    let Some(schema) = schema else {
        return Some("no schema is embedded".into());
    };
    if schema.encoding != JSON_SCHEMA {
        return Some(format!(
            "the schema encoding is `{}`, not `{JSON_SCHEMA}`",
            schema.encoding
        ));
    }
    json::plan_schema(&schema.data).err()
}

#[derive(Debug, thiserror::Error)]
pub enum SchemaLoadError {
    #[error("cannot read {path}: {source}")]
    Read {
        path: String,
        source: std::io::Error,
    },
    #[error("cannot compile the .proto files: {0}")]
    Compile(#[source] protox::Error),
    #[error("{path} is not a usable descriptor set: {source}")]
    DescriptorSet {
        path: String,
        source: DescriptorSetError,
    },
    #[error("{path} is not a usable JSON Schema: {reason}")]
    Json { path: String, reason: String },
    #[error("the selected files define no schemas")]
    Empty,
}

#[derive(Debug, Clone)]
struct JsonSchema {
    title: Option<String>,
    data: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct ImportedSchemas {
    pool: DescriptorPool,
    protobuf_names: Vec<String>,
    json: Vec<JsonSchema>,
    json_names: Vec<String>,
}

impl ImportedSchemas {
    pub fn load(files: &[PathBuf], import_dirs: &[PathBuf]) -> Result<Self, SchemaLoadError> {
        let (json_files, files): (Vec<&PathBuf>, Vec<&PathBuf>) =
            files.iter().partition(|path| has_extension(path, "json"));
        let (sources, sets): (Vec<&PathBuf>, Vec<&PathBuf>) = files
            .into_iter()
            .partition(|path| has_extension(path, "proto"));
        let mut pool = if sources.is_empty() {
            DescriptorPool::new()
        } else {
            compile(&sources, import_dirs)?
        };
        for path in sets {
            decode_pool(&read(path)?)
                .and_then(|set| {
                    pool.add_file_descriptor_protos(set.file_descriptor_protos().cloned())
                        .map_err(DescriptorSetError::from)
                })
                .map_err(|source| SchemaLoadError::DescriptorSet {
                    path: path.display().to_string(),
                    source,
                })?;
        }
        let mut protobuf_names: Vec<String> = pool
            .all_messages()
            .filter(|message| !message.is_map_entry())
            .map(|message| message.full_name().to_owned())
            .collect();
        protobuf_names.sort();
        let json = json_files
            .iter()
            .map(|path| load_json(path))
            .collect::<Result<Vec<_>, _>>()?;
        if protobuf_names.is_empty() && json.is_empty() {
            return Err(SchemaLoadError::Empty);
        }
        Ok(Self {
            pool,
            protobuf_names,
            json,
            json_names: json_names(&json_files),
        })
    }

    pub fn protobuf_names(&self) -> &[String] {
        &self.protobuf_names
    }

    pub fn names(&self, kind: SchemaKind) -> &[String] {
        match kind {
            SchemaKind::Protobuf => &self.protobuf_names,
            SchemaKind::Json => &self.json_names,
        }
    }

    pub fn matching(&self, kind: SchemaKind, schema_name: &str) -> Option<&str> {
        let wanted = match kind {
            SchemaKind::Protobuf => schema_name.trim_start_matches('.'),
            SchemaKind::Json => schema_name,
        };
        if wanted.is_empty() {
            return None;
        }
        let names = self.names(kind);
        if let Some(name) = names.iter().find(|name| *name == wanted) {
            return Some(name);
        }
        if kind == SchemaKind::Protobuf {
            return None;
        }
        let mut titled = self
            .json
            .iter()
            .zip(names)
            .filter(|(schema, _)| schema.title.as_deref() == Some(wanted));
        match (titled.next(), titled.next()) {
            (Some((_, name)), None) => Some(name),
            _ => None,
        }
    }
}

fn load_json(path: &Path) -> Result<JsonSchema, SchemaLoadError> {
    let data = read(path)?;
    let unusable = |reason: String| SchemaLoadError::Json {
        path: path.display().to_string(),
        reason,
    };
    let plan = json::plan_schema(&data).map_err(unusable)?;
    if plan.is_media {
        return Err(unusable("it describes base64 media".into()));
    }
    if plan.fields.is_empty() {
        return Err(unusable("it describes no fields".into()));
    }
    let title = serde_json::from_slice::<serde_json::Value>(&data)
        .ok()
        .and_then(|root| Some(root.get("title")?.as_str()?.to_owned()));
    Ok(JsonSchema { title, data })
}

fn json_names(files: &[&PathBuf]) -> Vec<String> {
    let stem = |path: &PathBuf| {
        path.file_stem()
            .map_or_else(String::new, |stem| stem.to_string_lossy().into_owned())
    };
    files
        .iter()
        .map(|path| {
            let name = stem(path);
            if files.iter().filter(|other| stem(other) == name).count() > 1 {
                path.display().to_string()
            } else {
                name
            }
        })
        .collect()
}

fn has_extension(path: &Path, wanted: &str) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case(wanted))
}

fn read(path: &Path) -> Result<Vec<u8>, SchemaLoadError> {
    std::fs::read(path).map_err(|source| SchemaLoadError::Read {
        path: path.display().to_string(),
        source,
    })
}
