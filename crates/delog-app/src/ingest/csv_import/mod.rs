use std::collections::VecDeque;
use std::fs::File;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};

use delog_parsers::{CsvConfig, CsvPreview, CsvPreviewError, CsvTimeAxis, CsvTimeUnit};

mod dialog;
#[cfg(test)]
mod tests;

pub use dialog::show;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CsvTimeChoice {
    Column(usize),
    RowNumber,
}

#[derive(Debug, Clone)]
pub struct CsvImportDraft {
    pub path: PathBuf,
    pub preview: CsvPreview,
    pub choice: Option<CsvTimeChoice>,
    pub unit: CsvTimeUnit,
    pub position: usize,
    pub total: usize,
}

impl CsvImportDraft {
    pub fn config(&self) -> Option<CsvConfig> {
        let time = match self.choice? {
            CsvTimeChoice::Column(index) => CsvTimeAxis::Column {
                index,
                unit: self.unit,
            },
            CsvTimeChoice::RowNumber => CsvTimeAxis::RowNumber,
        };
        Some(CsvConfig {
            delimiter: self.preview.delimiter,
            time,
        })
    }

    pub fn set_delimiter(&mut self, delimiter: u8) {
        self.preview = self.preview.with_delimiter(delimiter);
        if self.choice != Some(CsvTimeChoice::RowNumber) {
            self.choice = None;
            self.suggest();
        }
    }

    pub fn pick_column(&mut self, index: usize) {
        let choice = Some(CsvTimeChoice::Column(index));
        if self.choice != choice {
            self.choice = choice;
            self.unit = self.preview.unit_for(index);
        }
    }

    fn suggest(&mut self) {
        if let Some((index, unit)) = self.preview.suggested_time() {
            self.choice = Some(CsvTimeChoice::Column(index));
            self.unit = unit;
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CsvImportEvent {
    Load { path: PathBuf, config: CsvConfig },
    Failed { path: PathBuf, error: String },
}

#[derive(Debug, Clone)]
struct Remembered {
    header: Vec<String>,
    delimiter: u8,
    choice: CsvTimeChoice,
    unit: CsvTimeUnit,
}

type PreviewMessage = (u64, PathBuf, Result<CsvPreview, CsvPreviewError>);

pub struct CsvImportQueue {
    pending: VecDeque<CsvImportDraft>,
    current: Option<CsvImportDraft>,
    outstanding: usize,
    run_total: usize,
    arrived: usize,
    last_confirmed: Option<Remembered>,
    failures: Vec<CsvImportEvent>,
    generation: u64,
    previews_tx: Sender<PreviewMessage>,
    previews: Receiver<PreviewMessage>,
}

impl Default for CsvImportQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl CsvImportQueue {
    pub fn new() -> Self {
        let (previews_tx, previews) = mpsc::channel();
        Self {
            pending: VecDeque::new(),
            current: None,
            outstanding: 0,
            run_total: 0,
            arrived: 0,
            last_confirmed: None,
            failures: Vec::new(),
            generation: 0,
            previews_tx,
            previews,
        }
    }

    pub fn enqueue(&mut self, paths: Vec<PathBuf>, ctx: &egui::Context) {
        if paths.is_empty() {
            return;
        }
        self.reserve(paths.len());
        let generation = self.generation;
        let tx = self.previews_tx.clone();
        let ctx = ctx.clone();
        std::thread::Builder::new()
            .name("delog-csv-preview".into())
            .spawn(move || {
                for path in paths {
                    let result = File::open(&path)
                        .map_err(CsvPreviewError::from)
                        .and_then(CsvPreview::read);
                    if tx.send((generation, path, result)).is_err() {
                        return;
                    }
                    ctx.request_repaint();
                }
            })
            .expect("spawn CSV preview thread");
    }

    pub fn poll(&mut self) -> Vec<CsvImportEvent> {
        let mut events = Vec::new();
        while let Ok((generation, path, result)) = self.previews.try_recv() {
            if generation != self.generation {
                continue;
            }
            self.accept_preview(path, result);
        }
        if self.current.is_none() {
            events.append(&mut self.failures);
        }
        events
    }

    pub fn current_mut(&mut self) -> Option<&mut CsvImportDraft> {
        self.current.as_mut()
    }

    pub fn confirm(&mut self) -> Option<CsvImportEvent> {
        let draft = self.current.as_ref()?;
        let config = draft.config()?;
        let event = CsvImportEvent::Load {
            path: draft.path.clone(),
            config,
        };
        self.last_confirmed = draft.choice.map(|choice| Remembered {
            header: draft.preview.header.clone(),
            delimiter: draft.preview.delimiter,
            choice,
            unit: draft.unit,
        });
        self.current = None;
        self.advance();
        Some(event)
    }

    pub fn skip(&mut self) {
        self.current = None;
        self.advance();
    }

    pub fn skip_remaining(&mut self) {
        self.current = None;
        self.pending.clear();
        self.outstanding = 0;
        self.generation += 1;
        self.reset_run_if_idle();
    }

    pub(crate) fn reserve(&mut self, count: usize) {
        self.reset_run_if_idle();
        self.run_total += count;
        self.outstanding += count;
        if let Some(current) = &mut self.current {
            current.total = self.run_total;
        }
    }

    pub(crate) fn accept_preview(
        &mut self,
        path: PathBuf,
        result: Result<CsvPreview, CsvPreviewError>,
    ) {
        self.outstanding = self.outstanding.saturating_sub(1);
        self.arrived += 1;
        match result {
            Ok(preview) => {
                self.pending.push_back(CsvImportDraft {
                    path,
                    preview,
                    choice: None,
                    unit: CsvTimeUnit::Seconds,
                    position: self.arrived,
                    total: self.run_total,
                });
            }
            Err(error) => self.failures.push(CsvImportEvent::Failed {
                path,
                error: error.to_string(),
            }),
        }
        if self.current.is_none() {
            self.advance();
        }
    }

    fn advance(&mut self) {
        self.current = self.pending.pop_front().map(|mut draft| {
            draft.total = self.run_total;
            self.preselect(&mut draft);
            draft
        });
        self.reset_run_if_idle();
    }

    fn preselect(&self, draft: &mut CsvImportDraft) {
        if let Some(remembered) = &self.last_confirmed
            && remembered.header == draft.preview.header
            && remembered.delimiter == draft.preview.delimiter
        {
            draft.choice = Some(remembered.choice);
            draft.unit = remembered.unit;
        } else {
            draft.suggest();
        }
    }

    fn reset_run_if_idle(&mut self) {
        if self.current.is_none() && self.pending.is_empty() && self.outstanding == 0 {
            self.run_total = 0;
            self.arrived = 0;
        }
    }
}
