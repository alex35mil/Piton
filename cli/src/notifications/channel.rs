//! Where notifications go: the channels the host file sets up, and reading their keys. Apple's push service is the only
//! one so far.

use std::{path::PathBuf, sync::Arc, time::Duration};

use super::apns::{Address, Answer, Client, Environment, Key, KeySource, NotAKey, Push};
use crate::{
    launch::fnox::{FnoxError, Runner},
    session::lock,
};

/// How long fnox may take to resolve a key: a secret store that waits for a person answers no one here.
const FNOX_TIMEOUT: Duration = Duration::from_secs(30);

/// The channels' settings: `[notifications]` resolved.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChannelsConfig {
    /// For apps installed from a Mac.
    pub local: Option<Key>,
    /// For apps from TestFlight or the App Store.
    pub production: Option<Key>,
    /// Replaces Apple's service (`development.apns_url`): tests, in debug builds only.
    pub url: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum KeyError {
    #[error("can't read the push key {}: {source}", path.display())]
    Read { path: PathBuf, source: std::io::Error },
    #[error("the push key is fnox's secret {secret}, and fnox {why}")]
    NoFnox { secret: String, why: String },
    #[error("can't read the push key: {0}")]
    Fnox(#[from] FnoxError),
    #[error("can't read the push key: fnox didn't resolve {secret} within {}s", FNOX_TIMEOUT.as_secs())]
    TimedOut { secret: String },
    #[error(transparent)]
    NotAKey(#[from] NotAKey),
}

/// Reads the keys' text. fnox runs in Piton's global configuration folder: a `fnox.toml` there applies over fnox's own
/// global one, so the keys can be named where only Piton looks. A project's never does.
pub struct KeyReader {
    pub folder: PathBuf,
    /// fnox, or why there's none.
    pub fnox: Result<Runner, String>,
}

impl KeyReader {
    async fn read(&self, source: &KeySource) -> Result<String, KeyError> {
        match source {
            KeySource::File { path } => tokio::fs::read_to_string(path).await.map_err(|source| KeyError::Read {
                path: path.clone(),
                source,
            }),
            KeySource::Fnox { secret } => {
                let fnox = self.fnox.as_ref().map_err(|why| KeyError::NoFnox {
                    secret: secret.clone(),
                    why: why.clone(),
                })?;
                let text = tokio::time::timeout(FNOX_TIMEOUT, fnox.get(secret, &self.folder))
                    .await
                    .map_err(|_| KeyError::TimedOut { secret: secret.clone() })?;
                Ok(text?)
            }
        }
    }
}

/// What came of a push.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sending {
    /// Apple answered, or couldn't be reached.
    Answered(Answer),
    /// Nothing is sent to this device's environment now. The log says why, once per reason.
    Off,
}

/// One environment of Apple's service.
struct Service {
    environment: Environment,
    key: Option<Key>,
    url: Option<String>,
    /// Made with the key at the first push, and kept: the key stays in memory. One that couldn't be read is read again
    /// at the next push (a secret store that was locked or unreachable).
    client: tokio::sync::Mutex<Option<Arc<Client>>>,
    /// Why nothing was sent, as the log last said it.
    said: std::sync::Mutex<Option<String>>,
}

impl Service {
    fn new(environment: Environment, key: Option<&Key>, url: Option<&String>) -> Self {
        Self {
            environment,
            key: key.cloned(),
            url: url.cloned(),
            client: tokio::sync::Mutex::default(),
            said: std::sync::Mutex::default(),
        }
    }

    async fn client(&self, reader: &KeyReader) -> Option<Arc<Client>> {
        let Some(key) = &self.key else {
            self.say(match self.environment {
                Environment::Development => "apps installed from a Mac have no key ([notifications.apns.local])".into(),
                Environment::Production => {
                    "apps from TestFlight or the App Store have no key ([notifications.apns.production])".into()
                }
            });
            return None;
        };
        // Held while the key is read, so pushes at once read it once.
        let mut kept = self.client.lock().await;
        if let Some(client) = kept.as_ref() {
            return Some(client.clone());
        }
        let made = match reader.read(&key.source).await {
            Ok(pem) => Client::new(key, &pem, self.environment, self.url.as_deref()).map_err(KeyError::from),
            Err(e) => Err(e),
        };
        match made {
            Ok(client) => {
                let client = Arc::new(client);
                *kept = Some(client.clone());
                *lock(&self.said) = None;
                Some(client)
            }
            Err(e) => {
                self.say(e.to_string());
                None
            }
        }
    }

    fn say(&self, why: String) {
        let mut said = lock(&self.said);
        if said.as_ref() != Some(&why) {
            crate::log!("notifications: not sent: {why}");
            *said = Some(why);
        }
    }
}

/// The channels, with their keys and connections kept for the next notification.
pub struct Channels {
    reader: KeyReader,
    development: Service,
    production: Service,
}

impl Channels {
    pub fn new(config: &ChannelsConfig, reader: KeyReader) -> Self {
        let url = config.url.as_ref();
        Self {
            reader,
            development: Service::new(Environment::Development, config.local.as_ref(), url),
            production: Service::new(Environment::Production, config.production.as_ref(), url),
        }
    }

    pub async fn send(&self, to: &Address, push: &Push) -> Sending {
        let service = match to.environment {
            Environment::Development => &self.development,
            Environment::Production => &self.production,
        };
        match service.client(&self.reader).await {
            Some(client) => Sending::Answered(client.send(to, push).await),
            None => Sending::Off,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reader(fnox: Result<Runner, String>) -> KeyReader {
        KeyReader {
            folder: std::env::temp_dir(),
            fnox,
        }
    }

    /// An `fnox` that prints its last argument's "value", or refuses it.
    fn fake(dir: &std::path::Path) -> Runner {
        use std::os::unix::fs::PermissionsExt;
        let program = dir.join("fnox");
        std::fs::write(
            &program,
            "#!/bin/sh\nfor last; do :; done\n[ \"$last\" = KEY ] || { echo \"  × no secret $last\" >&2; exit 1; }\n\
             printf 'one\\ntwo\\n'\n",
        )
        .unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        Runner {
            program: crate::integrations::Program {
                program: program.to_string_lossy().into_owned(),
                args: Vec::new(),
            },
            env: [("PATH".to_string(), "/usr/bin:/bin".to_string())].into(),
        }
    }

    #[tokio::test]
    async fn keys_come_from_fnox_or_a_file_and_failures_name_the_secret_only() {
        let dir = tempfile::tempdir().unwrap();
        let fnox = |secret: &str| KeySource::Fnox { secret: secret.into() };
        let with = reader(Ok(fake(dir.path())));
        assert_eq!(with.read(&fnox("KEY")).await.unwrap(), "one\ntwo");
        let missing = with.read(&fnox("OTHER")).await.unwrap_err().to_string();
        assert!(missing.contains("no secret OTHER"), "{missing}");
        let off = reader(Err("isn't installed".into())).read(&fnox("KEY")).await;
        assert_eq!(
            off.unwrap_err().to_string(),
            "the push key is fnox's secret KEY, and fnox isn't installed"
        );
        let path = dir.path().join("k.p8");
        std::fs::write(&path, "text").unwrap();
        assert_eq!(with.read(&KeySource::File { path }).await.unwrap(), "text");
    }

    #[tokio::test]
    async fn a_key_that_is_none_is_refused_and_tried_again() {
        let dir = tempfile::tempdir().unwrap();
        let key = Key {
            team_id: "T".into(),
            key_id: "K".into(),
            source: KeySource::Fnox { secret: "KEY".into() },
        };
        let service = Service::new(Environment::Production, Some(&key), None);
        assert!(service.client(&reader(Ok(fake(dir.path())))).await.is_none());
        let said = lock(&service.said).clone().unwrap();
        assert_eq!(
            said, "fnox's secret KEY isn't an Apple push key (.p8)",
            "never its text"
        );
        assert!(service.client.lock().await.is_none(), "read again at the next push");
    }
}
