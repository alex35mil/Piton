//! Messages between agents in the state database (`messages`): each kept until pi takes it, and after, so a reply can
//! name its question. Rows decode into `crate::messages`' types at this boundary.

use rusqlite::{OptionalExtension, params};

use super::{StateError, db::State, sqlite};
use crate::messages::{Delivery, DeliveryEvent, Message, MessageId, MessageKind, NewMessage, Recipient};

/// A recipient's key for lookups: one form per recipient.
fn recipient_key(recipient: Recipient) -> String {
    match recipient {
        Recipient::Chat { chat } => format!("chat:{chat}"),
        Recipient::Session { session } => format!("session:{session}"),
    }
}

const COLUMNS: &str = "id, recipient, sender, sender_name, kind, text, sent_at, delivery";

type Row = (i64, String, String, String, String, String, i64, String);

impl State {
    /// Stores `message` with `delivery`; its id.
    pub fn put_message(&self, message: &NewMessage, delivery: Delivery, now: u64) -> Result<MessageId, StateError> {
        let json = |value: serde_json::Result<String>| value.map_err(|e| self.message_encoding(e));
        self.conn()
            .execute(
                "INSERT INTO messages (recipient_key, recipient, sender, sender_name, kind, text, sent_at, delivery) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    recipient_key(message.recipient),
                    json(serde_json::to_string(&message.recipient))?,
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
        let rows: Vec<Row> = {
            let mut statement = self
                .conn()
                .prepare(&format!(
                    "SELECT {COLUMNS} FROM messages WHERE recipient_key = ?1 \
                     AND json_extract(delivery, '$.state') != 'delivered' ORDER BY id"
                ))
                .map_err(|source| sqlite(self.path(), source))?;
            statement
                .query_map(params![recipient_key(recipient)], read)
                .and_then(Iterator::collect)
                .map_err(|source| sqlite(self.path(), source))?
        };
        rows.into_iter().map(|row| self.decode_message(row)).collect()
    }

    /// Every recipient with messages pi doesn't have yet.
    pub fn recipients_waiting(&self) -> Result<Vec<Recipient>, StateError> {
        let rows: Vec<String> = {
            let mut statement = self
                .conn()
                .prepare(
                    "SELECT DISTINCT recipient FROM messages WHERE json_extract(delivery, '$.state') != 'delivered'",
                )
                .map_err(|source| sqlite(self.path(), source))?;
            statement
                .query_map([], |row| row.get(0))
                .and_then(Iterator::collect)
                .map_err(|source| sqlite(self.path(), source))?
        };
        rows.iter()
            .map(|json| serde_json::from_str(json).map_err(|e| self.message_encoding(e)))
            .collect()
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
            recipient: self.column("recipient", &recipient)?,
            sender: self.column("sender", &sender)?,
            from,
            kind: self.column("kind", &kind)?,
            text,
            sent_at: sent_at as u64,
            delivery: self.column("delivery", &delivery)?,
        })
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
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
        row.get(6)?,
        row.get(7)?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::messages::Sender;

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
        let chat = Recipient::Chat { chat: 1 };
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
}
