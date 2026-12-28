//! Opening and quitting a Mac app. It opens behind the front app; the user's focus moves only when the app they're in is
//! opened again.

use std::{path::Path, time::Duration};

use nix::{
    sys::signal::{Signal, kill},
    unistd::Pid,
};
use tokio::process::Command;

use super::{
    build::Product,
    loader::Live,
    patch::{Failed, checked},
};

/// How long an app may take to show up once it's opened.
const APPEARS: Duration = Duration::from_secs(20);
/// How long it may take to quit when it's asked, and then when it's told.
const QUITS: Duration = Duration::from_secs(5);
const LOOK: Duration = Duration::from_millis(50);

/// Where an app opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// Behind the app the user is in.
    Behind,
    InFront,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MacApp {
    pid: i32,
}

impl MacApp {
    /// Opens `product` with `environment`, what it prints going to the files `output` and `errors`. `None` when it never
    /// started, or ended at once.
    pub async fn open(
        product: &Product,
        place: Place,
        environment: &[(String, String)],
        [output, errors]: [&Path; 2],
    ) -> Result<Option<Self>, Failed> {
        let before = running(&product.executable).await?;
        let mut open = Command::new("open");
        open.args(["-n", "-F"]);
        match place {
            Place::Behind => {
                open.arg("-g");
            }
            Place::InFront => {}
        }
        for (name, value) in environment {
            open.arg("--env").arg(format!("{name}={value}"));
        }
        open.arg("--stdout").arg(output).arg("--stderr").arg(errors);
        checked(open.arg(&product.bundle)).await?;
        let appears = async {
            loop {
                let now = running(&product.executable).await?;
                if let Some(pid) = now.into_iter().find(|pid| !before.contains(pid)) {
                    return Ok(Self { pid });
                }
                tokio::time::sleep(LOOK).await;
            }
        };
        match tokio::time::timeout(APPEARS, appears).await {
            Ok(app) => app.map(Some),
            Err(_) => Ok(None),
        }
    }

    pub fn runs(self) -> bool {
        kill(Pid::from_raw(self.pid), None).is_ok()
    }

    /// Whether it's the app the user is in.
    pub async fn in_front(self) -> bool {
        let front = checked(Command::new("lsappinfo").arg("front"))
            .await
            .unwrap_or_default();
        let info = checked(Command::new("lsappinfo").args(["info", "-only", "pid", front.trim()])).await;
        info.is_ok_and(|info| pid_in(&info) == Some(self.pid))
    }

    /// Quits it, through the loader when that's in it, and waits until it's gone.
    pub async fn quit(self, live: Option<&Live>) {
        let asked = live.is_some_and(|live| live.runs() && live.quit().is_ok());
        let signals = match asked {
            true => [None, Some(Signal::SIGTERM), Some(Signal::SIGKILL)],
            false => [Some(Signal::SIGTERM), Some(Signal::SIGKILL), None],
        };
        for signal in signals {
            if let Some(signal) = signal {
                let _ = kill(Pid::from_raw(self.pid), signal);
            }
            let ends = async {
                while self.runs() {
                    tokio::time::sleep(LOOK).await;
                }
            };
            if tokio::time::timeout(QUITS, ends).await.is_ok() {
                return;
            }
        }
    }
}

/// Brings the running app of `bundle` to the front.
pub async fn bring_to_front(bundle: &Path) -> Result<(), Failed> {
    checked(Command::new("open").arg(bundle)).await.map(drop)
}

/// Whether macOS runs `bundle` in the App Sandbox, where it can read neither the loader nor a patch.
pub async fn is_sandboxed(bundle: &Path) -> bool {
    let entitlements = checked(
        Command::new("/usr/bin/codesign")
            .args(["-d", "--entitlements", "-", "--xml"])
            .arg(bundle),
    )
    .await;
    entitlements.is_ok_and(|entitlements| has_app_sandbox(&entitlements))
}

/// The pid in what `lsappinfo` says: `"pid"=425`, or `pid = 425 …` among other things.
fn pid_in(info: &str) -> Option<i32> {
    let (_, after) = info.split_once("pid")?;
    let digits = after.trim_start_matches(['"', '=', ' ']);
    let end = digits.find(|c: char| !c.is_ascii_digit()).unwrap_or(digits.len());
    digits[..end].parse().ok()
}

fn has_app_sandbox(entitlements: &str) -> bool {
    entitlements
        .split_once("<key>com.apple.security.app-sandbox</key>")
        .is_some_and(|(_, value)| value.trim_start().starts_with("<true/>"))
}

/// The processes that run `executable`.
async fn running(executable: &Path) -> Result<Vec<i32>, Failed> {
    let all = checked(Command::new("ps").args(["-axo", "pid=,comm="])).await?;
    Ok(pids_of(executable, &all))
}

/// The pids in `processes`, a line each with its program's path, that run `executable`. Xcode may name it through a link
/// (`/var` is one), and macOS names it by its real path.
fn pids_of(executable: &Path, processes: &str) -> Vec<i32> {
    let real = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let (name, executable) = (executable.file_name(), real(executable));
    processes
        .lines()
        .filter_map(|line| line.trim_start().split_once(' '))
        .map(|(pid, path)| (pid, Path::new(path.trim())))
        // Its name first: only then is the disk asked.
        .filter(|(_, path)| path.file_name() == name && real(path) == executable)
        .filter_map(|(pid, _)| pid.parse().ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_app_is_found_whichever_way_its_path_is_named() {
        let dir = tempfile::tempdir().unwrap();
        let real = std::fs::canonicalize(dir.path()).unwrap();
        for folder in ["one", "two"] {
            std::fs::create_dir(real.join(folder)).unwrap();
            std::fs::write(real.join(folder).join("My App"), "").unwrap();
        }
        std::os::unix::fs::symlink(real.join("one"), real.join("link")).unwrap();
        let processes = format!(
            "    1 /sbin/launchd\n  425 {0}/one/My App\n77001 {0}/two/My App\n",
            real.display()
        );
        assert_eq!(pids_of(&real.join("link/My App"), &processes), [425]);
        assert_eq!(pids_of(&real.join("one/My App"), &processes), [425]);
    }

    #[test]
    fn the_front_app_s_pid() {
        assert_eq!(pid_in("\"pid\"=425\n"), Some(425));
        assert_eq!(pid_in("[ NULL ]\n    pid = 425 !cgsConnection !signalled"), Some(425));
        assert_eq!(pid_in(""), None);
    }

    #[test]
    fn the_app_sandbox_is_in_the_entitlements() {
        let with = |value: &str| format!("<dict><key>com.apple.security.app-sandbox</key>{value}</dict>");
        assert!(has_app_sandbox(&with("<true/>")));
        assert!(!has_app_sandbox(&with("<false/>")));
        assert!(!has_app_sandbox(
            "<dict><key>com.apple.security.get-task-allow</key><true/></dict>"
        ));
    }
}
