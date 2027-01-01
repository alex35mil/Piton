//! The tokens the daemon keeps in its memory, so a request needn't ask the secret store again. Nowhere else: never in the
//! database, a log, an error, a reply, or what a program is started with.
//!
//! A kept token never allows anything. Each request decides from the files and the user's answers, as if there were none,
//! what it needs a token for ([`Purpose`]) and how it would be read ([`Way`]); only when both are what one was read by is
//! that one used in place of the read. [`super::credential`] decides and reads, [`super::target`] uses a token only in a
//! round of checks that waited for no read.
//!
//! It's forgotten after [`KEPT_UNUSED`], when its service refuses it, when the user refreshes credentials, and at every
//! answer of theirs that could decide about it ([`Tokens::forget`]).

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use super::{ListedRole, credential::Secret};
use crate::{
    config::LaunchConfig,
    launch::{
        Env,
        fnox::{Proxy, Runner},
    },
    project::{identity::ProjectId, repository::Repository},
    relations,
    session::lock,
    trust::WorkspaceTrust,
};

/// How long something is kept that nobody uses, in milliseconds.
const KEPT_UNUSED: u64 = 8 * 60 * 60 * 1000;

/// A token's value, and whether its service refused it.
pub struct Token {
    secret: Secret,
    refused: AtomicBool,
}

impl Token {
    pub fn new(secret: Secret) -> Arc<Self> {
        Arc::new(Self {
            secret,
            refused: AtomicBool::new(false),
        })
    }

    pub fn secret(&self) -> &Secret {
        &self.secret
    }

    /// The service it's for answered that it isn't valid.
    pub fn refuse(&self) {
        self.refused.store(true, Ordering::Relaxed);
    }

    pub fn is_refused(&self) -> bool {
        self.refused.load(Ordering::Relaxed)
    }
}

impl std::fmt::Debug for Token {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Token({:?})", self.secret)
    }
}

/// What a token is used for.
#[derive(Debug, Clone)]
pub struct Purpose {
    /// Each role is allowed by itself.
    pub role: ListedRole,
    /// The project's number: none for a folder that's no project.
    pub project: Option<ProjectId>,
    /// The repository in the checkout it's used in.
    pub checkout: Repository,
    /// The API's host, as it's asked.
    pub host: String,
    /// The tracker's or forge's repository there. None for Linear, whose token is the whole workspace's.
    pub repository: Option<relations::Repository>,
    /// The variable that names it.
    pub variable: String,
}

impl Purpose {
    /// Whether it's what `earlier` was: work in the checkout's repository since then doesn't matter.
    fn goes_on(&self, earlier: &Self) -> bool {
        let Self {
            role,
            project,
            checkout,
            host,
            repository,
            variable,
        } = self;
        *role == earlier.role
            && *project == earlier.project
            && *host == earlier.host
            && *repository == earlier.repository
            && *variable == earlier.variable
            && checkout.continues(&earlier.checkout)
    }
}

/// A secret of fnox's, by everything that decides which value its name stands for. Not printed: the environment fnox runs
/// with can hold other secrets.
#[derive(Clone, PartialEq, Eq)]
pub struct FnoxSecret {
    pub proxy: Proxy,
    pub name: String,
    /// A hash over the files fnox loads (`launch/fnox_files.rs`), from before it was read.
    pub files: String,
}

/// How a token is read, with everything that decides what's found.
#[derive(Clone)]
pub enum Way {
    /// fnox's, as a session in the checkout gets it.
    SessionFnox {
        secret: Box<FnoxSecret>,
        trust: Box<WorkspaceTrust>,
    },
    /// From the environment of a session in the checkout.
    SessionEnvironment {
        settings: Box<LaunchConfig>,
        trust: Box<WorkspaceTrust>,
    },
    /// As the user's own setup has it, for a server they agreed to.
    Own(OwnWay),
}

/// How the user's own setup has a token, with the environment of their login shell it was found with.
#[derive(Clone, PartialEq, Eq)]
pub enum OwnWay {
    /// fnox's, which runs with that environment.
    Fnox { secret: Box<FnoxSecret> },
    /// The environment's own variable.
    Shell { env: Arc<Env> },
}

impl Way {
    /// Whether it finds what `earlier` found, as far as Piton can tell.
    fn goes_on(&self, earlier: &Self) -> bool {
        match (self, earlier) {
            (
                Way::SessionFnox { secret, trust },
                Way::SessionFnox {
                    secret: then,
                    trust: before,
                },
            ) => secret == then && trust.decides_as(before),
            (
                Way::SessionEnvironment { settings, trust },
                Way::SessionEnvironment {
                    settings: then,
                    trust: before,
                },
            ) => settings == then && trust.decides_as(before),
            (Way::Own(now), Way::Own(then)) => now == then,
            (
                Way::SessionFnox { .. } | Way::SessionEnvironment { .. } | Way::Own(_),
                Way::SessionFnox { .. } | Way::SessionEnvironment { .. } | Way::Own(_),
            ) => false,
        }
    }

    /// The secret in fnox's daemon, which may keep it too.
    fn fnox(&self) -> Option<&FnoxSecret> {
        match self {
            Way::SessionFnox { secret, .. } | Way::Own(OwnWay::Fnox { secret }) => Some(secret),
            Way::SessionEnvironment { .. } | Way::Own(OwnWay::Shell { .. }) => None,
        }
    }

    /// The environment of the user's login shell it goes with.
    fn own_env(&self) -> Option<Arc<Env>> {
        match self {
            Way::SessionFnox { .. } | Way::SessionEnvironment { .. } => None,
            Way::Own(OwnWay::Fnox { secret }) => Some(Arc::new(secret.proxy.env.clone())),
            Way::Own(OwnWay::Shell { env }) => Some(env.clone()),
        }
    }
}

/// Something kept, and when it was last used (Unix ms).
struct Used<T> {
    what: T,
    at: u64,
}

impl<T> Used<T> {
    /// A clock that was set back says nothing about how long it's been: then it counts as unused.
    fn counts(&self, now: u64) -> bool {
        now.checked_sub(self.at).is_some_and(|unused| unused < KEPT_UNUSED)
    }
}

struct Entry {
    purpose: Purpose,
    way: Way,
    token: Arc<Token>,
}

#[derive(Default)]
struct Kept {
    /// Counts up each time all of it is forgotten.
    forgotten: u64,
    tokens: Vec<Used<Entry>>,
    /// The fnox that tokens were read with, kept after those: its daemon may still have them until the user refreshes.
    read_with: Vec<Used<Runner>>,
}

/// When a request began to look: what it read is kept only if nothing was forgotten since.
#[derive(Debug, Clone, Copy)]
pub struct Since(u64);

/// What the daemon keeps.
#[derive(Default)]
pub struct Tokens(Mutex<Kept>);

impl std::fmt::Debug for Tokens {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Tokens({})", lock(&self.0).tokens.len())
    }
}

impl Tokens {
    pub(super) fn since(&self) -> Since {
        Since(lock(&self.0).forgotten)
    }

    /// The token that was read for `purpose` in this `way`.
    pub(super) fn find(&self, purpose: &Purpose, way: &Way, now: u64) -> Option<Arc<Token>> {
        let mut kept = lock(&self.0);
        let found = kept.tokens.iter_mut().find(|entry| {
            entry.counts(now)
                && !entry.what.token.is_refused()
                && purpose.goes_on(&entry.what.purpose)
                && way.goes_on(&entry.what.way)
        })?;
        found.at = now;
        let (token, fnox) = (found.what.token.clone(), found.what.way.fnox().map(runner));
        if let Some(fnox) = fnox {
            kept.used(fnox, now);
        }
        Some(token)
    }

    /// Keeps what a request that began `since` then read.
    pub(super) fn keep(&self, purpose: Purpose, way: Way, token: Arc<Token>, since: Since, now: u64) {
        let mut kept = lock(&self.0);
        if let Some(secret) = way.fnox() {
            kept.used(runner(secret), now);
        }
        if kept.forgotten != since.0 {
            return;
        }
        // Another request may have read the same meanwhile. The user's own may differ in what their shell exported: one is
        // enough, or an older one could be found after the other was refused.
        let is_own = way.own_env().is_some();
        kept.tokens.retain(|entry| {
            let same = way.goes_on(&entry.what.way) || (is_own && entry.what.way.own_env().is_some());
            !(same && purpose.goes_on(&entry.what.purpose))
        });
        kept.tokens.push(Used {
            what: Entry { purpose, way, token },
            at: now,
        });
    }

    /// The environment a token of the user's own was found with for `purpose`.
    pub(super) fn found_with(&self, purpose: &Purpose, now: u64) -> Option<Arc<Env>> {
        let kept = lock(&self.0);
        let mut entries = kept.tokens.iter().filter(|entry| {
            entry.counts(now) && !entry.what.token.is_refused() && purpose.goes_on(&entry.what.purpose)
        });
        entries.find_map(|entry| entry.what.way.own_env())
    }

    /// Forgets the user's own token for `purpose`: it isn't found any more as it was.
    pub(super) fn drop_own(&self, purpose: &Purpose) {
        lock(&self.0)
            .tokens
            .retain(|entry| entry.what.way.own_env().is_none() || !purpose.goes_on(&entry.what.purpose));
    }

    /// Forgets `token`, which its service refused. Says which of fnox's secrets it was, unless it was forgotten before.
    pub(super) fn refused(&self, token: &Arc<Token>) -> Option<FnoxSecret> {
        let mut kept = lock(&self.0);
        let at = kept
            .tokens
            .iter()
            .position(|entry| Arc::ptr_eq(&entry.what.token, token))?;
        kept.tokens.swap_remove(at).what.way.fnox().cloned()
    }

    /// Forgets every token, and what a request is reading now: the user answered something that could decide about them.
    pub fn forget(&self) {
        let mut kept = lock(&self.0);
        kept.forgotten += 1;
        kept.tokens.clear();
    }

    /// The same for a credential refresh, which cleared everything from those fnox daemons.
    pub fn refreshed(&self) {
        self.forget();
        lock(&self.0).read_with.clear();
    }

    /// Forgets what nobody used for a while.
    pub fn forget_unused(&self, now: u64) {
        let mut kept = lock(&self.0);
        kept.tokens.retain(|entry| entry.counts(now));
        kept.read_with.retain(|runner| runner.counts(now));
    }

    /// Whether a refresh has something to do here.
    pub fn is_empty(&self) -> bool {
        let Kept {
            forgotten: _,
            tokens,
            read_with,
        } = &*lock(&self.0);
        tokens.is_empty() && read_with.is_empty()
    }

    /// The fnox that tokens were read with.
    pub fn read_with(&self) -> Vec<Runner> {
        lock(&self.0)
            .read_with
            .iter()
            .map(|runner| runner.what.clone())
            .collect()
    }
}

fn runner(secret: &FnoxSecret) -> Runner {
    secret.proxy.runner()
}

impl Kept {
    fn used(&mut self, fnox: Runner, now: u64) {
        match self.read_with.iter_mut().find(|known| known.what == fnox) {
            Some(known) => known.at = now,
            None => self.read_with.push(Used { what: fnox, at: now }),
        }
    }
}

#[cfg(test)]
mod tests;
