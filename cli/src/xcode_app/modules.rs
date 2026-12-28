//! Each Swift module of the app: its source files, and the arguments its compiler was given. Both come from the build's
//! log, so a patch is compiled as the project compiles its code.
//!
//! Xcode logs a module's compile only when it does one, so what's known is kept beside the build's products and each
//! build adds to it.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Module {
    pub files: Vec<PathBuf>,
    /// The arguments a patch of it is compiled with, too.
    pub arguments: Vec<String>,
}

impl Module {
    /// The value of its argument `name`.
    pub fn argument(&self, name: &str) -> Option<&str> {
        let at = self.arguments.iter().position(|argument| argument == name)?;
        self.arguments.get(at + 1).map(String::as_str)
    }
}

/// The app's modules by name.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Modules {
    known: BTreeMap<String, Module>,
    /// The ones even a build from nothing didn't log.
    unlogged: BTreeSet<String>,
}

/// How Xcode's log begins a module's compile.
const COMPILE: &str = "builtin-SwiftDriver -- ";

/// Arguments with a value that decide what code means or where its imports are.
const WITH_VALUE: [&str; 14] = [
    "-target",
    "-sdk",
    "-swift-version",
    "-I",
    "-F",
    "-Isystem",
    "-Fsystem",
    "-enable-experimental-feature",
    "-enable-upcoming-feature",
    "-default-isolation",
    "-package-name",
    "-plugin-path",
    "-external-plugin-path",
    "-load-plugin-executable",
];

/// The same, in one word.
const ALONE: [&str; 4] = [
    "-D",
    "-strict-concurrency",
    "-enable-bare-slash-regex",
    "-disable-sandbox",
];

/// The compiler's frontend argument that uses an API whatever the oldest system is.
const UNCHECKED_AVAILABILITY: &str = "-disable-availability-checking";

/// What's passed on to clang for the imports.
const FOR_CLANG: [&str; 4] = ["-D", "-I", "-F", "-fmodule-map-file"];

impl Modules {
    /// What earlier builds in the same folder left; nothing when there were none.
    pub fn read(file: &Path) -> Self {
        std::fs::read(file)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, file: &Path) -> std::io::Result<()> {
        std::fs::write(file, serde_json::to_vec(self)?)
    }

    /// Takes the modules the build that printed `log` compiled, in place of what was known of them.
    pub fn add(&mut self, log: &str) {
        for line in log.lines() {
            let Some((_, command)) = line.split_once(COMPILE) else {
                continue;
            };
            if let Some((name, module)) = module(&words(command)) {
                self.known.insert(name, module);
            }
        }
    }

    pub fn get(&self, name: &str) -> Option<&Module> {
        self.known.get(name)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &Module)> {
        self.known.iter().map(|(name, module)| (name.as_str(), module))
    }

    /// The Swift modules in `products` no build logged, though one may yet.
    pub fn missing(&self, products: &Path) -> BTreeSet<String> {
        std::fs::read_dir(products)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|extension| extension == "swiftmodule"))
            .filter_map(|path| Some(path.file_stem()?.to_string_lossy().into_owned()))
            .filter(|name| !self.known.contains_key(name) && !self.unlogged.contains(name))
            .collect()
    }

    /// Building from nothing didn't log `names`: they aren't missing any more.
    pub fn give_up_on(&mut self, names: BTreeSet<String>) {
        self.unlogged.extend(names);
    }
}

fn module(command: &[String]) -> Option<(String, Module)> {
    let mut name = None;
    let mut files = Vec::new();
    let mut arguments = Vec::new();
    let mut rest = command.iter().skip(1);
    while let Some(word) = rest.next() {
        if let Some(list) = word.strip_prefix('@') {
            let list = std::fs::read_to_string(list).ok()?;
            files = list
                .lines()
                .filter_map(|line| words(line).pop())
                .map(PathBuf::from)
                .collect();
        } else if word == "-module-name" {
            name = rest.next().cloned();
        } else if WITH_VALUE.contains(&word.as_str()) {
            arguments.extend([word.clone(), rest.next()?.clone()]);
        } else if word == "-Xcc" {
            let passed = rest.next()?;
            if FOR_CLANG.iter().any(|known| passed.starts_with(known)) {
                arguments.extend([word.clone(), passed.clone()]);
            }
        } else if word == "-Xfrontend" {
            // The app's code may need a newer system than it's built for (`build.rs`); then a patch's may too.
            let passed = rest.next()?;
            if passed == UNCHECKED_AVAILABILITY {
                arguments.extend([word.clone(), passed.clone()]);
            }
        } else if ALONE.iter().any(|known| word.starts_with(known)) {
            arguments.push(word.clone());
        }
    }
    Some((name?, Module { files, arguments }))
}

/// The words of a command as Xcode writes it: a backslash before each character a shell would take for its own.
fn words(command: &str) -> Vec<String> {
    let mut words = vec![String::new()];
    let mut chars = command.chars();
    while let Some(c) = chars.next() {
        let next = match c {
            '\\' => chars.next(),
            ' ' => {
                words.push(String::new());
                None
            }
            c => Some(c),
        };
        if let (Some(c), Some(word)) = (next, words.last_mut()) {
            word.push(c);
        }
    }
    words.retain(|word| !word.is_empty());
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A module's line as Xcode 27.1 logs it, without most arguments that don't matter here.
    fn log(list: &Path) -> String {
        format!(
            "SwiftDriver Parts normal arm64\n    cd /p\n    builtin-SwiftDriver -- /x/swiftc -parse-as-library -module-name \
             Parts -Onone -enforce-exclusivity\\=checked @{} -DDEBUG -Xfrontend -enable-implicit-dynamic -default-isolation \
             MainActor -enable-experimental-feature OpaqueTypeErasure -sdk /X\\ code/MacOSX.sdk -target \
             arm64-apple-macos27.0 -g -module-cache-path /m -Xcc -D_LIB\\=1 -swift-version 6 -I /p/Products -Xcc \
             -ivfsstatcache -Xcc /s -c -j18 -output-file-map /o.json -emit-module -Xcc -I/p/include\n",
            list.display()
        )
    }

    #[test]
    fn a_module_from_the_log() {
        let dir = tempfile::tempdir().unwrap();
        let list = dir.path().join("Parts.SwiftFileList");
        std::fs::write(&list, "/p/Sources/Card.swift\n/p/My\\ App/Row.swift\n").unwrap();
        let mut modules = Modules::default();
        modules.add(&log(&list));
        let parts = modules.get("Parts").unwrap();
        assert_eq!(
            parts.files,
            [
                PathBuf::from("/p/Sources/Card.swift"),
                PathBuf::from("/p/My App/Row.swift")
            ]
        );
        assert_eq!(
            parts.arguments.join(" "),
            "-DDEBUG -default-isolation MainActor -enable-experimental-feature OpaqueTypeErasure -sdk /X code/MacOSX.sdk \
             -target arm64-apple-macos27.0 -Xcc -D_LIB=1 -swift-version 6 -I /p/Products -Xcc -I/p/include"
        );
        assert_eq!(parts.argument("-sdk"), Some("/X code/MacOSX.sdk"));
    }

    /// A patch may use an API too new for the app's oldest system only when the app's own build may.
    #[test]
    fn availability_is_checked_as_in_the_build() {
        let dir = tempfile::tempdir().unwrap();
        let list = dir.path().join("list");
        std::fs::write(&list, "/p/A.swift\n").unwrap();
        let checks = |log: String| {
            let mut modules = Modules::default();
            modules.add(&log);
            let arguments = modules.get("Parts").unwrap().arguments.clone();
            !arguments.contains(&UNCHECKED_AVAILABILITY.to_string())
        };
        assert!(checks(log(&list)));
        let unchecked = format!("-Xfrontend {UNCHECKED_AVAILABILITY} -DDEBUG");
        assert!(!checks(log(&list).replace("-DDEBUG", &unchecked)));
    }

    /// A build that had nothing to compile logs no module: what's known stays, and is there for the next reloader.
    #[test]
    fn what_is_known_outlives_a_build_that_compiled_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let (list, file) = (dir.path().join("list"), dir.path().join("modules.json"));
        std::fs::write(&list, "/p/A.swift\n").unwrap();
        let mut modules = Modules::read(&file);
        modules.add(&log(&list));
        modules.add("** BUILD SUCCEEDED **\n");
        modules.save(&file).unwrap();
        let products = dir.path().join("Products");
        std::fs::create_dir_all(products.join("Parts.swiftmodule")).unwrap();
        let read = Modules::read(&file);
        assert_eq!(read, modules);
        assert!(read.missing(&products).is_empty());
        std::fs::create_dir_all(products.join("Other.swiftmodule")).unwrap();
        let missing = read.missing(&products);
        assert_eq!(
            missing,
            BTreeSet::from(["Other".into()]),
            "a build that was killed left it"
        );
        modules.give_up_on(missing);
        modules.save(&file).unwrap();
        assert!(
            Modules::read(&file).missing(&products).is_empty(),
            "one more build wouldn't tell"
        );
    }
}
