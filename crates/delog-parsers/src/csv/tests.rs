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
