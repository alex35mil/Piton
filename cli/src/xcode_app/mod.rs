//! An app built from an Xcode project and kept running with its sources' changes: the reloader, a process of a project app
//! (`piton xcode-app`, `crate::project_apps::xcode`). It runs where the run's commands run, so the daemon never builds, parses,
//! or writes anything in the agent's checkout.
//!
//! - [`follow`]: the loop: saves, asks, hot reload or a build, and the app's end.
//! - [`build`]: `xcodebuild` and what it made.
//! - [`modules`]: each module's files and compiler arguments, from the build's log.
//! - [`plan`]: what of a changed file can be replaced in the running app, and the source that replaces it.
//! - [`patch`]: compiling and linking that source.
//! - [`loader`]: the library in the app that loads patches and redraws what they changed.
//! - [`mac`]: opening and quitting a Mac app. The only part that knows the platform.
//!
//! Hot reload follows HotReloadKit (MIT, `loader/NOTICES.md`) in how a change is planned.
//!
//! This file has what the daemon and the reloader say to each other: a [`Spec`] in the environment, then a line of JSON
//! for each [`Ask`] on its input and each [`Event`] on its output. When its input closes, it quits the app and ends.

mod build;
mod follow;
mod loader;
mod mac;
mod modules;
mod patch;
mod plan;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub use self::follow::run;

/// The variable the reloader's [`Spec`] is in.
pub const SPEC_ENV: &str = "PITON_XCODE_APP";

/// What the reloader builds and runs, in the checkout it's started in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spec {
    /// The project app's name: its builds' folder.
    pub name: String,
    pub app: XcodeApp,
    /// What the app gets in its environment.
    pub environment: BTreeMap<String, String>,
}

/// An app as its Xcode project describes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct XcodeApp {
    /// An `.xcodeproj` or `.xcworkspace`, from the checkout's top folder.
    pub project: String,
    pub scheme: String,
    pub configuration: String,
    /// More arguments for `xcodebuild`.
    pub arguments: Vec<String>,
}

impl std::fmt::Display for XcodeApp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self {
            project,
            scheme,
            configuration,
            arguments,
        } = self;
        write!(f, "{scheme} from {project} ({configuration})")?;
        match arguments.is_empty() {
            true => Ok(()),
            false => write!(f, " with {}", arguments.join(" ")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Ask {
    /// Bring the app up to date now. Answered by an [`Event::Updated`] that was `asked`.
    Reload,
    /// Bring the app to the front.
    Open,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Event {
    /// The app runs for the first time.
    Ready,
    /// A build began, for a change that can't be hot reloaded.
    Building,
    Updated {
        update: Update,
        asked: bool,
    },
    /// The user quit the app. The reloader ends.
    Quit,
    /// The app can't be run, or ended by itself. The reloader ends.
    Failed {
        reason: String,
    },
}

/// What became of changed code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Update {
    /// Hot reloaded: a body of each of these views ran again.
    Reloaded { views: Vec<String> },
    /// Built and opened again.
    Relaunched { because: String },
    /// The app already had everything.
    Unchanged,
    /// It couldn't be built: the app runs on as it was.
    Kept { because: String },
}
