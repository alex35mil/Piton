//! `[notifications]` in the host file: where notifications for the user's devices go.

use serde::{Deserialize, Serialize};

use super::nearer;

/// `[notifications]`: how Piton tells your iPhone and iPad that a session needs you.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NotificationsTable {
    /// The address of the relay notifications are sent to, which hands them to Apple (`https://…`; plain `http` only on
    /// this Mac). Unset: none are sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay: Option<String>,
}

impl NotificationsTable {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    pub fn merge(&mut self, n: Self) {
        nearer(&mut self.relay, n.relay);
    }

    pub fn check(&self) -> Result<(), String> {
        match &self.relay {
            Some(url) if !crate::notifications::relay::valid_url(url) => Err(format!(
                "notifications.relay: {url:?} isn't an https address (or http on this Mac)"
            )),
            Some(_) | None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_relay_is_an_address() {
        let table = |text: &str| toml::from_str::<NotificationsTable>(text).unwrap();
        assert_eq!(table("relay = \"https://relay.example.com\"\n").check(), Ok(()));
        assert_eq!(table("").check(), Ok(()));
        let plain = table("relay = \"http://relay.example.com\"\n").check();
        assert!(plain.unwrap_err().contains("notifications.relay"));
    }
}
