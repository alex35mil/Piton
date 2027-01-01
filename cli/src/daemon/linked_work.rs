//! Which session a Work widget's row opens: the newest one on the work it names (`relations::LinkedRecord`) that the user can
//! open. A chat's work opens the session its chat runs now. The apps check it against their list again, so a session that
//! goes meanwhile is no link.

use std::collections::BTreeMap;

use super::{Daemon, lock};
use crate::{
    chat::ChatId,
    relations::LinkedRecord,
    session::{Owner, Placement, Record, SessionKey, WorkerPlacement, context::LinkedWork},
};

/// For the sessions some rows name, the one each opens; one that can't be opened isn't here.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct OpenSessions(BTreeMap<SessionKey, SessionKey>);

impl OpenSessions {
    /// `record` as the widget shows it.
    pub fn link(&self, record: &LinkedRecord) -> LinkedWork {
        LinkedWork {
            reference: record.reference.clone(),
            title: record.title.clone(),
            url: record.url.clone(),
            session: record.sessions.iter().find_map(|key| self.0.get(key).copied()),
            stage: record.stage,
        }
    }
}

impl Daemon {
    /// The sessions the rows of session `own`'s widget open: never itself.
    pub(super) fn open_sessions<'a>(
        &self,
        own: SessionKey,
        records: impl IntoIterator<Item = &'a LinkedRecord>,
    ) -> OpenSessions {
        let keys = records.into_iter().flat_map(|record| &record.sessions);
        OpenSessions(
            keys.filter_map(|key| {
                let opens = opens(
                    own,
                    self.records.get(*key)?,
                    |chat| {
                        // The state's lock is let go first: saving a record takes the records', then the state's.
                        let session = lock(&self.state).chat(chat).ok().flatten()?.session?;
                        self.records.get(session)
                    },
                    |shown| self.session_deletion(shown).is_some(),
                )?;
                Some((*key, opens))
            })
            .collect(),
        )
    }
}

/// The session that shows `record`'s work: itself, or its chat's current one (`current`). None for `own`, the session the row
/// is in, one that's archived, or one whose worker is being deleted.
fn opens(
    own: SessionKey,
    record: Record,
    current: impl FnOnce(ChatId) -> Option<Record>,
    deleting: impl FnOnce(&Record) -> bool,
) -> Option<SessionKey> {
    let shown = match record.owner {
        Owner::Standalone => record,
        Owner::Chat { chat } => current(chat)?,
    };
    let archived = match &shown.placement {
        Placement::Worker {
            worker: WorkerPlacement::Archived { .. },
        } => true,
        Placement::Source { .. }
        | Placement::Worker {
            worker: WorkerPlacement::Active { .. } | WorkerPlacement::Pending { .. },
        } => false,
    };
    (shown.key != own && !archived && !deleting(&shown)).then_some(shown.key)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::{relations::ShownStage, session::Lifecycle};

    /// A record on `sessions`.
    pub fn record(sessions: &[SessionKey]) -> LinkedRecord {
        LinkedRecord {
            item: None,
            reference: Some("#1".into()),
            title: "One".into(),
            url: Some("https://one".into()),
            sessions: sessions.to_vec(),
            stage: Some(ShownStage::Implementing),
        }
    }

    fn session(key: SessionKey, owner: Owner, worker: WorkerPlacement) -> Record {
        Record {
            key,
            owner,
            project: "/p/app".into(),
            runtime: crate::launch::SessionRuntime::Sandbox,
            reviewers: Default::default(),
            gates: Default::default(),
            started_by: crate::session::StartedBy::User,
            title: None,
            item: None,
            placement: Placement::Worker { worker },
            created_at: 1,
            updated_at: 1,
            message_at: None,
            model: None,
        }
    }

    fn active() -> WorkerPlacement {
        WorkerPlacement::Active {
            name: "fix".into(),
            lifecycle: Lifecycle::Stopped {
                file: "/s/a.jsonl".into(),
            },
        }
    }

    /// A stopped session opens; the widget's own, an archived one, and one whose worker is being deleted don't. A chat's
    /// opens the session the chat runs now, by the same rules.
    #[test]
    fn a_session_opens_unless_its_archived_going_or_this_one() {
        let archived = || WorkerPlacement::Archived {
            name: "fix".into(),
            file: "/s/a.jsonl".into(),
        };
        let alone = |key, worker| session(key, Owner::Standalone, worker);
        let no_chat = |_| -> Option<Record> { panic!("it's no chat's") };
        assert_eq!(opens(1, alone(5, active()), no_chat, |_| false), Some(5));
        assert_eq!(opens(5, alone(5, active()), no_chat, |_| false), None, "this one");
        assert_eq!(opens(1, alone(5, archived()), no_chat, |_| false), None, "archived");
        assert_eq!(
            opens(1, alone(5, active()), no_chat, |shown| shown.key == 5),
            None,
            "going"
        );

        let earlier = || session(7, Owner::Chat { chat: 3 }, active());
        let runs = |worker| move |chat| (chat == 3).then(|| session(8, Owner::Chat { chat: 3 }, worker));
        assert_eq!(
            opens(1, earlier(), runs(active()), |_| false),
            Some(8),
            "the chat's current one"
        );
        assert_eq!(
            opens(8, earlier(), runs(active()), |_| false),
            None,
            "in the chat itself"
        );
        assert_eq!(opens(1, earlier(), runs(archived()), |_| false), None);
        assert_eq!(opens(1, earlier(), |_| None, |_| false), None, "a chat with no session");
    }

    #[test]
    fn a_row_opens_the_newest_session_that_can_be_opened() {
        // 9 is gone; 7 is a chat's earlier session, whose chat runs 8.
        let open = OpenSessions([(7, 8), (5, 5)].into());
        assert_eq!(open.link(&record(&[9, 7, 5])).session, Some(8));
        assert_eq!(open.link(&record(&[5])).session, Some(5));
        let none = open.link(&record(&[9]));
        assert_eq!((none.session, none.stage), (None, Some(ShownStage::Implementing)));
    }
}
