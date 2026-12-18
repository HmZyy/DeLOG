use delog_core::diagnostics::Diag;
use delog_core::identity::SourceId;
use delog_core::ingest::{IngestSink, ParseSummary, ParsedBatch, SourceKind};
use delog_core::parse_ctl::CancelToken;

#[derive(Default)]
pub(crate) struct RecordingSink {
    pub batches: Vec<ParsedBatch>,
    pub diagnostics: Vec<Diag>,
    pub progress: Vec<f32>,
    pub closed: Option<ParseSummary>,
    pub cancel_after_first: Option<CancelToken>,
    pub cancel_on_progress: Option<CancelToken>,
}

impl IngestSink for RecordingSink {
    fn open_source(&mut self, _key: &str, _kind: SourceKind) -> SourceId {
        SourceId(4)
    }

    fn submit(&mut self, batch: ParsedBatch) {
        self.batches.push(batch);
        if self.batches.len() == 1
            && let Some(token) = &self.cancel_after_first
        {
            token.cancel();
        }
    }

    fn diagnostic(&mut self, diag: Diag) {
        self.diagnostics.push(diag);
    }

    fn progress(&mut self, _source: SourceId, frac: f32) {
        self.progress.push(frac);
        if let Some(token) = &self.cancel_on_progress {
            token.cancel();
        }
    }

    fn close_source(&mut self, _source: SourceId, summary: ParseSummary) {
        self.closed = Some(summary);
    }
}
