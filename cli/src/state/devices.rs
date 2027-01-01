//! The user's devices that take notifications (`devices`): each by the id its app made for itself, with where to reach
//! it.

use rusqlite::params;

use super::{StateError, db::State, sqlite};
use crate::notifications::relay::Address;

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
    fn devices_are_put_replaced_and_removed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("piton.db");
        let state = State::open(&path).unwrap();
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
        drop(state);
        let state = State::open(&path).unwrap();
        assert_eq!(state.devices().unwrap(), [device("c", "02")], "after a restart");
    }
}
