//! Copies with real files and a real database: what's in one, that it fits together while the daemon writes, which stay, and
//! that a failure leaves the earlier ones.

use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

use rusqlite::Connection;

use super::*;
use crate::{
    state::State,
    work_files::{ContentId, Contents},
};

/// A state folder with a database, and a folder for its copies on the same disk.
struct Host {
    dir: tempfile::TempDir,
    state: State,
    backups: Backups,
}

fn day(text: &str) -> Date {
    text.parse().unwrap()
}

impl Host {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let state_dir = dir.path().join("state");
        let state = State::open(&state_dir.join(state::FILE)).unwrap();
        let host = Self {
            backups: Backups::new(&state_dir, &state.host_id().unwrap()),
            dir,
            state,
        };
        std::fs::create_dir(host.folder()).unwrap();
        host.sql(
            "INSERT INTO projects (id, scope, name) VALUES (1, 1, 'p');
             INSERT INTO items (id, project, number, kind, title, state, rank, created_at, updated_at)
             VALUES (1, 1, 7, 'task', 'Fix', 'in_progress', 'n', 1, 1);
             INSERT INTO attempts (id, item, project, number, stage, started_at) VALUES (1, 1, 1, 1, 'planning', 1);",
        );
        host
    }

    fn state_dir(&self) -> PathBuf {
        self.dir.path().join("state")
    }

    fn folder(&self) -> PathBuf {
        self.dir.path().join("chosen")
    }

    /// The daemon's own writes come from another connection than the copy, as this one's do.
    fn sql(&self, text: &str) {
        let conn = Connection::open(self.state_dir().join(state::FILE)).unwrap();
        conn.busy_timeout(std::time::Duration::from_secs(5)).unwrap();
        conn.execute_batch(text).unwrap();
    }

    /// Has the item's file at `path` be `content`, whose kept copy is written only when `kept`.
    fn file(&self, path: &str, content: &[u8], kept: bool) -> ContentId {
        let id = ContentId::of(content);
        if kept {
            Contents::new(&self.state_dir()).put(&id, content).unwrap();
        }
        self.sql(&format!(
            "INSERT OR REPLACE INTO item_files (item, project, attempt, path, content, size, at) VALUES (1, 1, 1, '{path}', '{}', {}, 1)",
            id.as_str(),
            content.len()
        ));
        id
    }

    fn write(&self, at: &str, text: &str) {
        let path = self.state_dir().join(at);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn copy(&self, of: &str) -> PathBuf {
        self.backups.own(&self.folder()).join(of)
    }

    fn days(&self) -> Vec<String> {
        let days = self.backups.days(&self.folder()).unwrap();
        days.iter().map(Date::to_string).collect()
    }
}

#[test]
fn a_copy_has_the_database_and_the_files_beside_it_and_nothing_else() {
    let host = Host::new();
    let image = host.file("a.png", b"\x00image", true);
    host.write("chats/3/memory.md", "- Keyboard first\n");
    host.write("chats/3/memory.md.new", "half");
    host.write("previews/ab/0.html", "<p>");
    host.write("attachments/k/i1", "png");
    host.write("search.db", "made again");
    let made = host.backups.make(&host.folder(), day("2027-01-02")).unwrap();
    assert_eq!(made, Made { lost: 0 });
    let copy = host.copy("2027-01-02");
    let names = |folder: &Path| {
        let mut names: Vec<String> = std::fs::read_dir(folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    };
    assert_eq!(
        names(&copy),
        ["attachments", "chats", "piton.db", "previews", "work-files"]
    );
    assert_eq!(names(&copy.join("chats/3")), ["memory.md"]);
    assert_eq!(
        std::fs::read(copy.join("work-files").join(image.as_str())).unwrap(),
        b"\x00image"
    );
    assert_eq!(std::fs::read(copy.join("attachments/k/i1")).unwrap(), b"png");
    assert_eq!(
        State::open(&copy.join("piton.db")).unwrap().host_id().unwrap(),
        host.state.host_id().unwrap()
    );
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&host.folder().join(NAME)), 0o700);
    assert_eq!(mode(&copy), 0o700);
}

/// The daemon goes on writing: a copy is one moment of the database, and the files it names are there.
#[test]
fn a_copy_fits_together_while_everything_changes() {
    let host = Host::new();
    host.sql("CREATE TABLE pairs (a INTEGER, b INTEGER); INSERT INTO pairs VALUES (0, 0);");
    host.file("a.png", b"0", true);
    let over = std::sync::atomic::AtomicBool::new(false);
    let daemon = Connection::open(host.state_dir().join(state::FILE)).unwrap();
    std::thread::scope(|scope| {
        let over = &over;
        scope.spawn(move || {
            let mut n = 0;
            while !over.load(std::sync::atomic::Ordering::Relaxed) {
                n += 1;
                daemon
                    .execute_batch(&format!(
                        "INSERT INTO pairs VALUES ({n}, {n}); UPDATE pairs SET a = {n}, b = {n};"
                    ))
                    .unwrap();
            }
        });
        for n in 1..=5 {
            let of = day(&format!("2027-01-0{n}"));
            assert_eq!(host.backups.make(&host.folder(), of).unwrap(), Made { lost: 0 });
            let copy = Connection::open(host.copy(&of.to_string()).join("piton.db")).unwrap();
            let torn: i64 = copy
                .query_row("SELECT count(*) FROM pairs WHERE a <> b", [], |row| row.get(0))
                .unwrap();
            assert_eq!(torn, 0);
        }
        over.store(true, std::sync::atomic::Ordering::Relaxed);
    });
}

/// A content that's replaced between the copy of the database and that of the files: both are copied once more.
#[test]
fn a_file_replaced_meanwhile_is_copied_with_the_next_try() {
    let host = Host::new();
    let old = host.file("a.png", b"old", true);
    let to = host.folder().join("copy");
    let mut rounds = 0;
    let made = host.backups.fill(&to, None, || {
        rounds += 1;
        if rounds == 1 {
            host.file("a.png", b"new", true);
            Contents::new(&host.state_dir()).remove(&old);
        }
    });
    assert_eq!((made.unwrap(), rounds), (Made { lost: 0 }, 2));
    let named = state::check_copy(&to.join(state::FILE)).unwrap().contents;
    assert_eq!(named, [ContentId::of(b"new")]);
    assert_eq!(
        std::fs::read(to.join(CONTENTS).join(named[0].as_str())).unwrap(),
        b"new"
    );
}

/// One that's gone for good doesn't end the backups of everything else.
#[test]
fn what_the_state_folder_lost_is_counted() {
    let host = Host::new();
    host.file("a.png", b"gone", false);
    host.file("b.png", b"here", true);
    host.sql("INSERT INTO drafts (key, text, target, updated_at, images) VALUES ('k', '[]', '{}', 1, '[{\"id\": \"i1\"}, {\"id\": \"i2\"}]')");
    host.write("attachments/k/i1", "png");
    let made = host.backups.make(&host.folder(), day("2027-01-02")).unwrap();
    assert_eq!(made, Made { lost: 2 });
    assert_eq!(host.days(), ["2027-01-02"]);
}

#[test]
fn a_content_takes_its_room_once() {
    let host = Host::new();
    let image = host.file("a.png", b"image", true);
    for of in ["2027-01-02", "2027-01-03"] {
        host.backups.make(&host.folder(), day(of)).unwrap();
    }
    let inode = |of: &str| {
        std::fs::metadata(host.copy(of).join(CONTENTS).join(image.as_str()))
            .unwrap()
            .ino()
    };
    assert_eq!(inode("2027-01-02"), inode("2027-01-03"));
    // The older one goes, and the other still has it.
    std::fs::remove_dir_all(host.copy("2027-01-02")).unwrap();
    assert_eq!(
        std::fs::read(host.copy("2027-01-03").join(CONTENTS).join(image.as_str())).unwrap(),
        b"image"
    );
}

#[test]
fn a_week_of_days_and_five_weeks_stay() {
    let first = day("2026-11-02");
    let every: Vec<Date> = first.series(jiff::Span::new().days(1)).take(60).collect();
    // One after the other, as the days go by.
    let mut days: Vec<Date> = Vec::new();
    for day in &every {
        days.push(*day);
        days = staying(&days).into_iter().collect();
    }
    let days: Vec<String> = days.iter().map(Date::to_string).collect();
    assert_eq!(
        days,
        [
            "2026-12-06",
            "2026-12-13",
            "2026-12-20",
            "2026-12-25",
            "2026-12-26",
            "2026-12-27",
            "2026-12-28",
            "2026-12-29",
            "2026-12-30",
            "2026-12-31",
        ]
    );
    // After two months without any, the new one takes the place of none of the last week.
    let mut later: Vec<Date> = staying(&every).into_iter().collect();
    later.push(day("2027-03-01"));
    let staying = staying(&later);
    assert!(
        staying.contains(&day("2027-03-01"))
            && staying.contains(&day("2026-12-26"))
            && staying.contains(&day("2026-12-13"))
    );
}

#[test]
fn a_failure_leaves_the_earlier_copies_and_makes_no_folder() {
    let host = Host::new();
    let folder = host.folder();
    for n in 1..=8 {
        host.backups.make(&folder, day(&format!("2027-01-0{n}"))).unwrap();
    }
    let before = host.days();
    let today = day("2027-01-09");

    // The disk isn't connected.
    let away = host.dir.path().join("away");
    std::fs::rename(&folder, &away).unwrap();
    assert!(matches!(host.backups.make(&folder, today), Err(BackupError::NoFolder)));
    assert!(!folder.exists());
    // Nobody can tell whether it has copies.
    assert!(matches!(host.backups.days(&folder), Err(BackupError::NoFolder)));
    std::fs::rename(&away, &folder).unwrap();

    // It can't be written.
    let own = host.copy("");
    std::fs::set_permissions(&own, std::fs::Permissions::from_mode(0o500)).unwrap();
    assert!(matches!(
        host.backups.make(&folder, today),
        Err(BackupError::NotAllowed { .. })
    ));
    std::fs::set_permissions(&own, std::fs::Permissions::from_mode(0o700)).unwrap();

    // The database is damaged.
    let database = host.state_dir().join("piton.db");
    let other = Backups::new(&host.dir.path().join("broken"), &host.state.host_id().unwrap());
    std::fs::create_dir(host.dir.path().join("broken")).unwrap();
    state::export(&database, &host.dir.path().join("broken/piton.db")).unwrap();
    let mut bytes = std::fs::read(host.dir.path().join("broken/piton.db")).unwrap();
    let middle = bytes.len() / 2;
    bytes[4096..middle].fill(0xff);
    std::fs::write(host.dir.path().join("broken/piton.db"), bytes).unwrap();
    assert!(matches!(other.make(&folder, today), Err(BackupError::State(_))));

    assert_eq!(host.days(), before);
    assert!(!host.copy(UNFINISHED).exists());
    assert!(matches!(
        host.backups.make(Path::new("Backups"), today),
        Err(BackupError::NotAbsolute)
    ));
}

/// What a daemon that was stopped in the middle left isn't a copy, and the next one starts anew.
#[test]
fn an_unfinished_copy_is_none() {
    let host = Host::new();
    host.backups.make(&host.folder(), day("2027-01-02")).unwrap();
    std::fs::create_dir(host.copy(UNFINISHED)).unwrap();
    std::fs::write(host.copy(UNFINISHED).join("piton.db"), "half").unwrap();
    std::fs::write(host.copy("notes.txt"), "the user's own").unwrap();
    assert_eq!(host.days(), ["2027-01-02"]);
    host.backups.make(&host.folder(), day("2027-01-03")).unwrap();
    assert_eq!(host.days(), ["2027-01-02", "2027-01-03"]);
    assert!(!host.copy(UNFINISHED).exists() && host.copy("notes.txt").exists());
}

#[test]
fn two_hosts_share_a_folder() {
    let (one, two) = (Host::new(), Host::new());
    for n in 1..=8 {
        let of = day(&format!("2027-01-0{n}"));
        one.backups.make(&one.folder(), of).unwrap();
        if n == 1 {
            two.backups.make(&one.folder(), of).unwrap();
        }
    }
    assert_eq!(two.backups.days(&one.folder()).unwrap(), [day("2027-01-01")]);
}

/// Copies must be under the name the sandbox closes.
#[test]
fn a_link_isnt_followed_to_another_name() {
    let host = Host::new();
    let elsewhere = host.dir.path().join("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    symlink(&elsewhere, host.folder().join(NAME)).unwrap();
    let refused = host.backups.make(&host.folder(), day("2027-01-02"));
    assert!(matches!(refused, Err(BackupError::NotAFolder { .. })));
    assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);
}

#[test]
fn the_name_is_known_anywhere_and_in_any_case() {
    let regex = regex_lite::Regex::new(NAME_REGEX).unwrap();
    for (path, held) in [
        ("/Volumes/X/piton-backups", true),
        ("/Volumes/X/Piton-Backups/h/2027-01-02/piton.db", true),
        ("/h/p/piton-backups-old/x", false),
        ("/h/p/my-piton-backups", false),
        ("/h/p/piton-backups.md", false),
    ] {
        assert_eq!(holds(Path::new(path)), held, "{path}");
        assert_eq!(regex.is_match(path), held, "{path}");
    }
}
