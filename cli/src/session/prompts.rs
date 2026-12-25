//! pi gets one `prompt` at a time.
//!
//! pi marks a run active only after it has prepared the prompt (input hooks, auth check). From pi 1.5, a second
//! `prompt` that arrives during that preparation is answered `"started"` too, and then dropped: it never becomes a
//! message (docs/pi-findings.md, "Queued prompts"). pi answers a prompt only once its run is active or the prompt is
//! queued, so piton writes the next prompt after pi answered the previous one; pi then queues it with its
//! `streamingBehavior`. Every prompt still reaches pi, also when its client left meanwhile, as when it was written
//! at once.

use std::collections::VecDeque;

use serde_json::Value;

/// Prompts piton has for pi, keyed by the id piton sent them with.
#[derive(Debug, Default)]
pub struct PromptQueue {
    /// Written to pi, not answered yet.
    in_flight: Option<InFlight>,
    /// Waiting for `in_flight`'s answer, oldest first.
    held: VecDeque<(String, Value)>,
}

#[derive(Debug)]
struct InFlight {
    id: String,
    /// It starts with `/`: pi answers an extension's command when its handler ends.
    command: bool,
}

impl InFlight {
    fn new(id: String, prompt: &Value) -> Self {
        let command = prompt
            .get("message")
            .and_then(Value::as_str)
            .is_some_and(|text| text.starts_with('/'));
        Self { id, command }
    }
}

impl PromptQueue {
    /// A prompt to send: returns it when pi can have it now, or keeps it until pi answered the one before.
    pub fn submit(&mut self, id: String, prompt: Value) -> Option<Value> {
        match self.in_flight {
            Some(_) => {
                self.held.push_back((id, prompt));
                None
            }
            None => {
                self.in_flight = Some(InFlight::new(id, &prompt));
                Some(prompt)
            }
        }
    }

    /// Whether a prompt is with pi or waiting for it.
    pub fn is_empty(&self) -> bool {
        self.in_flight.is_none() && self.held.is_empty()
    }

    /// Whether pi is running a command the user sent: what pi asks meanwhile is taken as the command's.
    pub fn command_running(&self) -> bool {
        self.in_flight.as_ref().is_some_and(|prompt| prompt.command)
    }

    /// pi answered the command `id`. When it was the prompt in flight, returns the next prompt to write.
    pub fn answered(&mut self, id: &str) -> Option<Value> {
        if self.in_flight.as_ref().is_none_or(|prompt| prompt.id != id) {
            return None;
        }
        match self.held.pop_front() {
            Some((next, prompt)) => {
                self.in_flight = Some(InFlight::new(next, &prompt));
                Some(prompt)
            }
            None => {
                self.in_flight = None;
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn prompt(id: &str) -> Value {
        json!({"type": "prompt", "id": id})
    }

    #[test]
    fn the_first_prompt_goes_out_at_once() {
        let mut q = PromptQueue::default();
        assert_eq!(q.submit("a".into(), prompt("a")), Some(prompt("a")));
    }

    #[test]
    fn later_prompts_wait_for_the_answer_and_go_out_in_order() {
        let mut q = PromptQueue::default();
        q.submit("a".into(), prompt("a"));
        assert_eq!(q.submit("b".into(), prompt("b")), None);
        assert_eq!(q.submit("c".into(), prompt("c")), None);
        assert_eq!(q.answered("a"), Some(prompt("b")));
        assert_eq!(q.answered("b"), Some(prompt("c")));
        assert_eq!(q.answered("c"), None);
        assert_eq!(q.submit("d".into(), prompt("d")), Some(prompt("d")), "idle again");
    }

    #[test]
    fn a_command_runs_until_its_answer() {
        let mut q = PromptQueue::default();
        q.submit("a".into(), json!({"type": "prompt", "id": "a", "message": "hello"}));
        q.submit(
            "b".into(),
            json!({"type": "prompt", "id": "b", "message": "/mcp login x"}),
        );
        assert!(!q.command_running(), "it waits for the prompt before it");
        q.answered("a");
        assert!(q.command_running());
        q.answered("b");
        assert!(!q.command_running());
    }

    #[test]
    fn answers_to_other_commands_release_nothing() {
        let mut q = PromptQueue::default();
        q.submit("a".into(), prompt("a"));
        q.submit("b".into(), prompt("b"));
        assert_eq!(q.answered("get_state"), None);
        assert_eq!(q.answered("b"), None, "b isn't in flight yet");
        assert_eq!(q.answered("a"), Some(prompt("b")));
    }
}
