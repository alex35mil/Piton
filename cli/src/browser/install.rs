//! Getting a version of the browser: downloaded, unpacked, and started once, before it's one that runs.

use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use tokio::{io::AsyncWriteExt, process::Command};

use super::{
    Installed, PROGRAM, UNFINISHED, Versions,
    release::{Release, ReleaseError, Source},
};

/// How long the download may go without a byte.
const SILENCE: Duration = Duration::from_secs(60);
/// How long the first start may take: macOS checks a new program then.
const FIRST_START: Duration = Duration::from_secs(60);

/// How far it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progress {
    /// Bytes, out of how many.
    Downloading {
        received: u64,
        total: u64,
    },
    Unpacking,
}

#[derive(Debug, Clone, thiserror::Error)]
pub enum InstallError {
    #[error(transparent)]
    Release(#[from] ReleaseError),
    #[error("the download failed: {0}")]
    Download(String),
    #[error("the download ended early, at {received} of {total} bytes")]
    Incomplete { received: u64, total: u64 },
    #[error("it can't be kept on this Mac: {0}")]
    Disk(String),
    #[error("the downloaded archive can't be unpacked: {0}")]
    Unpack(String),
    #[error("Chrome {version} doesn't start on this Mac: {said}")]
    DoesNotStart { version: super::Version, said: String },
}

/// Why a request failed, down to its cause: "error sending request" alone says nothing.
pub fn reason(error: &reqwest::Error) -> String {
    let mut reason = match error.status() {
        Some(status) => return format!("HTTP {}", status.as_u16()),
        None => error.to_string(),
    };
    let mut cause = std::error::Error::source(error);
    while let Some(next) = cause {
        reason = next.to_string();
        cause = next.source();
    }
    reason
}

/// The client downloads are made with. The daemon runs outside every sandbox, so it connects directly.
pub fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .read_timeout(SILENCE)
        .user_agent(concat!("piton/", env!("CARGO_PKG_VERSION")))
        .build()
        .expect("a client with these options builds")
}

/// A folder that's deleted unless it's kept.
struct Unfinished(PathBuf);

impl Drop for Unfinished {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn disk(error: std::io::Error) -> InstallError {
    InstallError::Disk(error.to_string())
}

impl Versions {
    /// Gets the current stable version, unless it's there: the newest one after that. With a version there, one that can't be
    /// had is tried again a day later, and not by every page; without one, the next who asks tries again.
    pub async fn update(
        &self,
        http: &reqwest::Client,
        source: &Source,
        progress: impl Fn(Progress),
    ) -> Result<Installed, InstallError> {
        let updated = self.stable(http, source, progress).await;
        if self.newest().is_some() {
            self.checked();
        }
        updated
    }

    async fn stable(
        &self,
        http: &reqwest::Client,
        source: &Source,
        progress: impl Fn(Progress),
    ) -> Result<Installed, InstallError> {
        let release = source.stable(http).await?;
        match self.newest() {
            Some(newest) if newest.version >= release.version => Ok(newest),
            Some(_) | None => self.install(http, &release, progress).await,
        }
    }

    async fn install(
        &self,
        http: &reqwest::Client,
        release: &Release,
        progress: impl Fn(Progress),
    ) -> Result<Installed, InstallError> {
        let version = release.version;
        std::fs::create_dir_all(&self.folder).map_err(disk)?;
        let unfinished = Unfinished(self.folder.join(format!("{UNFINISHED}{}", crate::agent::random_hex(8))));
        std::fs::create_dir(&unfinished.0).map_err(disk)?;
        let archive = unfinished.0.join("archive.zip");
        download(http, &release.url, &archive, &progress).await?;
        progress(Progress::Unpacking);
        let unpacked = unpack(&archive, &unfinished.0.join("unpacked")).await?;
        first_start(&unpacked.join(PROGRAM), &unfinished.0.join("profile"))
            .await
            .map_err(|said| InstallError::DoesNotStart { version, said })?;
        let folder = self.folder.join(version.to_string());
        std::fs::rename(&unpacked, &folder).map_err(disk)?;
        crate::log!("browser: version {version} is ready");
        Ok(Installed { version, folder })
    }
}

async fn download(
    http: &reqwest::Client,
    url: &str,
    to: &Path,
    progress: impl Fn(Progress),
) -> Result<(), InstallError> {
    let failed = |e: reqwest::Error| InstallError::Download(reason(&e));
    let answer = http.get(url).send().await.and_then(reqwest::Response::error_for_status);
    let mut answer = answer.map_err(failed)?;
    let total = answer
        .content_length()
        .ok_or_else(|| InstallError::Download("its size isn't known".into()))?;
    let mut file = tokio::fs::File::create(to).await.map_err(disk)?;
    let mut received = 0;
    progress(Progress::Downloading { received, total });
    loop {
        match answer.chunk().await {
            Ok(Some(chunk)) => {
                file.write_all(&chunk).await.map_err(disk)?;
                received += chunk.len() as u64;
                progress(Progress::Downloading { received, total });
            }
            Ok(None) => break,
            // A connection that closed early is an error of its own there.
            Err(e) if e.is_timeout() || received == 0 => return Err(failed(e)),
            Err(_) => break,
        }
    }
    file.flush().await.map_err(disk)?;
    match received == total {
        true => Ok(()),
        false => Err(InstallError::Incomplete { received, total }),
    }
}

/// Unpacks `archive` into `to`, checking its files' checksums, and gives the one folder it holds.
async fn unpack(archive: &Path, to: &Path) -> Result<PathBuf, InstallError> {
    let output = Command::from(crate::processes::command("/usr/bin/unzip"))
        .arg("-q")
        .arg(archive)
        .arg("-d")
        .arg(to)
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|e| InstallError::Unpack(crate::processes::open_files::explain(&e)))?;
    if !output.status.success() {
        return Err(InstallError::Unpack(last_line(&output.stderr)));
    }
    let _ = std::fs::remove_file(archive);
    let folders: Vec<PathBuf> = std::fs::read_dir(to)
        .map_err(disk)?
        .flatten()
        .map(|entry| entry.path())
        .collect();
    match folders.as_slice() {
        [folder] if folder.join(PROGRAM).is_file() => Ok(folder.clone()),
        _ => Err(InstallError::Unpack("it doesn't hold the browser".into())),
    }
}

/// Has `program` load an empty page and exit: it runs on this macOS and this processor. Else what it said.
async fn first_start(program: &Path, profile: &Path) -> Result<(), String> {
    let mut command = Command::from(crate::processes::command(program));
    command
        .arg("--dump-dom")
        .arg("--no-first-run")
        .arg("--disable-background-networking")
        .arg("--disable-breakpad")
        .arg("--use-mock-keychain")
        .arg(format!("--user-data-dir={}", profile.display()))
        .arg("about:blank")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let child = crate::processes::own_session(&mut command)
        .spawn()
        .map_err(|e| crate::processes::open_files::explain(&e))?;
    let output = tokio::time::timeout(FIRST_START, child.wait_with_output())
        .await
        .map_err(|_| format!("no page within {} seconds", FIRST_START.as_secs()))?
        .map_err(|e| e.to_string())?;
    match output.status.success() && String::from_utf8_lossy(&output.stdout).contains("<html") {
        true => Ok(()),
        false => Err(last_line(&output.stderr)),
    }
}

/// The last line of what a program said, cut short.
fn last_line(said: &[u8]) -> String {
    let said = String::from_utf8_lossy(said);
    let line = said.lines().map(str::trim).rfind(|line| !line.is_empty());
    line.unwrap_or("it said nothing").chars().take(300).collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::{Arc, Mutex};

    use tokio::io::{AsyncBufReadExt, BufReader};

    use super::*;

    /// A stand-in for the browser: a script that loads its empty page, as long as it's told to work.
    pub const WORKS: &str = "#!/bin/sh\necho '<html></html>'\n";

    /// A zip as Google's: one folder with the program in it.
    pub async fn archive(program: &str) -> Vec<u8> {
        let folder = tempfile::tempdir().unwrap();
        let inside = folder.path().join("chrome-headless-shell-mac");
        std::fs::create_dir(&inside).unwrap();
        std::fs::write(inside.join(PROGRAM), program).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(inside.join(PROGRAM), std::fs::Permissions::from_mode(0o755)).unwrap();
        let zipped = Command::new("/usr/bin/zip")
            .args(["-qr", "a.zip", "chrome-headless-shell-mac"])
            .current_dir(folder.path())
            .status()
            .await
            .unwrap();
        assert!(zipped.success());
        std::fs::read(folder.path().join("a.zip")).unwrap()
    }

    /// A server of one release: its listing and its archive, of which it sends `sent` bytes. Counts what's asked for.
    pub async fn serve(version: &str, archive: Vec<u8>, sent: usize) -> (Source, Arc<Mutex<Vec<String>>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/", listener.local_addr().unwrap());
        let downloads: Vec<_> = ["mac-arm64", "mac-x64"]
            .map(|platform| serde_json::json!({"platform": platform, "url": format!("{base}files/{platform}.zip")}))
            .into();
        let listing = serde_json::json!({"channels": {"Stable": {
            "version": version, "downloads": {"chrome-headless-shell": downloads},
        }}})
        .to_string();
        let asked = Arc::new(Mutex::new(Vec::new()));
        let source = Source {
            listing: format!("{base}listing.json"),
            downloads: format!("{base}files/"),
        };
        let seen = asked.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let (read, mut write) = stream.into_split();
                let mut lines = BufReader::new(read).lines();
                let request = lines.next_line().await.unwrap().unwrap_or_default();
                let path = request.split(' ').nth(1).unwrap_or_default().to_string();
                while lines.next_line().await.unwrap().is_some_and(|line| !line.is_empty()) {}
                let (body, sent) = match path.as_str() {
                    "/listing.json" => (listing.clone().into_bytes(), listing.len()),
                    _ => (archive.clone(), sent.min(archive.len())),
                };
                seen.lock().unwrap().push(path);
                let head = format!(
                    "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                );
                let _ = write.write_all(head.as_bytes()).await;
                let _ = write.write_all(&body[..sent]).await;
            }
        });
        (source, asked)
    }

    fn names(folder: &Path) -> Vec<String> {
        let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
        let mut names: Vec<String> = entries.map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    }

    #[tokio::test]
    async fn a_release_is_downloaded_once() {
        let state = tempfile::tempdir().unwrap();
        let versions = Versions::new(state.path());
        let (source, asked) = serve("159.0.0.2", archive(WORKS).await, usize::MAX).await;
        let told = Mutex::new(Vec::new());
        let installed = versions
            .update(&client(), &source, |progress| told.lock().unwrap().push(progress))
            .await
            .unwrap();
        assert_eq!(installed.version.to_string(), "159.0.0.2");
        assert!(installed.program().is_file());
        assert_eq!(names(&versions.folder), ["159.0.0.2", "checked"], "nothing else stays");
        let told = told.into_inner().unwrap();
        assert!(matches!(told.first(), Some(Progress::Downloading { received: 0, total }) if *total > 0));
        assert_eq!(told.last(), Some(&Progress::Unpacking));
        assert_eq!(versions.newest(), Some(installed.clone()));
        assert_eq!(versions.update(&client(), &source, |_| ()).await.unwrap(), installed);
        let downloads = asked
            .lock()
            .unwrap()
            .iter()
            .filter(|path| path.ends_with(".zip"))
            .count();
        assert_eq!(downloads, 1);
    }

    #[tokio::test]
    async fn a_failed_download_leaves_nothing() {
        let whole = archive(WORKS).await;
        let mut broken = whole.clone();
        // The file's own bytes, near the start: its checksum no longer fits.
        let at = broken.windows(6).position(|w| w == b"<html>").unwrap_or(120);
        broken[at] ^= 0xff;
        type Check = fn(&InstallError) -> bool;
        let cases: [(Vec<u8>, usize, Check); 4] = [
            (whole.clone(), 200, |e| {
                matches!(e, InstallError::Incomplete { received: 200, .. })
            }),
            (broken, usize::MAX, |e| matches!(e, InstallError::Unpack(_))),
            (b"not a zip".to_vec(), usize::MAX, |e| {
                matches!(e, InstallError::Unpack(_))
            }),
            (
                archive("#!/bin/sh\necho 'dyld: too new' >&2\nexit 1\n").await,
                usize::MAX,
                |e| matches!(e, InstallError::DoesNotStart { said, .. } if said == "dyld: too new"),
            ),
        ];
        for (archive, sent, expected) in cases {
            let state = tempfile::tempdir().unwrap();
            let versions = Versions::new(state.path());
            let (source, _) = serve("159.0.0.2", archive, sent).await;
            let error = versions.update(&client(), &source, |_| ()).await.unwrap_err();
            assert!(expected(&error), "{error}");
            assert_eq!(names(&versions.folder), Vec::<String>::new());
            assert!(versions.due(), "the next use tries again");
        }
    }

    #[tokio::test]
    async fn no_connection_says_so() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let state = tempfile::tempdir().unwrap();
        let source = Source {
            listing: format!("http://{address}/listing.json"),
            ..Source::default()
        };
        let error = Versions::new(state.path())
            .update(&client(), &source, |_| ())
            .await
            .unwrap_err();
        assert!(
            matches!(error, InstallError::Release(ReleaseError::Unreachable(_))),
            "{error}"
        );
    }
}
