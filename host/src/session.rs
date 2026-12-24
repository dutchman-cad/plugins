// SPDX-License-Identifier: MIT OR Apache-2.0
//! The panel loop of the terminal host. One press is worked on at a time, with one exception:
//! Stop and Cancel never wait. A call that must not be cut off, such as a Start whose answer is
//! still out, goes on in the background while a Stop is reviewed, confirmed and sent.
use std::{
    collections::VecDeque,
    future::Future,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use tokio::task::JoinHandle;

use crate::runtime::panel_types::{Action, Event, Executed, Item, Value};
use crate::waiting::{Input, Urgent, urgent_id};
use crate::{local::Refresh, panel_text, policy};

const CONTROLS: &str = "Controls: number, ID or unique label; input: name=value (choice numbers start at 1). JSON events also accepted. widget/open-panel; hide/show; quit";
/// The longest a drawing may hold back work that is not a machine action.
const DRAWING_FIRST: Duration = Duration::from_secs(2);

pub(crate) type Call<T> = Pin<Box<dyn Future<Output = Result<T>> + Send>>;

/// An instance after its handler returned, and what the handler asked for.
pub(crate) struct Handled<I> {
    pub instance: I,
    pub queued: Vec<(String, String)>,
    pub refresh: Option<u32>,
}

pub(crate) struct Drawing {
    pub items: Vec<Item>,
    pub refresh: Option<u32>,
}

/// What the panel loop needs from a plugin. Tests use a fake.
pub(crate) trait Calls {
    type Instance: Send + 'static;
    type Approval;
    /// Gives an event to a fresh instance. The flag is set once the call has done something that
    /// dropping it would cut off.
    fn handle(&self, event: Event) -> (Arc<AtomicBool>, Call<Handled<Self::Instance>>);
    /// Draws in the instance that handled the event. May be dropped at any time.
    fn draw(&self, instance: Self::Instance) -> Call<Drawing>;
    /// Asks the person, if the entry needs that.
    fn ask(&self, entry: &str, params: &str, input: &mut Input) -> Result<Self::Approval>;
    fn run(&self, entry: String, params: String, approval: Self::Approval) -> Call<String>;
    fn physical(&self, entry: &str) -> bool;
    fn widget(&self) -> bool;
    fn show(&self, items: &[Item], view: (bool, bool));
    fn say(&self, text: &str);
    fn warn(&self, text: &str);
}

enum Answer<I> {
    Handled(Handled<I>),
    Ran(String),
}

/// A call that goes on whatever is pressed.
struct Flight<I> {
    what: String,
    /// Whether this is an entry, whose result the plugin is told.
    entry: bool,
    task: JoinHandle<Result<Answer<I>>>,
}

enum Step<T> {
    Done(T),
    /// Dropped for a Stop or Cancel press. It had changed nothing.
    Dropped,
    /// Goes on in the background, because a Stop or Cancel press waits.
    GoesOn,
}

pub(crate) struct Session<'a, C: Calls> {
    calls: &'a C,
    input: Input,
    drawn: Vec<Item>,
    refresh: Refresh,
    view: (bool, bool),
    flights: Vec<Flight<C::Instance>>,
    /// Entries a handler asked for that have not run yet.
    waiting: VecDeque<(String, String)>,
    /// Results the plugin has not been told yet.
    done: Vec<(String, Result<String, String>)>,
    /// A Stop or Cancel press that may have come too early for the call it overtook.
    again: Option<String>,
    /// The Stop or Cancel pressed while another call was under way.
    overtook: Option<String>,
    redraw: bool,
    leaving: bool,
}

impl<'a, C: Calls> Session<'a, C> {
    pub fn new(calls: &'a C, input: Input) -> Self {
        let mut refresh = Refresh::default();
        refresh.visible(true, Instant::now());
        Self {
            calls,
            input,
            drawn: vec![],
            refresh,
            view: (true, calls.widget()),
            flights: vec![],
            waiting: VecDeque::new(),
            done: vec![],
            again: None,
            overtook: None,
            redraw: false,
            leaving: false,
        }
    }

    pub async fn run(mut self) -> Result<()> {
        self.event(Event::Opened).await?;
        self.calls.say(CONTROLS);
        loop {
            self.land().await;
            if let Some((urgent, dropped)) = self.input.take_urgent() {
                self.not_done(&dropped, &urgent.id);
                self.press_stop(urgent).await;
                continue;
            }
            if self.flights.is_empty() {
                self.overtook = None;
                // The plugin hears of one entry before the next runs, but a Stop goes first.
                if !self.done.is_empty() && !self.waiting.iter().any(|(entry, _)| is_stop(entry)) {
                    self.settle().await;
                    continue;
                }
            }
            if self.start_next().await {
                continue;
            }
            if self.flights.is_empty() {
                if std::mem::take(&mut self.redraw) {
                    self.report_event(Event::Refresh).await;
                    continue;
                }
                if let Some(id) = self.again.take() {
                    self.calls.say(&format!(
                        "{id} is pressed again now, because it may have come too early."
                    ));
                    self.report_event(press(id)).await;
                    continue;
                }
                if self.leaving {
                    return Ok(());
                }
                if self.refresh.take(Instant::now()) {
                    self.report_event(Event::Refresh).await;
                    continue;
                }
                let Some(line) = self.input.next(Duration::from_millis(100))? else {
                    continue;
                };
                if line.is_empty() || line.trim() == "quit" {
                    return Ok(());
                }
                self.line(&line).await;
            } else if self.meanwhile().await? {
                return Ok(());
            }
        }
    }

    /// The Stop and Cancel actions a press can make in this view.
    fn stops(&self) -> Vec<String> {
        ["stop", "cancel"]
            .into_iter()
            .filter(|name| self.view.0 && self.calls.physical(name))
            .map(str::to_string)
            .collect()
    }

    fn under_way(&self) -> String {
        let names: Vec<&str> = self.flights.iter().map(|f| f.what.as_str()).collect();
        names.join(" and ")
    }

    fn not_done(&mut self, lines: &[String], stop: &str) {
        let entries = std::mem::take(&mut self.waiting);
        let (stops, others): (VecDeque<_>, VecDeque<_>) =
            entries.into_iter().partition(|(entry, _)| is_stop(entry));
        self.waiting = stops;
        for what in others.iter().map(|(entry, _)| entry).chain(lines) {
            self.calls.say(&format!(
                "Not done: {what}. It was typed before {stop}. Type it again if you still want it."
            ));
        }
    }

    /// One look at the input while a call is under way. True ends the panel.
    async fn meanwhile(&mut self) -> Result<bool> {
        let stops = self.stops();
        if !self.input.typed_by_a_person() {
            // A script's lines keep their order. Only Stop and Cancel are looked for.
            self.input.look(&self.drawn, &stops);
            self.input.pause().await;
            return Ok(false);
        }
        if self.input.ended() {
            self.input.pause().await;
            return Ok(false);
        }
        let Some(line) = self.input.next(Duration::from_millis(50))? else {
            return Ok(false);
        };
        if line.is_empty() || line.trim() == "quit" {
            if self.leaving && !line.is_empty() {
                self.calls.warn(&format!(
                    "Closed without the answer to {}. Check the printer before you do anything else.",
                    self.under_way()
                ));
                if let Some(stop) = &self.again {
                    self.calls.warn(&format!(
                        "{stop} was not sent. If the printer runs, stop it at the printer."
                    ));
                }
                return Ok(true);
            }
            self.leaving = true;
            self.calls.say(&format!(
                "Waiting for the answer to {}, at most 30 seconds. Type quit again to close now.",
                self.under_way()
            ));
        } else if self.changes_view(line.trim()) || line.trim().is_empty() {
        } else if let Some(id) = urgent_id(&self.drawn, &line, &stops) {
            self.press_stop(Urgent { line, id }).await;
        } else {
            self.calls.say(&format!(
                "Not done: {}. {} has no answer yet.{}",
                line.trim(),
                self.under_way(),
                works_meanwhile(&stops)
            ));
        }
        Ok(false)
    }

    fn changes_view(&mut self, line: &str) -> bool {
        match line {
            "hide" => {
                self.view = (false, false);
                self.refresh.visible(false, Instant::now());
            }
            "show" | "open-panel" => {
                self.view.0 = true;
                self.refresh.visible(true, Instant::now());
                self.calls.show(&self.drawn, self.view);
            }
            "widget" => {
                self.view = (false, self.calls.widget());
                self.refresh.visible(self.view.1, Instant::now());
                self.calls.show(&self.drawn, self.view);
            }
            _ => return false,
        }
        true
    }

    async fn line(&mut self, line: &str) {
        if self.changes_view(line.trim()) || !self.view.0 {
            return;
        }
        let event = if line.trim_start().starts_with('{') {
            json_event(&self.drawn, line)
        } else {
            panel_text::action(&self.drawn, line).inspect(|action| {
                if let Some(chosen) = panel_text::chosen(&self.drawn, &action.id) {
                    self.calls.say(&chosen);
                }
            })
        };
        match event {
            Ok(action) => self.report_event(Event::Action(action)).await,
            Err(e) => self.calls.warn(&format!("Panel call failed: {e:#}")),
        }
    }

    async fn press_stop(&mut self, urgent: Urgent) {
        let overtakes = !self.flights.is_empty();
        if overtakes {
            self.overtook = Some(urgent.id.clone());
            self.again = None;
        }
        // The drawing may have changed or be old since this was typed: a number could now name
        // another button. The press goes to the plugin by its id.
        let event = if urgent.line.trim_start().starts_with('{') {
            match json_event(&self.drawn, &urgent.line) {
                Ok(action) => Event::Action(action),
                Err(e) => return self.calls.warn(&format!("Panel call failed: {e:#}")),
            }
        } else {
            press(urgent.id.clone())
        };
        if !overtakes {
            return self.report_event(event).await;
        }
        // The plugin asks the service what a Stop would end before it asks for the Stop. The call
        // under way threw that review away, so this press may only read it again. It is pressed
        // once more before a drawing, which a slow service could hold up.
        self.redraw = true;
        if matches!(&event, Event::Action(action) if !action.inputs.is_empty()) {
            // It may choose another printer, which has to be shown before the second press.
            self.report_event(event).await;
        } else if let Err(e) = self.handled(event).await {
            self.calls.warn(&format!("Panel call failed: {e:#}"));
        }
        if self.stop_waits() {
            return;
        }
        if !self.input.urgent_waits() {
            self.report_event(press(urgent.id.clone())).await;
        }
        // Nothing may have been running yet when the service was asked.
        if !self.stop_waits() {
            self.again = Some(urgent.id);
        }
    }

    fn stop_waits(&self) -> bool {
        self.waiting.iter().any(|(entry, _)| is_stop(entry))
    }

    async fn report_event(&mut self, event: Event) {
        if let Err(e) = self.event(event).await {
            self.calls.warn(&format!("Panel call failed: {e:#}"));
        }
    }

    async fn event(&mut self, event: Event) -> Result<()> {
        if let Some(handled) = self.handled(event).await? {
            self.draw(handled).await?;
        }
        Ok(())
    }

    /// Gives an event to the plugin and takes what it asks for. Returns the instance if there is
    /// nothing but a drawing left to do.
    async fn handled(&mut self, event: Event) -> Result<Option<Handled<C::Instance>>> {
        let pressed = match &event {
            Event::Action(action) => Some(action.id.clone()),
            _ => None,
        };
        let mut handled = match self.handle(event).await {
            Step::Done(result) => result?,
            Step::GoesOn => return Ok(None),
            Step::Dropped => {
                if let Some(id) = pressed {
                    self.calls.say(&format!(
                        "Not finished: {id}. Press it again if you still want it."
                    ));
                }
                self.refresh.retry(Instant::now());
                return Ok(None);
            }
        };
        let queued = std::mem::take(&mut handled.queued);
        if queued.is_empty() {
            return Ok(Some(handled));
        }
        // A machine action goes to its question at once. Other work may wait for one drawing;
        // another follows it, so a problem with this one needs no message.
        if !queued.iter().any(|(entry, _)| self.calls.physical(entry)) {
            let _ = tokio::time::timeout(DRAWING_FIRST, self.draw(handled)).await;
        }
        self.waiting.extend(queued);
        Ok(None)
    }

    async fn handle(&mut self, event: Event) -> Step<Result<Handled<C::Instance>>> {
        let what = match &event {
            Event::Action(action) => action.id.clone(),
            Event::Executed(executed) => format!("the panel's update after {}", executed.entry),
            _ => "the panel's update".into(),
        };
        let (holds, mut call) = self.calls.handle(event);
        let stops = self.stops();
        match self
            .input
            .unless_urgent(&self.drawn, &stops, &mut call)
            .await
        {
            Some(result) => {
                if let Ok(handled) = &result {
                    self.schedule(handled.refresh);
                }
                Step::Done(result)
            }
            // Nothing polls the call here, so the flag cannot change before the call goes on.
            None if holds.load(Ordering::SeqCst) => {
                let task = tokio::spawn(async move { call.await.map(Answer::Handled) });
                self.flights.push(Flight {
                    what,
                    entry: false,
                    task,
                });
                Step::GoesOn
            }
            None => Step::Dropped,
        }
    }

    async fn draw(&mut self, handled: Handled<C::Instance>) -> Result<()> {
        let mut call = self.calls.draw(handled.instance);
        let stops = self.stops();
        let Some(result) = self
            .input
            .unless_urgent(&self.drawn, &stops, &mut call)
            .await
        else {
            self.refresh.retry(Instant::now());
            return Ok(());
        };
        let drawing = result?;
        self.schedule(drawing.refresh);
        self.calls.show(&drawing.items, self.view);
        self.drawn = drawing.items;
        Ok(())
    }

    fn schedule(&mut self, seconds: Option<u32>) {
        if let Some(seconds) = seconds {
            self.refresh.schedule(seconds, Instant::now());
        }
    }

    /// Asks for and starts the next entry. Only Stop and Cancel start while a call is under way.
    async fn start_next(&mut self) -> bool {
        let free = self.flights.is_empty();
        let Some((entry, params)) = self
            .waiting
            .iter()
            .position(|(entry, _)| free || is_stop(entry))
            .and_then(|n| self.waiting.remove(n))
        else {
            return false;
        };
        let approval = match self.calls.ask(&entry, &params, &mut self.input) {
            Ok(approval) => approval,
            Err(e) => {
                let error = format!("{e:#}");
                self.calls.warn(&format!("{entry}: {error}"));
                self.done.push((entry, Err(error)));
                return true;
            }
        };
        let call = self.calls.run(entry.clone(), params, approval);
        self.flights.push(Flight {
            what: entry.clone(),
            entry: true,
            task: tokio::spawn(async move { call.await.map(Answer::Ran) }),
        });
        let until = Instant::now() + self.input.grace();
        while self.flights.last().is_some_and(|f| !f.task.is_finished()) {
            if Instant::now() >= until {
                let stops = self.stops();
                self.calls.say(&format!(
                    "{entry}: no answer yet.{}",
                    works_meanwhile(&stops)
                ));
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        true
    }

    /// Takes the answers that have arrived, and says each at once: a drawing may be slow.
    async fn land(&mut self) {
        while let Some(n) = self.flights.iter().position(|f| f.task.is_finished()) {
            let flight = self.flights.swap_remove(n);
            let what = flight.what;
            let result = flight.task.await.context("The call ended early");
            let result = result.and_then(|answer| answer);
            let overtaken = self.overtook.clone().filter(|_| !is_stop(&what));
            if let Err(e) = &result {
                self.calls.warn(&format!("{what}: {e:#}"));
            }
            if let Some(stop) = overtaken {
                self.calls.say(&format!(
                    "The answer to {what} came after {stop} was pressed. Read the panel again before you rely on it."
                ));
            }
            match result {
                Ok(Answer::Handled(handled)) => {
                    self.redraw = true;
                    self.schedule(handled.refresh);
                    for (entry, params) in handled.queued {
                        if is_stop(&entry) {
                            self.waiting.push_back((entry, params));
                        } else {
                            self.calls.say(&format!(
                                "Not done: {entry}. Press it again if you still want it."
                            ));
                        }
                    }
                }
                Ok(Answer::Ran(text)) => {
                    if is_stop(&what) {
                        self.again = None;
                    }
                    self.done.push((what, Ok(text)));
                }
                Err(e) if flight.entry => {
                    if is_stop(&what) && self.overtook.is_some() {
                        self.again = Some(what.clone());
                    }
                    self.done.push((what, Err(format!("{e:#}"))));
                }
                Err(_) => self.redraw = true,
            }
        }
    }

    /// Tells the plugin what ran, each once, and draws the panel. Stop and Cancel come last, so
    /// that an older answer to a Start is not the last word.
    async fn settle(&mut self) {
        let mut done = std::mem::take(&mut self.done);
        done.sort_by_key(|(entry, _)| is_stop(entry));
        let mut done = VecDeque::from(done);
        let mut last = None;
        while let Some((entry, outcome)) = done.pop_front() {
            let said = match &outcome {
                Ok(_) => format!("{entry} was done"),
                Err(message) => format!("{entry} failed ({message})"),
            };
            let event = Event::Executed(Executed {
                entry: entry.clone(),
                outcome: outcome.clone(),
            });
            match self.handle(event).await {
                Step::Done(Ok(handled)) if handled.queued.is_empty() => {
                    last = Some((said, handled));
                }
                // No recursive request chains are accepted from this notification.
                Step::Done(Ok(_)) => self.calls.warn(
                    "Panel call failed: Executed notifications cannot queue more work in this text host",
                ),
                Step::Done(Err(e)) => self.not_shown(&said, &e),
                Step::GoesOn => {
                    self.done.extend(done);
                    return;
                }
                Step::Dropped => {
                    // A Stop or Cancel press goes first. The plugin is told after it.
                    self.done.push((entry, outcome));
                    self.done.extend(done);
                    return;
                }
            }
        }
        self.redraw = false;
        match last {
            Some((said, handled)) => {
                if let Err(e) = self.draw(handled).await {
                    self.not_shown(&said, &e);
                    self.refresh.retry(Instant::now());
                }
            }
            None => self.refresh.retry(Instant::now()),
        }
    }

    fn not_shown(&self, said: &str, e: &anyhow::Error) {
        self.calls.warn(&format!(
            "Panel call failed: {said}, but the panel could not show it: {e:#}"
        ));
    }
}

pub(crate) fn is_stop(entry: &str) -> bool {
    matches!(entry, "stop" | "cancel")
}

fn works_meanwhile(stops: &[String]) -> String {
    match stops {
        [] => " Wait for it.".into(),
        stops => format!(" Only {} works meanwhile.", stops.join(" or ")),
    }
}

fn press(id: String) -> Event {
    Event::Action(Action {
        id,
        inputs: vec![],
        camera: None,
    })
}

fn json_event(drawn: &[Item], line: &str) -> Result<Action> {
    let v = policy::json(line)?;
    let id = v
        .get("id")
        .and_then(serde_json::Value::as_str)
        .context("Event requires id")?
        .to_string();
    ensure!(id.len() <= 64, "Event id exceeds 64 bytes");
    let mut inputs = vec![];
    if let Some(obj) = v.get("inputs").and_then(serde_json::Value::as_object) {
        ensure!(obj.len() <= 2000, "Too many event inputs");
        for (key, value) in obj {
            let choice = drawn
                .iter()
                .any(|item| matches!(item, Item::Choice(c) if c.id == *key));
            let value = if choice {
                Value::Selected(u32::try_from(
                    value.as_u64().context("Choice needs an index")?,
                )?)
            } else if let Some(n) = value.as_f64() {
                Value::Number(n)
            } else if let Some(b) = value.as_bool() {
                Value::Checked(b)
            } else if let Some(s) = value.as_str() {
                Value::Text(s.into())
            } else {
                anyhow::bail!("Unsupported input value")
            };
            inputs.push((key.clone(), value));
        }
    }
    Ok(Action {
        id,
        inputs,
        camera: None,
    })
}

#[cfg(test)]
#[path = "session_tests.rs"]
mod tests;
