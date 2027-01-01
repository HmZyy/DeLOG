mod support;

use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::Mutex;

use delog_core::identity::SourceId;
use delog_core::parse_ctl::{CancelToken, ParseCtl};
use delog_parsers::mcap::{ProtoSchemas, SchemaAnswer, SchemaProvider, SchemaRequest};
use delog_parsers::{LogParser, McapParser, ParseError};
use support::*;

const BOOT: u64 = 786_000_000_000;

type Reply = Box<dyn Fn(&SchemaRequest) -> Option<SchemaAnswer> + Send + Sync>;

struct Provider {
    requests: Mutex<Vec<SchemaRequest>>,
    reply: Reply,
}

impl Provider {
    fn new(reply: impl Fn(&SchemaRequest) -> Option<SchemaAnswer> + Send + Sync + 'static) -> Self {
        Self {
            requests: Mutex::default(),
            reply: Box::new(reply),
        }
    }
}

impl SchemaProvider for Provider {
    fn request(&self, request: SchemaRequest, _ctl: &ParseCtl) -> Option<SchemaAnswer> {
        let answer = (self.reply)(&request);
        self.requests.lock().unwrap().push(request);
        answer
    }
}

fn parse_with(bytes: Vec<u8>, provider: &Provider) -> Parsed {
    let mut sink = Collect::default();
    let ctl = control(bytes.len());
    let summary = McapParser
        .parse_interactive(Box::new(Cursor::new(bytes)), &mut sink, &ctl, provider)
        .expect("parse");
    Parsed { summary, sink }
}

fn file_with_missing_schemas() -> Vec<u8> {
    let pool = pool();
    mcap_file(|w| {
        let good = proto_channel(w, &pool, "/good", "test.v1.Vec3");
        let imu = channel(w, "/imu", "protobuf", "test.v1.Batch", "protobuf", b"");
        let odd = channel(w, "/odd", "protobuf", "Unknown", "protobuf", &[9; 40]);
        message(w, good, BOOT, BOOT, &[]);
        let batch = encode(&pool, "test.v1.Batch", "samples { sequence: 7 }");
        message(w, imu, BOOT, BOOT, &batch);
        let vec = encode(&pool, "test.v1.Vec3", "x: 4");
        message(w, odd, BOOT, BOOT, &vec);
    })
}

fn types(request: &SchemaRequest, names: &[(&str, &str)]) -> BTreeMap<u16, String> {
    request
        .channels
        .iter()
        .filter_map(|c| {
            let (_, ty) = names.iter().find(|(topic, _)| *topic == c.topic)?;
            Some((c.id, (*ty).to_owned()))
        })
        .collect()
}

fn proto_dir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("root/pkg")).unwrap();
    std::fs::write(dir.path().join("root/test.proto"), PROTO).unwrap();
    std::fs::write(
        dir.path().join("root/pkg/wrap.proto"),
        "syntax = \"proto3\"; package pkg; import \"test.proto\"; message Wrap { test.v1.Vec3 v = 1; }",
    )
    .unwrap();
    dir
}

#[test]
fn usable_embedded_schemas_never_ask() {
    let pool = pool();
    let provider = Provider::new(|_| panic!("asked"));
    let parsed = parse_with(
        mcap_file(|w| {
            let ch = proto_channel(w, &pool, "/v", "test.v1.Vec3");
            message(w, ch, BOOT, BOOT, &[]);
        }),
        &provider,
    );
    assert_eq!(parsed.topics(), ["v"]);
}

#[test]
fn one_request_lists_every_affected_channel_and_the_answer_decodes_them() {
    let dir = proto_dir();
    let proto = dir.path().join("root/test.proto");
    let provider = Provider::new(move |request| {
        let schemas = ProtoSchemas::load(std::slice::from_ref(&proto), &[]).unwrap();
        Some(SchemaAnswer {
            types: types(
                request,
                &[("/imu", "test.v1.Batch"), ("/odd", "test.v1.Vec3")],
            ),
            schemas,
        })
    });
    let parsed = parse_with(file_with_missing_schemas(), &provider);
    assert_eq!(parsed.topics(), ["good", "imu", "imu.samples", "odd"]);
    assert_eq!(parsed.topic("imu.samples").u64s("sequence"), [Some(7)]);
    assert_eq!(parsed.topic("odd").f64s("x"), [Some(4.0)]);

    let requests = provider.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].file, "test");
    let listed: Vec<_> = requests[0]
        .channels
        .iter()
        .map(|c| (c.topic.as_str(), c.schema_name.as_str()))
        .collect();
    assert_eq!(listed, [("/imu", "test.v1.Batch"), ("/odd", "Unknown")]);
    assert!(requests[0].channels.iter().all(|c| !c.reason.is_empty()));
}

#[test]
fn declining_skips_only_the_affected_channels() {
    let provider = Provider::new(|_| None);
    let parsed = parse_with(file_with_missing_schemas(), &provider);
    assert_eq!(parsed.topics(), ["good"]);
    let skipped = parsed
        .codes()
        .iter()
        .filter(|c| **c == "mcap-protobuf-schema")
        .count();
    assert_eq!(skipped, 2);
}

#[test]
fn channels_left_without_a_type_are_skipped() {
    let pool = pool();
    let set = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(set.path(), pool.encode_to_vec()).unwrap();
    let path = set.path().to_path_buf();
    let provider = Provider::new(move |request| {
        Some(SchemaAnswer {
            schemas: ProtoSchemas::load(std::slice::from_ref(&path), &[]).unwrap(),
            types: types(request, &[("/imu", "test.v1.Batch")]),
        })
    });
    let parsed = parse_with(file_with_missing_schemas(), &provider);
    assert_eq!(parsed.topics(), ["good", "imu", "imu.samples"]);
    assert!(
        parsed
            .diag("mcap-protobuf-schema")
            .message
            .contains("`/odd`")
    );
}

#[test]
fn a_file_without_a_summary_still_asks_once_before_loading() {
    let pool = pool();
    let bytes = write_mcap(
        mcap::WriteOptions::new()
            .emit_summary_records(false)
            .emit_summary_offsets(false),
        |w| {
            for topic in ["/a", "/b"] {
                let ch = channel(w, topic, "protobuf", "test.v1.Vec3", "protobuf", b"");
                let data = encode(&pool, "test.v1.Vec3", "x: 1");
                message(w, ch, BOOT, BOOT, &data);
            }
        },
    );
    let provider = Provider::new(|_| None);
    parse_with(bytes, &provider);
    let requests = provider.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].channels.len(), 2);
}

#[test]
fn cancelling_the_load_while_asking_ends_it() {
    let bytes = file_with_missing_schemas();
    let token = CancelToken::new();
    let ctl = ParseCtl::new(token.clone(), SourceId(0), bytes.len() as u64);
    let provider = Provider::new(move |_| {
        token.cancel();
        None
    });
    let mut sink = Collect::default();
    let result =
        McapParser.parse_interactive(Box::new(Cursor::new(bytes)), &mut sink, &ctl, &provider);
    assert!(matches!(result, Err(ParseError::Cancelled)), "{result:?}");
    assert!(sink.batches.is_empty());
}

#[test]
fn proto_files_resolve_imports_from_the_given_directories() {
    let dir = proto_dir();
    let wrap: Vec<PathBuf> = vec![dir.path().join("root/pkg/wrap.proto")];
    let error = ProtoSchemas::load(&wrap, &[]).unwrap_err().to_string();
    assert!(error.contains("test.proto"), "{error}");
    let schemas = ProtoSchemas::load(&wrap, &[dir.path().join("root")]).unwrap();
    assert!(schemas.message_names().iter().any(|n| n == "pkg.Wrap"));
    assert!(schemas.message_names().iter().any(|n| n == "test.v1.Batch"));
    assert!(
        !schemas.message_names().iter().any(|n| n.ends_with("Entry")),
        "{:?}",
        schemas.message_names()
    );
}

#[test]
fn a_bad_descriptor_set_is_an_error_not_an_empty_schema() {
    let file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(file.path(), [9u8; 40]).unwrap();
    assert!(ProtoSchemas::load(&[file.path().to_path_buf()], &[]).is_err());
    std::fs::write(file.path(), []).unwrap();
    let error = ProtoSchemas::load(&[file.path().to_path_buf()], &[]).unwrap_err();
    assert!(error.to_string().contains("no message types"), "{error}");
}
