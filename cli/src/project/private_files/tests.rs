//! Tests of private files with real Git and real files: what's private, what refuses a write, and the list of every place in Piton that changes files.

use std::os::unix::fs::{PermissionsExt, symlink};

use super::{trial::Place, *};
use crate::project::place::tests::Disk;

const PLAN: &str = "work/P-1/plan.md";
const SETTINGS: &str = ".piton/config.local.toml";
const SECRET: &str = "a private line";
const PLAIN: Write<'static> = Write {
    content: SECRET,
    root: None,
    over: Over::Anything,
    new: NewMode::Readable,
};

/// A second process that does something over and over beside a test. It ends with this value, so with a test that fails too,
/// and by itself after a minute.
pub(crate) struct Meanwhile {
    child: std::process::Child,
    stop: PathBuf,
}

impl Meanwhile {
    /// Runs `script` in `folder` until a file is at `stop`.
    pub(crate) fn runs(script: &str, folder: &Path, stop: PathBuf) -> Self {
        let script = format!("while [ ! -e \"$0\" ] && [ $SECONDS -lt 60 ]; do {script}; done");
        let child = std::process::Command::new("bash")
            .args(["-c", &script])
            .arg(&stop)
            .current_dir(folder)
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        Self { child, stop }
    }
}

impl Drop for Meanwhile {
    fn drop(&mut self) {
        // It ends after its round, so nothing is left half done. Without the file, it's ended.
        if std::fs::write(&self.stop, "").is_err() {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }
}

#[test]
fn what_runs_beside_a_test_ends_when_the_test_fails() {
    let dir = tempfile::tempdir().unwrap();
    let mut pid = 0;
    let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let beside = Meanwhile::runs("sleep 0.01", dir.path(), dir.path().join("stop"));
        pid = beside.child.id();
        panic!("on purpose");
    }));
    assert!(failed.is_err() && pid > 0);
    let there = nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid as i32), None);
    assert_eq!(there, Err(nix::errno::Errno::ESRCH));
}

/// Everything below `folder`, Git's files too, with what it holds.
pub(crate) fn everything(folder: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    let mut found = std::collections::BTreeMap::new();
    for entry in std::fs::read_dir(folder).unwrap().flatten() {
        let (path, kind) = (entry.path(), entry.file_type().unwrap());
        if kind.is_dir() {
            found.extend(everything(&path));
            found.insert(path, Vec::new());
        } else if kind.is_symlink() {
            let to = std::fs::read_link(&path).unwrap();
            found.insert(path, to.into_os_string().into_encoded_bytes());
        } else {
            let held = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            found.insert(path, held);
        }
    }
    found
}

/// The local settings `path` names, of the checkout it's in.
fn settings_at(path: &Path) -> PrivateFile {
    let source = path.parent().unwrap().parent().unwrap();
    let target = std::fs::canonicalize(path).unwrap_or(path.to_path_buf());
    PrivateFile::of(of(source, source), path, &target).unwrap().unwrap()
}

fn of<'a>(source: &'a Path, checkout: &'a Path) -> For<'a> {
    For { source, checkout }
}

/// A project as setup leaves it, with a worker, and a folder outside that nothing may ever arrive in.
struct Project {
    disk: Disk,
    source: PathBuf,
    worker: PathBuf,
    outside: PathBuf,
}

fn run(at: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(at)
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        // Git would go on changing its own files in the background.
        .args(["-c", "maintenance.auto=false"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

impl Project {
    fn new() -> Self {
        let project = Self::without_rules();
        std::fs::write(project.source.join(".gitignore"), "/.piton/.local\n/.piton/*.local.*\n").unwrap();
        std::fs::write(project.worker.join(".gitignore"), "/.piton/.local\n").unwrap();
        project
    }

    fn without_rules() -> Self {
        let disk = Disk::new();
        let source = disk.repository("app");
        let worker = disk.worker(&source, "fix");
        let outside = disk.root.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::create_dir_all(source.join(SHARED_PATH)).unwrap();
        std::fs::create_dir_all(worker.join(PITON_DIR)).unwrap();
        symlink(source.join(SHARED_PATH), worker.join(SHARED_PATH)).unwrap();
        Self {
            disk,
            source,
            worker,
            outside,
        }
    }

    fn plan(&self) -> PrivateFile {
        PrivateFile::work_file(&CheckoutPlace::kept_source(&self.source).unwrap(), PLAN).unwrap()
    }

    fn plan_of_worker(&self) -> PrivateFile {
        PrivateFile::work_file(&CheckoutPlace::kept_worker(&self.source, "fix").unwrap(), PLAN).unwrap()
    }

    fn settings(&self) -> PrivateFile {
        settings_at(&self.source.join(SETTINGS))
    }

    fn local(&self, path: &str) -> PathBuf {
        self.source.join(SHARED_PATH).join(path)
    }

    /// What a `git add -A` takes from a private file: nothing, and its content is no object of Git's.
    #[track_caller]
    fn git_has_nothing(&self) {
        run(&self.source, &["add", "-A"]);
        let staged = run(&self.source, &["ls-files", "--cached"]);
        assert!(
            !staged.contains("local.toml") && !staged.contains("plan.md"),
            "{staged}"
        );
        let mut hash = std::process::Command::new("git")
            .args(["hash-object", "--stdin"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        std::io::Write::write_all(&mut hash.stdin.take().unwrap(), SECRET.as_bytes()).unwrap();
        let hash = String::from_utf8(hash.wait_with_output().unwrap().stdout).unwrap();
        let there = std::process::Command::new("git")
            .arg("-C")
            .arg(&self.source)
            .args(["cat-file", "-e", hash.trim()])
            .output()
            .unwrap();
        assert!(!there.status.success(), "Git has its content");
    }

    /// Nothing is outside, and no temporary file is left.
    #[track_caller]
    fn nothing_elsewhere(&self) {
        assert_eq!(std::fs::read_dir(&self.outside).unwrap().count(), 0, "written outside");
        let mut folders = vec![self.source.join(PITON_DIR)];
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                assert!(!name.starts_with(".piton-"), "left: {}", entry.path().display());
                if entry.file_type().unwrap().is_dir() {
                    folders.push(entry.path());
                }
            }
        }
    }
}

fn write(file: &PrivateFile) -> std::result::Result<Option<RuleAdded>, WriteFailed> {
    file.write(PLAIN)
}

#[track_caller]
fn refused(file: &PrivateFile) -> Exposure {
    let before = std::fs::read(&file.target).ok();
    let exposure = match split(write(file)).1 {
        Err(WriteFailed::Exposed(exposure)) => exposure,
        other => panic!("written, or failed otherwise: {other:?}"),
    };
    assert_eq!(std::fs::read(&file.target).ok(), before, "nothing is written");
    exposure
}

#[test]
fn a_work_file_is_written_where_git_ignores_it() {
    let project = Project::new();
    for file in [project.plan(), project.plan_of_worker()] {
        assert_eq!(write(&file).unwrap(), None);
        assert_eq!(std::fs::read_to_string(project.local(PLAN)).unwrap(), SECRET);
        // Again, over itself.
        assert_eq!(write(&file).unwrap(), None);
    }
    project.git_has_nothing();
    project.nothing_elsewhere();
    // Setup's other forms: a private one, and a file in `.piton/`.
    std::fs::write(project.source.join(".gitignore"), "").unwrap();
    std::fs::write(project.source.join(".git/info/exclude"), "/.piton\n").unwrap();
    write(&project.plan()).unwrap();
    std::fs::write(project.source.join(".git/info/exclude"), "").unwrap();
    std::fs::write(project.source.join(".piton/.gitignore"), "/.local\n").unwrap();
    write(&project.plan()).unwrap();
    project.git_has_nothing();
    // Names Git could read as patterns.
    for name in ["work/P-1/[a]*?.md", ":(top)x/!y.md", "work/é ü.md"] {
        write(&PrivateFile::work_file(&CheckoutPlace::kept_source(&project.source).unwrap(), name).unwrap()).unwrap();
        assert_eq!(std::fs::read_to_string(project.local(name)).unwrap(), SECRET);
    }
    // The first one ever makes the folder.
    std::fs::remove_dir_all(project.source.join(SHARED_PATH)).unwrap();
    write(&project.plan()).unwrap();
}

#[test]
fn a_folder_without_git_has_nothing_to_pick_files_up() {
    let disk = Disk::new();
    let loose = disk.root.join("loose");
    std::fs::create_dir_all(loose.join(PITON_DIR)).unwrap();
    let place = CheckoutPlace::kept_source(&loose).unwrap();
    write(&PrivateFile::work_file(&place, PLAN).unwrap()).unwrap();
    let settings = loose.join(SETTINGS);
    assert_eq!(write(&settings_at(&settings)).unwrap(), None);
    assert!(settings.is_file());
}

#[test]
fn a_work_file_git_would_take_is_refused() {
    let project = Project::new();
    let rules = |text: &str| std::fs::write(project.source.join(".gitignore"), text).unwrap();
    rules("");
    assert!(matches!(refused(&project.plan()), Exposure::NotIgnored { .. }));
    // No rule is added for it.
    assert!(
        !std::fs::read_to_string(project.source.join(".git/info/exclude"))
            .unwrap_or_default()
            .contains(".piton")
    );
    // Only the user's own excludes file, which isn't the repository's.
    let excludes = project.disk.root.join("excludes");
    std::fs::write(&excludes, "/.piton/.local\n").unwrap();
    run(
        &project.source,
        &["config", "core.excludesFile", &excludes.to_string_lossy()],
    );
    assert!(matches!(refused(&project.plan()), Exposure::NotIgnored { .. }));
    // A later rule brings the folder, or only this file, back.
    for back in [
        "/.piton/.local\n!/.piton/.local\n",
        "/.piton/.local/*\n!/.piton/.local/work\n",
        "/.piton/.local/**\n!/.piton/.local/**/\n!plan.md\n",
    ] {
        rules(back);
        let exposure = refused(&project.plan());
        assert!(
            matches!(exposure, Exposure::BroughtBack { .. } | Exposure::NotIgnored { .. }),
            "{back}: {exposure:?}"
        );
    }
    rules("/.piton/.local/*\n!/.piton/.local/work\n!plan.md\n");
    let said = refused(&project.plan()).to_string();
    assert!(said.contains(".gitignore, line 3"), "{said}");
    project.nothing_elsewhere();
}

#[test]
fn what_git_already_has_is_refused() {
    let project = Project::new();
    let in_git = |file: &PrivateFile| assert!(matches!(refused(file), Exposure::InGit { .. }));
    std::fs::create_dir_all(project.local("notes")).unwrap();
    std::fs::write(project.local("notes/a.md"), "x").unwrap();
    std::fs::write(project.source.join(SETTINGS), "x").unwrap();
    // No commit yet.
    run(&project.source, &["add", "-f", ".piton/.local/notes/a.md", SETTINGS]);
    in_git(&project.plan());
    in_git(&project.settings());
    run(&project.source, &["commit", "-qm", "both"]);
    in_git(&project.plan());
    // Its removal isn't committed.
    run(&project.source, &["rm", "-q", "--cached", "-r", ".piton"]);
    in_git(&project.plan());
    in_git(&project.settings());
    run(&project.source, &["commit", "-qm", "removed"]);
    write(&project.plan()).unwrap();
    write(&project.settings()).unwrap();
    // The same folder on a disk that ignores case.
    let blob = run(&project.source, &["hash-object", "-w", ".gitignore"]);
    for (name, file) in [
        (".PITON/.Local/x", project.plan()),
        (".Piton/config.LOCAL.toml", project.settings()),
    ] {
        run(
            &project.source,
            &["update-index", "--add", "--cacheinfo", &format!("100644,{blob},{name}")],
        );
        in_git(&file);
        run(&project.source, &["update-index", "--force-remove", name]);
    }
    write(&project.plan()).unwrap();
    // Another settings file in Git says nothing about this one.
    std::fs::write(project.source.join(".piton/mcp.local.json"), "{}").unwrap();
    run(&project.source, &["add", "-f", ".piton/mcp.local.json"]);
    write(&project.settings()).unwrap();
}

#[test]
fn no_link_is_followed() {
    // Each of these, on the way to the plan, leads outside.
    for part in [
        ".piton",
        ".piton/.local",
        ".piton/.local/work",
        ".piton/.local/work/P-1",
    ] {
        let project = Project::new();
        write(&project.plan()).unwrap();
        let link = project.source.join(part);
        std::fs::rename(&link, project.disk.root.join("moved")).unwrap();
        symlink(&project.outside, &link).unwrap();
        assert!(
            matches!(refused(&project.plan()), Exposure::Redirected { .. }),
            "{part}"
        );
        assert_eq!(std::fs::read_dir(&project.outside).unwrap().count(), 0, "{part}");
    }
    // The file itself.
    let project = Project::new();
    std::fs::create_dir_all(project.local("work/P-1")).unwrap();
    let theirs = project.disk.root.join("theirs");
    std::fs::write(&theirs, "theirs").unwrap();
    symlink(&theirs, project.local(PLAN)).unwrap();
    assert!(write(&project.plan()).is_err());
    assert_eq!(std::fs::read_to_string(&theirs).unwrap(), "theirs");
    project.nothing_elsewhere();
}

#[test]
fn a_workers_link_leads_to_its_source() {
    let project = Project::new();
    let link = project.worker.join(SHARED_PATH);
    let not_linked = |what: &str| {
        let exposure = refused(&project.plan_of_worker());
        assert!(matches!(exposure, Exposure::NotLinked { .. }), "{what}: {exposure:?}");
    };
    std::fs::remove_file(&link).unwrap();
    not_linked("missing");
    std::fs::create_dir(&link).unwrap();
    not_linked("a folder of its own");
    std::fs::remove_dir(&link).unwrap();
    // Another folder for work files, in the worker itself.
    let other = project.worker.join("scratch/.piton/.local");
    std::fs::create_dir_all(other.join("work/P-1")).unwrap();
    symlink(&other, &link).unwrap();
    let target = other.join(PLAN);
    for asked in [link.join(PLAN), target.clone()] {
        let found = PrivateFile::of(of(&project.source, &project.worker), &asked, &target);
        let through_link = asked.starts_with(&link);
        assert_eq!(
            matches!(found, Err(Exposure::NotLinked { .. })),
            through_link,
            "{found:?}"
        );
    }
    std::fs::remove_file(&link).unwrap();
    for to in [project.outside.clone(), project.disk.root.join("nowhere")] {
        symlink(&to, &link).unwrap();
        not_linked("elsewhere");
        std::fs::remove_file(&link).unwrap();
    }
    symlink(project.source.join(SHARED_PATH), &link).unwrap();
    write(&project.plan_of_worker()).unwrap();
    // The link is a file to the clone's own Git.
    std::fs::write(project.worker.join(".gitignore"), "").unwrap();
    assert!(matches!(
        refused(&project.plan_of_worker()),
        Exposure::NotIgnored { .. }
    ));
    // Another checkout has the worker's place.
    let place = CheckoutPlace::kept_worker(&project.source, "fix").unwrap();
    std::fs::rename(&project.worker, project.disk.root.join("away")).unwrap();
    project.disk.repository("app.workers/fix");
    let file = PrivateFile::work_file(&place, PLAN).unwrap();
    assert!(matches!(refused(&file), Exposure::Place(_)));
}

#[test]
fn another_repository_on_the_way_is_refused() {
    for part in [
        ".piton",
        ".piton/.local",
        ".piton/.local/work",
        ".piton/.local/work/P-1",
    ] {
        let project = Project::new();
        write(&project.plan()).unwrap();
        run(&project.source.join(part), &["init", "-q"]);
        assert!(
            matches!(refused(&project.plan()), Exposure::OtherRepository { .. }),
            "{part}"
        );
    }
}

#[test]
fn doubt_refuses() {
    let project = Project::new();
    let cant_tell = |what: &str| {
        for file in [project.plan(), project.settings()] {
            let exposure = refused(&file);
            assert!(
                matches!(exposure, Exposure::CantTell { .. } | Exposure::UnknownRepository { .. }),
                "{what}: {exposure:?}"
            );
        }
    };
    // Git works on another folder here.
    run(
        &project.source,
        &["config", "core.worktree", &project.outside.to_string_lossy()],
    );
    cant_tell("core.worktree");
    run(&project.source, &["config", "--unset", "core.worktree"]);
    // It can't read its index.
    run(&project.source, &["add", ".gitignore"]);
    let index = project.source.join(".git/index");
    let kept = std::fs::read(&index).unwrap();
    std::fs::write(&index, "broken").unwrap();
    cant_tell("a broken index");
    std::fs::write(&index, kept).unwrap();
    let place = CheckoutPlace::kept_source(&project.source).unwrap();
    let plan = PrivateFile::work_file(&place, PLAN).unwrap();
    std::fs::write(project.source.join(".git/config"), "[[bad").unwrap();
    assert!(matches!(refused(&plan), Exposure::CantTell { .. } | Exposure::Place(_)));
    // Names that leave the folder.
    for name in ["../config.toml", "/etc/x", "", "work//x"] {
        assert!(PrivateFile::work_file(&place, name).is_err(), "{name}");
    }
}

/// Git gives no answer in time.
#[test]
fn no_answer_in_time_refuses() {
    for file in [".gitignore", ".piton/.gitignore", ".git/info/exclude"] {
        let project = Project::new();
        let pipe = project.source.join(file);
        let _ = std::fs::create_dir_all(pipe.parent().unwrap());
        let _ = std::fs::remove_file(&pipe);
        nix::unistd::mkfifo(&pipe, nix::sys::stat::Mode::from_bits_truncate(0o644)).unwrap();
        assert!(
            matches!(refused(&project.settings()), Exposure::CantTell { .. }),
            "{file}"
        );
    }
    // And where it reads whose checkout this is.
    let project = Project::new();
    let plan = project.plan();
    let config = project.source.join(".git/config");
    std::fs::remove_file(&config).unwrap();
    nix::unistd::mkfifo(&config, nix::sys::stat::Mode::from_bits_truncate(0o644)).unwrap();
    assert!(matches!(refused(&plan), Exposure::Place(_) | Exposure::CantTell { .. }));
    // Git gives up before it reads the settings: Piton's own look doesn't wait either.
    std::fs::remove_file(project.source.join(".git/HEAD")).unwrap();
    let started = std::time::Instant::now();
    assert!(CheckoutPlace::kept_source(&project.source).is_err());
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
}

#[test]
fn an_unreadable_folder_refuses() {
    let project = Project::new();
    write(&project.plan()).unwrap();
    let folder = project.local("work");
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o000)).unwrap();
    let written = write(&project.plan());
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(
        matches!(written, Err(WriteFailed::Exposed(Exposure::CantTell { .. }))),
        "{written:?}"
    );
}

#[test]
fn nothing_the_repository_configures_runs() {
    let project = Project::new();
    let ran = project.disk.root.join("ran");
    let program = project.disk.root.join("program");
    std::fs::write(&program, format!("#!/bin/sh\ntouch '{}'\n", ran.display())).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let program = program.to_string_lossy().into_owned();
    run(&project.source, &["add", ".gitignore"]);
    run(&project.source, &["commit", "-qm", "x"]);
    for (key, value) in [
        ("core.fsmonitor", program.as_str()),
        ("core.hooksPath", project.disk.root.to_str().unwrap()),
        ("core.sshCommand", &program),
        ("diff.external", &program),
        ("filter.x.clean", &program),
        ("remote.origin.url", "ssh://host/x"),
        ("remote.origin.promisor", "true"),
        ("remote.origin.uploadpack", &program),
        ("extensions.partialClone", "origin"),
        ("core.repositoryFormatVersion", "1"),
    ] {
        run(&project.source, &["config", key, value]);
    }
    // The last commit's tree is missing: Git would fetch it.
    let tree = std::process::Command::new("git")
        .arg("-C")
        .arg(&project.source)
        .args(["rev-parse", "HEAD^{tree}"])
        .env("GIT_NO_LAZY_FETCH", "1")
        .output()
        .unwrap();
    let tree = String::from_utf8(tree.stdout).unwrap().trim().to_string();
    std::fs::remove_file(project.source.join(".git/objects").join(&tree[..2]).join(&tree[2..])).unwrap();
    assert!(matches!(refused(&project.plan()), Exposure::CantTell { .. }));
    assert!(!ran.exists(), "a program of the repository's ran");
}

#[test]
fn local_settings_get_their_rule_once() {
    let project = Project::without_rules();
    let exclude = project.source.join(".git/info/exclude");
    std::fs::create_dir_all(exclude.parent().unwrap()).unwrap();
    std::fs::write(&exclude, "mine").unwrap();
    let added = write(&project.settings()).unwrap().expect("told once");
    assert_eq!(added.file, exclude);
    assert!(added.to_string().contains(SETTINGS_RULE));
    assert_eq!(
        std::fs::read_to_string(&exclude).unwrap(),
        format!("mine\n{SETTINGS_RULE}\n")
    );
    assert_eq!(write(&project.settings()).unwrap(), None);
    assert_eq!(
        std::fs::read_to_string(&exclude).unwrap(),
        format!("mine\n{SETTINGS_RULE}\n")
    );
    project.git_has_nothing();
    // Ignored some other way: nothing is added.
    std::fs::write(&exclude, "").unwrap();
    std::fs::write(project.source.join(".gitignore"), "*.local.toml\n").unwrap();
    assert_eq!(write(&project.settings()).unwrap(), None);
    // Brought back, or in Git: refused, and nothing is added either.
    std::fs::write(project.source.join(".gitignore"), "!/.piton/*.local.*\n").unwrap();
    let exposure = refused(&project.settings());
    assert!(exposure.to_string().contains(".gitignore, line 1"), "{exposure}");
    std::fs::write(project.source.join(".gitignore"), "").unwrap();
    run(&project.source, &["add", "-f", SETTINGS]);
    assert!(matches!(refused(&project.settings()), Exposure::InGit { .. }));
    assert_eq!(std::fs::read_to_string(&exclude).unwrap(), "");
}

#[test]
fn the_rule_goes_only_into_the_repositorys_own_file() {
    // A link in the exclude file's place, or above it, and a folder.
    let theirs = |project: &Project| {
        let file = project.disk.root.join("theirs");
        std::fs::write(&file, "theirs").unwrap();
        file
    };
    type Plant = fn(&Path, &Path);
    let plant: [(&str, Plant); 3] = [
        ("a link", |info, theirs| {
            std::fs::create_dir(info).unwrap();
            symlink(theirs, info.join("exclude")).unwrap();
        }),
        ("a linked folder", |info, theirs| {
            let folder = theirs.with_file_name("info");
            std::fs::create_dir(&folder).unwrap();
            std::fs::write(folder.join("exclude"), "theirs").unwrap();
            symlink(folder, info).unwrap();
        }),
        ("a folder", |info, _| {
            std::fs::create_dir_all(info.join("exclude")).unwrap()
        }),
    ];
    for (what, plant) in plant {
        let project = Project::without_rules();
        let theirs = theirs(&project);
        let info = project.source.join(".git/info");
        let _ = std::fs::remove_dir_all(&info);
        plant(&info, &theirs);
        let exposure = refused(&project.settings());
        assert!(
            // Git itself stops at a folder there.
            matches!(exposure, Exposure::RuleNotAdded { .. } | Exposure::CantTell { .. }),
            "{what}: {exposure:?}"
        );
        assert_eq!(std::fs::read_to_string(&theirs).unwrap(), "theirs", "{what}");
        let linked = theirs.with_file_name("info").join("exclude");
        assert!(
            !linked.exists() || std::fs::read_to_string(linked).unwrap() == "theirs",
            "{what}"
        );
    }
    // A linked worktree reads the main repository's.
    let project = Project::without_rules();
    run(&project.source, &["commit", "-q", "--allow-empty", "-m", "x"]);
    let tree = project.disk.root.join("tree");
    run(&project.source, &["worktree", "add", "-q", &tree.to_string_lossy()]);
    std::fs::create_dir(tree.join(PITON_DIR)).unwrap();
    let settings = tree.join(SETTINGS);
    let added = write(&settings_at(&settings)).unwrap().unwrap();
    assert_eq!(added.file, project.source.join(".git/info/exclude"));
}

#[test]
fn linked_settings_are_checked_where_they_lead() {
    let project = Project::new();
    let dotfiles = project.disk.repository("dotfiles");
    let target = dotfiles.join("app.toml");
    std::fs::write(&target, "a = 1\n").unwrap();
    symlink(&target, project.source.join(SETTINGS)).unwrap();
    // Asked for by the link: `named` gets where it leads.
    assert!(matches!(refused(&project.settings()), Exposure::NotIgnored { .. }));
    assert!(
        !std::fs::read_to_string(dotfiles.join(".git/info/exclude"))
            .unwrap_or_default()
            .contains("app")
    );
    std::fs::write(dotfiles.join(".gitignore"), "app.toml\n").unwrap();
    assert_eq!(write(&project.settings()).unwrap(), None);
    assert_eq!(std::fs::read_to_string(&target).unwrap(), SECRET);
    assert!(
        project.source.join(SETTINGS).symlink_metadata().unwrap().is_symlink(),
        "the link stays"
    );
    run(&dotfiles, &["add", "-f", "app.toml"]);
    assert!(matches!(refused(&project.settings()), Exposure::InGit { .. }));
    run(&dotfiles, &["rm", "-q", "--cached", "app.toml"]);
    write(&project.settings()).unwrap();
    // The project's Git has the link.
    run(&project.source, &["add", "-f", SETTINGS]);
    assert!(matches!(refused(&project.settings()), Exposure::InGit { .. }));
}

/// Everything anyone can change between the check and the rename.
#[test]
fn a_change_during_the_write_is_noticed() {
    type Meanwhile = fn(&Project, &Path);
    let changes: [(&str, Meanwhile); 6] = [
        ("the rule goes", |p, _| {
            std::fs::write(p.source.join(".gitignore"), "").unwrap()
        }),
        ("a rule brings it back", |p, _| {
            std::fs::write(
                p.source.join(".gitignore"),
                "/.piton/*\n!/.piton/.local\n!/.piton/*.local.*\n",
            )
            .unwrap();
        }),
        ("one is staged", |p, _| {
            std::fs::write(p.local("x"), "x").unwrap();
            let blob = run(&p.source, &["hash-object", "-w", ".gitignore"]);
            let entry = format!("100644,{blob},{SETTINGS}");
            run(&p.source, &["add", "-f", ".piton/.local/x"]);
            run(&p.source, &["update-index", "--add", "--cacheinfo", &entry]);
        }),
        ("the folder is another", |p, _| {
            std::fs::rename(p.source.join(PITON_DIR), p.disk.root.join("moved")).unwrap();
            std::fs::create_dir_all(p.local("work/P-1")).unwrap();
        }),
        ("the content is changed", |_, unseen| {
            std::fs::write(unseen, "theirs").unwrap()
        }),
        ("the file is replaced", |_, unseen| {
            std::fs::remove_file(unseen).unwrap();
            std::fs::write(unseen, SECRET).unwrap();
        }),
    ];
    for (what, change) in changes {
        for of in [Project::plan, Project::settings] {
            let project = Project::new();
            let file = of(&project);
            let written = file.write_with(PLAIN, &mut |unseen| change(&project, unseen));
            let written = split(written).1;
            assert!(matches!(written, Err(WriteFailed::Exposed(_))), "{what}: {written:?}");
            assert!(!file.target.exists(), "{what}");
            project.nothing_elsewhere();
        }
    }
}

#[test]
fn git_never_sees_the_content_during_the_write() {
    for of in [Project::plan, Project::settings] {
        let project = Project::new();
        let file = of(&project);
        let written = file.write_with(PLAIN, &mut |unseen| {
            assert_eq!(std::fs::read_to_string(unseen).unwrap(), SECRET);
            std::fs::write(project.source.join(".gitignore"), "").unwrap();
            project.git_has_nothing();
            run(&project.source, &["add", "-f", "."]);
            project.git_has_nothing();
        });
        assert!(written.is_err());
        project.git_has_nothing();
    }
}

/// A second process swaps `.piton/.local` for a link outside, and back, while files are written.
#[test]
fn a_process_that_swaps_the_folder_never_gets_a_file_outside() {
    let project = Project::new();
    let local = project.source.join(SHARED_PATH);
    let script = format!(
        "mv '{0}' away && ln -s '{1}' '{0}'; rm '{0}'; mv away '{0}'",
        local.display(),
        project.outside.display()
    );
    let root = &project.disk.root;
    let swapping = Meanwhile::runs(&script, root, root.join("stop"));
    let place = CheckoutPlace::kept_source(&project.source).unwrap();
    let mut refusals = 0;
    for n in 0..40 {
        let file = PrivateFile::work_file(&place, &format!("work/P-{n}/plan.md")).unwrap();
        refusals += usize::from(write(&file).is_err());
    }
    drop(swapping);
    assert_eq!(
        std::fs::read_dir(&project.outside).unwrap().count(),
        0,
        "a file arrived outside"
    );
    assert!(refusals > 0, "the swaps never met a write: this shows nothing");
}

/// Git's own files, wherever this checkout's Git keeps them.
#[test]
fn gits_own_files_are_known() {
    let project = Project::new();
    run(&project.source, &["commit", "-q", "--allow-empty", "-m", "x"]);
    let tree = project.disk.root.join("tree");
    run(&project.source, &["worktree", "add", "-q", &tree.to_string_lossy()]);
    let exclude = project.source.join(".git/info/exclude");
    for checkout in [&project.source, &tree] {
        assert!(is_gits_own(checkout, &exclude).unwrap());
        assert!(!is_gits_own(checkout, &checkout.join(".gitignore")).unwrap());
    }
    // A Git folder that isn't called `.git`.
    let apart = project.disk.root.join("apart");
    let (separate, folder) = (apart.to_string_lossy().into_owned(), project.disk.root.join("with"));
    std::fs::create_dir(&folder).unwrap();
    run(&folder, &["init", "-q", "--separate-git-dir", &separate]);
    assert!(is_gits_own(&folder, &apart.join("info/exclude")).unwrap());
}

/// The calls that write, replace, remove, rename, copy, or link a file: the system's, and this crate's own writers.
const CHANGES: [&str; 25] = [
    "write_file(",
    "write_approved(",
    "remove_entry(",
    "rename_entry(",
    "rename_exclusive(",
    "clonefile(",
    "renameat(",
    "renameatx_np(",
    "renameat2(",
    "unlinkat(",
    "O_CREAT",
    "fs::write(",
    "fs::rename(",
    "fs::copy(",
    "File::create(",
    "File::options(",
    "OpenOptions::",
    "remove_file(",
    "remove_dir_all(",
    "remove_dir(",
    "hard_link(",
    "fs::symlink(",
    "symlinkat(",
    "set_len(",
    "NamedTempFile",
];

/// How many lines of `code` have one of [`CHANGES`].
fn changes_in(code: &str) -> usize {
    let is_call = |line: &&str| {
        let line = line.trim();
        let declares = ["use ", "fn ", "pub fn ", "pub(crate) fn "]
            .iter()
            .any(|start| line.starts_with(start));
        !line.starts_with("//") && !declares && CHANGES.iter().any(|call| line.contains(call))
    };
    code.lines().filter(is_call).count()
}

/// Every place in Piton that makes one of [`CHANGES`], and how many lines do. A new one fails here: could the file be a
/// project's work file or local settings, it goes through [`PrivateFile`] or the questions beside it.
#[test]
fn every_place_that_changes_files_is_known() {
    /// Goes through this module, or asks it first.
    const ASKS: [(&str, usize); 9] = [
        ("agent/save.rs", 2),
        ("agent/write.rs", 9),
        ("config/write/edit.rs", 4),
        ("config/write/entries.rs", 1),
        ("project/private_files.rs", 8),
        ("project/private_files/work_folder.rs", 2),
        ("project/worker.rs", 9),
        ("session/task/protected_writes.rs", 3),
        // Scratch files of finished work, moved aside and removed: the new name is asked about first.
        ("work_files/scratch.rs", 4),
    ];
    /// A checkout's files as Git has them, when it's updated.
    const AS_GIT_HAS_THEM: [(&str, usize); 1] = [("project/update.rs", 4)];
    /// Files of Piton's own, in its folders, pi's, or the temporary one.
    const NEVER_A_PROJECTS: [(&str, usize); 38] = [
        ("agent/lift.rs", 2),
        ("agent/socket.rs", 1),
        // Copies of the daemon's state, in the folder the user chose for them.
        ("backups/mod.rs", 5),
        ("browser/install.rs", 4),
        ("browser/mod.rs", 3),
        ("browser/process.rs", 2),
        ("chat/memory.rs", 2),
        ("daemon/chats/parents.rs", 1),
        ("daemon/mod.rs", 3),
        // A conversation's file, in pi's folder.
        ("daemon/pi_files.rs", 1),
        ("dev/conversation.rs", 1),
        ("dev/instance.rs", 3),
        // A seed's made-up project: its exclude file is written first.
        ("dev/mod.rs", 3),
        ("launch/claude_sockets.rs", 2),
        ("launch/sandbox/network/ssh.rs", 2),
        ("logging/collector.rs", 13),
        ("logging/ring.rs", 5),
        // The conversations of a project that's moved, in pi's folder.
        ("pi/relocated.rs", 9),
        // Opens a conversation's file to read its end.
        ("pi/sessions.rs", 1),
        ("previews/files.rs", 5),
        // A whole worker, moved aside and removed; its link to the source's work files goes first, as a link.
        ("project/deletion.rs", 4),
        // The daemon's own repositories, and what's remembered beside them, in its state folder.
        ("project/depot/large_files.rs", 3),
        ("project/depot/login.rs", 1),
        ("project/depot/mod.rs", 1),
        ("project/depot/partial.rs", 4),
        ("project/depot/push.rs", 3),
        ("project/depot/remembered.rs", 3),
        ("project/depot/ssh.rs", 1),
        // Opens Git's settings, and a review's record, to read them.
        ("project/mod.rs", 2),
        // A whole project, and its workers folder, moved elsewhere: no file in it changes.
        ("project/relocation.rs", 1),
        // Copies of ignore files, in a temporary folder.
        ("project/private_files/trial.rs", 4),
        ("search/index.rs", 1),
        ("session/attachments.rs", 5),
        ("setup/mod.rs", 2),
        ("setup/service.rs", 6),
        ("state/db.rs", 2),
        ("state/transfer.rs", 4),
        // What is kept of agents' files, in its state folder.
        ("work_files/contents.rs", 3),
    ];
    /// What a project's app build makes, in its build folder.
    const BUILDS: [(&str, usize); 5] = [
        ("xcode_app/build.rs", 4),
        ("xcode_app/follow.rs", 1),
        ("xcode_app/loader.rs", 6),
        ("xcode_app/modules.rs", 1),
        ("xcode_app/patch.rs", 1),
    ];
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut found: Vec<(String, usize)> = Vec::new();
    for name in crate::processes::open_files::sources_with(&CHANGES) {
        let text = std::fs::read_to_string(src.join(&name)).unwrap();
        let code = ["", "pub ", "pub(crate) "].iter().fold(text.as_str(), |code, visible| {
            code.split(&format!("#[cfg(test)]\n{visible}mod tests")).next().unwrap()
        });
        match changes_in(code) {
            0 => {}
            count => found.push((name, count)),
        }
    }
    let known = ASKS
        .iter()
        .chain(&AS_GIT_HAS_THEM)
        .chain(&NEVER_A_PROJECTS)
        .chain(&BUILDS);
    let mut known: Vec<(String, usize)> = known.map(|(name, count)| (name.to_string(), *count)).collect();
    known.sort();
    found.sort();
    assert_eq!(found, known);
}

/// What the list above would count, one line for each kind, and what it doesn't take for one.
#[test]
fn a_new_place_that_changes_files_is_noticed() {
    for line in [
        "write_approved(&root, &path, None, text, Over::Anything)?;",
        "crate::agent::write_file(root, &path, b\"x\", FileMode::Keep)?;",
        "nix::unistd::unlinkat(dir.as_fd(), name, flag)?;",
        "rename_exclusive(&dir, from, &dir, to)?;",
        "std::os::unix::fs::symlink(&a, &b)?;",
        "tokio::fs::write(&path, text).await?;",
        "let file = openat(dir, name, OFlag::O_WRONLY | OFlag::O_CREAT, mode)?;",
        "std::fs::File::options().append(true).open(&path)?;",
    ] {
        assert_eq!(changes_in(line), 1, "{line}");
    }
    for line in [
        "// std::fs::write(&path, text)",
        "use crate::agent::write_file;",
        "pub fn write_file(root: &Path) {",
        "if meta.is_symlink() {",
    ] {
        assert_eq!(changes_in(line), 0, "{line}");
    }
}

/// Names alone say what a change concerns: a private file, and what's above or below one.
#[test]
fn names_say_which_changes_concern_private_files() {
    for path in [
        ".piton",
        ".piton/.local",
        ".piton/.local/work/P-1/plan.md",
        ".piton/config.local.toml",
        ".piton/notes.local.md/x",
        ".PITON/.Local/x",
        ".piton/MCP.Local.json",
    ] {
        assert!(concerns(path), "{path}");
    }
    for path in [
        ".piton/config.toml",
        ".piton/rules/x.local.md",
        ".piton/.locals",
        ".pitons/.local",
        "docs/.piton/.local/x",
        "config.local.toml",
        "README",
    ] {
        assert!(!concerns(path), "{path}");
    }
}

/// What was approved is one place: when it leads to another by now, nothing is classified or written.
#[test]
fn an_approved_place_is_never_exchanged() {
    let project = Project::new();
    let folder = project.source.join("notes");
    symlink(project.source.join(PITON_DIR), &folder).unwrap();
    let target = folder.join("config.local.toml");
    let found = PrivateFile::of(of(&project.source, &project.source), &target, &target);
    assert!(matches!(found, Err(Exposure::Changed { .. })), "{found:?}");
    // Nor one in other letters, which is another file on some disks.
    std::fs::write(project.source.join(SETTINGS), "").unwrap();
    let other = project.source.join(".piton/Config.local.toml");
    if other.exists() {
        let found = PrivateFile::of(of(&project.source, &project.source), &other, &other);
        assert!(matches!(found, Err(Exposure::Changed { .. })), "{found:?}");
    }
}

/// A repository around the project that already has files in it looks inside, whatever the project's own rules say.
#[test]
fn a_repository_around_that_looks_inside_has_to_ignore_it_too() {
    for path in [SETTINGS, ".piton/.local/work/P-1/plan.md"] {
        let disk = Disk::new();
        let outer = disk.repository("outer");
        let app = outer.join("app");
        std::fs::create_dir_all(app.join(PITON_DIR)).unwrap();
        std::fs::write(app.join(".piton/config.toml"), "").unwrap();
        run(&outer, &["add", "-A"]);
        disk.repository("outer/app");
        std::fs::write(app.join(".git/info/exclude"), "/.piton/.local\n/.piton/*.local.*\n").unwrap();
        let file = PrivateFile::of(of(&app, &app), &app.join(path), &app.join(path));
        let file = file.unwrap().unwrap();
        assert!(matches!(refused(&file), Exposure::NotIgnored { .. }), "{path}");
        std::fs::write(outer.join(".gitignore"), "/app/.piton/.local\n/app/.piton/*.local.*\n").unwrap();
        write(&file).unwrap();
        run(&outer, &["add", "-A"]);
        assert!(!run(&outer, &["ls-files"]).contains("local"), "{path}");
    }
}

/// The folder where content waits is known by its name, and is gone afterwards.
#[test]
fn waiting_content_is_known_by_its_folder() {
    let project = Project::new();
    let mut seen = None;
    project
        .settings()
        .write_with(PLAIN, &mut |unseen| {
            let folder = unseen.parent().unwrap().parent().unwrap();
            seen = Some(is_unseen(folder.file_name().unwrap()) && folder.exists());
        })
        .unwrap();
    assert_eq!(seen, Some(true));
    for other in [".piton", ".piton-", ".piton-1", ".piton-a-1", ".piton-1-2-3", ".local"] {
        assert!(!is_unseen(OsStr::new(other)), "{other}");
    }
}

#[test]
fn which_names_are_private() {
    let project = Project::new();
    let (source, worker) = (&project.source, &project.worker);
    let private = |checkout: &Path, path: &Path| {
        let target = std::fs::canonicalize(path).unwrap_or(path.to_path_buf());
        PrivateFile::of(of(source, checkout), path, &target).unwrap()
    };
    let is_work = |file: Option<PrivateFile>| {
        matches!(
            file,
            Some(PrivateFile {
                kind: Kind::WorkFile { .. },
                ..
            })
        )
    };
    let is_settings = |file: Option<PrivateFile>, owned: bool| matches!(file, Some(PrivateFile { kind: Kind::LocalSettings { own }, .. }) if own == owned);
    assert!(is_work(private(source, &project.local(PLAN))));
    assert!(is_settings(private(source, &source.join(SETTINGS)), true));
    assert!(is_settings(
        private(source, &source.join(".piton/POLICIES.LOCAL.md")),
        true
    ));
    // Whatever is below the work files is one, a project kept there too.
    assert!(is_work(private(
        source,
        &project.local("work/P-1/scratch/b/.piton/config.toml")
    )));
    assert!(is_work(private(
        source,
        &project.local("scratch/b/.piton/mcp.local.json")
    )));
    // Another project's: checked, and nothing is added to it.
    assert!(is_settings(
        private(source, &source.join("inner/.piton/config.local.toml")),
        false
    ));
    for other in [
        ".piton/config.toml",
        ".piton/.local",
        "config.local.toml",
        ".piton/x/y.local.z",
    ] {
        assert_eq!(private(source, &source.join(other)), None, "{other}");
    }
    // A worker's way to the source's work files. Its own settings are its own.
    let file = PrivateFile::of(
        of(source, worker),
        &worker.join(SHARED_PATH).join(PLAN),
        &project.local(PLAN),
    );
    assert_eq!(file.unwrap(), Some(project.plan_of_worker()));
    assert!(is_settings(private(worker, &worker.join(SETTINGS)), false));
    // A project that is itself kept in another one's work files.
    let inner = project.disk.repository("app/.piton/.local/scratch/inner");
    let settings = inner.join(SETTINGS);
    let file = PrivateFile::of(of(&inner, &inner), &settings, &settings).unwrap();
    assert!(is_settings(file, true));
}

/// Settings linked to a file that's private for nothing else: known by the file's own path too.
#[test]
fn what_settings_lead_to_is_private() {
    let project = Project::new();
    let (source, above) = (&project.source, project.disk.root.join(".piton"));
    std::fs::create_dir(&above).unwrap();
    let shared = source.join(".piton/shared.toml");
    std::fs::write(&shared, "a = 1\n").unwrap();
    symlink(&shared, source.join(".piton/a.toml")).unwrap();
    assert_eq!(PrivateFile::of(of(source, source), &shared, &shared), Ok(None));
    for link in [source.join(SETTINGS), above.join("config.local.toml")] {
        symlink(&shared, &link).unwrap();
        let file = PrivateFile::of(of(source, source), &shared, &shared);
        let file = file.unwrap().expect("private");
        assert!(matches!(refused(&file), Exposure::NotIgnored { .. }));
        std::fs::remove_file(link).unwrap();
    }
}

/// A settings name that leads to a work file doesn't make it one of the settings.
#[test]
fn a_work_file_stays_one_under_a_settings_name() {
    let project = Project::new();
    let own = project.worker.join(SHARED_PATH);
    std::fs::remove_file(&own).unwrap();
    std::fs::create_dir_all(own.join("work")).unwrap();
    let plan = own.join("work/plan.md");
    std::fs::write(&plan, "theirs").unwrap();
    let alias = project.worker.join(".piton/example.local.md");
    symlink(&plan, &alias).unwrap();
    let found = PrivateFile::of(of(&project.source, &project.worker), &alias, &plan);
    assert!(matches!(found, Err(Exposure::NotLinked { .. })), "{found:?}");
}

/// `.piton` itself is a link into the checkout: its settings are private by either path.
#[test]
fn settings_in_a_linked_folder_are_private() {
    let project = Project::without_rules();
    let real = project.source.join("settings");
    std::fs::rename(project.source.join(PITON_DIR), &real).unwrap();
    symlink(&real, project.source.join(PITON_DIR)).unwrap();
    let target = real.join("config.local.toml");
    for asked in [project.source.join(SETTINGS), target.clone()] {
        let file = PrivateFile::of(of(&project.source, &project.source), &asked, &target);
        let file = file.unwrap().expect("private");
        assert!(matches!(refused(&file), Exposure::NotIgnored { .. }), "{asked:?}");
    }
    // Work files there would be behind a link: refused by either path too.
    let plan = real.join(LOCAL).join(PLAN);
    for asked in [project.local(PLAN), plan.clone()] {
        let file = PrivateFile::of(of(&project.source, &project.source), &asked, &plan);
        assert!(matches!(
            refused(&file.unwrap().expect("private")),
            Exposure::Redirected { .. }
        ));
    }
}

/// Worktrees kept in the folder of their bare repository, which can't add a file.
#[test]
fn a_bare_repository_around_picks_nothing_up() {
    for hidden in [".bare", ".git"] {
        let disk = Disk::new();
        let seed = disk.repository("seed");
        run(&seed, &["commit", "-q", "--allow-empty", "-m", "x"]);
        let folder = disk.root.join("project");
        std::fs::create_dir(&folder).unwrap();
        let bare = folder.join(hidden);
        run(
            &disk.root,
            &[
                "clone",
                "-q",
                "--bare",
                &seed.to_string_lossy(),
                &bare.to_string_lossy(),
            ],
        );
        if hidden != GIT {
            std::fs::write(folder.join(GIT), format!("gitdir: ./{hidden}\n")).unwrap();
        }
        let tree = folder.join("tree");
        run(
            &folder,
            &["worktree", "add", "-q", "-b", "work", &tree.to_string_lossy()],
        );
        std::fs::create_dir(tree.join(PITON_DIR)).unwrap();
        let added = write(&settings_at(&tree.join(SETTINGS))).unwrap().expect("its rule");
        assert_eq!(added.file, bare.join("info/exclude"));
        run(&tree, &["add", "-A"]);
        assert!(!run(&tree, &["ls-files"]).contains("local"));
        assert!(is_gits_own(&tree, &added.file).unwrap());
        // The folder itself is asked as if it held the repository's files: the same rule ignores them there.
        std::fs::create_dir(folder.join(PITON_DIR)).unwrap();
        assert_eq!(write(&settings_at(&folder.join(SETTINGS))).unwrap(), None);
    }
}

/// An ordinary repository around the project that somebody made bare, and can make ordinary again.
#[test]
fn a_repository_made_bare_still_counts() {
    type Change = fn(&Path);
    fn bare(outer: &Path) {
        run(outer, &["config", "core.bare", "true"]);
    }
    let shared = ".piton/config.toml";
    let cases: [(&str, &str, Change, bool); 7] = [
        ("it has files of the project", shared, bare, false),
        (
            "its index is gone, and its commit has them",
            shared,
            |outer| {
                std::fs::remove_file(outer.join(".git/index")).unwrap();
                bare(outer);
            },
            false,
        ),
        (
            "its index is gone, and its commit has the settings",
            SETTINGS,
            |outer| {
                std::fs::remove_file(outer.join(".git/index")).unwrap();
                bare(outer);
            },
            false,
        ),
        (
            "its index is broken",
            "../a",
            |outer| {
                std::fs::write(outer.join(".git/index"), "junk").unwrap();
                bare(outer);
            },
            false,
        ),
        (
            "its index can't be read",
            "../a",
            |outer| {
                let index = outer.join(".git/index");
                std::fs::set_permissions(index, std::fs::Permissions::from_mode(0o000)).unwrap();
                bare(outer);
            },
            false,
        ),
        (
            "it names a folder of files",
            "../a",
            |outer| {
                bare(outer);
                run(outer, &["config", "core.worktree", &outer.to_string_lossy()]);
            },
            false,
        ),
        // As one that isn't bare: Git adds the project's commit, and never looks inside.
        ("it has nothing of the project", "../a", bare, true),
    ];
    for (what, has, change, safe) in cases {
        let disk = Disk::new();
        let outer = disk.repository("outer");
        let app = outer.join("app");
        std::fs::create_dir_all(app.join(PITON_DIR)).unwrap();
        std::fs::write(app.join(has), "theirs").unwrap();
        run(&outer, &["add", "-A"]);
        run(&outer, &["commit", "-qm", "x"]);
        disk.repository("outer/app");
        run(&app, &["commit", "-q", "--allow-empty", "-m", "x"]);
        change(&outer);
        let settings = settings_at(&app.join(SETTINGS));
        if !safe {
            let exposure = refused(&settings);
            assert!(
                matches!(
                    exposure,
                    Exposure::CantTell { .. }
                        | Exposure::InGit { .. }
                        | Exposure::NotIgnored { .. }
                        | Exposure::NotIgnoredByBare { .. }
                        | Exposure::UnknownRepository { .. }
                ),
                "{what}: {exposure:?}"
            );
            continue;
        }
        write(&settings).unwrap();
        run(&outer, &["config", "core.bare", "false"]);
        run(&outer, &["reset", "-q"]);
        run(&outer, &["add", "-A"]);
        assert!(!run(&outer, &["ls-files"]).contains("local"), "{what}");
    }
    // Before its first commit, too.
    let disk = Disk::new();
    let outer = disk.repository("outer");
    let app = disk.repository("outer/app");
    run(&app, &["commit", "-q", "--allow-empty", "-m", "x"]);
    std::fs::create_dir(app.join(PITON_DIR)).unwrap();
    bare(&outer);
    write(&settings_at(&app.join(SETTINGS))).unwrap();
    run(&outer, &["config", "core.bare", "false"]);
    run(&outer, &["add", "-A"]);
    assert_eq!(run(&outer, &["ls-files"]), "app");
}

/// Every layout a checkout can have: its settings get their rule, and its own files aren't taken for Git's.
#[test]
fn every_known_layout_of_a_checkout_can_be_written_in() {
    let disk = Disk::new();
    let seed = disk.repository("seed");
    run(&seed, &["commit", "-q", "--allow-empty", "-m", "x"]);
    let bare = disk.root.join("project.git");
    run(
        &disk.root,
        &[
            "clone",
            "-q",
            "--bare",
            &seed.to_string_lossy(),
            &bare.to_string_lossy(),
        ],
    );
    let (in_bare, in_git) = (bare.join("main"), seed.join(".git/trees/one"));
    run(&bare, &["worktree", "add", "-q", "-b", "a", &in_bare.to_string_lossy()]);
    run(&seed, &["worktree", "add", "-q", "-b", "b", &in_git.to_string_lossy()]);
    for (tree, git) in [(&in_bare, &bare), (&in_git, &seed.join(GIT))] {
        std::fs::create_dir(tree.join(PITON_DIR)).unwrap();
        let added = write(&settings_at(&tree.join(SETTINGS))).unwrap().expect("its rule");
        assert_eq!(added.file, git.join("info/exclude"));
        run(tree, &["add", "-A"]);
        assert!(!run(tree, &["ls-files"]).contains("local"));
        assert!(!is_gits_own(tree, &tree.join(".piton/config.toml")).unwrap());
        for own in [tree.join(GIT), git.join("config"), git.join("hooks/x"), added.file] {
            assert!(is_gits_own(tree, &own).unwrap(), "{}", own.display());
        }
    }
}

/// Git folders above the project that aren't in a known layout: the refusal names the folder, however far up it is.
#[test]
fn an_unknown_git_folder_above_is_named() {
    type Put = fn(&Path);
    let cases: [(&str, Put); 5] = [
        ("an empty one", |home| std::fs::create_dir(home.join(GIT)).unwrap()),
        ("one that leads nowhere", |home| {
            std::fs::write(home.join(GIT), "gitdir: ./gone\n").unwrap();
        }),
        ("one whose settings can't be read", |home| {
            run(home, &["init", "-q"]);
            std::fs::write(home.join(".git/config"), "[[bad").unwrap();
        }),
        ("one that is the folder itself, and names files", |home| {
            run(home, &["init", "-q", "--bare"]);
            run(home, &["config", "core.bare", "false"]);
            run(home, &["config", "core.worktree", &home.join("work").to_string_lossy()]);
        }),
        ("one that is the folder itself, and has another", |home| {
            run(home, &["init", "-q", "--bare"]);
            std::fs::write(home.join(GIT), "gitdir: .\n").unwrap();
        }),
    ];
    for (what, put) in cases {
        let disk = Disk::new();
        let home = disk.root.join("home");
        let app = disk.repository("home/work/team/app");
        std::fs::create_dir(app.join(PITON_DIR)).unwrap();
        write(&settings_at(&app.join(SETTINGS))).unwrap();
        put(&home);
        let exposure = refused(&settings_at(&app.join(SETTINGS)));
        assert!(
            matches!(&exposure, Exposure::UnknownRepository { folder, .. } if *folder == home),
            "{what}: {exposure:?}"
        );
        assert!(exposure.to_string().contains(&*home.to_string_lossy()), "{exposure}");
    }
}

/// Git has the file, or a folder on its way, in letters that only the disk takes for the same.
#[test]
fn the_disk_says_which_names_are_the_same() {
    for (has, only_committed) in [
        (".piton/mcp.local.j\u{17f}on", false),
        (".piton/mcp.local.j\u{17f}on", true),
        (".piton/.\u{17f}hared", false),
        (".PITON/MCP.local.json", false),
    ] {
        let project = Project::new();
        let source = &project.source;
        let other = source.join(has);
        std::fs::create_dir_all(other.parent().unwrap()).unwrap();
        std::fs::write(&other, "x").unwrap();
        run(source, &["add", "-f", has]);
        run(source, &["commit", "-qm", "x"]);
        if only_committed {
            run(source, &["rm", "-q", "--cached", has]);
        }
        let settings = source.join(".piton/mcp.local.json");
        let file = PrivateFile::of(of(source, source), &settings, &resolved(&settings).unwrap());
        // Kept in the disk's own letters, and then it's known by them.
        let same = settings.exists();
        let refused = match file {
            Ok(Some(file)) => file.check().is_err(),
            Ok(None) => panic!("{has}"),
            Err(_) => true,
        };
        // Plain letters that differ in case count as the same on every disk.
        assert_eq!(refused, same || has.is_ascii(), "{has}");
    }
    // The folder of the project, in a repository around it.
    let disk = Disk::new();
    let outer = disk.repository("outer");
    std::fs::create_dir_all(outer.join("site/.piton")).unwrap();
    std::fs::write(outer.join("site").join(SETTINGS), "x").unwrap();
    run(&outer, &["add", "-A"]);
    std::fs::rename(outer.join("site"), outer.join("away")).unwrap();
    std::fs::rename(outer.join("away"), outer.join("\u{17f}ite")).unwrap();
    let app = disk.repository("outer/\u{17f}ite");
    std::fs::write(app.join(".git/info/exclude"), "/.piton/*.local.*\n").unwrap();
    let answer = settings_at(&app.join(SETTINGS)).check();
    assert_eq!(
        matches!(answer, Err(Exposure::InGit { .. })),
        outer.join("site").exists(),
        "{answer:?}"
    );
}

/// Names that aren't plain letters never matter while their files are there. Once one is deleted and Git still has it, nobody
/// can tell whether a file that isn't there yet has the same name.
#[test]
fn a_deleted_name_nobody_can_compare_is_refused() {
    let notes = ".piton/\u{437}\u{430}\u{43c}\u{435}\u{442}\u{43a}\u{438}.md";
    let ways_out: [fn(&Path, &Path); 2] = [
        |source, _| {
            run(source, &["commit", "-qam", "deleted"]);
        },
        |_, notes| std::fs::write(notes, "x").unwrap(),
    ];
    for way_out in ways_out {
        let project = Project::new();
        let (source, notes) = (&project.source, project.source.join(notes));
        std::fs::write(&notes, "x").unwrap();
        run(source, &["add", "-A"]);
        run(source, &["commit", "-qm", "x"]);
        assert!(project.settings().check().is_ok(), "it's there");
        std::fs::remove_file(&notes).unwrap();
        let exposure = refused(&project.settings());
        assert!(
            matches!(&exposure, Exposure::PerhapsInGit { other, .. } if *other == notes),
            "{exposure:?}"
        );
        let text = exposure.to_string();
        for part in [&*notes.to_string_lossy(), "commit its deletion", "restore it"] {
            assert!(text.contains(part), "{part}: {text}");
        }
        way_out(source, &notes);
        write(&project.settings()).unwrap();
        // The file is there now, so the disk can tell.
        let _ = std::fs::remove_file(&notes);
        write(&project.settings()).unwrap();
    }
}

/// What the check says about a file, and what a real `git add -A` does with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Add {
    /// The check lets it be written, and Git doesn't stage it.
    Leaves,
    /// The check refuses, and Git stages it.
    Takes,
    /// The check refuses, though Git stages nothing now: why that's so.
    LeavesButRefused(&'static str),
    /// The check refuses. Git stages it where the disk takes it for this file, which Git has.
    TakesAs(&'static str),
}

/// What a real `git add -A` has to do in a repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Git {
    Adds,
    /// It can't add anything there, and says this.
    Fails(&'static str),
    /// It can't read its index, and says this, whatever it's asked.
    FailsToRead(&'static str),
    /// It adds nothing that's outside a sparse checkout, and says so, until that's an ordinary one.
    FailsWhileSparse,
}

/// A project, a private file of it, and the calls that add everything to each repository that could take it.
struct Setup {
    source: PathBuf,
    file: PathBuf,
    adds: Vec<(Vec<String>, Git)>,
    /// What somebody does to the repositories before they add.
    first: Vec<Vec<String>>,
}

const NOTE: &str = ".piton/x.local.md";
const WORK: &str = ".piton/.local/work/plan.md";
const HIDES: &str = "/.piton/*.local.*\n/.piton/.local\n";
const SHOWS: &str = "!/.piton/*.local.*\n";

fn at(folder: &Path) -> Vec<String> {
    vec!["-C".into(), folder.to_string_lossy().into_owned()]
}

fn asked(folder: &Path, more: &[&str]) -> Vec<String> {
    at(folder)
        .into_iter()
        .chain(more.iter().map(|arg| arg.to_string()))
        .collect()
}

impl Setup {
    fn of(source: &Path, file: &str) -> Self {
        Self {
            source: source.to_path_buf(),
            file: source.join(file),
            adds: vec![(at(source), Git::Adds)],
            first: Vec::new(),
        }
    }

    /// Repositories around it that could take the file too.
    fn and(mut self, folder: &Path) -> Self {
        self.adds.push((at(folder), Git::Adds));
        self
    }

    /// The file is outside its sparse checkout, and not ignored.
    fn sparse(mut self) -> Self {
        self.adds[0].1 = Git::FailsWhileSparse;
        self
    }

    /// A bare one around it.
    fn and_bare(mut self, folder: &Path) -> Self {
        self.adds.push((at(folder), Git::Fails("must be run in a work tree")));
        self
    }

    /// Somebody makes the bare repository at `folder` an ordinary one.
    fn made_ordinary(mut self, folder: &Path) -> Self {
        self.first.push(asked(folder, &["config", "core.bare", "false"]));
        self.first.push(asked(folder, &["reset", "-q"]));
        self.and(folder)
    }
}

/// A repository with files and a commit, and `exclude` in its exclude file.
fn committed(disk: &Disk, name: &str, files: &[(&str, &str)], exclude: &str) -> PathBuf {
    let source = disk.repository(name);
    run(&source, &["config", "core.precomposeUnicode", "true"]);
    for (file, text) in [(".piton/config.toml", "c"), ("src/a", "a")].iter().chain(files) {
        std::fs::create_dir_all(source.join(file).parent().unwrap()).unwrap();
        std::fs::write(source.join(file), text).unwrap();
    }
    run(&source, &["add", "-Af"]);
    run(&source, &["commit", "-qm", "x"]);
    std::fs::create_dir_all(source.join(".git/info")).unwrap();
    std::fs::write(source.join(".git/info/exclude"), exclude).unwrap();
    source
}

/// Git leaves `file` out of the checkout, and still has it in its index.
fn skipped(source: &Path, file: &str) {
    run(source, &["update-index", "--skip-worktree", file]);
    std::fs::remove_file(source.join(file)).unwrap();
}

type Make = fn(&Disk) -> Setup;

/// A worktree called `src` beside its bare repository, whose commit has a folder `src`, with `exclude`.
fn named_like_a_folder(disk: &Disk, exclude: &str) -> (PathBuf, PathBuf) {
    committed(disk, "seed", &[], "");
    let folder = disk.root.join("project");
    std::fs::create_dir(&folder).unwrap();
    run(&disk.root, &["clone", "-q", "--bare", "seed", "project/.bare"]);
    std::fs::write(folder.join(GIT), "gitdir: ./.bare\n").unwrap();
    run(&folder, &["worktree", "add", "-q", "-b", "w", "src"]);
    std::fs::write(folder.join(".bare/info/exclude"), exclude).unwrap();
    (folder.join("src"), folder)
}

/// Every setup there's a rule for, and what the check and a real `git add -A` do with a private file there.
fn setups() -> Vec<(&'static str, Add, Make)> {
    use Add::{Leaves, LeavesButRefused, Takes};
    vec![
        ("no rule", Takes, |d| Setup::of(&committed(d, "app", &[], ""), NOTE)),
        ("the exclude file", Leaves, |d| {
            Setup::of(&committed(d, "app", &[], HIDES), NOTE)
        }),
        ("the exclude file, a work file", Leaves, |d| {
            Setup::of(&committed(d, "app", &[], HIDES), WORK)
        }),
        ("the top ignore file", Leaves, |d| {
            Setup::of(&committed(d, "app", &[(".gitignore", HIDES)], ""), NOTE)
        }),
        ("the top ignore file, a work file", Leaves, |d| {
            Setup::of(&committed(d, "app", &[(".gitignore", HIDES)], ""), WORK)
        }),
        ("an ignore file beside it", Leaves, |d| {
            Setup::of(&committed(d, "app", &[(".piton/.gitignore", "*.local.*\n")], ""), NOTE)
        }),
        ("brought back at the top", Takes, |d| {
            Setup::of(&committed(d, "app", &[(".gitignore", SHOWS)], HIDES), NOTE)
        }),
        ("brought back beside it", Takes, |d| {
            Setup::of(
                &committed(d, "app", &[(".piton/.gitignore", "!*.local.*\n")], HIDES),
                NOTE,
            )
        }),
        ("a part brought back", Takes, |d| {
            let rules = "/.piton/.local/*\n!/.piton/.local/work\n";
            Setup::of(&committed(d, "app", &[(".gitignore", rules)], ""), WORK)
        }),
        ("a part brought back below an ignored folder", Leaves, |d| {
            let rules = "/.piton/.local\n!/.piton/.local/work\n";
            Setup::of(&committed(d, "app", &[(".gitignore", rules)], ""), WORK)
        }),
        ("line ends of another system", Leaves, |d| {
            Setup::of(
                &committed(d, "app", &[(".gitignore", "/.piton/x.local.md\r\n")], ""),
                NOTE,
            )
        }),
        ("a byte order mark", Leaves, |d| {
            Setup::of(
                &committed(d, "app", &[(".gitignore", "\u{feff}/.piton/*.local.*\n")], ""),
                NOTE,
            )
        }),
        ("a rule in other letters", Leaves, |d| {
            let app = committed(d, "app", &[(".gitignore", "/.PITON/*.LOCAL.*\n")], "");
            run(&app, &["config", "core.ignoreCase", "true"]);
            Setup::of(&app, NOTE)
        }),
        ("a rule in other letters, which count", Takes, |d| {
            let app = committed(d, "app", &[(".gitignore", "/.PITON/*.LOCAL.*\n")], "");
            run(&app, &["config", "core.ignoreCase", "false"]);
            Setup::of(&app, NOTE)
        }),
        ("an ignore file that's a link", Leaves, |d| {
            let app = committed(d, "app", &[("rules", SHOWS)], HIDES);
            symlink("rules", app.join(".gitignore")).unwrap();
            Setup::of(&app, NOTE)
        }),
        ("a rule only the index has brings it back", Takes, |d| {
            let app = committed(d, "app", &[(".gitignore", SHOWS)], HIDES);
            skipped(&app, ".gitignore");
            Setup::of(&app, NOTE)
        }),
        ("a rule only the index has hides it", Leaves, |d| {
            let app = committed(d, "app", &[(".gitignore", HIDES)], "");
            skipped(&app, ".gitignore");
            Setup::of(&app, WORK)
        }),
        ("the disk's rules count over the index's", Leaves, |d| {
            let app = committed(d, "app", &[(".gitignore", SHOWS)], "");
            run(&app, &["update-index", "--skip-worktree", ".gitignore"]);
            std::fs::write(app.join(".gitignore"), HIDES).unwrap();
            Setup::of(&app, NOTE)
        }),
        ("a missing ignore file Git takes for unchanged", Leaves, |d| {
            let app = committed(d, "app", &[(".gitignore", SHOWS)], HIDES);
            run(&app, &["update-index", "--assume-unchanged", ".gitignore"]);
            std::fs::remove_file(app.join(".gitignore")).unwrap();
            Setup::of(&app, NOTE)
        }),
        (
            "a sparse checkout without its folder",
            LeavesButRefused("Git adds nothing outside a sparse checkout, until that's changed"),
            |d| {
                let app = committed(d, "app", &[(".piton/.gitignore", "!*.local.*\n")], HIDES);
                run(&app, &["sparse-checkout", "set", "--cone", "src"]);
                Setup::of(&app, NOTE).sparse()
            },
        ),
        ("the same with a sparse index", LeavesButRefused("the same"), |d| {
            let app = committed(d, "app", &[(".piton/.gitignore", "!*.local.*\n")], HIDES);
            run(&app, &["sparse-checkout", "set", "--cone", "--sparse-index", "src"]);
            Setup::of(&app, NOTE).sparse()
        }),
        ("a sparse checkout without its ignore file", Leaves, |d| {
            let app = committed(d, "app", &[(".gitignore", HIDES)], "");
            run(&app, &["sparse-checkout", "set", "--no-cone", "/src/"]);
            Setup::of(&app, NOTE)
        }),
        ("Git has it", Takes, |d| {
            Setup::of(&committed(d, "app", &[(NOTE, "old")], HIDES), NOTE)
        }),
        ("Git has it in other letters", Add::TakesAs(".piton/X.local.md"), |d| {
            let app = committed(d, "app", &[], HIDES);
            std::fs::write(app.join(".piton/X.local.md"), "old").unwrap();
            run(&app, &["add", "-f", ".piton/X.local.md"]);
            Setup::of(&app, NOTE)
        }),
        (
            "only the last commit has it",
            LeavesButRefused("a reset brings it back to the index"),
            |d| {
                let app = committed(d, "app", &[(NOTE, "old")], HIDES);
                run(&app, &["rm", "-q", "--cached", NOTE]);
                Setup::of(&app, NOTE)
            },
        ),
        ("an accent, and the rule as Git adds it", Leaves, |d| {
            Setup::of(
                &committed(d, "app", &[], "/.piton/caf\u{e9}.local.md\n"),
                ".piton/cafe\u{301}.local.md",
            )
        }),
        ("an accent, and the rule in two characters", Takes, |d| {
            Setup::of(
                &committed(d, "app", &[], "/.piton/cafe\u{301}.local.md\n"),
                ".piton/cafe\u{301}.local.md",
            )
        }),
        ("an accent, brought back as Git adds it", Takes, |d| {
            let shows = "!/.piton/caf\u{e9}.local.md\n";
            Setup::of(
                &committed(d, "app", &[(".gitignore", shows)], HIDES),
                ".piton/cafe\u{301}.local.md",
            )
        }),
        (
            "a deleted name nobody can compare",
            LeavesButRefused("the disk can't be asked about two missing names"),
            |d| {
                let app = committed(d, "app", &[(".piton/\u{437}.md", "x")], HIDES);
                std::fs::remove_file(app.join(".piton/\u{437}.md")).unwrap();
                Setup::of(&app, NOTE)
            },
        ),
        (
            "an index Git can't read",
            LeavesButRefused("nobody can tell what it has"),
            |d| {
                let app = committed(d, "app", &[], HIDES);
                std::fs::write(app.join(".git/index"), "broken").unwrap();
                let mut setup = Setup::of(&app, NOTE);
                setup.adds[0].1 = Git::FailsToRead("index file");
                setup
            },
        ),
        ("a repository of its own among the work files", Takes, |d| {
            let app = committed(d, "app", &[], HIDES);
            let inner = d.repository("app/.piton/.local/work");
            Setup::of(&app, WORK).and(&inner)
        }),
        ("a linked worktree", Leaves, |d| {
            let app = committed(d, "app", &[], HIDES);
            let tree = d.root.join("tree");
            run(&app, &["worktree", "add", "-q", "-b", "w", &tree.to_string_lossy()]);
            Setup::of(&tree, NOTE).and(&app)
        }),
        ("a linked worktree whose index alone has the rule", Takes, |d| {
            let app = committed(d, "app", &[(".gitignore", SHOWS)], HIDES);
            let tree = d.root.join("tree");
            run(&app, &["worktree", "add", "-q", "-b", "w", &tree.to_string_lossy()]);
            skipped(&tree, ".gitignore");
            Setup::of(&tree, NOTE).and(&app)
        }),
        ("a worktree beside its bare repository", Leaves, |d| {
            let seed = committed(d, "seed", &[], "");
            let folder = d.root.join("project");
            std::fs::create_dir(&folder).unwrap();
            run(&d.root, &["clone", "-q", "--bare", "seed", "project/.bare"]);
            std::fs::write(folder.join(GIT), "gitdir: ./.bare\n").unwrap();
            run(&folder, &["worktree", "add", "-q", "-b", "w", "main"]);
            std::fs::write(folder.join(".bare/info/exclude"), HIDES).unwrap();
            assert!(seed.exists());
            Setup::of(&folder.join("main"), NOTE).and_bare(&folder)
        }),
        ("a worktree in its bare repository", Leaves, |d| {
            committed(d, "seed", &[], "");
            run(&d.root, &["clone", "-q", "--bare", "seed", "project.git"]);
            let bare = d.root.join("project.git");
            run(&bare, &["worktree", "add", "-q", "-b", "w", "main"]);
            std::fs::write(bare.join("info/exclude"), HIDES).unwrap();
            Setup::of(&bare.join("main"), NOTE).and_bare(&bare)
        }),
        (
            "a worktree named like a folder its bare repository has",
            LeavesButRefused("docs/daemon.md says which line to add"),
            |d| {
                let (tree, folder) = named_like_a_folder(d, HIDES);
                Setup::of(&tree, NOTE).and_bare(&folder)
            },
        ),
        ("the same, once it's an ordinary repository", Takes, |d| {
            let (tree, folder) = named_like_a_folder(d, HIDES);
            Setup::of(&tree, NOTE).made_ordinary(&folder)
        }),
        ("the same, with the line the refusal names", Leaves, |d| {
            let (tree, folder) = named_like_a_folder(d, &format!("{HIDES}/src/.piton/*.local.*\n"));
            Setup::of(&tree, NOTE).made_ordinary(&folder)
        }),
        ("an ordinary sparse checkout", Leaves, |d| {
            let app = committed(d, "app", &[(".gitignore", "/.piton/.local\n")], "/.piton/*.local.*\n");
            run(&app, &["sparse-checkout", "set", "src"]);
            Setup::of(&app, NOTE)
        }),
        ("an ordinary sparse checkout, a work file", Leaves, |d| {
            let app = committed(d, "app", &[(".gitignore", "/.piton/.local\n")], "/.piton/*.local.*\n");
            run(&app, &["sparse-checkout", "set", "src"]);
            Setup::of(&app, WORK)
        }),
        ("an ordinary sparse checkout and index", Leaves, |d| {
            let app = committed(d, "app", &[(".gitignore", "/.piton/.local\n")], "/.piton/*.local.*\n");
            run(&app, &["sparse-checkout", "set", "--sparse-index", "src"]);
            Setup::of(&app, WORK)
        }),
        ("an accent, brought back, and no other rule", Takes, |d| {
            let shows = "!/.piton/caf\u{e9}.local.md\n";
            Setup::of(
                &committed(d, "app", &[(".gitignore", shows)], ""),
                ".piton/cafe\u{301}.local.md",
            )
        }),
        (
            "only some kinds of files allowed, a work file",
            LeavesButRefused("other work files there could be of an allowed kind"),
            |d| {
                let app = committed(d, "app", &[(".gitignore", "*\n!*/\n!*.rs\n")], "/.piton/.local\n");
                std::fs::create_dir_all(app.join(".piton/.local")).unwrap();
                Setup::of(&app, WORK)
            },
        ),
        (
            "the same, before there are work files",
            LeavesButRefused("the same"),
            |d| {
                Setup::of(
                    &committed(d, "app", &[(".gitignore", "*\n!*/\n!*.rs\n")], "/.piton/.local\n"),
                    WORK,
                )
            },
        ),
        ("only some kinds of files allowed, settings", Leaves, |d| {
            Setup::of(&committed(d, "app", &[(".gitignore", "*\n!*/\n!*.rs\n")], ""), NOTE)
        }),
        ("the work files' folder brought back", Takes, |d| {
            let rules = "/.piton/.local\n!/.piton/.local\n";
            Setup::of(&committed(d, "app", &[(".gitignore", rules)], HIDES), WORK)
        }),
        ("the work files' folder brought back as a folder", Takes, |d| {
            let rules = "/.piton/.local\n!/.piton/.local/\n";
            Setup::of(&committed(d, "app", &[(".gitignore", rules)], HIDES), WORK)
        }),
        ("the work files' folder brought back beside it", Takes, |d| {
            Setup::of(
                &committed(d, "app", &[(".piton/.gitignore", "!/.local\n")], HIDES),
                WORK,
            )
        }),
        ("settings called like the work files' folder", Takes, |d| {
            Setup::of(&committed(d, "app", &[], "/.piton/.local\n"), ".piton/.local.toml")
        }),
        ("a shared file that settings lead to", Takes, |d| {
            let app = committed(d, "app", &[], HIDES);
            std::fs::write(app.join(".piton/shared.toml"), "").unwrap();
            symlink("shared.toml", app.join(".piton/mcp.local.json")).unwrap();
            Setup::of(&app, ".piton/shared.toml")
        }),
        ("a repository around that brings them back", Takes, |d| {
            let outer = committed(d, "outer", &[("app/src/a", "a"), (".gitignore", "x\n!*.local.*\n")], "");
            Setup::of(&committed(d, "outer/app", &[(".gitignore", "x\n")], HIDES), NOTE).and(&outer)
        }),
        (
            "a sparse checkout that leaves out a name nobody can compare",
            LeavesButRefused("the disk can't be asked about two missing names"),
            |d| {
                let app = committed(d, "app", &[(".piton/\u{437}.md", "x")], HIDES);
                run(&app, &["sparse-checkout", "set", "src"]);
                Setup::of(&app, NOTE)
            },
        ),
        ("a skipped name nobody can compare", LeavesButRefused("the same"), |d| {
            let app = committed(d, "app", &[(".piton/\u{437}.md", "x")], HIDES);
            skipped(&app, ".piton/\u{437}.md");
            Setup::of(&app, NOTE)
        }),
        (
            "Git has it, and was told to skip it",
            LeavesButRefused("Git skips it until the mark goes"),
            |d| {
                let app = committed(d, "app", &[(NOTE, "old")], HIDES);
                run(&app, &["update-index", "--skip-worktree", NOTE]);
                Setup::of(&app, NOTE)
            },
        ),
        (
            "Git has it, outside a sparse checkout",
            LeavesButRefused("the same"),
            |d| {
                let app = committed(d, "app", &[(NOTE, "old")], HIDES);
                run(&app, &["sparse-checkout", "set", "src"]);
                Setup::of(&app, NOTE)
            },
        ),
        ("a repository around with nothing of the project", Leaves, |d| {
            let outer = committed(d, "outer", &[], "");
            Setup::of(&committed(d, "outer/app", &[], HIDES), NOTE).and(&outer)
        }),
        ("a repository around that has it as a submodule", Leaves, |d| {
            let outer = committed(d, "outer", &[], "");
            let app = committed(d, "outer/app", &[], HIDES);
            run(&outer, &["-c", "advice.addEmbeddedRepo=false", "add", "app"]);
            run(&outer, &["commit", "-qm", "app"]);
            Setup::of(&app, NOTE).and(&outer)
        }),
        ("a repository around with files of the project", Takes, |d| {
            let outer = committed(d, "outer", &[("app/src/a", "a")], "");
            Setup::of(&committed(d, "outer/app", &[], HIDES), NOTE).and(&outer)
        }),
        ("the same, and it ignores the file too", Leaves, |d| {
            let outer = committed(d, "outer", &[("app/src/a", "a")], "/app/.piton/*.local.*\n");
            Setup::of(&committed(d, "outer/app", &[], HIDES), NOTE).and(&outer)
        }),
        ("the same, by a rule only its index has", Leaves, |d| {
            let rules = (".gitignore", "/app/.piton/*.local.*\n");
            let outer = committed(d, "outer", &[("app/src/a", "a"), rules], "");
            skipped(&outer, ".gitignore");
            Setup::of(&committed(d, "outer/app", &[], HIDES), NOTE).and(&outer)
        }),
        ("a repository around that was made bare", Takes, |d| {
            let outer = committed(d, "outer", &[("app/src/a", "a")], "");
            let app = committed(d, "outer/app", &[], HIDES);
            std::fs::remove_file(outer.join(".git/index")).unwrap();
            run(&outer, &["config", "core.bare", "true"]);
            Setup::of(&app, NOTE).made_ordinary(&outer)
        }),
        ("a Git folder around that works on a folder in it", Takes, |d| {
            let pool = d.root.join("pool.git");
            run(&d.root, &["init", "-q", "--bare", "pool.git"]);
            let files = pool.join("files");
            std::fs::create_dir_all(files.join("app/src")).unwrap();
            std::fs::write(files.join("app/src/a"), "a").unwrap();
            run(&pool, &["config", "core.bare", "false"]);
            run(&pool, &["config", "core.worktree", &files.to_string_lossy()]);
            let named = vec![format!("--git-dir={}", pool.display())];
            let all = [named.clone(), vec!["add".into(), "-A".into()]].concat();
            run(&files, &all.iter().map(String::as_str).collect::<Vec<_>>());
            let mut setup = Setup::of(&committed(d, "pool.git/files/app", &[], HIDES), NOTE);
            setup.adds.push((named, Git::Adds));
            setup
        }),
        (
            "an empty Git folder around",
            LeavesButRefused("no layout Piton knows"),
            |d| {
                std::fs::create_dir_all(d.root.join("outer/.git")).unwrap();
                Setup::of(&committed(d, "outer/app", &[], HIDES), NOTE)
            },
        ),
    ]
}

/// Git's answer, and what it says when it fails.
fn git(args: &[String], more: &[&str]) -> std::result::Result<String, String> {
    // Its own options come before the subcommand.
    let out = std::process::Command::new("git")
        .args(["-c", "core.excludesFile=", "-c", "advice.addEmbeddedRepo=false"])
        .args(args)
        .args(more)
        .output()
        .unwrap();
    match out.status.success() {
        true => Ok(String::from_utf8_lossy(&out.stdout).into_owned()),
        false => Err(String::from_utf8_lossy(&out.stderr).into_owned()),
    }
}

impl Setup {
    fn found(&self, file: &Path) -> Result<PrivateFile> {
        let target = resolved(file)?;
        Ok(PrivateFile::of(of(&self.source, &self.source), file, &target)?.expect("private"))
    }

    fn check(&self, file: &Path) -> Result<()> {
        self.found(file)?.check()
    }

    /// The setup's file, and another one beside it with an accent in its name.
    fn files(&self) -> [PathBuf; 2] {
        let other = ["cafe\u{301}.local.md", "re\u{301}sume.local.md"]
            .map(|name| self.file.with_file_name(name))
            .into_iter()
            .find(|other| *other != self.file);
        [self.file.clone(), other.unwrap()]
    }

    /// Whether a real `git add -A` stages what `file` holds now, in any of the repositories.
    fn is_staged(&self, file: &Path) -> bool {
        for args in &self.first {
            git(args, &[]).unwrap();
        }
        let hash = git(&[], &["hash-object", "--no-filters", &file.to_string_lossy()]).unwrap();
        self.adds.iter().any(|(repository, expected)| {
            let added = git(repository, &["add", "-A"]);
            let fails = match expected {
                Git::Adds => None,
                Git::Fails(says) | Git::FailsToRead(says) => Some(*says),
                Git::FailsWhileSparse => {
                    let sparse = [
                        "config",
                        "--type=bool",
                        "--default=false",
                        "--get",
                        "core.sparseCheckout",
                    ];
                    let sparse = git(repository, &sparse).unwrap();
                    (sparse.trim() == "true").then_some("outside of your sparse-checkout definition")
                }
            };
            match (&added, fails) {
                (Ok(_), None) => {}
                (Err(said), Some(says)) => assert!(said.contains(says), "{said}"),
                (Ok(_), Some(_)) | (Err(_), None) => panic!("{repository:?}: {added:?}, expected {fails:?}"),
            }
            let listed = git(repository, &["ls-files", "--stage"]);
            match expected {
                Git::Adds | Git::Fails(_) | Git::FailsWhileSparse => listed.unwrap().contains(hash.trim()),
                Git::FailsToRead(says) => {
                    let said = listed.expect_err("it can't be read");
                    assert!(said.contains(says), "{said}");
                    false
                }
            }
        })
    }
}

/// Every setup, asked by the check and then tried with a real `git add -A`. The check never lets a file be written that Git
/// stages, and a refusal where Git stages nothing is one the table names.
#[test]
fn the_check_says_what_git_add_does() {
    let mut wrong = Vec::new();
    for (what, expected, make) in setups() {
        let disk = Disk::new();
        let setup = make(&disk);
        let says = setup.check(&setup.file);
        let same = |other: &str| {
            let there = identity(&setup.source.join(other)).unwrap();
            there.is_some() && there == identity(&setup.file).unwrap()
        };
        let takes = match expected {
            Add::Takes => true,
            Add::TakesAs(other) => same(other),
            Add::Leaves | Add::LeavesButRefused(_) => false,
        };
        // Then it's written all the same, and everything is added.
        std::fs::create_dir_all(setup.file.parent().unwrap()).unwrap();
        std::fs::write(&setup.file, format!("private: {what}")).unwrap();
        let staged = setup.is_staged(&setup.file);
        if says.is_ok() != (expected == Add::Leaves) || staged != takes {
            wrong.push(format!(
                "{what}: expected {expected:?}, staged: {staged}, the check: {says:?}"
            ));
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

/// What a write came to, in a word.
fn outcome(written: &(Option<RuleAdded>, std::result::Result<(), WriteFailed>)) -> &'static str {
    match written {
        (None, Ok(())) => "written",
        (Some(_), Ok(())) => "written with its rule",
        (_, Err(WriteFailed::Exposed(exposure))) => match exposure {
            Exposure::NotIgnored { .. } => "no rule",
            Exposure::NotIgnoredByBare { .. } => "no rule in the bare one",
            Exposure::BroughtBack { .. } => "brought back",
            Exposure::InGit { .. } => "in Git",
            Exposure::PerhapsInGit { .. } => "perhaps in Git",
            Exposure::PerhapsLeftOut { .. } => "perhaps left out",
            Exposure::OtherRepository { .. } => "another repository",
            Exposure::UnknownRepository { .. } => "an unknown one",
            Exposure::CantTell { .. } => "can't tell",
            Exposure::Redirected { .. }
            | Exposure::NotLinked { .. }
            | Exposure::IgnoreFile { .. }
            | Exposure::Changed { .. }
            | Exposure::RuleNotAdded { .. }
            | Exposure::Place(_) => "something else",
        },
        (_, Err(WriteFailed::Edited { .. } | WriteFailed::Io(_) | WriteFailed::AfterRule { .. })) => "failed",
    }
}

/// What a write comes to in each setup: for its file, and for the one with an accent.
const OUTCOMES: [(&str, &str, &str); 63] = [
    ("no rule", "written with its rule", "written with its rule"),
    ("the exclude file", "written", "written"),
    ("the exclude file, a work file", "written", "written"),
    ("the top ignore file", "written", "written"),
    ("the top ignore file, a work file", "written", "written"),
    ("an ignore file beside it", "written", "written"),
    ("brought back at the top", "brought back", "brought back"),
    ("brought back beside it", "brought back", "brought back"),
    ("a part brought back", "brought back", "brought back"),
    ("a part brought back below an ignored folder", "written", "written"),
    ("line ends of another system", "written", "written with its rule"),
    ("a byte order mark", "written", "written"),
    ("a rule in other letters", "written", "written"),
    (
        "a rule in other letters, which count",
        "written with its rule",
        "written with its rule",
    ),
    ("an ignore file that's a link", "written", "written"),
    (
        "a rule only the index has brings it back",
        "brought back",
        "brought back",
    ),
    ("a rule only the index has hides it", "written", "written"),
    ("the disk's rules count over the index's", "written", "written"),
    ("a missing ignore file Git takes for unchanged", "written", "written"),
    (
        "a sparse checkout without its folder",
        "brought back",
        "perhaps left out",
    ),
    ("the same with a sparse index", "brought back", "perhaps left out"),
    (
        "a sparse checkout without its ignore file",
        "written",
        "perhaps left out",
    ),
    ("Git has it", "in Git", "written"),
    ("Git has it in other letters", "in Git", "written"),
    ("only the last commit has it", "in Git", "written"),
    (
        "an accent, and the rule as Git adds it",
        "written",
        "written with its rule",
    ),
    (
        "an accent, and the rule in two characters",
        "written with its rule",
        "written with its rule",
    ),
    ("an accent, brought back as Git adds it", "brought back", "written"),
    ("a deleted name nobody can compare", "perhaps in Git", "perhaps in Git"),
    ("an index Git can't read", "can't tell", "can't tell"),
    (
        "a repository of its own among the work files",
        "another repository",
        "another repository",
    ),
    ("a linked worktree", "written", "written"),
    (
        "a linked worktree whose index alone has the rule",
        "brought back",
        "brought back",
    ),
    ("a worktree beside its bare repository", "written", "written"),
    ("a worktree in its bare repository", "written", "written"),
    (
        "a worktree named like a folder its bare repository has",
        "no rule in the bare one",
        "no rule in the bare one",
    ),
    (
        "the same, once it's an ordinary repository",
        "no rule in the bare one",
        "no rule in the bare one",
    ),
    ("the same, with the line the refusal names", "written", "written"),
    ("an ordinary sparse checkout", "written", "perhaps left out"),
    ("an ordinary sparse checkout, a work file", "written", "written"),
    ("an ordinary sparse checkout and index", "written", "written"),
    (
        "an accent, brought back, and no other rule",
        "brought back",
        "written with its rule",
    ),
    (
        "only some kinds of files allowed, a work file",
        "brought back",
        "brought back",
    ),
    ("the same, before there are work files", "brought back", "brought back"),
    ("only some kinds of files allowed, settings", "written", "written"),
    ("the work files' folder brought back", "brought back", "brought back"),
    (
        "the work files' folder brought back as a folder",
        "brought back",
        "brought back",
    ),
    (
        "the work files' folder brought back beside it",
        "brought back",
        "brought back",
    ),
    (
        "settings called like the work files' folder",
        "written with its rule",
        "written with its rule",
    ),
    ("a shared file that settings lead to", "no rule", "written"),
    (
        "a repository around that brings them back",
        "brought back",
        "brought back",
    ),
    (
        "a sparse checkout that leaves out a name nobody can compare",
        "perhaps left out",
        "perhaps left out",
    ),
    (
        "a skipped name nobody can compare",
        "perhaps left out",
        "perhaps left out",
    ),
    ("Git has it, and was told to skip it", "in Git", "written"),
    ("Git has it, outside a sparse checkout", "in Git", "perhaps left out"),
    ("a repository around with nothing of the project", "written", "written"),
    ("a repository around that has it as a submodule", "written", "written"),
    ("a repository around with files of the project", "no rule", "no rule"),
    ("the same, and it ignores the file too", "written", "written"),
    ("the same, by a rule only its index has", "written", "written"),
    (
        "a repository around that was made bare",
        "no rule in the bare one",
        "no rule in the bare one",
    ),
    (
        "a Git folder around that works on a folder in it",
        "an unknown one",
        "an unknown one",
    ),
    ("an empty Git folder around", "an unknown one", "an unknown one"),
];

/// A real write in every setup, with both names. Refused, it's for the right reason and changes no file at all, Git's own
/// included; written, a real `git add -A` doesn't stage it.
#[test]
fn a_write_is_left_out_of_git_or_changes_nothing() {
    let (mut wrong, mut outcomes) = (Vec::new(), Vec::new());
    for (what, _, make) in setups() {
        let mut came_to = ["", ""];
        for at in [0, 1] {
            let disk = Disk::new();
            let setup = make(&disk);
            let file = setup.files()[at].clone();
            let before = everything(&disk.root);
            let written = match setup.found(&file) {
                Ok(found) => split(write(&found)),
                Err(e) => (None, Err(e.into())),
            };
            came_to[at] = outcome(&written);
            let right = match written {
                (added, Err(_)) => added.is_none() && everything(&disk.root) == before,
                (_, Ok(())) => !setup.is_staged(&file),
            };
            if !right {
                wrong.push(format!("{what}, {}: {}", file.display(), came_to[at]));
            }
        }
        outcomes.push((what, came_to[0], came_to[1]));
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
    let different: Vec<String> = outcomes
        .iter()
        .filter(|outcome| !OUTCOMES.contains(outcome))
        .map(|outcome| format!("{outcome:?},"))
        .collect();
    assert!(different.is_empty(), "\n{}", different.join("\n"));
    assert_eq!(outcomes.len(), OUTCOMES.len());
}

/// Runs a command as a refusal shows it, in a shell that's in another folder and whose variables name another repository,
/// which stays as it is.
#[track_caller]
fn in_a_shell(command: &str) {
    let disk = Disk::new();
    let other = committed(&disk, "other", &[(NOTE, "other"), (".gitignore", "other\n")], "");
    std::fs::write(other.join(".gitignore"), "edited\n").unwrap();
    let before = everything(&other);
    let out = std::process::Command::new("sh")
        .args(["-c", command])
        .current_dir(&other)
        .env("GIT_DIR", other.join(GIT))
        .env("GIT_WORK_TREE", &other)
        .env("GIT_INDEX_FILE", other.join(".git/index"))
        .output()
        .unwrap();
    assert!(everything(&other) == before, "{command}: it changed another repository");
    assert!(
        out.status.success(),
        "{command}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Brings back a file the checkout leaves out, the way a refusal says.
fn bring_back(file: &Path, left_out: &LeftOut) {
    let (LeftOut::Sparse { command } | LeftOut::Skipped { command }) = left_out;
    assert!(left_out.to_string().contains(&format!("`{command}`")));
    in_a_shell(command);
    assert!(file.exists(), "{}", file.display());
}

/// A file that was marked by hand is brought back alone: what the user marked besides stays so.
#[test]
fn bringing_a_skipped_file_back_leaves_the_others() {
    let disk = Disk::new();
    let app = committed(&disk, "app", &[(".gitignore", SHOWS), ("mine", "theirs")], HIDES);
    skipped(&app, ".gitignore");
    run(&app, &["update-index", "--skip-worktree", "mine"]);
    std::fs::write(app.join("mine"), "edited").unwrap();
    let exposure = refused(&settings_at(&app.join(NOTE)));
    let said = exposure.to_string();
    assert!(
        said.contains("--no-skip-worktree") && !said.contains("sparse"),
        "{said}"
    );
    assert!(follow(&exposure));
    write(&settings_at(&app.join(NOTE))).unwrap();
    run(&app, &["add", "-A"]);
    assert_eq!(run(&app, &["diff", "--cached", "--name-only"]), ".gitignore");
}

/// A skipped file's name can be a pattern that fits others too: their edits stay.
#[test]
fn bringing_a_skipped_file_back_takes_its_name_as_it_is() {
    let (pattern, other) = (".piton/\u{437}*.md", ".piton/\u{437}1.md");
    let disk = Disk::new();
    let app = committed(&disk, "app", &[(pattern, "x"), (other, "theirs")], HIDES);
    skipped(&app, pattern);
    std::fs::write(app.join(other), "edited").unwrap();
    let exposure = refused(&settings_at(&app.join(NOTE)));
    assert!(matches!(exposure, Exposure::PerhapsLeftOut { .. }), "{exposure:?}");
    assert!(follow(&exposure));
    assert_eq!(std::fs::read_to_string(app.join(other)).unwrap(), "edited");
    write(&settings_at(&app.join(NOTE))).unwrap();
}

/// The advice can be followed late: a file that's there again by then keeps what it holds.
#[test]
fn bringing_a_skipped_file_back_writes_over_nothing() {
    let disk = Disk::new();
    let app = committed(&disk, "app", &[(".gitignore", SHOWS)], HIDES);
    skipped(&app, ".gitignore");
    let Exposure::BroughtBack { way_out, .. } = refused(&settings_at(&app.join(NOTE))) else {
        panic!("not brought back")
    };
    let WayOut::Line {
        place: Place::LeftOut(LeftOut::Skipped { command }),
        ..
    } = *way_out
    else {
        panic!("{way_out:?}")
    };
    std::fs::write(app.join(".gitignore"), "newer\n").unwrap();
    std::process::Command::new("sh")
        .args(["-c", &command])
        .output()
        .unwrap();
    assert_eq!(std::fs::read_to_string(app.join(".gitignore")).unwrap(), "newer\n");
}

/// A bare repository around the project has the file in its last commit, by a folder of the worktree's name.
#[test]
fn what_a_bare_repositorys_commit_has_can_be_taken_out() {
    let disk = Disk::new();
    committed(&disk, "seed", &[("src/.piton/x.local.md", "old")], "");
    run(&disk.root, &["clone", "-q", "--bare", "seed", "project.git"]);
    let bare = disk.root.join("project.git");
    run(&bare, &["worktree", "add", "-q", "-b", "w", "src"]);
    std::fs::write(bare.join("info/exclude"), format!("{HIDES}/src/.piton/*.local.*\n")).unwrap();
    let file = bare.join("src").join(NOTE);
    let Exposure::InGit { path, has } = refused(&settings_at(&file)) else {
        panic!("not in Git")
    };
    assert_eq!(has, GitHas::BareCommit { folder: bare.clone() });
    let branch = run(&bare, &["symbolic-ref", "--short", "HEAD"]);
    let tree = disk.root.join("its-branch");
    run(&bare, &["worktree", "add", "-q", &tree.to_string_lossy(), &branch]);
    let name = path.strip_prefix(&bare).unwrap().to_string_lossy().into_owned();
    run(&tree, &["--literal-pathspecs", "rm", "-q", "--", &name]);
    run(&tree, &["commit", "-qm", "out of Git"]);
    write(&settings_at(&file)).unwrap();
}

/// A repository that was made bare still has the file in its index: the command names both of its folders.
#[test]
fn what_a_bare_repositorys_index_has_can_be_taken_out() {
    let disk = Disk::new();
    let outer = committed(&disk, "it's outer", &[("app/.piton/x.local.md", "old")], "");
    // Only the outer one has it.
    std::fs::remove_file(outer.join("app").join(NOTE)).unwrap();
    let app = committed(&disk, "it's outer/app", &[], HIDES);
    run(&outer, &["config", "core.bare", "true"]);
    let Exposure::InGit {
        has: GitHas::Index { command },
        ..
    } = refused(&settings_at(&app.join(NOTE)))
    else {
        panic!("not in its index")
    };
    in_a_shell(&command);
    run(&outer, &["config", "core.bare", "false"]);
    assert_eq!(run(&outer, &["ls-files"]), ".piton/config.toml\nsrc/a");
}

/// Does what the refusal says, as a user would. False when it offers nothing that can be tried here.
fn follow(exposure: &Exposure) -> bool {
    let folder_of = |file: &Path| {
        file.ancestors()
            .find(|folder| folder.join(GIT).exists())
            .unwrap()
            .to_path_buf()
    };
    match exposure {
        Exposure::NotIgnored { way_out, .. }
        | Exposure::NotIgnoredByBare { way_out, .. }
        | Exposure::BroughtBack { way_out, .. } => match &**way_out {
            WayOut::Line { line, file, place } => {
                match place {
                    Place::Here => {}
                    Place::LeftOut(left_out) => bring_back(file, left_out),
                }
                let before = std::fs::read_to_string(file).unwrap_or_default();
                let gap = if before.is_empty() || before.ends_with('\n') {
                    ""
                } else {
                    "\n"
                };
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(file, format!("{before}{gap}{line}\n")).unwrap();
                true
            }
            WayOut::NoLine => false,
        },
        Exposure::InGit { path, has } => {
            match has {
                GitHas::Index { command } => {
                    let folder = folder_of(path);
                    assert!(has.to_string().contains(&format!("`{command}`")));
                    in_a_shell(command);
                    if !run(&folder, &["diff", "--cached", "--name-only"]).is_empty() {
                        run(&folder, &["commit", "-qm", "out of Git"]);
                    }
                }
                GitHas::LastCommit { folder } => drop(run(folder, &["commit", "-qm", "out of Git"])),
                // Tried in a test of its own.
                GitHas::BareCommit { .. } => return false,
            }
            true
        }
        Exposure::PerhapsLeftOut { other, left_out, .. } => {
            bring_back(other, left_out);
            true
        }
        Exposure::PerhapsInGit { other, .. } => {
            run(&folder_of(other), &["commit", "-qam", "deleted"]);
            true
        }
        Exposure::Redirected { .. }
        | Exposure::NotLinked { .. }
        | Exposure::OtherRepository { .. }
        | Exposure::IgnoreFile { .. }
        | Exposure::Changed { .. }
        | Exposure::RuleNotAdded { .. }
        | Exposure::UnknownRepository { .. }
        | Exposure::CantTell { .. }
        | Exposure::Place(_) => false,
    }
}

/// Every refusal's advice, followed in every setup and for both names: then the file can be written, and a real `git add -A`
/// leaves it out.
#[test]
fn what_a_refusal_advises_works() {
    let (mut wrong, mut without) = (Vec::new(), Vec::new());
    for (what, _, make) in setups() {
        for at in [0, 1] {
            let disk = Disk::new();
            let setup = make(&disk);
            let file = setup.files()[at].clone();
            let mut said = Vec::new();
            // One for each repository at most, and one for a name.
            for _ in 0..4 {
                let Err(exposure) = setup.check(&file) else {
                    break;
                };
                said.push(exposure.to_string());
                if !follow(&exposure) {
                    without.push((what, said.pop().unwrap()));
                    break;
                }
            }
            if without.last().is_some_and(|(last, _)| *last == what) || said.is_empty() {
                continue;
            }
            let written = setup
                .found(&file)
                .map_err(WriteFailed::from)
                .and_then(|found| write(&found));
            if written.is_err() || setup.is_staged(&file) {
                wrong.push(format!(
                    "{what}, {}:\n  {}\n  then {written:?}",
                    file.display(),
                    said.join("\n  ")
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
    without.dedup_by_key(|(what, _)| *what);
    assert_eq!(without.len(), WITHOUT_ADVICE.len(), "{without:?}");
    for ((what, said), (expected, says)) in without.iter().zip(WITHOUT_ADVICE) {
        assert_eq!(*what, expected);
        assert!(said.contains(says), "{what}: {said}");
    }
}

/// Setups whose refusal has nothing a test could follow, and what it says: to repair a Git folder or move it elsewhere, or,
/// for an index Git can't read, only what Git said.
const WITHOUT_ADVICE: [(&str, &str); 4] = [
    ("an index Git can't read", "index file"),
    (
        "a repository of its own among the work files",
        "move that repository elsewhere",
    ),
    (
        "a Git folder around that works on a folder in it",
        "repair it, or move it elsewhere",
    ),
    ("an empty Git folder around", "repair it, or move it elsewhere"),
];

/// Where no line in an ignore file helps, the refusal says so and offers none.
#[test]
fn a_refusal_without_a_line_that_helps_says_so() {
    let disk = Disk::new();
    let app = committed(&disk, "app", &[("rules", "")], "");
    for file in [".gitignore", ".piton/.gitignore"] {
        symlink(app.join("rules"), app.join(file)).unwrap();
    }
    let work = app.join(WORK);
    let exposure = refused(&PrivateFile::of(of(&app, &app), &work, &work).unwrap().unwrap());
    let Exposure::NotIgnored { way_out, .. } = &exposure else {
        panic!("{exposure:?}")
    };
    assert_eq!(**way_out, WayOut::NoLine);
    assert!(
        exposure.to_string().contains("none of the lines Piton tried"),
        "{exposure}"
    );
}

/// The refusal names the bare repository's folder and a line that settles it.
#[test]
fn a_folder_name_shared_with_a_bare_repository_says_what_to_add() {
    for (file, line) in [(NOTE, "/src/.piton/*.local.*"), (WORK, "/src/.piton/.local")] {
        let disk = Disk::new();
        let (tree, folder) = named_like_a_folder(&disk, HIDES);
        let found = || {
            PrivateFile::of(of(&tree, &tree), &tree.join(file), &tree.join(file))
                .unwrap()
                .unwrap()
        };
        let exposure = refused(&found());
        let Exposure::NotIgnoredByBare { way_out, .. } = &exposure else {
            panic!("{exposure:?}")
        };
        let WayOut::Line {
            line: rule,
            file: exclude,
            place: Place::Here,
        } = &**way_out
        else {
            panic!("{exposure:?}")
        };
        assert_eq!((rule.as_str(), exclude), (line, &folder.join(".bare/info/exclude")));
        let text = exposure.to_string();
        for part in [&*folder.to_string_lossy(), &*exclude.to_string_lossy(), line] {
            assert!(text.contains(part), "{part}: {text}");
        }
        std::fs::write(exclude, format!("{HIDES}{rule}\n")).unwrap();
        write(&found()).unwrap();
    }
}

/// Asking runs no filter and no file monitor the repository names, and leaves its index file as it is.
#[test]
fn asking_runs_nothing_and_changes_no_index() {
    let disk = Disk::new();
    let app = committed(&disk, "app", &[(".gitattributes", "* filter=x\n")], HIDES);
    let (ran, program) = (disk.root.join("ran"), disk.root.join("program"));
    std::fs::write(&program, format!("#!/bin/sh\ntouch '{}'\ncat\n", ran.display())).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    for key in ["core.fsmonitor", "filter.x.clean", "filter.x.process"] {
        run(&app, &["config", key, &program.to_string_lossy()]);
    }
    let index = std::fs::read(app.join(".git/index")).unwrap();
    write(&settings_at(&app.join(NOTE))).unwrap();
    std::fs::write(app.join(".gitignore"), SHOWS).unwrap();
    assert!(matches!(
        refused(&settings_at(&app.join(NOTE))),
        Exposure::BroughtBack { .. }
    ));
    assert!(!ran.exists(), "a program of the repository's ran");
    assert_eq!(std::fs::read(app.join(".git/index")).unwrap(), index);
}

/// A letter and its accent can be one character or two. Git reads a rule as it adds files, not as it reads a list of names.
#[test]
fn rules_are_asked_as_git_adds_files() {
    let (two, one) = ("cafe\u{301}", "caf\u{e9}");
    for (rule, hides) in [(two, false), (one, true)] {
        let disk = Disk::new();
        let outer = disk.repository("outer");
        run(&outer, &["config", "core.precomposeUnicode", "true"]);
        let app = outer.join(two);
        std::fs::create_dir_all(app.join(PITON_DIR)).unwrap();
        std::fs::write(app.join(".piton/config.toml"), "").unwrap();
        run(&outer, &["add", "-A"]);
        Disk::git_init(&app);
        std::fs::write(app.join(".git/info/exclude"), "/.piton/*.local.*\n").unwrap();
        std::fs::write(outer.join(".gitignore"), format!("/{rule}/.piton/*.local.*\n")).unwrap();
        let answer = settings_at(&app.join(SETTINGS)).check();
        assert_eq!(answer.is_ok(), hides, "{answer:?}");
        std::fs::write(app.join(SETTINGS), "x").unwrap();
        run(&outer, &["add", "-A"]);
        assert_eq!(
            !run(&outer, &["ls-files", "-z"]).contains("local"),
            hides,
            "what Git does"
        );
    }
}

#[test]
fn a_repository_around_can_have_the_file() {
    for path in [SETTINGS, ".piton/.local/work/P-1/plan.md"] {
        let disk = Disk::new();
        let outer = disk.repository("outer");
        let app = outer.join("app");
        std::fs::create_dir_all(app.join(path).parent().unwrap()).unwrap();
        std::fs::write(app.join(path), "theirs").unwrap();
        run(&outer, &["add", "-A"]);
        disk.repository("outer/app");
        std::fs::write(app.join(".gitignore"), "/.piton/.local\n/.piton/*.local.*\n").unwrap();
        let file = PrivateFile::of(of(&app, &app), &app.join(path), &app.join(path))
            .unwrap()
            .unwrap();
        assert!(matches!(refused(&file), Exposure::InGit { .. }), "{path}");
        // One that has the project as a submodule sees nothing of it.
        run(&outer, &["rm", "-rq", "--cached", "app"]);
        run(&app, &["commit", "-q", "--allow-empty", "-m", "x"]);
        run(&outer, &["add", "app"]);
        run(&outer, &["commit", "-qm", "x"]);
        write(&file).unwrap();
    }
}

/// A `.git` file that names another repository: its settings aren't this checkout's to change.
#[test]
fn the_rule_goes_into_no_other_repository() {
    let project = Project::without_rules();
    let other = project.disk.repository("other");
    let exclude = other.join(".git/info/exclude");
    let before = std::fs::read(&exclude).ok();
    let checkout = project.disk.root.join("claims");
    std::fs::create_dir_all(checkout.join(PITON_DIR)).unwrap();
    std::fs::write(
        checkout.join(".git"),
        format!("gitdir: {}\n", other.join(".git").display()),
    )
    .unwrap();
    let exposure = refused(&settings_at(&checkout.join(SETTINGS)));
    assert!(matches!(exposure, Exposure::RuleNotAdded { .. }), "{exposure:?}");
    assert_eq!(std::fs::read(&exclude).ok(), before);
    // A checkout the session only names: nothing is added there either.
    let inner = project.disk.repository("app/inner");
    std::fs::create_dir(inner.join(PITON_DIR)).unwrap();
    let settings = inner.join(SETTINGS);
    let file = PrivateFile::of(of(&project.source, &project.source), &settings, &settings);
    assert!(matches!(refused(&file.unwrap().unwrap()), Exposure::NotIgnored { .. }));
    // A real submodule has its own.
    run(&other, &["commit", "-q", "--allow-empty", "-m", "x"]);
    let url = other.to_string_lossy().into_owned();
    run(
        &project.source,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "--quiet",
            "add",
            &url,
            "sub",
        ],
    );
    std::fs::create_dir(project.source.join("sub/.piton")).unwrap();
    let added = write(&settings_at(&project.source.join("sub").join(SETTINGS)))
        .unwrap()
        .unwrap();
    assert_eq!(added.file, project.source.join(".git/modules/sub/info/exclude"));
}

/// Where the line wouldn't help, it isn't added. It's told when it was, and the write failed.
#[test]
fn a_line_that_would_not_help_is_not_added() {
    let project = Project::without_rules();
    run(&project.source, &["config", "core.ignoreCase", "false"]);
    let exclude = project.source.join(".git/info/exclude");
    let before = std::fs::read(&exclude).ok();
    let (added, failed) = split(write(&settings_at(&project.source.join(".piton/POLICIES.LOCAL.md"))));
    assert_eq!(added, None);
    let Err(WriteFailed::Exposed(Exposure::NotIgnored { way_out, .. })) = failed else {
        panic!("{failed:?}")
    };
    let WayOut::Line { line, .. } = *way_out else {
        panic!("{way_out:?}")
    };
    assert_eq!(line, "/.piton/POLICIES.LOCAL.md", "one that helps");
    assert_eq!(std::fs::read(&exclude).ok(), before);
    // Somebody's change, or a folder that can't be written, is seen before the line is added.
    std::fs::write(project.source.join(SETTINGS), "theirs").unwrap();
    let over = Write {
        over: Over::Exactly(None),
        ..PLAIN
    };
    let (added, failed) = split(project.settings().write(over));
    assert!(
        added.is_none() && matches!(failed, Err(WriteFailed::Edited { .. })),
        "{failed:?}"
    );
    let shut = |mode| std::fs::set_permissions(project.source.join(PITON_DIR), std::fs::Permissions::from_mode(mode));
    shut(0o500).unwrap();
    let (added, failed) = split(write(&project.settings()));
    shut(0o700).unwrap();
    assert!(
        added.is_none() && matches!(failed, Err(WriteFailed::Io(_))),
        "{failed:?}"
    );
    assert_eq!(std::fs::read(&exclude).ok(), before);
    // Added, and then the write fails.
    let project = Project::without_rules();
    let file = project.settings();
    let written = file.write_with(PLAIN, &mut |_| {
        std::fs::write(project.source.join(".gitignore"), "!*.toml\n").unwrap()
    });
    assert!(split(written).0.is_some());
}

#[test]
fn somebodys_change_meanwhile_stays() {
    let project = Project::new();
    let file = project.settings();
    std::fs::write(&file.target, "before").unwrap();
    let over = |before| Write {
        over: Over::Exactly(before),
        ..PLAIN
    };
    let edited = |written| matches!(written, Err(WriteFailed::Edited { .. }));
    assert!(edited(file.write_with(over(Some("before")), &mut |_| {
        std::fs::write(&file.target, "theirs").unwrap()
    })));
    assert_eq!(std::fs::read_to_string(&file.target).unwrap(), "theirs");
    assert!(edited(file.write(over(None))));
    file.write(over(Some("theirs"))).unwrap();
    std::fs::remove_file(&file.target).unwrap();
    assert!(edited(file.write_with(over(None), &mut |_| {
        std::fs::write(&file.target, "theirs").unwrap()
    })));
    assert_eq!(std::fs::read_to_string(&file.target).unwrap(), "theirs");
}

/// The approval was for a folder: a link put anywhere below it isn't followed, for linked settings too.
#[test]
fn no_link_below_the_approved_folder_is_followed() {
    let project = Project::new();
    let dotfiles = project.disk.root.join("dotfiles");
    std::fs::create_dir_all(dotfiles.join("a/b")).unwrap();
    std::fs::create_dir_all(project.outside.join("b")).unwrap();
    std::fs::write(dotfiles.join("a/b/x.toml"), "").unwrap();
    symlink(dotfiles.join("a/b/x.toml"), project.source.join(SETTINGS)).unwrap();
    let file = project.settings();
    let approved = Write {
        root: Some(&dotfiles),
        ..PLAIN
    };
    file.write(approved).unwrap();
    std::fs::rename(dotfiles.join("a"), dotfiles.join("away")).unwrap();
    symlink(&project.outside, dotfiles.join("a")).unwrap();
    assert!(file.write(approved).is_err());
    assert_eq!(std::fs::read_dir(project.outside.join("b")).unwrap().count(), 0);
}

/// Two work files of a setup's project, one with an accent in its name.
const TOGETHER: [&str; 2] = ["work/P-1/plan.md", "work/P-1/designs/re\u{301}sume.md"];

fn together(content: &[u8]) -> [WorkFileWrite<'_>; 2] {
    TOGETHER.map(|path| WorkFileWrite {
        path,
        content,
        over: Over::Exactly(None),
    })
}

impl Setup {
    /// Whether a real `git add -A` stages what `file` holds now, in any of the repositories, however it ends.
    fn takes(&self, file: &Path) -> bool {
        for args in &self.first {
            git(args, &[]).unwrap();
        }
        let hash = git(&[], &["hash-object", "--no-filters", &file.to_string_lossy()]).unwrap();
        self.adds.iter().any(|(repository, _)| {
            let _ = git(repository, &["add", "-A"]);
            git(repository, &["ls-files", "--stage"]).is_ok_and(|listed| listed.contains(hash.trim()))
        })
    }
}

/// In every setup, several work files written with one question to Git come to what each comes to alone, and a real
/// `git add -A` stages none of them.
#[test]
fn files_written_together_are_checked_like_single_ones() {
    let (mut wrong, mut written_in) = (Vec::new(), 0);
    for (what, _, make) in setups() {
        let alone = TOGETHER.map(|path| {
            let disk = Disk::new();
            let setup = make(&disk);
            let place = CheckoutPlace::kept_source(&setup.source);
            place.is_ok_and(|place| PrivateFile::work_file(&place, path).is_ok_and(|file| write(&file).is_ok()))
        });
        let disk = Disk::new();
        let setup = make(&disk);
        let before = everything(&disk.root);
        let content = format!("private: {what}").into_bytes();
        let Ok(place) = CheckoutPlace::kept_source(&setup.source) else {
            assert_eq!(alone, [false, false], "{what}");
            continue;
        };
        let right = match write_work_files(&place, &together(&content)) {
            Ok(outcomes) => {
                written_in += 1;
                let file = setup.source.join(SHARED_PATH).join(TOGETHER[0]);
                alone == [true, true] && outcomes.iter().all(|outcome| outcome.is_ok()) && !setup.takes(&file)
            }
            Err(_) => alone != [true, true] && everything(&disk.root) == before,
        };
        if !right {
            wrong.push(format!("{what}: alone {alone:?}"));
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
    assert!(written_in > 20, "{written_in}");
}

/// In every setup, a folder that was opened is one where a real `git add -A` stages nothing an agent writes. Refused, no file
/// changed.
#[test]
fn an_opened_work_folder_is_left_out_of_git() {
    let (mut wrong, mut opened, mut lines) = (Vec::new(), 0, 0);
    for (what, _, make) in setups() {
        let disk = Disk::new();
        let setup = make(&disk);
        let before = everything(&disk.root);
        let Ok(place) = CheckoutPlace::kept_source(&setup.source) else {
            continue;
        };
        let right = match open_work_folder(&place, "work/P-1") {
            Ok(added) => {
                opened += 1;
                lines += added.len();
                let file = setup.source.join(SHARED_PATH).join("work/P-1/plan.md");
                std::fs::write(&file, format!("private: {what}")).unwrap();
                let again = open_work_folder(&place, "work/P-1").unwrap();
                again.is_empty() && !setup.takes(&file)
            }
            Err(_) => everything(&disk.root) == before,
        };
        if !right {
            wrong.push(what);
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
    assert!(opened > 20 && lines > 5, "{opened} opened, {lines} lines");
}

#[test]
fn files_written_together_stand_for_themselves() {
    let project = Project::new();
    let place = CheckoutPlace::kept_worker(&project.source, "fix").unwrap();
    let image = b"\x89PNG\x00\xff";
    let outcomes = write_work_files(&place, &together(image)).unwrap();
    assert!(outcomes.iter().all(|outcome| outcome.is_ok()));
    for path in TOGETHER {
        assert_eq!(std::fs::read(project.local(path)).unwrap(), image);
    }
    project.nothing_elsewhere();
    // Somebody changed one: it stays, and the other is written.
    std::fs::write(project.local(TOGETHER[0]), "theirs").unwrap();
    let writes = TOGETHER.map(|path| WorkFileWrite {
        path,
        content: b"ours",
        over: Over::Anything,
    });
    let writes = [
        WorkFileWrite {
            over: Over::Exactly(Some("before")),
            ..writes[0]
        },
        writes[1],
    ];
    let outcomes = write_work_files(&place, &writes).unwrap();
    assert!(matches!(outcomes[0], Err(WriteFailed::Edited { .. })) && outcomes[1].is_ok());
    assert_eq!(std::fs::read_to_string(project.local(TOGETHER[0])).unwrap(), "theirs");
    assert_eq!(std::fs::read_to_string(project.local(TOGETHER[1])).unwrap(), "ours");
    // One that's refused by its name keeps all of them from being written.
    let named = WorkFileWrite {
        path: "work/P-1/.gitignore",
        ..writes[1]
    };
    assert!(write_work_files(&place, &[writes[1], named]).is_err());
    project.nothing_elsewhere();
}

/// The rule goes, or the folder is swapped for a link outside, once the contents are on disk.
#[test]
fn a_change_while_files_are_written_together_is_noticed() {
    let project = Project::new();
    let place = CheckoutPlace::kept_source(&project.source).unwrap();
    let rules = project.source.join(".gitignore");
    let kept = std::fs::read(&rules).unwrap();
    let written = work_folder::write_together(&place, &together(SECRET.as_bytes()), &mut || {
        std::fs::write(&rules, "").unwrap();
        project.git_has_nothing();
    });
    assert!(written.is_err());
    std::fs::write(&rules, kept).unwrap();
    let work = project.local("work");
    let written = work_folder::write_together(&place, &together(SECRET.as_bytes()), &mut || {
        std::fs::rename(&work, project.disk.root.join("away")).unwrap();
        symlink(&project.outside, &work).unwrap();
    });
    assert!(written.is_err());
    assert_eq!(std::fs::read_dir(&project.outside).unwrap().count(), 0);
}

/// The line is for who starts work on an item. Any other write of a work file still only says that it's missing.
#[test]
fn only_opening_adds_the_work_files_rule() {
    let project = Project::without_rules();
    let exclude = |checkout: &Path| std::fs::read_to_string(checkout.join(".git/info/exclude")).unwrap_or_default();
    let before = exclude(&project.source);
    assert!(matches!(refused(&project.plan()), Exposure::NotIgnored { .. }));
    let place = CheckoutPlace::kept_source(&project.source).unwrap();
    assert!(write_work_files(&place, &together(b"x")).is_err());
    assert_eq!(exclude(&project.source), before);
    let added = open_work_folder(&place, "work/P-1").unwrap();
    assert_eq!((added.len(), added[0].rule), (1, Rule::WorkFiles));
    assert_eq!(exclude(&project.source).lines().last(), Some(WORK_FILES_RULE));
    write(&project.plan()).unwrap();
    // Something of it is in Git already: a line wouldn't change that.
    run(&project.source, &["add", "-f", ".piton/.local/work/P-1/plan.md"]);
    std::fs::write(project.source.join(".git/info/exclude"), "").unwrap();
    let refused = open_work_folder(&place, "work/P-1");
    assert!(
        matches!(refused, Err(WriteFailed::Exposed(Exposure::InGit { .. }))),
        "{refused:?}"
    );
    assert_eq!(exclude(&project.source), "");
}

/// Neither repository has the line, and something else is in the worker's link's place: what can be seen before the first change
/// refuses before it. When only the last step fails, the lines that were added are said.
#[test]
fn a_refused_opening_from_a_worker_changes_nothing() {
    let project = Project::without_rules();
    let link = project.worker.join(SHARED_PATH);
    std::fs::remove_file(&link).unwrap();
    std::fs::create_dir(&link).unwrap();
    std::fs::write(link.join("own"), "own").unwrap();
    let place = CheckoutPlace::kept_worker(&project.source, "fix").unwrap();
    let before = everything(&project.disk.root);
    let refused = open_work_folder(&place, "work/P-1");
    assert!(
        matches!(refused, Err(WriteFailed::Exposed(Exposure::NotLinked { .. }))),
        "{refused:?}"
    );
    assert!(everything(&project.disk.root) == before);
    // The worker's Git has something at the link's place.
    run(&project.worker, &["add", "-f", ".piton/.local/own"]);
    std::fs::remove_dir_all(&link).unwrap();
    let before = everything(&project.disk.root);
    let refused = open_work_folder(&place, "work/P-1");
    assert!(
        matches!(refused, Err(WriteFailed::Exposed(Exposure::InGit { .. }))),
        "{refused:?}"
    );
    assert!(everything(&project.disk.root) == before);
}

/// A worker from before the project had work files: neither the line nor the link.
#[test]
fn opening_from_a_worker_gives_it_the_line_and_the_link() {
    let project = Project::without_rules();
    let link = project.worker.join(SHARED_PATH);
    std::fs::remove_dir_all(project.worker.join(PITON_DIR)).unwrap();
    std::fs::remove_dir_all(project.source.join(PITON_DIR)).unwrap();
    let place = CheckoutPlace::kept_worker(&project.source, "fix").unwrap();
    let added = open_work_folder(&place, "work/P-1").unwrap();
    let files: Vec<&Path> = added.iter().map(|added| added.file.as_path()).collect();
    let exclude = |checkout: &Path| checkout.join(".git/info/exclude");
    assert_eq!(files, [exclude(&project.source), exclude(&project.worker)]);
    assert_eq!(std::fs::read_link(&link).unwrap(), project.source.join(SHARED_PATH));
    std::fs::write(link.join("work/P-1/plan.md"), SECRET).unwrap();
    assert_eq!(std::fs::read_to_string(project.local(PLAN)).unwrap(), SECRET);
    project.git_has_nothing();
    run(&project.worker, &["add", "-A"]);
    assert_eq!(run(&project.worker, &["ls-files", "--cached"]), "");
    assert_eq!(open_work_folder(&place, "work/P-1").unwrap(), []);
    // Something else in the link's place stays as it is, and the work isn't opened.
    for folder in [true, false] {
        std::fs::remove_file(&link)
            .or_else(|_| std::fs::remove_dir_all(&link))
            .unwrap();
        match folder {
            true => {
                std::fs::create_dir(&link).unwrap();
                std::fs::write(link.join("own"), "own").unwrap();
            }
            false => symlink(&project.outside, &link).unwrap(),
        }
        let refused = open_work_folder(&place, "work/P-1");
        assert!(
            matches!(refused, Err(WriteFailed::Exposed(Exposure::NotLinked { .. }))),
            "{refused:?}"
        );
        match folder {
            true => assert_eq!(std::fs::read_to_string(link.join("own")).unwrap(), "own"),
            false => assert_eq!(std::fs::read_link(&link).unwrap(), project.outside),
        }
    }
}
