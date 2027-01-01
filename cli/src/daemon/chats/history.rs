//! One conversation across a chat's sessions: a chat session's `conversation.history` pages past its current pi file
//! into the chain's earlier files, newest first, so the apps scroll one conversation with the paging they already have.
//!
//! Each file of the chain numbers its items in a range of its own (`session::chat_base` of its place in the chain): the
//! running view numbers from its file's base, an earlier file's items are rebuilt from its entries numbered from its
//! own, and every earlier item sorts before a later one's. Between two files, a `rotation` item (when the newer
//! file started, and why) takes the last id of the older range, so it sits right before the newer file's first item.

use std::{path::PathBuf, sync::Arc};

use serde_json::{Value, json};

use super::super::{
    Daemon,
    conversation::{self, Conversation},
};
use crate::{
    chat::{ChainLink, Chat, ChatId},
    search::Said,
    session::{self, CHAT_SESSION_IDS, Item, ItemId, Owner, SessionCmd, SessionKey, chat_base, lock},
};

/// The searched messages of the chat Find last looked in, before its current file: those files don't change, and reading
/// them again for each letter typed would take seconds in a chat with many. Another chat's take their place.
#[derive(Default)]
pub struct EarlierMessages(tokio::sync::Mutex<Option<Earlier>>);

struct Earlier {
    chat: ChatId,
    /// The files they're of: a chat can go back to one of them, which isn't an earlier one then.
    files: Vec<(usize, PathBuf)>,
    messages: Arc<Vec<(ItemId, Said)>>,
}

impl EarlierMessages {
    /// Those of `chat`, which session `key` runs: read, unless they're the ones kept.
    async fn of(&self, key: SessionKey, chat: &Chat) -> Result<Arc<Vec<(ItemId, Said)>>, String> {
        let files = earlier_files(chat);
        let mut kept = self.0.lock().await;
        if let Some(kept) = kept.as_ref()
            && (kept.chat, &kept.files) == (chat.id, &files)
        {
            return Ok(kept.messages.clone());
        }
        let read = files.clone();
        let messages = tokio::task::spawn_blocking(move || Arc::new(earlier_messages(key, &read)))
            .await
            .map_err(|e| e.to_string())?;
        *kept = Some(Earlier {
            chat: chat.id,
            files,
            messages: messages.clone(),
        });
        Ok(messages)
    }
}

impl Daemon {
    /// How a launching session's view numbers its items. A chat's session it already holds (a resume, a restart)
    /// numbers from its current file's place; a new one (the chat's first, or one after its worker was deleted) from
    /// the chain's next place, since the open link it would find is the old session's. Either says whether the chain
    /// has history before it, so the first snapshot pages back.
    pub(in crate::daemon) fn chat_numbering(&self, key: SessionKey) -> session::Numbering {
        let Some(Owner::Chat { chat }) = self.records.get(key).map(|r| r.owner) else {
            return session::Numbering::Session;
        };
        match lock(&self.state).chat(chat) {
            Ok(Some(chat)) => numbering(&chat, key),
            Ok(None) | Err(_) => session::Numbering::Session,
        }
    }

    /// Before a chat's rotation: the session's next conversation numbers from the next place in the chain.
    pub(in crate::daemon) fn number_next_conversation(&self, chat: &Chat, handle: &session::SessionHandle) {
        let base = chat_base(chat.next_place());
        let _ = handle.tx.send(SessionCmd::NumberNextFrom { base });
    }

    /// Tells the chat's running view whether the chain has history before it (its snapshots say there's more) after
    /// each change of the chain; its launch says so first (`chat_numbering`).
    pub(in crate::daemon) fn tell_earlier(&self, chat: &Chat) {
        let Some(handle) = chat.session.and_then(|key| self.session(key)) else {
            return;
        };
        let earlier = has_earlier(chat, chat_base(chat.current_place()));
        let _ = handle.tx.send(SessionCmd::Earlier(earlier));
    }

    /// The chat whose session `key` is.
    fn chat_of(&self, key: SessionKey) -> Option<Chat> {
        let Some(Owner::Chat { chat }) = self.records.get(key).map(|r| r.owner) else {
            return None;
        };
        lock(&self.state).chat(chat).ok().flatten()
    }

    /// The current file of the chat whose session `key` is, as its view is numbered (`chat_numbering`): `None` when its
    /// next session has none yet.
    pub(in crate::daemon) fn chat_current_file(&self, key: SessionKey) -> Option<PathBuf> {
        let chat = self.chat_of(key)?;
        match chat.session == Some(key) {
            true => chat
                .current()
                .filter(|link| link.last_message_at.is_some())
                .map(|link| link.file.clone()),
            false => None,
        }
    }

    /// The searched messages of a chat's files before its current one, oldest first, by the ids its history pages give
    /// their items. None for a session that isn't a chat's.
    pub(in crate::daemon) async fn chat_earlier_messages(
        &self,
        key: SessionKey,
    ) -> Result<Arc<Vec<(ItemId, Said)>>, String> {
        match self.chat_of(key) {
            Some(chat) => self.earlier_messages.of(key, &chat).await,
            None => Ok(Arc::default()),
        }
    }

    /// A page of a chat session's conversation before item `before`: its current view's own items while it has them,
    /// then the chain's earlier files, newest first, each after its `rotation` item. `None` for a session that isn't
    /// a chat's: it pages its own view only.
    pub(crate) async fn chat_conversation_history(
        &self,
        key: SessionKey,
        conversation: &Conversation,
        before: ItemId,
        limit: usize,
    ) -> Option<Result<Value, String>> {
        let chat = self.chat_of(key)?;
        let current = chat_base(chat.current_place());
        if before > current {
            // Inside the current view: its own page while it has older items.
            let page = match conversation.history(before, limit).await {
                Ok(page) => page,
                Err(e) => return Some(Err(e)),
            };
            if page["items"].as_array().is_some_and(|items| !items.is_empty()) {
                return Some(Ok(with_earlier(page, has_earlier(&chat, current))));
            }
            // Nothing older in the view: the page goes on in the earlier files, so it's never empty while more remains.
        }
        // In the chain's earlier files: from the file whose range holds `before` (the one before the current file's,
        // when `before` is in the current range), going back.
        let in_range = before.min(current);
        let place = ((in_range.saturating_sub(1)) / CHAT_SESSION_IDS).saturating_sub(1) as usize;
        let before = before.min(current);
        let page = tokio::task::spawn_blocking(move || earlier_page(key, &chat, place, before, limit)).await;
        Some(page.map_err(|e| e.to_string()))
    }

    /// An image of a chat session's earlier file, by the id its history page gave it (`session.image`), read from that
    /// file. `None` for a session that isn't a chat's, or an id in the current file's range or after: the running view
    /// serves those.
    pub(crate) async fn chat_image(&self, key: SessionKey, image: session::ImageId) -> Option<Result<Value, String>> {
        let chat = self.chat_of(key)?;
        let place = earlier_place(&chat, image)?;
        let link = chat.chain.iter().find(|link| link.place == place).cloned();
        let found = tokio::task::spawn_blocking(move || {
            link.and_then(|link| session::file_image(key, &link.file, chat_base(place), image))
        })
        .await;
        Some(match found {
            Ok(Some(image)) => serde_json::to_value(image).map_err(|e| e.to_string()),
            Ok(None) => Err(format!("no image {image}")),
            Err(e) => Err(e.to_string()),
        })
    }
}

/// The place in the chain of the earlier file whose range holds `image`; `None` for an id in the current file's range
/// or after.
fn earlier_place(chat: &Chat, image: session::ImageId) -> Option<usize> {
    if image >= chat_base(chat.current_place()) {
        return None;
    }
    usize::try_from((image / CHAT_SESSION_IDS).checked_sub(1)?).ok()
}

/// How the chat's session `key` numbers its view as it launches (`Daemon::chat_numbering`).
fn numbering(chat: &Chat, key: SessionKey) -> session::Numbering {
    let base = chat_base(match chat.session == Some(key) {
        true => chat.current_place(),
        false => chat.next_place(),
    });
    session::Numbering::Chat {
        base,
        earlier: has_earlier(chat, base),
    }
}

/// Whether an earlier file with messages comes before the current file's range.
fn has_earlier(chat: &Chat, current: ItemId) -> bool {
    chat.chain
        .iter()
        .any(|link| chat_base(link.place) < current && link.last_message_at.is_some())
}

/// The running view's page, with `has_more` true when its own items are done but earlier files remain.
fn with_earlier(mut page: Value, earlier: bool) -> Value {
    let more = page["has_more"].as_bool().unwrap_or(false);
    page["has_more"] = json!(more || earlier);
    page
}

/// The chain's files before its current one that have messages, each with its place, oldest first.
fn earlier_files(chat: &Chat) -> Vec<(usize, PathBuf)> {
    let current = chat.current_place();
    chat.chain
        .iter()
        .filter(|link| link.place < current && link.last_message_at.is_some())
        .map(|link| (link.place, link.file.clone()))
        .collect()
}

/// The searched messages of the chain's earlier `files`, numbered as `file_page` numbers their items.
fn earlier_messages(key: SessionKey, files: &[(usize, PathBuf)]) -> Vec<(ItemId, Said)> {
    files
        .iter()
        .flat_map(|(place, file)| {
            let messages = session::file_messages(key, file, chat_base(*place));
            conversation::said(&messages).collect::<Vec<_>>()
        })
        .collect()
}

/// A page from the chain's earlier files, before `before`, starting in the file at `place` and going back: at most
/// `limit` entries' items, each file's items shifted into its range, and the `rotation` item before the next file's.
fn earlier_page(key: SessionKey, chat: &Chat, place: usize, before: ItemId, limit: usize) -> Value {
    let mut items: Vec<Value> = Vec::new();
    let earlier = chat.chain.iter().enumerate().rev();
    for (at, link) in earlier.filter(|(_, link)| link.place <= place) {
        if items.len() >= limit {
            break;
        }
        let mut file = file_page(key, link, chat.chain.get(at + 1), chat_base(link.place));
        file.retain(|item| item["id"].as_u64().is_some_and(|id| id < before));
        // Newest first: what's left of this file goes before what the page has.
        let room = limit - items.len();
        let take = file.len().min(room);
        let kept: Vec<Value> = file.split_off(file.len() - take);
        items.splice(0..0, kept);
    }
    let first = items.first().and_then(|i| i["id"].as_u64()).unwrap_or(0);
    let more = has_earlier(chat, first);
    json!({
        "type": "conversation_history",
        "session": key,
        "items": items,
        "has_more": more,
    })
}

/// One earlier file's items, rebuilt from its entries and shifted into its range, followed by the `rotation` item of
/// the file after it. A file never written (no message) gives nothing.
fn file_page(key: SessionKey, link: &ChainLink, next: Option<&ChainLink>, base: ItemId) -> Vec<Value> {
    if link.last_message_at.is_none() {
        return Vec::new();
    }
    let mut items: Vec<Value> = match session::file_items(key, &link.file, base) {
        Value::Array(items) => items,
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) | Value::Object(_) => Vec::new(),
    };
    if let Some(next) = next {
        // The last id of this file's range: right before the next file's first item.
        let divider = Item::Rotation {
            id: base + CHAT_SESSION_IDS - 1,
            started_at: next.started_at,
            reason: next.reason,
        };
        if let Ok(value) = serde_json::to_value(divider) {
            items.push(value);
        }
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::{ChatSubject, Rotation};

    fn link(file: &str, started_at: u64, messaged: bool, reason: Option<Rotation>) -> ChainLink {
        ChainLink {
            place: 0,
            file: file.into(),
            started_at,
            reason,
            last_message_at: messaged.then_some(started_at + 1),
            ended_at: None,
            indexed: false,
        }
    }

    /// A chat whose chain is `chain`, in the places from the first one.
    fn chat(mut chain: Vec<ChainLink>) -> Chat {
        for (place, link) in chain.iter_mut().enumerate() {
            link.place = place;
        }
        Chat {
            id: 1,
            subject: ChatSubject::App,
            created_at: 0,
            session: Some(9),
            chain,
            place: crate::chat::Place::Listed,
            parent_kind: None,
            gates: None,
            models: Default::default(),
        }
    }

    #[test]
    fn each_file_numbers_in_its_own_range_and_the_current_one_is_last() {
        let mut first = link("/a", 1, true, None);
        first.ended_at = Some(5);
        let chat = chat(vec![first, link("/b", 5, true, Some(Rotation::Clear))]);
        assert_eq!(chat.current_place(), 1);
        assert!(has_earlier(&chat, chat_base(1)));
        assert!(!has_earlier(&chat, chat_base(0)));
        assert!(
            chat_base(0) + CHAT_SESSION_IDS - 1 < chat_base(1),
            "a divider sorts before the next file"
        );
        // A chat whose current file closed (its worker deleted): the next session takes the next place.
        let mut closed = chat.clone();
        closed.chain[1].ended_at = Some(9);
        assert_eq!(closed.current_place(), 2);
    }

    #[test]
    fn a_launch_numbers_from_its_place_and_knows_its_earlier_history() {
        let mut first = link("/a", 1, true, None);
        first.ended_at = Some(5);
        let chat = chat(vec![first, link("/b", 5, true, Some(Rotation::Clear))]);
        // The chat's own session resuming (Stop, a restart): its current file's place, and the file before it says
        // there's more, though nothing in the chain changes as it launches.
        assert_eq!(
            numbering(&chat, 9),
            session::Numbering::Chat {
                base: chat_base(1),
                earlier: true
            }
        );
        // A new session for the chat (its worker deleted, the last link still open): the next place, not the old
        // session's range.
        assert_eq!(
            numbering(&chat, 10),
            session::Numbering::Chat {
                base: chat_base(2),
                earlier: true
            }
        );
        // A chat's first session: no history before it.
        let new = Chat {
            session: None,
            ..super::tests::chat(vec![])
        };
        assert_eq!(
            numbering(&new, 10),
            session::Numbering::Chat {
                base: chat_base(0),
                earlier: false
            }
        );
    }

    #[test]
    fn an_earlier_image_is_found_in_its_files_range() {
        let mut first = link("/a", 1, true, None);
        first.ended_at = Some(5);
        let chat = chat(vec![first, link("/b", 5, true, Some(Rotation::Clear))]);
        assert_eq!(earlier_place(&chat, chat_base(0) + CHAT_SESSION_IDS / 2), Some(0));
        assert_eq!(earlier_place(&chat, chat_base(1) - 1), Some(0));
        assert_eq!(
            earlier_place(&chat, chat_base(1)),
            None,
            "the current file's: the live view's"
        );
        assert_eq!(earlier_place(&chat, 1), None, "below every range");
    }

    /// What Find says of an earlier file is an item its history page has, however far back: a file longer than a page is
    /// paged whole.
    #[test]
    fn an_earlier_files_messages_are_its_pages_items() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str, count: usize| {
            let path = dir.path().join(name);
            let lines: String = (0..count)
                .map(|n| {
                    let parent = n.checked_sub(1).map(|p| p.to_string());
                    let message = json!({"role": "user", "timestamp": n, "content": format!("{name} says {n}")});
                    json!({"type": "message", "id": n.to_string(), "parentId": parent, "message": message}).to_string()
                        + "\n"
                })
                .collect();
            std::fs::write(&path, lines).unwrap();
            path.to_string_lossy().into_owned()
        };
        let mut chain = vec![
            link(&file("first", 500), 1, true, None),
            link("/never-written", 3, false, None),
            link(&file("second", 2), 5, true, Some(Rotation::Clear)),
            link("/current", 7, true, Some(Rotation::Clear)),
        ];
        for link in &mut chain[..3] {
            link.ended_at = Some(8);
        }
        let chat = chat(chain);
        let messages = earlier_messages(9, &earlier_files(&chat));
        let texts: Vec<&str> = messages.iter().map(|(_, said)| said.text.as_str()).collect();
        assert_eq!(texts.len(), 502);
        assert_eq!(
            (texts[0], texts[499], texts[501]),
            ("first says 0", "first says 499", "second says 1")
        );
        // Back through the pages, from the current file's start, to the first message.
        let (mut before, mut pages, mut items) = (chat_base(3), 0, Vec::new());
        loop {
            let place = ((before - 1) / CHAT_SESSION_IDS - 1) as usize;
            let page = earlier_page(9, &chat, place, before, 200);
            let page_items = page["items"].as_array().unwrap().clone();
            before = page_items[0]["id"].as_u64().unwrap();
            items.splice(0..0, page_items);
            pages += 1;
            if page["has_more"] == json!(false) {
                break;
            }
            assert!(pages < 20, "never ends");
        }
        for (item, said) in &messages {
            let shown = items.iter().find(|i| i["id"] == json!(item)).unwrap();
            assert_eq!(shown["content"], json!(said.text));
        }
    }

    /// A chat that went back to its first file has a place without a file: its pages and images are the other file's, and
    /// the divider names what came after it.
    #[test]
    fn pages_go_by_places_and_not_by_counting() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("b");
        let entry = json!({"type": "message", "id": "1", "message": {"role": "user", "timestamp": 1, "content": "b"}});
        std::fs::write(&file, entry.to_string() + "\n").unwrap();
        let mut chat = chat(vec![link("/a", 1, true, None)]);
        for (name, at) in [(file.as_path(), 10), (std::path::Path::new("/a"), 20)] {
            chat.file_changed(name, at);
            chat.message_at(at + 1);
        }
        let current = chat.current_place();
        assert_eq!(current, 2);
        let said = earlier_messages(9, &earlier_files(&chat));
        assert_eq!(
            said.iter().map(|(_, said)| said.text.as_str()).collect::<Vec<_>>(),
            ["b"]
        );
        assert!(said[0].0 >= chat_base(1) && said[0].0 < chat_base(2));
        let page = earlier_page(9, &chat, 1, chat_base(2), 50);
        let items = page["items"].as_array().unwrap();
        assert_eq!((items[0]["content"].as_str(), items.len()), (Some("b"), 2));
        assert_eq!(
            (items[1]["id"].as_u64(), items[1]["started_at"].as_u64()),
            (Some(chat_base(2) - 1), Some(20))
        );
        assert_eq!(page["has_more"], json!(false), "the first place is empty");
        assert_eq!(earlier_place(&chat, chat_base(1)), Some(1));
        assert_eq!(earlier_place(&chat, chat_base(2)), None);
    }

    /// Find looked in the earlier files. Then the chat goes back to one through a new conversation that got no message, and so
    /// takes that one's place: the file isn't an earlier one any more, and its messages are only the current view's.
    #[tokio::test]
    async fn find_doesnt_keep_what_isnt_earlier_any_more() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str| {
            let message = json!({"role": "user", "timestamp": 1, "content": name});
            let path = dir.path().join(name);
            std::fs::write(
                &path,
                json!({"type": "message", "id": "1", "message": message}).to_string() + "\n",
            )
            .unwrap();
            path
        };
        let (first, second, empty) = (file("first"), file("second"), dir.path().join("empty"));
        let kept = EarlierMessages::default();
        let finds = async |chat: &Chat| -> Vec<(ItemId, String)> {
            let messages = kept.of(9, chat).await.unwrap();
            messages.iter().map(|(item, said)| (*item, said.text.clone())).collect()
        };
        let texts = |found: &[(ItemId, String)]| found.iter().map(|(_, text)| text.clone()).collect::<Vec<_>>();
        let mut chat = chat(vec![link(&first.to_string_lossy(), 1, true, None)]);
        chat.file_changed(&second, 10);
        chat.message_at(11);
        chat.file_changed(&empty, 20);
        let place = chat.current_place();
        let found = finds(&chat).await;
        assert_eq!(texts(&found), ["first", "second"]);
        std::fs::remove_file(&first).unwrap();
        assert_eq!(finds(&chat).await, found, "kept, not read again");
        file("first");
        chat.file_changed(&second, 30);
        assert_eq!(chat.current_place(), place, "the same place as before");
        let found = finds(&chat).await;
        assert_eq!(texts(&found), ["first"], "the second is the current one's");
        assert!(found[0].0 < chat_base(1));
    }

    #[test]
    fn a_file_never_written_gives_nothing_and_a_page_says_when_more_remains() {
        let unwritten = link("/missing", 1, false, None);
        assert!(file_page(1, &unwritten, None, chat_base(0)).is_empty());
        let page = with_earlier(json!({"items": [], "has_more": false}), true);
        assert_eq!(page["has_more"], true);
        let page = with_earlier(json!({"items": [], "has_more": false}), false);
        assert_eq!(page["has_more"], false);
    }
}
