// SPDX-License-Identifier: MIT OR Apache-2.0
//! Panel input typed while a call is under way. A Stop or Cancel press does not wait for a
//! slow refresh or drawing: the call is dropped and the press goes next. A call that has
//! sent a request that changes something is never dropped, and neither is an action.
use std::{
    collections::VecDeque,
    future::Future,
    io::{self, Write},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use crate::runtime::panel_types::Item;
use crate::{panel_text, policy, terminal};

/// Calls shorter than this are never looked past, so quick ones run in the order typed.
const GRACE: Duration = Duration::from_secs(2);
const POLL: Duration = Duration::from_millis(50);
/// Most lines read ahead of the call that is under way.
const HELD: usize = 64;

/// A Stop or Cancel press read while a call was under way.
pub struct Urgent {
    pub line: String,
    pub id: String,
    /// The call was dropped, so the drawing on screen is the one the press was typed at.
    pub cut: bool,
}

pub struct Input {
    lines: terminal::Lines,
    held: VecDeque<String>,
    urgent: Option<Urgent>,
    ended: bool,
}

impl Input {
    pub fn new() -> io::Result<Self> {
        Ok(Self {
            lines: terminal::Lines::new()?,
            held: VecDeque::new(),
            urgent: None,
            ended: false,
        })
    }

    pub fn next(&mut self, timeout: Duration) -> io::Result<Option<String>> {
        match self.held.pop_front() {
            Some(line) => Ok(Some(line)),
            None => self.lines.next(timeout),
        }
    }

    /// The waiting Stop or Cancel press, and the presses typed before it. Those are not
    /// run: one could start a print after the Stop. Lines that only change the view stay.
    pub fn take_urgent(&mut self) -> Option<(Urgent, Vec<String>)> {
        let urgent = self.urgent.take()?;
        let (kept, dropped): (VecDeque<_>, VecDeque<_>) = std::mem::take(&mut self.held)
            .into_iter()
            .partition(|line| {
                matches!(
                    line.trim(),
                    "" | "quit" | "hide" | "show" | "open-panel" | "widget"
                )
            });
        self.held = kept;
        Some((
            urgent,
            dropped.iter().map(|l| l.trim().to_string()).collect(),
        ))
    }

    /// Runs `call`. Returns None if it was dropped for a Stop or Cancel press, which
    /// happens only while `holds` is false. `stops` names those actions.
    pub async fn unless_urgent<T>(
        &mut self,
        drawn: &[Item],
        stops: &[String],
        holds: &AtomicBool,
        call: impl Future<Output = T>,
    ) -> Option<T> {
        if stops.is_empty() {
            return Some(call.await);
        }
        tokio::pin!(call);
        tokio::select! {
            biased;
            result = &mut call => Some(result),
            () = self.watch(drawn, stops, holds) => {
                if let Some(urgent) = &mut self.urgent {
                    urgent.cut = true;
                }
                None
            }
        }
    }

    /// Returns once a Stop or Cancel press waits and the call may be dropped.
    async fn watch(&mut self, drawn: &[Item], stops: &[String], holds: &AtomicBool) {
        tokio::time::sleep(GRACE).await;
        loop {
            while self.urgent.is_none() && !self.ended && self.held.len() < HELD {
                match self.lines.next(Duration::ZERO) {
                    Ok(Some(line)) => {
                        // A blank line or the end of input closes the panel.
                        self.ended = line.trim().is_empty();
                        match urgent_id(drawn, &line, stops) {
                            Some(id) => {
                                self.urgent = Some(Urgent {
                                    line,
                                    id,
                                    cut: false,
                                });
                            }
                            None => self.held.push_back(line),
                        }
                    }
                    Ok(None) => break,
                    // Stop reading ahead.
                    Err(_) => self.ended = true,
                }
            }
            if self.urgent.is_some() && !holds.load(Ordering::SeqCst) {
                return;
            }
            tokio::time::sleep(POLL).await;
        }
    }

    /// Asks for a physical confirmation. If a line was already asked for, the answer
    /// arrives there, so it is taken from there: two readers would race for it.
    pub fn confirm(&mut self, action: &str) -> io::Result<String> {
        if let Some(line) = self.lines.arrived()? {
            // Typed before the question, so not an answer to it.
            self.held.push_back(line);
        }
        if !self.lines.pending() {
            return terminal::confirm(action);
        }
        let mut output = terminal::output()?;
        write!(output, "Press {action}? Type y to confirm: ")?;
        output.flush()?;
        self.lines.wait()
    }
}

/// The id of the Stop or Cancel press a line makes, if it makes one.
fn urgent_id(drawn: &[Item], line: &str, stops: &[String]) -> Option<String> {
    let line = line.trim();
    let id = if line.starts_with('{') {
        policy::json(line).ok()?.get("id")?.as_str()?.to_string()
    } else if let Some(named) = stops.iter().find(|s| s.eq_ignore_ascii_case(line)) {
        // Named outright, it counts even if the old drawing shows it disabled.
        named.clone()
    } else {
        panel_text::action(drawn, line).ok()?.id
    };
    stops.contains(&id).then_some(id)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn only_stop_and_cancel_presses_are_urgent() {
        let stops = vec!["stop".to_string(), "cancel".to_string()];
        for (line, expected) in [
            ("stop\n", Some("stop")),
            ("Cancel\n", Some("cancel")),
            ("{\"id\":\"stop\"}\n", Some("stop")),
            ("{\"id\":\"print\"}\n", None),
            ("print\n", None),
            ("7\n", None),
            ("\n", None),
        ] {
            assert_eq!(urgent_id(&[], line, &stops).as_deref(), expected, "{line}");
        }
    }
}
