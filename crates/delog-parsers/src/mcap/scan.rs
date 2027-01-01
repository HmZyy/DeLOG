use std::collections::BTreeMap;
use std::io::{ErrorKind, SeekFrom};

use delog_core::parse_ctl::ParseCtl;
use mcap::records::{Record, op};

use crate::parser::{ParseError, ReadSeek};

use super::records::{self, ReadError, Records};
use super::ros2;

const FOOTER_PREFIX: [u8; 9] = [op::FOOTER, 20, 0, 0, 0, 0, 0, 0, 0];
const FOOTER_LEN: usize = FOOTER_PREFIX.len() + 20 + mcap::MAGIC.len();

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

pub fn scan(src: &mut dyn ReadSeek, file_len: u64, ctl: &ParseCtl) -> Result<Scan, ParseError> {
    if let Some(scan) = scan_summary(src, file_len, ctl)? {
        return Ok(scan);
    }
    let found = collect(Records::from_start(src, file_len)?, ctl)?;
    Ok(found.into_scan(|counted, _| Some(counted)))
}

fn scan_summary(
    src: &mut dyn ReadSeek,
    file_len: u64,
    ctl: &ParseCtl,
) -> Result<Option<Scan>, ParseError> {
    let Some(footer_at) = file_len.checked_sub(FOOTER_LEN as u64) else {
        return Ok(None);
    };
    src.seek(SeekFrom::Start(footer_at))?;
    let mut footer = [0; FOOTER_LEN];
    match src.read_exact(&mut footer) {
        Err(error) if error.kind() == ErrorKind::UnexpectedEof => return Ok(None),
        read => read?,
    }
    let Some(record) = footer
        .strip_prefix(&FOOTER_PREFIX)
        .and_then(|rest| rest.strip_suffix(mcap::MAGIC))
    else {
        return Ok(None);
    };
    let Ok(Record::Footer(footer)) = records::parse(op::FOOTER, record) else {
        return Ok(None);
    };
    if footer.summary_start == 0 || footer.summary_start >= footer_at {
        return Ok(None);
    }
    let found = collect(Records::at(src, footer.summary_start, file_len)?, ctl)?;
    let Some(stats) = found.stats.as_ref().filter(|_| !found.damaged) else {
        return Ok(None);
    };
    let complete = found.channels.len() == stats.channel_count as usize
        && found
            .channels
            .values()
            .all(|(c, _)| c.schema_id == 0 || found.schemas.contains_key(&c.schema_id));
    if !complete {
        return Ok(None);
    }
    let counts = stats.channel_message_counts.clone();
    let counted = !counts.is_empty() || stats.message_count == 0;
    Ok(Some(found.into_scan(|_, id| {
        counted.then(|| counts.get(&id).copied().unwrap_or(0))
    })))
}

#[derive(Default)]
struct Found {
    schemas: BTreeMap<u16, ScannedSchema>,
    channels: BTreeMap<u16, (mcap::records::Channel, u64)>,
    stats: Option<mcap::records::Statistics>,
    damaged: bool,
}

impl Found {
    fn into_scan(self, messages: impl Fn(u64, u16) -> Option<u64>) -> Scan {
        let channels = self
            .channels
            .into_iter()
            .map(|(id, (channel, counted))| {
                (
                    id,
                    ScannedChannel {
                        schema: self.schemas.get(&channel.schema_id).cloned(),
                        topic: channel.topic,
                        message_encoding: channel.message_encoding,
                        messages: messages(counted, id),
                    },
                )
            })
            .collect();
        Scan { channels }
    }
}

fn collect(mut records: Records<'_>, ctl: &ParseCtl) -> Result<Found, ParseError> {
    let mut found = Found::default();
    let mut index = 0u64;
    while let Some(next) = records.next() {
        if ctl.cancelled_at(index) {
            return Err(ParseError::Cancelled);
        }
        let (opcode, data) = match next {
            Ok(record) => record,
            Err(ReadError::Io(error)) => return Err(error.into()),
            Err(ReadError::Format(_)) => {
                found.damaged = true;
                break;
            }
        };
        match opcode {
            op::MESSAGE => {
                index += 1;
                if let Some(id) = data.first_chunk::<2>()
                    && let Some((_, count)) = found.channels.get_mut(&u16::from_le_bytes(*id))
                {
                    *count += 1;
                }
            }
            op::SCHEMA | op::CHANNEL | op::STATISTICS => match records::parse(opcode, data) {
                Ok(Record::Schema { header, data }) => {
                    found.schemas.insert(
                        header.id,
                        ScannedSchema {
                            name: header.name,
                            encoding: header.encoding,
                            data: data.into_owned(),
                        },
                    );
                }
                Ok(Record::Channel(channel)) => {
                    found.channels.entry(channel.id).or_insert((channel, 0));
                }
                Ok(Record::Statistics(stats)) => found.stats = Some(stats),
                Ok(_) => {}
                Err(_) => {
                    found.damaged = true;
                    break;
                }
            },
            op::DATA_END => break,
            _ => {}
        }
    }
    Ok(found)
}
