mod support;

use std::io::{Cursor, Read};

use delog_core::images::{FrameFormat, FrameRef, ImageTopic};
use delog_parsers::mcap::{
    FrameError, ImportedSchemas, MAX_FRAME_BYTES, SchemaAnswer, SchemaProvider, SchemaRequest,
    read_frame,
};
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
            let read = read_frame(&mut Cursor::new(&file[..]), frame);
            assert_eq!(read, Ok(pixels(i)), "{name} frame {i}");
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

fn info(sequence: u64) -> Vec<u8> {
    encode(
        &pool_from(IMAGES),
        "odd.names.v9.Info",
        &format!("sequence: {sequence} parts {{ id: 1 }}"),
    )
}

fn with_companions(frame_lag: u64, companions: &[(&str, &[u64])]) -> Parsed {
    let pool = pool_from(IMAGES);
    parse(mcap_file(|w| {
        let rows = encode(&pool, "odd.names.v9.Info", "sequence: 1 parts { id: 1 }");
        for (topic, stamps) in companions {
            let ch = proto_channel(w, &pool, topic, "odd.names.v9.Info");
            for &at in *stamps {
                message(w, ch, at + LAG, at, &rows);
            }
        }
        let ch = proto_channel(w, &pool, "/rig/left", "odd.names.v9.Grid");
        for i in 0..4 {
            let t = taken(i);
            let data = encode(&pool, "odd.names.v9.Grid", &grid(t, &pixels(i)));
            message(w, ch, t + frame_lag, t, &data);
        }
    }))
}

fn us(stamps: &[u64]) -> Vec<i64> {
    stamps.iter().map(|ns| (ns / 1000) as i64).collect()
}

#[test]
fn rows_that_share_a_frame_stamp_sit_at_the_capture_time() {
    let edges = [taken(0) - 7 * MS, taken(1), taken(2), taken(3) + PERIOD];
    let parsed = with_companions(LAG, &[("/meta", &edges)]);
    assert_eq!(parsed.topic("rig.left").times, us(&[0, 1, 2, 3].map(taken)));
    assert_eq!(parsed.topic("meta").times, us(&edges));
    assert_eq!(
        parsed.topic("meta").u64s("_log_time_ns"),
        edges.map(|t| Some(t + LAG))
    );
    let range = parsed.summary.time_range.unwrap();
    assert_eq!(range.min_us, us(&[edges[0]])[0]);
    assert_eq!(parsed.summary.row_count, 12);
}

#[test]
fn the_time_range_starts_at_the_first_frame() {
    let parsed = with_companions(LAG, &[]);
    assert_eq!(
        parsed.summary.time_range.unwrap().min_us,
        us(&[taken(0)])[0]
    );
}

#[test]
fn rows_that_only_resemble_frames_keep_their_log_time() {
    let logged = |stamps: &[u64]| us(&stamps.iter().map(|t| t + LAG).collect::<Vec<_>>());
    let off_by_one = [taken(0), taken(1), taken(2) + 1];
    let single = [taken(1)];
    let outside = [taken(3) + SEC, taken(3) + 2 * SEC];
    let meta = [taken(0), taken(1)];
    let parsed = with_companions(
        LAG,
        &[
            ("/near", &off_by_one),
            ("/single", &single),
            ("/outside", &outside),
            ("/meta", &meta),
        ],
    );
    assert_eq!(parsed.topic("near").times, logged(&off_by_one));
    assert_eq!(parsed.topic("single").times, logged(&single));
    assert_eq!(parsed.topic("outside").times, logged(&outside));
    assert_eq!(parsed.topic("meta").times, us(&meta));
    assert_eq!(parsed.topic("meta.parts").times, logged(&meta));
}

#[test]
fn nothing_moves_when_frames_fall_back_to_the_log_time() {
    let meta = [taken(0), taken(1)];
    let parsed = with_companions(5 * SEC, &[("/meta", &meta)]);
    assert_eq!(parsed.topic("meta").times, us(&meta.map(|t| t + LAG)));
    assert_eq!(
        parsed.topic("rig.left").times,
        us(&[0, 1, 2, 3].map(|i| taken(i) + 5 * SEC))
    );
}

#[test]
fn frames_sharing_one_publish_time_still_get_their_own_rows() {
    let pool = pool_from(IMAGES);
    let parsed = parse(mcap_file(|w| {
        let ch = proto_channel(w, &pool, "/rig", "odd.names.v9.Grid");
        for i in 0..3 {
            let data = encode(&pool, "odd.names.v9.Grid", &grid(taken(i), &pixels(i)));
            message(w, ch, taken(i) + LAG, 0, &data);
        }
        let meta = proto_channel(w, &pool, "/meta", "odd.names.v9.Info");
        for i in 0..3 {
            message(w, meta, taken(i) + LAG, 0, &info(1));
        }
    }));
    assert_eq!(parsed.topic("rig").times, us(&[0, 1, 2].map(taken)));
    assert_eq!(
        parsed.topic("meta").times,
        us(&[0, 1, 2].map(|i| taken(i) + LAG))
    );
}

#[test]
fn files_without_images_still_stream_batches_as_they_fill() {
    let pool = pool_from(IMAGES);
    let parsed = parse(mcap_file(|w| {
        let a = proto_channel(w, &pool, "/a", "odd.names.v9.Info");
        let b = proto_channel(w, &pool, "/b", "odd.names.v9.Info");
        let (a_row, b_row) = (info(1), info(2));
        for i in 0..9000 {
            message(w, a, BOOT + i * MS, BOOT, &a_row);
            message(w, b, BOOT + i * MS, BOOT, &b_row);
        }
    }));
    let order: Vec<(&str, usize)> = parsed
        .sink
        .batches
        .iter()
        .map(|b| (b.topic(), b.rows()))
        .collect();
    assert_eq!(order[0], ("a", 8192));
    assert_eq!(order[2], ("b", 8192));
    assert!(images(&parsed).is_empty());
}

struct FailsAt(Cursor<Vec<u8>>, u64);

impl Read for FailsAt {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.0.position() >= self.1 && self.0.position() < self.1 + 200_000 {
            return Err(std::io::Error::other("disk gone"));
        }
        let room = self.1.saturating_sub(self.0.position()) as usize;
        let len = if room == 0 {
            buf.len()
        } else {
            buf.len().min(room)
        };
        self.0.read(&mut buf[..len])
    }
}

impl std::io::Seek for FailsAt {
    fn seek(&mut self, to: std::io::SeekFrom) -> std::io::Result<u64> {
        self.0.seek(to)
    }
}

#[test]
fn a_failing_disk_keeps_the_rows_read_so_far() {
    let file = write_mcap(mcap::WriteOptions::new().compression(None), |w| {
        write_frames(w, 20_000)
    });
    let middle = file.len() as u64 / 2;
    let mut sink = Collect::default();
    let ctl = control(file.len());
    let result = McapParser.parse(
        Box::new(FailsAt(Cursor::new(file), middle)),
        &mut sink,
        &ctl,
    );
    assert!(result.is_err());
    let rows: usize = sink.batches.iter().map(|b| b.rows()).sum();
    assert!(rows >= 8192, "only {rows} rows were kept");
    assert_eq!(
        sink.batches[0].timestamps.value(0),
        (taken(0) / 1000) as i64
    );
}

#[test]
fn bad_frame_locations_are_damaged_not_fatal() {
    use mcap::Compression::{Lz4, Zstd};
    for compression in [Some(Zstd), Some(Lz4), None] {
        let options = mcap::WriteOptions::new().compression(compression);
        let file = write_mcap(options, |w| write_frames(w, 30));
        let good = images(&parse(file.clone()))[0].frames[20];
        let damaged = |file: &[u8], frame: FrameRef| {
            let error = read_frame(&mut Cursor::new(file), &frame).unwrap_err();
            assert!(matches!(error, FrameError::Damaged(_)), "{error:?}");
        };
        let start = good.chunk_start.unwrap();
        damaged(&file[..start as usize + 60], good);
        for (chunk_start, offset) in [
            (Some(start + 1), good.offset),
            (Some(u64::MAX), good.offset),
            (Some(start), u64::MAX),
            (Some(start), u64::MAX - 3),
            (None, u64::MAX),
            (None, file.len() as u64 - 3),
        ] {
            damaged(
                &file,
                FrameRef {
                    chunk_start,
                    offset,
                    ..good
                },
            );
        }
        if compression.is_some() {
            let mut corrupt = file.clone();
            corrupt[start as usize + 60..][..40].fill(0xff);
            damaged(&corrupt, good);
        }
        let huge = FrameRef {
            len: MAX_FRAME_BYTES + 1,
            ..good
        };
        let error = read_frame(&mut Cursor::new(&file[..]), &huge).unwrap_err();
        assert!(matches!(error, FrameError::TooLarge(_)));
    }
}
