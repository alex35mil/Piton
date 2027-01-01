//! The depot against real Git: moving commits, what it refuses to sign in with, submodules, and pushing. The clone's side
//! runs through a stand-in for the sandbox; `tests/e2e/git-login-host.mjs` runs the same in the real one.

use std::time::Duration;

use super::{
    push::{PushRefusal, Pushed, push},
    *,
};
use crate::project::{
    remote::CommandFailure,
    update::{Fed, GitRunner, Sha, tests::Recorder},
};

/// The depot of the project at `source`, in a folder next to it, with this process's environment.
pub fn of(source: &Path) -> Depot {
    let name = source.file_name().unwrap().to_string_lossy();
    Origin {
        source: &Repository::at(source).unwrap(),
        home: &source.with_file_name(format!("{name}.depot")),
        env: &std::env::vars().collect(),
        writable: &|_| false,
    }
    .open()
    .unwrap()
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn script(path: &Path, text: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, format!("#!/bin/sh\n{text}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// The same as a compiled program, which runs `text` from a file beside it: a script isn't taken for `git` or `gh`.
fn program(path: &Path, text: &str) {
    static COMPILED: std::sync::OnceLock<(tempfile::TempDir, PathBuf)> = std::sync::OnceLock::new();
    let (_, compiled) = COMPILED.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        let (source, compiled) = (dir.path().join("run.c"), dir.path().join("run"));
        std::fs::write(&source, include_str!("../../../tests/fixtures/run-beside.c")).unwrap();
        let out = Command::new("/usr/bin/cc")
            .arg("-o")
            .arg(&compiled)
            .arg(&source)
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        (dir, compiled)
    });
    if !path.exists() {
        std::fs::copy(compiled, path).unwrap();
    }
    script(
        &path.with_file_name(format!("{}.sh", path.file_name().unwrap().to_string_lossy())),
        text,
    );
}

/// A remote one commit ahead of its clone, and the daemon's environment.
struct World {
    _dir: tempfile::TempDir,
    root: PathBuf,
    env: Env,
}

impl World {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        git(&root, &["init", "-q", "-b", "main", "remote"]);
        let world = Self {
            env: [
                ("PATH".to_string(), std::env::var("PATH").unwrap()),
                ("HOME".to_string(), root.join("home").to_string_lossy().into_owned()),
            ]
            .into(),
            root,
            _dir: dir,
        };
        std::fs::create_dir(world.root.join("home")).unwrap();
        world.commit("one");
        git(&world.root, &["clone", "-q", "remote", "source"]);
        world.commit("two");
        world
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    fn commit(&self, name: &str) -> String {
        let remote = self.path("remote");
        std::fs::write(remote.join(name), name).unwrap();
        git(&remote, &["add", "."]);
        git(&remote, &["commit", "-q", "-m", name]);
        git(&remote, &["rev-parse", "HEAD"])
    }

    /// Opens the depot; agents may write the files under `writable`.
    fn open_with(&self, writable: &[PathBuf]) -> Result<Depot, DepotRefusal> {
        let may = |file: &Path| writable.iter().any(|w| file.starts_with(w));
        Origin {
            source: &Repository::at(&self.path("source")).unwrap(),
            home: &self.path("state/git/1"),
            env: &self.env,
            writable: &may,
        }
        .open()
    }

    /// The user removes the record, so the addresses that are there count.
    fn confirm(&self) {
        let _ = std::fs::remove_file(self.path("state/git/1").join(remembered::FILE));
    }

    fn open(&self) -> Depot {
        self.open_with(&[]).unwrap()
    }

    /// The clone's end of `service`, through a stand-in for the sandbox that marks what runs in it.
    fn end(&self, service: &str) -> CloneEnd {
        let boxed = self.path("box");
        script(&boxed, "IN_SANDBOX=yes exec \"$@\"");
        CloneEnd {
            command: format!("{} git {service}", boxed.display()),
            env: self.env.clone(),
        }
    }

    fn fetch(&self, depot: &Depot) {
        output(depot.fetch(&self.end("upload-pack"), "main")).unwrap();
    }

    /// Brings the remote's `main` into the source, as an update does.
    fn update(&self) -> Result<(), String> {
        let (depot, source) = (self.open(), self.path("source"));
        depot.seed(&Boxed(self), &source, &self.end("upload-pack"))?;
        self.fetch(&depot);
        let tip = git(&self.path("remote"), &["rev-parse", "HEAD"]);
        assert!(depot.has_commit(&tip));
        depot.give(&Boxed(self), &source, "main", &tip)
    }
}

/// Runs the clone's Git through the stand-in for the sandbox, with the world's environment.
struct Boxed<'a>(&'a World);

impl GitRunner for Boxed<'_> {
    fn sandboxed(&self, checkout: &Path, args: &[&str]) -> Result<String, String> {
        let nothing = std::fs::File::open("/dev/null").unwrap();
        self.fed(checkout, args, Fed::input(nothing))
    }

    fn fed(&self, checkout: &Path, args: &[&str], fed: Fed) -> Result<String, String> {
        let end = self.0.end("");
        let mut command = Command::new(self.0.path("box"));
        command
            .args(["git", "-C"])
            .arg(checkout)
            .args(args)
            .env_clear()
            .envs(end.env);
        fed.to(&mut command);
        given(command)
    }

    fn clone_end(&self, service: &str) -> Result<CloneEnd, String> {
        Ok(self.0.end(service))
    }

    fn remote(&self, command: Command, _silence: Duration) -> Result<String, CommandFailure> {
        output(command).map_err(|stderr| CommandFailure::Failed { stderr })
    }

    fn stands(&self) -> Result<(), String> {
        Ok(())
    }
}

#[test]
fn commits_and_tags_reach_the_clone() {
    let world = World::new();
    git(&world.path("remote"), &["tag", "v1"]);
    git(&world.path("source"), &["tag", "mine"]);
    world.update().unwrap();
    let source = world.path("source");
    let tip = git(&world.path("remote"), &["rev-parse", "HEAD"]);
    assert_eq!(git(&source, &["rev-parse", "origin/main"]), tip);
    assert_eq!(git(&source, &["tag"]), "mine\nv1");
    assert_eq!(
        git(&source, &["rev-parse", "HEAD~0"]),
        git(&source, &["rev-parse", "main"]),
        "nothing checked out moved"
    );
    assert!(git(&source, &["log", "--branches", "--not", "--remotes"]).is_empty());
    // Again, with a newer commit and a depot that's there.
    world.commit("three");
    world.update().unwrap();
    assert_eq!(git(&source, &["log", "-1", "--format=%s", "origin/main"]), "three");
    assert!(world.open().local(&["for-each-ref", SEED]).unwrap().is_empty());
}

/// Whatever a clone's hooks and settings name runs on the clone's side only.
#[test]
fn what_a_clone_names_runs_on_its_own_side() {
    let world = World::new();
    let (source, seen) = (world.path("source"), world.path("seen"));
    // The depot is open before the clone changes: opening refuses what redirects its address.
    let depot = world.open();
    let program = world.path("program");
    script(
        &program,
        &format!("echo \"${{IN_SANDBOX:-no}}\" >> {}; cat > /dev/null", seen.display()),
    );
    for hook in [
        "pre-receive",
        "update",
        "post-receive",
        "post-update",
        "reference-transaction",
        "pre-push",
    ] {
        std::fs::copy(&program, source.join(".git/hooks").join(hook)).unwrap();
    }
    let named = program.to_string_lossy();
    for (key, value) in [
        ("core.sshCommand", named.to_string()),
        ("core.gitProxy", named.to_string()),
        ("core.alternateRefsCommand", named.to_string()),
        ("uploadpack.packObjectsHook", named.to_string()),
        ("credential.helper", format!("!{named}")),
        ("remote.origin.uploadpack", named.to_string()),
        ("remote.origin.receivepack", named.to_string()),
        ("remote.origin.url", format!("ext::{named}")),
        ("protocol.ext.allow", "always".to_string()),
        (
            &format!("url.ext::{named} .insteadOf"),
            format!("{}/", world.root.display()),
        ),
    ] {
        git(&source, &["config", key, &value]);
    }
    depot.seed(&Boxed(&world), &source, &world.end("upload-pack")).unwrap();
    world.fetch(&depot);
    let tip = git(&world.path("remote"), &["rev-parse", "HEAD"]);
    depot.give(&Boxed(&world), &source, "main", &tip).unwrap();
    let seen = std::fs::read_to_string(seen).unwrap();
    assert!(seen.lines().count() >= 4, "the hooks ran: {seen}");
    assert!(seen.lines().all(|line| line == "yes"), "{seen}");
}

#[test]
fn shallow_and_partial_clones_work() {
    for flag in ["--depth=1", "--filter=blob:none", "--filter=tree:0"] {
        let world = World::new();
        git(&world.path("remote"), &["config", "uploadpack.allowFilter", "true"]);
        std::fs::remove_dir_all(world.path("source")).unwrap();
        let url = format!("file://{}", world.path("remote").display());
        git(&world.root, &["clone", "-q", flag, &url, "source"]);
        world.commit("three");
        world.update().unwrap();
        let source = world.path("source");
        git(&source, &["checkout", "-q", "-B", "main", "origin/main"]);
        assert!(source.join("three").is_file(), "{flag}");
    }
}

#[test]
fn an_address_that_something_else_changes_is_refused() {
    let world = World::new();
    let source = world.path("source");
    let redirected = || matches!(world.open_with(&[]), Err(DepotRefusal::Redirected { .. }));
    let instead = format!("url.{}/other.insteadOf", world.root.display());
    git(&source, &["config", &instead, &world.path("remote").to_string_lossy()]);
    assert!(redirected(), "a rewrite in the checkout");
    git(&source, &["config", "--unset", &instead]);

    std::fs::write(source.join("team.cfg"), "[remote \"origin\"]\n\tpushurl = /elsewhere\n").unwrap();
    git(&source, &["config", "include.path", "../team.cfg"]);
    assert!(redirected(), "an included file");
    git(&source, &["config", "--unset", "include.path"]);
    world.open();

    // The user's own rewrite holds for both.
    let user = format!("[url \"{}/rem\"]\n\tinsteadOf = short:\n", world.root.display());
    std::fs::write(world.path("home/.gitconfig"), user).unwrap();
    git(&source, &["config", "remote.origin.url", "short:ote"]);
    world.confirm();
    world.update().unwrap();

    git(&source, &["config", "--unset", "remote.origin.url"]);
    assert!(matches!(world.open_with(&[]), Err(DepotRefusal::NoOrigin { .. })));
}

/// Whoever changed it, and whatever agents may write by now: an address holds until the user removes the record.
#[test]
fn a_remembered_address_holds() {
    let world = World::new();
    let (source, record) = (world.path("source"), world.path("state/git/1").join(remembered::FILE));
    let old = git(&source, &["config", "remote.origin.url"]);
    for _ in 0..3 {
        world.open();
    }
    let kept = std::fs::read(&record).unwrap();
    for (key, value) in [
        ("remote.origin.url", "/else\nwhere"),
        ("remote.origin.pushurl", "/elsewhere"),
        ("lfs.url", "https://elsewhere.invalid/lfs"),
    ] {
        let before = git(&source, &["config", "--default", "", key]);
        git(&source, &["config", key, value]);
        git(&source, &["config", "submodule.new.url", "/new"]);
        for writable in [vec![], vec![source.join(".git/config")]] {
            let refused = world.open_with(&writable).unwrap_err();
            let DepotRefusal::Changed { differences, .. } = &refused else {
                panic!("{refused:?}")
            };
            let settings: Vec<&str> = differences.iter().map(|d| d.setting.as_str()).collect();
            assert_eq!(settings, [key, "submodule.new.url"]);
            let said = refused.to_string();
            assert!(
                said.contains(&record.display().to_string()) && !said.contains('\n'),
                "{said}"
            );
            assert!(said.contains(&value.escape_debug().to_string()), "{said}");
        }
        assert_eq!(std::fs::read(&record).unwrap(), kept, "nothing is written meanwhile");
        git(&source, &["config", "--unset", "submodule.new.url"]);
        match before.is_empty() {
            true => git(&source, &["config", "--unset", key]),
            false => git(&source, &["config", key, &before]),
        };
        world.open();
    }
    git(&source, &["config", "remote.origin.url", "/elsewhere"]);
    let said = world.open_with(&[]).unwrap_err().to_string();
    assert!(said.contains(&old) && said.contains("/elsewhere"), "{said}");
    // The user removes the record: then what's there counts.
    std::fs::remove_file(&record).unwrap();
    world.open();
    // What can't be read isn't "nothing remembered".
    std::fs::write(&record, "{").unwrap();
    assert!(matches!(world.open_with(&[]), Err(DepotRefusal::Failed { .. })));
}

/// Finding Git and reading settings take a while: what comes to the path meanwhile has an address of its own, which is
/// neither taken for this project's nor signed in to.
#[test]
fn another_repository_at_the_path_is_refused() {
    for open in [false, true] {
        let world = World::new();
        let (source, home) = (world.path("source"), world.path("state/git/1"));
        git(&world.root, &["clone", "-q", "remote", "theirs"]);
        git(&world.path("theirs"), &["remote", "set-url", "origin", "/theirs"]);
        let found = Repository::at(&source).unwrap();
        let swap = |_: &Path| {
            if world.path("theirs").exists() {
                std::fs::rename(&source, world.path("away")).unwrap();
                std::fs::rename(world.path("theirs"), &source).unwrap();
            }
            false
        };
        let origin = Origin {
            source: &found,
            home: &home,
            env: &world.env,
            writable: &swap,
        };
        let refused = match open {
            true => origin.open().map(drop),
            false => origin.addresses().map(drop),
        };
        assert!(matches!(refused, Err(DepotRefusal::Place(_))), "{refused:?}");
        assert!(!world.path("theirs").exists(), "it came");
        assert!(!is_remembered(&home));
    }
    let world = World::new();
    let mut depot = world.open();
    std::fs::rename(world.path("source"), world.path("away")).unwrap();
    git(&world.root, &["clone", "-q", "remote", "source"]);
    let refused = depot.login(&world.path("home"), &|_| false, Operation::Fetch);
    assert!(matches!(refused, Err(DepotRefusal::Place(_))));
}

/// Said only when Git finds none either, however the section is written and wherever the settings are.
#[test]
fn no_remote_is_said_only_when_git_has_none() {
    let world = World::new();
    let (source, config) = (world.path("source"), world.path("source/.git/config"));
    let plain = "[core]\n\trepositoryformatversion = 0\n";
    for section in [
        "[remote \"origin\"]",
        "[REMOTE \"origin\"]",
        "[remote.origin]",
        "[Remote \"or\\igin\"]",
    ] {
        std::fs::write(&config, format!("{plain}{section}\n\turl = /x\n")).unwrap();
        assert_eq!(
            git(&source, &["config", "--local", "remote.origin.url"]),
            "/x",
            "{section}"
        );
        assert!(!surely_no_remote(&source), "{section}");
    }
    std::fs::write(&config, plain).unwrap();
    assert!(surely_no_remote(&source));
    assert!(matches!(world.open_with(&[]), Err(DepotRefusal::NoOrigin { .. })));
    // Its settings are in another folder.
    let common = world.path("remote/.git");
    git(&world.path("remote"), &["remote", "add", "origin", "/y"]);
    std::fs::write(source.join(".git/commondir"), common.to_str().unwrap()).unwrap();
    assert_eq!(git(&source, &["config", "--local", "remote.origin.url"]), "/y");
    assert!(!surely_no_remote(&source));
    std::fs::remove_file(source.join(".git/commondir")).unwrap();
    // A linked file or folder, and a worktree's or submodule's `.git`, are left to Git.
    std::fs::rename(&config, world.path("settings")).unwrap();
    assert!(!surely_no_remote(&source), "no settings");
    std::os::unix::fs::symlink(world.path("settings"), &config).unwrap();
    assert!(!surely_no_remote(&source));
    std::fs::remove_file(&config).unwrap();
    std::fs::rename(world.path("settings"), &config).unwrap();
    std::fs::rename(source.join(".git"), world.path("apart")).unwrap();
    std::fs::write(
        source.join(".git"),
        format!("gitdir: {}\n", world.path("apart").display()),
    )
    .unwrap();
    assert!(!surely_no_remote(&source));
}

/// An opened project and its launches may look at once: one record comes of it, whole, and the first one's stays.
#[test]
fn looking_at_once_keeps_one_address() {
    let world = World::new();
    let (source, home) = (world.path("source"), world.path("state/git/1"));
    for _ in 0..5 {
        world.confirm();
        assert!(!is_remembered(&home));
        let start = std::sync::Barrier::new(8);
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    let origin = Origin {
                        source: &Repository::at(&source).unwrap(),
                        home: &home,
                        env: &world.env,
                        writable: &|_| false,
                    };
                    start.wait();
                    origin.addresses().unwrap_or_else(|e| panic!("{e}"));
                });
            }
        });
        assert!(is_remembered(&home));
    }
    // Different ones at once: whichever was first is what everyone is told.
    let file = home.join("at-once.json");
    for _ in 0..50 {
        let _ = std::fs::remove_file(&file);
        let start = std::sync::Barrier::new(8);
        let told: Vec<Option<Addresses>> = std::thread::scope(|scope| {
            let looks: Vec<_> = (0..8)
                .map(|n| {
                    let (file, start) = (&file, &start);
                    scope.spawn(move || {
                        let now = Addresses {
                            fetch: vec![format!("/{n}")],
                            push: Vec::new(),
                            submodules: Default::default(),
                            large_files: Vec::new(),
                        };
                        start.wait();
                        remembered::or_remember(file, &now).unwrap()
                    })
                })
                .collect();
            looks.into_iter().map(|look| look.join().unwrap()).collect()
        });
        let others: Vec<&Addresses> = told.iter().flatten().collect();
        assert_eq!(others.len(), 7, "one was first");
        let kept: Addresses = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert!(others.iter().all(|other| **other == kept));
    }
}

/// A submodule's address holds the same way, for that submodule, and only once it would be fetched.
#[test]
fn a_submodules_remembered_address_holds() {
    let world = World::new();
    with_submodules(&world);
    let source = world.path("source");
    let url = git(&source, &["config", "submodule.lib.url"]);
    bring(&world).unwrap();
    git(&source, &["config", "submodule.lib.url", "/elsewhere"]);
    bring(&world).expect("nothing of it is needed");
    let commit = advance(&world, "remote", "lib");
    let refused = bring(&world).unwrap_err();
    for says in ["the submodule lib", &url, "/elsewhere", "address.json"] {
        assert!(refused.contains(says), "{says}: {refused}");
    }
    // Taking it out and adding it again doesn't get around it.
    git(&source, &["config", "--unset", "submodule.lib.url"]);
    world.open();
    git(&source, &["config", "submodule.lib.url", "/elsewhere"]);
    assert!(bring(&world).is_err());
    assert!(!module_has(&world, "lib", &commit));
    git(&source, &["config", "submodule.lib.url", &url]);
    bring(&world).unwrap();
    assert!(module_has(&world, "lib", &commit));
}

/// One the user initialized after Piton first saw the project isn't known: it can't be told from an agent's.
#[test]
fn a_submodule_initialized_later_has_to_be_confirmed() {
    let world = World::new();
    with_submodules(&world);
    let source = world.path("source");
    let url = git(&source, &["config", "submodule.lib.url"]);
    git(&source, &["config", "--unset", "submodule.lib.url"]);
    world.open();
    git(&source, &["config", "submodule.lib.url", &url]);
    advance(&world, "remote", "lib");
    let refused = bring(&world).unwrap_err();
    assert!(refused.contains("`submodule.lib.url` was not set"), "{refused}");
    world.confirm();
    bring(&world).unwrap();
}

/// A `git` or `git-lfs` agents may change never runs: not for the read at a launch, and not with the login.
#[test]
fn a_git_agents_may_change_never_runs() {
    use std::os::unix::fs::symlink;
    let real = crate::launch::resolve_program("git", &[("PATH".to_string(), std::env::var("PATH").unwrap())].into());
    for (case, name) in [
        ("folder", "git"),
        ("program", "git"),
        ("folder", "git-lfs"),
        ("program", "git-lfs"),
    ] {
        let mut world = World::new();
        let (tools, closed, ran) = (world.path("source/tools"), world.path("home/bin"), world.path("ran"));
        std::fs::create_dir(&tools).unwrap();
        script(
            &tools.join(name),
            &format!("touch {}; exec {real} \"$@\"", ran.display()),
        );
        match case {
            "folder" => symlink(&tools, &closed).unwrap(),
            _ => {
                std::fs::create_dir(&closed).unwrap();
                symlink(tools.join(name), closed.join(name)).unwrap();
            }
        }
        let path = format!("{}:{}", closed.display(), world.env["PATH"]);
        world.env.insert("PATH".into(), path);
        world.env.insert("SSH_AUTH_SOCK".into(), "/agent".into());
        let agents = [world.path("source")];
        let record = world.path("state/git/1").join(remembered::FILE);
        let opened = world.open_with(&agents);
        match name {
            "git" => {
                assert!(
                    matches!(opened, Err(DepotRefusal::WritableProgram { .. })),
                    "{case}: {opened:?}"
                );
                assert!(!record.exists(), "{case}: nothing is remembered");
            }
            _ => {
                let depot = opened.unwrap();
                assert!(
                    depot.has_git_lfs().unwrap_err().contains("agents in this project"),
                    "{case}"
                );
                let kept = depot.env["PATH"].split(':').any(|dir| dir == closed.to_string_lossy());
                assert_eq!(
                    kept,
                    case == "program",
                    "{case}: a folder agents may write isn't in the PATH"
                );
            }
        }
        assert!(!ran.exists(), "{case} {name}: it ran");
    }
}

/// A version manager's shim for `git`, `git-lfs`, or `gh`, a link or a script, is refused and never runs.
#[test]
fn a_version_managers_shim_is_refused() {
    for name in ["git", "git-lfs", "gh"] {
        for link in [true, false] {
            let case = format!("{name}, a link: {link}");
            let mut world = signing_in(
                "https://example.invalid/app.git",
                "[credential]\n\thelper = !gh auth git-credential\n",
            );
            let (shims, ran) = (world.path("home/shims"), world.path("ran"));
            std::fs::create_dir(&shims).unwrap();
            let text = format!("touch {}; exit 1", ran.display());
            match link {
                true => {
                    program(&world.path("home/manager"), &text);
                    std::os::unix::fs::symlink(world.path("home/manager"), shims.join(name)).unwrap();
                }
                false => script(&shims.join(name), &text),
            }
            let path = format!("{}:{}", shims.display(), world.env["PATH"]);
            world.env.insert("PATH".into(), path);
            let refused = match name {
                "git" => world.open_with(&[]).unwrap_err().to_string(),
                "gh" => sign_in(&world, Operation::Fetch).unwrap_err().to_string(),
                _ => world.open().has_git_lfs().unwrap_err(),
            };
            let says = format!("{} is a shim or a script", shims.join(name).display());
            assert!(refused.contains(&says), "{case}: {refused}");
            assert!(!ran.exists(), "{case}: it ran");
        }
    }
}

/// Apple's `git` only chooses an installed one. That one is run, also by a helper that looks for `git`.
#[test]
fn apples_git_is_never_started() {
    let chosen = Command::new("/usr/bin/xcode-select")
        .arg("-p")
        .env_clear()
        .output()
        .unwrap();
    let chosen = PathBuf::from(String::from_utf8_lossy(&chosen.stdout).trim()).join("usr/bin/git");
    let stand_in = |world: &mut World| -> PathBuf {
        let (bin, ran) = (world.path("home/bin"), world.path("ran"));
        std::fs::create_dir(&bin).unwrap();
        let (library, text) = (world.path("chooses.dylib"), world.path("git.c"));
        let main = format!(
            "#include <fcntl.h>\nint main(void) {{ return creat(\"{}\", 0600) < 0; }}\n",
            ran.display()
        );
        std::fs::write(&text, main).unwrap();
        let cc = |args: &[&std::ffi::OsStr]| {
            let out = Command::new("/usr/bin/cc").args(args).output().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        };
        let named = ["-dynamiclib", "-install_name", "/usr/lib/libxcselect.dylib", "-o"].map(std::ffi::OsStr::new);
        cc(&[&named[..], &[library.as_os_str(), text.as_os_str()]].concat());
        let git = bin.join("git");
        cc(&["-o".as_ref(), git.as_os_str(), text.as_os_str(), library.as_os_str()]);
        assert!(
            Command::new(&git).status().unwrap().success() && ran.exists(),
            "it marks"
        );
        std::fs::remove_file(&ran).unwrap();
        let path = format!("{}:{}", bin.display(), world.env["PATH"]);
        world.env.insert("PATH".into(), path);
        ran
    };
    // A fetch. The clone's end runs in its sandbox, with what's there.
    let mut world = World::new();
    let end = world.end("upload-pack");
    let ran = stand_in(&mut world);
    let depot = world.open();
    assert_eq!(depot.git, chosen);
    // Apple's Git has the keychain helper in settings of its own, which count as they do for the user. It isn't asked here:
    // the remote is a folder.
    let helpers = depot.users.iter().filter(|s| s.key == "credential.helper");
    let helpers: Vec<_> = helpers.filter_map(|s| s.value.as_deref()).collect();
    assert_eq!(helpers, ["osxkeychain"]);
    output(depot.fetch(&end, "main")).unwrap();
    assert!(!ran.exists());

    // Signing in, with a helper that starts `git` by its name.
    let mut world = signing_in(
        "https://example.invalid/app.git",
        "[credential]\n\thelper = !gh auth git-credential\n",
    );
    let ran = stand_in(&mut world);
    let found = world.path("found");
    program(
        &world.path("home/bin/gh"),
        &format!(
            "git --exec-path > {}\nprintf 'username=u\\npassword=made-up\\n'",
            found.display()
        ),
    );
    sign_in(&world, Operation::Fetch).unwrap();
    let own = Command::new(&chosen).arg("--exec-path").output().unwrap();
    assert_eq!(std::fs::read(&found).unwrap(), own.stdout);
    assert!(!ran.exists());
}

/// The usual places of `git` are closed to agents under the standard profile, so none of them is refused.
#[test]
fn the_usual_gits_are_used() {
    let dir = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(dir.path()).unwrap();
    git(&root, &["init", "-q", "app"]);
    let mut config = crate::config::DaemonConfig::for_tests();
    config.paths.global = root.join("config");
    config.socket = root.join("state/piton.sock");
    std::fs::create_dir_all(root.join("state")).unwrap();
    let env: Env = std::env::vars().collect();
    let workspace = crate::project::resolve(&root.join("app")).unwrap();
    let trust = crate::config::KeptGrants::none();
    let policy = crate::launch::git::policy_before_tools(&config, &env, &workspace, &trust).unwrap();
    let writable = |file: &Path| policy.decide(file, crate::launch::sandbox::Access::Write).allowed;
    assert!(writable(&root.join("app/git")), "the project is an agent's to write");
    let mut tried = 0;
    for folder in [
        "/usr/bin",
        "/opt/homebrew/bin",
        "/usr/local/bin",
        "/Applications/Xcode.app/Contents/Developer/usr/bin",
        "/Library/Developer/CommandLineTools/usr/bin",
    ] {
        let env: Env = [("PATH".to_string(), folder.to_string())].into();
        if programs::first("git", &env).is_none() {
            continue;
        }
        let program = programs::git(&env, &writable).unwrap_or_else(|e| panic!("{folder}: {e:?}"));
        let out = Command::new(&program).arg("--exec-path").output().unwrap();
        let own = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
        for name in ["git", "git-remote-https"] {
            let refused = check_closed(&programs::relied_on("Git", &own.join(name)), &writable);
            refused.unwrap_or_else(|e| panic!("{folder}: {e}"));
        }
        // The real keychain helper of each, looked at as a login's is. It isn't run: that would reach the user's keychain.
        let at = own.join("git-credential-osxkeychain");
        if at.exists() {
            let helper = setups::Helper::parse("osxkeychain", &own, &env, &root);
            assert_eq!(
                helper,
                Some(setups::Helper::Osxkeychain { program: at.clone() }),
                "{folder}"
            );
            let refused = check_closed(&programs::relied_on("`credential.helper`", &at), &writable);
            refused.unwrap_or_else(|e| panic!("{folder}: {e}"));
            programs::judged("git-credential-osxkeychain", at.clone(), &writable).unwrap_or_else(|e| panic!("{e}"));
            println!("accepted, and not run: {}", at.display());
        }
        tried += 1;
    }
    assert!(tried > 0, "no git was found");
}

/// What the project's tools open counts from then on: a program they could have replaced isn't run.
#[test]
fn a_program_the_tools_opened_is_refused() {
    let mut world = World::new();
    let (bin, git_at) = (world.path("home/bin"), world.path("home/real/git"));
    for folder in [&bin, &git_at.parent().unwrap().to_path_buf()] {
        std::fs::create_dir(folder).unwrap();
    }
    let real = crate::launch::resolve_program("git", &world.env);
    program(&git_at, &format!("exec {real} \"$@\""));
    std::os::unix::fs::symlink(&git_at, bin.join("git")).unwrap();
    let path = format!("{}:{}", bin.display(), world.env["PATH"]);
    world.env.insert("PATH".into(), path);
    // Apple's Git has settings beside itself, and not beside this stand-in for it.
    world.env.insert("GIT_CONFIG_NOSYSTEM".into(), "1".into());
    let depot = world.open();
    assert_eq!(depot.git, bin.join("git"));
    depot.check_closed(&Login::default(), &|_| false).unwrap();
    for opened in [git_at.clone(), git_at.parent().unwrap().to_path_buf(), bin.clone()] {
        let after = depot.check_closed(&Login::default(), &|file| file == opened);
        assert!(
            matches!(after, Err(DepotRefusal::WritableProgram { .. })),
            "{opened:?}: {after:?}"
        );
    }
}

#[test]
fn settings_an_agent_may_write_are_refused() {
    let world = World::new();
    let shared = world.path("source/shared.cfg");
    std::fs::write(&shared, "[core]\n\tsshCommand = ssh\n").unwrap();
    std::fs::write(
        world.path("home/.gitconfig"),
        format!("[include]\n\tpath = {}\n", shared.display()),
    )
    .unwrap();
    let refused = world.open_with(&[world.path("source")]).unwrap_err();
    assert_eq!(refused, DepotRefusal::WritableSettings { file: shared });
    world.open();
}

/// `source` with a submodule `lib` that has one of its own, `deep`, both initialized; then each gets a new commit, on the
/// remote only.
fn with_submodules(world: &World) {
    let file = ["-c", "protocol.file.allow=always"];
    let add = |outer: &str, inner: &str| {
        git(&world.root, &["init", "-q", "-b", "main", inner]);
        std::fs::write(world.path(inner).join("f"), "1").unwrap();
        git(&world.path(inner), &["add", "."]);
        git(&world.path(inner), &["commit", "-q", "-m", "1"]);
        let url = world.path(inner).to_string_lossy().into_owned();
        git(
            &world.path(outer),
            &[&file[..], &["submodule", "--quiet", "add", &url, inner]].concat(),
        );
        git(&world.path(outer), &["commit", "-q", "-m", inner]);
    };
    add("remote", "lib");
    add("lib", "deep");
    let pull = |outer: &str, inner: &str| {
        git(&world.path(outer).join(inner), &["pull", "-q", "origin", "main"]);
        git(&world.path(outer), &["commit", "-q", "-am", "newer"]);
    };
    pull("remote", "lib");
    git(&world.path("source"), &["pull", "-q", "origin", "main"]);
    git(
        &world.path("source"),
        &[&file[..], &["submodule", "--quiet", "update", "--init", "--recursive"]].concat(),
    );
}

/// A commit in `inner`, taken into `outer`; its hash.
fn advance(world: &World, outer: &str, inner: &str) -> String {
    // Another text each time.
    let file = world.path(inner).join("f");
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, format!("{text}+")).unwrap();
    git(&world.path(inner), &["commit", "-q", "-am", "more"]);
    git(&world.path(outer).join(inner), &["pull", "-q", "origin", "main"]);
    git(&world.path(outer), &["commit", "-q", "-am", "newer"]);
    git(&world.path(inner), &["rev-parse", "HEAD"])
}

fn bring(world: &World) -> Result<(), String> {
    use crate::project::remote::{branch_tip, prepare_checkout};
    let (source, depot, runner) = (world.path("source"), world.open(), Recorder::default());
    branch_tip(&runner, &depot, &source, "main", &|_| {})
        .and_then(|tip| prepare_checkout(&runner, &depot, &source, &tip, &|_| {}))
        .map_err(|e| e.to_string())
}

fn module_has(world: &World, module: &str, commit: &str) -> bool {
    let dir = world.path("source/.git/modules").join(module);
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["cat-file", "-e", commit])
        .output()
        .unwrap();
    out.status.success()
}

#[test]
fn submodules_are_taken_along_as_git_would() {
    let world = World::new();
    with_submodules(&world);
    let source = world.path("source");
    let first = advance(&world, "remote", "lib");
    // Its own settings may be an agent's: the address there isn't used.
    git(
        &source.join(".git/modules/lib"),
        &["config", "remote.origin.url", "/elsewhere"],
    );
    bring(&world).unwrap();
    assert!(module_has(&world, "lib", &first), "on demand");

    let second = advance(&world, "remote", "lib");
    git(&source, &["config", "fetch.recurseSubmodules", "false"]);
    bring(&world).unwrap();
    assert!(!module_has(&world, "lib", &second), "never");

    // Always: also what no commit of the project names.
    std::fs::write(world.path("lib/f"), "unused").unwrap();
    git(&world.path("lib"), &["commit", "-q", "-am", "unused"]);
    let unused = git(&world.path("lib"), &["rev-parse", "HEAD"]);
    git(&source, &["config", "fetch.recurseSubmodules", "on-demand"]);
    bring(&world).unwrap();
    assert!(module_has(&world, "lib", &second), "needed by the branch as it is");
    git(&source, &["config", "fetch.recurseSubmodules", "true"]);
    bring(&world).unwrap();
    assert!(module_has(&world, "lib", &unused), "always");
}

/// Which commits a submodule gets, for each setting, is what Git's own fetch in the clone brings.
#[test]
fn submodules_get_what_gits_own_fetch_brings() {
    let (fetch, recurse) = ("fetch.recurseSubmodules", "submodule.recurse");
    let (one, committed) = ("submodule.lib.fetchRecurseSubmodules", ".gitmodules");
    for (settings, brings) in [
        (&[][..], true),
        (&[(fetch, "true")], true),
        (&[(fetch, "false")], false),
        (&[(fetch, "on-demand")], true),
        (&[(recurse, "true")], true),
        (&[(recurse, "false")], false),
        (&[(recurse, "true"), (fetch, "false")], false),
        (&[(committed, "false")], false),
        (&[(committed, "true"), (fetch, "false")], false),
        (&[(one, "true"), (fetch, "false")], false),
        (&[(one, "true"), (recurse, "false")], false),
        (&[(one, "false"), (fetch, "true")], true),
        (&[(one, "false"), (fetch, "on-demand")], true),
        (&[(one, "false"), (recurse, "true")], true),
        (&[(one, "false")], false),
        (&[(committed, "true"), (one, "false")], false),
        (&[(committed, "false"), (fetch, "true")], true),
        (&[(one, "on-demand"), (fetch, "true")], true),
        (&[(one, "true"), (fetch, "on-demand")], true),
        (&[(committed, "false"), (one, "true")], true),
    ] {
        let mode = format!("{settings:?}");
        let world = World::new();
        with_submodules(&world);
        let source = world.path("source");
        for (key, value) in settings {
            if *key == committed {
                let file = ["config", "-f", ".gitmodules", one, value];
                git(&world.path("remote"), &file);
                git(&source, &file);
                continue;
            }
            git(&source, &["config", key, value]);
        }
        let twin = world.path("twin");
        let copied = Command::new("cp").arg("-R").args([&source, &twin]).status().unwrap();
        assert!(copied.success());
        // Used by an older commit, by the newest, and by none.
        let mut commits = vec![advance(&world, "remote", "lib"), advance(&world, "remote", "lib")];
        std::fs::write(world.path("lib/f"), "unused").unwrap();
        git(&world.path("lib"), &["commit", "-q", "-am", "unused"]);
        commits.push(git(&world.path("lib"), &["rev-parse", "HEAD"]));
        // Tags come with the commits they're on; one that's there stays as it is.
        let lib = world.path("lib");
        git(&lib, &["tag", "-a", "-m", "used", "used", &commits[1]]);
        git(&lib, &["tag", "newest"]);
        git(&lib, &["tag", "moved"]);
        for checkout in [&source, &twin] {
            git(&checkout.join("lib"), &["tag", "moved", "HEAD"]);
        }
        bring(&world).unwrap();
        git(&twin, &["-c", "protocol.file.allow=always", "fetch", "-q", "origin"]);
        let has = |checkout: &Path| -> Vec<bool> {
            let module = checkout.join(".git/modules/lib");
            let there = |commit: &String| {
                let mut look = Command::new("git");
                look.arg("-C").arg(&module).args(["cat-file", "-e", commit]);
                look.output().unwrap().status.success()
            };
            commits.iter().map(there).collect()
        };
        assert_eq!(has(&source), has(&twin), "{mode}");
        assert_eq!(has(&source)[1], brings, "{mode}");
        let tags = |checkout: &Path| {
            let listed = ["for-each-ref", "--format=%(refname) %(objectname)", "refs/tags/"];
            git(&checkout.join("lib"), &listed)
        };
        assert_eq!(tags(&source), tags(&twin), "{mode}");
        assert_eq!(tags(&source).lines().count(), if brings { 3 } else { 1 }, "{mode}");
    }
}

/// A submodule's own word on tags holds too, as for Git's own fetch.
#[test]
fn a_submodules_tags_come_as_it_wants() {
    for (option, brought) in [("", "on"), ("--no-tags", ""), ("--tags", "apart\non")] {
        let world = World::new();
        with_submodules(&world);
        let (lib, source, twin) = (world.path("lib"), world.path("source"), world.path("twin"));
        if !option.is_empty() {
            let config = source.join(".git/modules/lib/config");
            let text = std::fs::read_to_string(&config).unwrap();
            std::fs::write(&config, format!("{text}[remote \"origin\"]\n\ttagOpt = {option}\n")).unwrap();
        }
        let copied = Command::new("cp").arg("-R").args([&source, &twin]).status().unwrap();
        assert!(copied.success());
        advance(&world, "remote", "lib");
        git(&lib, &["tag", "on"]);
        // On no branch.
        git(&lib, &["switch", "-q", "--detach"]);
        std::fs::write(lib.join("f"), "apart").unwrap();
        git(&lib, &["commit", "-q", "-am", "apart"]);
        git(&lib, &["tag", "apart"]);
        git(&lib, &["switch", "-q", "main"]);
        bring(&world).unwrap();
        git(&twin, &["-c", "protocol.file.allow=always", "fetch", "-q", "origin"]);
        for checkout in [&source, &twin] {
            assert_eq!(
                git(&checkout.join("lib"), &["tag"]),
                brought,
                "{option:?} {}",
                checkout.display()
            );
        }
    }
}

/// Fails each command to the remote whose arguments have `at`, with `failure`.
struct Failing {
    at: &'static str,
    failure: CommandFailure,
    git: Recorder,
}

impl GitRunner for Failing {
    fn sandboxed(&self, checkout: &Path, args: &[&str]) -> Result<String, String> {
        self.git.sandboxed(checkout, args)
    }

    fn fed(&self, checkout: &Path, args: &[&str], fed: Fed) -> Result<String, String> {
        self.git.fed(checkout, args, fed)
    }

    fn clone_end(&self, service: &str) -> Result<CloneEnd, String> {
        self.git.clone_end(service)
    }

    fn remote(&self, command: Command, silence: Duration) -> Result<String, CommandFailure> {
        match command.get_args().any(|arg| arg.to_string_lossy().contains(self.at)) {
            true => Err(self.failure.clone()),
            false => self.git.remote(command, silence),
        }
    }

    fn stands(&self) -> Result<(), String> {
        Ok(())
    }
}

/// The server that failed is named, not the project's: in the retries, the error, and the advice.
#[test]
fn a_failure_names_the_server_it_was_with() {
    use crate::project::{remote::branch_tip, update::UpdateError};
    let refused = || CommandFailure::Failed {
        stderr: "fatal: Authentication failed".into(),
    };
    let silent = || CommandFailure::Silent {
        after: Duration::from_secs(30),
    };
    let world = World::new();
    with_submodules(&world);
    advance(&world, "remote", "lib");
    git(
        &world.path("source"),
        &["config", "submodule.lib.url", "https://library.invalid/lib.git"],
    );
    world.confirm();
    let bring = |failure| {
        let runner = Failing {
            at: "/modules/",
            failure,
            git: Recorder::default(),
        };
        let told = std::cell::RefCell::new(Vec::new());
        let tip = branch_tip(&runner, &world.open(), &world.path("source"), "main", &|retry| {
            told.borrow_mut().push(retry.host)
        });
        (tip.unwrap_err(), told.into_inner())
    };
    let (failed, told) = bring(silent());
    assert!(
        matches!(&failed, UpdateError::Connection { host, .. } if host == "library.invalid"),
        "{failed}"
    );
    assert_eq!(told, ["library.invalid", "library.invalid"]);
    let (failed, _) = bring(refused());
    assert!(
        matches!(&failed, UpdateError::Authentication { advice, .. } if advice.contains("library.invalid")),
        "{failed}"
    );

    let world = World::new();
    let commit = with_work(&world);
    let source = world.path("source");
    git(
        &source,
        &["config", "remote.origin.url", "https://fetched.invalid/app.git"],
    );
    git(
        &source,
        &["config", "remote.origin.pushurl", "https://pushed.invalid/app.git"],
    );
    world.confirm();
    let send = |failure| {
        let runner = Failing {
            at: "ls-remote",
            failure,
            git: Recorder::default(),
        };
        push(&runner, &world.open(), &source, "work", &commit).unwrap_err()
    };
    let failed = send(silent());
    assert!(
        matches!(&failed, PushRefusal::Connection { host, .. } if host == "pushed.invalid"),
        "{failed}"
    );
    let failed = send(refused());
    assert!(
        matches!(&failed, PushRefusal::Authentication { advice, .. } if advice.contains("pushed.invalid")),
        "{failed}"
    );

    for (key, at) in [("lfs.url", "files.invalid"), ("lfs.pushurl", "uploads.invalid")] {
        git(&source, &["config", key, &format!("https://{at}/x")]);
    }
    world.confirm();
    let depot = world.open();
    let server = |operation| depot.large_files_server(operation, &depot.origin);
    assert_eq!(server(Operation::Fetch), "files.invalid");
    assert_eq!(server(Operation::Push), "uploads.invalid");
}

/// What the message says to do about a program agents may write is enough, with the real rules.
#[test]
fn a_program_whose_folder_is_closed_is_used() {
    let world = World::new();
    let root = &world.root;
    let tools = root.join("source/tools");
    std::fs::create_dir(&tools).unwrap();
    std::fs::copy("/usr/bin/true", tools.join("gh")).unwrap();
    let mut config = crate::config::DaemonConfig::for_tests();
    config.paths.global = root.join("config");
    config.socket = root.join("state/piton.sock");
    for folder in ["config", "state"] {
        std::fs::create_dir_all(root.join(folder)).unwrap();
    }
    let closed = |path: &Path| {
        let text = format!("[sandbox.filesystem]\n\"{}\" = \"read\"\n", path.display());
        std::fs::write(root.join("config/config.toml"), text).unwrap();
        let workspace = crate::project::resolve(&root.join("source")).unwrap();
        let trust = crate::config::KeptGrants::none();
        let policy = crate::launch::git::policy_before_tools(&config, &world.env, &workspace, &trust).unwrap();
        let writable = |file: &Path| policy.decide(file, crate::launch::sandbox::Access::Write).allowed;
        programs::judged("gh", tools.join("gh"), &writable)
    };
    assert!(
        matches!(closed(&tools.join("gh")), Err(DepotRefusal::WritableProgram { .. })),
        "the file alone"
    );
    assert_eq!(closed(&tools), Ok(tools.join("gh")));
}

/// The same with settings in both the user's file and the source's, in Git's order, and with values Git fails on.
#[test]
fn submodule_settings_count_in_gits_order() {
    let one = |value: &str| format!("[submodule \"lib\"]\n\tfetchRecurseSubmodules{value}\n");
    let fetch = |value: &str| format!("[fetch]\n\trecurseSubmodules{value}\n");
    let recurse = |value: &str| format!("[submodule]\n\trecurse{value}\n");
    let none = String::new;
    // The user's, the source's, and whether it's fetched; none when Git fails.
    for (user, source_says, brings) in [
        (one(" = false"), none(), Some(false)),
        (one(" = false"), one(" = on-demand"), Some(true)),
        (one(" = on-demand"), one(" = false"), Some(false)),
        (one(" = false"), fetch(" = true"), Some(true)),
        (fetch(" = false"), one(" = true"), Some(false)),
        (fetch(" = false"), recurse(" = true"), Some(true)),
        (fetch(" = true"), recurse(" = false"), Some(false)),
        (recurse(" = false"), fetch(" = true"), Some(true)),
        (recurse(" = true"), fetch(" = false"), Some(false)),
        (none(), fetch(" = false") + &recurse(" = true"), Some(true)),
        (none(), recurse(" = true") + &fetch(" = false"), Some(false)),
        (none(), fetch(""), Some(true)),
        (none(), recurse(""), Some(true)),
        (none(), one(""), None),
        (none(), one(" = sunflower"), None),
        (none(), fetch(" = sunflower"), None),
        (recurse(" = sunflower"), none(), None),
        (none(), recurse(" = on-demand"), None),
    ] {
        let case = format!("user's: {user:?}, source's: {source_says:?}");
        let mut world = World::new();
        with_submodules(&world);
        world.env.insert("GIT_CONFIG_NOSYSTEM".into(), "1".into());
        let (source, twin, global) = (world.path("source"), world.path("twin"), world.path("home/.gitconfig"));
        std::fs::write(&global, format!("[protocol \"file\"]\n\tallow = always\n{user}")).unwrap();
        let config = source.join(".git/config");
        let text = std::fs::read_to_string(&config).unwrap();
        std::fs::write(&config, format!("{text}{source_says}")).unwrap();
        let copied = Command::new("cp").arg("-R").args([&source, &twin]).status().unwrap();
        assert!(copied.success());
        let commit = advance(&world, "remote", "lib");
        let fetched = Command::new("git")
            .arg("-C")
            .arg(&twin)
            .args(["fetch", "-q", "origin"])
            .env("GIT_CONFIG_GLOBAL", &global)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert_eq!(fetched.status.success(), brings.is_some(), "{case}: {fetched:?}");
        let Some(brings) = brings else {
            let refused = world.open_with(&[]).unwrap_err().to_string();
            assert!(refused.contains("a value Git doesn't know"), "{case}: {refused}");
            continue;
        };
        let mut look = Command::new("git");
        look.arg("-C")
            .arg(twin.join(".git/modules/lib"))
            .args(["cat-file", "-e", &commit]);
        assert_eq!(
            look.output().unwrap().status.success(),
            brings,
            "{case}: Git's own fetch"
        );
        bring(&world).unwrap_or_else(|e| panic!("{case}: {e}"));
        assert_eq!(module_has(&world, "lib", &commit), brings, "{case}");
        // Left out by it, the submodule needs no login Piton knows.
        if !brings {
            std::fs::write(&global, format!("[core]\n\tsshCommand = made-up\n{user}")).unwrap();
            git(&source, &["config", "submodule.lib.url", "work:lib.git"]);
            advance(&world, "remote", "lib");
            bring_signed_in(&world).unwrap_or_else(|e| panic!("{case}: {e}"));
        }
    }
}

#[test]
fn a_submodule_without_a_trusted_address_is_refused_when_its_needed() {
    let world = World::new();
    with_submodules(&world);
    let source = world.path("source");
    let deep = advance(&world, "lib", "deep");
    git(&world.path("remote/lib"), &["pull", "-q", "origin", "main"]);
    git(&world.path("remote"), &["commit", "-q", "-am", "newer"]);
    bring(&world).unwrap();
    assert!(
        !module_has(&world, "lib/modules/deep", &deep),
        "left, since the checkout doesn't need it"
    );

    advance(&world, "lib", "deep");
    git(&world.path("remote/lib"), &["pull", "-q", "origin", "main"]);
    git(&world.path("remote"), &["commit", "-q", "-am", "newer"]);
    git(&source, &["config", "submodule.recurse", "true"]);
    let refused = bring(&world).unwrap_err();
    assert!(
        refused.contains("lib/deep") && refused.contains(submodules::ADDRESSES_SHOWN),
        "{refused}"
    );

    git(&source, &["config", "--unset", "submodule.lib.url"]);
    advance(&world, "remote", "lib");
    let refused = bring(&world).unwrap_err();
    assert!(refused.contains("submodule lib needs"), "{refused}");
}

/// A project at `url`, with the user's Git settings `text` alone, whatever this Mac has.
fn signing_in(url: &str, text: &str) -> World {
    let mut world = World::new();
    world.env.insert("GIT_CONFIG_NOSYSTEM".into(), "1".into());
    std::fs::write(world.path("home/.gitconfig"), text).unwrap();
    git(&world.path("source"), &["config", "remote.origin.url", url]);
    world
}

/// Signs in at the addresses that are there by now.
fn sign_in(world: &World, operation: Operation) -> Result<(Depot, Login), DepotRefusal> {
    world.confirm();
    let mut depot = world.open();
    let login = depot.login(&world.path("home"), &|_| false, operation)?;
    Ok((depot, login))
}

fn refused_setup(world: &World, operation: Operation) -> SetupRefusal {
    match sign_in(world, operation) {
        Err(DepotRefusal::Setup(refusal)) => refusal,
        other => panic!("{other:?}"),
    }
}

/// A certificate's file can have its key in it, so both count as a login's, for each server they're set for.
#[test]
fn a_certificates_files_count_as_a_login() {
    for (text, expected) in [
        ("[http]\n\tsslCert = ~/me.pem\n", &["home/me.pem"][..]),
        ("[http]\n\tsslKey = ~/key.pem\n", &["home/key.pem"]),
        (
            "[http \"https://example.invalid/\"]\n\tsslCert = \"~/my certificate\"\n\tsslKey = ~/key.pem\n\tsslCAInfo = ~/authority\n\
             [http \"https://other.invalid/\"]\n\tsslCert = ~/other.pem\n",
            &["home/my certificate", "home/key.pem", "home/other.pem"],
        ),
        // One Git only finds in the keychain, by its name.
        ("[http]\n\tsslCert = My Certificate\n", &[]),
        ("[http]\n\tsslCAInfo = ~/authority\n", &[]),
    ] {
        let world = signing_in("https://example.invalid/app.git", text);
        let (depot, login) = sign_in(&world, Operation::Fetch).unwrap();
        let expected: Vec<PathBuf> = expected.iter().map(|name| world.path(name)).collect();
        assert_eq!(login.files, expected, "{text}");
        let given = std::fs::read_to_string(&depot.settings).unwrap();
        assert!(
            !text.contains("sslCert") || given.contains("sslcert"),
            "the depot's Git has it: {given}"
        );
    }
}

/// What the user's helper answers is kept from everything that runs in a clone, and refused where others can read it.
#[test]
fn the_helpers_answer_stays_out_of_reach() {
    let world = signing_in("https://example.invalid/app.git", "");
    let store = world.path("home/my logins");
    std::fs::write(&store, "https://u:made-up-answer@example.invalid\n").unwrap();
    std::fs::write(
        world.path("home/.gitconfig"),
        format!("[credential]\n\thelper = store --file '{}'\n", store.display()),
    )
    .unwrap();
    let (depot, login) = sign_in(&world, Operation::Fetch).unwrap();
    assert!(!format!("{login:?}").contains("made-up"));
    assert_eq!((login.answers().count(), login.files.contains(&store)), (1, true));
    // The depot's Git gets the helper in Piton's own words, and signs in with it.
    let text = std::fs::read_to_string(&depot.settings).unwrap();
    assert!(
        text.contains("git-credential-store'") && !text.contains("made-up"),
        "{text}"
    );
    let checkout: Env = [("SSH_AUTH_SOCK", "/a"), ("ODD", "sunflower"), ("LANG", "C")]
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .into();
    assert_eq!(
        for_the_project(&checkout, &login).into_keys().collect::<Vec<_>>(),
        ["GIT_LFS_SKIP_PUSH", "LANG"],
        "only what's known to be for no login"
    );

    // The same helper where a clone's Git runs: refused when it answers there, the same or another.
    let anywhere = |program: &Path, args: &[String], env: &Env| {
        let mut command = Command::new(program);
        command.args(args).env_clear().envs(env);
        Ok(command)
    };
    let refused = login.check_closed(&anywhere).unwrap_err();
    assert!(matches!(&refused, Reachable::Answered { .. }) && !refused.to_string().contains("made-up"));
    std::fs::write(&store, "https://u:made-up-other@example.invalid\n").unwrap();
    assert!(matches!(login.check_closed(&anywhere), Err(Reachable::Answered { .. })));
    // A check that fails says nothing about it.
    let broken = |_: &Path, _: &[String], _: &Env| Ok(Command::new("false"));
    let refused = login.check_closed(&broken).unwrap_err();
    assert!(matches!(&refused, Reachable::Unknown { .. }), "{refused:?}");
    std::fs::remove_file(&store).unwrap();
    assert_eq!(login.check_closed(&anywhere), Ok(()));
}

/// A helper Piton doesn't know is refused with its line, and never runs; one for another server doesn't matter.
#[test]
fn an_unknown_helper_never_runs() {
    let mut world = signing_in("https://example.invalid/app.git", "");
    let (helper, ran) = (world.path("home/helper"), world.path("ran"));
    script(&helper, &format!("touch {}; echo password=$MY_LOGIN", ran.display()));
    world.env.insert("MY_LOGIN".into(), "made-up-answer".into());
    let file = world.path("home/.gitconfig");
    for (value, line) in [
        (helper.display().to_string(), 4),
        (format!("!{}", helper.display()), 4),
        (
            format!("\"!f() {{ {}; echo password=made-up; }}; f\"", helper.display()),
            4,
        ),
    ] {
        std::fs::write(
            &file,
            format!("# mine\n[credential]\n\thelper = store\n\thelper = {value}\n"),
        )
        .unwrap();
        let refusal = refused_setup(&world, Operation::Fetch);
        assert_eq!(refusal.kind, Kind::Helper, "{value}");
        assert_eq!(
            refusal.place,
            setups::Place::Line {
                file: file.clone(),
                line
            },
            "{value}"
        );
        let said = refusal.to_string();
        assert!(said.contains("example.invalid") && !said.contains("made-up"), "{said}");
        // For another server, or dropped again by an empty one.
        for fine in [
            format!("[credential \"https://other.invalid\"]\n\thelper = {value}\n"),
            format!("[credential]\n\thelper = {value}\n\thelper =\n\thelper = store\n"),
        ] {
            std::fs::write(&file, &fine).unwrap();
            let (depot, _) = sign_in(&world, Operation::Fetch).unwrap_or_else(|e| panic!("{fine}: {e}"));
            assert!(
                !std::fs::read_to_string(&depot.settings)
                    .unwrap()
                    .contains("home/helper")
            );
        }
    }
    assert!(!ran.exists());
}

/// Two accounts on one server, by path, and a server with its own helper: each is asked as Git would ask it.
#[test]
fn each_address_has_its_own_login() {
    let world = signing_in("https://example.invalid/team/app.git", "");
    let store = |name: &str, line: &str| {
        let file = world.path(&format!("home/{name}"));
        std::fs::write(&file, format!("{line}\n")).unwrap();
        file.display().to_string()
    };
    let all = store("all", "https://me:everywhere@example.invalid");
    let team = store("team", "https://team:the-team@example.invalid/team/app.git");
    std::fs::write(
        world.path("home/.gitconfig"),
        format!(
            "[credential]\n\thelper = store --file={all}\n[credential \"https://example.invalid/team\"]\n\thelper =\n\t\
             helper = store --file={team}\n\tusername = team\n\tuseHttpPath = true\n"
        ),
    )
    .unwrap();
    let (depot, login) = sign_in(&world, Operation::Fetch).unwrap();
    assert_eq!(login.answers().collect::<Vec<_>>(), ["the-team"]);
    // And the depot's own Git comes to the same.
    let mut fill = depot.command(&["-c", "core.askPass=", "credential", "fill"], &depot.env);
    let asked = world.path("asked");
    std::fs::write(&asked, "url=https://example.invalid/team/app.git\n\n").unwrap();
    Fed::input(std::fs::File::open(&asked).unwrap()).to(&mut fill);
    let said = given(fill).unwrap();
    assert!(
        said.contains("username=team") && said.contains("password=the-team"),
        "another account"
    );

    git(
        &world.path("source"),
        &["config", "remote.origin.url", "https://example.invalid/mine/app.git"],
    );
    let (_, login) = sign_in(&world, Operation::Fetch).unwrap();
    assert_eq!(login.answers().collect::<Vec<_>>(), ["everywhere"]);
}

/// A login in another setting is refused where it applies, and its value never shown.
#[test]
fn a_login_in_a_setting_is_refused_where_it_applies() {
    for (text, applies) in [
        ("[http]\n\textraHeader = X: made-up\n", true),
        (
            "[http \"https://example.invalid/\"]\n\textraHeader = X: made-up\n",
            true,
        ),
        ("[http \"https://other.invalid/\"]\n\textraHeader = X: made-up\n", false),
        ("[http]\n\tproxy = http://me:made-up@proxy.invalid\n", true),
        ("[http]\n\tproxy = http://proxy.invalid\n", false),
        ("[http]\n\tcookieFile = /made-up\n", true),
    ] {
        let world = signing_in("https://example.invalid/app.git", text);
        if !applies {
            sign_in(&world, Operation::Fetch).unwrap_or_else(|e| panic!("{text}: {e}"));
            continue;
        }
        let refusal = refused_setup(&world, Operation::Fetch);
        assert_eq!(refusal.kind, Kind::LoginInASetting, "{text}");
        assert!(!refusal.to_string().contains("made-up"), "{refusal}");
        // What's written for the depot doesn't have it either.
        let depot = world.open();
        assert!(
            !std::fs::read_to_string(&depot.settings).unwrap().contains("made-up"),
            "{text}"
        );
    }
}

/// What `ssh` says it uses for this remote, with the user's own command and settings, is what's closed, and the depot's Git
/// gets that command alone.
#[test]
fn the_places_ssh_uses_are_found_or_refused() {
    let world = signing_in("ssh://me@work:2222/app.git", "");
    let (home, config) = (world.path("home"), world.path("home/my ssh"));
    let write = |more: &str| {
        let text = format!(
            "Host work\n  HostName example.invalid\n  IdentityAgent \"{0}/an agent\"\n  IdentityFile {0}/key-%h\n  \
             ControlPath {0}/shared\n{more}",
            home.display()
        );
        std::fs::write(&config, text).unwrap();
    };
    write("");
    let set = |command: &str| {
        std::fs::write(home.join(".gitconfig"), format!("[core]\n\tsshCommand = {command}\n")).unwrap();
    };
    set(&format!("/usr/bin/ssh -F '{}'", config.display()));
    let (depot, login) = sign_in(&world, Operation::Fetch).unwrap();
    for socket in ["an agent", "shared"] {
        assert!(login.sockets.contains(&home.join(socket)), "{socket}: {login:?}");
    }
    assert!(login.files.contains(&home.join("key-example.invalid")), "{login:?}");
    let text = std::fs::read_to_string(&depot.settings).unwrap();
    assert!(text.contains("/usr/bin/ssh") && !text.contains("my ssh"), "{text}");
    let asks = depot.advice(
        "example.invalid",
        "me@example.invalid: Permission denied (keyboard-interactive).",
    );
    assert!(
        asks.contains("one-time code") && asks.contains("its own connection"),
        "{asks}"
    );
    // Its settings are the user's to write, not an agent's.
    let open = depot.check_closed(&login, &|file| file == config);
    assert_eq!(open, Err(DepotRefusal::WritableSettings { file: config.clone() }));

    // One that only a push would use refuses only that.
    write("Match command \"git-receive-pack*\"\n  ProxyCommand made-up\n");
    sign_in(&world, Operation::Fetch).unwrap();
    assert_eq!(refused_setup(&world, Operation::Push).kind, Kind::ProxyCommand);

    set("false");
    let refusal = refused_setup(&world, Operation::Fetch);
    assert_eq!(
        (refusal.kind, refusal.setting.as_str()),
        (Kind::SshCommand, "core.sshCommand")
    );
}

/// A branch with large files isn't sent without them, also where nothing here is set up for Git LFS.
#[test]
fn a_push_with_large_files_needs_git_lfs() {
    let mut world = World::new();
    // Git alone, without what else is installed beside it.
    let bin = world.path("bin");
    std::fs::create_dir(&bin).unwrap();
    let git_at = crate::launch::resolve_program("git", &world.env);
    std::os::unix::fs::symlink(git_at, bin.join("git")).unwrap();
    world
        .env
        .insert("PATH".into(), format!("{}:/usr/bin:/bin", bin.display()));
    world.env.insert("GIT_CONFIG_NOSYSTEM".into(), "1".into());
    with_work(&world);
    let source = world.path("source");
    let pointer = format!(
        "version https://git-lfs.github.com/spec/v1\noid sha256:{}\nsize 12\n",
        "5d".repeat(32)
    );
    std::fs::write(source.join("large.bin"), pointer).unwrap();
    git(&source, &["add", "large.bin"]);
    git(&source, &["commit", "-q", "-m", "large"]);
    let commit = Sha::try_from(git(&source, &["rev-parse", "HEAD"])).unwrap();
    let refused = push_work(&world, &commit).unwrap_err().to_string();
    assert!(refused.contains("`git-lfs`"), "{refused}");
}

/// A branch the clone has already, without its folders: all of them come before a checkout.
#[test]
fn a_partial_clone_gets_every_folder() {
    for filter in ["blob:none", "tree:0", "tree:1"] {
        let world = World::new();
        let (remote, source) = (world.path("remote"), world.path("source"));
        for key in ["uploadpack.allowFilter", "uploadpack.allowAnySHA1InWant"] {
            git(&remote, &["config", key, "true"]);
        }
        std::fs::create_dir_all(remote.join("a/b/c")).unwrap();
        std::fs::write(remote.join("a/b/c/old"), "old").unwrap();
        world.commit("three");
        std::fs::remove_dir_all(&source).unwrap();
        let (url, filter) = (format!("file://{}", remote.display()), format!("--filter={filter}"));
        git(&world.root, &["clone", "-q", &filter, &url, "source"]);
        for name in ["four", "five", "six"] {
            std::fs::write(remote.join("a/b/c").join(name), name).unwrap();
            world.commit(name);
            // By the user's own fetch, which nothing checked out since, and then not at all.
            if name == "four" {
                git(&source, &["fetch", "-q"]);
                continue;
            }
            if name == "six" {
                git(&source, &["fetch", "-q"]);
            }
            bring(&world).unwrap_or_else(|e| panic!("{filter} {name}: {e}"));
            let checkout = Command::new("git")
                .arg("-C")
                .arg(&source)
                .args(["checkout", "-q", "-B", "main", "origin/main"])
                .env("GIT_NO_LAZY_FETCH", "1")
                .output()
                .unwrap();
            assert!(checkout.status.success(), "{filter} {name}: {checkout:?}");
            assert_eq!(std::fs::read_to_string(source.join("a/b/c").join(name)).unwrap(), name);
        }
    }
}

/// A tag the remote took back reaches no later worker, as with Git's own fetch.
#[test]
fn a_withdrawn_tag_is_gone() {
    use crate::project::remote::branch_tip;
    for option in ["", "--tags"] {
        let world = World::new();
        let (remote, source, later) = (world.path("remote"), world.path("source"), world.path("later"));
        git(&source, &["config", "remote.origin.tagOpt", option]);
        let copied = Command::new("cp").arg("-R").args([&source, &later]).status().unwrap();
        assert!(copied.success());
        for tag in ["kept", "withdrawn"] {
            git(&remote, &["tag", tag]);
        }
        bring(&world).unwrap();
        assert_eq!(git(&source, &["tag"]), "kept\nwithdrawn");
        git(&remote, &["tag", "-d", "withdrawn"]);
        branch_tip(&Recorder::default(), &world.open(), &later, "main", &|_| {}).unwrap();
        assert_eq!(git(&later, &["tag"]), "kept", "{option:?}");
    }
}

/// What an update does, its login first.
fn bring_signed_in(world: &World) -> Result<(), String> {
    use crate::project::remote::{branch_tip, prepare_checkout};
    world.confirm();
    let (mut depot, home) = (world.open(), world.path("home"));
    depot
        .login(&home, &|_| false, Operation::Fetch)
        .map_err(|e| format!("before the fetch: {e}"))?;
    let (source, runner) = (world.path("source"), Recorder::default());
    branch_tip(&runner, &depot, &source, "main", &|_| {})
        .and_then(|tip| prepare_checkout(&runner, &depot, &source, &tip, &|_| {}))
        .map_err(|e| e.to_string())
}

/// A submodule whose login Piton doesn't use refuses an update exactly when the commit that's fetched has it fetched.
/// Nothing it names ever runs.
#[test]
fn a_submodules_login_matters_only_when_its_fetched() {
    #[derive(Debug)]
    enum Says {
        Nothing,
        Value(&'static str),
        Unreadable,
    }
    use Says::{Nothing, Unreadable, Value};
    for address in ["work:lib.git", "https://example.invalid/lib.git", "mark::lib"] {
        // What the old commit says, the new one, whether that has a newer submodule, and whether it's refused.
        for (old, new, newer, refused) in [
            (Nothing, Nothing, true, true),
            (Nothing, Nothing, false, false),
            (Nothing, Value("false"), true, false),
            (Value("false"), Value("on-demand"), true, true),
            (Value("false"), Value("on-demand"), false, false),
            (Value("false"), Value("true"), false, true),
            (Value("true"), Value("false"), true, false),
            (Value("false"), Nothing, true, true),
            (Value("false"), Value("sunflower"), false, true),
            (Value("false"), Unreadable, false, true),
        ] {
            let case = format!("{address}: {old:?} then {new:?}, newer: {newer}");
            let mut world = World::new();
            with_submodules(&world);
            world.env.insert("GIT_CONFIG_NOSYSTEM".into(), "1".into());
            let (remote, source, ran) = (world.path("remote"), world.path("source"), world.path("ran"));
            let program = world.path("home/program");
            script(&program, &format!("touch {}", ran.display()));
            let settings = format!(
                "[core]\n\tsshCommand = {0}\n[credential]\n\thelper = {0}\n",
                program.display()
            );
            std::fs::write(world.path("home/.gitconfig"), settings).unwrap();
            let write = |says: &Says| {
                let key = "submodule.lib.fetchRecurseSubmodules";
                match says {
                    Nothing => {
                        let args = ["config", "-f", ".gitmodules", "--unset", key];
                        // It fails when there's nothing to remove.
                        Command::new("git").arg("-C").arg(&remote).args(args).output().unwrap();
                    }
                    Value(value) => drop(git(&remote, &["config", "-f", ".gitmodules", key, value])),
                    Unreadable => std::fs::write(remote.join(".gitmodules"), "[submodule \"lib\n").unwrap(),
                }
                git(&remote, &["add", ".gitmodules"]);
                git(&remote, &["commit", "-q", "--allow-empty", "-m", "says"]);
            };
            write(&old);
            git(&source, &["pull", "-q", "origin", "main"]);
            git(&source, &["config", "submodule.lib.url", address]);
            let commit = newer.then(|| advance(&world, "remote", "lib"));
            write(&new);
            match (refused, bring_signed_in(&world)) {
                (true, Err(said)) => {
                    let names_it = said.contains("the submodule lib") || said.contains(".gitmodules");
                    assert!(names_it && !said.starts_with("before the fetch"), "{case}: {said}");
                }
                (false, Ok(())) => {
                    let tip = git(&remote, &["rev-parse", "HEAD"]);
                    assert_eq!(git(&source, &["rev-parse", "origin/main"]), tip, "{case}");
                }
                (_, ended) => panic!("{case}: {ended:?}"),
            }
            if let Some(commit) = commit {
                assert!(!module_has(&world, "lib", &commit), "{case}: it was fetched");
            }
            let given = std::fs::read_to_string(world.path("state/git/1/settings")).unwrap();
            assert!(!given.contains("home/program"), "{case}: {given}");
            assert!(!ran.exists(), "{case}: it ran");
        }
    }
}

/// A submodule's refusal is kept beside the logins of the others, and what's known of it is closed to the clone.
#[test]
fn a_refused_submodule_leaves_the_others_alone() {
    let world = signing_in("https://example.invalid/app.git", "");
    let (home, source) = (world.path("home"), world.path("source"));
    let (fine, other) = (world.path("home/fine"), world.path("home/other"));
    for (file, server) in [(&fine, "example.invalid"), (&other, "other.invalid")] {
        std::fs::write(file, format!("https://me:made-up@{server}\n")).unwrap();
    }
    let text = format!(
        "[credential \"https://example.invalid\"]\n\thelper = store --file={}\n[credential \"https://other.invalid\"]\n\t\
         helper = store --file={}\n\thelper = unknown\n",
        fine.display(),
        other.display()
    );
    std::fs::write(home.join(".gitconfig"), text).unwrap();
    for (name, url) in [
        ("good", "https://example.invalid/good.git"),
        ("odd", "https://other.invalid/odd.git"),
    ] {
        git(&source, &["config", &format!("submodule.{name}.url"), url]);
    }
    let (depot, login) = sign_in(&world, Operation::Fetch).unwrap();
    assert!(depot.submodules.addresses["good"].is_ok());
    let kept = depot.submodules.addresses["odd"].clone().unwrap_err();
    assert!(
        matches!(&kept, DepotRefusal::Setup(refusal) if refusal.kind == Kind::Helper),
        "{kept:?}"
    );
    assert!(login.files.contains(&fine) && login.files.contains(&other), "{login:?}");
    let given = std::fs::read_to_string(&depot.settings).unwrap();
    assert!(given.contains("home/fine") && !given.contains("home/other"), "{given}");
    // Switched off by a setting, it isn't even looked at, and a push fetches none.
    git(&source, &["config", "submodule.odd.fetchRecurseSubmodules", "false"]);
    let (depot, _) = sign_in(&world, Operation::Fetch).unwrap();
    assert!(!depot.submodules.addresses.contains_key("odd"));
    git(&source, &["config", "--unset", "submodule.odd.fetchRecurseSubmodules"]);
    sign_in(&world, Operation::Push).unwrap();
    // The project's own login is refused at once.
    git(
        &source,
        &["config", "remote.origin.url", "https://other.invalid/app.git"],
    );
    assert_eq!(refused_setup(&world, Operation::Fetch).kind, Kind::Helper);
}

/// What a known helper said for a submodule that's refused afterwards is a login like any other: kept from the clone, and
/// asked for once.
#[test]
fn a_refused_submodules_helper_is_still_looked_at() {
    let mut world = signing_in(
        "https://example.invalid/app.git",
        "[credential \"https://other.invalid\"]\n\thelper = !gh auth git-credential\n\thelper = unknown\n",
    );
    let (tools, count) = (world.path("home/tools"), world.path("count"));
    std::fs::create_dir(&tools).unwrap();
    let path = format!("{}:{}", tools.display(), world.env["PATH"]);
    world.env.insert("PATH".into(), path);
    let gh = |then: &str| program(&tools.join("gh"), &format!("echo asked >> {}\n{then}", count.display()));
    let asked = || std::fs::read_to_string(&count).unwrap_or_default().lines().count();
    let source = world.path("source");
    git(
        &source,
        &["config", "submodule.odd.url", "https://other.invalid/odd.git"],
    );
    let anywhere = |program: &Path, args: &[String], env: &Env| {
        let mut command = Command::new(program);
        command.args(args).env_clear().envs(env);
        Ok(command)
    };

    gh("echo username=me; echo password=made-up-answer");
    let (depot, login) = sign_in(&world, Operation::Fetch).unwrap();
    assert!(depot.submodules.addresses["odd"].is_err());
    assert_eq!(
        (asked(), login.answers().collect::<Vec<_>>()),
        (1, vec!["made-up-answer"])
    );
    let env: Env = [("LANG", "has made-up-answer in it"), ("LC_ALL", "C")]
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .into();
    assert!(!for_the_project(&env, &login).contains_key("LANG"));
    assert!(!with_the_tools(Env::new(), &env, &login).contains_key("LANG"));
    let refused = login.check_closed(&anywhere).unwrap_err();
    let said = refused.to_string();
    assert!(matches!(refused, Reachable::Answered { .. }), "{said}");
    assert!(said.contains("`gh` for the submodule odd at other.invalid"), "{said}");
    assert!(!said.contains("made-up"), "{said}");
    assert_eq!(asked(), 2, "once more, where the clone's Git runs");
    // What it ran counts too, when agents may write it by then.
    let writable = depot.check_closed(&login, &|file| file == tools.join("gh"));
    assert!(
        matches!(writable, Err(DepotRefusal::WritableProgram { .. })),
        "{writable:?}"
    );
    gh("exit 1");
    assert_eq!(login.check_closed(&anywhere), Ok(()));

    // One that fails isn't asked again either, and has to end well in the sandbox.
    std::fs::remove_file(&count).unwrap();
    gh("exit 3");
    let (depot, login) = sign_in(&world, Operation::Fetch).unwrap();
    assert!(depot.submodules.addresses["odd"].is_err());
    assert_eq!((asked(), login.answers().count()), (1, 0));
    assert!(matches!(login.check_closed(&anywhere), Err(Reachable::Unknown { .. })));
}

/// More files than a pipe holds the names of.
#[test]
fn a_large_update_of_a_partial_clone_ends() {
    let world = World::new();
    let (remote, source) = (world.path("remote"), world.path("source"));
    for key in ["uploadpack.allowFilter", "uploadpack.allowAnySHA1InWant"] {
        git(&remote, &["config", key, "true"]);
    }
    std::fs::remove_dir_all(&source).unwrap();
    let url = format!("file://{}", remote.display());
    git(&world.root, &["clone", "-q", "--filter=tree:0", &url, "source"]);
    std::fs::create_dir(remote.join("many")).unwrap();
    for n in 0..5_000 {
        std::fs::write(remote.join("many").join(n.to_string()), n.to_string()).unwrap();
    }
    world.commit("many-files");
    git(&source, &["fetch", "-q"]);
    std::fs::write(remote.join("many/more"), "more").unwrap();
    world.commit("more");
    let (told, heard) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = told.send(bring(&world));
    });
    let brought = heard.recv_timeout(Duration::from_secs(60)).expect("it hangs");
    brought.unwrap();
}

/// The user fetched in their partial clone before Piton did: it has the commits, and only its refs are set. With each Git
/// that's installed, since Apple's never ends a push of what's there.
#[test]
fn a_partial_clone_that_has_the_commits_is_brought_up() {
    use crate::project::remote::{branch_tip, prepare_checkout};
    let gits = [
        "/Applications/Xcode.app/Contents/Developer/usr/bin",
        "/Library/Developer/CommandLineTools/usr/bin",
        "/opt/homebrew/bin",
        "/usr/local/bin",
    ];
    let gits = gits.into_iter().filter(|folder| Path::new(folder).join("git").exists());
    let mut tried = 0;
    for folder in gits {
        for filter in ["--filter=blob:none", "--filter=tree:0"] {
            let mut world = World::new();
            let path = format!("{folder}:{}", world.env["PATH"]);
            world.env.insert("PATH".into(), path);
            let (remote, source) = (world.path("remote"), world.path("source"));
            for key in ["uploadpack.allowFilter", "uploadpack.allowAnySHA1InWant"] {
                git(&remote, &["config", key, "true"]);
            }
            std::fs::remove_dir_all(&source).unwrap();
            let url = format!("file://{}", remote.display());
            git(&world.root, &["clone", "-q", filter, &url, "source"]);
            let old = git(&source, &["rev-parse", "origin/main"]);
            world.commit("three");
            git(&remote, &["tag", "-a", "-m", "v1", "v1"]);
            let tip = world.commit("four");
            git(&source, &["fetch", "-q"]);
            git(&source, &["tag", "-d", "v1"]);
            // The clone's record of the branch is behind what it has.
            git(&source, &["update-ref", "refs/remotes/origin/main", &old]);
            let (told, heard) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let (depot, runner) = (world.open(), Boxed(&world));
                let brought = branch_tip(&runner, &depot, &world.path("source"), "main", &|_| {})
                    .and_then(|tip| prepare_checkout(&runner, &depot, &world.path("source"), &tip, &|_| {}));
                let _ = told.send((brought.map_err(|e| e.to_string()), world));
            });
            let case = format!("{folder} {filter}");
            let (brought, world) = heard
                .recv_timeout(Duration::from_secs(60))
                .unwrap_or_else(|_| panic!("{case} hangs"));
            brought.unwrap_or_else(|e| panic!("{case}: {e}"));
            let source = world.path("source");
            assert_eq!(git(&source, &["rev-parse", "origin/main"]), tip, "{case}");
            assert_eq!(git(&source, &["tag"]), "v1", "{case}");
            tried += 1;
        }
    }
    assert!(tried > 0, "no git was found");
}

/// A lock a Git left behind, or a broken object: the depot is made again, and the address stays remembered.
#[test]
fn a_damaged_depot_is_made_again() {
    let world = World::new();
    world.update().unwrap();
    let (home, source) = (world.path("state/git/1"), world.path("source"));
    let remembered = std::fs::read(home.join(remembered::FILE)).unwrap();
    assert!(!world.open().repaired());

    std::fs::create_dir_all(home.join("origin.git/refs/remotes/origin")).unwrap();
    std::fs::write(home.join("origin.git/refs/remotes/origin/main.lock"), "").unwrap();
    let tip = world.commit("three");
    bring(&world).unwrap();
    assert_eq!(git(&source, &["rev-parse", "origin/main"]), tip);

    std::fs::write(home.join("origin.git/config.lock"), "").unwrap();
    let tip = world.commit("locked");
    bring(&world).unwrap();
    assert_eq!(git(&source, &["rev-parse", "origin/main"]), tip);

    std::fs::remove_dir_all(home.join("origin.git/objects")).unwrap();
    std::fs::create_dir(home.join("origin.git/objects")).unwrap();
    let tip = world.commit("four");
    bring(&world).unwrap();
    assert_eq!(git(&source, &["rev-parse", "origin/main"]), tip);
    assert_eq!(std::fs::read(home.join(remembered::FILE)).unwrap(), remembered);
}

/// A program the user's settings sign in with, where an agent may write it.
#[test]
fn a_helper_an_agent_may_write_is_refused() {
    let mut world = signing_in(
        "https://example.invalid/app.git",
        "[credential]\n\thelper = !gh auth git-credential\n",
    );
    let (tools, ran) = (world.path("source/tools"), world.path("ran"));
    std::fs::create_dir(&tools).unwrap();
    program(&tools.join("gh"), &format!("touch {}; exit 1", ran.display()));
    // The first one in `PATH` counts, and isn't passed over for a later one.
    let path = format!("{}:{}", tools.display(), world.env["PATH"]);
    world.env.insert("PATH".into(), path);
    let agents = |file: &Path| file.starts_with(world.path("source"));
    let mut depot = world.open_with(&[world.path("source")]).unwrap();
    let refused = depot.login(&world.path("home"), &agents, Operation::Fetch).unwrap_err();
    assert_eq!(
        refused,
        DepotRefusal::WritableProgram {
            by: "`credential.helper`".into(),
            file: tools.join("gh")
        }
    );
    assert!(!ran.exists());
    let (_, login) = sign_in(&world, Operation::Fetch).unwrap();
    assert_eq!(login.answers().count(), 0, "it has none");
}

/// A source with a commit of its own on `work`, for pushing; the remote takes pushes.
fn with_work(world: &World) -> Sha {
    let source = world.path("source");
    git(&source, &["switch", "-q", "-c", "work"]);
    commit_in(&source, "mine")
}

fn commit_in(checkout: &Path, name: &str) -> Sha {
    std::fs::write(checkout.join(name), name).unwrap();
    git(checkout, &["add", "."]);
    git(checkout, &["commit", "-q", "-m", name]);
    Sha::try_from(git(checkout, &["rev-parse", "HEAD"])).unwrap()
}

/// [`Recorder`], losing the answer of the first `lost` pushes, which arrived, and never making the first `unmade` calls to
/// the remote.
#[derive(Default)]
struct Losing {
    git: Recorder,
    lost: std::sync::atomic::AtomicUsize,
    unmade: std::sync::atomic::AtomicUsize,
}

impl GitRunner for Losing {
    fn sandboxed(&self, checkout: &Path, args: &[&str]) -> Result<String, String> {
        self.git.sandboxed(checkout, args)
    }

    fn fed(&self, checkout: &Path, args: &[&str], fed: Fed) -> Result<String, String> {
        self.git.fed(checkout, args, fed)
    }

    fn clone_end(&self, service: &str) -> Result<CloneEnd, String> {
        self.git.clone_end(service)
    }

    fn remote(&self, command: Command, silence: Duration) -> Result<String, CommandFailure> {
        use std::sync::atomic::Ordering::Relaxed;
        if self.unmade.load(Relaxed) > 0 {
            self.unmade.fetch_sub(1, Relaxed);
            return Err(CommandFailure::Silent { after: silence });
        }
        let pushes = command.get_args().any(|arg| arg == "push");
        let done = self.git.remote(command, silence);
        match pushes && self.lost.load(Relaxed) > 0 {
            true => {
                self.lost.fetch_sub(1, Relaxed);
                Err(CommandFailure::Silent { after: silence })
            }
            false => done,
        }
    }

    fn stands(&self) -> Result<(), String> {
        Ok(())
    }
}

fn push_work(world: &World, commit: &Sha) -> Result<Pushed, PushRefusal> {
    push(&Losing::default(), &world.open(), &world.path("source"), "work", commit)
}

fn unpushed(world: &World) -> String {
    git(
        &world.path("source"),
        &["log", "--branches", "--not", "--remotes", "--format=%s"],
    )
}

#[test]
fn a_push_sends_one_branch_and_the_clone_knows() {
    let world = World::new();
    let commit = with_work(&world);
    git(&world.path("source"), &["tag", "-a", "-m", "t", "mine-only"]);
    std::fs::write(
        world.path("home/.gitconfig"),
        "[push]\n\tfollowTags = true\n\tdefault = matching\n",
    )
    .unwrap();
    assert_eq!(unpushed(&world), "mine");
    let sent = Pushed {
        already: false,
        not_recorded: None,
    };
    assert_eq!(push_work(&world, &commit), Ok(sent.clone()));
    let remote = world.path("remote");
    assert_eq!(git(&remote, &["rev-parse", "work"]), commit.as_str());
    assert_eq!(git(&remote, &["tag"]), "");
    assert_eq!(unpushed(&world), "");
    assert_eq!(push_work(&world, &commit), Ok(Pushed { already: true, ..sent }));
}

/// Only what was really tried counts as sent: a look at the remote that failed isn't an attempt to send.
#[test]
fn a_failed_look_at_the_remote_sends_nothing() {
    let world = World::new();
    let commit = with_work(&world);
    push_work(&world, &commit).unwrap();
    let again = |lost: usize, unmade: usize| {
        let runner = Losing {
            lost: lost.into(),
            unmade: unmade.into(),
            ..Losing::default()
        };
        push(&runner, &world.open(), &world.path("source"), "work", &commit)
    };
    for unmade in [0, 1, 2] {
        assert!(again(0, unmade).unwrap().already, "{unmade}: the remote had it");
    }
    let refused = again(0, 99);
    assert!(matches!(&refused, Err(PushRefusal::Connection { .. })), "{refused:?}");
    // Looked in vain, sent, and the answer lost.
    git(&world.path("remote"), &["branch", "-D", "work"]);
    assert!(!again(1, 1).unwrap().already, "this push sent it");
    assert_eq!(git(&world.path("remote"), &["rev-parse", "work"]), commit.to_string());
}

#[test]
fn a_push_the_clone_cant_record_still_counts() {
    let world = World::new();
    let commit = with_work(&world);
    script(&world.path("source/.git/hooks/pre-receive"), "exit 1");
    let pushed = push_work(&world, &commit).unwrap();
    assert!(!pushed.already && pushed.not_recorded.is_some(), "{pushed:?}");
    assert_eq!(git(&world.path("remote"), &["rev-parse", "work"]), commit.to_string());
    assert_eq!(unpushed(&world), "mine", "the caller is told why");
}

#[test]
fn a_push_sends_only_what_was_approved_and_forces_nothing() {
    let world = World::new();
    let commit = with_work(&world);
    let later = commit_in(&world.path("source"), "later");
    assert_eq!(
        push_work(&world, &commit),
        Err(PushRefusal::Moved {
            branch: "work".into(),
            approved: commit.to_string(),
            found: later.to_string()
        })
    );
    assert!(git(&world.path("remote"), &["branch", "--list", "work"]).is_empty());

    push_work(&world, &later).unwrap();
    // The remote has the approved commit by now, and the branch went on.
    let after = commit_in(&world.path("source"), "after");
    let refused = push_work(&world, &later);
    assert!(
        matches!(&refused, Err(PushRefusal::Moved { found, .. }) if *found == after.to_string()),
        "{refused:?}"
    );
    // Without the branch, or with a clone Git can't read, nobody knows what was approved: the remote having it isn't enough.
    let source = world.path("source");
    git(&source, &["branch", "-m", "work", "renamed"]);
    let refused = push_work(&world, &later);
    assert!(matches!(&refused, Err(PushRefusal::Failed { .. })), "{refused:?}");
    git(&source, &["branch", "-m", "renamed", "work"]);
    let (head, aside) = (source.join(".git/HEAD"), source.join("HEAD"));
    let depot = world.open();
    std::fs::rename(&head, &aside).unwrap();
    let refused = push(&Losing::default(), &depot, &source, "work", &later);
    assert!(matches!(&refused, Err(PushRefusal::Failed { .. })), "{refused:?}");
    std::fs::rename(&aside, &head).unwrap();
    // Someone else's commit on the branch.
    let remote = world.path("remote");
    git(&remote, &["switch", "-q", "work"]);
    let theirs = world.commit("theirs");
    git(&remote, &["switch", "-q", "main"]);
    let mine = commit_in(&world.path("source"), "more");
    assert_eq!(
        push_work(&world, &mine),
        Err(PushRefusal::Behind { branch: "work".into() })
    );
    assert_eq!(git(&remote, &["rev-parse", "work"]), theirs);
    for name in ["-x", "a..b", "x:y", ""] {
        let refused = push(&Losing::default(), &world.open(), &world.path("source"), name, &mine);
        assert!(matches!(refused, Err(PushRefusal::Name { .. })), "{name}: {refused:?}");
    }
}

/// The project's hook decides, and hears what Git would tell it; it runs once, also when the connection drops.
#[test]
fn the_hook_before_a_push_decides() {
    let world = World::new();
    let commit = with_work(&world);
    let (hook, heard) = (world.path("source/.git/hooks/pre-push"), world.path("heard"));
    script(&hook, "echo 'tests fail' >&2; exit 1");
    let refused = push_work(&world, &commit).unwrap_err();
    assert!(
        matches!(&refused, PushRefusal::Hook { said } if said.contains("tests fail")),
        "{refused:?}"
    );
    assert!(git(&world.path("remote"), &["branch", "--list", "work"]).is_empty());

    script(&hook, &format!("echo \"$1 $2\" >> {0}; cat >> {0}", heard.display()));
    let losing = Losing {
        lost: 1.into(),
        ..Losing::default()
    };
    let pushed = push(&losing, &world.open(), &world.path("source"), "work", &commit).unwrap();
    assert!(!pushed.already, "it arrived with the push whose answer was lost");
    assert_eq!(losing.git.ran("push"), 1);
    let url = world.path("remote");
    let line = format!("refs/heads/work {commit} refs/heads/work {}", "0".repeat(40));
    assert_eq!(
        std::fs::read_to_string(&heard).unwrap(),
        format!("origin {}\n{line}\n", url.display())
    );
}

/// The last answer may be lost too: a push that arrived is no error.
#[test]
fn a_push_whose_last_answer_is_lost_arrived() {
    let world = World::new();
    let commit = with_work(&world);
    // Every look at the remote after a push says it's there, so only pushes that don't arrive are tried again.
    let losing = Losing {
        lost: 9.into(),
        ..Losing::default()
    };
    let pushed = push(&losing, &world.open(), &world.path("source"), "work", &commit);
    assert_eq!(pushed.unwrap().not_recorded, None);
    assert_eq!(unpushed(&world), "");
}

/// Pushes go where Git would push. What the address for fetches has says nothing about it.
#[test]
fn a_push_goes_to_its_own_address() {
    let world = World::new();
    let commit = with_work(&world);
    let (source, fork) = (world.path("source"), world.path("fork"));
    git(&world.root, &["init", "-q", "--bare", "fork"]);
    // The commit is on the remote that's fetched from, and not on the fork.
    git(&source, &["push", "-q", "origin", "work"]);
    git(&source, &["config", "remote.origin.pushurl", &fork.to_string_lossy()]);
    world.confirm();
    assert!(!push_work(&world, &commit).unwrap().already);
    assert_eq!(git(&fork, &["rev-parse", "work"]), commit.as_str());

    git(&source, &["config", "--add", "remote.origin.pushurl", "/elsewhere"]);
    world.confirm();
    assert_eq!(push_work(&world, &commit), Err(PushRefusal::Several));
}

#[test]
fn a_partial_clone_pushes_its_own_work() {
    let world = World::new();
    git(&world.path("remote"), &["config", "uploadpack.allowFilter", "true"]);
    std::fs::remove_dir_all(world.path("source")).unwrap();
    let url = format!("file://{}", world.path("remote").display());
    git(
        &world.root,
        &["clone", "-q", "--no-checkout", "--filter=blob:none", &url, "source"],
    );
    git(&world.path("source"), &["reset", "-q", "--mixed"]);
    git(
        &world.path("source"),
        &["config", "remote.origin.url", &world.path("remote").to_string_lossy()],
    );
    git(&world.path("source"), &["switch", "-q", "-c", "work"]);
    std::fs::write(world.path("source/new"), "new").unwrap();
    git(&world.path("source"), &["add", "new"]);
    git(&world.path("source"), &["commit", "-q", "-m", "new"]);
    let commit = Sha::try_from(git(&world.path("source"), &["rev-parse", "HEAD"])).unwrap();
    push_work(&world, &commit).unwrap();
    assert_eq!(git(&world.path("remote"), &["show", "work:new"]), "new");
}

/// The push as the daemon would run it, in the real sandbox: `tests/e2e/git-login-host.mjs` makes the clone and the server,
/// names them in `PITON_TEST_PUSH`, and reads the outcome.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "host only: run by tests/e2e/git-login-host.mjs"]
async fn a_push_in_the_real_sandbox() {
    #[derive(serde::Deserialize)]
    struct Request {
        source: PathBuf,
        clone: PathBuf,
        branch: String,
        commit: Sha,
        dir: PathBuf,
        home: PathBuf,
        outcome: PathBuf,
    }
    let Ok(request) = std::env::var("PITON_TEST_PUSH") else {
        return;
    };
    let request: Request = serde_json::from_str(&request).unwrap();
    let mut config = crate::config::DaemonConfig::for_tests();
    config.paths.global = request.dir.join("config");
    config.socket = request.dir.join("push-state/piton.sock");
    std::fs::create_dir_all(request.dir.join("push-state")).unwrap();
    let mut env: Env = std::env::vars()
        .filter(|(name, _)| !name.starts_with("PITON_TEST"))
        .collect();
    env.insert("HOME".into(), request.home.to_string_lossy().into_owned());
    let mut tools = crate::integrations::Integrations::resolve(&config, &env);
    let off = crate::integrations::IntegrationState::Off(crate::integrations::OffReason::Disabled);
    (tools.mise, tools.fnox) = (off.clone(), off);
    let trust = crate::config::KeptGrants::none();
    let workspace = |checkout: &Path| crate::project::resolve(checkout).unwrap();
    let policy = crate::launch::git::policy_before_tools(&config, &env, &workspace(&request.source), &trust).unwrap();
    let mut depot = Origin {
        source: &Repository::at(&request.source).unwrap(),
        home: &request.dir.join("push-state/git/1"),
        env: &env,
        writable: &|file| policy.decide(file, crate::launch::sandbox::Access::Write).allowed,
    }
    .open()
    .unwrap();
    let login = depot
        .login(
            &request.home,
            &|file| policy.decide(file, crate::launch::sandbox::Access::Write).allowed,
            Operation::Push,
        )
        .unwrap();
    let clone = workspace(&request.clone);
    let git = crate::launch::git::CheckoutGit::for_workspace(&config, &tools, &env, &clone, None, &login)
        .await
        .unwrap();
    let outcome = request.outcome.clone();
    let pushed = tokio::task::spawn_blocking(move || {
        git.check_login(&login).unwrap();
        push(&git, &depot, &request.clone, &request.branch, &request.commit)
    })
    .await
    .unwrap();
    std::fs::write(outcome, format!("{pushed:?}")).unwrap();
}

/// A program Git would start for an address never runs, also when only the user's settings lead to it. An address those
/// settings turn into one of Git's own is fine.
#[test]
fn no_other_program_reaches_a_remote() {
    let mut world = World::new();
    let (tools, ran) = (world.path("home/bin"), world.path("ran"));
    std::fs::create_dir(&tools).unwrap();
    script(&tools.join("git-remote-mark"), &format!("touch {}", ran.display()));
    world
        .env
        .insert("PATH".into(), format!("{}:{}", tools.display(), world.env["PATH"]));
    let source = world.path("source");
    let rewrite = |to: &str, from: &str| {
        let text = format!("[url \"{to}\"]\n\tinsteadOf = {from}\n");
        std::fs::write(world.path("home/.gitconfig"), text).unwrap();
    };
    for address in ["mark::x", "mark://x/y", "fine:x"] {
        rewrite("mark::", "fine:");
        git(&source, &["config", "remote.origin.url", address]);
        world.confirm();
        let refused = world.open_with(&[]).unwrap_err();
        assert!(
            matches!(refused, DepotRefusal::Address(AddressRefusal::OtherProgram { .. })),
            "{address}: {refused:?}"
        );
    }
    assert!(!ran.exists());
    rewrite(&format!("{}/", world.root.display()), "mine://");
    git(&source, &["config", "remote.origin.url", "mine://remote"]);
    world.confirm();
    world.update().unwrap();
}

/// The user's settings may turn an address into a folder on this Mac: its end then runs in the sandbox too.
#[test]
fn a_rewritten_address_runs_where_it_leads() {
    let world = World::new();
    let user = format!("[url \"{}/remote\"]\n\tinsteadOf = short:app\n", world.root.display());
    std::fs::write(world.path("home/.gitconfig"), user).unwrap();
    git(&world.path("source"), &["config", "remote.origin.url", "short:app"]);
    let depot = world.open();
    assert_eq!(depot.server(), "the remote");
    let end = world.end("upload-pack");
    for command in [depot.list(&end, "main"), depot.fetch(&end, "main")] {
        let at = format!("--upload-pack={}", end.command);
        assert!(command.get_args().any(|arg| arg == at.as_str()), "{command:?}");
    }
    world.fetch(&depot);
}

/// The source's settings may be a link to a file an agent may write.
#[test]
fn a_linked_configuration_counts_as_what_it_leads_to() {
    let world = World::new();
    let (config, real) = (world.path("source/.git/config"), world.path("source/shared"));
    std::fs::rename(&config, &real).unwrap();
    std::os::unix::fs::symlink(&real, &config).unwrap();
    world.open_with(&[]).unwrap();
    let text = std::fs::read_to_string(&real).unwrap();
    std::fs::write(&real, text.replace("/remote", "/elsewhere")).unwrap();
    let refused = world.open_with(std::slice::from_ref(&real));
    assert!(matches!(refused, Err(DepotRefusal::Changed { .. })), "{refused:?}");
}

/// A login in any address keeps all of them from being written down.
#[test]
fn an_address_with_a_login_is_never_kept() {
    let world = World::new();
    let url = "https://me:made-up@example.invalid/lib.git";
    git(&world.path("source"), &["config", "submodule.lib.url", url]);
    let refused = world.open_with(&[]).unwrap_err();
    assert!(matches!(&refused, DepotRefusal::Submodule { name, .. } if name == "lib"));
    assert!(!refused.to_string().contains("made-up"));
    assert!(!world.path("state/git/1").join(remembered::FILE).exists());
}

/// The project's own word on tags (`remote.origin.tagOpt`) holds, as for Git's own fetch.
#[test]
fn tags_come_as_the_project_wants() {
    for (option, brought) in [("", "on"), ("--no-tags", ""), ("--tags", "off\non")] {
        let world = World::new();
        let (remote, source) = (world.path("remote"), world.path("source"));
        git(&remote, &["tag", "on"]);
        git(&remote, &["switch", "-q", "-c", "other"]);
        world.commit("aside");
        git(&remote, &["tag", "off"]);
        git(&remote, &["switch", "-q", "main"]);
        let config = source.join(".git/config");
        let text = std::fs::read_to_string(&config).unwrap();
        std::fs::write(&config, format!("{text}[remote \"origin\"]\n\ttagOpt = {option}\n")).unwrap();
        world.update().unwrap();
        assert_eq!(git(&source, &["tag"]), brought, "{option:?}");
    }
}

/// What a checkout needs inside a submodule counts also when the submodule itself has its commit already; what only an
/// older commit of the branch needed doesn't.
#[test]
fn only_what_the_checkout_needs_is_refused() {
    let world = World::new();
    with_submodules(&world);
    let source = world.path("source");
    advance(&world, "lib", "deep");
    git(&world.path("remote/lib"), &["pull", "-q", "origin", "main"]);
    git(&world.path("remote"), &["commit", "-q", "-am", "newer"]);
    bring(&world).unwrap();
    git(&source, &["config", "submodule.recurse", "true"]);
    let refused = bring(&world).unwrap_err();
    assert!(refused.contains("lib/deep"), "{refused}");

    // The next commit goes back to the old one.
    git(&world.path("remote/lib"), &["checkout", "-q", "HEAD~1"]);
    git(&world.path("remote"), &["commit", "-q", "-am", "back"]);
    bring(&world).unwrap();
}

/// A push that arrived earlier is recorded in the clone, also from a depot that was just made.
#[test]
fn an_earlier_push_is_recorded_by_a_new_depot() {
    let world = World::new();
    let commit = with_work(&world);
    push_work(&world, &commit).unwrap();
    git(&world.path("source"), &["update-ref", "-d", "refs/remotes/origin/work"]);
    std::fs::remove_dir_all(world.path("state")).unwrap();
    let pushed = push_work(&world, &commit).unwrap();
    assert_eq!((pushed.already, pushed.not_recorded), (true, None));
    assert_eq!(unpushed(&world), "");
}

/// The depot's folder and files are the user's only, and no hook of theirs runs in it.
#[test]
fn the_depot_is_private() {
    use std::os::unix::fs::PermissionsExt;
    let world = World::new();
    let hooks = world.path("home/hooks");
    std::fs::create_dir(&hooks).unwrap();
    let seen = world.path("seen");
    script(
        &hooks.join("reference-transaction"),
        &format!("touch {}", seen.display()),
    );
    std::fs::write(
        world.path("home/.gitconfig"),
        format!("[core]\n\thooksPath = {}\n", hooks.display()),
    )
    .unwrap();
    let depot = world.open();
    world.fetch(&depot);
    assert!(!seen.exists());
    let home = world.path("state/git/1");
    let mode = std::fs::metadata(&home).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700, "nobody else gets to the repository in it");
    for file in ["settings", "rewriting", remembered::FILE] {
        let mode = std::fs::metadata(home.join(file)).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "{file}");
    }
}
