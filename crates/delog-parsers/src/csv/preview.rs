use std::io::{self, Read};

use ::csv::{ByteRecord, ReaderBuilder};

use super::{CSV_DELIMITERS, CSV_PREVIEW_ROWS, CsvTimeUnit, decimal_point};

const READ_STEP: usize = 64 * 1024;
const READ_CAP: usize = 4 * 1024 * 1024;
const BOM: &[u8] = b"\xEF\xBB\xBF";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CsvPreview {
    pub delimiter: u8,
    pub header: Vec<String>,
    pub rows: Vec<Vec<String>>,
    raw: Vec<u8>,
}

#[derive(Debug, thiserror::Error)]
pub enum CsvPreviewError {
    #[error("io error: {0}")]
    Io(#[from] io::Error),
    #[error("file is empty")]
    Empty,
    #[error("header and sample rows exceed 4 MiB, is a closing quote missing?")]
    HeaderTooLarge,
}

impl CsvPreview {
    pub fn read(mut src: impl Read) -> Result<Self, CsvPreviewError> {
        let mut raw = Vec::new();
        let mut first = true;
        loop {
            let step = raw.len().max(READ_STEP);
            let eof = fill(&mut src, &mut raw, step)?;
            if first && raw.starts_with(BOM) {
                raw.drain(..BOM.len());
            }
            first = false;
            let delimiter = detect_delimiter(&raw, eof);
            let (records, end) = split(&raw, delimiter, eof);
            if eof || records.len() > CSV_PREVIEW_ROWS {
                if records.is_empty() {
                    return Err(CsvPreviewError::Empty);
                }
                raw.truncate(end);
                return Ok(Self::from_records(delimiter, records, raw));
            }
            if raw.len() >= READ_CAP {
                return Err(CsvPreviewError::HeaderTooLarge);
            }
        }
    }

    pub fn with_delimiter(&self, delimiter: u8) -> Self {
        let (records, _) = split(&self.raw, delimiter, true);
        Self::from_records(delimiter, records, self.raw.clone())
    }

    pub fn suggested_time(&self) -> Option<(usize, CsvTimeUnit)> {
        let index = self.header.iter().position(|name| is_time_like(name))?;
        Some((index, self.unit_for(index)))
    }

    pub fn unit_for(&self, index: usize) -> CsvTimeUnit {
        self.declared_unit(index)
            .or_else(|| {
                self.rows
                    .iter()
                    .filter_map(|row| row.get(index))
                    .find_map(|cell| unit_from_magnitude(&self.number_text(cell)))
            })
            .unwrap_or(CsvTimeUnit::Seconds)
    }

    pub fn number_text(&self, cell: &str) -> String {
        String::from_utf8_lossy(&decimal_point(cell.as_bytes(), self.delimiter)).into_owned()
    }

    pub fn declared_unit(&self, index: usize) -> Option<CsvTimeUnit> {
        split_unit(&self.header.get(index)?.trim().to_ascii_lowercase()).1
    }

    pub fn sample_interval(&self) -> Option<f64> {
        self.header
            .iter()
            .filter_map(|cell| header_setting(cell))
            .find(|(key, value)| key.eq_ignore_ascii_case("tinc") && *value > 0.0)
            .map(|(_, value)| value)
    }

    fn from_records(delimiter: u8, mut records: Vec<Vec<String>>, raw: Vec<u8>) -> Self {
        let header = if records.is_empty() {
            Vec::new()
        } else {
            records.remove(0)
        };
        Self {
            delimiter,
            header,
            rows: records,
            raw,
        }
    }
}

fn fill(src: &mut impl Read, raw: &mut Vec<u8>, step: usize) -> io::Result<bool> {
    let start = raw.len();
    raw.resize(start + step, 0);
    let mut filled = start;
    let eof = loop {
        if filled == raw.len() {
            break false;
        }
        match src.read(&mut raw[filled..]) {
            Ok(0) => break true,
            Ok(n) => filled += n,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => {
                raw.truncate(start);
                return Err(error);
            }
        }
    };
    raw.truncate(filled);
    Ok(eof)
}

fn split(raw: &[u8], delimiter: u8, eof: bool) -> (Vec<Vec<String>>, usize) {
    let mut reader = ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .delimiter(delimiter)
        .from_reader(raw);
    let mut record = ByteRecord::new();
    let mut records = Vec::new();
    let mut end = 0;
    while records.len() <= CSV_PREVIEW_ROWS {
        match reader.read_byte_record(&mut record) {
            Ok(true) => {
                let pos = reader.position().byte() as usize;
                if !eof && pos >= raw.len() {
                    break;
                }
                records.push(
                    record
                        .iter()
                        .map(|field| String::from_utf8_lossy(field).into_owned())
                        .collect(),
                );
                end = pos;
            }
            Ok(false) | Err(_) => break,
        }
    }
    (records, end)
}

fn detect_delimiter(raw: &[u8], eof: bool) -> u8 {
    let mut best = (b',', 1);
    for delimiter in CSV_DELIMITERS {
        let (records, _) = split(raw, delimiter, eof);
        let Some(width) = records.first().map(Vec::len) else {
            continue;
        };
        if width > best.1 && records.iter().all(|record| record.len() == width) {
            best = (delimiter, width);
        }
    }
    if best.1 > 1 {
        return best.0;
    }
    for delimiter in CSV_DELIMITERS {
        let (records, _) = split(raw, delimiter, eof);
        let width = records.iter().map(Vec::len).min().unwrap_or(0);
        if width > best.1 {
            best = (delimiter, width);
        }
    }
    best.0
}

pub(super) fn header_setting(cell: &str) -> Option<(&str, f64)> {
    let (key, value) = cell.split_once('=')?;
    let value = value.trim().parse::<f64>().ok()?;
    value.is_finite().then_some((key.trim(), value))
}

fn is_time_like(name: &str) -> bool {
    let name = name.trim().to_ascii_lowercase();
    let base = split_unit(&name).0;
    base == "t" || name == "ts" || base == "ts" || name.starts_with("time")
}

fn split_unit(name: &str) -> (&str, Option<CsvTimeUnit>) {
    const SUFFIXES: [(CsvTimeUnit, &[&str]); 4] = [
        (CsvTimeUnit::Nanoseconds, &["_ns", "_nsec", "(ns)", "[ns]"]),
        (
            CsvTimeUnit::Microseconds,
            &["_us", "_usec", "(us)", "[us]", "(µs)", "[µs]"],
        ),
        (CsvTimeUnit::Milliseconds, &["_ms", "_msec", "(ms)", "[ms]"]),
        (CsvTimeUnit::Seconds, &["_s", "_sec", "(s)", "[s]"]),
    ];
    for (unit, suffixes) in SUFFIXES {
        for suffix in suffixes {
            if let Some(base) = name.strip_suffix(suffix) {
                return (base.trim_end(), Some(unit));
            }
        }
    }
    (name, None)
}

fn unit_from_magnitude(cell: &str) -> Option<CsvTimeUnit> {
    let value = cell.trim().parse::<f64>().ok()?.abs();
    if !value.is_finite() {
        return None;
    }
    Some(if value >= 1e17 {
        CsvTimeUnit::Nanoseconds
    } else if value >= 1e14 {
        CsvTimeUnit::Microseconds
    } else if value >= 1e11 {
        CsvTimeUnit::Milliseconds
    } else {
        CsvTimeUnit::Seconds
    })
}
