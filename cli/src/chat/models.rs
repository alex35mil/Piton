//! The models a chat's sessions run with: the configured default, followed as it changes, or a choice of the chat's own.
//! When a chat takes a changed default is `daemon/chats/mod.rs`'s; see "Chats" in docs/design.md.

use serde::{Deserialize, Serialize};

use crate::pi::models::{ModelChoice, ModelSelection, Reviewers, SessionModel};

/// What the user chose for a chat's models. The whole choice follows the default, or none of it does.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ChatModels {
    /// `[sessions.defaults] models` of its project's configuration, whatever it is now.
    #[default]
    Default,
    /// Its own, kept until the user changes it.
    Own { choice: ModelChoice },
}

impl ChatModels {
    /// The models it means while `default` is the configured default.
    pub fn resolve(&self, default: &ModelChoice) -> ModelChoice {
        match self {
            ChatModels::Default => default.clone(),
            ChatModels::Own { choice } => choice.clone(),
        }
    }

    /// What a session runs with (its pi's model and level, its reviewers) as a chat's own: a session that becomes a
    /// chat's keeps its models.
    pub fn of_session(main: Option<&SessionModel>, reviewers: &Reviewers) -> Self {
        ChatModels::Own {
            choice: ModelChoice {
                model: main.map(|main| Box::new(ModelSelection::Exact(main.model.clone()))),
                thinking: main.map(|main| main.thinking),
                reviewers: reviewers.clone(),
                titles: None,
            },
        }
    }
}

/// A chat's models as the apps get them: what's chosen, and what the configured default is now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChatModelsView {
    pub chosen: ChatModels,
    pub default: ModelChoice,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::pi::models::{ModelRef, Reviewer, ThinkingLevel};

    #[test]
    fn the_default_is_followed_and_an_own_choice_isn_t_touched_by_it() {
        let default = ModelChoice::new(Some(ModelRef::new("p", "new")), Some(ThinkingLevel::High));
        let own = ModelChoice::new(Some(ModelRef::new("p", "mine")), None);
        assert_eq!(ChatModels::Default.resolve(&default), default);
        assert_eq!(ChatModels::Own { choice: own.clone() }.resolve(&default), own);
    }

    #[test]
    fn the_wire_names_each_kind() {
        let view = ChatModelsView {
            chosen: ChatModels::Default,
            default: ModelChoice::new(None, Some(ThinkingLevel::Low)),
        };
        assert_eq!(
            serde_json::to_value(&view).unwrap(),
            json!({"chosen": {"kind": "default"}, "default": {"thinking": "low", "reviewers": [{"kind": "follow"}]}})
        );
        let own = ChatModels::Own {
            choice: ModelChoice::new(Some(ModelRef::new("p", "a")), None),
        };
        let wire = json!({"kind": "own", "choice": {"model": {"provider": "p", "id": "a"}, "reviewers": [{"kind": "follow"}]}});
        assert_eq!(serde_json::to_value(&own).unwrap(), wire);
        assert_eq!(serde_json::from_value::<ChatModels>(wire).unwrap(), own);
    }

    /// A Task's session that becomes its parent's chat: the model, level, and reviewer it ran with are the chat's own.
    #[test]
    fn a_session_s_models_become_its_chat_s_own() {
        let main = SessionModel {
            model: ModelRef::new("p", "mine"),
            thinking: ThinkingLevel::High,
        };
        let reviewers = Reviewers::from(Reviewer::Follow {
            thinking: Some(ThinkingLevel::Xhigh),
        });
        assert_eq!(
            ChatModels::of_session(Some(&main), &reviewers),
            ChatModels::Own {
                choice: ModelChoice {
                    reviewers,
                    ..ModelChoice::new(Some(main.model.clone()), Some(ThinkingLevel::High))
                }
            }
        );
    }
}
