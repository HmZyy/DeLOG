use std::io::{BufReader, Error, ErrorKind, Read, SeekFrom};

use delog_core::images::FrameRef;
use mcap::records::op;

use crate::parser::ReadSeek;

const MAX_NAME: u32 = 64;
pub const MAX_FRAME_BYTES: u32 = 64 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FrameError {
    #[error("The recording is no longer where it was opened from")]
    Missing,
    #[error("The recording changed since it was opened")]
    Changed,
    #[error("This frame is damaged: {0}")]
    Damaged(String),
    #[error("Unsupported image encoding: {0}")]
    Unsupported(String),
    #[error("Image too large: {0}")]
    TooLarge(String),
}

pub fn read_frame(src: &mut dyn ReadSeek, frame: &FrameRef) -> Result<Vec<u8>, FrameError> {
    if frame.len > MAX_FRAME_BYTES {
        return Err(FrameError::TooLarge(format!(
            "{} MiB",
            frame.len / (1024 * 1024)
        )));
    }
    read(src, frame).map_err(|error| FrameError::Damaged(error.to_string()))
}

fn read(src: &mut dyn ReadSeek, frame: &FrameRef) -> std::io::Result<Vec<u8>> {
    let Some(start) = frame.chunk_start else {
        src.seek(SeekFrom::Start(frame.offset))?;
        return take_exact(src, 0, frame.len);
    };
    src.seek(SeekFrom::Start(start))?;
    let mut file = BufReader::new(src);
    let prefix: [u8; 9] = array(&mut file)?;
    if prefix[0] != op::CHUNK {
        return Err(invalid("there is no chunk at its position"));
    }
    let _sizes: [u8; 28] = array(&mut file)?;
    let name_len = u32::from_le_bytes(array(&mut file)?);
    let mut name = Vec::new();
    file.by_ref()
        .take(u64::from(name_len.min(MAX_NAME)))
        .read_to_end(&mut name)?;
    let stored_len = u64::from_le_bytes(array(&mut file)?);
    match name.as_slice() {
        b"" => {
            let end = frame.offset.checked_add(u64::from(frame.len));
            if end.is_none_or(|end| end > stored_len) {
                return Err(cut_short());
            }
            let skip = i64::try_from(frame.offset).map_err(|_| cut_short())?;
            file.seek_relative(skip)?;
            take_exact(&mut file, 0, frame.len)
        }
        b"zstd" => {
            let stored = file.take(stored_len);
            let mut chunk = zstd::stream::read::Decoder::with_buffer(stored)?;
            take_exact(&mut chunk, frame.offset, frame.len)
        }
        b"lz4" => {
            let mut chunk = lz4::Decoder::new(file.take(stored_len))?;
            take_exact(&mut chunk, frame.offset, frame.len)
        }
        _ => Err(invalid("its chunk uses an unknown compression")),
    }
}

fn take_exact(src: &mut (impl Read + ?Sized), skip: u64, len: u32) -> std::io::Result<Vec<u8>> {
    let skipped = std::io::copy(&mut src.take(skip), &mut std::io::sink())?;
    let mut out = Vec::new();
    src.take(u64::from(len)).read_to_end(&mut out)?;
    if skipped < skip || out.len() < len as usize {
        return Err(cut_short());
    }
    Ok(out)
}

fn array<const N: usize>(src: &mut impl Read) -> std::io::Result<[u8; N]> {
    let mut out = [0; N];
    src.read_exact(&mut out).map_err(|_| cut_short())?;
    Ok(out)
}

fn cut_short() -> Error {
    Error::new(ErrorKind::UnexpectedEof, "the recording ends too early")
}

fn invalid(text: &str) -> Error {
    Error::new(ErrorKind::InvalidData, text)
}
