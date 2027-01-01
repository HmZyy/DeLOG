use std::collections::BTreeMap;
use std::io::SeekFrom;

use delog_core::parse_ctl::ParseCtl;
use mcap::records::{Record, op};
use mcap::sans_io::linear_reader::{LinearReadEvent, LinearReader, LinearReaderOptions};
use mcap::sans_io::summary_reader::{SummaryReadEvent, SummaryReader, SummaryReaderOptions};

use crate::parser::{ParseError, ReadSeek};

use super::ros2;

const MIN_RECORD_LIMIT: u64 = 256 * 1024 * 1024;
const MIN_READ: u64 = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelEncoding {
    Json,
    Protobuf,
    Ros2,
    Other,
}

impl ChannelEncoding {
    pub fn classify(message_encoding: &str, schema_encoding: &str) -> Self {
        match message_encoding {
            "json" => Self::Json,
            "protobuf" => Self::Protobuf,
            _ if ros2::is_ros2(message_encoding, schema_encoding) => Self::Ros2,
            _ => Self::Other,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ScannedSchema {
    pub name: String,
    pub encoding: String,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct ScannedChannel {
    pub topic: String,
    pub message_encoding: String,
    pub schema: Option<ScannedSchema>,
    pub messages: Option<u64>,
}

impl ScannedChannel {
    pub fn encoding(&self) -> ChannelEncoding {
        let schema_encoding = self.schema.as_ref().map_or("", |s| s.encoding.as_str());
        ChannelEncoding::classify(&self.message_encoding, schema_encoding)
    }
}

#[derive(Debug, Default)]
pub struct Scan {
    pub channels: BTreeMap<u16, ScannedChannel>,
}

impl Scan {
    pub fn is_json_only(&self) -> bool {
        self.channels
            .values()
            .all(|c| c.encoding() == ChannelEncoding::Json)
    }

    pub fn describe(&self) -> String {
        let count = |kind| {
            self.channels
                .values()
                .filter(|c| c.encoding() == kind)
                .count()
        };
        let parts: Vec<String> = [
            (ChannelEncoding::Json, "JSON"),
            (ChannelEncoding::Protobuf, "protobuf"),
            (ChannelEncoding::Ros2, "ROS 2"),
            (ChannelEncoding::Other, "other"),
        ]
        .into_iter()
        .map(|(kind, label)| (count(kind), label))
        .filter(|(count, _)| *count > 0)
        .map(|(count, label)| format!("{count} {label}"))
        .collect();
        let mut text = format!("{} channel(s): {}", self.channels.len(), parts.join(", "));
        let empty: Vec<String> = self
            .channels
            .values()
            .filter(|c| c.messages == Some(0))
            .map(|c| format!("`{}`", c.topic))
            .collect();
        if !empty.is_empty() {
            text.push_str(&format!("; without messages: {}", empty.join(", ")));
        }
        text
    }
}

pub fn reader(file_len: u64) -> LinearReader {
    let limit = usize::try_from(file_len.max(MIN_RECORD_LIMIT)).unwrap_or(usize::MAX);
    LinearReader::new_with_options(LinearReaderOptions::default().with_record_length_limit(limit))
}

pub fn fill(
    reader: &mut LinearReader,
    src: &mut dyn ReadSeek,
    need: usize,
    bytes_read: &mut u64,
    file_len: u64,
) -> std::io::Result<()> {
    let need = bounded(need, *bytes_read, file_len);
    let written = src.read(reader.insert(need))?;
    *bytes_read = bytes_read.saturating_add(written as u64);
    reader.notify_read(written);
    Ok(())
}

fn bounded(need: usize, pos: u64, file_len: u64) -> usize {
    let left = file_len.saturating_sub(pos).max(MIN_READ);
    need.min(usize::try_from(left).unwrap_or(usize::MAX))
}

pub fn scan(src: &mut dyn ReadSeek, file_len: u64, ctl: &ParseCtl) -> Result<Scan, ParseError> {
    if let Some(scan) = scan_summary(src, file_len)? {
        return Ok(scan);
    }
    src.seek(SeekFrom::Start(0))?;
    scan_records(src, file_len, ctl)
}

fn scan_summary(src: &mut dyn ReadSeek, file_len: u64) -> Result<Option<Scan>, ParseError> {
    let mut reader =
        SummaryReader::new_with_options(SummaryReaderOptions::default().with_file_size(file_len));
    while let Some(event) = reader.next_event() {
        match event {
            Ok(SummaryReadEvent::ReadRequest(need)) => {
                let need = bounded(need, src.stream_position()?, file_len);
                let written = src.read(reader.insert(need))?;
                reader.notify_read(written);
            }
            Ok(SummaryReadEvent::SeekRequest(to)) => reader.notify_seeked(src.seek(to)?),
            Err(_) => return Ok(None),
        }
    }
    let Some(summary) = reader.finish() else {
        return Ok(None);
    };
    let Some(stats) = &summary.stats else {
        return Ok(None);
    };
    if summary.channels.len() != stats.channel_count as usize {
        return Ok(None);
    }
    let counted = !stats.channel_message_counts.is_empty() || stats.message_count == 0;
    let channels = summary
        .channels
        .values()
        .map(|channel| {
            let messages = counted.then(|| {
                stats
                    .channel_message_counts
                    .get(&channel.id)
                    .copied()
                    .unwrap_or(0)
            });
            let schema = channel.schema.as_ref().map(|schema| ScannedSchema {
                name: schema.name.clone(),
                encoding: schema.encoding.clone(),
                data: schema.data.to_vec(),
            });
            (
                channel.id,
                ScannedChannel {
                    topic: channel.topic.clone(),
                    message_encoding: channel.message_encoding.clone(),
                    schema,
                    messages,
                },
            )
        })
        .collect();
    Ok(Some(Scan { channels }))
}

fn scan_records(src: &mut dyn ReadSeek, file_len: u64, ctl: &ParseCtl) -> Result<Scan, ParseError> {
    let mut reader = reader(file_len);
    let mut schemas: BTreeMap<u16, ScannedSchema> = BTreeMap::new();
    let mut channels: BTreeMap<u16, (mcap::records::Channel, u64)> = BTreeMap::new();
    let mut index = 0u64;
    let mut bytes_read = 0u64;
    while let Some(event) = reader.next_event() {
        if ctl.cancelled_at(index) {
            return Err(ParseError::Cancelled);
        }
        match event {
            Ok(LinearReadEvent::ReadRequest(need)) => {
                fill(&mut reader, src, need, &mut bytes_read, file_len)?;
            }
            Ok(LinearReadEvent::Record { opcode, data }) => match opcode {
                op::MESSAGE => {
                    index += 1;
                    if let Some(id) = data.first_chunk::<2>()
                        && let Some((_, count)) = channels.get_mut(&u16::from_le_bytes(*id))
                    {
                        *count += 1;
                    }
                }
                op::SCHEMA | op::CHANNEL => match mcap::parse_record(opcode, data) {
                    Ok(Record::Schema { header, data }) => {
                        schemas.insert(
                            header.id,
                            ScannedSchema {
                                name: header.name,
                                encoding: header.encoding,
                                data: data.into_owned(),
                            },
                        );
                    }
                    Ok(Record::Channel(channel)) => {
                        channels.entry(channel.id).or_insert((channel, 0));
                    }
                    Ok(_) => {}
                    Err(_) => break,
                },
                op::DATA_END => break,
                _ => {}
            },
            Err(_) => break,
        }
    }
    let channels = channels
        .into_iter()
        .map(|(id, (channel, messages))| {
            (
                id,
                ScannedChannel {
                    schema: schemas.get(&channel.schema_id).cloned(),
                    topic: channel.topic,
                    message_encoding: channel.message_encoding,
                    messages: Some(messages),
                },
            )
        })
        .collect();
    Ok(Scan { channels })
}
