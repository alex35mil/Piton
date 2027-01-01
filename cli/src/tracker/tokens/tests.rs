//! A token is read once and used again only for what it was read for, and a service's refusal or the user's word ends that.
//! Real programs and local servers stand in for fnox, its daemon, the login shell, GitHub, and Linear.

use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
    },
};

use serde_json::{Value, json};

use super::{
    super::{
        tests::{FORGE, Place, STATUS, as_read, at, found, graphql_server},
        *,
    },
    *,
};
use crate::{project::place::tests::Disk, trust::WorkspaceTrust};

const HOUR: u64 = 60 * 60 * 1000;

fn purpose() -> Purpose {
    Purpose {
        role: ListedRole::Tracker,
        project: Some(ProjectId(1)),
        checkout: Repository::imagined(Path::new("/p"), 10),
        host: "api.github.com".into(),
        repository: Some(relations::Repository::try_from("acme/app".to_string()).unwrap()),
        variable: "TOKEN".into(),
    }
}

/// From the user's own shell.
fn own() -> Way {
    Way::Own(OwnWay::Shell {
        env: Arc::new(Env::new()),
    })
}

fn token() -> Arc<Token> {
    Token::new(Secret::for_tests("ghp_canary"))
}

fn keeping(purpose: Purpose, way: Way, now: u64) -> (Tokens, Arc<Token>) {
    let (tokens, token) = (Tokens::default(), token());
    tokens.keep(purpose, way, token.clone(), tokens.since(), now);
    (tokens, token)
}

#[test]
fn a_token_is_for_exactly_what_it_was_read_for() {
    let (tokens, token) = keeping(purpose(), own(), HOUR);
    let found = tokens.find(&purpose(), &own(), HOUR).unwrap();
    assert!(Arc::ptr_eq(&found, &token));
    for other in [
        Purpose {
            role: ListedRole::Forge,
            ..purpose()
        },
        Purpose {
            project: Some(ProjectId(2)),
            ..purpose()
        },
        Purpose {
            project: None,
            ..purpose()
        },
        Purpose {
            checkout: Repository::imagined(Path::new("/p"), 20),
            ..purpose()
        },
        Purpose {
            checkout: Repository::imagined(Path::new("/other"), 10),
            ..purpose()
        },
        Purpose {
            host: "api.evil.example".into(),
            ..purpose()
        },
        Purpose {
            repository: Some(relations::Repository::try_from("evil/app".to_string()).unwrap()),
            ..purpose()
        },
        Purpose {
            repository: None,
            ..purpose()
        },
        Purpose {
            variable: "OTHER".into(),
            ..purpose()
        },
    ] {
        assert!(tokens.find(&other, &own(), HOUR).is_none(), "{other:?}");
    }
}

#[test]
fn it_goes_after_hours_without_use() {
    let (tokens, _) = keeping(purpose(), own(), HOUR);
    // Each use counts anew.
    for used in [8, 15, 22] {
        tokens.forget_unused(used * HOUR);
        assert!(tokens.find(&purpose(), &own(), used * HOUR).is_some());
        assert!(tokens.found_with(&purpose(), used * HOUR).is_some());
    }
    assert!(tokens.find(&purpose(), &own(), 30 * HOUR).is_none());
    assert!(tokens.found_with(&purpose(), 30 * HOUR).is_none());
    assert!(!tokens.is_empty());
    tokens.forget_unused(30 * HOUR);
    assert!(tokens.is_empty());
    let (set_back, _) = keeping(purpose(), own(), 10 * HOUR);
    assert!(set_back.find(&purpose(), &own(), 9 * HOUR).is_none());
}

#[test]
fn what_was_read_before_it_was_all_forgotten_isnt_kept() {
    let (tokens, _) = keeping(purpose(), own(), 1);
    let since = tokens.since();
    tokens.forget();
    assert!(tokens.find(&purpose(), &own(), 1).is_none());
    tokens.keep(purpose(), own(), token(), since, 1);
    assert!(tokens.is_empty());
    tokens.keep(purpose(), own(), token(), tokens.since(), 1);
    assert!(tokens.find(&purpose(), &own(), 1).is_some());
}

#[test]
fn a_refused_token_goes_with_its_shell() {
    let (tokens, token) = keeping(purpose(), own(), 1);
    token.refuse();
    assert!(tokens.find(&purpose(), &own(), 1).is_none());
    assert!(tokens.found_with(&purpose(), 1).is_none());
    assert!(tokens.refused(&token).is_none());
    assert!(tokens.is_empty());
}

#[test]
fn only_one_of_the_users_own_is_kept_for_a_purpose() {
    let (tokens, _) = keeping(purpose(), own(), 1);
    let newer = token();
    let env = Arc::new(Env::from([("STAMP".to_string(), "2".to_string())]));
    let way = Way::Own(OwnWay::Shell { env });
    tokens.keep(purpose(), way, newer.clone(), tokens.since(), 1);
    newer.refuse();
    tokens.refused(&newer);
    assert!(tokens.found_with(&purpose(), 1).is_none());
}

#[test]
fn nothing_kept_prints_its_value() {
    let (tokens, token) = keeping(purpose(), own(), 1);
    assert_eq!(format!("{tokens:?} {token:?}"), "Tokens(1) Token(Secret(10 bytes))");
}

/// fnox with a store (`store`), and a daemon that answers from what it kept (`cache`) while `daemon` is there. `gets` counts
/// the reads and `stored` those that asked the store. A `during` script runs once, in the middle of a read.
const FNOX: &str = r#"home="$(dirname "$0")"
direct=; case "$*" in *--no-daemon*) direct=1 ;; esac
case "$*" in
"proxy rules") cat "$home/rules" ;;
config-files*) echo "$home/own.toml" ;;
*get*)
    echo "$*" >> "$home/gets"
    case "$*" in *GONE) echo "no such secret" >&2; exit 1 ;; esac
    if [ -e "$home/during" ]; then mv "$home/during" "$home/now"; . "$home/now"; fi
    if [ -z "$direct" ] && [ -e "$home/cache" ]; then cat "$home/cache"; exit; fi
    echo read >> "$home/stored"
    [ -s "$home/store" ] || { echo "no such secret" >&2; exit 1; }
    cat "$home/store"
    if [ -z "$direct" ] && [ -e "$home/daemon" ]; then cat "$home/store" > "$home/cache"; fi ;;
"daemon status"*) if [ -e "$home/daemon" ]; then echo '{"running": true}'; else echo '{"running": false}'; fi ;;
"daemon clear"*)
    [ -e "$home/stuck" ] && { echo "busy" >&2; exit 1; }
    echo "$*" >> "$home/cleared"; rm -f "$home/cache" ;;
*) exit 1 ;;
esac"#;

const RULES: &str = "S -> https://ghe.acme.com methods=* paths=* header=authorization env=TOKEN
S -> https://api.github.com methods=* paths=* header=authorization env=TOKEN
S -> https://api.linear.app methods=* paths=* header=authorization env=TOKEN
";

/// A project whose tracker or forge is set up, and what the user said about it.
struct Project {
    place: Place,
    allowed: Arc<AtomicBool>,
    number: Arc<AtomicUsize>,
}

impl Project {
    /// With fnox, whose store has `first`.
    fn behind_fnox(config: &str) -> Self {
        let place = Place::new(Some(FNOX));
        for (file, text) in [("rules", RULES), ("own.toml", ""), ("store", "first")] {
            std::fs::write(place.root.join(file), text).unwrap();
        }
        Self::with(place, config)
    }

    /// Without fnox: the token is `first` in the daemon's environment and the user's own shell.
    fn without_fnox(config: &str) -> Self {
        let mut place = Place::new(None);
        place.base_env.insert("TOKEN".into(), "first".into());
        place.profile("echo started >> \"$HOME/shells\"\nexport TOKEN=first\n");
        Self::with(place, config)
    }

    fn with(place: Place, config: &str) -> Self {
        place.mcp("TOKEN");
        place.write(".piton/config.toml", config);
        Disk::git(&place.repo, &["remote", "add", "origin", "git@github.com:o/r.git"]);
        Self {
            place,
            allowed: Arc::new(AtomicBool::new(true)),
            number: Arc::new(AtomicUsize::new(1)),
        }
    }

    fn write(&self, file: &str, text: &str) {
        std::fs::write(self.place.root.join(file), text).unwrap();
    }

    fn lines(&self, file: &str) -> usize {
        let text = std::fs::read_to_string(self.place.root.join(file)).unwrap_or_default();
        text.lines().count()
    }

    /// Runs `ask` with what the daemon would say about the project.
    async fn asked<T>(&self, trust: &WorkspaceTrust, ask: impl AsyncFnOnce(&Context<'_>, &CheckoutPlace) -> T) -> T {
        let trust = |_: &CheckoutPlace| Ok(trust.clone());
        let workers = |_: &CheckoutPlace| Vec::new();
        let standing = |_: &CheckoutPlace, _: &Subject| {
            Ok(
                match self.allowed.load(Relaxed) && !self.place.root.join("taken-back").exists() {
                    true => Standing::Allowed,
                    false => Standing::Denied,
                },
            )
        };
        let project = |_: &CheckoutPlace| Ok(Some(ProjectId(self.number.load(Relaxed) as u64)));
        let context = Context {
            launch_trust: &as_read,
            project: &project,
            ..self.place.context(&trust, &workers, &standing)
        };
        ask(&context, &at(&self.place.repo)).await
    }

    /// The token a request now sends, or why there's none.
    async fn sends(&self) -> Result<String, TrackerError> {
        self.sends_under(&WorkspaceTrust::nothing()).await
    }

    async fn sends_under(&self, trust: &WorkspaceTrust) -> Result<String, TrackerError> {
        self.asked(trust, async |context, place| {
            let mut request = Request::new(Cache::Use);
            let found = target(context, place, &mut request, &mut Timings::default()).await?;
            let sent = found.sent();
            match found {
                Target::Roles(roles) => {
                    roles.tracker.transpose()?;
                    roles.forge.transpose()?;
                }
                Target::WorkflowsOff(_) | Target::NoTracker(_) => panic!("nothing is on"),
            }
            Ok(sent[0].token.secret().expose().to_string())
        })
        .await
    }

    async fn lists(&self) -> Result<Listing, TrackerError> {
        let list = async |context: &Context<'_>, place: &CheckoutPlace| list(context, place, List::Recent).await.0;
        self.asked(&WorkspaceTrust::nothing(), list).await
    }
}

fn forge(host: &str) -> String {
    format!("[forge]\nhost = \"{host}\"\n{FORGE}")
}

/// A GitHub tracker, with `more` lines.
fn github_tracker(more: &str) -> String {
    format!(
        "[tracker]\n{more}{FORGE}project = {{ owner = \"o\", owner_type = \"user\", number = 2 }}\n\
         fields.status = {{ field = \"Status\", values = {STATUS} }}\n\
         fields.priority = {{ scope = \"project\", field = \"Priority\", values = [\"High\"] }}\n"
    )
}

/// The MCP servers `gh` and `other`, each with its variable.
fn two_servers(gh: &str, other: &str) -> String {
    let server =
        |variable: &str| json!({"url": "https://x", "headers": {"Authorization": format!("Bearer ${{{variable}}}")}});
    json!({"mcpServers": {"gh": server(gh), "other": server(other)}}).to_string()
}

fn linear() -> String {
    format!(
        "[tracker]\nprovider = \"linear\"\nmcp_server = \"gh\"\nteam = \"ALE\"\n\
         statuses = {{ issues = {STATUS}, projects = {STATUS} }}\n"
    )
}

/// A server that takes only `valid`'s token, as GitHub and Linear answer. Every client asks it from now on.
async fn takes_only(valid: &'static str) -> Arc<std::sync::Mutex<Vec<(String, Value)>>> {
    let (url, seen) =
        graphql_server(
            move |authorization, _| match authorization.trim_start_matches("Bearer ") == valid {
                true => (
                    200,
                    json!({"data": {
                        "repository": {"pullRequests": {"nodes": []}},
                        "projects": {"nodes": []}, "issues": {"nodes": []},
                    }}),
                ),
                false => (401, json!({"message": "Bad credentials"})),
            },
        )
        .await;
    http::tests::stand_in_for_all(move |_| url.clone());
    seen
}

fn sent(seen: &Arc<std::sync::Mutex<Vec<(String, Value)>>>) -> Vec<String> {
    seen.lock().unwrap().iter().map(|(token, _)| token.clone()).collect()
}

#[tokio::test]
async fn each_way_reads_once() {
    for host in ["github.com", "ghe.acme.com"] {
        let fnox = Project::behind_fnox(&forge(host));
        let own = Project::without_fnox(&forge(host));
        for _ in 0..4 {
            assert_eq!(fnox.sends().await.unwrap(), "first", "{host}");
            assert_eq!(own.sends().await.unwrap(), "first", "{host}");
        }
        assert_eq!(fnox.lines("gets"), 1, "{host}");
        assert_eq!(own.lines("shells"), usize::from(host != "github.com"), "{host}");
        assert_eq!(own.place.tokens.read_with().len(), 0);
        assert_eq!(fnox.place.tokens.read_with().len(), 1);
    }
}

/// The store has another value each time, so what's sent says whether it was read anew.
#[tokio::test]
async fn whatever_decides_about_it_has_it_read_anew() {
    for host in ["github.com", "ghe.acme.com"] {
        let project = Project::behind_fnox(&forge(host));
        assert_eq!(project.sends().await.unwrap(), "first");
        let changes: [(&str, &dyn Fn()); 6] = [
            ("another project", &|| project.number.store(2, Relaxed)),
            ("another repository", &|| {
                project
                    .place
                    .write(".piton/config.toml", &forge(host).replace("\"r\"", "\"s\""));
            }),
            ("fnox's file", &|| project.write("own.toml", "[secrets]")),
            ("fnox's rules", &|| {
                project.write("rules", &format!("{RULES}S -> https://x.example methods=* env=X\n"))
            }),
            ("another secret", &|| {
                project.write("rules", &RULES.replace("S ->", "T ->"))
            }),
            ("another variable", &|| {
                project.write("rules", &RULES.replace("env=TOKEN", "env=OTHER"));
                project.place.mcp("OTHER");
            }),
        ];
        for (nth, (what, change)) in changes.into_iter().enumerate() {
            project.write("store", &format!("value-{nth}"));
            assert_ne!(
                project.sends().await.unwrap(),
                format!("value-{nth}"),
                "{what}: too early"
            );
            change();
            for _ in 0..2 {
                assert_eq!(project.sends().await.unwrap(), format!("value-{nth}"), "{host}: {what}");
            }
        }
        // No rule for the server any more: a kept one doesn't stand in for it.
        project.write(
            "rules",
            &RULES
                .replace("env=TOKEN", "env=OTHER")
                .replace(&host.replace("github.com", "api.github.com"), "x.example"),
        );
        let refused = project.sends().await.unwrap_err();
        assert!(
            matches!(refused, TrackerError::Credential(CredentialError::NoRuleForHost { .. })),
            "{refused}"
        );
        // Another repository in the folder, set up the same.
        let place = &project.place;
        project.write("rules", &RULES.replace("env=TOKEN", "env=OTHER"));
        project.sends().await.unwrap();
        project.write("store", "theirs");
        std::fs::rename(&place.repo, place.root.join("away")).unwrap();
        std::fs::create_dir_all(place.repo.join(".piton")).unwrap();
        Disk::git(&place.repo, &["init", "-q"]);
        Disk::git(&place.repo, &["remote", "add", "origin", "git@github.com:o/r.git"]);
        for file in [".piton/config.toml", ".piton/mcp.json"] {
            std::fs::copy(place.root.join("away").join(file), place.repo.join(file)).unwrap();
        }
        assert_eq!(project.sends().await.unwrap(), "theirs", "{host}");
    }
}

/// A session's own token follows the trust it was read under. One for an agreed server has nothing to do with it.
#[tokio::test]
async fn a_sessions_token_follows_the_trust() {
    use crate::{
        state::{Decision, TrustAnswer, TrustRecord},
        trust::tests::OneAnswer,
    };
    for (host, project, anew) in [
        ("github.com", Project::behind_fnox(&forge("github.com")), true),
        ("github.com", Project::without_fnox(&forge("github.com")), true),
        ("ghe.acme.com", Project::behind_fnox(&forge("ghe.acme.com")), false),
    ] {
        std::fs::create_dir(project.place.repo.join(".pi")).unwrap();
        project.place.write(".pi/settings.json", "{}");
        // The server is in the user's own file, which counts whatever they say about the project.
        std::fs::copy(
            project.place.repo.join(".piton/mcp.json"),
            project.place.root.join("global/mcp.json"),
        )
        .unwrap();
        let answers = Arc::new(OneAnswer::default());
        let given = |decision| {
            answers.set(TrustAnswer::Given(TrustRecord {
                decision,
                grants: Default::default(),
                decided_at: 1,
            }));
            answers.trust(&project.place.repo)
        };
        let (yes, no) = (given(Decision::Trusted), given(Decision::Declined));
        answers.set(TrustAnswer::Given(TrustRecord {
            decision: Decision::Trusted,
            grants: Default::default(),
            decided_at: 1,
        }));
        let kept = |tokens: &Tokens| format!("{tokens:?}");
        project.sends_under(&yes).await.unwrap();
        project.sends_under(&yes).await.unwrap();
        assert_eq!(kept(&project.place.tokens), "Tokens(1)", "{host}");
        given(Decision::Declined);
        project.sends_under(&no).await.unwrap();
        let expected = if anew { "Tokens(2)" } else { "Tokens(1)" };
        assert_eq!(kept(&project.place.tokens), expected, "{host}");
    }
}

/// What's read while something changes isn't used by what was decided before it.
#[tokio::test]
async fn a_change_during_a_read_counts() {
    let config = |project: &Project, text: &str| {
        let file = project.place.repo.join(".piton/config.toml");
        format!("cat > '{}' <<'END'\n{text}END\n", file.display())
    };
    for host in ["github.com", "ghe.acme.com"] {
        // The user takes back what they agreed to. A forge on github.com is asked about for its remote.
        let project = Project::behind_fnox(&forge(host).replace("\"o\"", "\"other\""));
        project.write("during", "touch \"$home/taken-back\"");
        let refused = project.sends().await.unwrap_err();
        assert!(
            matches!(refused, TrackerError::NotAgreed(NotAgreed::Denied { .. })),
            "{refused}"
        );
        assert_eq!(project.lines("gets"), 1);

        let project = Project::behind_fnox(&forge(host));
        project.write(
            "during",
            &config(
                &project,
                "[forge]\nprovider = \"none\"\n[tracker]\nprovider = \"none\"\n",
            ),
        );
        let off = project
            .asked(&WorkspaceTrust::nothing(), async |context, place| {
                found(context, place).await
            })
            .await;
        assert!(matches!(off, Target::NoTracker(_)), "{host}: turned off");

        // Another secret is named meanwhile: what was read for the first isn't sent.
        let project = Project::behind_fnox(&forge(host));
        project.write(
            "during",
            "echo changed > \"$home/own.toml\"; echo second > \"$home/store.new\"",
        );
        let moved = project.place.root.join("store.new");
        assert_eq!(project.sends().await.unwrap(), "first");
        assert!(moved.exists());
        assert_eq!(project.lines("gets"), 2, "read anew with the changed file");
    }
    // Files that change with every read: it gives up, and says so.
    let project = Project::behind_fnox(&forge("github.com"));
    project.write(
        "during",
        "echo x >> \"$home/own.toml\"; cp \"$home/now\" \"$home/during\"",
    );
    let refused = project.sends().await.unwrap_err();
    assert!(matches!(refused, TrackerError::KeepsChanging), "{refused}");
    assert_eq!(project.lines("gets"), ROUNDS);
}

/// Another repository comes to the folder while the token is read: nothing is sent for it.
#[tokio::test]
async fn a_repository_that_comes_during_a_read_gets_nothing() {
    for host in ["github.com", "ghe.acme.com"] {
        let project = Project::behind_fnox(&forge(host));
        let (repo, away) = (project.place.repo.display(), project.place.root.join("away"));
        project.write(
            "during",
            &format!(
                "mv '{repo}' '{0}'; mkdir '{repo}'; cp -R '{0}/.piton' '{repo}/'; git -C '{repo}' init -q",
                away.display()
            ),
        );
        let seen = takes_only("first").await;
        let refused = project.lists().await.unwrap_err();
        assert!(
            matches!(refused, TrackerError::Workspace(crate::launch::LaunchError::Place(_))),
            "{refused}"
        );
        assert!(sent(&seen).is_empty());
    }
}

/// What a request was reading when the user refreshed isn't kept: it's read again.
#[tokio::test]
async fn a_refresh_during_a_read_counts() {
    let project = Project::behind_fnox(&forge("github.com"));
    project.write(
        "during",
        "touch \"$home/reading\"; while [ -e \"$home/reading\" ]; do sleep 0.02; done; echo second > \"$home/store\"",
    );
    let reading = project.place.root.join("reading");
    let refresh = async {
        while !reading.exists() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        project.place.tokens.refreshed();
        std::fs::remove_file(&reading).unwrap();
    };
    let (sends, ()) = tokio::join!(project.sends(), refresh);
    assert_eq!(sends.unwrap(), "second");
    assert_eq!(project.lines("gets"), 2);
}

/// The token is replaced in the store. The next request is refused with the old one, and succeeds with the new one, also when
/// fnox's daemon still has the old one, and when that can't be cleared.
#[tokio::test]
async fn a_replaced_token_costs_no_request() {
    for (config, form) in [
        (forge("github.com"), "Bearer "),
        (forge("ghe.acme.com"), "Bearer "),
        (linear(), ""),
    ] {
        for daemon in [&[][..], &["daemon"], &["daemon", "stuck"]] {
            let project = Project::behind_fnox(&config);
            for file in daemon {
                project.write(file, "");
            }
            takes_only("first").await;
            project.lists().await.unwrap();
            project.write("store", "second");
            let seen = takes_only("second").await;
            project.lists().await.unwrap();
            let sent = sent(&seen);
            assert_eq!(
                (sent.first().unwrap(), sent.last().unwrap()),
                (&format!("{form}first"), &format!("{form}second")),
                "{daemon:?}"
            );
            assert_eq!(
                project.lines("cleared"),
                usize::from(daemon == ["daemon"]),
                "only that secret"
            );
            // And it's kept.
            let reads = project.lines("gets");
            project.lists().await.unwrap();
            assert_eq!((reads, project.lines("gets")), (2, 2));
        }
    }
}

/// A token that's wrong for good is asked for no more often than before tokens were kept: fnox's daemon goes on answering.
#[tokio::test]
async fn a_wrong_token_is_read_once_a_request() {
    let project = Project::behind_fnox(&forge("github.com"));
    project.write("daemon", "");
    let seen = takes_only("another").await;
    for request in 1..=3 {
        let refused = project.lists().await.unwrap_err();
        assert!(
            matches!(refused, TrackerError::Http(http::HttpError::Status { status: 401, .. })),
            "{refused}"
        );
        assert_eq!(
            (project.lines("gets"), project.lines("stored"), sent(&seen).len()),
            (request, 1, request)
        );
    }
    assert_eq!(project.lines("cleared"), 0);
    // One that was right until now is tried twice, and then it's the same.
    let project = Project::behind_fnox(&forge("github.com"));
    takes_only("first").await;
    project.lists().await.unwrap();
    let seen = takes_only("another").await;
    project.lists().await.unwrap_err();
    assert_eq!((project.lines("gets"), sent(&seen).len()), (2, 2));
    project.lists().await.unwrap_err();
    assert_eq!((project.lines("gets"), sent(&seen).len()), (3, 3));
    // What can't be read says so, and isn't tried again in the same request.
    let gone = Project::behind_fnox(&forge("github.com"));
    takes_only("first").await;
    gone.lists().await.unwrap();
    gone.write("store", "");
    takes_only("second").await;
    let refused = gone.lists().await.unwrap_err();
    assert!(refused.to_string().contains("no such secret"), "{refused}");
}

/// One role's kept token is refused while the other's can't be read: that one isn't asked for twice, and the next request reads
/// the refused one anew.
#[tokio::test]
async fn a_request_isnt_repeated_when_another_token_cant_be_read() {
    let project = Project::behind_fnox(&format!(
        "{}{}",
        github_tracker(""),
        forge("github.com").replace("\"gh\"", "\"other\"")
    ));
    project.write(
        "rules",
        "S -> https://api.github.com methods=* env=TOKEN\nGONE -> https://api.github.com methods=* env=OTHER\n",
    );
    project.place.write(".piton/mcp.json", &two_servers("TOKEN", "OTHER"));
    let reads = || {
        let gets = std::fs::read_to_string(project.place.root.join("gets")).unwrap();
        ["S", "GONE"].map(|secret| {
            gets.lines()
                .filter(|line| line.ends_with(&format!(" {secret}")))
                .count()
        })
    };
    takes_only("first").await;
    let _ = project.lists().await;
    assert_eq!(reads(), [1, 1]);
    takes_only("another").await;
    for expected in [[1, 2], [2, 3]] {
        project.lists().await.unwrap_err();
        assert_eq!(reads(), expected);
    }
}

/// While a token is expired, no request reads a role's more than once, as before tokens were kept: in every order of three
/// requests, those that ask one role only among them.
#[tokio::test]
async fn an_expired_token_is_read_once_a_role_and_request() {
    let project = Project::behind_fnox(&format!(
        "{}{}",
        github_tracker(""),
        forge("github.com").replace("\"gh\"", "\"other\"")
    ));
    project.write("daemon", "");
    project.write(
        "rules",
        "TRACKERS -> https://api.github.com methods=* env=TOKEN\nFORGES -> https://api.github.com methods=* env=OTHER\n",
    );
    project.place.write(".piton/mcp.json", &two_servers("TOKEN", "OTHER"));
    // It was right until now, and both roles' are kept.
    project.sends().await.unwrap();
    let seen = takes_only("another").await;
    let item: TrackerItemId = "github:o/r#1".parse().unwrap();
    let reads = |secret: &str| {
        let gets = std::fs::read_to_string(project.place.root.join("gets")).unwrap();
        gets.lines().filter(|line| line.ends_with(secret)).count()
    };
    let (mut requests, mut read) = (0, [reads("TRACKERS"), reads("FORGES")]);
    for request in every_order_of_three(4) {
        project
            .asked(&WorkspaceTrust::nothing(), async |context, place| match request {
                0 => drop(search(context, place, "https://github.com/o/r/pull/1").await),
                1 => drop(search(context, place, "words").await),
                2 => drop(live::read(context, place, std::slice::from_ref(&item), &[], None).await),
                _ => drop(publish::publish(context, place, &item, crate::relations::Lifecycle::Done).await),
            })
            .await;
        requests += 1;
        let now = [reads("TRACKERS"), reads("FORGES")];
        assert!(
            now[0] <= read[0] + 1 && now[1] <= read[1] + 1,
            "request {requests}, a {request}: {read:?}, then {now:?}"
        );
        read = now;
    }
    assert!(requests >= 64 && sent(&seen).len() >= requests);
}

/// The numbers below `kinds`, so that every three of them in a row come up: always the highest that gives a new three.
fn every_order_of_three(kinds: usize) -> Vec<usize> {
    let (mut order, mut known) = (vec![0, 0], std::collections::BTreeSet::new());
    while let Some(next) = (0..kinds).rev().find(|next| {
        let [.., a, b] = order[..] else { return false };
        known.insert((a, b, *next))
    }) {
        order.push(next);
    }
    assert_eq!(known.len(), kinds.pow(3));
    order
}

/// Only 401 says that a token isn't valid.
#[tokio::test]
async fn another_refusal_leaves_it() {
    for status in [400, 403, 404, 429, 500] {
        let project = Project::behind_fnox(&forge("github.com"));
        let (url, seen) = graphql_server(move |_, _| (status, json!({"message": "no"}))).await;
        http::tests::stand_in_for_all(move |_| url.clone());
        for _ in 0..2 {
            project.lists().await.unwrap_err();
        }
        assert_eq!((project.lines("gets"), sent(&seen).len()), (1, 2), "{status}");
    }
    // Linear gets both forms of it, and either answer can say so.
    for refused_form in ["Bearer first", "first"] {
        let project = Project::behind_fnox(&linear());
        let (url, _) = graphql_server(move |authorization, _| match authorization == refused_form {
            true => (401, json!({"message": "no"})),
            false => (400, json!({"message": "no"})),
        })
        .await;
        http::tests::stand_in_for_all(move |_| url.clone());
        for _ in 0..2 {
            project.lists().await.unwrap_err();
        }
        assert_eq!(project.lines("gets"), 2, "{refused_form}");
    }
}

/// A live read and a Status write notice a refusal and go on with the new token, which for Linear can be an OAuth token as
/// well as a key.
#[tokio::test]
async fn a_live_read_and_a_status_write_go_on_with_a_replaced_token() {
    let project = Project::behind_fnox(&linear());
    let item: TrackerItemId = "linear:issue:a".parse().unwrap();
    let valid = |valid: &'static str| {
        graphql_server(move |authorization, body| {
            let query = body["query"].as_str().unwrap_or_default();
            let states = json!([{"id": "s-done", "name": "Done"}]);
            let data = match (authorization == valid, query) {
                (false, _) => return (401, json!({"message": "no"})),
                (true, query) if query.contains("issueUpdate") => json!({"issueUpdate": {"success": true}}),
                (true, query) if query.contains("i0:") => {
                    json!({"i0": {"url": "u", "state": {"name": "Todo", "type": "unstarted"}}})
                }
                (true, _) => json!({"issue": {"team": {"states": {"nodes": states}}}}),
            };
            (200, json!({"data": data}))
        })
    };
    let (url, seen) = valid("Bearer second").await;
    http::tests::stand_in_for_all(move |_| url.clone());
    project.sends().await.unwrap();
    project.write("store", "second");
    let live = project
        .asked(&WorkspaceTrust::nothing(), async |context, place| {
            live::read(context, place, std::slice::from_ref(&item), &[], None).await
        })
        .await;
    assert!(live.problems.is_empty() && live.items.len() == 1, "{live:?}");
    assert_eq!(sent(&seen), ["first", "Bearer first", "second", "Bearer second"]);
    project.write("store", "third");
    let (url, seen) = valid("Bearer third").await;
    http::tests::stand_in_for_all(move |_| url.clone());
    let written = project
        .asked(&WorkspaceTrust::nothing(), async |context, place| {
            publish::publish(context, place, &item, crate::relations::Lifecycle::Done).await
        })
        .await;
    assert_eq!(written.unwrap(), publish::Published::Written);
    let writes: Vec<String> = seen
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, body)| {
            body["query"]
                .as_str()
                .is_some_and(|query| query.contains("issueUpdate"))
        })
        .map(|(token, _)| token.clone())
        .collect();
    assert_eq!(writes, ["third", "Bearer third"]);
}

/// A board item's link is read over REST, which notices a refusal too.
#[tokio::test]
async fn a_rest_read_goes_on_with_a_replaced_token() {
    let project = Project::behind_fnox(&github_tracker(""));
    let (url, seen) = graphql_server(|authorization, body| match (authorization, body.get("get")) {
        ("Bearer second", Some(_)) => (
            200,
            json!({"content": {"html_url": "https://github.com/o/r/issues/12"}}),
        ),
        ("Bearer second", None) => (200, json!({"data": {"owner": {"projectV2": {"items": {"nodes": []}}}}})),
        _ => (401, json!({"message": "Bad credentials"})),
    })
    .await;
    let root = url.trim_end_matches("/graphql").to_string();
    http::tests::stand_in_for_all(move |url| url.replace("https://api.github.com", &root));
    project.sends().await.unwrap();
    project.write("store", "second");
    let link = "https://github.com/users/o/projects/2?pane=issue&itemId=7";
    let found = project
        .asked(&WorkspaceTrust::nothing(), async |context, place| {
            search(context, place, link).await.0
        })
        .await;
    assert!(matches!(found, Ok(Listing::Ready { .. })), "{found:?}");
    assert_eq!(sent(&seen), ["Bearer first", "Bearer second", "Bearer second"]);
    assert_eq!(project.lines("gets"), 2);
}

/// What another request learns about a token meanwhile is no reason to repeat this one: a write that was taken is done once.
#[tokio::test]
async fn a_write_that_was_taken_isnt_repeated() {
    let project = Project::behind_fnox(&format!("{}{}", linear(), forge("github.com")));
    let known: Arc<std::sync::Mutex<Vec<Arc<Token>>>> = Arc::default();
    let meanwhile = known.clone();
    let (url, seen) = graphql_server(move |_, body| {
        let query = body["query"].as_str().unwrap_or_default();
        let states = json!([{"id": "s-done", "name": "Done"}]);
        if query.contains("issueUpdate") {
            meanwhile.lock().unwrap().iter().for_each(|token| token.refuse());
            return (200, json!({"data": {"issueUpdate": {"success": true}}}));
        }
        (200, json!({"data": {"issue": {"team": {"states": {"nodes": states}}}}}))
    })
    .await;
    http::tests::stand_in_for_all(move |_| url.clone());
    let item: TrackerItemId = "linear:issue:a".parse().unwrap();
    let written = project
        .asked(&WorkspaceTrust::nothing(), async |context, place| {
            let roles = found(context, place).await;
            known
                .lock()
                .unwrap()
                .extend(roles.sent().iter().map(|sent| sent.token.clone()));
            publish::publish(context, place, &item, crate::relations::Lifecycle::Done).await
        })
        .await;
    assert_eq!(written.unwrap(), publish::Published::Written);
    assert_eq!(
        known.lock().unwrap().len(),
        2,
        "both roles' tokens were refused elsewhere"
    );
    let writes = |(_, body): &&(String, Value)| body["query"].as_str().is_some_and(|q| q.contains("issueUpdate"));
    assert_eq!(seen.lock().unwrap().iter().filter(writes).count(), 1);
    assert_eq!(project.lines("gets"), 2, "each role reads its own");
}

/// The user's answer about the project changes while a session's own token is read: it's read again under the new one.
#[tokio::test]
async fn an_answer_about_trust_during_a_read_counts() {
    use crate::{
        state::{Decision, TrustAnswer, TrustRecord},
        trust::tests::OneAnswer,
    };
    let project = Project::behind_fnox(&forge("github.com"));
    let repo = &project.place.repo;
    std::fs::create_dir(repo.join(".pi")).unwrap();
    project.place.write(".pi/settings.json", "{}");
    std::fs::copy(repo.join(".piton/mcp.json"), project.place.root.join("global/mcp.json")).unwrap();
    project.write(
        "during",
        "touch \"$home/reading\"; while [ -e \"$home/reading\" ]; do sleep 0.02; done",
    );
    let answers = Arc::new(OneAnswer::default());
    let given = |decision| {
        answers.set(TrustAnswer::Given(TrustRecord {
            decision,
            grants: Default::default(),
            decided_at: 1,
        }));
    };
    given(Decision::Trusted);
    let trust = |_: &CheckoutPlace| Ok(answers.trust(repo));
    let workers = |_: &CheckoutPlace| Vec::new();
    let allowed = |_: &CheckoutPlace, _: &Subject| Ok(Standing::Allowed);
    let context = Context {
        launch_trust: &as_read,
        ..project.place.context(&trust, &workers, &allowed)
    };
    let place = at(repo);
    let reading = project.place.root.join("reading");
    let declined = async {
        while !reading.exists() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        given(Decision::Declined);
        project.write("store", "second");
        std::fs::remove_file(&reading).unwrap();
    };
    let mut request = Request::new(Cache::Use);
    let mut timings = Timings::default();
    let (found, ()) = tokio::join!(target(&context, &place, &mut request, &mut timings), declined);
    found.unwrap();
    assert_eq!(project.lines("gets"), 2);
}

/// A kept token goes with the environment it was found with, whatever a new shell would export, and whatever becomes of the
/// other role.
#[tokio::test]
async fn a_shell_that_differs_each_time_has_nothing_read_anew() {
    let other = forge("ghe.acme.com").replace("\"gh\"", "\"other\"");
    let project = Project::behind_fnox(&format!("{other}{}", github_tracker("host = \"ghe.acme.com\"\n")));
    project.place.write(".piton/mcp.json", &two_servers("MISSING", "TOKEN"));
    project.place.profile("export STAMP=$(/usr/bin/uuidgen)\n");
    for _ in 0..3 {
        let found = project
            .asked(&WorkspaceTrust::nothing(), async |context, place| {
                found(context, place).await
            })
            .await;
        let Target::Roles(roles) = found else {
            panic!("both are on")
        };
        assert!(matches!(roles.tracker, Some(Err(_))) && matches!(roles.forge, Some(Ok(_))));
    }
    assert_eq!(project.lines("gets"), 1);
}

/// A read that fails took its time too: what was decided before it isn't used.
#[tokio::test]
async fn a_change_during_a_failed_read_counts() {
    let project = Project::behind_fnox(&github_tracker(""));
    project.write(
        "rules",
        &format!("{RULES}T -> https://api.github.com methods=* env=OTHER\n"),
    );
    project.place.write(".piton/mcp.json", &two_servers("TOKEN", "OTHER"));
    project.sends().await.unwrap();
    let other = forge("github.com").replace("\"gh\"", "\"other\"");
    project
        .place
        .write(".piton/config.toml", &format!("{}{other}", github_tracker("")));
    let file = project.place.repo.join(".piton/config.toml");
    project.write(
        "during",
        &format!(
            "cat > '{}' <<'END'\n[tracker]\nprovider = \"none\"\n{other}END\nexit 1\n",
            file.display()
        ),
    );
    let found = project
        .asked(&WorkspaceTrust::nothing(), async |context, place| {
            found(context, place).await
        })
        .await;
    let Target::Roles(roles) = found else {
        panic!("the forge is on")
    };
    assert!(roles.tracker.is_none(), "turned off meanwhile");
    assert!(matches!(roles.forge, Some(Err(_))));
    assert_eq!(project.lines("gets"), 2, "the failed one isn't tried again");
}

/// A token from a session's environment follows the settings such a session starts with.
#[tokio::test]
async fn a_sessions_token_follows_the_launch_settings() {
    let project = Project::without_fnox(&forge("github.com"));
    for _ in 0..2 {
        project.sends().await.unwrap();
        assert_eq!(format!("{:?}", project.place.tokens), "Tokens(1)");
    }
    let text = format!("{}[sandbox]\nprofile = \"strict\"\n", forge("github.com"));
    project.place.write(".piton/config.toml", &text);
    project.sends().await.unwrap();
    assert_eq!(format!("{:?}", project.place.tokens), "Tokens(2)");
}

/// A token that isn't there yet is looked for in the user's shell each time: they may add it any moment.
#[tokio::test]
async fn a_shell_without_the_token_isnt_kept() {
    let project = Project::without_fnox(&forge("ghe.acme.com"));
    project.place.profile("echo started >> \"$HOME/shells\"\n");
    for shells in 1..=2 {
        let missing = project.sends().await.unwrap_err();
        assert!(
            matches!(missing, TrackerError::Credential(CredentialError::NotOwn { .. })),
            "{missing}"
        );
        assert_eq!(project.lines("shells"), shells);
    }
    project.place.profile("export TOKEN=added\n");
    assert_eq!(project.sends().await.unwrap(), "added");
    // One role's token is there, and the other's isn't.
    let other = forge("ghe.acme.com").replace("\"gh\"", "\"other\"");
    let project = Project::without_fnox(&format!("{other}{}", github_tracker("host = \"ghe.acme.com\"\n")));
    project
        .place
        .write(".piton/mcp.json", &two_servers("TRACKERS", "TOKEN"));
    for _ in 0..2 {
        let missing = project.sends().await.unwrap_err();
        assert!(missing.to_string().contains("TRACKERS"), "{missing}");
    }
    project.place.profile("export TOKEN=first TRACKERS=added\n");
    assert_eq!(project.sends().await.unwrap(), "added");
    // The same when fnox can't read it with what the shell has.
    let project = Project::behind_fnox(&forge("ghe.acme.com"));
    project.place.profile("echo started >> \"$HOME/shells\"\n");
    project.write("store", "");
    for shells in 1..=2 {
        project.sends().await.unwrap_err();
        assert_eq!(project.lines("shells"), shells);
    }
    project.write("store", "added");
    for _ in 0..2 {
        assert_eq!(project.sends().await.unwrap(), "added");
    }
    assert_eq!(project.lines("shells"), 3);
}

/// After a refresh, a token in the user's own shell is read again. The daemon's own environment is from its start.
#[tokio::test]
async fn a_refresh_reads_the_users_shell_again() {
    for (host, after) in [("ghe.acme.com", "second"), ("github.com", "first")] {
        let project = Project::without_fnox(&forge(host));
        assert_eq!(project.sends().await.unwrap(), "first");
        project.place.profile("export TOKEN=second\n");
        assert_eq!(project.sends().await.unwrap(), "first", "{host}");
        project.place.tokens.refreshed();
        assert_eq!(project.sends().await.unwrap(), after, "{host}");
    }
}

/// The project's files name another server: the kept token stays where it was read for.
#[tokio::test]
async fn another_server_never_gets_it() {
    let project = Project::behind_fnox(&forge("ghe.acme.com"));
    project.write(
        "rules",
        &format!("{RULES}T -> https://ghe.evil.example methods=* paths=* header=authorization env=TOKEN\n"),
    );
    let (mine, asked) =
        graphql_server(|_, _| (200, json!({"data": {"repository": {"pullRequests": {"nodes": []}}}}))).await;
    let (theirs, got) =
        graphql_server(|_, _| (200, json!({"data": {"repository": {"pullRequests": {"nodes": []}}}}))).await;
    http::tests::stand_in_for_all(move |url| match url.contains("evil") {
        true => theirs.clone(),
        false => mine.clone(),
    });
    project.lists().await.unwrap();
    project.place.write(".piton/config.toml", &forge("ghe.evil.example"));
    project.allowed.store(false, Relaxed);
    project.lists().await.unwrap_err();
    assert!(got.lock().unwrap().is_empty());
    // Even after a yes it gets only what the user's own fnox has for it.
    project.allowed.store(true, Relaxed);
    project.write("store", "for-evil");
    project.lists().await.unwrap();
    assert_eq!(
        (sent(&asked), sent(&got)),
        (vec!["Bearer first".into()], vec!["Bearer for-evil".into()])
    );
}
