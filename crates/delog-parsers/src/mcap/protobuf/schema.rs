use std::path::{Path, PathBuf};

use crate::mcap::schema_request::SchemaLoadError;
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

pub fn decode_pool(data: &[u8]) -> Result<DescriptorPool, DescriptorSetError> {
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

pub fn compile(
    files: &[&PathBuf],
    import_dirs: &[PathBuf],
) -> Result<DescriptorPool, SchemaLoadError> {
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
