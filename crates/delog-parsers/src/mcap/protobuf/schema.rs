use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use delog_core::parse_ctl::ParseCtl;
use prost::Message;
use prost_reflect::prost_types::FileDescriptorSet;
use prost_reflect::{DescriptorPool, MessageDescriptor};

use crate::mcap::scan::ScannedSchema;

pub fn embedded_type(schema: Option<&ScannedSchema>) -> Result<MessageDescriptor, String> {
    let Some(schema) = schema else {
        return Err("no schema is embedded".into());
    };
    if schema.encoding != "protobuf" {
        return Err(format!(
            "the schema encoding is `{}`, not `protobuf`",
            schema.encoding
        ));
    }
    if schema.data.is_empty() {
        return Err("the embedded schema is empty".into());
    }
    let pool = decode_pool(&schema.data)
        .map_err(|error| format!("the embedded schema is unusable: {error}"))?;
    let name = schema.name.trim_start_matches('.');
    pool.get_message_by_name(name)
        .ok_or_else(|| format!("the embedded schema does not define `{name}`"))
}

#[derive(Debug, thiserror::Error)]
pub enum DescriptorSetError {
    #[error("{0}")]
    Decode(#[from] prost::DecodeError),
    #[error("{0}")]
    Invalid(#[from] prost_reflect::DescriptorError),
    #[error("`{file}` uses unsupported syntax `{syntax}`")]
    Syntax { file: String, syntax: String },
    #[error("its descriptors are inconsistent")]
    Inconsistent,
}

fn decode_pool(data: &[u8]) -> Result<DescriptorPool, DescriptorSetError> {
    let set = FileDescriptorSet::decode(data)?;
    if let Some(file) = set
        .file
        .iter()
        .find(|file| !matches!(file.syntax(), "" | "proto2" | "proto3"))
    {
        return Err(DescriptorSetError::Syntax {
            file: file.name().to_owned(),
            syntax: file.syntax().to_owned(),
        });
    }
    std::panic::catch_unwind(|| DescriptorPool::from_file_descriptor_set(set))
        .map_err(|_| DescriptorSetError::Inconsistent)?
        .map_err(DescriptorSetError::from)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaChannel {
    pub id: u16,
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
    pub schemas: ProtoSchemas,
    pub types: BTreeMap<u16, String>,
}

pub trait SchemaProvider: Send + Sync {
    fn request(&self, request: SchemaRequest, ctl: &ParseCtl) -> Option<SchemaAnswer>;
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
    #[error("the selected files define no message types")]
    Empty,
}

#[derive(Debug, Clone)]
pub struct ProtoSchemas {
    pool: DescriptorPool,
    names: Vec<String>,
}

impl ProtoSchemas {
    pub fn load(files: &[PathBuf], import_dirs: &[PathBuf]) -> Result<Self, SchemaLoadError> {
        let (sources, sets): (Vec<&PathBuf>, Vec<&PathBuf>) =
            files.iter().partition(|path| is_proto_source(path));
        let mut pool = if sources.is_empty() {
            DescriptorPool::new()
        } else {
            compile(&sources, import_dirs)?
        };
        for path in sets {
            let data = std::fs::read(path).map_err(|source| SchemaLoadError::Read {
                path: path.display().to_string(),
                source,
            })?;
            decode_pool(&data)
                .and_then(|set| {
                    pool.add_file_descriptor_protos(set.file_descriptor_protos().cloned())
                        .map_err(DescriptorSetError::from)
                })
                .map_err(|source| SchemaLoadError::DescriptorSet {
                    path: path.display().to_string(),
                    source,
                })?;
        }
        let mut names: Vec<String> = pool
            .all_messages()
            .filter(|message| !message.is_map_entry())
            .map(|message| message.full_name().to_owned())
            .collect();
        names.sort();
        if names.is_empty() {
            return Err(SchemaLoadError::Empty);
        }
        Ok(Self { pool, names })
    }

    pub fn message_names(&self) -> &[String] {
        &self.names
    }

    pub(crate) fn message(&self, name: &str) -> Option<MessageDescriptor> {
        self.pool.get_message_by_name(name)
    }
}

fn is_proto_source(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("proto"))
}

fn compile(files: &[&PathBuf], import_dirs: &[PathBuf]) -> Result<DescriptorPool, SchemaLoadError> {
    let resolve = |path: &Path| {
        path.canonicalize().map_err(|source| SchemaLoadError::Read {
            path: path.display().to_string(),
            source,
        })
    };
    let files = files
        .iter()
        .map(|path| resolve(path))
        .collect::<Result<Vec<_>, _>>()?;
    let mut dirs = import_dirs
        .iter()
        .map(|path| resolve(path))
        .collect::<Result<Vec<_>, _>>()?;
    for file in &files {
        if !dirs.iter().any(|dir| file.starts_with(dir))
            && let Some(parent) = file.parent()
        {
            dirs.push(parent.to_path_buf());
        }
    }
    let mut compiler = protox::Compiler::new(dirs).map_err(SchemaLoadError::Compile)?;
    compiler.include_imports(true);
    compiler
        .open_files(files)
        .map_err(SchemaLoadError::Compile)?;
    Ok(compiler.descriptor_pool())
}
