mod support;

use std::io::{Cursor, Read};

use delog_core::images::{FrameFormat, FrameRef, ImageTopic};
use delog_parsers::mcap::{ImportedSchemas, SchemaAnswer, SchemaProvider, SchemaRequest};
use delog_parsers::{LogParser, McapParser};
use support::*;

const SEC: u64 = 1_000_000_000;
const MS: u64 = 1_000_000;
const BOOT: u64 = 786 * SEC;
const LAG: u64 = 12 * MS;
const PERIOD: u64 = 33 * MS;

const IMAGES: &str = r#"
syntax = "proto3";
package odd.names.v9;
import "google/protobuf/timestamp.proto";
message Grid {
  google.protobuf.Timestamp when = 11;
  uint32 width = 4; uint32 height = 9; string encoding = 2; uint32 step = 7; bytes data = 1;
}
message Packed { google.protobuf.Timestamp when = 1; string format = 2; bytes data = 3; }
message Many { uint32 width = 1; uint32 height = 2; string encoding = 3; uint32 step = 4; repeated bytes data = 5; }
message NoStep { uint32 width = 1; uint32 height = 2; string encoding = 3; bytes data = 4; string format = 5; }
message Texts { string width = 1; uint32 height = 2; string encoding = 3; uint32 step = 4; bytes data = 5; }
message Info { uint32 sequence = 1; float exposure = 2; repeated Part parts = 3; }
message Part { uint32 id = 1; }
"#;

fn pixels(index: usize) -> Vec<u8> {
    (0..64u32)
        .map(|i| (i.wrapping_mul(37) as usize + index * 11) as u8)
        .collect()
}

fn escaped(data: &[u8]) -> String {
    data.iter().map(|b| format!("\\{b:03o}")).collect()
}

fn stamp(ns: u64) -> String {
    format!("when {{ seconds: {} nanos: {} }}", ns / SEC, ns % SEC)
}

fn grid(stamp_ns: u64, data: &[u8]) -> String {
    format!(
        "{} width: 8 height: 8 step: 8 encoding: \"mono8\" data: \"{}\"",
        stamp(stamp_ns),
        escaped(data)
    )
}

fn taken(index: usize) -> u64 {
    BOOT + index as u64 * PERIOD
}

fn write_frames(w: &mut Writer, count: usize) {
    let pool = pool_from(IMAGES);
    let ch = proto_channel(w, &pool, "/rig/left", "odd.names.v9.Grid");
    for i in 0..count {
        let t = taken(i);
        let data = encode(&pool, "odd.names.v9.Grid", &grid(t, &pixels(i)));
        message(w, ch, t + LAG, t, &data);
    }
}

fn images(parsed: &Parsed) -> &[ImageTopic] {
    &parsed.summary.source_meta.images
}

fn stored(file: &[u8], frame: &FrameRef) -> Vec<u8> {
    let content = match frame.chunk_start {
        None => file.to_vec(),
        Some(start) => {
            let start = start as usize;
            assert_eq!(file[start], 0x06, "a chunk record starts here");
            let len = u64::from_le_bytes(file[start + 1..start + 9].try_into().unwrap()) as usize;
            let body = &file[start + 9..file.len().min(start + 9 + len)];
            let mcap::records::Record::Chunk { header, data } =
                mcap::parse_record(0x06, body).expect("chunk")
            else {
                panic!("not a chunk");
            };
            let mut out = Vec::new();
            match header.compression.as_str() {
                "" => out = data.to_vec(),
                "zstd" => out = zstd::decode_all(data.as_ref()).unwrap(),
                "lz4" => {
                    lz4::Decoder::new(data.as_ref())
                        .unwrap()
                        .read_to_end(&mut out)
                        .unwrap();
                }
                other => panic!("{other}"),
            }
            out
        }
    };
    content[frame.offset as usize..][..frame.len as usize].to_vec()
}

#[test]
fn raw_and_compressed_images_are_found_by_shape_alone() {
    let pool = pool_from(IMAGES);
    let file = mcap_file(|w| {
        for (topic, ty, text) in [
            ("/rig/left", "Grid", grid(BOOT, &pixels(0))),
            (
                "/rig/right",
                "Packed",
                format!("{} format: \"jpeg\" data: \"abc\"", stamp(BOOT)),
            ),
            (
                "/many",
                "Many",
                "width: 1 height: 1 step: 1 encoding: \"mono8\" data: \"a\"".into(),
            ),
            (
                "/nostep",
                "NoStep",
                "width: 1 height: 1 encoding: \"mono8\" data: \"a\"".into(),
            ),
            (
                "/texts",
                "Texts",
                "width: \"1\" height: 1 step: 1 encoding: \"mono8\" data: \"a\"".into(),
            ),
        ] {
            let ty = format!("odd.names.v9.{ty}");
            let ch = proto_channel(w, &pool, topic, &ty);
            message(w, ch, BOOT + LAG, BOOT, &encode(&pool, &ty, &text));
        }
    });
    let parsed = parse(file.clone());
    let found = images(&parsed);
    let names: Vec<&str> = found.iter().map(|i| i.topic.as_str()).collect();
    assert_eq!(names, ["rig.left", "rig.right"]);
    assert_eq!(
        found[0].formats.as_ref(),
        [FrameFormat::Raw {
            width: 8,
            height: 8,
            step: 8,
            encoding: "mono8".into()
        }]
    );
    assert_eq!(found[1].formats.as_ref(), [FrameFormat::Compressed]);
    assert_eq!(stored(&file, &found[1].frames[0]), b"abc");
}

#[test]
fn every_container_layout_records_where_the_pixels_are() {
    use mcap::Compression::{Lz4, Zstd};
    let options = mcap::WriteOptions::new;
    for (name, options) in [
        ("zstd", options().compression(Some(Zstd))),
        ("lz4", options().compression(Some(Lz4))),
        ("plain chunks", options().compression(None)),
        ("no chunks", options().use_chunks(false)),
        (
            "no summary",
            options()
                .emit_summary_records(false)
                .emit_summary_offsets(false),
        ),
    ] {
        let file = write_mcap(options.chunk_size(Some(400)), |w| write_frames(w, 12));
        let parsed = parse(file.clone());
        let [topic] = images(&parsed) else {
            panic!("{name}: one image topic");
        };
        assert_eq!(topic.frames.len(), 12, "{name}");
        for (i, frame) in topic.frames.iter().enumerate() {
            assert_eq!(frame.time_us, (taken(i) / 1000) as i64, "{name}");
            assert_eq!(stored(&file, frame), pixels(i), "{name} frame {i}");
            assert_eq!(frame.chunk_start.is_none(), name == "no chunks");
        }
    }
}

fn times_with(stamps: &[u64], publish_ahead: u64) -> Vec<i64> {
    let pool = pool_from(IMAGES);
    let parsed = parse(mcap_file(|w| {
        let ch = proto_channel(w, &pool, "/rig", "odd.names.v9.Grid");
        for (i, &at) in stamps.iter().enumerate() {
            let log = taken(i) + LAG;
            let data = encode(&pool, "odd.names.v9.Grid", &grid(at, &pixels(i)));
            message(w, ch, log, log - publish_ahead, &data);
        }
    }));
    images(&parsed)[0]
        .frames
        .iter()
        .map(|f| f.time_us)
        .collect()
}

#[test]
fn one_clock_times_the_whole_topic() {
    let us = |ns: u64| (ns / 1000) as i64;
    let good = [taken(0), taken(1), taken(2)];
    let one_off = [taken(0), taken(1) + 2 * SEC, taken(2)];
    assert_eq!(times_with(&good, 5 * MS), good.map(us));
    assert_eq!(
        times_with(&one_off, 5 * MS),
        good.map(|t| us(t + LAG - 5 * MS))
    );
    assert_eq!(times_with(&one_off, 3 * SEC), good.map(|t| us(t + LAG)));
}

#[test]
fn a_cut_off_recording_keeps_every_complete_frame() {
    let options = mcap::WriteOptions::new()
        .compression(None)
        .chunk_size(Some(1000));
    let whole = write_mcap(options, |w| write_frames(w, 200));
    let all = images(&parse(whole.clone()))[0].clone();
    let mut kept = Vec::new();
    for cut in [whole.len() / 3, whole.len() / 2] {
        let parsed = parse(whole[..cut].to_vec());
        let topic = &images(&parsed)[0];
        assert!(!topic.frames.is_empty() && topic.frames.len() < 200);
        assert_eq!(topic.frames[..], all.frames[..topic.frames.len()]);
        let needle = pixels(topic.frames.len());
        let next_is_complete = whole[..cut]
            .windows(needle.len())
            .any(|window| window == needle);
        assert!(!next_is_complete, "frame {} was lost", topic.frames.len());
        kept.push(topic.frames.len());
    }
    assert!(kept[0] < kept[1]);
}

struct Import(ImportedSchemas);

impl SchemaProvider for Import {
    fn request(
        &self,
        request: SchemaRequest,
        _ctl: &delog_core::parse_ctl::ParseCtl,
    ) -> Option<SchemaAnswer> {
        Some(SchemaAnswer {
            schemas: self.0.clone(),
            types: request
                .channels
                .iter()
                .map(|c| (c.id, "odd.names.v9.Grid".to_owned()))
                .collect(),
        })
    }
}

#[test]
fn an_imported_schema_reveals_images_too() {
    let dir = tempfile::tempdir().unwrap();
    let proto = dir.path().join("odd.proto");
    std::fs::write(&proto, IMAGES).unwrap();
    let import = Import(ImportedSchemas::load(&[proto], &[]).unwrap());
    let pool = pool_from(IMAGES);
    let file = mcap_file(|w| {
        let ch = channel(w, "/rig", "protobuf", "odd.names.v9.Grid", "protobuf", b"");
        let data = encode(&pool, "odd.names.v9.Grid", &grid(BOOT, &pixels(3)));
        message(w, ch, BOOT + LAG, BOOT, &data);
    });
    let mut sink = Collect::default();
    let ctl = control(file.len());
    let summary = McapParser
        .parse_interactive(
            Box::new(Cursor::new(file.clone())),
            &mut sink,
            &ctl,
            &import,
        )
        .unwrap();
    let topic = &summary.source_meta.images[0];
    assert_eq!(stored(&file, &topic.frames[0]), pixels(3));
}
