mod support;

use support::*;

const SEC: u64 = 1_000_000_000;
const BOOT: u64 = 786 * SEC;

fn one(ty: &str, texts: &[&str]) -> Parsed {
    let pool = pool();
    parse(mcap_file(|w| {
        let ch = proto_channel(w, &pool, "/a/b", ty);
        for (i, text) in texts.iter().enumerate() {
            let t = BOOT + i as u64 * SEC / 10;
            message(w, ch, t, t - 5, &encode(&pool, ty, text));
        }
    }))
}

#[test]
fn scalars_nested_messages_and_enums_become_typed_columns() {
    let parsed = one(
        "test.v1.Nav",
        &[
            "t_meas_ns: 786000000123 position { x: 1.5 } mode: MODE_AUTO big: 18446744073709551615 gain: 0.5 ok: true",
        ],
    );
    assert_eq!(parsed.topics(), ["a.b"]);
    let topic = parsed.topic("a.b");
    assert_eq!(topic.times, [786_000_000]);
    assert_eq!(topic.i64s("t_meas_ns"), [Some(786_000_000_123)]);
    assert_eq!(topic.f64s("position.x"), [Some(1.5)]);
    assert_eq!(topic.f64s("position.y"), [Some(0.0)]);
    assert_eq!(topic.i32s("mode"), [Some(1)]);
    assert_eq!(topic.strs("mode_name"), [Some("MODE_AUTO".into())]);
    assert_eq!(topic.u64s("big"), [Some(u64::MAX)]);
    assert_eq!(topic.f32s("gain"), [Some(0.5)]);
    assert_eq!(topic.bools("ok"), [Some(true)]);
}

#[test]
fn message_times_are_kept_in_nanoseconds() {
    let pool = pool();
    let parsed = parse(mcap_file(|w| {
        let ch = proto_channel(w, &pool, "/nav", "test.v1.Vec3");
        message(w, ch, BOOT + 1_234, BOOT + 7, &[]);
    }));
    let topic = parsed.topic("nav");
    assert_eq!(topic.times, [786_000_001]);
    assert_eq!(topic.u64s("_log_time_ns"), [Some(BOOT + 1_234)]);
    assert_eq!(topic.u64s("_publish_time_ns"), [Some(BOOT + 7)]);
}

#[test]
fn presence_follows_proto3_rules() {
    let parsed = one(
        "test.v1.Nav",
        &["", "load: 0 number: 0", "text: \"x\"", "marker {}"],
    );
    let topic = parsed.topic("a.b");
    assert_eq!(topic.i64s("t_meas_ns")[0], Some(0));
    assert_eq!(topic.bools("ok")[0], Some(false));
    assert_eq!(topic.strs("mode_name")[0], Some("MODE_UNSPECIFIED".into()));
    assert_eq!(topic.u64s("blob.size_bytes")[0], Some(0));
    assert_eq!(topic.f64s("position.x")[0], None);
    assert_eq!(topic.i64s("at")[0], None);
    assert_eq!(topic.f64s("load"), [None, Some(0.0), None, None]);
    assert_eq!(topic.i32s("number"), [None, Some(0), None, None]);
    assert_eq!(topic.strs("text"), [None, None, Some("x".into()), None]);
    assert_eq!(topic.bools("marker"), [None, None, None, Some(true)]);
}

#[test]
fn the_last_oneof_member_on_the_wire_wins() {
    let pool = pool();
    let mut data = encode(&pool, "test.v1.Nav", "number: 4");
    data.extend(encode(&pool, "test.v1.Nav", "text: \"late\""));
    let parsed = parse(mcap_file(|w| {
        let ch = proto_channel(w, &pool, "/n", "test.v1.Nav");
        message(w, ch, BOOT, BOOT, &data);
    }));
    let topic = parsed.topic("n");
    assert_eq!(topic.i32s("number"), [None]);
    assert_eq!(topic.strs("text"), [Some("late".into())]);
}

#[test]
fn a_split_submessage_is_merged() {
    let pool = pool();
    let mut data = encode(&pool, "test.v1.Nav", "position { x: 1 }");
    data.extend(encode(&pool, "test.v1.Nav", "position { y: 2 }"));
    let parsed = parse(mcap_file(|w| {
        let ch = proto_channel(w, &pool, "/n", "test.v1.Nav");
        message(w, ch, BOOT, BOOT, &data);
    }));
    let topic = parsed.topic("n");
    assert_eq!(topic.f64s("position.x"), [Some(1.0)]);
    assert_eq!(topic.f64s("position.y"), [Some(2.0)]);
}

#[test]
fn well_known_times_are_single_nanosecond_columns() {
    let parsed = one(
        "test.v1.Nav",
        &[
            "at { seconds: 788 nanos: 367799001 } took { seconds: -1 nanos: -5 }",
            "at { seconds: 253402300799 }",
        ],
    );
    let topic = parsed.topic("a.b");
    assert_eq!(topic.i64s("at"), [Some(788_367_799_001), None]);
    assert_eq!(topic.i64s("took"), [Some(-1_000_000_005), None]);
    let field = topic.schema.field_by_name("at").unwrap();
    assert_eq!(field.unit.as_deref(), Some("ns"));
    assert!(parsed.diag("mcap-time-range").message.contains("`at`"));
}

#[test]
fn repeated_scalars_become_indexed_columns_as_wide_as_the_longest() {
    let parsed = one(
        "test.v1.Nav",
        &["cov: [1, 2]", "", "cov: [3, 4, 5] modes: [MODE_AUTO]"],
    );
    let topic = parsed.topic("a.b");
    assert_eq!(topic.u32s("cov.count"), [Some(2), Some(0), Some(3)]);
    assert_eq!(topic.f64s("cov[0]"), [Some(1.0), None, Some(3.0)]);
    assert_eq!(topic.f64s("cov[2]"), [None, None, Some(5.0)]);
    assert!(topic.schema.field_index("cov[3]").is_none());
    assert_eq!(topic.i32s("modes[0]"), [None, None, Some(1)]);
    assert_eq!(
        topic.strs("modes_name[0]"),
        [None, None, Some("MODE_AUTO".into())]
    );
}

#[test]
fn a_late_wider_row_widens_batches_that_were_already_full() {
    let pool = pool();
    let narrow = encode(&pool, "test.v1.Nav", "cov: [1]");
    let wide = encode(&pool, "test.v1.Nav", "cov: [1, 2, 3, 4]");
    let parsed = parse(mcap_file(|w| {
        let ch = proto_channel(w, &pool, "/n", "test.v1.Nav");
        for i in 0..9000 {
            message(w, ch, BOOT + i * 1000, BOOT + i * 1000, &narrow);
        }
        message(w, ch, BOOT + SEC, BOOT + SEC, &wide);
    }));
    assert!(parsed.sink.batches.len() > 1);
    let column = parsed.topic("n").f64s("cov[3]");
    assert_eq!(column.len(), 9001);
    assert_eq!(column[0], None);
    assert_eq!(column[9000], Some(4.0));
}

#[test]
fn unpacked_and_packed_scalars_decode_the_same() {
    let pool = pool();
    let unpacked: Vec<u8> = [1.0f64, 2.0]
        .iter()
        .flat_map(|v| [&[0x39u8][..], &v.to_le_bytes()].concat())
        .collect();
    let parsed = parse(mcap_file(|w| {
        let ch = proto_channel(w, &pool, "/n", "test.v1.Nav");
        message(w, ch, BOOT, BOOT, &unpacked);
    }));
    let topic = parsed.topic("n");
    assert_eq!(topic.f64s("cov[1]"), [Some(2.0)]);
}

#[test]
fn repeated_scalars_beyond_the_cap_are_cut_and_reported() {
    let values: Vec<String> = (0..300).map(|v| v.to_string()).collect();
    let text = format!("cov: [{}]", values.join(", "));
    let parsed = one("test.v1.Nav", &[&text]);
    let topic = parsed.topic("a.b");
    assert_eq!(topic.u32s("cov.count"), [Some(300)]);
    assert_eq!(topic.f64s("cov[255]"), [Some(255.0)]);
    assert!(topic.schema.field_index("cov[256]").is_none());
    let message = &parsed.diag("mcap-array-cut").message;
    assert!(
        message.contains("`cov`") && message.contains("300"),
        "{message}"
    );
}

fn imu(stamps: &[&[(i64, i64)]], lag: u64) -> Parsed {
    let pool = pool();
    parse(mcap_file(|w| {
        let ch = proto_channel(w, &pool, "/imu", "test.v1.Batch");
        let mut sequence = 0;
        for batch in stamps {
            let mut text = "imu: \"icm\" ".to_owned();
            for (t, rx) in *batch {
                text += &format!(
                    "samples {{ stamp {{ t_ns: {t} host_rx_ns: {rx} }} sequence: {sequence} }} "
                );
                sequence += 1;
            }
            let publish = batch[0].0.max(0) as u64;
            message(
                w,
                ch,
                BOOT + lag,
                publish,
                &encode(&pool, "test.v1.Batch", &text),
            );
        }
    }))
}

#[test]
fn repeated_messages_become_a_child_topic_on_their_own_clock() {
    let b = BOOT as i64;
    let parsed = imu(
        &[
            &[(b, b + 5_000_000), (b + 2_000_500, b + 5_000_000)],
            &[
                (b + 4_000_000, b + 9_000_000),
                (b + 6_000_000, b + 9_000_000),
            ],
        ],
        10_000_000,
    );
    assert_eq!(parsed.topics(), ["imu", "imu.samples"]);
    let parent = parsed.topic("imu");
    assert_eq!(parent.times.len(), 2);
    assert_eq!(parent.strs("imu")[0], Some("icm".into()));
    assert!(parent.names().iter().all(|n| !n.contains("samples")));

    let child = parsed.topic("imu.samples");
    assert_eq!(
        child.times,
        [786_000_000, 786_002_000, 786_004_000, 786_006_000]
    );
    assert_eq!(child.u32s("_index"), [Some(0), Some(1), Some(0), Some(1)]);
    assert_eq!(child.i64s("stamp.t_ns")[1], Some(b + 2_000_500));
    assert_eq!(child.u64s("sequence")[3], Some(3));
    assert_eq!(child.u64s("_log_time_ns")[0], Some(BOOT + 10_000_000));
    let message = &parsed.diag("mcap-element-time").message;
    assert!(message.contains("`stamp.t_ns`"), "{message}");
    assert_eq!(parsed.summary.row_count, 6);
    assert_eq!(parsed.summary.topic_count, 2);
}

#[test]
fn an_element_stamp_on_another_clock_falls_back_to_message_time() {
    let parsed = imu(
        &[&[(5_000, 5_000), (7_000, 5_000)], &[(9_000, 9_000)]],
        10_000_000,
    );
    let child = parsed.topic("imu.samples");
    assert_eq!(child.times, [786_010_000; 3]);
    let message = &parsed.diag("mcap-element-time-fallback").message;
    assert!(message.contains("stamp.t_ns"), "{message}");
}

#[test]
fn one_bad_stamp_sends_the_whole_child_topic_to_message_time() {
    let b = BOOT as i64;
    let parsed = imu(&[&[(b, b), (b + 2_000, b)], &[(0, b + 9_000)]], 10_000);
    assert_eq!(parsed.topic("imu.samples").times, [786_000_010; 3]);
    parsed.diag("mcap-element-time-fallback");
}

#[test]
fn indistinguishable_stamps_are_not_guessed() {
    let pool = pool_from(
        "syntax = \"proto3\"; message E { int64 a_ns = 1; int64 b_ns = 2; } message M { repeated E e = 1; }",
    );
    let parsed = parse(mcap_file(|w| {
        let ch = proto_channel(w, &pool, "/m", "M");
        for i in 0..3u64 {
            let t = BOOT + i * 1_000_000;
            let text = format!("e {{ a_ns: {} b_ns: {} }}", t + 1000, t + 2000);
            message(w, ch, t, t, &encode(&pool, "M", &text));
        }
    }));
    assert_eq!(
        parsed.topic("m.e").times,
        [786_000_000, 786_001_000, 786_002_000]
    );
    let message = &parsed.diag("mcap-element-time-fallback").message;
    assert!(
        message.contains("a_ns") && message.contains("b_ns"),
        "{message}"
    );
}

#[test]
fn elements_without_a_stamp_use_message_time_and_say_so() {
    let parsed = one(
        "test.v1.Cores",
        &["cores { id: 0 } cores { id: 1 percent: 5 }"],
    );
    let child = parsed.topic("a.b.cores");
    assert_eq!(child.times, [786_000_000; 2]);
    assert_eq!(child.f64s("percent"), [None, Some(5.0)]);
    assert_eq!(parsed.topic("a.b").times.len(), 1);
    parsed.diag("mcap-element-time-fallback");
}

#[test]
fn maps_become_key_value_rows() {
    let parsed = one(
        "test.v1.Nav",
        &["tags { key: \"a\" value: 1 } tags { key: \"b\" }"],
    );
    let child = parsed.topic("a.b.tags");
    let mut rows: Vec<_> = child
        .strs("key")
        .into_iter()
        .zip(child.u32s("value"))
        .collect();
    rows.sort();
    assert_eq!(
        rows,
        [(Some("a".into()), Some(1)), (Some("b".into()), Some(0))]
    );
}

#[test]
fn nested_repeated_messages_link_back_to_their_parent_row() {
    let parsed = one(
        "test.v1.Tracks",
        &[
            "tracks { id: 7 points { x: 1 } hits: [4, 5] } tracks { id: 8 points { x: 2 } points { x: 3 } }",
        ],
    );
    let tracks = parsed.topic("a.b.tracks");
    assert_eq!(tracks.u32s("id"), [Some(7), Some(8)]);
    assert_eq!(tracks.i32s("hits[1]"), [Some(5), None]);
    let points = parsed.topic("a.b.tracks.points");
    assert_eq!(points.u32s("_parent_index"), [Some(0), Some(1), Some(1)]);
    assert_eq!(points.u32s("_index"), [Some(0), Some(0), Some(1)]);
    assert_eq!(points.f64s("x"), [Some(1.0), Some(2.0), Some(3.0)]);
}

#[test]
fn recursive_types_stop_at_the_first_repeat_and_are_reported() {
    let parsed = one(
        "test.v1.Tree",
        &["value: 1 left { value: 2 left { value: 3 } } kids { value: 4 }"],
    );
    let topic = parsed.topic("a.b");
    assert_eq!(topic.i32s("value"), [Some(1)]);
    assert!(parsed.diag("mcap-schema-limit").message.contains("`left`"));
}

#[test]
fn image_payloads_become_a_byte_count() {
    let pool = pool();
    let pixels = "\\001".repeat(5000);
    let text = format!(
        "timestamp {{ seconds: 786 }} frame_id: \"cam\" width: 100 height: 50 encoding: \"mono8\" data: \"{pixels}\""
    );
    let parsed = parse(mcap_file(|w| {
        let ch = proto_channel(w, &pool, "/cam0/image", "test.v1.Image");
        message(w, ch, BOOT, BOOT, &encode(&pool, "test.v1.Image", &text));
    }));
    let topic = parsed.topic("cam0.image");
    assert_eq!(topic.u32s("width"), [Some(100)]);
    assert_eq!(topic.strs("encoding"), [Some("mono8".into())]);
    assert_eq!(topic.u64s("data.size_bytes"), [Some(5000)]);
    assert!(topic.schema.field_index("data").is_none());
    let bytes: usize = topic
        .columns
        .iter()
        .map(|c| c.get_array_memory_size())
        .sum();
    assert!(bytes < 5000, "{bytes}");
}

#[test]
fn malformed_messages_are_skipped_whole_and_rate_limited() {
    let pool = pool();
    let good = encode(&pool, "test.v1.Batch", "samples { sequence: 1 }");
    let mut torn = good.clone();
    torn.extend([0x12, 0x7f, 0x01]);
    let parsed = parse(mcap_file(|w| {
        let ch = proto_channel(w, &pool, "/imu", "test.v1.Batch");
        for i in 0..100 {
            message(w, ch, BOOT + i, BOOT, &torn);
        }
        message(w, ch, BOOT + SEC, BOOT, &good);
    }));
    assert_eq!(parsed.topic("imu").times.len(), 1);
    assert_eq!(parsed.topic("imu.samples").times.len(), 1);
    let bad: Vec<_> = parsed
        .sink
        .diags
        .iter()
        .filter(|d| d.code == "mcap-bad-payload")
        .collect();
    assert!(bad.len() <= 2, "{bad:?}");
    assert!(bad.iter().any(|d| d.message.contains("`/imu`")));
    assert!(bad.last().unwrap().message.contains("100"), "{bad:?}");
}

#[test]
fn a_child_topic_never_takes_a_real_channels_name() {
    let pool = pool();
    let parsed = parse(mcap_file(|w| {
        let imu = proto_channel(w, &pool, "/imu", "test.v1.Batch");
        let real = proto_channel(w, &pool, "/imu/samples", "test.v1.Vec3");
        let data = encode(&pool, "test.v1.Batch", "samples { sequence: 1 }");
        message(w, imu, BOOT, BOOT, &data);
        message(w, real, BOOT, BOOT, &[]);
    }));
    assert!(
        parsed
            .topic("imu.samples")
            .schema
            .field_index("x")
            .is_some()
    );
    assert_eq!(parsed.topic("imu.samples#2").u64s("sequence"), [Some(1)]);
}

#[test]
fn mixed_encodings_are_dispatched_per_channel() {
    let pool = pool();
    let parsed = parse(mcap_file(|w| {
        let json = channel(
            w,
            "/json",
            "json",
            "J",
            "jsonschema",
            br#"{"type":"object","properties":{"a":{"type":"integer"}}}"#,
        );
        let proto = proto_channel(w, &pool, "/proto", "test.v1.Vec3");
        let ros = channel(
            w,
            "/ros",
            "cdr",
            "sensor_msgs/msg/Imu",
            "ros2msg",
            b"int32 a",
        );
        let idl = channel(w, "/idl", "cdr", "pkg/msg/T", "ros2idl", b"module x {};");
        let other = channel(w, "/other", "flatbuffer", "F", "flatbuffer", b"x");
        message(w, json, BOOT, BOOT, br#"{"a":3}"#);
        for id in [proto, ros, idl, other] {
            message(w, id, BOOT, BOOT, &[]);
        }
    }));
    assert_eq!(parsed.topics(), ["json", "proto"]);
    assert_eq!(parsed.topic("json").i64s("a"), [Some(3)]);
    let ros: Vec<&str> = parsed
        .sink
        .diags
        .iter()
        .filter(|d| d.code == "mcap-ros2-unsupported")
        .map(|d| d.message.as_str())
        .collect();
    assert_eq!(ros.len(), 2);
    assert!(ros[0].contains("`/ros`") && ros[0].contains("sensor_msgs/msg/Imu"));
    assert!(ros[1].contains("`/idl`") && ros[1].contains("pkg/msg/T"));
    assert!(
        parsed
            .diag("mcap-unsupported-encoding")
            .message
            .contains("`/other`")
    );
    let summary = &parsed.diag("mcap-channels").message;
    assert!(
        summary.contains("1 JSON") && summary.contains("1 protobuf") && summary.contains("2 ROS 2"),
        "{summary}"
    );
}

#[test]
fn headless_parsing_skips_channels_with_an_unusable_schema() {
    let pool = pool();
    let parsed = parse(mcap_file(|w| {
        let good = proto_channel(w, &pool, "/good", "test.v1.Vec3");
        let corrupt = channel(
            w,
            "/corrupt",
            "protobuf",
            "test.v1.Vec3",
            "protobuf",
            &[9; 40],
        );
        let wrong = proto_channel(w, &pool, "/wrong", "test.v1.Missing");
        let none = w
            .add_channel(0, "/none", "protobuf", &Default::default())
            .unwrap();
        for id in [good, corrupt, wrong, none] {
            message(w, id, BOOT, BOOT, &[]);
        }
    }));
    assert_eq!(parsed.topics(), ["good"]);
    for topic in ["`/corrupt`", "`/wrong`", "`/none`"] {
        assert!(
            parsed
                .sink
                .diags
                .iter()
                .any(|d| d.code == "mcap-protobuf-schema" && d.message.contains(topic)),
            "{topic}: {:?}",
            parsed.sink.diags
        );
    }
}

#[test]
fn files_without_a_usable_summary_load_by_linear_scan() {
    let pool = pool();
    let build = |w: &mut Writer| {
        let ch = proto_channel(w, &pool, "/imu", "test.v1.Batch");
        for i in 0..400u64 {
            let text = format!("samples {{ sequence: {i} }}");
            message(
                w,
                ch,
                BOOT + i * 1000,
                BOOT,
                &encode(&pool, "test.v1.Batch", &text),
            );
        }
    };
    let none = write_mcap(
        mcap::WriteOptions::new()
            .emit_summary_records(false)
            .emit_summary_offsets(false),
        build,
    );
    assert_eq!(parse(none).topic("imu.samples").times.len(), 400);

    let mut torn = write_mcap(mcap::WriteOptions::new().chunk_size(Some(1024)), build);
    torn.truncate(torn.len() / 3);
    let parsed = parse(torn);
    let rows = parsed.topic("imu.samples").times.len();
    assert!(rows > 10 && rows < 400, "{rows}");
    parsed.diag("mcap-stream");
}

#[test]
fn the_time_base_is_described_not_assumed_to_be_unix() {
    let base = |log_time: u64| {
        let pool = pool();
        let parsed = parse(mcap_file(|w| {
            let ch = proto_channel(w, &pool, "/v", "test.v1.Vec3");
            message(w, ch, log_time, log_time, &[]);
        }));
        parsed
            .summary
            .source_meta
            .params
            .iter()
            .find(|p| p.name == "mcap.time_base")
            .expect("time base")
            .value
            .clone()
    };
    assert!(base(BOOT).contains("not Unix"), "{}", base(BOOT));
    assert_eq!(base(1_700_000_000 * SEC), "Unix time");
}

#[test]
fn an_unset_publish_time_does_not_widen_the_clock_check() {
    let pool = pool();
    let parsed = parse(mcap_file(|w| {
        let ch = proto_channel(w, &pool, "/imu", "test.v1.Batch");
        let text = "samples { stamp { t_ns: 5000 host_rx_ns: 1 } }";
        message(w, ch, BOOT, 0, &encode(&pool, "test.v1.Batch", text));
    }));
    assert_eq!(parsed.topic("imu.samples").times, [786_000_000]);
}

#[test]
fn a_batch_may_span_the_gap_since_the_previous_message() {
    let pool = pool();
    let b = BOOT as i64;
    let sec = SEC as i64;
    let parsed = parse(mcap_file(|w| {
        let ch = proto_channel(w, &pool, "/imu", "test.v1.Batch");
        for i in 1..4i64 {
            let text: String = (0..10)
                .map(|k| {
                    format!(
                        "samples {{ stamp {{ t_ns: {} }} }} ",
                        b + (i - 1) * 10 * sec + k * sec
                    )
                })
                .collect();
            let log = (b + i * 10 * sec) as u64;
            message(w, ch, log, log, &encode(&pool, "test.v1.Batch", &text));
        }
    }));
    let times = parsed.topic("imu.samples").times;
    assert_eq!(times[0], 786_000_000);
    assert_eq!(times[29], 815_000_000);
}

#[test]
fn decoding_agrees_with_a_reference_decoder_on_mutated_messages() {
    use prost_reflect::{DynamicMessage, Value};

    let pool = pool();
    let desc = pool.get_message_by_name("test.v1.Nav").unwrap();
    let seeds = [
        "t_meas_ns: -5 position { x: 1.5 z: -2 } mode: MODE_MANUAL load: 3 number: -9 cov: [1, 2, 3] big: 77",
        "text: \"h\\303\\251llo\" blob: \"abc\" gain: 1.25 ok: true modes: [MODE_AUTO, MODE_MANUAL] tags { key: \"k\" value: 9 }",
        "at { seconds: 786 nanos: 5 } took { seconds: -3 nanos: -7 } marker {}",
    ];
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let mut payloads = Vec::new();
    for round in 0..6000 {
        let mut data = encode(&pool, "test.v1.Nav", seeds[round % seeds.len()]);
        for _ in 0..next() % 4 {
            let at = next() as usize % data.len();
            match next() % 3 {
                0 => data[at] ^= 1 << (next() % 8),
                1 => data.truncate(at.max(1)),
                _ => data.insert(at, next() as u8),
            }
        }
        payloads.push(data);
    }
    let parsed = parse(mcap_file(|w| {
        let ch = proto_channel(w, &pool, "/n", "test.v1.Nav");
        for (i, data) in payloads.iter().enumerate() {
            message(w, ch, i as u64, 0, data);
        }
    }));
    let topic = parsed.topic("n");
    let rows = topic.u64s("_log_time_ns");
    let accepted: Vec<(usize, DynamicMessage)> = payloads
        .iter()
        .enumerate()
        .filter_map(|(i, data)| {
            Some((
                i,
                DynamicMessage::decode(desc.clone(), data.as_slice()).ok()?,
            ))
        })
        .collect();
    let expected: Vec<Option<u64>> = accepted.iter().map(|(i, _)| Some(*i as u64)).collect();
    assert_eq!(rows, expected);
    assert!(rows.len() > 1000 && rows.len() < 5900, "{}", rows.len());

    let (t, load, number, text, big, gain, ok, count) = (
        topic.i64s("t_meas_ns"),
        topic.f64s("load"),
        topic.i32s("number"),
        topic.strs("text"),
        topic.u64s("big"),
        topic.f32s("gain"),
        topic.bools("ok"),
        topic.u32s("cov.count"),
    );
    let x = topic.f64s("position.x");
    for (row, (_, message)) in accepted.iter().enumerate() {
        let get = |name: &str| message.get_field_by_name(name).unwrap().into_owned();
        let has = |name: &str| message.has_field_by_name(name);
        assert_eq!(t[row], get("t_meas_ns").as_i64());
        assert_eq!(big[row], get("big").as_u64());
        assert_eq!(
            gain[row].map(f32::to_bits),
            get("gain").as_f32().map(f32::to_bits)
        );
        assert_eq!(ok[row], get("ok").as_bool());
        assert_eq!(
            load[row].map(f64::to_bits),
            has("load").then(|| get("load").as_f64().unwrap().to_bits())
        );
        assert_eq!(
            number[row],
            has("number").then(|| get("number").as_i32().unwrap())
        );
        assert_eq!(
            text[row],
            has("text").then(|| get("text").as_str().unwrap().to_owned())
        );
        assert_eq!(count[row], Some(get("cov").as_list().unwrap().len() as u32));
        let expected = match get("position") {
            Value::Message(m) if has("position") => m.get_field_by_name("x").unwrap().as_f64(),
            _ => None,
        };
        assert_eq!(x[row].map(f64::to_bits), expected.map(f64::to_bits));
    }
}

fn explosive_schema(fields: usize, depth: usize) -> String {
    let mut text = "syntax = \"proto3\"; message L0 { int32 v = 1; }\n".to_owned();
    for level in 1..=depth {
        text += &format!("message L{level} {{ ");
        for field in 1..=fields {
            text += &format!("L{} f{field} = {field}; ", level - 1);
        }
        text += "}\n";
    }
    text
}

#[test]
fn a_schema_that_expands_exponentially_is_capped() {
    let pool = pool_from(&explosive_schema(8, 20));
    let parsed = parse(mcap_file(|w| {
        let ch = proto_channel(w, &pool, "/m", "L20");
        message(w, ch, BOOT, BOOT, &[]);
    }));
    assert!(parsed.topic("m").names().len() <= 1030);
    assert!(
        parsed
            .diag("mcap-schema-limit")
            .message
            .contains("1024-column")
    );
}

#[test]
fn child_topics_are_capped() {
    let fields: String = (1..=100)
        .map(|i| format!("repeated E f{i} = {i}; "))
        .collect();
    let pool = pool_from(&format!(
        "syntax = \"proto3\"; message E {{ int32 v = 1; }} message M {{ {fields} }}"
    ));
    let text: String = (1..=100).map(|i| format!("f{i} {{ v: 1 }} ")).collect();
    let parsed = parse(mcap_file(|w| {
        let ch = proto_channel(w, &pool, "/m", "M");
        message(w, ch, BOOT, BOOT, &encode(&pool, "M", &text));
    }));
    assert_eq!(parsed.topics().len(), 65);
    assert!(
        parsed
            .diag("mcap-schema-limit")
            .message
            .contains("64-topic")
    );
}

#[test]
fn a_small_message_cannot_expand_into_unbounded_rows() {
    let fields: String = (1..=1000).map(|i| format!("int64 f{i} = {i}; ")).collect();
    let pool = pool_from(&format!(
        "syntax = \"proto3\"; message E {{ {fields} }} message M {{ repeated E e = 1; }}"
    ));
    let bomb = [0x0a, 0x00].repeat(100_000);
    let parsed = parse(mcap_file(|w| {
        let ch = proto_channel(w, &pool, "/m", "M");
        message(w, ch, BOOT, BOOT, &bomb);
    }));
    assert!(parsed.topics().is_empty());
    assert!(
        parsed
            .diag("mcap-bad-payload")
            .message
            .contains("too many values")
    );
}

#[test]
fn deeply_nested_unknown_groups_are_rejected_not_followed() {
    let pool = pool();
    let data = [0xa3u8, 0x06].repeat(200_000);
    let parsed = parse(mcap_file(|w| {
        let ch = proto_channel(w, &pool, "/m", "test.v1.Vec3");
        message(w, ch, BOOT, BOOT, &data);
    }));
    parsed.diag("mcap-bad-payload");
}

#[test]
fn an_unsupported_syntax_is_reported_as_such() {
    let mut set = prost_reflect::prost_types::FileDescriptorSet {
        file: pool().file_descriptor_protos().cloned().collect(),
    };
    set.file.last_mut().unwrap().syntax = Some("editions".into());
    let schema = prost_reflect::prost::Message::encode_to_vec(&set);
    let parsed = parse(mcap_file(|w| {
        let ch = channel(w, "/m", "protobuf", "test.v1.Vec3", "protobuf", &schema);
        message(w, ch, BOOT, BOOT, &[]);
    }));
    let text = &parsed.diag("mcap-protobuf-schema").message;
    assert!(text.contains("unsupported syntax `editions`"), "{text}");
}
