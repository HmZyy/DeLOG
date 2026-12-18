use std::io::Cursor;

use arrow::datatypes::SchemaRef;
use arrow::record_batch::RecordBatch;
use delog_core::identity::SourceId;
use delog_core::ingest::ParseSummary;
use delog_core::parse_ctl::{CancelToken, ParseCtl};
use parquet::arrow::ArrowWriter;

use super::ParquetParser;
use crate::parser::{LogParser, ParseError};
use crate::testing::RecordingSink;

pub(super) fn parquet_bytes(schema: SchemaRef, batches: &[RecordBatch]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut writer = ArrowWriter::try_new(&mut out, schema, None).unwrap();
    for batch in batches {
        writer.write(batch).unwrap();
        writer.flush().unwrap();
    }
    writer.close().unwrap();
    out
}

pub(super) fn drive_parquet(bytes: Vec<u8>) -> (Result<ParseSummary, ParseError>, RecordingSink) {
    let ctl =
        ParseCtl::new(CancelToken::new(), SourceId(4), bytes.len() as u64).with_label("generic");
    let mut sink = RecordingSink::default();
    let result = ParquetParser.parse(Box::new(Cursor::new(bytes)), &mut sink, &ctl);
    (result, sink)
}
