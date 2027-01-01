pub(crate) mod cache;
pub(crate) mod decode;
pub(crate) mod loader;

use delog_core::identity::{SourceId, TopicId};
use delog_core::images::ImageTopic;
use delog_core::snapshot::StoreSnapshot;

#[derive(Clone, Copy)]
pub(crate) struct LiveImages<'a> {
    pub images: &'a ImageTopic,
    pub source: SourceId,
    pub offset_us: i64,
}

impl LiveImages<'_> {
    pub fn effective_time(&self, index: usize) -> i64 {
        self.images.frames[index]
            .time_us
            .saturating_add(self.offset_us)
    }

    pub fn frame_at(&self, t_us: i64) -> Option<usize> {
        self.images.frame_at(t_us.saturating_sub(self.offset_us))
    }
}

pub(crate) fn image_topic(
    snapshot: &StoreSnapshot,
    source: SourceId,
    name: &str,
) -> Option<TopicId> {
    let source = snapshot.source(source).filter(|s| !s.entry.removed)?;
    let named = |id: &TopicId| {
        let live = live_images(snapshot, *id);
        live.is_some_and(|live| live.images.topic == name)
    };
    source.topics.iter().copied().find(named)
}

pub(crate) fn live_images(snapshot: &StoreSnapshot, topic: TopicId) -> Option<LiveImages<'_>> {
    let entry = &snapshot.topic(topic).filter(|t| !t.entry.removed)?.entry;
    let source = &snapshot.source(entry.source)?.entry;
    let images = source.meta.images.iter().find(|i| i.topic == entry.name)?;
    (!images.frames.is_empty()).then_some(LiveImages {
        images,
        source: source.id,
        offset_us: source.offset_us,
    })
}
