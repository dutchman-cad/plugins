// SPDX-License-Identifier: MIT OR Apache-2.0
//! Copies of a queued job, and what a queue row says.
use serde_json::Value;

const MAX_COPIES: u64 = 100;
const COPIES_RANGE: &str = "Copies must be a whole number from 1 to 100. Nothing was added.";

/// The copies asked for: a number or typed text. Nothing typed means one.
pub(crate) fn copies(value: &Value) -> Result<u64, &'static str> {
    let count = match value {
        Value::Null => Some(1),
        Value::Number(n) => n.as_u64(),
        Value::String(s) if s.trim().is_empty() => Some(1),
        Value::String(s) if s.trim().bytes().all(|b| b.is_ascii_digit()) => s.trim().parse().ok(),
        _ => None,
    };
    count
        .filter(|n| (1..=MAX_COPIES).contains(n))
        .ok_or(COPIES_RANGE)
}

/// A service that knows `copies` answers with one entry for each. Anything else is reported.
pub(crate) fn check_added(count: u64, reply: &Value) -> Result<(), String> {
    if count <= 1 {
        return Ok(());
    }
    match reply.as_array().map(Vec::len) {
        Some(added) if u64::try_from(added) == Ok(count) => Ok(()),
        Some(added) => Err(format!(
            "You asked for {count} copies, but the print service reported {added}. Read the queue before you add more."
        )),
        None if reply["id"].is_string() => Err(format!(
            "Only one entry was added, not {count}: this version of Dutchman Print does not support copies yet. Update Dutchman Print before you add more."
        )),
        None => Err("The print service did not say how many copies it added. Read the queue before you add more.".into()),
    }
}

/// Characters that draw nothing but can reorder or break a line.
pub(crate) fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// Text from the service as part of one line.
pub(crate) fn plain(text: &str, longest: usize) -> String {
    text.chars().filter(|c| !hidden(*c)).take(longest).collect()
}

/// Which copy an entry is, when it is one of several.
pub(crate) fn copy_of(entry: &Value) -> Option<(u64, u64)> {
    let number = entry["copy"]["number"].as_u64()?;
    let of = entry["copy"]["of"].as_u64()?;
    (number >= 1 && number <= of).then_some((number, of))
}

/// The part name. The service's name for a copy ends with its numbers, shown separately.
pub(crate) fn part_name<'a>(name: &'a str, copy: Option<(u64, u64)>) -> &'a str {
    copy.and_then(|(number, of)| name.strip_suffix(&format!(", {number} of {of}")))
        .unwrap_or(name)
}
