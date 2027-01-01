pub mod schema;

pub(super) mod decode;
pub(super) mod element_time;
pub(super) mod plan;
mod table;

use delog_core::diagnostics::Diag;
use delog_core::identity::SourceId;
use delog_core::ingest::ParsedBatch;
use delog_core::schema::SchemaError;
use prost_reflect::MessageDescriptor;

use super::images::{FrameIndexer, ImageShape, IndexedImages, RecordPosition};
use super::{BATCH_ROWS, DIAG_INTERVAL};

use self::decode::Scratch;
use self::element_time::Choice;
use self::plan::MessagePlan;
use self::table::Table;

pub use self::table::MessageTime;

pub struct ProtobufChannel {
    topic: String,
    plan: MessagePlan,
    scratch: Scratch,
    tables: Vec<Table>,
    images: Option<(ImageShape, FrameIndexer)>,
    bad: u64,
    last_error: String,
}

#[derive(Default)]
pub struct Output {
    pub main: Vec<ParsedBatch>,
    pub batches: Vec<ParsedBatch>,
    pub diags: Vec<Diag>,
    pub images: Option<IndexedImages>,
}

impl ProtobufChannel {
    pub fn new(
        topic: &str,
        message: &MessageDescriptor,
        mut table_name: impl FnMut(&str) -> String,
    ) -> Result<Self, SchemaError> {
        let plan = plan::plan(message);
        let tables = plan
            .tables
            .iter()
            .map(|table| Table::new(table, table_name(&table.path)))
            .collect::<Result<_, _>>()?;
        Ok(Self {
            topic: topic.to_owned(),
            scratch: Scratch::new(&plan),
            images: ImageShape::detect(message, &plan.tables[0])
                .map(|shape| (shape, FrameIndexer::default())),
            plan,
            tables,
            bad: 0,
            last_error: String::new(),
        })
    }

    pub fn limits(&self) -> Option<Diag> {
        (!self.plan.limits.is_empty()).then(|| {
            Diag::warning(
                "mcap-schema-limit",
                format!("channel `{}`: {}", self.topic, self.plan.limits.join("; ")),
            )
        })
    }

    pub fn append(
        &mut self,
        time: MessageTime,
        position: RecordPosition,
        data: &[u8],
        source: SourceId,
    ) -> Output {
        let mut out = Output::default();
        if let Err(error) = self.scratch.decode(&self.plan, data) {
            self.bad += 1;
            self.last_error = error.to_string();
            if self.bad == 1 || self.bad.is_multiple_of(DIAG_INTERVAL) {
                out.diags.push(self.bad_payload());
            }
            return out;
        }
        if let Some((shape, indexer)) = &mut self.images
            && let Some(frame) = shape.read(data, &self.scratch.tables[0].slots)
        {
            indexer.push(position, time, frame);
        }
        for (index, (table, scratch)) in
            self.tables.iter_mut().zip(&self.scratch.tables).enumerate()
        {
            table.append(time, scratch, data);
            if table.rows() >= BATCH_ROWS {
                let full = table.flush(source);
                if index == 0 {
                    out.main.extend(full);
                } else {
                    out.batches.extend(full);
                }
            }
        }
        out
    }

    pub fn has_images(&self) -> bool {
        self.images.is_some()
    }

    pub fn topics(&self) -> u64 {
        self.tables.iter().filter(|t| t.total_rows() > 0).count() as u64
    }

    pub fn finish(self, source: SourceId) -> Output {
        let mut out = Output::default();
        if self.bad > 1 && !self.bad.is_multiple_of(DIAG_INTERVAL) {
            out.diags.push(self.bad_payload());
        }
        if let Some((_, indexer)) = self.images {
            out.images = indexer.finish(self.tables[0].name());
        }
        for &(table, slot) in &self.scratch.out_of_range_times {
            out.diags.push(Diag::warning(
                "mcap-time-range",
                format!(
                    "topic `{}`: some values of `{}` do not fit in 64-bit nanoseconds and were left empty",
                    self.tables[table].name(),
                    self.plan.tables[table].columns[slot].name
                ),
            ));
        }
        for (index, table) in self.tables.into_iter().enumerate() {
            let name = table.name().to_owned();
            match table.finish(source) {
                Ok(finished) => {
                    if index == 0 {
                        out.main.extend(finished.batches);
                    } else {
                        out.batches.extend(finished.batches);
                    }
                    out.diags
                        .extend(finished.time.map(|time| time_diag(&name, time)));
                    out.diags.extend(finished.cut_lists.into_iter().map(|cut| {
                        Diag::warning("mcap-array-cut", format!("topic `{name}`: {cut}"))
                    }));
                }
                Err(error) => out.diags.push(Diag::error(
                    "mcap-bad-topic",
                    format!("topic `{name}`: {error}; skipped"),
                )),
            }
        }
        out
    }

    fn bad_payload(&self) -> Diag {
        Diag::warning(
            "mcap-bad-payload",
            format!(
                "channel `{}`: skipped {} malformed message(s); last error: {}",
                self.topic, self.bad, self.last_error
            ),
        )
    }
}

fn time_diag(topic: &str, choice: Choice) -> Diag {
    match choice {
        Choice::Element(candidate) => Diag::info(
            "mcap-element-time",
            format!(
                "topic `{topic}`: rows use each element's `{}`, which is on the message clock",
                candidate.name
            ),
        ),
        Choice::Message { reason, rejected } => {
            let text = format!("topic `{topic}`: rows use the message time because {reason}");
            if rejected {
                Diag::warning("mcap-element-time-fallback", text)
            } else {
                Diag::info("mcap-element-time-fallback", text)
            }
        }
    }
}
