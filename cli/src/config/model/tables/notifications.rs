//! `[notifications]` in the host file: push notifications to the user's devices. What a Mac app shows by itself needs no
//! configuration.

use serde::{Deserialize, Serialize};

use super::nearer;
use crate::notifications::PushDelivery;

/// `[notifications]`: how Piton tells you that a session needs you. An open Mac app does by itself, unless push does.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NotificationsTable {
    /// Push notifications to all your devices, also while Piton is closed there.
    #[serde(default, skip_serializing_if = "PushTable::is_empty")]
    pub push: PushTable,
}

/// `[notifications.push]`: notifications sent to your devices through a relay and Apple, which their text passes.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PushTable {
    /// Whether your devices, Macs included, get push notifications. Off unless you turn it on; it also needs `relay`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// The address of the relay push notifications are sent to, which hands them to Apple (`https://…`; plain `http` only
    /// on this Mac). Unset: none are pushed, though `enabled` is on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay: Option<String>,
}

impl PushTable {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

impl NotificationsTable {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    pub fn merge(&mut self, n: Self) {
        nearer(&mut self.push.enabled, n.push.enabled);
        nearer(&mut self.push.relay, n.push.relay);
    }

    pub fn push(self) -> PushDelivery {
        match (self.push.enabled.unwrap_or(false), self.push.relay) {
            (false, _) => PushDelivery::Off,
            (true, None) => PushDelivery::NoRelay,
            (true, Some(relay)) => PushDelivery::Relay(relay),
        }
    }

    pub fn check(&self) -> Result<(), String> {
        match &self.push.relay {
            Some(url) if !crate::notifications::relay::valid_url(url) => Err(format!(
                "notifications.push.relay: {url:?} isn't an https address (or http on this Mac)"
            )),
            Some(_) | None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(push: &str) -> NotificationsTable {
        toml::from_str(&format!("[push]\n{push}")).unwrap()
    }

    #[test]
    fn only_an_opt_in_with_an_address_pushes() {
        let push = |text: &str| table(text).push();
        assert_eq!(push(""), PushDelivery::Off);
        assert_eq!(
            push("relay = \"https://r\"\n"),
            PushDelivery::Off,
            "an address alone isn't an opt-in"
        );
        assert_eq!(push("enabled = false\nrelay = \"https://r\"\n"), PushDelivery::Off);
        assert_eq!(push("enabled = true\n"), PushDelivery::NoRelay);
        assert_eq!(
            push("enabled = true\nrelay = \"https://r\"\n"),
            PushDelivery::Relay("https://r".into())
        );
    }

    #[test]
    fn the_relay_is_an_address() {
        assert_eq!(table("relay = \"https://relay.example.com\"\n").check(), Ok(()));
        assert_eq!(table("").check(), Ok(()));
        let plain = table("relay = \"http://relay.example.com\"\n").check();
        assert!(plain.unwrap_err().contains("notifications.push.relay"));
    }
}
