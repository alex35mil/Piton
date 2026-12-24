//! `[notifications]` in the host file: the keys notifications are sent to the user's devices with.
//!
//! ```toml
//! [notifications.apns]
//! team_id = "ABCDE12345"
//! [notifications.apns.local]         # apps installed from a Mac
//! key_id = "ABC1234567"
//! key_secret = "PITON_LOCAL_APNS_KEY"  # fnox's secret with the key, or `key_file` with its path
//! ```
//!
//! `[development.apns]` is Piton Dev's own key: `mise run dev` gives it to the dev daemon, and never these.

use std::path::Path;

use serde::{Deserialize, Serialize};

use super::nearer;
use crate::{
    config::model::paths::expand_home,
    notifications::{
        apns::{Key, KeySource},
        channel::ChannelsConfig,
    },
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
    /// The folder whose fnox files name the keys' secrets (`key_secret`), such as a project's. Your global fnox
    /// configuration applies there too. Unset: only the global one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fnox_folder: Option<String>,
    /// The key for apps installed from a Mac: one for Apple's sandbox environment.
    #[serde(default, skip_serializing_if = "ApnsKeyTable::is_empty")]
    pub local: ApnsKeyTable,
    /// The key for apps from TestFlight or the App Store: one for Apple's production environment.
    #[serde(default, skip_serializing_if = "ApnsKeyTable::is_empty")]
    pub production: ApnsKeyTable,
}

/// One push key from your Apple developer account: its ID, and where the key itself is (`key_secret` or `key_file`).
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApnsKeyTable {
    /// The key's ID (10 characters).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_id: Option<String>,
    /// The name of the fnox secret that holds the text of the key's `.p8` file, as `fnox_folder` finds it. The key stays
    /// in your secret store, and the daemon keeps it only in memory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_secret: Option<String>,
    /// Without fnox: the key's `.p8` file. Keep it in `~/.local/state/piton/apns/`, which no sandbox can read.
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
    /// The name of the fnox secret that holds the text of the key's `.p8` file, from the fnox files of the checkout
    /// `mise run dev` runs in, or your global fnox configuration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_secret: Option<String>,
    /// Without fnox: the key's `.p8` file. Keep it in `~/.local/state/piton/apns/`, which no sandbox can read.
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
        nearer(&mut self.apns.fnox_folder, n.apns.fnox_folder);
        self.apns.local.merge(n.apns.local);
        self.apns.production.merge(n.apns.production);
    }

    /// Keys with two places to read them from.
    pub fn check_merged(&self) -> Result<(), String> {
        self.apns.local.check("notifications.apns.local")?;
        self.apns.production.check("notifications.apns.production")
    }

    /// The channels these keys open; `url` replaces Apple's service. A key that lacks a part opens none.
    pub fn channels(&self, home: &Path, url: Option<String>) -> ChannelsConfig {
        let key = |table: &ApnsKeyTable| {
            Some(Key {
                team_id: self.apns.team_id.clone()?,
                key_id: table.key_id.clone()?,
                source: match (&table.key_secret, &table.key_file) {
                    (Some(secret), _) => KeySource::Fnox {
                        secret: secret.clone(),
                        folder: match &self.apns.fnox_folder {
                            Some(folder) => expand_home(folder, home),
                            None => home.to_path_buf(),
                        },
                    },
                    (None, Some(file)) => KeySource::File {
                        path: expand_home(file, home),
                    },
                    (None, None) => return None,
                },
            })
        };
        ChannelsConfig {
            local: key(&self.apns.local),
            production: key(&self.apns.production),
            url,
        }
    }
}

impl ApnsKeyTable {
    fn merge(&mut self, n: Self) {
        nearer(&mut self.key_id, n.key_id);
        nearer(&mut self.key_secret, n.key_secret);
        nearer(&mut self.key_file, n.key_file);
    }

    fn check(&self, table: &str) -> Result<(), String> {
        match (&self.key_secret, &self.key_file) {
            (Some(_), Some(_)) => Err(format!("{table}: set key_secret or key_file, not both")),
            (Some(_), None) | (None, Some(_)) | (None, None) => Ok(()),
        }
    }
}

impl DevApnsTable {
    pub fn merge(&mut self, n: Self) {
        nearer(&mut self.team_id, n.team_id);
        nearer(&mut self.key_id, n.key_id);
        nearer(&mut self.key_secret, n.key_secret);
        nearer(&mut self.key_file, n.key_file);
    }

    pub fn check_merged(&self) -> Result<(), String> {
        self.key().check("development.apns")
    }

    fn key(&self) -> ApnsKeyTable {
        ApnsKeyTable {
            key_id: self.key_id.clone(),
            key_secret: self.key_secret.clone(),
            key_file: self.key_file.clone(),
        }
    }

    /// The dev instance's own `[notifications]`: this key alone, its secret named by `checkout`'s fnox files. Piton Dev is
    /// only ever installed from a Mac.
    pub fn notifications(&self, checkout: &Path) -> NotificationsTable {
        if self.is_empty() {
            return NotificationsTable::default();
        }
        NotificationsTable {
            apns: ApnsTable {
                team_id: self.team_id.clone(),
                fnox_folder: Some(checkout.to_string_lossy().into_owned()),
                local: self.key(),
                production: ApnsKeyTable::default(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(text: &str) -> NotificationsTable {
        toml::from_str(text).unwrap()
    }

    #[test]
    fn a_key_works_once_its_parts_are_there_from_either_file() {
        let mut keys = table("[apns]\nteam_id = \"T\"\nfnox_folder = \"~/p\"\n[apns.local]\nkey_id = \"K\"\n");
        assert_eq!(keys.channels(Path::new("/h"), None), ChannelsConfig::default());
        keys.merge(table(
            "[apns.local]\nkey_secret = \"APNS\"\n[apns.production]\nkey_id = \"P\"\nkey_file = \"~/k.p8\"\n",
        ));
        let channels = keys.channels(Path::new("/h"), None);
        let key = |key_id: &str, source| {
            Some(Key {
                team_id: "T".into(),
                key_id: key_id.into(),
                source,
            })
        };
        let fnox = |folder: &str| KeySource::Fnox {
            secret: "APNS".into(),
            folder: folder.into(),
        };
        assert_eq!(channels.local, key("K", fnox("/h/p")));
        keys.apns.fnox_folder = None;
        let global = keys.channels(Path::new("/h"), None).local;
        assert_eq!(global, key("K", fnox("/h")), "the global configuration's");
        assert_eq!(
            channels.production,
            key("P", KeySource::File { path: "/h/k.p8".into() })
        );
    }

    #[test]
    fn a_key_has_one_place() {
        let both = table("[apns.production]\nkey_secret = \"A\"\nkey_file = \"/k\"\n");
        assert!(
            both.check_merged()
                .unwrap_err()
                .contains("notifications.apns.production")
        );
        assert_eq!(NotificationsTable::default().check_merged(), Ok(()));
        let dev: DevApnsTable = toml::from_str("key_secret = \"A\"\nkey_file = \"/k\"\n").unwrap();
        assert!(dev.check_merged().is_err());
    }

    #[test]
    fn piton_dev_gets_its_own_key_only() {
        let dev: DevApnsTable = toml::from_str("team_id = \"T\"\nkey_id = \"D\"\nkey_secret = \"S\"\n").unwrap();
        let table = dev.notifications(Path::new("/checkout"));
        assert_eq!(table.apns.fnox_folder.as_deref(), Some("/checkout"));
        assert_eq!(table.apns.local.key_secret.as_deref(), Some("S"));
        assert!(table.apns.production.is_empty());
        assert!(DevApnsTable::default().notifications(Path::new("/c")).is_empty());
    }
}
