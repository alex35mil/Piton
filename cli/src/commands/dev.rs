//! `piton dev up|stop|check`: the dev instance (`crate::dev`), which `mise run dev` drives. Debug builds only.

use std::process::ExitCode;

use super::DevAction;
use crate::{
    config::Build,
    dev::{self, DevError, Instance, Seed},
};

/// Exit code for an invalid seed, so a caller can tell it from an instance that didn't start.
const EXIT_INVALID: u8 = 2;

/// Why `build` has no dev instance: a release build's daemon never moves its socket, so it would be the installed one.
fn refusal(build: Build) -> Option<&'static str> {
    match build {
        Build::Debug => None,
        Build::Release => Some("`piton dev` is for a checkout's debug build (`mise run dev`)"),
    }
}

pub fn run(action: &DevAction) -> ExitCode {
    if let Some(why) = refusal(Build::CURRENT) {
        eprintln!("piton: {why}");
        return ExitCode::from(EXIT_INVALID);
    }
    let load = |seed: &Option<String>| match seed {
        Some(seed) => Seed::load(seed, &dev::committed_seeds()),
        None => Ok(Seed::empty()),
    };
    let (seed, root) = match action {
        DevAction::Check { seed, json } => {
            return match Seed::load(seed, &dev::committed_seeds()) {
                Ok(seed) if *json => {
                    println!("{}", serde_json::json!(seed));
                    ExitCode::SUCCESS
                }
                Ok(seed) => {
                    println!(
                        "ok: {} project(s), {} session(s)",
                        seed.projects.len(),
                        seed.session_count()
                    );
                    match seed.history_only_count() {
                        0 => {}
                        n => println!(
                            "note: {n} stopped session(s) without a `worker` won't be in the sidebar, only in the project's History"
                        ),
                    }
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("piton: {e}");
                    ExitCode::from(EXIT_INVALID)
                }
            };
        }
        DevAction::Up { seed, root } => match load(seed) {
            Ok(seed) => (Some(seed), root),
            Err(e) => {
                eprintln!("piton: {e}");
                return ExitCode::from(EXIT_INVALID);
            }
        },
        DevAction::Stop { root } => (None, root),
    };
    let instance = Instance::at(root.clone());
    let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(e) => {
            eprintln!("piton: {e}");
            return ExitCode::from(1);
        }
    };
    let done: Result<(), DevError> = runtime.block_on(async {
        match seed {
            Some(seed) => {
                let up = dev::up(instance, &seed).await?;
                println!(
                    "dev daemon listening on {} ({} seeded session(s)); log: {}",
                    up.socket.display(),
                    up.sessions,
                    up.log.display()
                );
            }
            None => match dev::stop(&instance).await? {
                true => println!("dev daemon stopped"),
                false => println!("no dev daemon was running"),
            },
        }
        Ok(())
    });
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("piton: {e}");
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_debug_builds_have_a_dev_instance() {
        assert_eq!(refusal(Build::Debug), None);
        assert!(refusal(Build::Release).is_some());
    }
}
