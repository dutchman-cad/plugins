// SPDX-License-Identifier: MIT OR Apache-2.0
//! Waiting jobs in the panel, against the mock service of the other tests.
use super::*;

const LIST: &str = "local:dutchman-print/api/v1/jobs?printer=bench";
const QUEUE: &str = "local:dutchman-print/api/v1/queue";

thread_local! {
    /// What the mock service answers for the list. None is an older service without the route.
    static LISTED: RefCell<Option<(u16, Value)>> = const { RefCell::new(None) };
    static POSTED: RefCell<Vec<Value>> = const { RefCell::new(Vec::new()) };
}
pub(super) fn answer_list(req: &net::Request) -> Result<net::Response, E> {
    assert!(matches!(req.method, net::Method::Get));
    match LISTED.with(|v| v.borrow().clone()) {
        Some((status, value)) => reply(status, value.to_string().as_bytes()),
        None => reply(405, b""),
    }
}
pub(super) fn note_queue_post(req: &net::Request) {
    if req.url == QUEUE && matches!(req.method, net::Method::Post) {
        POSTED.with(|v| {
            v.borrow_mut()
                .push(serde_json::from_slice(&req.body).unwrap())
        });
    }
}
fn list(status: u16, value: Value) {
    LISTED.with(|v| *v.borrow_mut() = Some((status, value)));
}
fn posted() -> Vec<Value> {
    POSTED.with(|v| v.borrow().clone())
}
fn job(n: u64, queued: bool) -> Value {
    let mut job = json!({"id": format!("job-{n}"), "printer": "bench", "name": format!("Part {n}"),
        "state": "ready", "estimate": {"seconds": 3720}, "added_at": 1_798_000_000 + n,
        "queued": queued});
    if !queued {
        job["expires_at"] = json!(1_798_064_396);
    }
    job
}
/// A panel on the printing printer, with an answering service.
fn panel_with(listed: Option<Value>) {
    fresh_panel();
    LISTED.with(|v| *v.borrow_mut() = listed.map(|value| (200, value)));
    POSTED.with(|v| v.borrow_mut().clear());
    HUNG.with(|v| *v.borrow_mut() = Some("none".into()));
}
fn headed(items: &[panel::Item]) -> bool {
    items
        .iter()
        .any(|item| matches!(item, panel::Item::Heading(h) if h == "Waiting jobs"))
}
fn buttons(items: &[panel::Item]) -> Vec<String> {
    items
        .iter()
        .filter_map(|item| match item {
            panel::Item::Button(b) if b.id.starts_with(waiting_jobs::PREFIX) => {
                assert_eq!(b.label, "Add to queue");
                Some(b.id.clone())
            }
            _ => None,
        })
        .collect()
}
fn rows(items: &[panel::Item]) -> Vec<String> {
    texts(items)
        .into_iter()
        .filter(|line| line.starts_with("Part "))
        .collect()
}

#[test]
fn the_newest_five_are_listed_and_queued_ones_take_no_place() {
    let jobs: Vec<Value> = [3, 7, 1, 6, 2, 5, 4]
        .into_iter()
        .map(|n| job(n, n == 6))
        .collect();
    panel_with(Some(json!({"jobs": jobs, "more": false})));
    let items = refresh();
    assert!(headed(&items));
    let shown = rows(&items);
    assert_eq!(shown.len(), 5);
    // Its time is long over; time_left has a test of its own.
    assert_eq!(
        shown[0],
        "Part 7 — estimated 1 h 2 min — removed in less than a minute if not queued"
    );
    assert!(!says(&items, "Part 6 "), "it is in the queue's own list");
    assert!(shown[4].starts_with("Part 2 "));
    assert_eq!(
        buttons(&items),
        [
            "queue-add:job-7",
            "queue-add:job-5",
            "queue-add:job-4",
            "queue-add:job-3",
            "queue-add:job-2"
        ]
    );
    assert!(says(&items, "1 more not shown"));
    assert_eq!(enabled(&items, "stop"), Some(true));

    panel_with(Some(json!({"jobs": [job(1, false)], "more": true})));
    assert!(says(&refresh(), "More jobs wait"));
    panel_with(Some(json!({"jobs": [job(1, false)], "more": false})));
    let items = refresh();
    assert!(!says(&items, "More jobs wait") && !says(&items, "more not shown"));
    for jobs in [json!([]), json!([job(1, true)])] {
        panel_with(Some(json!({"jobs": jobs, "more": false})));
        assert!(says(&refresh(), "No jobs wait for this printer."));
    }
}

#[test]
fn the_button_adds_that_job_for_its_printer_and_starts_nothing() {
    // The mocks refuse a request to execute a command.
    panel_with(Some(json!({"jobs": [job(2, false), job(1, false)]})));
    refresh();
    save("copies", &json!("7")).unwrap();
    REQUESTS.with(|v| v.borrow_mut().clear());
    press("queue-add:job-1");
    assert_eq!(posted(), [json!({"job": "job-1", "target": "bench"})]);
    assert_eq!(requests(), [QUEUE]);
    assert!(load("error").is_null());
    // The same drawing cannot send it again.
    press("queue-add:job-1");
    assert_eq!(posted().len(), 1);
    assert!(load("error").as_str().unwrap().contains("Nothing was sent"));
    list(200, json!({"jobs": [job(2, false), job(1, true)]}));
    let items = refresh();
    assert_eq!(buttons(&items), ["queue-add:job-2"]);
    assert!(!says(&items, "no clear answer"));
}

#[test]
fn a_press_for_an_unlisted_job_or_another_printer_sends_nothing() {
    use panel::Guest;
    panel_with(Some(json!({"jobs": [job(1, false)]})));
    refresh();
    press("queue-add:other");
    assert!(posted().is_empty());
    // The printer choice changed in the same event as the press.
    Print::handle(panel::Event::Action(panel::Action {
        id: "queue-add:job-1".into(),
        inputs: vec![("printer".into(), panel::Value::Selected(1))],
        camera: None,
    }))
    .unwrap();
    assert!(posted().is_empty());
    assert!(load("error").as_str().unwrap().contains("changed since"));
}

#[test]
fn an_older_service_leaves_the_panel_as_it_was() {
    use panel::Guest;
    let mut drawings = vec![];
    for answer in [
        (404, json!({"error": "Not found."})),
        (405, Value::Null),
        (405, json!({"error": "Method not allowed."})),
    ] {
        panel_with(None);
        list(answer.0, answer.1);
        let items = refresh();
        assert!(!headed(&items));
        assert!(load("error").is_null());
        assert!(load("stale") != true);
        assert_eq!(enabled(&items, "stop"), Some(true));
        assert!(requests().last().unwrap().contains("/history?"));
        drawings.push(format!("{items:?}"));
        // Nothing about waiting jobs appears while such a service is slow either.
        save("started", &json!(now() - DRAW_SECONDS - 1)).unwrap();
        assert!(!headed(&Print::render()));
    }
    // The drawing is the same as one without this section.
    panel_with(None);
    Print::handle(panel::Event::Refresh).unwrap();
    let drawn = format!("{:?}", Print::render());
    assert!(drawings.iter().all(|d| *d == drawn));
}

#[test]
fn a_hung_list_is_left_alone_and_keeps_stop() {
    use panel::Guest;
    panel_with(Some(json!({"jobs": [job(1, false)]})));
    HUNG.with(|v| *v.borrow_mut() = Some("/api/v1/jobs?printer=bench".into()));
    let count = || requests().iter().filter(|url| *url == LIST).count();
    let items = refresh();
    assert_eq!(count(), 1);
    assert_eq!(requests().last().map(String::as_str), Some(LIST));
    assert_eq!(enabled(&items, "stop"), Some(true));
    assert!(says(&items, "Waiting jobs are not shown"));
    assert!(buttons(&items).is_empty());
    // The status may be old now, so a Dispatch drawn before the wait is refused.
    press("dispatch:entry/1");
    assert_eq!(load("error"), OLD_STATUS_START);
    // Neither a redraw nor the next refresh waits for it again, and the rest is read.
    Print::render();
    let items = refresh();
    assert_eq!(count(), 1);
    assert!(requests().last().unwrap().contains("/history?"));
    assert_eq!(enabled(&items, "stop"), Some(true));
    // Later it is asked again.
    save("waiting_retry", &json!(now() - 1)).unwrap();
    HUNG.with(|v| *v.borrow_mut() = Some("none".into()));
    assert_eq!(buttons(&refresh()), ["queue-add:job-1"]);
}

#[test]
fn nothing_is_listed_while_the_queue_or_the_service_is_silent() {
    for silent in ["/api/v1/queue?details=true", "/api/v1/printers"] {
        panel_with(Some(json!({"jobs": [job(1, false)]})));
        refresh();
        REQUESTS.with(|v| v.borrow_mut().clear());
        HUNG.with(|v| *v.borrow_mut() = Some(silent.into()));
        let items = refresh();
        assert!(!requests().contains(&LIST.to_string()), "{silent}");
        assert!(headed(&items), "{silent}");
        assert!(buttons(&items).is_empty(), "{silent}");
        assert_eq!(enabled(&items, "stop"), Some(true), "{silent}");
    }
}

#[test]
fn a_failed_or_unreadable_list_is_said_and_keeps_stop() {
    for (status, value, expected) in [
        (500, json!({"error": "Storage failed."}), "Storage failed."),
        (503, Value::Null, "Print service is unavailable."),
        (200, json!([]), "unreadable list of waiting jobs"),
        (200, json!({"jobs": 3}), "unreadable list of waiting jobs"),
    ] {
        panel_with(None);
        list(status, value);
        let items = refresh();
        assert!(headed(&items) && says(&items, expected), "{expected}");
        assert_eq!(enabled(&items, "stop"), Some(true), "{expected}");
        assert!(load("error").is_null());
    }
}

#[test]
fn an_unclear_add_says_so_until_the_queue_shows_it_and_is_sent_once() {
    for failure in ["lost", "500"] {
        panel_with(Some(json!({"jobs": [job(1, false)]})));
        refresh();
        HUNG.with(|v| *v.borrow_mut() = None);
        if failure == "lost" {
            lose_reply();
        } else {
            answer(500, &json!({"error": "Storage failed."}));
        }
        press("queue-add:job-1");
        let error = load("error").as_str().unwrap().to_string();
        assert!(error.contains("may or may not"), "{error}");
        assert!(error.contains("the queue before you"), "{error}");
        HUNG.with(|v| *v.borrow_mut() = Some("none".into()));
        // The next refreshes repeat the warning beside the job and send nothing.
        for _ in 0..2 {
            let items = refresh();
            assert!(says(&items, "it may have happened"), "{failure}");
            assert_eq!(buttons(&items), ["queue-add:job-1"]);
            assert_eq!(enabled(&items, "stop"), Some(true));
        }
        assert_eq!(posted().len(), 1, "{failure}");
        list(200, json!({"jobs": [job(1, true)]}));
        let items = refresh();
        assert!(!says(&items, "it may have happened"));
        assert!(buttons(&items).is_empty());
        assert_eq!(load("waiting_unclear"), json!([]));
    }
    // A clear refusal leaves no such warning.
    panel_with(Some(json!({"jobs": [job(1, false)]})));
    refresh();
    HUNG.with(|v| *v.borrow_mut() = None);
    answer(409, &json!({"error": "Not possible."}));
    press("queue-add:job-1");
    assert_eq!(load("error"), "Not possible.");
    HUNG.with(|v| *v.borrow_mut() = Some("none".into()));
    assert!(!says(&refresh(), "it may have happened"));
}

#[test]
fn odd_jobs_cannot_break_the_panel() {
    let long = "x".repeat(60);
    panel_with(Some(json!({"jobs": [
        7,
        {"id": "", "printer": "bench", "state": "ready", "queued": false},
        {"id": "elsewhere", "printer": "shelf", "state": "ready", "name": "Part E", "queued": false},
        {"id": "going", "printer": "bench", "state": "printing", "name": "Part G", "queued": false},
        {"id": long, "printer": "bench", "state": "ready", "name": "Part L", "queued": false},
        {"id": "odd", "printer": "bench", "state": "ready", "name": format!("Part\n\u{202e}{}", "n".repeat(5000)),
         "estimate": {"seconds": -4}, "added_at": "x", "expires_at": u64::MAX, "queued": false},
        {"id": "unsure", "printer": "bench", "state": "ready", "name": "Part U"}
    ], "more": "yes"})));
    let items = refresh();
    // The host refuses the whole panel for a control id over 64 bytes.
    assert!(items.iter().all(|item| !matches!(item,
        panel::Item::Button(b) if b.id.len() > 64)));
    assert_eq!(buttons(&items), ["queue-add:odd"]);
    assert!(says(&items, "too long for a button"));
    assert_eq!(rows(&items), ["Part L", "Part U"]);
    let odd = texts(&items)
        .into_iter()
        .find(|line| line.starts_with("Partnnn"))
        .unwrap();
    assert_eq!(odd.len(), 120);
    assert_eq!(enabled(&items, "stop"), Some(true));
}

#[test]
fn a_printer_chosen_on_a_reordered_list_is_the_one_drawn() {
    use panel::Guest;
    let add = |index: u32| {
        Print::handle(panel::Event::Action(panel::Action {
            id: "queue-add:job-1".into(),
            inputs: vec![("printer".into(), panel::Value::Selected(index))],
            camera: None,
        }))
        .unwrap();
    };
    for index in [0, 1] {
        panel_with(Some(json!({"jobs": [job(1, false)]})));
        refresh();
        // The list is reordered after the drawing, so the index no longer matches it.
        save("printers", &json!([fleet()[1], fleet()[0]])).unwrap();
        add(index);
        if index == 0 {
            // The drawn printer, which is the one the job waits for.
            assert_eq!(posted(), [json!({"job": "job-1", "target": "bench"})]);
        } else {
            assert!(posted().is_empty());
            assert!(load("error").as_str().unwrap().contains("changed since"));
        }
    }
}
