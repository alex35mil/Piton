//! The browser every session's pages run in (`crate::browser`): one download for all who ask, a look at Chrome's releases
//! once a day, and removing old versions.

use std::sync::Mutex;

use tokio::sync::watch;

use super::Daemon;
use crate::{
    browser::{
        Installed, Versions,
        install::{self, Progress},
        release::Source,
    },
    session::lock,
};

/// What becomes of asking for the browser.
#[derive(Debug, Clone)]
pub enum Getting {
    /// Chrome's releases are looked at.
    Looking,
    Under(Progress),
    Ready(Installed),
    Failed(String),
}

impl Getting {
    fn over(&self) -> bool {
        match self {
            Getting::Looking | Getting::Under(_) => false,
            Getting::Ready(_) | Getting::Failed(_) => true,
        }
    }
}

pub struct Browser {
    pub versions: Versions,
    http: reqwest::Client,
    source: Source,
    /// The download going on, or the last one.
    getting: Mutex<Option<watch::Receiver<Getting>>>,
}

impl Browser {
    /// Clears what a daemon before this one left.
    pub fn new(versions: Versions, source: Source) -> Self {
        versions.remove_unfinished();
        versions.remove_runs();
        versions.remove_old();
        Self {
            versions,
            http: install::client(),
            source,
            getting: Mutex::default(),
        }
    }

    /// The browser: the version there is, while a newer one is looked for when that's due; or its download, joined when
    /// it already goes on. That goes on whoever stops waiting.
    pub fn get(&self) -> watch::Receiver<Getting> {
        let newest = self.versions.newest();
        let mut getting = lock(&self.getting);
        // A download whose task is gone, which a panic would do, isn't one.
        let going = getting
            .as_ref()
            .filter(|going| !going.borrow().over() && going.has_changed().is_ok())
            .cloned();
        let going = match going {
            Some(going) => Some(going),
            None if newest.is_none() || self.versions.due() => {
                let started = self.start();
                *getting = Some(started.clone());
                Some(started)
            }
            None => None,
        };
        match (newest, going) {
            (None, Some(going)) => going,
            (Some(newest), _) => watch::channel(Getting::Ready(newest)).1,
            (None, None) => watch::channel(Getting::Failed("no browser".into())).1,
        }
    }

    fn start(&self) -> watch::Receiver<Getting> {
        let (tell, going) = watch::channel(Getting::Looking);
        let (versions, http, source) = (self.versions.clone(), self.http.clone(), self.source.clone());
        tokio::spawn(async move {
            // The one before the newest stays until the next look: a browser may just be starting from it.
            versions.remove_old();
            let updated = versions
                .update(&http, &source, |progress| {
                    let _ = tell.send(Getting::Under(progress));
                })
                .await;
            let end = match updated {
                Ok(installed) => Getting::Ready(installed),
                Err(e) => {
                    crate::log!("browser: {e}");
                    Getting::Failed(e.to_string())
                }
            };
            let _ = tell.send(end);
        });
        going
    }
}

impl Daemon {
    pub fn browser(&self) -> &Browser {
        &self.browser
    }

    /// What a browser's environment is taken from.
    pub fn browser_env(&self) -> &crate::launch::Env {
        &self.base_env
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::install::tests::{WORKS, archive, serve};

    async fn end(mut getting: watch::Receiver<Getting>) -> Getting {
        getting.wait_for(Getting::over).await.unwrap().clone()
    }

    fn version(getting: &Getting) -> String {
        match getting {
            Getting::Ready(installed) => installed.version.to_string(),
            Getting::Looking | Getting::Under(_) | Getting::Failed(_) => format!("{getting:?}"),
        }
    }

    #[tokio::test]
    async fn everyone_who_asks_shares_one_download() {
        let state = tempfile::tempdir().unwrap();
        let (source, asked) = serve("159.0.0.2", archive(WORKS).await, usize::MAX).await;
        let browser = Browser::new(Versions::new(state.path()), source);
        let (one, other) = (browser.get(), browser.get());
        // One who stops waiting doesn't stop it.
        drop(one);
        assert_eq!(version(&end(other).await), "159.0.0.2");
        assert_eq!(version(&end(browser.get()).await), "159.0.0.2");
        let asked = asked.lock().unwrap();
        assert_eq!(asked.len(), 2, "the listing and the archive, once: {asked:?}");
    }

    #[tokio::test]
    async fn the_version_there_is_opens_at_once_while_a_newer_one_comes() {
        let state = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(state.path().join("browser/158.0.0.1")).unwrap();
        let (source, _) = serve("159.0.0.2", archive(WORKS).await, usize::MAX).await;
        let browser = Browser::new(Versions::new(state.path()), source);
        assert_eq!(version(&browser.get().borrow()), "158.0.0.1");
        let going = lock(&browser.getting).clone().unwrap();
        assert_eq!(version(&end(going).await), "159.0.0.2");
        assert_eq!(version(&browser.get().borrow()), "159.0.0.2");
        assert!(state.path().join("browser/158.0.0.1").exists(), "until the next look");
    }

    #[tokio::test]
    async fn a_newer_version_that_does_not_start_is_not_downloaded_by_every_page() {
        let state = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(state.path().join("browser/158.0.0.1")).unwrap();
        let (source, asked) = serve("159.0.0.2", archive("#!/bin/sh\nexit 1\n").await, usize::MAX).await;
        let browser = Browser::new(Versions::new(state.path()), source);
        assert_eq!(version(&browser.get().borrow()), "158.0.0.1");
        let going = lock(&browser.getting).clone().unwrap();
        assert!(matches!(end(going).await, Getting::Failed(_)));
        assert_eq!(version(&browser.get().borrow()), "158.0.0.1");
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert_eq!(asked.lock().unwrap().len(), 2, "the listing and the archive, once");
    }

    #[tokio::test]
    async fn a_failed_download_is_tried_again_by_the_next_who_asks() {
        let state = tempfile::tempdir().unwrap();
        let (source, asked) = serve("159.0.0.2", b"broken".to_vec(), usize::MAX).await;
        let browser = Browser::new(Versions::new(state.path()), source);
        for tries in 1..=2 {
            assert!(matches!(end(browser.get()).await, Getting::Failed(_)));
            assert_eq!(asked.lock().unwrap().len(), 2 * tries);
        }
    }
}
