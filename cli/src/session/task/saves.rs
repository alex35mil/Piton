//! The session task's side of a save (`crate::agent::save`): several files code in pi's process asks to write with one
//! approval.

use std::path::Path;

use super::*;
use crate::{
    agent::{
        ChangeAnswer,
        answer::Once,
        save::{Save, SaveOutcome, SaveRequest},
    },
    launch::sandbox::Access,
    session::questions::PendingSave,
};

impl SessionTask {
    /// Asked in its turn, unless it may not be, or every file has its content already.
    pub(super) fn save(&mut self, request: SaveRequest, reply: oneshot::Sender<SaveOutcome>) {
        // pi's own sandbox knows every entry that closes a path. A session on the host has none.
        let sandbox = self.commands.as_ref().map(|commands| &commands.policies.launch);
        let may_write = |path: &Path| sandbox.is_none_or(|policy| policy.decide(path, Access::Write).allowed);
        match Save::plan(request, &self.protected, may_write) {
            Ok(save) if save.is_empty() => {
                let _ = reply.send(SaveOutcome::Saved { files: Vec::new() });
            }
            Ok(save) => self.enqueue(Ask::Save(PendingSave { save, reply })),
            Err(reason) => {
                let _ = reply.send(SaveOutcome::Refused { reason });
            }
        }
    }

    /// Writes them all or none, and tells the asker.
    pub(super) fn finish_save(&mut self, pending: PendingSave, answer: ChangeAnswer) {
        let key = lock(&self.shared).key;
        let title = &pending.save.title;
        let outcome = match answer {
            ChangeAnswer::Narrowest(Once(())) => {
                let (outcome, added) = pending.save.write();
                self.tell_rule_added(added);
                outcome
            }
            ChangeAnswer::Deny(reason) => SaveOutcome::Denied { reason },
            ChangeAnswer::Session(never) | ChangeAnswer::Always(never) => match never {},
        };
        match &outcome {
            SaveOutcome::Saved { files } => crate::log!("session {key}: saved {} file(s): {title}", files.len()),
            SaveOutcome::Denied { .. } => crate::log!("session {key}: save denied: {title}"),
            SaveOutcome::Changed { files } => {
                crate::log!("session {key}: save approved, but {files:?} changed meanwhile: {title}");
            }
            SaveOutcome::Failed { file, reason, left } => crate::log!(
                "session {key}: save approved, but can't write {}: {reason}; not put back: {left:?}: {title}",
                file.display()
            ),
            // Said before it's asked, or when nobody answered.
            SaveOutcome::Refused { .. } | SaveOutcome::NotAnswered { .. } => {}
        }
        let _ = pending.reply.send(outcome);
    }
}
