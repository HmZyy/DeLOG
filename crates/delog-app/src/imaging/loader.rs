use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::File;
use std::io::ErrorKind;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;

use delog_core::identity::{SourceId, TopicId};
use delog_core::images::ImageTopic;
use delog_parsers::mcap::{FrameError, read_frame};

use super::cache::FrameCache;
use super::decode::{Picture, decode};

const WORKERS: usize = 2;
const CACHE_BYTES: usize = 128 * 1024 * 1024;
const PREFETCH: [isize; 6] = [1, -1, 2, 3, -2, 4];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recording {
    pub path: PathBuf,
    pub len: u64,
    pub modified: Option<SystemTime>,
}

impl Recording {
    pub fn of(path: PathBuf, file: &File) -> Option<Self> {
        let meta = file.metadata().ok()?;
        Some(Self {
            path,
            len: meta.len(),
            modified: meta.modified().ok(),
        })
    }

    fn open(&self) -> Result<File, FrameError> {
        let file = File::open(&self.path).map_err(|error| match error.kind() {
            ErrorKind::NotFound => FrameError::Missing,
            _ => FrameError::Damaged(error.to_string()),
        })?;
        if Self::of(self.path.clone(), &file).as_ref() == Some(self) {
            Ok(file)
        } else {
            Err(FrameError::Changed)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FrameKey {
    pub source: SourceId,
    pub topic: TopicId,
    pub index: usize,
}

#[derive(Debug, Clone)]
pub struct FrameJob {
    pub key: FrameKey,
    pub recording: Recording,
    pub images: ImageTopic,
    pub max_side: u32,
}

pub type FrameResult = Result<Arc<Picture>, FrameError>;
pub(crate) type Load = dyn Fn(&FrameJob) -> Result<Picture, FrameError> + Send + Sync;

struct State {
    cache: FrameCache,
    waiting: VecDeque<(u64, FrameJob)>,
    nearby: VecDeque<(u64, FrameJob)>,
    wanted: HashMap<u64, FrameKey>,
    running: HashSet<FrameKey>,
    forgotten: HashSet<SourceId>,
    closed: bool,
}

struct Shared {
    state: Mutex<State>,
    wake: Condvar,
    load: Box<Load>,
    ctx: egui::Context,
}

pub struct FrameLoader {
    shared: Arc<Shared>,
}

impl FrameLoader {
    pub fn new(ctx: egui::Context) -> Self {
        Self::with_load(ctx, Box::new(load))
    }

    pub(crate) fn with_load(ctx: egui::Context, load: Box<Load>) -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                cache: FrameCache::new(CACHE_BYTES),
                waiting: VecDeque::new(),
                nearby: VecDeque::new(),
                wanted: HashMap::new(),
                running: HashSet::new(),
                forgotten: HashSet::new(),
                closed: false,
            }),
            wake: Condvar::new(),
            load,
            ctx,
        });
        for index in 0..WORKERS {
            let shared = Arc::clone(&shared);
            std::thread::Builder::new()
                .name(format!("delog-frames-{index}"))
                .spawn(move || shared.work())
                .expect("spawn frame thread");
        }
        Self { shared }
    }

    pub fn want(&mut self, pane: u64, job: FrameJob) {
        let mut state = self.shared.lock();
        if state.forgotten.contains(&job.key.source) {
            return;
        }
        let known = state.is_known(&job.key);
        let same = state.wanted.insert(pane, job.key) == Some(job.key);
        let is_waiting = |(id, other): &(u64, FrameJob)| *id == pane && other.key == job.key;
        if same && (known || state.waiting.iter().any(is_waiting)) {
            return;
        }
        state.nearby.retain(|(id, _)| *id != pane);
        let slot = state.waiting.iter().position(|(id, _)| *id == pane);
        if !known {
            match slot {
                Some(slot) => state.waiting[slot].1 = job,
                None => state.waiting.push_back((pane, job)),
            }
            drop(state);
            self.shared.wake.notify_all();
            return;
        }
        if let Some(slot) = slot {
            state.waiting.remove(slot);
        }
        if let Some(Ok(picture)) = state.cache.get(&job.key) {
            state.queue_nearby(pane, &job, picture.rgba.len());
        }
        drop(state);
        self.shared.wake.notify_all();
    }

    pub fn get(&self, key: &FrameKey) -> Option<FrameResult> {
        self.shared.lock().cache.get(key)
    }

    pub fn late_frame(&self, key: &FrameKey, shown: usize) -> Option<(usize, Arc<Picture>)> {
        self.shared.lock().cache.newest_between(key, shown)
    }

    pub fn retry(&mut self, key: &FrameKey) {
        self.shared.lock().cache.remove(key);
    }

    pub fn forget(&mut self, source: SourceId) {
        let mut state = self.shared.lock();
        state.forgotten.insert(source);
        state.cache.forget(source);
        state.waiting.retain(|(_, job)| job.key.source != source);
        state.nearby.retain(|(_, job)| job.key.source != source);
        state.wanted.retain(|_, key| key.source != source);
    }
}

impl Drop for FrameLoader {
    fn drop(&mut self) {
        self.shared.lock().closed = true;
        self.shared.wake.notify_all();
    }
}

impl State {
    fn is_known(&self, key: &FrameKey) -> bool {
        self.cache.contains(key) || self.running.contains(key)
    }

    fn take(&mut self) -> Option<FrameJob> {
        while let Some((_, job)) = self.waiting.pop_front().or_else(|| self.nearby.pop_front()) {
            if !self.is_known(&job.key) {
                self.running.insert(job.key);
                return Some(job);
            }
        }
        None
    }

    fn queue_nearby(&mut self, pane: u64, job: &FrameJob, picture_bytes: usize) {
        let room = (CACHE_BYTES / 4 / picture_bytes.max(1)).min(PREFETCH.len());
        for step in &PREFETCH[..room] {
            let Some(index) = job.key.index.checked_add_signed(*step) else {
                continue;
            };
            let key = FrameKey { index, ..job.key };
            if index < job.images.frames.len() && !self.is_known(&key) {
                self.nearby
                    .push_back((pane, FrameJob { key, ..job.clone() }));
            }
        }
    }

    fn finish(&mut self, job: &FrameJob, result: FrameResult) -> bool {
        self.running.remove(&job.key);
        if self.forgotten.contains(&job.key.source) {
            return false;
        }
        let panes: Vec<u64> = self
            .wanted
            .iter()
            .filter(|(_, key)| **key == job.key)
            .map(|(pane, _)| *pane)
            .collect();
        if let Ok(picture) = &result {
            for &pane in &panes {
                self.queue_nearby(pane, job, picture.rgba.len());
            }
        }
        self.cache.insert(job.key, result);
        !panes.is_empty()
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn work(&self) {
        let mut state = self.lock();
        while !state.closed {
            let Some(job) = state.take() else {
                state = self
                    .wake
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner);
                continue;
            };
            drop(state);
            let result = catch_unwind(AssertUnwindSafe(|| (self.load)(&job)))
                .unwrap_or_else(|_| Err(FrameError::Damaged("it could not be decoded".into())))
                .map(Arc::new);
            state = self.lock();
            if state.finish(&job, result) {
                self.ctx.request_repaint();
            }
            self.wake.notify_all();
        }
    }
}

fn load(job: &FrameJob) -> Result<Picture, FrameError> {
    let missing = || FrameError::Damaged("it is not in the frame list".into());
    let frame = job.images.frames.get(job.key.index).ok_or_else(missing)?;
    let format = job.images.formats.get(usize::from(frame.format));
    let data = read_frame(&mut job.recording.open()?, frame)?;
    decode(&data, format.ok_or_else(missing)?, job.max_side)
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::time::{Duration, Instant};

    use delog_core::images::{FrameFormat, FrameRef};

    use super::*;

    const MIB: usize = 1024 * 1024;

    fn images(frames: usize) -> ImageTopic {
        ImageTopic {
            topic: "cam".into(),
            formats: vec![FrameFormat::Raw {
                width: 2,
                height: 2,
                step: 2,
                encoding: "mono8".into(),
            }]
            .into(),
            frames: (0..frames)
                .map(|i| FrameRef {
                    time_us: i as i64,
                    chunk_start: None,
                    offset: i as u64 * 4,
                    len: 4,
                    format: 0,
                })
                .collect(),
        }
    }

    fn job(source: u32, index: usize) -> FrameJob {
        FrameJob {
            key: FrameKey {
                source: SourceId(source),
                topic: TopicId(source),
                index,
            },
            recording: Recording {
                path: PathBuf::new(),
                len: 0,
                modified: None,
            },
            images: images(1000),
            max_side: 64,
        }
    }

    fn picture(bytes: usize) -> Picture {
        Picture {
            width: 1,
            height: 1,
            rgba: vec![0; bytes],
        }
    }

    fn wait_for(what: &str, mut ready: impl FnMut() -> bool) {
        let start = Instant::now();
        while !ready() {
            assert!(start.elapsed() < Duration::from_secs(10), "{what}");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    type Log = Arc<Mutex<Vec<usize>>>;

    fn gated(bytes: usize) -> (FrameLoader, Log, Arc<Mutex<()>>) {
        let gate = Arc::new(Mutex::new(()));
        let log = Log::default();
        let loader = FrameLoader::with_load(egui::Context::default(), {
            let (gate, log) = (gate.clone(), log.clone());
            Box::new(move |job| {
                log.lock().unwrap().push(job.key.index);
                drop(gate.lock().unwrap());
                Ok(picture(bytes))
            })
        });
        (loader, log, gate)
    }

    #[test]
    fn fast_scrubbing_only_loads_the_newest_request() {
        let (mut loader, log, gate) = gated(40 * MIB);
        let held = gate.lock().unwrap();
        for index in [500, 600] {
            loader.want(index as u64, job(0, index));
        }
        wait_for("both workers start", || log.lock().unwrap().len() == 2);
        for index in 0..100 {
            loader.want(1, job(0, index));
        }
        drop(held);
        wait_for("the last frame", || loader.get(&job(0, 99).key).is_some());
        let mut seen = log.lock().unwrap().clone();
        seen.sort_unstable();
        assert_eq!(seen, [99, 500, 600]);
    }

    #[test]
    fn neighbours_are_loaded_ahead_and_behind() {
        let (mut loader, log, _gate) = gated(16);
        loader.want(1, job(0, 50));
        wait_for("neighbours", || log.lock().unwrap().len() == 7);
        let mut seen = log.lock().unwrap().clone();
        assert_eq!(seen[0], 50);
        seen.sort_unstable();
        assert_eq!(seen, [48, 49, 50, 51, 52, 53, 54]);
        loader.want(1, job(0, 51));
        wait_for("one more neighbour", || log.lock().unwrap().len() == 8);
        assert_eq!(log.lock().unwrap()[7], 55);
        loader.want(1, job(0, 0));
        loader.want(1, job(0, 999));
        wait_for("the end", || loader.get(&job(0, 999).key).is_some());
    }

    #[test]
    fn repeating_a_request_does_not_load_it_twice() {
        let (mut loader, log, gate) = gated(40 * MIB);
        let held = gate.lock().unwrap();
        for _ in 0..50 {
            loader.want(1, job(0, 7));
            loader.want(2, job(0, 7));
        }
        wait_for("it starts", || !log.lock().unwrap().is_empty());
        drop(held);
        wait_for("it arrives", || loader.get(&job(0, 7).key).is_some());
        loader.want(1, job(0, 7));
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(*log.lock().unwrap(), [7]);
    }

    #[test]
    fn the_cache_stays_in_budget_and_drops_the_oldest_use() {
        let mut cache = FrameCache::new(CACHE_BYTES);
        let add = |cache: &mut FrameCache, index| {
            cache.insert(job(0, index).key, Ok(Arc::new(picture(30 * MIB))));
            assert!(cache.bytes() <= 128 * MIB);
        };
        for index in 0..4 {
            add(&mut cache, index);
        }
        assert!(cache.get(&job(0, 0).key).is_some());
        add(&mut cache, 4);
        let kept: Vec<usize> = (0..5).filter(|&i| cache.contains(&job(0, i).key)).collect();
        assert_eq!(kept, [0, 2, 3, 4]);
    }

    #[test]
    fn forgetting_a_source_drops_its_pictures_for_good() {
        let (mut loader, log, gate) = gated(40 * MIB);
        loader.want(1, job(0, 1));
        loader.want(2, job(1, 2));
        wait_for("both", || {
            loader.get(&job(0, 1).key).is_some() && loader.get(&job(1, 2).key).is_some()
        });
        let held = gate.lock().unwrap();
        loader.want(1, job(0, 3));
        wait_for("it starts", || log.lock().unwrap().len() == 3);
        loader.forget(SourceId(0));
        drop(held);
        loader.want(1, job(0, 4));
        loader.want(2, job(1, 5));
        wait_for("the other source", || loader.get(&job(1, 5).key).is_some());
        std::thread::sleep(Duration::from_millis(20));
        for index in [1, 3, 4] {
            assert!(loader.get(&job(0, index).key).is_none());
        }
    }

    #[test]
    fn dropping_the_loader_stops_its_threads() {
        let (mut loader, _, _gate) = gated(16);
        loader.want(1, job(0, 1));
        wait_for("it loads", || loader.get(&job(0, 1).key).is_some());
        let shared = Arc::downgrade(&loader.shared);
        drop(loader);
        wait_for("threads end", || shared.upgrade().is_none());
    }

    #[test]
    fn a_crash_while_decoding_is_reported_and_survived() {
        let mut loader = FrameLoader::with_load(
            egui::Context::default(),
            Box::new(|job| {
                assert!(job.key.index != 1, "decoder bug");
                Ok(picture(40 * MIB))
            }),
        );
        for pane in 0..4 {
            loader.want(pane, job(pane as u32, 1));
            let key = job(pane as u32, 1).key;
            wait_for("a report", || {
                matches!(loader.get(&key), Some(Err(FrameError::Damaged(_))))
            });
        }
        loader.want(9, job(0, 2));
        wait_for("still working", || loader.get(&job(0, 2).key).is_some());
    }

    fn recorded(dir: &tempfile::TempDir) -> FrameJob {
        let path = dir.path().join("flight.mcap");
        std::fs::write(&path, [1, 2, 3, 4, 5, 6, 7, 8]).unwrap();
        let recording = Recording::of(path.clone(), &File::open(&path).unwrap()).unwrap();
        FrameJob {
            recording,
            images: images(2),
            ..job(0, 1)
        }
    }

    #[test]
    fn frames_come_from_the_recording_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let job = recorded(&dir);
        let picture = load(&job).unwrap();
        assert_eq!(picture.rgba[..8], [5, 5, 5, 255, 6, 6, 6, 255]);
        std::fs::remove_file(&job.recording.path).unwrap();
        assert_eq!(load(&job), Err(FrameError::Missing));
    }

    #[test]
    fn a_replaced_recording_is_never_shown() {
        let dir = tempfile::tempdir().unwrap();
        let job = recorded(&dir);
        let path = &job.recording.path;
        std::fs::write(path, [9; 9]).unwrap();
        assert_eq!(load(&job), Err(FrameError::Changed));

        let job = recorded(&dir);
        let mut file = File::create(path).unwrap();
        file.write_all(&[9; 8]).unwrap();
        file.set_modified(SystemTime::UNIX_EPOCH).unwrap();
        assert_eq!(load(&job), Err(FrameError::Changed));
    }

    #[test]
    fn a_late_frame_is_the_newest_finished_one_not_yet_shown() {
        let (mut loader, _, _) = gated(CACHE_BYTES / 4 + 1);
        for index in [10, 12, 20] {
            loader.want(1, job(0, index));
            wait_for("the frame", || loader.get(&job(0, index).key).is_some());
        }
        let late = |wanted, shown| {
            let found = loader.late_frame(&job(0, wanted).key, shown);
            found.map(|(index, _)| index)
        };
        assert_eq!(late(19, 9), Some(12));
        assert_eq!(late(12, 9), Some(10));
        assert_eq!(late(900, 9), Some(20), "however far behind it is");
        assert_eq!(late(19, 12), None, "nothing newer than the one on screen");
        assert_eq!(late(5, 18), None, "never a frame from after the playhead");
    }

    #[test]
    fn every_pane_gets_its_turn_while_all_of_them_keep_moving() {
        let (mut loader, log, gate) = gated(CACHE_BYTES / 4 + 1);
        let hold = gate.lock().unwrap();
        loader.want(8, job(8, 0));
        loader.want(9, job(9, 0));
        wait_for("both workers to be busy", || log.lock().unwrap().len() == 2);
        for index in 1..=5 {
            loader.want(1, job(1, index));
            loader.want(2, job(2, index));
        }
        let order = |loader: &FrameLoader| -> Vec<_> {
            let state = loader.shared.lock();
            state
                .waiting
                .iter()
                .map(|(p, j)| (*p, j.key.index))
                .collect()
        };
        assert_eq!(order(&loader), [(1, 5), (2, 5)]);
        loader.shared.lock().waiting.pop_front();
        loader.want(1, job(1, 6));
        loader.want(2, job(2, 6));
        assert_eq!(order(&loader), [(2, 6), (1, 6)]);
        drop(hold);
    }
}
