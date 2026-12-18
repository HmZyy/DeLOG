//! CSV files: a header-and-samples preview for choosing the time axis, and a
//! streaming parser driven by the chosen [`CsvConfig`].

mod parse;
mod preview;
mod time;

#[cfg(test)]
mod tests;

pub use parse::{CSV_BATCH_ROWS, CsvParser};
pub use preview::{CsvPreview, CsvPreviewError};
pub use time::{CsvTimeUnit, parse_timestamp_us};

pub const CSV_PARSER_NAME: &str = "csv";
pub const CSV_PREVIEW_ROWS: usize = 5;
pub const CSV_DELIMITERS: [u8; 4] = [b',', b';', b'\t', b'|'];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CsvTimeAxis {
    Column { index: usize, unit: CsvTimeUnit },
    RowNumber,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CsvConfig {
    pub delimiter: u8,
    pub time: CsvTimeAxis,
}
