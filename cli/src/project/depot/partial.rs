//! Giving a partial clone the content it lacks. Git in such a clone downloads a file's version when it's needed, which takes
//! a login nothing the daemon runs there has. So the versions the daemon's own steps need are given from the depot first.

use std::{io::Write, path::Path, process::Stdio};

use super::{Bringing, Depot, Given, Tags, output, refspec};
use crate::{
    launch::Env,
    project::{
        git,
        update::{Fed, GitRunner},
    },
};

/// Whether `clone` was made without some of its objects.
pub fn is_partial(clone: &Path) -> bool {
    let settings = r"^(extensions\.partialclone|remote\..*\.promisor)$";
    git::read(clone, &["config", "--get-regexp", settings]).is_ok()
}

impl Depot {
    /// [`Self::complete`] for a checkout by itself.
    pub fn complete_checkout(
        &self,
        runner: &dyn crate::project::update::GitRunner,
        checkout: &Path,
        target: &str,
    ) -> Result<(), String> {
        let silence = crate::project::remote::SILENCE;
        self.complete(
            &Bringing {
                runner,
                checkout,
                silence,
            },
            target,
        )
    }

    /// Gives a partial clone the objects of `target` and of its `HEAD` that it lacks. What the depot has none of, such as
    /// a commit that was never pushed, stays missing.
    pub fn complete(&self, with: &Bringing<'_>, target: &str) -> Result<(), String> {
        if !is_partial(with.checkout) {
            return Ok(());
        }
        let lacks = |commit: &str| -> Result<Vec<String>, String> {
            let args = ["rev-list", "--objects", "--missing=print", "--no-walk", commit];
            let listed = git::read(with.checkout, &args)?;
            Ok(listed
                .lines()
                .filter_map(|line| line.strip_prefix('?'))
                .map(str::to_string)
                .collect())
        };
        let mut given = std::collections::HashSet::new();
        // In rounds: what a missing folder has shows only once it's there.
        loop {
            let needed = lacks(target)?;
            let mut lacking = needed.clone();
            // One that has no commit yet lacks nothing there.
            lacking.extend(lacks("HEAD").unwrap_or_default());
            lacking.sort();
            lacking.dedup();
            // `<object> <type> <size>`, or `<object> missing`.
            let known = self.fed(&["cat-file", "--batch-check"], &lacking.join("\n"))?;
            let have: Vec<String> = known
                .lines()
                .filter(|line| !line.ends_with(" missing"))
                .filter_map(|line| line.split(' ').next())
                .filter(|object| !given.contains(*object))
                .map(str::to_string)
                .collect();
            if have.is_empty() {
                return match needed.first() {
                    None => Ok(()),
                    Some(object) => Err(format!(
                        "{object}, which {target} needs, couldn't be given to the checkout"
                    )),
                };
            }
            self.give_objects(with, &have)?;
            given.extend(have);
        }
    }

    /// Gives a partial clone what the commits of `target` that are new to it have and it lacks. Needed when it was made
    /// without folders: Git there then can't tell that a file it lacks is one it left out, and refuses the commits.
    pub fn complete_new_commits(&self, with: &Bringing<'_>, target: &str) -> Result<(), String> {
        let lacks = |objects: &str| -> Result<Vec<String>, String> {
            let said = git::feed(with.checkout, &["cat-file", "--batch-check"], objects.as_bytes())?;
            let said = String::from_utf8_lossy(&said);
            let missing = said.lines().filter_map(|line| line.strip_suffix(" missing"));
            Ok(missing.map(str::to_string).collect())
        };
        let mut history = vec!["rev-list", target];
        if let Tags::All = self.tags {
            history.push("--tags");
        }
        let new = lacks(&format!("{}\n", self.local(&history)?))?;
        if new.is_empty() {
            return Ok(());
        }
        let listed = self.fed(
            &["rev-list", "--objects", "--no-object-names", "--no-walk", "--stdin"],
            &new.join("\n"),
        )?;
        match lacks(&format!("{listed}\n"))? {
            none if none.is_empty() => Ok(()),
            lacking => self.give_objects(with, &lacking),
        }
    }

    /// Gives a partial clone's `repository` these refs: those whose object it has already are only set there. Git 2.54,
    /// which Apple ships, never ends a push of nothing but objects that came with the clone's own fetches.
    pub(super) fn send_to_partial(
        &self,
        runner: &dyn GitRunner,
        repository: &Path,
        refs: Vec<Given>,
    ) -> Result<(), String> {
        let mut each = Vec::new();
        for given in refs {
            match given {
                Given::Ref { .. } => each.push(given),
                Given::Below(place) => {
                    let listed = self.local(&["for-each-ref", "--format=%(objectname) %(refname)", place])?;
                    let listed = listed.lines().filter_map(|line| line.split_once(' '));
                    each.extend(listed.map(|(object, name)| Given::Ref {
                        object: object.into(),
                        name: name.into(),
                        replaces: true,
                    }));
                }
            }
        }
        // In the sandbox, as its settings may be an agent's. A submodule's folder in the checkout may be gone, so Git is told
        // to look at the repository alone.
        let fed = |args: &[&str], input: &str| {
            let alone: &[&str] = match repository.join(".git").exists() {
                true => &[],
                false => &["--git-dir=.", "--work-tree=."],
            };
            let input = unlinked(&self.repository.with_file_name("input"), input).map_err(|e| e.to_string())?;
            runner.fed(repository, &[alone, args].concat(), Fed::input(input))
        };
        let object = |given: &Given| match given {
            Given::Ref { object, .. } => format!("{object}\n"),
            Given::Below(_) => String::new(),
        };
        let asked: String = each.iter().map(object).collect();
        // A Git that doesn't know the option yet is given everything, as a whole clone is.
        let said = fed(&["--no-lazy-fetch", "cat-file", "--batch-check"], &asked).unwrap_or_default();
        let there: std::collections::HashSet<String> = said
            .lines()
            .filter(|line| !line.ends_with(" missing"))
            .filter_map(|line| Some(format!("{}\n", line.split(' ').next()?)))
            .collect();
        let (there, lacking): (Vec<Given>, Vec<Given>) =
            each.into_iter().partition(|given| there.contains(&object(given)));
        let lacking: Vec<String> = lacking.iter().map(refspec).collect();
        // So many that they fit on a command line.
        for some in lacking.chunks(1_000) {
            self.push_into(runner, repository, some)?;
        }
        let set: String = there
            .iter()
            .map(|given| match given {
                Given::Ref {
                    object,
                    name,
                    replaces: true,
                } => format!("update {name} {object}\n"),
                Given::Ref {
                    object,
                    name,
                    replaces: false,
                } => format!("create {name} {object}\n"),
                Given::Below(_) => String::new(),
            })
            .collect();
        match set.is_empty() {
            true => Ok(()),
            false => fed(&["update-ref", "--stdin"], &set).map(drop),
        }
    }

    fn give_objects(&self, with: &Bringing<'_>, have: &[String]) -> Result<(), String> {
        let pack = self.repository.with_file_name("content.pack");
        let gave = (|| {
            let into = std::fs::File::create(&pack).map_err(|e| e.to_string())?;
            self.fed_into(
                &["pack-objects", "-q", "--stdout"],
                &have.join("\n"),
                Stdio::from(into),
                &self.env,
            )?;
            let content = std::fs::File::open(&pack).map_err(|e| e.to_string())?;
            // Marked as the remote's: what they name may be missing, and the user's own fetch fails on a pack that isn't.
            with.runner
                .fed(
                    with.checkout,
                    &["index-pack", "--stdin", "--promisor=piton"],
                    Fed::input(content),
                )
                .map(drop)
        })();
        let _ = std::fs::remove_file(&pack);
        gave
    }

    /// `git <args>` in the depot with `input` on its stdin: its stdout.
    pub(super) fn fed(&self, args: &[&str], input: &str) -> Result<String, String> {
        self.fed_with(args, input, &self.env)
    }

    /// The same with `env`.
    pub(super) fn fed_with(&self, args: &[&str], input: &str, env: &Env) -> Result<String, String> {
        self.fed_into(args, input, Stdio::piped(), env)
    }

    fn fed_into(&self, args: &[&str], input: &str, stdout: Stdio, env: &Env) -> Result<String, String> {
        // From a file: a command that prints while it still reads would wait for us to read.
        let list = unlinked(&self.repository.with_file_name("input"), input).map_err(|e| e.to_string())?;
        let mut command = self.command(args, env);
        command.stdin(list).stdout(stdout);
        output(command)
    }
}

/// A file with `text`, to be read from its start, that's gone once it's closed.
pub(super) fn unlinked(path: &Path, text: &str) -> std::io::Result<std::fs::File> {
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)?;
    std::fs::remove_file(path)?;
    file.write_all(text.as_bytes())?;
    // A list of lines needs its last one ended; one of names ending in NUL doesn't.
    if !text.ends_with(['\n', '\0']) {
        file.write_all(b"\n")?;
    }
    std::io::Seek::rewind(&mut file)?;
    Ok(file)
}
