//! Whose words a text is. What an agent wrote carries the harness and model it was written with, so it can be signed when
//! it's published, however much later. The user's own words carry nothing, also when an agent passes them on.

use serde::{Deserialize, Serialize};

/// What an agent's text was written with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WrittenWith {
    /// `Pi`.
    pub harness: String,
    /// `<provider>/<model>`.
    pub model: String,
}

/// Whose words a new text is: not who calls, since an agent can pass on the user's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Writer {
    User,
    Agent(WrittenWith),
}

/// Who changes a text that's there, and whose words it has afterwards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Revision {
    /// The user changed something in it: the rest is whose it was.
    UserEdit,
    /// The user wrote all of it anew.
    UserRewrite,
    /// An agent wrote it, or changed it.
    Agent(WrittenWith),
    /// An agent passed on the user's words, unchanged and in full.
    Relayed,
    /// Someone changed it on the tracker. Like the user's edit, it leaves the mark: nobody can tell how much is new.
    Tracker,
}

/// A text, and what it was written with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthoredText {
    pub text: String,
    /// None: the user's own words, or no text.
    pub written_with: Option<WrittenWith>,
}

impl AuthoredText {
    /// A new text.
    pub fn new(text: String, writer: Writer) -> Self {
        let written_with = match writer {
            Writer::User => None,
            Writer::Agent(with) => Some(with),
        };
        Self::kept(text, written_with)
    }

    /// This text, changed to `text`. The user's edit of an agent's leaves the mark, as a published signature stays
    /// through an edit today.
    pub fn revised(&self, text: String, revision: Revision) -> Self {
        let written_with = match revision {
            Revision::UserEdit | Revision::Tracker => self.written_with.clone(),
            Revision::UserRewrite | Revision::Relayed => None,
            Revision::Agent(with) => Some(with),
        };
        Self::kept(text, written_with)
    }

    /// A text without words is nobody's.
    fn kept(text: String, written_with: Option<WrittenWith>) -> Self {
        let written_with = written_with.filter(|_| !text.trim().is_empty());
        Self { text, written_with }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(model: &str) -> WrittenWith {
        WrittenWith {
            harness: "Pi".into(),
            model: model.into(),
        }
    }

    #[test]
    fn the_mark_follows_whose_words_they_are() {
        let agents = AuthoredText::new("A plan.".into(), Writer::Agent(with("a/one")));
        let mark = |revision| agents.revised("A better plan.".into(), revision).written_with;
        assert_eq!(agents.written_with, Some(with("a/one")));
        assert_eq!(mark(Revision::UserEdit), Some(with("a/one")));
        assert_eq!(mark(Revision::Tracker), Some(with("a/one")));
        assert_eq!(mark(Revision::Agent(with("b/two"))), Some(with("b/two")));
        assert_eq!(mark(Revision::UserRewrite), None);
        assert_eq!(mark(Revision::Relayed), None);
        // Emptied, there's nothing of the agent's left, and what comes next is the user's.
        let emptied = agents.revised(" \n".into(), Revision::UserEdit);
        assert_eq!(emptied.written_with, None);
        assert_eq!(emptied.revised("Mine.".into(), Revision::UserEdit).written_with, None);
    }

    #[test]
    fn the_users_words_carry_no_mark() {
        let own = AuthoredText::new("Fix it.".into(), Writer::User);
        assert_eq!(own.written_with, None);
        assert_eq!(own.revised("Fix it all.".into(), Revision::UserEdit).written_with, None);
        let empty = AuthoredText::new(String::new(), Writer::Agent(with("a/one")));
        assert_eq!(empty.written_with, None);
    }
}
