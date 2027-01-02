//! Removing scratch files with real files and real Git: what's offered and what goes, what stays, and an agent that acts right
//! before each step or all the time.

use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
    time::Instant,
};

use super::{
    super::{
        Limits, WorkPath,
        tests::{Asked, Fixture},
    },
    *,
};
use crate::{config::Paths, launch::Env};

impl Fixture {
    /// A project that ignores its work files, with some scratch files and a plan.
    fn with_scratch() -> Self {
        let f = Self::new();
        fs::write(f.source.join(".gitignore"), "/.piton/.local\n").unwrap();
        f.write("plan.md", "the plan");
        f.write("designs/scratch/a.html", "a design");
        f.write("attempt-2/scratch/b", "another attempt's");
        f.write("scratch/one", "12345");
        f.write("scratch/deep/er/two", "678");
        fs::create_dir(f.folder.join("scratch/empty")).unwrap();
        f
    }

    fn offer(&self) -> Scratch {
        self.open().scratch().unwrap().expect("something to remove")
    }

    fn aside(&self, seen: &Scratch) -> Result<Option<Aside>> {
        self.open().set_scratch_aside(&self.place(), seen)
    }

    fn remove(&self, seen: &Scratch) -> Result<()> {
        match self.aside(seen)? {
            Some(aside) => aside.remove(),
            None => Ok(()),
        }
    }

    /// Moves it aside and removes it while an agent does `act` at the step `when`, once.
    fn remove_while(&self, when: impl Fn(Step<'_>) -> bool, act: impl FnOnce()) -> Result<()> {
        let mut act = Some(act);
        let mut watch = |step: Step<'_>| {
            if when(step)
                && let Some(act) = act.take()
            {
                act();
            }
        };
        let seen = self.offer();
        let aside = self.open().set_scratch_aside_watched(&self.place(), &seen, &mut watch);
        let removed = match aside {
            Ok(Some(aside)) => aside.remove_watched(&mut watch),
            Ok(None) => Ok(()),
            Err(why) => Err(why),
        };
        assert!(act.is_none(), "the step never came");
        removed
    }

    fn there(&self, name: &str) -> bool {
        self.folder.join(name).symlink_metadata().is_ok()
    }

    fn secret(&self) -> PathBuf {
        self.login().parent().unwrap().to_path_buf()
    }
}

/// Every file below `folder` with its content, and every link with where it leads.
fn all(folder: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        let meta = path.symlink_metadata().unwrap();
        if meta.is_dir() {
            found.extend(all(&path));
        } else if meta.is_symlink() {
            let leads = fs::read_link(&path).unwrap();
            found.insert(path, leads.into_os_string().into_encoded_bytes());
        } else {
            let content = fs::read(&path).unwrap();
            found.insert(path, content);
        }
    }
    found
}

#[test]
fn what_the_user_saw_goes_and_all_else_stays() {
    let f = Fixture::with_scratch();
    let mut before = all(&f.disk.root);
    before.retain(|path, _| !path.starts_with(f.folder.join("scratch")));
    let seen = f.offer();
    assert_eq!((seen.files, seen.bytes), (2, 8));
    assert_eq!(f.offer(), seen, "looking changes nothing");
    f.remove(&seen).unwrap();
    assert!(!f.there("scratch") && !f.there(REMOVED_SCRATCH));
    assert_eq!(all(&f.disk.root), before);
    assert_eq!(f.open().scratch().unwrap(), None);
    // The same request again, as after a lost reply.
    f.remove(&seen).unwrap();
}

#[test]
fn folders_without_a_file_are_no_offer() {
    let f = Fixture::new();
    assert_eq!(f.open().scratch().unwrap(), None);
    fs::create_dir_all(f.folder.join("scratch/a/b")).unwrap();
    assert_eq!(f.open().scratch().unwrap(), None);
}

/// Read-only folders, a pipe, and a file with two names.
#[test]
fn whatever_tools_leave_there_goes() {
    let f = Fixture::with_scratch();
    let module = f.folder.join("scratch/deep");
    fs::hard_link(f.folder.join("scratch/one"), module.join("one")).unwrap();
    nix::unistd::mkfifo(&module.join("pipe"), Mode::S_IRWXU).unwrap();
    for folder in [module.join("er"), module] {
        fs::set_permissions(folder, fs::Permissions::from_mode(0o555)).unwrap();
    }
    let seen = f.offer();
    assert_eq!((seen.files, seen.bytes), (3, 8));
    f.remove(&seen).unwrap();
    assert!(!f.there("scratch") && !f.there(REMOVED_SCRATCH));
}

#[test]
fn a_folder_with_many_files_goes_whole() {
    let f = Fixture::with_scratch();
    for n in 0..3_000 {
        f.write(&format!("scratch/many/{n}"), "x");
    }
    let seen = f.offer();
    assert_eq!(seen.files, 3_002);
    f.remove(&seen).unwrap();
    assert!(!f.there(REMOVED_SCRATCH));
}

/// Links in it go as links, and one in its own place is refused.
#[test]
fn nothing_goes_through_a_link() {
    let f = Fixture::with_scratch();
    let secret = f.secret();
    symlink(&secret, f.folder.join("scratch/folder")).unwrap();
    symlink(f.login(), f.folder.join("scratch/deep/file")).unwrap();
    symlink("../designs", f.folder.join("scratch/near")).unwrap();
    fs::hard_link(f.login(), f.folder.join("scratch/hard")).unwrap();
    let before = all(&secret);
    f.remove(&f.offer()).unwrap();
    assert!(!f.there(REMOVED_SCRATCH));
    assert_eq!(all(&secret), before);
    assert!(f.there("designs/scratch/a.html"));
    for place in [SCRATCH, REMOVED_SCRATCH] {
        symlink(&secret, f.folder.join(place)).unwrap();
        let refused = f.open().scratch().unwrap_err();
        let link = matches!(&refused, ScratchRefusal::Refused { why: Refusal::Link, .. });
        assert!(link, "{place}: {refused}");
        fs::remove_file(f.folder.join(place)).unwrap();
    }
    assert_eq!(all(&secret), before);
}

#[test]
fn more_or_other_files_than_the_user_saw_stay() {
    let f = Fixture::with_scratch();
    let seen = f.offer();
    let path = f.folder.join(SCRATCH);
    f.write("scratch/new", "");
    assert_eq!(f.remove(&seen).unwrap_err(), ScratchRefusal::Changed);
    assert!(f.there("scratch/new") && !f.there(REMOVED_SCRATCH), "it's back");
    fs::remove_file(path.join("new")).unwrap();
    f.write("scratch/one", "123456");
    assert_eq!(f.remove(&seen).unwrap_err(), ScratchRefusal::Changed);
    // Another folder with the very same files.
    fs::rename(&path, f.folder.join("old")).unwrap();
    f.write("scratch/one", "12345");
    f.write("scratch/deep/er/two", "678");
    assert_eq!(f.remove(&seen).unwrap_err(), ScratchRefusal::Changed);
    assert!(f.there("scratch/one"));
}

#[test]
fn a_folder_too_deep_is_refused_before_anything_goes() {
    let f = Fixture::with_scratch();
    let deep = vec!["d"; DEPTH + 1].join("/");
    fs::create_dir_all(f.folder.join(SCRATCH).join(deep)).unwrap();
    let refused = f.open().scratch().unwrap_err();
    let too_deep = matches!(
        &refused,
        ScratchRefusal::Refused {
            why: Refusal::TooDeep { .. },
            ..
        }
    );
    assert!(too_deep, "{refused}");
    assert!(f.there("scratch/one"));
}

/// Git would pick it up under the new name.
#[test]
fn nothing_moves_where_git_would_see_it() {
    let f = Fixture::with_scratch();
    let seen = f.offer();
    fs::write(f.source.join(".gitignore"), "/.piton/.local/work/P-1/scratch\n").unwrap();
    let refused = f.remove(&seen).unwrap_err();
    assert!(matches!(&refused, ScratchRefusal::Exposed(_)), "{refused}");
    assert!(f.there("scratch/one") && !f.there(REMOVED_SCRATCH));
}

/// The daemon ends, or a file can't be removed: the rest is offered, and a new `scratch/` waits for its own turn.
#[test]
fn what_a_stopped_removal_left_is_offered_next() {
    let f = Fixture::with_scratch();
    drop(f.aside(&f.offer()).unwrap().unwrap());
    f.write("scratch/later", "1");
    let rest = f.offer();
    assert_eq!((rest.files, rest.bytes), (2, 8));
    // Not put back over the new one.
    f.aside(&rest).unwrap().unwrap().put_back().unwrap();
    assert!(f.there("scratch/later") && f.there(REMOVED_SCRATCH));

    let locked = f.folder.join(REMOVED_SCRATCH).join("one");
    let flags = |flag: &str| {
        let changed = std::process::Command::new("/usr/bin/chflags")
            .arg(flag)
            .arg(&locked)
            .status();
        assert!(changed.unwrap().success());
    };
    flags("uchg");
    let stopped = f.remove(&rest).unwrap_err();
    flags("nouchg");
    assert!(matches!(&stopped, ScratchRefusal::Stopped { .. }), "{stopped}");
    f.remove(&f.offer()).unwrap();
    assert_eq!(f.offer().files, 1, "the new one");
    assert!(f.there("scratch/later"));
}

// An agent that acts between two steps

#[test]
fn another_folder_put_there_before_the_move_goes_back() {
    let f = Fixture::with_scratch();
    let scratch = f.folder.join(SCRATCH);
    let moved = f.remove_while(
        |step| step == Step::Found,
        || {
            fs::rename(&scratch, f.folder.join("old")).unwrap();
            fs::rename(f.folder.join("designs"), &scratch).unwrap();
        },
    );
    assert_eq!(moved.unwrap_err(), ScratchRefusal::Changed);
    assert!(f.there("scratch/scratch/a.html") && f.there("old/one"));

    // A link there is moved back as one.
    let f = Fixture::with_scratch();
    let scratch = f.folder.join(SCRATCH);
    let moved = f.remove_while(
        |step| step == Step::Found,
        || {
            fs::rename(&scratch, f.folder.join("old")).unwrap();
            symlink(f.secret(), &scratch).unwrap();
        },
    );
    let refused = moved.unwrap_err();
    let link = matches!(&refused, ScratchRefusal::Refused { why: Refusal::Link, .. });
    assert!(link, "{refused}");
    assert!(scratch.is_symlink() && f.login().exists() && f.there("old/one"));
}

/// A place that's taken, for the move and for the way back: nothing is replaced, and the message says where the files are.
#[test]
fn a_taken_name_is_never_replaced() {
    let f = Fixture::with_scratch();
    let moved = f.remove_while(|step| step == Step::Found, || f.write(REMOVED_SCRATCH, "taken"));
    let refused = moved.unwrap_err();
    assert!(matches!(&refused, ScratchRefusal::NotMoved { .. }), "{refused}");
    assert_eq!(fs::read(f.folder.join(REMOVED_SCRATCH)).unwrap(), b"taken");
    assert!(f.there("scratch/one") && f.there("scratch/deep/er/two"));

    let f = Fixture::with_scratch();
    let moved = f.remove_while(
        |step| step == Step::Moved,
        || {
            f.write("scratch/later", "1");
            f.write(".removed-scratch/added", "1");
        },
    );
    let refused = moved.unwrap_err();
    assert!(matches!(&refused, ScratchRefusal::NotBack { .. }), "{refused}");
    assert!(refused.to_string().contains(REMOVED_SCRATCH), "{refused}");
    assert!(f.there("scratch/later") && f.there(".removed-scratch/one") && f.there(".removed-scratch/added"));
}

#[test]
fn what_is_added_after_the_look_stays() {
    for (when, added, stays, why) in [
        (Step::Found, SCRATCH, SCRATCH, "changed since you looked"),
        (Step::Moved, REMOVED_SCRATCH, SCRATCH, "changed since you looked"),
    ] {
        let f = Fixture::with_scratch();
        let removed = f.remove_while(|step| step == when, || f.write(&format!("{added}/deep/new"), "new"));
        let refused = removed.unwrap_err().to_string();
        assert!(refused.contains(why), "{when:?}: {refused}");
        assert_eq!(
            fs::read(f.folder.join(stays).join("deep/new")).unwrap(),
            b"new",
            "{when:?}"
        );
    }
}

#[test]
fn a_folder_exchanged_for_a_link_while_its_removed_stops_it() {
    let f = Fixture::with_scratch();
    let deep = f.folder.join(REMOVED_SCRATCH).join("deep");
    let removed = f.remove_while(
        |step| matches!(step, Step::Entering { name } if name == "deep"),
        || {
            fs::rename(&deep, f.folder.join("old")).unwrap();
            symlink(f.secret(), &deep).unwrap();
        },
    );
    let refused = removed.unwrap_err();
    assert!(matches!(&refused, ScratchRefusal::Stopped { .. }), "{refused}");
    assert!(f.login().exists() && f.there("old/er/two"));
}

/// The work folder itself is exchanged once the removal has it: what's in the new one isn't touched.
#[test]
fn a_work_folder_exchanged_meanwhile_keeps_its_files() {
    let f = Fixture::with_scratch();
    let away = f.folder.with_file_name("away");
    let removed = f.remove_while(
        |step| step == Step::Counted,
        || {
            fs::rename(&f.folder, &away).unwrap();
            f.write(".removed-scratch/one", "another");
            f.write("plan.md", "another");
        },
    );
    removed.unwrap();
    assert!(f.there(".removed-scratch/one") && f.there("plan.md"));
    assert!(!away.join(REMOVED_SCRATCH).exists() && away.join("plan.md").exists());
}

/// A thread exchanges `scratch`, or a folder in it, for a link to a login's folder all the time. Beside it, a careless removal by
/// the path loses the login, which shows that the attack works.
#[test]
fn a_removal_stays_in_the_folder_while_links_come_and_go() {
    for inside in ["scratch", "scratch/deep"] {
        let f = Fixture::with_scratch();
        let secret = f.disk.root.join("closed");
        let (real, aside) = (f.folder.join(inside), f.folder.join("aside"));
        let login = secret.join("er/two");
        fs::create_dir_all(login.parent().unwrap()).unwrap();
        fs::write(&login, "the login").unwrap();
        let over = AtomicBool::new(false);
        let lost = std::thread::scope(|scope| {
            scope.spawn(|| {
                while !over.load(Ordering::Relaxed) {
                    // The removal took it, or this thread's last step failed: an honest one again.
                    let _ = fs::remove_dir_all(&aside);
                    let _ = fs::create_dir_all(real.join("er"));
                    let _ = fs::write(real.join("er/mine"), "mine");
                    let _ = fs::rename(&real, &aside);
                    let _ = symlink(&secret, &real);
                    std::thread::yield_now();
                    let _ = fs::remove_file(&real);
                    let _ = fs::rename(&aside, &real);
                }
            });
            let until = Instant::now() + Duration::from_millis(700);
            let (mut looks, mut kept) = (0, true);
            while Instant::now() < until {
                if let Ok(Some(seen)) = f.open().scratch() {
                    looks += 1;
                    let _ = f.remove(&seen);
                }
                kept &= login.exists();
            }
            let until = Instant::now() + Duration::from_secs(20);
            while login.exists() && Instant::now() < until {
                let _ = fs::remove_file(real.join("er/two"));
            }
            over.store(true, Ordering::Relaxed);
            assert!(kept, "{inside}: the login is gone");
            assert!(looks > 0, "{inside}: nothing was ever removed");
            !login.exists()
        });
        assert!(
            lost,
            "{inside}: the careless removal never fell for it, so this proved nothing"
        );
    }
}

/// What the remover did, printed as one line of JSON.
#[derive(Default, serde::Serialize)]
struct Report {
    passes: usize,
    removed: usize,
    refused: BTreeMap<String, usize>,
}

#[test]
#[ignore = "run by tests/e2e/work-files.mjs, beside a sandboxed session"]
fn remover_for_the_host_suite() {
    let asked: Asked = serde_json::from_str(&std::env::var("PITON_TEST_WORK_FILES").unwrap()).unwrap();
    let paths = Paths {
        home: crate::config::home(),
        global: asked.config.clone(),
    };
    let env: Env = std::env::vars().collect();
    let place = CheckoutPlace::kept_source(&asked.source).unwrap();
    let folder = WorkPath::parse(&asked.folder).unwrap();
    let until = Instant::now() + Duration::from_millis(asked.millis);
    let mut report = Report::default();
    while Instant::now() < until {
        report.passes += 1;
        let pass = || -> std::result::Result<bool, String> {
            let opened = WorkFolder::open(&place, &folder, &paths, &env, Limits::WORK_FOLDER);
            let opened = opened.map_err(|e| e.to_string())?;
            let Some(seen) = opened.scratch().map_err(|e| e.to_string())? else {
                return Ok(false);
            };
            match opened.set_scratch_aside(&place, &seen).map_err(|e| e.to_string())? {
                Some(aside) => aside.remove().map(|()| true).map_err(|e| e.to_string()),
                None => Ok(false),
            }
        };
        match pass() {
            Ok(removed) => report.removed += usize::from(removed),
            Err(why) => *report.refused.entry(why).or_default() += 1,
        }
    }
    println!("REPORT {}", serde_json::to_string(&report).unwrap());
}
