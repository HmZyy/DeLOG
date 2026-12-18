use std::io::Cursor;
use std::path::PathBuf;

use delog_parsers::{CsvConfig, CsvPreview, CsvPreviewError, CsvTimeAxis, CsvTimeUnit};

use super::*;

fn preview(bytes: &[u8]) -> CsvPreview {
    CsvPreview::read(Cursor::new(bytes.to_vec())).unwrap()
}

fn path(name: &str) -> PathBuf {
    PathBuf::from(format!("/logs/{name}.csv"))
}

fn queue_with(files: &[(&str, &[u8])]) -> CsvImportQueue {
    let mut queue = CsvImportQueue::new();
    queue.reserve(files.len());
    for (name, bytes) in files {
        assert_eq!(queue.accept_preview(path(name), Ok(preview(bytes))), None);
    }
    queue
}

fn position(queue: &mut CsvImportQueue) -> Option<(usize, usize)> {
    queue
        .current_mut()
        .map(|draft| (draft.position, draft.total))
}

#[test]
fn files_are_offered_one_at_a_time_with_their_position() {
    let mut queue = queue_with(&[
        ("a", b"time_us,x\n1,2\n"),
        ("b", b"time_us,x\n1,2\n"),
        ("c", b"time_us,x\n1,2\n"),
    ]);
    assert_eq!(position(&mut queue), Some((1, 3)));
    assert_eq!(queue.current_mut().unwrap().path, path("a"));

    let event = queue.confirm();
    assert_eq!(
        event,
        Some(CsvImportEvent::Load {
            path: path("a"),
            config: CsvConfig {
                delimiter: b',',
                time: CsvTimeAxis::Column {
                    index: 0,
                    unit: CsvTimeUnit::Microseconds,
                },
            },
        })
    );
    assert_eq!(position(&mut queue), Some((2, 3)));
    assert_eq!(queue.current_mut().unwrap().path, path("b"));
}

#[test]
fn a_suggestion_preselects_the_time_choice() {
    let mut queue = queue_with(&[("a", b"roll,time_us\n1,2\n")]);
    let draft = queue.current_mut().unwrap();
    assert_eq!(draft.choice, Some(CsvTimeChoice::Column(1)));
    assert_eq!(draft.unit, CsvTimeUnit::Microseconds);
}

#[test]
fn confirm_requires_a_time_choice() {
    let mut queue = queue_with(&[("a", b"a,b\n1,2\n")]);
    assert_eq!(queue.current_mut().unwrap().choice, None);
    assert_eq!(queue.confirm(), None);
    assert_eq!(queue.current_mut().unwrap().path, path("a"));

    queue.current_mut().unwrap().choice = Some(CsvTimeChoice::RowNumber);
    assert_eq!(
        queue.confirm(),
        Some(CsvImportEvent::Load {
            path: path("a"),
            config: CsvConfig {
                delimiter: b',',
                time: CsvTimeAxis::RowNumber,
            },
        })
    );
    assert!(queue.current_mut().is_none());
}

#[test]
fn same_header_preselects_previous_choices() {
    let mut queue = queue_with(&[("a", b"t,v,w\n1,2,3\n"), ("b", b"t,v,w\n4,5,6\n")]);
    let draft = queue.current_mut().unwrap();
    draft.choice = Some(CsvTimeChoice::Column(1));
    draft.unit = CsvTimeUnit::Milliseconds;
    queue.confirm().unwrap();

    let draft = queue.current_mut().unwrap();
    assert_eq!(draft.path, path("b"));
    assert_eq!(draft.choice, Some(CsvTimeChoice::Column(1)));
    assert_eq!(draft.unit, CsvTimeUnit::Milliseconds);
}

#[test]
fn a_different_header_falls_back_to_the_suggestion() {
    let mut queue = queue_with(&[("a", b"t,v\n1,2\n"), ("b", b"x,time_ms\n4,5\n")]);
    let draft = queue.current_mut().unwrap();
    draft.choice = Some(CsvTimeChoice::Column(1));
    queue.confirm().unwrap();

    let draft = queue.current_mut().unwrap();
    assert_eq!(draft.choice, Some(CsvTimeChoice::Column(1)));
    assert_eq!(draft.unit, CsvTimeUnit::Milliseconds);
}

#[test]
fn skip_moves_on_and_skip_remaining_empties_the_queue() {
    let mut queue = queue_with(&[
        ("a", b"t,x\n1,2\n"),
        ("b", b"t,x\n1,2\n"),
        ("c", b"t,x\n1,2\n"),
    ]);
    queue.skip();
    assert_eq!(queue.current_mut().unwrap().path, path("b"));
    queue.skip_remaining();
    assert!(queue.current_mut().is_none());
    assert!(queue.poll().is_empty());
}

#[test]
fn skip_remaining_ignores_previews_still_in_flight() {
    let mut queue = CsvImportQueue::new();
    queue.reserve(2);
    queue.accept_preview(path("a"), Ok(preview(b"t,x\n1,2\n")));
    let stale = queue.generation;
    queue.skip_remaining();
    queue
        .previews_tx
        .send((stale, path("b"), Ok(preview(b"t,x\n1,2\n"))))
        .unwrap();
    assert!(queue.poll().is_empty());
    assert!(queue.current_mut().is_none());
}

#[test]
fn an_unreadable_file_is_reported_and_skipped() {
    let mut queue = CsvImportQueue::new();
    queue.reserve(2);
    let event = queue.accept_preview(path("a"), Err(CsvPreviewError::Empty));
    assert_eq!(
        event,
        Some(CsvImportEvent::Failed {
            path: path("a"),
            error: "file is empty".to_owned(),
        })
    );
    assert!(queue.current_mut().is_none());
    queue.accept_preview(path("b"), Ok(preview(b"t,x\n1,2\n")));
    assert_eq!(position(&mut queue), Some((2, 2)));
}

#[test]
fn changing_the_delimiter_clears_an_out_of_range_column() {
    let mut queue = queue_with(&[("a", b"a;t\n1;2\n")]);
    let draft = queue.current_mut().unwrap();
    assert_eq!(draft.choice, Some(CsvTimeChoice::Column(1)));
    draft.set_delimiter(b',');
    assert_eq!(draft.preview.header, ["a;t"]);
    assert_eq!(draft.choice, None);
    assert_eq!(
        draft.config(),
        None,
        "a cleared choice cannot produce a config"
    );
}

#[test]
fn a_new_batch_after_the_queue_drains_restarts_the_count() {
    let mut queue = queue_with(&[("a", b"t,x\n1,2\n")]);
    queue.skip();
    queue.reserve(1);
    queue.accept_preview(path("b"), Ok(preview(b"t,x\n1,2\n")));
    assert_eq!(position(&mut queue), Some((1, 1)));
}
