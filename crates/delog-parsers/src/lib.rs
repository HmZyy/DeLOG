//! DeLOG parsers.
//!
//! Dependency rule: parsers never depend on GPU or UI; their only output is
//! `ParsedBatch` + diagnostics into an `IngestSink`.

pub mod ardupilot;
mod batch_order;
pub mod csv;
pub mod mavlink;
pub mod mcap;
pub mod parquet;
pub mod parser;
pub mod tlog;
pub mod ulog;

#[cfg(test)]
mod testing;

pub use ardupilot::ArduPilotParser;
pub use csv::{
    CSV_BATCH_ROWS, CSV_DELIMITERS, CSV_PARSER_NAME, CSV_PREVIEW_ROWS, CsvConfig, CsvParser,
    CsvPreview, CsvPreviewError, CsvTimeAxis, CsvTimeUnit, decimal_point, parse_timestamp_us,
};
pub use mcap::McapParser;
pub use parquet::ParquetParser;
pub use parser::{
    Candidate, Detection, LogParser, ParseError, ParserRegistry, ReadSeek, SNIFF_CONFIDENCE,
    SNIFF_HEAD_LEN, Sniff,
};
pub use tlog::TlogParser;
pub use ulog::ULogParser;
