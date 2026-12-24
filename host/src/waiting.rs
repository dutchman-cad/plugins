// SPDX-License-Identifier: MIT OR Apache-2.0
//! Panel input typed while a call is under way. A Stop or Cancel press does not wait for a
//! slow refresh or drawing: the panel loop takes the press next, and drops the call or lets
//! it go on in the background.
use std::{
    collections::VecDeque,
    future::Future,
    io::{self, IsTerminal, Write},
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
}

pub struct Input {
    lines: terminal::Lines,
    held: VecDeque<String>,
    urgent: Option<Urgent>,
    ended: bool,
    grace: Duration,
    person: bool,
}

impl Input {
    pub fn new() -> io::Result<Self> {
        Ok(Self {
            lines: terminal::Lines::new()?,
            held: VecDeque::new(),
            urgent: None,
            ended: false,
            grace: GRACE,
            person: io::stdin().is_terminal(),
        })
    }

    /// Input that a test types.
    #[cfg(test)]
    pub fn typed(lines: terminal::Lines, grace: Duration, person: bool) -> Self {
        Self {
            lines,
            held: VecDeque::new(),
            urgent: None,
            ended: false,
            grace,
            person,
        }
    }

    /// Not a script: whoever types reads the answers.
    pub fn typed_by_a_person(&self) -> bool {
        self.person
    }

    pub fn ended(&self) -> bool {
        self.ended && self.held.is_empty()
    }

    pub fn grace(&self) -> Duration {
        self.grace
    }

    pub async fn pause(&self) {
        tokio::time::sleep(POLL).await;
    }

    pub fn next(&mut self, timeout: Duration) -> io::Result<Option<String>> {
        let line = match self.held.pop_front() {
            Some(line) => Some(line),
            None => self.lines.next(timeout)?,
        };
        // Nothing follows the end of input. A blank line is only a line.
        self.ended |= line.as_ref().is_some_and(String::is_empty);
        Ok(line)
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

    /// Runs `call`. Returns None if a Stop or Cancel press waits for it. The caller then drops
    /// the call or lets it go on. `stops` names those actions.
    pub async fn unless_urgent<T>(
        &mut self,
        drawn: &[Item],
        stops: &[String],
        call: &mut (impl Future<Output = T> + Unpin),
    ) -> Option<T> {
        if stops.is_empty() {
            return Some(call.await);
        }
        tokio::select! {
            biased;
            result = call => Some(result),
            () = self.watch(drawn, stops) => None,
        }
    }

    /// Returns once a Stop or Cancel press waits.
    async fn watch(&mut self, drawn: &[Item], stops: &[String]) {
        tokio::time::sleep(self.grace).await;
        while !self.look(drawn, stops) {
            self.pause().await;
        }
    }

    /// Reads what has been typed, up to a Stop or Cancel press. Says whether one waits.
    pub fn look(&mut self, drawn: &[Item], stops: &[String]) -> bool {
        while self.urgent.is_none() && !self.ended && self.held.len() < HELD {
            match self.lines.next(Duration::ZERO) {
                Ok(Some(line)) => {
                    // Nothing follows the end of input. A blank line is only a line.
                    self.ended = line.is_empty();
                    match urgent_id(drawn, &line, stops) {
                        Some(id) => self.urgent = Some(Urgent { line, id }),
                        None => self.held.push_back(line),
                    }
                }
                // One unreadable line must not leave a later Stop unread.
                Ok(None) | Err(_) => break,
            }
        }
        self.urgent.is_some()
    }

    /// Asks for a physical confirmation. If a line was already asked for, the answer
    /// arrives there, so it is taken from there: two readers would race for it.
    /// `stop` says that the question itself is for a Stop or Cancel.
    pub fn confirm(&mut self, action: &str, stop: bool) -> io::Result<String> {
        if let Some(line) = self.lines.arrived()? {
            // Typed before the question, so not an answer to it.
            self.keep(line);
        }
        // Nobody who has asked for a Stop is asked to start something first.
        if let Some(urgent) = self.urgent.as_ref().filter(|_| !stop) {
            return Ok(urgent.id.clone());
        }
        let answer = if self.lines.pending() {
            let mut output = terminal::output()?;
            write!(output, "Press {action}? Type y to confirm: ")?;
            output.flush()?;
            self.lines.wait()?
        } else {
            terminal::confirm(action)?
        };
        // Stop or Cancel typed at a question, often a second press, is not lost as a "no":
        // it is pressed next and asks its own question.
        self.press(&answer);
        Ok(answer)
    }

    pub fn urgent_waits(&self) -> bool {
        self.urgent.is_some()
    }

    /// Holds a line read outside the panel loop. A Stop or Cancel press goes first.
    fn keep(&mut self, line: String) {
        if !self.press(&line) {
            self.held.push_back(line);
        }
    }

    /// Makes a line that names Stop or Cancel the waiting press, if none waits yet.
    fn press(&mut self, line: &str) -> bool {
        if self.urgent.is_some() {
            return false;
        }
        let stops = ["stop".to_string(), "cancel".to_string()];
        let Some(id) = urgent_id(&[], line, &stops) else {
            return false;
        };
        self.urgent = Some(Urgent {
            line: line.to_string(),
            id,
        });
        true
    }
}

/// The id of the Stop or Cancel press a line makes, if it makes one.
pub fn urgent_id(drawn: &[Item], line: &str, stops: &[String]) -> Option<String> {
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

    #[test]
    fn a_stop_read_outside_the_panel_loop_is_pressed_next() {
        let mut input = Input::new().unwrap();
        assert!(!input.press("y\n"));
        input.keep("print\n".into());
        input.keep("stop\n".into());
        input.keep("hide\n".into());
        let (urgent, dropped) = input.take_urgent().unwrap();
        assert_eq!(urgent.id, "stop");
        assert_eq!(dropped, ["print"]);
        assert!(input.take_urgent().is_none());
    }

    /// Typed just before the question to a Start appears, a Stop is not kept waiting by it.
    #[test]
    fn a_stop_typed_before_a_question_answers_no_and_goes_first() {
        let lines = terminal::Lines::typed(vec![(Duration::from_millis(100), "stop\n".into())]);
        let mut input = Input::typed(lines, Duration::ZERO, true);
        assert_eq!(input.next(Duration::from_millis(10)).unwrap(), None);
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(input.confirm("Start printing", false).unwrap(), "stop");
        // A second Start question is not asked either.
        assert_eq!(input.confirm("Start printing", false).unwrap(), "stop");
        assert_eq!(input.take_urgent().unwrap().0.id, "stop");
    }
}
