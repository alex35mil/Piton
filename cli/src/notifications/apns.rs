//! Apple's push service (APNs): one HTTP/2 POST per notification and device, authorized by a token this host signs with
//! the user's key. The rules are Apple's ("Sending notification requests to APNs", "Establishing a token-based
//! connection to APNs", "Handling notification responses from APNs").

use std::{path::PathBuf, sync::Mutex, time::Duration};

use aws_lc_rs::{
    rand::SystemRandom,
    signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Action, Notification};
use crate::session::{SessionKey, lock};

/// How long a provider token is used: Apple refuses one older than an hour, and a new one more than every 20 minutes.
const TOKEN_LIFE: Duration = Duration::from_secs(50 * 60);
/// How long an undelivered notification is worth keeping for a device that's off.
const EXPIRY: Duration = Duration::from_secs(60 * 60);
const TIMEOUT: Duration = Duration::from_secs(20);
/// Apple's limit on a payload, in bytes.
const PAYLOAD_MAX: usize = 4096;

/// Which of Apple's two services a device's token is for: the app's build decides.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Environment {
    /// Built and installed from a Mac.
    Development,
    /// TestFlight.
    Production,
}

impl Environment {
    fn url(self) -> &'static str {
        match self {
            Environment::Development => "https://api.sandbox.push.apple.com",
            Environment::Production => "https://api.push.apple.com",
        }
    }
}

/// A device's place at Apple: its token, for one app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Address {
    /// Hexadecimal, as Apple's URLs take it.
    pub token: String,
    /// The app's bundle ID.
    pub topic: String,
    pub environment: Environment,
}

impl Address {
    /// Whether it can go in a request: its parts end up in a URL and a header.
    pub fn valid(&self) -> bool {
        let topic = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-');
        (1..=200).contains(&self.token.len())
            && self.token.bytes().all(|b| b.is_ascii_hexdigit())
            && (1..=200).contains(&self.topic.len())
            && self.topic.chars().all(topic)
    }
}

/// The user's signing key, as the host file names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Key {
    pub team_id: String,
    pub key_id: String,
    pub source: KeySource,
}

/// Where the key itself is: the text of Apple's `.p8` file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeySource {
    /// A secret fnox resolves in `folder`, whose fnox files name it (1Password, the keychain): never on disk.
    Fnox {
        secret: String,
        folder: PathBuf,
    },
    File {
        path: PathBuf,
    },
}

impl std::fmt::Display for KeySource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            KeySource::Fnox { secret, .. } => write!(f, "fnox's secret {secret}"),
            KeySource::File { path } => write!(f, "{}", path.display()),
        }
    }
}

/// The key's text isn't an Apple push key. Never says the text.
#[derive(Debug, thiserror::Error)]
#[error("{0} isn't an Apple push key (.p8)")]
pub struct NotAKey(pub KeySource);

/// What goes to a device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Push {
    Show(Box<Notification>),
    /// The user dealt with `session` elsewhere: the app removes its notifications sent up to `at`.
    Handled {
        host: String,
        session: SessionKey,
        at: u64,
    },
}

/// What came of a request.
#[derive(Debug, Clone, PartialEq, Eq)]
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

pub struct Client {
    key_id: String,
    team_id: String,
    pair: EcdsaKeyPair,
    /// The provider token in use, and when it was signed (Unix seconds).
    token: Mutex<Option<(String, u64)>>,
    http: reqwest::Client,
    url: String,
}

impl Client {
    /// `pem` is the key's text. `url` replaces Apple's service (tests); plain `http` there speaks HTTP/2 without TLS.
    pub fn new(key: &Key, pem: &str, environment: Environment, url: Option<&str>) -> Result<Self, NotAKey> {
        let format = || NotAKey(key.source.clone());
        // Between its two marks, whatever a secret store did to its line breaks.
        let body = pem
            .split_once("-----BEGIN PRIVATE KEY-----")
            .and_then(|(_, rest)| rest.split_once("-----END PRIVATE KEY-----"))
            .map(|(body, _)| body.split_whitespace().collect::<String>())
            .ok_or_else(format)?;
        let der = base64::engine::general_purpose::STANDARD
            .decode(body)
            .map_err(|_| format())?;
        let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &der).map_err(|_| format())?;
        let http = reqwest::Client::builder().timeout(TIMEOUT).no_proxy();
        let http = match url {
            Some(url) if url.starts_with("http://") => http.http2_prior_knowledge(),
            Some(_) | None => http,
        };
        Ok(Self {
            key_id: key.key_id.clone(),
            team_id: key.team_id.clone(),
            pair,
            token: Mutex::new(None),
            http: http.build().expect("a client with these options builds"),
            url: url.unwrap_or(environment.url()).trim_end_matches('/').to_string(),
        })
    }

    /// The provider token at `now` (Unix seconds): the one in use until it's [`TOKEN_LIFE`] old.
    fn token(&self, now: u64) -> String {
        let mut token = lock(&self.token);
        if let Some((token, at)) = token.as_ref()
            && now.saturating_sub(*at) < TOKEN_LIFE.as_secs()
        {
            return token.clone();
        }
        let part = |value: Value| URL_SAFE_NO_PAD.encode(value.to_string());
        let head = part(json!({"alg": "ES256", "kid": self.key_id}));
        let signed = format!("{head}.{}", part(json!({"iss": self.team_id, "iat": now})));
        let signature = self
            .pair
            .sign(&SystemRandom::new(), signed.as_bytes())
            .expect("signing with a loaded key");
        let made = format!("{signed}.{}", URL_SAFE_NO_PAD.encode(signature.as_ref()));
        *token = Some((made.clone(), now));
        made
    }

    pub async fn send(&self, to: &Address, push: &Push) -> Answer {
        let now = crate::session::now_ms() / 1000;
        let (kind, priority) = match push {
            Push::Show(_) => ("alert", "10"),
            // Apple refuses a background push with another priority.
            Push::Handled { .. } => ("background", "5"),
        };
        let mut request = self
            .http
            .post(format!("{}/3/device/{}", self.url, to.token))
            .bearer_auth(self.token(now))
            .header("apns-topic", &to.topic)
            .header("apns-push-type", kind)
            .header("apns-priority", priority)
            .header("apns-expiration", (now + EXPIRY.as_secs()).to_string());
        if let Push::Show(notification) = push {
            // A session's newest notification replaces the one before it.
            request = request.header("apns-collapse-id", format!("session-{}", notification.session));
        }
        match request.body(payload(push)).send().await {
            Ok(response) => {
                let status = response.status().as_u16();
                let reason = response
                    .json::<Value>()
                    .await
                    .ok()
                    .and_then(|body| body.get("reason").and_then(Value::as_str).map(str::to_string))
                    .unwrap_or_default();
                answer(status, &reason)
            }
            // Without the URL: it has the device's token.
            Err(e) => Answer::Busy {
                reason: e.without_url().to_string(),
            },
        }
    }
}

/// What Apple's status and `reason` come to.
fn answer(status: u16, reason: &str) -> Answer {
    let said = match reason.is_empty() {
        true => format!("HTTP {status}"),
        false => format!("{reason} (HTTP {status})"),
    };
    match (status, reason) {
        (200, _) => Answer::Sent,
        (410, _) | (400, "BadDeviceToken" | "DeviceTokenNotForTopic") => Answer::Gone { reason: said },
        (429, _) => Answer::Busy { reason: said },
        (500..=599, _) => Answer::Down { reason: said },
        (_, _) => Answer::Refused { reason: said },
    }
}

/// The category the app registered an action's buttons under.
fn category(action: &Action) -> &'static str {
    match action {
        Action::Reply => "reply",
        Action::Answer { .. } => "answer",
        Action::Confirm { .. } => "confirm",
        Action::Open => "open",
    }
}

/// The request's body, within Apple's limit: a body text too long in bytes gives way.
fn payload(push: &Push) -> String {
    match push {
        Push::Show(notification) => {
            let mut body = notification.message.body.clone();
            loop {
                let text = shown(notification, &body);
                let over = text.len().saturating_sub(PAYLOAD_MAX);
                if over == 0 || body.is_empty() {
                    return text;
                }
                // A character may be longer in JSON than here (escapes), never shorter: this removes at most what's
                // over, and may take a few rounds.
                let keep = body.len().saturating_sub((over / 6).max(4));
                let keep = (0..=keep).rev().find(|at| body.is_char_boundary(*at)).unwrap_or(0);
                body.truncate(keep);
            }
        }
        Push::Handled { host, session, at } => json!({
            "aps": {"content-available": 1},
            "piton": {"kind": "handled", "host": host, "session": session, "at": at},
        })
        .to_string(),
    }
}

fn shown(notification: &Notification, body: &str) -> String {
    json!({
        "aps": {
            "alert": {"title": notification.title, "subtitle": notification.subtitle, "body": body},
            "sound": "default",
            "category": category(&notification.message.action),
            "thread-id": format!("session-{}", notification.session),
        },
        "piton": {
            "kind": "show",
            "host": notification.host,
            "session": notification.session,
            "chat": notification.chat,
            "at": notification.at,
            "action": notification.message.action,
        },
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED, KeyPair, UnparsedPublicKey};

    use super::*;
    use crate::notifications::Message;

    fn key() -> Key {
        Key {
            team_id: "TEAM".into(),
            key_id: "KEY".into(),
            source: KeySource::Fnox {
                secret: "APNS".into(),
                folder: "/p".into(),
            },
        }
    }

    /// A key's text as Apple gives it, its lines joined by `newline`.
    fn pem(newline: &str) -> String {
        let der = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new()).unwrap();
        let body = base64::engine::general_purpose::STANDARD.encode(der.as_ref());
        let lines: Vec<&str> = body
            .as_bytes()
            .chunks(64)
            .map(|c| std::str::from_utf8(c).unwrap())
            .collect();
        [
            "-----BEGIN PRIVATE KEY-----",
            &lines.join(newline),
            "-----END PRIVATE KEY-----",
        ]
        .join(newline)
    }

    /// A client, and its key's public half.
    fn client() -> (Client, Vec<u8>) {
        let client = Client::new(&key(), &pem("\n"), Environment::Development, None).unwrap();
        let public = client.pair.public_key().as_ref().to_vec();
        (client, public)
    }

    fn notification(body: &str) -> Notification {
        Notification {
            host: "h1".into(),
            session: 7,
            chat: None,
            at: 5,
            title: "Fix the login".into(),
            subtitle: "app · #12".into(),
            message: Message {
                body: body.into(),
                action: Action::Answer { dialog: "d1".into() },
            },
        }
    }

    #[test]
    fn the_provider_token_is_signed_and_renewed_before_apple_refuses_it() {
        let (client, public) = client();
        let token = client.token(1_000);
        let (signed, signature) = token.rsplit_once('.').unwrap();
        UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, &public)
            .verify(signed.as_bytes(), &URL_SAFE_NO_PAD.decode(signature).unwrap())
            .unwrap();
        let parts: Vec<Value> = signed
            .split('.')
            .map(|p| serde_json::from_slice(&URL_SAFE_NO_PAD.decode(p).unwrap()).unwrap())
            .collect();
        assert_eq!(parts[0], json!({"alg": "ES256", "kid": "KEY"}));
        assert_eq!(parts[1], json!({"iss": "TEAM", "iat": 1_000}));
        assert_eq!(client.token(1_000 + TOKEN_LIFE.as_secs() - 1), token);
        assert_ne!(client.token(1_000 + TOKEN_LIFE.as_secs()), token);
    }

    #[test]
    fn a_key_is_read_whatever_its_line_breaks_became_and_other_text_is_refused() {
        let new = |pem: &str| Client::new(&key(), pem, Environment::Production, None);
        for newline in ["\n", "\r\n", " "] {
            assert!(new(&pem(newline)).is_ok(), "{newline:?}");
        }
        for text in [
            "",
            "hello",
            "-----BEGIN PRIVATE KEY-----\naGk=\n-----END PRIVATE KEY-----",
        ] {
            let refused = new(text).err().unwrap().to_string();
            assert_eq!(refused, "fnox's secret APNS isn't an Apple push key (.p8)");
        }
    }

    #[test]
    fn payloads_carry_what_the_app_acts_on_and_fit() {
        let sent: Value = serde_json::from_str(&payload(&Push::Show(Box::new(notification("Name?"))))).unwrap();
        assert_eq!(sent["aps"]["alert"]["body"], "Name?");
        assert_eq!(sent["aps"]["category"], "answer");
        assert_eq!(sent["piton"]["action"], json!({"kind": "answer", "dialog": "d1"}));
        assert_eq!(
            (&sent["piton"]["host"], &sent["piton"]["session"]),
            (&json!("h1"), &json!(7))
        );
        // 1,000 characters of 4 bytes, and ones JSON escapes to 6.
        for wide in ["🙂", "\u{1}"] {
            let text = payload(&Push::Show(Box::new(notification(&wide.repeat(1_000)))));
            assert!((3_500..=PAYLOAD_MAX).contains(&text.len()), "{}", text.len());
        }
        let handled: Value = serde_json::from_str(&payload(&Push::Handled {
            host: "h1".into(),
            session: 7,
            at: 9,
        }))
        .unwrap();
        assert_eq!(handled["aps"], json!({"content-available": 1}), "nothing that shows");
    }

    #[test]
    fn answers_say_what_to_do_next() {
        assert_eq!(answer(200, ""), Answer::Sent);
        for (status, reason) in [
            (410, "Unregistered"),
            (400, "BadDeviceToken"),
            (400, "DeviceTokenNotForTopic"),
        ] {
            assert!(matches!(answer(status, reason), Answer::Gone { .. }), "{reason}");
        }
        assert!(matches!(answer(429, "TooManyRequests"), Answer::Busy { .. }));
        assert!(matches!(answer(503, "Shutdown"), Answer::Down { .. }));
        assert_eq!(
            answer(403, "InvalidProviderToken"),
            Answer::Refused {
                reason: "InvalidProviderToken (HTTP 403)".into()
            }
        );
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
