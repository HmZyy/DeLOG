use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use delog_core::parse_ctl::ParseCtl;
use delog_parsers::mcap::{
    ImportedSchemas, SchemaAnswer, SchemaKind, SchemaProvider, SchemaRequest,
};

const CANCEL_POLL: Duration = Duration::from_millis(100);

pub struct PendingSchema {
    request: SchemaRequest,
    reply: mpsc::Sender<Option<SchemaAnswer>>,
    abandoned: Arc<AtomicBool>,
}

pub struct SchemaPrompter {
    tx: mpsc::Sender<PendingSchema>,
    ctx: egui::Context,
}

impl SchemaPrompter {
    pub fn new(ctx: egui::Context) -> (Self, mpsc::Receiver<PendingSchema>) {
        let (tx, rx) = mpsc::channel();
        (Self { tx, ctx }, rx)
    }
}

impl SchemaProvider for SchemaPrompter {
    fn request(&self, request: SchemaRequest, ctl: &ParseCtl) -> Option<SchemaAnswer> {
        let (reply, answer) = mpsc::channel();
        let abandoned = Arc::new(AtomicBool::new(false));
        self.tx
            .send(PendingSchema {
                request,
                reply,
                abandoned: Arc::clone(&abandoned),
            })
            .ok()?;
        self.ctx.request_repaint();
        loop {
            match answer.recv_timeout(CANCEL_POLL) {
                Ok(answer) => return answer,
                Err(mpsc::RecvTimeoutError::Disconnected) => return None,
                Err(mpsc::RecvTimeoutError::Timeout) if ctl.is_cancelled() => {
                    abandoned.store(true, Ordering::Relaxed);
                    self.ctx.request_repaint();
                    return None;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
    }
}

#[cfg(test)]
impl PendingSchema {
    pub fn answer(self, schemas: Option<ImportedSchemas>) {
        let answer = schemas.map(|schemas| SchemaAnswer {
            types: matching_types(&self.request, &schemas),
            schemas,
        });
        self.reply.send(answer).expect("the parser is waiting");
    }
}

fn matching_types(request: &SchemaRequest, schemas: &ImportedSchemas) -> BTreeMap<u16, String> {
    request
        .channels
        .iter()
        .filter_map(|channel| {
            let name = schemas.matching(channel.kind, &channel.schema_name)?;
            Some((channel.id, name.to_owned()))
        })
        .collect()
}

enum Picked {
    Files(Vec<PathBuf>),
    ImportDir(PathBuf),
}

#[derive(Default)]
enum Schemas {
    #[default]
    None,
    Loading(mpsc::Receiver<Result<ImportedSchemas, String>>),
    Ready(ImportedSchemas),
    Failed(String),
}

#[derive(Default)]
pub struct SchemaDialog {
    queue: VecDeque<PendingSchema>,
    files: Vec<PathBuf>,
    import_dirs: Vec<PathBuf>,
    schemas: Schemas,
    types: BTreeMap<u16, String>,
    picker: Option<mpsc::Receiver<Option<Picked>>>,
}

impl SchemaDialog {
    pub fn push(&mut self, pending: PendingSchema) {
        self.queue.push_back(pending);
    }

    pub fn ui(&mut self, ctx: &egui::Context) {
        self.poll(ctx);
        let Some(pending) = self.queue.front() else {
            return;
        };
        let request = pending.request.clone();
        let mut open = true;
        let mut load = false;
        let mut skip = false;
        egui::Window::new("MCAP Schema")
            .open(&mut open)
            .collapsible(false)
            .default_pos(ctx.content_rect().center())
            .pivot(egui::Align2::CENTER_CENTER)
            .default_width(520.0)
            .show(ctx, |ui| {
                ui.label(format!(
                    "{} has {} channel(s) without a usable schema.",
                    request.file,
                    request.channels.len()
                ));
                ui.weak("Choose .proto files, a compiled descriptor set or JSON Schema files, then a type for each channel.");
                ui.add_space(6.0);
                self.sources_ui(ui);
                ui.separator();
                self.channels_ui(ui, &request);
                ui.separator();
                ui.horizontal(|ui| {
                    let ready = matches!(self.schemas, Schemas::Ready(_)) && !self.types.is_empty();
                    load = ui
                        .add_enabled(ready, egui::Button::new("Load Channels"))
                        .clicked();
                    skip = ui
                        .button("Skip Channels")
                        .on_hover_text("The rest of the file still loads")
                        .clicked();
                });
            });
        if load {
            self.accept();
        } else if skip || !open {
            self.skip();
        }
    }

    fn sources_ui(&mut self, ui: &mut egui::Ui) {
        let picking = self.picker.is_some();
        ui.horizontal(|ui| {
            if ui
                .add_enabled(!picking, egui::Button::new("Add Schema Files..."))
                .clicked()
            {
                self.pick(ui.ctx(), false);
            }
            if ui
                .add_enabled(!picking, egui::Button::new("Add Import Folder..."))
                .clicked()
            {
                self.pick(ui.ctx(), true);
            }
            if matches!(self.schemas, Schemas::Loading(_)) {
                ui.spinner();
            }
        });
        let mut removed = false;
        for (paths, label) in [(&mut self.files, "File"), (&mut self.import_dirs, "Import")] {
            let mut remove = None;
            for (index, path) in paths.iter().enumerate() {
                ui.horizontal(|ui| {
                    if crate::ui::components::icon_button(
                        ui,
                        crate::ui::icons::trash(),
                        "Remove",
                        false,
                    )
                    .clicked()
                    {
                        remove = Some(index);
                    }
                    ui.weak(label);
                    ui.add(egui::Label::new(path.display().to_string()).truncate());
                });
            }
            if let Some(index) = remove {
                paths.remove(index);
                removed = true;
            }
        }
        if removed {
            self.reload(ui.ctx());
        }
        if let Schemas::Failed(error) = &self.schemas {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
    }

    fn channels_ui(&mut self, ui: &mut egui::Ui, request: &SchemaRequest) {
        egui::ScrollArea::vertical()
            .max_height(260.0)
            .show(ui, |ui| {
                egui::Grid::new("mcap_schema_channels")
                    .num_columns(2)
                    .spacing([12.0, 6.0])
                    .show(ui, |ui| {
                        for channel in &request.channels {
                            let names = match &self.schemas {
                                Schemas::Ready(schemas) => schemas.names(channel.kind),
                                _ => &[],
                            };
                            let named = if channel.schema_name.is_empty() {
                                "no type name".to_owned()
                            } else {
                                format!("type {}", channel.schema_name)
                            };
                            let kind = match channel.kind {
                                SchemaKind::Protobuf => "protobuf",
                                SchemaKind::Json => "JSON",
                            };
                            ui.label(format!("{} ({kind})", channel.topic))
                                .on_hover_text(format!("{named}; {}", channel.reason));
                            let chosen = self.types.get(&channel.id).cloned();
                            let mut next = chosen.clone();
                            ui.add_enabled_ui(!names.is_empty(), |ui| {
                                egui::ComboBox::from_id_salt(("mcap_schema_type", channel.id))
                                    .width(300.0)
                                    .selected_text(chosen.as_deref().unwrap_or("Skip"))
                                    .show_ui(ui, |ui| {
                                        ui.selectable_value(&mut next, None, "Skip");
                                        for name in names {
                                            ui.selectable_value(
                                                &mut next,
                                                Some(name.clone()),
                                                name,
                                            );
                                        }
                                    });
                            });
                            if next != chosen {
                                match next {
                                    Some(name) => self.types.insert(channel.id, name),
                                    None => self.types.remove(&channel.id),
                                };
                            }
                            ui.end_row();
                        }
                    });
            });
    }

    fn pick(&mut self, ctx: &egui::Context, folder: bool) {
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        let spawned = std::thread::Builder::new()
            .name("delog-schema-picker".into())
            .spawn(move || {
                let picked = if folder {
                    rfd::FileDialog::new()
                        .set_title("Choose import folder")
                        .pick_folder()
                        .map(Picked::ImportDir)
                } else {
                    rfd::FileDialog::new()
                        .set_title("Choose schema files")
                        .add_filter(
                            "Schemas",
                            &[
                                "proto", "json", "desc", "pb", "binpb", "fds", "protoset", "bin",
                            ],
                        )
                        .add_filter("All files", &["*"])
                        .pick_files()
                        .map(Picked::Files)
                };
                let _ = tx.send(picked);
                ctx.request_repaint();
            });
        match spawned {
            Ok(_) => self.picker = Some(rx),
            Err(error) => {
                self.schemas = Schemas::Failed(format!("cannot open the file picker: {error}"));
            }
        }
    }

    fn add(&mut self, picked: Picked, ctx: &egui::Context) {
        match picked {
            Picked::Files(files) => {
                for file in files {
                    if !self.files.contains(&file) {
                        self.files.push(file);
                    }
                }
            }
            Picked::ImportDir(dir) => {
                if !self.import_dirs.contains(&dir) {
                    self.import_dirs.push(dir);
                }
            }
        }
        self.reload(ctx);
    }

    fn reload(&mut self, ctx: &egui::Context) {
        if self.files.is_empty() {
            self.types.clear();
            self.schemas = Schemas::None;
            return;
        }
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        let files = self.files.clone();
        let dirs = self.import_dirs.clone();
        let spawned = std::thread::Builder::new()
            .name("delog-schema-load".into())
            .spawn(move || {
                let loaded =
                    ImportedSchemas::load(&files, &dirs).map_err(|error| error.to_string());
                let _ = tx.send(loaded);
                ctx.request_repaint();
            });
        self.schemas = match spawned {
            Ok(_) => Schemas::Loading(rx),
            Err(error) => Schemas::Failed(format!("cannot load the schema files: {error}")),
        };
    }

    fn poll(&mut self, ctx: &egui::Context) {
        while self
            .queue
            .front()
            .is_some_and(|pending| pending.abandoned.load(Ordering::Relaxed))
        {
            self.finish(None);
        }
        if let Some(picker) = self.picker.take() {
            match picker.try_recv() {
                Ok(Some(picked)) => self.add(picked, ctx),
                Err(mpsc::TryRecvError::Empty) => self.picker = Some(picker),
                Ok(None) | Err(mpsc::TryRecvError::Disconnected) => {}
            }
        }
        if let Schemas::Loading(loaded) = &self.schemas {
            match loaded.try_recv() {
                Ok(Ok(schemas)) => {
                    self.schemas = Schemas::Ready(schemas);
                    self.preselect();
                }
                Ok(Err(error)) => self.schemas = Schemas::Failed(error),
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.schemas = Schemas::Failed("loading the schema files failed".to_owned());
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
    }

    fn preselect(&mut self) {
        let (Schemas::Ready(schemas), Some(pending)) = (&self.schemas, self.queue.front()) else {
            return;
        };
        let mut types = matching_types(&pending.request, schemas);
        for channel in &pending.request.channels {
            if let Some(chosen) = self.types.get(&channel.id)
                && schemas.names(channel.kind).contains(chosen)
            {
                types.insert(channel.id, chosen.clone());
            }
        }
        self.types = types;
    }

    fn accept(&mut self) {
        let answer = match std::mem::take(&mut self.schemas) {
            Schemas::Ready(schemas) => Some(SchemaAnswer {
                schemas,
                types: std::mem::take(&mut self.types),
            }),
            _ => None,
        };
        self.finish(answer);
    }

    fn skip(&mut self) {
        self.finish(None);
    }

    fn finish(&mut self, answer: Option<SchemaAnswer>) {
        if let Some(pending) = self.queue.pop_front() {
            let _ = pending.reply.send(answer);
        }
        *self = Self {
            queue: std::mem::take(&mut self.queue),
            ..Self::default()
        };
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::thread::JoinHandle;

    use delog_core::identity::SourceId;
    use delog_core::parse_ctl::CancelToken;
    use delog_parsers::mcap::SchemaChannel;

    use super::*;

    const PROTO: &str = "syntax = \"proto3\"; package p; message A { int32 v = 1; } message B {}";

    fn request(names: &[&str]) -> SchemaRequest {
        SchemaRequest {
            file: "flight".into(),
            channels: names
                .iter()
                .enumerate()
                .map(|(id, name)| SchemaChannel {
                    id: id as u16,
                    kind: if name.starts_with("json") {
                        SchemaKind::Json
                    } else {
                        SchemaKind::Protobuf
                    },
                    topic: format!("/t{id}"),
                    schema_name: (*name).to_owned(),
                    reason: "no schema is embedded".into(),
                })
                .collect(),
        }
    }

    struct Asked {
        dialog: SchemaDialog,
        cancel: CancelToken,
        worker: JoinHandle<Option<SchemaAnswer>>,
    }

    fn ask(names: &[&str]) -> Asked {
        let (prompter, rx) = SchemaPrompter::new(egui::Context::default());
        let cancel = CancelToken::new();
        let token = cancel.clone();
        let request = request(names);
        let worker = std::thread::spawn(move || {
            let ctl = ParseCtl::new(token, SourceId(0), 0);
            prompter.request(request, &ctl)
        });
        let mut dialog = SchemaDialog::default();
        dialog.push(rx.recv().expect("request"));
        Asked {
            dialog,
            cancel,
            worker,
        }
    }

    fn frame(dialog: &mut SchemaDialog) {
        let ctx = egui::Context::default();
        let _ = ctx.run_ui(egui::RawInput::default(), |ui| dialog.ui(ui.ctx()));
    }

    fn load(dialog: &mut SchemaDialog, file: &Path) {
        dialog.add(
            Picked::Files(vec![file.to_path_buf()]),
            &egui::Context::default(),
        );
        for _ in 0..1000 {
            frame(dialog);
            if !matches!(dialog.schemas, Schemas::Loading(_)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("schema never loaded");
    }

    fn proto(text: &str) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.proto");
        std::fs::write(&path, text).unwrap();
        (dir, path)
    }

    #[test]
    fn a_matching_type_is_preselected_and_accepted() {
        let (_dir, path) = proto(PROTO);
        let mut asked = ask(&[".p.A", "p.Other"]);
        load(&mut asked.dialog, &path);
        assert_eq!(asked.dialog.types, BTreeMap::from([(0, "p.A".to_owned())]));
        asked.dialog.accept();
        let answer = asked.worker.join().unwrap().expect("answer");
        assert_eq!(answer.types, BTreeMap::from([(0, "p.A".to_owned())]));
        assert_eq!(answer.schemas.protobuf_names(), ["p.A", "p.B"]);
        assert!(asked.dialog.queue.is_empty());
    }

    #[test]
    fn a_compile_error_is_shown_and_can_be_retried() {
        let (_dir, path) = proto("syntax = \"proto3\"; message {");
        let mut asked = ask(&["p.A"]);
        load(&mut asked.dialog, &path);
        assert!(matches!(&asked.dialog.schemas, Schemas::Failed(e) if !e.is_empty()));
        frame(&mut asked.dialog);
        std::fs::write(&path, PROTO).unwrap();
        load(&mut asked.dialog, &path);
        assert!(matches!(asked.dialog.schemas, Schemas::Ready(_)));
        asked.dialog.skip();
        assert!(asked.worker.join().unwrap().is_none());
    }

    #[test]
    fn closing_the_app_releases_the_waiting_parser() {
        let asked = ask(&["p.A"]);
        drop(asked.dialog);
        assert!(asked.worker.join().unwrap().is_none());
    }

    #[test]
    fn cancelling_the_load_closes_the_dialog() {
        let mut asked = ask(&["p.A"]);
        asked.cancel.cancel();
        assert!(asked.worker.join().unwrap().is_none());
        frame(&mut asked.dialog);
        assert!(asked.dialog.queue.is_empty());
    }

    #[test]
    fn a_second_file_waits_its_turn_with_a_clean_dialog() {
        let (_dir, path) = proto(PROTO);
        let mut first = ask(&["p.A"]);
        let mut second = ask(&["p.B"]);
        first
            .dialog
            .push(second.dialog.queue.pop_front().expect("pending"));
        load(&mut first.dialog, &path);
        first.dialog.accept();
        assert!(first.worker.join().unwrap().is_some());
        assert!(first.dialog.files.is_empty() && first.dialog.types.is_empty());
        first.dialog.skip();
        assert!(second.worker.join().unwrap().is_none());
    }

    #[test]
    fn adding_a_json_schema_keeps_the_type_already_chosen() {
        let (dir, path) = proto(PROTO);
        let mut asked = ask(&["p.Other", "json_pose"]);
        load(&mut asked.dialog, &path);
        asked.dialog.types.insert(0, "p.B".to_owned());
        let json = dir.path().join("json_pose.json");
        std::fs::write(&json, r#"{"properties":{"x":{"type":"number"}}}"#).unwrap();
        load(&mut asked.dialog, &json);
        let expected = BTreeMap::from([(0, "p.B".to_owned()), (1, "json_pose".to_owned())]);
        assert_eq!(asked.dialog.types, expected);
        asked.dialog.accept();
        assert_eq!(
            asked.worker.join().unwrap().expect("answer").types,
            expected
        );
    }
}
