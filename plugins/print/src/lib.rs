// SPDX-License-Identifier: MIT OR Apache-2.0
wit_bindgen::generate!({ path: "../../wit", world: "panel-plugin" });
use exports::solidcraft::plugin::{command, panel};
use serde_json::{Value, json};
use solidcraft::plugin::types::PluginError as E;
#[cfg(not(test))]
use solidcraft::plugin::{host, net, store};
use std::time::{SystemTime, UNIX_EPOCH};
#[cfg(test)]
use tests::{host, net, store};
mod queue_view;
mod waiting_jobs;
struct Print;
fn invalid(s: impl ToString) -> E {
    E::Invalid(s.to_string())
}
fn load(key: &str) -> Value {
    store::get(key)
        .ok()
        .flatten()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(Value::Null)
}
fn save(key: &str, value: &Value) -> Result<(), E> {
    store::set(key, &serde_json::to_vec(value).map_err(invalid)?)
}
fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}
fn api(path: &str, post: bool, mesh: bool) -> Result<Value, E> {
    api_body(path, post, mesh, None)
}
const NO_REPLY: &str =
    "The print service did not answer. Check that it is running. Printer status here may be old.";
const NO_ACTION_REPLY: &str = "Check the printer before you do anything else: the print service did not answer, so this command may or may not have reached it. To stop a print now, use the printer's own controls.";
const SELECTION_CHANGED: &str =
    "The selected printer changed since the panel was drawn. Read the panel, then press again.";
const UNKNOWN_OUTCOME: &str = "Check the printer before you do anything else: this command may or may not have reached it. To stop a print now, use the printer's own controls.";
const CHECK_FIRST: &str = "Check the printer before you do anything else";
/// Most printers whose message is kept.
const CHECK_NOTES: usize = 16;
/// Keeps a "check the printer" message until the person acts on that printer or dismisses it;
/// the next good status read must not take it away.
fn keep_check_note(printer: &str, text: &str) -> Result<(), E> {
    let mut notes = load("check_first").as_object().cloned().unwrap_or_default();
    if notes.len() >= CHECK_NOTES && !notes.contains_key(printer) {
        return Ok(());
    }
    notes.insert(printer.into(), json!(text));
    save("check_first", &Value::Object(notes))
}
fn drop_check_note(printer: &Value) -> Result<(), E> {
    let mut notes = load("check_first").as_object().cloned().unwrap_or_default();
    match printer.as_str() {
        Some(id) if notes.remove(id).is_some() => save("check_first", &Value::Object(notes)),
        _ => Ok(()),
    }
}
const NO_ADD_REPLY: &str = "The print service did not answer. The job may or may not be in the queue: read the queue before you add it again.";
const NO_CHANGE_REPLY: &str = "The print service did not answer. The queue may or may not have changed: check the queue before you try again.";
const CHECK_QUEUE: &str =
    "The queue may or may not have changed: check the queue before you try again.";
const OLD_STATUS_START: &str = "This status may be old. Refresh the panel, then press again.";
const REVIEW_FIRST: &str =
    "Nothing was dispatched yet. Check the job below, then press Dispatch again.";
const NOT_OFFERED: &str = "Nothing was dispatched: this job had no Dispatch button yet. Read the panel, then press Dispatch again.";
const NOT_READ: &str =
    "Not read: the print service is slow or did not answer. It is read again at the next refresh.";
const NO_COPIES: &str = "This version of Dutchman Print does not support copies yet. Nothing was added. Update Dutchman Print, or set copies to 1.";
const QUEUE_SILENT: &str =
    "The print service did not answer about the queue. It is read again at the next refresh.";
/// After an unanswered queue request the queue is left alone until a refresh, so that
/// drawing the panel, Stop included, does not wait for it again after every press.
fn note_silence(error: &E) {
    if matches!(error, E::Failed(s) if s == NO_REPLY || s == NO_ADD_REPLY || s == NO_CHANGE_REPLY) {
        let _ = save("queue_silent", &json!(true));
    }
}
fn queue_read(path: &str) -> Result<Value, E> {
    if load("queue_silent") == true {
        return Err(E::Failed(QUEUE_SILENT.into()));
    }
    let result = draw_read(path);
    if let Err(error) = &result {
        note_silence(error);
    }
    result
}
/// What the service assumed or did not check about a job, as cleaned plain text.
fn job_note(job: &Value) -> Option<String> {
    let note = service_text(job["estimate"]["note"].as_str()?);
    (!note.is_empty()).then(|| format!("Note from Print: {note}"))
}
/// The note of the job a dispatch review is bound to, which the panel has not read yet.
fn dispatch_note(challenge: &Value) -> Option<String> {
    let id = challenge["job"].as_str()?;
    match queue_read(&format!("/api/v1/jobs/{}", encode(id))) {
        Ok(job) => job_note(&job),
        Err(_) => Some(
            "Print's notes about this job could not be read. Read the review below before you dispatch."
                .into(),
        ),
    }
}
/// The host's two transport failures: no reply came back.
fn unanswered(error: &E) -> bool {
    match error {
        E::Failed(s) => s == "Local service request failed",
        E::Limit(s) => s == "Local request exceeded 20 seconds",
        _ => false,
    }
}
/// Replaces the host's two transport failures; every other error already says more.
fn no_reply(error: E, text: &str) -> E {
    if unanswered(&error) {
        E::Failed(text.into())
    } else {
        error
    }
}
fn api_body(path: &str, post: bool, mesh: bool, body: Option<&Value>) -> Result<Value, E> {
    let (status, value) = request(path, post, mesh, body).map_err(|e| no_reply(e, NO_REPLY))?;
    if mesh {
        checked_upload(status, value)
    } else {
        checked(status, value)
    }
}
fn request(path: &str, post: bool, mesh: bool, body: Option<&Value>) -> Result<(u16, Value), E> {
    request_method(
        path,
        if post {
            net::Method::Post
        } else {
            net::Method::Get
        },
        mesh,
        body,
    )
}
fn request_method(
    path: &str,
    method: net::Method,
    mesh: bool,
    body: Option<&Value>,
) -> Result<(u16, Value), E> {
    let response = net::fetch(&net::Request {
        method,
        url: format!("local:dutchman-print{path}"),
        headers: body
            .map(|_| vec![("Content-Type".into(), "application/json".into())])
            .unwrap_or_default(),
        body: body.map(|v| v.to_string().into_bytes()).unwrap_or_default(),
        mesh: mesh.then_some(net::MeshBody {
            bodies: vec![],
            format: net::MeshFormat::ThreeMf,
            quality: net::MeshQuality::Standard,
        }),
    })
    .inspect_err(|error| {
        if unanswered(error) {
            let _ = save("stale", &json!(true));
        }
    })?;
    decode_response(response.status, &response.body)
}
/// Longest a call may have run before drawing starts no further request. One request can
/// wait 20 seconds and the host ends the whole call after 30.
const DRAW_SECONDS: u64 = 6;
/// Whether drawing may still ask the service. Not while the status may be old: after one
/// unanswered request the next would likely hang too, and Stop would never be drawn.
fn may_draw() -> bool {
    load("stale") != true && in_time()
}
/// Whether this call still has room for another request.
fn in_time() -> bool {
    load("started")
        .as_u64()
        .is_none_or(|t| now().saturating_sub(t) <= DRAW_SECONDS)
}
/// A read made only to draw the panel.
fn draw_read(path: &str) -> Result<Value, E> {
    if !may_draw() {
        return Err(E::Failed(NOT_READ.into()));
    }
    api(path, false, false)
}
/// Sends a queue change. A reply that does not say what happened says to look before
/// repeating it.
fn queue_send(
    path: &str,
    method: net::Method,
    body: Option<&Value>,
    silent: &str,
) -> Result<(u16, Value), E> {
    request_method(path, method, false, body).map_err(|error| {
        if unanswered(&error) {
            E::Failed(silent.into())
        } else if matches!(error, E::Invalid(_)) {
            check_queue(error)
        } else {
            error
        }
    })
}
fn check_queue(error: E) -> E {
    E::Failed(format!("{} {CHECK_QUEUE}", message(error)))
}
fn queue_reply(status: u16, value: Value) -> Result<Value, E> {
    checked(status, value).map_err(|error| {
        if status >= 500 {
            check_queue(error)
        } else {
            error
        }
    })
}
fn queue_write(
    path: &str,
    method: net::Method,
    body: Option<&Value>,
    silent: &str,
) -> Result<Value, E> {
    let (status, value) = queue_send(path, method, body, silent)?;
    queue_reply(status, value)
}
const MAX_RESPONSE: usize = 4 * 1024 * 1024;
fn decode_response(status: u16, body: &[u8]) -> Result<(u16, Value), E> {
    if body.len() > MAX_RESPONSE {
        return Err(invalid(
            "Print service response is too large. Check the service before trying again.",
        ));
    }
    let value = if body.is_empty() {
        Value::Null
    } else {
        match serde_json::from_slice(body) {
            Ok(value) => value,
            Err(_) if !(200..300).contains(&status) => Value::Null,
            Err(_) => {
                return Err(invalid(
                    "Print service sent an unreadable reply. Check the service before trying again.",
                ));
            }
        }
    };
    Ok((status, value))
}
fn checked(status: u16, value: Value) -> Result<Value, E> {
    if !(200..300).contains(&status) {
        let fallback = match status {
            401 | 403 => {
                "Print service denied access. Check your access settings before trying again."
            }
            404 => {
                "Print service could not find the requested item. Refresh its status before trying again."
            }
            409 | 422 => "Print service refused the command. Request a new review.",
            408 | 504 => "Print service request timed out. Check its status before trying again.",
            503 => "Print service is unavailable. Check the service before trying again.",
            500..=599 => "Print service failed. Check the service before trying again.",
            _ => "Print service request failed. Check its status before trying again.",
        };
        return Err(E::Failed(
            value
                .get("error")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(fallback)
                .chars()
                .take(1024)
                .collect(),
        ));
    }
    Ok(value)
}

// Upload failures need guidance in addition to the service's diagnosis. In
// particular, a server-side disk error says nothing about the validity of a 3MF.
fn checked_upload(status: u16, value: Value) -> Result<Value, E> {
    let guidance = match status {
        413 => {
            "The upload or job details are too large. Prepare a smaller job before trying again."
        }
        500..=599 => {
            "The service could not process the upload. Check the service before trying again."
        }
        _ => return checked(status, value),
    };
    let detail = value
        .get("error")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty());
    Err(E::Failed(match detail {
        Some(detail) => format!("{detail} {guidance}"),
        None => guidance.into(),
    }))
}

fn printers() -> Result<Value, E> {
    // Set before the read too: the host may drop it to let a Stop go first.
    let _ = save("stale", &json!(true));
    let result = read_printers();
    // While true, the saved states may be old, so Stop stays offered whatever they say.
    let _ = save("stale", &json!(result.is_err()));
    result
}
fn read_printers() -> Result<Value, E> {
    let value = api("/api/v1/printers", false, false)?;
    if !value.is_array() {
        return Err(invalid(
            "Print service sent an unreadable printer list. Refresh the panel.",
        ));
    }
    let previous = load("printers");
    save("printers", &value)?;
    let selected = load("printer");
    if !value
        .as_array()
        .is_some_and(|a| a.iter().any(|p| p["id"] == selected))
    {
        if let Some(old) = selected.as_str() {
            let listed = previous.as_array().map(Vec::as_slice).unwrap_or_default();
            save("moved", &json!(printer_name(listed, old)))?;
        }
        save(
            "printer",
            &value.get(0).map(|p| p["id"].clone()).unwrap_or(Value::Null),
        )?;
    }
    Ok(value)
}
fn selected(params: &Value) -> Result<String, E> {
    params
        .get("printer")
        .cloned()
        .unwrap_or_else(|| load("printer"))
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .ok_or_else(|| invalid("No printer is selected. Choose a printer."))
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
// One reviewed challenge per action, and for dispatch one per queue entry: a single one
// would be overwritten by the next queued job. Entry ids hold characters that store keys
// cannot, so the key is their hex form, or a hash of an id too long for that. challenge_matches
// still checks the entry itself.
fn challenge_key(entry: &str, params: &Value) -> String {
    match params["queue"].as_str() {
        Some(id) if entry == "dispatch" && id.len() <= 50 => {
            let hex: String = id.bytes().map(|b| format!("{b:02x}")).collect();
            format!("challenge_dispatch_{hex}")
        }
        // "h" is no hex digit, so these never meet the keys above.
        Some(id) if entry == "dispatch" => format!("challenge_dispatch_h{:032x}", fnv1a(id)),
        _ => format!("challenge_{entry}"),
    }
}
/// The 128-bit FNV-1a hash, the same in every version of this plugin.
fn fnv1a(text: &str) -> u128 {
    text.bytes()
        .fold(0x6c62_272e_07bb_0142_62b8_2175_6295_c58d, |hash, byte| {
            (hash ^ u128::from(byte)).wrapping_mul(0x0000_0000_0100_0000_0000_0000_0000_013b)
        })
}
fn queue_id(params: &Value) -> Result<&str, E> {
    params["queue"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| invalid("No queued job is selected. Choose a queued job."))
}
fn review(entry: &str, params: &Value) -> Result<Value, E> {
    if ![
        "print", "cancel", "pause", "resume", "clear", "stop", "dispatch",
    ]
    .contains(&entry)
    {
        return Err(invalid(
            "This action is not supported yet. Choose a different action.",
        ));
    }
    let printer = selected(params)?;
    if load("printers").is_null() {
        printers()?;
    }
    let fleet = load("printers");
    let current = fleet
        .as_array()
        .and_then(|a| a.iter().find(|p| p["id"] == printer));
    if !supports(current.unwrap_or(&Value::Null), entry) {
        return Err(invalid(
            "This printer does not support this action yet. Choose a different action.",
        ));
    }
    let mut request = json!({"action": if matches!(entry, "print" | "dispatch") { "start" } else { entry }, "printer": printer});
    if ["print", "cancel"].contains(&entry) {
        request["job"] = params["job"].clone();
    }
    let key = challenge_key(entry, params);
    if entry == "dispatch" {
        remember_dispatch(&key)?;
    }
    store::remove(&key)?;
    let mut challenge = if entry == "dispatch" {
        api_body(
            &format!("/api/v1/queue/{}/confirmations", encode(queue_id(params)?)),
            true,
            false,
            Some(&json!({"printer": printer})),
        )?
    } else {
        api_body("/api/v1/confirmations", true, false, Some(&request))?
    };
    if challenge["id"].as_str().filter(|s| !s.is_empty()).is_none()
        || challenge["summary"]
            .as_str()
            .filter(|s| !s.is_empty())
            .is_none()
        || !challenge["observed"].is_object()
        || challenge["expires_at"].as_u64().unwrap_or(0) <= now()
        || challenge["action"] != request["action"]
        || challenge["printer"] != request["printer"]
        || (if entry == "dispatch" {
            challenge["job"]
                .as_str()
                .filter(|s| !s.is_empty())
                .is_none()
        } else {
            challenge["job"] != request["job"]
        })
    {
        return Err(invalid(
            "Print service sent an unusable review. Request a new review.",
        ));
    }
    if entry == "dispatch" {
        challenge["queue"] = params["queue"].clone();
    }
    save(&key, &challenge)?;
    Ok(challenge)
}
fn machine(path: &str, entry: &str, params: &Value) -> Result<Value, E> {
    let id = params["confirmation"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            invalid("There is no current review for this action. Request a new review.")
        })?;
    if params["summary"]
        .as_str()
        .filter(|s| !s.is_empty())
        .is_none()
    {
        return Err(invalid(
            "The review summary is missing. Request a new review.",
        ));
    }
    let reviewed = load(&challenge_key(entry, params));
    if reviewed["id"] != params["confirmation"]
        || reviewed["summary"] != params["summary"]
        || !challenge_matches(&reviewed, params)
    {
        return Err(invalid(
            "There is no current review for this action. Request a new review.",
        ));
    }
    // Any attempt can change the printer, so every cached review is stale once this one is
    // used. Without this, a Stop reviewed before a Pause went through is refused once.
    let noted = forget_reviews().and_then(|()| save("review_pending", &Value::Null));
    // A full disk must not hold a Stop back. The service refuses a review that was used before.
    if !must_go_out(entry) {
        noted?;
    }
    let (status, value) =
        request(path, true, false, Some(&json!({"confirmation":id}))).map_err(|e| {
            outcome_unknown();
            no_reply(e, NO_ACTION_REPLY)
        })?;
    let not_sent = value["sent"] == false;
    // A server error may come after the command went out, unless the service says it did not.
    if status >= 500 && !not_sent && !value["error"].as_str().is_some_and(says_not_sent) {
        outcome_unknown();
    }
    if not_sent || status == 409 || (status >= 400 && must_go_out(entry)) {
        // Reconcile through a read only. A new press and approval are required. What the service
        // answered is worth more than a problem with saving this.
        let _ = save("review_pending", &json!({"entry": entry, "params": params}));
    }
    if service_restarted(status, &value) {
        // No command was dispatched. Every cached review, Stop's included, was already
        // dropped above; rendering obtains fresh reviews from the new service.
        return Err(invalid(if not_sent {
            with_nothing_happened(SERVICE_RESTARTED)
        } else {
            SERVICE_RESTARTED.to_string()
        }));
    }
    let result = checked(status, value);
    if not_sent {
        return result.map_err(|error| invalid(with_nothing_happened(&message(error))));
    }
    result
}
/// A command may have gone out: a saved "idle" no longer says nothing is printing.
fn outcome_unknown() {
    let _ = save("stale", &json!(true));
    let _ = save("unknown", &json!(true));
}
fn says_not_sent(text: &str) -> bool {
    let lower = text.to_lowercase();
    ["nothing was sent", "not sent"]
        .iter()
        .any(|phrase| lower.contains(phrase))
}
/// Drops every cached review; rendering asks the service for fresh ones. Keys are removed
/// rather than emptied: the store holds only so many, also from one run to the next.
fn forget_reviews() -> Result<(), E> {
    for key in store::keys()? {
        if key.starts_with("challenge_") {
            store::remove(&key)?;
        }
    }
    store::remove("dispatch_reviews")
}
/// Most dispatch reviews kept at once; the queue shows 20 entries a page.
const DISPATCH_REVIEWS: usize = 40;
fn dispatch_keys() -> Vec<String> {
    load("dispatch_reviews")
        .as_array()
        .map(|keys| {
            keys.iter()
                .filter_map(|k| k.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}
/// Lists a dispatch review key, newest last, and removes those beyond the limit and any
/// that no list names, such as ones an earlier version left behind.
fn remember_dispatch(key: &str) -> Result<(), E> {
    let mut keys = dispatch_keys();
    keys.retain(|k| k != key);
    while keys.len() >= DISPATCH_REVIEWS {
        store::remove(&keys.remove(0))?;
    }
    for stored in store::keys()? {
        if stored.starts_with("challenge_dispatch") && stored != key && !keys.contains(&stored) {
            store::remove(&stored)?;
        }
    }
    keys.push(key.into());
    save("dispatch_reviews", &json!(keys))
}
/// Removes the review of a queue entry that is going away.
fn drop_dispatch(key: &str) -> Result<(), E> {
    store::remove(key)?;
    let mut keys = dispatch_keys();
    keys.retain(|k| k != key);
    save("dispatch_reviews", &json!(keys))
}
/// Adds the panel's "nothing happened" line unless the service text already says nothing was sent.
fn with_nothing_happened(text: &str) -> String {
    if says_not_sent(text) {
        text.to_string()
    } else {
        format!("{text} Nothing happened at the printer.")
    }
}
const SERVICE_RESTARTED: &str = "The service restarted. Ask for a new confirmation.";
fn service_restarted(status: u16, value: &Value) -> bool {
    status == 409 && value.get("error").and_then(Value::as_str) == Some(SERVICE_RESTARTED)
}
fn execute(entry: &str, params: &Value) -> Result<Value, E> {
    if entry == "review" {
        return review(params["action"].as_str().unwrap_or(""), params);
    }
    if entry == "status" {
        return printers();
    }
    match entry {
        "queue" => return api("/api/v1/queue", false, false),
        "queue-add" => {
            let job = params
                .get("job")
                .cloned()
                .unwrap_or_else(|| load("job")["id"].clone());
            if job.as_str().filter(|s| !s.is_empty()).is_none() {
                return Err(invalid(
                    "No prepared job is selected. Slice the selection first.",
                ));
            }
            let count = queue_view::copies(&params["copies"]).map_err(invalid)?;
            let mut body = json!({
                "job": job, "target": params.get("target").cloned().unwrap_or(json!("any"))
            });
            // Left out for one copy: an older service refuses fields it does not know.
            if count > 1 {
                body["copies"] = json!(count);
            }
            let (status, value) = queue_send(
                "/api/v1/queue",
                net::Method::Post,
                Some(&body),
                NO_ADD_REPLY,
            )?;
            if count > 1 && status == 422 {
                return Err(E::Failed(NO_COPIES.into()));
            }
            let added = queue_reply(status, value)?;
            queue_view::check_added(count, &added).map_err(E::Failed)?;
            return Ok(added);
        }
        "queue-remove" => {
            let path = format!("/api/v1/queue/{}", encode(queue_id(params)?));
            drop_dispatch(&challenge_key("dispatch", params))?;
            return queue_write(&path, net::Method::Delete, None, NO_CHANGE_REPLY);
        }
        "queue-move" => {
            return queue_write(
                &format!("/api/v1/queue/{}/move", encode(queue_id(params)?)),
                net::Method::Post,
                Some(&json!({"position": params["position"]})),
                NO_CHANGE_REPLY,
            );
        }
        _ => {}
    }
    if load("printers").is_null() {
        printers()?;
    }
    let printer = if entry == "slice" || entry == "check" {
        selected(params)?
    } else {
        params
            .get("printer")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .ok_or_else(|| {
                invalid("This action has no printer selected. Choose a printer for this action.")
            })?
    };
    save("printer", &json!(printer))?;
    let p = encode(&printer);
    match entry {
        "slice" => {
            let mut path = format!("/api/v1/jobs?printer={p}");
            for key in ["printer_profile", "print_profile", "filament_profile"] {
                let value = params.get(key).cloned().unwrap_or_else(|| load(key));
                if let Some(value) = value.as_str().filter(|s| !s.is_empty()) {
                    path.push_str(&format!("&{key}={}", encode(value)));
                }
            }
            let job = api(&path, true, true)?;
            save("job", &job)?;
            save("challenge_print", &Value::Null)?;
            save("challenge_cancel", &Value::Null)?;
            Ok(job)
        }
        "dispatch" => {
            let result = machine(
                &format!("/api/v1/queue/{}/dispatch", encode(queue_id(params)?)),
                entry,
                params,
            )?;
            save("job", &result)?;
            Ok(result)
        }
        "print" | "cancel" => {
            let job = load("job");
            let id = params.get("job").and_then(Value::as_str).ok_or_else(|| {
                invalid("No prepared job is selected. Slice the selection first.")
            })?;
            if entry == "print"
                && (job["printer"].as_str() != Some(&printer) || job["id"].as_str() != Some(id))
            {
                return Err(invalid(
                    "The prepared job does not match this printer. Slice the selection for this printer.",
                ));
            }
            let action = if entry == "print" { "start" } else { "cancel" };
            let result = machine(
                &format!("/api/v1/jobs/{}/{action}", encode(id)),
                entry,
                params,
            )?;
            // The command went out. A problem with saving must not read as if it had failed.
            let _ = save("job", &result);
            Ok(result)
        }
        "check" => {
            // A failed check must not leave an older report on the panel.
            save("check", &Value::Null)?;
            let report = api(&format!("/api/v1/printers/{p}/check"), false, false)?;
            if !report["reads"].is_array() {
                return Err(invalid(
                    "Print service sent an unreadable printer check. Check the service before trying again.",
                ));
            }
            save("check", &json!({"printer": printer, "report": report}))?;
            Ok(report)
        }
        "pause" | "resume" | "clear" | "stop" => {
            machine(&format!("/api/v1/printers/{p}/{entry}"), entry, params)
        }
        _ => Err(invalid(
            "This action is not supported yet. Choose a different action.",
        )),
    }
}
fn message(error: E) -> String {
    match error {
        E::Failed(s) | E::Denied(s) | E::Invalid(s) | E::Limit(s) => s,
    }
}
impl command::Guest for Print {
    fn execute(entry: String, params: String) -> Result<String, E> {
        let params = serde_json::from_str(&params).map_err(invalid)?;
        save("unknown", &Value::Null)?;
        let result = execute(&entry, &params).map_err(|error| {
            let text = message(error.clone());
            if load("unknown") != true || text == NO_ACTION_REPLY {
                error
            } else {
                E::Failed(format!("{UNKNOWN_OUTCOME} The print service said: {text}"))
            }
        });
        if let Err(error) = &result {
            let text = message(error.clone());
            if let Some(printer) = params["printer"].as_str()
                && text.starts_with(CHECK_FIRST)
            {
                keep_check_note(printer, &text)?;
            }
            save("error", &json!(text))?;
        } else {
            save("error", &Value::Null)?;
        }
        result.map(|v| v.to_string())
    }
}
/// The host refuses a panel with a longer button id.
const BUTTON_ID_BYTES: usize = 64;
/// Most shortened ids remembered, and the longest id worth remembering.
const LONG_IDS: usize = 200;
const LONG_ID_BYTES: usize = 1024;
/// A button id for a printer or queue entry. One too long for the host is replaced by a
/// hash, and the id it stands for is saved for the press.
fn button_id(prefix: &str, id: &str) -> String {
    let full = format!("{prefix}{id}");
    if full.len() <= BUTTON_ID_BYTES {
        return full;
    }
    let hash = format!("~{:032x}", fnv1a(id));
    let mut known = load("long_ids").as_object().cloned().unwrap_or_default();
    if id.len() <= LONG_ID_BYTES && !known.contains_key(&hash) {
        // Only a list that has changed over and over gets this long; drawing fills it again.
        if known.len() >= LONG_IDS {
            known.clear();
        }
        known.insert(hash.clone(), json!(id));
        let _ = save("long_ids", &Value::Object(known));
    }
    format!("{prefix}{hash}")
}
/// The printer or queue entry id that a pressed button's id names.
fn pressed_id(action: &str, prefix: &str) -> Option<String> {
    let rest = action.strip_prefix(prefix)?;
    Some(
        load("long_ids")[rest]
            .as_str()
            .map_or_else(|| rest.to_string(), str::to_string),
    )
}
fn button(id: &str, label: &str, enabled: bool) -> panel::Item {
    panel::Item::Button(panel::Button {
        id: id.into(),
        label: label.into(),
        enabled,
    })
}
fn text(s: String) -> panel::Item {
    panel::Item::Text(panel::Styled {
        text: s,
        tone: panel::Tone::Normal,
    })
}
/// A printer with a live job: printing, paused, or stopped and waiting for a person.
fn busy(p: &Value) -> bool {
    matches!(
        p["state"].as_str(),
        Some("printing" | "paused" | "attention")
    )
}
/// A status word this panel does not know. It may hide a live job, so Stop stays offered.
fn unknown_state(p: &Value) -> bool {
    !matches!(
        p["state"].as_str(),
        Some("idle" | "printing" | "paused" | "attention" | "busy" | "offline" | "error")
    )
}
fn short(s: &str) -> String {
    let value: String = s.chars().filter(|c| !c.is_control()).take(40).collect();
    if value.is_empty() {
        "Printer".into()
    } else {
        value
    }
}
/// The printers in the dropdown, which holds 64. Every press sends its value back, so the
/// selected printer is always in it, and no printer stands first when none is selected.
fn printer_choices<'a>(fleet: &'a [Value], selected: &Value) -> Vec<Option<&'a Value>> {
    let mut choices: Vec<Option<&Value>> = fleet.iter().take(64).map(Some).collect();
    match fleet.iter().position(|p| p["id"] == *selected) {
        Some(place) if place < 64 => {}
        Some(place) => {
            choices.pop();
            choices.push(fleet.get(place));
        }
        None => {
            choices.truncate(63);
            choices.insert(0, None);
        }
    }
    choices
}
/// The most characters a profile field holds.
const PROFILE_CHARS: usize = 256;
fn profile_shown(key: &str) -> String {
    let value = load(key);
    value
        .as_str()
        .unwrap_or("")
        .chars()
        .take(PROFILE_CHARS)
        .collect()
}
/// Shortens what the host would refuse. A refused drawing leaves the old one on screen, while
/// this one is already noted as the one that presses are made on.
fn fit(items: &mut Vec<panel::Item>) {
    fn cut(text: &mut String) {
        const MOST: usize = 4096;
        if text.len() > MOST {
            let mut end = MOST - '…'.len_utf8();
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            text.truncate(end);
            text.push('…');
        }
    }
    items.truncate(2000);
    for item in items {
        match item {
            panel::Item::Heading(text) => cut(text),
            panel::Item::Text(text) => cut(&mut text.text),
            panel::Item::Button(button) => cut(&mut button.label),
            panel::Item::Choice(choice) => choice.options.iter_mut().for_each(cut),
            panel::Item::Row(cells) => {
                for cell in cells {
                    match cell {
                        panel::Cell::Text(text) => cut(&mut text.text),
                        panel::Cell::Button(button) => cut(&mut button.label),
                        panel::Cell::Checkbox(checkbox) => cut(&mut checkbox.label),
                    }
                }
            }
            _ => {}
        }
    }
}
fn action_params(entry: &str) -> Value {
    let printer = load("printer");
    let job = load("job");
    let fleet = load("printers");
    let active = fleet
        .as_array()
        .and_then(|a| a.iter().find(|p| p["id"] == printer && busy(p)));
    let mut params = json!({"printer": printer});
    if entry == "print" || entry == "cancel" {
        params["job"] = if entry == "cancel" {
            active
                .map(|p| p["job_id"].clone())
                .unwrap_or_else(|| job["id"].clone())
        } else {
            job["id"].clone()
        };
    }
    params
}
fn challenge_matches(challenge: &Value, params: &Value) -> bool {
    challenge["expires_at"].as_u64().unwrap_or(0) > now()
        && challenge["printer"] == params["printer"]
        && challenge["job"] == params["job"]
        && challenge["queue"] == params["queue"]
}
fn supports(printer: &Value, entry: &str) -> bool {
    let action = if matches!(entry, "print" | "dispatch") {
        "start"
    } else {
        entry
    };
    printer.get("controls").is_none_or(|controls| {
        controls
            .as_array()
            .is_some_and(|actions| actions.iter().any(|a| a == action))
    })
}
fn reviewed_button(items: &mut Vec<panel::Item>, entry: &str, label: &str, enabled: bool) {
    let fleet = load("printers");
    let selected = load("printer");
    let current = fleet
        .as_array()
        .and_then(|a| a.iter().find(|p| p["id"] == selected));
    if !supports(current.unwrap_or(&Value::Null), entry) {
        return;
    }
    reviewed_button_params(items, entry, entry, label, enabled, &action_params(entry));
}
/// Stop is grey only when a current status says the printer is idle. With an old status, or a
/// printer that is offline, in error or busy, no review is asked for while drawing, since that
/// request could hang on every redraw. A press asks for it. The label names the printer.
fn stop_button(items: &mut Vec<panel::Item>, p: &Value) {
    let stale = load("stale") == true;
    let name = short(p["name"].as_str().unwrap_or("Printer"));
    let label = format!("Stop {name}");
    if !stale && p["state"] == "idle" {
        reviewed_button(items, "stop", &label, false);
        return;
    }
    let params = action_params("stop");
    let on_press = stale || matches!(p["state"].as_str(), Some("offline" | "error" | "busy"));
    if on_press
        && supports(p, "stop")
        && !challenge_matches(&load(&challenge_key("stop", &params)), &params)
    {
        let why = if stale {
            "This status may be old.".to_string()
        } else {
            format!("{name} may not be able to answer.")
        };
        items.push(text(format!(
            "{why} Press {label} to ask the print service. If it does not answer, use the printer's own controls."
        )));
        items.push(button("stop", &label, true));
    } else {
        reviewed_button(items, "stop", &label, true);
    }
}
/// Stop and Cancel go out even if nothing can be saved, for example on a full disk.
fn must_go_out(entry: &str) -> bool {
    matches!(entry, "stop" | "cancel")
}
/// What sets a printer going, or says its bed is free, is not offered from a status that may
/// be old. Stop, Cancel and Pause make a printer safer and stay.
fn needs_current_status(entry: &str) -> bool {
    matches!(entry, "print" | "dispatch" | "resume" | "clear")
}
fn reviewed_button_params(
    items: &mut Vec<panel::Item>,
    entry: &str,
    id: &str,
    label: &str,
    enabled: bool,
    params: &Value,
) {
    let enabled = enabled && !(needs_current_status(entry) && load("stale") == true);
    if enabled {
        let mut challenge = load(&challenge_key(entry, params));
        if !challenge_matches(&challenge, params) {
            if !may_draw() {
                // A press asks for the review; nothing is done until it is confirmed.
                // A review for another printer must go: a dispatch press would act on it.
                let _ = store::remove(&challenge_key(entry, params));
                if entry != "stop" {
                    items.push(text(format!(
                        "Press {label} to ask the print service for a review."
                    )));
                }
                items.push(button(id, label, true));
                return;
            }
            match review(entry, params) {
                Ok(value) => challenge = value,
                Err(error) => {
                    items.push(text(message(error)));
                    // Stop and Cancel stay pressable: a press asks for the review again.
                    let retry = matches!(entry, "stop" | "cancel");
                    if retry {
                        items.push(text(format!(
                            "Press {label} to ask the print service again. To stop a print now, use the printer's own controls."
                        )));
                    }
                    items.push(button(id, label, retry));
                    return;
                }
            }
        }
        if entry == "dispatch"
            && let Some(note) = dispatch_note(&challenge)
        {
            items.push(text(note));
        }
        if let Some(summary) = challenge["summary"].as_str() {
            items.push(text(summary.into()));
        }
    }
    items.push(button(id, label, enabled));
}
/// Printers shown per page of the farm overview.
const OVERVIEW_PAGE: usize = 20;
/// Counts for the farm summary line. Every printer whose `needs_clearing` is true is counted
/// as needing a bed check, whatever its state; an idle one is then not also counted as idle.
#[derive(Debug, PartialEq, Default)]
struct FarmCounts {
    total: usize,
    printing: usize,
    idle: usize,
    bed_check: usize,
    offline: usize,
    other: usize,
}
fn farm_counts(fleet: &[Value]) -> FarmCounts {
    let mut c = FarmCounts {
        total: fleet.len(),
        ..Default::default()
    };
    for p in fleet {
        match p["state"].as_str() {
            Some("printing" | "paused") => c.printing += 1,
            Some("offline" | "error") => c.offline += 1,
            Some("idle") if p["needs_clearing"] != true => c.idle += 1,
            Some("idle") => {}
            _ if p["needs_clearing"] == true => {}
            _ => c.other += 1,
        }
        if p["needs_clearing"] == true {
            c.bed_check += 1;
        }
    }
    c
}
/// A count with its noun: "1 printer", "2 printers".
fn plural(n: u64, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}
/// The widget line when no printer is busy.
fn idle_summary(printers: usize) -> String {
    format!("{} idle", plural(printers as u64, "printer"))
}
/// Counts as the farm summary does: an offline printer is not idle, nor is one whose bed needs a
/// check first. Two short lines at most: the host refuses a longer status, and the panel with it.
fn widget_summary(fleet: &[Value]) -> Vec<String> {
    let FarmCounts {
        total,
        idle,
        bed_check,
        ..
    } = farm_counts(fleet);
    let printers = plural(total as u64, "printer");
    let need = if bed_check == 1 { "needs" } else { "need" };
    if idle == total {
        vec![idle_summary(idle)]
    } else if bed_check == 0 {
        vec![format!("{idle} of {printers} idle")]
    } else if bed_check == total {
        vec![format!("{printers} {need} a bed check")]
    } else {
        vec![
            format!("{idle} of {printers} idle"),
            format!("{bed_check} {need} a bed check"),
        ]
    }
}
/// Readable text for a slicing estimate; absent fields are omitted.
fn estimate_text(e: &Value) -> String {
    let mut parts = vec![];
    if let Some(s) = e["seconds"].as_f64().filter(|n| n.is_finite() && *n >= 0.0) {
        let s = s.round() as u64;
        parts.push(match (s / 3600, s % 3600 / 60, s % 60) {
            (0, 0, s) => format!("{s} s"),
            (0, m, 0) => format!("{m} min"),
            (0, m, s) => format!("{m} min {s} s"),
            (h, 0, _) => format!("{h} h"),
            (h, m, _) => format!("{h} h {m} min"),
        });
    }
    let grams = e["filament_g"].as_f64().filter(|n| n.is_finite());
    let mm = e["filament_mm"].as_f64().filter(|n| n.is_finite());
    match (grams, mm) {
        (Some(g), Some(mm)) => parts.push(format!("{g:.1} g ({mm:.0} mm) of filament")),
        (Some(g), None) => parts.push(format!("{g:.1} g of filament")),
        (None, Some(mm)) => parts.push(format!("{mm:.0} mm of filament")),
        _ => {}
    }
    if let Some(n) = e["layers"].as_u64() {
        parts.push(plural(n, "layer"));
    }
    if parts.is_empty() {
        "no details".into()
    } else {
        parts.join(", ")
    }
}
/// An RFC 3339 timestamp to the second, in UTC. Anything else is shown unchanged.
fn time_text(t: &str) -> String {
    let b = t.as_bytes();
    let shape = b.len() >= 19
        && t.is_char_boundary(19)
        && b[..19].iter().enumerate().all(|(i, c)| match i {
            4 | 7 => *c == b'-',
            10 => *c == b'T' || *c == b' ',
            13 | 16 => *c == b':',
            _ => c.is_ascii_digit(),
        });
    if !shape {
        return t.into();
    }
    let rest = t[19..].trim_start_matches(|c: char| c == '.' || c.is_ascii_digit());
    if !matches!(rest, "Z" | "z" | "+00:00" | "-00:00") {
        return t.into();
    }
    format!("{} {} UTC", &t[..10], &t[11..19])
}
/// The printer's name for an id, or the id itself when the printer is not listed.
fn printer_name(fleet: &[Value], id: &str) -> String {
    fleet
        .iter()
        .find(|p| p["id"] == id)
        .and_then(|p| p["name"].as_str())
        .unwrap_or(id)
        .into()
}
/// The service's own words, which often end with what to do next. Line breaks stay, and the
/// length keeps any text within the host's 4096-byte limit.
fn service_text(text: &str) -> String {
    const LONGEST: usize = 900;
    let text: String = text
        .chars()
        .filter(|c| *c == '\n' || !queue_view::hidden(*c))
        .collect();
    let text = text.trim();
    let mut kept: String = text.chars().take(LONGEST).collect();
    if text.chars().count() > LONGEST {
        kept.push('…');
    }
    kept
}
/// Optional explanation from newer services, using the same cleanup as other service text.
fn bed_check_reason(p: &Value) -> Option<String> {
    let reason = service_text(p["needs_clearing_reason"].as_str()?);
    (!reason.is_empty()).then_some(reason)
}
/// Why a printer needs a person, cannot be reached or refuses most actions. While it idles or
/// prints, the service also passes on raw states such as `PRINTING`, which say nothing new;
/// its explanations are sentences.
fn printer_explanation(p: &Value) -> Option<String> {
    let detail = service_text(p["detail"].as_str()?);
    let needed = matches!(
        p["state"].as_str(),
        Some("attention" | "busy" | "error" | "offline")
    );
    (!detail.is_empty() && (needed || detail.ends_with(['.', '!']))).then_some(detail)
}
/// A printer's status line: progress and time left only when the companion reports them.
fn printer_status_line(p: &Value) -> String {
    let mut line = format!(
        "{}: {}",
        p["name"].as_str().unwrap_or("Printer"),
        p["state"].as_str().unwrap_or("unknown")
    );
    if let Some(n) = p["progress"].as_f64().filter(|n| n.is_finite()) {
        line.push_str(&format!(" — {:.0}%", n.clamp(0.0, 1.0) * 100.0));
    }
    if let Some(s) = p["seconds_left"].as_u64() {
        line.push_str(&format!(" — {s} s left"));
    }
    line
}
/// One recent-prints line. A bed-clear audit record reads as an acknowledgement.
fn history_line(record: &Value) -> String {
    let time = record["ended_at"]
        .as_str()
        .map(time_text)
        .unwrap_or_else(|| "unknown time".into());
    if record["outcome"] == "bed_clear" {
        return format!("Bed check acknowledged — {time}");
    }
    let duration = record["duration_seconds"]
        .as_u64()
        .map(|n| format!("{n} s"))
        .unwrap_or_else(|| "unknown duration".into());
    format!(
        "{} — {} — {} — {}",
        record["job_name"].as_str().unwrap_or("Bed clearance"),
        record["outcome"].as_str().unwrap_or("unknown"),
        time,
        duration
    )
}
/// How far back the totals under the print history reach.
const TOTALS_SECONDS: u64 = 30 * 24 * 60 * 60;
/// Seconds since 1970 as an RFC 3339 UTC timestamp.
fn rfc3339(secs: u64) -> String {
    let days = secs / 86400 + 719468;
    let (era, doe) = (days / 146097, days % 146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        secs % 86400 / 3600,
        secs % 3600 / 60,
        secs % 60
    )
}
/// One line from a history summary. Numbers the service did not send are left out.
fn totals_line(summary: &Value) -> Option<String> {
    let total = &summary["total"];
    let jobs = total["jobs"].as_u64();
    if jobs == Some(0) {
        return Some("No jobs in the last 30 days.".into());
    }
    let count = |key: &str| total[key].as_u64().unwrap_or(0);
    let mut parts = vec![];
    for (key, noun) in [
        ("done", "finished job"),
        ("stopped", "stopped job"),
        ("cancelled", "cancelled job"),
        ("failed", "failed job"),
    ] {
        if count(key) > 0 {
            parts.push(plural(count(key), noun));
        }
    }
    let unknown = count("ended").saturating_add(count("unresolved_after_restart"));
    if unknown > 0 {
        parts.push(format!(
            "{} with an unknown outcome",
            plural(unknown, "job")
        ));
    }
    let timed = count("timed_jobs");
    if let Some(seconds) = total["total_seconds"].as_u64().filter(|_| timed > 0) {
        let mut time = format!("print time {}", estimate_text(&json!({"seconds": seconds})));
        if let Some(jobs) = jobs.filter(|jobs| timed < *jobs) {
            time.push_str(&format!(" (timed for {timed} of {})", plural(jobs, "job")));
        }
        parts.push(time);
    }
    (!parts.is_empty()).then(|| format!("Last 30 days: {}", parts.join(", ")))
}
/// Reads the chosen printer's totals when asked, or says why there are none.
fn load_totals() {
    let printer = load("printer");
    let line = printer.as_str().map(|id| {
        let since = rfc3339(now().saturating_sub(TOTALS_SECONDS));
        let path = format!(
            "/api/v1/history/summary?printer={}&since={}",
            encode(id),
            encode(&since)
        );
        match api(&path, false, false) {
            Ok(summary) => totals_line(&summary)
                .unwrap_or_else(|| "Totals are not available: the print service sent none.".into()),
            Err(error) => format!(
                "Totals are not available. {}",
                service_text(&message(error))
            ),
        }
    });
    let _ = save("totals", &json!({"printer": printer, "line": line}));
}
/// Most reads of a printer check shown on the panel.
const CHECK_READS: usize = 20;
/// The nozzle and bed temperatures in a printer status, as Print reports them.
fn temperature_text(status: &Value) -> String {
    let parts: Vec<String> = [("nozzle", "nozzle_temperature"), ("bed", "bed_temperature")]
        .into_iter()
        .filter_map(|(label, key)| {
            status[key]
                .as_f64()
                .filter(|n| n.is_finite())
                .map(|n| format!("{label} {n:.1} °C"))
        })
        .collect();
    if parts.is_empty() {
        "no temperatures".into()
    } else {
        parts.join(", ")
    }
}
/// A printer check report as panel lines: one per read, then the stable state and estimate.
fn check_lines(report: &Value) -> Vec<String> {
    let budget = report["budget_ms"].as_u64();
    let reads = report["reads"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let mut lines: Vec<String> = reads
        .iter()
        .take(CHECK_READS)
        .map(|read| {
            let status = &read["status"];
            let step = read["step"]
                .as_u64()
                .map(|n| n.to_string())
                .or_else(|| read["step"].as_str().map(short))
                .unwrap_or_else(|| "?".into());
            let state = status["state"]
                .as_str()
                .or_else(|| status.as_str())
                .map(service_text)
                .filter(|text| !text.is_empty())
                .unwrap_or_else(|| "no status".into());
            let ms = |n: Option<u64>| n.map(|n| format!("{n} ms")).unwrap_or_else(|| "?".into());
            let mut line = format!(
                "Read {step}: {state} — {} — {} of {}",
                temperature_text(status),
                ms(read["elapsed_ms"].as_u64()),
                ms(budget)
            );
            if read["within_budget"] == false {
                line.push_str(" — over budget");
            }
            line
        })
        .collect();
    if reads.len() > CHECK_READS {
        lines.push(format!(
            "{} more reads not shown",
            reads.len() - CHECK_READS
        ));
    }
    lines.push(
        match report["stable_state"].as_bool() {
            Some(true) => "Stable state: yes",
            Some(false) => "Stable state: no",
            None => "Stable state: unknown",
        }
        .into(),
    );
    lines.push(if report["estimate_present"] == true {
        format!("Estimate present: {}", estimate_text(&report["estimate"]))
    } else {
        "Estimate present: no".into()
    });
    lines
}
fn farm_summary(c: &FarmCounts, queued: Option<usize>) -> String {
    let mut line = format!(
        "{}: {} printing, {} idle, {} {} a bed check, {} offline or error",
        plural(c.total as u64, "printer"),
        c.printing,
        c.idle,
        c.bed_check,
        if c.bed_check == 1 { "needs" } else { "need" },
        c.offline
    );
    if c.other > 0 {
        line.push_str(&format!(", {} other", c.other));
    }
    match queued {
        Some(n) => line.push_str(&format!(" — queue length {n}")),
        None => line.push_str(" — queue length unknown"),
    }
    line
}
/// One overview line for a printer. `proposed` describes the queue entry proposed for it.
fn farm_line(p: &Value, proposed: Option<&str>) -> String {
    let mut line = format!(
        "{} — {}",
        short(p["name"].as_str().unwrap_or("Printer")),
        p["state"].as_str().unwrap_or("unknown")
    );
    if matches!(p["state"].as_str(), Some("printing" | "paused")) {
        if let Some(name) = p["job_name"].as_str() {
            line.push_str(&format!(" — {}", short(name)));
        }
        if let Some(n) = p["progress"].as_f64().filter(|n| n.is_finite()) {
            line.push_str(&format!(" — {:.0}%", n.clamp(0.0, 1.0) * 100.0));
        }
    }
    if p["needs_clearing"] == true {
        line.push_str(" — needs bed check");
    }
    if let Some(entry) = proposed {
        line.push_str(&format!(" — proposed: {entry}"));
    }
    line
}
/// Read-only farm overview: one line and one select button per printer. It only reads.
fn render_overview(items: &mut Vec<panel::Item>, fleet: &[Value], selected: &Value) {
    items.push(panel::Item::Heading("Farm overview".into()));
    let queue = queue_read("/api/v1/queue?details=true");
    let proposed = queue_read("/api/v1/queue/proposals");
    let entries = queue.as_ref().ok().and_then(Value::as_array);
    let proposals = proposed.as_ref().ok().and_then(Value::as_array);
    if entries.is_none() || proposals.is_none() {
        items.push(text(
            "Queue information is unavailable. Refresh the panel.".into(),
        ));
    }
    items.push(text(farm_summary(
        &farm_counts(fleet),
        entries.map(Vec::len),
    )));
    if fleet.is_empty() {
        items.push(text(
            "No printers are available. Check the service settings.".into(),
        ));
        return;
    }
    let page = load("farm_page").as_u64().unwrap_or(0) as usize;
    let page = page.min((fleet.len() - 1) / OVERVIEW_PAGE);
    let _ = save("farm_page", &json!(page));
    for p in fleet.iter().skip(page * OVERVIEW_PAGE).take(OVERVIEW_PAGE) {
        let proposed = proposals
            .and_then(|list| list.iter().find(|x| x["printer"] == p["id"]))
            .map(|proposal| {
                let position =
                    entries.and_then(|list| list.iter().position(|e| e["id"] == proposal["id"]));
                let source = position
                    .and_then(|n| entries.map(|list| &list[n]))
                    .and_then(|e| e["job"].as_str())
                    .unwrap_or("");
                let name = position
                    .and_then(|n| entries.and_then(|list| list.get(n)))
                    .and_then(|e| e["name"].as_str().map(short))
                    .or_else(|| {
                        queue_read(&format!("/api/v1/jobs/{}", encode(source)))
                            .ok()
                            .and_then(|j| j["name"].as_str().map(short))
                    })
                    .unwrap_or_else(|| short(source));
                match position {
                    Some(n) => format!("queue #{} {name}", n + 1),
                    None => name,
                }
            });
        items.push(text(farm_line(p, proposed.as_deref())));
        if let Some(id) = p["id"].as_str() {
            items.push(button(
                &button_id("select:", id),
                &if p["id"] == *selected {
                    format!(
                        "Selected: {}",
                        short(p["name"].as_str().unwrap_or("Printer"))
                    )
                } else {
                    format!("Select {}", short(p["name"].as_str().unwrap_or("Printer")))
                },
                p["id"] != *selected,
            ));
        }
    }
    if fleet.len() > OVERVIEW_PAGE {
        items.push(text(format!(
            "Printer page {} of {}",
            page + 1,
            fleet.len().div_ceil(OVERVIEW_PAGE)
        )));
        items.push(button("farm-prev", "Previous printers", page > 0));
        items.push(button(
            "farm-next",
            "Next printers",
            (page + 1) * OVERVIEW_PAGE < fleet.len(),
        ));
    }
}
/// One queue row. Older services send no details, so the job is asked for its name.
fn queue_line(position: usize, entry: &Value, proposal: &Value, fleet: &[Value]) -> String {
    let printer = |id: &str| queue_view::plain(&printer_name(fleet, id), 80);
    let copy = queue_view::copy_of(entry);
    let source = entry["job"].as_str().unwrap_or("");
    let name = entry["name"].as_str().map(str::to_string).or_else(|| {
        queue_read(&format!("/api/v1/jobs/{}", encode(source)))
            .ok()
            .and_then(|j| j["name"].as_str().map(str::to_string))
    });
    let name = queue_view::plain(
        queue_view::part_name(name.as_deref().unwrap_or(source), copy),
        120,
    );
    let mut line = format!(
        "{}. {} — target: {} — proposed printer: {}",
        position.saturating_add(1),
        name,
        entry["target"]
            .as_str()
            .filter(|t| *t != "any")
            .map(printer)
            .unwrap_or_else(|| "any".into()),
        proposal["printer"]
            .as_str()
            .map(printer)
            .unwrap_or_else(|| "none".into())
    );
    if let Some((number, of)) = copy {
        line.push_str(&format!(" — copy {number} of {of}"));
    }
    if let Some(seconds) = entry["estimate_seconds"].as_u64() {
        line.push_str(&format!(
            " — estimated {}",
            estimate_text(&json!({"seconds": seconds}))
        ));
    }
    if entry["maybe_started"] == true {
        line.push_str(" — state: may have been started");
    } else if let Some(id) = entry["bed_check"].as_str() {
        line.push_str(&format!(
            " — state: waiting for a bed check on {}",
            printer(id)
        ));
    }
    line
}
/// `offered` gets the proposed printer of each queued job that has a Dispatch button.
fn render_farm(
    items: &mut Vec<panel::Item>,
    job: &Value,
    selected: &Value,
    fleet: &[Value],
    offered: &mut serde_json::Map<String, Value>,
) {
    items.push(panel::Item::Heading("Farm queue".into()));
    let ready = job["state"] == "ready";
    items.push(panel::Item::TextInput(panel::TextInput {
        id: "copies".into(),
        label: "copies (1 to 100)".into(),
        value: load("copies")
            .as_str()
            .unwrap_or("1")
            .chars()
            .take(8)
            .collect(),
        multiline: false,
        max_chars: 8,
    }));
    items.push(button(
        "queue-this",
        "Queue for this printer",
        ready && job["printer"] == *selected,
    ));
    items.push(button("queue-any", "Queue for any printer", ready));
    let result = (|| -> Result<(), E> {
        let queue = queue_read("/api/v1/queue?details=true")?;
        let proposals = queue_read("/api/v1/queue/proposals")?;
        let entries = queue
            .as_array()
            .ok_or_else(|| invalid("Print service sent an unreadable queue. Refresh the panel."))?;
        let proposals = proposals.as_array().ok_or_else(|| {
            invalid("Print service sent unreadable printer suggestions. Refresh the panel.")
        })?;
        if entries.is_empty() {
            items.push(text("Queue is empty.".into()));
        }
        // Page the queue to bound output and preparation work.
        let page = load("queue_page").as_u64().unwrap_or(0) as usize;
        let page = page.min(entries.len().saturating_sub(1) / 20);
        save("queue_page", &json!(page))?;
        // Copies wait for the same reason: it is said once, under the first of them.
        let mut above = vec![];
        for (position, entry) in entries.iter().enumerate().skip(page * 20).take(20) {
            let id = entry["id"].as_str().ok_or_else(|| {
                invalid("Print service sent an unreadable queued job. Refresh the panel.")
            })?;
            let proposal = proposals
                .iter()
                .find(|p| p["id"] == id)
                .unwrap_or(&Value::Null);
            items.push(text(queue_line(position, entry, proposal, fleet)));
            let mut reasons: Vec<String> = [entry["reason"].as_str(), proposal["reason"].as_str()]
                .into_iter()
                .flatten()
                .map(service_text)
                .collect();
            reasons.dedup();
            if reasons != above {
                items.extend(reasons.iter().cloned().map(text));
            }
            above = reasons;
            // A reason alone is not a reservation: a Start that was not sent leaves one.
            if entry["attempted"] == true {
                items.push(text("This queued job still reserves its printer after a start attempt. Check the job and printer before removing it.".into()));
            }
            items.push(button(&button_id("remove:", id), "Remove from queue", true));
            items.push(button(&button_id("up:", id), "Move up", position > 0));
            if let Some(printer) = proposal["printer"]
                .as_str()
                .filter(|_| entry["attempted"] != true)
            {
                let mut params = json!({"queue": id, "printer": printer});
                let challenge = load(&challenge_key("dispatch", &params));
                params["job"] = challenge["job"].clone();
                offered.insert(id.to_string(), json!(printer));
                reviewed_button_params(
                    items,
                    "dispatch",
                    &button_id("dispatch:", id),
                    "Dispatch",
                    true,
                    &params,
                );
            }
        }
        if entries.len() > 20 {
            items.push(text(format!(
                "Queue page {} of {}",
                page + 1,
                entries.len().div_ceil(20)
            )));
            items.push(button("queue-prev", "Previous queued jobs", page > 0));
            items.push(button(
                "queue-next",
                "Next queued jobs",
                (page + 1) * 20 < entries.len(),
            ));
        }
        Ok(())
    })();
    if let Err(error) = result {
        items.push(text(message(error)));
    }
    waiting_jobs::render(items, selected);
    items.push(panel::Item::Heading("Recent prints".into()));
    if let Some(printer) = selected.as_str() {
        match draw_read(&format!(
            "/api/v1/history?printer={}&limit=5",
            encode(printer)
        )) {
            Ok(history) => {
                if let Some(records) = history.as_array() {
                    if records.is_empty() {
                        items.push(text("No recent prints.".into()));
                    }
                    for record in records.iter().take(5) {
                        items.push(text(history_line(record)));
                    }
                } else {
                    items.push(text(
                        "Print service sent unreadable print history. Refresh the panel.".into(),
                    ));
                }
            }
            Err(error) => items.push(text(message(error))),
        }
        // Only a press reads the totals: a slow reply must not hold up opening or polling.
        items.push(button("history-totals", "Show 30-day totals", true));
        let totals = load("totals");
        if totals["printer"] == printer
            && let Some(line) = totals["line"].as_str()
        {
            items.push(text(line.into()));
        }
    }
}
impl panel::Guest for Print {
    fn handle(event: panel::Event) -> Result<(), E> {
        let _ = save("started", &json!(now()));
        if matches!(event, panel::Event::Opened) {
            // Totals from an earlier visit would be out of date.
            let _ = save("totals", &Value::Null);
        }
        let urgent = matches!(&event, panel::Event::Action(a) if must_go_out(&a.id));
        let totals_only = matches!(&event, panel::Event::Action(a) if a.id == "history-totals");
        let queue_press = matches!(&event, panel::Event::Action(a)
            if a.id.starts_with("queue-") || a.id.starts_with("remove:") || a.id.starts_with("up:"));
        if matches!(event, panel::Event::Opened | panel::Event::Refresh) {
            let _ = save("queue_silent", &Value::Null);
        }
        let result = match event {
            panel::Event::Opened | panel::Event::Refresh => printers().map(|_| ()),
            panel::Event::Action(action) => (|| {
                // A press made on a drawing that named another printer is not carried over.
                let drawn = load("drawn");
                let unseen = drawn.is_string() && load("printer") != drawn;
                for (key, value) in &action.inputs {
                    match value {
                        panel::Value::Selected(n) if key == "printer" => {
                            // The index counts in the list as drawn, which a refresh may
                            // have reordered since.
                            let fleet = load("printers");
                            let id = match load("drawn_ids").as_array() {
                                Some(ids) => ids.get(*n as usize).cloned(),
                                None => fleet.get(*n as usize).map(|p| p["id"].clone()),
                            };
                            if let Some(id) = id.filter(Value::is_string) {
                                if !fleet
                                    .as_array()
                                    .is_some_and(|a| a.iter().any(|p| p["id"] == id))
                                {
                                    return Err(invalid(
                                        "This printer is no longer available. Choose another printer.",
                                    ));
                                }
                                // Every press sends this too. Nothing is saved, and so
                                // nothing can fail, when it names the selected printer.
                                if id != load("printer") {
                                    save("moved", &Value::Null)?;
                                    save("printer", &id)?;
                                }
                            }
                        }
                        panel::Value::Text(s)
                            if ["printer_profile", "print_profile", "filament_profile", "copies"]
                                .contains(&key.as_str())
                                // Every press sends every field. One shown shortened keeps its value.
                                && *s != profile_shown(key) =>
                        {
                            let saved = save(key, &json!(s));
                            if !must_go_out(&action.id) {
                                saved?;
                            }
                        }
                        // A JSON event may give the count as a number.
                        panel::Value::Number(n) if key == "copies" => {
                            save(key, &json!(n.to_string()))?
                        }
                        _ => {}
                    }
                }
                // This very press chose another printer: its review comes first.
                let chosen = drawn.is_string() && load("printer") != drawn;
                if let Some(id) = pressed_id(&action.id, "dismiss:") {
                    drop_check_note(&json!(id))
                } else if action.id == "history-totals" {
                    load_totals();
                    Ok(())
                } else if action.id == "farm-prev" || action.id == "farm-next" {
                    let page = load("farm_page").as_u64().unwrap_or(0);
                    save(
                        "farm_page",
                        &json!(if action.id == "farm-prev" {
                            page.saturating_sub(1)
                        } else {
                            page.saturating_add(1)
                        }),
                    )
                } else if let Some(id) = pressed_id(&action.id, "select:") {
                    // Selection only; no request is sent to the Print service.
                    let fleet = load("printers");
                    let known = fleet
                        .as_array()
                        .is_some_and(|a| a.iter().any(|p| p["id"] == id));
                    if known {
                        save("moved", &Value::Null)?;
                        save("printer", &json!(id))
                    } else {
                        Err(invalid(
                            "This printer is no longer available. Choose another printer.",
                        ))
                    }
                } else if action.id == "queue-prev" || action.id == "queue-next" {
                    let page = load("queue_page").as_u64().unwrap_or(0);
                    save(
                        "queue_page",
                        &json!(if action.id == "queue-prev" {
                            page.saturating_sub(1)
                        } else {
                            page.saturating_add(1)
                        }),
                    )
                } else if let Some(id) = pressed_id(&action.id, "dispatch:") {
                    let params = json!({"queue": id});
                    let challenge = load(&challenge_key("dispatch", &params));
                    let params = json!({"queue": id, "printer": challenge["printer"], "job": challenge["job"]});
                    let shown = load("drawn_dispatch")[&id].clone();
                    if load("stale") == true {
                        Err(invalid(OLD_STATUS_START))
                    } else if !challenge_matches(&challenge, &params)
                        || shown["review"] != challenge["id"]
                        || shown["printer"] != challenge["printer"]
                    {
                        // The review is not the one on screen. It is asked for here, for the
                        // printer shown: a slow drawing may never get as far as asking.
                        match shown["printer"].as_str() {
                            Some(printer) => {
                                review("dispatch", &json!({"queue": id, "printer": printer}))?;
                                Err(invalid(REVIEW_FIRST))
                            }
                            None => Err(invalid(NOT_OFFERED)),
                        }
                    } else {
                        drop_check_note(&params["printer"])?;
                        host::request_execute(
                            "dispatch",
                            &json!({
                                "queue": id, "printer": params["printer"], "job": params["job"],
                                "confirmation": challenge["id"], "summary": challenge["summary"]
                            })
                            .to_string(),
                        )
                    }
                } else if let Some(id) = pressed_id(&action.id, "remove:") {
                    execute("queue-remove", &json!({"queue": id})).map(|_| ())
                } else if let Some(id) = pressed_id(&action.id, "up:") {
                    let queue = api("/api/v1/queue", false, false)?;
                    let position = queue
                        .as_array()
                        .and_then(|a| a.iter().position(|e| e["id"] == id))
                        .ok_or_else(|| {
                            invalid("This job is no longer in the queue. Refresh the panel.")
                        })?;
                    if !in_time() {
                        return Err(invalid(
                            "The print service is slow, so the job was not moved. Press Move up again.",
                        ));
                    }
                    execute(
                        "queue-move",
                        &json!({"queue": id, "position": position.saturating_sub(1)}),
                    )
                    .map(|_| ())
                } else if let Some(id) = action.id.strip_prefix(waiting_jobs::PREFIX) {
                    waiting_jobs::add(id)
                } else if unseen && ["queue-this", "slice", "check"].contains(&action.id.as_str()) {
                    // These use the selected printer. The drawing that shows it never came.
                    let listed = load("printers")
                        .as_array()
                        .is_some_and(|a| a.iter().any(|p| p["id"] == drawn));
                    if listed {
                        save("printer", &drawn)?;
                    }
                    Err(invalid(SELECTION_CHANGED))
                } else if action.id == "queue-this" || action.id == "queue-any" {
                    let target = if action.id == "queue-this" {
                        load("printer")
                    } else {
                        json!("any")
                    };
                    execute(
                        "queue-add",
                        &json!({"target": target, "copies": load("copies")}),
                    )?;
                    // The next part starts at one copy again.
                    save("copies", &json!("1"))
                } else if ["print", "cancel", "pause", "resume", "clear", "stop"]
                    .contains(&action.id.as_str())
                {
                    if unseen {
                        // The older drawing is still what the person sees. Going back to its
                        // printer lets the next press act on it, also if drawing keeps failing.
                        let listed = load("printers")
                            .as_array()
                            .is_some_and(|a| a.iter().any(|p| p["id"] == drawn));
                        if listed {
                            save("printer", &drawn)?;
                            // The review may be for the other printer by now. It is asked for
                            // here, so that the next press on Stop acts and does not only ask.
                            let params = action_params("stop");
                            if action.id == "stop"
                                && !challenge_matches(&load("challenge_stop"), &params)
                            {
                                let _ = review("stop", &params);
                            }
                        }
                        return Err(invalid(SELECTION_CHANGED));
                    }
                    let fleet = load("printers");
                    let selected = load("printer");
                    let current = fleet
                        .as_array()
                        .and_then(|a| a.iter().find(|p| p["id"] == selected));
                    if !supports(current.unwrap_or(&Value::Null), &action.id) {
                        return Err(invalid(
                            "This printer does not support this action yet. Choose a different action.",
                        ));
                    }
                    let params = action_params(&action.id);
                    let challenge = load(&format!("challenge_{}", action.id));
                    if !challenge_matches(&challenge, &params) {
                        drop_check_note(&selected)?;
                        review(&action.id, &params).map(|_| ())
                    } else if chosen {
                        // The next drawing shows this printer and its review.
                        Ok(())
                    } else if needs_current_status(&action.id) && load("stale") == true {
                        Err(invalid(OLD_STATUS_START))
                    } else {
                        let noted = drop_check_note(&selected);
                        if !must_go_out(&action.id) {
                            noted?;
                        }
                        host::request_execute(
                            &action.id,
                            &json!({
                                "printer": params["printer"], "job": params["job"],
                                "confirmation": challenge["id"], "summary": challenge["summary"]
                            })
                            .to_string(),
                        )
                    }
                } else if action.id == "slice" || action.id == "check" {
                    execute(&action.id, &json!({})).map(|_| ())
                } else {
                    printers().map(|_| ())
                }
            })(),
            panel::Event::Executed(e) => match e.outcome {
                Ok(_) => printers().map(|_| ()),
                Err(e) => {
                    let pending = load("review_pending");
                    save("review_pending", &Value::Null)?;
                    if let Some(entry) = pending["entry"].as_str() {
                        // After no answer or a slow one, a review could run past the panel's
                        // time limit, and the failure would not be shown.
                        if printers().is_ok() && may_draw() {
                            let _ = review(entry, &pending["params"]);
                        }
                    }
                    Err(E::Failed(e))
                }
            },
            _ => Ok(()),
        };
        if queue_press && let Err(error) = &result {
            note_silence(error);
        }
        // Reading totals leaves an earlier error message on the panel.
        if totals_only && result.is_ok() {
            return Ok(());
        }
        let accepted = result.is_ok();
        let noted = save(
            "error",
            &result
                .err()
                .map(message)
                .map(Value::String)
                .unwrap_or(Value::Null),
        );
        // The host drops what a failed handler asked for.
        if urgent && accepted {
            return Ok(());
        }
        noted
    }
    fn render() -> Vec<panel::Item> {
        let fleet = load("printers");
        let fleet = fleet.as_array().cloned().unwrap_or_default();
        let selected = load("printer");
        let current = fleet.iter().find(|p| p["id"] == selected);
        let active = fleet.iter().filter(|p| busy(p)).max_by(|a, b| {
            (a["state"] == "printing")
                .cmp(&(b["state"] == "printing"))
                .then_with(|| {
                    a["progress"]
                        .as_f64()
                        .unwrap_or(0.0)
                        .total_cmp(&b["progress"].as_f64().unwrap_or(0.0))
                })
        });
        let _ = host::schedule_refresh(if active.is_some() { 5 } else { 30 });
        let (lines, progress, mut state) = if let Some(p) = active {
            (
                vec![
                    short(p["name"].as_str().unwrap_or("Printer")),
                    short(&format!(
                        "{} — {} s left",
                        p["state"].as_str().unwrap_or("busy"),
                        p["seconds_left"]
                            .as_u64()
                            .map(|s| s.to_string())
                            .unwrap_or_else(|| "?".into())
                    )),
                ],
                p["progress"]
                    .as_f64()
                    .filter(|p| p.is_finite())
                    .map(|p| p.clamp(0.0, 1.0)),
                if p["state"] == "attention" {
                    panel::WidgetState::Attention
                } else {
                    panel::WidgetState::Busy
                },
            )
        } else if let Some(p) = fleet.iter().find(|p| unknown_state(p)) {
            // Not "idle": the panel cannot tell what this printer is doing.
            (
                vec![
                    short(p["name"].as_str().unwrap_or("Printer")),
                    short(p["state"].as_str().unwrap_or("unknown")),
                ],
                None,
                panel::WidgetState::Attention,
            )
        } else {
            (
                widget_summary(&fleet),
                None,
                if fleet
                    .iter()
                    .any(|p| p["needs_clearing"] == true || p["state"] == "attention")
                {
                    panel::WidgetState::Attention
                } else {
                    panel::WidgetState::Idle
                },
            )
        };
        let notes = load("check_first").as_object().cloned().unwrap_or_default();
        if load("error").is_string() || !notes.is_empty() {
            state = panel::WidgetState::Error;
        }
        let mut items = vec![];
        render_overview(&mut items, &fleet, &selected);
        items.push(panel::Item::Heading("Print selected bodies".into()));
        items.push(panel::Item::Status(panel::Status {
            lines,
            progress,
            state,
        }));
        for (id, note) in &notes {
            let Some(note) = note.as_str() else { continue };
            let name = short(&printer_name(&fleet, id));
            let note: String = note.chars().take(1100).collect();
            items.push(text(format!("{name}: {note}")));
            items.push(button(
                &button_id("dismiss:", id),
                &format!("Dismiss the message for {name}"),
                true,
            ));
        }
        // The same message is not shown twice.
        if let Some(error) = load("error").as_str()
            && !notes
                .values()
                .any(|n| n.as_str().is_some_and(|n| error.contains(n)))
        {
            items.push(text(error.chars().take(1024).collect()));
        }
        if current.is_some_and(|p| !p["last_save_failed_at"].is_null()) {
            items.push(text(
                "The print service could not save its state. Check its data folder's free space and write access."
                    .into(),
            ));
        }
        if let Some(old) = load("moved").as_str() {
            let old = short(old);
            let now_selected = current.map_or_else(
                || "No printer is selected now.".into(),
                |p| {
                    let name = short(p["name"].as_str().unwrap_or("Printer"));
                    format!("{name} is now selected, and the buttons act on {name}.")
                },
            );
            items.push(text(format!(
                "{old} is no longer listed by the print service. {now_selected} If {old} is printing, use its own controls."
            )));
        }
        if current.is_none() && load("stale") == true {
            items.push(text(
                "To stop a print now, use the printer's own controls.".into(),
            ));
        }
        items.push(button("check", "Check printer", current.is_some()));
        let check = load("check");
        if current.is_some() && check["printer"] == selected {
            items.extend(check_lines(&check["report"]).into_iter().map(text));
        }
        let choices = printer_choices(&fleet, &selected);
        if !fleet.is_empty() {
            items.push(panel::Item::Choice(panel::Choice {
                id: "printer".into(),
                label: "Printer".into(),
                options: choices
                    .iter()
                    .map(|p| match p {
                        Some(p) => p["name"].as_str().unwrap_or("Printer").into(),
                        None => "Choose a printer".into(),
                    })
                    .collect(),
                selected: choices
                    .iter()
                    .position(|p| p.is_some_and(|p| p["id"] == selected))
                    .unwrap_or(0) as u32,
            }));
        }
        for key in ["printer_profile", "print_profile", "filament_profile"] {
            items.push(panel::Item::TextInput(panel::TextInput {
                id: key.into(),
                label: key.replace('_', " "),
                value: profile_shown(key),
                multiline: false,
                max_chars: PROFILE_CHARS as u32,
            }));
        }
        let job = load("job");
        if !job.is_null() {
            items.push(text(format!(
                "Estimate: {}",
                estimate_text(&job["estimate"])
            )));
            // Shown before Print: what the service assumed or did not check.
            items.extend(job_note(&job).map(text));
        }
        items.push(button("slice", "Slice selection", current.is_some()));
        reviewed_button(
            &mut items,
            "print",
            "Print",
            job["state"] == "ready"
                && job["printer"] == selected
                && current.is_some_and(|p| p["state"] == "idle" && p["needs_clearing"] != true),
        );
        if let Some(p) = current {
            if p["controls"].as_array().is_some_and(Vec::is_empty) {
                items.push(text(
                    "This printer only reports its status. Use its own controls to operate it."
                        .into(),
                ));
            }
            reviewed_button(&mut items, "pause", "Pause", p["state"] == "printing");
            reviewed_button(&mut items, "resume", "Resume", p["state"] == "paused");
            // Stop ends whatever job is live, including one started outside Print.
            stop_button(&mut items, p);
            reviewed_button(
                &mut items,
                "cancel",
                "Cancel",
                !busy(p) && job["state"] == "ready" && job["printer"] == selected,
            );
            if p["needs_clearing"] == true {
                if let Some(reason) = bed_check_reason(p) {
                    items.push(text(reason));
                }
                reviewed_button(&mut items, "clear", "Bed is clear", p["state"] == "idle");
            }
        }
        for p in fleet.iter().take(100) {
            items.push(text(printer_status_line(p)));
            if let Some(explanation) = printer_explanation(p) {
                items.push(text(explanation));
            }
        }
        let mut offered = serde_json::Map::new();
        render_farm(&mut items, &job, &selected, &fleet, &mut offered);
        fit(&mut items);
        // A dispatch press acts only on the review this drawing shows.
        let shown: serde_json::Map<String, Value> = items
            .iter()
            .filter_map(|item| match item {
                panel::Item::Button(b) if b.enabled => {
                    let id = pressed_id(&b.id, "dispatch:")?;
                    let printer = offered.get(&id)?.clone();
                    let review = load(&challenge_key("dispatch", &json!({"queue": id})));
                    let review = if review["printer"] == printer {
                        review["id"].clone()
                    } else {
                        Value::Null
                    };
                    Some((id, json!({"printer": printer, "review": review})))
                }
                _ => None,
            })
            .collect();
        let _ = save("drawn_dispatch", &Value::Object(shown));
        // Noted last: a drawing that is dropped or fails leaves the old one on screen, and
        // presses are checked against what is there.
        let _ = save("drawn", &selected);
        let drawn: Vec<Value> = choices
            .iter()
            .map(|p| p.map_or(Value::Null, |p| p["id"].clone()))
            .collect();
        let _ = save("drawn_ids", &json!(drawn));
        items
    }
    fn markers() -> Vec<panel::Marker> {
        vec![]
    }
}
#[allow(unsafe_code)]
mod component_exports {
    use super::Print;
    super::export!(Print with_types_in crate);
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    mod waiting;

    #[test]
    fn save_failure_warning_follows_selected_report() {
        use panel::Guest;
        let warning = "The print service could not save its state. Check its data folder's free space and write access.";
        save(
            "printers",
            &json!([
                {"id": "bench", "state": "printing", "last_save_failed_at": 0},
                {"id": "older", "state": "idle"},
                {"id": "recovered", "state": "idle", "last_save_failed_at": null}
            ]),
        )
        .unwrap();
        // Rendering reads the queue and history, so the small service has to answer.
        HUNG.with(|v| *v.borrow_mut() = Some("none".into()));
        for (selected, expected) in [("bench", 1), ("older", 0), ("recovered", 0), ("missing", 0)] {
            save("printer", &json!(selected)).unwrap();
            let items = Print::render();
            assert_eq!(
                items
                    .iter()
                    .filter(|item| matches!(item,
                panel::Item::Text(t) if t.text == warning))
                    .count(),
                expected
            );
        }
        HUNG.with(|v| *v.borrow_mut() = None);
        VALUES.with(|v| v.borrow_mut().clear());
    }

    use std::cell::RefCell;
    thread_local! {
        static EXECUTED: RefCell<Option<Vec<String>>> = const { RefCell::new(None) };
        // While set, requests are answered by path; this path alone gets no answer.
        static HUNG: RefCell<Option<String>> = const { RefCell::new(None) };
        // While set, every request takes so long that the call's drawing time is used up.
        static SLOW: RefCell<bool> = const { RefCell::new(false) };
        // While set, the small service queues one job with this id.
        static QUEUED: RefCell<Option<String>> = const { RefCell::new(None) };
        // While set, a request for this path uses up the call's drawing time.
        static SLOW_AT: RefCell<Option<String>> = const { RefCell::new(None) };
        // While true, nothing can be saved.
        static DISK_FULL: RefCell<bool> = const { RefCell::new(false) };
        static PANEL_MOCK: RefCell<bool> = const { RefCell::new(false) };
        static REQUESTS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
        static VALUES: RefCell<std::collections::HashMap<String, Vec<u8>>> = RefCell::default();
        static REPLIES: RefCell<std::collections::VecDeque<Result<solidcraft::plugin::net::Response, E>>> = const { RefCell::new(std::collections::VecDeque::new()) };
    }
    pub mod host {
        use super::*;
        pub fn schedule_refresh(_: u32) -> Result<(), E> {
            Ok(())
        }
        pub fn request_execute(entry: &str, _: &str) -> Result<(), E> {
            // Only a test that expects a command collects them.
            EXECUTED.with(|v| match v.borrow_mut().as_mut() {
                Some(list) => list.push(entry.into()),
                None => panic!("rendering or a fresh review must not execute a command"),
            });
            Ok(())
        }
    }
    pub mod store {
        use super::*;
        pub fn get(key: &str) -> Result<Option<Vec<u8>>, E> {
            Ok(VALUES.with(|v| v.borrow().get(key).cloned()))
        }
        pub fn set(key: &str, value: &[u8]) -> Result<(), E> {
            full()?;
            VALUES.with(|v| v.borrow_mut().insert(key.into(), value.into()));
            Ok(())
        }
        fn full() -> Result<(), E> {
            if DISK_FULL.with(|v| *v.borrow()) {
                return Err(E::Failed("No space left on device".into()));
            }
            Ok(())
        }
        pub fn remove(key: &str) -> Result<(), E> {
            full()?;
            VALUES.with(|v| v.borrow_mut().remove(key));
            Ok(())
        }
        pub fn keys() -> Result<Vec<String>, E> {
            Ok(VALUES.with(|v| v.borrow().keys().cloned().collect()))
        }
    }
    pub mod net {
        use super::*;
        pub use crate::solidcraft::plugin::net::{
            MeshBody, MeshFormat, MeshQuality, Method, Request, Response,
        };
        pub fn fetch(req: &Request) -> Result<Response, E> {
            waiting::note_queue_post(req);
            let slow_here = SLOW_AT.with(|v| {
                v.borrow()
                    .as_ref()
                    .is_some_and(|path| req.url.ends_with(path.as_str()))
            });
            if slow_here || SLOW.with(|v| *v.borrow()) {
                save("started", &json!(now() - DRAW_SECONDS - 1)).unwrap();
            }
            if let Some(hung) = HUNG.with(|v| v.borrow().clone()) {
                REQUESTS.with(|v| v.borrow_mut().push(req.url.clone()));
                return routed(&hung, req);
            }
            if PANEL_MOCK.with(|v| *v.borrow()) {
                REQUESTS.with(|v| v.borrow_mut().push(req.url.clone()));
                if let Some(reply) = REPLIES.with(|v| v.borrow_mut().pop_front()) {
                    return reply;
                }
                let path = req.url.strip_prefix("local:dutchman-print").unwrap();
                let value = match path {
                    _ if path.starts_with("/api/v1/jobs?") => return waiting::answer_list(req),
                    "/api/v1/confirmations" | "/api/v1/queue/entry/confirmations" => {
                        assert!(matches!(req.method, Method::Post));
                        let body: Value = serde_json::from_slice(&req.body).unwrap();
                        json!({"id": "fresh", "summary": "Fresh review", "observed": {},
                            "expires_at": now() + 600, "printer": "bench",
                            "action": body["action"].as_str().unwrap_or("start"),
                            "job": if path.contains("/queue/") { json!("job") } else { body["job"].clone() }})
                    }
                    "/api/v1/queue"
                    | "/api/v1/queue?details=true"
                    | "/api/v1/queue/proposals"
                    | "/api/v1/history?printer=bench&limit=5" => {
                        assert!(matches!(req.method, Method::Get));
                        json!([])
                    }
                    _ => panic!("unexpected physical command or read: {path}"),
                };
                return reply(200, value.to_string().as_bytes());
            }
            assert_eq!(req.url, "local:dutchman-print/api/v1/printers/bench/pause");
            assert!(matches!(req.method, Method::Post));
            assert_eq!(
                serde_json::from_slice::<Value>(&req.body).unwrap(),
                json!({"confirmation": "token"})
            );
            REPLIES.with(|v| v.borrow_mut().pop_front().unwrap())
        }
    }
    #[test]
    fn missing_inputs_explain_the_problem_and_next_step_without_requests() {
        VALUES.with(|v| v.borrow_mut().clear());
        assert_eq!(
            message(selected(&json!({})).unwrap_err()),
            "No printer is selected. Choose a printer."
        );
        assert_eq!(
            message(queue_id(&json!({})).unwrap_err()),
            "No queued job is selected. Choose a queued job."
        );
        assert_eq!(
            message(review("unknown", &json!({})).unwrap_err()),
            "This action is not supported yet. Choose a different action."
        );
        save("printers", &json!([{"id": "bench", "controls": []}])).unwrap();
        assert_eq!(
            message(review("pause", &json!({"printer": "bench"})).unwrap_err()),
            "This printer does not support this action yet. Choose a different action."
        );
        assert_eq!(
            message(execute("queue-add", &json!({})).unwrap_err()),
            "No prepared job is selected. Slice the selection first."
        );
        assert_eq!(
            message(execute("print", &json!({})).unwrap_err()),
            "This action has no printer selected. Choose a printer for this action."
        );
        assert_eq!(
            message(execute("print", &json!({"printer": "bench", "job": "other"})).unwrap_err()),
            "The prepared job does not match this printer. Slice the selection for this printer."
        );
        assert_eq!(
            message(execute("unknown", &json!({"printer": "bench"})).unwrap_err()),
            "This action is not supported yet. Choose a different action."
        );
        REPLIES.with(|v| assert!(v.borrow().is_empty()));
    }

    #[test]
    fn missing_or_changed_review_explains_how_to_review_again() {
        VALUES.with(|v| v.borrow_mut().clear());
        for params in [
            json!({}),
            json!({"confirmation": "old", "summary": "Old review"}),
        ] {
            assert_eq!(
                message(machine("/unused", "pause", &params).unwrap_err()),
                "There is no current review for this action. Request a new review."
            );
        }
        assert_eq!(
            message(machine("/unused", "pause", &json!({"confirmation": "token"})).unwrap_err()),
            "The review summary is missing. Request a new review."
        );
        REPLIES.with(|v| assert!(v.borrow().is_empty()));
    }

    #[test]
    fn unreadable_and_oversized_replies_explain_the_next_step() {
        assert_eq!(
            message(decode_response(200, b"{").unwrap_err()),
            "Print service sent an unreadable reply. Check the service before trying again."
        );
        assert_eq!(
            message(decode_response(200, &vec![b' '; MAX_RESPONSE + 1]).unwrap_err()),
            "Print service response is too large. Check the service before trying again."
        );
    }

    fn failed_command(reply: Result<net::Response, E>, expected: &str) {
        VALUES.with(|v| v.borrow_mut().clear());
        REPLIES.with(|v| v.borrow_mut().push_back(reply));
        let params = json!({"printer": "bench", "confirmation": "token", "summary": "Pause bench"});
        save("challenge_pause", &json!({"id": "token", "summary": "Pause bench", "printer": "bench", "expires_at": now() + 600})).unwrap();
        let error = machine("/api/v1/printers/bench/pause", "pause", &params).unwrap_err();
        assert_eq!(message(error), expected);
        assert!(load("challenge_pause").is_null());
        REPLIES.with(|v| assert!(v.borrow().is_empty()));
    }
    fn reply(status: u16, body: &[u8]) -> Result<net::Response, E> {
        Ok(net::Response {
            status,
            headers: vec![],
            body: body.into(),
        })
    }
    #[test]
    fn upload_errors_preserve_diagnosis_and_offer_status_specific_guidance() {
        for (status, detail, guidance) in [
            (
                500,
                "Cannot read upload: disk failure.",
                "The service could not process the upload. Check the service before trying again.",
            ),
            (
                413,
                "Job name is too large.",
                "The upload or job details are too large. Prepare a smaller job before trying again.",
            ),
        ] {
            let error = checked_upload(status, json!({"error": detail})).unwrap_err();
            assert_eq!(message(error), format!("{detail} {guidance}"));
            assert_eq!(
                message(checked_upload(status, Value::Null).unwrap_err()),
                guidance
            );
        }
        // A 400 already says what is wrong with the file, so nothing is added.
        assert_eq!(
            message(checked_upload(400, json!({"error": "Choose a 3MF zip file."})).unwrap_err()),
            "Choose a 3MF zip file."
        );
        let job = json!({"id": "ready"});
        assert_eq!(checked_upload(201, job.clone()).unwrap(), job);
    }

    #[test]
    fn restart_discards_old_reviews_and_preserves_the_retry_message() {
        VALUES.with(|v| v.borrow_mut().clear());
        REPLIES.with(|v| v.borrow_mut().clear());
        save("challenge_stop", &json!({"id": "old-stop"})).unwrap();
        save("challenge_pause", &json!({"id": "token", "summary": "Pause bench", "printer": "bench", "expires_at": now() + 600})).unwrap();
        REPLIES.with(|v| {
            v.borrow_mut().push_back(reply(
                409,
                &serde_json::to_vec(&json!({"error": SERVICE_RESTARTED})).unwrap(),
            ))
        });
        let error = machine(
            "/api/v1/printers/bench/pause",
            "pause",
            &json!({"printer": "bench", "confirmation": "token", "summary": "Pause bench"}),
        )
        .unwrap_err();
        assert!(matches!(error, E::Invalid(ref text) if text == SERVICE_RESTARTED));
        assert!(load("challenge_stop").is_null());
        assert!(load("challenge_pause").is_null());
        assert_eq!(load("review_pending")["entry"], "pause");
        REPLIES.with(|v| assert!(v.borrow().is_empty()));
    }

    #[test]
    fn nothing_happened_line_is_added_once() {
        assert_eq!(
            with_nothing_happened("Bed needs inspection."),
            "Bed needs inspection. Nothing happened at the printer."
        );
        assert_eq!(
            with_nothing_happened(SERVICE_RESTARTED),
            format!("{SERVICE_RESTARTED} Nothing happened at the printer.")
        );
        for text in [
            "Nothing was sent because the printer was busy.",
            "The printer connection was lost before the command was sent. It was not sent; read fresh status.",
            "NOT SENT: read fresh status.",
            "The command was not sent.",
        ] {
            assert_eq!(with_nothing_happened(text), text);
        }
    }

    #[test]
    fn restart_detection_requires_the_specific_conflict_response() {
        assert!(!service_restarted(
            500,
            &json!({"error": SERVICE_RESTARTED})
        ));
        assert!(!service_restarted(
            409,
            &json!({"error": "Bed needs inspection."})
        ));
        assert!(!service_restarted(409, &Value::Null));
    }

    #[test]
    fn not_sent_refreshes_status_and_requires_a_new_control_review() {
        use panel::Guest;
        const REFUSAL: &str = "Nothing was sent because the printer could not take it within four seconds. Read fresh status and confirm again.";
        for entry in ["stop", "cancel", "pause", "resume"] {
            for (status, sent) in [(409, Some(false)), (503, Some(false)), (504, Some(false))] {
                VALUES.with(|v| v.borrow_mut().clear());
                REQUESTS.with(|v| v.borrow_mut().clear());
                REPLIES.with(|v| v.borrow_mut().clear());
                PANEL_MOCK.with(|v| *v.borrow_mut() = true);
                let fleet = json!([{"id": "bench", "state": "printing", "job_id": "job"}]);
                save("printer", &json!("bench")).unwrap();
                save("printers", &fleet).unwrap();
                save(
                    "job",
                    &json!({"id": "job", "printer": "bench", "state": "printing"}),
                )
                .unwrap();
                let params = json!({"printer": "bench", "job": if entry == "cancel" { json!("job") } else { Value::Null },
                    "confirmation": "old", "summary": "Old review"});
                let mut challenge = params.clone();
                challenge["id"] = json!("old");
                challenge["expires_at"] = json!(now() + 600);
                save(&challenge_key(entry, &params), &challenge).unwrap();
                let mut body = json!({"error": REFUSAL});
                if let Some(sent) = sent {
                    body["sent"] = json!(sent);
                }
                REPLIES.with(|v| {
                    v.borrow_mut()
                        .push_back(reply(status, body.to_string().as_bytes()))
                });
                let error = message(machine("/unused", entry, &params).unwrap_err());
                // The service text already says nothing was sent, so it is not repeated.
                assert_eq!(error, REFUSAL);
                assert!(load(&challenge_key(entry, &params)).is_null());
                REPLIES.with(|v| {
                    v.borrow_mut()
                        .push_back(reply(200, fleet.to_string().as_bytes()))
                });
                Print::handle(panel::Event::Executed(panel::Executed {
                    entry: entry.into(),
                    outcome: Err(error),
                }))
                .unwrap();
                assert_eq!(load("error"), REFUSAL);
                assert_eq!(load(&challenge_key(entry, &params))["id"], "fresh");
                REQUESTS.with(|v| {
                    assert!(
                        v.borrow()
                            .iter()
                            .any(|url| url.ends_with("/api/v1/printers"))
                    )
                });
                assert!(Print::render().iter().any(|item| matches!(item,
                    panel::Item::Button(b) if b.id == "stop" && b.enabled)));
                REPLIES.with(|v| assert!(v.borrow().is_empty()));
                PANEL_MOCK.with(|v| *v.borrow_mut() = false);
            }
        }
    }

    #[test]
    fn not_sent_start_and_clear_refusals_say_nothing_happened() {
        for entry in ["print", "clear", "dispatch"] {
            VALUES.with(|v| v.borrow_mut().clear());
            REPLIES.with(|v| v.borrow_mut().clear());
            let mut params =
                json!({"printer": "bench", "confirmation": "token", "summary": "Review"});
            if entry != "clear" {
                params["job"] = json!("job");
            }
            if entry == "dispatch" {
                params["queue"] = json!("entry");
            }
            let mut challenge = params.clone();
            challenge["id"] = json!("token");
            challenge["expires_at"] = json!(now() + 600);
            // As review() does: a dispatch review is listed so that it can be dropped.
            if entry == "dispatch" {
                remember_dispatch(&challenge_key(entry, &params)).unwrap();
            }
            save(&challenge_key(entry, &params), &challenge).unwrap();
            REPLIES.with(|v| {
                v.borrow_mut().push_back(reply(
                    503,
                    br#"{"error":"Service unavailable.","sent":false}"#,
                ))
            });
            // machine() posts to the path the shared mock expects.
            let error = machine("/api/v1/printers/bench/pause", entry, &params);
            assert_eq!(
                message(error.unwrap_err()),
                "Service unavailable. Nothing happened at the printer."
            );
            assert!(load(&challenge_key(entry, &params)).is_null());
            assert_eq!(load("review_pending")["entry"], entry);
            REPLIES.with(|v| assert!(v.borrow().is_empty()));
        }
    }

    #[test]
    fn unknown_status_word_is_shown_as_text_and_keeps_stop_available() {
        use panel::Guest;
        VALUES.with(|v| v.borrow_mut().clear());
        REPLIES.with(|v| v.borrow_mut().clear());
        PANEL_MOCK.with(|v| *v.borrow_mut() = true);
        save("printer", &json!("bench")).unwrap();
        save(
            "printers",
            &json!([{"id": "bench", "name": "Bench", "state": "homing", "extra": 1}]),
        )
        .unwrap();
        let items = Print::render();
        assert!(items.iter().any(|item| matches!(item,
            panel::Item::Status(s) if s.lines == ["Bench", "homing"]
                && matches!(s.state, panel::WidgetState::Attention))));
        assert!(items.iter().any(|item| matches!(item,
            panel::Item::Text(t) if t.text == "Bench: homing")));
        for item in &items {
            if let panel::Item::Button(b) = item
                && ["print", "pause", "resume", "stop"].contains(&b.id.as_str())
            {
                assert_eq!(b.enabled, b.id == "stop", "{}", b.id);
            }
        }
        PANEL_MOCK.with(|v| *v.borrow_mut() = false);
    }

    fn press(id: &str) {
        use panel::Guest;
        Print::handle(panel::Event::Action(panel::Action {
            id: id.into(),
            inputs: vec![],
            camera: None,
        }))
        .unwrap();
    }

    /// Presses the totals button with one reply, then renders: the totals lines shown.
    fn totals_after(answer: Result<net::Response, E>) -> Vec<String> {
        use panel::Guest;
        VALUES.with(|v| v.borrow_mut().clear());
        REPLIES.with(|v| v.borrow_mut().clear());
        REQUESTS.with(|v| v.borrow_mut().clear());
        PANEL_MOCK.with(|v| *v.borrow_mut() = true);
        save("printer", &json!("bench")).unwrap();
        save("printers", &json!([{"id": "bench", "state": "printing"}])).unwrap();
        save("error", &json!("Earlier error.")).unwrap();
        REPLIES.with(|v| v.borrow_mut().push_back(answer));
        press("history-totals");
        REQUESTS.with(|v| {
            let requests = v.borrow();
            assert_eq!(requests.len(), 1);
            assert!(
                requests[0].starts_with(
                    "local:dutchman-print/api/v1/history/summary?printer=bench&since="
                )
            );
        });
        assert_eq!(load("error"), "Earlier error.");
        // The mock panics if rendering asks for the summary again.
        let items = Print::render();
        assert!(items.iter().any(|item| matches!(item,
            panel::Item::Button(b) if b.id == "stop" && b.enabled)));
        PANEL_MOCK.with(|v| *v.borrow_mut() = false);
        items
            .into_iter()
            .filter_map(|item| match item {
                panel::Item::Text(t)
                    if t.text.starts_with("Last 30 days") || t.text.starts_with("No jobs in") =>
                {
                    Some(t.text)
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn totals_show_only_what_the_service_sent_and_keep_stop_available() {
        for (body, expected) in [
            (
                json!({"total": {"jobs": 9, "done": 4, "stopped": 2, "cancelled": 0,
                    "failed": 2, "ended": 1, "unresolved_after_restart": 0,
                    "timed_jobs": 9, "total_seconds": 7500}}),
                Some(
                    "Last 30 days: 4 finished jobs, 2 stopped jobs, 2 failed jobs, 1 job with an unknown outcome, print time 2 h 5 min",
                ),
            ),
            (
                json!({"total": {"jobs": 0, "done": 0, "timed_jobs": 0, "total_seconds": 0}}),
                Some("No jobs in the last 30 days."),
            ),
            (
                json!({"total": {"jobs": 1, "done": 1, "timed_jobs": 1, "total_seconds": 60}}),
                Some("Last 30 days: 1 finished job, print time 1 min"),
            ),
            (
                json!({"total": {"failed": 1, "total_seconds": 0}}),
                Some("Last 30 days: 1 failed job"),
            ),
            (
                json!({"total": {"jobs": 3, "done": 0, "ended": 1,
                    "unresolved_after_restart": 2, "timed_jobs": 1, "total_seconds": 30}}),
                Some(
                    "Last 30 days: 3 jobs with an unknown outcome, print time 30 s (timed for 1 of 3 jobs)",
                ),
            ),
            (json!({"total": {}}), None),
            (json!([]), None),
        ] {
            let shown = totals_after(reply(200, body.to_string().as_bytes()));
            assert_eq!(shown, expected.into_iter().collect::<Vec<_>>(), "{body}");
        }
    }

    #[test]
    fn unavailable_totals_stay_hidden_and_keep_stop_available() {
        for answer in [
            reply(404, b""),
            reply(500, br#"{"error": "History storage failed."}"#),
            reply(200, b"{"),
            Err(E::Failed("timed out".into())),
        ] {
            assert!(totals_after(answer).is_empty());
        }
    }

    #[test]
    fn opening_and_polling_do_not_read_totals() {
        use panel::Guest;
        VALUES.with(|v| v.borrow_mut().clear());
        REPLIES.with(|v| v.borrow_mut().clear());
        REQUESTS.with(|v| v.borrow_mut().clear());
        PANEL_MOCK.with(|v| *v.borrow_mut() = true);
        save("totals", &json!({"printer": "bench", "line": "Old totals"})).unwrap();
        for event in [panel::Event::Opened, panel::Event::Refresh] {
            REPLIES.with(|v| v.borrow_mut().push_back(reply(200, b"[]")));
            Print::handle(event).unwrap();
        }
        REQUESTS.with(|v| assert!(v.borrow().iter().all(|url| !url.contains("summary"))));
        assert!(load("totals").is_null());
        PANEL_MOCK.with(|v| *v.borrow_mut() = false);
    }

    #[test]
    fn since_timestamps_are_rfc_3339() {
        assert_eq!(rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(rfc3339(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(rfc3339(1_700_000_000), "2023-11-14T22:13:20Z");
    }

    #[test]
    fn unreadable_review_reply_keeps_stop_enabled() {
        for (entry, enabled) in [("stop", true), ("pause", false)] {
            VALUES.with(|v| v.borrow_mut().clear());
            REPLIES.with(|v| v.borrow_mut().clear());
            PANEL_MOCK.with(|v| *v.borrow_mut() = true);
            save("printers", &json!([{"id": "bench", "state": "printing"}])).unwrap();
            REPLIES.with(|v| v.borrow_mut().push_back(reply(200, b"{")));
            let mut items = vec![];
            let params = json!({"printer": "bench"});
            reviewed_button_params(&mut items, entry, entry, "Label", true, &params);
            assert!(items.iter().any(|item| matches!(item,
                panel::Item::Button(b) if b.id == entry && b.enabled == enabled)));
            REPLIES.with(|v| assert!(v.borrow().is_empty()));
            PANEL_MOCK.with(|v| *v.borrow_mut() = false);
        }
    }

    #[test]
    fn queue_reservation_warning_needs_a_start_attempt() {
        use panel::Guest;
        for (attempted, expected) in [(true, true), (false, false)] {
            VALUES.with(|v| v.borrow_mut().clear());
            REPLIES.with(|v| v.borrow_mut().clear());
            PANEL_MOCK.with(|v| *v.borrow_mut() = true);
            save("printer", &json!("bench")).unwrap();
            save("printers", &json!([{"id": "bench", "state": "idle"}])).unwrap();
            let entries = json!([{"id": "entry", "job": "job", "target": "any",
                "attempted": attempted, "reason": "Nothing was sent."}]);
            // Overview queue and proposals, then the queue section's own reads and job name.
            for value in [
                json!([]),
                json!([]),
                entries,
                json!([]),
                json!({"name": "Part"}),
            ] {
                REPLIES.with(|v| {
                    v.borrow_mut()
                        .push_back(reply(200, value.to_string().as_bytes()))
                });
            }
            let items = Print::render();
            assert!(items.iter().any(|item| matches!(item,
                panel::Item::Text(t) if t.text == "Nothing was sent.")));
            assert_eq!(
                items.iter().any(|item| matches!(item,
                    panel::Item::Text(t) if t.text.contains("still reserves its printer"))),
                expected
            );
            REPLIES.with(|v| assert!(v.borrow().is_empty()));
            PANEL_MOCK.with(|v| *v.borrow_mut() = false);
        }
    }

    #[test]
    fn deadline_refusals_refresh_status_and_require_a_new_stop_or_cancel_review() {
        use panel::Guest;
        const REFUSAL: &str = "Nothing was sent because the printer could not take it within four seconds. Read fresh status and confirm again.";
        for entry in ["stop", "cancel"] {
            for status in [409, 503, 504] {
                VALUES.with(|v| v.borrow_mut().clear());
                REQUESTS.with(|v| v.borrow_mut().clear());
                REPLIES.with(|v| v.borrow_mut().clear());
                PANEL_MOCK.with(|v| *v.borrow_mut() = true);
                let fleet = json!([{"id": "bench", "state": "printing", "job_id": "job"}]);
                save("printer", &json!("bench")).unwrap();
                save("printers", &fleet).unwrap();
                save(
                    "job",
                    &json!({"id": "job", "printer": "bench", "state": "printing"}),
                )
                .unwrap();
                let params = json!({"printer": "bench", "job": if entry == "cancel" { json!("job") } else { Value::Null },
                    "confirmation": "old", "summary": "Old review"});
                let mut challenge = params.clone();
                challenge["id"] = json!("old");
                challenge["expires_at"] = json!(now() + 600);
                save(&challenge_key(entry, &params), &challenge).unwrap();
                REPLIES.with(|v| {
                    v.borrow_mut().push_back(reply(
                        status,
                        json!({"error": REFUSAL}).to_string().as_bytes(),
                    ))
                });
                let error = message(machine("/unused", entry, &params).unwrap_err());
                assert_eq!(error, REFUSAL);
                assert!(load(&challenge_key(entry, &params)).is_null());
                REPLIES.with(|v| {
                    v.borrow_mut()
                        .push_back(reply(200, fleet.to_string().as_bytes()))
                });
                Print::handle(panel::Event::Executed(panel::Executed {
                    entry: entry.into(),
                    outcome: Err(error),
                }))
                .unwrap();
                assert_eq!(load("error"), REFUSAL);
                assert_eq!(load(&challenge_key(entry, &params))["id"], "fresh");
                REQUESTS.with(|v| {
                    assert!(
                        v.borrow()
                            .iter()
                            .any(|url| url.ends_with("/api/v1/printers"))
                    )
                });
                assert!(Print::render().iter().any(|item| matches!(item,
                    panel::Item::Button(b) if b.id == "stop" && b.enabled)));
                REPLIES.with(|v| assert!(v.borrow().is_empty()));
                PANEL_MOCK.with(|v| *v.borrow_mut() = false);
            }
        }
    }

    #[test]
    fn absent_sent_keeps_uncertain_outcome_for_all_controls() {
        for entry in ["stop", "cancel", "pause", "resume"] {
            VALUES.with(|v| v.borrow_mut().clear());
            REPLIES.with(|v| v.borrow_mut().clear());
            PANEL_MOCK.with(|v| *v.borrow_mut() = true);
            let params = json!({"printer": "bench", "confirmation": "token", "summary": "Review"});
            save(&challenge_key(entry, &params),
                &json!({"id": "token", "summary": "Review", "printer": "bench", "expires_at": now() + 600})).unwrap();
            REPLIES.with(|v| {
                v.borrow_mut()
                    .push_back(reply(503, br#"{"error":"Service unavailable."}"#))
            });
            assert_eq!(
                message(machine("/unused", entry, &params).unwrap_err()),
                "Service unavailable."
            );
            assert!(load(&challenge_key(entry, &params)).is_null());
            assert_eq!(
                !load("review_pending").is_null(),
                matches!(entry, "stop" | "cancel")
            );
        }
    }

    #[test]
    fn api_refusals_preserve_messages_and_use_up_the_confirmation() {
        for status in [400, 409, 422, 429] {
            failed_command(
                reply(
                    status,
                    br#"{"error":"Bed needs inspection. Check the printer."}"#,
                ),
                "Bed needs inspection. Check the printer.",
            );
        }
    }
    #[test]
    fn api_unavailable_preserves_message_and_use_up_the_confirmation() {
        failed_command(
            reply(
                503,
                br#"{"error":"Backend unavailable. Check the service."}"#,
            ),
            "Backend unavailable. Check the service.",
        );
    }
    #[test]
    fn api_not_found_preserves_message_and_use_up_the_confirmation() {
        failed_command(
            reply(404, br#"{"error":"Printer missing. Refresh the list."}"#),
            "Printer missing. Refresh the list.",
        );
    }
    #[test]
    fn api_auth_preserves_message_and_use_up_the_confirmation() {
        for status in [401, 403] {
            failed_command(
                reply(status, br#"{"error":"Access denied. Check credentials."}"#),
                "Access denied. Check credentials.",
            );
        }
    }
    #[test]
    fn api_server_error_preserves_message_and_use_up_the_confirmation() {
        failed_command(
            reply(500, br#"{"error":"Service failed. Check its logs."}"#),
            "Service failed. Check its logs.",
        );
    }
    #[test]
    fn api_malformed_json_uses_up_the_confirmation() {
        failed_command(
            reply(200, b"{"),
            "Print service sent an unreadable reply. Check the service before trying again.",
        );
        failed_command(
            reply(503, b"<html>unavailable</html>"),
            "Print service is unavailable. Check the service before trying again.",
        );
    }
    #[test]
    fn api_timeout_uses_up_the_confirmation() {
        failed_command(
            Err(E::Failed("Request timed out. Check the service.".into())),
            "Request timed out. Check the service.",
        );
        failed_command(
            reply(504, b""),
            "Print service request timed out. Check its status before trying again.",
        );
    }
    #[test]
    fn api_empty_errors_have_actionable_fallbacks() {
        for (status, expected) in [
            (
                401,
                "Print service denied access. Check your access settings before trying again.",
            ),
            (
                404,
                "Print service could not find the requested item. Refresh its status before trying again.",
            ),
            (
                409,
                "Print service refused the command. Request a new review.",
            ),
            (
                500,
                "Print service failed. Check the service before trying again.",
            ),
        ] {
            failed_command(reply(status, br#"{"error":" "}"#), expected);
        }
    }

    fn stop_after_failure(entry: &str) {
        use panel::Guest;
        for failure in ["409", "503", "timeout", "malformed"] {
            for state in ["printing", "paused"] {
                VALUES.with(|v| v.borrow_mut().clear());
                REQUESTS.with(|v| v.borrow_mut().clear());
                REPLIES.with(|v| v.borrow_mut().clear());
                PANEL_MOCK.with(|v| *v.borrow_mut() = true);
                save("printer", &json!("bench")).unwrap();
                save(
                    "printers",
                    &json!([{"id": "bench", "name": "Bench", "state": state, "job_id": "job"}]),
                )
                .unwrap();
                save(
                    "job",
                    &json!({"id": "job", "printer": "bench", "state": "ready"}),
                )
                .unwrap();
                let mut params =
                    json!({"printer": "bench", "confirmation": "old", "summary": "Old review"});
                if matches!(entry, "print" | "cancel" | "dispatch") {
                    params["job"] = json!("job");
                }
                if entry == "dispatch" {
                    params["queue"] = json!("entry");
                }
                let mut challenge = params.clone();
                challenge["id"] = json!("old");
                challenge["expires_at"] = json!(now() + 600);
                // As review() does: a dispatch review is listed so that it can be dropped.
                if entry == "dispatch" {
                    remember_dispatch(&challenge_key(entry, &params)).unwrap();
                }
                save(&challenge_key(entry, &params), &challenge).unwrap();
                let failed = match failure {
                    "409" => reply(409, br#"{"error":"Review again."}"#),
                    "503" => reply(503, br#"{"error":"Service unavailable."}"#),
                    "timeout" => Err(E::Failed("Request timed out. Check the service.".into())),
                    _ => reply(200, b"{"),
                };
                REPLIES.with(|v| v.borrow_mut().push_back(failed));
                assert!(
                    <Print as command::Guest>::execute(entry.into(), params.to_string()).is_err()
                );
                assert!(
                    load(&challenge_key(entry, &params)).is_null(),
                    "{entry}/{failure}/{state}"
                );
                REQUESTS.with(|v| assert_eq!(v.borrow().len(), 1));
                // An old approval can never replay the physical action.
                assert!(execute(entry, &params).is_err());
                REQUESTS.with(|v| assert_eq!(v.borrow().len(), 1));
                REQUESTS.with(|v| v.borrow_mut().clear());
                let items = Print::render();
                assert!(
                    items.iter().any(|item| matches!(item,
                    panel::Item::Button(b) if b.id == "stop" && b.enabled)),
                    "{entry}/{failure}/{state}"
                );
                // The mock rejects every physical route during rendering.
                // Clear the rendered review to model an expired or missing review on press.
                save(&challenge_key(entry, &params), &Value::Null).unwrap();
                REQUESTS.with(|v| v.borrow_mut().clear());
                Print::handle(panel::Event::Action(panel::Action {
                    id: if entry == "dispatch" {
                        "dispatch:entry".into()
                    } else {
                        entry.into()
                    },
                    inputs: vec![],
                    camera: None,
                }))
                .unwrap();
                if entry == "dispatch" {
                    // Dispatch refreshes its proposal on render; explicitly request that review.
                    review(entry, &params).unwrap();
                }
                assert_eq!(load(&challenge_key(entry, &params))["id"], "fresh");
                REQUESTS.with(|v| assert_eq!(v.borrow().len(), 1));
                PANEL_MOCK.with(|v| *v.borrow_mut() = false);
            }
        }
    }
    #[test]
    fn an_unanswered_command_says_it_may_have_reached_the_printer() {
        for failure in [
            E::Failed("Local service request failed".into()),
            E::Limit("Local request exceeded 20 seconds".into()),
        ] {
            failed_command(Err(failure), NO_ACTION_REPLY);
        }
    }
    #[test]
    fn a_failed_review_keeps_stop_and_cancel_pressable() {
        for (entry, pressable) in [("stop", true), ("cancel", true), ("pause", false)] {
            VALUES.with(|v| v.borrow_mut().clear());
            PANEL_MOCK.with(|v| *v.borrow_mut() = true);
            save("printers", &json!([{"id": "bench", "state": "printing"}])).unwrap();
            save("printer", &json!("bench")).unwrap();
            REPLIES.with(|v| {
                v.borrow_mut()
                    .push_back(Err(E::Failed("Local service request failed".into())))
            });
            let mut items = vec![];
            reviewed_button(&mut items, entry, "Label", true);
            assert!(
                matches!(&items[0], panel::Item::Text(t) if t.text == NO_REPLY),
                "{entry}"
            );
            assert!(
                matches!(items.last(), Some(panel::Item::Button(b)) if b.enabled == pressable),
                "{entry}"
            );
            PANEL_MOCK.with(|v| *v.borrow_mut() = false);
        }
    }
    #[test]
    fn an_unanswered_start_keeps_stop_offered_until_a_fresh_status() {
        VALUES.with(|v| v.borrow_mut().clear());
        REPLIES.with(|v| v.borrow_mut().clear());
        PANEL_MOCK.with(|v| *v.borrow_mut() = true);
        let idle = json!({"id": "bench", "name": "Bench", "state": "idle"});
        save("printers", &json!([idle])).unwrap();
        save("printer", &json!("bench")).unwrap();
        let stop = || {
            let mut items = vec![];
            stop_button(&mut items, &idle);
            REPLIES.with(|v| assert!(v.borrow().is_empty()));
            items.iter().any(|item| {
                matches!(item,
                panel::Item::Button(b) if b.id == "stop" && b.enabled)
            })
        };
        assert!(!stop());
        let params =
            json!({"printer": "bench", "job": "job", "confirmation": "token", "summary": "Start"});
        let mut challenge = params.clone();
        challenge["id"] = json!("token");
        challenge["expires_at"] = json!(now() + 600);
        save(&challenge_key("print", &params), &challenge).unwrap();
        REPLIES.with(|v| {
            v.borrow_mut()
                .push_back(Err(E::Failed("Local service request failed".into())))
        });
        // machine() posts to the path the shared mock expects.
        let error = machine("/api/v1/printers/bench/pause", "print", &params).unwrap_err();
        assert_eq!(message(error), NO_ACTION_REPLY);
        assert!(stop());
        // A failed read keeps it offered; a good one that says idle takes it back.
        REPLIES.with(|v| {
            v.borrow_mut()
                .push_back(Err(E::Failed("Local service request failed".into())))
        });
        assert!(printers().is_err());
        assert!(stop());
        REPLIES.with(|v| {
            v.borrow_mut()
                .push_back(reply(200, json!([idle]).to_string().as_bytes()))
        });
        printers().unwrap();
        assert!(!stop());
        PANEL_MOCK.with(|v| *v.borrow_mut() = false);
    }
    #[test]
    fn widget_does_not_call_an_offline_printer_idle() {
        let offline = json!({"state": "offline"});
        let idle = json!({"state": "idle"});
        assert_eq!(
            widget_summary(std::slice::from_ref(&offline)),
            ["0 of 1 printer idle"]
        );
        assert_eq!(
            widget_summary(&[idle.clone(), offline]),
            ["1 of 2 printers idle"]
        );
        assert_eq!(
            widget_summary(std::slice::from_ref(&idle)),
            ["1 printer idle"]
        );
        let check = json!({"state": "idle", "needs_clearing": true});
        assert_eq!(
            widget_summary(std::slice::from_ref(&check)),
            ["1 printer needs a bed check"]
        );
        assert_eq!(
            widget_summary(&[check.clone(), check.clone()]),
            ["2 printers need a bed check"]
        );
        assert_eq!(
            widget_summary(&[idle, check]),
            ["1 of 2 printers idle", "1 needs a bed check"]
        );
    }
    #[test]
    fn start_failures_keep_stop_reachable() {
        stop_after_failure("print");
    }
    #[test]
    fn pause_failures_keep_stop_reachable() {
        stop_after_failure("pause");
    }
    #[test]
    fn resume_failures_keep_stop_reachable() {
        stop_after_failure("resume");
    }
    #[test]
    fn cancel_failures_keep_stop_reachable() {
        stop_after_failure("cancel");
    }
    #[test]
    fn stop_failures_keep_stop_reachable() {
        stop_after_failure("stop");
    }
    #[test]
    fn clear_failures_keep_stop_reachable() {
        stop_after_failure("clear");
    }
    #[test]
    fn dispatch_failures_keep_stop_reachable() {
        stop_after_failure("dispatch");
    }
    #[test]
    fn queue_review_binds_entry_printer_job_and_expiry() {
        let params = json!({"queue": "entry/one", "printer": "bench", "job": "bound-job"});
        let mut challenge = params.clone();
        challenge["expires_at"] = json!(now() + 60);
        assert!(challenge_matches(&challenge, &params));
        for key in ["queue", "printer", "job"] {
            let mut changed = params.clone();
            changed[key] = json!("other");
            assert!(!challenge_matches(&challenge, &changed));
        }
        challenge["expires_at"] = json!(0);
        assert!(!challenge_matches(&challenge, &params));
        assert_ne!(
            challenge_key("dispatch", &params),
            challenge_key("print", &params)
        );
        // Entry ids such as "entry/one" never reach a store key.
        assert_eq!(
            challenge_key("dispatch", &params),
            "challenge_dispatch_656e7472792f6f6e65"
        );
    }

    #[test]
    fn farm_summary_counts_states_and_queue() {
        let fleet = vec![
            json!({"state": "printing", "needs_clearing": true}),
            json!({"state": "paused"}),
            json!({"state": "idle"}),
            json!({"state": "idle", "needs_clearing": true}),
            json!({"state": "offline"}),
            json!({"state": "error"}),
            json!({"state": "attention"}),
        ];
        let c = farm_counts(&fleet);
        assert_eq!(
            c,
            FarmCounts {
                total: 7,
                printing: 2,
                idle: 1,
                bed_check: 2,
                offline: 2,
                other: 1
            }
        );
        assert_eq!(
            farm_summary(&c, Some(3)),
            "7 printers: 2 printing, 1 idle, 2 need a bed check, 2 offline or error, 1 other — queue length 3"
        );
        assert!(farm_summary(&FarmCounts::default(), None).ends_with("queue length unknown"));
    }

    #[test]
    fn counts_agree_with_their_nouns() {
        assert_eq!(plural(0, "printer"), "0 printers");
        assert_eq!(plural(1, "printer"), "1 printer");
        assert_eq!(plural(2, "layer"), "2 layers");
        let one = vec![json!({"state": "idle", "needs_clearing": true})];
        assert_eq!(
            farm_summary(&farm_counts(&one), Some(1)),
            "1 printer: 0 printing, 0 idle, 1 needs a bed check, 0 offline or error — queue length 1"
        );
        let two = [one.clone(), one].concat();
        assert_eq!(
            farm_summary(&farm_counts(&two), Some(2)),
            "2 printers: 0 printing, 0 idle, 2 need a bed check, 0 offline or error — queue length 2"
        );
        assert_eq!(idle_summary(1), "1 printer idle");
        assert_eq!(idle_summary(2), "2 printers idle");
    }

    #[test]
    fn estimate_text_is_readable_and_omits_absent_fields() {
        let e = json!({"filament_g":1.233,"filament_mm":123.3,"layers":1,"seconds":61});
        assert_eq!(
            estimate_text(&e),
            "1 min 1 s, 1.2 g (123 mm) of filament, 1 layer"
        );
        assert_eq!(
            estimate_text(&json!({"seconds": 3720, "layers": 40})),
            "1 h 2 min, 40 layers"
        );
        assert_eq!(estimate_text(&json!({"seconds": 45})), "45 s");
        assert_eq!(estimate_text(&json!({"seconds": 120})), "2 min");
        assert_eq!(
            estimate_text(&json!({"filament_g": 2.0})),
            "2.0 g of filament"
        );
        assert_eq!(estimate_text(&json!({})), "no details");
    }

    #[test]
    fn time_text_shows_utc_to_the_second() {
        assert_eq!(
            time_text("2026-10-31T09:11:11.740519658Z"),
            "2026-10-31 09:11:11 UTC"
        );
        assert_eq!(time_text("2026-10-31T09:11:11Z"), "2026-10-31 09:11:11 UTC");
        assert_eq!(
            time_text("2026-10-31T09:11:11+02:00"),
            "2026-10-31T09:11:11+02:00"
        );
        assert_eq!(time_text("yesterday"), "yesterday");
    }

    #[test]
    fn bed_check_reason_cleans_service_text_and_accepts_older_services() {
        assert_eq!(
            bed_check_reason(
                &json!({"needs_clearing_reason": "  Stopped.\u{1b}\nCheck the bed.  "})
            ),
            Some("Stopped.\nCheck the bed.".into())
        );
        for printer in [
            json!({}),
            json!({"needs_clearing_reason": null}),
            json!({"needs_clearing_reason": 42}),
            json!({"needs_clearing_reason": " \u{1b} "}),
        ] {
            assert_eq!(bed_check_reason(&printer), None);
        }
        let long = bed_check_reason(&json!({"needs_clearing_reason": "😀".repeat(901)})).unwrap();
        assert_eq!(long.chars().count(), 901);
        assert!(long.ends_with('…') && long.len() <= 4096);
    }

    #[test]
    fn explanations_are_whole_sentences_in_every_state() {
        let explain = |state: &str, detail: &str| {
            printer_explanation(&json!({"state": state, "detail": detail}))
        };
        let unreadable = "Cannot read simulated jobs. Remove the simulation state file to reset it. Until then only Stop works.";
        for state in ["idle", "printing", "paused", "offline", "attention"] {
            assert_eq!(explain(state, unreadable).as_deref(), Some(unreadable));
        }
        assert_eq!(
            explain("offline", "No answer").as_deref(),
            Some("No answer")
        );
        for (state, raw) in [
            ("printing", "PRINTING"),
            ("idle", "FINISH"),
            ("attention", " "),
        ] {
            assert_eq!(explain(state, raw), None);
        }
        assert_eq!(
            explain("error", "Door\u{1b} open").as_deref(),
            Some("Door open")
        );
        let long = explain("attention", &"😀".repeat(901)).unwrap();
        assert_eq!(long.chars().count(), 901);
        assert!(long.ends_with('…') && long.len() <= 4096);
        assert_eq!(
            explain("paused", "First line.\nRepair the saved data!").as_deref(),
            Some("First line.\nRepair the saved data!")
        );
        assert_eq!(printer_explanation(&json!({"state": "attention"})), None);
    }

    #[test]
    fn names_status_and_history_lines() {
        let fleet = vec![json!({"id": "shelf", "name": "Shelf A1"})];
        assert_eq!(printer_name(&fleet, "shelf"), "Shelf A1");
        assert_eq!(printer_name(&fleet, "gone"), "gone");
        assert_eq!(
            printer_status_line(&json!({"name": "Shelf A1", "state": "idle"})),
            "Shelf A1: idle"
        );
        assert_eq!(
            printer_status_line(
                &json!({"name": "A", "state": "printing", "progress": 0.5, "seconds_left": 30})
            ),
            "A: printing — 50% — 30 s left"
        );
        assert_eq!(
            history_line(&json!({"outcome": "bed_clear", "ended_at": "2026-10-31T09:11:11.7Z"})),
            "Bed check acknowledged — 2026-10-31 09:11:11 UTC"
        );
        assert_eq!(
            history_line(
                &json!({"job_name": "P", "outcome": "done", "ended_at": "2026-10-31T09:11:11Z", "duration_seconds": 5})
            ),
            "P — done — 2026-10-31 09:11:11 UTC — 5 s"
        );
    }

    #[test]
    fn farm_line_shows_job_progress_bed_check_and_proposal() {
        let printing =
            json!({"name": "A", "state": "printing", "job_name": "Part", "progress": 0.5});
        assert_eq!(farm_line(&printing, None), "A — printing — Part — 50%");
        let idle = json!({"name": "B", "state": "idle", "needs_clearing": true, "job_name": "Old"});
        assert_eq!(
            farm_line(&idle, Some("queue #1 Part")),
            "B — idle — needs bed check — proposed: queue #1 Part"
        );
    }

    #[test]
    fn check_lines_show_reads_budget_state_and_estimate() {
        let report = json!({
            "budget_ms": 2000,
            "reads": [
                {"step": 1, "elapsed_ms": 12, "within_budget": true,
                 "status": {"state": "idle", "nozzle_temperature": 21.5, "bed_temperature": 60.0}},
                {"step": 2, "elapsed_ms": 2500, "within_budget": false, "status": null},
            ],
            "stable_state": false,
            "estimate_present": false,
        });
        assert_eq!(
            check_lines(&report),
            [
                "Read 1: idle — nozzle 21.5 °C, bed 60.0 °C — 12 ms of 2000 ms",
                "Read 2: no status — no temperatures — 2500 ms of 2000 ms — over budget",
                "Stable state: no",
                "Estimate present: no",
            ]
        );
    }

    #[test]
    fn check_report_keeps_service_guidance() {
        let guidance = "Cannot read saved state. Repair the service data before trying again.";
        for status in [json!(guidance), json!({"state": guidance})] {
            let lines = check_lines(&json!({"reads": [{"step": 1, "status": status}]}));
            assert!(lines.first().unwrap().contains(guidance));
        }
    }

    #[test]
    fn queue_dispatch_requires_start_control() {
        assert!(supports(
            &json!({"controls": ["start", "clear"]}),
            "dispatch"
        ));
        assert!(!supports(&json!({"controls": []}), "dispatch"));
        assert!(!supports(&json!({"controls": ["stop"]}), "dispatch"));
        assert_eq!(encode("entry/one &+"), "entry%2Fone%20%26%2B");
    }

    /// A fresh panel with a prepared job on an idle or printing printer.
    fn queue_panel(state: &str) {
        VALUES.with(|v| v.borrow_mut().clear());
        REPLIES.with(|v| v.borrow_mut().clear());
        REQUESTS.with(|v| v.borrow_mut().clear());
        PANEL_MOCK.with(|v| *v.borrow_mut() = true);
        save("printer", &json!("bench")).unwrap();
        save(
            "printers",
            &json!([{"id": "bench", "name": "Bench", "state": state}]),
        )
        .unwrap();
        save(
            "job",
            &json!({"id": "job", "printer": "bench", "state": "ready"}),
        )
        .unwrap();
    }
    /// A small service: one printing printer, one idle one and two queued jobs.
    fn routed(hung: &str, req: &net::Request) -> Result<net::Response, E> {
        let path = req.url.strip_prefix("local:dutchman-print").unwrap();
        if hung.strip_prefix("panic:") == Some(path) {
            panic!("the drawing stopped part way");
        }
        if path == hung {
            return Err(E::Limit("Local request exceeded 20 seconds".into()));
        }
        let body: Value = serde_json::from_slice(&req.body).unwrap_or_default();
        let review = |action: &Value, job: Value| {
            json!({"id": "review", "summary": "Fresh review", "observed": {},
                "expires_at": now() + 600, "printer": body["printer"], "action": action, "job": job})
        };
        let queued = QUEUED.with(|v| v.borrow().clone());
        let value = match path {
            "/api/v1/queue" | "/api/v1/queue?details=true" if queued.is_some() => {
                json!([{"id": queued, "job": "job", "target": "any"}])
            }
            "/api/v1/queue/proposals" if queued.is_some() => {
                json!([{"id": queued, "printer": "shelf"}])
            }
            _ if path.starts_with("/api/v1/history?") => json!([]),
            _ if path.starts_with("/api/v1/jobs?") => return waiting::answer_list(req),
            "/api/v1/printers" => fleet(),
            "/api/v1/queue" | "/api/v1/queue?details=true" => json!([
                {"id": "entry/1", "job": "job", "target": "any"},
                {"id": "entry/2", "job": "job", "target": "any"}
            ]),
            "/api/v1/queue/proposals" => json!([
                {"id": "entry/1", "printer": "shelf"}, {"id": "entry/2", "printer": "shelf"}
            ]),
            "/api/v1/jobs/job" => json!({"name": "Part"}),
            "/api/v1/confirmations" => review(&body["action"], body["job"].clone()),
            _ if path.starts_with("/api/v1/queue/") && path.ends_with("/confirmations") => {
                review(&json!("start"), json!("job"))
            }
            // A queued job was moved or removed.
            _ if path.starts_with("/api/v1/queue/") => json!({}),
            _ => panic!("unexpected request: {path}"),
        };
        reply(200, value.to_string().as_bytes())
    }
    fn fleet() -> Value {
        json!([
            {"id": "bench", "name": "Bench", "state": "printing"},
            {"id": "shelf", "name": "Shelf", "state": "idle"}
        ])
    }
    /// A fresh panel on the printing printer, with nothing queued in the mocks.
    fn fresh_panel() {
        VALUES.with(|v| v.borrow_mut().clear());
        REPLIES.with(|v| v.borrow_mut().clear());
        REQUESTS.with(|v| v.borrow_mut().clear());
        EXECUTED.with(|v| *v.borrow_mut() = None);
        HUNG.with(|v| *v.borrow_mut() = None);
        PANEL_MOCK.with(|v| *v.borrow_mut() = true);
        save("printer", &json!("bench")).unwrap();
        save("printers", &fleet()).unwrap();
    }
    fn answer(status: u16, value: &Value) {
        REPLIES.with(|v| {
            v.borrow_mut()
                .push_back(reply(status, value.to_string().as_bytes()))
        });
    }
    fn texts(items: &[panel::Item]) -> Vec<String> {
        items
            .iter()
            .filter_map(|item| match item {
                panel::Item::Text(t) => Some(t.text.clone()),
                _ => None,
            })
            .collect()
    }
    fn stop_enabled(items: &[panel::Item]) -> bool {
        items.iter().any(|item| {
            matches!(item,
            panel::Item::Button(b) if b.id == "stop" && b.enabled)
        })
    }

    #[test]
    fn copies_are_taken_only_from_1_to_100() {
        for value in [json!(null), json!(""), json!(1), json!(" 1 ")] {
            assert_eq!(queue_view::copies(&value), Ok(1), "{value}");
        }
        assert_eq!(queue_view::copies(&json!("3")), Ok(3));
        assert_eq!(queue_view::copies(&json!(100)), Ok(100));
        for value in [
            json!(0),
            json!("0"),
            json!(101),
            json!("101"),
            json!(-1),
            json!(2.5),
            json!("2.5"),
            json!("+3"),
            json!("three"),
            json!("99999999999999999999"),
            json!([3]),
            json!(true),
        ] {
            queue_panel("idle");
            assert!(
                execute("queue-add", &json!({"copies": value})).is_err(),
                "{value}"
            );
            REQUESTS.with(|v| assert!(v.borrow().is_empty()));
        }
        // The service's replies for one copy and for three.
        for (copies, response) in [
            (1, json!({"id": "a"})),
            (3, json!([{"id": "a"}, {"id": "b"}, {"id": "c"}])),
        ] {
            queue_panel("idle");
            answer(201, &response.clone());
            assert_eq!(
                execute("queue-add", &json!({"copies": copies})).unwrap(),
                response
            );
            REQUESTS.with(|v| assert_eq!(v.borrow().len(), 1));
        }
        PANEL_MOCK.with(|v| *v.borrow_mut() = false);
    }

    #[test]
    fn an_older_service_never_adds_a_different_count_silently() {
        for (status, response, expected) in [
            (422, Value::Null, NO_COPIES),
            (201, json!({"id": "a"}), "Only one entry was added, not 3"),
            (201, json!([{"id": "a"}]), "reported 1"),
            (201, json!({}), "did not say how many"),
        ] {
            queue_panel("idle");
            answer(status, &response);
            let error = message(execute("queue-add", &json!({"copies": 3})).unwrap_err());
            assert!(error.contains(expected), "{error}");
        }
        PANEL_MOCK.with(|v| *v.borrow_mut() = false);
    }

    #[test]
    fn a_typed_count_is_kept_when_refused_and_reset_when_added() {
        use panel::Guest;
        let add = |copies: &str| {
            Print::handle(panel::Event::Action(panel::Action {
                id: "queue-any".into(),
                inputs: vec![("copies".into(), panel::Value::Text(copies.into()))],
                camera: None,
            }))
            .unwrap();
        };
        queue_panel("idle");
        add("101");
        assert_eq!(load("copies"), "101");
        assert!(load("error").as_str().unwrap().contains("from 1 to 100"));
        REQUESTS.with(|v| assert!(v.borrow().is_empty()));
        answer(201, &json!([{"id": "a"}, {"id": "b"}]));
        add("2");
        assert_eq!(load("copies"), "1");
        assert!(load("error").is_null());
        // A JSON event's number is the count, not the one typed before. Only a count above
        // one makes the panel report a reply with a single entry.
        answer(201, &json!({"id": "c"}));
        Print::handle(panel::Event::Action(panel::Action {
            id: "queue-any".into(),
            inputs: vec![("copies".into(), panel::Value::Number(3.0))],
            camera: None,
        }))
        .unwrap();
        let error = load("error");
        assert!(error.as_str().unwrap().contains("not 3"), "{error}");
        PANEL_MOCK.with(|v| *v.borrow_mut() = false);
    }

    #[test]
    fn queue_rows_show_details_and_fall_back_without_them() {
        let fleet = vec![json!({"id": "bench", "name": "Bench"})];
        queue_panel("idle");
        let entry = json!({"id": "e", "job": "job", "target": "bench", "name": "Part, 2 of 5",
            "copy": {"number": 2, "of": 5}, "estimate_seconds": 3720, "bed_check": "bench"});
        assert_eq!(
            queue_line(0, &entry, &Value::Null, &fleet),
            "1. Part — target: Bench — proposed printer: none — copy 2 of 5 — estimated 1 h 2 min — state: waiting for a bed check on Bench"
        );
        let started = json!({"job": "job", "name": "Part", "maybe_started": true});
        assert_eq!(
            queue_line(1, &started, &json!({"printer": "bench"}), &fleet),
            "2. Part — target: any — proposed printer: Bench — state: may have been started"
        );
        REQUESTS.with(|v| assert!(v.borrow().is_empty()));
        // An older service: the job is asked for its name, and nothing else is shown.
        answer(200, &json!({"name": "Old part"}));
        let old = json!({"job": "job", "target": "any"});
        assert_eq!(
            queue_line(0, &old, &Value::Null, &fleet),
            "1. Old part — target: any — proposed printer: none"
        );
        // Missing and wrongly typed fields are left out.
        answer(404, &json!({}));
        let odd = json!({"job": "job", "name": 7, "copy": {"number": 3, "of": 2},
            "estimate_seconds": "soon", "maybe_started": "yes", "bed_check": 1});
        assert_eq!(
            queue_line(0, &odd, &json!({"printer": 2}), &fleet),
            "1. job — target: any — proposed printer: none"
        );
        PANEL_MOCK.with(|v| *v.borrow_mut() = false);
    }

    #[test]
    fn hostile_names_and_notes_are_plain_bounded_text() {
        VALUES.with(|v| v.borrow_mut().clear());
        let name = format!("<b>x</b>\n\u{1b}[2J\u{202e}{}", "n".repeat(5000));
        let entry = json!({"job": "job", "name": name, "target": name, "bed_check": name});
        let line = queue_line(0, &entry, &json!({"printer": name}), &[]);
        assert!(line.starts_with("1. <b>x</b>[2Jnnn"), "{line}");
        assert!(!line.chars().any(queue_view::hidden));
        assert!(line.len() < 1000);
        let note = job_note(&json!({"estimate": {"note": name}})).unwrap();
        assert!(note.starts_with("Note from Print: <b>x</b>\n[2Jnnn"));
        assert!(note.len() <= 4096);
        assert!(!note.contains(['\u{1b}', '\u{202e}']));
        for job in [
            json!({}),
            json!({"estimate": {"note": 4}}),
            json!({"estimate": {"note": " \u{202e} "}}),
        ] {
            assert_eq!(job_note(&job), None);
        }
    }

    fn lose_reply() {
        REPLIES.with(|v| {
            v.borrow_mut()
                .push_back(Err(E::Failed("Local service request failed".into())))
        });
    }
    fn requests() -> Vec<String> {
        REQUESTS.with(|v| v.borrow().clone())
    }
    fn enabled(items: &[panel::Item], id: &str) -> Option<bool> {
        items.iter().find_map(|item| match item {
            panel::Item::Button(b) if b.id == id => Some(b.enabled),
            _ => None,
        })
    }
    fn label(items: &[panel::Item], id: &str) -> String {
        items
            .iter()
            .find_map(|item| match item {
                panel::Item::Button(b) if b.id == id => Some(b.label.clone()),
                _ => None,
            })
            .unwrap_or_default()
    }
    fn says(items: &[panel::Item], part: &str) -> bool {
        items
            .iter()
            .any(|item| matches!(item, panel::Item::Text(t) if t.text.contains(part)))
    }
    fn refresh() -> Vec<panel::Item> {
        use panel::Guest;
        Print::handle(panel::Event::Refresh).unwrap();
        Print::render()
    }

    #[test]
    fn a_read_that_hangs_is_the_only_one_waited_for_and_stop_is_offered() {
        for hung in [
            "/api/v1/printers",
            "/api/v1/queue?details=true",
            "/api/v1/queue/proposals",
            "/api/v1/jobs/job",
            "/api/v1/confirmations",
            "/api/v1/queue/entry%2F1/confirmations",
            "/api/v1/history?printer=bench&limit=5",
        ] {
            fresh_panel();
            HUNG.with(|v| *v.borrow_mut() = Some(hung.into()));
            let items = refresh();
            assert_eq!(enabled(&items, "stop"), Some(true), "{hung}");
            assert_eq!(label(&items, "stop"), "Stop Bench", "{hung}");
            // Nothing is asked after the request that got no answer.
            let url = format!("local:dutchman-print{hung}");
            assert_eq!(requests().last(), Some(&url), "{hung}");
            assert_eq!(
                requests().iter().filter(|r| **r == url).count(),
                1,
                "{hung}"
            );
            // The history is read last, after the buttons; the press itself is refused then.
            if !hung.starts_with("/api/v1/history") {
                assert_ne!(enabled(&items, "print"), Some(true), "{hung}");
                assert_ne!(enabled(&items, "dispatch:entry/2"), Some(true), "{hung}");
            }
            HUNG.with(|v| *v.borrow_mut() = None);
        }
    }

    #[test]
    fn the_note_is_shown_before_print() {
        use panel::Guest;
        queue_panel("idle");
        save(
            "job",
            &json!({"id": "job", "printer": "bench", "state": "ready",
                "estimate": {"note": "Nozzle size was not checked."}}),
        )
        .unwrap();
        let items = Print::render();
        let note = items.iter().position(|item| {
            matches!(item,
            panel::Item::Text(t) if t.text == "Note from Print: Nozzle size was not checked.")
        });
        let print = items.iter().position(|item| {
            matches!(item,
            panel::Item::Button(b) if b.id == "print")
        });
        assert!(note.unwrap() < print.unwrap());
        PANEL_MOCK.with(|v| *v.borrow_mut() = false);
    }

    #[test]
    fn the_bound_jobs_note_is_shown_before_dispatch() {
        for (status, expected) in [
            (200, "Note from Print: Millimetres are assumed."),
            (404, "Print's notes about this job could not be read."),
        ] {
            queue_panel("idle");
            answer(
                201,
                &json!({"id": "c", "summary": "Start queued part?", "observed": {},
                    "expires_at": now() + 600, "printer": "bench", "action": "start", "job": "bound"}),
            );
            answer(
                status,
                &json!({"estimate": {"note": "Millimetres are assumed."}}),
            );
            let mut items = vec![];
            let params = json!({"queue": "entry", "printer": "bench"});
            reviewed_button_params(
                &mut items,
                "dispatch",
                "dispatch:entry",
                "Dispatch",
                true,
                &params,
            );
            let shown = texts(&items);
            assert!(shown[0].starts_with(expected), "{shown:?}");
            assert_eq!(shown[1], "Start queued part?");
            REQUESTS.with(|v| assert!(v.borrow()[1].ends_with("/api/v1/jobs/bound")));
        }
        PANEL_MOCK.with(|v| *v.borrow_mut() = false);
    }

    #[test]
    fn a_hung_queue_request_does_not_hold_up_stop() {
        use panel::Guest;
        for hung in ["add", "list"] {
            queue_panel("printing");
            save(
                &challenge_key("stop", &Value::Null),
                &json!({"id": "c", "summary": "Stop Bench?", "printer": "bench", "expires_at": now() + 600}),
            )
            .unwrap();
            REPLIES.with(|v| {
                v.borrow_mut()
                    .push_back(Err(E::Limit("Local request exceeded 20 seconds".into())))
            });
            if hung == "add" {
                press("queue-any");
                assert_eq!(load("error"), NO_ADD_REPLY);
            } else {
                assert!(stop_enabled(&Print::render()));
            }
            assert_eq!(load("queue_silent"), true);
            REQUESTS.with(|v| v.borrow_mut().clear());
            let items = Print::render();
            assert!(stop_enabled(&items));
            assert!(texts(&items).iter().any(|t| t == QUEUE_SILENT));
            EXECUTED.with(|v| *v.borrow_mut() = Some(vec![]));
            press("stop");
            assert_eq!(
                EXECUTED.with(|v| v.borrow_mut().take()),
                Some(vec!["stop".to_string()])
            );
            assert!(stop_enabled(&Print::render()));
            REQUESTS.with(|v| assert!(v.borrow().iter().all(|url| !url.contains("/queue"))));
            // A refresh reads the queue again.
            answer(200, &json!([{"id": "bench", "state": "printing"}]));
            Print::handle(panel::Event::Refresh).unwrap();
            assert!(load("queue_silent").is_null());
        }
        PANEL_MOCK.with(|v| *v.borrow_mut() = false);
    }

    #[test]
    fn a_slow_call_draws_without_asking_and_offers_stop() {
        use panel::Guest;
        fresh_panel();
        save("started", &json!(now() - DRAW_SECONDS - 1)).unwrap();
        HUNG.with(|v| *v.borrow_mut() = Some("none".into()));
        let items = Print::render();
        assert!(requests().is_empty());
        assert_eq!(enabled(&items, "stop"), Some(true));
        HUNG.with(|v| *v.borrow_mut() = None);
    }

    #[test]
    fn every_queued_job_keeps_its_own_dispatch_review() {
        for id in ["entry/1", "entry/2"] {
            fresh_panel();
            HUNG.with(|v| *v.borrow_mut() = Some("none".into()));
            EXECUTED.with(|v| *v.borrow_mut() = Some(vec![]));
            let items = refresh();
            assert_eq!(enabled(&items, "dispatch:entry/1"), Some(true));
            assert_eq!(enabled(&items, "dispatch:entry/2"), Some(true));
            REQUESTS.with(|v| v.borrow_mut().clear());
            press(&format!("dispatch:{id}"));
            EXECUTED.with(|v| assert_eq!(v.borrow().as_deref(), Some(&["dispatch".into()][..])));
            assert!(requests().is_empty(), "{id}");
            forget_reviews().unwrap();
            for queued in ["entry/1", "entry/2"] {
                assert!(load(&challenge_key("dispatch", &json!({"queue": queued}))).is_null());
            }
        }
        HUNG.with(|v| *v.borrow_mut() = None);
        EXECUTED.with(|v| *v.borrow_mut() = None);
    }

    #[test]
    fn nothing_is_started_from_an_old_status() {
        use panel::Guest;
        fresh_panel();
        HUNG.with(|v| *v.borrow_mut() = Some("none".into()));
        EXECUTED.with(|v| *v.borrow_mut() = Some(vec![]));
        save("printer", &json!("shelf")).unwrap();
        save(
            "job",
            &json!({"id": "job", "printer": "shelf", "state": "ready"}),
        )
        .unwrap();
        let items = refresh();
        assert_eq!(enabled(&items, "print"), Some(true));
        assert_eq!(enabled(&items, "dispatch:entry/1"), Some(true));
        for (state, id) in [("paused", "resume"), ("idle", "clear")] {
            let printer = json!({"id": "shelf", "name": "Shelf", "state": state,
                "needs_clearing": true});
            save("printers", &json!([printer])).unwrap();
            let params = action_params(id);
            review(id, &params).unwrap();
            let mut items = vec![];
            reviewed_button(&mut items, id, id, true);
            assert_eq!(enabled(&items, id), Some(true), "{id}");
            save("stale", &json!(true)).unwrap();
            let mut items = vec![];
            reviewed_button(&mut items, id, id, true);
            assert_eq!(enabled(&items, id), Some(false), "{id}");
            save("drawn", &json!("shelf")).unwrap();
            press(id);
            assert_eq!(load("error"), OLD_STATUS_START, "{id}");
            save("stale", &json!(false)).unwrap();
        }
        save("printers", &fleet()).unwrap();
        // The reviews are still saved, but an unanswered command made the status old.
        outcome_unknown();
        let items = Print::render();
        assert_eq!(enabled(&items, "print"), Some(false));
        assert_ne!(enabled(&items, "dispatch:entry/1"), Some(true));
        for id in ["print", "dispatch:entry/1"] {
            press(id);
            assert_eq!(load("error"), OLD_STATUS_START, "{id}");
        }
        EXECUTED.with(|v| assert_eq!(v.borrow().as_deref(), Some(&[][..])));
        HUNG.with(|v| *v.borrow_mut() = None);
        EXECUTED.with(|v| *v.borrow_mut() = None);
    }

    #[test]
    fn a_printer_that_cannot_answer_still_has_stop_asked_only_on_the_press() {
        for state in ["offline", "error", "busy"] {
            fresh_panel();
            HUNG.with(|v| *v.borrow_mut() = Some("none".into()));
            let printer = json!({"id": "bench", "name": "Bench", "state": state});
            save("printers", &json!([printer])).unwrap();
            let mut items = vec![];
            stop_button(&mut items, &printer);
            assert_eq!(enabled(&items, "stop"), Some(true), "{state}");
            assert!(says(&items, "use the printer's own controls"), "{state}");
            assert!(requests().is_empty(), "{state}");
            press("stop");
            assert_eq!(
                requests(),
                ["local:dutchman-print/api/v1/confirmations"],
                "{state}"
            );
        }
        fresh_panel();
        let mut items = vec![];
        stop_button(
            &mut items,
            &json!({"id": "bench", "name": "Bench", "state": "idle"}),
        );
        assert_eq!(enabled(&items, "stop"), Some(false));
        HUNG.with(|v| *v.borrow_mut() = None);
    }

    #[test]
    fn a_command_with_no_clear_result_says_it_may_have_reached_the_printer() {
        let params = json!({"printer": "bench", "confirmation": "token", "summary": "Pause bench"});
        for (status, body, unknown) in [
            (500, r#"{"error":"Service failed."}"#, true),
            (504, "", true),
            (200, "{", true),
            (504, r#"{"error":"Too slow.","sent":false}"#, false),
            (503, r#"{"error":"Nothing was sent."}"#, false),
            (409, r#"{"error":"Review again."}"#, false),
        ] {
            fresh_panel();
            save(
                "challenge_pause",
                &json!({"id": "token", "summary": "Pause bench", "printer": "bench",
                    "expires_at": now() + 600}),
            )
            .unwrap();
            REPLIES.with(|v| v.borrow_mut().push_back(reply(status, body.as_bytes())));
            // The shared mock accepts only the pause route for a physical command.
            PANEL_MOCK.with(|v| *v.borrow_mut() = false);
            let error = message(
                <Print as command::Guest>::execute("pause".into(), params.to_string()).unwrap_err(),
            );
            assert_eq!(
                error.contains("may or may not have reached it"),
                unknown,
                "{status} {body}: {error}"
            );
            assert_eq!(load("stale") == true, unknown, "{status} {body}");
        }
    }

    #[test]
    fn a_stop_never_moves_to_another_printer_silently() {
        use panel::Guest;
        fresh_panel();
        HUNG.with(|v| *v.borrow_mut() = Some("none".into()));
        refresh();
        HUNG.with(|v| *v.borrow_mut() = None);
        REQUESTS.with(|v| v.borrow_mut().clear());
        // The selected printer leaves the list and no new drawing arrives before the press.
        answer(
            200,
            &json!([{"id": "shelf", "name": "Shelf", "state": "printing"}]),
        );
        printers().unwrap();
        press("stop");
        assert_eq!(requests(), ["local:dutchman-print/api/v1/printers"]);
        assert!(load("error").as_str().unwrap().contains("changed"));
        HUNG.with(|v| *v.borrow_mut() = Some("none".into()));
        let items = Print::render();
        assert_eq!(label(&items, "stop"), "Stop Shelf");
        assert!(says(&items, "Bench is no longer listed"));
        press("select:shelf");
        assert!(load("moved").is_null());
        HUNG.with(|v| *v.borrow_mut() = None);
    }

    #[test]
    fn unavailable_totals_say_why() {
        use panel::Guest;
        for (reply_sent, expected) in [
            (
                reply(500, br#"{"error": "History storage failed."}"#),
                "Totals are not available. History storage failed.",
            ),
            (
                Err(E::Failed("Local service request failed".into())),
                "Totals are not available. The print service did not answer.",
            ),
            (
                reply(200, b"{}"),
                "Totals are not available: the print service sent none.",
            ),
        ] {
            fresh_panel();
            REPLIES.with(|v| v.borrow_mut().push_back(reply_sent));
            press("history-totals");
            assert!(says(&Print::render(), expected), "{expected}");
        }
    }

    #[test]
    fn an_unclear_queue_change_says_to_check_the_queue_first() {
        for (entry, params) in [
            ("queue-add", json!({"job": "job"})),
            ("queue-move", json!({"queue": "entry/1", "position": 0})),
            ("queue-remove", json!({"queue": "entry/1"})),
        ] {
            for failure in ["lost", "500", "unreadable"] {
                fresh_panel();
                match failure {
                    "lost" => lose_reply(),
                    "500" => answer(500, &json!({"error": "Storage failed."})),
                    _ => REPLIES.with(|v| v.borrow_mut().push_back(reply(200, b"{"))),
                }
                let error = message(execute(entry, &params).unwrap_err());
                assert!(error.contains("the queue before you"), "{entry}: {error}");
                assert_eq!(requests().len(), 1);
            }
            fresh_panel();
            answer(409, &json!({"error": "Not possible."}));
            assert_eq!(
                message(execute(entry, &params).unwrap_err()),
                "Not possible."
            );
        }
    }

    fn review_keys() -> Vec<String> {
        VALUES.with(|v| {
            v.borrow()
                .keys()
                .filter(|k| k.starts_with("challenge_dispatch"))
                .cloned()
                .collect()
        })
    }
    fn review_dispatch(n: usize) -> String {
        let params = json!({"queue": format!("entry/{n}"), "printer": "bench"});
        review("dispatch", &params).unwrap();
        challenge_key("dispatch", &params)
    }

    #[test]
    fn dispatch_reviews_do_not_fill_the_store() {
        fresh_panel();
        HUNG.with(|v| *v.borrow_mut() = Some("none".into()));
        // Left behind by an earlier version: empty, and in no list.
        for key in ["challenge_dispatch", "challenge_dispatch_00"] {
            save(key, &Value::Null).unwrap();
        }
        let first = review_dispatch(0);
        assert_eq!(review_keys(), [first.clone()]);
        let second = review_dispatch(1);
        for n in 2..DISPATCH_REVIEWS {
            review_dispatch(n);
        }
        let count = VALUES.with(|v| v.borrow().len());
        assert_eq!(review_keys().len(), DISPATCH_REVIEWS);
        assert!(!load(&first).is_null());
        // One more drops the oldest only, and many more add no keys.
        review_dispatch(DISPATCH_REVIEWS);
        assert!(load(&first).is_null());
        assert!(!load(&second).is_null());
        for n in DISPATCH_REVIEWS + 1..1100 {
            review_dispatch(n);
        }
        assert_eq!(VALUES.with(|v| v.borrow().len()), count);
        forget_reviews().unwrap();
        assert!(review_keys().is_empty());
        assert!(load("dispatch_reviews").is_null());
        HUNG.with(|v| *v.borrow_mut() = None);
    }

    #[test]
    fn removing_a_queued_job_drops_its_review() {
        fresh_panel();
        HUNG.with(|v| *v.borrow_mut() = Some("none".into()));
        let gone = review_dispatch(1);
        let kept = review_dispatch(2);
        HUNG.with(|v| *v.borrow_mut() = None);
        REPLIES.with(|v| v.borrow_mut().push_back(reply(204, b"")));
        press("remove:entry/1");
        assert_eq!(review_keys(), [kept.clone()]);
        assert_eq!(load("dispatch_reviews"), json!([kept]));
        assert!(load(&gone).is_null());
    }

    #[test]
    fn a_slow_status_read_after_a_failed_command_asks_no_review() {
        use panel::Guest;
        fresh_panel();
        HUNG.with(|v| *v.borrow_mut() = Some("none".into()));
        SLOW.with(|v| *v.borrow_mut() = true);
        save(
            "review_pending",
            &json!({"entry": "stop", "params": {"printer": "bench"}}),
        )
        .unwrap();
        Print::handle(panel::Event::Executed(panel::Executed {
            entry: "stop".into(),
            outcome: Err("The printer refused the command.".into()),
        }))
        .unwrap();
        assert_eq!(requests(), ["local:dutchman-print/api/v1/printers"]);
        assert_eq!(load("error"), "The printer refused the command.");
        SLOW.with(|v| *v.borrow_mut() = false);
        HUNG.with(|v| *v.borrow_mut() = None);
    }

    #[test]
    fn every_panel_call_notes_when_it_started() {
        use panel::Guest;
        fresh_panel();
        HUNG.with(|v| *v.borrow_mut() = Some("none".into()));
        save("started", &json!(1)).unwrap();
        let before = now();
        Print::handle(panel::Event::Refresh).unwrap();
        assert!(load("started").as_u64().unwrap() >= before);
        HUNG.with(|v| *v.borrow_mut() = None);
    }

    #[test]
    fn a_long_entry_id_has_its_own_review_key() {
        let key = |id: &str| challenge_key("dispatch", &json!({"queue": id}));
        let (one, two) = ("q".repeat(200) + "1", "q".repeat(200) + "2");
        assert_ne!(key(&one), key(&two));
        assert_ne!(key(&one), "challenge_dispatch");
        for id in [one, two, "q".repeat(50), "q".repeat(51)] {
            assert!(key(&id).len() <= 128, "{id}");
        }
    }

    fn pick(id: &str, index: u32) {
        use panel::Guest;
        Print::handle(panel::Event::Action(panel::Action {
            id: id.into(),
            inputs: vec![("printer".into(), panel::Value::Selected(index))],
            camera: None,
        }))
        .unwrap();
    }

    #[test]
    fn a_chosen_printer_is_the_one_drawn_even_if_the_list_was_reordered() {
        use panel::Guest;
        fresh_panel();
        HUNG.with(|v| *v.borrow_mut() = Some("none".into()));
        Print::render();
        let reordered = json!([fleet()[1], fleet()[0]]);
        save("printers", &reordered).unwrap();
        // "farm-prev" changes nothing else, so the choice alone selects.
        pick("farm-prev", 1);
        assert_eq!(load("printer"), "shelf");
        pick("farm-prev", 0);
        assert_eq!(load("printer"), "bench");
        // A drawn printer that has left the list is not swapped for another.
        save("printers", &json!([fleet()[0]])).unwrap();
        REQUESTS.with(|v| v.borrow_mut().clear());
        pick("stop", 1);
        assert!(requests().is_empty());
        assert!(load("error").as_str().unwrap().contains("no longer"));
        HUNG.with(|v| *v.borrow_mut() = None);
    }

    #[test]
    fn move_up_after_a_slow_queue_read_changes_nothing() {
        fresh_panel();
        HUNG.with(|v| *v.borrow_mut() = Some("none".into()));
        SLOW.with(|v| *v.borrow_mut() = true);
        press("up:entry/2");
        assert_eq!(requests(), ["local:dutchman-print/api/v1/queue"]);
        assert!(load("error").as_str().unwrap().contains("was not moved"));
        SLOW.with(|v| *v.borrow_mut() = false);
        HUNG.with(|v| *v.borrow_mut() = None);
    }

    #[test]
    fn the_message_to_check_a_printer_stays_until_acted_on_or_dismissed() {
        use panel::Guest;
        for release in ["dismiss:bench", "pause"] {
            fresh_panel();
            let params = json!({"printer": "bench", "confirmation": "token", "summary": "Pause"});
            save(
                "challenge_pause",
                &json!({"id": "token", "summary": "Pause", "printer": "bench",
                    "expires_at": now() + 600}),
            )
            .unwrap();
            answer(500, &json!({"error": "Service failed."}));
            PANEL_MOCK.with(|v| *v.borrow_mut() = false);
            assert!(
                <Print as command::Guest>::execute("pause".into(), params.to_string()).is_err()
            );
            HUNG.with(|v| *v.borrow_mut() = Some("none".into()));
            let items = refresh();
            assert!(load("error").is_null());
            assert!(says(&items, "Bench: Check the printer"), "{release}");
            assert_eq!(enabled(&items, "dismiss:bench"), Some(true));
            // A press of "pause" may find a saved review and ask for the command.
            EXECUTED.with(|v| *v.borrow_mut() = Some(vec![]));
            press(release);
            assert!(!says(&Print::render(), "Check the printer"), "{release}");
            EXECUTED.with(|v| *v.borrow_mut() = None);
            HUNG.with(|v| *v.borrow_mut() = None);
        }
    }

    #[test]
    fn a_review_for_another_printer_is_dropped_when_there_is_no_time_for_a_new_one() {
        fresh_panel();
        HUNG.with(|v| *v.borrow_mut() = Some("none".into()));
        EXECUTED.with(|v| *v.borrow_mut() = Some(vec![]));
        let params = json!({"queue": "entry/1", "printer": "bench"});
        review("dispatch", &params).unwrap();
        let key = challenge_key("dispatch", &params);
        let job = load(&key)["job"].clone();
        save("started", &json!(now() - DRAW_SECONDS - 1)).unwrap();
        let draw = |printer: &str| {
            let mut items = vec![];
            let shown = json!({"queue": "entry/1", "printer": printer, "job": job});
            reviewed_button_params(
                &mut items,
                "dispatch",
                "dispatch:entry/1",
                "Dispatch",
                true,
                &shown,
            );
            items
        };
        // A review for the printer shown stays.
        draw("bench");
        assert!(!load(&key).is_null());
        // The proposal has moved on: the press must not reach the printer reviewed before.
        let items = draw("shelf");
        assert_eq!(enabled(&items, "dispatch:entry/1"), Some(true));
        press("dispatch:entry/1");
        EXECUTED.with(|v| assert_eq!(v.borrow().as_deref(), Some(&[][..])));
        EXECUTED.with(|v| *v.borrow_mut() = None);
        HUNG.with(|v| *v.borrow_mut() = None);
    }

    fn button_ids(items: &[panel::Item]) -> Vec<String> {
        items
            .iter()
            .filter_map(|item| match item {
                panel::Item::Button(b) => Some(b.id.clone()),
                _ => None,
            })
            .collect()
    }
    fn id_after(items: &[panel::Item], prefix: &str, id: &str) -> String {
        let wanted = button_id(prefix, id);
        assert!(button_ids(items).contains(&wanted), "{prefix}{id}");
        wanted
    }

    #[test]
    fn a_long_printer_id_does_not_stop_the_panel_being_drawn() {
        use panel::Guest;
        for length in [56, 57, 58, 200] {
            fresh_panel();
            HUNG.with(|v| *v.borrow_mut() = Some("none".into()));
            let long = "p".repeat(length);
            save(
                "printers",
                &json!([{"id": "bench", "state": "idle"}, {"id": long, "state": "idle"}]),
            )
            .unwrap();
            keep_check_note(&long, "Check the printer.").unwrap();
            let items = Print::render();
            assert!(
                button_ids(&items).iter().all(|id| id.len() <= 64),
                "{length}"
            );
            press(&id_after(&items, "select:", &long));
            assert_eq!(load("printer"), long, "{length}");
            press(&id_after(&items, "dismiss:", &long));
            assert_eq!(load("check_first"), json!({}), "{length}");
            HUNG.with(|v| *v.borrow_mut() = None);
        }
    }

    #[test]
    fn a_long_queue_id_does_not_stop_the_panel_being_drawn() {
        use panel::Guest;
        for length in [55, 56, 62, 200] {
            fresh_panel();
            let long = "q".repeat(length);
            HUNG.with(|v| *v.borrow_mut() = Some("none".into()));
            QUEUED.with(|v| *v.borrow_mut() = Some(long.clone()));
            EXECUTED.with(|v| *v.borrow_mut() = Some(vec![]));
            let items = refresh();
            assert!(
                button_ids(&items).iter().all(|id| id.len() <= 64),
                "{length}"
            );
            press(&id_after(&items, "dispatch:", &long));
            EXECUTED.with(|v| assert_eq!(v.borrow().as_deref(), Some(&["dispatch".into()][..])));
            let url = format!("local:dutchman-print/api/v1/queue/{long}");
            REQUESTS.with(|v| v.borrow_mut().clear());
            press(&id_after(&items, "up:", &long));
            assert_eq!(requests().last(), Some(&format!("{url}/move")), "{length}");
            REQUESTS.with(|v| v.borrow_mut().clear());
            press(&id_after(&items, "remove:", &long));
            assert_eq!(requests(), [url], "{length}");
            EXECUTED.with(|v| *v.borrow_mut() = None);
            QUEUED.with(|v| *v.borrow_mut() = None);
            HUNG.with(|v| *v.borrow_mut() = None);
        }
    }

    #[test]
    fn no_more_than_sixteen_printers_keep_a_message() {
        fresh_panel();
        for n in 0..=CHECK_NOTES {
            keep_check_note(&format!("p{n}"), "Check the printer.").unwrap();
        }
        let notes = load("check_first");
        assert_eq!(notes.as_object().unwrap().len(), CHECK_NOTES);
        assert!(notes[format!("p{CHECK_NOTES}")].is_null());
        // A printer already listed still gets its newest message.
        keep_check_note("p0", "Check the printer again.").unwrap();
        assert_eq!(load("check_first")["p0"], "Check the printer again.");
    }

    #[test]
    fn a_message_to_check_a_printer_is_shown_once() {
        use panel::Guest;
        fresh_panel();
        HUNG.with(|v| *v.borrow_mut() = Some("none".into()));
        let note = "Check the printer before you do anything else.";
        keep_check_note("bench", note).unwrap();
        for (error, shown) in [
            (note.to_string(), 1),
            (format!("limit: {note}"), 1),
            ("Another failure.".to_string(), 2),
        ] {
            save("error", &json!(error)).unwrap();
            let items = Print::render();
            let count = items
                .iter()
                .filter(|item| {
                    matches!(item, panel::Item::Text(t)
                        if t.text.contains(note) || t.text == "Another failure.")
                })
                .count();
            assert_eq!(count, shown, "{error}");
        }
        HUNG.with(|v| *v.borrow_mut() = None);
    }

    #[test]
    fn a_dispatch_press_acts_only_on_the_review_on_screen() {
        use panel::Guest;
        fresh_panel();
        HUNG.with(|v| *v.borrow_mut() = Some("none".into()));
        EXECUTED.with(|v| *v.borrow_mut() = Some(vec![]));
        let executed = || EXECUTED.with(|v| v.borrow().clone().unwrap_or_default());
        refresh();
        let key = challenge_key("dispatch", &json!({"queue": "entry/1"}));
        // A review saved by a drawing that never reached the screen.
        let mut unseen = load(&key);
        unseen["id"] = json!("unseen");
        unseen["printer"] = json!("bench");
        save(&key, &unseen).unwrap();
        press("dispatch:entry/1");
        assert!(executed().is_empty());
        // Once drawn, the next press acts, for that entry alone.
        Print::render();
        press("dispatch:entry/1");
        assert_eq!(executed(), ["dispatch"]);
        // A drawing without the queue offers no Dispatch, so an old review is not used.
        EXECUTED.with(|v| *v.borrow_mut() = Some(vec![]));
        save("started", &json!(now() - DRAW_SECONDS - 1)).unwrap();
        let items = Print::render();
        assert_eq!(enabled(&items, "dispatch:entry/2"), None);
        press("dispatch:entry/2");
        assert!(executed().is_empty());
        EXECUTED.with(|v| *v.borrow_mut() = None);
        HUNG.with(|v| *v.borrow_mut() = None);
    }

    #[test]
    fn a_drawing_that_stops_part_way_does_not_move_stop_to_another_printer() {
        use panel::Guest;
        fresh_panel();
        HUNG.with(|v| *v.borrow_mut() = Some("none".into()));
        EXECUTED.with(|v| *v.borrow_mut() = Some(vec![]));
        // On screen: the printing printer.
        refresh();
        press("select:shelf");
        HUNG.with(|v| *v.borrow_mut() = Some("panic:/api/v1/queue?details=true".into()));
        assert!(std::panic::catch_unwind(Print::render).is_err());
        HUNG.with(|v| *v.borrow_mut() = Some("none".into()));
        REQUESTS.with(|v| v.borrow_mut().clear());
        press("stop");
        assert!(requests().is_empty());
        EXECUTED.with(|v| assert_eq!(v.borrow().as_deref(), Some(&[][..])));
        assert!(load("error").as_str().unwrap().contains("changed"));
        // No new drawing arrived. The next press stops the printer on screen.
        press("stop");
        EXECUTED.with(|v| assert_eq!(v.borrow().as_deref(), Some(&["stop".into()][..])));
        assert_eq!(load("challenge_stop")["printer"], "bench");
        assert!(requests().is_empty());
        EXECUTED.with(|v| *v.borrow_mut() = None);
        HUNG.with(|v| *v.borrow_mut() = None);
    }

    #[test]
    fn a_dispatch_press_without_a_review_asks_for_one_and_says_why() {
        use panel::Guest;
        fresh_panel();
        HUNG.with(|v| *v.borrow_mut() = Some("none".into()));
        EXECUTED.with(|v| *v.borrow_mut() = Some(vec![]));
        // The first job's review takes so long that the second is drawn without one.
        SLOW_AT.with(|v| *v.borrow_mut() = Some("/queue/entry%2F1/confirmations".into()));
        let items = refresh();
        SLOW_AT.with(|v| *v.borrow_mut() = None);
        assert_eq!(enabled(&items, "dispatch:entry/2"), Some(true));
        assert_eq!(load("drawn_dispatch").as_object().unwrap().len(), 2);
        REQUESTS.with(|v| v.borrow_mut().clear());
        press("dispatch:entry/2");
        assert_eq!(
            requests(),
            ["local:dutchman-print/api/v1/queue/entry%2F2/confirmations"]
        );
        EXECUTED.with(|v| assert_eq!(v.borrow().as_deref(), Some(&[][..])));
        assert!(says(&Print::render(), REVIEW_FIRST));
        press("dispatch:entry/2");
        EXECUTED.with(|v| assert_eq!(v.borrow().as_deref(), Some(&["dispatch".into()][..])));
        EXECUTED.with(|v| *v.borrow_mut() = None);
        HUNG.with(|v| *v.borrow_mut() = None);
    }

    fn executed() -> Vec<String> {
        EXECUTED.with(|v| v.borrow().clone().unwrap_or_default())
    }
    fn dropdown(items: &[panel::Item]) -> (usize, u32) {
        items
            .iter()
            .find_map(|item| match item {
                panel::Item::Choice(c) if c.id == "printer" => Some((c.options.len(), c.selected)),
                _ => None,
            })
            .unwrap()
    }

    #[test]
    fn stop_reaches_a_printer_beyond_the_dropdowns_first_64() {
        use panel::Guest;
        let many: Vec<Value> = (0..70)
            .map(|n| json!({"id": format!("p{n}"), "name": format!("P{n}"), "state": "printing"}))
            .collect();
        for drawn_between in [true, false] {
            fresh_panel();
            HUNG.with(|v| *v.borrow_mut() = Some("none".into()));
            EXECUTED.with(|v| *v.borrow_mut() = Some(vec![]));
            save("printers", &json!(many)).unwrap();
            save("printer", &json!("p0")).unwrap();
            Print::render();
            press(&button_id("select:", "p69"));
            let (options, shown) = dropdown(&Print::render());
            assert_eq!((options, shown), (64, 63));
            // As the hosts do, each press also sends the dropdown as it was drawn.
            pick("stop", shown);
            if drawn_between {
                Print::render();
            }
            pick("stop", shown);
            assert_eq!(load("printer"), "p69");
            assert!(!executed().is_empty(), "{drawn_between}");
            assert!(executed().iter().all(|entry| entry == "stop"));
            assert_eq!(load("challenge_stop")["printer"], "p69");
        }
        EXECUTED.with(|v| *v.borrow_mut() = None);
        HUNG.with(|v| *v.borrow_mut() = None);
    }

    #[test]
    fn a_press_that_also_chooses_another_printer_does_not_act_on_it_yet() {
        use panel::Guest;
        fresh_panel();
        HUNG.with(|v| *v.borrow_mut() = Some("none".into()));
        EXECUTED.with(|v| *v.borrow_mut() = Some(vec![]));
        let mut both = fleet();
        both[1]["state"] = json!("printing");
        save("printers", &both).unwrap();
        Print::render();
        // A review for the other printer is already there.
        review("stop", &json!({"printer": "shelf"})).unwrap();
        pick("stop", 1);
        assert_eq!(load("printer"), "shelf");
        assert!(executed().is_empty());
        let (_, shown) = dropdown(&Print::render());
        assert_eq!(shown, 1);
        pick("stop", 1);
        assert_eq!(executed(), ["stop"]);
        EXECUTED.with(|v| *v.borrow_mut() = None);
        HUNG.with(|v| *v.borrow_mut() = None);
    }

    #[test]
    fn slice_check_and_queue_do_not_use_a_printer_that_was_never_drawn() {
        use panel::Guest;
        for id in ["queue-this", "slice", "check"] {
            fresh_panel();
            HUNG.with(|v| *v.borrow_mut() = Some("none".into()));
            Print::render();
            assert_eq!(load("drawn"), "bench");
            // Chosen, but the drawing that would show it never reached the screen.
            press("select:shelf");
            press(id);
            assert_eq!(load("error"), SELECTION_CHANGED, "{id}");
            assert_eq!(load("printer"), "bench", "{id}");
            // The next press acts on the printer the person sees. This mock takes no upload and no check.
            if id == "queue-this" {
                press(id);
                assert_ne!(load("error"), SELECTION_CHANGED, "{id}");
            }
            HUNG.with(|v| *v.borrow_mut() = None);
        }
    }

    #[test]
    fn no_printer_is_shown_as_chosen_when_none_is() {
        use panel::Guest;
        fresh_panel();
        HUNG.with(|v| *v.borrow_mut() = Some("none".into()));
        save("printer", &Value::Null).unwrap();
        assert_eq!(dropdown(&Print::render()), (3, 0));
        pick("farm-prev", 0);
        assert!(load("printer").is_null());
        pick("farm-prev", 2);
        assert_eq!(load("printer"), "shelf");
        HUNG.with(|v| *v.borrow_mut() = None);
    }

    #[test]
    fn the_second_press_stops_even_if_the_review_was_for_another_printer() {
        use panel::Guest;
        fresh_panel();
        HUNG.with(|v| *v.borrow_mut() = Some("none".into()));
        EXECUTED.with(|v| *v.borrow_mut() = Some(vec![]));
        let mut both = fleet();
        both[1]["state"] = json!("printing");
        save("printers", &both).unwrap();
        Print::render();
        // The other printer's drawing asked for its Stop review, then never reached the screen.
        press("select:shelf");
        review("stop", &action_params("stop")).unwrap();
        HUNG.with(|v| *v.borrow_mut() = Some("panic:/api/v1/queue?details=true".into()));
        assert!(std::panic::catch_unwind(Print::render).is_err());
        assert_eq!(load("challenge_stop")["printer"], "shelf");
        press("stop");
        assert!(executed().is_empty());
        assert!(std::panic::catch_unwind(Print::render).is_err());
        press("stop");
        assert_eq!(executed(), ["stop"]);
        assert_eq!(load("challenge_stop")["printer"], "bench");
        EXECUTED.with(|v| *v.borrow_mut() = None);
        HUNG.with(|v| *v.borrow_mut() = None);
    }

    #[test]
    fn long_texts_from_the_service_are_shortened_to_what_the_host_takes() {
        use panel::Guest;
        fresh_panel();
        HUNG.with(|v| *v.borrow_mut() = Some("none".into()));
        // Two and three bytes a character: the cut must not split one.
        let long = "ü".repeat(5000) + &"€".repeat(5000);
        let mut named = fleet();
        named[1]["name"] = json!(long);
        named[0]["detail"] = json!(long);
        save("printers", &named).unwrap();
        save("print_profile", &json!(long)).unwrap();
        save(
            "challenge_stop",
            &json!({"id": "a", "printer": "bench", "summary": long, "expires_at": now() + 600}),
        )
        .unwrap();
        let items = Print::render();
        let mut shortened = 0;
        for item in &items {
            let texts: Vec<&String> = match item {
                panel::Item::Heading(t) => vec![t],
                panel::Item::Text(t) => vec![&t.text],
                panel::Item::Button(b) => vec![&b.label],
                panel::Item::Choice(c) => c.options.iter().collect(),
                panel::Item::TextInput(t) => {
                    assert!(t.value.chars().count() <= t.max_chars as usize);
                    vec![&t.value]
                }
                _ => vec![],
            };
            for text in texts {
                assert!(text.len() <= 4096);
                shortened += usize::from(text.ends_with('…'));
            }
        }
        assert!(shortened >= 2, "{shortened}");
        // The shortened field comes back with every press and changes nothing.
        Print::handle(panel::Event::Action(panel::Action {
            id: "farm-prev".into(),
            inputs: vec![(
                "print_profile".into(),
                panel::Value::Text(profile_shown("print_profile")),
            )],
            camera: None,
        }))
        .unwrap();
        assert_eq!(load("print_profile"), json!(long));
        HUNG.with(|v| *v.borrow_mut() = None);
    }

    #[test]
    fn stop_and_cancel_go_out_when_nothing_can_be_saved() {
        use panel::Guest;
        for (entry, profile) in [
            ("stop", ""),
            ("stop", "changed"),
            ("cancel", ""),
            ("cancel", "changed"),
            ("pause", ""),
        ] {
            fresh_panel();
            HUNG.with(|v| *v.borrow_mut() = Some("none".into()));
            EXECUTED.with(|v| *v.borrow_mut() = Some(vec![]));
            let (_, shown) = dropdown(&Print::render());
            let params = action_params(entry);
            let challenge = review(entry, &params).unwrap();
            keep_check_note("bench", "Check the printer.").unwrap();
            DISK_FULL.with(|v| *v.borrow_mut() = true);
            // As the hosts do, with every field of the panel.
            let mut inputs = vec![("printer".to_string(), panel::Value::Selected(shown))];
            for key in ["printer_profile", "print_profile", "filament_profile"] {
                inputs.push((key.into(), panel::Value::Text(profile.into())));
            }
            let handled = Print::handle(panel::Event::Action(panel::Action {
                id: entry.into(),
                inputs,
                camera: None,
            }));
            HUNG.with(|v| *v.borrow_mut() = None);
            REQUESTS.with(|v| v.borrow_mut().clear());
            REPLIES.with(|v| v.borrow_mut().push_back(reply(200, b"{}")));
            let mut asked = params.clone();
            asked["confirmation"] = challenge["id"].clone();
            asked["summary"] = challenge["summary"].clone();
            let sent = machine("/unused", entry, &asked);
            DISK_FULL.with(|v| *v.borrow_mut() = false);
            let goes_out = entry != "pause";
            assert_eq!(handled.is_ok(), goes_out, "{entry}");
            assert_eq!(executed().len(), usize::from(goes_out), "{entry}");
            assert_eq!(sent.is_ok(), goes_out, "{entry}");
            assert_eq!(requests().len(), usize::from(goes_out), "{entry}");
            REPLIES.with(|v| v.borrow_mut().clear());
            EXECUTED.with(|v| *v.borrow_mut() = None);
        }
    }
}
