//! Where notifications go: the channels the host file sets up. Apple's push service is the only one so far.

use std::sync::atomic::{AtomicBool, Ordering};

use super::apns::{Address, Answer, Client, Environment, Key, Push};

/// The channels' settings: `[notifications]` resolved.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChannelsConfig {
    pub development: Option<Key>,
    pub production: Option<Key>,
    /// Replaces Apple's service (`development.apns_url`): tests, in debug builds only.
    pub url: Option<String>,
}

/// One environment of Apple's service.
enum Service {
    Ready(Box<Client>),
    /// It sends nothing: no key, or one that can't be used. `said`: the log has it already.
    Off {
        reason: String,
        said: AtomicBool,
    },
}

/// What came of a push.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sending {
    /// Apple answered, or couldn't be reached.
    Answered(Answer),
    /// Nothing is sent to this device's environment. The log says why, once.
    Off,
}

impl Service {
    fn new(key: Option<&Key>, environment: Environment, url: Option<&str>) -> Self {
        let name = environment.name();
        let Some(key) = key else {
            return Service::off(format!("no {name} key ([notifications.apns.{name}])"));
        };
        match Client::new(key, environment, url) {
            Ok(client) => Service::Ready(Box::new(client)),
            Err(e) => Service::off(e.to_string()),
        }
    }

    fn off(reason: String) -> Self {
        Service::Off {
            reason,
            said: AtomicBool::new(false),
        }
    }

    async fn send(&self, to: &Address, push: &Push) -> Sending {
        match self {
            Service::Ready(client) => Sending::Answered(client.send(to, push).await),
            Service::Off { reason, said } => {
                if !said.swap(true, Ordering::Relaxed) {
                    crate::log!("notifications: a device gets none: {reason}");
                }
                Sending::Off
            }
        }
    }
}

/// The channels, with their connections kept for the next notification.
pub struct Channels {
    development: Service,
    production: Service,
}

impl Channels {
    /// Reads the keys `config` names. An environment without one that works sends nothing.
    pub fn new(config: &ChannelsConfig) -> Self {
        let url = config.url.as_deref();
        Self {
            development: Service::new(config.development.as_ref(), Environment::Development, url),
            production: Service::new(config.production.as_ref(), Environment::Production, url),
        }
    }

    pub async fn send(&self, to: &Address, push: &Push) -> Sending {
        match to.environment {
            Environment::Development => self.development.send(to, push).await,
            Environment::Production => self.production.send(to, push).await,
        }
    }
}
