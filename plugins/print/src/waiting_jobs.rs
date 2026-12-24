// SPDX-License-Identifier: MIT OR Apache-2.0
//! Prepared jobs that wait for a person, for example uploaded from a slicer. The panel lists
//! them and can add one to the queue; nothing here starts a print.
use super::{
    CHECK_QUEUE, E, NO_ADD_REPLY, NO_REPLY, NOT_READ, QUEUE_SILENT, button, checked, encode,
    estimate_text, execute, invalid, load, may_draw, message, no_reply, note_silence, now, panel,
    queue_view, request, save, text, unanswered,
};
use serde_json::{Value, json};

/// Starts with `queue-`, so an unanswered press silences the queue reads like the others.
pub(crate) const PREFIX: &str = "queue-add:";
const SHOWN: usize = 5;
/// The host refuses the whole panel, Stop included, for a longer control id.
const LONGEST_CONTROL_ID: usize = 64;
/// How long an unanswered list is left alone, so that it cannot slow down every refresh.
const RETRY_SECONDS: u64 = 300;
const MOST_UNCLEAR: usize = 20;
/// The end of the year 9999. A later time is not shown.
const LAST_TIME: u64 = 253_402_300_799;
const LEFT_ALONE: &str = "Waiting jobs are not shown: the print service did not answer when asked for them. It is asked again within 5 minutes.";
const UNCLEAR: &str = "Adding this job got no clear answer, so it may have happened. Look at the queue before you try again.";

enum Read {
    Jobs(Value),
    /// An older service without this route.
    Absent,
    /// Nothing was asked, because the service is slow or silent.
    NotAsked(&'static str),
    Failed(String),
}

fn read(printer: &str) -> Read {
    if load("waiting_retry").as_u64().is_some_and(|t| t > now()) {
        return Read::Failed(LEFT_ALONE.into());
    }
    if load("queue_silent") == true {
        return Read::NotAsked(QUEUE_SILENT);
    }
    if !may_draw() {
        return Read::NotAsked(NOT_READ);
    }
    let path = format!("/api/v1/jobs?printer={}", encode(printer));
    match request(&path, false, false, None) {
        Ok((404 | 405, _)) => Read::Absent,
        Ok((status, value)) => match checked(status, value) {
            Ok(value) if value["jobs"].is_array() => Read::Jobs(value),
            Ok(_) => Read::Failed(
                "Print service sent an unreadable list of waiting jobs. Refresh the panel.".into(),
            ),
            Err(error) => Read::Failed(message(error)),
        },
        Err(error) if unanswered(&error) => {
            note_silence(&no_reply(error, NO_REPLY));
            let _ = save("waiting_retry", &json!(now().saturating_add(RETRY_SECONDS)));
            Read::Failed(LEFT_ALONE.into())
        }
        Err(error) => Read::Failed(message(error)),
    }
}

/// Draws the waiting jobs of one printer. An older service adds nothing to the panel.
pub(crate) fn render(items: &mut Vec<panel::Item>, selected: &Value) {
    // A press counts only for the drawing it was made on.
    let _ = save("waiting", &Value::Null);
    let Some(printer) = selected.as_str() else {
        return;
    };
    let mut section = vec![];
    match read(printer) {
        Read::Jobs(list) => {
            let _ = save("waiting_known", &json!(true));
            render_jobs(&mut section, printer, &list);
        }
        Read::Absent => {
            let _ = save("waiting_known", &Value::Null);
        }
        // Whether this service has the route is not known yet: say nothing about it.
        Read::NotAsked(_) if load("waiting_known") != true => {}
        Read::NotAsked(why) => section.push(text(why.into())),
        Read::Failed(why) => section.push(text(why)),
    }
    if !section.is_empty() {
        items.push(panel::Item::Heading("Waiting jobs".into()));
        items.extend(section);
    }
}

fn render_jobs(items: &mut Vec<panel::Item>, printer: &str, list: &Value) {
    let mut jobs: Vec<(&str, &Value)> = list["jobs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|job| job["printer"] == printer && job["state"] == "ready")
        .filter_map(|job| Some((job["id"].as_str().filter(|id| !id.is_empty())?, job)))
        .collect();
    jobs.sort_by_key(|(_, job)| std::cmp::Reverse(job["added_at"].as_u64().unwrap_or(0)));
    // An unclear press is settled once the job is queued or gone.
    let mut unclear = unclear_presses();
    let before = unclear.len();
    unclear.retain(|mark| {
        mark["printer"] != printer
            || jobs
                .iter()
                .any(|(id, job)| mark["job"] == *id && job["queued"] != true)
    });
    if unclear.len() != before {
        let _ = save("waiting_unclear", &json!(unclear));
    }
    // Queued jobs have their own list. Here, copies would push out the jobs that still wait.
    jobs.retain(|(_, job)| job["queued"] != true);
    if jobs.is_empty() {
        items.push(text("No jobs wait for this printer.".into()));
    }
    let mut offered = vec![];
    for (id, job) in jobs.iter().take(SHOWN) {
        items.push(text(job_line(id, job)));
        if job["queued"] != false {
            continue;
        }
        if unclear.contains(&mark(printer, id)) {
            items.push(text(UNCLEAR.into()));
        }
        let control = format!("{PREFIX}{id}");
        if control.len() > LONGEST_CONTROL_ID {
            items.push(text(
                "This job's id is too long for a button. Use the queue-add command.".into(),
            ));
            continue;
        }
        items.push(button(&control, "Add to queue", true));
        offered.push(*id);
    }
    let hidden = jobs.len().saturating_sub(SHOWN);
    if list["more"] == true {
        items.push(text(format!(
            "More jobs wait: only the newest {SHOWN} are shown."
        )));
    } else if hidden > 0 {
        items.push(text(format!(
            "{hidden} more not shown: only the newest {SHOWN} are."
        )));
    }
    let _ = save("waiting", &json!({"printer": printer, "jobs": offered}));
}

fn job_line(id: &str, job: &Value) -> String {
    let name = queue_view::plain(job["name"].as_str().unwrap_or(""), 120);
    let mut line = if name.trim().is_empty() {
        queue_view::plain(id, 120)
    } else {
        name
    };
    let seconds = &job["estimate"]["seconds"];
    if seconds.as_f64().is_some_and(|s| s >= 0.0) {
        line.push_str(&format!(
            " — estimated {}",
            estimate_text(&json!({"seconds": seconds}))
        ));
    }
    if let Some(until) = job["expires_at"].as_u64().filter(|t| *t <= LAST_TIME) {
        let left = time_left(until.saturating_sub(now()));
        line.push_str(&format!(" — removed in {left} if not queued"));
    }
    line
}
/// A plugin cannot read the computer's time zone, so the panel tells the time left and not the
/// time of day. It is drawn again at least every 30 seconds.
fn time_left(seconds: u64) -> String {
    match (seconds / 86400, seconds / 3600, seconds % 3600 / 60) {
        (0, 0, 0) => "less than a minute".into(),
        (0, 0, m) => format!("{m} min"),
        (0, h, 0) => format!("{h} h"),
        (0, h, m) => format!("{h} h {m} min"),
        (1, ..) => "1 day".into(),
        (days, ..) => format!("{days} days"),
    }
}

#[cfg(test)]
mod tests {
    use super::time_left;
    #[test]
    fn time_left_is_short_and_never_rounded_up() {
        for (seconds, said) in [
            (0, "less than a minute"),
            (59, "less than a minute"),
            (60, "1 min"),
            (3599, "59 min"),
            (3600, "1 h"),
            (3719, "1 h 1 min"),
            (86399, "23 h 59 min"),
            (172_799, "1 day"),
            (172_800, "2 days"),
        ] {
            assert_eq!(time_left(seconds), said, "{seconds}");
        }
    }
}

fn mark(printer: &str, id: &str) -> Value {
    json!({"printer": printer, "job": id})
}
fn unclear_presses() -> Vec<Value> {
    load("waiting_unclear")
        .as_array()
        .cloned()
        .unwrap_or_default()
}

/// Adds one listed job to the queue, for the printer it was listed for. Each drawing can send
/// this once: after that, only a new list offers the button again.
pub(crate) fn add(id: &str) -> Result<(), E> {
    let drawn = load("waiting");
    let listed = drawn["jobs"]
        .as_array()
        .is_some_and(|jobs| jobs.iter().any(|job| job == id));
    let Some(printer) = drawn["printer"].as_str().filter(|_| listed) else {
        return Err(invalid(
            "This job is not in the current list of waiting jobs. Nothing was sent. Refresh the panel and look at the queue.",
        ));
    };
    if load("printer") != printer {
        return Err(invalid(
            "The selected printer changed since the panel was drawn. Nothing was added. Read the panel, then press again.",
        ));
    }
    save("waiting", &Value::Null)?;
    // Noted before sending, so that it is kept even if the host ends this call.
    let this = mark(printer, id);
    let mut unclear = unclear_presses();
    unclear.retain(|other| *other != this);
    let settled = unclear.clone();
    unclear.push(this);
    let extra = unclear.len().saturating_sub(MOST_UNCLEAR);
    save("waiting_unclear", &json!(unclear.split_off(extra)))?;
    let result = execute("queue-add", &json!({"job": id, "target": printer}));
    let no_clear_answer = result.as_ref().is_err_and(|error| {
        let said = message(error.clone());
        said == NO_ADD_REPLY || said.ends_with(CHECK_QUEUE)
    });
    if !no_clear_answer {
        let _ = save("waiting_unclear", &json!(settled));
    }
    result.map(|_| ())
}
