//! MCAP container parser.
//!
//! The container is decoded with `mcap::sans_io::LinearReader`; this module maps
//! its channels onto DeLOG topics without buffering the whole file in memory.
//! An MCAP file is a sequence of records framed by the magic `\x89MCAP0\r\n`;
//! schemas define each channel's JSON Schema, channels pair a schema with a
//! topic, and messages carry a channel id, a wall-clock `log_time` and a JSON
//! payload (usually compressed inside chunks).
//!
//! One DeLOG topic is emitted per channel, named from the MCAP topic with `/`
//! replaced by `.` so the browser groups families. Fields are the schema's
//! top-level scalar properties (minus clock/descriptor metadata), fixed-size
//! scalar arrays (`name[0]..name[N-1]`), and unwrapped valued objects
//! (`{"value": …, "unit": …, "exponent": …}`), which also populate field
//! `unit` and `multiplier` (`10^exponent`). Empty-object schemas (e.g. event or
//! heartbeat channels) emit a single `event: Int64` column. Consecutive messages
//! on the same channel with the same `log_time` are coalesced into one row.
//! `log_time` (ns since the Unix epoch) becomes absolute µs, matching the tlog
//! parser.
//!
//! Channels whose schema declares a base64 blob (embedded media) are skipped:
//! they carry no scalar signals.

mod json;

use std::collections::{HashMap, HashSet};
use std::io::{Read, SeekFrom};
use std::sync::Arc;

use arrow::array::{ArrayRef, BooleanBuilder, Float64Builder, Int64Builder, StringBuilder};
use arrow::datatypes::DataType;
use delog_core::diagnostics::Diag;
use delog_core::identity::{SourceId, SourceMetadata, SourceParam};
use delog_core::ingest::{IngestSink, ParseSummary, ParsedBatch};
use delog_core::parse_ctl::ParseCtl;
use delog_core::schema::{FieldSchema, TopicSchema};
use delog_core::time::{TimeRange, TimestampUs};
use mcap::records::Record;
use mcap::sans_io::linear_reader::{LinearReadEvent, LinearReader};

use crate::parser::{LogParser, ParseError, ReadSeek, Sniff};

use self::json::{FieldDtype, FieldKind, FieldSpec, Scalar, WantedTarget, WrappedMeta};

/// The 8-byte MCAP magic that opens and closes every file.
const MAGIC: &[u8; 8] = b"\x89MCAP0\r\n";

/// Rows per emitted batch, matching the other file parsers.
const BATCH_ROWS: usize = 8192;

/// First, then every Nth, occurrence of a repeating problem is diagnosed.
const DIAG_INTERVAL: u64 = 1024;

#[derive(Debug, Default)]
pub struct McapParser;

impl LogParser for McapParser {
    fn name(&self) -> &'static str {
        "mcap"
    }

    fn sniff(&self, head: &[u8]) -> Sniff {
        if head.starts_with(MAGIC) {
            Sniff::new(100, "MCAP magic")
        } else {
            Sniff::no()
        }
    }

    fn parse(
        &self,
        mut src: Box<dyn ReadSeek>,
        sink: &mut dyn IngestSink,
        ctl: &ParseCtl,
    ) -> Result<ParseSummary, ParseError> {
        let len = src.seek(SeekFrom::End(0)).map_err(ParseError::Io)?;
        src.seek(SeekFrom::Start(0)).map_err(ParseError::Io)?;
        let mut magic = [0u8; MAGIC.len()];
        if src.read_exact(&mut magic).is_err() || &magic != MAGIC {
            return Err(ParseError::Setup {
                detail: "not an MCAP file (bad magic)".into(),
            });
        }
        src.seek(SeekFrom::Start(0)).map_err(ParseError::Io)?;

        Decoder::new(sink, ctl, len).run(src.as_mut())
    }
}

struct OwnedSchema {
    encoding: String,
    data: Vec<u8>,
}

struct OwnedChannel {
    topic: String,
    message_encoding: String,
    schema_id: u16,
}

/// How a channel's messages are handled.
enum ChannelPlan {
    /// Scalar signals become one DeLOG topic.
    Numeric(Box<NumericTopic>),
    /// Empty-object event/heartbeat channel: emits one `event: Int64` row per message.
    Event(Box<EventTopic>),
    /// Structurally valid but nothing to emit (unsupported encoding or media).
    Skipped,
}

struct EventTopic {
    schema: Arc<TopicSchema>,
    ts: Int64Builder,
    events: Int64Builder,
    rows: usize,
}

impl EventTopic {
    fn append(&mut self, ts_us: TimestampUs) {
        self.ts.append_value(ts_us);
        self.events.append_value(1);
        self.rows += 1;
    }

    fn take_batch(&mut self, source: SourceId) -> ParsedBatch {
        let timestamps = self.ts.finish();
        let columns: Vec<ArrayRef> = vec![Arc::new(self.events.finish())];
        self.rows = 0;
        ParsedBatch::new(source, Arc::clone(&self.schema), timestamps, columns)
    }
}

/// One channel's column builders and the field set extracted from each payload.
struct NumericTopic {
    topic_name: String,
    specs: Vec<FieldSpec>,
    schema: Option<Arc<TopicSchema>>,
    wanted: HashMap<String, WantedTarget>,
    meta: Vec<WrappedMeta>,
    scratch: Vec<Scalar>,
    pending_ts: Option<TimestampUs>,
    pending_row: Vec<Scalar>,
    cols: Vec<Col>,
    ts: Int64Builder,
    rows: usize,
}

enum RowOutcome {
    Buffered,
    Flushed { ts_us: TimestampUs, drift: bool },
    BadJson,
}

impl NumericTopic {
    fn ensure_schema(&mut self) -> Arc<TopicSchema> {
        if let Some(schema) = &self.schema {
            return Arc::clone(schema);
        }
        let mut field_schemas = Vec::with_capacity(self.specs.len());
        for (spec, meta) in self.specs.iter().zip(&self.meta) {
            let unit = meta.unit.as_deref();
            let multiplier = meta
                .exponent
                .map(|exp| 10_f64.powi(exp.clamp(-300, 300) as i32))
                .filter(|m| m.is_finite() && *m > 0.0)
                .unwrap_or(1.0);
            let field = FieldSchema::new(spec.key.clone(), dtype_of(spec.dtype), unit, multiplier)
                .expect("scalar dtypes and non-empty names are always valid");
            field_schemas.push(field);
        }
        let schema = Arc::new(
            TopicSchema::new(self.topic_name.clone(), field_schemas)
                .expect("sanitized unique topic name and unique field keys are always valid"),
        );
        self.schema = Some(Arc::clone(&schema));
        schema
    }

    fn take_batch(&mut self, source: SourceId) -> ParsedBatch {
        let schema = self.ensure_schema();
        let timestamps = self.ts.finish();
        let columns: Vec<ArrayRef> = self.cols.iter_mut().map(Col::finish).collect();
        self.rows = 0;
        ParsedBatch::new(source, schema, timestamps, columns)
    }

    /// Flush the buffered `pending_row` (if any) into the column builders.
    fn flush_pending(&mut self) -> Option<(TimestampUs, bool)> {
        let ts_us = self.pending_ts.take()?;
        self.ts.append_value(ts_us);
        let mut drift = false;
        for (col, scalar) in self.cols.iter_mut().zip(&mut self.pending_row) {
            if matches!(col.append(scalar), Appended::Drift) {
                drift = true;
            }
            *scalar = Scalar::Missing;
        }
        self.rows += 1;
        Some((ts_us, drift))
    }

    /// Decode one payload and coalesce it with `pending_row` if `ts_us` matches
    /// the previous message on this channel, otherwise flush the previous row.
    fn append(&mut self, ts_us: TimestampUs, data: &[u8]) -> RowOutcome {
        if json::read_fields(data, &self.wanted, &mut self.scratch, &mut self.meta).is_err() {
            return RowOutcome::BadJson;
        }
        if self.pending_ts == Some(ts_us) {
            for (dst, src) in self.pending_row.iter_mut().zip(&mut self.scratch) {
                if !matches!(src, Scalar::Missing) {
                    *dst = std::mem::replace(src, Scalar::Missing);
                }
            }
            return RowOutcome::Buffered;
        }
        let flushed = self.flush_pending();
        self.pending_ts = Some(ts_us);
        std::mem::swap(&mut self.pending_row, &mut self.scratch);
        match flushed {
            Some((flushed_ts, drift)) => RowOutcome::Flushed {
                ts_us: flushed_ts,
                drift,
            },
            None => RowOutcome::Buffered,
        }
    }
}

struct Decoder<'a> {
    sink: &'a mut dyn IngestSink,
    ctl: &'a ParseCtl,
    source: SourceId,
    total_bytes: u64,
    schemas: HashMap<u16, Arc<OwnedSchema>>,
    channels: HashMap<u16, OwnedChannel>,
    plans: HashMap<u16, ChannelPlan>,
    topic_names: HashSet<String>,
    emitted_topics: HashSet<u16>,
    unknown_channels: HashSet<u16>,
    source_params: Vec<SourceParam>,
    seen_params: HashSet<String>,
    row_count: u64,
    time_range: Option<TimeRange>,
    diagnostics: u64,
    stream_errors: u64,
    bad_json: u64,
    drift: u64,
}

impl<'a> Decoder<'a> {
    fn new(sink: &'a mut dyn IngestSink, ctl: &'a ParseCtl, total_bytes: u64) -> Self {
        Self {
            sink,
            ctl,
            source: ctl.source(),
            total_bytes,
            schemas: HashMap::new(),
            channels: HashMap::new(),
            plans: HashMap::new(),
            topic_names: HashSet::new(),
            emitted_topics: HashSet::new(),
            unknown_channels: HashSet::new(),
            source_params: Vec::new(),
            seen_params: HashSet::new(),
            row_count: 0,
            time_range: None,
            diagnostics: 0,
            stream_errors: 0,
            bad_json: 0,
            drift: 0,
        }
    }

    fn run(mut self, src: &mut dyn Read) -> Result<ParseSummary, ParseError> {
        let mut reader = LinearReader::new();
        let mut bytes_read = 0u64;
        let mut index = 0u64;

        while let Some(event) = reader.next_event() {
            if self.ctl.cancelled_at(index) {
                self.finish();
                let summary = self.summary();
                self.sink.close_source(self.source, summary);
                return Err(ParseError::Cancelled);
            }
            match event {
                Ok(LinearReadEvent::ReadRequest(need)) => {
                    let written = src.read(reader.insert(need)).map_err(ParseError::Io)?;
                    bytes_read = bytes_read.saturating_add(written as u64);
                    reader.notify_read(written);
                    if self.total_bytes > 0 {
                        self.ctl.report_fraction(
                            self.sink,
                            (bytes_read as f32 / self.total_bytes as f32).min(1.0),
                        );
                    }
                }
                Ok(LinearReadEvent::Record { opcode, data }) => {
                    match mcap::parse_record(opcode, data) {
                        Ok(record) => self.handle_record(record, &mut index),
                        Err(error) => {
                            self.note_stream_error(&error);
                            break;
                        }
                    }
                }
                Err(error) => {
                    self.note_stream_error(&error);
                    break;
                }
            }
        }

        self.finish();
        let summary = self.summary();
        self.sink.close_source(self.source, summary.clone());
        Ok(summary)
    }

    fn handle_record(&mut self, record: Record<'_>, index: &mut u64) {
        match record {
            Record::Schema { header, data } => {
                self.schemas.insert(
                    header.id,
                    Arc::new(OwnedSchema {
                        encoding: header.encoding,
                        data: data.into_owned(),
                    }),
                );
            }
            Record::Channel(ch) => {
                self.channels.insert(
                    ch.id,
                    OwnedChannel {
                        topic: ch.topic,
                        message_encoding: ch.message_encoding,
                        schema_id: ch.schema_id,
                    },
                );
            }
            Record::Message { header, data } => {
                self.ingest_message(header.channel_id, header.log_time, &data);
                *index += 1;
            }
            Record::Metadata(meta) => {
                for (key, value) in meta.metadata {
                    let full_name = format!("{}.{key}", meta.name);
                    if self.seen_params.insert(full_name.clone()) {
                        self.source_params.push(SourceParam {
                            name: full_name,
                            ty: "string".to_owned(),
                            value,
                            default: None,
                        });
                    }
                }
            }
            _ => {}
        }
    }

    fn ingest_message(&mut self, channel_id: u16, log_time: u64, data: &[u8]) {
        if !self.plans.contains_key(&channel_id) {
            let Some(channel) = self.channels.get(&channel_id) else {
                self.note_unknown_channel(channel_id);
                return;
            };
            let topic = channel.topic.clone();
            let message_encoding = channel.message_encoding.clone();
            let schema = if channel.schema_id == 0 {
                None
            } else {
                self.schemas.get(&channel.schema_id).cloned()
            };
            let plan = self.build_plan(&topic, &message_encoding, schema.as_deref());
            self.plans.insert(channel_id, plan);
        }
        // ns since the Unix epoch -> canonical µs. `u64::MAX / 1000` still fits
        // an i64, so the cast cannot wrap.
        let ts_us = (log_time / 1000) as i64;

        enum Kind {
            Numeric,
            Event,
            Skipped,
        }
        let kind = match self.plans.get(&channel_id) {
            Some(ChannelPlan::Numeric(_)) => Kind::Numeric,
            Some(ChannelPlan::Event(_)) => Kind::Event,
            Some(ChannelPlan::Skipped) | None => Kind::Skipped,
        };
        match kind {
            Kind::Numeric => self.ingest_numeric(channel_id, ts_us, data),
            Kind::Event => self.ingest_event(channel_id, ts_us),
            Kind::Skipped => {}
        }
    }

    fn build_plan(
        &mut self,
        topic: &str,
        message_encoding: &str,
        schema: Option<&OwnedSchema>,
    ) -> ChannelPlan {
        if message_encoding != "json" {
            self.diag(Diag::info(
                "mcap-unsupported-encoding",
                format!("channel `{topic}` uses message encoding `{message_encoding}`; skipped"),
            ));
            return ChannelPlan::Skipped;
        }
        let Some(schema) = schema else {
            self.diag(Diag::warning(
                "mcap-missing-schema",
                format!("channel `{topic}` has no schema; skipped"),
            ));
            return ChannelPlan::Skipped;
        };
        if schema.encoding != "jsonschema" {
            self.diag(Diag::info(
                "mcap-unsupported-schema",
                format!(
                    "channel `{topic}` uses schema encoding `{}`; skipped",
                    schema.encoding
                ),
            ));
            return ChannelPlan::Skipped;
        }

        let plan = match json::plan_schema(&schema.data) {
            Ok(plan) => plan,
            Err(error) => {
                self.diag(Diag::warning(
                    "mcap-bad-schema",
                    format!("channel `{topic}`: {error}; skipped"),
                ));
                return ChannelPlan::Skipped;
            }
        };

        if plan.is_media {
            self.diag(Diag::info(
                "mcap-media-skipped",
                format!("channel `{topic}` carries media (base64); skipped"),
            ));
            return ChannelPlan::Skipped;
        }

        if plan.fields.is_empty() {
            let name = self.unique_name(&sanitize_topic(topic));
            let field = FieldSchema::new("event", DataType::Int64, None::<String>, 1.0)
                .expect("event field schema is valid");
            let topic_schema = Arc::new(
                TopicSchema::new(name, [field]).expect("event topic schema is valid"),
            );
            return ChannelPlan::Event(Box::new(EventTopic {
                schema: topic_schema,
                ts: Int64Builder::new(),
                events: Int64Builder::new(),
                rows: 0,
            }));
        }

        let name = self.unique_name(&sanitize_topic(topic));
        let has_wrapped = plan.fields.iter().any(|f| f.kind == FieldKind::Wrapped);
        let immediate_schema = if !has_wrapped {
            let mut field_schemas = Vec::with_capacity(plan.fields.len());
            for spec in &plan.fields {
                let schema =
                    FieldSchema::new(spec.key.clone(), dtype_of(spec.dtype), None::<String>, 1.0)
                        .expect("scalar dtypes and non-empty names are always valid");
                field_schemas.push(schema);
            }
            match TopicSchema::new(name.clone(), field_schemas) {
                Ok(schema) => Some(Arc::new(schema)),
                Err(error) => {
                    self.diag(Diag::warning(
                        "mcap-bad-topic",
                        format!("channel `{topic}`: {error}; skipped"),
                    ));
                    return ChannelPlan::Skipped;
                }
            }
        } else {
            None
        };

        let wanted = json::build_wanted(&plan.fields);
        let cols = plan
            .fields
            .iter()
            .map(|spec| Col::for_dtype(spec.dtype))
            .collect();
        let len = plan.fields.len();
        ChannelPlan::Numeric(Box::new(NumericTopic {
            topic_name: name,
            specs: plan.fields,
            schema: immediate_schema,
            wanted,
            meta: vec![WrappedMeta::default(); len],
            scratch: vec![Scalar::Missing; len],
            pending_ts: None,
            pending_row: vec![Scalar::Missing; len],
            cols,
            ts: Int64Builder::new(),
            rows: 0,
        }))
    }

    fn ingest_event(&mut self, channel_id: u16, ts_us: TimestampUs) {
        let source = self.source;
        let mut full = None;
        if let Some(ChannelPlan::Event(topic)) = self.plans.get_mut(&channel_id) {
            topic.append(ts_us);
            if topic.rows >= BATCH_ROWS {
                full = Some(topic.take_batch(source));
            }
        }
        self.emitted_topics.insert(channel_id);
        self.row_count += 1;
        self.time_range = Some(match self.time_range {
            Some(range) => range.include(ts_us),
            None => TimeRange::point(ts_us),
        });
        if let Some(batch) = full {
            self.sink.submit(batch);
        }
    }

    fn ingest_numeric(&mut self, channel_id: u16, ts_us: TimestampUs, data: &[u8]) {
        let source = self.source;
        let mut outcome = None;
        let mut full = None;
        if let Some(ChannelPlan::Numeric(topic)) = self.plans.get_mut(&channel_id) {
            let res = topic.append(ts_us, data);
            if matches!(res, RowOutcome::Flushed { .. }) && topic.rows >= BATCH_ROWS {
                full = Some(topic.take_batch(source));
            }
            outcome = Some(res);
        }

        match outcome {
            Some(RowOutcome::BadJson) => self.note_bad_json(),
            Some(RowOutcome::Flushed { ts_us, drift }) => {
                self.record_row(channel_id, ts_us, drift);
            }
            Some(RowOutcome::Buffered) | None => {}
        }
        if let Some(batch) = full {
            self.sink.submit(batch);
        }
    }

    fn record_row(&mut self, channel_id: u16, ts_us: TimestampUs, drift: bool) {
        self.emitted_topics.insert(channel_id);
        self.row_count += 1;
        self.time_range = Some(match self.time_range {
            Some(range) => range.include(ts_us),
            None => TimeRange::point(ts_us),
        });
        if drift {
            self.note_drift();
        }
    }

    fn note_stream_error(&mut self, error: &mcap::McapError) {
        self.stream_errors += 1;
        if self.stream_errors == 1 || self.stream_errors.is_multiple_of(DIAG_INTERVAL) {
            self.diag(Diag::warning(
                "mcap-stream",
                format!("skipped {} bad message(s): {error}", self.stream_errors),
            ));
        }
    }

    fn note_unknown_channel(&mut self, channel_id: u16) {
        if self.unknown_channels.insert(channel_id) {
            self.diag(Diag::warning(
                "mcap-unknown-channel",
                format!("message on unknown channel {channel_id}; skipped"),
            ));
        }
    }

    fn note_bad_json(&mut self) {
        self.bad_json += 1;
        if self.bad_json == 1 || self.bad_json.is_multiple_of(DIAG_INTERVAL) {
            self.diag(Diag::warning(
                "mcap-bad-payload",
                format!(
                    "skipped {} payload(s) that were not JSON objects",
                    self.bad_json
                ),
            ));
        }
    }

    fn note_drift(&mut self) {
        self.drift += 1;
        if self.drift == 1 || self.drift.is_multiple_of(DIAG_INTERVAL) {
            self.diag(Diag::warning(
                "mcap-type-drift",
                format!(
                    "{} field value(s) did not match the channel schema",
                    self.drift
                ),
            ));
        }
    }

    /// Flush pending rows and partial batches.
    fn finish(&mut self) {
        let source = self.source;
        let ids: Vec<u16> = self.plans.keys().copied().collect();
        for id in ids {
            let mut batch = None;
            let mut flushed = None;
            match self.plans.get_mut(&id) {
                Some(ChannelPlan::Numeric(topic)) => {
                    flushed = topic.flush_pending();
                    if topic.rows > 0 {
                        batch = Some(topic.take_batch(source));
                    }
                }
                Some(ChannelPlan::Event(topic)) if topic.rows > 0 => {
                    batch = Some(topic.take_batch(source));
                }
                _ => {}
            }
            if let Some((ts_us, drift)) = flushed {
                self.record_row(id, ts_us, drift);
            }
            if let Some(batch) = batch {
                self.sink.submit(batch);
            }
        }
    }

    fn diag(&mut self, diag: Diag) {
        self.diagnostics += 1;
        self.sink.diagnostic(diag.with_source(self.source));
    }

    fn summary(&self) -> ParseSummary {
        let mut params = self.source_params.clone();
        params.sort_by(|a, b| a.name.cmp(&b.name));
        ParseSummary {
            topic_count: self.emitted_topics.len() as u64,
            row_count: self.row_count,
            time_range: self.time_range,
            diagnostics: self.diagnostics,
            source_meta: SourceMetadata {
                params,
                auto_markers: Vec::new(),
            },
        }
    }

    /// Names are unique per source; a collision (e.g. `A/B` and `A.B` both
    /// sanitizing to `A.B`) gets a `#N` suffix so batches cannot merge.
    fn unique_name(&mut self, base: &str) -> String {
        if self.topic_names.insert(base.to_owned()) {
            return base.to_owned();
        }
        let mut n = 2;
        loop {
            let candidate = format!("{base}#{n}");
            if self.topic_names.insert(candidate.clone()) {
                return candidate;
            }
            n += 1;
        }
    }
}

/// A typed Arrow column builder mirroring the schema field order.
enum Col {
    Int(Int64Builder),
    Float(Float64Builder),
    Bool(BooleanBuilder),
    Str(StringBuilder),
}

enum Appended {
    Value,
    Null,
    /// The payload's JSON type did not match the channel's declared type.
    Drift,
}

impl Col {
    fn for_dtype(dtype: FieldDtype) -> Self {
        match dtype {
            FieldDtype::Int => Self::Int(Int64Builder::new()),
            FieldDtype::Float => Self::Float(Float64Builder::new()),
            FieldDtype::Bool => Self::Bool(BooleanBuilder::new()),
            FieldDtype::Str => Self::Str(StringBuilder::new()),
        }
    }

    /// Append one value, coercing int/float where lossless. A type mismatch
    /// appends a null and reports drift rather than dropping the whole row.
    fn append(&mut self, scalar: &Scalar) -> Appended {
        match self {
            Self::Int(builder) => match scalar {
                Scalar::Int(value) => {
                    builder.append_value(*value);
                    Appended::Value
                }
                Scalar::Float(value)
                    if value.is_finite()
                        && value.fract() == 0.0
                        && *value >= i64::MIN as f64
                        && *value <= i64::MAX as f64 =>
                {
                    builder.append_value(*value as i64);
                    Appended::Value
                }
                Scalar::Missing => {
                    builder.append_null();
                    Appended::Null
                }
                _ => {
                    builder.append_null();
                    Appended::Drift
                }
            },
            Self::Float(builder) => match scalar {
                Scalar::Int(value) => {
                    builder.append_value(*value as f64);
                    Appended::Value
                }
                Scalar::Float(value) => {
                    builder.append_value(*value);
                    Appended::Value
                }
                Scalar::Missing => {
                    builder.append_null();
                    Appended::Null
                }
                _ => {
                    builder.append_null();
                    Appended::Drift
                }
            },
            Self::Bool(builder) => match scalar {
                Scalar::Bool(value) => {
                    builder.append_value(*value);
                    Appended::Value
                }
                Scalar::Missing => {
                    builder.append_null();
                    Appended::Null
                }
                _ => {
                    builder.append_null();
                    Appended::Drift
                }
            },
            Self::Str(builder) => match scalar {
                Scalar::Str(value) => {
                    builder.append_value(value);
                    Appended::Value
                }
                Scalar::Missing => {
                    builder.append_null();
                    Appended::Null
                }
                _ => {
                    builder.append_null();
                    Appended::Drift
                }
            },
        }
    }

    fn finish(&mut self) -> ArrayRef {
        match self {
            Self::Int(builder) => Arc::new(builder.finish()),
            Self::Float(builder) => Arc::new(builder.finish()),
            Self::Bool(builder) => Arc::new(builder.finish()),
            Self::Str(builder) => Arc::new(builder.finish()),
        }
    }
}

fn dtype_of(dtype: FieldDtype) -> DataType {
    match dtype {
        FieldDtype::Int => DataType::Int64,
        FieldDtype::Float => DataType::Float64,
        FieldDtype::Bool => DataType::Boolean,
        FieldDtype::Str => DataType::Utf8,
    }
}

fn sanitize_topic(raw: &str) -> String {
    let trimmed = raw.strip_prefix('/').unwrap_or(raw);
    let replaced = trimmed.replace('/', ".");
    if replaced.is_empty() {
        "mcap".to_owned()
    } else {
        replaced
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::io::Cursor;

    use arrow::array::{Array, Float64Array, Int64Array, StringArray};
    use delog_core::ingest::SourceKind;
    use delog_core::parse_ctl::CancelToken;
    use mcap::records::MessageHeader;

    use super::*;

    #[derive(Default)]
    struct Collect {
        batches: Vec<ParsedBatch>,
        diags: Vec<Diag>,
    }

    impl IngestSink for Collect {
        fn open_source(&mut self, _key: &str, _kind: SourceKind) -> SourceId {
            SourceId(0)
        }
        fn submit(&mut self, batch: ParsedBatch) {
            self.batches.push(batch);
        }
        fn diagnostic(&mut self, diag: Diag) {
            self.diags.push(diag);
        }
        fn progress(&mut self, _source: SourceId, _frac: f32) {}
        fn close_source(&mut self, _source: SourceId, _summary: ParseSummary) {}
    }

    fn build(build: impl FnOnce(&mut mcap::Writer<Cursor<Vec<u8>>>)) -> Vec<u8> {
        let mut writer = mcap::Writer::new(Cursor::new(Vec::new())).expect("writer");
        build(&mut writer);
        writer.finish().expect("finish");
        writer.into_inner().into_inner()
    }

    fn write_message(
        writer: &mut mcap::Writer<Cursor<Vec<u8>>>,
        channel: u16,
        sequence: u32,
        log_time: u64,
        payload: &str,
    ) {
        writer
            .write_to_known_channel(
                &MessageHeader {
                    channel_id: channel,
                    sequence,
                    log_time,
                    publish_time: log_time,
                },
                payload.as_bytes(),
            )
            .expect("write");
    }

    fn parse(bytes: Vec<u8>) -> (ParseSummary, Collect) {
        let mut sink = Collect::default();
        let ctl = ParseCtl::new(CancelToken::new(), SourceId(0), bytes.len() as u64);
        let summary = McapParser
            .parse(Box::new(Cursor::new(bytes)), &mut sink, &ctl)
            .expect("mcap parse");
        (summary, sink)
    }

    fn ns(us: i64) -> u64 {
        (us as u64) * 1000
    }

    #[test]
    fn magic_sniff_is_confident() {
        assert_eq!(McapParser.sniff(MAGIC).score, 100);
        assert_eq!(McapParser.sniff(b"ULog\x01\x12").score, 0);
    }

    #[test]
    fn a_non_mcap_file_is_a_setup_error() {
        let mut sink = Collect::default();
        let ctl = ParseCtl::new(CancelToken::new(), SourceId(0), 4);
        let result = McapParser.parse(Box::new(Cursor::new(b"nope".to_vec())), &mut sink, &ctl);
        assert!(matches!(result, Err(ParseError::Setup { .. })));
    }

    #[test]
    fn valued_object_properties_become_scalar_fields_with_units_and_exponents() {
        let bytes = build(|writer| {
            let schema = br#"{"type":"object","properties":{
                "speed":{"type":"object","properties":{
                    "value":{"type":"number"},
                    "unit":{"type":"string"},
                    "exponent":{"type":"integer"}}},
                "mode":{"type":"object","properties":{
                    "value":{"type":"string"},
                    "unit":{"type":"string"}}}
            }}"#;
            let schema_id = writer
                .add_schema("group", "jsonschema", schema)
                .expect("schema");
            let channel = writer
                .add_channel(schema_id, "/GROUP/one", "json", &BTreeMap::new())
                .expect("channel");
            write_message(
                writer,
                channel,
                0,
                ns(1_000),
                r#"{"speed":{"value":12.5,"unit":"meterPerSecond","exponent":-1},"mode":{"value":"auto","unit":"withoutUnit"}}"#,
            );
            write_message(writer, channel, 1, ns(2_000), r#"{"speed":{"value":3.0}}"#);
        });

        let (summary, sink) = parse(bytes);
        assert_eq!(summary.topic_count, 1);
        assert_eq!(summary.row_count, 2);
        assert!(sink.diags.is_empty(), "{:?}", sink.diags);

        let batch = &sink.batches[0];
        assert_eq!(batch.topic(), "GROUP.one");
        let speed_field = batch.schema.field_by_name("speed").expect("speed field");
        assert_eq!(speed_field.unit.as_deref(), Some("meterPerSecond"));
        assert!((speed_field.multiplier - 0.1).abs() < 1e-12);
        let mode_field = batch.schema.field_by_name("mode").expect("mode field");
        assert_eq!(mode_field.unit, None);
        assert_eq!(mode_field.multiplier, 1.0);

        let column = |name: &str| {
            let index = batch
                .schema
                .field_index(name)
                .expect("field");
            &batch.columns[index]
        };
        let speed = column("speed")
            .as_any()
            .downcast_ref::<Float64Array>()
            .expect("float column");
        assert_eq!(speed.value(0), 12.5);
        assert_eq!(speed.value(1), 3.0);
        let mode = column("mode")
            .as_any()
            .downcast_ref::<StringArray>()
            .expect("string column");
        assert_eq!(mode.value(0), "auto");
        assert!(mode.is_null(1));
    }

    #[test]
    fn same_timestamp_messages_are_coalesced() {
        let bytes = build(|writer| {
            let schema = br#"{"type":"object","properties":{
                "a":{"type":"integer"},
                "b":{"type":"integer"}
            }}"#;
            let schema_id = writer
                .add_schema("pair", "jsonschema", schema)
                .expect("schema");
            let channel = writer
                .add_channel(schema_id, "/PAIR", "json", &BTreeMap::new())
                .expect("channel");
            write_message(writer, channel, 0, ns(1_000), r#"{"a":10}"#);
            write_message(writer, channel, 1, ns(1_000), r#"{"b":20}"#);
            write_message(writer, channel, 2, ns(2_000), r#"{"a":30}"#);
        });

        let (summary, sink) = parse(bytes);
        assert_eq!(summary.row_count, 2);
        let batch = &sink.batches[0];
        let a = batch.columns[batch.schema.field_index("a").unwrap()]
            .as_any()
            .downcast_ref::<Int64Array>()
            .unwrap();
        let b = batch.columns[batch.schema.field_index("b").unwrap()]
            .as_any()
            .downcast_ref::<Int64Array>()
            .unwrap();
        assert_eq!(a.value(0), 10);
        assert_eq!(b.value(0), 20);
        assert_eq!(a.value(1), 30);
        assert!(b.is_null(1));
    }

    #[test]
    fn empty_schema_channels_emit_event_rows_and_metadata_populates_params() {
        let bytes = build(|writer| {
            let mut meta = BTreeMap::new();
            meta.insert("mission".into(), "Flight11".into());
            writer
                .write_metadata(&mcap::records::Metadata {
                    name: "combined".into(),
                    metadata: meta,
                })
                .expect("metadata");
            let schema_id = writer
                .add_schema("hb", "jsonschema", br#"{"type":"object","properties":{}}"#)
                .expect("schema");
            let channel = writer
                .add_channel(schema_id, "/SEC/HEARTBEAT", "json", &BTreeMap::new())
                .expect("channel");
            write_message(writer, channel, 0, ns(1_000), r#"{"_can_id":15}"#);
            write_message(writer, channel, 1, ns(2_000), r#"{"_can_id":15}"#);
        });

        let (summary, sink) = parse(bytes);
        assert_eq!(summary.topic_count, 1);
        assert_eq!(summary.row_count, 2);
        assert!(sink.diags.is_empty(), "{:?}", sink.diags);
        assert_eq!(summary.source_meta.params.len(), 1);
        assert_eq!(summary.source_meta.params[0].name, "combined.mission");
        assert_eq!(summary.source_meta.params[0].value, "Flight11");
        assert_eq!(sink.batches[0].topic(), "SEC.HEARTBEAT");
    }
}
