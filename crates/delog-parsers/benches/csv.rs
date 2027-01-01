use std::io::Cursor;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use delog_core::diagnostics::Diag;
use delog_core::identity::SourceId;
use delog_core::ingest::{IngestSink, ParseSummary, ParsedBatch, SourceKind};
use delog_core::parse_ctl::{CancelToken, ParseCtl};
use delog_parsers::{CsvConfig, CsvParser, CsvTimeAxis, CsvTimeUnit, LogParser};

const ROWS: u64 = 1_000_000;
const FLOAT_COLUMNS: usize = 20;

#[derive(Default)]
struct DropSink {
    rows: usize,
}

impl IngestSink for DropSink {
    fn open_source(&mut self, _key: &str, _kind: SourceKind) -> SourceId {
        SourceId(0)
    }

    fn submit(&mut self, batch: ParsedBatch) {
        self.rows += batch.rows();
    }

    fn diagnostic(&mut self, _diag: Diag) {}
    fn progress(&mut self, _source: SourceId, _frac: f32) {}
    fn close_source(&mut self, _source: SourceId, _summary: ParseSummary) {}
}

fn synthetic_csv(rows: u64) -> Vec<u8> {
    let mut out = String::from("time_us");
    for column in 0..FLOAT_COLUMNS {
        out.push_str(&format!(",f{column}"));
    }
    out.push_str(",mode\n");
    for row in 0..rows {
        out.push_str(&(1_714_564_803_000_000 + row * 1_000).to_string());
        for column in 0..FLOAT_COLUMNS {
            let value = (row as f64) * 0.001 + column as f64 * 1.25;
            out.push_str(&format!(",{value:.6}"));
        }
        out.push_str(if row % 100 < 50 {
            ",AUTO\n"
        } else {
            ",LOITER\n"
        });
    }
    out.into_bytes()
}

fn bench_csv(c: &mut Criterion) {
    let csv = synthetic_csv(ROWS);
    let parser = CsvParser::new(CsvConfig {
        delimiter: b',',
        time: CsvTimeAxis::Column {
            index: 0,
            unit: CsvTimeUnit::Microseconds,
        },
    });
    let mut group = c.benchmark_group("csv");
    group.throughput(Throughput::Bytes(csv.len() as u64));
    group.sample_size(10);
    group.bench_function("csv_parse_1m_rows_21_columns", |b| {
        b.iter(|| {
            let mut sink = DropSink::default();
            let ctl = ParseCtl::new(CancelToken::new(), SourceId(0), csv.len() as u64)
                .with_label("bench");
            let summary = parser
                .parse(Box::new(Cursor::new(csv.clone())), &mut sink, &ctl)
                .unwrap();
            assert_eq!(summary.row_count, ROWS);
            assert_eq!(sink.rows as u64, ROWS);
        });
    });
    group.finish();
}

criterion_group!(benches, bench_csv);
criterion_main!(benches);
