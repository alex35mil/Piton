//! The session's part in its browser (`crate::browser`): the sandbox it runs in, which only the session knows, and its
//! user at the network gate.

use super::*;
use crate::browser::{
    Installed,
    process::{Place, open_for},
};

impl SessionTask {
    /// Where `browser` runs, with `folder` its own: what a command of this session gets, and what a browser needs besides.
    pub(super) fn browser_place(&mut self, browser: &Installed, folder: &std::path::Path) -> Place {
        let tag = self.calls.next_browser_tag();
        let mut runtime = match &self.commands {
            Some(commands) => commands.browser_runtime(&tag),
            None => crate::agent::Runtime::Host {
                by: crate::agent::Why::Session,
            },
        };
        match &mut runtime {
            crate::agent::Runtime::Session(policy) | crate::agent::Runtime::Widened { policy, .. } => {
                open_for(policy, browser, folder);
                if let Some(network) = &mut self.network {
                    network.issue(&tag, policy);
                }
            }
            crate::agent::Runtime::Host { .. } => {}
        }
        Place { runtime, tag }
    }

    pub(super) fn browser_ended(&mut self, tag: &str) {
        if let Some(network) = &mut self.network {
            network.forget(tag);
        }
    }
}
