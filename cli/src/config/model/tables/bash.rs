//! `[tools.bash]`: the agent's bash tool in a project's `config.toml`. Its memory limit is the host's
//! (`config/model/host.rs`).

use serde::{Deserialize, Serialize};

use super::{Merge, nearer};
use crate::config::model::{
    duration::{ConfigDuration, Timeout},
    key::{Issue, Key},
};

/// The agent's bash tool.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BashTable {
    /// How long one of the agent's bash commands may run before it's stopped with everything it started, unless the
    /// agent gives that command a limit of its own. Time a command waits for your approval doesn't count, and your own
    /// `!` commands have no limit. `"never"`: no limit. Default: `"10m"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout: Option<Timeout>,
}

/// `timeout` when no file sets it.
pub const DEFAULT_TIMEOUT: Timeout = Timeout::After(ConfigDuration::from_millis(600_000));

/// The longest limit pi's bash tool takes, in seconds (a 32-bit timer's milliseconds): it fails a call with a longer one.
const LONGEST_SECONDS: u64 = 2_147_483;

impl BashTable {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Values the schema accepts but piton can't use.
    pub fn check(&self) -> Result<(), Issue> {
        match self.timeout {
            Some(Timeout::After(limit)) if limit.get().as_secs() >= LONGEST_SECONDS => Err(Issue::new(
                Key::of(&["tools", "bash", "timeout"]),
                format!("must be under {LONGEST_SECONDS} s (about 24 days); write \"never\" for no limit"),
            )),
            Some(Timeout::After(_) | Timeout::Never) | None => Ok(()),
        }
    }
}

impl Merge for BashTable {
    fn merge(&mut self, n: Self) {
        nearer(&mut self.timeout, n.timeout);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> BashTable {
        toml::from_str(text).unwrap()
    }

    #[test]
    fn the_nearer_limit_wins() {
        let mut table = parse("timeout = \"5m\"\n");
        table.merge(parse(""));
        assert_eq!(table, parse("timeout = \"5m\"\n"), "an unset nearer one leaves it");
        table.merge(parse("timeout = \"never\"\n"));
        assert_eq!(table.timeout, Some(Timeout::Never));
        assert!(
            toml::from_str::<BashTable>("memory_percent = 50\n").is_err(),
            "the host file's"
        );
    }

    #[test]
    fn a_limit_pi_cant_take_is_refused() {
        for text in ["500ms", "10m", "596h", "never"] {
            assert_eq!(parse(&format!("timeout = \"{text}\"\n")).check(), Ok(()), "{text}");
        }
        let issue = parse("timeout = \"597h\"\n").check().unwrap_err();
        assert_eq!(issue.key.to_string(), "tools.bash.timeout");
        assert!(issue.reason.contains("never"));
    }
}
