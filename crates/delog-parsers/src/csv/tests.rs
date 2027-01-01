use std::io::Cursor;

use super::*;

fn preview(bytes: &[u8]) -> CsvPreview {
    CsvPreview::read(Cursor::new(bytes.to_vec())).unwrap()
}

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|v| (*v).to_owned()).collect()
}

#[test]
fn preview_detects_semicolon_delimiter() {
    let p = preview(b"a;b;c\n1;2;3\n");
    assert_eq!(p.delimiter, b';');
    assert_eq!(p.header, strings(&["a", "b", "c"]));
    assert_eq!(p.rows, vec![strings(&["1", "2", "3"])]);
}

#[test]
fn preview_strips_bom_and_handles_crlf() {
    let p = preview("\u{FEFF}time,x\r\n1,2\r\n".as_bytes());
    assert_eq!(p.header, strings(&["time", "x"]));
    assert_eq!(p.rows, vec![strings(&["1", "2"])]);
}

#[test]
fn preview_caps_sample_rows_at_five() {
    let mut text = String::from("t,v\n");
    for i in 0..10 {
        text.push_str(&format!("{i},{i}\n"));
    }
    let p = preview(text.as_bytes());
    assert_eq!(p.rows.len(), CSV_PREVIEW_ROWS);
    assert_eq!(p.rows[4], strings(&["4", "4"]));
}

#[test]
fn preview_keeps_quoted_delimiters_and_newlines() {
    let p = preview(b"a,b\n\"1,5\",\"x\ny\"\n");
    assert_eq!(p.rows, vec![strings(&["1,5", "x\ny"])]);
}

#[test]
fn preview_reads_past_the_first_chunk_for_long_rows() {
    let wide = "x".repeat(40_000);
    let mut text = String::from("t,v\n");
    for i in 0..6 {
        text.push_str(&format!("{i},{wide}\n"));
    }
    let p = preview(text.as_bytes());
    assert_eq!(p.rows.len(), CSV_PREVIEW_ROWS);
    assert_eq!(p.rows[4][0], "4");
    assert_eq!(p.rows[4][1].len(), 40_000);
}

#[test]
fn preview_of_empty_file_is_an_error() {
    let result = CsvPreview::read(Cursor::new(Vec::new()));
    assert!(matches!(result, Err(CsvPreviewError::Empty)));
}

#[test]
fn delimiter_defaults_to_comma_when_ambiguous() {
    assert_eq!(preview(b"single\n1\n").delimiter, b',');
}

#[test]
fn with_delimiter_resplits_the_preview() {
    let p = preview(b"a;b\n1;2\n").with_delimiter(b',');
    assert_eq!(p.delimiter, b',');
    assert_eq!(p.header, strings(&["a;b"]));
    assert_eq!(p.rows, vec![strings(&["1;2"])]);
}

#[test]
fn epoch_nanoseconds_convert_exactly() {
    assert_eq!(
        parse_timestamp_us(b"1714564803250123456", CsvTimeUnit::Nanoseconds),
        Some(1_714_564_803_250_123)
    );
}

#[test]
fn negative_nanoseconds_floor() {
    assert_eq!(
        parse_timestamp_us(b"-1", CsvTimeUnit::Nanoseconds),
        Some(-1)
    );
}

#[test]
fn integer_units_scale_to_microseconds() {
    assert_eq!(
        parse_timestamp_us(b"2", CsvTimeUnit::Seconds),
        Some(2_000_000)
    );
    assert_eq!(
        parse_timestamp_us(b" 3 ", CsvTimeUnit::Milliseconds),
        Some(3_000)
    );
    assert_eq!(
        parse_timestamp_us(b"+4", CsvTimeUnit::Microseconds),
        Some(4)
    );
}

#[test]
fn fractional_values_scale_and_round() {
    assert_eq!(
        parse_timestamp_us(b"0.25", CsvTimeUnit::Seconds),
        Some(250_000)
    );
    assert_eq!(
        parse_timestamp_us(b"1.5e3", CsvTimeUnit::Milliseconds),
        Some(1_500_000)
    );
}

#[test]
fn overflowing_seconds_are_rejected() {
    assert_eq!(
        parse_timestamp_us(b"9223372036854775807", CsvTimeUnit::Seconds),
        None
    );
    assert_eq!(parse_timestamp_us(b"1e300", CsvTimeUnit::Seconds), None);
}

#[test]
fn unusable_timestamps_are_rejected() {
    for cell in [&b""[..], b"abc", b"inf", b"NaN", b"  "] {
        assert_eq!(parse_timestamp_us(cell, CsvTimeUnit::Seconds), None);
    }
}

#[test]
fn suggests_time_us_column_with_microseconds() {
    let p = preview(b"roll,time_us\n0.1,1000\n");
    assert_eq!(p.suggested_time(), Some((1, CsvTimeUnit::Microseconds)));
}

#[test]
fn suggests_unit_from_epoch_magnitude() {
    let p = preview(b"timestamp\n1714564803250\n");
    assert_eq!(p.suggested_time(), Some((0, CsvTimeUnit::Milliseconds)));
}

#[test]
fn a_unit_in_brackets_sets_the_suggested_unit() {
    for (header, unit) in [
        ("Time(s)", CsvTimeUnit::Seconds),
        ("Time (ms)", CsvTimeUnit::Milliseconds),
        ("time [us]", CsvTimeUnit::Microseconds),
        ("Time(ns)", CsvTimeUnit::Nanoseconds),
    ] {
        let p = preview(format!("{header},v\n5,1\n").as_bytes());
        assert_eq!(p.declared_unit(0), Some(unit), "{header}");
        assert_eq!(p.suggested_time(), Some((0, unit)), "{header}");
    }
    assert_eq!(preview(b"time,v\n5,1\n").declared_unit(0), None);
}

#[test]
fn the_sample_interval_is_read_from_the_header() {
    let p = preview(b"Time(s),CH1A,t0 = 8.8e-01, tInc = 2.000000e-07,\n0.88,1,,\n");
    assert_eq!(p.sample_interval(), Some(2e-7));
    assert_eq!(preview(b"t,tInc = 0\n1,\n").sample_interval(), None);
    assert_eq!(preview(b"t,v\n1,2\n").sample_interval(), None);
}

#[test]
fn short_time_names_with_a_unit_are_suggested() {
    let p = preview(b"t_us,t_s,roll\n1000,0.001,1\n");
    assert_eq!(p.suggested_time(), Some((0, CsvTimeUnit::Microseconds)));
    let p = preview(b"t_ambient,x\n20,1\n");
    assert_eq!(p.suggested_time(), None);
}

#[test]
fn a_units_row_does_not_hide_an_epoch_time() {
    let p = preview(b"time,v\nms,V\n1714564803250,1\n");
    assert_eq!(p.suggested_time(), Some((0, CsvTimeUnit::Milliseconds)));
}

#[test]
fn a_trailing_separator_does_not_hide_the_delimiter() {
    assert_eq!(
        preview(b"time_ms;a;b\n1000;2;3;\n1001;2;3;\n").delimiter,
        b';'
    );
    assert_eq!(preview(b"t;a\n0,5;1,5;\n1,0;2,5;\n").delimiter, b';');
    assert_eq!(preview(b"Time(s),CH1A,t0 = 1,\n1,2,\n").delimiter, b',');
}

#[test]
fn no_suggestion_without_time_like_header() {
    let p = preview(b"a,b\n1,2\n");
    assert_eq!(p.suggested_time(), None);
}

#[test]
fn oversized_header_is_an_error() {
    let mut bytes = b"a,".repeat(3 * 1024 * 1024);
    bytes.extend_from_slice(b"z\n1\n");
    let result = CsvPreview::read(Cursor::new(bytes));
    assert!(matches!(result, Err(CsvPreviewError::HeaderTooLarge)));
}

mod parsing {
    use std::io::Cursor;

    use arrow::array::{Array, Float64Array, StringArray};
    use arrow::datatypes::DataType;
    use delog_core::diagnostics::Diag;
    use delog_core::identity::SourceId;
    use delog_core::ingest::ParseSummary;
    use delog_core::parse_ctl::{CancelToken, ParseCtl};

    use super::super::*;
    use crate::parser::{LogParser, ParseError};
    use crate::testing::RecordingSink;

    fn column(index: usize, unit: CsvTimeUnit) -> CsvConfig {
        CsvConfig {
            delimiter: b',',
            time: CsvTimeAxis::Column { index, unit },
        }
    }

    fn rows() -> CsvConfig {
        CsvConfig {
            delimiter: b',',
            time: CsvTimeAxis::RowNumber,
        }
    }

    fn run_with(
        config: CsvConfig,
        bytes: &[u8],
        cancel: CancelToken,
    ) -> (Result<ParseSummary, ParseError>, RecordingSink) {
        let ctl = ParseCtl::new(cancel, SourceId(4), bytes.len() as u64).with_label("flight");
        let mut sink = RecordingSink::default();
        let result =
            CsvParser::new(config).parse(Box::new(Cursor::new(bytes.to_vec())), &mut sink, &ctl);
        (result, sink)
    }

    fn run(config: CsvConfig, bytes: &[u8]) -> (Result<ParseSummary, ParseError>, RecordingSink) {
        run_with(config, bytes, CancelToken::new())
    }

    fn timestamps(sink: &RecordingSink) -> Vec<i64> {
        sink.batches
            .iter()
            .flat_map(|batch| batch.timestamps.values().iter().copied())
            .collect()
    }

    fn field_names(sink: &RecordingSink) -> Vec<String> {
        sink.batches[0]
            .schema
            .fields()
            .iter()
            .map(|field| field.name.clone())
            .collect()
    }

    fn floats(sink: &RecordingSink, name: &str) -> Vec<Option<f64>> {
        let mut out = Vec::new();
        for batch in &sink.batches {
            let index = batch.schema.field_index(name).unwrap();
            let array = batch.columns[index]
                .as_any()
                .downcast_ref::<Float64Array>()
                .unwrap();
            out.extend((0..array.len()).map(|i| array.is_valid(i).then(|| array.value(i))));
        }
        out
    }

    fn texts(sink: &RecordingSink, name: &str) -> Vec<Option<String>> {
        let mut out = Vec::new();
        for batch in &sink.batches {
            let index = batch.schema.field_index(name).unwrap();
            let array = batch.columns[index]
                .as_any()
                .downcast_ref::<StringArray>()
                .unwrap();
            out.extend(
                (0..array.len()).map(|i| array.is_valid(i).then(|| array.value(i).to_owned())),
            );
        }
        out
    }

    fn diags<'a>(sink: &'a RecordingSink, code: &str) -> Vec<&'a Diag> {
        sink.diagnostics.iter().filter(|d| d.code == code).collect()
    }

    #[test]
    fn numeric_columns_become_float_fields_on_the_time_axis() {
        let (result, sink) = run(
            column(0, CsvTimeUnit::Microseconds),
            b"time_us,roll,pitch\n10,0.5,1\n20,0.6,2\n",
        );
        let summary = result.unwrap();
        assert_eq!(sink.batches[0].topic(), "flight");
        assert_eq!(field_names(&sink), ["roll", "pitch"]);
        assert_eq!(sink.batches[0].schema.fields()[0].dtype, DataType::Float64);
        assert_eq!(timestamps(&sink), [10, 20]);
        assert_eq!(floats(&sink, "roll"), [Some(0.5), Some(0.6)]);
        assert_eq!(summary.row_count, 2);
        assert_eq!(sink.closed.as_ref().unwrap().row_count, 2);
    }

    #[test]
    fn text_columns_become_utf8_fields() {
        let (result, sink) = run(
            column(0, CsvTimeUnit::Seconds),
            b"t,mode\n1,AUTO\n2,LOITER\n",
        );
        result.unwrap();
        assert_eq!(sink.batches[0].schema.fields()[0].dtype, DataType::Utf8);
        assert_eq!(
            texts(&sink, "mode"),
            [Some("AUTO".to_owned()), Some("LOITER".to_owned())]
        );
    }

    #[test]
    fn a_units_row_under_the_header_keeps_columns_numeric() {
        let (result, sink) = run(
            column(0, CsvTimeUnit::Seconds),
            b"time,volt,amp\ns,V,A\n0.0,12.1,3.2\n0.1,12.0,3.3\n",
        );
        result.unwrap();
        let dtypes: Vec<DataType> = sink.batches[0]
            .schema
            .fields()
            .iter()
            .map(|field| field.dtype.clone())
            .collect();
        assert_eq!(dtypes, [DataType::Float64, DataType::Float64]);
        assert_eq!(floats(&sink, "volt"), [Some(12.1), Some(12.0)]);
        assert_eq!(timestamps(&sink), [0, 100_000]);
    }

    #[test]
    fn bad_cells_after_the_first_batch_become_nulls() {
        let mut text = String::from("t,a\n");
        for i in 0..CSV_BATCH_ROWS {
            text.push_str(&format!("{i},{i}\n"));
        }
        text.push_str(&format!("{CSV_BATCH_ROWS},ERR\n"));
        let (result, sink) = run(column(0, CsvTimeUnit::Seconds), text.as_bytes());
        result.unwrap();
        let values = floats(&sink, "a");
        assert_eq!(values.len(), CSV_BATCH_ROWS + 1);
        assert_eq!(values[CSV_BATCH_ROWS], None);
        let bad = diags(&sink, "csv-bad-cells");
        assert_eq!(bad.len(), 1);
        assert!(bad[0].message.contains("`a`: 1 "), "{}", bad[0].message);
    }

    #[test]
    fn empty_cells_are_nulls() {
        let (result, sink) = run(column(0, CsvTimeUnit::Seconds), b"t,a,m\n1,,x\n2,3,\n");
        result.unwrap();
        assert_eq!(floats(&sink, "a"), [None, Some(3.0)]);
        assert_eq!(texts(&sink, "m"), [Some("x".to_owned()), None]);
        assert!(diags(&sink, "csv-bad-cells").is_empty());
    }

    #[test]
    fn short_rows_pad_and_long_rows_are_counted() {
        let (result, sink) = run(column(0, CsvTimeUnit::Seconds), b"t,a,b\n1,2\n2,3,4,5\n");
        result.unwrap();
        assert_eq!(floats(&sink, "a"), [Some(2.0), Some(3.0)]);
        assert_eq!(floats(&sink, "b"), [None, Some(4.0)]);
        let long = diags(&sink, "csv-long-rows");
        assert_eq!(long.len(), 1);
        assert!(long[0].message.contains("1 row"), "{}", long[0].message);
    }

    #[test]
    fn rows_with_unusable_timestamps_are_skipped() {
        let (result, sink) = run(column(0, CsvTimeUnit::Seconds), b"t,a\n,1\nx,2\n3,4\n");
        result.unwrap();
        assert_eq!(timestamps(&sink), [3_000_000]);
        assert_eq!(floats(&sink, "a"), [Some(4.0)]);
        let skipped = diags(&sink, "csv-skipped-timestamps");
        assert_eq!(skipped.len(), 1);
        assert!(
            skipped[0].message.contains("skipped 2 row(s)"),
            "{}",
            skipped[0].message
        );
    }

    #[test]
    fn row_number_axis_counts_seconds() {
        let (result, sink) = run(rows(), b"a\n1\n2\n3\n");
        result.unwrap();
        assert_eq!(timestamps(&sink), [0, 1_000_000, 2_000_000]);
    }

    #[test]
    fn duplicate_and_empty_headers_get_unique_names() {
        let (result, sink) = run(rows(), b"a,,a,a\n1,2,3,4\n");
        result.unwrap();
        assert_eq!(field_names(&sink), ["a", "col1", "a_2", "a_3"]);
    }

    #[test]
    fn header_names_are_trimmed_and_the_bom_dropped() {
        let (result, sink) = run(rows(), "\u{FEFF} a , b\n1,2\n".as_bytes());
        result.unwrap();
        assert_eq!(field_names(&sink), ["a", "b"]);
    }

    #[test]
    fn an_unsorted_batch_is_sorted_with_values_aligned() {
        let (result, sink) = run(column(0, CsvTimeUnit::Seconds), b"t,a\n3,30\n1,10\n2,20\n");
        result.unwrap();
        assert_eq!(timestamps(&sink), [1_000_000, 2_000_000, 3_000_000]);
        assert_eq!(floats(&sink, "a"), [Some(10.0), Some(20.0), Some(30.0)]);
        assert_eq!(diags(&sink, "csv-unsorted-batches").len(), 1);
    }

    #[test]
    fn quoted_fields_keep_delimiters_and_newlines() {
        let (result, sink) = run(
            column(0, CsvTimeUnit::Seconds),
            b"t,note\n1,\"a,b\"\n2,\"x\ny\"\n",
        );
        result.unwrap();
        assert_eq!(
            texts(&sink, "note"),
            [Some("a,b".to_owned()), Some("x\ny".to_owned())]
        );
    }

    #[test]
    fn uses_the_configured_delimiter() {
        let config = CsvConfig {
            delimiter: b';',
            ..column(0, CsvTimeUnit::Seconds)
        };
        let (result, sink) = run(config, b"t;a\n1;x,y\n");
        result.unwrap();
        assert_eq!(texts(&sink, "a"), [Some("x,y".to_owned())]);
    }

    #[test]
    fn header_only_file_is_a_setup_error() {
        let (result, sink) = run(column(0, CsvTimeUnit::Seconds), b"t,a\n");
        assert!(
            matches!(result, Err(ParseError::Setup { .. })),
            "{result:?}"
        );
        assert!(sink.batches.is_empty());
        assert!(sink.closed.is_none());
    }

    fn rows_text(header: &str, count: usize, row: impl Fn(usize) -> String) -> String {
        let mut text = format!("{header}\n");
        for i in 0..count {
            text.push_str(&row(i));
            text.push('\n');
        }
        text
    }

    #[test]
    fn an_unclosed_quote_keeps_earlier_rows_and_is_reported() {
        for bad in [100, CSV_BATCH_ROWS + 500] {
            let text = rows_text("t,note,v", 20_000, |i| {
                if i == bad {
                    format!("{i},\"abc,1")
                } else {
                    format!("{i},ok,1")
                }
            });
            let (result, sink) = run(column(0, CsvTimeUnit::Seconds), text.as_bytes());
            let Err(ParseError::Framing { detail, .. }) = result else {
                panic!("expected a framing error, got {result:?}");
            };
            assert!(detail.contains("quote"), "{detail}");
            assert!(detail.contains(&format!("line {}", bad + 2)), "{detail}");
            assert_eq!(timestamps(&sink).len(), bad);
            assert_eq!(sink.closed.as_ref().unwrap().row_count, bad as u64);
        }
    }

    #[test]
    fn a_closed_quote_at_the_end_of_the_file_is_fine() {
        for end in ["\"a\nb\"", "\"a\"\"\"", "\"a\"\n", "5\""] {
            let text = format!("t,note\n1,x\n2,{end}");
            let (result, sink) = run(column(0, CsvTimeUnit::Seconds), text.as_bytes());
            result.unwrap();
            assert_eq!(timestamps(&sink).len(), 2, "{end}");
        }
    }

    #[test]
    fn a_runaway_row_stops_the_load_early() {
        let mut text = rows_text("t,note", 10, |i| format!("{i},ok"));
        text.push_str("10,\"");
        text.push_str(&"x".repeat(24 * 1024 * 1024));
        text.push_str("\"\n11,ok\n");
        let (result, sink) = run(column(0, CsvTimeUnit::Seconds), text.as_bytes());
        let Err(ParseError::Framing { detail, .. }) = result else {
            panic!("expected a framing error");
        };
        assert!(detail.contains("16 MiB"), "{detail}");
        assert_eq!(timestamps(&sink).len(), 10);
    }

    #[test]
    fn late_values_decide_the_type_of_a_column_that_starts_empty() {
        let text = rows_text("t,event,fix,never", 9_010, |i| {
            if i < 9_000 {
                format!("{i},,N/A,")
            } else {
                format!("{i},FAILSAFE,1.5,")
            }
        });
        let (result, sink) = run(column(0, CsvTimeUnit::Seconds), text.as_bytes());
        result.unwrap();
        assert_eq!(timestamps(&sink).len(), 9_010);
        assert_eq!(timestamps(&sink)[1], 1_000_000);
        assert_eq!(texts(&sink, "event")[9_000].as_deref(), Some("FAILSAFE"));
        assert_eq!(floats(&sink, "fix")[9_000], Some(1.5));
        assert_eq!(floats(&sink, "never")[9_000], None);
        assert!(sink.diagnostics.is_empty(), "{:?}", sink.diagnostics);
    }

    #[test]
    fn missing_value_markers_keep_a_column_numeric() {
        let (result, sink) = run(
            column(0, CsvTimeUnit::Seconds),
            b"t,a,mode\n1,2,NONE\n2,N/A,NONE\n3,null,NONE\n4,-,NONE\n",
        );
        result.unwrap();
        assert_eq!(floats(&sink, "a"), [Some(2.0), None, None, None]);
        assert_eq!(texts(&sink, "mode")[0].as_deref(), Some("NONE"));
        assert!(sink.diagnostics.is_empty());
    }

    #[test]
    fn a_mostly_numeric_column_loaded_as_text_is_reported() {
        let (result, sink) = run(
            column(0, CsvTimeUnit::Seconds),
            b"t,a,mode\n1,2,AUTO\n2,ERR,AUTO\n3,4,7\n",
        );
        result.unwrap();
        let found = diags(&sink, "csv-text-column");
        assert_eq!(found.len(), 1);
        assert!(found[0].message.contains("`a`") && found[0].message.contains("ERR"));
    }

    #[test]
    fn decimal_commas_are_read_in_semicolon_files() {
        let config = CsvConfig {
            delimiter: b';',
            ..column(0, CsvTimeUnit::Seconds)
        };
        let (result, sink) = run(config, b"t;v\n0;1,5\n0,5;-2,25e1\n1;3\n");
        result.unwrap();
        assert_eq!(timestamps(&sink), [0, 500_000, 1_000_000]);
        assert_eq!(floats(&sink, "v"), [Some(1.5), Some(-22.5), Some(3.0)]);
        assert!(sink.diagnostics.is_empty());
    }

    #[test]
    fn empty_header_extras_are_not_imported() {
        let (result, sink) = run(
            column(0, CsvTimeUnit::Seconds),
            b"Time(s),CH1A,t0 = 8.8e-01, tInc = 2e-07,\n0.1,1,,\n0.2,2,,\n",
        );
        result.unwrap();
        assert_eq!(field_names(&sink), ["CH1A"]);
        assert_eq!(floats(&sink, "CH1A"), [Some(1.0), Some(2.0)]);
        assert!(sink.diagnostics.is_empty());
    }

    #[test]
    fn named_columns_are_kept_even_when_empty() {
        let (result, sink) = run(
            column(0, CsvTimeUnit::Seconds),
            b"t,x,gain = 2\n1,,7\n2,,8\n",
        );
        result.unwrap();
        assert_eq!(field_names(&sink), ["x", "gain = 2"]);
    }

    #[test]
    fn late_data_in_a_skipped_column_is_reported() {
        let mut text = String::from("t,x,\n");
        for i in 0..CSV_BATCH_ROWS {
            text.push_str(&format!("{i},1,\n"));
        }
        text.push_str("9000,1,5\n9001,1,6\n");
        let (result, sink) = run(column(0, CsvTimeUnit::Seconds), text.as_bytes());
        result.unwrap();
        assert_eq!(field_names(&sink), ["x"]);
        let found = diags(&sink, "csv-skipped-cells");
        assert_eq!(found.len(), 1);
        assert!(found[0].message.contains("2 cell(s)"));
    }

    #[test]
    fn empty_file_is_a_setup_error() {
        let (result, _) = run(rows(), b"");
        assert!(
            matches!(result, Err(ParseError::Setup { .. })),
            "{result:?}"
        );
    }

    #[test]
    fn time_column_out_of_range_is_a_setup_error() {
        let (result, _) = run(column(5, CsvTimeUnit::Seconds), b"t,a\n1,2\n");
        match result {
            Err(ParseError::Setup { detail }) => {
                assert_eq!(detail, "timestamp column 5 is out of range for 2 columns")
            }
            other => panic!("expected setup error, got {other:?}"),
        }
    }

    #[test]
    fn cancellation_before_the_first_batch_is_setup_cancelled() {
        let cancel = CancelToken::new();
        cancel.cancel();
        let (result, sink) = run_with(column(0, CsvTimeUnit::Seconds), b"t,a\n1,2\n", cancel);
        assert!(
            matches!(result, Err(ParseError::SetupCancelled)),
            "{result:?}"
        );
        assert!(sink.batches.is_empty());
    }

    #[test]
    fn cancellation_after_a_batch_keeps_it_and_closes_the_source() {
        let mut text = String::from("t,a\n");
        for i in 0..CSV_BATCH_ROWS * 3 {
            text.push_str(&format!("{i},{i}\n"));
        }
        let cancel = CancelToken::new();
        let ctl =
            ParseCtl::new(cancel.clone(), SourceId(4), text.len() as u64).with_label("flight");
        let mut sink = RecordingSink {
            cancel_after_first: Some(cancel),
            ..RecordingSink::default()
        };
        let result = CsvParser::new(column(0, CsvTimeUnit::Seconds)).parse(
            Box::new(Cursor::new(text.into_bytes())),
            &mut sink,
            &ctl,
        );
        assert!(matches!(result, Err(ParseError::Cancelled)), "{result:?}");
        assert_eq!(sink.batches.len(), 1);
        assert!(sink.closed.is_some());
    }

    #[test]
    fn progress_reaches_the_end_of_the_file() {
        let (result, sink) = run(column(0, CsvTimeUnit::Seconds), b"t,a\n1,2\n2,3\n");
        result.unwrap();
        assert_eq!(sink.progress.last().copied(), Some(1.0));
    }

    #[test]
    fn csv_is_never_sniffed() {
        let parser = CsvParser::new(rows());
        assert_eq!(parser.name(), CSV_PARSER_NAME);
        assert_eq!(parser.sniff(b"a,b\n1,2\n").score, 0);
    }
}
