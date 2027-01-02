//! Messages between agents in the state database (`messages`): each kept until pi takes it, and after, so a reply can
//! name its question, until its recipient is deleted. Rows decode into `crate::messages`' types at this boundary.

use rusqlite::{OptionalExtension, params};

use super::{StateError, db::State, sqlite};
use crate::{
    chat::ChatId,
    messages::{Delivery, DeliveryEvent, Message, MessageId, MessageKind, NewMessage, Recipient},
    session::SessionKey,
};

/// The column that refers to a recipient, and its value.
fn recipient_column(recipient: Recipient) -> (&'static str, i64) {
    match recipient {
        Recipient::Chat { chat } => ("to_chat", chat as i64),
        Recipient::Session { session } => ("to_session", session as i64),
    }
}

/// A row's recipient: its `to_chat` and `to_session`, of which the table has exactly one.
type RecipientColumns = (Option<i64>, Option<i64>);

const COLUMNS: &str = "id, to_chat, to_session, sender, sender_name, kind, text, sent_at, delivery";

type Row = (i64, RecipientColumns, String, String, String, String, i64, String);

impl State {
    /// Stores `message` with `delivery`; its id.
    pub fn put_message(&self, message: &NewMessage, delivery: Delivery, now: u64) -> Result<MessageId, StateError> {
        let json = |value: serde_json::Result<String>| value.map_err(|e| self.message_encoding(e));
        let (column, recipient) = recipient_column(message.recipient);
        self.conn()
            .execute(
                &format!(
                    "INSERT INTO messages ({column}, sender, sender_name, kind, text, sent_at, delivery) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)"
                ),
                params![
                    recipient,
                    json(serde_json::to_string(&message.sender))?,
                    message.from,
                    json(serde_json::to_string(&message.kind))?,
                    message.text,
                    now as i64,
                    json(serde_json::to_string(&delivery))?,
                ],
            )
            .map_err(|source| sqlite(self.path(), source))?;
        Ok(self.conn().last_insert_rowid() as MessageId)
    }

    pub fn message(&self, id: MessageId) -> Result<Option<Message>, StateError> {
        let row: Option<Row> = self
            .conn()
            .query_row(
                &format!("SELECT {COLUMNS} FROM messages WHERE id = ?1"),
                params![id as i64],
                read,
            )
            .optional()
            .map_err(|source| sqlite(self.path(), source))?;
        row.map(|row| self.decode_message(row)).transpose()
    }

    /// `recipient`'s messages that pi doesn't have yet (waiting, held, or handed), in the order they were sent.
    pub fn undelivered_messages(&self, recipient: Recipient) -> Result<Vec<Message>, StateError> {
        let (column, recipient) = recipient_column(recipient);
        let rows: Vec<Row> = {
            let mut statement = self
                .conn()
                .prepare(&format!(
                    "SELECT {COLUMNS} FROM messages WHERE {column} = ?1 \
                     AND json_extract(delivery, '$.state') != 'delivered' ORDER BY id"
                ))
                .map_err(|source| sqlite(self.path(), source))?;
            statement
                .query_map(params![recipient], read)
                .and_then(Iterator::collect)
                .map_err(|source| sqlite(self.path(), source))?
        };
        rows.into_iter().map(|row| self.decode_message(row)).collect()
    }

    /// Every recipient with messages pi doesn't have yet.
    pub fn recipients_waiting(&self) -> Result<Vec<Recipient>, StateError> {
        let rows: Vec<RecipientColumns> = {
            let mut statement = self
                .conn()
                .prepare(
                    "SELECT DISTINCT to_chat, to_session FROM messages \
                     WHERE json_extract(delivery, '$.state') != 'delivered'",
                )
                .map_err(|source| sqlite(self.path(), source))?;
            statement
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
                .and_then(Iterator::collect)
                .map_err(|source| sqlite(self.path(), source))?
        };
        rows.into_iter().map(|columns| self.recipient(columns)).collect()
    }

    /// Forgets every message to `recipient`, which is being deleted: nobody can take or see them any more. What it sent stays.
    pub(super) fn delete_messages_to(&self, recipient: Recipient) -> Result<(), StateError> {
        let (column, recipient) = recipient_column(recipient);
        self.conn()
            .execute(&format!("DELETE FROM messages WHERE {column} = ?1"), params![recipient])
            .map(drop)
            .map_err(|source| sqlite(self.path(), source))
    }

    /// Whether question `id` has a reply already.
    pub fn answered(&self, id: MessageId) -> Result<bool, StateError> {
        let kind = serde_json::to_string(&MessageKind::Reply { to: id }).map_err(|e| self.message_encoding(e))?;
        self.conn()
            .query_row("SELECT 1 FROM messages WHERE kind = ?1 LIMIT 1", params![kind], |_| {
                Ok(())
            })
            .optional()
            .map(|found| found.is_some())
            .map_err(|source| sqlite(self.path(), source))
    }

    /// Applies `event` to message `id`'s delivery; a state that doesn't take it is logged and left. Its new state.
    pub fn message_delivery(&self, id: MessageId, event: DeliveryEvent) -> Result<Option<Delivery>, StateError> {
        let Some(message) = self.message(id)? else {
            return Ok(None);
        };
        let next = match message.delivery.after(event) {
            Ok(next) => next,
            Err(wrong) => {
                crate::debug!("message {id}: {wrong}");
                return Ok(Some(message.delivery));
            }
        };
        if next != message.delivery {
            let json = serde_json::to_string(&next).map_err(|e| self.message_encoding(e))?;
            self.conn()
                .execute(
                    "UPDATE messages SET delivery = ?1 WHERE id = ?2",
                    params![json, id as i64],
                )
                .map_err(|source| sqlite(self.path(), source))?;
        }
        Ok(Some(next))
    }

    fn decode_message(
        &self,
        (id, recipient, sender, from, kind, text, sent_at, delivery): Row,
    ) -> Result<Message, StateError> {
        Ok(Message {
            id: id as MessageId,
            recipient: self.recipient(recipient)?,
            sender: self.column("sender", &sender)?,
            from,
            kind: self.column("kind", &kind)?,
            text,
            sent_at: sent_at as u64,
            delivery: self.column("delivery", &delivery)?,
        })
    }

    fn recipient(&self, columns: RecipientColumns) -> Result<Recipient, StateError> {
        match columns {
            (Some(chat), None) => Ok(Recipient::Chat { chat: chat as ChatId }),
            (None, Some(session)) => Ok(Recipient::Session {
                session: session as SessionKey,
            }),
            (Some(_), Some(_)) | (None, None) => Err(self.message_encoding("it has not exactly one recipient")),
        }
    }

    /// A stored JSON column as its type.
    fn column<T: serde::de::DeserializeOwned>(&self, what: &str, json: &str) -> Result<T, StateError> {
        serde_json::from_str(json).map_err(|e| self.message_encoding(format!("{what}: {e}")))
    }

    fn message_encoding(&self, reason: impl std::fmt::Display) -> StateError {
        StateError::Encoding {
            path: self.path().to_path_buf(),
            reason: format!("message: {reason}"),
        }
    }
}

fn read(row: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    Ok((
        row.get(0)?,
        (row.get(1)?, row.get(2)?),
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
        row.get(6)?,
        row.get(7)?,
        row.get(8)?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        chat::ChatSubject,
        messages::Sender,
        session::{Lifecycle, Placement, WorkerPlacement},
        state::sessions::tests::{put_in, record},
    };

    fn state() -> (tempfile::TempDir, State) {
        let dir = tempfile::tempdir().unwrap();
        let state = State::open(&dir.path().join("piton.db")).unwrap();
        (dir, state)
    }

    fn new(recipient: Recipient, kind: MessageKind) -> NewMessage {
        NewMessage {
            recipient,
            sender: Sender::Agent { session: 4, chat: None },
            from: "Task #4".into(),
            kind,
            text: "done".into(),
        }
    }

    #[test]
    fn a_message_is_kept_until_pi_has_it() {
        let (_dir, state) = state();
        put_in(&state, "/p/app", 9);
        let chat = Recipient::Chat {
            chat: state.chat_for(&ChatSubject::App, 1).unwrap().id,
        };
        let a = state
            .put_message(&new(chat, MessageKind::Message), Delivery::Waiting, 10)
            .unwrap();
        let b = state
            .put_message(&new(chat, MessageKind::Question), Delivery::Held, 11)
            .unwrap();
        state
            .put_message(
                &new(Recipient::Session { session: 9 }, MessageKind::Message),
                Delivery::Waiting,
                12,
            )
            .unwrap();
        let waiting: Vec<MessageId> = state.undelivered_messages(chat).unwrap().iter().map(|m| m.id).collect();
        assert_eq!(waiting, vec![a, b]);
        assert_eq!(state.recipients_waiting().unwrap().len(), 2);

        assert_eq!(
            state.message_delivery(a, DeliveryEvent::HandOver).unwrap(),
            Some(Delivery::Handed)
        );
        assert_eq!(
            state.message_delivery(a, DeliveryEvent::Arrived { at: 20 }).unwrap(),
            Some(Delivery::Delivered { at: 20 })
        );
        let waiting: Vec<MessageId> = state.undelivered_messages(chat).unwrap().iter().map(|m| m.id).collect();
        assert_eq!(waiting, vec![b]);
        let kept = state.message(a).unwrap().unwrap();
        assert_eq!(kept.sender, Sender::Agent { session: 4, chat: None });
        assert_eq!(kept.sent_at, 10);

        assert!(!state.answered(b).unwrap());
        state
            .put_message(&new(chat, MessageKind::Reply { to: b }), Delivery::Waiting, 30)
            .unwrap();
        assert!(state.answered(b).unwrap());
    }

    /// One message to `to` in each delivery state.
    fn in_each_state(state: &State, to: Recipient) -> [MessageId; 4] {
        [
            Delivery::Waiting,
            Delivery::Held,
            Delivery::Handed,
            Delivery::Delivered { at: 2 },
        ]
        .map(|delivery| state.put_message(&new(to, MessageKind::Message), delivery, 1).unwrap())
    }

    fn kept(state: &State, ids: [MessageId; 4]) -> usize {
        ids.iter().filter(|id| state.message(**id).unwrap().is_some()).count()
    }

    #[test]
    fn a_message_has_one_recipient_that_exists() {
        let (_dir, state) = state();
        put_in(&state, "/p/app", 7);
        let chat = state.chat_for(&ChatSubject::App, 1).unwrap().id;
        let insert = |to_chat: Option<u64>, to_session: Option<u64>| {
            state.conn().execute(
                "INSERT INTO messages (to_chat, to_session, sender, sender_name, kind, text, sent_at, delivery) \
                 VALUES (?1, ?2, '{}', '', '{}', '', 1, '{}')",
                params![to_chat.map(|id| id as i64), to_session.map(|id| id as i64)],
            )
        };
        for (to_chat, to_session, why) in [
            (Some(99), None, "FOREIGN KEY"),
            (None, Some(99), "FOREIGN KEY"),
            (Some(chat), Some(7), "CHECK"),
            (None, None, "CHECK"),
        ] {
            let refused = insert(to_chat, to_session).unwrap_err().to_string();
            assert!(refused.contains(why), "{to_chat:?} {to_session:?}: {refused}");
        }
        insert(Some(chat), None).unwrap();
        insert(None, Some(7)).unwrap();
    }

    #[test]
    fn a_deleted_session_s_messages_go_with_it_and_what_it_sent_stays() {
        let (_dir, state) = state();
        for key in [7, 8] {
            put_in(&state, "/p/app", key);
        }
        let to = |session| Recipient::Session { session };
        let (its, others) = (in_each_state(&state, to(7)), in_each_state(&state, to(8)));
        let sent = NewMessage {
            sender: Sender::Agent { session: 7, chat: None },
            ..new(to(8), MessageKind::Question)
        };
        let sent = state.put_message(&sent, Delivery::Waiting, 1).unwrap();
        // Saved again, it keeps them.
        put_in(&state, "/p/app", 7);
        assert_eq!(kept(&state, its), 4);
        state.delete_session(7).unwrap();
        assert_eq!((kept(&state, its), kept(&state, others)), (0, 4));
        assert!(state.message(sent).unwrap().is_some());
        assert_eq!(state.recipients_waiting().unwrap(), [to(8)]);
    }

    #[test]
    fn a_deleted_chat_s_messages_go_with_it_but_not_with_its_session() {
        let (_dir, state) = state();
        put_in(&state, "/p/app", 7);
        let [mut chat, other] = [ChatSubject::App, project_chat(&state)].map(|of| state.chat_for(&of, 1).unwrap());
        let to = |chat| Recipient::Chat { chat };
        let (its, others) = (in_each_state(&state, to(chat.id)), in_each_state(&state, to(other.id)));
        chat.session = Some(7);
        state.put_chat(&chat).unwrap();
        state.delete_session(7).unwrap();
        assert_eq!(kept(&state, its), 4, "its next session takes them");
        state.delete_chat(chat.id).unwrap();
        assert_eq!((kept(&state, its), kept(&state, others)), (0, 4));
    }

    fn project_chat(state: &State) -> ChatSubject<crate::project::identity::ProjectId> {
        let project = state.project_at(std::path::Path::new("/p/app")).unwrap().unwrap();
        ChatSubject::Project { project: project.id }
    }

    #[test]
    fn an_archived_session_keeps_its_messages() {
        let (_dir, state) = state();
        let file = std::path::PathBuf::from("/s/7.jsonl");
        let name = String::from("w");
        let in_worker = |worker| record(7, Placement::Worker { worker });
        let lifecycle = Lifecycle::Stopped { file: file.clone() };
        state
            .put_session(&in_worker(WorkerPlacement::Active {
                name: name.clone(),
                lifecycle,
            }))
            .unwrap();
        let ids = in_each_state(&state, Recipient::Session { session: 7 });
        state
            .put_session(&in_worker(WorkerPlacement::Archived { name, file }))
            .unwrap();
        assert_eq!(kept(&state, ids), 4);
    }
}
