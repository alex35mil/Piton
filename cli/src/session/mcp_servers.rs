//! The session's MCP servers: their states as pi's extension reports them (`pi/extensions/mcp/recovery.ts`), what the
//! Environment widget shows of them, the notice the conversation shows about one that doesn't work (one per server,
//! changed in place as its state changes), and what the user does to one (`pi/extensions/mcp/actions.ts`).

use serde::{Deserialize, Serialize};

use super::view::NoticeLevel;

/// One server's state, as `mcp_servers` on the agent channel carries it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpServer {
    pub name: String,
    /// The `mcp.json` its entry came from; none for Piton's own server.
    #[serde(default)]
    pub file: Option<String>,
    pub state: McpServerState,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum McpServerState {
    Opening {},
    Connected {
        tools: u32,
    },
    /// It connected and then dropped: pi reconnects it on the next call.
    Dropped {},
    /// Turned off for this session.
    Disabled {},
    NeedsSignIn {
        /// The pi provider whose login the server uses, when it does: `/mcp login` can't sign in to it.
        #[serde(default)]
        provider: Option<String>,
        /// Why the last sign-in failed.
        #[serde(default)]
        error: Option<String>,
    },
    Failed {
        error: String,
        retry: Retry,
    },
}

/// What tries a failed server next.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Retry {
    /// Piton, on its own.
    Background,
    /// The next prompt.
    OnPrompt,
    /// Only the user's `/mcp reconnect`.
    ByHand,
}

/// A server as the Environment widget shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ShownServer {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    pub state: ShownState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ShownState {
    Opening,
    Connected {
        tools: u32,
    },
    /// Counted as connected: pi reconnects it on the next call.
    Dropped,
    /// Off for this session.
    Off,
    /// `by_provider`: its sign-in isn't the server's own, so the apps can't start it; `details` says what does.
    NeedsSignIn {
        #[serde(skip_serializing_if = "Option::is_none")]
        details: Option<String>,
        by_provider: bool,
    },
    /// `details`: why, in plain words, and whether Piton keeps trying. `error`: pi's own text.
    Failed {
        details: String,
        error: String,
    },
}

/// The reported servers as the widget shows them, by name.
pub(super) fn shown(servers: &[McpServer]) -> Vec<ShownServer> {
    let mut shown: Vec<ShownServer> = servers
        .iter()
        .map(|server| ShownServer {
            name: server.name.clone(),
            file: server.file.clone(),
            state: match &server.state {
                McpServerState::Opening {} => ShownState::Opening,
                McpServerState::Connected { tools } => ShownState::Connected { tools: *tools },
                McpServerState::Dropped {} => ShownState::Dropped,
                McpServerState::Disabled {} => ShownState::Off,
                McpServerState::NeedsSignIn { provider, error } => ShownState::NeedsSignIn {
                    details: match (provider, error) {
                        (Some(provider), _) => Some(format!("{}.", provider_sign_in(provider))),
                        (None, Some(error)) => Some(format!("The last sign-in failed: {}.", reason(error))),
                        (None, None) => None,
                    },
                    by_provider: provider.is_some(),
                },
                McpServerState::Failed { error, retry } => ShownState::Failed {
                    details: format!(
                        "{}. {}",
                        reason(error),
                        match retry {
                            Retry::Background => "Piton keeps trying.",
                            Retry::OnPrompt => "Piton stopped trying on its own; your next prompts will.",
                            Retry::ByHand => "Piton stopped trying.",
                        }
                    ),
                    error: error.clone(),
                },
            },
        })
        .collect();
    shown.sort_by(|a, b| a.name.cmp(&b.name));
    shown
}

/// What the user does to a server from the apps (`session.mcp_server`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Reconnect,
    SignIn,
    /// For this session: no file changes.
    TurnOff,
    TurnOn,
}

impl Action {
    /// The message that has pi's extension do it to `server`, one the session reported: a registered command, which
    /// runs during a run too and adds no message.
    pub(super) fn command(self, server: &str) -> String {
        let action = match self {
            Action::Reconnect => "reconnect",
            Action::SignIn => "sign_in",
            Action::TurnOff => "turn_off",
            Action::TurnOn => "turn_on",
        };
        format!("/piton-mcp {action} {server}")
    }
}

/// How a server that uses `provider`'s login gets one. pi's `/login` exists only in its own terminal interface.
fn provider_sign_in(provider: &str) -> String {
    format!("It uses pi's {provider} login: run `pi auth login {provider}` in a terminal, then reconnect")
}

/// An error in plain words: the common ones said for a person, any other's first line as it is. No full stop.
fn reason(error: &str) -> String {
    let line = first_line(error);
    if let Some(ms) = line
        .strip_prefix("MCP request timed out after ")
        .and_then(|rest| rest.strip_suffix("ms"))
        .and_then(|ms| ms.parse::<u64>().ok())
    {
        return format!("The server didn't answer within {} seconds", ms.div_ceil(1000));
    }
    if let Some(command) = line
        .strip_prefix("spawn ")
        .and_then(|rest| rest.strip_suffix(" ENOENT"))
    {
        return format!("The command {command} wasn't found");
    }
    if line == "fetch failed" {
        return "The network request failed".into();
    }
    line
}

/// Characters of a server's error a notice shows: its first line, which can be a whole HTTP answer.
const ERROR_CHARS: usize = 200;

/// The notice for `server` now. `shown` is whether the conversation already has one about it: a server that works adds
/// none, but one that was broken and works again says so in its place. `None` leaves what's shown as it is.
pub(super) fn notice(server: &McpServer, shown: bool) -> Option<(NoticeLevel, String)> {
    let name = &server.name;
    match &server.state {
        McpServerState::Opening {} => None,
        McpServerState::Connected { .. } | McpServerState::Dropped {} => {
            shown.then(|| (NoticeLevel::Info, format!("MCP server `{name}` is connected.")))
        }
        McpServerState::Disabled {} => {
            shown.then(|| (NoticeLevel::Info, format!("MCP server `{name}` is turned off.")))
        }
        McpServerState::NeedsSignIn { provider, .. } => Some((
            NoticeLevel::Warning,
            match provider {
                Some(provider) => format!("MCP server `{name}` needs a sign-in. {}.", provider_sign_in(provider)),
                None => format!("MCP server `{name}` needs a sign-in: run `/mcp login {name}`."),
            },
        )),
        McpServerState::Failed { error, retry } => {
            let next = match retry {
                Retry::Background => "Piton keeps trying.".to_string(),
                Retry::OnPrompt => {
                    format!("Piton stopped trying on its own; your next prompts will, or run `/mcp reconnect {name}`.")
                }
                Retry::ByHand => format!("Piton stopped trying. Once it's fixed, run `/mcp reconnect {name}`."),
            };
            Some((
                NoticeLevel::Warning,
                format!(
                    "MCP server `{name}` can't connect: {}. {next} Not using it? Set `\"enabled\": false` for it in \
                     `mcp.json`.",
                    reason(error)
                ),
            ))
        }
    }
}

/// The error's first line, cut to a notice's length, without the full stop the notice adds.
fn first_line(error: &str) -> String {
    let line = error.lines().next().unwrap_or_default().trim().trim_end_matches('.');
    match line.char_indices().nth(ERROR_CHARS) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(state: &str) -> McpServer {
        serde_json::from_str(&format!(r#"{{"name":"chat","state":{state}}}"#)).unwrap()
    }

    /// A broken server always has a notice, whose words say what happens next; one that works has one only in place of
    /// the warning it had.
    #[test]
    fn each_state_has_its_notice() {
        for (retry, says) in [
            ("background", "keeps trying"),
            ("on_prompt", "next prompts"),
            ("by_hand", "/mcp reconnect chat"),
        ] {
            let state = format!(r#"{{"kind":"failed","error":"spawn tool ENOENT\nstderr","retry":"{retry}"}}"#);
            let (level, text) = notice(&server(&state), false).unwrap();
            assert!(matches!(level, NoticeLevel::Warning));
            assert!(text.contains("The command tool wasn't found. "), "{text}");
            assert!(!text.contains("stderr"), "{text}");
            assert!(text.contains(says), "{text}");
        }
        let (level, text) = notice(&server(r#"{"kind":"needs_sign_in"}"#), false).unwrap();
        assert!(matches!(level, NoticeLevel::Warning));
        assert!(text.contains("/mcp login chat"), "{text}");
        let (_, text) = notice(&server(r#"{"kind":"needs_sign_in","provider":"radius"}"#), false).unwrap();
        assert!(text.contains("pi auth login radius"), "{text}");
        assert!(!text.contains("/mcp login"), "{text}");
        for state in [
            r#"{"kind":"connected","tools":2}"#,
            r#"{"kind":"dropped"}"#,
            r#"{"kind":"disabled"}"#,
        ] {
            let server = server(state);
            assert!(notice(&server, false).is_none(), "{state}");
            assert!(matches!(notice(&server, true), Some((NoticeLevel::Info, _))), "{state}");
        }
        assert!(notice(&server(r#"{"kind":"opening"}"#), true).is_none());
    }

    /// The widget's servers are in a fixed order, a failure says why in plain words and what happens next, and a sign-in
    /// the apps can't start says so.
    #[test]
    fn the_widget_shows_each_state() {
        let servers: Vec<McpServer> = serde_json::from_str(
            r#"[
                {"name":"slack","state":{"kind":"needs_sign_in"}},
                {"name":"github","file":"/p/mcp.json","state":{"kind":"failed","error":"MCP request timed out after 60000ms","retry":"background"}},
                {"name":"radius","state":{"kind":"needs_sign_in","provider":"radius"}},
                {"name":"notes","state":{"kind":"disabled"}},
                {"name":"piton","state":{"kind":"connected","tools":7}}
            ]"#,
        )
        .unwrap();
        let shown = shown(&servers);
        let names: Vec<&str> = shown.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["github", "notes", "piton", "radius", "slack"]);
        assert_eq!(shown[0].file.as_deref(), Some("/p/mcp.json"));
        assert_eq!(
            shown[0].state,
            ShownState::Failed {
                details: "The server didn't answer within 60 seconds. Piton keeps trying.".into(),
                error: "MCP request timed out after 60000ms".into(),
            }
        );
        assert_eq!(shown[1].state, ShownState::Off);
        assert_eq!(shown[2].state, ShownState::Connected { tools: 7 });
        assert!(
            matches!(&shown[3].state, ShownState::NeedsSignIn { details: Some(details), by_provider: true } if details.contains("pi auth login radius"))
        );
        assert_eq!(
            shown[4].state,
            ShownState::NeedsSignIn {
                details: None,
                by_provider: false
            }
        );
    }

    #[test]
    fn errors_are_said_plainly() {
        assert_eq!(reason("fetch failed"), "The network request failed");
        assert_eq!(
            reason("spawn notes-mcp ENOENT\nmore"),
            "The command notes-mcp wasn't found"
        );
        assert_eq!(
            reason("MCP HTTP request failed with status 403."),
            "MCP HTTP request failed with status 403"
        );
    }

    #[test]
    fn a_long_error_is_cut() {
        assert_eq!(first_line(&"é".repeat(300)).chars().count(), ERROR_CHARS + 1);
    }
}
