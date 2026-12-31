//! The user's work as Piton keeps it, with or without a tracker: items from Backlog to done, their comments, and their
//! order. The model and its rules live here; `state/items.rs` keeps it in the state database and is the only writer.
//! Every change goes through `State::change_item` and its siblings, which check it against the project's [`ItemRules`].
//!
//! - [`item`]: an item, its number (`P-12`), kinds, states, and the changes there are.
//! - [`authorship`]: whose words a text is, kept so it can be signed when it's published, however much later.
//! - [`comment`]: an item's comments, and who may edit one.
//! - [`rank`]: an item's place in the user's order.
//! - [`rules`]: what a project's configuration says about its items (Priorities, label groups), and how items nest.
//! - [`refusal`]: why a change was refused.
//!
//! A tracker's own items are `crate::tracker`'s, and what sessions work on today is `crate::relations`'.

mod authorship;
mod comment;
mod item;
mod rank;
mod refusal;
mod rules;

// What only callers name: a new item's writer, and an item's state.
#[cfg(test)]
pub(crate) use self::rules::tests::{
    github as github_rules, linear as linear_rules, plain as plain_rules, spaced as spaced_rules,
};
#[cfg_attr(
    not(test),
    expect(unused_imports, reason = "its callers come with the next Tasks of #1070")
)]
pub use self::{authorship::Writer, item::KeptState};
pub use self::{
    authorship::{AuthoredText, Revision, WrittenWith},
    comment::{Comment, CommentAuthor, CommentId},
    item::{
        Beside, Edit, Item, ItemChange, ItemId, ItemKind, ItemNumber, ItemState, Mover, NewItem, StateChange, TaskKind,
        title,
    },
    rank::Rank,
    refusal::{ItemError, ItemRefusal},
    rules::{ItemRules, Nested, Priority, nests, same_label},
};
