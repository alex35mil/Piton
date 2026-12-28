//! Compiling the source that replaces bodies, and linking it against the running app: a bundle the loader loads into it.

use std::{
    io,
    path::{Path, PathBuf},
    process::Stdio,
};

use tokio::process::Command;

use super::modules::Module;

/// Why something of a hot reload couldn't be made.
#[derive(Debug, thiserror::Error)]
pub enum Failed {
    #[error("{program}: {output}")]
    Program { program: String, output: String },
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// Runs `command` to its end, and returns what it printed on its output.
pub async fn checked(command: &mut Command) -> Result<String, Failed> {
    let output = command.stdin(Stdio::null()).kill_on_drop(true).output().await?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
    }
    let program = Path::new(command.as_std().get_program())
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    Err(Failed::Program {
        program,
        output: String::from_utf8_lossy(&output.stderr).trim().to_string(),
    })
}

/// Xcode's compilers, for the app's platform.
pub struct Compiler {
    swiftc: PathBuf,
    clang: PathBuf,
    pub sdk: String,
    pub target: String,
}

impl Compiler {
    /// The ones that build `module`; `None` when the build's log didn't say its platform.
    pub async fn of(module: &Module) -> Result<Option<Self>, Failed> {
        let (Some(sdk), Some(target)) = (module.argument("-sdk"), module.argument("-target")) else {
            return Ok(None);
        };
        let find = async |tool: &str| -> Result<PathBuf, Failed> {
            let path = checked(Command::new("/usr/bin/xcrun").args(["--find", tool])).await?;
            Ok(path.trim().into())
        };
        Ok(Some(Self {
            swiftc: find("swiftc").await?,
            clang: find("clang").await?,
            sdk: sdk.to_string(),
            target: target.to_string(),
        }))
    }

    pub fn swift(&self) -> Command {
        let mut command = Command::new(&self.swiftc);
        command.args(["-target", &self.target, "-sdk", &self.sdk]);
        command
    }

    pub fn clang(&self) -> Command {
        let mut command = Command::new(&self.clang);
        command.args(["-target", &self.target, "-isysroot", &self.sdk]);
        command
    }

    /// Where the toolchain keeps Swift's libraries for the platform: `macosx` for `MacOSX27.1.sdk`.
    fn libraries(&self) -> Option<PathBuf> {
        let sdk = Path::new(&self.sdk).file_stem()?.to_string_lossy().to_lowercase();
        let platform = sdk.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
        Some(self.swiftc.parent()?.parent()?.join("lib/swift").join(platform))
    }
}

/// One module's part of a patch.
pub struct Part<'a> {
    pub module: &'a Module,
    pub source: String,
}

/// Compiles `parts`, one save's changes, and links them against `executable`. `folder` is always reached by one path: the
/// compiler crashes on a module cache it finds by another.
pub async fn bundle(
    compiler: &Compiler,
    folder: &Path,
    generation: u32,
    parts: &[Part<'_>],
    executable: &Path,
) -> Result<PathBuf, Failed> {
    let objects = futures_util::future::try_join_all(
        parts
            .iter()
            .enumerate()
            .map(|(index, part)| object(compiler, folder, format!("PitonPatch_{generation}_{index}"), part)),
    )
    .await?;
    let bundle = folder.join(format!("{generation}.bundle"));
    let mut link = compiler.clang();
    link.arg("-bundle").arg("-bundle_loader").arg(executable);
    // What's in a framework of the app's, found as it's loaded.
    link.args(["-Xlinker", "-undefined", "-Xlinker", "dynamic_lookup"]);
    if let Some(libraries) = compiler.libraries() {
        link.arg("-L").arg(libraries);
    }
    link.arg("-L").arg(Path::new(&compiler.sdk).join("usr/lib/swift"));
    checked(link.arg("-o").arg(&bundle).args(objects)).await?;
    Ok(bundle)
}

/// Compiles nothing with a module's imports: the first compile fills the module cache, which takes seconds.
pub async fn warm(compiler: &Compiler, folder: &Path, name: &str, module: &Module) -> Result<(), Failed> {
    let part = Part {
        module,
        source: format!("import {name}\nimport SwiftUI\n"),
    };
    object(compiler, folder, format!("PitonWarm_{name}"), &part)
        .await
        .map(drop)
}

async fn object(compiler: &Compiler, folder: &Path, name: String, part: &Part<'_>) -> Result<PathBuf, Failed> {
    std::fs::create_dir_all(folder)?;
    let (source, object) = (folder.join(format!("{name}.swift")), folder.join(format!("{name}.o")));
    std::fs::write(&source, &part.source)?;
    let mut compile = compiler.swift();
    compile
        .args(["-emit-object", "-parse-as-library", "-Onone", "-module-name", &name])
        .args(&part.module.arguments)
        // As the app is built: it may be for an older system than its code needs (`build.rs`).
        .args(["-Xfrontend", "-disable-availability-checking"])
        // Without it, a changed `some View` would have another type than the app's.
        .args(["-enable-experimental-feature", "OpaqueTypeErasure"])
        .args(["-Xfrontend", "-enable-private-imports", "-module-cache-path"])
        .arg(folder.join("modules"))
        .arg("-o")
        .arg(&object)
        .arg(&source);
    checked(&mut compile).await?;
    Ok(object)
}
