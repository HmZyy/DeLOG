use std::cell::{Cell, RefCell};
use std::io::{BufReader, Read, SeekFrom};
use std::rc::Rc;

use mcap::records::{Record, op};
use mcap::{MAGIC, McapError};

use crate::parser::ReadSeek;

use super::images::RecordPosition;

const MIN_RECORD_LIMIT: u64 = 256 * 1024 * 1024;
const PREFIX: u64 = 9;
const INT_MAP_ENTRY: usize = 10;
const BUFFER: usize = 64 * 1024;

type LocatedRecord<'a> = (u8, RecordPosition, &'a [u8]);

#[derive(Debug)]
pub enum ReadError {
    Io(std::io::Error),
    Format(McapError),
}

impl From<McapError> for ReadError {
    fn from(error: McapError) -> Self {
        Self::Format(error)
    }
}

#[derive(Clone, Default)]
struct Progress {
    bytes: Rc<Cell<u64>>,
    failure: Rc<RefCell<Option<std::io::Error>>>,
}

struct Tracked<'a> {
    src: &'a mut dyn ReadSeek,
    progress: Progress,
}

impl Read for Tracked<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self.src.read(buf) {
            Ok(read) => {
                let bytes = &self.progress.bytes;
                bytes.set(bytes.get().saturating_add(read as u64));
                Ok(read)
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => Err(error),
            Err(error) => {
                let kind = error.kind();
                *self.progress.failure.borrow_mut() = Some(error);
                Err(kind.into())
            }
        }
    }
}

type File<'a> = BufReader<Tracked<'a>>;
type Stored<'a> = std::io::Take<File<'a>>;

enum Chunk<'a> {
    Plain(Stored<'a>),
    Zstd(Box<zstd::stream::read::Decoder<'static, Stored<'a>>>),
    Lz4(Box<lz4::Decoder<Stored<'a>>>),
}

impl<'a> Chunk<'a> {
    fn stored(&self) -> &Stored<'a> {
        match self {
            Self::Plain(stored) => stored,
            Self::Zstd(decoder) => decoder.get_ref(),
            Self::Lz4(decoder) => decoder.reader(),
        }
    }

    fn into_stored(self) -> Stored<'a> {
        match self {
            Self::Plain(stored) => stored,
            Self::Zstd(decoder) => decoder.finish(),
            Self::Lz4(decoder) => decoder.finish().0,
        }
    }
}

impl Read for Chunk<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Self::Plain(stored) => stored.read(buf),
            Self::Zstd(decoder) => decoder.read(buf),
            Self::Lz4(decoder) => decoder.read(buf),
        }
    }
}

enum Source<'a> {
    File(File<'a>),
    Chunk {
        chunk: Chunk<'a>,
        content_left: u64,
        content: u64,
        start: u64,
        padding: u64,
    },
    Ended,
}

pub struct Records<'a> {
    source: Source<'a>,
    progress: Progress,
    limit: u64,
    expect_magic: bool,
    after_footer: bool,
    file_at: u64,
    position: RecordPosition,
    buf: Vec<u8>,
}

impl<'a> Records<'a> {
    pub fn from_start(src: &'a mut dyn ReadSeek, file_len: u64) -> std::io::Result<Self> {
        Self::at(src, 0, file_len)
    }

    pub fn at(src: &'a mut dyn ReadSeek, offset: u64, file_len: u64) -> std::io::Result<Self> {
        src.seek(SeekFrom::Start(offset))?;
        let progress = Progress::default();
        let tracked = Tracked {
            src,
            progress: progress.clone(),
        };
        Ok(Self {
            source: Source::File(BufReader::with_capacity(BUFFER, tracked)),
            progress,
            limit: file_len.max(MIN_RECORD_LIMIT),
            expect_magic: offset == 0,
            after_footer: false,
            file_at: offset,
            position: RecordPosition {
                chunk_start: None,
                offset,
            },
            buf: Vec::new(),
        })
    }

    pub fn bytes_read(&self) -> u64 {
        self.progress.bytes.get()
    }

    pub fn next(&mut self) -> Option<Result<(u8, &[u8]), ReadError>> {
        self.next_at()
            .map(|next| next.map(|(opcode, _, data)| (opcode, data)))
    }

    pub fn next_at(&mut self) -> Option<Result<LocatedRecord<'_>, ReadError>> {
        match self.advance() {
            Ok(Some(opcode)) => Some(Ok((opcode, self.position, &self.buf))),
            Ok(None) => {
                self.source = Source::Ended;
                None
            }
            Err(error) => {
                self.source = Source::Ended;
                Some(Err(match self.progress.failure.borrow_mut().take() {
                    Some(failure) => ReadError::Io(failure),
                    None => error,
                }))
            }
        }
    }

    fn advance(&mut self) -> Result<Option<u8>, ReadError> {
        loop {
            match &mut self.source {
                Source::Ended => return Ok(None),
                Source::File(file) => {
                    if self.expect_magic {
                        if read_array::<{ MAGIC.len() }>(file)? != *MAGIC {
                            return Err(McapError::BadMagic.into());
                        }
                        self.expect_magic = false;
                        self.file_at += MAGIC.len() as u64;
                        if self.after_footer {
                            return Ok(None);
                        }
                    }
                    let (opcode, len) = split_prefix(read_array(file)?);
                    if opcode == op::CHUNK {
                        self.open_chunk(len)?;
                        continue;
                    }
                    check_limit(opcode, len, self.limit)?;
                    if !read_body(file, len, &mut self.buf)? {
                        return Err(McapError::UnexpectedEof.into());
                    }
                    self.position = RecordPosition {
                        chunk_start: None,
                        offset: self.file_at + PREFIX,
                    };
                    self.file_at = self.file_at.saturating_add(PREFIX).saturating_add(len);
                    self.after_footer = opcode == op::FOOTER;
                    self.expect_magic = self.after_footer;
                    return Ok(Some(opcode));
                }
                Source::Chunk {
                    content_left: 0, ..
                } => self.close_chunk()?,
                Source::Chunk {
                    chunk,
                    content_left,
                    content,
                    start,
                    ..
                } => {
                    self.position = RecordPosition {
                        chunk_start: Some(*start),
                        offset: *content - *content_left + PREFIX,
                    };
                    return read_in_chunk(chunk, content_left, self.limit, &mut self.buf).map(Some);
                }
            }
        }
    }

    fn open_chunk(&mut self, len: u64) -> Result<(), ReadError> {
        let Source::File(mut file) = std::mem::replace(&mut self.source, Source::Ended) else {
            return Ok(());
        };
        let head: [u8; 32] = read_array(&mut file)?;
        let uncompressed = u64::from_le_bytes(sub_array(&head, 16));
        let name_len = u64::from(u32::from_le_bytes(sub_array(&head, 28)));
        let left = len
            .checked_sub(head.len() as u64 + name_len + 8)
            .ok_or(McapError::UnexpectedEoc)?;
        if !read_body(&mut file, name_len, &mut self.buf)? {
            return Err(McapError::UnexpectedEof.into());
        }
        let compressed = u64::from_le_bytes(read_array(&mut file)?);
        let padding = left
            .checked_sub(compressed)
            .ok_or(McapError::UnexpectedEoc)?;
        let stored = file.take(compressed);
        let (chunk, content_left) = match self.buf.as_slice() {
            b"" => (Chunk::Plain(stored), compressed),
            b"zstd" => (
                Chunk::Zstd(Box::new(
                    zstd::stream::read::Decoder::with_buffer(stored).map_err(decompression)?,
                )),
                uncompressed,
            ),
            b"lz4" => (
                Chunk::Lz4(Box::new(lz4::Decoder::new(stored).map_err(decompression)?)),
                uncompressed,
            ),
            name => {
                let name = String::from_utf8_lossy(name).into_owned();
                return Err(McapError::UnsupportedCompression(name).into());
            }
        };
        self.source = Source::Chunk {
            chunk,
            content_left,
            content: content_left,
            start: self.file_at,
            padding,
        };
        self.file_at = self.file_at.saturating_add(PREFIX).saturating_add(len);
        Ok(())
    }

    fn close_chunk(&mut self) -> Result<(), ReadError> {
        let source = std::mem::replace(&mut self.source, Source::Ended);
        if let Source::Chunk { chunk, padding, .. } = source {
            let mut stored = chunk.into_stored();
            stored.set_limit(stored.limit().saturating_add(padding));
            std::io::copy(&mut stored, &mut std::io::sink()).map_err(ReadError::Io)?;
            self.source = Source::File(stored.into_inner());
        }
        Ok(())
    }
}

fn read_in_chunk(
    chunk: &mut Chunk<'_>,
    content_left: &mut u64,
    limit: u64,
    buf: &mut Vec<u8>,
) -> Result<u8, ReadError> {
    let after_prefix = content_left
        .checked_sub(PREFIX)
        .ok_or(McapError::UnexpectedEoc)?;
    if !read_body(chunk, PREFIX, buf).map_err(decompression)? {
        return Err(cut_short(chunk).into());
    }
    let (opcode, len) = split_prefix(sub_array(buf, 0));
    check_limit(opcode, len, limit)?;
    *content_left = after_prefix
        .checked_sub(len)
        .ok_or(McapError::UnexpectedEoc)?;
    if !read_body(chunk, len, buf).map_err(decompression)? {
        return Err(cut_short(chunk).into());
    }
    Ok(opcode)
}

fn cut_short(chunk: &Chunk<'_>) -> McapError {
    if chunk.stored().limit() > 0 {
        McapError::UnexpectedEof
    } else {
        McapError::UnexpectedEoc
    }
}

fn decompression(error: std::io::Error) -> ReadError {
    if error.kind() == std::io::ErrorKind::UnexpectedEof {
        McapError::UnexpectedEof.into()
    } else {
        McapError::DecompressionError(error.to_string()).into()
    }
}

fn check_limit(opcode: u8, len: u64, limit: u64) -> Result<(), McapError> {
    if len > limit {
        return Err(McapError::RecordTooLarge { opcode, len });
    }
    Ok(())
}

fn split_prefix(prefix: [u8; PREFIX as usize]) -> (u8, u64) {
    (prefix[0], u64::from_le_bytes(sub_array(&prefix, 1)))
}

fn sub_array<const N: usize>(data: &[u8], at: usize) -> [u8; N] {
    let mut out = [0; N];
    out.copy_from_slice(&data[at..at + N]);
    out
}

fn read_array<const N: usize>(file: &mut File<'_>) -> Result<[u8; N], ReadError> {
    let mut out = [0; N];
    file.read_exact(&mut out).map_err(|error| {
        if error.kind() == std::io::ErrorKind::UnexpectedEof {
            McapError::UnexpectedEof.into()
        } else {
            ReadError::Io(error)
        }
    })?;
    Ok(out)
}

fn read_body(src: &mut impl Read, len: u64, buf: &mut Vec<u8>) -> std::io::Result<bool> {
    buf.clear();
    Ok(src.take(len).read_to_end(buf)? as u64 == len)
}

impl From<std::io::Error> for ReadError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

enum Part {
    IntMap,
    Skip(usize),
    Text,
    TextMap,
}

pub fn parse(opcode: u8, data: &[u8]) -> Result<Record<'_>, McapError> {
    use Part::{IntMap, Skip, Text, TextMap};
    let layout: &[Part] = match opcode {
        op::HEADER => &[Text, Text],
        op::SCHEMA => &[Skip(2), Text, Text],
        op::CHANNEL => &[Skip(4), Text, Text, TextMap],
        op::CHUNK => &[Skip(28), Text],
        op::CHUNK_INDEX => &[Skip(32), IntMap, Skip(8), Text],
        op::ATTACHMENT => &[Skip(16), Text, Text, Skip(12)],
        op::ATTACHMENT_INDEX => &[Skip(40), Text, Text],
        op::METADATA => &[Text, TextMap],
        op::METADATA_INDEX => &[Skip(16), Text],
        _ => &[],
    };
    let mut at = 0;
    for part in layout {
        let fits = match part {
            IntMap => int_map(data, &mut at),
            Skip(len) => skip(data, &mut at, *len),
            Text => text(data, &mut at).is_some(),
            TextMap => text_map(data, &mut at),
        };
        if !fits {
            return Err(McapError::UnexpectedEof);
        }
    }
    mcap::parse_record(opcode, data)
}

fn skip(data: &[u8], at: &mut usize, len: usize) -> bool {
    *at = at.saturating_add(len);
    *at <= data.len()
}

fn int_map(data: &[u8], at: &mut usize) -> bool {
    let Some(start) = text(data, at) else {
        return false;
    };
    let len = (*at - start).next_multiple_of(INT_MAP_ENTRY);
    *at = start;
    skip(data, at, len)
}

fn text(data: &[u8], at: &mut usize) -> Option<usize> {
    let len = u32::from_le_bytes(*data.get(*at..)?.first_chunk()?) as usize;
    let start = *at + 4;
    *at = start.checked_add(len)?;
    (*at <= data.len()).then_some(start)
}

fn text_map(data: &[u8], at: &mut usize) -> bool {
    let Some(start) = text(data, at) else {
        return false;
    };
    let end = *at;
    *at = start;
    while *at < end {
        if text(data, at).is_none() || text(data, at).is_none() {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::io::{Cursor, Seek};

    use mcap::sans_io::linear_reader::{LinearReadEvent, LinearReader};
    use mcap::{Compression, WriteOptions};

    use super::*;

    #[test]
    fn a_chunk_index_with_an_uneven_map_is_checked_where_it_is_read() {
        let mut body = vec![0; 32];
        body.extend(8u32.to_le_bytes());
        body.extend([0; 10]);
        body.extend([0; 6]);
        body.extend([0, 0]);
        body.extend(0xffff_0000_u32.to_le_bytes());
        let error = parse(op::CHUNK_INDEX, &body).unwrap_err();
        assert!(matches!(error, McapError::UnexpectedEof), "{error:?}");
    }

    #[test]
    fn a_text_map_ending_after_a_key_still_has_its_value_checked() {
        let mut body = vec![0; 4];
        body.extend(4u32.to_le_bytes());
        body.extend(0u32.to_le_bytes());
        body.extend(u32::MAX.to_le_bytes());
        let error = parse(op::METADATA, &body).unwrap_err();
        assert!(matches!(error, McapError::UnexpectedEof), "{error:?}");
    }

    #[test]
    fn a_metadata_index_claiming_a_huge_name_is_cut_short() {
        let mut body = vec![0; 16];
        body.extend(u32::MAX.to_le_bytes());
        let error = parse(op::METADATA_INDEX, &body).unwrap_err();
        assert!(matches!(error, McapError::UnexpectedEof), "{error:?}");
    }

    fn sample(options: WriteOptions) -> Vec<u8> {
        let mut writer = options
            .library("delog-test")
            .create(Cursor::new(Vec::new()))
            .unwrap();
        let schema = writer.add_schema("S", "jsonschema", b"{}").unwrap();
        let meta = BTreeMap::from([("k".to_owned(), "v".to_owned())]);
        let channel_id = writer.add_channel(schema, "/a", "json", &meta).unwrap();
        for i in 0..40u32 {
            let header = mcap::records::MessageHeader {
                channel_id,
                sequence: i,
                log_time: u64::from(i),
                publish_time: u64::from(i),
            };
            let noise: String = (0..i)
                .map(|k| char::from(b'a' + (k * i % 23) as u8))
                .collect();
            writer
                .write_to_known_channel(&header, noise.as_bytes())
                .unwrap();
        }
        writer.finish().unwrap();
        writer.into_inner().into_inner()
    }

    type Outcome = (Vec<(u8, Vec<u8>)>, Option<String>);

    fn reference(file: &[u8]) -> Outcome {
        let mut reader = LinearReader::new();
        let mut src = Cursor::new(file);
        let mut records = Vec::new();
        while let Some(event) = reader.next_event() {
            match event {
                Ok(LinearReadEvent::ReadRequest(need)) => {
                    let read = src.read(reader.insert(need)).unwrap();
                    reader.notify_read(read);
                }
                Ok(LinearReadEvent::Record { opcode, data }) => {
                    records.push((opcode, data.to_vec()));
                }
                Err(error) => return (records, Some(error.to_string())),
            }
        }
        (records, None)
    }

    fn ours(file: &[u8]) -> Outcome {
        let mut src = Cursor::new(file);
        let mut reader = Records::from_start(&mut src, file.len() as u64).unwrap();
        let mut records = Vec::new();
        while let Some(event) = reader.next() {
            match event {
                Ok((opcode, data)) => records.push((opcode, data.to_vec())),
                Err(ReadError::Format(error)) => return (records, Some(error.to_string())),
                Err(ReadError::Io(error)) => panic!("{error}"),
            }
        }
        (records, None)
    }

    #[test]
    fn whole_and_cut_files_read_like_the_reference_reader() {
        for compression in [None, Some(Compression::Zstd), Some(Compression::Lz4)] {
            for chunked in [true, false] {
                let options = WriteOptions::new()
                    .compression(compression)
                    .use_chunks(chunked)
                    .chunk_size(Some(300));
                let file = sample(options);
                assert_eq!(ours(&file).1, None);
                for cut in 0..=file.len() {
                    let (expected, actual) = (reference(&file[..cut]), ours(&file[..cut]));
                    let same_records = if matches!(compression, Some(Compression::Lz4)) {
                        actual.0.starts_with(&expected.0)
                    } else {
                        actual.0 == expected.0
                    };
                    assert!(
                        same_records && actual.1 == expected.1,
                        "{compression:?} {chunked} cut at {cut}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_read_failure_is_reported_as_such() {
        struct Failing(u64);
        impl Read for Failing {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                if self.0 > 0 {
                    return Err(std::io::ErrorKind::PermissionDenied.into());
                }
                self.0 += 1;
                buf[..MAGIC.len()].copy_from_slice(MAGIC);
                Ok(MAGIC.len())
            }
        }
        impl Seek for Failing {
            fn seek(&mut self, _: SeekFrom) -> std::io::Result<u64> {
                Ok(0)
            }
        }
        let mut src = Failing(0);
        let mut reader = Records::from_start(&mut src, 100).unwrap();
        let Some(Err(ReadError::Io(error))) = reader.next() else {
            panic!("expected a read failure");
        };
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(reader.next().is_none());
    }
}
