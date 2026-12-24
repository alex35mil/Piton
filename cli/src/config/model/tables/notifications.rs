//! `[notifications]` in the host file: where notifications for the user's devices go.

use serde::{Deserialize, Serialize};

use super::nearer;
use crate::notifications::Delivery;

/// `[notifications]`: how Piton tells your iPhone and iPad that a session needs you.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NotificationsTable {
    /// Whether your iPhone and iPad are notified. Off unless you turn it on; they also need `relay`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// The address of the relay notifications are sent to, which hands them to Apple (`https://…`; plain `http` only on
    /// this Mac). Unset: none are sent, though `enabled` is on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay: Option<String>,
}

impl NotificationsTable {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    pub fn merge(&mut self, n: Self) {
        nearer(&mut self.enabled, n.enabled);
        nearer(&mut self.relay, n.relay);
    }

    pub fn delivery(self) -> Delivery {
        match (self.enabled.unwrap_or(false), self.relay) {
            (false, _) => Delivery::Off,
            (true, None) => Delivery::NoRelay,
            (true, Some(relay)) => Delivery::Relay(relay),
        }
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
    fn only_an_opt_in_with_an_address_sends() {
        let delivery = |text: &str| toml::from_str::<NotificationsTable>(text).unwrap().delivery();
        assert_eq!(delivery(""), Delivery::Off);
        assert_eq!(
            delivery("relay = \"https://r\"\n"),
            Delivery::Off,
            "an address alone isn't an opt-in"
        );
        assert_eq!(delivery("enabled = false\nrelay = \"https://r\"\n"), Delivery::Off);
        assert_eq!(delivery("enabled = true\n"), Delivery::NoRelay);
        assert_eq!(
            delivery("enabled = true\nrelay = \"https://r\"\n"),
            Delivery::Relay("https://r".into())
        );
    }

    #[test]
    fn the_relay_is_an_address() {
        let table = |text: &str| toml::from_str::<NotificationsTable>(text).unwrap();
        assert_eq!(table("relay = \"https://relay.example.com\"\n").check(), Ok(()));
        assert_eq!(table("").check(), Ok(()));
        let plain = table("relay = \"http://relay.example.com\"\n").check();
        assert!(plain.unwrap_err().contains("notifications.relay"));
    }
}
