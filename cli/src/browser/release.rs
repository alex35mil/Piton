//! Chrome's current stable release, from Google's Chrome for Testing listing.

use std::time::Duration;

use serde::Deserialize;

use super::Version;

/// How long the listing may take.
const TIMEOUT: Duration = Duration::from_secs(30);

/// Where releases come from: Google's, or a test's.
#[derive(Debug, Clone)]
pub struct Source {
    /// The listing of each channel's newest version.
    pub listing: String,
    /// What a download's address must start with: the listing can't send the daemon elsewhere.
    pub downloads: String,
}

impl Default for Source {
    fn default() -> Self {
        Self {
            listing:
                "https://googlechromelabs.github.io/chrome-for-testing/last-known-good-versions-with-downloads.json"
                    .into(),
            downloads: "https://storage.googleapis.com/chrome-for-testing-public/".into(),
        }
    }
}

/// A version to download, for this Mac's processor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub version: Version,
    pub url: String,
}

#[derive(Debug, Clone, thiserror::Error)]
pub enum ReleaseError {
    #[error("Chrome's list of releases can't be reached: {0}")]
    Unreachable(String),
    #[error("Chrome's list of releases isn't as expected: {0}")]
    Unexpected(&'static str),
}

/// The listing, as far as it's read.
#[derive(Deserialize)]
struct Listing {
    channels: Channels,
}

#[derive(Deserialize)]
struct Channels {
    #[serde(rename = "Stable")]
    stable: Channel,
}

#[derive(Deserialize)]
struct Channel {
    version: String,
    downloads: Downloads,
}

#[derive(Deserialize)]
struct Downloads {
    #[serde(rename = "chrome-headless-shell", default)]
    headless_shell: Vec<Download>,
}

#[derive(Deserialize)]
struct Download {
    platform: String,
    url: String,
}

/// This Mac's processor, as the listing calls it.
fn platform() -> &'static str {
    match cfg!(target_arch = "aarch64") {
        true => "mac-arm64",
        false => "mac-x64",
    }
}

impl Source {
    /// The current stable release.
    pub async fn stable(&self, http: &reqwest::Client) -> Result<Release, ReleaseError> {
        let unreachable = |e: reqwest::Error| ReleaseError::Unreachable(super::install::reason(&e));
        let answer = http.get(&self.listing).timeout(TIMEOUT).send().await;
        let answer = answer
            .and_then(reqwest::Response::error_for_status)
            .map_err(unreachable)?;
        self.release(&answer.bytes().await.map_err(unreachable)?)
    }

    fn release(&self, listing: &[u8]) -> Result<Release, ReleaseError> {
        let Listing { channels } =
            serde_json::from_slice(listing).map_err(|_| ReleaseError::Unexpected("it has no stable version"))?;
        let Channel { version, downloads } = channels.stable;
        let version = version
            .parse()
            .map_err(|()| ReleaseError::Unexpected("its stable version isn't one"))?;
        let download = downloads
            .headless_shell
            .into_iter()
            .find(|download| download.platform == platform())
            .ok_or(ReleaseError::Unexpected("it has no download for this Mac"))?;
        match download.url.starts_with(&self.downloads) {
            true => Ok(Release {
                version,
                url: download.url,
            }),
            false => Err(ReleaseError::Unexpected("its download is somewhere else")),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_stable_version_for_this_mac() {
        let listing = |version: &str, start: &str| {
            let downloads: Vec<_> = ["linux64", "mac-arm64", "mac-x64"]
                .map(|platform| json!({"platform": platform, "url": format!("{start}{version}/{platform}.zip")}))
                .into();
            json!({"timestamp": "now", "channels": {
                "Stable": {"version": version, "revision": "1", "downloads": {
                    "chrome": [], "chrome-headless-shell": downloads,
                }},
                "Beta": {"version": "161.0.0.1"},
            }})
            .to_string()
        };
        let source = Source::default();
        let release = source
            .release(listing("159.0.1.2", &source.downloads).as_bytes())
            .unwrap();
        assert_eq!(release.version.to_string(), "159.0.1.2");
        assert!(release.url.ends_with(&format!("/159.0.1.2/{}.zip", platform())));
        for wrong in [
            listing("159.0.1.2", "https://example.com/"),
            listing("newest", &source.downloads),
            json!({"channels": {"Stable": {"version": "159.0.1.2", "downloads": {}}}}).to_string(),
            "<html>".to_string(),
        ] {
            let error = source.release(wrong.as_bytes()).unwrap_err();
            assert!(matches!(error, ReleaseError::Unexpected(_)), "{wrong}");
        }
    }
}
