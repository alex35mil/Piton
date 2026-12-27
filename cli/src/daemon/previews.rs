//! Previews across the daemon: keeping what an agent shows, listing a session's, and reading one page (`crate::previews`
//! has the model). A new revision reaches the apps with the session list, whose entries say there's one.

use std::collections::BTreeMap;

use super::Daemon;
use crate::{
    previews::{self, PickedFrom, Preview, PreviewError, PreviewsMark, RevisionRef, Shown, comments},
    session::{self, SessionKey, lock},
};

impl Daemon {
    /// Keeps what `session`'s agent shows as the next revision of its preview of that title.
    pub fn show_preview(&self, session: SessionKey, shown: Shown) -> Result<RevisionRef, PreviewError> {
        let shown = shown.checked()?;
        if self.records.get(session).is_none() {
            return Err(PreviewError::SessionEnded);
        }
        // Before anything is kept: an answer to a comment there isn't shows nothing.
        let sent = lock(&self.state).sent_comments(session, &shown.title)?;
        let answers = comments::checked_answers(&shown.addressed, &sent)?;
        let folder = self.preview_files.write(shown.pages())?;
        let added = lock(&self.state)
            .add_preview_revision(session, &shown.title, &shown.variants(), &folder, session::now_ms())
            .inspect_err(|_| self.preview_files.remove(&folder))?;
        lock(&self.state).answer_comments(added, &answers)?;
        crate::log!(
            "session {session}: preview {} revision {} shown ({} variants)",
            added.preview,
            added.revision,
            shown.variants.len()
        );
        let _ = self.list_changed.send(());
        Ok(added)
    }

    /// `session`'s previews, oldest first.
    pub fn previews(&self, session: SessionKey) -> Result<Vec<Preview>, PreviewError> {
        Ok(lock(&self.state).previews(session)?)
    }

    /// What the user picks from when `session`'s agent asks about its preview of `title`.
    pub fn picked_from(&self, session: SessionKey, title: &str) -> Result<PickedFrom, PreviewError> {
        let title = previews::name(title, "a mockup")?;
        let shown = self
            .previews(session)?
            .into_iter()
            .find(|preview| preview.title == title);
        let Some((id, newest)) = shown.and_then(|mut preview| Some((preview.id, preview.revisions.pop()?))) else {
            return Err(PreviewError::NoSuchTitle { title });
        };
        if newest.variants.len() < 2 {
            return Err(PreviewError::NothingToPick { title });
        }
        Ok(PickedFrom {
            on: RevisionRef {
                preview: id,
                revision: newest.number,
            },
            title,
            variants: newest.variants.into_iter().map(|variant| variant.name).collect(),
        })
    }

    /// The page of a revision's `variant` (its place in the revision), which the user opens: it's seen from now on.
    pub fn open_preview_page(&self, of: RevisionRef, variant: usize) -> Result<Vec<u8>, PreviewError> {
        let folder = lock(&self.state).preview_folder(of)?.ok_or(PreviewError::Gone)?;
        let page = self.preview_files.read(&folder, variant)?.ok_or(PreviewError::Gone)?;
        if lock(&self.state).see_preview(of)? {
            let _ = self.list_changed.send(());
        }
        Ok(page)
    }

    /// What the list says of each session's previews.
    pub(super) fn preview_marks(&self) -> BTreeMap<SessionKey, PreviewsMark> {
        lock(&self.state).preview_marks().unwrap_or_else(|e| {
            crate::log!("can't read the sessions' previews: {e}");
            BTreeMap::new()
        })
    }

    /// At start: pages no preview has go (their session was removed, or the daemon stopped while one was added).
    pub(super) fn sweep_previews(&self) {
        match lock(&self.state).preview_folders() {
            Ok(kept) => self.preview_files.keep_only(&kept),
            // Nothing goes that might be kept.
            Err(e) => crate::log!("can't read which previews are kept: {e}"),
        }
    }
}
