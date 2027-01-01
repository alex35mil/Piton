//! Bringing a clone the submodule commits it lacks. Each submodule has a depot of its own, whose address is the one the
//! user initialized it with, in the source's own settings: the submodule's settings are where an agent can write, so its
//! address is never taken from there. Only its word on tags is, asked in the sandbox. A submodule inside a submodule has its
//! address only there, so it's never fetched with the user's login.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use sha2::{Digest, Sha256};

use super::{Address, Bringing, Depot, DepotRefusal, Failed, Given, TAGS, Tags, large_files::LargeFiles};

/// What the source's own settings say about its submodules.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Submodules {
    /// Each initialized one that may be fetched, by its name: its address, or why Piton doesn't sign in there. The refusal
    /// counts once it would be fetched, which only the branch's own `.gitmodules` may say.
    pub addresses: BTreeMap<String, Result<Address, DepotRefusal>>,
    /// Whether a fetch takes them along, when a setting says it for all: it then decides for each.
    pub fetch: Option<Recurse>,
    /// The same for one of them (`submodule.<name>.fetchRecurseSubmodules`).
    pub fetch_one: BTreeMap<String, Recurse>,
}

impl Submodules {
    /// What the source's and the user's settings say about the one called `name`: what's set for all counts first.
    pub fn set_for(&self, name: &str) -> Option<Recurse> {
        self.fetch.or_else(|| self.fetch_one.get(name).copied())
    }
}

/// Which submodules a fetch takes along, as Git has it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Recurse {
    /// Those whose commits the clone lacks.
    #[default]
    OnDemand,
    Always,
    Never,
}

impl Recurse {
    /// Git's own values; none for one it would refuse.
    pub fn parse(value: Option<&str>) -> Option<Self> {
        match value.map(str::to_ascii_lowercase).as_deref() {
            None | Some("true" | "yes" | "on" | "1") => Some(Recurse::Always),
            Some("false" | "no" | "off" | "0" | "") => Some(Recurse::Never),
            Some("on-demand") => Some(Recurse::OnDemand),
            Some(_) => None,
        }
    }
}

/// A commit's `.gitmodules`: each key, and its value, none for a key written alone (Git reads that as true).
type ModulesFile = Vec<(String, Option<String>)>;

/// The commits a commit's tree names, by the submodule's path.
type Links = BTreeSet<(String, String)>;

impl Depot {
    /// The depot of the submodule `name` at `origin`, whose fetch brings `tags`.
    pub(super) fn submodule(&self, name: &str, origin: &Address, tags: Tags) -> Result<Depot, String> {
        let hash: String = Sha256::digest(name.as_bytes())
            .iter()
            .take(8)
            .map(|b| format!("{b:02x}"))
            .collect();
        let depot = Depot {
            source: self.source.clone(),
            repository: self.repository.with_file_name("modules").join(format!("{hash}.git")),
            settings: self.settings.clone(),
            env: self.env.clone(),
            git: self.git.clone(),
            git_lfs: self.git_lfs.clone(),
            users: self.users.clone(),
            listed: self.listed.clone(),
            named: self.named.clone(),
            found_by: self.found_by.clone(),
            shares: self.shares,
            submodules: Submodules::default(),
            large_files: LargeFiles::default(),
            relied_on: Vec::new(),
            push: Vec::new(),
            tags,
            format: self.format.clone(),
            origin: origin.clone(),
        };
        depot
            .prepare()
            .and_then(|()| depot.set_remote(&[origin.url()], &[]))
            .or_else(|_| depot.remake())?;
        Ok(depot)
    }

    /// Brings `checkout` the submodule commits that Git's own fetch of `target`, already here, would bring. `known`: what
    /// the clone had of the branch before.
    pub fn bring_submodules(&self, with: &Bringing<'_>, known: Option<&str>, target: &str) -> Result<(), Failed> {
        let Some(modules) = kept_modules(with.checkout) else {
            return Ok(());
        };
        let (links, file) = (self.links(known, target)?, self.modules_file(target)?);
        for (name, path, repository) in kept(&modules, &file) {
            let missing: Vec<&str> = commits(&links, &path)
                .filter(|commit| !with.has(&repository, commit))
                .collect();
            let fetches = match self.recurse(&file, &name)? {
                Recurse::Never => false,
                Recurse::OnDemand => !missing.is_empty(),
                Recurse::Always => true,
            };
            match (fetches, self.submodules.addresses.get(&name)) {
                (true, Some(Ok(address))) => {
                    self.submodule(&name, address, with.tags(&repository))?
                        .bring_module(with, &repository, &missing)?
                }
                (true, Some(Err(refusal))) => return Err(unused(&path, refusal)),
                // One without an address matters only to a checkout ([`Self::check_submodules`]).
                (true, None) | (false, _) => {}
            }
        }
        Ok(())
    }

    /// Refuses when checking out `target` needs a submodule commit that wasn't brought, for want of an address.
    pub fn check_submodules(&self, with: &Bringing<'_>, target: &str) -> Result<(), Failed> {
        let Some(modules) = kept_modules(with.checkout) else {
            return Ok(());
        };
        let (links, file) = (self.tree_links(target)?, self.modules_file(target)?);
        for (name, path, repository) in kept(&modules, &file) {
            for commit in commits(&links, &path) {
                match (with.has(&repository, commit), self.recurse(&file, &name)?) {
                    // What the checkout needs inside it, whether it was just fetched or there before.
                    (true, _) => self.check_inner(with, &repository, &path, commit)?,
                    (false, Recurse::OnDemand | Recurse::Always) => match self.submodules.addresses.get(&name) {
                        Some(Ok(_)) => {}
                        Some(Err(refusal)) => return Err(unused(&path, refusal)),
                        None => with.needs(&path)?,
                    },
                    (false, Recurse::Never) => {}
                }
            }
        }
        Ok(())
    }

    /// As Git decides (compared in the tests): what's set for all, else for this one, else what `file` says of it, which is
    /// the `.gitmodules` of the very commit that's fetched.
    fn recurse(&self, file: &ModulesFile, name: &str) -> Result<Recurse, String> {
        if let Some(set) = self.submodules.set_for(name) {
            return Ok(set);
        }
        let key = format!("submodule.{name}.fetchrecursesubmodules");
        match file.iter().rev().find(|(set, _)| *set == key) {
            None => Ok(Recurse::default()),
            Some((_, value)) => Recurse::parse(value.as_deref())
                .ok_or_else(|| format!("the project's .gitmodules has a value for `{key}` that Git doesn't know")),
        }
    }

    /// `commit`'s `.gitmodules`; empty when it has none. One that can't be read is an error, never "nothing".
    fn modules_file(&self, commit: &str) -> Result<ModulesFile, String> {
        if self.local(&["ls-tree", commit, "--", ".gitmodules"])?.is_empty() {
            return Ok(Vec::new());
        }
        let blob = format!("{commit}:.gitmodules");
        let listed = self
            .local(&["config", "--blob", &blob, "-z", "--list"])
            .map_err(|said| format!("the project's .gitmodules can't be read: {said}"))?;
        let entries = listed.split('\0').filter(|entry| !entry.is_empty());
        Ok(entries
            .map(|entry| match entry.split_once('\n') {
                Some((key, value)) => (key.to_string(), Some(value.to_string())),
                None => (entry.to_string(), None),
            })
            .collect())
    }

    /// The submodule commits `target` names, and those of the commits that are new to the clone.
    fn links(&self, known: Option<&str>, target: &str) -> Result<Links, String> {
        let mut links = self.tree_links(target)?;
        let Some(known) = known.filter(|commit| self.has_commit(commit)) else {
            return Ok(links);
        };
        let range = format!("{known}..{target}");
        let changes = self.local(&[
            "log",
            "--format=",
            "--raw",
            "--no-abbrev",
            "--no-renames",
            "-m",
            "-z",
            &range,
            "--",
        ])?;
        // `:<old mode> <new mode> <old> <new> <status>`, then the path, each ending in NUL.
        let mut parts = changes.split('\0').map(|part| part.trim_start_matches('\n'));
        while let Some(change) = parts.next() {
            let fields: Vec<&str> = change.split(' ').collect();
            if let ([_, "160000", _, commit, _], Some(path)) = (fields.as_slice(), parts.next()) {
                links.insert((path.to_string(), commit.to_string()));
            }
        }
        Ok(links)
    }

    fn tree_links(&self, commit: &str) -> Result<Links, String> {
        Ok(tree_links(&self.local(&["ls-tree", "-r", "-z", commit])?))
    }

    /// Fetches the submodule's branches and `missing` here, and gives them to its `repository` in the clone.
    fn bring_module(&self, with: &Bringing<'_>, repository: &Path, missing: &[&str]) -> Result<(), Failed> {
        let sends = with.runner.clone_end("upload-pack")?;
        if let Err(reason) = self.seed(with.runner, repository, &sends) {
            crate::log!("{}: its history can't be reused: {reason}", repository.display());
        }
        let branches = "+refs/heads/*:refs/remotes/origin/*".to_string();
        self.forget_tags()?;
        with.remote(self.server(), self.fetch_refs(&sends, &[branches]))?;
        // On no branch of the remote: asked for by its hash.
        let absent = missing.iter().filter(|commit| !self.has_commit(commit));
        let refs: Vec<String> = absent
            .map(|commit| format!("+{commit}:refs/piton/commits/{commit}"))
            .collect();
        if !refs.is_empty() {
            with.remote(self.server(), self.fetch_refs(&sends, &refs))?;
        }
        self.give_module(with, repository)?;
        match missing.iter().find(|commit| !with.has(repository, commit)) {
            None => Ok(()),
            Some(commit) => Err(format!("submodule commit {commit} didn't reach {}", repository.display()).into()),
        }
    }

    fn give_module(&self, with: &Bringing<'_>, repository: &Path) -> Result<(), String> {
        let mut refs = vec![Given::Below("refs/remotes/origin/")];
        if !self
            .local(&["for-each-ref", "--count=1", "refs/piton/commits/"])?
            .is_empty()
        {
            refs.push(Given::Below("refs/piton/commits/"));
        }
        // Those the fetch brought along. Asked in the sandbox, as [`Bringing::has`] does.
        let tags = self.local(&["for-each-ref", TAGS, "refs/tags/"])?;
        if !tags.is_empty() {
            let args = [
                "--git-dir=.",
                "--work-tree=.",
                "for-each-ref",
                "--format=%(refname)",
                "refs/tags/",
            ];
            refs.extend(super::lacking_tags(&tags, &with.runner.sandboxed(repository, &args)?));
        }
        self.send(with.runner, repository, refs)
    }

    /// Looks for submodules inside the one at `path` that the clone keeps and whose commit it lacks, as `commit` of it has
    /// them. Read in the sandbox, from the clone's `repository`: this depot may not have that commit.
    fn check_inner(&self, with: &Bringing<'_>, repository: &Path, path: &str, commit: &str) -> Result<(), Failed> {
        let kept = repository.join("modules");
        if !kept.is_dir() {
            return Ok(());
        }
        let read = |args: &[&str]| {
            let args = [&["--git-dir=.", "--work-tree=."], args].concat();
            with.runner.sandboxed(repository, &args)
        };
        let links = tree_links(&read(&["ls-tree", "-r", "-z", commit])?);
        if links.is_empty() {
            return Ok(());
        }
        let blob = format!("{commit}:.gitmodules");
        let names = read(&["config", "--blob", &blob, "-z", "--get-regexp", PATHS]).unwrap_or_default();
        for (name, inner) in module_names(&names) {
            if name.split('/').any(|part| part == ".." || part.is_empty()) {
                continue;
            }
            let kept = kept.join(&name);
            let lacks = links
                .iter()
                .any(|(at, commit)| *at == inner && !with.has(&kept, commit));
            if kept.join("HEAD").exists() && lacks {
                with.needs(&format!("{path}/{inner}"))?;
            }
        }
        Ok(())
    }
}

/// Refuses to fetch the submodule at `path`: Piton doesn't sign in there.
fn unused(path: &str, refusal: &DepotRefusal) -> Failed {
    Failed::Other(format!("the submodule {path} can't be fetched: {refusal}"))
}

/// The submodules in `file` that the clone keeps in `modules`: name, path, and repository.
fn kept(modules: &Path, file: &ModulesFile) -> Vec<(String, String, std::path::PathBuf)> {
    // Git refuses such a name too: it would lead out of the folder.
    let inside = |name: &str| !name.split('/').any(|part| part == ".." || part.is_empty());
    file.iter()
        .filter_map(|(key, path)| Some((key.strip_prefix("submodule.")?.strip_suffix(".path")?, path.clone()?)))
        .filter(|(name, _)| inside(name))
        .map(|(name, path)| (name.to_string(), path, modules.join(name)))
        .filter(|(_, _, repository)| repository.join("HEAD").exists())
        .collect()
}

/// The commits `links` has for the submodule at `path`.
fn commits<'a>(links: &'a Links, path: &'a str) -> impl Iterator<Item = &'a str> {
    links
        .iter()
        .filter(move |(at, _)| at == path)
        .map(|(_, commit)| commit.as_str())
}

/// The settings of `.gitmodules` with the submodules' paths.
const PATHS: &str = r"^submodule\..*\.path$";

/// The submodule commits in `git ls-tree -r -z`'s output.
fn tree_links(tree: &str) -> Links {
    tree.split('\0')
        .filter_map(|line| line.split_once('\t'))
        .filter_map(|(meta, path)| Some((path.to_string(), meta.strip_prefix("160000 commit ")?.to_string())))
        .collect()
}

/// The names and paths in what `git config -z --get-regexp` printed for [`PATHS`].
fn module_names(listed: &str) -> Vec<(String, String)> {
    listed
        .split('\0')
        .filter_map(|entry| entry.split_once('\n'))
        .filter_map(|(key, path)| {
            let name = key.strip_prefix("submodule.")?.strip_suffix(".path")?;
            Some((name.to_string(), path.to_string()))
        })
        .collect()
}

impl Bringing<'_> {
    /// Whether the clone's `repository` has `commit`. Asked in the sandbox: its settings may be an agent's. Its folder in the
    /// checkout may be gone, so Git is told to look at the repository alone.
    fn has(&self, repository: &Path, commit: &str) -> bool {
        let commit = format!("{commit}^{{commit}}");
        let args = ["--git-dir=.", "--work-tree=.", "cat-file", "-e", &commit];
        self.runner.sandboxed(repository, &args).is_ok()
    }

    /// Which tags a fetch in the clone's `repository` brings, by its settings and the user's. Asked in the sandbox too.
    fn tags(&self, repository: &Path) -> Tags {
        let args = [
            "--git-dir=.",
            "--work-tree=.",
            "config",
            "--get",
            "remote.origin.tagopt",
        ];
        // It fails when nothing is set.
        Tags::of(self.runner.sandboxed(repository, &args).ok().as_deref())
    }

    /// The submodule at `path` has a commit the clone lacks and Piton can't fetch. Refused when the checkout needs it.
    fn needs(&self, path: &str) -> Result<(), Failed> {
        let recurses = self
            .runner
            .sandboxed(self.checkout, &["config", "--type=bool", "--get", "submodule.recurse"])
            .is_ok_and(|value| value == "true");
        let missing = format!(
            "the submodule {path} needs a commit that isn't here, and Piton has no address it can trust for it. In the \
             project's own checkout, look at where each submodule is fetched from: `{ADDRESSES_SHOWN}`. Correct a wrong \
             one with `git remote set-url origin <address>` in that submodule. When it stays wrong, an `insteadOf` \
             setting rewrites it: `git config --show-origin --get-regexp '^url[.]'` there shows where, and it has to go. \
             Once all are right, run `git fetch --recurse-submodules=yes` in the project's own checkout, and try again. One that isn't there yet needs `git submodule update --init \
             --recursive` first"
        );
        match recurses {
            true => Err(Failed::Other(missing)),
            false => {
                crate::log!("{}: {missing}", self.checkout.display());
                Ok(())
            }
        }
    }
}

/// Prints each submodule with the address Git would use, every rewrite applied.
pub const ADDRESSES_SHOWN: &str =
    r#"git submodule foreach --recursive --quiet 'echo "$displaypath $(git remote get-url origin)"'"#;

/// Where Git keeps `checkout`'s submodules' repositories, when it keeps any.
fn kept_modules(checkout: &Path) -> Option<std::path::PathBuf> {
    let modules = crate::project::git::read(checkout, &["rev-parse", "--git-path", "modules"]).ok()?;
    let modules = checkout.join(modules);
    std::fs::read_dir(&modules).ok()?.next().map(|_| modules)
}
