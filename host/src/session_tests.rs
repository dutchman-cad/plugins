// SPDX-License-Identifier: MIT OR Apache-2.0
#![allow(clippy::unwrap_used, clippy::panic)]
use super::*;
use crate::runtime::panel_types::Button;
use crate::terminal::Lines;
use std::{
    collections::{HashMap, HashSet},
    sync::Mutex,
};

const GRACE: Duration = Duration::from_millis(40);
/// Longer than everything that is typed meanwhile.
const SLOW: Duration = Duration::from_millis(900);

/// A plugin whose every button asks for the entry of the same name.
#[derive(Default)]
struct Fake {
    log: Arc<Mutex<Vec<String>>>,
    /// Entries whose answer takes this long.
    slow: HashMap<&'static str, Duration>,
    /// Entries that answer with a refusal.
    refused: HashSet<&'static str>,
    /// Presses that ask for nothing this many times: once while the plugin only reads what a Stop
    /// would end, more often while nothing runs yet.
    too_early: Mutex<HashMap<&'static str, usize>>,
    /// Questions answered with no.
    declined: HashSet<&'static str>,
    /// How drawings go, in order; the ones after them are fine.
    drawings: Mutex<VecDeque<&'static str>>,
}

impl Fake {
    fn note(&self, what: String) {
        self.log.lock().unwrap().push(what);
    }
}

impl Calls for Fake {
    type Instance = ();
    type Approval = ();
    fn handle(&self, event: Event) -> (Arc<AtomicBool>, Call<Handled<()>>) {
        let holds: Arc<AtomicBool> = Arc::default();
        let mut queued = vec![];
        let mut wait = Duration::ZERO;
        match event {
            Event::Action(action) if action.id == "save" => {
                // Sends something that must arrive, and then asks for a print.
                holds.store(true, Ordering::SeqCst);
                wait = SLOW;
                self.note("save".into());
                queued.push(("print".to_string(), "{}".to_string()));
            }
            Event::Action(action) if action.id == "both" => {
                queued = ["stop", "pause"].map(|e| (e.into(), "{}".into())).to_vec();
            }
            Event::Action(action) => {
                let mut early = self.too_early.lock().unwrap();
                if let Some(left) = early.get_mut(action.id.as_str()).filter(|n| **n > 0) {
                    *left -= 1;
                    self.note(format!("nothing to {}", action.id));
                } else {
                    queued.push((action.id, "{}".to_string()));
                }
            }
            Event::Executed(e) => self.note(format!(
                "told {} {}",
                e.entry,
                if e.outcome.is_ok() { "ok" } else { "failed" }
            )),
            _ => {}
        }
        let call = async move {
            tokio::time::sleep(wait).await;
            Ok(Handled {
                instance: (),
                queued,
                refresh: None,
            })
        };
        (holds, Box::pin(call))
    }
    fn draw(&self, (): ()) -> Call<Drawing> {
        let how = self.drawings.lock().unwrap().pop_front().unwrap_or("ok");
        Box::pin(async move {
            match how {
                "hangs" => std::future::pending().await,
                "fails" => anyhow::bail!("no picture"),
                _ => {}
            }
            let button = |id: &str| {
                Item::Button(Button {
                    id: id.into(),
                    label: id.into(),
                    enabled: true,
                })
            };
            Ok(Drawing {
                items: ["print", "pause", "stop", "cancel", "save", "both", "export"]
                    .map(button)
                    .to_vec(),
                refresh: None,
            })
        })
    }
    fn ask(&self, entry: &str, _: &str, _: &mut Input) -> Result<()> {
        self.note(format!("ask {entry}"));
        ensure!(!self.declined.contains(entry), "denied");
        Ok(())
    }
    fn run(&self, entry: String, _: String, (): ()) -> Call<String> {
        self.note(format!("run {entry}"));
        let wait = self.slow.get(entry.as_str()).copied().unwrap_or_default();
        let refused = self.refused.contains(entry.as_str());
        let log = self.log.clone();
        Box::pin(async move {
            tokio::time::sleep(wait).await;
            log.lock().unwrap().push(format!("answer {entry}"));
            ensure!(!refused, "refused");
            Ok("sent".into())
        })
    }
    fn physical(&self, entry: &str) -> bool {
        entry != "export"
    }
    fn widget(&self) -> bool {
        false
    }
    fn show(&self, _: &[Item], _: (bool, bool)) {
        self.note("draw".into());
    }
    fn say(&self, text: &str) {
        self.note(format!("say {text}"));
    }
    fn warn(&self, text: &str) {
        self.note(format!("warn {text}"));
    }
}

/// Types the lines, each after its pause in milliseconds, and returns what happened.
async fn typed(fake: Fake, person: bool, lines: &[(u64, &str)]) -> Vec<String> {
    let lines = lines
        .iter()
        .map(|(pause, line)| (Duration::from_millis(*pause), format!("{line}\n")))
        .collect();
    let input = Input::typed(Lines::typed(lines), GRACE, person);
    let run = Session::new(&fake, input).run();
    tokio::time::timeout(Duration::from_secs(20), run)
        .await
        .unwrap()
        .unwrap();
    let log = fake.log.lock().unwrap();
    log.clone()
}

/// What was asked for, run, answered and told, without drawings and messages.
fn deeds(log: &[String]) -> Vec<&str> {
    let quiet = |l: &&str| *l != "draw" && !l.starts_with("say ") && !l.starts_with("warn ");
    log.iter().map(String::as_str).filter(quiet).collect()
}

fn slow_print() -> Fake {
    Fake {
        slow: HashMap::from([("print", SLOW)]),
        ..Fake::default()
    }
}

fn says(log: &[String], text: &str) -> usize {
    log.iter().filter(|l| l.contains(text)).count()
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_and_cancel_go_out_while_a_start_has_no_answer() {
    for stop in ["stop", "cancel"] {
        for person in [true, false] {
            let log = typed(
                slow_print(),
                person,
                &[(0, "print"), (200, stop), (0, "quit")],
            )
            .await;
            let expected = [
                "ask print".to_string(),
                "run print".into(),
                format!("ask {stop}"),
                format!("run {stop}"),
                format!("answer {stop}"),
                "answer print".into(),
                // The older answer is not the last word.
                "told print ok".into(),
                format!("told {stop} ok"),
            ];
            assert_eq!(deeds(&log), expected, "{log:?}");
            assert_eq!(says(&log, "The answer to print came after"), 1, "{log:?}");
            // Drawn once more, when both are answered.
            assert_eq!(log.last().unwrap(), "draw", "{log:?}");
            assert_eq!(log.iter().filter(|l| *l == "draw").count(), 2, "{log:?}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stop_that_came_too_early_is_pressed_again_after_the_start() {
    for refused in [false, true] {
        let mut fake = slow_print();
        if refused {
            fake.refused.insert("stop");
        } else {
            fake.too_early.lock().unwrap().insert("stop", 2);
        }
        let log = typed(fake, true, &[(0, "print"), (200, "stop"), (0, "quit")]).await;
        let asked = if refused { 2 } else { 1 };
        assert_eq!(says(&log, "ask stop"), asked, "{log:?}");
        assert_eq!(says(&log, "stop is pressed again now"), 1, "{log:?}");
        let answered = log.iter().position(|l| l == "answer print").unwrap();
        let last = log.iter().rposition(|l| l == "run stop").unwrap();
        assert!(answered < last, "{log:?}");
    }
}

/// A Start makes the plugin forget what it knew of the running print, so the first press only
/// reads that again.
#[tokio::test(flavor = "multi_thread")]
async fn one_stop_press_asks_while_the_start_has_no_answer() {
    for person in [true, false] {
        let fake = slow_print();
        fake.too_early.lock().unwrap().insert("stop", 1);
        let log = typed(fake, person, &[(0, "print"), (200, "stop"), (0, "quit")]).await;
        let answered = log.iter().position(|l| l == "answer print").unwrap();
        assert_eq!(says(&log[..answered], "run stop"), 1, "{log:?}");
        assert_eq!(says(&log, "ask stop"), 1, "{log:?}");
        assert_eq!(says(&log, "run print"), 1, "{log:?}");
        assert_eq!(says(&log, "pressed again now"), 0, "{log:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_drawing_that_hangs_does_not_hold_up_a_stop_during_a_start() {
    let fake = slow_print();
    fake.too_early.lock().unwrap().insert("stop", 1);
    // Only the first drawing, which opens the panel, comes in time.
    fake.drawings.lock().unwrap().extend(["ok", "hangs"]);
    let lines = [(0, "print"), (200, "stop"), (0, "quit"), (1500, "stop")];
    let log = typed(fake, true, &lines).await;
    let answered = log.iter().position(|l| l == "answer print").unwrap();
    assert_eq!(says(&log[..answered], "run stop"), 1, "{log:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn closing_at_once_names_a_stop_that_was_not_sent() {
    let fake = slow_print();
    fake.too_early.lock().unwrap().insert("stop", 2);
    let lines = [(0, "print"), (200, "stop"), (0, "quit"), (0, "quit")];
    let log = typed(fake, true, &lines).await;
    assert_eq!(says(&log, "run stop"), 0, "{log:?}");
    assert_eq!(says(&log, "stop was not sent."), 1, "{log:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stop_that_the_person_declines_is_not_asked_again() {
    let mut fake = slow_print();
    fake.declined.insert("stop");
    let log = typed(fake, true, &[(0, "print"), (200, "stop"), (0, "quit")]).await;
    assert_eq!(says(&log, "ask stop"), 1, "{log:?}");
    assert_eq!(says(&log, "run stop"), 0, "{log:?}");
    assert_eq!(says(&log, "told stop failed"), 1, "{log:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_stop_does_not_wait_for_the_first() {
    let mut fake = slow_print();
    fake.slow.insert("stop", SLOW / 2);
    let log = typed(
        fake,
        true,
        &[(0, "print"), (150, "stop"), (150, "stop"), (0, "quit")],
    )
    .await;
    let answered = log.iter().position(|l| l.starts_with("answer")).unwrap();
    assert_eq!(says(&log[..answered], "run stop"), 2, "{log:?}");
    assert_eq!(says(&log, "told stop ok"), 2, "{log:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn other_presses_are_refused_meanwhile_and_keep_their_order_in_a_script() {
    let lines = [(0, "print"), (200, "pause"), (0, "quit")];
    let log = typed(slow_print(), true, &lines).await;
    assert_eq!(says(&log, "Not done: pause. print has no answer yet."), 1);
    assert_eq!(says(&log, "run pause"), 0, "{log:?}");
    let log = typed(slow_print(), false, &lines).await;
    assert_eq!(
        deeds(&log)[1..5],
        ["run print", "answer print", "told print ok", "ask pause"],
        "{log:?}"
    );
    // Typed before a Stop, it could undo the Stop.
    let lines = [(0, "print"), (200, "pause"), (0, "stop"), (0, "quit")];
    let log = typed(slow_print(), false, &lines).await;
    assert_eq!(says(&log, "Not done: pause. It was typed before stop."), 1);
    assert_eq!(says(&log, "run pause"), 0, "{log:?}");
    assert_eq!(says(&log, "run stop"), 1, "{log:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_that_must_arrive_goes_on_and_starts_nothing_after_a_stop() {
    let log = typed(
        Fake::default(),
        true,
        &[(0, "save"), (200, "stop"), (0, "quit")],
    )
    .await;
    assert_eq!(says(&log, "run stop"), 1, "{log:?}");
    assert_eq!(says(&log, "run print"), 0, "{log:?}");
    assert_eq!(says(&log, "Not done: print."), 1, "{log:?}");
    assert_eq!(says(&log, "Not finished"), 0, "{log:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn quit_waits_for_the_answer_and_a_second_quit_does_not() {
    let log = typed(slow_print(), true, &[(0, "print"), (200, "quit")]).await;
    assert_eq!(says(&log, "Waiting for the answer to print"), 1, "{log:?}");
    assert_eq!(says(&log, "told print ok"), 1, "{log:?}");
    // Stop still works while the panel closes.
    let lines = [(0, "print"), (200, "quit"), (0, "stop")];
    let log = typed(slow_print(), true, &lines).await;
    assert_eq!(says(&log, "told stop ok"), 1, "{log:?}");
    let lines = [(0, "print"), (200, "quit"), (0, "quit")];
    let log = typed(slow_print(), true, &lines).await;
    assert_eq!(says(&log, "answer print"), 0, "{log:?}");
    assert_eq!(says(&log, "Check the printer before"), 1, "{log:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn queued_work_runs_once_whatever_the_drawing_does() {
    // Two machine actions: nothing is drawn before the first, and the one after each may fail
    // or, until a Stop is typed, hang.
    for (press, entries) in [("both", vec!["stop", "pause"]), ("export", vec!["export"])] {
        for how in ["ok", "fails", "hangs"] {
            let fake = Fake::default();
            // The first drawing opens the panel. Before `export` there is one of its own.
            fake.drawings.lock().unwrap().extend(["ok", how]);
            let mut lines = vec![(0, press)];
            if how == "hangs" && press == "both" {
                lines.push((300, "stop"));
            }
            lines.push((300, "quit"));
            let log = typed(fake, true, &lines).await;
            for entry in &entries {
                let runs = says(&log, &format!("run {entry}"));
                let stopped = how == "hangs" && press == "both";
                let expected = match *entry {
                    "stop" if stopped => 2,
                    // Asked for before the Stop, so not run after it.
                    "pause" if stopped => 0,
                    _ => 1,
                };
                assert_eq!(runs, expected, "{press} {how} {entry} {log:?}");
                assert_eq!(says(&log, &format!("told {entry} ok")), expected);
            }
            if how == "fails" && press == "both" {
                let said = "stop was done, but the panel could not show it: no picture";
                assert_eq!(says(&log, said), 1, "{log:?}");
            }
        }
    }
}
