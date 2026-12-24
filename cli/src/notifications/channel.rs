//! Where notifications go: the channels the host file sets up. Apple's push service is the only one so far.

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
    /// It sends nothing, and why.
    Off(String),
}

impl Service {
    fn new(key: Option<&Key>, environment: Environment, url: Option<&str>) -> Self {
        let name = environment.name();
        let Some(key) = key else {
            return Service::Off(format!("no key in [notifications.apns.{name}]"));
        };
        match Client::new(key, environment, url) {
            Ok(client) => Service::Ready(Box::new(client)),
            Err(e) => {
                crate::log!("notifications: no {name} pushes: {e}");
                Service::Off(e.to_string())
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
    /// Reads the keys `config` names. A key that can't be used is logged, and its environment sends nothing.
    pub fn new(config: &ChannelsConfig) -> Self {
        let url = config.url.as_deref();
        Self {
            development: Service::new(config.development.as_ref(), Environment::Development, url),
            production: Service::new(config.production.as_ref(), Environment::Production, url),
        }
    }

    pub async fn send(&self, to: &Address, push: &Push) -> Answer {
        let service = match to.environment {
            Environment::Development => &self.development,
            Environment::Production => &self.production,
        };
        match service {
            Service::Ready(client) => client.send(to, push).await,
            Service::Off(reason) => Answer::Refused { reason: reason.clone() },
        }
    }
}
