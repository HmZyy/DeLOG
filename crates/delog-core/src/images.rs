use std::sync::Arc;

use crate::time::TimestampUs;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameRef {
    pub time_us: TimestampUs,
    pub chunk_start: Option<u64>,
    pub offset: u64,
    pub len: u32,
    pub format: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum FrameFormat {
    Raw {
        width: u32,
        height: u32,
        step: u32,
        encoding: String,
    },
    Compressed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageTopic {
    pub topic: String,
    pub formats: Arc<[FrameFormat]>,
    pub frames: Arc<[FrameRef]>,
}

impl ImageTopic {
    pub fn frame_at(&self, t_us: TimestampUs) -> Option<usize> {
        self.frames
            .partition_point(|frame| frame.time_us <= t_us)
            .checked_sub(1)
    }

    pub fn step_from(&self, t_us: TimestampUs, forward: bool) -> Option<usize> {
        if forward {
            let next = self.frames.partition_point(|frame| frame.time_us <= t_us);
            self.frame_at(self.frames.get(next)?.time_us)
        } else {
            self.frames
                .partition_point(|frame| frame.time_us < t_us)
                .checked_sub(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn topic(times: &[i64]) -> ImageTopic {
        ImageTopic {
            topic: "cam".into(),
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
        }
    }

    #[test]
    fn images_frame_at_is_the_latest_frame_not_after_the_time() {
        let images = topic(&[1000, 2000, 2000, 3000]);
        assert_eq!(images.frame_at(999), None);
        assert_eq!(images.frame_at(1000), Some(0));
        assert_eq!(images.frame_at(1999), Some(0));
        assert_eq!(images.frame_at(2000), Some(2));
        assert_eq!(images.frame_at(9999), Some(3));
        assert_eq!(topic(&[]).frame_at(0), None);
    }

    #[test]
    fn images_step_reaches_the_adjacent_frame_time_and_stops_at_the_ends() {
        let images = topic(&[1000, 2000, 2000, 3000]);
        assert_eq!(images.step_from(0, true), Some(0));
        assert_eq!(images.step_from(1000, true), Some(2));
        assert_eq!(images.step_from(3000, true), None);
        assert_eq!(images.step_from(2500, false), Some(2));
        assert_eq!(images.step_from(2000, false), Some(0));
        assert_eq!(images.step_from(1000, false), None);
    }
}
