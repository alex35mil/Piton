//! Which session a Work widget's row opens: the newest one on the work it names (`relations::LinkedRecord`) that the user can
//! open. A chat's work opens the session its chat runs now. The apps check it against their list again, so a session that
//! goes meanwhile is no link.

use std::collections::BTreeMap;

use super::{Daemon, lock};
use crate::{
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
                let opens = self.opens(&self.records.get(*key)?)?;
                (opens != own).then_some((*key, opens))
            })
            .collect(),
        )
    }

    /// The session that shows `record`'s work: itself, or its chat's current one. None for one that's archived, or whose
    /// worker is being deleted.
    fn opens(&self, record: &Record) -> Option<SessionKey> {
        let shown = match record.owner {
            Owner::Standalone => record.clone(),
            Owner::Chat { chat } => {
                let chat = lock(&self.state).chat(chat).ok().flatten()?;
                self.records.get(chat.session?)?
            }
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
        (!archived && self.session_deletion(&shown).is_none()).then_some(shown.key)
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::relations::ShownStage;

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
