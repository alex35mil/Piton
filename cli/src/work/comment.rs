//! An item's comments: whose words one is, and who may edit it.

use serde::{Deserialize, Serialize};

use super::{
    authorship::{Revision, WrittenWith},
    item::ItemId,
    refusal::ItemRefusal,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CommentId(pub u64);

/// Whose words a comment is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CommentAuthor {
    User,
    Agent(WrittenWith),
    /// Someone on the tracker, by their name there.
    Person {
        name: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Comment {
    pub id: CommentId,
    pub item: ItemId,
    pub author: CommentAuthor,
    pub text: String,
    pub created_at: u64,
    pub edited_at: Option<u64>,
}

impl CommentAuthor {
    /// Whose the comment is once it was changed like that. The user may change their own and an agent's. An agent may
    /// change only an agent's, whosever words it brings, so it never replaces what the user said. A person's changes only
    /// on the tracker, where any can. An agent's comment that has only the user's words afterwards is the user's.
    pub fn after(&self, revision: Revision) -> Result<CommentAuthor, ItemRefusal> {
        match (self, revision) {
            (_, Revision::Tracker) => Ok(self.clone()),
            (
                CommentAuthor::Person { name },
                Revision::UserEdit | Revision::UserRewrite | Revision::Agent(_) | Revision::Relayed,
            ) => Err(ItemRefusal::PersonsComment { name: name.clone() }),
            (CommentAuthor::User, Revision::Agent(_) | Revision::Relayed) => Err(ItemRefusal::UsersComment),
            (CommentAuthor::User, Revision::UserEdit | Revision::UserRewrite) => Ok(CommentAuthor::User),
            (CommentAuthor::Agent(with), Revision::UserEdit) => Ok(CommentAuthor::Agent(with.clone())),
            (CommentAuthor::Agent(_), Revision::Agent(with)) => Ok(CommentAuthor::Agent(with)),
            (CommentAuthor::Agent(_), Revision::UserRewrite | Revision::Relayed) => Ok(CommentAuthor::User),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_author_and_change() {
        let with = |model: &str| WrittenWith {
            harness: "Pi".into(),
            model: model.into(),
        };
        let user = CommentAuthor::User;
        let agent = |model: &str| CommentAuthor::Agent(with(model));
        let by_agent = || Revision::Agent(with("b/two"));
        assert_eq!(user.after(Revision::UserEdit), Ok(CommentAuthor::User));
        assert_eq!(user.after(Revision::UserRewrite), Ok(CommentAuthor::User));
        assert_eq!(user.after(by_agent()), Err(ItemRefusal::UsersComment));
        // Bringing the user's words doesn't make the agent the user.
        assert_eq!(user.after(Revision::Relayed), Err(ItemRefusal::UsersComment));

        assert_eq!(agent("a/one").after(Revision::UserEdit), Ok(agent("a/one")));
        assert_eq!(agent("a/one").after(by_agent()), Ok(agent("b/two")));
        assert_eq!(agent("a/one").after(Revision::UserRewrite), Ok(CommentAuthor::User));
        assert_eq!(agent("a/one").after(Revision::Relayed), Ok(CommentAuthor::User));

        let ann = CommentAuthor::Person { name: "ann".into() };
        for author in [user, agent("a/one"), ann.clone()] {
            assert_eq!(author.after(Revision::Tracker), Ok(author));
        }
        for revision in [Revision::UserEdit, Revision::UserRewrite, Revision::Relayed, by_agent()] {
            assert_eq!(
                ann.after(revision),
                Err(ItemRefusal::PersonsComment { name: "ann".into() })
            );
        }
    }
}
