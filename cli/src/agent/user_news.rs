//! The session's agent, or its workflow, has news for the user (`user_news`). Nothing is asked and nothing waits: the
//! user hears it when the run settles (`session/user_news.rs`).

use serde::Serialize;

use crate::{
    daemon::Daemon,
    session::{SessionCmd, SessionKey, user_news::UserNews},
};

/// What's answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UserNewsResponse {
    Noted,
    /// The session ended.
    Ended,
}

pub fn serve(daemon: &Daemon, session: SessionKey, news: UserNews) -> UserNewsResponse {
    let sent = daemon
        .session(session)
        .is_some_and(|handle| handle.tx.send(SessionCmd::UserNews(news)).is_ok());
    match sent {
        true => UserNewsResponse::Noted,
        false => UserNewsResponse::Ended,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn news_parses_strictly() {
        let parse = |v: serde_json::Value| serde_json::from_value::<UserNews>(v);
        assert_eq!(
            parse(serde_json::json!({"headline": "The Epic is finished"})).unwrap(),
            UserNews {
                headline: "The Epic is finished".into(),
                context: None
            }
        );
        assert!(parse(serde_json::json!({"headline": "x", "reason": "review"})).is_err());
        assert!(parse(serde_json::json!({"context": "x"})).is_err());
    }
}
