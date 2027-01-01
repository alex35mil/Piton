//! Pushing a clone's branch to the remote with the user's login: exactly the commit that was approved, to exactly one
//! branch, never forced. The project's own hook before a push runs first, in the clone, without the login.

use std::{io::Read, path::Path};

use sha2::{Digest, Sha256};

use super::{
    Address, Bringing, Depot, Failed, Operation,
    large_files::{POINTER_LIMIT, Pointer},
    partial,
};
use crate::project::{
    remote::{ATTEMPTS, Failure, PAUSE, SILENCE},
    update::{Fed, GitRunner, Sha},
};

/// A push that reached the remote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pushed {
    /// Whether the remote had the commit already, so nothing was sent.
    pub already: bool,
    /// Why the clone's record of the remote's branch couldn't be updated: its work still looks unpushed there.
    pub not_recorded: Option<String>,
}

/// Why nothing was pushed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PushRefusal {
    #[error("{branch:?} can't be a branch's name")]
    Name { branch: String },
    #[error(
        "origin has several addresses to push to, and Piton pushes to one only. Set one with `git remote set-url --push`. \
         Piton then asks you to confirm the changed address"
    )]
    Several,
    /// The clone's branch isn't at the approved commit any more.
    #[error("{branch} is at {found} by now, not at {approved}, which was approved")]
    Moved {
        branch: String,
        approved: String,
        found: String,
    },
    /// The project's `pre-push` hook said no.
    #[error("the project's pre-push hook stopped the push: {said}")]
    Hook { said: String },
    #[error("the remote's {branch} has commits this one lacks: take them in first")]
    Behind { branch: String },
    #[error("the connection to {host} failed, tried {attempts} times: {reason}")]
    Connection {
        host: String,
        attempts: u32,
        reason: String,
    },
    #[error("{said}. {advice}")]
    Authentication { said: String, advice: String },
    #[error("{said}")]
    Failed { said: String },
}

/// Where a push goes.
struct Destination<'a> {
    depot: &'a Depot,
    address: &'a Address,
}

/// The destination's name for Git LFS.
const UPLOAD: &str = "piton-upload";
const UPLOAD_URL: &str = "remote.piton-upload.url";

/// The commit with the pointers that are uploaded.
const LARGE: &str = "refs/piton/large";

/// The branch as the clone has it, while it's here.
const TAKEN: &str = "refs/piton/push";

/// Pushes `clone`'s `branch`, which has to be at `commit`, to the project's remote.
pub fn push(
    runner: &dyn GitRunner,
    depot: &Depot,
    clone: &Path,
    branch: &str,
    commit: &Sha,
) -> Result<Pushed, PushRefusal> {
    if branch.starts_with('-')
        || depot
            .local(&["check-ref-format", &format!("refs/heads/{branch}")])
            .is_err()
    {
        return Err(PushRefusal::Name { branch: branch.into() });
    }
    let [address] = depot.push.as_slice() else {
        return Err(PushRefusal::Several);
    };
    let to = Destination { depot, address };
    let with = Bringing {
        runner,
        checkout: clone,
        silence: SILENCE,
    };
    let mut failures = 0;
    // Whether any attempt got as far as sending. Before that, the remote having the commit says nothing about this push.
    let mut sent = false;
    // The remote's commit the hook was told about: it runs again only for another one.
    let mut asked = None;
    let already = loop {
        let (failure, sending) = match to.attempt(&with, branch, commit, &mut asked) {
            Ok(Sent::Now) => break false,
            // Unless an earlier attempt sent it, and only its answer was lost.
            Ok(Sent::Before) => break !sent,
            Err(Stopped::Refused(refusal)) => return Err(refusal),
            Err(Stopped::Failed(failure)) => (failure, false),
            Err(Stopped::Sending(failure)) => (failure, true),
        };
        sent |= sending;
        match failure {
            Failure::Connection { host, reason } if failures + 1 < ATTEMPTS => {
                failures += 1;
                crate::log!(
                    "pushing {branch} of {}: the connection to {host} failed ({})",
                    clone.display(),
                    reason.replace('\n', " ")
                );
                std::thread::sleep(PAUSE);
            }
            Failure::Connection { host, reason } => {
                // The last one may have arrived too.
                if sent && to.has(&with, branch, commit) {
                    break false;
                }
                return Err(PushRefusal::Connection {
                    host,
                    attempts: ATTEMPTS,
                    reason,
                });
            }
            Failure::Authentication { host, stderr } => {
                let advice = depot.advice(&host, &stderr);
                return Err(PushRefusal::Authentication { said: stderr, advice });
            }
            // A connection that dropped may have been tried again below us (curl does): the second try is refused, since the
            // first arrived.
            Failure::Other { .. } if sending && to.has(&with, branch, commit) => break false,
            Failure::Other { stderr } => {
                let behind = ["non-fast-forward", "fetch first", "[rejected]"];
                return Err(match behind.iter().any(|says| stderr.contains(says)) {
                    true => PushRefusal::Behind { branch: branch.into() },
                    false => PushRefusal::Failed { said: stderr },
                });
            }
        }
    };
    let _ = depot.local(&["update-ref", "-d", TAKEN]);
    let recorded = depot.record(runner, clone, branch, commit.as_str());
    Ok(Pushed {
        already,
        not_recorded: recorded.err(),
    })
}

/// How an attempt ended well.
enum Sent {
    Now,
    /// The remote had it.
    Before,
}

enum Stopped {
    Refused(PushRefusal),
    /// Before anything was sent.
    Failed(Failure),
    /// The push itself failed: it may have arrived all the same.
    Sending(Failure),
}

impl From<Failed> for Stopped {
    fn from(failed: Failed) -> Self {
        Stopped::Failed(failed.into())
    }
}

impl From<String> for Stopped {
    fn from(stderr: String) -> Self {
        Stopped::Failed(Failure::Other { stderr })
    }
}

impl From<PushRefusal> for Stopped {
    fn from(refusal: PushRefusal) -> Self {
        Stopped::Refused(refusal)
    }
}

impl Destination<'_> {
    /// The commits the destination's branches are at, by name.
    fn tips(&self, with: &Bringing<'_>) -> Result<Vec<(String, String)>, Failed> {
        let end = with.runner.clone_end("upload-pack")?;
        let url = self.address.url();
        let args = ["--heads", "--", &url];
        let listed = with.remote(
            self.address.server(),
            self.depot
                .remote(self.address, "ls-remote", "--upload-pack", &end, &args),
        )?;
        let lines = listed.lines().filter_map(|line| line.split_once('\t'));
        Ok(lines
            .map(|(commit, name)| (name.to_string(), commit.to_string()))
            .collect())
    }

    /// Whether the destination's `branch` is at `commit`.
    fn has(&self, with: &Bringing<'_>, branch: &str, commit: &Sha) -> bool {
        let name = format!("refs/heads/{branch}");
        self.tips(with)
            .is_ok_and(|tips| tips.iter().any(|(at, tip)| *at == name && tip == commit.as_str()))
    }

    /// Takes the clone's branch into the depot; where it is.
    fn take(&self, with: &Bringing<'_>, branch: &str) -> Result<String, Stopped> {
        let depot = self.depot;
        let sends = with.runner.clone_end("upload-pack")?;
        // A partial clone can send only what the depot can't get from the remote.
        if partial::is_partial(with.checkout) {
            let all = ["+refs/heads/*:refs/remotes/origin/*".to_string()];
            with.remote(depot.server(), depot.fetch_refs(&sends, &all))?;
        }
        let branch = format!("+refs/heads/{branch}:{TAKEN}");
        depot.take(with.runner, with.checkout, &sends, &branch)?;
        Ok(depot.local(&["rev-parse", "--verify", TAKEN])?)
    }

    fn attempt(
        &self,
        with: &Bringing<'_>,
        branch: &str,
        commit: &Sha,
        asked: &mut Option<Option<String>>,
    ) -> Result<Sent, Stopped> {
        let depot = self.depot;
        let tips = self.tips(with)?;
        let name = format!("refs/heads/{branch}");
        let there = tips.iter().find(|(at, _)| *at == name).map(|(_, tip)| tip.clone());
        let moved = |found: String| PushRefusal::Moved {
            branch: branch.into(),
            approved: commit.to_string(),
            found,
        };
        // Also when the remote has it already: the clone's record is made from here, and its branch may have moved on.
        let found = self.take(with, branch)?;
        if found != commit.as_str() {
            return Err(moved(found).into());
        }
        if there.as_deref() == Some(commit.as_str()) {
            return Ok(Sent::Before);
        }
        if asked.as_ref() != Some(&there) {
            self.ask_hook(with, branch, commit, there.as_deref())?;
            *asked = Some(there);
            // The hook may have changed the branch.
            let found = self.take(with, branch)?;
            if found != commit.as_str() {
                return Err(moved(found).into());
            }
        }
        self.upload_large_files(with, branch, commit, &tips)?;
        let takes = with.runner.clone_end("receive-pack")?;
        let (url, refs) = (self.address.url(), format!("{commit}:{name}"));
        let args = [
            "--progress",
            "--no-follow-tags",
            "--recurse-submodules=no",
            "--",
            &url,
            &refs,
        ];
        let push = depot.remote(self.address, "push", "--receive-pack", &takes, &args);
        with.remote(self.address.server(), push)
            .map_err(|failed| Stopped::Sending(failed.into()))?;
        Ok(Sent::Now)
    }

    /// Runs the project's `pre-push` hook, if it has one, with what Git would tell it.
    fn ask_hook(&self, with: &Bringing<'_>, branch: &str, commit: &Sha, there: Option<&str>) -> Result<(), Stopped> {
        let none = "0".repeat(commit.as_str().len());
        let line = format!(
            "refs/heads/{branch} {commit} refs/heads/{branch} {}\n",
            there.unwrap_or(&none)
        );
        let input = super::partial::unlinked(&self.depot.repository.with_file_name("input"), &line)
            .map_err(|e| e.to_string())?;
        let url = self.address.url();
        let args = [
            "hook",
            "run",
            "--ignore-missing",
            "--to-stdin=/dev/stdin",
            "pre-push",
            "--",
            "origin",
            &url,
        ];
        match with.runner.fed(with.checkout, &args, Fed::input(input)) {
            Ok(_) => Ok(()),
            Err(said) => Err(PushRefusal::Hook { said }.into()),
        }
    }

    /// Uploads the large files the commits new to the destination name, before those commits. Refused when one is neither in
    /// the clone nor there: the branch would arrive broken.
    fn upload_large_files(
        &self,
        with: &Bringing<'_>,
        branch: &str,
        commit: &Sha,
        tips: &[(String, String)],
    ) -> Result<(), Stopped> {
        let depot = self.depot;
        let mut args = vec!["rev-list", "--objects", "--no-object-names", commit.as_str(), "--not"];
        args.extend(
            tips.iter()
                .map(|(_, tip)| tip.as_str())
                .filter(|tip| depot.has_commit(tip)),
        );
        let objects = depot.local(&args)?;
        let kinds = depot.fed(&["cat-file", "--batch-check"], &objects)?;
        // `<object> <type> <size>`
        let small: Vec<&str> = kinds
            .lines()
            .filter_map(|line| match line.split(' ').collect::<Vec<_>>()[..] {
                [blob, "blob", size] if size.parse::<u64>().is_ok_and(|size| size < POINTER_LIMIT) => Some(blob),
                _ => None,
            })
            .collect();
        let pointers = depot.pointers_in(&small)?;
        if pointers.is_empty() {
            return Ok(());
        }
        // Also when no checkout here uses Git LFS: the branch would arrive without its files.
        if !depot.has_git_lfs()? {
            let missing = "the commits name large files, and `git-lfs`, which uploads them, isn't installed";
            return Err(missing.to_string().into());
        }
        if !depot.large_files_sign_in(self.address) {
            // To a folder on this Mac: by the clone's own Git LFS, in its sandbox, since that folder may be an agent's.
            let url = format!("{UPLOAD_URL}={}", self.address.url());
            let name = format!("refs/heads/{branch}");
            with.runner
                .sandboxed(with.checkout, &["-c", &url, "lfs", "push", UPLOAD, &name])?;
            return Ok(());
        }
        depot.check_committed_address(commit.as_str(), self.address)?;
        depot.check_transfer_program()?;
        let uploaded = self.upload(with, &pointers);
        depot.clear_large_files();
        let _ = depot.local(&["update-ref", "-d", LARGE]);
        uploaded
    }

    fn upload(
        &self,
        with: &Bringing<'_>,
        pointers: &std::collections::HashMap<String, Pointer>,
    ) -> Result<(), Stopped> {
        let depot = self.depot;
        for (blob, pointer) in pointers {
            self.take_file(with, blob, pointer)?;
        }
        // All of them, on a commit of their own: Git LFS asks the server which it has, and refuses when one is nowhere.
        let entries: Vec<(&str, &str)> = pointers
            .iter()
            .map(|(blob, pointer)| (pointer.oid.as_str(), blob.as_str()))
            .collect();
        let commit = depot.commit_of(&entries)?;
        depot.local(&["update-ref", LARGE, &commit])?;
        // A remote with no branches known here, so none of them counts as there already.
        let mut remote = vec![(UPLOAD_URL, self.address.url())];
        for (key, url) in &depot.large_files.addresses {
            match key.as_str() {
                "remote.origin.lfsurl" => remote.push(("remote.piton-upload.lfsurl", url.clone())),
                "remote.origin.lfspushurl" => remote.push(("remote.piton-upload.lfspushurl", url.clone())),
                _ => {}
            }
        }
        let server = depot.large_files_server(Operation::Push, self.address);
        with.remote(server, depot.lfs(&remote, &["push", UPLOAD, LARGE]))?;
        Ok(())
    }

    /// Takes a large file from the clone, as the clone's Git LFS gives it in its sandbox. Nothing when it isn't the file
    /// the pointer names, as when the clone doesn't have it.
    fn take_file(&self, with: &Bringing<'_>, blob: &str, pointer: &Pointer) -> Result<(), String> {
        let to = self.depot.large_file(pointer);
        let folder = to.parent().ok_or("a large file has no folder")?;
        std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
        let taken = self.depot.repository.with_file_name("large-file");
        let file = std::fs::File::create(&taken).map_err(|e| e.to_string())?;
        let text = self.depot.local(&["cat-file", "blob", blob])?;
        let input = super::partial::unlinked(&self.depot.repository.with_file_name("input"), &format!("{text}\n"))
            .map_err(|e| e.to_string())?;
        // Nothing is downloaded: for a file the clone lacks, this fails.
        let args = ["-c", "lfs.url=file:///nowhere", "lfs", "smudge", "--", "file"];
        let through = Fed {
            input,
            output: Some(file),
        };
        let given = with.runner.fed(with.checkout, &args, through);
        let same = given.is_ok() && hash(&taken).map_err(|e| e.to_string())? == pointer.oid;
        match same {
            true => std::fs::rename(&taken, &to).map_err(|e| e.to_string())?,
            false => std::fs::remove_file(&taken).map_err(|e| e.to_string())?,
        }
        Ok(())
    }
}

fn hash(file: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(file)?;
    let (mut hasher, mut block) = (Sha256::new(), vec![0; 1 << 16]);
    loop {
        match file.read(&mut block)? {
            0 => return Ok(hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect()),
            n => hasher.update(&block[..n]),
        }
    }
}
