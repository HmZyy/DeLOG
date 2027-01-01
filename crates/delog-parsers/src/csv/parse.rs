use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use ::csv::ByteRecord;
use arrow::array::{ArrayRef, Float64Builder, Int64Array, StringBuilder};
use arrow::datatypes::DataType;
use delog_core::diagnostics::Diag;
use delog_core::identity::SourceMetadata;
use delog_core::ingest::{IngestSink, ParseSummary, ParsedBatch};
use delog_core::parse_ctl::ParseCtl;
use delog_core::schema::{FieldSchema, TopicSchema};
use delog_core::time::TimeRange;

use super::preview::header_setting;
use super::source::{RowError, RowSource};
use super::{
    CSV_PARSER_NAME, CsvConfig, CsvTimeAxis, CsvTimeUnit, decimal_point, parse_timestamp_us,
};
use crate::batch_order::{is_sorted, sort_by_time};
use crate::parser::{LogParser, ParseError, ReadSeek, Sniff};

pub const CSV_BATCH_ROWS: usize = 8_192;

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
        let CsvConfig { delimiter, time } = self.config;
        let mut source = RowSource::open(src, delimiter).map_err(setup_error)?;
        let mut header = ByteRecord::new();
        if !source.next(&mut header).map_err(setup_error)? {
            return Err(no_data_rows());
        }
        check_time_column(time, header.len())?;

        let mut first = Vec::new();
        let mut record = ByteRecord::new();
        let mut bad_row = None;
        while first.len() < CSV_BATCH_ROWS {
            match source.next(&mut record) {
                Ok(true) => first.push(record.clone()),
                Ok(false) => break,
                Err(error) if error.is_bad_row() && !first.is_empty() => {
                    bad_row = Some(error);
                    break;
                }
                Err(error) => return Err(setup_error(error)),
            }
        }
        if first.is_empty() {
            return Err(no_data_rows());
        }
        if ctl.is_cancelled() {
            return Err(ParseError::SetupCancelled);
        }

        let mut columns = plan_columns(&header, self.config, &first);
        let skipped_columns: Vec<usize> = columns
            .extract_if(.., |column| is_header_extra(&header, &first, column.index))
            .map(|column| column.index)
            .collect();
        if bad_row.is_none()
            && first.len() == CSV_BATCH_ROWS
            && columns.iter().any(|column| column.cells.is_undecided())
        {
            look_ahead(&mut source, &mut columns, delimiter, ctl)?;
            source = source.rewind().map_err(setup_error)?;
            for _ in 0..=first.len() {
                source.next(&mut record).map_err(setup_error)?;
            }
        }
        let schema = topic_schema(ctl.label(), &columns)?;
        let mut run = CsvRun {
            ctl,
            sink,
            source,
            bad_row,
            delimiter,
            time,
            width: header.len(),
            builders: columns
                .iter()
                .map(|column| ColumnBuilder::new(column.cells.kind(), first.len()))
                .collect(),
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

#[derive(Debug, Clone, Default)]
struct CellTally {
    numbers: u64,
    texts: u64,
    markers: u64,
    first_text: Option<String>,
}

impl CellTally {
    fn add(&mut self, cell: &[u8], delimiter: u8) {
        let cell = cell.trim_ascii();
        if cell.is_empty() {
        } else if is_missing_marker(cell) {
            self.markers += 1;
        } else if parse_float(cell, delimiter).is_some() {
            self.numbers += 1;
        } else {
            self.texts += 1;
            self.first_text
                .get_or_insert_with(|| String::from_utf8_lossy(cell).chars().take(40).collect());
        }
    }

    fn is_undecided(&self) -> bool {
        self.numbers == 0 && self.texts == 0
    }

    fn kind(&self) -> ColumnKind {
        if self.texts > 0 || (self.numbers == 0 && self.markers > 0) {
            ColumnKind::Text
        } else {
            ColumnKind::Float
        }
    }
}

struct ValueColumn {
    index: usize,
    name: String,
    cells: CellTally,
    bad_cells: u64,
}

enum ColumnBuilder {
    Float(Float64Builder),
    Text(StringBuilder),
}

impl ColumnBuilder {
    fn new(kind: ColumnKind, rows: usize) -> Self {
        match kind {
            ColumnKind::Float => Self::Float(Float64Builder::with_capacity(rows)),
            ColumnKind::Text => Self::Text(StringBuilder::with_capacity(rows, rows * 8)),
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
    source: RowSource,
    bad_row: Option<RowError>,
    delimiter: u8,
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
        if let Some(error) = self.bad_row.take() {
            return Err(self.data_error(error));
        }

        let mut record = ByteRecord::new();
        loop {
            let mut read = 0;
            while read < CSV_BATCH_ROWS {
                match self.source.next(&mut record) {
                    Ok(true) => {
                        self.push(&record);
                        read += 1;
                    }
                    Ok(false) => break,
                    Err(error) => {
                        self.emit()?;
                        return Err(self.data_error(error));
                    }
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
                match row_time(record, index, unit, self.delimiter) {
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
                    if cell.is_empty() || is_missing_marker(cell) {
                        builder.append_null();
                    } else if let Some(value) = parse_float(cell, self.delimiter) {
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
        self.source.bytes_read()
    }

    fn data_error(&self, error: RowError) -> ParseError {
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
            if let Some(text) = &column.cells.first_text
                && column.cells.numbers > column.cells.texts
            {
                warnings.push((
                    "csv-text-column",
                    format!(
                        "column `{}` was loaded as text and cannot be plotted, because of cells like `{text}`",
                        column.name
                    ),
                ));
            }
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

fn look_ahead(
    source: &mut RowSource,
    columns: &mut [ValueColumn],
    delimiter: u8,
    ctl: &ParseCtl,
) -> Result<(), ParseError> {
    let mut open: Vec<&mut ValueColumn> = columns
        .iter_mut()
        .filter(|column| column.cells.is_undecided())
        .collect();
    let mut record = ByteRecord::new();
    let mut rows = 0;
    while !open.is_empty() && matches!(source.next(&mut record), Ok(true)) {
        for column in &mut open {
            column
                .cells
                .add(record.get(column.index).unwrap_or_default(), delimiter);
        }
        open.retain(|column| column.cells.is_undecided());
        rows += 1;
        if rows % CSV_BATCH_ROWS == 0 && ctl.is_cancelled() {
            return Err(ParseError::SetupCancelled);
        }
    }
    Ok(())
}

fn row_time(record: &ByteRecord, index: usize, unit: CsvTimeUnit, delimiter: u8) -> Option<i64> {
    let cell = record.get(index).unwrap_or_default();
    parse_timestamp_us(&decimal_point(cell, delimiter), unit)
}

fn check_time_column(time: CsvTimeAxis, width: usize) -> Result<(), ParseError> {
    match time {
        CsvTimeAxis::Column { index, .. } if index >= width => Err(ParseError::Setup {
            detail: format!("timestamp column {index} is out of range for {width} columns"),
        }),
        _ => Ok(()),
    }
}

fn plan_columns(header: &ByteRecord, config: CsvConfig, first: &[ByteRecord]) -> Vec<ValueColumn> {
    let CsvConfig { delimiter, time } = config;
    let time_index = match time {
        CsvTimeAxis::Column { index, .. } => Some(index),
        CsvTimeAxis::RowNumber => None,
    };
    let timed: Vec<&ByteRecord> = match time {
        CsvTimeAxis::Column { index, unit } => first
            .iter()
            .filter(|row| row_time(row, index, unit, delimiter).is_some())
            .collect(),
        CsvTimeAxis::RowNumber => Vec::new(),
    };
    let sample: Vec<&ByteRecord> = if timed.is_empty() {
        first.iter().collect()
    } else {
        timed
    };
    let mut used = HashSet::new();
    let mut suffixes: HashMap<String, u64> = HashMap::new();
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
            while !used.insert(name.clone()) {
                let suffix = suffixes.entry(base.clone()).or_insert(1);
                *suffix += 1;
                name = format!("{base}_{suffix}");
            }
            let mut cells = CellTally::default();
            for row in &sample {
                cells.add(row.get(index).unwrap_or_default(), delimiter);
            }
            ValueColumn {
                index,
                name,
                cells,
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

fn topic_schema(label: &str, columns: &[ValueColumn]) -> Result<Arc<TopicSchema>, ParseError> {
    let fields = columns
        .iter()
        .map(|column| {
            let dtype = match column.cells.kind() {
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

fn parse_float(cell: &[u8], delimiter: u8) -> Option<f64> {
    std::str::from_utf8(&decimal_point(cell, delimiter))
        .ok()?
        .parse::<f64>()
        .ok()
}

fn is_missing_marker(cell: &[u8]) -> bool {
    const MARKERS: [&[u8]; 8] = [
        b"n/a", b"na", b"#n/a", b"null", b"none", b"nil", b"-", b"--",
    ];
    cell.len() <= 4
        && MARKERS
            .iter()
            .any(|marker| cell.eq_ignore_ascii_case(marker))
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
