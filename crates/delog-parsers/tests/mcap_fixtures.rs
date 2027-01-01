mod support;

use std::path::PathBuf;

use support::*;

const BOOT: u64 = 786_000_000_000;
const JSON: &[u8] = br#"{"type":"object","properties":{"a":{"type":"integer"}}}"#;

fn path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/mcap")
        .join(name)
}

fn load(name: &str) -> Parsed {
    parse(std::fs::read(path(name)).expect("fixture"))
}

fn imu(w: &mut Writer, topic: &str, batches: u64) {
    let pool = pool();
    let ch = proto_channel(w, &pool, topic, "test.v1.Batch");
    for batch in 0..batches {
        let first = BOOT + batch * 10_000_000;
        let text: String = (0..5)
            .map(|k| {
                format!(
                    "samples {{ stamp {{ t_ns: {} host_rx_ns: {} }} sequence: {} gyro {{ x: 0.5 }} }} ",
                    first + k * 2_000_000,
                    first + 9_000_000,
                    batch * 5 + k
                )
            })
            .collect();
        let data = encode(&pool, "test.v1.Batch", &format!("imu: \"icm\" {text}"));
        message(w, ch, first + 9_500_000, first, &data);
    }
}

#[test]
#[ignore = "regenerates the committed fixtures"]
fn generate() {
    let pool = pool();
    let save = |name: &str, bytes: Vec<u8>| std::fs::write(path(name), bytes).unwrap();
    std::fs::create_dir_all(path("")).unwrap();

    save(
        "protobuf.mcap",
        mcap_file(|w| {
            let ch = proto_channel(w, &pool, "/nav", "test.v1.Nav");
            for i in 0..10u64 {
                let text = format!(
                    "t_meas_ns: {} position {{ x: {i} }} mode: MODE_AUTO cov: [1, 2, 3] blob: \"abcd\"",
                    BOOT + i
                );
                let t = BOOT + i * 100_000_000;
                message(w, ch, t, t, &encode(&pool, "test.v1.Nav", &text));
            }
        }),
    );
    save("repeated.mcap", mcap_file(|w| imu(w, "/imu", 20)));
    save(
        "mixed.mcap",
        mcap_file(|w| {
            let json = channel(w, "/json", "json", "J", "jsonschema", JSON);
            let proto = proto_channel(w, &pool, "/proto", "test.v1.Vec3");
            let other = channel(w, "/other", "flatbuffer", "F", "flatbuffer", b"x");
            message(w, json, BOOT, BOOT, br#"{"a":3}"#);
            message(w, proto, BOOT, BOOT, &[]);
            message(w, other, BOOT, BOOT, &[1]);
        }),
    );
    for (name, schema) in [
        ("missing_schema.mcap", &b""[..]),
        ("corrupt_schema.mcap", &[9; 40]),
    ] {
        save(
            name,
            mcap_file(|w| {
                let good = proto_channel(w, &pool, "/good", "test.v1.Vec3");
                let bad = channel(w, "/imu", "protobuf", "test.v1.Batch", "protobuf", schema);
                message(w, good, BOOT, BOOT, &[]);
                let data = encode(&pool, "test.v1.Batch", "samples { sequence: 7 }");
                message(w, bad, BOOT, BOOT, &data);
            }),
        );
    }
    save(
        "ros2.mcap",
        mcap_file(|w| {
            let msg = channel(
                w,
                "/imu",
                "cdr",
                "sensor_msgs/msg/Imu",
                "ros2msg",
                b"int32 a",
            );
            let idl = channel(w, "/idl", "cdr", "pkg/msg/T", "ros2idl", b"module pkg {};");
            message(w, msg, BOOT, BOOT, &[0, 1, 0, 0, 1, 0, 0, 0]);
            message(w, idl, BOOT, BOOT, &[0, 1, 0, 0]);
        }),
    );
    let mut torn = write_mcap(mcap::WriteOptions::new().chunk_size(Some(2048)), |w| {
        imu(w, "/imu", 100);
    });
    torn.truncate(torn.len() / 2);
    save("truncated.mcap", torn);
}

#[test]
fn protobuf() {
    let nav = load("protobuf.mcap").topic("nav");
    assert_eq!(nav.times.len(), 10);
    assert_eq!(nav.f64s("position.x")[9], Some(9.0));
    assert_eq!(nav.u64s("blob.size_bytes")[0], Some(4));
}

#[test]
fn repeated_messages() {
    let parsed = load("repeated.mcap");
    assert_eq!(parsed.topic("imu").times.len(), 20);
    let times = parsed.topic("imu.samples").times;
    assert_eq!(times.len(), 100);
    assert!(times.windows(2).all(|pair| pair[1] - pair[0] == 2000));
}

#[test]
fn mixed_encodings() {
    let parsed = load("mixed.mcap");
    assert_eq!(parsed.topics(), ["json", "proto"]);
    parsed.diag("mcap-unsupported-encoding");
}

#[test]
fn missing_and_corrupt_schemas() {
    for name in ["missing_schema.mcap", "corrupt_schema.mcap"] {
        let parsed = load(name);
        assert_eq!(parsed.topics(), ["good"], "{name}");
        assert!(
            parsed
                .diag("mcap-protobuf-schema")
                .message
                .contains("`/imu`")
        );
    }
}

#[test]
fn ros2_channels() {
    let parsed = load("ros2.mcap");
    assert!(parsed.topics().is_empty());
    let codes = parsed.codes();
    assert_eq!(
        codes
            .iter()
            .filter(|c| **c == "mcap-ros2-unsupported")
            .count(),
        2
    );
    parsed.diag("mcap-no-topics");
}

#[test]
fn truncated_file() {
    let parsed = load("truncated.mcap");
    let rows = parsed.topic("imu.samples").times.len();
    assert!(rows > 50 && rows < 500, "{rows}");
    parsed.diag("mcap-stream");
}
