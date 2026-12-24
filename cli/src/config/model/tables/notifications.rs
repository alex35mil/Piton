//! `[notifications]` in the host file: the keys notifications are sent to the user's devices with.
//!
//! ```toml
//! [notifications.apns]
//! team_id = "ABCDE12345"
//! [notifications.apns.development]   # apps installed from a Mac
//! key_id = "ABC1234567"
//! key_file = "~/.local/state/piton/apns/AuthKey_ABC1234567.p8"
//! ```
//!
//! `[development.apns]` is Piton Dev's own key: `mise run dev` gives it to the dev daemon, and never these.

use std::path::Path;

use serde::{Deserialize, Serialize};

use super::nearer;
use crate::{
    config::model::paths::expand_home,
    notifications::{apns::Key, channel::ChannelsConfig},
};

/// `[notifications]`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NotificationsTable {
    /// Apple's push service, for the iPhone and the iPad.
    #[serde(default, skip_serializing_if = "ApnsTable::is_empty")]
    pub apns: ApnsTable,
}

/// `[notifications.apns]`: your keys for Apple's push service. An app gets notifications only when there's a key for
/// how it was installed.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApnsTable {
    /// Your Apple developer team's ID (10 characters).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_id: Option<String>,
    /// The key for apps installed from a Mac.
    #[serde(default, skip_serializing_if = "ApnsKeyTable::is_empty")]
    pub development: ApnsKeyTable,
    /// The key for apps installed from TestFlight.
    #[serde(default, skip_serializing_if = "ApnsKeyTable::is_empty")]
    pub production: ApnsKeyTable,
}

/// One push key from your Apple developer account.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApnsKeyTable {
    /// The key's ID (10 characters).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_id: Option<String>,
    /// The key's `.p8` file. Keep it in `~/.local/state/piton/apns/`, which no sandbox can read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_file: Option<String>,
}

/// `[development.apns]`: Piton Dev's push key, limited to that app, for `mise run dev`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DevApnsTable {
    /// Your Apple developer team's ID (10 characters).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_id: Option<String>,
    /// The key's ID (10 characters).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_id: Option<String>,
    /// The key's `.p8` file. Keep it in `~/.local/state/piton/apns/`, which no sandbox can read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_file: Option<String>,
}

macro_rules! is_empty {
    ($($ty:ty),*) => {$(
        impl $ty {
            pub fn is_empty(&self) -> bool {
                *self == Self::default()
            }
        }
    )*};
}
is_empty!(NotificationsTable, ApnsTable, ApnsKeyTable, DevApnsTable);

impl NotificationsTable {
    pub fn merge(&mut self, n: Self) {
        nearer(&mut self.apns.team_id, n.apns.team_id);
        self.apns.development.merge(n.apns.development);
        self.apns.production.merge(n.apns.production);
    }

    /// The channels these keys open; `url` replaces Apple's service. A key that lacks a part opens none.
    pub fn channels(&self, home: &Path, url: Option<String>) -> ChannelsConfig {
        let key = |table: &ApnsKeyTable| {
            Some(Key {
                team_id: self.apns.team_id.clone()?,
                key_id: table.key_id.clone()?,
                file: expand_home(table.key_file.as_ref()?, home),
            })
        };
        ChannelsConfig {
            development: key(&self.apns.development),
            production: key(&self.apns.production),
            url,
        }
    }
}

impl ApnsKeyTable {
    fn merge(&mut self, n: Self) {
        nearer(&mut self.key_id, n.key_id);
        nearer(&mut self.key_file, n.key_file);
    }
}

impl DevApnsTable {
    pub fn merge(&mut self, n: Self) {
        nearer(&mut self.team_id, n.team_id);
        nearer(&mut self.key_id, n.key_id);
        nearer(&mut self.key_file, n.key_file);
    }

    /// The dev instance's own `[notifications]`: this key alone.
    pub fn notifications(&self) -> NotificationsTable {
        NotificationsTable {
            apns: ApnsTable {
                team_id: self.team_id.clone(),
                development: ApnsKeyTable {
                    key_id: self.key_id.clone(),
                    key_file: self.key_file.clone(),
                },
                production: ApnsKeyTable::default(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_works_once_its_parts_are_there_from_either_file() {
        let mut table: NotificationsTable =
            toml::from_str("[apns]\nteam_id = \"T\"\n[apns.development]\nkey_id = \"K\"\n").unwrap();
        assert_eq!(table.channels(Path::new("/h"), None), ChannelsConfig::default());
        table.merge(toml::from_str("[apns.development]\nkey_file = \"~/k.p8\"\n").unwrap());
        let channels = table.channels(Path::new("/h"), None);
        assert_eq!(
            channels.development,
            Some(Key {
                team_id: "T".into(),
                key_id: "K".into(),
                file: "/h/k.p8".into()
            })
        );
        assert_eq!(channels.production, None);
    }

    #[test]
    fn piton_dev_gets_its_own_key_only() {
        let dev: DevApnsTable = toml::from_str("team_id = \"T\"\nkey_id = \"D\"\nkey_file = \"/k\"\n").unwrap();
        let table = dev.notifications();
        assert_eq!(table.apns.development.key_id.as_deref(), Some("D"));
        assert!(table.apns.production.is_empty());
        assert!(DevApnsTable::default().notifications().is_empty());
    }
}
