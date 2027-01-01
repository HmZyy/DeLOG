use std::collections::{BTreeMap, HashMap, HashSet};

use arrow::array::{Int64Array, UInt64Array};
use delog_core::images::ImageTopic;
use delog_core::ingest::ParsedBatch;

use super::images::{FrameClock, IndexedImages};

const PUBLISH_COLUMN: &str = "_publish_time_ns";

pub struct FrameTimes {
    by_publish: HashMap<u64, i64>,
    first: u64,
    last: u64,
}

impl FrameTimes {
    pub fn new(pairs: &[(u64, i64)]) -> Option<Self> {
        let by_publish: HashMap<u64, i64> = pairs.iter().copied().collect();
        if by_publish.len() != pairs.len() {
            return None;
        }
        Some(Self {
            first: *by_publish.keys().min()?,
            last: *by_publish.keys().max()?,
            by_publish,
        })
    }

    pub fn is_companion(&self, batches: &[ParsedBatch]) -> bool {
        let mut matching = 0;
        for publish in batches.iter().filter_map(publish_times) {
            for stamp in publish.values() {
                if self.by_publish.contains_key(stamp) {
                    matching += 1;
                } else if (self.first..=self.last).contains(stamp) {
                    return false;
                }
            }
        }
        matching >= 2
    }

    pub fn retime(&self, mut batch: ParsedBatch) -> ParsedBatch {
        let times = publish_times(&batch).map(|publish| {
            Int64Array::from_iter_values(publish.values().iter().map(|stamp| {
                self.by_publish
                    .get(stamp)
                    .copied()
                    .unwrap_or((stamp / 1000) as i64)
            }))
        });
        if let Some(times) = times {
            batch.timestamps = times;
        }
        batch
    }
}

fn publish_times(batch: &ParsedBatch) -> Option<&UInt64Array> {
    let index = batch.schema.field_index(PUBLISH_COLUMN)?;
    batch.columns.get(index)?.as_any().downcast_ref()
}

#[derive(Default)]
pub struct HeldRows {
    active: bool,
    rows: BTreeMap<u16, Vec<ParsedBatch>>,
    streamed: HashSet<u16>,
    images: Vec<(u16, IndexedImages)>,
}

impl HeldRows {
    pub fn activate(&mut self) {
        self.active = true;
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn push(&mut self, channel: u16, main: Vec<ParsedBatch>) -> Vec<ParsedBatch> {
        if main.is_empty() {
            return main;
        }
        if self.active {
            self.rows.entry(channel).or_default().extend(main);
            return Vec::new();
        }
        self.streamed.insert(channel);
        main
    }

    pub fn add_images(&mut self, channel: u16, images: IndexedImages) {
        self.images.push((channel, images));
    }

    pub fn release(self) -> (Vec<ParsedBatch>, Vec<ImageTopic>) {
        let clocks: Vec<FrameTimes> = self
            .images
            .iter()
            .filter(|(_, images)| images.clock != FrameClock::Log)
            .filter_map(|(_, images)| FrameTimes::new(&images.times))
            .collect();
        let mut out = Vec::new();
        for (channel, mut batches) in self.rows {
            if let Some((_, images)) = self.images.iter().find(|(id, _)| *id == channel) {
                retime_in_order(&mut batches, &images.times);
            } else if !self.streamed.contains(&channel)
                && let Some(clock) = clocks.iter().find(|clock| clock.is_companion(&batches))
            {
                batches = batches.into_iter().map(|b| clock.retime(b)).collect();
            }
            out.extend(batches);
        }
        let topics = self.images.into_iter().map(|(_, i)| i.images).collect();
        (out, topics)
    }
}

fn retime_in_order(batches: &mut [ParsedBatch], times: &[(u64, i64)]) {
    if batches.iter().map(ParsedBatch::rows).sum::<usize>() != times.len() {
        return;
    }
    let mut rest = times.iter().map(|(_, time)| *time);
    for batch in batches {
        batch.timestamps = Int64Array::from_iter_values(rest.by_ref().take(batch.rows()));
    }
}
