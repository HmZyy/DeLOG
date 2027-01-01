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
        queue.accept_preview(path(name), Ok(preview(bytes)));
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
    queue.accept_preview(path("a"), Err(CsvPreviewError::Empty));
    assert_eq!(
        queue.poll(),
        [CsvImportEvent::Failed {
            path: path("a"),
            error: "file is empty".to_owned(),
        }]
    );
    assert!(queue.current_mut().is_none());
    queue.accept_preview(path("b"), Ok(preview(b"t,x\n1,2\n")));
    assert_eq!(position(&mut queue), Some((2, 2)));
}

#[test]
fn a_failure_waits_until_no_draft_is_showing() {
    let mut queue = CsvImportQueue::new();
    queue.reserve(2);
    queue.accept_preview(path("a"), Ok(preview(b"t,x\n1,2\n")));
    queue.accept_preview(path("b"), Err(CsvPreviewError::Empty));
    assert_eq!(queue.poll(), []);
    queue.skip();
    assert_eq!(
        queue.poll(),
        [CsvImportEvent::Failed {
            path: path("b"),
            error: "file is empty".to_owned(),
        }]
    );
    assert_eq!(queue.poll(), []);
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
fn picking_a_column_takes_the_unit_from_its_name() {
    let mut queue = queue_with(&[("a", b"roll,elapsed_ms,x\n1,5,1714564803250\n")]);
    let draft = queue.current_mut().unwrap();
    draft.pick_column(1);
    assert_eq!(draft.choice, Some(CsvTimeChoice::Column(1)));
    assert_eq!(draft.unit, CsvTimeUnit::Milliseconds);
    draft.unit = CsvTimeUnit::Microseconds;
    draft.pick_column(1);
    assert_eq!(draft.unit, CsvTimeUnit::Microseconds, "a manual unit stays");
    draft.pick_column(0);
    assert_eq!(draft.unit, CsvTimeUnit::Seconds);
}

#[test]
fn changing_the_delimiter_looks_for_the_time_column_again() {
    let mut queue = queue_with(&[("a", b"time_ms;a\n1;2\n")]);
    let draft = queue.current_mut().unwrap();
    draft.set_delimiter(b',');
    draft.set_delimiter(b';');
    assert_eq!(draft.choice, Some(CsvTimeChoice::Column(0)));
    assert_eq!(draft.unit, CsvTimeUnit::Milliseconds);
    draft.choice = Some(CsvTimeChoice::RowNumber);
    draft.set_delimiter(b',');
    assert_eq!(draft.choice, Some(CsvTimeChoice::RowNumber));
}

#[test]
fn a_new_batch_after_the_queue_drains_restarts_the_count() {
    let mut queue = queue_with(&[("a", b"t,x\n1,2\n")]);
    queue.skip();
    queue.reserve(1);
    queue.accept_preview(path("b"), Ok(preview(b"t,x\n1,2\n")));
    assert_eq!(position(&mut queue), Some((1, 1)));
}

mod dialog {
    use super::*;
    use crate::ingest::csv_import::dialog::{CheckTone, TimeCheck, TimeHints, time_check};

    fn cells(values: &[&str]) -> Vec<String> {
        values.iter().map(|v| (*v).to_owned()).collect()
    }

    fn check(values: &[&str], unit: CsvTimeUnit) -> TimeCheck {
        time_check(
            &cells(values),
            CsvTimeChoice::Column(0),
            unit,
            TimeHints::default(),
        )
    }

    fn press(key: egui::Key) -> egui::RawInput {
        let mut input = egui::RawInput::default();
        input.events.push(egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        input
    }

    fn step(
        ctx: &egui::Context,
        queue: &mut CsvImportQueue,
        input: egui::RawInput,
    ) -> Option<CsvImportEvent> {
        let mut event = None;
        let _ = ctx.run_ui(input, |ui| {
            event = show(queue, ui.ctx());
        });
        event
    }

    fn frame(queue: &mut CsvImportQueue, input: egui::RawInput) -> Option<CsvImportEvent> {
        step(&egui::Context::default(), queue, input)
    }

    #[test]
    fn relative_samples_report_interval_rate_and_span() {
        let check = check(&["0", "0.01", "0.02", "0.03", "0.04"], CsvTimeUnit::Seconds);
        assert_eq!(check.tone, CheckTone::Ok);
        assert_eq!(check.text, "Every 10 ms · 100 Hz · 5 rows span 40 ms");
    }

    #[test]
    fn epoch_samples_report_the_utc_start() {
        let check = check(&["1700000000", "1700000001"], CsvTimeUnit::Seconds);
        assert_eq!(check.tone, CheckTone::Ok);
        assert_eq!(
            check.text,
            "Starts 2023-11-14 22:13:20.000 UTC · every 1 s · 1 Hz"
        );
    }

    #[test]
    fn an_hourly_interval_is_flagged() {
        let check = check(&["0", "3600", "7200"], CsvTimeUnit::Seconds);
        assert_eq!(check.tone, CheckTone::Warn);
        assert!(
            check.text.ends_with("- is the unit right?"),
            "{}",
            check.text
        );
        assert!(check.text.starts_with("Every 1 h · "), "{}", check.text);
    }

    #[test]
    fn a_megahertz_rate_is_flagged() {
        let check = check(&["0", "1", "2"], CsvTimeUnit::Microseconds);
        assert_eq!(check.tone, CheckTone::Warn);
        assert!(
            check.text.starts_with("Every 1 µs · 1 MHz"),
            "{}",
            check.text
        );
    }

    #[test]
    fn samples_sharing_one_time_are_flagged() {
        let check = check(&["5", "5"], CsvTimeUnit::Seconds);
        assert_eq!(check.tone, CheckTone::Warn);
        assert_eq!(
            check.text,
            "The sample rows all share one time - is the unit right?"
        );
    }

    #[test]
    fn unreadable_samples_are_reported() {
        let check = check(&["x", ""], CsvTimeUnit::Seconds);
        assert_eq!(check.tone, CheckTone::Bad);
        assert_eq!(
            check.text,
            "No readable times in the sample rows - check the column and unit; rows without a time are skipped"
        );
    }

    #[test]
    fn a_single_sample_reports_its_start() {
        let check = check(&["2.5"], CsvTimeUnit::Seconds);
        assert_eq!(check.tone, CheckTone::Ok);
        assert_eq!(check.text, "Starts at 2.5 s");
    }

    const FINE: &str = "finer than the 1 µs time resolution, so some samples share a time";

    fn hinted(values: &[&str], interval: Option<f64>) -> TimeCheck {
        time_check(
            &cells(values),
            CsvTimeChoice::Column(0),
            CsvTimeUnit::Seconds,
            TimeHints {
                declared_unit: Some(CsvTimeUnit::Seconds),
                interval,
            },
        )
    }

    #[test]
    fn a_sub_microsecond_rate_is_shown_as_it_is() {
        let values = [
            "8.800000e-01",
            "8.800002e-01",
            "8.800004e-01",
            "8.800006e-01",
            "8.800008e-01",
        ];
        let check = hinted(&values, None);
        assert_eq!(
            check.text,
            format!("Every 200 ns · 5 MHz · 5 rows span 800 ns - {FINE}")
        );
        assert_eq!(check.tone, CheckTone::Warn);
    }

    #[test]
    fn the_header_interval_wins_over_rounded_times() {
        let check = hinted(&["5.879999", "5.879999", "5.880000"], Some(2e-7));
        assert!(
            check.text.starts_with("Every 200 ns · 5 MHz"),
            "{}",
            check.text
        );
        let check = hinted(&["5.88", "5.88"], Some(2e-7));
        assert!(
            check.text.starts_with("Every 200 ns · 5 MHz"),
            "{}",
            check.text
        );
    }

    #[test]
    fn a_fast_rate_is_not_questioned_when_the_header_names_the_unit() {
        let check = hinted(&["0.000000", "0.000002", "0.000004"], None);
        assert_eq!(check.tone, CheckTone::Ok);
        assert_eq!(check.text, "Every 2 µs · 500 kHz · 3 rows span 4 µs");
    }

    #[test]
    fn a_unit_that_contradicts_the_header_is_flagged() {
        let check = time_check(
            &cells(&["0", "1000", "2000"]),
            CsvTimeChoice::Column(0),
            CsvTimeUnit::Seconds,
            TimeHints {
                declared_unit: Some(CsvTimeUnit::Microseconds),
                interval: None,
            },
        );
        assert_eq!(check.tone, CheckTone::Warn);
        assert!(
            check.text.ends_with(" - the column name says µs"),
            "{}",
            check.text
        );
    }

    #[test]
    fn decimal_commas_are_read_in_the_time_check() {
        let mut queue = queue_with(&[("a", b"time;x\n0,5;1\n1,0;2\n")]);
        let check = crate::ingest::csv_import::dialog::draft_check(queue.current_mut().unwrap());
        assert!(check.unwrap().text.starts_with("Every 500 ms"));
    }

    #[test]
    fn the_dialog_reads_its_hints_from_the_header() {
        let mut queue = queue_with(&[(
            "a",
            b"Time(s),CH1A,t0 = 8.8e-01, tInc = 2.000000e-07,\n5.879999,1,,\n5.879999,2,,\n",
        )]);
        let hints = TimeHints::of(&queue.current_mut().unwrap().preview, 0);
        assert_eq!(hints.interval, Some(2e-7));
        assert_eq!(hints.declared_unit, Some(CsvTimeUnit::Seconds));
        let hints = TimeHints::of(&queue.current_mut().unwrap().preview, 1);
        assert_eq!(hints.interval, None);
    }

    #[test]
    fn row_numbers_count_seconds() {
        let check = time_check(
            &[],
            CsvTimeChoice::RowNumber,
            CsvTimeUnit::Seconds,
            TimeHints::default(),
        );
        assert_eq!(check.tone, CheckTone::Ok);
        assert_eq!(check.text, "1 row = 1 s");
    }

    #[test]
    fn nothing_is_drawn_without_a_draft() {
        let mut queue = CsvImportQueue::new();
        assert_eq!(frame(&mut queue, press(egui::Key::Enter)), None);
    }

    #[test]
    fn escape_skips_the_current_file() {
        let mut queue = queue_with(&[("a", b"t,x\n1,2\n"), ("b", b"t,x\n1,2\n")]);
        assert_eq!(frame(&mut queue, press(egui::Key::Escape)), None);
        assert_eq!(queue.current_mut().unwrap().path, path("b"));
    }

    #[test]
    fn enter_loads_when_a_time_choice_exists() {
        let mut queue = queue_with(&[("a", b"time_ms,x\n1,2\n")]);
        let event = frame(&mut queue, press(egui::Key::Enter));
        assert_eq!(
            event,
            Some(CsvImportEvent::Load {
                path: path("a"),
                config: CsvConfig {
                    delimiter: b',',
                    time: CsvTimeAxis::Column {
                        index: 0,
                        unit: CsvTimeUnit::Milliseconds,
                    },
                },
            })
        );
        assert!(queue.current_mut().is_none());
    }

    #[test]
    fn enter_does_nothing_without_a_time_choice() {
        let mut queue = queue_with(&[("a", b"a,b\n1,2\n")]);
        assert_eq!(frame(&mut queue, press(egui::Key::Enter)), None);
        assert_eq!(queue.current_mut().unwrap().path, path("a"));
    }

    #[test]
    fn enter_on_a_focused_control_does_not_load() {
        let mut queue = queue_with(&[("a", b"a,b\n1,2\n")]);
        let ctx = egui::Context::default();
        step(&ctx, &mut queue, egui::RawInput::default());
        step(&ctx, &mut queue, press(egui::Key::Tab));
        step(&ctx, &mut queue, press(egui::Key::Tab));
        step(&ctx, &mut queue, egui::RawInput::default());
        assert!(ctx.memory(|memory| memory.focused().is_some()));
        assert_eq!(step(&ctx, &mut queue, press(egui::Key::Enter)), None);
        assert_eq!(queue.current_mut().unwrap().path, path("a"));
    }

    #[test]
    fn enter_after_picking_a_column_with_the_keyboard_loads() {
        let mut queue = queue_with(&[("a", b"a,b\n1,2\n")]);
        let ctx = egui::Context::default();
        step(&ctx, &mut queue, egui::RawInput::default());
        step(&ctx, &mut queue, press(egui::Key::Tab));
        step(&ctx, &mut queue, press(egui::Key::Tab));
        step(&ctx, &mut queue, egui::RawInput::default());
        step(&ctx, &mut queue, press(egui::Key::Space));
        step(&ctx, &mut queue, egui::RawInput::default());
        let unit = queue.current_mut().unwrap().unit;
        assert_eq!(
            queue.current_mut().unwrap().choice,
            Some(CsvTimeChoice::Column(0))
        );
        assert_eq!(
            step(&ctx, &mut queue, press(egui::Key::Enter)),
            Some(CsvImportEvent::Load {
                path: path("a"),
                config: CsvConfig {
                    delimiter: b',',
                    time: CsvTimeAxis::Column { index: 0, unit },
                },
            })
        );
    }

    #[test]
    fn a_column_without_readable_sample_times_can_still_load() {
        let mut queue = queue_with(&[("a", b"gps_time,x\n,1\n,2\n")]);
        queue.current_mut().unwrap().choice = Some(CsvTimeChoice::Column(0));
        assert!(matches!(
            frame(&mut queue, press(egui::Key::Enter)),
            Some(CsvImportEvent::Load { .. })
        ));
    }

    #[test]
    fn escape_closing_the_separator_menu_keeps_the_file() {
        let mut queue = queue_with(&[("a", b"t,x\n1,2\n"), ("b", b"t,x\n1,2\n")]);
        let ctx = egui::Context::default();
        step(&ctx, &mut queue, egui::RawInput::default());
        step(&ctx, &mut queue, press(egui::Key::Tab));
        step(&ctx, &mut queue, egui::RawInput::default());
        step(&ctx, &mut queue, press(egui::Key::Space));
        step(&ctx, &mut queue, egui::RawInput::default());
        assert!(egui::Popup::is_any_open(&ctx));
        assert_eq!(step(&ctx, &mut queue, press(egui::Key::Escape)), None);
        step(&ctx, &mut queue, egui::RawInput::default());
        assert!(!egui::Popup::is_any_open(&ctx));
        assert_eq!(queue.current_mut().unwrap().path, path("a"));
    }

    #[test]
    fn a_wide_file_draws_without_panicking() {
        let mut header = Vec::new();
        let mut row = Vec::new();
        for i in 0..150 {
            header.push(format!("column_{i}"));
            row.push(format!("{}", i as f64 * 1.5));
        }
        let text = format!("{}\n{}\n", header.join(","), row.join(","));
        let mut queue = queue_with(&[("wide", text.as_bytes())]);
        assert_eq!(frame(&mut queue, egui::RawInput::default()), None);
        assert!(queue.current_mut().is_some());
    }
}
