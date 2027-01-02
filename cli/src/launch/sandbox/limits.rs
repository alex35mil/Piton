//! What a policy closes that another sandbox must close too: the session's limits for a process macOS starts outside the
//! session's sandbox, as it does a Simulator's apps (the pi package's `app-control`). A summary that errs on the closed
//! side, never the policy itself, which also holds the network gate's credential.

use std::path::PathBuf;

use serde::Serialize;

use super::rules::{Access, Effect, Listen, Network, Policy, Target};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Limits {
    /// Open only when the policy allows connecting anywhere: one closed port or host closes the whole.
    pub network: Passage,
    /// Listening on TCP.
    pub listening: Passage,
    pub closed_to_reading: Vec<ClosedPath>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Passage {
    Open,
    Closed,
}

/// Paths closed to reading, by how a rule names them ([`Target`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ClosedPath {
    Subpath {
        path: PathBuf,
    },
    Literal {
        path: PathBuf,
    },
    Prefix {
        path: PathBuf,
    },
    /// Every path the Seatbelt regex matches.
    Regex {
        pattern: &'static str,
    },
}

impl Limits {
    pub fn of(policy: &Policy) -> Self {
        let network = match &policy.network {
            Network::Open { .. } => Passage::Open,
            Network::Direct { grants } => match grants.iter().all(|grant| grant.effect == Effect::Allow) {
                true => Passage::Open,
                false => Passage::Closed,
            },
            Network::Filtered { .. } => Passage::Closed,
        };
        let listening = match &policy.listen {
            Listen::Open { .. } => Passage::Open,
            Listen::Closed | Listen::Denied { .. } => Passage::Closed,
        };
        // A path a later rule opens again stays closed here.
        let closed_to_reading = policy
            .rules
            .iter()
            .filter(|rule| rule.effect == Effect::Deny && rule.access.contains(&Access::Read))
            .filter_map(|rule| match &rule.target {
                Target::Subpath { path } => Some(ClosedPath::Subpath { path: path.clone() }),
                Target::Literal { path } => Some(ClosedPath::Literal { path: path.clone() }),
                Target::Prefix { path } => Some(ClosedPath::Prefix { path: path.clone() }),
                Target::Backups => Some(ClosedPath::Regex {
                    pattern: crate::backups::NAME_REGEX,
                }),
                // The first two are write rules only; a socket is connected to, not read.
                Target::Protected { .. } | Target::GitControl { .. } | Target::FnoxDaemonSocket => None,
            })
            .collect();
        Self {
            network,
            listening,
            closed_to_reading,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        config::NetworkTarget,
        launch::sandbox::{Apps, Gate, Lifts, NetworkGrant, Rule, Services, Source},
    };

    fn policy(network: Network, listen: Listen, rules: Vec<Rule>) -> Policy {
        Policy {
            rules,
            keychain: false,
            services: Services::Listed { grants: Vec::new() },
            apps: Apps::Closed,
            network,
            listen,
            tag: String::new(),
            own_services: Vec::new(),
            lifts: Lifts::Off,
        }
    }

    fn rule(effect: Effect, access: &[Access], target: Target) -> Rule {
        Rule {
            effect,
            access: access.to_vec(),
            target,
            source: Source::Workspace,
        }
    }

    fn direct(effects: &[Effect]) -> Network {
        let grant = |effect: &Effect| NetworkGrant {
            target: NetworkTarget::Anywhere,
            effect: *effect,
            source: Source::Workspace,
        };
        Network::Direct {
            grants: effects.iter().map(grant).collect(),
        }
    }

    #[test]
    fn the_network_and_listening_are_open_only_when_nothing_closes_them() {
        let source = Source::Workspace;
        let of = |network, listen| {
            let limits = Limits::of(&policy(network, listen, Vec::new()));
            (limits.network, limits.listening)
        };
        let open = Network::Open { source: source.clone() };
        let listening = Listen::Open { source: source.clone() };
        assert_eq!(of(open, listening), (Passage::Open, Passage::Open));
        assert_eq!(
            of(direct(&[Effect::Allow]), Listen::Closed),
            (Passage::Open, Passage::Closed)
        );
        assert_eq!(
            of(direct(&[Effect::Allow, Effect::Deny]), Listen::Denied { source }),
            (Passage::Closed, Passage::Closed),
            "one port closed to the session"
        );
    }

    /// What the pi package reads, with nothing of the gate in it.
    #[test]
    fn read_denies_are_listed_and_the_gate_s_credential_never_is() {
        let path = |path: &str| PathBuf::from(path);
        let network = Network::Filtered {
            grants: Vec::new(),
            gate: Gate::Listening {
                port: 4242,
                user: "session".into(),
                credential: "gate-secret".into(),
                ssh: None,
            },
        };
        let both = [Access::Read, Access::Write];
        let rules = vec![
            rule(Effect::Deny, &both, Target::Subpath { path: path("/secrets") }),
            rule(
                Effect::Deny,
                &[Access::Write],
                Target::Subpath { path: path("/shared") },
            ),
            rule(Effect::Deny, &[Access::Read], Target::Literal { path: path("/key") }),
            rule(Effect::Deny, &[Access::Read], Target::Prefix { path: path("/env-") }),
            rule(
                Effect::Allow,
                &[Access::Read],
                Target::Literal {
                    path: path("/secrets/open"),
                },
            ),
            rule(Effect::Deny, &both, Target::FnoxDaemonSocket),
            rule(Effect::Deny, &both, Target::Backups),
        ];
        let limits = Limits::of(&policy(network, Listen::Closed, rules));
        assert_eq!(
            serde_json::to_value(&limits).unwrap(),
            serde_json::json!({
                "network": "closed",
                "listening": "closed",
                "closed_to_reading": [
                    { "kind": "subpath", "path": "/secrets" },
                    { "kind": "literal", "path": "/key" },
                    { "kind": "prefix", "path": "/env-" },
                    { "kind": "regex", "pattern": crate::backups::NAME_REGEX },
                ],
            })
        );
    }
}
