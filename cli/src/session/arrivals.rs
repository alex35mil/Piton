//! A native client's message on its way into the session's view: from the moment the session task writes it to pi until
//! the view shows it, as the user item it starts or the queue entry it becomes (`docs/design.md`, "Session view").
//!
//! pi answers a `prompt` before the events it causes, and the queue extension's `add` reaches the daemon over agent.sock
//! in no set order with that answer (docs/pi-findings.md). So a client can't tell from the reply alone whether the view
//! shows its message yet. The view tags what a send became with the client's `message_id`, and its state lists the sends
//! still on their way (`arriving`), so a client keeps its message pending until one of them says it landed.
//!
//! A send lands at the first live user message or queue `add` whose text matches it ([`super::queue::matches_sent`]). It
//! leaves without landing when pi refuses it, when pi took it as a command (`handled` while no run may be active), or
//! when the run it was for passed without it.

use super::queue::{Boundary, matches_sent};

/// One send, by the client's id, until it lands.
#[derive(Debug, Clone, PartialEq)]
struct Arrival {
    message: String,
    text: String,
    stage: Stage,
}

/// Where a send is, as pi's answer to its prompt says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// Written to pi, not answered yet.
    Written,
    /// pi started a run with it, or queued it: its user message comes during the run.
    Started,
    /// pi's input handlers took it during a run: the queue extension adds it, or a command ran. `ticks` counts the
    /// boundaries asked for since (`boundary`).
    Handled { ticks: u8 },
}

/// pi's answer to a send's prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    /// `started` or `queued`: a user message comes.
    Started,
    /// `handled`: an input handler took it (the queue extension, during a run), or a command ran.
    Handled,
    /// pi refused it.
    Refused,
}

impl Answer {
    /// The answer pi's `prompt` response data gives. A disposition this daemon doesn't know expects a message, which the
    /// run's end drops if none comes.
    pub fn of(result: &Result<serde_json::Value, String>) -> Answer {
        match result {
            Ok(data) => match data.get("disposition").and_then(serde_json::Value::as_str) {
                Some("handled") => Answer::Handled,
                Some(_) | None => Answer::Started,
            },
            Err(_) => Answer::Refused,
        }
    }
}

/// How many boundaries a `handled` send waits for its `add` during a run. The queue extension asks for a boundary's
/// message only after its earlier adds were taken, so at most one `next` can be on its way from before the send: the
/// second comes after its add, if it had one.
const HANDLED_TICKS: u8 = 2;

/// The sends on their way into a view, oldest first.
#[derive(Debug, Default)]
pub struct Arrivals {
    sends: Vec<Arrival>,
    /// A run may be active: from pi's `started` answer to any prompt, or its `agent_start`, until `agent_settled`. pi
    /// marks a run active before it answers (docs/pi-findings.md, "Queued prompts"), so a second send can be answered
    /// `handled` before the run's `agent_start` arrives.
    run: bool,
}

impl Arrivals {
    /// A client's message `message` with `text` was written to pi.
    pub fn written(&mut self, message: String, text: String) {
        self.sends.push(Arrival {
            message,
            text,
            stage: Stage::Written,
        });
    }

    /// pi answered the send `message`. Returns whether the list changed.
    pub fn answered(&mut self, message: &str, answer: Answer) -> bool {
        if matches!(answer, Answer::Started) {
            self.run = true;
        }
        let Some(at) = self.sends.iter().position(|s| s.message == message) else {
            return false;
        };
        match (answer, self.run) {
            (Answer::Started, _) => self.sends[at].stage = Stage::Started,
            // The queue extension takes input only during a run: idle, a command ran, and nothing comes.
            (Answer::Handled, false) | (Answer::Refused, _) => {
                self.sends.remove(at);
            }
            (Answer::Handled, true) => self.sends[at].stage = Stage::Handled { ticks: 0 },
        }
        true
    }

    /// pi answered another prompt (the queue's, an attached client's) `started`, or a run started.
    pub fn run_started(&mut self) {
        self.run = true;
    }

    /// Whether a run may be active, before its `agent_start` arrives too.
    pub fn run_may_be_active(&self) -> bool {
        self.run
    }

    /// A live user message with `text` (as the user typed it) joined the view: the send it was, if one matches.
    pub fn item_landed(&mut self, text: &str) -> Option<String> {
        self.land(text, |stage| match stage {
            Stage::Written | Stage::Started => true,
            Stage::Handled { .. } => false,
        })
    }

    /// The queue extension added a message with `text`: the send it was, if one matches. Its add can come before pi's
    /// answer.
    pub fn queued_landed(&mut self, text: &str) -> Option<String> {
        self.land(text, |stage| match stage {
            Stage::Written | Stage::Handled { .. } => true,
            Stage::Started => false,
        })
    }

    /// The oldest send that can land so whose text is `text` (or `text` with pi's image hints), else the oldest `/` command
    /// that can: pi expands a command, so any text may be it, but never before a send that matches exactly.
    fn land(&mut self, text: &str, can: impl Fn(Stage) -> bool) -> Option<String> {
        let exact = |s: &Arrival| !s.text.starts_with('/') && matches_sent(&s.text, text);
        let at = self.sends.iter().position(|s| can(s.stage) && exact(s)).or_else(|| {
            self.sends
                .iter()
                .position(|s| can(s.stage) && matches_sent(&s.text, text))
        })?;
        Some(self.sends.remove(at).message)
    }

    /// The queue extension asked for `boundary`'s message: a `handled` send whose add didn't come by then goes. At a turn
    /// or the run's end, that's its second such boundary (one may have been on its way from before it). At the settled
    /// boundary, it's this one: the extension asks for it after every add of the run, and an idle pi's input handlers
    /// don't queue. Returns whether the list changed.
    pub fn boundary(&mut self, boundary: Boundary) -> bool {
        let before = self.sends.len();
        for send in &mut self.sends {
            if let Stage::Handled { ticks } = &mut send.stage {
                *ticks += 1;
            }
        }
        self.sends.retain(|s| match (s.stage, boundary) {
            (Stage::Handled { .. }, Boundary::Settled) => false,
            (Stage::Handled { ticks }, Boundary::TurnEnd | Boundary::AgentEnd) => ticks < HANDLED_TICKS,
            (Stage::Written | Stage::Started, _) => true,
        });
        self.sends.len() != before
    }

    /// The run settled: a send it started without its message showing goes. Returns whether the list changed.
    pub fn settled(&mut self) -> bool {
        self.run = false;
        let before = self.sends.len();
        self.sends.retain(|s| match s.stage {
            Stage::Started => false,
            Stage::Written | Stage::Handled { .. } => true,
        });
        self.sends.len() != before
    }

    /// The conversation was replaced: nothing on its way lands in the next one.
    pub fn clear(&mut self) {
        self.sends.clear();
    }

    /// The sends on their way, oldest first: what the view state lists as `arriving`.
    pub fn ids(&self) -> Vec<String> {
        self.sends.iter().map(|s| s.message.clone()).collect()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn written(arrivals: &mut Arrivals, id: &str, text: &str) {
        arrivals.written(id.into(), text.into());
    }

    #[test]
    fn a_send_that_starts_a_run_lands_as_its_user_message() {
        let mut a = Arrivals::default();
        written(&mut a, "m1", "hi");
        assert_eq!(a.ids(), ["m1"]);
        a.answered("m1", Answer::Started);
        assert_eq!(a.item_landed("other"), None);
        assert_eq!(a.item_landed("hi").as_deref(), Some("m1"));
        assert!(a.ids().is_empty());
    }

    #[test]
    fn a_send_during_a_run_lands_as_its_queue_entry_whichever_comes_first() {
        let mut a = Arrivals::default();
        a.run_started();
        written(&mut a, "m1", "later");
        a.answered("m1", Answer::Handled);
        assert_eq!(a.item_landed("later"), None, "not a user message: it's queued");
        assert_eq!(a.queued_landed("later").as_deref(), Some("m1"));

        written(&mut a, "m2", "sooner");
        assert_eq!(
            a.queued_landed("sooner").as_deref(),
            Some("m2"),
            "the add before pi's answer"
        );
        assert!(!a.answered("m2", Answer::Handled), "already landed");
        assert!(a.ids().is_empty());
    }

    /// pi's `started` answer says a run comes, before its `agent_start`; a command it handled while idle starts none.
    #[test]
    fn a_run_may_be_active_from_pis_answer_until_it_settles() {
        let mut a = Arrivals::default();
        written(&mut a, "c", "/command");
        a.answered("c", Answer::Handled);
        assert!(!a.run_may_be_active());
        written(&mut a, "m", "hi");
        a.answered("m", Answer::Started);
        assert!(a.run_may_be_active());
        a.settled();
        assert!(!a.run_may_be_active());
    }

    /// Two sends in a row while idle: pi answers the second `handled` (its run is active from its answer to the first)
    /// before the run's `agent_start` reaches the daemon.
    #[test]
    fn a_second_send_right_after_the_first_waits_for_its_add() {
        let mut a = Arrivals::default();
        written(&mut a, "a", "first");
        a.answered("a", Answer::Started);
        written(&mut a, "b", "second");
        a.answered("b", Answer::Handled);
        assert_eq!(a.ids(), ["a", "b"]);
        assert_eq!(a.queued_landed("second").as_deref(), Some("b"));
    }

    #[test]
    fn a_command_while_idle_goes_at_once() {
        let mut a = Arrivals::default();
        written(&mut a, "m1", "/context");
        assert!(a.answered("m1", Answer::Handled));
        assert!(a.ids().is_empty());
    }

    #[test]
    fn a_command_during_a_run_goes_at_its_second_boundary() {
        let mut a = Arrivals::default();
        a.run_started();
        written(&mut a, "m1", "/context");
        a.answered("m1", Answer::Handled);
        assert!(
            !a.boundary(Boundary::TurnEnd),
            "one boundary may have been on its way already"
        );
        assert!(a.boundary(Boundary::AgentEnd));
        assert!(a.ids().is_empty());
    }

    #[test]
    fn a_command_at_a_runs_end_goes_at_the_settled_boundary() {
        let mut a = Arrivals::default();
        a.run_started();
        written(&mut a, "m1", "/context");
        a.answered("m1", Answer::Handled);
        a.settled();
        assert_eq!(a.ids(), ["m1"], "its add may still come");
        assert!(a.boundary(Boundary::Settled));
        assert!(a.ids().is_empty());
    }

    /// A command pi took during the run, then a message: the message's add is the message's, not the command's.
    #[test]
    fn a_command_never_takes_a_later_messages_add() {
        let mut a = Arrivals::default();
        a.run_started();
        written(&mut a, "cmd", "/context");
        a.answered("cmd", Answer::Handled);
        written(&mut a, "msg", "fix the tests");
        a.answered("msg", Answer::Handled);
        assert_eq!(a.queued_landed("fix the tests").as_deref(), Some("msg"));
        assert_eq!(a.ids(), ["cmd"]);
    }

    #[test]
    fn a_refused_send_goes() {
        let mut a = Arrivals::default();
        written(&mut a, "m1", "hi");
        assert!(a.answered("m1", Answer::Refused));
        assert!(a.ids().is_empty());
    }

    #[test]
    fn the_run_settling_drops_what_it_started_without_showing() {
        let mut a = Arrivals::default();
        written(&mut a, "m1", "hi");
        a.answered("m1", Answer::Started);
        written(&mut a, "m2", "not answered yet");
        assert!(a.settled());
        assert_eq!(a.ids(), ["m2"]);
        // Idle again: a `handled` answer is a command.
        assert!(a.answered("m2", Answer::Handled));
        assert!(a.ids().is_empty());
    }

    #[test]
    fn a_message_lands_expanded_or_with_image_hints() {
        let mut a = Arrivals::default();
        written(&mut a, "m1", "look");
        a.answered("m1", Answer::Started);
        assert_eq!(a.item_landed("look\n\n[image hint]").as_deref(), Some("m1"));
        written(&mut a, "m2", "/skill:x go");
        a.answered("m2", Answer::Started);
        assert_eq!(a.item_landed("the skill's text").as_deref(), Some("m2"));
    }

    #[test]
    fn answers_read_pi_dispositions() {
        assert_eq!(Answer::of(&Ok(json!({"disposition": "started"}))), Answer::Started);
        assert_eq!(Answer::of(&Ok(json!({"disposition": "queued"}))), Answer::Started);
        assert_eq!(Answer::of(&Ok(json!({"disposition": "handled"}))), Answer::Handled);
        assert_eq!(Answer::of(&Err("no".into())), Answer::Refused);
    }
}
