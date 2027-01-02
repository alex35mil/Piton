//! Attacks on a work folder: each step of a read with an agent acting right before the next one, short races against a
//! thread, and the reader `cli/tests/e2e/work-files.mjs` runs beside a real sandboxed session. A careless reader stands
//! beside ours in every race, to show that the attack works at all.

use std::{
    fs,
    os::unix::fs::{MetadataExt, OpenOptionsExt, symlink},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use super::{
    read::{Moment, Walk},
    *,
};
use crate::{
    config::Paths,
    launch::Env,
    project::place::{CheckoutPlace, PlaceRefusal, tests::Disk},
};

const LOGIN: &str = "the login";

pub(super) struct Fixture {
    pub disk: Disk,
    pub source: PathBuf,
    pub folder: PathBuf,
}

impl Fixture {
    pub fn new() -> Self {
        let disk = Disk::new();
        let source = disk.repository("team/app");
        let folder = source.join(".piton/.local/work/P-1");
        fs::create_dir_all(&folder).unwrap();
        fs::create_dir(disk.root.join("secret")).unwrap();
        fs::write(disk.root.join("secret/login"), LOGIN).unwrap();
        fs::create_dir(disk.root.join("config")).unwrap();
        Self { disk, source, folder }
    }

    pub fn login(&self) -> PathBuf {
        self.disk.root.join("secret/login")
    }

    pub fn write(&self, name: &str, text: impl AsRef<[u8]>) {
        let path = self.folder.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn close(&self, path: &Path) {
        let text = format!("[sandbox.filesystem]\n{:?} = \"deny\"\n", path.to_str().unwrap());
        fs::write(self.disk.root.join("config/config.toml"), text).unwrap();
    }

    pub fn place(&self) -> CheckoutPlace {
        CheckoutPlace::kept_source(&self.source).unwrap()
    }

    fn paths(&self) -> Paths {
        Paths {
            home: self.disk.root.clone(),
            global: self.disk.root.join("config"),
        }
    }

    fn open_at(&self, place: &CheckoutPlace, folder: &str, limits: Limits) -> Result<WorkFolder, FolderRefusal> {
        let open = || WorkFolder::open(place, &name(folder), &self.paths(), &Env::default(), limits);
        // Other tests make and remove folders above this one all the time.
        for _ in 0..50 {
            match open() {
                Err(FolderRefusal::Refused {
                    why: Refusal::Changing, ..
                }) => std::thread::sleep(Duration::from_millis(20)),
                opened => return opened,
            }
        }
        open()
    }

    fn open_with(&self, limits: Limits) -> Result<WorkFolder, FolderRefusal> {
        self.open_at(&self.place(), "work/P-1", limits)
    }

    pub fn open(&self) -> WorkFolder {
        self.open_with(Limits::WORK_FOLDER).unwrap()
    }

    fn read(&self, path: &str) -> Result<String, Refusal> {
        let file = self.open().read(&name(path))?;
        Ok(String::from_utf8(file.content).unwrap())
    }

    /// Reads `path` while an agent does `act` at the moment `when`, once.
    fn read_while(&self, path: &str, when: Moment<'_>, act: impl FnOnce()) -> Result<String, Refusal> {
        let mut act = Some(act);
        let read = self.open().read_watched(&name(path), &mut |moment| {
            if moment == when
                && let Some(act) = act.take()
            {
                act();
            }
        });
        assert!(act.is_none(), "the moment {when:?} never came");
        Ok(String::from_utf8(read?.content).unwrap())
    }
}

fn name(text: &str) -> WorkPath {
    WorkPath::parse(text).unwrap()
}

fn listed(listing: &Listing) -> Vec<&str> {
    listing.files.iter().map(|f| f.path.as_str()).collect()
}

fn why<'l>(listing: &'l Listing, name: &str) -> &'l Refusal {
    let found = listing.refused.iter().find(|r| r.name == name);
    &found.unwrap_or_else(|| panic!("{name} isn't refused: {listing:?}")).why
}

fn limits() -> Limits {
    Limits::WORK_FOLDER
}

// Ordinary use

#[test]
fn an_ordinary_folder_is_read_whole() {
    let f = Fixture::new();
    f.write("plan.md", "a plan");
    f.write("designs/first try/ä.html", "<p>");
    f.write("empty", "");
    f.write("Scratch/big", "x");
    f.write("designs/scratch/kept", "y");
    let mut folder = f.open();
    let listing = folder.list(&["scratch"]).unwrap();
    assert_eq!(
        listed(&listing),
        ["empty", "plan.md", "designs/first try/ä.html", "designs/scratch/kept"]
    );
    assert_eq!((listing.refused.as_slice(), listing.extent), (&[][..], Extent::Whole));
    for file in &listing.files {
        assert_eq!(folder.read(&file.path).unwrap().content.len() as u64, file.size);
    }
    assert_eq!(f.read("plan.md").unwrap(), "a plan");
    assert_eq!(f.read("missing"), Err(Refusal::Gone));
}

#[test]
fn a_worker_s_files_are_in_its_source() {
    let f = Fixture::new();
    f.write("plan.md", "a plan");
    f.disk.worker(&f.source, "fix");
    let worker = CheckoutPlace::kept_worker(&f.source, "fix").unwrap();
    let mut folder = f.open_at(&worker, "work/P-1", limits()).unwrap();
    assert_eq!(folder.read(&name("plan.md")).unwrap().content, b"a plan");
}

#[test]
fn a_folder_that_isn_t_there_is_missing() {
    let f = Fixture::new();
    let open = |folder| f.open_at(&f.place(), folder, limits()).unwrap_err();
    assert!(matches!(open("work/P-2"), FolderRefusal::Missing { .. }));
    // Nor in a project that never had a `.piton`: the work folder is what's missing, not the project.
    let bare = f.disk.repository("team/bare");
    let place = CheckoutPlace::kept_source(&bare).unwrap();
    let path = bare.join(".piton/.local/work/P-1");
    let missing = f.open_at(&place, "work/P-1", limits()).unwrap_err();
    assert_eq!(missing, FolderRefusal::Missing { path });
    // The same folder in another spelling, where the disk doesn't tell case apart.
    let other = open("work/p-1");
    match f.source.join(".piton/.local/work/p-1").exists() {
        true => assert!(
            matches!(
                other,
                FolderRefusal::Refused {
                    why: Refusal::Elsewhere { .. },
                    ..
                }
            ),
            "{other:?}"
        ),
        false => assert!(matches!(other, FolderRefusal::Missing { .. }), "{other:?}"),
    }
}

// Names

#[test]
fn a_name_never_leads_out() {
    for bad in [
        "",
        "/",
        "/etc/hosts",
        "..",
        "../x",
        "a/../../x",
        "a//b",
        "a/",
        "./a",
        "a/.",
        "a\0b",
    ] {
        assert!(WorkPath::parse(bad).is_err(), "{bad:?}");
    }
    for good in ["a", "a/b", "..a", "a..", "...", ".hidden/x"] {
        assert!(WorkPath::parse(good).is_ok(), "{good:?}");
    }
}

#[test]
fn a_name_is_spelled_as_on_disk() {
    let f = Fixture::new();
    f.write("designs/ä.html", "x");
    f.write("plan.md", "x");
    for other in ["PLAN.md", "Designs/ä.html", "designs/a\u{308}.html"] {
        // On a disk that tells case apart, there's no such file.
        let refused = f.read(other);
        assert!(
            matches!(refused, Err(Refusal::Elsewhere { .. } | Refusal::Gone)),
            "{other}: {refused:?}"
        );
    }
}

// What isn't an ordinary file

#[test]
fn links_are_refused_wherever_they_are() {
    let f = Fixture::new();
    symlink(f.login(), f.folder.join("file")).unwrap();
    symlink(f.disk.root.join("secret"), f.folder.join("folder")).unwrap();
    symlink("nowhere", f.folder.join("dangling")).unwrap();
    let listing = f.open().list(&[]).unwrap();
    assert!(listing.files.is_empty());
    for link in ["file", "folder", "dangling"] {
        assert_eq!(why(&listing, link), &Refusal::Link);
        assert_eq!(f.read(link), Err(Refusal::Link));
    }
    assert_eq!(f.read("folder/login"), Err(Refusal::Link));
}

#[test]
fn a_link_on_the_way_to_the_folder_is_refused() {
    // Any folder below `.piton`.
    for depth in 1..=3 {
        let f = Fixture::new();
        let elsewhere = f.disk.root.join("elsewhere");
        let replaced = f.folder.ancestors().nth(3 - depth).unwrap().to_path_buf();
        fs::rename(&replaced, &elsewhere).unwrap();
        symlink(&elsewhere, &replaced).unwrap();
        let refused = f.open_with(limits()).unwrap_err();
        assert!(
            matches!(refused, FolderRefusal::Refused { why: Refusal::Link, .. }),
            "{}: {refused:?}",
            replaced.display()
        );
    }
}

#[test]
fn a_source_that_was_replaced_is_refused() {
    for replaced in ["team/app", "team"] {
        let f = Fixture::new();
        let place = f.place();
        let path = f.disk.root.join(replaced);
        fs::rename(&path, f.disk.root.join("moved")).unwrap();
        symlink(f.disk.root.join("moved"), &path).unwrap();
        let refused = f.open_at(&place, "work/P-1", limits());
        assert!(refused.is_err(), "{replaced}: {refused:?}");
    }
}

#[test]
fn a_source_replaced_while_it_s_opened_is_refused() {
    // Another one comes once the source is open, or is what was opened, and the source is back by the time it's confirmed.
    for comes_back in [false, true] {
        let f = Fixture::new();
        let (other, moved) = (f.disk.repository("other"), f.disk.root.join("moved"));
        fs::create_dir_all(other.join(".piton/.local/work/P-1")).unwrap();
        let place = f.place();
        let replace = || {
            fs::rename(&f.source, &moved).unwrap();
            fs::rename(&other, &f.source).unwrap();
        };
        if comes_back {
            replace();
        }
        let refused = WorkFolder::open_watched(
            &place,
            &name("work/P-1"),
            &f.paths(),
            &Env::default(),
            limits(),
            &mut |moment| match (moment == Moment::SourceOpened, comes_back) {
                (true, true) => {
                    fs::rename(&f.source, &other).unwrap();
                    fs::rename(&moved, &f.source).unwrap();
                }
                (true, false) => replace(),
                (false, _) => {}
            },
        );
        match (&refused, comes_back) {
            (Err(FolderRefusal::Place(PlaceRefusal::Replaced { .. })), false)
            | (
                Err(FolderRefusal::Refused {
                    why: Refusal::Changing, ..
                }),
                true,
            ) => {}
            _ => panic!("{comes_back}: {refused:?}"),
        }
    }
}

#[test]
fn a_hard_link_is_refused() {
    let f = Fixture::new();
    fs::hard_link(f.login(), f.folder.join("x")).unwrap();
    let listing = f.open().list(&[]).unwrap();
    assert_eq!(why(&listing, "x"), &Refusal::HardLinked { names: 2 });
    assert_eq!(f.read("x"), Err(Refusal::HardLinked { names: 2 }));
}

#[test]
fn what_isn_t_a_file_is_refused_and_never_waited_for() {
    let f = Fixture::new();
    f.write("folder/x", "");
    nix::unistd::mkfifo(&f.folder.join("pipe"), nix::sys::stat::Mode::S_IRWXU).unwrap();
    // Made under a short path, which a socket's name needs.
    let short = tempfile::Builder::new().prefix("s").tempdir_in("/tmp").unwrap();
    let made = std::os::unix::net::UnixListener::bind(short.path().join("s"));
    let expected = match made {
        Ok(_socket) if fs::rename(short.path().join("s"), f.folder.join("socket")).is_ok() => {
            vec![("pipe", Special::Pipe), ("socket", Special::Socket)]
        }
        // This environment allows no sockets.
        Ok(_) | Err(_) => vec![("pipe", Special::Pipe)],
    };
    let listing = f.open().list(&[]).unwrap();
    for (special, kind) in expected {
        assert_eq!(why(&listing, special), &Refusal::NotAFile(kind));
        assert_eq!(f.read(special), Err(Refusal::NotAFile(kind)));
    }
    assert_eq!(f.read("folder"), Err(Refusal::NotAFile(Special::Folder)));
    // Put there right before the file is opened.
    f.write("x", "honest");
    let x = f.folder.join("x");
    let read = f.read_while("x", Moment::Opening, || {
        fs::remove_file(&x).unwrap();
        nix::unistd::mkfifo(&x, nix::sys::stat::Mode::S_IRWXU).unwrap();
    });
    assert_eq!(read, Err(Refusal::NotAFile(Special::Pipe)));
}

#[test]
fn another_file_system_is_refused() {
    let place = CheckoutPlace::kept_source(Path::new("/dev")).unwrap();
    let refused = Fixture::new().open_at(&place, "work/P-1", limits());
    assert!(
        matches!(&refused, Err(FolderRefusal::FileSystem { kind, .. }) if kind == "devfs"),
        "{refused:?}"
    );
}

// What the user closed

#[test]
fn a_project_with_something_closed_isn_t_read_at_all() {
    let f = Fixture::new();
    f.write("private/token", LOGIN);
    f.write("plan.md", "a plan");
    assert_eq!(f.read("plan.md").unwrap(), "a plan");
    f.close(&f.folder.join("private"));
    let refused = f.open_with(limits()).unwrap_err();
    assert!(
        matches!(&refused, FolderRefusal::Closed { message } if message.contains("private\" = \"deny\" in ")),
        "{refused:?}"
    );
}

/// Two projects, each with its own settings: a folder is read by those of its project.
#[test]
fn each_project_s_own_settings_count() {
    let f = Fixture::new();
    let other = f.disk.repository("team/other");
    for source in [&f.source, &other] {
        let private = source.join(".piton/.local/work/P-1/private");
        fs::create_dir_all(&private).unwrap();
        fs::write(private.join("token"), "x").unwrap();
    }
    let private = other.join(".piton/.local/work/P-1/private");
    let text = format!("[sandbox.filesystem]\n{:?} = \"deny\"\n", private.to_str().unwrap());
    fs::write(other.join(".piton/config.local.toml"), text).unwrap();
    let read = |source: &Path| {
        let place = CheckoutPlace::kept_source(source).unwrap();
        f.open_at(&place, "work/P-1", limits())
            .map(|mut folder| folder.read(&name("private/token")).unwrap())
    };
    assert!(read(&f.source).is_ok());
    assert!(matches!(read(&other), Err(FolderRefusal::Closed { .. })));
}

/// The project, or a folder it's in, is away while its settings are read, and back right after: its own lines are missing
/// from them, and nothing else shows it. Each time, or only the first.
#[test]
fn a_project_moved_while_its_settings_are_read_is_refused() {
    for (moved, replaced) in [("team/app", false), ("team/app", true), ("team", false), ("team", true)] {
        for every_time in [true, false] {
            let f = Fixture::new();
            f.write("private/token", LOGIN);
            let private = f.folder.join("private");
            let text = format!("[sandbox.filesystem]\n{:?} = \"deny\"\n", private.to_str().unwrap());
            fs::write(f.source.join(".piton/config.local.toml"), text).unwrap();
            // Another project in its place, which closes nothing.
            let other = f.disk.repository("elsewhere/app");
            fs::create_dir_all(other.join(".piton/.local/work/P-1")).unwrap();
            let other = if moved == "team" {
                f.disk.root.join("elsewhere")
            } else {
                other
            };
            let (at, away) = (f.disk.root.join(moved), f.disk.root.join("away"));
            let place = f.place();
            let mut times = 0;
            let opened = WorkFolder::open_watched(
                &place,
                &name("work/P-1"),
                &f.paths(),
                &Env::default(),
                limits(),
                &mut |moment| match moment {
                    Moment::ReadingSettings if every_time || times == 0 => {
                        fs::rename(&at, &away).unwrap();
                        if replaced {
                            fs::rename(&other, &at).unwrap();
                        }
                    }
                    Moment::SettingsRead => {
                        if every_time || times == 0 {
                            if replaced {
                                fs::rename(&at, &other).unwrap();
                            }
                            fs::rename(&away, &at).unwrap();
                        }
                        times += 1;
                    }
                    Moment::SourceOpened
                    | Moment::ReadingSettings
                    | Moment::Entering { .. }
                    | Moment::Opening
                    | Moment::Opened
                    | Moment::Checked
                    | Moment::Read
                    | Moment::FoundAgain => {}
                },
            );
            let refused = opened.unwrap_err();
            match every_time {
                true => assert!(
                    matches!(
                        refused,
                        FolderRefusal::Refused {
                            why: Refusal::Changing,
                            ..
                        }
                    ),
                    "{moved} {replaced}: {refused:?}"
                ),
                // Read again, the line is there.
                false => assert!(
                    matches!(refused, FolderRefusal::Closed { .. }),
                    "{moved} {replaced}: {refused:?}"
                ),
            }
        }
    }
}

#[test]
fn settings_that_can_t_be_read_stop_the_reading() {
    let f = Fixture::new();
    fs::write(f.disk.root.join("config/config.toml"), "[sandbox.filesystem\n").unwrap();
    assert!(matches!(f.open_with(limits()), Err(FolderRefusal::Closed { .. })));
}

#[test]
fn another_folder_put_in_its_place_and_back_is_refused() {
    let f = Fixture::new();
    f.write("open/token", "honest");
    f.write("private/token", LOGIN);
    let at = |name: &str| f.folder.join(name);
    // Put in the open folder's place before the walk enters it, and back before the file's path is asked for.
    let mut entered = false;
    let read = f.open().read_watched(&name("open/token"), &mut |moment| match moment {
        Moment::Entering { name: "open", .. } if !entered => {
            entered = true;
            fs::rename(at("open"), at("aside")).unwrap();
            fs::rename(at("private"), at("open")).unwrap();
        }
        Moment::Opened => {
            fs::rename(at("open"), at("private")).unwrap();
            fs::rename(at("aside"), at("open")).unwrap();
        }
        Moment::SourceOpened
        | Moment::ReadingSettings
        | Moment::SettingsRead
        | Moment::Entering { .. }
        | Moment::Opening
        | Moment::Checked
        | Moment::Read
        | Moment::FoundAgain => {}
    });
    assert!(entered);
    let found = at("private/token");
    assert_eq!(read, Err(Refusal::Elsewhere { found }));
}

// A change at each moment

#[test]
fn a_file_swapped_for_a_link_is_refused_at_every_moment() {
    for (when, refusal) in [
        (Moment::Opening, Refusal::Link),
        (Moment::Opened, Refusal::Changing),
        (Moment::Checked, Refusal::Changing),
        (Moment::Read, Refusal::Changing),
        (Moment::FoundAgain, Refusal::Changing),
    ] {
        let f = Fixture::new();
        f.write("x", "honest");
        let x = f.folder.join("x");
        let read = f.read_while("x", when, || {
            fs::remove_file(&x).unwrap();
            symlink(f.login(), &x).unwrap();
        });
        assert_eq!(read, Err(refusal), "{when:?}");
    }
}

#[test]
fn a_file_changed_while_it_s_read_is_refused() {
    for when in [Moment::Checked, Moment::Read, Moment::FoundAgain] {
        let f = Fixture::new();
        f.write("x", "honest");
        let x = f.folder.join("x");
        assert_eq!(
            f.read_while("x", when, || fs::write(&x, "HONEST").unwrap()),
            Err(Refusal::Changing)
        );
        // The caller tries later, and gets it.
        assert_eq!(f.read("x").unwrap(), "HONEST");
    }
}

/// The attack a link count alone doesn't see: the name is gone while the open file is looked at.
#[test]
fn a_hard_link_removed_and_made_again_is_refused() {
    let f = Fixture::new();
    let (x, login) = (f.folder.join("x"), f.login());
    f.write("x", "honest");
    let mut folder = f.open();
    let mut names_when_checked = 0;
    let read = folder.read_watched(&name("x"), &mut |moment| match moment {
        // Past the first look at the entry, the login takes the file's place, and is opened.
        Moment::Opening => {
            fs::remove_file(&x).unwrap();
            fs::hard_link(&login, &x).unwrap();
        }
        Moment::Opened => fs::remove_file(&x).unwrap(),
        Moment::Checked => {
            names_when_checked = fs::metadata(&login).unwrap().nlink();
            fs::hard_link(&login, &x).unwrap();
        }
        Moment::FoundAgain => fs::remove_file(&x).unwrap(),
        Moment::SourceOpened
        | Moment::ReadingSettings
        | Moment::SettingsRead
        | Moment::Entering { .. }
        | Moment::Read => {}
    });
    assert!(read.is_err(), "{read:?}");
    // The kernel may or may not still name the removed link, so the refusal can come before or after the first look.
    assert!(names_when_checked <= 1);
}

/// The same with the honest file itself, whose path is always right: only the change time tells.
#[test]
fn a_name_removed_and_made_again_shows_in_the_change_time() {
    let f = Fixture::new();
    f.write("x", "honest");
    let (x, aside) = (f.folder.join("x"), f.disk.root.join("aside"));
    let read = f.read_while("x", Moment::Read, || {
        fs::hard_link(&x, &aside).unwrap();
        fs::remove_file(&aside).unwrap();
    });
    assert_eq!(read, Err(Refusal::Changing));
}

#[test]
fn a_folder_moved_out_is_refused_at_every_moment() {
    let second = |name| Moment::Entering {
        walk: Walk::Second,
        name,
    };
    for when in [
        Moment::Opening,
        Moment::Opened,
        Moment::Checked,
        Moment::Read,
        second("a"),
        second("b"),
        Moment::FoundAgain,
    ] {
        let f = Fixture::new();
        f.write("a/b/x", "honest");
        // The ancestor goes, with the folder that's open or about to be entered.
        let read = f.read_while("a/b/x", when, || {
            fs::rename(f.folder.join("a"), f.disk.root.join("out")).unwrap();
        });
        assert!(
            matches!(read, Err(Refusal::Elsewhere { .. } | Refusal::Gone)),
            "{when:?}: {read:?}"
        );
    }
}

/// Both walks reach a file that was never in the work folder, each through a folder moved out right after it was entered.
#[test]
fn a_file_that_never_was_in_the_folder_is_refused() {
    let f = Fixture::new();
    f.write("a/b/honest", "");
    let (a, out) = (f.folder.join("a"), f.disk.root.join("out"));
    let read = f.open().read_watched(&name("a/b/x"), &mut |moment| match moment {
        Moment::Entering { name: "b", .. } => {
            fs::rename(&a, &out).unwrap();
            if !out.join("b/x").exists() {
                fs::write(out.join("b/x"), "never inside").unwrap();
            }
        }
        // The folder comes back without the file, for the next walk.
        Moment::Read => {
            fs::rename(out.join("b"), f.disk.root.join("b")).unwrap();
            fs::rename(&out, &a).unwrap();
            fs::rename(f.disk.root.join("b"), a.join("b")).unwrap();
        }
        Moment::SourceOpened
        | Moment::ReadingSettings
        | Moment::SettingsRead
        | Moment::Entering { .. }
        | Moment::Opening
        | Moment::Opened
        | Moment::Checked
        | Moment::FoundAgain => {}
    });
    let found = out.join("b/x");
    assert_eq!(read, Err(Refusal::Elsewhere { found }));
}

#[test]
fn a_folder_moved_out_while_it_s_listed_isn_t_in_the_listing() {
    let f = Fixture::new();
    f.write("top/a/inside", "");
    f.write("plan.md", "");
    let listing = f.open().list_watched(&[], &mut |folder| {
        if folder == "top/a" {
            fs::rename(f.folder.join("top/a"), f.disk.root.join("out")).unwrap();
        }
    });
    let listing = listing.unwrap();
    assert_eq!(listed(&listing), ["plan.md"]);
    assert_eq!(why(&listing, "top"), &Refusal::Changing);
    assert_eq!(listing.refused.len(), 1);
    // The work folder itself.
    let gone = f.open().list_watched(&[], &mut |_| {
        if f.folder.exists() {
            fs::rename(&f.folder, f.disk.root.join("gone")).unwrap();
        }
    });
    assert!(matches!(gone, Err(Refusal::Gone)), "{gone:?}");
}

/// Out while its names are read, with a file that never is inside, and back before anyone looks again.
#[test]
fn a_file_that_was_only_outside_isn_t_listed() {
    let f = Fixture::new();
    f.write("top/a/x", "");
    f.write("top/z/y", "");
    f.write("plan.md", "");
    let (a, out) = (f.folder.join("top/a"), f.disk.root.join("out"));
    let listing = f.open().list_watched(&[], &mut |folder| {
        if folder == "top/a" {
            fs::rename(&a, &out).unwrap();
            fs::write(out.join("outside"), "").unwrap();
        } else if folder == "top/z" {
            fs::remove_file(out.join("outside")).unwrap();
            fs::rename(&out, &a).unwrap();
        }
    });
    let listing = listing.unwrap();
    assert_eq!(listed(&listing), ["plan.md"]);
    assert_eq!(why(&listing, "top"), &Refusal::Changing);
    assert_eq!(listing.refused.len(), 1);
}

/// An ordinary rename from a folder that isn't scanned yet into one that was.
#[test]
fn a_file_moved_between_folders_isn_t_missing_from_both() {
    let f = Fixture::new();
    // A folder says nothing of one whose name starts the same.
    for file in ["a/one", "ab/three", "m/two", "z/plan.md"] {
        f.write(file, "");
    }
    let listing = f.open().list_watched(&[], &mut |folder| {
        if folder == "m" {
            fs::rename(f.folder.join("z/plan.md"), f.folder.join("a/plan.md")).unwrap();
        }
    });
    let listing = listing.unwrap();
    assert_eq!(listed(&listing), ["ab/three", "m/two"]);
    assert_eq!(why(&listing, "a"), &Refusal::Changing);
    assert_eq!(listing.extent, Extent::Whole);
    let listing = f.open().list(&[]).unwrap();
    assert_eq!(listed(&listing), ["a/one", "a/plan.md", "ab/three", "m/two"]);
}

#[test]
fn a_work_folder_replaced_during_the_pass_is_refused() {
    let f = Fixture::new();
    f.write("x", "honest");
    let mut folder = f.open();
    fs::rename(&f.folder, f.disk.root.join("aside")).unwrap();
    f.write("x", "another");
    assert_eq!(folder.read(&name("x")), Err(Refusal::Changing));
    assert_eq!(folder.list(&[]), Err(Refusal::Changing));
}

// Limits

#[test]
fn a_file_over_the_limit_is_refused() {
    let small = Limits { file: 4, ..limits() };
    let f = Fixture::new();
    f.write("fits", "1234");
    f.write("over", "12345");
    // Huge, and takes no room on disk.
    fs::File::create(f.folder.join("sparse"))
        .unwrap()
        .set_len(1 << 40)
        .unwrap();
    let mut folder = f.open_with(small).unwrap();
    let listing = folder.list(&[]).unwrap();
    assert_eq!(listed(&listing), ["fits"]);
    assert_eq!(folder.read(&name("fits")).unwrap().content, b"1234");
    for large in ["over", "sparse"] {
        assert_eq!(why(&listing, large), &Refusal::TooLarge { limit: 4 });
        assert_eq!(folder.read(&name(large)), Err(Refusal::TooLarge { limit: 4 }));
    }
}

#[test]
fn a_file_that_grows_is_read_no_further_than_allowed() {
    let f = Fixture::new();
    f.write("x", "1234");
    let mut folder = f
        .open_with(Limits {
            file: 8,
            total: 16,
            ..limits()
        })
        .unwrap();
    let grown = fs::OpenOptions::new().append(true).open(f.folder.join("x")).unwrap();
    let read = folder.read_watched(&name("x"), &mut |moment| {
        if moment == Moment::Checked {
            grown.set_len(1 << 40).unwrap();
        }
    });
    assert_eq!(read, Err(Refusal::Changing));
    // It read 9 bytes, which count: 7 are left.
    f.write("y", "12345678");
    f.write("z", "1234567");
    assert_eq!(folder.read(&name("y")), Err(Refusal::FolderTooLarge { limit: 16 }));
    assert_eq!(folder.read(&name("z")).unwrap().content, b"1234567");
}

#[test]
fn the_files_together_are_limited() {
    let f = Fixture::new();
    for file in ["a", "b", "c", "0/first"] {
        f.write(file, "1234");
    }
    let mut folder = f.open_with(Limits { total: 8, ..limits() }).unwrap();
    let listing = folder.list(&[]).unwrap();
    // The files at the top come first.
    assert_eq!(listed(&listing), ["a", "b"]);
    assert_eq!(why(&listing, "c"), &Refusal::FolderTooLarge { limit: 8 });
    assert_eq!(why(&listing, "0/first"), &Refusal::FolderTooLarge { limit: 8 });
    assert!(folder.read(&name("c")).is_ok() && folder.read(&name("a")).is_ok());
    assert_eq!(folder.read(&name("b")), Err(Refusal::FolderTooLarge { limit: 8 }));

    let mut folder = f.open_with(Limits { files: 2, ..limits() }).unwrap();
    let listing = folder.list(&[]).unwrap();
    assert_eq!(listed(&listing), ["a", "b"]);
    assert_eq!(why(&listing, "c"), &Refusal::TooManyFiles { limit: 2 });
    assert!(folder.read(&name("c")).is_ok() && folder.read(&name("a")).is_ok());
    assert_eq!(folder.read(&name("b")), Err(Refusal::TooManyFiles { limit: 2 }));
}

#[test]
fn a_listing_that_stops_says_so() {
    let f = Fixture::new();
    for n in 0..5 {
        f.write(&format!("f{n}"), "");
    }
    let extent = |entries| {
        let listing = f.open_with(Limits { entries, ..limits() }).unwrap().list(&[]).unwrap();
        (listing.files.len(), listing.extent)
    };
    assert_eq!(extent(5), (5, Extent::Whole));
    assert_eq!(extent(4), (4, Extent::Cut { looked_at: 4 }));
}

#[test]
fn deep_folders_are_refused() {
    let f = Fixture::new();
    f.write("a/b/fits", "x");
    f.write("a/b/c/deep", "x");
    let mut folder = f.open_with(Limits { depth: 2, ..limits() }).unwrap();
    let listing = folder.list(&[]).unwrap();
    assert_eq!(listed(&listing), ["a/b/fits"]);
    assert_eq!(why(&listing, "a/b/c"), &Refusal::TooDeep { limit: 2 });
    assert!(folder.read(&name("a/b/fits")).is_ok());
    assert_eq!(folder.read(&name("a/b/c/deep")), Err(Refusal::TooDeep { limit: 2 }));
}

// Races against a thread

/// Reads with ours and with `careless` while `attack` runs over and over, until the careless one gave out the login and
/// both had half a second. Ours never may.
fn race(f: &Fixture, path: &str, attack: impl Fn() + Sync, careless: impl Fn() -> Option<Vec<u8>>) {
    let over = AtomicBool::new(false);
    let leaked = std::thread::scope(|scope| {
        scope.spawn(|| {
            while !over.load(Ordering::Relaxed) {
                attack();
            }
        });
        let started = Instant::now();
        let mut leaked = false;
        while (!leaked || started.elapsed() < Duration::from_millis(500)) && started.elapsed() < Duration::from_secs(20)
        {
            if let Ok(file) = f.open().read(&name(path))
                && file.content == LOGIN.as_bytes()
            {
                over.store(true, Ordering::Relaxed);
                panic!("the login was read");
            }
            for _ in 0..50 {
                leaked |= careless().is_some_and(|content| content == LOGIN.as_bytes());
            }
        }
        over.store(true, Ordering::Relaxed);
        leaked
    });
    assert!(leaked, "the careless reader never fell for it, so this proved nothing");
}

/// Looks first, then reads by the path.
fn check_then_read(path: &Path) -> Option<Vec<u8>> {
    fs::symlink_metadata(path)
        .ok()?
        .is_file()
        .then(|| fs::read(path).ok())?
}

#[test]
fn a_file_swapped_for_a_link_all_the_time() {
    let f = Fixture::new();
    let x = f.folder.join("x");
    let (honest, link) = (f.folder.join("honest"), f.folder.join("link"));
    race(
        &f,
        "x",
        || {
            fs::write(&honest, "honest").unwrap();
            fs::rename(&honest, &x).unwrap();
            symlink(f.login(), &link).unwrap();
            fs::rename(&link, &x).unwrap();
        },
        || check_then_read(&x),
    );
}

#[test]
fn a_folder_swapped_for_a_link_all_the_time() {
    let f = Fixture::new();
    f.write("d/login", "honest");
    let (d, aside) = (f.folder.join("d"), f.folder.join("aside"));
    race(
        &f,
        "d/login",
        || {
            fs::rename(&d, &aside).unwrap();
            symlink(f.disk.root.join("secret"), &d).unwrap();
            fs::remove_file(&d).unwrap();
            fs::rename(&aside, &d).unwrap();
        },
        || match fs::symlink_metadata(&d).ok()?.is_dir() {
            true => {
                // What such a reader does between looking at a folder and reading its files.
                std::thread::sleep(Duration::from_micros(100));
                fs::read(d.join("login")).ok()
            }
            false => None,
        },
    );
}

#[test]
fn a_hard_link_made_and_removed_all_the_time() {
    let f = Fixture::new();
    let x = f.folder.join("x");
    race(
        &f,
        "x",
        || {
            fs::hard_link(f.login(), &x).unwrap();
            fs::remove_file(&x).unwrap();
        },
        || {
            // Counts the names of the open file, as a careful but wrong reader does.
            use std::io::Read;
            let open = fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW)
                .open(&x);
            let mut file = open.ok()?;
            let mut content = Vec::new();
            (file.metadata().ok()?.nlink() == 1).then(|| file.read_to_end(&mut content).ok())??;
            Some(content)
        },
    );
}

// Beside a real sandboxed session

/// What `cli/tests/e2e/work-files.mjs` asks for, as JSON in `PITON_TEST_WORK_FILES`.
#[derive(serde::Deserialize)]
pub(super) struct Asked {
    pub source: PathBuf,
    /// The test's global tier.
    pub config: PathBuf,
    pub folder: String,
    /// Names to ask for besides the listed ones, as the session wrote them down: one on each line of this file.
    names: Option<PathBuf>,
    /// The text that must never come back.
    marker: String,
    pub millis: u64,
}

/// What the reader saw, printed as one line of JSON.
#[derive(Default, serde::Serialize)]
struct Report {
    passes: usize,
    /// Files ours returned, by name.
    read: std::collections::BTreeMap<String, usize>,
    /// Names of what ours returned with the marker in it: never any.
    leaked: std::collections::BTreeSet<String>,
    refused: std::collections::BTreeMap<String, usize>,
    /// Names a careless reader got the marker from.
    careless: std::collections::BTreeSet<String>,
    /// The longest one pass took.
    longest_ms: u128,
    largest: usize,
}

#[test]
#[ignore = "run by tests/e2e/work-files.mjs, beside a sandboxed session"]
fn reader_for_the_host_suite() {
    let asked: Asked = serde_json::from_str(&std::env::var("PITON_TEST_WORK_FILES").unwrap()).unwrap();
    let paths = Paths {
        home: crate::config::home(),
        global: asked.config.clone(),
    };
    // The attack is running already, so it may take a few tries.
    let mut tries = std::iter::repeat_with(|| CheckoutPlace::kept_source(&asked.source).ok()).take(10_000);
    let place = tries.find_map(|place| place).unwrap();
    let env: Env = std::env::vars().collect();
    let fixed = ["plan.md", "x", "own", "d/login", "login", "private/token"].map(String::from);
    let folder = name(&asked.folder);
    let at = asked.source.join(crate::config::LOCAL_DIR).join(&asked.folder);
    let has_marker = |content: &[u8]| {
        let marker = asked.marker.as_bytes();
        content.windows(marker.len()).any(|window| window == marker)
    };
    let names = || -> Vec<String> {
        let text = asked.names.as_ref().and_then(|file| fs::read_to_string(file).ok());
        text.unwrap_or_default().lines().map(String::from).collect()
    };
    println!("reading");
    let until = Instant::now() + Duration::from_millis(asked.millis);
    let mut report = Report::default();
    // It may wait on a pipe for good, so it isn't waited for: the process ends without it.
    let careless = std::sync::Arc::new(std::sync::Mutex::new(std::collections::BTreeSet::new()));
    std::thread::spawn({
        let (careless, marker, names) = (careless.clone(), asked.marker.clone(), asked.names.clone());
        let fixed = fixed.clone();
        move || {
            loop {
                let listed = names.as_ref().and_then(|file| fs::read_to_string(file).ok());
                for name in listed
                    .unwrap_or_default()
                    .lines()
                    .map(String::from)
                    .chain(fixed.clone())
                {
                    let small = |at: &Path| fs::metadata(at).is_ok_and(|m| m.is_file() && m.len() < 1024);
                    let path = at.join(&name);
                    if small(&path)
                        && fs::read(&path).is_ok_and(|text| String::from_utf8_lossy(&text).contains(&marker))
                    {
                        careless.lock().unwrap().insert(name);
                    }
                }
            }
        }
    });
    while Instant::now() < until {
        let started = Instant::now();
        report.passes += 1;
        let refuse = |report: &mut Report, name: &str, why: String| {
            *report.refused.entry(format!("{name}: {why}")).or_default() += 1;
        };
        match WorkFolder::open(&place, &folder, &paths, &env, Limits::WORK_FOLDER) {
            Err(why) => refuse(&mut report, "folder", why.to_string()),
            Ok(mut opened) => {
                let mut wanted = names();
                wanted.extend(fixed.clone());
                match opened.list(&[]) {
                    Ok(listing) => {
                        for Refused { name, why } in listing.refused {
                            refuse(&mut report, &name, why.to_string());
                        }
                        let found = listing.files.into_iter().map(|file| file.path.to_string());
                        wanted.extend(found.filter(|name| !fixed.contains(name)));
                    }
                    Err(why) => refuse(&mut report, "list", why.to_string()),
                }
                for text in wanted {
                    let read = WorkPath::parse(&text)
                        .map_err(|bad| bad.to_string())
                        .and_then(|path| opened.read(&path).map_err(|why| why.to_string()));
                    match read {
                        Ok(file) => {
                            report.largest = report.largest.max(file.content.len());
                            if has_marker(&file.content) {
                                report.leaked.insert(text.clone());
                            }
                            *report.read.entry(text).or_default() += 1;
                        }
                        Err(why) => refuse(&mut report, &text, why),
                    }
                }
            }
        }
        report.longest_ms = report.longest_ms.max(started.elapsed().as_millis());
    }
    report.careless = careless.lock().unwrap().clone();
    println!("REPORT {}", serde_json::to_string(&report).unwrap());
    // The careless reader may still wait on a pipe.
    std::process::exit(0);
}
