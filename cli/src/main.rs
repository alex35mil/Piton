mod address;
mod agent;
mod agreements;
mod apps;
mod browser;
mod chat;
mod code;
mod commands;
mod config;
mod daemon;
mod dev;
mod integrations;
mod launch;
mod logging;
mod mcp;
mod merge_queue;
mod messages;
mod notifications;
mod pi;
mod previews;
mod processes;
mod project;
mod project_apps;
mod relations;
mod search;
mod session;
mod setup;
mod state;
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        unused_imports,
        reason = "reading from and writing to a tracker (#1151, #1152) is the first use"
    )
)]
mod sync;
mod target;
mod tracker;
mod trust;
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "its callers come with the next Tasks of #1070")
)]
mod work;
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        unused_imports,
        reason = "saving an item's documents and files (#1125) is the first use"
    )
)]
mod work_files;
mod xcode_app;

use std::process::ExitCode;

/// `<package version> (<git commit>[-dirty])`, from build.rs.
pub const VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), " (", env!("PITON_BUILD"), ")");

fn main() -> ExitCode {
    // Invoked as `ssh` (the link a filtered network's sandbox finds first on PATH): the real ssh, through the gate.
    if launch::sandbox::network::ssh::invoked_as_ssh() {
        eprintln!("piton: can't run ssh: {}", launch::sandbox::network::ssh::exec_ssh());
        return ExitCode::from(255);
    }
    commands::main()
}
