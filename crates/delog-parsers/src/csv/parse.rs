use std::collections::HashSet;
use std::io::{self, BufRead, BufReader};
use std::sync::Arc;

use ::csv::{ByteRecord, Reader, ReaderBuilder};
use arrow::array::{ArrayRef, Float64Builder, Int64Array, StringBuilder};
use arrow::datatypes::DataType;
use delog_core::diagnostics::Diag;
use delog_core::identity::SourceMetadata;
use delog_core::ingest::{IngestSink, ParseSummary, ParsedBatch};
use delog_core::parse_ctl::ParseCtl;
use delog_core::schema::{FieldSchema, TopicSchema};
use delog_core::time::TimeRange;

use super::preview::header_setting;
use super::{CSV_PARSER_NAME, CsvConfig, CsvTimeAxis, parse_timestamp_us};
use crate::batch_order::{is_sorted, sort_by_time};
use crate::parser::{LogParser, ParseError, ReadSeek, Sniff};

pub const CSV_BATCH_ROWS: usize = 8_192;

const READ_BUFFER: usize = 1 << 20;
const BOM: &[u8] = b"\xEF\xBB\xBF";

type CsvReader = Reader<BufReader<Box<dyn ReadSeek>>>;

pub struct CsvParser {
    config: CsvConfig,
}

impl CsvParser {
    pub fn new(config: CsvConfig) -> Self {
        Self { config }
    }
}

impl LogParser for CsvParser {
    fn name(&self) -> &'static str {
        CSV_PARSER_NAME
    }

    fn sniff(&self, _head: &[u8]) -> Sniff {
        Sniff::no()
    }

    fn parse(
        &self,
        src: Box<dyn ReadSeek>,
        sink: &mut dyn IngestSink,
        ctl: &ParseCtl,
    ) -> Result<ParseSummary, ParseError> {
        if ctl.is_cancelled() {
            return Err(ParseError::SetupCancelled);
        }
        let (mut reader, skipped_bytes) =
            open_reader(src, self.config.delimiter).map_err(setup_error)?;
        let mut header = ByteRecord::new();
        if !reader.read_byte_record(&mut header).map_err(setup_error)? {
            return Err(no_data_rows());
        }
        check_time_column(self.config.time, header.len())?;

        let mut first = Vec::new();
        let mut record = ByteRecord::new();
        while first.len() < CSV_BATCH_ROWS
            && reader.read_byte_record(&mut record).map_err(setup_error)?
        {
            first.push(record.clone());
        }
        if first.is_empty() {
            return Err(no_data_rows());
        }
        if ctl.is_cancelled() {
            return Err(ParseError::SetupCancelled);
        }

        let mut columns = plan_columns(&header, self.config.time, &first);
        let skipped_columns: Vec<usize> = columns
            .extract_if(.., |column| is_header_extra(&header, &first, column.index))
            .map(|column| column.index)
            .collect();
        let schema = topic_schema(ctl.label(), &columns)?;
        let mut run = CsvRun {
            ctl,
            sink,
            reader,
            skipped_bytes,
            time: self.config.time,
            width: header.len(),
            builders: columns.iter().map(|c| ColumnBuilder::new(c.kind)).collect(),
            columns,
            skipped_columns,
            skipped_cells: 0,
            schema,
            timestamps: Vec::with_capacity(CSV_BATCH_ROWS),
            next_row: 0,
            emitted_any: false,
            row_count: 0,
            time_range: None,
            skipped_rows: 0,
            long_rows: 0,
            unsorted_batches: 0,
        };
        let result = run.stream(first);
        run.finish(result)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ColumnKind {
    Float,
    Text,
}

struct ValueColumn {
    index: usize,
    name: String,
    kind: ColumnKind,
    bad_cells: u64,
}

enum ColumnBuilder {
    Float(Float64Builder),
    Text(StringBuilder),
}

impl ColumnBuilder {
    fn new(kind: ColumnKind) -> Self {
        match kind {
            ColumnKind::Float => Self::Float(Float64Builder::with_capacity(CSV_BATCH_ROWS)),
            ColumnKind::Text => Self::Text(StringBuilder::with_capacity(
                CSV_BATCH_ROWS,
                CSV_BATCH_ROWS * 8,
            )),
        }
    }

    fn finish(&mut self) -> ArrayRef {
        match self {
            Self::Float(builder) => Arc::new(builder.finish()),
            Self::Text(builder) => Arc::new(builder.finish()),
        }
    }
}

struct CsvRun<'a> {
    ctl: &'a ParseCtl,
    sink: &'a mut dyn IngestSink,
    reader: CsvReader,
    skipped_bytes: u64,
    time: CsvTimeAxis,
    width: usize,
    columns: Vec<ValueColumn>,
    skipped_columns: Vec<usize>,
    skipped_cells: u64,
    builders: Vec<ColumnBuilder>,
    schema: Arc<TopicSchema>,
    timestamps: Vec<i64>,
    next_row: u64,
    emitted_any: bool,
    row_count: u64,
    time_range: Option<TimeRange>,
    skipped_rows: u64,
    long_rows: u64,
    unsorted_batches: u64,
}

impl CsvRun<'_> {
    fn stream(&mut self, first: Vec<ByteRecord>) -> Result<(), ParseError> {
        for record in &first {
            self.push(record);
        }
        drop(first);
        self.emit()?;

        let mut record = ByteRecord::new();
        loop {
            let mut read = 0;
            while read < CSV_BATCH_ROWS {
                match self.reader.read_byte_record(&mut record) {
                    Ok(true) => {
                        self.push(&record);
                        read += 1;
                    }
                    Ok(false) => break,
                    Err(error) => return Err(self.data_error(error)),
                }
            }
            if read == 0 {
                return Ok(());
            }
            self.emit()?;
            if read < CSV_BATCH_ROWS {
                return Ok(());
            }
        }
    }

    fn push(&mut self, record: &ByteRecord) {
        let row = self.next_row;
        self.next_row += 1;
        let timestamp = match self.time {
            CsvTimeAxis::Column { index, unit } => {
                match parse_timestamp_us(record.get(index).unwrap_or_default(), unit) {
                    Some(timestamp) => timestamp,
                    None => {
                        self.skipped_rows += 1;
                        return;
                    }
                }
            }
            CsvTimeAxis::RowNumber => i64::try_from(row)
                .unwrap_or(i64::MAX)
                .saturating_mul(1_000_000),
        };
        if record.len() > self.width {
            self.long_rows += 1;
        }
        for index in &self.skipped_columns {
            if !record
                .get(*index)
                .unwrap_or_default()
                .trim_ascii()
                .is_empty()
            {
                self.skipped_cells += 1;
            }
        }
        self.timestamps.push(timestamp);
        for (column, builder) in self.columns.iter_mut().zip(&mut self.builders) {
            let cell = record.get(column.index).unwrap_or_default().trim_ascii();
            match builder {
                ColumnBuilder::Float(builder) => {
                    if cell.is_empty() {
                        builder.append_null();
                    } else if let Some(value) = parse_float(cell) {
                        builder.append_value(value);
                    } else {
                        builder.append_null();
                        column.bad_cells += 1;
                    }
                }
                ColumnBuilder::Text(builder) => {
                    if cell.is_empty() {
                        builder.append_null();
                    } else {
                        builder.append_value(String::from_utf8_lossy(cell));
                    }
                }
            }
        }
    }

    fn emit(&mut self) -> Result<(), ParseError> {
        if !self.timestamps.is_empty() {
            let timestamps = Int64Array::from(std::mem::take(&mut self.timestamps));
            let columns: Vec<ArrayRef> = self.builders.iter_mut().map(|b| b.finish()).collect();
            let (timestamps, columns) = if is_sorted(&timestamps) {
                (timestamps, columns)
            } else {
                self.unsorted_batches += 1;
                sort_by_time(&timestamps, &columns).map_err(|error| ParseError::Framing {
                    byte_offset: self.bytes_read(),
                    detail: error.to_string(),
                })?
            };
            let range = TimeRange::new(timestamps.value(0), timestamps.value(timestamps.len() - 1))
                .expect("timestamps are sorted ascending");
            self.time_range = Some(match self.time_range {
                Some(existing) => existing.union(range),
                None => range,
            });
            self.row_count += timestamps.len() as u64;
            self.sink.submit(ParsedBatch::new(
                self.ctl.source(),
                Arc::clone(&self.schema),
                timestamps,
                columns,
            ));
            self.emitted_any = true;
            self.timestamps = Vec::with_capacity(CSV_BATCH_ROWS);
        }
        let bytes_read = self.bytes_read();
        self.ctl.report_progress(&mut *self.sink, bytes_read);
        if self.ctl.is_cancelled() {
            return Err(if self.emitted_any {
                ParseError::Cancelled
            } else {
                ParseError::SetupCancelled
            });
        }
        Ok(())
    }

    fn bytes_read(&self) -> u64 {
        self.skipped_bytes + self.reader.position().byte()
    }

    fn data_error(&self, error: ::csv::Error) -> ParseError {
        if self.emitted_any {
            ParseError::Framing {
                byte_offset: self.bytes_read(),
                detail: error.to_string(),
            }
        } else {
            setup_error(error)
        }
    }

    fn finish(self, result: Result<(), ParseError>) -> Result<ParseSummary, ParseError> {
        let source = self.ctl.source();
        let mut warnings = Vec::new();
        for column in &self.columns {
            if column.bad_cells > 0 {
                warnings.push((
                    "csv-bad-cells",
                    format!(
                        "column `{}`: {} non-numeric cell(s) left empty",
                        column.name, column.bad_cells
                    ),
                ));
            }
        }
        if self.long_rows > 0 {
            warnings.push((
                "csv-long-rows",
                format!(
                    "{} row(s) had more cells than the header; extra cells ignored",
                    self.long_rows
                ),
            ));
        }
        if self.skipped_cells > 0 {
            warnings.push((
                "csv-skipped-cells",
                format!(
                    "{} cell(s) ignored in columns that had no name and started out empty",
                    self.skipped_cells
                ),
            ));
        }
        if self.skipped_rows > 0 {
            warnings.push((
                "csv-skipped-timestamps",
                format!(
                    "skipped {} row(s) with unusable timestamps",
                    self.skipped_rows
                ),
            ));
        }
        if self.unsorted_batches > 0 {
            warnings.push((
                "csv-unsorted-batches",
                format!(
                    "{} batch(es) were out of time order and were sorted",
                    self.unsorted_batches
                ),
            ));
        }
        let diagnostics = warnings.len() as u64;
        for (code, message) in warnings {
            self.sink
                .diagnostic(Diag::warning(code, message).with_source(source));
        }

        let result = match result {
            Ok(()) if !self.emitted_any => Err(ParseError::Setup {
                detail: "no row has a usable timestamp".to_owned(),
            }),
            other => other,
        };
        let summary = ParseSummary {
            topic_count: u64::from(self.emitted_any),
            row_count: self.row_count,
            time_range: self.time_range,
            diagnostics,
            source_meta: SourceMetadata::default(),
        };
        match result {
            Ok(()) => {
                self.sink.close_source(source, summary.clone());
                Ok(summary)
            }
            Err(error) => {
                if self.emitted_any {
                    self.sink.close_source(source, summary);
                }
                Err(error)
            }
        }
    }
}

fn open_reader(src: Box<dyn ReadSeek>, delimiter: u8) -> io::Result<(CsvReader, u64)> {
    let mut buffered = BufReader::with_capacity(READ_BUFFER, src);
    let skipped = if buffered.fill_buf()?.starts_with(BOM) {
        buffered.consume(BOM.len());
        BOM.len() as u64
    } else {
        0
    };
    let reader = ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .delimiter(delimiter)
        .from_reader(buffered);
    Ok((reader, skipped))
}

fn check_time_column(time: CsvTimeAxis, width: usize) -> Result<(), ParseError> {
    match time {
        CsvTimeAxis::Column { index, .. } if index >= width => Err(ParseError::Setup {
            detail: format!("timestamp column {index} is out of range for {width} columns"),
        }),
        _ => Ok(()),
    }
}

fn plan_columns(header: &ByteRecord, time: CsvTimeAxis, first: &[ByteRecord]) -> Vec<ValueColumn> {
    let time_index = match time {
        CsvTimeAxis::Column { index, .. } => Some(index),
        CsvTimeAxis::RowNumber => None,
    };
    let timed: Vec<&ByteRecord> = match time {
        CsvTimeAxis::Column { index, unit } => first
            .iter()
            .filter(|row| parse_timestamp_us(row.get(index).unwrap_or_default(), unit).is_some())
            .collect(),
        CsvTimeAxis::RowNumber => Vec::new(),
    };
    let sample: Vec<&ByteRecord> = if timed.is_empty() {
        first.iter().collect()
    } else {
        timed
    };
    let mut used = HashSet::new();
    header
        .iter()
        .enumerate()
        .filter(|(index, _)| Some(*index) != time_index)
        .map(|(index, raw)| {
            let trimmed = String::from_utf8_lossy(raw).trim().to_owned();
            let base = if trimmed.is_empty() {
                format!("col{index}")
            } else {
                trimmed
            };
            let mut name = base.clone();
            let mut suffix = 1;
            while !used.insert(name.clone()) {
                suffix += 1;
                name = format!("{base}_{suffix}");
            }
            ValueColumn {
                index,
                name,
                kind: infer_kind(&sample, index),
                bad_cells: 0,
            }
        })
        .collect()
}

fn is_header_extra(header: &ByteRecord, first: &[ByteRecord], index: usize) -> bool {
    let empty = |row: &ByteRecord| row.get(index).unwrap_or_default().trim_ascii().is_empty();
    let name = String::from_utf8_lossy(header.get(index).unwrap_or_default());
    (name.trim().is_empty() || header_setting(&name).is_some()) && first.iter().all(empty)
}

fn infer_kind(rows: &[&ByteRecord], index: usize) -> ColumnKind {
    let numeric = rows.iter().all(|row| {
        let cell = row.get(index).unwrap_or_default().trim_ascii();
        cell.is_empty() || parse_float(cell).is_some()
    });
    if numeric {
        ColumnKind::Float
    } else {
        ColumnKind::Text
    }
}

fn topic_schema(label: &str, columns: &[ValueColumn]) -> Result<Arc<TopicSchema>, ParseError> {
    let fields = columns
        .iter()
        .map(|column| {
            let dtype = match column.kind {
                ColumnKind::Float => DataType::Float64,
                ColumnKind::Text => DataType::Utf8,
            };
            FieldSchema::new(column.name.clone(), dtype, None::<String>, 1.0)
        })
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| ParseError::Setup {
            detail: format!("invalid CSV column: {error}"),
        })?;
    TopicSchema::new(label, fields)
        .map(Arc::new)
        .map_err(|error| ParseError::Setup {
            detail: format!("invalid CSV topic schema: {error}"),
        })
}

fn parse_float(cell: &[u8]) -> Option<f64> {
    std::str::from_utf8(cell).ok()?.parse::<f64>().ok()
}

fn setup_error(error: impl std::fmt::Display) -> ParseError {
    ParseError::Setup {
        detail: error.to_string(),
    }
}

fn no_data_rows() -> ParseError {
    ParseError::Setup {
        detail: "CSV has no data rows".to_owned(),
    }
}
