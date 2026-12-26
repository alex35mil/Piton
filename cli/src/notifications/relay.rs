//! The relay: the one address the daemon sends every notification to. It has its app's key and
//! talks to Apple (`relay/` in the repository); the daemon has neither. This is its interface, mirrored from
//! `relay/src/request.ts`.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::Notification;
use crate::session::SessionKey;

const TIMEOUT: Duration = Duration::from_secs(30);

/// Which of Apple's two services a device's token is for: how its app was installed decides. The app says it; the daemon
/// only passes it on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Environment {
    Development,
    Production,
}

/// Where a device's app is reached, as the app says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Address {
    /// Hexadecimal.
    pub token: String,
    /// The app's bundle ID.
    pub topic: String,
    pub environment: Environment,
}

impl Address {
    /// Whether the relay would take it.
    pub fn valid(&self) -> bool {
        let topic = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-');
        (1..=200).contains(&self.token.len())
            && self.token.bytes().all(|b| b.is_ascii_hexdigit())
            && (1..=200).contains(&self.topic.len())
            && self.topic.chars().all(topic)
    }
}

/// What goes to a device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Push {
    Show(Box<Notification>),
    /// The user dealt with `session` elsewhere: the app removes its notifications sent up to `at`.
    Handled {
        host: String,
        session: SessionKey,
        at: u64,
    },
}

/// What came of a push.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum Answer {
    Sent,
    /// The device's token is no good any more: forget the device.
    Gone {
        reason: String,
    },
    /// Worth another try soon: the network, or too many at once.
    Busy {
        reason: String,
    },
    /// Apple's side failed: it asks for a pause of 15 minutes.
    Down {
        reason: String,
    },
    /// Refused for a reason another try won't change.
    Refused {
        reason: String,
    },
}

/// Whether `url` can be a relay's address: `https`, or plain `http` on this Mac, since a notification's text crosses it.
pub fn valid_url(url: &str) -> bool {
    match reqwest::Url::parse(url) {
        Ok(url) => match url.scheme() {
            "https" => url.has_host(),
            "http" => matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]")),
            _ => false,
        },
        Err(_) => false,
    }
}

pub fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(TIMEOUT)
        .no_proxy()
        .user_agent(concat!("piton/", env!("CARGO_PKG_VERSION")))
        .build()
        .expect("a client with these options builds")
}

/// Sends `push` for the device at `to` through the relay at `url`, with the number for the app's icon.
pub async fn send(http: &reqwest::Client, url: &str, to: &Address, push: &Push, badge: usize) -> Answer {
    #[derive(Serialize)]
    struct Request<'a> {
        to: &'a Address,
        push: &'a Push,
        badge: usize,
    }
    let url = format!("{}/v1/push", url.trim_end_matches('/'));
    let unreachable = |e: reqwest::Error| Answer::Busy {
        reason: format!("the relay can't be reached: {}", e.without_url()),
    };
    let response = match http.post(url).json(&Request { to, push, badge }).send().await {
        Ok(response) => response,
        Err(e) => return unreachable(e),
    };
    let status = response.status();
    match status.as_u16() {
        200 => response.json().await.unwrap_or_else(|_| Answer::Refused {
            reason: "the relay's answer isn't one".into(),
        }),
        429 | 500..=599 => Answer::Busy {
            reason: format!("the relay answered HTTP {}", status.as_u16()),
        },
        _ => Answer::Refused {
            reason: format!("the relay answered HTTP {}", status.as_u16()),
        },
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::notifications::{Action, Message};

    #[test]
    fn pushes_have_the_relay_s_shape() {
        let show = Push::Show(Box::new(Notification {
            host: "h1".into(),
            session: 7,
            chat: None,
            at: 5,
            title: "Fix the login".into(),
            subtitle: "app · #12".into(),
            message: Message {
                body: "Push it?".into(),
                action: Action::Approve { question: "q1".into() },
            },
        }));
        assert_eq!(
            serde_json::to_value(show).unwrap(),
            json!({
                "kind": "show", "host": "h1", "session": 7, "chat": null, "at": 5, "title": "Fix the login",
                "subtitle": "app · #12", "body": "Push it?", "action": {"kind": "approve", "question": "q1"}
            })
        );
        let handled = Push::Handled {
            host: "h1".into(),
            session: 7,
            at: 9,
        };
        assert_eq!(
            serde_json::to_value(handled).unwrap(),
            json!({"kind": "handled", "host": "h1", "session": 7, "at": 9})
        );
    }

    #[test]
    fn answers_parse() {
        let parse = |v| serde_json::from_value::<Answer>(v).unwrap();
        assert_eq!(parse(json!({"result": "sent"})), Answer::Sent);
        assert_eq!(
            parse(json!({"result": "gone", "reason": "Unregistered"})),
            Answer::Gone {
                reason: "Unregistered".into()
            }
        );
    }

    #[test]
    fn a_relay_elsewhere_needs_https() {
        for good in [
            "https://relay.example.com",
            "http://127.0.0.1:7359",
            "http://localhost:1",
        ] {
            assert!(valid_url(good), "{good}");
        }
        for bad in ["http://relay.example.com", "relay.example.com", "ftp://x", ""] {
            assert!(!valid_url(bad), "{bad}");
        }
    }

    #[test]
    fn addresses_are_only_what_a_request_can_carry() {
        let address = |token: &str, topic: &str| Address {
            token: token.into(),
            topic: topic.into(),
            environment: Environment::Development,
        };
        assert!(address("a1B2", "com.x.app-dev").valid());
        for (token, topic) in [("", "a"), ("a1/../b", "a"), ("a1", ""), ("a1", "a\nb")] {
            assert!(!address(token, topic).valid(), "{token:?} {topic:?}");
        }
    }
}
