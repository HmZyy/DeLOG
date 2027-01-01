use std::collections::HashMap;
use std::ops::Range;

use delog_core::images::{FrameFormat, FrameRef, ImageTopic};
use prost::encoding::{DecodeContext, WireType, decode_key, decode_varint, skip_field};
use prost_reflect::{Kind, MessageDescriptor};

use super::protobuf::MessageTime;
use super::protobuf::decode::Value;
use super::protobuf::element_time::Candidate;
use super::protobuf::plan::TablePlan;

const CLOCK_TOLERANCE_NS: u64 = 1_000_000_000;
const MESSAGE_HEADER: u64 = 22;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordPosition {
    pub chunk_start: Option<u64>,
    pub offset: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameClock {
    Field,
    Publish,
    Log,
}

#[derive(Debug)]
struct RawSlots {
    width: usize,
    height: usize,
    step: usize,
    encoding: usize,
}

#[derive(Debug)]
pub struct ImageShape {
    data: u32,
    raw: Option<RawSlots>,
    stamps: Vec<Candidate>,
}

pub struct RawFrame {
    data: Range<usize>,
    format: FrameFormat,
    stamps: Vec<Option<i64>>,
}

struct Fields {
    data: u32,
    raw: bool,
}

impl Fields {
    fn find(message: &MessageDescriptor) -> Option<Self> {
        let singular = |name: &str, accepts: fn(&Kind) -> bool| {
            message
                .get_field_by_name(name)
                .filter(|field| !field.is_list() && !field.is_map() && accepts(&field.kind()))
        };
        let is_text = |kind: &Kind| matches!(kind, Kind::String);
        let data = singular("data", |kind| matches!(kind, Kind::Bytes))?.number();
        let raw = ["width", "height"]
            .iter()
            .any(|name| message.get_field_by_name(name).is_some());
        if raw {
            for name in ["width", "height", "step"] {
                singular(name, is_integer)?;
            }
            singular("encoding", is_text)?;
        } else {
            singular("format", is_text)?;
        }
        Some(Self { data, raw })
    }
}

impl ImageShape {
    pub fn is_image(message: &MessageDescriptor) -> bool {
        Fields::find(message).is_some()
    }

    pub fn detect(message: &MessageDescriptor, table: &TablePlan) -> Option<Self> {
        let fields = Fields::find(message)?;
        let slot = |name: &str| table.columns.iter().position(|column| column.name == name);
        let raw = if fields.raw {
            Some(RawSlots {
                width: slot("width")?,
                height: slot("height")?,
                step: slot("step")?,
                encoding: slot("encoding")?,
            })
        } else {
            None
        };
        Some(Self {
            data: fields.data,
            raw,
            stamps: table.candidates.clone(),
        })
    }

    pub fn read(&self, message: &[u8], slots: &[Value]) -> Option<RawFrame> {
        let format = match &self.raw {
            None => FrameFormat::Compressed,
            Some(raw) => FrameFormat::Raw {
                width: size(slots[raw.width]),
                height: size(slots[raw.height]),
                step: size(slots[raw.step]),
                encoding: match slots[raw.encoding] {
                    Value::Str { start, end } => {
                        String::from_utf8_lossy(&message[start..end]).into_owned()
                    }
                    _ => String::new(),
                },
            },
        };
        Some(RawFrame {
            data: bytes_range(message, self.data)?,
            format,
            stamps: self
                .stamps
                .iter()
                .map(|stamp| {
                    let ns = stamp.nanos(slots[stamp.slot])?;
                    i64::try_from(ns).ok()
                })
                .collect(),
        })
    }
}

fn is_integer(kind: &Kind) -> bool {
    matches!(
        kind,
        Kind::Int32
            | Kind::Int64
            | Kind::Uint32
            | Kind::Uint64
            | Kind::Sint32
            | Kind::Sint64
            | Kind::Fixed32
            | Kind::Fixed64
            | Kind::Sfixed32
            | Kind::Sfixed64
    )
}

fn size(value: Value) -> u32 {
    match value {
        Value::Int(value) => u32::try_from(value.max(0)).unwrap_or(u32::MAX),
        Value::UInt(value) => u32::try_from(value).unwrap_or(u32::MAX),
        _ => 0,
    }
}

fn bytes_range(message: &[u8], number: u32) -> Option<Range<usize>> {
    let mut rest = message;
    let mut found = 0..0;
    while !rest.is_empty() {
        let (tag, wire) = decode_key(&mut rest).ok()?;
        if tag == number && wire == WireType::LengthDelimited {
            let len = usize::try_from(decode_varint(&mut rest).ok()?).ok()?;
            let start = message.len() - rest.len();
            rest = rest.get(len..)?;
            found = start..start + len;
        } else {
            skip_field(wire, tag, &mut rest, DecodeContext::default()).ok()?;
        }
    }
    Some(found)
}

pub struct IndexedImages {
    pub images: ImageTopic,
    pub clock: FrameClock,
    pub times: Vec<(u64, i64)>,
}

#[derive(Default)]
pub struct FrameIndexer {
    formats: Vec<FrameFormat>,
    known: HashMap<FrameFormat, u16>,
    frames: Vec<(FrameRef, MessageTime)>,
    stamps: Vec<Option<i64>>,
}

impl FrameIndexer {
    pub fn push(&mut self, position: RecordPosition, time: MessageTime, frame: RawFrame) {
        let format = match self.known.get(&frame.format) {
            Some(&format) => format,
            None => {
                let Ok(format) = u16::try_from(self.formats.len()) else {
                    return;
                };
                self.formats.push(frame.format.clone());
                self.known.insert(frame.format, format);
                format
            }
        };
        self.stamps.extend(frame.stamps);
        self.frames.push((
            FrameRef {
                time_us: 0,
                chunk_start: position.chunk_start,
                offset: position.offset + MESSAGE_HEADER + frame.data.start as u64,
                len: u32::try_from(frame.data.len()).unwrap_or(u32::MAX),
                format,
            },
            time,
        ));
    }

    pub fn finish(mut self, topic: &str) -> Option<IndexedImages> {
        if self.frames.is_empty() {
            return None;
        }
        let field = self.field_clock();
        let clock = if field.is_some() {
            FrameClock::Field
        } else if self
            .frames
            .iter()
            .all(|(_, time)| time.publish_ns.abs_diff(time.log_ns) <= CLOCK_TOLERANCE_NS)
        {
            FrameClock::Publish
        } else {
            FrameClock::Log
        };
        let width = self.stamps.len() / self.frames.len();
        for (index, (frame, time)) in self.frames.iter_mut().enumerate() {
            frame.time_us = match field {
                Some(column) => self.stamps[index * width + column]
                    .unwrap_or_default()
                    .div_euclid(1000),
                None if clock == FrameClock::Publish => (time.publish_ns / 1000) as i64,
                None => (time.log_ns / 1000) as i64,
            };
        }
        let times = self
            .frames
            .iter()
            .map(|(frame, time)| (time.publish_ns, frame.time_us))
            .collect();
        self.frames.sort_by_key(|(frame, _)| frame.time_us);
        Some(IndexedImages {
            times,
            images: ImageTopic {
                topic: topic.to_owned(),
                formats: self.formats.into(),
                frames: self.frames.iter().map(|(frame, _)| *frame).collect(),
            },
            clock,
        })
    }

    fn field_clock(&self) -> Option<usize> {
        let width = self.stamps.len() / self.frames.len();
        let fits = |column: &usize| {
            self.frames.iter().enumerate().all(|(index, (_, time))| {
                self.stamps[index * width + column].is_some_and(|stamp| {
                    i128::from(stamp).abs_diff(i128::from(time.log_ns))
                        <= u128::from(CLOCK_TOLERANCE_NS)
                })
            })
        };
        let passing: Vec<usize> = (0..width).filter(fits).collect();
        let first_publish = i128::from(self.frames[0].1.publish_ns);
        passing
            .iter()
            .copied()
            .find(|&column| self.stamps[column].map(i128::from) == Some(first_publish))
            .or_else(|| passing.first().copied())
    }
}
