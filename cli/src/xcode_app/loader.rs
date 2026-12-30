//! The library in the app that loads patches and redraws what they changed: building it from the source in `loader/`, and
//! talking to it through files in a folder of one launch (`loader/loader.m` lists them).

use std::{
    collections::BTreeMap,
    hash::{DefaultHasher, Hash, Hasher},
    path::{Path, PathBuf},
    time::Duration,
};

use serde::Deserialize;

use super::patch::{Compiler, Failed, checked};

const LOADER: &str = include_str!("loader/loader.m");
const GRAPH: &str = include_str!("loader/graph.swift");

/// How long the app may take to load a patch and redraw.
const ANSWER: Duration = Duration::from_secs(8);
/// How often the files are looked at.
const LOOK: Duration = Duration::from_millis(5);

/// The library for the app's platform, built once in `folder` for each version of its source and the SDK.
pub async fn library(compiler: &Compiler, folder: &Path) -> Result<PathBuf, Failed> {
    let mut hash = DefaultHasher::new();
    (LOADER, GRAPH, &compiler.target, &compiler.sdk).hash(&mut hash);
    let name = format!("loader-{:016x}", hash.finish());
    let library = folder.join(format!("{name}.dylib"));
    if library.exists() {
        return Ok(library);
    }
    let source = folder.join(&name);
    std::fs::create_dir_all(&source)?;
    for (file, text) in [("loader.m", LOADER), ("graph.swift", GRAPH)] {
        std::fs::write(source.join(file), text)?;
    }
    let (object, partial) = (source.join("loader.o"), source.join("loader.dylib"));
    checked(
        compiler
            .clang()
            .args(["-fobjc-arc", "-c"])
            .arg(source.join("loader.m"))
            .arg("-o")
            .arg(&object),
    )
    .await?;
    checked(
        compiler
            .swift()
            .args([
                "-swift-version",
                "5",
                "-module-name",
                "PitonLoader",
                "-parse-as-library",
                "-emit-library",
            ])
            .arg(source.join("graph.swift"))
            .arg(&object)
            .args(["-framework", "Foundation", "-o"])
            .arg(&partial),
    )
    .await?;
    std::fs::rename(partial, &library)?;
    Ok(library)
}

/// What the app said about a patch.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Answer {
    /// How many bodies of each changed type ran again.
    Loaded {
        bodies: BTreeMap<String, u32>,
    },
    Failed {
        reason: String,
    },
}

/// One launch of the app with the library in it.
pub struct Live {
    folder: PathBuf,
    library: PathBuf,
    loaded: u32,
}

impl Live {
    /// A new launch's, in `folder`, which is emptied.
    pub fn new(folder: PathBuf, library: PathBuf) -> std::io::Result<Self> {
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder)?;
        Ok(Self {
            folder,
            library,
            loaded: 0,
        })
    }

    /// What the app needs in its environment.
    pub fn environment(&self) -> [(&'static str, String); 3] {
        [
            ("DYLD_INSERT_LIBRARIES", self.library.display().to_string()),
            ("PITON_LIVE", self.folder.display().to_string()),
            ("PITON_RELOADER", std::process::id().to_string()),
        ]
    }

    /// Whether the library runs in the app.
    pub fn runs(&self) -> bool {
        self.folder.join("app.json").exists()
    }

    /// Whether the app quit as apps do, rather than crashed.
    pub fn quitting(&self) -> bool {
        self.folder.join("quitting").exists()
    }

    /// Asks the app to quit.
    pub fn quit(&self) -> std::io::Result<()> {
        std::fs::write(self.folder.join("quit"), "")
    }

    /// Whether it loaded a patch since it was launched.
    pub fn patched(&self) -> bool {
        self.loaded > 0
    }

    /// Loads the patch at `bundle`, which changes `types`. `runs`: whether the app still does.
    pub async fn load(&mut self, bundle: &Path, types: &[String], runs: impl Fn() -> bool) -> Result<Answer, Failed> {
        self.loaded += 1;
        let file = |extension: &str| self.folder.join(format!("{}.{extension}", self.loaded));
        std::fs::write(file("types"), types.join("\n"))?;
        std::fs::rename(bundle, file("bundle"))?;
        let answered = async {
            loop {
                if let Ok(answer) = std::fs::read(file("json")) {
                    return serde_json::from_slice(&answer)
                        .unwrap_or_else(|e| Answer::Failed { reason: e.to_string() });
                }
                if !runs() {
                    return Answer::Failed {
                        reason: "the app crashed".into(),
                    };
                }
                tokio::time::sleep(LOOK).await;
            }
        };
        Ok(tokio::time::timeout(ANSWER, answered)
            .await
            .unwrap_or_else(|_| Answer::Failed {
                reason: "the app didn't answer".into(),
            }))
    }
}
