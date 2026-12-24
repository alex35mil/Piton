//! The session's MCP servers as pi's extension reports them (`pi/extensions/mcp/recovery.ts`), and the notice the
//! conversation shows about one that doesn't work: one per server, changed in place as its state changes.

use serde::Deserialize;

use super::view::NoticeLevel;

/// One server's state, as `mcp_servers` on the agent channel carries it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpServer {
    pub name: String,
    pub state: McpServerState,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum McpServerState {
    Opening {},
    Connected {},
    /// It connected and then dropped: pi reconnects it on the next call.
    Dropped {},
    Disabled {},
    NeedsSignIn {},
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

/// Characters of a server's error a notice shows: its first line, which can be a whole HTTP answer.
const ERROR_CHARS: usize = 200;

/// The notice for `server` now. `shown` is whether the conversation already has one about it: a server that works adds
/// none, but one that was broken and works again says so in its place. `None` leaves what's shown as it is.
pub(super) fn notice(server: &McpServer, shown: bool) -> Option<(NoticeLevel, String)> {
    let name = &server.name;
    match &server.state {
        McpServerState::Opening {} => None,
        McpServerState::Connected {} | McpServerState::Dropped {} => {
            shown.then(|| (NoticeLevel::Info, format!("MCP server `{name}` is connected.")))
        }
        McpServerState::Disabled {} => {
            shown.then(|| (NoticeLevel::Info, format!("MCP server `{name}` is turned off.")))
        }
        McpServerState::NeedsSignIn {} => Some((
            NoticeLevel::Warning,
            format!("MCP server `{name}` needs a sign-in: run `/mcp login {name}`."),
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
                    first_line(error)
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
            let state = format!(r#"{{"kind":"failed","error":"spawn tool ENOENT.\nstderr","retry":"{retry}"}}"#);
            let (level, text) = notice(&server(&state), false).unwrap();
            assert!(matches!(level, NoticeLevel::Warning));
            assert!(text.contains("spawn tool ENOENT. "), "{text}");
            assert!(!text.contains("stderr"), "{text}");
            assert!(text.contains(says), "{text}");
        }
        let (level, text) = notice(&server(r#"{"kind":"needs_sign_in"}"#), false).unwrap();
        assert!(matches!(level, NoticeLevel::Warning));
        assert!(text.contains("/mcp login chat"), "{text}");
        for kind in ["connected", "dropped", "disabled"] {
            let server = server(&format!(r#"{{"kind":"{kind}"}}"#));
            assert!(notice(&server, false).is_none(), "{kind}");
            assert!(matches!(notice(&server, true), Some((NoticeLevel::Info, _))), "{kind}");
        }
        assert!(notice(&server(r#"{"kind":"opening"}"#), true).is_none());
    }

    #[test]
    fn a_long_error_is_cut() {
        assert_eq!(first_line(&"é".repeat(300)).chars().count(), ERROR_CHARS + 1);
    }
}
