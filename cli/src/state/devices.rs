//! The user's devices that take notifications (`devices`): each by the id its app made for itself, with where to reach
//! it; and the notifications they show that the user hasn't dealt with (`open_notifications`), kept so a restart
//! neither forgets to take one back nor has a device drop one nobody saw.

use rusqlite::{OptionalExtension, params};

use super::{StateError, db::State, sqlite};
use crate::{notifications::relay::Address, session::SessionKey};

/// A device that takes notifications.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotifiedDevice {
    /// The app's own id for its installation.
    pub id: String,
    pub address: Address,
}

impl State {
    /// Saves a device, replacing its earlier address. An address belongs to one device: an app installed again has a
    /// new id and may get the same token.
    pub fn put_device(&self, device: &NotifiedDevice, now: u64) -> Result<(), StateError> {
        let address = serde_json::to_string(&device.address).map_err(|e| self.device_encoding(&device.id, e))?;
        self.conn()
            .execute(
                "DELETE FROM devices WHERE address = ?1 AND id != ?2",
                params![address, device.id],
            )
            .and_then(|_| {
                self.conn().execute(
                    "INSERT INTO devices (id, address, registered_at) VALUES (?1, ?2, ?3) \
                     ON CONFLICT (id) DO UPDATE SET address = ?2, registered_at = ?3",
                    params![device.id, address, now as i64],
                )
            })
            .map(|_| ())
            .map_err(|source| sqlite(self.path(), source))
    }

    /// Forgets a device. Whether there was one.
    pub fn delete_device(&self, id: &str) -> Result<bool, StateError> {
        self.conn()
            .execute("DELETE FROM devices WHERE id = ?1", params![id])
            .map(|n| n > 0)
            .map_err(|source| sqlite(self.path(), source))
    }

    /// Every device, by id.
    pub fn devices(&self) -> Result<Vec<NotifiedDevice>, StateError> {
        let rows: Vec<(String, String)> = self
            .conn()
            .prepare("SELECT id, address FROM devices ORDER BY id")
            .and_then(|mut s| {
                s.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
                    .and_then(Iterator::collect)
            })
            .map_err(|source| sqlite(self.path(), source))?;
        rows.into_iter()
            .map(|(id, address)| match serde_json::from_str(&address) {
                Ok(address) => Ok(NotifiedDevice { id, address }),
                Err(e) => Err(self.device_encoding(&id, e)),
            })
            .collect()
    }

    /// A device shows `session`'s notification made at `at`.
    pub fn put_open_notification(&self, session: SessionKey, at: u64) -> Result<(), StateError> {
        self.conn()
            .execute(
                "INSERT INTO open_notifications (session, at) VALUES (?1, ?2) \
                 ON CONFLICT (session) DO UPDATE SET at = max(at, ?2)",
                params![session as i64, at as i64],
            )
            .map(|_| ())
            .map_err(|source| sqlite(self.path(), source))
    }

    /// The user dealt with `session`: when its notification was made, if a device shows one.
    pub fn take_open_notification(&self, session: SessionKey) -> Result<Option<u64>, StateError> {
        self.conn()
            .query_row(
                "DELETE FROM open_notifications WHERE session = ?1 RETURNING at",
                params![session as i64],
                |row| row.get::<_, i64>(0),
            )
            .optional()
            .map(|at| at.map(|at| at as u64))
            .map_err(|source| sqlite(self.path(), source))
    }

    /// The sessions whose notification the user hasn't dealt with.
    pub fn open_notifications(&self) -> Result<Vec<SessionKey>, StateError> {
        self.conn()
            .prepare("SELECT session FROM open_notifications ORDER BY session")
            .and_then(|mut s| {
                s.query_map([], |row| row.get::<_, i64>(0).map(|key| key as SessionKey))
                    .and_then(Iterator::collect)
            })
            .map_err(|source| sqlite(self.path(), source))
    }

    fn device_encoding(&self, id: &str, e: serde_json::Error) -> StateError {
        StateError::Encoding {
            path: self.path().to_path_buf(),
            reason: format!("device {id}: {e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notifications::relay::Environment;

    #[test]
    fn open_notifications_outlive_the_daemon_until_taken() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("piton.db");
        let state = State::open(&path).unwrap();
        state.put_open_notification(7, 100).unwrap();
        state.put_open_notification(7, 90).unwrap();
        state.put_open_notification(8, 50).unwrap();
        drop(state);
        let state = State::open(&path).unwrap();
        assert_eq!(state.open_notifications().unwrap(), [7, 8]);
        assert_eq!(state.take_open_notification(7).unwrap(), Some(100), "the newest");
        assert_eq!(state.take_open_notification(7).unwrap(), None);
        assert_eq!(state.open_notifications().unwrap(), [8]);
    }

    #[test]
    fn devices_are_put_replaced_and_removed() {
        let dir = tempfile::tempdir().unwrap();
        let state = State::open(&dir.path().join("piton.db")).unwrap();
        let device = |id: &str, token: &str| NotifiedDevice {
            id: id.into(),
            address: Address {
                token: token.into(),
                topic: "com.x".into(),
                environment: Environment::Production,
            },
        };
        state.put_device(&device("a", "01"), 1).unwrap();
        state.put_device(&device("b", "02"), 1).unwrap();
        state.put_device(&device("a", "03"), 2).unwrap();
        assert_eq!(state.devices().unwrap(), [device("a", "03"), device("b", "02")]);
        state.put_device(&device("c", "02"), 3).unwrap();
        assert_eq!(
            state.devices().unwrap(),
            [device("a", "03"), device("c", "02")],
            "installed again: one push, not two"
        );
        assert!(state.delete_device("a").unwrap() && !state.delete_device("a").unwrap());
    }
}
