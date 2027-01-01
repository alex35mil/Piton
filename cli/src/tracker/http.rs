//! GraphQL over HTTPS for the tracker readers: one POST per query, the credential in the `Authorization` header, a
//! timeout per request. The daemon talks to the API directly (no proxy from the environment), and follows no redirect: a
//! token goes to the server it's for and nowhere else.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use serde_json::Value;

use super::{
    credential::{Access, Secret},
    tokens::Token,
};

/// The status GitHub and Linear answer a token with that isn't valid.
const UNAUTHORIZED: u16 = 401;

/// How long one request may take.
pub const TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, thiserror::Error)]
pub enum HttpError {
    #[error("can't set up the HTTP client: {0}")]
    Client(String),
    #[error("request to {url} failed: {message}")]
    Request { url: String, message: String },
    #[error("{url} didn't answer within {}s", TIMEOUT.as_secs())]
    TimedOut { url: String },
    #[error("{url} refused the request (HTTP {status}): {message}")]
    Status { url: String, status: u16, message: String },
    #[error("{url} redirects to {to}; Piton doesn't follow it, since the token is only for the server that was asked")]
    Redirected { url: String, to: String },
    #[error("{url} returned errors: {message}")]
    GraphQl { url: String, message: String },
    #[error("{url} returned an unexpected response: {message}")]
    Shape { url: String, message: String },
}

/// How the credential goes in the header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Authorization {
    /// `Bearer <value>`: GitHub, and Linear OAuth tokens.
    Bearer,
    /// The value as is, a Linear API key, or with `Bearer` when that's refused, a Linear OAuth token.
    KeyOrBearer,
}

/// The token one client sends, and whether that very client was refused with it: others may send the same one.
#[derive(Debug)]
pub struct Sent {
    pub token: Arc<Token>,
    refused: AtomicBool,
}

impl Sent {
    fn refuse(&self) {
        self.token.refuse();
        self.refused.store(true, Ordering::Relaxed);
    }

    pub fn is_refused(&self) -> bool {
        self.refused.load(Ordering::Relaxed)
    }
}

/// A client of one service, for the token it was made with. In Piton it's made only from an [`Access`], so for GitHub from a
/// server the user agreed to, and a request can't name another address.
pub struct Client {
    http: reqwest::Client,
    sent: Arc<Sent>,
    endpoints: Endpoints,
}

/// Where the one service a client is for answers: its GraphQL endpoint, and GitHub's REST root (for the reads GraphQL has
/// no field for).
#[derive(Debug, Clone)]
struct Endpoints {
    graphql: String,
    rest: Option<String>,
}

impl From<&Access> for Endpoints {
    fn from(access: &Access) -> Self {
        match access {
            Access::GitHub(agreed) => Self {
                graphql: agreed.host().graphql(),
                rest: Some(agreed.host().rest()),
            },
            Access::Linear { .. } => Self {
                graphql: format!("https://{}/graphql", super::linear::HOST),
                rest: None,
            },
        }
    }
}

impl Client {
    pub fn new(access: &Access, token: Arc<Token>) -> Result<Self, HttpError> {
        let endpoints = Endpoints::from(access);
        #[cfg(test)]
        let endpoints = tests::stand_ins(endpoints);
        Self::at(endpoints, token)
    }

    pub fn sent(&self) -> &Arc<Sent> {
        &self.sent
    }

    fn secret(&self) -> &Secret {
        self.sent.token.secret()
    }

    /// A client of a stand-in: `at` turns the service's real addresses into its own.
    #[cfg(test)]
    pub fn stand_in(access: &Access, secret: Secret, at: impl Fn(&str) -> String) -> Self {
        let real = Endpoints::from(access);
        let endpoints = Endpoints {
            graphql: at(&real.graphql),
            rest: real.rest.as_deref().map(at),
        };
        Self::at(endpoints, Token::new(secret)).unwrap()
    }

    fn at(endpoints: Endpoints, token: Arc<Token>) -> Result<Self, HttpError> {
        let http = reqwest::Client::builder()
            .timeout(TIMEOUT)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(concat!("piton/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| HttpError::Client(e.to_string()))?;
        let sent = Arc::new(Sent {
            token,
            refused: AtomicBool::new(false),
        });
        Ok(Self { http, sent, endpoints })
    }

    /// Its service's GraphQL endpoint, for messages.
    pub fn graphql(&self) -> &str {
        &self.endpoints.graphql
    }

    /// POSTs `query` with `variables`: the `data` of a successful response. Every other one, GraphQL errors included, is
    /// an error.
    pub async fn data(&self, authorization: Authorization, query: &str, variables: Value) -> Result<Value, HttpError> {
        let (status, body) = self.send(authorization, query, variables).await?;
        read(self.graphql(), status, body)
    }

    /// POSTs a query whose top-level fields under `under` are aliases (`i0`, `i1`, …), one per thing read, and takes a
    /// partial answer: an alias that came back null with an error whose `path` names it is `missing` (deleted,
    /// transferred, or not visible), and the others' data is kept. Any other error fails the whole read, as
    /// [`Client::data`] does.
    pub async fn data_by_alias(
        &self,
        authorization: Authorization,
        query: &str,
        variables: Value,
        under: &[&str],
    ) -> Result<AliasedData, HttpError> {
        let (status, body) = self.send(authorization, query, variables).await?;
        read_aliased(self.graphql(), status, body, under)
    }

    async fn send(
        &self,
        authorization: Authorization,
        query: &str,
        variables: Value,
    ) -> Result<(u16, Value), HttpError> {
        let request = serde_json::json!({"query": query, "variables": variables});
        let secret = self.secret().expose();
        match authorization {
            Authorization::Bearer => {
                let answer = self.send_with(format!("Bearer {secret}"), &request).await?;
                self.look_at(answer.0);
                Ok(answer)
            }
            Authorization::KeyOrBearer => {
                let as_key = self.send_with(secret.to_string(), &request).await?;
                let (400 | UNAUTHORIZED) = as_key.0 else {
                    return Ok(as_key);
                };
                let as_bearer = self.send_with(format!("Bearer {secret}"), &request).await?;
                let (400 | UNAUTHORIZED) = as_bearer.0 else {
                    return Ok(as_bearer);
                };
                // Neither form is taken: either answer can say that it's the token.
                self.look_at(as_key.0);
                self.look_at(as_bearer.0);
                Ok(as_key)
            }
        }
    }

    /// Notes when `status` says that the token isn't valid. Nothing else does: GitHub's 403 is about rights and limits.
    fn look_at(&self, status: u16) {
        if status == UNAUTHORIZED {
            self.sent.refuse();
        }
    }

    async fn send_with(&self, header: String, request: &Value) -> Result<(u16, Value), HttpError> {
        let url = self.graphql();
        let response = self
            .http
            .post(url)
            .header(reqwest::header::AUTHORIZATION, header)
            .json(request)
            .send()
            .await
            .map_err(|e| match e.is_timeout() {
                true => HttpError::TimedOut { url: url.into() },
                // Without the URL's own text: reqwest's message names it again.
                false => HttpError::Request {
                    url: url.into(),
                    message: e.without_url().to_string(),
                },
            })?;
        redirected(url, &response, self.secret())?;
        let status = response.status().as_u16();
        let body: Value = match response.bytes().await {
            Ok(bytes) => body_of(&bytes, self.secret()),
            Err(e) => {
                return Err(match e.is_timeout() {
                    true => HttpError::TimedOut { url: url.into() },
                    false => HttpError::Request {
                        url: url.into(),
                        message: e.without_url().to_string(),
                    },
                });
            }
        };
        Ok((status, body))
    }
}

impl Client {
    /// GETs the resource at `path`, its parts, under GitHub's REST root with the credential as `Bearer`: its JSON, or `None` for a 404 (nothing
    /// there, or not visible to the credential).
    pub async fn github_get(&self, path: &[&str]) -> Result<Option<Value>, HttpError> {
        let root = self
            .endpoints
            .rest
            .as_deref()
            .ok_or_else(|| HttpError::Client("it has no REST API".into()))?;
        let url = under(root, path)?;
        let response = self
            .http
            .get(&url)
            .header(
                reqwest::header::AUTHORIZATION,
                format!("Bearer {}", self.secret().expose()),
            )
            .header(reqwest::header::ACCEPT, "application/vnd.github+json")
            .send()
            .await
            .map_err(|e| match e.is_timeout() {
                true => HttpError::TimedOut { url: url.clone() },
                false => HttpError::Request {
                    url: url.clone(),
                    message: e.without_url().to_string(),
                },
            })?;
        redirected(&url, &response, self.secret())?;
        let status = response.status().as_u16();
        self.look_at(status);
        let bytes = response.bytes().await.map_err(|e| HttpError::Request {
            url: url.clone(),
            message: e.without_url().to_string(),
        })?;
        let body = body_of(&bytes, self.secret());
        match status {
            200 => Ok(Some(body)),
            404 => Ok(None),
            _ => Err(HttpError::Status {
                url,
                status,
                message: errors(&body),
            }),
        }
    }
}

/// The address of `path`'s parts below `root`: each is one part of a path whatever it holds, so none changes the server.
fn under(root: &str, path: &[&str]) -> Result<String, HttpError> {
    let unusable = || HttpError::Client(format!("{root} has no resources"));
    let mut url = reqwest::Url::parse(root).map_err(|_| unusable())?;
    url.path_segments_mut()
        .map_err(|()| unusable())?
        .pop_if_empty()
        .extend(path);
    Ok(url.into())
}

/// Refuses an answer that points elsewhere, naming only the server: the rest of the address is the answer's own text.
fn redirected(url: &str, response: &reqwest::Response, secret: &Secret) -> Result<(), HttpError> {
    if !response.status().is_redirection() {
        return Ok(());
    }
    let to = response
        .headers()
        .get(reqwest::header::LOCATION)
        .and_then(|to| to.to_str().ok())
        .and_then(|to| response.url().join(to).ok())
        .and_then(|to| Some(secret.hide(to.host_str()?)));
    Err(HttpError::Redirected {
        url: url.into(),
        to: to.unwrap_or_else(|| "another address".into()),
    })
}

/// An answer's body, or the start of one that isn't JSON, without the credential. The only way an answer gets in.
fn body_of(bytes: &[u8], secret: &Secret) -> Value {
    match serde_json::from_slice(bytes) {
        Ok(body) => hidden(body, secret),
        // Hidden before it's cut, or a part of it would stay.
        Err(_) => Value::String(secret.hide(&String::from_utf8_lossy(bytes)).chars().take(300).collect()),
    }
}

fn hidden(value: Value, secret: &Secret) -> Value {
    match value {
        Value::String(text) => Value::String(secret.hide(&text)),
        Value::Array(items) => items.into_iter().map(|item| hidden(item, secret)).collect(),
        Value::Object(fields) => fields
            .into_iter()
            .map(|(key, value)| (secret.hide(&key), hidden(value, secret)))
            .collect(),
        plain @ (Value::Null | Value::Bool(_) | Value::Number(_)) => plain,
    }
}

/// A GraphQL response's `data`, or why there's none.
fn read(url: &str, status: u16, body: Value) -> Result<Value, HttpError> {
    let message = errors(&body);
    match status {
        200 => {}
        _ => {
            return Err(HttpError::Status {
                url: url.into(),
                status,
                message,
            });
        }
    }
    if body
        .get("errors")
        .is_some_and(|e| e.as_array().is_some_and(|a| !a.is_empty()))
    {
        return Err(HttpError::GraphQl {
            url: url.into(),
            message,
        });
    }
    match body.get("data") {
        Some(data @ Value::Object(_)) => Ok(data.clone()),
        Some(_) | None => Err(HttpError::Shape {
            url: url.into(),
            message: "no data".into(),
        }),
    }
}

/// A partial answer by alias: the response's `data` (null when an error nulled it all), and the aliases that came back
/// null with an error naming them, each with its message.
#[derive(Debug, Clone, PartialEq)]
pub struct AliasedData {
    pub data: Value,
    pub missing: Vec<(String, String)>,
}

/// A response read by alias ([`Client::data_by_alias`]): every error must name an alias under `under` whose value is
/// null (or whose data was nulled whole); anything else is an error.
fn read_aliased(url: &str, status: u16, body: Value, under: &[&str]) -> Result<AliasedData, HttpError> {
    let message = errors(&body);
    match status {
        200 => {}
        _ => {
            return Err(HttpError::Status {
                url: url.into(),
                status,
                message,
            });
        }
    }
    let data = body.get("data").cloned().unwrap_or(Value::Null);
    let listed = body
        .get("errors")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let failed = || HttpError::GraphQl {
        url: url.into(),
        message: message.clone(),
    };
    let mut missing: Vec<(String, String)> = Vec::new();
    for error in &listed {
        let path: Vec<&str> = error
            .get("path")
            .and_then(Value::as_array)
            .map(|p| p.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let alias = match path.split_at_checked(under.len()) {
            Some((prefix, [alias, ..])) if prefix == under => *alias,
            Some(_) | None => return Err(failed()),
        };
        let mut value = &data;
        for key in under.iter().chain([&alias]) {
            value = value.get(key).unwrap_or(&Value::Null);
        }
        if !value.is_null() {
            return Err(failed());
        }
        if !missing.iter().any(|(a, _)| a == alias) {
            let text = error.get("message").and_then(Value::as_str).unwrap_or("not found");
            missing.push((alias.to_string(), text.to_string()));
        }
    }
    match (&data, missing.is_empty()) {
        (Value::Object(_), _) | (Value::Null, false) => Ok(AliasedData { data, missing }),
        _ => Err(HttpError::Shape {
            url: url.into(),
            message: "no data".into(),
        }),
    }
}

/// The error messages of a response, or its body's start.
fn errors(body: &Value) -> String {
    let messages: Vec<String> = body
        .get("errors")
        .and_then(Value::as_array)
        .map(|errors| {
            errors
                .iter()
                .map(|e| match e.get("message").and_then(Value::as_str) {
                    Some(m) => m.to_string(),
                    None => e.to_string(),
                })
                .collect()
        })
        .unwrap_or_default();
    match (messages.is_empty(), body) {
        (false, _) => messages.join("; "),
        (true, Value::String(text)) => text.clone(),
        (true, other) => other
            .get("message")
            .and_then(Value::as_str)
            .map_or_else(|| other.to_string().chars().take(300).collect(), str::to_string),
    }
}

/// A field of `value` along `path`, or a shape error naming the path.
pub fn at<'a>(url: &str, value: &'a Value, path: &[&str]) -> Result<&'a Value, HttpError> {
    let mut current = value;
    for key in path {
        current = current
            .get(key)
            .filter(|v| !v.is_null())
            .ok_or_else(|| HttpError::Shape {
                url: url.into(),
                message: format!("no {}", path.join(".")),
            })?;
    }
    Ok(current)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    type At = Box<dyn Fn(&str) -> String>;

    thread_local! {
        static STAND_INS: std::cell::RefCell<Option<At>> = const { std::cell::RefCell::new(None) };
    }

    /// From now on in this thread, every client asks where `at` turns its service's real addresses into.
    pub fn stand_in_for_all(at: impl Fn(&str) -> String + 'static) {
        STAND_INS.with_borrow_mut(|set| *set = Some(Box::new(at)));
    }

    pub(super) fn stand_ins(real: Endpoints) -> Endpoints {
        STAND_INS.with_borrow(|at| match at {
            Some(at) => Endpoints {
                graphql: at(&real.graphql),
                rest: real.rest.as_deref().map(at),
            },
            None => real,
        })
    }

    #[test]
    fn reads_responses() {
        let url = "https://api.example.com/graphql";
        assert!(matches!(
            read(url, 200, serde_json::json!({"data": {"x": 1}})),
            Ok(data) if data["x"] == 1
        ));
        let failed = read(
            url,
            200,
            serde_json::json!({"data": null, "errors": [{"message": "bad field"}]}),
        );
        assert!(
            matches!(&failed, Err(HttpError::GraphQl { message, .. }) if message == "bad field"),
            "{failed:?}"
        );
        assert!(matches!(
            read(url, 401, serde_json::json!({"message": "Bad credentials"})),
            Err(HttpError::Status { status: 401, message, .. }) if message == "Bad credentials"
        ));
        assert!(matches!(
            read(url, 502, Value::String("bad gateway".into())),
            Err(HttpError::Status { status: 502, message, .. }) if message == "bad gateway"
        ));
        assert!(matches!(
            read(url, 200, serde_json::json!({})),
            Err(HttpError::Shape { .. })
        ));
    }

    /// An alias nulled with an error naming it is missing and the others are kept; an error elsewhere, or on an alias
    /// that has data, fails the read; data nulled whole by an alias's error names it with nothing kept.
    #[test]
    fn reads_partial_answers_by_alias() {
        let url = "u";
        let under = ["repository"];
        let partial = serde_json::json!({
            "data": {"repository": {"i0": {"url": "a"}, "i1": null}},
            "errors": [{"type": "NOT_FOUND", "path": ["repository", "i1"], "message": "Could not resolve"}]
        });
        let read = read_aliased(url, 200, partial, &under).unwrap();
        assert_eq!(read.missing, [("i1".to_string(), "Could not resolve".to_string())]);
        assert_eq!(read.data["repository"]["i0"]["url"], "a");

        let whole = serde_json::json!({"data": {"repository": {"i0": {}}}});
        assert!(read_aliased(url, 200, whole, &under).unwrap().missing.is_empty());

        let elsewhere = serde_json::json!({
            "data": {"repository": {"i0": {}}},
            "errors": [{"message": "rate limited"}]
        });
        assert!(matches!(
            read_aliased(url, 200, elsewhere, &under),
            Err(HttpError::GraphQl { .. })
        ));
        let has_data = serde_json::json!({
            "data": {"repository": {"i0": {"url": "a"}}},
            "errors": [{"path": ["repository", "i0", "projectItems"], "message": "no access"}]
        });
        assert!(matches!(
            read_aliased(url, 200, has_data, &under),
            Err(HttpError::GraphQl { .. })
        ));

        let nulled = serde_json::json!({"data": null, "errors": [{"path": ["i1"], "message": "Entity not found"}]});
        let read = read_aliased(url, 200, nulled, &[]).unwrap();
        assert_eq!((read.data, read.missing.len()), (Value::Null, 1));
        assert!(matches!(
            read_aliased(url, 401, serde_json::json!({"message": "no"}), &[]),
            Err(HttpError::Status { status: 401, .. })
        ));
    }

    /// Nothing a caller names can lead to another server.
    #[test]
    fn a_resource_stays_on_its_server() {
        let path = ["users", "o", "projectsV2", "2"];
        assert_eq!(
            under("https://api.github.com", &path).unwrap(),
            "https://api.github.com/users/o/projectsV2/2"
        );
        assert_eq!(
            under("https://g.acme.com/api/v3", &path).unwrap(),
            "https://g.acme.com/api/v3/users/o/projectsV2/2"
        );
        for root in [
            "https://api.github.com",
            "https://api.acme.ghe.com",
            "https://g.acme.com:8443/api/v3",
        ] {
            for part in [
                ".evil.example",
                "@evil.example",
                ":1@evil.example/",
                "//evil.example",
                "..",
                "\\evil",
                "?x",
                "#x",
            ] {
                let url = reqwest::Url::parse(&under(root, &[part, part]).unwrap()).unwrap();
                assert_eq!(url.origin(), reqwest::Url::parse(root).unwrap().origin(), "{part}");
                assert!(
                    url.username().is_empty() && url.query().is_none() && url.fragment().is_none(),
                    "{url}"
                );
            }
        }
    }

    #[test]
    fn paths_name_what_is_missing() {
        let value = serde_json::json!({"a": {"b": null}});
        let error = at("u", &value, &["a", "b"]).unwrap_err();
        assert_eq!(error.to_string(), "u returned an unexpected response: no a.b");
    }
}
