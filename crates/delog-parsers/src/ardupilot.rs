//! ArduPilot DataFlash `.BIN` parser.
//!
//! Self-describing: every record is `0xA3 0x95 <msgid> <payload>`. `FMT` records
//! (msgid 128) define each message's name, length and field layout;
//! `FMTU`/`UNIT`/`MULT` attach units and multipliers. Raw values are stored and
//! the unit + multiplier recorded in the [`TopicSchema`].

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{BufReader, Read};
use std::sync::Arc;

use arrow::array::{
    ArrayRef, Float32Builder, Float64Builder, Int8Builder, Int16Builder, Int32Builder,
    Int64Builder, StringBuilder, UInt8Builder, UInt16Builder, UInt32Builder, UInt64Builder,
};
use arrow::datatypes::DataType;
use delog_core::diagnostics::Diag;
use delog_core::identity::{AutoMarker, SourceId, SourceMetadata, SourceParam};
use delog_core::ingest::{IngestSink, ParseSummary, ParsedBatch};
use delog_core::parse_ctl::ParseCtl;
use delog_core::schema::{FieldSchema, TopicSchema};
use delog_core::time::TimeRange;

use crate::parser::{LogParser, ParseError, ReadSeek, Sniff};

mod events;

const HEAD1: u8 = 0xA3;
const HEAD2: u8 = 0x95;
const FMT_MSGID: u8 = 0x80;
/// FMT payload: Type(1) Length(1) Name(4) Format(16) Columns(64).
const FMT_PAYLOAD_LEN: usize = 1 + 1 + 4 + 16 + 64;
const BATCH_ROWS: usize = 8192;

/// Absolute sanity bound on the first decoded timestamp, which anchors the log's
/// time window. `TimeUS` is microseconds since boot; no vehicle stays booted for
/// the ~3.2 years this allows, yet it is far above any real log.
const MAX_PLAUSIBLE_TIME_US: i64 = 100_000_000_000_000;

const START_SKEW_US: i64 = 1_000_000;
const MAX_LOG_SPAN_US: i64 = 24 * 60 * 60 * 1_000_000;
const IMPLAUSIBLE_TIME_DIAG_INTERVAL: u64 = 512;

#[derive(Debug, Default)]
pub struct ArduPilotParser;

impl LogParser for ArduPilotParser {
    fn name(&self) -> &'static str {
        "ardupilot-bin"
    }

    fn sniff(&self, head: &[u8]) -> Sniff {
        match head {
            // Sync pair + FMT msgid + FMT-defining-FMT (type 128) - unmistakable.
            [HEAD1, HEAD2, FMT_MSGID, FMT_MSGID, ..] => Sniff::new(99, "DataFlash FMT header"),
            [HEAD1, HEAD2, ..] => Sniff::new(90, "DataFlash sync pair"),
            _ => Sniff::no(),
        }
    }

    fn parse(
        &self,
        src: Box<dyn ReadSeek>,
        sink: &mut dyn IngestSink,
        ctl: &ParseCtl,
    ) -> Result<ParseSummary, ParseError> {
        Decoder::new(sink, ctl).run(src)
    }
}

#[derive(Debug, Clone, PartialEq)]
struct RawField {
    name: String,
    offset: usize,
    chr: u8,
}

#[derive(Debug, Clone, PartialEq)]
struct MsgFormat {
    name: String,
    payload_len: usize,
    fields: Vec<RawField>,
    /// False when field sizes did not sum to `payload_len`: skippable but not
    /// decodable.
    decodable: bool,
}

impl MsgFormat {
    fn field(&self, name: &str) -> Option<&RawField> {
        self.fields.iter().find(|f| f.name == name)
    }

    fn bounded_field(&self, name: &str, accepts: impl Fn(u8) -> bool) -> Option<(usize, u8)> {
        let f = self.field(name).filter(|f| accepts(f.chr))?;
        let width = type_size(f.chr)?;
        (f.offset + width <= self.payload_len).then_some((f.offset, f.chr))
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Emit {
    offset: usize,
    chr: u8,
}

#[derive(Debug, Clone, Copy)]
struct ParmLayout {
    name: (usize, u8),
    value: (usize, u8),
    default: Option<(usize, u8)>,
}

#[derive(Debug, Clone)]
struct ParmValue {
    ty: &'static str,
    value: String,
    default: Option<String>,
}

#[derive(Debug, Clone, Copy)]
enum MarkerKind {
    Msg {
        text: (usize, u8),
    },
    Event {
        id: (usize, u8),
    },
    Error {
        subsys: (usize, u8),
        ecode: (usize, u8),
    },
}

#[derive(Debug, Clone, Copy)]
struct MarkerLayout {
    time: TimeSource,
    kind: MarkerKind,
}

#[derive(Debug, Clone, Copy)]
enum TimeSource {
    /// `TimeUS`, u64 microseconds.
    Micros(usize),
    /// `TimeMS`, u32 milliseconds (older logs).
    Millis(usize),
}

#[derive(Debug, Clone)]
struct Plan {
    base_name: String,
    time: TimeSource,
    instance: Option<(usize, u8)>,
    emits: Vec<Emit>,
    schema: Arc<TopicSchema>,
}

struct TopicAccum {
    schema: Arc<TopicSchema>,
    ts: Int64Builder,
    cols: Vec<ColBuilder>,
    emits: Vec<Emit>,
    rows: usize,
    pending: Option<(i64, Vec<u8>)>,
    last_committed: Option<i64>,
}

impl TopicAccum {
    fn push(&mut self, time_us: i64, payload: &[u8]) {
        self.ts.append_value(time_us);
        for (col, emit) in self.cols.iter_mut().zip(&self.emits) {
            col.append(emit.chr, payload, emit.offset);
        }
        self.rows += 1;
        self.last_committed = Some(time_us);
    }
}

struct Decoder<'a> {
    sink: &'a mut dyn IngestSink,
    ctl: &'a ParseCtl,
    source: SourceId,
    formats: HashMap<u8, MsgFormat>,
    plans: HashMap<u8, Option<Plan>>,
    units: HashMap<u8, String>,
    mults: HashMap<u8, f64>,
    fmtu: HashMap<u8, (Vec<u8>, Vec<u8>)>,
    topics: HashMap<String, TopicAccum>,
    params: BTreeMap<String, ParmValue>,
    parm_layouts: HashMap<u8, Option<ParmLayout>>,
    markers: Vec<AutoMarker>,
    marker_layouts: HashMap<u8, Option<MarkerLayout>>,
    layout_changed: HashSet<u8>,
    row_count: u64,
    diagnostics: u64,
    implausible_times: u64,
    /// First accepted timestamp; anchors the fixed plausibility window.
    start_us: Option<i64>,
    time_range: Option<TimeRange>,
}

impl<'a> Decoder<'a> {
    fn new(sink: &'a mut dyn IngestSink, ctl: &'a ParseCtl) -> Self {
        let source = ctl.source();
        Self {
            sink,
            ctl,
            source,
            formats: HashMap::new(),
            plans: HashMap::new(),
            units: HashMap::new(),
            mults: HashMap::new(),
            fmtu: HashMap::new(),
            topics: HashMap::new(),
            params: BTreeMap::new(),
            parm_layouts: HashMap::new(),
            markers: Vec::new(),
            marker_layouts: HashMap::new(),
            layout_changed: HashSet::new(),
            row_count: 0,
            diagnostics: 0,
            implausible_times: 0,
            start_us: None,
            time_range: None,
        }
    }

    fn run(mut self, src: Box<dyn ReadSeek>) -> Result<ParseSummary, ParseError> {
        let mut reader = FrameReader::new(Box::new(BufReader::new(src)));
        let mut record_index: u64 = 0;

        loop {
            match reader.next_sync()? {
                SyncResult::Eof => break,
                SyncResult::Skipped(bytes) => {
                    self.diagnostic(
                        Diag::warning(
                            "bin-resync",
                            format!("skipped {bytes} byte(s) of corruption before resync"),
                        )
                        .at_byte(reader.offset()),
                    );
                }
                SyncResult::Found => {}
            }

            let Some(msgid) = reader.read_u8()? else {
                break;
            };
            let record_offset = reader.offset();

            if msgid == FMT_MSGID {
                if !self.read_fmt(&mut reader)? {
                    break;
                }
            } else if !self.read_message(&mut reader, msgid, record_offset)? {
                break;
            }

            record_index += 1;
            if self.ctl.cancelled_at(record_index) {
                self.flush_all();
                self.sink.close_source(self.source, self.summary());
                return Err(ParseError::Cancelled);
            }
            self.ctl.report_progress(self.sink, reader.offset());
        }

        self.flush_all();
        let summary = self.summary();
        self.sink.close_source(self.source, summary.clone());
        Ok(summary)
    }

    fn read_fmt(&mut self, reader: &mut FrameReader) -> Result<bool, ParseError> {
        let Some(payload) = reader.read_payload(FMT_PAYLOAD_LEN)? else {
            return Ok(false);
        };
        let length = payload[1] as usize;
        let name = c_str(&payload[2..6]);
        let format = &payload[6..22];
        let columns = c_str(&payload[22..86]);

        let payload_len = length.saturating_sub(3);
        let labels: Vec<&str> = columns.split(',').filter(|s| !s.is_empty()).collect();

        let mut fields = Vec::new();
        let mut offset = 0usize;
        let mut decodable = true;
        for (i, &chr) in format.iter().take_while(|&&c| c != 0).enumerate() {
            let Some(size) = type_size(chr) else {
                decodable = false;
                break;
            };
            let field_name = labels.get(i).copied().unwrap_or("?").to_owned();
            fields.push(RawField {
                name: field_name,
                offset,
                chr,
            });
            offset += size;
        }
        if offset != payload_len {
            decodable = false;
        }

        // The FMT record's own `Type` field is the msgid it describes.
        let described = payload[0];
        let format = MsgFormat {
            name,
            payload_len,
            fields,
            decodable,
        };
        if self
            .formats
            .get(&described)
            .is_some_and(|known| *known != format)
        {
            self.plans.remove(&described);
            self.parm_layouts.remove(&described);
            self.marker_layouts.remove(&described);
        }
        self.formats.insert(described, format);
        Ok(true)
    }

    fn read_message(
        &mut self,
        reader: &mut FrameReader,
        msgid: u8,
        record_offset: u64,
    ) -> Result<bool, ParseError> {
        let Some(format) = self.formats.get(&msgid) else {
            // Unknown msgid: we cannot know its length, so resync.
            self.diagnostic(
                Diag::warning("bin-unknown-msgid", format!("unknown message id {msgid}"))
                    .at_byte(record_offset),
            );
            return Ok(true);
        };
        let payload_len = format.payload_len;
        let name = format.name.clone();

        let Some(payload) = reader.read_payload(payload_len)? else {
            return Ok(false);
        };

        match name.as_str() {
            "FMTU" => self.decode_fmtu(msgid, &payload),
            "UNIT" => self.read_unit(msgid, &payload),
            "MULT" => self.read_mult(msgid, &payload),
            "PARM" => {
                self.read_parm(msgid, &payload, record_offset);
                self.decode_data(msgid, payload);
            }
            "MSG" | "EV" | "ERR" => {
                self.read_marker(msgid, &payload, record_offset);
                self.decode_data(msgid, payload);
            }
            _ => self.decode_data(msgid, payload),
        }
        Ok(true)
    }

    fn read_unit(&mut self, msgid: u8, payload: &[u8]) {
        let fmt = &self.formats[&msgid];
        if let (Some((id, _)), Some((label, chr))) = (
            fmt.bounded_field("Id", is_byte_chr),
            fmt.bounded_field("Label", |chr| str_len(chr) > 0),
        ) {
            let label = c_str(&payload[label..label + str_len(chr)]);
            self.units.insert(payload[id], label);
        }
    }

    fn read_mult(&mut self, msgid: u8, payload: &[u8]) {
        let fmt = &self.formats[&msgid];
        if let (Some((id, _)), Some((mult, _))) = (
            fmt.bounded_field("Id", is_byte_chr),
            fmt.bounded_field("Mult", |chr| chr == b'd'),
        ) {
            let value = f64::from_le_bytes(read_8(payload, mult));
            self.mults.insert(payload[id], value);
        }
    }

    fn read_parm(&mut self, msgid: u8, payload: &[u8], record_offset: u64) {
        if !self.parm_layouts.contains_key(&msgid) {
            let layout = self.build_parm_layout(msgid, record_offset);
            self.parm_layouts.insert(msgid, layout);
        }
        let Some(layout) = self.parm_layouts.get(&msgid).copied().flatten() else {
            return;
        };

        let (name_offset, name_chr) = layout.name;
        let name = c_str(&payload[name_offset..name_offset + str_len(name_chr)]);
        if name.is_empty() {
            return;
        }

        let (value_offset, value_chr) = layout.value;
        let Some(value) = scalar_to_string(value_chr, payload, value_offset) else {
            return;
        };
        let default = layout
            .default
            .and_then(|(offset, chr)| parm_default_to_string(chr, payload, offset));

        self.params.insert(
            name,
            ParmValue {
                ty: type_name(value_chr),
                value,
                default,
            },
        );
    }

    fn build_parm_layout(&mut self, msgid: u8, record_offset: u64) -> Option<ParmLayout> {
        let resolved = {
            let fmt = &self.formats[&msgid];
            let name = fmt.bounded_field("Name", |chr| str_len(chr) > 0);
            let value = fmt.bounded_field("Value", |chr| scalar_dtype(chr).is_some());
            let default = fmt.bounded_field("Default", |chr| scalar_dtype(chr).is_some());
            name.zip(value).map(|(name, value)| ParmLayout {
                name,
                value,
                default,
            })
        };
        if resolved.is_none() {
            self.diagnostic(
                Diag::warning(
                    "bin-bad-param",
                    "PARM format has no decodable Name and Value fields; \
                     parameters not captured",
                )
                .at_byte(record_offset),
            );
        }
        resolved
    }

    fn read_marker(&mut self, msgid: u8, payload: &[u8], record_offset: u64) {
        if !self.marker_layouts.contains_key(&msgid) {
            let layout = self.build_marker_layout(msgid, record_offset);
            self.marker_layouts.insert(msgid, layout);
        }
        let Some(layout) = self.marker_layouts.get(&msgid).copied().flatten() else {
            return;
        };

        let Some(time_us) = read_time(&layout.time, payload) else {
            return;
        };
        if !self.timestamp_in_window(time_us) {
            return;
        }

        let text = match layout.kind {
            MarkerKind::Msg { text } => {
                let message = c_str(&payload[text.0..text.0 + str_len(text.1)]);
                if message.is_empty() {
                    return;
                }
                message
            }
            MarkerKind::Event { id } => {
                let id = read_instance(id.1, payload, id.0);
                format!("EV: {}", event_label(id))
            }
            MarkerKind::Error { subsys, ecode } => {
                let subsys = read_instance(subsys.1, payload, subsys.0);
                let ecode = read_instance(ecode.1, payload, ecode.0);
                format!("Err: {}-{ecode}", error_subsystem_label(subsys))
            }
        };

        self.markers.push(AutoMarker {
            time_us,
            level: None,
            text,
        });
    }

    fn build_marker_layout(&mut self, msgid: u8, record_offset: u64) -> Option<MarkerLayout> {
        let resolved = {
            let fmt = &self.formats[&msgid];
            let kind = match fmt.name.as_str() {
                "MSG" => fmt
                    .bounded_field("Message", |chr| str_len(chr) > 0)
                    .map(|text| MarkerKind::Msg { text }),
                "EV" => fmt
                    .bounded_field("Id", is_integer_chr)
                    .map(|id| MarkerKind::Event { id }),
                _ => {
                    let subsys = fmt.bounded_field("Subsys", is_integer_chr);
                    let ecode = fmt.bounded_field("ECode", is_integer_chr);
                    subsys
                        .zip(ecode)
                        .map(|(subsys, ecode)| MarkerKind::Error { subsys, ecode })
                }
            };
            time_source(fmt)
                .zip(kind)
                .map(|(time, kind)| MarkerLayout { time, kind })
        };
        if resolved.is_none() {
            let name = self.formats[&msgid].name.clone();
            self.diagnostic(
                Diag::warning(
                    "bin-bad-marker",
                    format!("`{name}` format is not decodable as a logged message; skipped"),
                )
                .at_byte(record_offset),
            );
        }
        resolved
    }

    fn decode_data(&mut self, msgid: u8, payload: Vec<u8>) {
        if !self.plans.contains_key(&msgid) {
            let plan = self.build_plan(msgid);
            self.plans.insert(msgid, plan);
        }
        let Some(plan) = self.plans.get(&msgid).and_then(Option::as_ref).cloned() else {
            return;
        };

        let Some(time_us) = read_time(&plan.time, &payload) else {
            return;
        };
        if !self.timestamp_in_window(time_us) {
            self.note_implausible_time(&plan.base_name, time_us);
            return;
        }
        self.start_us.get_or_insert(time_us);

        let topic_name = match plan.instance {
            Some((off, chr)) => {
                let inst = read_instance(chr, &payload, off);
                format!("{}[{inst}]", plan.base_name)
            }
            None => plan.base_name.clone(),
        };

        if self
            .topics
            .get(&topic_name)
            .is_some_and(|accum| accum.emits != plan.emits)
        {
            if self.layout_changed.insert(msgid) {
                self.diagnostic(Diag::warning(
                    "bin-layout-changed",
                    format!(
                        "`{topic_name}` was redefined with a different layout; its rows are skipped"
                    ),
                ));
            }
            return;
        }

        // Instance topics get a schema renamed `MOT[N]` to hold the one-name
        // invariant (topic name == schema name); the base schema is reused as-is.
        let accum = if let Some(accum) = self.topics.get_mut(&topic_name) {
            accum
        } else {
            let schema = if topic_name == plan.base_name {
                Arc::clone(&plan.schema)
            } else {
                Arc::new(
                    TopicSchema::new(&topic_name, plan.schema.fields().to_vec())
                        .expect("renamed instance schema is valid"),
                )
            };
            let accum = TopicAccum {
                schema,
                ts: Int64Builder::new(),
                cols: plan
                    .emits
                    .iter()
                    .map(|e| ColBuilder::for_chr(e.chr))
                    .collect(),
                emits: plan.emits.clone(),
                rows: 0,
                pending: None,
                last_committed: None,
            };
            self.topics.entry(topic_name).or_insert(accum)
        };

        let mut dropped = None;
        if let Some((prev_us, prev_payload)) = accum.pending.take() {
            let above_baseline = accum.last_committed.is_none_or(|last| prev_us >= last);
            if above_baseline && prev_us <= time_us {
                accum.push(prev_us, &prev_payload);
                self.row_count += 1;
                self.time_range = Some(match self.time_range {
                    Some(r) => r.include(prev_us),
                    None => TimeRange::point(prev_us),
                });
                if accum.rows >= BATCH_ROWS {
                    let batch = accum.take_batch(self.source);
                    self.sink.submit(batch);
                }
            } else {
                dropped = Some(prev_us);
            }
        }
        accum.pending = Some((time_us, payload));

        if let Some(prev_us) = dropped {
            self.note_implausible_time(&plan.base_name, prev_us);
        }
    }

    fn build_plan(&mut self, msgid: u8) -> Option<Plan> {
        let format = self.formats.get(&msgid)?;
        if !format.decodable {
            self.diagnostic(Diag::warning(
                "bin-undecodable-format",
                format!(
                    "message `{}` has an inconsistent format; skipped",
                    format.name
                ),
            ));
            return None;
        }

        let Some(time) = time_source(format) else {
            self.diagnostic(Diag::info(
                "bin-no-timestamp",
                format!(
                    "message `{}` has no TimeUS/TimeMS; not plotted",
                    format.name
                ),
            ));
            return None;
        };

        let instance = format
            .fields
            .iter()
            .find(|f| (f.name == "I" || f.name == "Instance") && is_integer_chr(f.chr))
            .map(|f| (f.offset, f.chr));
        let instance_name = instance.map(|_| ()).and(
            format
                .fields
                .iter()
                .find(|f| f.name == "I" || f.name == "Instance")
                .map(|f| f.name.clone()),
        );

        let mut emits = Vec::new();
        let mut field_schemas = Vec::new();
        for (idx, field) in format.fields.iter().enumerate() {
            if field.name == "TimeUS" || field.name == "TimeMS" {
                continue;
            }
            if instance_name.as_deref() == Some(field.name.as_str()) {
                continue;
            }
            let Some(dtype) = scalar_dtype(field.chr) else {
                continue; // arrays ('a') and unknowns are not emitted
            };
            let (mult, unit) = self.resolve_unit_mult(msgid, idx, field.chr);
            match FieldSchema::new(&field.name, dtype, unit, mult) {
                Ok(fs) => {
                    field_schemas.push(fs);
                    emits.push(Emit {
                        offset: field.offset,
                        chr: field.chr,
                    });
                }
                Err(_) => continue,
            }
        }

        let base_name = format.name.clone();
        let schema = TopicSchema::new(&base_name, field_schemas).ok()?;
        Some(Plan {
            base_name,
            time,
            instance,
            emits,
            schema: Arc::new(schema),
        })
    }

    /// Resolve a field's multiplier and unit. Pre-scaled type chars
    /// (`c/C/e/E/L`) carry their own scale; other fields take the FMTU/MULT
    /// multiplier when one is defined.
    fn resolve_unit_mult(&self, msgid: u8, field_index: usize, chr: u8) -> (f64, Option<String>) {
        let (default_mult, default_unit) = default_mult_unit(chr);

        let fmtu = self.fmtu.get(&msgid);
        let unit = fmtu
            .and_then(|(unit_ids, _)| unit_ids.get(field_index).copied())
            .filter(|&c| c != b'-' && c != 0)
            .and_then(|c| self.units.get(&c).cloned())
            .or_else(|| default_unit.map(str::to_owned))
            .filter(|u| !u.is_empty() && !u.eq_ignore_ascii_case("unknown"));

        let mult = if matches!(chr, b'c' | b'C' | b'e' | b'E' | b'L') {
            default_mult
        } else {
            fmtu.and_then(|(_, mult_ids)| mult_ids.get(field_index).copied())
                .filter(|&c| c != b'-' && c != 0)
                .and_then(|c| self.mults.get(&c).copied())
                .filter(|m| m.is_finite() && *m != 0.0)
                .unwrap_or(default_mult)
        };

        (mult, unit)
    }

    fn flush_all(&mut self) {
        let committed_max = self.time_range.map(|r| r.max_us);
        let names: Vec<String> = self.topics.keys().cloned().collect();
        for name in names {
            if let Some(accum) = self.topics.get_mut(&name)
                && let Some((prev_us, prev_payload)) = accum.pending.take()
                && accum.last_committed.is_none_or(|last| prev_us >= last)
                && committed_max.is_none_or(|max| prev_us <= max.saturating_add(START_SKEW_US))
            {
                accum.push(prev_us, &prev_payload);
                self.row_count += 1;
                self.time_range = Some(match self.time_range {
                    Some(r) => r.include(prev_us),
                    None => TimeRange::point(prev_us),
                });
            }
            if let Some(accum) = self.topics.get_mut(&name)
                && accum.rows > 0
            {
                let batch = accum.take_batch(self.source);
                self.sink.submit(batch);
            }
        }
    }

    fn diagnostic(&mut self, diag: Diag) {
        self.diagnostics += 1;
        self.sink.diagnostic(diag.with_source(self.source));
    }

    /// Whether a decoded timestamp falls in the log's plausible window. The first
    /// row bootstraps the anchor with an absolute bound; later rows must sit
    /// within `[anchor - skew, anchor + span]`. The anchor is fixed, so no single
    /// bogus value can drag the window and starve later real rows.
    fn timestamp_in_window(&self, time_us: i64) -> bool {
        match self.start_us {
            None => (0..=MAX_PLAUSIBLE_TIME_US).contains(&time_us),
            Some(start) => {
                time_us.saturating_add(START_SKEW_US) >= start
                    && time_us <= start.saturating_add(MAX_LOG_SPAN_US)
            }
        }
    }

    /// Count a dropped-timestamp row, emitting a throttled diagnostic so a badly
    /// corrupted file reports without flooding the log dock.
    fn note_implausible_time(&mut self, base_name: &str, time_us: i64) {
        self.implausible_times += 1;
        if self.implausible_times % IMPLAUSIBLE_TIME_DIAG_INTERVAL == 1 {
            self.diagnostic(Diag::warning(
                "bin-implausible-time",
                format!(
                    "dropped `{base_name}` record with implausible timestamp \
                     {time_us} (likely corruption after a resync)"
                ),
            ));
        }
    }

    fn summary(&self) -> ParseSummary {
        ParseSummary {
            topic_count: self.topics.len() as u64,
            row_count: self.row_count,
            time_range: self.time_range,
            diagnostics: self.diagnostics,
            source_meta: SourceMetadata {
                params: self
                    .params
                    .iter()
                    .map(|(name, parm)| SourceParam {
                        name: name.clone(),
                        ty: parm.ty.to_owned(),
                        value: parm.value.clone(),
                        default: parm.default.clone(),
                    })
                    .collect(),
                auto_markers: {
                    let mut markers = self.markers.clone();
                    markers.sort_by_key(|marker| marker.time_us);
                    markers
                },
                images: Vec::new(),
            },
        }
    }
}

impl TopicAccum {
    fn take_batch(&mut self, source: SourceId) -> ParsedBatch {
        let timestamps = self.ts.finish();
        let columns: Vec<ArrayRef> = self.cols.iter_mut().map(ColBuilder::finish).collect();
        self.rows = 0;
        ParsedBatch::new(source, Arc::clone(&self.schema), timestamps, columns)
    }
}

impl Decoder<'_> {
    fn decode_fmtu(&mut self, msgid: u8, payload: &[u8]) {
        let fmt = &self.formats[&msgid];
        let ids = |chr: u8| str_len(chr) > 0;
        let (Some((target, _)), Some((units, units_chr)), Some((mults, mults_chr))) = (
            fmt.bounded_field("FmtType", is_byte_chr),
            fmt.bounded_field("UnitIds", ids),
            fmt.bounded_field("MultIds", ids),
        ) else {
            return;
        };
        let target_id = payload[target];
        let unit_ids = trimmed_bytes(&payload[units..units + str_len(units_chr)]);
        let mult_ids = trimmed_bytes(&payload[mults..mults + str_len(mults_chr)]);
        self.fmtu.insert(target_id, (unit_ids, mult_ids));
    }
}

enum ColBuilder {
    I8(Int8Builder),
    I16(Int16Builder),
    I32(Int32Builder),
    I64(Int64Builder),
    U8(UInt8Builder),
    U16(UInt16Builder),
    U32(UInt32Builder),
    U64(UInt64Builder),
    F32(Float32Builder),
    F64(Float64Builder),
    Str(StringBuilder),
}

impl ColBuilder {
    fn for_chr(chr: u8) -> Self {
        match chr {
            b'b' => Self::I8(Int8Builder::new()),
            b'h' | b'c' => Self::I16(Int16Builder::new()),
            b'i' | b'e' | b'L' => Self::I32(Int32Builder::new()),
            b'q' => Self::I64(Int64Builder::new()),
            b'B' | b'M' => Self::U8(UInt8Builder::new()),
            b'H' | b'C' => Self::U16(UInt16Builder::new()),
            b'I' | b'E' => Self::U32(UInt32Builder::new()),
            b'Q' => Self::U64(UInt64Builder::new()),
            b'f' => Self::F32(Float32Builder::new()),
            b'd' => Self::F64(Float64Builder::new()),
            b'n' | b'N' | b'Z' => Self::Str(StringBuilder::new()),
            other => unreachable!("for_chr on unsupported char {other}"),
        }
    }

    fn append(&mut self, chr: u8, p: &[u8], off: usize) {
        match self {
            Self::I8(b) => b.append_value(p[off] as i8),
            Self::I16(b) => b.append_value(i16::from_le_bytes(read_2(p, off))),
            Self::I32(b) => b.append_value(i32::from_le_bytes(read_4(p, off))),
            Self::I64(b) => b.append_value(i64::from_le_bytes(read_8(p, off))),
            Self::U8(b) => b.append_value(p[off]),
            Self::U16(b) => b.append_value(u16::from_le_bytes(read_2(p, off))),
            Self::U32(b) => b.append_value(u32::from_le_bytes(read_4(p, off))),
            Self::U64(b) => b.append_value(u64::from_le_bytes(read_8(p, off))),
            Self::F32(b) => b.append_value(f32::from_le_bytes(read_4(p, off))),
            Self::F64(b) => b.append_value(f64::from_le_bytes(read_8(p, off))),
            Self::Str(b) => {
                let len = str_len(chr);
                b.append_value(c_str(&p[off..off + len]));
            }
        }
    }

    fn finish(&mut self) -> ArrayRef {
        match self {
            Self::I8(b) => Arc::new(b.finish()),
            Self::I16(b) => Arc::new(b.finish()),
            Self::I32(b) => Arc::new(b.finish()),
            Self::I64(b) => Arc::new(b.finish()),
            Self::U8(b) => Arc::new(b.finish()),
            Self::U16(b) => Arc::new(b.finish()),
            Self::U32(b) => Arc::new(b.finish()),
            Self::U64(b) => Arc::new(b.finish()),
            Self::F32(b) => Arc::new(b.finish()),
            Self::F64(b) => Arc::new(b.finish()),
            Self::Str(b) => Arc::new(b.finish()),
        }
    }
}

struct FrameReader {
    inner: Box<dyn Read>,
    offset: u64,
    pending: Option<u8>,
}

enum SyncResult {
    Found,
    Skipped(u64),
    Eof,
}

impl FrameReader {
    fn new(inner: Box<dyn Read>) -> Self {
        Self {
            inner,
            offset: 0,
            pending: None,
        }
    }

    fn offset(&self) -> u64 {
        self.offset
    }

    fn read_u8(&mut self) -> Result<Option<u8>, ParseError> {
        if let Some(b) = self.pending.take() {
            self.offset += 1;
            return Ok(Some(b));
        }
        let mut buf = [0u8; 1];
        match self.inner.read(&mut buf) {
            Ok(0) => Ok(None),
            Ok(_) => {
                self.offset += 1;
                Ok(Some(buf[0]))
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => self.read_u8(),
            Err(e) => Err(ParseError::Io(e)),
        }
    }

    fn next_sync(&mut self) -> Result<SyncResult, ParseError> {
        let mut skipped = 0u64;
        loop {
            let Some(b) = self.read_u8()? else {
                return Ok(if skipped == 0 {
                    SyncResult::Eof
                } else {
                    SyncResult::Skipped(skipped)
                });
            };
            if b != HEAD1 {
                skipped += 1;
                continue;
            }
            match self.read_u8()? {
                Some(HEAD2) => {
                    return Ok(if skipped == 0 {
                        SyncResult::Found
                    } else {
                        SyncResult::Skipped(skipped)
                    });
                }
                Some(other) => {
                    // The first byte was a false HEAD1; reconsider `other`.
                    skipped += 1;
                    self.pending = Some(other);
                    self.offset -= 1;
                }
                None => {
                    return Ok(SyncResult::Skipped(skipped + 1));
                }
            }
        }
    }

    /// Read exactly `len` payload bytes, or `None` on a truncated tail.
    fn read_payload(&mut self, len: usize) -> Result<Option<Vec<u8>>, ParseError> {
        let mut buf = vec![0u8; len];
        let mut filled = 0;
        if let Some(b) = self.pending.take() {
            buf[0] = b;
            filled = 1;
            self.offset += 1;
        }
        while filled < len {
            match self.inner.read(&mut buf[filled..]) {
                Ok(0) => return Ok(None),
                Ok(n) => {
                    filled += n;
                    self.offset += n as u64;
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(ParseError::Io(e)),
            }
        }
        Ok(Some(buf))
    }
}

fn event_label(id: i64) -> String {
    u8::try_from(id)
        .ok()
        .and_then(events::event_name)
        .map(str::to_owned)
        .unwrap_or_else(|| id.to_string())
}

fn error_subsystem_label(id: i64) -> String {
    u8::try_from(id)
        .ok()
        .and_then(events::error_subsystem_name)
        .map(str::to_owned)
        .unwrap_or_else(|| id.to_string())
}

fn time_source(format: &MsgFormat) -> Option<TimeSource> {
    if let Some(f) = format.field("TimeUS") {
        Some(TimeSource::Micros(f.offset))
    } else {
        format.field("TimeMS").map(|f| TimeSource::Millis(f.offset))
    }
}

fn read_time(time: &TimeSource, payload: &[u8]) -> Option<i64> {
    match *time {
        TimeSource::Micros(off) => {
            (off + 8 <= payload.len()).then(|| u64::from_le_bytes(read_8(payload, off)) as i64)
        }
        TimeSource::Millis(off) => (off + 4 <= payload.len())
            .then(|| u32::from_le_bytes(read_4(payload, off)) as i64 * 1000),
    }
}

fn read_instance(chr: u8, payload: &[u8], off: usize) -> i64 {
    match chr {
        b'b' => payload[off] as i8 as i64,
        b'B' | b'M' => payload[off] as i64,
        b'h' => i16::from_le_bytes(read_2(payload, off)) as i64,
        b'H' => u16::from_le_bytes(read_2(payload, off)) as i64,
        b'i' => i32::from_le_bytes(read_4(payload, off)) as i64,
        b'I' => u32::from_le_bytes(read_4(payload, off)) as i64,
        b'q' => i64::from_le_bytes(read_8(payload, off)),
        b'Q' => u64::from_le_bytes(read_8(payload, off)) as i64,
        _ => 0,
    }
}

/// Byte width of a DataFlash format character, or `None` if unknown.
fn type_size(chr: u8) -> Option<usize> {
    Some(match chr {
        b'b' | b'B' | b'M' => 1,
        b'h' | b'H' | b'c' | b'C' => 2,
        b'i' | b'I' | b'f' | b'e' | b'E' | b'L' | b'n' => 4,
        b'd' | b'q' | b'Q' => 8,
        b'N' => 16,
        b'Z' => 64,
        b'a' => 64, // int16[32] array - consumed but not emitted
        _ => return None,
    })
}

/// Arrow dtype for an emitted scalar/text field, or `None` for arrays/unknowns.
fn scalar_dtype(chr: u8) -> Option<DataType> {
    Some(match chr {
        b'b' => DataType::Int8,
        b'B' | b'M' => DataType::UInt8,
        b'h' | b'c' => DataType::Int16,
        b'H' | b'C' => DataType::UInt16,
        b'i' | b'e' | b'L' => DataType::Int32,
        b'I' | b'E' => DataType::UInt32,
        b'q' => DataType::Int64,
        b'Q' => DataType::UInt64,
        b'f' => DataType::Float32,
        b'd' => DataType::Float64,
        b'n' | b'N' | b'Z' => DataType::Utf8,
        _ => return None, // 'a' arrays, unknowns
    })
}

fn scalar_to_string(chr: u8, p: &[u8], off: usize) -> Option<String> {
    Some(match chr {
        b'b' => (p[off] as i8).to_string(),
        b'B' | b'M' => p[off].to_string(),
        b'h' | b'c' => i16::from_le_bytes(read_2(p, off)).to_string(),
        b'H' | b'C' => u16::from_le_bytes(read_2(p, off)).to_string(),
        b'i' | b'e' | b'L' => i32::from_le_bytes(read_4(p, off)).to_string(),
        b'I' | b'E' => u32::from_le_bytes(read_4(p, off)).to_string(),
        b'q' => i64::from_le_bytes(read_8(p, off)).to_string(),
        b'Q' => u64::from_le_bytes(read_8(p, off)).to_string(),
        b'f' => f32::from_le_bytes(read_4(p, off)).to_string(),
        b'd' => f64::from_le_bytes(read_8(p, off)).to_string(),
        b'n' | b'N' | b'Z' => c_str(&p[off..off + str_len(chr)]),
        _ => return None,
    })
}

fn parm_default_to_string(chr: u8, p: &[u8], off: usize) -> Option<String> {
    match chr {
        b'f' => {
            let value = f32::from_le_bytes(read_4(p, off));
            value.is_finite().then(|| value.to_string())
        }
        b'd' => {
            let value = f64::from_le_bytes(read_8(p, off));
            value.is_finite().then(|| value.to_string())
        }
        other => scalar_to_string(other, p, off),
    }
}

fn type_name(chr: u8) -> &'static str {
    match chr {
        b'b' => "int8_t",
        b'B' | b'M' => "uint8_t",
        b'h' | b'c' => "int16_t",
        b'H' | b'C' => "uint16_t",
        b'i' | b'e' | b'L' => "int32_t",
        b'I' | b'E' => "uint32_t",
        b'q' => "int64_t",
        b'Q' => "uint64_t",
        b'f' => "float",
        b'd' => "double",
        b'n' | b'N' | b'Z' => "char",
        _ => "unknown",
    }
}

fn default_mult_unit(chr: u8) -> (f64, Option<&'static str>) {
    match chr {
        b'c' | b'C' | b'e' | b'E' => (0.01, None),
        b'L' => (1e-7, Some("deg")),
        _ => (1.0, None),
    }
}

fn is_byte_chr(chr: u8) -> bool {
    matches!(chr, b'b' | b'B' | b'M')
}

fn is_integer_chr(chr: u8) -> bool {
    matches!(
        chr,
        b'b' | b'B' | b'M' | b'h' | b'H' | b'i' | b'I' | b'q' | b'Q'
    )
}

fn str_len(chr: u8) -> usize {
    match chr {
        b'n' => 4,
        b'N' => 16,
        b'Z' => 64,
        _ => 0,
    }
}

/// Decode a NUL-padded ASCII field into a trimmed lossy string.
fn c_str(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

/// NUL-trimmed byte ids (FMTU unit/mult id strings).
fn trimmed_bytes(bytes: &[u8]) -> Vec<u8> {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    bytes[..end].to_vec()
}

fn read_2(p: &[u8], off: usize) -> [u8; 2] {
    [p[off], p[off + 1]]
}
fn read_4(p: &[u8], off: usize) -> [u8; 4] {
    [p[off], p[off + 1], p[off + 2], p[off + 3]]
}
fn read_8(p: &[u8], off: usize) -> [u8; 8] {
    [
        p[off],
        p[off + 1],
        p[off + 2],
        p[off + 3],
        p[off + 4],
        p[off + 5],
        p[off + 6],
        p[off + 7],
    ]
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use arrow::array::{Float32Array, Int16Array, StringArray};
    use delog_core::ingest::SourceKind;
    use delog_core::parse_ctl::CancelToken;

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

    fn push_fmt(buf: &mut Vec<u8>, type_id: u8, name: &str, format: &str, columns: &str) {
        let payload_len: usize = format.bytes().map(|c| type_size(c).unwrap()).sum();
        buf.extend([HEAD1, HEAD2, FMT_MSGID, type_id, (payload_len + 3) as u8]);
        push_padded(buf, name.as_bytes(), 4);
        push_padded(buf, format.as_bytes(), 16);
        push_padded(buf, columns.as_bytes(), 64);
    }

    fn push_padded(buf: &mut Vec<u8>, bytes: &[u8], width: usize) {
        buf.extend(bytes);
        buf.extend(std::iter::repeat_n(0u8, width - bytes.len()));
    }

    fn push_rec(buf: &mut Vec<u8>, msgid: u8, payload: &[u8]) {
        buf.extend([HEAD1, HEAD2, msgid]);
        buf.extend(payload);
    }

    fn parse(buf: Vec<u8>) -> (ParseSummary, Collect) {
        let mut sink = Collect::default();
        let ctl = ParseCtl::new(CancelToken::new(), SourceId(0), buf.len() as u64);
        let summary = ArduPilotParser
            .parse(Box::new(Cursor::new(buf)), &mut sink, &ctl)
            .unwrap();
        (summary, sink)
    }

    fn batch<'a>(sink: &'a Collect, topic: &str) -> &'a ParsedBatch {
        sink.batches
            .iter()
            .find(|b| b.topic() == topic)
            .unwrap_or_else(|| panic!("no batch for topic {topic}"))
    }

    fn golden_log() -> Vec<u8> {
        let mut buf = Vec::new();
        // TEST: TimeUS(Q), A(f float), B(c int16 ×0.01).
        push_fmt(&mut buf, 200, "TEST", "Qfc", "TimeUS,A,B");
        // MOT: TimeUS(Q), I(B instance), Thr(f).
        push_fmt(&mut buf, 201, "MOT", "QBf", "TimeUS,I,Thr");

        let mut test_rec = |t: u64, a: f32, b: i16| {
            let mut p = Vec::new();
            p.extend(t.to_le_bytes());
            p.extend(a.to_le_bytes());
            p.extend(b.to_le_bytes());
            push_rec(&mut buf, 200, &p);
        };
        test_rec(1_000, 1.5, 250);
        test_rec(2_000, 2.5, 300);

        let mut mot_rec = |t: u64, inst: u8, thr: f32| {
            let mut p = Vec::new();
            p.extend(t.to_le_bytes());
            p.push(inst);
            p.extend(thr.to_le_bytes());
            push_rec(&mut buf, 201, &p);
        };
        mot_rec(1_000, 0, 10.0);
        mot_rec(1_000, 1, 20.0);
        mot_rec(2_000, 0, 11.0);
        buf
    }

    #[test]
    fn golden_topics_rows_and_values() {
        let (summary, sink) = parse(golden_log());

        // TEST(2) + MOT[0](2) + MOT[1](1).
        assert_eq!(summary.topic_count, 3);
        assert_eq!(summary.row_count, 5);
        assert_eq!(summary.diagnostics, 0);

        let test = batch(&sink, "TEST");
        assert_eq!(test.timestamps.values(), &[1_000, 2_000]);
        // Field A (f32) stored verbatim; field B (c) kept raw with ×0.01 schema.
        let a = test.columns[0]
            .as_any()
            .downcast_ref::<Float32Array>()
            .unwrap();
        assert_eq!(a.values(), &[1.5, 2.5]);
        let b = test.columns[1]
            .as_any()
            .downcast_ref::<Int16Array>()
            .unwrap();
        assert_eq!(b.values(), &[250, 300]);
        assert_eq!(test.schema.field_by_name("B").unwrap().multiplier, 0.01);
        assert!(test.schema.field_by_name("TimeUS").is_none());

        let mot0 = batch(&sink, "MOT[0]");
        assert_eq!(mot0.timestamps.values(), &[1_000, 2_000]);
        assert!(mot0.schema.field_by_name("I").is_none());
        let mot1 = batch(&sink, "MOT[1]");
        assert_eq!(mot1.timestamps.values(), &[1_000]);
    }

    #[test]
    fn sniff_scores_the_dataflash_header() {
        assert_eq!(
            ArduPilotParser
                .sniff(&[HEAD1, HEAD2, FMT_MSGID, FMT_MSGID])
                .score,
            99
        );
        assert_eq!(ArduPilotParser.sniff(&[HEAD1, HEAD2, 200]).score, 90);
        assert_eq!(ArduPilotParser.sniff(b"not a log").score, 0);
    }

    #[test]
    fn garbage_between_records_resyncs_with_a_diagnostic() {
        // Junk with no sync pair, spliced between the FMT and a valid record.
        let mut corrupt = Vec::new();
        push_fmt(&mut corrupt, 200, "TEST", "Qfc", "TimeUS,A,B");
        corrupt.extend([0xDE, 0xAD, 0xBE, 0xEF, 0x00]);
        let mut p = Vec::new();
        p.extend(3_000u64.to_le_bytes());
        p.extend(7.0f32.to_le_bytes());
        p.extend(700i16.to_le_bytes());
        push_rec(&mut corrupt, 200, &p);

        let (summary, sink) = parse(corrupt);
        assert!(sink.diags.iter().any(|d| d.code == "bin-resync"));
        let test = batch(&sink, "TEST");
        assert_eq!(test.timestamps.values(), &[3_000]);
        assert!(summary.diagnostics >= 1);
    }

    fn push_parm(buf: &mut Vec<u8>, time_us: u64, name: &str, value: f32) {
        let mut p = Vec::new();
        p.extend(time_us.to_le_bytes());
        push_padded(&mut p, name.as_bytes(), 16);
        p.extend(value.to_le_bytes());
        push_rec(buf, 202, &p);
    }

    fn push_parm_default(buf: &mut Vec<u8>, time_us: u64, name: &str, value: f32, default: f32) {
        let mut p = Vec::new();
        p.extend(time_us.to_le_bytes());
        push_padded(&mut p, name.as_bytes(), 16);
        p.extend(value.to_le_bytes());
        p.extend(default.to_le_bytes());
        push_rec(buf, 202, &p);
    }

    #[test]
    fn captures_parm_records_sorted_by_name() {
        let mut buf = Vec::new();
        push_fmt(&mut buf, 202, "PARM", "QNf", "TimeUS,Name,Value");
        push_parm(&mut buf, 1_000, "RATE_RLL_P", 0.135);
        push_parm(&mut buf, 1_000, "ATC_ANG_PIT_P", 4.5);
        push_parm(&mut buf, 1_000, "INS_GYRO_FILTER", 20.0);

        let (summary, _) = parse(buf);
        let params = &summary.source_meta.params;
        assert_eq!(
            params.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
            ["ATC_ANG_PIT_P", "INS_GYRO_FILTER", "RATE_RLL_P"]
        );
        assert_eq!(params[0].ty, "float");
        assert_eq!(params[0].value, "4.5");
        assert_eq!(params[0].default, None);
        assert_eq!(params[2].value, "0.135");
    }

    #[test]
    fn a_parameter_logged_twice_keeps_its_last_value() {
        let mut buf = Vec::new();
        push_fmt(&mut buf, 202, "PARM", "QNf", "TimeUS,Name,Value");
        push_parm(&mut buf, 1_000, "RATE_RLL_P", 0.135);
        push_parm(&mut buf, 9_000, "RATE_RLL_P", 0.2);

        let (summary, _) = parse(buf);
        assert_eq!(summary.source_meta.params.len(), 1);
        assert_eq!(summary.source_meta.params[0].value, "0.2");
    }

    #[test]
    fn captures_the_default_field_when_the_format_declares_it() {
        let mut buf = Vec::new();
        push_fmt(&mut buf, 202, "PARM", "QNff", "TimeUS,Name,Value,Default");
        push_parm_default(&mut buf, 1_000, "RATE_RLL_P", 0.2, 0.135);
        push_parm_default(&mut buf, 1_000, "ATC_RAT_PIT_D", 0.003, f32::NAN);

        let (summary, _) = parse(buf);
        let params = &summary.source_meta.params;
        assert_eq!(params[0].name, "ATC_RAT_PIT_D");
        assert_eq!(params[0].default, None);
        assert_eq!(params[1].name, "RATE_RLL_P");
        assert_eq!(params[1].default.as_deref(), Some("0.135"));
    }

    #[test]
    fn parm_is_still_emitted_as_a_topic() {
        let mut buf = Vec::new();
        push_fmt(&mut buf, 202, "PARM", "QNf", "TimeUS,Name,Value");
        push_parm(&mut buf, 1_000, "RATE_RLL_P", 0.135);
        push_parm(&mut buf, 9_000, "RATE_RLL_P", 0.2);

        let (_, sink) = parse(buf);
        let parm = batch(&sink, "PARM");
        assert_eq!(parm.timestamps.values(), &[1_000, 9_000]);
        let names = parm.columns[0]
            .as_any()
            .downcast_ref::<StringArray>()
            .unwrap();
        assert_eq!(names.value(0), "RATE_RLL_P");
        let values = parm.columns[1]
            .as_any()
            .downcast_ref::<Float32Array>()
            .unwrap();
        assert_eq!(values.values(), &[0.135, 0.2]);
    }

    fn push_msg(buf: &mut Vec<u8>, time_us: u64, text: &str) {
        let mut p = Vec::new();
        p.extend(time_us.to_le_bytes());
        push_padded(&mut p, text.as_bytes(), 64);
        push_rec(buf, 203, &p);
    }

    fn push_ev(buf: &mut Vec<u8>, time_us: u64, id: u8) {
        let mut p = Vec::new();
        p.extend(time_us.to_le_bytes());
        p.push(id);
        push_rec(buf, 204, &p);
    }

    fn push_err(buf: &mut Vec<u8>, time_us: u64, subsys: u8, ecode: u8) {
        let mut p = Vec::new();
        p.extend(time_us.to_le_bytes());
        p.push(subsys);
        p.push(ecode);
        push_rec(buf, 205, &p);
    }

    fn marker_fmts(buf: &mut Vec<u8>) {
        push_fmt(buf, 203, "MSG", "QZ", "TimeUS,Message");
        push_fmt(buf, 204, "EV", "QB", "TimeUS,Id");
        push_fmt(buf, 205, "ERR", "QBB", "TimeUS,Subsys,ECode");
    }

    #[test]
    fn captures_msg_ev_and_err_as_logged_messages() {
        let mut buf = Vec::new();
        marker_fmts(&mut buf);
        push_msg(&mut buf, 1_000, "ArduPlane V4.5.7 (0358a9c2)");
        push_ev(&mut buf, 2_000, 10);
        push_err(&mut buf, 3_000, 6, 1);

        let (summary, _) = parse(buf);
        let markers = &summary.source_meta.auto_markers;
        assert_eq!(markers.len(), 3);
        assert_eq!(markers[0].text, "ArduPlane V4.5.7 (0358a9c2)");
        assert_eq!(markers[1].text, "EV: ARMED");
        assert_eq!(markers[2].text, "Err: FAILSAFE_BATT-1");
        assert!(
            markers.iter().all(|m| m.level.is_none()),
            "dataflash carries no severity field, so no level may be invented"
        );
    }

    #[test]
    fn unknown_event_and_subsystem_ids_fall_back_to_their_number() {
        let mut buf = Vec::new();
        marker_fmts(&mut buf);
        push_ev(&mut buf, 1_000, 200);
        push_err(&mut buf, 2_000, 250, 9);

        let (summary, _) = parse(buf);
        let markers = &summary.source_meta.auto_markers;
        assert_eq!(markers[0].text, "EV: 200");
        assert_eq!(markers[1].text, "Err: 250-9");
    }

    #[test]
    fn logged_messages_are_merged_in_time_order() {
        let mut buf = Vec::new();
        marker_fmts(&mut buf);
        push_msg(&mut buf, 5_000, "late text");
        push_ev(&mut buf, 1_000, 11);
        push_err(&mut buf, 3_000, 2, 0);
        push_msg(&mut buf, 2_000, "early text");

        let (summary, _) = parse(buf);
        let markers = &summary.source_meta.auto_markers;
        assert_eq!(
            markers.iter().map(|m| m.time_us).collect::<Vec<_>>(),
            [1_000, 2_000, 3_000, 5_000]
        );
        assert_eq!(markers[0].text, "EV: DISARMED");
        assert_eq!(markers[3].text, "late text");
    }

    #[test]
    fn marker_records_are_still_emitted_as_topics() {
        let mut buf = Vec::new();
        marker_fmts(&mut buf);
        push_msg(&mut buf, 1_000, "boot");
        push_msg(&mut buf, 2_000, "ready");
        push_ev(&mut buf, 3_000, 10);
        push_err(&mut buf, 4_000, 6, 1);

        let (_, sink) = parse(buf);
        let msg = batch(&sink, "MSG");
        assert_eq!(msg.timestamps.values(), &[1_000, 2_000]);
        let texts = msg.columns[0]
            .as_any()
            .downcast_ref::<StringArray>()
            .unwrap();
        assert_eq!(texts.value(1), "ready");
        assert_eq!(batch(&sink, "EV").timestamps.values(), &[3_000]);
        assert_eq!(batch(&sink, "ERR").timestamps.values(), &[4_000]);
    }

    #[test]
    fn an_undecodable_msg_format_warns_once_and_captures_nothing() {
        let mut buf = Vec::new();
        push_fmt(&mut buf, 203, "MSG", "QI", "TimeUS,Message");
        let mut p = Vec::new();
        p.extend(1_000u64.to_le_bytes());
        p.extend(7u32.to_le_bytes());
        push_rec(&mut buf, 203, &p);
        let mut p = Vec::new();
        p.extend(2_000u64.to_le_bytes());
        p.extend(8u32.to_le_bytes());
        push_rec(&mut buf, 203, &p);

        let (summary, sink) = parse(buf);
        assert!(summary.source_meta.auto_markers.is_empty());
        assert_eq!(
            sink.diags
                .iter()
                .filter(|d| d.code == "bin-bad-marker")
                .count(),
            1
        );
    }

    #[test]
    fn an_undecodable_parm_format_warns_once_and_captures_nothing() {
        let mut buf = Vec::new();
        push_fmt(&mut buf, 202, "PARM", "QNf", "TimeUS,Ident,Value");
        push_parm(&mut buf, 1_000, "RATE_RLL_P", 0.135);
        push_parm(&mut buf, 2_000, "ATC_ANG_PIT_P", 4.5);

        let (summary, sink) = parse(buf);
        assert!(summary.source_meta.params.is_empty());
        assert_eq!(
            sink.diags
                .iter()
                .filter(|d| d.code == "bin-bad-param")
                .count(),
            1
        );
    }

    fn push_fmt_with_len(
        buf: &mut Vec<u8>,
        type_id: u8,
        length: u8,
        name: &str,
        format: &str,
        columns: &str,
    ) {
        buf.extend([HEAD1, HEAD2, FMT_MSGID, type_id, length]);
        push_padded(buf, name.as_bytes(), 4);
        push_padded(buf, format.as_bytes(), 16);
        push_padded(buf, columns.as_bytes(), 64);
    }

    #[test]
    fn unit_mult_and_fmtu_with_short_formats_are_skipped() {
        let cases: [(&str, &str, &str); 3] = [
            ("UNIT", "QbZ", "TimeUS,Id,Label"),
            ("MULT", "Qbd", "TimeUS,Id,Mult"),
            ("FMTU", "QBNN", "TimeUS,FmtType,UnitIds,MultIds"),
        ];
        for (name, format, columns) in cases {
            let mut buf = Vec::new();
            push_fmt_with_len(&mut buf, 10, 20, name, format, columns);
            push_rec(&mut buf, 10, &[0x41; 17]);
            push_fmt(&mut buf, 200, "TEST", "Qf", "TimeUS,A");
            let mut p = 1_000u64.to_le_bytes().to_vec();
            p.extend(1.5f32.to_le_bytes());
            push_rec(&mut buf, 200, &p);

            let (summary, _) = parse(buf);

            assert_eq!(summary.row_count, 1, "{name}");
        }
    }

    #[test]
    fn a_mult_with_a_non_double_value_is_ignored() {
        let mut buf = Vec::new();
        push_fmt(&mut buf, 11, "MULT", "Qbf", "TimeUS,Id,Mult");
        let mut p = 1_000u64.to_le_bytes().to_vec();
        p.push(b'2');
        p.extend(0.5f32.to_le_bytes());
        push_rec(&mut buf, 11, &p);
        push_fmt(
            &mut buf,
            12,
            "FMTU",
            "QBNN",
            "TimeUS,FmtType,UnitIds,MultIds",
        );
        let mut p = 1_000u64.to_le_bytes().to_vec();
        p.push(200);
        push_padded(&mut p, b"--", 16);
        push_padded(&mut p, b"-2", 16);
        push_rec(&mut buf, 12, &p);
        push_fmt(&mut buf, 200, "TEST", "Qf", "TimeUS,A");
        let mut p = 2_000u64.to_le_bytes().to_vec();
        p.extend(1.5f32.to_le_bytes());
        push_rec(&mut buf, 200, &p);

        let (_, sink) = parse(buf);

        let field = batch(&sink, "TEST").schema.field_by_name("A").unwrap();
        assert_eq!(field.multiplier, 1.0);
    }

    #[test]
    fn a_redefined_format_does_not_decode_with_the_old_layout() {
        let mut buf = Vec::new();
        push_fmt(&mut buf, 20, "XX", "Qf", "TimeUS,V");
        for t in [1_000u64, 2_000] {
            let mut p = t.to_le_bytes().to_vec();
            p.extend(1.0f32.to_le_bytes());
            push_rec(&mut buf, 20, &p);
        }
        push_fmt(&mut buf, 20, "XX", "Q", "TimeUS");
        for t in [3_000u64, 4_000] {
            push_rec(&mut buf, 20, &t.to_le_bytes());
        }

        let (summary, sink) = parse(buf);

        let xx = batch(&sink, "XX");
        assert_eq!(xx.schema.fields().len(), xx.columns.len());
        assert_eq!(xx.timestamps.values(), &[1_000, 2_000]);
        assert_eq!(summary.topic_count, 1);
        assert!(sink.diags.iter().any(|d| d.code == "bin-layout-changed"));
    }

    #[test]
    fn a_redefined_parm_format_rebuilds_its_layout() {
        let mut buf = Vec::new();
        push_fmt(&mut buf, 202, "PARM", "QNf", "TimeUS,Name,Value");
        push_parm(&mut buf, 1_000, "RATE_RLL_P", 0.135);
        push_fmt(&mut buf, 202, "PARM", "Qnf", "TimeUS,Name,Value");
        let mut p = 2_000u64.to_le_bytes().to_vec();
        p.extend(b"ABCD");
        p.extend(2.0f32.to_le_bytes());
        push_rec(&mut buf, 202, &p);

        let (summary, _) = parse(buf);

        let names: Vec<_> = summary
            .source_meta
            .params
            .iter()
            .map(|p| p.name.as_str())
            .collect();
        assert_eq!(names, ["ABCD", "RATE_RLL_P"]);
    }

    #[test]
    fn a_redefined_msg_format_rebuilds_its_marker_layout() {
        let mut buf = Vec::new();
        push_fmt(&mut buf, 203, "MSG", "QZ", "TimeUS,Message");
        let mut p = 1_000u64.to_le_bytes().to_vec();
        push_padded(&mut p, b"armed", 64);
        push_rec(&mut buf, 203, &p);
        push_fmt(&mut buf, 203, "MSG", "Qn", "TimeUS,Message");
        let mut p = 2_000u64.to_le_bytes().to_vec();
        p.extend(b"land");
        push_rec(&mut buf, 203, &p);

        let (summary, _) = parse(buf);

        let texts: Vec<_> = summary
            .source_meta
            .auto_markers
            .iter()
            .map(|m| m.text.as_str())
            .collect();
        assert_eq!(texts, ["armed", "land"]);
    }
}
