use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use crate::ui::dialog;
use delog_core::parse_ctl::ParseCtl;
use delog_parsers::mcap::{
    ImportedSchemas, SchemaAnswer, SchemaChannel, SchemaKind, SchemaProvider, SchemaRequest,
};

const OUTLINE: f32 = 2.0;
const ENCODING_WIDTH: f32 = 84.0;
const REMOVE_WIDTH: f32 = 42.0;
const FILE_ROW: f32 = 28.0;
const FILES_HEIGHT: f32 = FILE_ROW * 5.0;
const CHANNEL_ROW: f32 = 36.0;
const CHANNELS_HEIGHT: f32 = CHANNEL_ROW * 7.0;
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

fn path_cell(ui: &mut egui::Ui, path: &Path, folder: bool, column: usize) -> bool {
    let full = path.display().to_string();
    let text = match column {
        0 if folder => "Import folder".to_owned(),
        0 => path
            .file_name()
            .map_or_else(|| full.clone(), |name| name.to_string_lossy().into_owned()),
        1 if folder => full.clone(),
        1 => path
            .parent()
            .map_or_else(String::new, |parent| parent.display().to_string()),
        _ => return dialog::quiet_close(ui, "Remove").clicked(),
    };
    let color = if column == 0 {
        dialog::body_color(ui)
    } else {
        dialog::hint_color(ui)
    };
    ui.add(egui::Label::new(egui::RichText::new(text).color(color)).truncate())
        .on_hover_text(full);
    false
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
    pub fn is_open(&self) -> bool {
        !self.queue.is_empty()
    }

    pub fn push(&mut self, pending: PendingSchema) {
        self.queue.push_back(pending);
    }

    pub fn ui(&mut self, ctx: &egui::Context) {
        self.poll(ctx);
        let Some(pending) = self.queue.front() else {
            return;
        };
        let request = pending.request.clone();
        let mut load = false;
        let mut skip = false;
        let popup_open = egui::Popup::is_any_open(ctx);
        let focused = ctx.memory(|memory| memory.focused().is_some());
        let ready = matches!(self.schemas, Schemas::Ready(_)) && !self.types.is_empty();
        dialog::modal(ctx, "mcap-schema").show(ctx, |ui| {
            dialog::modal_width(ui);
            dialog::header(ui, "MCAP Schema", &request.file);
            self.files_ui(ui);
            self.channels_ui(ui, &request);
            ui.add_space(4.0);
            self.status_ui(ui, request.channels.len());
            dialog::actions(ui, |ui| {
                load = dialog::primary(ui, ready, "Load")
                    .on_disabled_hover_text("Choose a type for at least one channel first")
                    .clicked();
                skip = dialog::secondary(ui, "Skip")
                    .on_hover_text("Load the file without these channels")
                    .clicked();
            });
        });
        let enter = ctx.input(|input| input.key_pressed(egui::Key::Enter));
        load |= enter && ready && !focused && !popup_open;
        if load {
            self.accept();
        } else if skip || (!popup_open && dialog::escape_pressed(ctx)) {
            self.skip();
        }
    }

    fn files_ui(&mut self, ui: &mut egui::Ui) {
        let picking = self.picker.is_some();
        let mut picked = None;
        ui.horizontal(|ui| {
            ui.label("Add the schema files for these channels.");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                for (label, folder) in [("Add Import Folder...", true), ("Add Files...", false)] {
                    if ui.add_enabled(!picking, egui::Button::new(label)).clicked() {
                        picked = Some(folder);
                    }
                }
            });
        });
        if let Some(folder) = picked {
            self.pick(ui.ctx(), folder);
        }
        if self.files.is_empty() && self.import_dirs.is_empty() {
            return;
        }
        ui.add_space(4.0);
        let width = ui.available_width() - OUTLINE;
        let widths = [width * 0.3, width * 0.7 - REMOVE_WIDTH, REMOVE_WIDTH];
        let mut removed = None;
        dialog::outlined(ui, |ui| {
            dialog::table_header(ui, &widths, &["Schema file", "Location", ""]);
            egui::ScrollArea::vertical()
                .id_salt("mcap_schema_files")
                .max_height(FILES_HEIGHT)
                .show(ui, |ui| {
                    let files = self.files.iter().map(|path| (path, false));
                    let folders = self.import_dirs.iter().map(|path| (path, true));
                    for (index, (path, folder)) in files.chain(folders).enumerate() {
                        ui.push_id(index, |ui| {
                            dialog::table_row(ui, FILE_ROW, &widths, |ui, column| {
                                if path_cell(ui, path, folder, column) {
                                    removed = Some(index);
                                }
                            });
                        });
                    }
                });
        });
        ui.add_space(4.0);
        if let Some(index) = removed {
            match index.checked_sub(self.files.len()) {
                Some(folder) => self.import_dirs.remove(folder),
                None => self.files.remove(index),
            };
            self.reload(ui.ctx());
        }
    }

    fn channels_ui(&mut self, ui: &mut egui::Ui, request: &SchemaRequest) {
        ui.add_space(4.0);
        let free = ui.available_width() - OUTLINE - ENCODING_WIDTH;
        let widths = [free * 0.29, ENCODING_WIDTH, free * 0.31, free * 0.4];
        dialog::outlined(ui, |ui| {
            dialog::table_header(ui, &widths, &["Channel", "Encoding", "Schema name", "Type"]);
            egui::ScrollArea::vertical()
                .id_salt("mcap_schema_channels")
                .max_height(CHANNELS_HEIGHT)
                .show(ui, |ui| {
                    for channel in &request.channels {
                        ui.push_id(channel.id, |ui| {
                            dialog::table_row(ui, CHANNEL_ROW, &widths, |ui, column| {
                                self.channel_cell(ui, channel, column);
                            });
                        });
                    }
                });
        });
    }

    fn channel_cell(&mut self, ui: &mut egui::Ui, channel: &SchemaChannel, column: usize) {
        if column == 3 {
            self.type_combo(ui, channel);
            return;
        }
        let text = match (column, channel.kind) {
            (0, _) => channel.topic.as_str(),
            (1, SchemaKind::Protobuf) => "protobuf",
            (1, SchemaKind::Json) => "JSON",
            _ if channel.schema_name.is_empty() => "-",
            _ => channel.schema_name.as_str(),
        };
        let color = if column == 0 {
            dialog::body_color(ui)
        } else {
            dialog::hint_color(ui)
        };
        ui.add(egui::Label::new(egui::RichText::new(text).color(color)).truncate())
            .on_hover_text(&channel.reason);
    }

    fn type_combo(&mut self, ui: &mut egui::Ui, channel: &SchemaChannel) {
        let names = match &self.schemas {
            Schemas::Ready(schemas) => schemas.names(channel.kind),
            _ => &[],
        };
        let none = match channel.kind {
            _ if !names.is_empty() => "Skip",
            SchemaKind::Protobuf => "Needs a protobuf schema",
            SchemaKind::Json => "Needs a JSON Schema",
        };
        let chosen = self.types.get(&channel.id).cloned();
        let mut next = chosen.clone();
        ui.add_enabled_ui(!names.is_empty(), |ui| {
            egui::ComboBox::from_id_salt("mcap_schema_type")
                .width(ui.available_width())
                .truncate()
                .selected_text(chosen.as_deref().unwrap_or(none))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut next, None, "Skip");
                    for name in names {
                        ui.selectable_value(&mut next, Some(name.clone()), name);
                    }
                });
        });
        if next != chosen {
            match next {
                Some(name) => self.types.insert(channel.id, name),
                None => self.types.remove(&channel.id),
            };
        }
    }

    fn status_ui(&self, ui: &mut egui::Ui, total: usize) {
        let chosen = self.types.len();
        match &self.schemas {
            Schemas::Loading(_) => {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().size(14.4));
                    dialog::hint(ui, "Reading the schema files...");
                });
            }
            Schemas::Failed(error) => {
                egui::ScrollArea::vertical()
                    .id_salt("mcap_schema_error")
                    .max_height(120.0)
                    .show(ui, |ui| dialog::notice(ui, dialog::Tone::Error, error));
            }
            Schemas::None => dialog::notice(
                ui,
                dialog::Tone::Hint,
                "Use .proto files or a compiled descriptor set for protobuf, and JSON Schema files for JSON.",
            ),
            Schemas::Ready(_) if chosen == 0 => dialog::notice(
                ui,
                dialog::Tone::Warn,
                "No channel has a type yet. Choose one, or add the missing schema file.",
            ),
            Schemas::Ready(_) if chosen == total => {
                dialog::notice(ui, dialog::Tone::Ok, "Every channel has a type");
            }
            Schemas::Ready(_) => dialog::notice(
                ui,
                dialog::Tone::Ok,
                &format!("{chosen} of {total} channels have a type, the rest are skipped"),
            ),
        }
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
    use std::thread::JoinHandle;

    use delog_core::identity::SourceId;
    use delog_core::parse_ctl::CancelToken;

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
    fn enter_loads_only_once_a_type_is_chosen() {
        fn press(dialog: &mut SchemaDialog, key: egui::Key) {
            let mut input = egui::RawInput::default();
            input.events.push(egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            });
            let _ = egui::Context::default().run_ui(input, |ui| dialog.ui(ui.ctx()));
        }
        let (_dir, path) = proto(PROTO);
        let mut asked = ask(&[".p.A"]);
        press(&mut asked.dialog, egui::Key::Enter);
        assert_eq!(asked.dialog.queue.len(), 1);
        load(&mut asked.dialog, &path);
        press(&mut asked.dialog, egui::Key::Enter);
        assert!(asked.dialog.queue.is_empty());
        assert!(asked.worker.join().unwrap().is_some());

        let mut asked = ask(&[".p.A"]);
        press(&mut asked.dialog, egui::Key::Escape);
        assert!(asked.dialog.queue.is_empty());
        assert!(asked.worker.join().unwrap().is_none());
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
