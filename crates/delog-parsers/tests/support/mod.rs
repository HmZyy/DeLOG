#![allow(dead_code)]

use std::collections::BTreeMap;
use std::io::Cursor;

use arrow::array::{
    Array, ArrayRef, BooleanArray, Float32Array, Float64Array, Int32Array, Int64Array, StringArray,
    UInt32Array, UInt64Array,
};
use delog_core::diagnostics::Diag;
use delog_core::identity::SourceId;
use delog_core::ingest::{IngestSink, ParseSummary, ParsedBatch, SourceKind};
use delog_core::parse_ctl::{CancelToken, ParseCtl};
use delog_core::schema::TopicSchema;
use delog_parsers::{LogParser, McapParser};
use mcap::records::MessageHeader;
use prost_reflect::prost::Message;
use prost_reflect::{DescriptorPool, DynamicMessage};

pub const PROTO: &str = r#"
syntax = "proto3";
package test.v1;
import "google/protobuf/timestamp.proto";
import "google/protobuf/duration.proto";

enum Mode { MODE_UNSPECIFIED = 0; MODE_AUTO = 1; MODE_MANUAL = 2; }
message Stamp { sfixed64 t_ns = 1; sfixed64 host_rx_ns = 2; uint32 sigma_ns = 3; }
message Vec3 { double x = 1; double y = 2; double z = 3; }
message Sample { Stamp stamp = 1; uint64 sequence = 2; Vec3 gyro = 3; float temperature = 4; }
message Batch { string imu = 1; repeated Sample samples = 2; }
message Nothing {}
message Nav {
  sfixed64 t_meas_ns = 1;
  Vec3 position = 2;
  Mode mode = 3;
  optional double load = 4;
  oneof which { int32 number = 5; string text = 6; Nothing marker = 16; }
  repeated double cov = 7;
  map<string, uint32> tags = 8;
  google.protobuf.Timestamp at = 9;
  google.protobuf.Duration took = 10;
  bytes blob = 11;
  uint64 big = 12;
  repeated Mode modes = 13;
  float gain = 14;
  bool ok = 15;
}
message Image {
  google.protobuf.Timestamp timestamp = 1;
  string frame_id = 2;
  uint32 width = 3;
  uint32 height = 4;
  string encoding = 5;
  bytes data = 6;
}
message Tree { int32 value = 1; Tree left = 2; repeated Tree kids = 3; }
message Core { uint32 id = 1; optional double percent = 2; }
message Cores { repeated Core cores = 1; }
message Track { uint32 id = 1; repeated Vec3 points = 2; repeated int32 hits = 3; }
message Tracks { repeated Track tracks = 1; }
"#;

pub fn pool_from(source: &str) -> DescriptorPool {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("test.proto");
    std::fs::write(&path, source).expect("write proto");
    let set = protox::compile([&path], [dir.path()]).expect("compile proto");
    DescriptorPool::from_file_descriptor_set(set).expect("pool")
}

pub fn pool() -> DescriptorPool {
    pool_from(PROTO)
}

pub fn encode(pool: &DescriptorPool, ty: &str, text: &str) -> Vec<u8> {
    let desc = pool.get_message_by_name(ty).expect("type");
    DynamicMessage::parse_text_format(desc, text)
        .expect("text format")
        .encode_to_vec()
}

pub type Writer = mcap::Writer<Cursor<Vec<u8>>>;

pub fn write_mcap(options: mcap::WriteOptions, build: impl FnOnce(&mut Writer)) -> Vec<u8> {
    let mut writer = options
        .library("delog-test")
        .create(Cursor::new(Vec::new()))
        .expect("writer");
    build(&mut writer);
    writer.finish().expect("finish");
    writer.into_inner().into_inner()
}

pub fn mcap_file(build: impl FnOnce(&mut Writer)) -> Vec<u8> {
    write_mcap(mcap::WriteOptions::new(), build)
}

pub fn channel(
    writer: &mut Writer,
    topic: &str,
    message_encoding: &str,
    schema_name: &str,
    schema_encoding: &str,
    schema: &[u8],
) -> u16 {
    let schema_id = writer
        .add_schema(schema_name, schema_encoding, schema)
        .expect("schema");
    writer
        .add_channel(schema_id, topic, message_encoding, &BTreeMap::new())
        .expect("channel")
}

pub fn proto_channel(writer: &mut Writer, pool: &DescriptorPool, topic: &str, ty: &str) -> u16 {
    channel(
        writer,
        topic,
        "protobuf",
        ty,
        "protobuf",
        &pool.encode_to_vec(),
    )
}

pub fn message(
    writer: &mut Writer,
    channel_id: u16,
    log_time: u64,
    publish_time: u64,
    data: &[u8],
) {
    writer
        .write_to_known_channel(
            &MessageHeader {
                channel_id,
                sequence: 0,
                log_time,
                publish_time,
            },
            data,
        )
        .expect("message");
}

#[derive(Default)]
pub struct Collect {
    pub batches: Vec<ParsedBatch>,
    pub diags: Vec<Diag>,
}

impl IngestSink for Collect {
    fn open_source(&mut self, _key: &str, _kind: SourceKind) -> SourceId {
        SourceId(0)
    }
    fn submit(&mut self, batch: ParsedBatch) {
        self.batches.push(batch);
    }
    fn diagnostic(&mut self, diag: Diag) {
        self.diags.push(diag);
    }
    fn progress(&mut self, _source: SourceId, _frac: f32) {}
    fn close_source(&mut self, _source: SourceId, _summary: ParseSummary) {}
}

pub struct Parsed {
    pub summary: ParseSummary,
    pub sink: Collect,
}

pub fn control(len: usize) -> ParseCtl {
    ParseCtl::new(CancelToken::new(), SourceId(0), len as u64).with_label("test")
}

pub fn parse(bytes: Vec<u8>) -> Parsed {
    let mut sink = Collect::default();
    let ctl = control(bytes.len());
    let summary = McapParser
        .parse(Box::new(Cursor::new(bytes)), &mut sink, &ctl)
        .expect("mcap parse");
    Parsed { summary, sink }
}

impl Parsed {
    pub fn topics(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .sink
            .batches
            .iter()
            .map(|b| b.topic().to_owned())
            .collect();
        names.sort();
        names.dedup();
        names
    }

    pub fn topic(&self, name: &str) -> Topic {
        let batches: Vec<&ParsedBatch> = self
            .sink
            .batches
            .iter()
            .filter(|b| b.topic() == name)
            .collect();
        let first = batches
            .first()
            .unwrap_or_else(|| panic!("no topic `{name}` in {:?}", self.topics()));
        for batch in &batches {
            assert_eq!(batch.schema, first.schema, "one schema per topic");
            assert_eq!(batch.columns.len(), batch.schema.len());
        }
        let mut columns = Vec::new();
        for index in 0..first.columns.len() {
            let parts: Vec<&dyn Array> =
                batches.iter().map(|b| b.columns[index].as_ref()).collect();
            columns.push(arrow::compute::concat(&parts).expect("concat"));
        }
        Topic {
            schema: first.schema.as_ref().clone(),
            times: batches
                .iter()
                .flat_map(|b| b.timestamps.values().iter().copied())
                .collect(),
            columns,
        }
    }

    pub fn codes(&self) -> Vec<&str> {
        self.sink.diags.iter().map(|d| d.code).collect()
    }

    pub fn diag(&self, code: &str) -> &Diag {
        self.sink
            .diags
            .iter()
            .find(|d| d.code == code)
            .unwrap_or_else(|| panic!("no `{code}` in {:?}", self.sink.diags))
    }
}

pub struct Topic {
    pub schema: TopicSchema,
    pub times: Vec<i64>,
    pub columns: Vec<ArrayRef>,
}

macro_rules! typed {
    ($name:ident, $array:ty, $value:ty) => {
        pub fn $name(&self, column: &str) -> Vec<Option<$value>> {
            self.column(column)
                .as_any()
                .downcast_ref::<$array>()
                .unwrap_or_else(|| panic!("`{column}` is {:?}", self.column(column).data_type()))
                .iter()
                .map(|value| value.map(|value| value.to_owned()))
                .collect()
        }
    };
}

impl Topic {
    pub fn names(&self) -> Vec<&str> {
        self.schema
            .fields()
            .iter()
            .map(|f| f.name.as_str())
            .collect()
    }

    pub fn column(&self, name: &str) -> &ArrayRef {
        let index = self
            .schema
            .field_index(name)
            .unwrap_or_else(|| panic!("no column `{name}` in {:?}", self.names()));
        &self.columns[index]
    }

    typed!(i32s, Int32Array, i32);
    typed!(i64s, Int64Array, i64);
    typed!(u32s, UInt32Array, u32);
    typed!(u64s, UInt64Array, u64);
    typed!(f32s, Float32Array, f32);
    typed!(f64s, Float64Array, f64);
    typed!(bools, BooleanArray, bool);
    typed!(strs, StringArray, String);
}
