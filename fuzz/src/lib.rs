//! Asserted property: malformed input is skipped with diagnostics, never a
//! panic, hang, or runaway allocation.

use std::collections::BTreeMap;
use std::io::Cursor;
use std::sync::OnceLock;

use delog_core::diagnostics::Diag;
use delog_core::identity::SourceId;
use delog_core::images::FrameRef;
use delog_core::ingest::{IngestSink, ParseSummary, ParsedBatch, SourceKind};
use delog_core::parse_ctl::{CancelToken, ParseCtl};
use delog_parsers::mavlink::{extract_fields, FrameDecoder};
use delog_parsers::mcap::{read_frame, FrameError};
use delog_parsers::{ArduPilotParser, LogParser, McapParser, TlogParser, ULogParser};

#[derive(Default)]
struct NullSink;

impl IngestSink for NullSink {
    fn open_source(&mut self, _key: &str, _kind: SourceKind) -> SourceId {
        SourceId(0)
    }
    fn submit(&mut self, _batch: ParsedBatch) {}
    fn diagnostic(&mut self, _diag: Diag) {}
    fn progress(&mut self, _source: SourceId, _frac: f32) {}
    fn close_source(&mut self, _source: SourceId, _summary: ParseSummary) {}
}

fn drive(parser: &dyn LogParser, data: &[u8]) {
    let mut sink = NullSink;
    let ctl = ParseCtl::new(CancelToken::new(), SourceId(0), data.len() as u64);
    let _ = parser.parse(Box::new(Cursor::new(data.to_vec())), &mut sink, &ctl);
}

pub fn fuzz_ardupilot(data: &[u8]) {
    drive(&ArduPilotParser, data);
}

pub fn fuzz_ulog(data: &[u8]) {
    drive(&ULogParser, data);
}

pub fn fuzz_mavlink(data: &[u8]) {
    let mut decoder = FrameDecoder::new();
    decoder.push(data);
    while let Some(frame) = decoder.next_frame() {
        if let Some(message) = frame.message.as_ref() {
            let _ = extract_fields(message);
        }
    }
    drive(&TlogParser, data);
}

pub fn fuzz_mcap(data: &[u8]) {
    for (frame, read) in read_images(data) {
        assert!(read.is_err() || read.is_ok_and(|len| len == frame.len as usize));
    }
}

const PROTO: &str = r#"
syntax = "proto3";
message V { double x = 1; float y = 2; }
enum E { A = 0; B = 1; }
message S { sfixed64 t_ns = 1; V v = 2; repeated sint32 n = 3; repeated V w = 4; }
message M {
  repeated S samples = 1;
  oneof o { int32 i = 2; string s = 3; V v = 4; }
  map<string, V> m = 5;
  repeated double c = 6;
  bytes b = 7;
  E e = 8;
  M again = 9;
  optional uint64 u = 10;
}
message I {
  uint32 width = 1;
  uint32 height = 2;
  uint32 step = 3;
  string encoding = 4;
  bytes data = 5;
  sfixed64 t_ns = 6;
}
"#;

fn descriptor() -> &'static [u8] {
    static SET: OnceLock<Vec<u8>> = OnceLock::new();
    SET.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("delog-fuzz-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("m.proto");
        std::fs::write(&path, PROTO).expect("write proto");
        let mut compiler = protox::Compiler::new([&dir]).expect("compiler");
        compiler.open_file(&path).expect("compile");
        let set = compiler.encode_file_descriptor_set();
        let _ = std::fs::remove_dir_all(&dir);
        set
    })
}

pub fn fuzz_mcap_protobuf(data: &[u8]) {
    let options = mcap::WriteOptions::new().compression(None);
    let mut writer = options.create(Cursor::new(Vec::new())).expect("writer");
    let schema = writer
        .add_schema("M", "protobuf", descriptor())
        .expect("schema");
    let channel_id = writer
        .add_channel(schema, "/m", "protobuf", &BTreeMap::new())
        .expect("channel");
    let images = writer
        .add_schema("I", "protobuf", descriptor())
        .expect("schema");
    let image_id = writer
        .add_channel(images, "/i", "protobuf", &BTreeMap::new())
        .expect("channel");
    for (sequence, payload) in data.split(|byte| *byte == 0xff).enumerate() {
        let header = mcap::records::MessageHeader {
            channel_id: if sequence % 2 == 0 {
                channel_id
            } else {
                image_id
            },
            sequence: sequence as u32,
            log_time: sequence as u64 * 1_000_000,
            publish_time: 0,
        };
        writer
            .write_to_known_channel(&header, payload)
            .expect("message");
    }
    writer.finish().expect("finish");
    let file = writer.into_inner().into_inner();
    for (frame, read) in read_images(&file) {
        assert_eq!(read, Ok(frame.len as usize));
    }
}

fn read_images(file: &[u8]) -> Vec<(FrameRef, Result<usize, FrameError>)> {
    let mut sink = NullSink;
    let ctl = ParseCtl::new(CancelToken::new(), SourceId(0), file.len() as u64);
    let Ok(summary) = McapParser.parse(Box::new(Cursor::new(file.to_vec())), &mut sink, &ctl)
    else {
        return Vec::new();
    };
    let images = summary.source_meta.images;
    images
        .iter()
        .flat_map(|topic| topic.frames.iter().take(64))
        .map(|frame| {
            let read = read_frame(&mut Cursor::new(file), frame);
            (*frame, read.map(|data| data.len()))
        })
        .collect()
}
