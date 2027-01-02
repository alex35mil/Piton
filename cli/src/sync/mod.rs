//! What happens when an item and its issue on a tracker differ: the rules, with no provider, no database, and nothing sent
//! or read. `state/trackers/copies.rs` keeps what they need and applies what they decide.
//!
//! Each side is compared with its own half of the pair both last agreed on ([`Pair`]): Piton's value, and what the tracker
//! returned for it. So a tracker that rewrites Markdown changed nothing.
//!
//! | Kind of rule | Fields | Only Piton's changed | Only the tracker's | Both, to the same | Both, differently |
//! | --- | --- | --- | --- | --- | --- |
//! | [`rules::ask`] | title | send | take | agreed | ask |
//! | [`rules::lines`] | text, a comment | send | take | agreed | merge; the same lines: ask |
//! | [`rules::newer`] | Status, Priority, parent, a label of a group that allows one | send | take | agreed | the newer one; a time is missing, or both are the same: ask |
//! | [`rules::members`] | each other label, each blocker | send | take | agreed | can't happen |
//!
//! Before the table: a field with an open question waits for the user, one that was never agreed on is asked about when the
//! sides differ, and a reading that still shows what was there before Piton's last write is late, not a change.
//!
//! - [`rules`]: the table.
//! - [`merge`]: two changes of one text.
//! - [`status`]: the Status Piton has for an item, and what one set on the tracker does.
//! - [`copy`]: a reading of an issue, and the decision for all its fields.
//! - [`outgoing`]: what's saved before it's sent, what its answer or a later reading makes of it, and the seal that keeps it
//!   from being sent unchecked.
//!
//! Title, text, Status, and Priority are kept so far. Labels, parents, blockers, and comments use the same rules with the
//! Tasks that sync them.

mod copy;
mod merge;
mod outgoing;
mod rules;
mod status;

#[cfg(test)]
pub(crate) use self::merge::tests::Random;
pub use self::{
    copy::{
        Agreed, Change, ChangedBy, Decision, Edited, Field, Ours, Question, Reading, StatusRead, StatusWatch, Take,
        TrackerText, Value, Versions, decide,
    },
    merge::merge,
    outgoing::{
        Answer, AnsweredText, Arrival, Created, Creation, Found, Resolved, SavedFor, ToCreate, ToWrite, Unchecked,
        Write,
    },
    status::{Status, Taken, taken, worked_out},
};
