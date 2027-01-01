//! MCAP container parser.
//!
//! `scan` classifies every channel by message and schema encoding, from the
//! summary section or, when that is missing or damaged, by a linear pass. Each
//! channel is then handed to its decoder while `LinearReader` streams the file,
//! so the whole file is never held in memory.
//!
//! One DeLOG topic is emitted per channel, named from the MCAP topic with `/`
//! replaced by `.` so the browser groups families. Row time is `log_time`
//! (nanoseconds from whatever epoch the recorder used) as canonical µs.
//!
//! JSON channels: JSON Schemas are flattened recursively (`a.b.c`, `a[i]`,
//! `a[i].b`) with `$ref` resolution and no fields dropped by name. Empty-object
//! schemas (e.g. event or heartbeat channels) emit a single `event: Int64`
//! column. Every message emits one row (no coalescing). Channels whose schema
//! declares a base64 blob are skipped.
//!
//! Protobuf channels: decoded from the embedded descriptor set. Repeated
//! messages become child topics and `bytes` become a byte count.
//!
//! ROS 2 and other encodings are reported and skipped. A warning is emitted if
//! a file yields no topics because every channel was skipped.

mod json;
mod protobuf;
mod ros2;
mod scan;

pub use protobuf::schema::{
    ProtoSchemas, SchemaAnswer, SchemaChannel, SchemaLoadError, SchemaProvider, SchemaRequest,
};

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
use mcap::sans_io::linear_reader::LinearReadEvent;

use crate::parser::{LogParser, ParseError, ReadSeek, Sniff};

use self::json::{FieldDtype, Scalar, WantedNode};
use self::protobuf::{MessageTime, ProtobufChannel};
use self::scan::{ChannelEncoding, Scan, ScannedSchema};

/// The 8-byte MCAP magic that opens and closes every file.
const MAGIC: &[u8; 8] = b"\x89MCAP0\r\n";

/// Rows per emitted batch, matching the other file parsers.
const BATCH_ROWS: usize = 8192;

/// First, then every Nth, occurrence of a repeating problem is diagnosed.
const DIAG_INTERVAL: u64 = 1024;

const UNIX_2000_NS: u64 = 946_684_800_000_000_000;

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
        src: Box<dyn ReadSeek>,
        sink: &mut dyn IngestSink,
        ctl: &ParseCtl,
    ) -> Result<ParseSummary, ParseError> {
        parse_file(src, sink, ctl, None)
    }

    fn parse_interactive(
        &self,
        src: Box<dyn ReadSeek>,
        sink: &mut dyn IngestSink,
        ctl: &ParseCtl,
        schemas: &dyn SchemaProvider,
    ) -> Result<ParseSummary, ParseError> {
        parse_file(src, sink, ctl, Some(schemas))
    }
}

fn parse_file(
    mut src: Box<dyn ReadSeek>,
    sink: &mut dyn IngestSink,
    ctl: &ParseCtl,
    schemas: Option<&dyn SchemaProvider>,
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

    Decoder::new(sink, ctl, len).run(src.as_mut(), schemas)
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
    Protobuf(Box<ProtobufChannel>),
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
    schema: Arc<TopicSchema>,
    wanted: WantedNode,
    scratch: Vec<Scalar>,
    cols: Vec<Col>,
    ts: Int64Builder,
    rows: usize,
}

enum AppendOutcome {
    Ok { drift: bool },
    BadJson,
}

impl NumericTopic {
    fn take_batch(&mut self, source: SourceId) -> ParsedBatch {
        let timestamps = self.ts.finish();
        let columns: Vec<ArrayRef> = self.cols.iter_mut().map(Col::finish).collect();
        self.rows = 0;
        ParsedBatch::new(source, Arc::clone(&self.schema), timestamps, columns)
    }

    /// Decode one payload and append one row into the column builders.
    fn append(&mut self, ts_us: TimestampUs, data: &[u8]) -> AppendOutcome {
        if json::read_fields(data, &self.wanted, &mut self.scratch).is_err() {
            return AppendOutcome::BadJson;
        }
        self.ts.append_value(ts_us);
        let mut drift = false;
        for (col, scalar) in self.cols.iter_mut().zip(&self.scratch) {
            if matches!(col.append(scalar), Appended::Drift) {
                drift = true;
            }
        }
        self.rows += 1;
        AppendOutcome::Ok { drift }
    }
}

struct Decoder<'a> {
    sink: &'a mut dyn IngestSink,
    ctl: &'a ParseCtl,
    source: SourceId,
    total_bytes: u64,
    schemas: HashMap<u16, Arc<ScannedSchema>>,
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
    scan: Scan,
    first_log_ns: Option<u64>,
    protobuf_topics: u64,
    answer: Option<SchemaAnswer>,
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
            scan: Scan::default(),
            first_log_ns: None,
            protobuf_topics: 0,
            answer: None,
        }
    }

    fn run(
        mut self,
        src: &mut dyn ReadSeek,
        schemas: Option<&dyn SchemaProvider>,
    ) -> Result<ParseSummary, ParseError> {
        match scan::scan(src, self.total_bytes, self.ctl) {
            Ok(scan) => self.scan = scan,
            Err(ParseError::Cancelled) => return self.cancelled(),
            Err(error) => return Err(error),
        }
        src.seek(SeekFrom::Start(0)).map_err(ParseError::Io)?;
        if !self.scan.is_json_only() {
            self.diag(Diag::info("mcap-channels", self.scan.describe()));
        }
        if let Some(schemas) = schemas {
            self.request_schemas(schemas);
            if self.ctl.is_cancelled() {
                return self.cancelled();
            }
        }

        let mut reader = scan::reader(self.total_bytes);
        let mut bytes_read = 0u64;
        let mut index = 0u64;

        while let Some(event) = reader.next_event() {
            if self.ctl.cancelled_at(index) {
                return self.cancelled();
            }
            match event {
                Ok(LinearReadEvent::ReadRequest(need)) => {
                    scan::fill(&mut reader, src, need, &mut bytes_read, self.total_bytes)
                        .map_err(ParseError::Io)?;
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
        if self.emitted_topics.is_empty()
            && self.protobuf_topics == 0
            && !self.plans.is_empty()
            && self
                .plans
                .values()
                .all(|p| matches!(p, ChannelPlan::Skipped))
        {
            self.diag(Diag::warning(
                "mcap-no-topics",
                format!(
                    "no topics emitted; all {} channel(s) were skipped",
                    self.plans.len()
                ),
            ));
        }
        let summary = self.summary();
        self.sink.close_source(self.source, summary.clone());
        Ok(summary)
    }

    fn request_schemas(&mut self, provider: &dyn SchemaProvider) {
        let channels: Vec<SchemaChannel> = self
            .scan
            .channels
            .iter()
            .filter(|(_, channel)| {
                channel.encoding() == ChannelEncoding::Protobuf && channel.messages != Some(0)
            })
            .filter_map(|(&id, channel)| {
                let schema = channel.schema.as_ref();
                Some(SchemaChannel {
                    id,
                    topic: channel.topic.clone(),
                    schema_name: schema.map_or_else(String::new, |s| s.name.clone()),
                    reason: protobuf::schema::embedded_type(schema).err()?,
                })
            })
            .collect();
        if channels.is_empty() {
            return;
        }
        let request = SchemaRequest {
            file: self.ctl.label().to_owned(),
            channels,
        };
        self.answer = provider.request(request, self.ctl);
    }

    fn cancelled(mut self) -> Result<ParseSummary, ParseError> {
        self.finish();
        let summary = self.summary();
        self.sink.close_source(self.source, summary);
        Err(ParseError::Cancelled)
    }

    fn handle_record(&mut self, record: Record<'_>, index: &mut u64) {
        match record {
            Record::Schema { header, data } => {
                self.schemas.insert(
                    header.id,
                    Arc::new(ScannedSchema {
                        name: header.name,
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
                let time = MessageTime {
                    log_ns: header.log_time,
                    publish_ns: header.publish_time,
                };
                self.ingest_message(header.channel_id, time, &data);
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

    fn ingest_message(&mut self, channel_id: u16, time: MessageTime, data: &[u8]) {
        let log_time = time.log_ns;
        self.first_log_ns = Some(self.first_log_ns.map_or(log_time, |t| t.min(log_time)));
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
            let plan = self.build_plan(channel_id, &topic, &message_encoding, schema.as_deref());
            self.plans.insert(channel_id, plan);
        }
        // ns from the recorder's epoch -> canonical µs. `u64::MAX / 1000` still fits
        // an i64, so the cast cannot wrap.
        let ts_us = (log_time / 1000) as i64;

        enum Kind {
            Numeric,
            Event,
            Protobuf,
            Skipped,
        }
        let kind = match self.plans.get(&channel_id) {
            Some(ChannelPlan::Numeric(_)) => Kind::Numeric,
            Some(ChannelPlan::Event(_)) => Kind::Event,
            Some(ChannelPlan::Protobuf(_)) => Kind::Protobuf,
            Some(ChannelPlan::Skipped) | None => Kind::Skipped,
        };
        match kind {
            Kind::Numeric => self.ingest_numeric(channel_id, ts_us, data),
            Kind::Event => self.ingest_event(channel_id, ts_us),
            Kind::Protobuf => self.ingest_protobuf(channel_id, time, data),
            Kind::Skipped => {}
        }
    }

    fn build_plan(
        &mut self,
        channel_id: u16,
        topic: &str,
        message_encoding: &str,
        schema: Option<&ScannedSchema>,
    ) -> ChannelPlan {
        let schema_encoding = schema.map_or("", |s| s.encoding.as_str());
        match ChannelEncoding::classify(message_encoding, schema_encoding) {
            ChannelEncoding::Protobuf => {
                return self.build_protobuf_plan(channel_id, topic, schema);
            }
            ChannelEncoding::Ros2 => {
                let name = schema.map_or("", |s| s.name.as_str());
                self.diag(ros2::unsupported(topic, name, schema_encoding));
                return ChannelPlan::Skipped;
            }
            ChannelEncoding::Json | ChannelEncoding::Other => {}
        }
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
            let topic_schema =
                Arc::new(TopicSchema::new(name, [field]).expect("event topic schema is valid"));
            return ChannelPlan::Event(Box::new(EventTopic {
                schema: topic_schema,
                ts: Int64Builder::new(),
                events: Int64Builder::new(),
                rows: 0,
            }));
        }

        let name = self.unique_name(&sanitize_topic(topic));
        let mut field_schemas = Vec::with_capacity(plan.fields.len());
        for spec in &plan.fields {
            let schema =
                FieldSchema::new(spec.key.clone(), dtype_of(spec.dtype), None::<String>, 1.0)
                    .expect("scalar dtypes and non-empty names are always valid");
            field_schemas.push(schema);
        }
        let schema = match TopicSchema::new(name, field_schemas) {
            Ok(schema) => Arc::new(schema),
            Err(error) => {
                self.diag(Diag::warning(
                    "mcap-bad-topic",
                    format!("channel `{topic}`: {error}; skipped"),
                ));
                return ChannelPlan::Skipped;
            }
        };

        let cols = plan
            .fields
            .iter()
            .map(|spec| Col::for_dtype(spec.dtype))
            .collect();
        let len = plan.fields.len();
        ChannelPlan::Numeric(Box::new(NumericTopic {
            schema,
            wanted: plan.wanted,
            scratch: vec![Scalar::Missing; len],
            cols,
            ts: Int64Builder::new(),
            rows: 0,
        }))
    }

    fn build_protobuf_plan(
        &mut self,
        channel_id: u16,
        topic: &str,
        schema: Option<&ScannedSchema>,
    ) -> ChannelPlan {
        let chosen = self.answer.as_ref().and_then(|answer| {
            let name = answer.types.get(&channel_id)?;
            answer.schemas.message(name)
        });
        let message = match chosen.map_or_else(|| protobuf::schema::embedded_type(schema), Ok) {
            Ok(message) => message,
            Err(reason) => {
                let name = schema.map_or("", |s| s.name.as_str());
                self.diag(Diag::warning(
                    "mcap-protobuf-schema",
                    format!("channel `{topic}` (type `{name}`): {reason}; skipped"),
                ));
                return ChannelPlan::Skipped;
            }
        };
        let base = self.unique_name(&sanitize_topic(topic));
        let channel = ProtobufChannel::new(topic, &message, |path| {
            if path.is_empty() {
                base.clone()
            } else {
                self.child_name(&format!("{base}.{path}"))
            }
        });
        match channel {
            Ok(channel) => {
                if let Some(diag) = channel.limits() {
                    self.diag(diag);
                }
                ChannelPlan::Protobuf(Box::new(channel))
            }
            Err(error) => {
                self.diag(Diag::warning(
                    "mcap-bad-topic",
                    format!("channel `{topic}`: {error}; skipped"),
                ));
                ChannelPlan::Skipped
            }
        }
    }

    fn ingest_protobuf(&mut self, channel_id: u16, time: MessageTime, data: &[u8]) {
        let source = self.source;
        if let Some(ChannelPlan::Protobuf(channel)) = self.plans.get_mut(&channel_id) {
            let output = channel.append(time, data, source);
            self.submit_output(output);
        }
    }

    fn submit_output(&mut self, output: protobuf::Output) {
        for batch in output.batches {
            self.row_count += batch.rows() as u64;
            if let Some(range) = batch_range(&batch) {
                self.time_range = Some(self.time_range.map_or(range, |r| r.union(range)));
            }
            self.sink.submit(batch);
        }
        for diag in output.diags {
            self.diag(diag);
        }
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
            if matches!(res, AppendOutcome::Ok { .. }) && topic.rows >= BATCH_ROWS {
                full = Some(topic.take_batch(source));
            }
            outcome = Some(res);
        }

        match outcome {
            Some(AppendOutcome::BadJson) => self.note_bad_json(),
            Some(AppendOutcome::Ok { drift }) => {
                self.record_row(channel_id, ts_us, drift);
            }
            None => {}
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

    /// Flush partial batches.
    fn finish(&mut self) {
        let source = self.source;
        let mut ids: Vec<u16> = self.plans.keys().copied().collect();
        ids.sort_unstable();
        for id in ids {
            if matches!(self.plans.get(&id), Some(ChannelPlan::Protobuf(_)))
                && let Some(ChannelPlan::Protobuf(channel)) =
                    self.plans.insert(id, ChannelPlan::Skipped)
            {
                self.protobuf_topics += channel.topics();
                let output = channel.finish(source);
                self.submit_output(output);
                continue;
            }
            let batch = match self.plans.get_mut(&id) {
                Some(ChannelPlan::Numeric(topic)) if topic.rows > 0 => {
                    Some(topic.take_batch(source))
                }
                Some(ChannelPlan::Event(topic)) if topic.rows > 0 => Some(topic.take_batch(source)),
                _ => None,
            };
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
        if !self.scan.is_json_only() {
            let mut add = |name: &str, value: String| {
                params.push(SourceParam {
                    name: name.to_owned(),
                    ty: "string".to_owned(),
                    value,
                    default: None,
                });
            };
            add("mcap.channels", self.scan.describe());
            if let Some(first) = self.first_log_ns {
                add("mcap.time_base", time_base(first));
            }
        }
        params.sort_by(|a, b| a.name.cmp(&b.name));
        ParseSummary {
            topic_count: self.emitted_topics.len() as u64 + self.protobuf_topics,
            row_count: self.row_count,
            time_range: self.time_range,
            diagnostics: self.diagnostics,
            source_meta: SourceMetadata {
                params,
                auto_markers: Vec::new(),
            },
        }
    }

    fn child_name(&mut self, base: &str) -> String {
        let taken = |name: &str| {
            self.scan
                .channels
                .values()
                .any(|channel| sanitize_topic(&channel.topic) == name)
        };
        let mut name = base.to_owned();
        let mut n = 2;
        while taken(&name) || self.topic_names.contains(&name) {
            name = format!("{base}#{n}");
            n += 1;
        }
        self.topic_names.insert(name.clone());
        name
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

fn time_base(first_log_ns: u64) -> String {
    if first_log_ns >= UNIX_2000_NS {
        "Unix time".to_owned()
    } else {
        "not Unix time (for example, time since boot)".to_owned()
    }
}

fn batch_range(batch: &ParsedBatch) -> Option<TimeRange> {
    let times = batch.timestamps.values();
    TimeRange::new(*times.iter().min()?, *times.iter().max()?)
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
    fn nested_objects_arrays_and_refs_flatten_to_plain_fields() {
        let bytes = build(|writer| {
            let schema = br##"{
                "$defs": {
                    "Val": {
                        "type": "object",
                        "properties": {
                            "value": {"type": "number"},
                            "unit": {"type": "string"},
                            "exponent": {"type": "integer"}
                        }
                    }
                },
                "type": "object",
                "properties": {
                    "timestamp": {"type": "integer"},
                    "speed": {"$ref": "#/$defs/Val"},
                    "pts": {
                        "type": "array",
                        "maxItems": 2,
                        "items": {
                            "type": "object",
                            "properties": {
                                "x": {"type": "number"}
                            }
                        }
                    }
                }
            }"##;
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
                r#"{"timestamp":42,"speed":{"value":12.5,"unit":"m/s","exponent":-1},"pts":[{"x":1.0},{"x":2.0}]}"#,
            );
            write_message(writer, channel, 1, ns(2_000), r#"{"speed":{"value":3.0}}"#);
        });

        let (summary, sink) = parse(bytes);
        assert_eq!(summary.topic_count, 1);
        assert_eq!(summary.row_count, 2);
        assert!(sink.diags.is_empty(), "{:?}", sink.diags);

        let batch = &sink.batches[0];
        assert_eq!(batch.topic(), "GROUP.one");
        assert!(batch.schema.field_by_name("timestamp").is_some());
        assert!(batch.schema.field_by_name("speed.value").is_some());
        assert!(batch.schema.field_by_name("speed.unit").is_some());
        assert!(batch.schema.field_by_name("speed.exponent").is_some());
        assert!(batch.schema.field_by_name("pts[0].x").is_some());
        assert!(batch.schema.field_by_name("pts[1].x").is_some());

        let column = |name: &str| {
            let index = batch.schema.field_index(name).expect("field");
            &batch.columns[index]
        };
        let speed = column("speed.value")
            .as_any()
            .downcast_ref::<Float64Array>()
            .expect("float column");
        assert_eq!(speed.value(0), 12.5);
        assert_eq!(speed.value(1), 3.0);
        let unit = column("speed.unit")
            .as_any()
            .downcast_ref::<StringArray>()
            .expect("string column");
        assert_eq!(unit.value(0), "m/s");
        assert!(unit.is_null(1));
        let p0 = column("pts[0].x")
            .as_any()
            .downcast_ref::<Float64Array>()
            .expect("float column");
        assert_eq!(p0.value(0), 1.0);
        assert!(p0.is_null(1));
    }

    #[test]
    fn same_timestamp_messages_emit_one_row_per_message() {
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
        assert_eq!(summary.row_count, 3);
        let batch = &sink.batches[0];
        assert_eq!(batch.timestamps.values(), &[1_000, 1_000, 2_000]);
        let a = batch.columns[batch.schema.field_index("a").unwrap()]
            .as_any()
            .downcast_ref::<Int64Array>()
            .unwrap();
        let b = batch.columns[batch.schema.field_index("b").unwrap()]
            .as_any()
            .downcast_ref::<Int64Array>()
            .unwrap();
        assert_eq!(a.value(0), 10);
        assert!(b.is_null(0));
        assert!(a.is_null(1));
        assert_eq!(b.value(1), 20);
        assert_eq!(a.value(2), 30);
        assert!(b.is_null(2));
    }

    #[test]
    fn warns_when_every_channel_is_skipped() {
        let bytes = build(|writer| {
            let schema_id = writer
                .add_schema("raw", "protobuf", b"syntax = \"proto3\";")
                .expect("schema");
            let channel = writer
                .add_channel(schema_id, "/RAW", "protobuf", &BTreeMap::new())
                .expect("channel");
            write_message(writer, channel, 0, ns(1_000), "abc");
        });

        let (summary, sink) = parse(bytes);
        assert_eq!(summary.topic_count, 0);
        assert_eq!(summary.row_count, 0);
        assert!(
            sink.diags.iter().any(|d| d.code == "mcap-no-topics"
                && matches!(d.severity, delog_core::diagnostics::Severity::Warning)),
            "expected mcap-no-topics warning, got: {:?}",
            sink.diags
        );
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
