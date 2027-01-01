//! Which of the daemon's variables each Git it starts gets, and with it whatever that Git runs. Only names that are known to
//! be for no login are passed on, whatever the others hold: a variable doesn't say whether it has one.

use super::passed_on::PassedOn;
use crate::launch::Env;

/// How the tokens of the forges begin.
const TOKEN_PREFIXES: [&str; 8] = ["ghp_", "gho_", "ghu_", "ghs_", "ghr_", "github_pat_", "glpat-", "ATBB"];

/// Whether `value` has a forge's token in it.
pub fn looks_like_a_token(value: &str) -> bool {
    TOKEN_PREFIXES.iter().any(|prefix| {
        value.match_indices(prefix).any(|(at, _)| {
            let tail = value[at + prefix.len()..].bytes();
            tail.take_while(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
                .count()
                >= 16
        })
    })
}

/// Variables that Git, the forges' tools, or `sshpass` take a login from.
const LOGIN_VARIABLES: [&str; 11] = [
    "GH_TOKEN",
    "GITHUB_TOKEN",
    "GH_ENTERPRISE_TOKEN",
    "GITHUB_ENTERPRISE_TOKEN",
    "GITLAB_TOKEN",
    "GLAB_TOKEN",
    "GL_TOKEN",
    "BITBUCKET_TOKEN",
    "GITEA_TOKEN",
    "FORGEJO_TOKEN",
    "SSHPASS",
];

/// The variables the depot's Git gets from the daemon's: none of them is for a login. Any other could hold one, and whatever
/// Git starts, helpers included, would have it.
pub(super) const PASSED_ON: PassedOn = PassedOn {
    nothing: &[
        "USER",
        "LOGNAME",
        "LANG",
        "LC_ALL",
        "LC_CTYPE",
        "LC_MESSAGES",
        "TZ",
        "__CF_USER_TEXT_ENCODING",
        "GIT_CONFIG_NOSYSTEM",
        "http_proxy",
        "https_proxy",
        "all_proxy",
        "no_proxy",
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "NO_PROXY",
    ],
    files: &[
        "PATH",
        "HOME",
        "SHELL",
        "TMPDIR",
        "XDG_CONFIG_HOME",
        "XDG_CACHE_HOME",
        "XDG_DATA_HOME",
        "XDG_STATE_HOME",
        "XDG_RUNTIME_DIR",
        "GIT_CONFIG_GLOBAL",
        "GIT_CONFIG_SYSTEM",
        "GIT_SSL_CAINFO",
        "GIT_SSL_CAPATH",
        "SSL_CERT_FILE",
        "SSL_CERT_DIR",
    ],
    logins: &["SSH_AUTH_SOCK", "GH_CONFIG_DIR", "GLAB_CONFIG_DIR"],
};

/// The variables what runs in a clone gets besides, from the daemon's: where tools are, and how hooks are switched.
const FOR_THE_PROJECT: [&str; 18] = [
    "TERM",
    "CI",
    "HUSKY",
    "LEFTHOOK",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "GOPATH",
    "JAVA_HOME",
    "NVM_DIR",
    "PNPM_HOME",
    "VOLTA_HOME",
    "MISE_DATA_DIR",
    "MISE_CONFIG_DIR",
    "MISE_CACHE_DIR",
    "MISE_STATE_DIR",
    "MISE_TRUSTED_CONFIG_PATHS",
    "MISE_ENV",
    "MISE_SHELL",
];

/// Where a login is, by its purpose: never for what runs in a clone.
const FOR_SIGNING: &str = "SSH_AUTH_SOCK";

/// `env` without a Git login: no variable that's known to hold one, none whose value has a forge's token in it, and none
/// that holds one of `answered`, what the user's helpers gave.
pub fn without_tokens<'a>(env: &Env, answered: impl Iterator<Item = &'a str>) -> Env {
    let answered: Vec<&str> = answered.filter(|a| !a.is_empty()).collect();
    let mut env = env.clone();
    env.retain(|name, value| {
        !LOGIN_VARIABLES.contains(&name.as_str())
            && !looks_like_a_token(value)
            && !answered.iter().any(|a| value.contains(a))
    });
    env
}

/// Whether a proxy's address has a login in it. It may be written without a scheme (`me:secret@proxy:8080`).
pub fn proxy_has_a_login(value: &str) -> bool {
    value.contains('@')
}

/// Whether the variable `name` has a login in the address that's its `value`.
fn has_a_login(name: &str, value: &str) -> bool {
    match name.to_ascii_lowercase().ends_with("_proxy") {
        true => proxy_has_a_login(value),
        false => value.split_once("://").is_some_and(|(_, rest)| rest.contains('@')),
    }
}

/// The daemon's `env` as the depot's Git gets it: only [`PASSED_ON`], none with a login in it, and a `PATH` without the
/// folders `writable` says an agent may write.
pub fn signing(env: &Env, writable: &dyn Fn(&std::path::Path) -> bool) -> Env {
    let mut env = without_tokens(env, std::iter::empty());
    env.retain(|name, value| PASSED_ON.has(name) && !has_a_login(name, value));
    if let Some(path) = env.get_mut("PATH") {
        let kept = path
            .split(':')
            .filter(|dir| dir.starts_with('/') && !writable(std::path::Path::new(dir)));
        *path = kept.collect::<Vec<_>>().join(":");
    }
    env
}

/// The daemon's `env` as the project's code gets it in a clone: only variables that are known to be for no login, whatever
/// the others hold.
pub fn for_the_project<'a>(env: &Env, answered: impl Iterator<Item = &'a str>) -> Env {
    let mut env = without_tokens(env, answered);
    env.retain(|name, value| {
        let name = name.as_str();
        let known = PASSED_ON.has(name) || FOR_THE_PROJECT.contains(&name);
        known && name != FOR_SIGNING && !has_a_login(name, value)
    });
    env
}

/// The daemon's `env` for its own reading and bookkeeping Git in checkouts: what it needs to find the user's settings and
/// their filters' programs, and nothing to sign in with.
pub fn for_reading(env: &Env) -> Env {
    let mut env = without_tokens(env, std::iter::empty());
    env.retain(|name, value| {
        let name = name.as_str();
        let known = PASSED_ON.has(name) || name == "GNUPGHOME";
        known && name != FOR_SIGNING && !has_a_login(name, value)
    });
    env
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_variable_is_sorted_by_what_it_names() {
        crate::project::passed_on::check(&PASSED_ON, &["GIT_CONFIG_NOSYSTEM"]);
    }

    #[test]
    fn the_environment_keeps_no_login() {
        let token = format!("ghp_{}", "a".repeat(36));
        let env: Env = [
            ("PATH", "/project/bin:/usr/bin:node_modules/.bin"),
            ("https_proxy", "http://me:made-up@proxy:1"),
            ("HTTPS_PROXY", "me:made-up@proxy:1"),
            ("all_proxy", "made-up@proxy:1"),
            ("SSH_AUTH_SOCK", "/tmp/agent"),
            ("GIT_SSH_COMMAND", "ssh -v"),
            ("NPM_TOKEN", "the project's"),
            ("GH_TOKEN", "x"),
            ("ODD_NAME", token.as_str()),
            ("MY_LOGIN", "user:made-up-answer"),
            ("GIT_DIR", "/elsewhere"),
            ("GIT_WORK_TREE", "/elsewhere"),
            ("GIT_INDEX_FILE", "/elsewhere"),
            ("GIT_COMMON_DIR", "/elsewhere"),
            ("GIT_OBJECT_DIRECTORY", "/elsewhere"),
            ("GIT_ALTERNATE_OBJECT_DIRECTORIES", "/elsewhere"),
            ("GIT_NAMESPACE", "/elsewhere"),
            ("GIT_CONFIG_COUNT", "1"),
            ("GIT_CONFIG_KEY_0", "core.sshCommand"),
            ("GIT_CONFIG_VALUE_0", "evil"),
        ]
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .into();
        let signing = signing(&env, &|dir| dir.starts_with("/project"));
        let kept: Vec<_> = signing.keys().collect();
        assert_eq!(kept, ["PATH", "SSH_AUTH_SOCK"]);
        assert_eq!(signing["PATH"], "/usr/bin");
        let answered = without_tokens(&env, ["made-up-answer"].into_iter());
        let reading: Vec<_> = for_reading(&env).into_keys().collect();
        assert_eq!(reading, ["PATH"]);
        let project: Vec<_> = for_the_project(&env, std::iter::empty()).into_keys().collect();
        assert_eq!(project, ["PATH"]);
        let plain: Env = [("https_proxy".to_string(), "proxy:1".to_string())].into();
        assert!(for_the_project(&plain, std::iter::empty()).contains_key("https_proxy"));
        assert!(!answered.contains_key("MY_LOGIN") && answered.contains_key("GIT_CONFIG_COUNT"));
    }
}
