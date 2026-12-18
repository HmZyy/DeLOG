//! App data session. [`Session`] owns the one ingest thread (the store's only
//! writer); the UI thread only ever does `snapshot()` + draw.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use crate::imaging::loader::Recording;
use crate::ingest::mcap_schema::{PendingSchema, SchemaPrompter};
use delog_core::diagnostics::{Diag, DiagRecord, DiagnosticHub, Severity};
use delog_core::identity::SourceId;
use delog_core::ingest::{
    ChannelSink, IngestDisconnected, IngestSender, IngestSink, ParseSummary, SourceKind,
    ingest_channel,
};
use delog_core::ingestor::{IngestObserver, Ingestor};
use delog_core::metrics::MetricsRegistry;
use delog_core::parse_ctl::{CancelToken, ParseCtl};
use delog_core::snapshot::{DataStore, StoreSnapshot};
use delog_parsers::mcap::SchemaProvider;
use delog_parsers::{
    ArduPilotParser, CsvConfig, CsvParser, Detection, LogParser, McapParser, ParquetParser,
    ParseError, ParserRegistry, SNIFF_HEAD_LEN, TlogParser, ULogParser,
};

#[cfg(feature = "scripting")]
type LiveScriptSink = Arc<Mutex<Option<std::sync::mpsc::Sender<delog_script::LiveBatchInput>>>>;

#[derive(Debug, Clone, Copy, Default)]
struct LoadState {
    progress: f32,
    done: bool,
}

type Loads = Arc<Mutex<HashMap<SourceId, LoadState>>>;

#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
enum LoadTerminal {
    Closed(ParseSummary),
    Removed,
}

#[cfg(test)]
type LoadTerminals = Arc<Mutex<HashMap<SourceId, LoadTerminal>>>;

/// Lives on the ingest thread.
struct AppObserver {
    loads: Loads,
    #[cfg(test)]
    load_terminals: LoadTerminals,
    diagnostics: Arc<DiagnosticHub>,
    ctx: egui::Context,
    #[cfg(feature = "scripting")]
    live_scripts: LiveScriptSink,
}

impl IngestObserver for AppObserver {
    fn on_progress(&mut self, source: SourceId, frac: f32) {
        let mut loads = self.loads.lock().unwrap();
        let state = loads.entry(source).or_default();
        if !state.done {
            state.progress = frac;
        }
        self.ctx.request_repaint();
    }

    fn on_close(&mut self, source: SourceId, _summary: ParseSummary) {
        {
            let mut loads = self.loads.lock().unwrap();
            let state = loads.entry(source).or_default();
            state.done = true;
            state.progress = 1.0;
        }
        #[cfg(test)]
        self.load_terminals
            .lock()
            .unwrap()
            .insert(source, LoadTerminal::Closed(_summary));
        self.ctx.request_repaint();
    }

    fn on_remove(&mut self, source: SourceId) {
        {
            let mut loads = self.loads.lock().unwrap();
            let state = loads.entry(source).or_default();
            state.done = true;
            state.progress = 1.0;
        }
        #[cfg(test)]
        self.load_terminals
            .lock()
            .unwrap()
            .insert(source, LoadTerminal::Removed);
        self.ctx.request_repaint();
    }

    fn on_diagnostic(&mut self, diag: Diag) {
        self.diagnostics.emit(diag);
        self.ctx.request_repaint();
    }

    #[cfg(feature = "scripting")]
    fn on_batch(
        &mut self,
        kind: SourceKind,
        source_label: &str,
        batch: &delog_core::ingest::ParsedBatch,
    ) {
        if kind != SourceKind::Live {
            return;
        }
        let Some(tx) = self.live_scripts.lock().unwrap().clone() else {
            return;
        };
        match tx.send(delog_script::LiveBatchInput::new(
            source_label,
            batch.clone(),
        )) {
            Ok(()) => {}
            Err(std::sync::mpsc::SendError(_)) => {
                *self.live_scripts.lock().unwrap() = None;
            }
        }
    }
}

type Recordings = Arc<Mutex<HashMap<SourceId, Recording>>>;

struct LoadTarget<'a> {
    path: &'a Path,
    label: &'a str,
    recordings: &'a Recordings,
}

struct ActiveLoad {
    label: String,
    cancel: CancelToken,
    handle: Option<JoinHandle<()>>,
}

pub struct Session {
    store: Arc<DataStore>,
    sender: IngestSender,
    metrics: Arc<MetricsRegistry>,
    registry: Arc<ParserRegistry>,
    schema_prompter: Arc<SchemaPrompter>,
    schema_requests: std::sync::mpsc::Receiver<PendingSchema>,
    loads: Loads,
    recordings: Recordings,
    #[cfg(test)]
    load_terminals: LoadTerminals,
    diagnostics: Arc<DiagnosticHub>,
    active: Vec<ActiveLoad>,
    live_links: Vec<delog_stream::LiveLink>,
    /// Sources already swept by the post-load quality scan.
    scanned: HashSet<SourceId>,
    ctx: egui::Context,
    #[cfg(feature = "scripting")]
    live_scripts: LiveScriptSink,
    _ingest: JoinHandle<()>,
}

impl Session {
    pub fn new(ctx: egui::Context) -> Self {
        let loads: Loads = Arc::default();
        #[cfg(test)]
        let load_terminals: LoadTerminals = Arc::default();
        let diagnostics = Arc::new(DiagnosticHub::new());
        #[cfg(feature = "scripting")]
        let live_scripts: LiveScriptSink = Arc::new(Mutex::new(None));
        let observer = AppObserver {
            loads: Arc::clone(&loads),
            #[cfg(test)]
            load_terminals: Arc::clone(&load_terminals),
            diagnostics: Arc::clone(&diagnostics),
            ctx: ctx.clone(),
            #[cfg(feature = "scripting")]
            live_scripts: Arc::clone(&live_scripts),
        };

        let metrics = Arc::new(MetricsRegistry::new());
        let ingestor = Ingestor::new(observer).with_metrics(Arc::clone(&metrics));
        let store = ingestor.store();
        store.on_epoch({
            let ctx = ctx.clone();
            move |_epoch| ctx.request_repaint()
        });

        let (sender, receiver) = ingest_channel();
        let ingest = std::thread::Builder::new()
            .name("delog-ingest".into())
            .spawn(move || ingestor.run(receiver))
            .expect("spawn ingest thread");

        let mut registry = ParserRegistry::new();
        registry.register(Arc::new(ArduPilotParser));
        registry.register(Arc::new(ULogParser));
        registry.register(Arc::new(TlogParser));
        registry.register(Arc::new(ParquetParser));
        registry.register(Arc::new(McapParser));

        let (schema_prompter, schema_requests) = SchemaPrompter::new(ctx.clone());

        Self {
            store,
            sender,
            metrics,
            registry: Arc::new(registry),
            schema_prompter: Arc::new(schema_prompter),
            schema_requests,
            loads,
            recordings: Recordings::default(),
            #[cfg(test)]
            load_terminals,
            diagnostics,
            active: Vec::new(),
            live_links: Vec::new(),
            scanned: HashSet::new(),
            ctx,
            #[cfg(feature = "scripting")]
            live_scripts,
            _ingest: ingest,
        }
    }

    /// The current coherent view of the store (UI calls this once per frame).
    pub fn snapshot(&self) -> Arc<StoreSnapshot> {
        self.store.load()
    }

    /// The published store, for background engines that load fresh snapshots.
    /// Consumed by the scripts engine; dead without that feature.
    #[cfg_attr(not(feature = "scripting"), allow(dead_code))]
    pub fn store(&self) -> Arc<DataStore> {
        Arc::clone(&self.store)
    }

    /// A clone of the ingest sender, for engines that emit derived sources.
    /// Consumed by the scripts engine; dead without that feature.
    #[cfg_attr(not(feature = "scripting"), allow(dead_code))]
    pub fn ingest_sender(&self) -> IngestSender {
        self.sender.clone()
    }

    /// Wire (or unwire) the live-batch mirror into the script engine's queue.
    /// Called once per frame from `app.rs` to keep the sink current.
    #[cfg(feature = "scripting")]
    pub fn set_live_script_sink(
        &self,
        sink: Option<std::sync::mpsc::Sender<delog_script::LiveBatchInput>>,
    ) {
        *self.live_scripts.lock().unwrap() = sink;
    }

    /// The shared metrics registry - instrumentation reads/writes
    /// through this; the perf dock snapshots it at 4 Hz.
    pub fn metrics(&self) -> &Arc<MetricsRegistry> {
        &self.metrics
    }

    pub fn diagnostic_records(&self) -> Vec<DiagRecord> {
        self.diagnostics.snapshot()
    }

    pub fn clear_diagnostics(&self) {
        self.diagnostics.clear();
    }

    /// Push a diagnostic raised outside the ingest path (e.g. wgpu error
    /// scopes) into the same retained list.
    pub fn push_diagnostic(&self, diag: Diag) {
        self.diagnostics.emit(diag);
        self.ctx.request_repaint();
    }

    /// Start one live MAVLink link. Multiple calls create independent links;
    /// each link demuxes sysids into live sources downstream.
    pub fn start_live(
        &mut self,
        endpoint: delog_stream::Endpoint,
        recording: Option<PathBuf>,
    ) -> Result<(), String> {
        match delog_stream::LiveLink::spawn(
            endpoint.clone(),
            self.sender.clone(),
            Arc::clone(&self.metrics),
            recording,
        ) {
            Ok(link) => {
                self.live_links.push(link);
                self.ctx.request_repaint();
                Ok(())
            }
            Err(err) => Err(format!("{endpoint}: {err}")),
        }
    }

    pub fn live_statuses(&self) -> Vec<delog_stream::LiveLinkStatus> {
        self.live_links.iter().map(|link| link.status()).collect()
    }

    /// Disconnect the live link at `index` (matching `live_statuses` order).
    /// Dropping the `LiveLink` stops its reader and ingest threads; samples
    /// already ingested stay in the store.
    pub fn stop_live(&mut self, index: usize) {
        if index < self.live_links.len() {
            self.live_links.remove(index);
            self.ctx.request_repaint();
        }
    }

    /// Disconnect every live link while retaining samples already ingested.
    pub fn stop_all_live(&mut self) {
        if !self.live_links.is_empty() {
            self.live_links.clear();
            self.ctx.request_repaint();
        }
    }

    pub fn has_live_links(&self) -> bool {
        !self.live_links.is_empty()
    }

    pub fn has_connected_live(&self) -> bool {
        self.live_links
            .iter()
            .any(|link| link.status().state == delog_stream::LinkState::Connected)
    }

    /// Request a per-source time-offset change. Applied by the
    /// ingest thread (the single registry writer), which publishes a new
    /// epoch; stale render caches rebuild off that.
    pub fn set_source_offset(&self, source: SourceId, offset_us: i64) {
        self.sender.set_source_offset(source, offset_us);
    }

    pub fn set_source_offsets(
        &self,
        offsets: Vec<(SourceId, i64)>,
    ) -> Result<(), IngestDisconnected> {
        self.sender.set_source_offsets(offsets)
    }

    pub fn recording(&self, source: SourceId) -> Option<Recording> {
        self.recordings.lock().unwrap().get(&source).cloned()
    }

    /// Request removal of a source. Applied by the ingest thread
    /// (the single registry writer): it tombstones the source and its
    /// topics/fields, drops their stores, and publishes a new epoch off which
    /// the cache manager GCs the orphaned render caches.
    pub fn remove_source(&self, source: SourceId) {
        self.recordings.lock().unwrap().remove(&source);
        self.sender.remove_source(source);
    }

    /// Combined progress of in-flight loads (the least-advanced one), or `None`
    /// when nothing is loading.
    pub fn overall_progress(&self) -> Option<f32> {
        self.loads
            .lock()
            .unwrap()
            .values()
            .filter(|s| !s.done)
            .map(|s| s.progress)
            .min_by(|a, b| a.total_cmp(b))
    }

    pub fn active_labels(&self) -> Vec<String> {
        self.active
            .iter()
            .filter(|a| a.handle.as_ref().is_some_and(|h| !h.is_finished()))
            .map(|a| a.label.clone())
            .collect()
    }

    pub fn has_active_loads(&self) -> bool {
        self.active
            .iter()
            .any(|a| a.handle.as_ref().is_some_and(|h| !h.is_finished()))
    }

    pub fn parser_names(&self) -> Vec<&'static str> {
        self.registry.parsers().iter().map(|p| p.name()).collect()
    }

    /// Start parsing `path` on a worker thread. Returns immediately. A
    /// `parser_name` forces that parser instead of sniffing the file.
    pub fn open_path(&mut self, path: impl Into<PathBuf>, parser_name: Option<String>) {
        self.spawn_load(
            path.into(),
            move |target, registry, sender, cancel, schemas| {
                run_parse(
                    target,
                    registry,
                    sender,
                    cancel,
                    parser_name.as_deref(),
                    schemas,
                )
            },
        );
    }

    pub fn open_csv(&mut self, path: impl Into<PathBuf>, config: CsvConfig) {
        self.spawn_load(
            path.into(),
            move |target, _registry, sender, cancel, schemas| {
                run_csv(target, sender, cancel, config, schemas)
            },
        );
    }

    fn spawn_load<F>(&mut self, path: PathBuf, job: F)
    where
        F: FnOnce(
                &LoadTarget<'_>,
                &ParserRegistry,
                &IngestSender,
                CancelToken,
                &dyn SchemaProvider,
            ) + Send
            + 'static,
    {
        let label = source_label(&path);
        let cancel = CancelToken::new();
        let sender = self.sender.clone();
        let registry = Arc::clone(&self.registry);
        let schemas = Arc::clone(&self.schema_prompter);
        let metrics = Arc::clone(&self.metrics);
        let ctx = self.ctx.clone();
        let recordings = Arc::clone(&self.recordings);
        let worker_cancel = cancel.clone();
        let worker_label = label.clone();

        let handle = std::thread::Builder::new()
            .name("delog-parse".into())
            .spawn(move || {
                {
                    // Wall-clock parse time for this file (`parse_total`).
                    let _t = metrics.scope("parse_total");
                    let target = LoadTarget {
                        path: &path,
                        label: &worker_label,
                        recordings: &recordings,
                    };
                    job(&target, &registry, &sender, worker_cancel, schemas.as_ref());
                }
                ctx.request_repaint();
            })
            .expect("spawn parse thread");

        self.active.push(ActiveLoad {
            label,
            cancel,
            handle: Some(handle),
        });
    }

    pub fn take_schema_request(&self) -> Option<PendingSchema> {
        self.schema_requests.try_recv().ok()
    }

    pub fn cancel_all(&self) {
        for load in &self.active {
            load.cancel.cancel();
        }
    }

    pub fn prune_finished(&mut self) {
        self.active
            .retain(|a| a.handle.as_ref().is_some_and(|h| !h.is_finished()));

        let done: Vec<SourceId> = self
            .loads
            .lock()
            .unwrap()
            .iter()
            .filter(|(id, state)| state.done && !self.scanned.contains(id))
            .map(|(&id, _)| id)
            .collect();
        for source in done {
            self.scanned.insert(source);
            self.spawn_quality_scan(source);
        }
    }

    /// Scan `source` for data-quality findings off the UI thread and push the
    /// summarized diagnostics. The snapshot is an immutable Arc, so
    /// the scan races nothing.
    fn spawn_quality_scan(&self, source: SourceId) {
        let snapshot = self.store.load();
        let diagnostics = Arc::clone(&self.diagnostics);
        let ctx = self.ctx.clone();
        std::thread::Builder::new()
            .name("delog-quality-scan".into())
            .spawn(move || {
                let findings = delog_core::quality::scan_source(&snapshot, source);
                if findings.is_empty() {
                    return;
                }
                for diag in findings {
                    diagnostics.emit(diag);
                }
                ctx.request_repaint();
            })
            .expect("spawn quality scan thread");
    }

    #[cfg(test)]
    fn join_workers(&mut self) {
        for load in &mut self.active {
            if let Some(handle) = load.handle.take() {
                let _ = handle.join();
            }
        }
    }

    /// Test helper: poll `pred` until true (bounded so a bug can't hang).
    #[cfg(test)]
    fn wait_until(&self, mut pred: impl FnMut(&Self) -> bool) {
        for _ in 0..2_000 {
            if pred(self) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        panic!("condition not met in time");
    }
}

/// Sniff, pick a parser, and run it into the ingest sink. Diagnostics are
/// emitted through the sink so they reach the same hub as parser diagnostics.
fn run_parse(
    target: &LoadTarget<'_>,
    registry: &ParserRegistry,
    sender: &IngestSender,
    cancel: CancelToken,
    forced: Option<&str>,
    schemas: &dyn SchemaProvider,
) {
    let LoadTarget { path, label, .. } = *target;
    let mut sink = sender.file_sink();
    let Some(mut file) = open_file(path, &mut sink) else {
        return;
    };

    if let Some(name) = forced {
        let Some(parser) = registry.by_name(name) else {
            sink.diagnostic(Diag::error(
                "parser-unknown",
                format!("{label}: no parser named `{name}`"),
            ));
            return;
        };
        run_with_parser(file, target, parser, sender, &mut sink, cancel, schemas);
        return;
    }

    let mut head = vec![0u8; SNIFF_HEAD_LEN];
    let read = read_head(&mut file, &mut head);
    head.truncate(read);
    if file.seek(SeekFrom::Start(0)).is_err() {
        sink.diagnostic(Diag::error(
            "seek-failed",
            format!("{label}: cannot rewind"),
        ));
        return;
    }

    let parser = match registry.detect(&head) {
        Detection::Auto(parser) => parser,
        Detection::Ambiguous(candidates) => {
            // Auto-pick the best until the manual picker exists.
            let best = &candidates[0];
            sink.diagnostic(Diag::warning(
                "format-ambiguous",
                format!(
                    "{label}: ambiguous format, assuming `{}` (score {})",
                    best.parser.name(),
                    best.sniff.score
                ),
            ));
            Arc::clone(&best.parser)
        }
        Detection::Unknown => {
            sink.diagnostic(Diag::error(
                "format-unknown",
                format!("{label}: no parser recognised this file"),
            ));
            return;
        }
    };

    run_with_parser(file, target, parser, sender, &mut sink, cancel, schemas);
}

fn run_csv(
    target: &LoadTarget<'_>,
    sender: &IngestSender,
    cancel: CancelToken,
    config: CsvConfig,
    schemas: &dyn SchemaProvider,
) {
    let mut sink = sender.file_sink();
    let Some(file) = open_file(target.path, &mut sink) else {
        return;
    };
    let parser = Arc::new(CsvParser::new(config));
    run_with_parser(file, target, parser, sender, &mut sink, cancel, schemas);
}

fn open_file(path: &Path, sink: &mut ChannelSink) -> Option<File> {
    match File::open(path) {
        Ok(file) => Some(file),
        Err(err) => {
            sink.diagnostic(Diag::new(
                Severity::Error,
                "open-failed",
                format!("{}: {err}", path.display()),
            ));
            None
        }
    }
}

fn run_with_parser(
    file: File,
    target: &LoadTarget<'_>,
    parser: Arc<dyn LogParser>,
    sender: &IngestSender,
    sink: &mut ChannelSink,
    cancel: CancelToken,
    schemas: &dyn SchemaProvider,
) {
    let LoadTarget { path, label, .. } = *target;
    let recording = Recording::of(path.to_path_buf(), &file);
    let total = recording.as_ref().map_or(0, |recording| recording.len);
    let source = sink.open_source(label, SourceKind::File);
    if let Some(recording) = recording {
        target.recordings.lock().unwrap().insert(source, recording);
    }
    let ctl = ParseCtl::new(cancel, source, total).with_label(label);
    match parser.parse_interactive(Box::new(file), sink, &ctl, schemas) {
        Ok(_) => {}
        Err(ParseError::Setup { detail }) => {
            sender.remove_source(source);
            sink.diagnostic(Diag::error("parse-setup", format!("{label}: {detail}")).at_byte(0));
        }
        Err(ParseError::SetupCancelled) => sender.remove_source(source),
        Err(err) => {
            sink.diagnostic(Diag::warning("parse-ended", format!("{label}: {err}")).at_byte(0));
        }
    }
}

fn read_head(file: &mut File, buf: &mut [u8]) -> usize {
    let mut filled = 0;
    while filled < buf.len() {
        match file.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    filled
}

fn source_label(path: &Path) -> String {
    path.file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("source")
        .to_owned()
}

#[cfg(test)]
pub(crate) mod tests;
