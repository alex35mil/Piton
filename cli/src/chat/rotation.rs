//! When a chat starts a new pi session: the rotation decision, made by the daemon at three moments and never during a
//! run. A rotating chat rotates when its settled session's context passes a token budget in tokens (with the model's
//! window as its budget, pi compacts instead), when a prompt comes after
//! the idle gap, or when the user clears it; a parent chat keeps one session. A session with no message yet never
//! rotates: pi hasn't written its file, and there's nothing to carry over.

use super::{ChainLink, ChatError, Rotation, Settings};

/// When the daemon asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Moment {
    /// pi's run settled with nothing queued; the context's size then, when pi reported one.
    Settled { context_tokens: Option<u64> },
    /// A prompt is about to go to an idle (or stopped) session, at `now` (Unix milliseconds).
    BeforePrompt { now: u64 },
    /// The user's Clear Context.
    Clear,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// A new pi file, for this reason: the new link records it.
    Rotate(Rotation),
    Keep,
}

/// Whether a chat with `settings` whose current link is `current` rotates at `moment`. Clearing a parent chat is
/// refused; every other moment of a parent chat keeps its session.
pub fn decide(settings: &Settings, current: Option<&ChainLink>, moment: Moment) -> Result<Decision, ChatError> {
    let settings = match settings {
        Settings::Rotating(settings) => settings,
        // A thread is no chat's session: nothing rotates it.
        Settings::Parent(_) | Settings::Thread(_) => {
            return match moment {
                Moment::Clear => Err(ChatError::NoRotation),
                Moment::Settled { .. } | Moment::BeforePrompt { .. } => Ok(Decision::Keep),
            };
        }
    };
    let Some(last_message_at) = current.and_then(|link| link.last_message_at) else {
        return Ok(Decision::Keep);
    };
    let rotate = match moment {
        Moment::Settled { context_tokens } => match settings.context_budget {
            super::Budget::Tokens { tokens: budget } => context_tokens.is_some_and(|tokens| tokens > budget),
            // pi compacts near the window itself: the chat never starts a new session for its size.
            super::Budget::Window => false,
        },
        Moment::BeforePrompt { now } => u128::from(now.saturating_sub(last_message_at)) > settings.idle_gap.as_millis(),
        Moment::Clear => true,
    };
    Ok(match rotate {
        true => Decision::Rotate(Rotation::of(&moment)),
        false => Decision::Keep,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::{ChatSubject, MemorySettings};

    fn rotating() -> Settings {
        ChatSubject::App.settings(&toml::from_str("[assistant]\nidle_gap = '10s'\ncontext_budget = 100").unwrap())
    }

    fn link(last_message_at: Option<u64>) -> ChainLink {
        ChainLink {
            place: 0,
            file: "/f".into(),
            started_at: 0,
            reason: None,
            last_message_at,
            ended_at: None,
            indexed: false,
        }
    }

    #[test]
    fn a_rotating_chat_rotates_past_its_budget_its_gap_or_on_clear() {
        let s = rotating();
        let talked = link(Some(1_000));
        let at = |moment| decide(&s, Some(&talked), moment).unwrap();
        assert_eq!(
            at(Moment::Settled {
                context_tokens: Some(101)
            }),
            Decision::Rotate(Rotation::TokenBudget)
        );
        assert_eq!(
            at(Moment::Settled {
                context_tokens: Some(100)
            }),
            Decision::Keep
        );
        assert_eq!(at(Moment::Settled { context_tokens: None }), Decision::Keep);
        assert_eq!(
            at(Moment::BeforePrompt { now: 11_001 }),
            Decision::Rotate(Rotation::IdleGap)
        );
        assert_eq!(at(Moment::BeforePrompt { now: 11_000 }), Decision::Keep);
        assert_eq!(at(Moment::Clear), Decision::Rotate(Rotation::Clear));
    }

    /// A chat whose budget is the model's window never rotates for its size; the gap and Clear still rotate it.
    #[test]
    fn a_window_budget_rotates_only_on_the_gap_or_clear() {
        let s = ChatSubject::App.settings(&toml::from_str("[assistant]\nidle_gap = '10s'").unwrap());
        let talked = link(Some(1_000));
        let at = |moment| decide(&s, Some(&talked), moment).unwrap();
        assert_eq!(
            at(Moment::Settled {
                context_tokens: Some(900_000)
            }),
            Decision::Keep
        );
        assert_eq!(
            at(Moment::BeforePrompt { now: 11_001 }),
            Decision::Rotate(Rotation::IdleGap)
        );
        assert_eq!(at(Moment::Clear), Decision::Rotate(Rotation::Clear));
    }

    /// Rotated at the budget, then a prompt after the gap: the new session has no message, so it isn't rotated again.
    #[test]
    fn a_session_without_a_message_never_rotates() {
        let s = rotating();
        for moment in [
            Moment::Settled {
                context_tokens: Some(1_000),
            },
            Moment::BeforePrompt { now: u64::MAX },
            Moment::Clear,
        ] {
            assert_eq!(decide(&s, Some(&link(None)), moment).unwrap(), Decision::Keep);
            assert_eq!(decide(&s, None, moment).unwrap(), Decision::Keep);
        }
    }

    #[test]
    fn a_parent_chat_keeps_its_session_and_refuses_clear() {
        let parent = Settings::Parent(crate::chat::ParentSettings {
            timestamps: true,
            memory: MemorySettings {
                budget: 1,
                write_mode: crate::config::tables::chats::WriteMode::Manual,
            },
        });
        let talked = link(Some(0));
        assert_eq!(
            decide(
                &parent,
                Some(&talked),
                Moment::Settled {
                    context_tokens: Some(u64::MAX)
                }
            )
            .unwrap(),
            Decision::Keep
        );
        assert_eq!(
            decide(&parent, Some(&talked), Moment::BeforePrompt { now: u64::MAX }).unwrap(),
            Decision::Keep
        );
        assert_eq!(
            decide(&parent, Some(&talked), Moment::Clear),
            Err(ChatError::NoRotation)
        );
    }
}
