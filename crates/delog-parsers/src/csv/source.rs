use std::io::{self, Read, Seek, SeekFrom};

use ::csv::{ByteRecord, Reader, ReaderBuilder};

use crate::parser::ReadSeek;

const READ_BUFFER: usize = 1 << 20;
const MAX_ROW_BYTES: u64 = 16 * 1024 * 1024;
const BOM: &[u8] = b"\xEF\xBB\xBF";

#[derive(Debug, thiserror::Error)]
pub(super) enum RowError {
    #[error("{0}")]
    Read(#[from] ::csv::Error),
    #[error("{0}")]
    Io(#[from] io::Error),
    #[error("the row at line {line} opens a quote that is never closed; the rest was not loaded")]
    UnclosedQuote { line: u64 },
    #[error(
        "the row near line {line} is longer than 16 MiB, is a closing quote missing? The rest was not loaded"
    )]
    TooLong { line: u64 },
}

impl RowError {
    pub(super) fn is_bad_row(&self) -> bool {
        matches!(self, Self::UnclosedQuote { .. } | Self::TooLong { .. })
    }
}

struct RowGuard {
    src: Box<dyn ReadSeek>,
    delivered: u64,
    limit: u64,
    at_end: bool,
}

impl Read for RowGuard {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.delivered >= self.limit {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "row too long"));
        }
        let read = self.src.read(buf)?;
        self.delivered += read as u64;
        self.at_end |= read == 0;
        Ok(read)
    }
}

pub(super) struct RowSource {
    reader: Reader<RowGuard>,
    delimiter: u8,
    skipped: u64,
}

impl RowSource {
    pub(super) fn open(mut src: Box<dyn ReadSeek>, delimiter: u8) -> io::Result<Self> {
        src.seek(SeekFrom::Start(0))?;
        let mut head = Vec::with_capacity(BOM.len());
        src.by_ref().take(BOM.len() as u64).read_to_end(&mut head)?;
        let skipped = if head == BOM { BOM.len() as u64 } else { 0 };
        src.seek(SeekFrom::Start(skipped))?;
        let reader = ReaderBuilder::new()
            .has_headers(false)
            .flexible(true)
            .delimiter(delimiter)
            .buffer_capacity(READ_BUFFER)
            .from_reader(RowGuard {
                src,
                delivered: 0,
                limit: u64::MAX,
                at_end: false,
            });
        Ok(Self {
            reader,
            delimiter,
            skipped,
        })
    }

    pub(super) fn rewind(self) -> io::Result<Self> {
        Self::open(self.reader.into_inner().src, self.delimiter)
    }

    pub(super) fn bytes_read(&self) -> u64 {
        self.skipped + self.reader.position().byte()
    }

    pub(super) fn next(&mut self, record: &mut ByteRecord) -> Result<bool, RowError> {
        let start = self.reader.position().byte();
        let line = self.reader.position().line();
        let guard = self.reader.get_mut();
        guard.limit = start + MAX_ROW_BYTES + READ_BUFFER as u64;
        let more = match self.reader.read_byte_record(record) {
            Ok(more) => more,
            Err(_) if self.reader.get_ref().delivered >= self.reader.get_ref().limit => {
                return Err(RowError::TooLong { line });
            }
            Err(error) => return Err(error.into()),
        };
        let guard = self.reader.get_ref();
        if more
            && guard.at_end
            && guard.delivered == self.reader.position().byte()
            && self.ends_inside_quotes(start)?
        {
            return Err(RowError::UnclosedQuote {
                line: self.line_at(line, start)?,
            });
        }
        Ok(more)
    }

    fn tail(&mut self, start: u64) -> io::Result<Vec<u8>> {
        let skipped = self.skipped;
        let guard = self.reader.get_mut();
        let end = skipped + guard.delivered;
        guard.src.seek(SeekFrom::Start(skipped + start))?;
        let mut raw = Vec::new();
        guard
            .src
            .by_ref()
            .take(guard.delivered - start)
            .read_to_end(&mut raw)?;
        guard.src.seek(SeekFrom::Start(end))?;
        Ok(raw)
    }

    fn ends_inside_quotes(&mut self, start: u64) -> io::Result<bool> {
        let raw = self.tail(start)?;
        Ok(has_open_quote(&raw, self.delimiter))
    }

    fn line_at(&mut self, line: u64, start: u64) -> io::Result<u64> {
        let raw = self.tail(start)?;
        let blank = raw
            .iter()
            .take_while(|byte| matches!(byte, b'\r' | b'\n'))
            .filter(|byte| **byte == b'\n')
            .count();
        Ok(line + blank as u64)
    }
}

fn has_open_quote(raw: &[u8], delimiter: u8) -> bool {
    enum State {
        Start,
        Bare,
        Quoted,
        QuoteInQuoted,
    }
    let mut state = State::Start;
    for &byte in raw {
        let ends_field = byte == delimiter || byte == b'\n' || byte == b'\r';
        state = match (state, byte) {
            (State::Start | State::QuoteInQuoted, b'"') => State::Quoted,
            (State::Quoted, b'"') => State::QuoteInQuoted,
            (State::Quoted, _) => State::Quoted,
            _ if ends_field => State::Start,
            _ => State::Bare,
        };
    }
    matches!(state, State::Quoted)
}
