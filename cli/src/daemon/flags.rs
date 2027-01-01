//! Flagging sessions for the user, and their flags as the lists show them (`session/flag.rs` has the model). Only the
//! apps' protocol and the questions the user answers carry a flag: nothing an agent reads does.

use std::collections::BTreeMap;

use super::{Daemon, route::RouteError};
use crate::session::{
    self, SessionKey,
    flag::{FlagKey, KeptFlag, Note, ShownFlag},
    lock,
};

impl Daemon {
    /// The user flags session `key` (a chat's too), or changes its flag.
    pub fn flag_session(&self, key: SessionKey, kind: &FlagKey, note: &str) -> Result<(), RouteError> {
        if self.records.get(key).is_none() {
            return Err(RouteError::Unknown { key });
        }
        let flag = KeptFlag {
            kind: kind.clone(),
            note: Note::of(note)?,
        };
        let offered = self.config().flags.has(kind);
        {
            let state = lock(&self.state);
            // One whose kind is gone still has its note edited.
            if !offered && state.flags()?.get(&key).is_none_or(|kept| kept.kind != *kind) {
                return Err(RouteError::NoFlag { key: kind.clone() });
            }
            // Deleted since it was looked up.
            if !state.put_flag(key, &flag, session::now_ms())? {
                return Err(RouteError::Unknown { key });
            }
        }
        let _ = self.list_changed.send(());
        Ok(())
    }

    /// The user clears session `key`'s flag.
    pub fn clear_flag(&self, key: SessionKey) -> Result<(), RouteError> {
        lock(&self.state).clear_flag(key)?;
        let _ = self.list_changed.send(());
        Ok(())
    }

    /// Every session with a flag of `kind`, archived ones too, gets one of `with`, or none: the user removes the kind.
    pub fn replace_flag(&self, kind: &FlagKey, with: Option<&FlagKey>) -> Result<(), RouteError> {
        if let Some(with) = with.filter(|with| !self.config().flags.has(with)) {
            return Err(RouteError::NoFlag { key: with.clone() });
        }
        lock(&self.state).replace_flag(kind, with)?;
        let _ = self.list_changed.send(());
        Ok(())
    }

    /// Every flagged session's flag, as the apps show it.
    pub(super) fn shown_flags(&self) -> BTreeMap<SessionKey, ShownFlag> {
        let kept = lock(&self.state).flags().unwrap_or_else(|e| {
            crate::log!("can't read the sessions' flags: {e}");
            BTreeMap::new()
        });
        let config = self.config();
        kept.into_iter()
            .map(|(key, flag)| (key, config.flags.shown(flag)))
            .collect()
    }
}
