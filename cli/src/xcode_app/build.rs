//! Building the app with `xcodebuild`, so its functions can be replaced while it runs. Everything that takes is on the
//! command line: the project isn't changed. The builds go to a folder of their own in the checkout, apart from the
//! project's.

use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::SystemTime,
};

use serde::Deserialize;
use tokio::process::Command;

use super::{
    XcodeApp,
    modules::Modules,
    patch::{Failed, checked},
};

/// How many of the compiler's errors a failed build says.
const ERRORS: usize = 5;

/// Why the app couldn't be built.
#[derive(Debug, thiserror::Error)]
pub enum BuildError {
    /// The compiler's errors, or the end of the log when it has none.
    #[error("{0}")]
    Refused(String),
    #[error("{} has no Mac app: xcodebuild names none for its scheme", .project)]
    NoApp { project: String },
    #[error(transparent)]
    Failed(#[from] Failed),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// What a build makes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Product {
    pub bundle: PathBuf,
    pub executable: PathBuf,
    /// The oldest macOS the project builds it for.
    oldest_system: Option<String>,
}

impl Product {
    /// What a replaceable `some View` is erased to is the first of SwiftUI's two erasers the oldest system has. On macOS 26
    /// and later that's one that crashes in a `List` whose rows are views of the project's own (Xcode 27.1). Built for an
    /// older system, it's `AnyView`. The app runs on this Mac either way, so what's newer than that is there.
    fn erases_to_any_view(&self) -> bool {
        let major = self
            .oldest_system
            .as_deref()
            .and_then(|system| system.split('.').next());
        major
            .and_then(|major| major.parse::<u32>().ok())
            .is_some_and(|major| major < 26)
    }
}

pub struct Builder {
    checkout: PathBuf,
    app: XcodeApp,
    /// Everything this module writes. Its real path.
    pub folder: PathBuf,
}

impl Builder {
    pub fn new(checkout: &Path, name: &str, app: XcodeApp) -> std::io::Result<Self> {
        let checkout = std::fs::canonicalize(checkout)?;
        let runs = checkout.join(".build/piton-app-runs");
        let folder = runs.join(name);
        std::fs::create_dir_all(&folder)?;
        // Whatever the project ignores.
        std::fs::write(runs.join(".gitignore"), "*\n")?;
        Ok(Self { checkout, app, folder })
    }

    pub fn checkout(&self) -> &Path {
        &self.checkout
    }

    /// The project's own folder.
    pub fn project_folder(&self) -> PathBuf {
        let project = self.checkout.join(&self.app.project);
        project.parent().unwrap_or(&self.checkout).to_path_buf()
    }

    fn derived(&self) -> PathBuf {
        self.folder.join("xcode")
    }

    fn modules_file(&self) -> PathBuf {
        self.folder.join("modules.json")
    }

    fn xcodebuild(&self, system: System) -> Command {
        let kind = match self.app.project.trim_end_matches('/').ends_with(".xcworkspace") {
            true => "-workspace",
            false => "-project",
        };
        let mut swift =
            "$(inherited) -Xfrontend -enable-implicit-dynamic -Xfrontend -enable-private-imports".to_string();
        if crate::launch::sandbox::inside() {
            // Sandboxes don't nest, and this one already confines the compiler.
            swift.push_str(" -disable-sandbox");
        }
        let older = match system {
            System::Project => None,
            System::Older => {
                swift.push_str(" -Xfrontend -disable-availability-checking");
                Some("MACOSX_DEPLOYMENT_TARGET=15.0")
            }
        };
        let mut command = Command::new("/usr/bin/xcodebuild");
        command
            .current_dir(&self.checkout)
            .args([kind, &self.app.project])
            .args(["-scheme", &self.app.scheme, "-configuration", &self.app.configuration])
            .args(["-destination", &format!("platform=macOS,arch={}", arch())])
            .arg("-derivedDataPath")
            .arg(self.derived())
            .args(&self.app.arguments)
            .args([
                "ENABLE_DEBUG_DYLIB=NO",
                "SWIFT_ENABLE_OPAQUE_TYPE_ERASURE=YES",
                // Its library validation refuses the loader and the patches.
                "ENABLE_HARDENED_RUNTIME=NO",
                "COMPILER_INDEX_STORE_ENABLE=NO",
                &format!("OTHER_SWIFT_FLAGS={swift}"),
                "OTHER_LDFLAGS=$(inherited) -Xlinker -export_dynamic",
            ])
            .args(older);
        command
    }

    /// What the scheme builds.
    pub async fn product(&self) -> Result<Product, BuildError> {
        let settings = checked(self.xcodebuild(System::Project).args(["-showBuildSettings", "-json"])).await?;
        product(&settings, &self.app.scheme).ok_or_else(|| BuildError::NoApp {
            project: self.app.project.clone(),
        })
    }

    /// Builds the app, and returns its modules.
    pub async fn build(&self, product: &Product) -> Result<Modules, BuildError> {
        let system = match product.erases_to_any_view() {
            true => System::Project,
            false => System::Older,
        };
        let modules = self.build_once(system).await?;
        let products = product.bundle.parent().unwrap_or(&self.folder);
        if modules.missing(products).is_empty() {
            return Ok(modules);
        }
        eprintln!("[piton] an earlier build was cut short: building from nothing");
        std::fs::remove_dir_all(self.derived())?;
        let _ = std::fs::remove_file(self.modules_file());
        let mut modules = self.build_once(system).await?;
        modules.give_up_on(modules.missing(products));
        modules.save(&self.modules_file())?;
        Ok(modules)
    }

    async fn build_once(&self, system: System) -> Result<Modules, BuildError> {
        let log = self.folder.join("build.log");
        let printed = std::fs::File::create(&log)?;
        let status = self
            .xcodebuild(system)
            .arg("build")
            .stdin(Stdio::null())
            .stdout(printed.try_clone()?)
            .stderr(printed)
            .kill_on_drop(true)
            .status()
            .await?;
        let log = String::from_utf8_lossy(&std::fs::read(&log)?).into_owned();
        // Also after a failure: what it compiled isn't logged again.
        let mut modules = Modules::read(&self.modules_file());
        modules.add(&log);
        modules.save(&self.modules_file())?;
        match status.success() {
            true => Ok(modules),
            false => Err(BuildError::Refused(errors(&log, &self.checkout))),
        }
    }
}

/// The oldest system the app is built for ([`Product::erases_to_any_view`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum System {
    /// As the project says.
    Project,
    Older,
}

fn arch() -> &'static str {
    match std::env::consts::ARCH {
        "aarch64" => "arm64",
        other => other,
    }
}

/// The app among the targets `xcodebuild -showBuildSettings -json` describes: the one named as the scheme, else the first.
fn product(settings: &str, scheme: &str) -> Option<Product> {
    #[derive(Deserialize)]
    struct Target {
        target: String,
        #[serde(rename = "buildSettings")]
        settings: Settings,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "SCREAMING_SNAKE_CASE")]
    struct Settings {
        target_build_dir: Option<PathBuf>,
        full_product_name: Option<String>,
        executable_path: Option<String>,
        product_type: Option<String>,
        macosx_deployment_target: Option<String>,
    }
    // Notes may come before it.
    let json = settings.get(settings.find("[\n").or_else(|| settings.find('['))?..)?;
    let targets: Vec<Target> = serde_json::from_str(json).ok()?;
    let mut apps = targets
        .into_iter()
        .filter(|target| target.settings.product_type.as_deref() == Some("com.apple.product-type.application"))
        .filter_map(|Target { target, settings }| {
            let folder = settings.target_build_dir?;
            let product = Product {
                bundle: folder.join(settings.full_product_name?),
                executable: folder.join(settings.executable_path?),
                oldest_system: settings.macosx_deployment_target,
            };
            Some((target, product))
        })
        .collect::<Vec<_>>();
    let at = apps.iter().position(|(target, _)| target == scheme).unwrap_or(0);
    (at < apps.len()).then(|| apps.swap_remove(at).1)
}

/// The errors a compiler or a build printed, each once and with its path from `checkout`; its last lines when there are
/// none.
pub fn errors(log: &str, checkout: &Path) -> String {
    let folder = format!("{}/", checkout.display());
    let mut found: Vec<String> = Vec::new();
    for line in log.lines().map(str::trim).filter(|line| line.contains("error: ")) {
        // The compiler's drawing of where it is, under the code.
        if line.starts_with('|') || line.starts_with('`') {
            continue;
        }
        let line = line.replace(&folder, "");
        if !found.contains(&line) {
            found.push(line);
        }
    }
    if found.is_empty() {
        let lines: Vec<&str> = log.lines().filter(|line| !line.trim().is_empty()).collect();
        return lines[lines.len().saturating_sub(ERRORS)..].join("\n");
    }
    let more = found.len().saturating_sub(ERRORS);
    found.truncate(ERRORS);
    if more > 0 {
        found.push(format!("and {more} more"));
    }
    found.join("\n")
}

/// What tells one build of a bundle from another: how many files it has, and when the newest was written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    files: usize,
    newest: Option<SystemTime>,
}

impl Stamp {
    pub fn of(bundle: &Path) -> Self {
        let mut stamp = Self { files: 0, newest: None };
        let mut left = vec![bundle.to_path_buf()];
        while let Some(folder) = left.pop() {
            for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
                match entry.metadata() {
                    Ok(meta) if meta.is_dir() => left.push(entry.path()),
                    Ok(meta) => {
                        stamp.files += 1;
                        stamp.newest = stamp.newest.max(meta.modified().ok());
                    }
                    Err(_) => {}
                }
            }
        }
        stamp
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_app_a_scheme_builds() {
        let target = |name: &str, kind: &str| {
            format!(
                r#"{{"target": "{name}", "buildSettings": {{"TARGET_BUILD_DIR": "/d", "FULL_PRODUCT_NAME": "{name}.app",
                "EXECUTABLE_PATH": "{name}.app/Contents/MacOS/{name}", "PRODUCT_TYPE": "com.apple.product-type.{kind}"}}}}"#
            )
        };
        let settings = |targets: &[String]| format!("note: x\n[\n{}\n]\n", targets.join(","));
        let all = settings(&[
            target("Kit", "framework"),
            target("Helper", "application"),
            target("Desk", "application"),
        ]);
        assert_eq!(product(&all, "Desk").unwrap().bundle, Path::new("/d/Desk.app"));
        assert_eq!(
            product(&all, "Everything").unwrap().executable,
            Path::new("/d/Helper.app/Contents/MacOS/Helper")
        );
        assert_eq!(product(&settings(&[target("Kit", "framework")]), "Kit"), None);
    }

    #[test]
    fn an_app_for_new_systems_only_is_built_for_an_older_one() {
        let erases = |oldest_system: Option<&str>| {
            let product = Product {
                bundle: "/d/A.app".into(),
                executable: "/d/A.app/Contents/MacOS/A".into(),
                oldest_system: oldest_system.map(str::to_string),
            };
            product.erases_to_any_view()
        };
        assert!(erases(Some("14.0")) && erases(Some("15")));
        assert!(!erases(Some("26.0")) && !erases(Some("27.1")) && !erases(None));
    }

    #[test]
    fn a_failed_build_says_its_errors() {
        let log = "/w/a/Sources/A.swift:3:5: error: cannot find 'x' in scope\nnote: y\n|  `- error: cannot find\n/w/a/Sources/A.swift:3:5: error: \
                   cannot find 'x' in scope\n** BUILD FAILED **\n";
        assert_eq!(
            errors(log, Path::new("/w/a")),
            "Sources/A.swift:3:5: error: cannot find 'x' in scope"
        );
        assert_eq!(errors("one\n\ntwo\n", Path::new("/w")), "one\ntwo");
    }
}
