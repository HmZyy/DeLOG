use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use delog_core::identity::{SourceEntry, TopicId};
use delog_core::snapshot::StoreSnapshot;
use delog_parsers::mcap::FrameError;
use egui::{Pos2, Rect, Vec2};

use super::{Behavior, DropEdge};
use crate::imaging::loader::{FrameJob, FrameKey, FrameLoader, FrameResult, Recording};
use crate::imaging::{LiveImages, image_topic, live_images};
use crate::plotting::browser::TopicDrag;
use crate::ui::logging::{LogLevel, PendingLog};
use crate::ui::{components, icons};

const MAX_ZOOM: f32 = 100.0;
const KEEP_VISIBLE: f32 = 32.0;
const CAPTION_HEIGHT: f32 = 26.0;
const RETRY: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq)]
struct Target {
    key: FrameKey,
    time_us: i64,
    total: usize,
}

#[derive(Clone)]
struct Shown {
    target: Target,
    size: [u32; 2],
    texture: egui::TextureHandle,
}

impl std::fmt::Debug for Shown {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Shown")
            .field("target", &self.target)
            .field("size", &self.size)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug)]
pub struct ImagePane {
    id: u64,
    pub topic: Option<TopicId>,
    pub topic_name: String,
    pub zoom: f32,
    pub pan: Vec2,
    shown: Option<Shown>,
    loading: bool,
    error: Option<(String, Instant)>,
    logged: Option<String>,
    source_label: Option<String>,
    seen_sources: u32,
}

impl ImagePane {
    pub fn new(topic: Option<TopicId>, name: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            topic,
            topic_name: name.to_owned(),
            zoom: 1.0,
            pan: Vec2::ZERO,
            shown: None,
            loading: false,
            error: None,
            logged: None,
            source_label: None,
            seen_sources: 0,
        }
    }

    pub fn replace(&mut self, topic: TopicId, name: &str) {
        let id = self.id;
        *self = Self::new(Some(topic), name);
        self.id = id;
    }

    pub(super) fn reconnect(&mut self, snapshot: &StoreSnapshot) {
        if let Some(live) = self.topic.and_then(|topic| live_images(snapshot, topic)) {
            let label = snapshot.source(live.source).map(|s| s.entry.label.clone());
            self.source_label = label;
            self.seen_sources = next_source(snapshot);
            return;
        }
        let found: Vec<_> = snapshot
            .sources
            .iter()
            .filter_map(|source| {
                let topic = image_topic(snapshot, source.entry.id, &self.topic_name)?;
                Some((&source.entry, topic))
            })
            .collect();
        let only = |accept: &dyn Fn(&SourceEntry) -> bool| {
            let mut matching = found.iter().filter(|(source, _)| accept(source));
            let (_, topic) = matching.next()?;
            matching.next().is_none().then_some(*topic)
        };
        let previous = self.source_label.as_deref().map(file_label);
        self.topic = only(&|source| source.id.0 >= self.seen_sources)
            .or_else(|| only(&|source| Some(file_label(&source.label)) == previous));
        if self.topic.is_some() {
            self.reconnect(snapshot);
        }
    }

    fn place(&self, area: Rect, size: [u32; 2]) -> Rect {
        let size = Vec2::new(size[0] as f32, size[1] as f32);
        let scale = (area.size() / size).min_elem() * self.zoom;
        Rect::from_center_size(area.center() + self.pan, size * scale)
    }

    fn zoom_at(&mut self, area: Rect, size: [u32; 2], pointer: Pos2, factor: f32) {
        let zoom = (self.zoom * factor).clamp(1.0, MAX_ZOOM);
        let from_center = pointer - area.center();
        self.pan = from_center - (from_center - self.pan) * (zoom / self.zoom);
        self.zoom = zoom;
        self.keep_in_view(area, size);
    }

    fn keep_in_view(&mut self, area: Rect, size: [u32; 2]) {
        if self.zoom <= 1.0 {
            self.fit();
            return;
        }
        let reach = (area.size() + self.place(area, size).size()) / 2.0 - Vec2::splat(KEEP_VISIBLE);
        let reach = reach.max(Vec2::ZERO);
        self.pan = self.pan.clamp(-reach, reach);
    }

    fn fit(&mut self) {
        self.zoom = 1.0;
        self.pan = Vec2::ZERO;
    }

    fn advance(
        &mut self,
        ctx: &egui::Context,
        target: Option<Target>,
        result: Option<FrameResult>,
    ) -> Option<String> {
        self.loading = false;
        let Some(target) = target else {
            self.shown = None;
            self.error = None;
            return None;
        };
        let same_topic =
            |shown: &Shown| (shown.target.key.topic == target.key.topic) && self.error.is_none();
        if !self.shown.as_ref().is_some_and(same_topic) {
            self.shown = None;
        }
        match result {
            None => self.loading = true,
            Some(Ok(picture)) => {
                self.error = None;
                if self.shown.as_ref().is_some_and(|s| s.target == target) {
                    return None;
                }
                let size = [picture.width as usize, picture.height as usize];
                let image = egui::ColorImage::from_rgba_unmultiplied(size, &picture.rgba);
                let options = egui::TextureOptions {
                    magnification: egui::TextureFilter::Nearest,
                    ..egui::TextureOptions::LINEAR
                };
                let texture = match self.shown.take() {
                    Some(mut shown) => {
                        shown.texture.set(image, options);
                        shown.texture
                    }
                    None => ctx.load_texture("image-pane", image, options),
                };
                self.shown = Some(Shown {
                    target,
                    size: [picture.width, picture.height],
                    texture,
                });
            }
            Some(Err(error)) => {
                let text = error.to_string();
                self.shown = None;
                let since = match self.error.take() {
                    Some((old, since)) if old == text => since,
                    _ => Instant::now(),
                };
                self.error = Some((text.clone(), since));
                if self.logged.as_ref() != Some(&text) {
                    let frame = target.key.index + 1;
                    let log = format!("{}, frame {frame}: {text}", self.topic_name);
                    self.logged = Some(text);
                    return Some(log);
                }
            }
        }
        None
    }

    fn load(
        &mut self,
        ctx: &egui::Context,
        frames: &mut FrameLoader,
        live: &LiveImages<'_>,
        target: Target,
        recording: Option<Recording>,
    ) -> Option<String> {
        let Some(recording) = recording else {
            return self.advance(ctx, None, None);
        };
        if self.error.is_none()
            && let Some(shown) = &mut self.shown
            && shown.target.key == target.key
        {
            shown.target = target;
            self.loading = false;
            return None;
        }
        if let Some((_, since)) = &mut self.error
            && self.shown.is_none()
        {
            if since.elapsed() >= RETRY {
                *since = Instant::now();
                if let Some(Err(FrameError::Missing | FrameError::Changed)) =
                    frames.get(&target.key)
                {
                    frames.retry(&target.key);
                }
            }
            ctx.request_repaint_after(RETRY);
        }
        let job = FrameJob {
            key: target.key,
            recording,
            images: live.images.clone(),
            max_side: ctx.input(|i| i.max_texture_side) as u32,
        };
        frames.want(self.id, job);
        let result = frames.get(&target.key);
        if result.is_none()
            && let Some(shown) = &self.shown
            && let Some((index, picture)) = frames.late_frame(&target.key, shown.target.key.index)
        {
            let late = Target {
                key: FrameKey {
                    index,
                    ..target.key
                },
                time_us: live.effective_time(index),
                ..target
            };
            self.advance(ctx, Some(late), Some(Ok(picture)));
        }
        self.advance(ctx, Some(target), result)
    }

    pub(super) fn message(&self) -> Option<String> {
        if let Some((error, _)) = &self.error {
            return Some(error.clone());
        }
        if self.shown.is_some() {
            return None;
        }
        Some(if self.loading {
            "Loading image".to_owned()
        } else if self.topic.is_none() {
            format!("Waiting for {}", self.topic_name)
        } else {
            "No image yet".to_owned()
        })
    }

    fn caption(&self, origin_us: i64) -> Option<String> {
        let shown = self.shown.as_ref()?;
        let seconds = (shown.target.time_us - origin_us) as f64 / 1e6;
        let [width, height] = shown.size;
        Some(format!(
            "frame {} / {}   {seconds:.3} s   {width}x{height}{}",
            shown.target.key.index + 1,
            shown.target.total,
            if self.loading { "   loading" } else { "" }
        ))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TopicDrop {
    pub tile: egui_tiles::TileId,
    pub edge: Option<DropEdge>,
    pub topic: TopicId,
}

pub(super) fn topic_drop_zone<R>(
    ui: &mut egui::Ui,
    window: u64,
    tile: egui_tiles::TileId,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> (R, Option<TopicDrop>) {
    let rect = ui.available_rect_before_wrap();
    let accepted = egui::DragAndDrop::payload::<TopicDrag>(ui.ctx())
        .and_then(|drag| drag.accepted_by(window))
        .filter(|_| ui.rect_contains_pointer(rect));
    let pointer = ui.input(|i| i.pointer.interact_pos());
    let (Some(topic), Some(pointer)) = (accepted, pointer) else {
        return (add_contents(ui), None);
    };
    let edge = DropEdge::from_pos(rect, pointer);
    let released = ui.input(|i| i.pointer.any_released());
    if released {
        egui::DragAndDrop::clear_payload(ui.ctx());
    }
    let contents = add_contents(ui);
    if released {
        return (contents, Some(TopicDrop { tile, edge, topic }));
    }
    let (left, right) = rect.split_left_right_at_fraction(0.5);
    let (top, bottom) = rect.split_top_bottom_at_fraction(0.5);
    let landing = match edge {
        Some(DropEdge::Left) => left,
        Some(DropEdge::Right) => right,
        Some(DropEdge::Top) => top,
        Some(DropEdge::Bottom) => bottom,
        None => rect,
    };
    let stroke = ui.visuals().selection.stroke;
    let kind = egui::StrokeKind::Inside;
    ui.painter().rect_stroke(landing, 2.0, stroke, kind);
    (contents, None)
}

fn file_label(label: &str) -> &str {
    match label.rsplit_once('#') {
        Some((file, copy)) if copy.parse::<u32>().is_ok() => file,
        _ => label,
    }
}

fn next_source(snapshot: &StoreSnapshot) -> u32 {
    let ids = snapshot.sources.iter().map(|source| source.entry.id.0);
    ids.max().map_or(0, |id| id + 1)
}

pub fn image_step_target(
    snapshot: &StoreSnapshot,
    topic: TopicId,
    t_us: i64,
    forward: bool,
) -> i64 {
    live_images(snapshot, topic)
        .and_then(|live| {
            let index = live
                .images
                .step_from(t_us.saturating_sub(live.offset_us), forward)?;
            Some(live.effective_time(index))
        })
        .unwrap_or(t_us)
}

impl Behavior<'_> {
    pub(super) fn image_ui(
        &mut self,
        ui: &mut egui::Ui,
        tile_id: egui_tiles::TileId,
        pane: &mut ImagePane,
    ) -> egui_tiles::UiResponse {
        let _image_pane = self.services.metrics.scope("image_pane");
        let rect = ui.available_rect_before_wrap();
        let response = ui.allocate_rect(rect, egui::Sense::click_and_drag());
        if response.clicked() || response.drag_started() || response.secondary_clicked() {
            self.actions.focus = Some(tile_id);
        }
        self.load_image(ui.ctx(), pane);

        let bar_top = (rect.bottom() - CAPTION_HEIGHT).max(rect.top());
        let (area, bar) = rect.split_top_bottom_at_y(bar_top);
        let painter = ui.painter().with_clip_rect(area.intersect(ui.clip_rect()));
        painter.rect_filled(area, 0.0, ui.visuals().extreme_bg_color);
        if let Some(shown) = &pane.shown {
            let size = shown.size;
            let texture = shown.texture.id();
            if response.double_clicked() {
                pane.fit();
            } else if response.dragged_by(egui::PointerButton::Primary) {
                pane.pan += response.drag_delta();
                pane.keep_in_view(area, size);
            }
            if let Some(pointer) = response.hover_pos().filter(|pos| area.contains(*pos)) {
                let scroll = ui.input(|i| i.smooth_scroll_delta.y);
                if scroll != 0.0 {
                    pane.zoom_at(area, size, pointer, 1.0015_f32.powf(scroll));
                }
            }
            painter.image(
                texture,
                pane.place(area, size),
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                egui::Color32::WHITE,
            );
        }
        if let Some(message) = pane.message() {
            let color = ui.visuals().weak_text_color();
            let font = egui::FontId::proportional(14.0);
            let width = (area.width() - 24.0).max(0.0);
            let galley = painter.layout(message, font, color, width);
            painter.galley(
                area.center() - galley.size() / 2.0,
                galley,
                ui.visuals().weak_text_color(),
            );
        }
        self.caption_ui(ui, tile_id, bar, pane);

        if response.drag_started_by(egui::PointerButton::Middle) {
            egui_tiles::UiResponse::DragStarted
        } else {
            egui_tiles::UiResponse::None
        }
    }

    fn caption_ui(
        &mut self,
        ui: &mut egui::Ui,
        tile_id: egui_tiles::TileId,
        bar: Rect,
        pane: &ImagePane,
    ) {
        let builder = egui::UiBuilder::new()
            .id_salt(("image-caption", tile_id))
            .max_rect(bar.shrink2(Vec2::new(6.0, 0.0)))
            .layout(egui::Layout::right_to_left(egui::Align::Center));
        ui.scope_builder(builder, |ui| {
            if components::icon_button(ui, icons::close(), "Close image", false).clicked() {
                self.actions.close = Some(tile_id);
            }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.add(egui::Label::new(&pane.topic_name).truncate());
                if let Some(caption) = pane.caption(self.services.origin_us) {
                    let text = egui::RichText::new(caption).monospace().weak();
                    ui.add(egui::Label::new(text).truncate());
                }
            });
        });
    }

    fn load_image(&mut self, ctx: &egui::Context, pane: &mut ImagePane) {
        let snapshot = self.services.snapshot;
        if pane.seen_sources == 0 {
            pane.reconnect(snapshot);
        }
        let wanted = pane.topic.and_then(|topic| {
            let live = live_images(snapshot, topic)?;
            let index = live.frame_at(self.services.playhead_us?)?;
            let key = FrameKey {
                source: live.source,
                topic,
                index,
            };
            let target = Target {
                key,
                time_us: live.effective_time(index),
                total: live.images.frames.len(),
            };
            Some((live, target))
        });
        let Some((live, target)) = wanted else {
            pane.advance(ctx, None, None);
            return;
        };
        let recording = self.services.session.recording(live.source);
        let log = pane.load(ctx, self.services.frames, &live, target, recording);
        if let Some(text) = log {
            let log = PendingLog::with_target(LogLevel::Error, "images", text);
            self.actions.logs.push(log);
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Arc;

    use delog_core::identity::{IdentityRegistry, SourceId, SourceMetadata};
    use delog_core::images::{FrameFormat, FrameRef, ImageTopic};

    use super::*;
    use crate::imaging::decode::Picture;

    pub fn add_recording(
        identity: &mut IdentityRegistry,
        label: &str,
        has_images: bool,
    ) -> (SourceId, TopicId) {
        let source = identity.add_source(label);
        let topic = identity.add_topic(source, "cam.image").unwrap();
        let images = has_images.then(|| ImageTopic {
            topic: "cam.image".into(),
            formats: vec![FrameFormat::Compressed].into(),
            frames: vec![FrameRef {
                time_us: 0,
                chunk_start: None,
                offset: 0,
                len: 1,
                format: 0,
            }]
            .into(),
        });
        let meta = SourceMetadata {
            images: images.into_iter().collect(),
            ..SourceMetadata::default()
        };
        identity.set_source_metadata(source, meta);
        (source, topic)
    }

    pub fn snapshot_of(identity: &IdentityRegistry) -> StoreSnapshot {
        StoreSnapshot::from_registry(identity, [], 0).unwrap()
    }

    pub fn image_snapshot(offset_us: i64, times: &[i64]) -> (StoreSnapshot, TopicId) {
        let mut identity = IdentityRegistry::new();
        let source = identity.add_source("flight");
        let topic = identity.add_topic(source, "cam.image").unwrap();
        identity.set_source_offset_us(source, offset_us);
        identity.set_source_metadata(
            source,
            SourceMetadata {
                images: vec![ImageTopic {
                    topic: "cam.image".into(),
                    formats: vec![FrameFormat::Compressed].into(),
                    frames: times
                        .iter()
                        .map(|&time_us| FrameRef {
                            time_us,
                            chunk_start: None,
                            offset: 0,
                            len: 0,
                            format: 0,
                        })
                        .collect(),
                }],
                ..SourceMetadata::default()
            },
        );
        (
            StoreSnapshot::from_registry(&identity, [], 0).unwrap(),
            topic,
        )
    }

    fn target(index: usize) -> Target {
        Target {
            key: FrameKey {
                source: SourceId(0),
                topic: TopicId(0),
                index,
            },
            time_us: 1_000_000 + index as i64 * 33_333,
            total: 4351,
        }
    }

    fn picture(width: u32, height: u32) -> Option<FrameResult> {
        Some(Ok(Arc::new(Picture {
            width,
            height,
            rgba: vec![7; (width * height * 4) as usize],
        })))
    }

    fn pane() -> ImagePane {
        ImagePane::new(Some(TopicId(0)), "cam.image")
    }

    #[test]
    fn steps_land_exactly_on_frame_times_and_stop_at_the_ends() {
        let (snapshot, topic) = image_snapshot(500, &[1000, 2000, 3000]);
        let step = |t, forward| image_step_target(&snapshot, topic, t, forward);
        assert_eq!(step(1500, true), 2500);
        assert_eq!(step(2499, true), 2500);
        assert_eq!(step(2501, false), 2500);
        assert_eq!(step(2500, false), 1500);
        assert_eq!(step(3500, true), 3500);
        assert_eq!(step(4000, true), 4000);
        assert_eq!(step(1500, false), 1500);
        assert_eq!(step(0, true), 1500);
        let unknown = TopicId(99);
        assert_eq!(image_step_target(&snapshot, unknown, 42, true), 42);
    }

    #[test]
    fn the_picture_fits_centred_with_its_proportions() {
        let area = Rect::from_min_size(Pos2::new(10.0, 20.0), Vec2::new(800.0, 800.0));
        let rect = pane().place(area, [640, 400]);
        assert_eq!(rect.size(), Vec2::new(800.0, 500.0));
        assert_eq!(rect.center(), area.center());
    }

    #[test]
    fn zooming_keeps_the_pixel_under_the_pointer() {
        let area = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 800.0));
        let mut pane = pane();
        let pointer = Pos2::new(300.0, 350.0);
        let under = |pane: &ImagePane| {
            let rect = pane.place(area, [640, 400]);
            (pointer - rect.min) / rect.size()
        };
        let before = under(&pane);
        for factor in [1.5, 2.0, 0.8, 3.0] {
            pane.zoom_at(area, [640, 400], pointer, factor);
            assert!((under(&pane) - before).length() < 1e-4);
        }
        assert!(pane.zoom > 7.0);
        for _ in 0..50 {
            pane.zoom_at(area, [640, 400], pointer, 2.0);
        }
        assert_eq!(pane.zoom, MAX_ZOOM);
        for _ in 0..50 {
            pane.zoom_at(area, [640, 400], pointer, 0.5);
        }
        assert_eq!((pane.zoom, pane.pan), (1.0, Vec2::ZERO));
        pane.zoom_at(area, [640, 400], pointer, 4.0);
        pane.fit();
        assert_eq!((pane.zoom, pane.pan), (1.0, Vec2::ZERO));
    }

    #[test]
    fn the_caption_names_the_frame_on_screen_while_the_next_one_loads() {
        let ctx = egui::Context::default();
        let mut pane = pane();
        assert_eq!(pane.advance(&ctx, Some(target(0)), None), None);
        assert_eq!(pane.message().as_deref(), Some("Loading image"));
        pane.advance(&ctx, Some(target(2175)), picture(8, 4));
        let caption = pane.caption(1_000_000).unwrap();
        assert_eq!(caption, "frame 2176 / 4351   72.499 s   8x4");
        pane.advance(&ctx, Some(target(2176)), None);
        assert_eq!(
            pane.caption(1_000_000).unwrap(),
            format!("{caption}   loading")
        );
        assert_eq!(pane.message(), None);
        pane.advance(&ctx, Some(target(2176)), picture(8, 4));
        assert!(
            pane.caption(1_000_000)
                .unwrap()
                .starts_with("frame 2177 / 4351 ")
        );
    }

    #[test]
    fn before_the_first_frame_nothing_is_shown() {
        let ctx = egui::Context::default();
        let mut pane = pane();
        pane.advance(&ctx, Some(target(0)), picture(8, 4));
        pane.advance(&ctx, None, None);
        assert_eq!(pane.message().as_deref(), Some("No image yet"));
        assert_eq!(pane.caption(0), None);
    }

    #[test]
    fn each_error_is_shown_and_logged_once() {
        let ctx = egui::Context::default();
        let mut pane = pane();
        pane.advance(&ctx, Some(target(0)), picture(8, 4));
        for error in [
            FrameError::Missing,
            FrameError::Changed,
            FrameError::Damaged("it has no data".into()),
            FrameError::Unsupported("yuv422".into()),
            FrameError::TooLarge("5000x4000".into()),
        ] {
            let text = error.to_string();
            let log = pane.advance(&ctx, Some(target(1)), Some(Err(error.clone())));
            assert_eq!(log, Some(format!("cam.image, frame 2: {text}")));
            assert_eq!(pane.message(), Some(text));
            assert_eq!(pane.caption(0), None, "a stale picture is not left behind");
            for _ in 0..5 {
                let again = pane.advance(&ctx, Some(target(2)), Some(Err(error.clone())));
                assert_eq!(again, None);
            }
        }
        pane.advance(&ctx, Some(target(3)), picture(8, 4));
        assert_eq!(pane.message(), None);
    }

    #[test]
    fn a_picture_is_uploaded_once_per_frame() {
        let ctx = egui::Context::default();
        let mut pane = pane();
        let uploads = |ctx: &egui::Context| {
            ctx.tex_manager()
                .write()
                .take_delta()
                .set
                .iter()
                .filter(|(_, delta)| delta.image.size() == [8, 4])
                .count()
        };
        for _ in 0..5 {
            pane.advance(&ctx, Some(target(1)), picture(8, 4));
        }
        assert_eq!(uploads(&ctx), 1);
        pane.advance(&ctx, Some(target(2)), picture(8, 4));
        assert_eq!(uploads(&ctx), 1);
    }

    fn recording() -> Recording {
        Recording {
            path: "flight.mcap".into(),
            len: 0,
            modified: None,
        }
    }

    fn target_of(live: &LiveImages<'_>, topic: TopicId, index: usize) -> Target {
        Target {
            key: FrameKey {
                source: live.source,
                topic,
                index,
            },
            time_us: live.effective_time(index),
            total: live.images.frames.len(),
        }
    }

    #[test]
    fn paused_panes_settle_even_when_their_pictures_do_not_fit_the_cache_together() {
        use std::sync::atomic::AtomicUsize;

        const PANES: usize = 9;
        let times: Vec<i64> = (0..PANES as i64).collect();
        let (snapshot, topic) = image_snapshot(0, &times);
        let live = live_images(&snapshot, topic).unwrap();
        let loads = Arc::new(AtomicUsize::new(0));
        let ctx = egui::Context::default();
        let mut frames = FrameLoader::with_load(ctx.clone(), {
            let loads = loads.clone();
            Box::new(move |_| {
                loads.fetch_add(1, Ordering::Relaxed);
                Ok(Picture {
                    width: 2048,
                    height: 2048,
                    rgba: vec![0; 2048 * 2048 * 4],
                })
            })
        });
        let mut panes: Vec<_> = (0..PANES).map(|_| pane()).collect();
        let mut round = |panes: &mut Vec<ImagePane>| {
            for (index, pane) in panes.iter_mut().enumerate() {
                let target = target_of(&live, topic, index);
                pane.load(&ctx, &mut frames, &live, target, Some(recording()));
            }
            std::thread::sleep(Duration::from_millis(1));
        };
        let started = Instant::now();
        while panes.iter().any(|pane| pane.shown.is_none()) {
            assert!(started.elapsed() < Duration::from_secs(20));
            round(&mut panes);
        }
        for _ in 0..30 {
            round(&mut panes);
        }
        let settled = loads.load(Ordering::Relaxed);
        for _ in 0..30 {
            round(&mut panes);
        }
        assert_eq!(loads.load(Ordering::Relaxed), settled);
        for pane in &panes {
            assert!(!pane.caption(0).unwrap().ends_with("loading"));
        }
    }

    #[test]
    fn closing_a_recording_is_not_reported_as_a_missing_file() {
        let (snapshot, topic) = image_snapshot(0, &[0]);
        let live = live_images(&snapshot, topic).unwrap();
        let ctx = egui::Context::default();
        let mut frames = FrameLoader::new(ctx.clone());
        let mut pane = pane();
        pane.advance(&ctx, Some(target_of(&live, topic, 0)), picture(8, 4));
        let target = target_of(&live, topic, 0);
        assert_eq!(pane.load(&ctx, &mut frames, &live, target, None), None);
        assert_eq!(pane.message().as_deref(), Some("No image yet"));
    }
}
