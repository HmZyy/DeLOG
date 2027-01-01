use delog_core::diagnostics::Diag;
use delog_core::identity::{SourceMetadata, SourceParam};
use delog_core::ingest::ParseSummary;

use super::{DIAG_INTERVAL, Decoder};

const UNIX_2000_NS: u64 = 946_684_800_000_000_000;

impl Decoder<'_> {
    pub(super) fn note_stream_error(&mut self, error: &mcap::McapError) {
        self.stream_errors += 1;
        if self.stream_errors == 1 || self.stream_errors.is_multiple_of(DIAG_INTERVAL) {
            self.diag(Diag::warning(
                "mcap-stream",
                format!("skipped {} bad message(s): {error}", self.stream_errors),
            ));
        }
    }

    pub(super) fn note_unknown_channel(&mut self, channel_id: u16) {
        if self.unknown_channels.insert(channel_id) {
            self.diag(Diag::warning(
                "mcap-unknown-channel",
                format!("message on unknown channel {channel_id}; skipped"),
            ));
        }
    }

    pub(super) fn note_bad_json(&mut self) {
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

    pub(super) fn note_drift(&mut self) {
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

    pub(super) fn diag(&mut self, diag: Diag) {
        self.diagnostics += 1;
        self.sink.diagnostic(diag.with_source(self.source));
    }

    pub(super) fn summary(&self) -> ParseSummary {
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
                images: self.images.clone(),
            },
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
