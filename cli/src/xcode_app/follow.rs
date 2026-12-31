//! The reloader's loop: it builds and opens the app, then brings it up to date as its sources are saved. A save whose
//! changes are all in bodies is hot reloaded at once. Any other is built once saving pauses, and the app is opened again.
//!
//! A hot reload counts only when a body of every changed type ran again in the app: then the change is on screen.

use std::{
    collections::{BTreeMap, BTreeSet},
    convert::Infallible,
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    process::ExitCode,
    time::{Duration, SystemTime},
};

use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::Command,
    sync::mpsc,
    time::Instant,
};

use super::{
    Ask, Event, SPEC_ENV, Spec, Update,
    build::{BuildError, Builder, Product, Stamp, errors},
    loader::{self, Answer, Live},
    mac::{self, MacApp, Place},
    modules::Modules,
    patch::{self, Compiler, Failed, Part, checked},
    plan::{self, Plan, plan},
};
use crate::project::git;

/// One save is several events, and a tool may write several files at once.
const SETTLE: Duration = Duration::from_millis(40);
/// How long nothing may be saved before a build: an agent's change is often several edits.
const PAUSE: Duration = Duration::from_millis(1500);
/// How often the app is looked at: whether it runs, and what it printed.
const LOOK: Duration = Duration::from_millis(250);
/// How long the app may take to load the library, once it runs.
const LOADS: Duration = Duration::from_secs(5);

/// Runs the reloader until its input closes or the app is over.
pub fn run() -> ExitCode {
    let spec = std::env::var(SPEC_ENV)
        .map_err(|e| e.to_string())
        .and_then(|spec| serde_json::from_str::<Spec>(&spec).map_err(|e| e.to_string()));
    let spec = match spec {
        Ok(spec) => spec,
        Err(e) => {
            eprintln!("piton xcode-app: {SPEC_ENV}: {e}");
            return ExitCode::from(2);
        }
    };
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(runtime) => runtime,
        Err(e) => {
            eprintln!("piton xcode-app: {e}");
            return ExitCode::FAILURE;
        }
    };
    let code = runtime.block_on(serve(spec));
    // Without waiting for the read of an input that's still open.
    runtime.shutdown_background();
    code
}

async fn serve(spec: Spec) -> ExitCode {
    let (asks, asked) = mpsc::unbounded_channel();
    let (closing, closed) = tokio::sync::oneshot::channel::<()>();
    tokio::spawn(async move {
        let mut lines = BufReader::new(tokio::io::stdin()).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            match serde_json::from_str::<Ask>(&line) {
                Ok(ask) => {
                    let _ = asks.send(ask);
                }
                Err(e) => eprintln!("[piton] an ask that can't be read: {e}"),
            }
        }
        let _ = closing.send(());
    });
    let mut launched = None;
    let end = tokio::select! {
        // First: a stop is wanted more than anything under way, which ends as it's dropped.
        biased;
        _ = closed => None,
        Err(end) = follow(spec, asked, &mut launched) => Some(end),
    };
    if let Some(Launched { app, live, .. }) = &launched {
        app.quit(live.as_ref().ok()).await;
    }
    match end {
        None => ExitCode::SUCCESS,
        Some(End::Quit) => {
            say(&Event::Quit);
            ExitCode::SUCCESS
        }
        Some(End::Failed(reason)) => {
            say(&Event::Failed { reason });
            ExitCode::FAILURE
        }
    }
}

fn say(event: &Event) {
    let mut out = std::io::stdout().lock();
    let _ = serde_json::to_writer(&mut out, event);
    let _ = out.write_all(b"\n").and_then(|()| out.flush());
}

/// Why the app isn't run any more.
#[derive(Debug)]
enum End {
    /// The user quit it.
    Quit,
    Failed(String),
}

impl<E: std::error::Error> From<E> for End {
    fn from(e: E) -> Self {
        Self::Failed(e.to_string())
    }
}

/// The running app.
struct Launched {
    app: MacApp,
    /// The library in it, or why nothing can be hot reloaded.
    live: Result<Live, String>,
    prints: [Tail; 2],
}

/// What the app runs of a source file.
enum Loaded {
    Known(String),
    /// It was saved while it was being built: the app may have either version.
    Unknown,
}

/// A build that's needed, once saving pauses.
struct Due {
    at: Instant,
    because: String,
}

/// What came of looking at changed files.
enum Applied {
    /// The app had it all already.
    Nothing,
    Reloaded {
        views: Vec<String>,
    },
    Build {
        because: String,
    },
}

struct Follower<'a> {
    spec: Spec,
    builder: Builder,
    product: Product,
    modules: Modules,
    /// The library for the app, or why nothing can be hot reloaded.
    hot: Result<(Compiler, PathBuf), String>,
    launched: &'a mut Option<Launched>,
    /// Each source file with its module.
    files: BTreeMap<PathBuf, String>,
    loaded: BTreeMap<PathBuf, Loaded>,
    /// The files that aren't as the app runs them.
    behind: BTreeSet<PathBuf>,
    /// Swift files a build didn't take: another target's.
    others: BTreeSet<PathBuf>,
    /// The files saved during the last build, to look at after it.
    newer: Vec<PathBuf>,
    /// Whether the last build failed, so the user is shown that the app is behind.
    kept: bool,
    /// Whether that build may have left some modules newer than the app: a patch compiled with them could take a type for
    /// another than the app has.
    halfway: bool,
    /// Why loaded code isn't on screen: only a build shows it.
    unshown: Option<String>,
    built_at: SystemTime,
    stamp: Stamp,
    due: Option<Due>,
    generation: u32,
    launches: u32,
}

/// Runs the app until it ends.
async fn follow(
    spec: Spec,
    mut asks: mpsc::UnboundedReceiver<Ask>,
    launched: &mut Option<Launched>,
) -> Result<Infallible, End> {
    let builder = Builder::new(Path::new("."), &spec.name, spec.app.clone())?;
    let product = builder.product().await?;
    eprintln!("[piton] building {}", spec.app.scheme);
    let built_at = SystemTime::now();
    let modules = builder.build(&product).await?;
    let (saves, mut saved) = mpsc::unbounded_channel();
    let mut watching = Watching::new(saves)?;
    let mut follower = Follower {
        hot: Err(String::new()),
        stamp: Stamp::of(&product.bundle),
        spec,
        builder,
        product,
        modules,
        launched,
        files: BTreeMap::new(),
        loaded: BTreeMap::new(),
        behind: BTreeSet::new(),
        others: BTreeSet::new(),
        newer: Vec::new(),
        kept: false,
        halfway: false,
        unshown: None,
        built_at,
        due: None,
        generation: 0,
        launches: 0,
    };
    follower.hot = follower.hot_reload().await;
    if let Err(because) = &follower.hot {
        eprintln!("[piton] every change is built: {because}");
    }
    follower.read_sources();
    watching.follow(&follower.roots());
    follower.open(Place::Behind).await?;
    say(&Event::Ready);
    follower.warm().await;
    let mut dirty: BTreeSet<PathBuf> = BTreeSet::new();
    let mut look = tokio::time::interval(LOOK);
    look.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        let due = follower.due.as_ref().map(|due| due.at);
        let pause = async {
            match due {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            ask = asks.recv() => match ask {
                // The input closed: `serve` ends this.
                None => std::future::pending().await,
                Some(Ask::Open) => {
                    if let Err(e) = mac::bring_to_front(&follower.product.bundle).await {
                        eprintln!("[piton] the app didn't come to the front: {e}");
                    }
                }
                Some(Ask::Reload) => {
                    dirty.clear();
                    let update = follower.reload().await?;
                    say(&Event::Updated { update, asked: true });
                }
            },
            Some(path) = saved.recv() => {
                dirty.insert(path);
                tokio::time::sleep(SETTLE).await;
                while let Ok(path) = saved.try_recv() {
                    dirty.insert(path);
                }
            }
            () = pause => {
                let because = follower.due.take().map(|due| due.because).unwrap_or_default();
                let update = follower.rebuild(because, Opens::WhenChanged).await?;
                say(&Event::Updated { update, asked: false });
            }
            _ = look.tick() => {
                follower.over()?;
                if follower.crashed_after_a_patch() {
                    let because = "it crashed after a hot reload".to_string();
                    let update = follower.rebuild(because, Opens::Always).await?;
                    say(&Event::Updated { update, asked: false });
                }
            }
        }
        dirty.extend(follower.newer.drain(..));
        if !dirty.is_empty() {
            let applied = follower.look_at(std::mem::take(&mut dirty)).await?;
            follower.due = match applied {
                Applied::Nothing => {
                    // What didn't build is undone.
                    if std::mem::take(&mut follower.kept) {
                        let update = Update::Unchanged;
                        say(&Event::Updated { update, asked: false });
                    }
                    None
                }
                Applied::Reloaded { views } => {
                    let update = Update::Reloaded { views };
                    say(&Event::Updated { update, asked: false });
                    None
                }
                Applied::Build { because } => Some(Due {
                    at: Instant::now() + PAUSE,
                    because,
                }),
            };
        }
        watching.follow(&follower.roots());
    }
}

/// Whether a build opens the app again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Opens {
    WhenChanged,
    /// It isn't running.
    Always,
}

impl Follower<'_> {
    /// What hot reload needs, or why this app can't have it.
    async fn hot_reload(&self) -> Result<(Compiler, PathBuf), String> {
        if mac::is_sandboxed(&self.product.bundle).await {
            return Err("the app has the App Sandbox, which keeps hot reload out".into());
        }
        let Some((_, module)) = self.modules.iter().next() else {
            return Err("the build compiled no Swift".into());
        };
        let compiler = Compiler::of(module).await.map_err(|e| e.to_string())?;
        let compiler = compiler.ok_or("the build's log doesn't say how it compiled")?;
        let library = loader::library(&compiler, &self.builder.folder)
            .await
            .map_err(|e| e.to_string())?;
        Ok((compiler, library))
    }

    /// The checkout's own files among a module's: not what the build generated, nor a package's it fetched.
    fn own(&self, file: &Path) -> bool {
        let inside = file.strip_prefix(self.builder.checkout());
        inside.is_ok_and(|inside| {
            !inside
                .components()
                .any(|part| part.as_os_str().to_string_lossy().starts_with('.'))
        })
    }

    /// Reads the sources as the last build had them.
    fn read_sources(&mut self) {
        self.files = self
            .modules
            .iter()
            .flat_map(|(name, module)| module.files.iter().map(move |file| (file, name)))
            .filter_map(|(file, name)| Some((std::fs::canonicalize(file).ok()?, name.to_string())))
            .filter(|(file, _)| self.own(file))
            .collect();
        self.loaded.clear();
        self.unshown = None;
        for file in std::mem::take(&mut self.behind) {
            if !self.files.contains_key(&file) {
                self.others.insert(file);
            }
        }
        for file in self.files.keys() {
            let loaded = match (changed_since(file, self.built_at), std::fs::read_to_string(file)) {
                (false, Ok(source)) => Loaded::Known(source),
                (true, _) | (false, Err(_)) => {
                    self.newer.push(file.clone());
                    Loaded::Unknown
                }
            };
            self.loaded.insert(file.clone(), loaded);
        }
    }

    /// The folder each module's files are in.
    fn roots(&self) -> BTreeSet<PathBuf> {
        let mut roots: BTreeMap<&str, PathBuf> = BTreeMap::new();
        for (file, module) in &self.files {
            let folder = file.parent().unwrap_or(file);
            roots
                .entry(module)
                .and_modify(|root| while !folder.starts_with(&*root) && root.pop() {})
                .or_insert_with(|| folder.to_path_buf());
        }
        roots.into_values().collect()
    }

    async fn open(&mut self, place: Place) -> Result<(), End> {
        self.launches += 1;
        let folder = self.builder.folder.join("live");
        let file = |name: &str| folder.with_file_name(name);
        let (output, errors) = (file("output.log"), file("errors.log"));
        for file in [&output, &errors] {
            std::fs::write(file, "")?;
        }
        let mut environment: Vec<(String, String)> = self.spec.environment.clone().into_iter().collect();
        let live = match &self.hot {
            Ok((_, library)) => {
                let live = Live::new(folder, library.clone())?;
                environment.extend(live.environment().map(|(name, value)| (name.to_string(), value)));
                Ok(live)
            }
            Err(because) => Err(because.clone()),
        };
        let opened = MacApp::open(&self.product, place, &environment, [&output, &errors]).await?;
        let mut prints = [Tail::new(output), Tail::new(errors)];
        let Some(app) = opened else {
            prints.iter_mut().for_each(Tail::pass_on);
            return Err(End::Failed("the app didn't start, or ended at once".into()));
        };
        *self.launched = Some(Launched { app, live, prints });
        self.loads().await;
        Ok(())
    }

    /// Waits until the library runs in the app. Without it, every change is built.
    async fn loads(&mut self) {
        let Some(launched) = self.launched.as_mut() else { return };
        let Ok(live) = &launched.live else { return };
        let runs = async {
            while !live.runs() {
                tokio::time::sleep(LOOK / 10).await;
            }
        };
        if tokio::time::timeout(LOADS, runs).await.is_err() {
            let because = "macOS kept Piton's library out of the app".to_string();
            eprintln!("[piton] every change is built: {because}");
            launched.live = Err(because);
        }
    }

    /// Fills the compiler's caches, so the first save isn't slow.
    async fn warm(&self) {
        let Ok((compiler, _)) = &self.hot else { return };
        let own: BTreeSet<&String> = self.files.values().collect();
        let folder = self.patches();
        let warmed = own.into_iter().filter_map(|name| {
            let module = self.modules.get(name)?;
            Some(patch::warm(compiler, &folder, name, module))
        });
        for warmed in futures_util::future::join_all(warmed).await {
            if let Err(e) = warmed {
                eprintln!("[piton] a module can't be hot reloaded: {e}");
            }
        }
    }

    fn patches(&self) -> PathBuf {
        self.builder.folder.join("patches")
    }

    /// Brings the app up to date with every file, now.
    async fn reload(&mut self) -> Result<Update, End> {
        // Saves may not have been heard of yet.
        let all = self.files.keys().cloned().collect();
        let applied = self.look_at(all).await?;
        let due = self.due.take().map(|due| due.because);
        let because = match (applied, due, self.unfollowed().await) {
            (Applied::Build { because }, _, _) => because,
            (Applied::Nothing | Applied::Reloaded { .. }, _, Some(file)) => format!("{file} changed"),
            (Applied::Reloaded { views }, _, None) => return Ok(Update::Reloaded { views }),
            // What it was for is undone.
            (Applied::Nothing, _, None) => return Ok(Update::Unchanged),
        };
        self.rebuild(because, Opens::WhenChanged).await
    }

    /// A file that isn't followed and changed since the last build began: a resource, the project itself, a new file.
    async fn unfollowed(&self) -> Option<String> {
        let checkout = self.builder.checkout();
        // Often generated, so Git may ignore it.
        let project = checkout.join(&self.spec.app.project);
        for file in ["project.pbxproj", "contents.xcworkspacedata"] {
            if changed_since(&project.join(file), self.built_at) {
                return Some(self.spec.app.project.clone());
            }
        }
        let args = ["ls-files", "-z", "--cached", "--others", "--exclude-standard", "--"];
        let files = match git::command(checkout, &args) {
            Ok(list) => {
                let mut list = Command::from(list);
                list.arg(self.builder.project_folder()).args(self.roots());
                checked(&mut list).await.ok()
            }
            Err(_) => None,
        };
        let Some(files) = files else {
            // Not Git's: nothing says which files are the project's own.
            return Some("a file that isn't followed may have".into());
        };
        let changed = files.split('\0').filter(|file| !file.is_empty()).find(|file| {
            let path = checkout.join(file);
            !self.files.contains_key(&path) && changed_since(&path, self.built_at)
        });
        changed.map(str::to_string)
    }

    /// Compares `dirty`, and what was behind already, with what the app runs, and hot reloads it when all of it can be.
    async fn look_at(&mut self, dirty: BTreeSet<PathBuf>) -> Result<Applied, End> {
        for file in dirty {
            let new =
                !self.files.contains_key(&file) && !self.others.contains(&file) && self.own(&file) && file.exists();
            if new || self.files.contains_key(&file) {
                self.behind.insert(file);
            }
        }
        self.generation += 1;
        let mut build = self.unshown.clone();
        let mut patches: Vec<(String, plan::Replacement)> = Vec::new();
        let mut sources: Vec<(PathBuf, String)> = Vec::new();
        for file in self.behind.clone() {
            let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let because = match (
                self.files.get(&file),
                self.loaded.get(&file),
                std::fs::read_to_string(&file),
            ) {
                (None, _, Ok(_)) => format!("{name} is new"),
                (None, _, Err(_)) => {
                    self.behind.remove(&file);
                    continue;
                }
                (Some(_), _, Err(_)) => format!("{name} is gone"),
                (Some(_), None | Some(Loaded::Unknown), Ok(_)) => format!("{name} was saved during the last build"),
                (Some(module), Some(Loaded::Known(old)), Ok(new)) => {
                    match plan(old, &new, module, &name, self.generation) {
                        Plan::Same => {
                            self.behind.remove(&file);
                            continue;
                        }
                        Plan::Build { because } => because,
                        Plan::Replace(replacement) => {
                            patches.push((module.clone(), replacement));
                            sources.push((file, new));
                            continue;
                        }
                    }
                }
            };
            build.get_or_insert(because);
        }
        if let Some(because) = build {
            return Ok(Applied::Build { because });
        }
        if patches.is_empty() {
            return Ok(Applied::Nothing);
        }
        if self.halfway {
            let because = "the build before it failed".to_string();
            return Ok(Applied::Build { because });
        }
        let applied = self.patch(patches).await;
        match &applied {
            Ok(_) | Err(Unpatched::Unshown(_)) => {
                for (file, source) in sources {
                    self.behind.remove(&file);
                    self.loaded.insert(file, Loaded::Known(source));
                }
            }
            Err(Unpatched::Unloaded(_)) => {}
        }
        match applied {
            Ok(views) => Ok(Applied::Reloaded { views }),
            Err(Unpatched::Unloaded(because)) => Ok(Applied::Build { because }),
            Err(Unpatched::Unshown(because)) => {
                self.unshown = Some(because.clone());
                Ok(Applied::Build { because })
            }
        }
    }

    /// Loads `patches`, each with its module, into the app, and returns the views that show them.
    async fn patch(&mut self, patches: Vec<(String, plan::Replacement)>) -> Result<Vec<String>, Unpatched> {
        let folder = self.patches();
        let unloaded = |e: Failed| {
            eprintln!(
                "[piton] a change can't be hot reloaded:\n{}",
                errors(&e.to_string(), &folder)
            );
            Unpatched::Unloaded("it doesn't compile by itself".into())
        };
        let (compiler, _) = self
            .hot
            .as_ref()
            .map_err(|because| Unpatched::Unloaded(because.clone()))?;
        let gone = || Unpatched::Unloaded("the app isn't running".into());
        let Launched { app, live, .. } = self.launched.as_mut().ok_or_else(gone)?;
        let app = *app;
        let live = live.as_mut().map_err(|because| Unpatched::Unloaded(because.clone()))?;
        let mut types = Vec::new();
        let mut parts = Vec::new();
        for (name, plan::Replacement { source, types: changed }) in patches {
            types.extend(changed.into_iter().map(|changed| format!("{name}.{changed}")));
            let module = self.modules.get(&name).ok_or_else(gone)?;
            parts.push(Part { module, source });
        }
        types.sort();
        types.dedup();
        let bundle = patch::bundle(compiler, &folder, self.generation, &parts, &self.product.executable);
        let bundle = bundle.await.map_err(unloaded)?;
        match live.load(&bundle, &types, || app.runs()).await.map_err(unloaded)? {
            // It may have been loaded and then failed: only a build is sure.
            Answer::Failed { reason } => Err(Unpatched::Unshown(reason)),
            Answer::Loaded { bodies } => {
                let short = |name: &String| name.split_once('.').map_or(name.clone(), |(_, name)| name.to_string());
                let unshown = types.iter().find(|name| bodies.get(*name).copied().unwrap_or(0) == 0);
                match unshown {
                    Some(name) => Err(Unpatched::Unshown(format!("{} isn't a view on screen", short(name)))),
                    None => Ok(types.iter().map(short).collect()),
                }
            }
        }
    }

    /// Builds the app, and opens it again as `opens` says.
    async fn rebuild(&mut self, because: String, opens: Opens) -> Result<Update, End> {
        say(&Event::Building);
        eprintln!("[piton] building: {because}");
        let built_at = SystemTime::now();
        let modules = match self.builder.build(&self.product).await {
            Ok(modules) => modules,
            Err(BuildError::Refused(errors)) => {
                eprintln!("[piton] it doesn't build:\n{errors}");
                (self.kept, self.halfway) = (true, true);
                return match opens {
                    Opens::WhenChanged => Ok(Update::Kept { because: errors }),
                    Opens::Always => Err(End::Failed(format!("{because}, and it doesn't build:\n{errors}"))),
                };
            }
            Err(e @ (BuildError::NoApp { .. } | BuildError::Failed(_) | BuildError::Io(_))) => return Err(e.into()),
        };
        (self.kept, self.halfway) = (false, false);
        self.modules = modules;
        self.built_at = built_at;
        self.read_sources();
        let stamp = Stamp::of(&self.product.bundle);
        let changed = stamp != self.stamp;
        self.stamp = stamp;
        match (opens, changed) {
            (Opens::WhenChanged, false) => return Ok(Update::Unchanged),
            (Opens::WhenChanged, true) | (Opens::Always, _) => {}
        }
        match opens {
            // It may have ended while it was built: one the user quit isn't opened again.
            Opens::WhenChanged => self.over()?,
            Opens::Always => {}
        }
        let mut place = Place::Behind;
        if let Some(Launched { app, live, .. }) = &*self.launched {
            if app.in_front().await {
                place = Place::InFront;
            }
            app.quit(live.as_ref().ok()).await;
        }
        self.open(place).await?;
        Ok(Update::Relaunched { because })
    }

    /// Passes on what the app printed. An error once it ended, unless it crashed after a patch: then a build brings it back.
    fn over(&mut self) -> Result<(), End> {
        let Some(launched) = self.launched.as_mut() else {
            return Ok(());
        };
        for tail in &mut launched.prints {
            tail.pass_on();
        }
        if launched.app.runs() {
            return Ok(());
        }
        match &launched.live {
            // macOS tells how a process ended only to the one that started it.
            Err(_) => Err(End::Failed(
                "the app ended. Piton can't tell whether it was quit or crashed, as its library isn't in it".into(),
            )),
            Ok(live) if live.quitting() => Err(End::Quit),
            Ok(live) if live.patched() => Ok(()),
            Ok(_) => Err(End::Failed("the app crashed".into())),
        }
    }

    fn crashed_after_a_patch(&self) -> bool {
        let Some(launched) = self.launched.as_ref() else {
            return false;
        };
        !launched.app.runs()
            && launched
                .live
                .as_ref()
                .is_ok_and(|live| live.patched() && !live.quitting())
    }
}

/// Why a patch isn't what the user sees.
enum Unpatched {
    /// The app is as it was.
    Unloaded(String),
    /// The app has it, but not on screen.
    Unshown(String),
}

/// Whether `file` was written after `time`. One that isn't there wasn't.
fn changed_since(file: &Path, time: SystemTime) -> bool {
    std::fs::metadata(file)
        .and_then(|meta| meta.modified())
        .is_ok_and(|modified| modified >= time)
}

/// A file the app prints to, and how much of it was passed on.
struct Tail {
    file: PathBuf,
    read: u64,
}

impl Tail {
    fn new(file: PathBuf) -> Self {
        Self { file, read: 0 }
    }

    /// Prints what's new in it with the reloader's own output, which goes to the run's.
    fn pass_on(&mut self) {
        let mut text = Vec::new();
        let read = std::fs::File::open(&self.file).and_then(|mut file| {
            file.seek(SeekFrom::Start(self.read))?;
            file.read_to_end(&mut text)
        });
        if let Ok(read) = read {
            self.read += read as u64;
            let _ = std::io::stderr().write_all(&text);
        }
    }
}

/// Hears of saved Swift files in the modules' folders.
struct Watching {
    watcher: RecommendedWatcher,
    folders: BTreeSet<PathBuf>,
}

impl Watching {
    fn new(saves: mpsc::UnboundedSender<PathBuf>) -> notify::Result<Self> {
        let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            for path in event.map(|event| event.paths).unwrap_or_default() {
                if path.extension().is_some_and(|extension| extension == "swift") {
                    let _ = saves.send(path);
                }
            }
        })?;
        Ok(Self {
            watcher,
            folders: BTreeSet::new(),
        })
    }

    /// Watches `folders` and no others.
    fn follow(&mut self, folders: &BTreeSet<PathBuf>) {
        if *folders == self.folders {
            return;
        }
        for gone in self.folders.difference(folders) {
            let _ = self.watcher.unwatch(gone);
        }
        for new in folders.difference(&self.folders) {
            if let Err(e) = self.watcher.watch(new, RecursiveMode::Recursive) {
                eprintln!("[piton] can't follow {}: {e}", new.display());
            }
        }
        self.folders = folders.clone();
    }
}
