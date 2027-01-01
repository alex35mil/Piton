//! The session task's stop sequence: close stdin, then SIGTERM, then SIGKILL, each after its deadline (a launch whose pi
//! never started has no stdin to close for: SIGTERM at once); and what a stop now would lose, which the user's restart
//! asks about first.

use super::*;

/// How long a fnox that never started pi may take to end after SIGTERM.
const STALLED_KILL_AFTER: Duration = Duration::from_secs(2);

impl SessionTask {
    /// Starts stopping pi for `reason`; a later stop only waits for the first, but one that ends the session holds over a
    /// launch that's stopped to be started again.
    pub(super) fn begin_stop(&mut self, reason: StopReason, done: Option<oneshot::Sender<StopOutcome>>) {
        self.stop_waiters.extend(done);
        if let Some(stopping) = &mut self.stopping {
            match (stopping.reason, reason) {
                (StopReason::GivenUp, StopReason::Requested | StopReason::DaemonShutdown) => {
                    stopping.reason = reason;
                    self.sync_shared();
                }
                (StopReason::GivenUp, StopReason::Restart | StopReason::GivenUp)
                | (StopReason::Requested | StopReason::DaemonShutdown | StopReason::Restart, _) => {}
            }
            return;
        }
        self.pi_tx = None; // closes pi's stdin once the writer drains
        let (phase, deadline) = match reason {
            StopReason::Requested | StopReason::DaemonShutdown | StopReason::Restart => {
                (StopPhase::Closing, self.config.stop.terminate_after.get())
            }
            StopReason::GivenUp => {
                self.signal(Signal::SIGTERM);
                (StopPhase::Terminating, STALLED_KILL_AFTER)
            }
        };
        self.stopping = Some(Stopping {
            reason,
            phase,
            deadline: Instant::now() + deadline,
        });
        self.sync_shared();
    }

    /// The user's restart: begins the stop, unless something would be lost and the user didn't say to interrupt it. One
    /// already stopping isn't asked about: what it had is lost to that stop.
    pub(super) fn restart(&mut self, interrupt: bool) -> Result<(), Unfinished> {
        let unfinished = self.unfinished();
        if !interrupt && self.stopping.is_none() && unfinished != Unfinished::default() {
            return Err(unfinished);
        }
        self.begin_stop(StopReason::Restart, None);
        Ok(())
    }

    /// What ending pi now would lose. The session's status lags behind what was sent to pi, so this also counts what pi
    /// has but hasn't reported yet: a prompt before its `agent_start`, a compaction before its `compaction_start`.
    pub(super) fn unfinished(&mut self) -> Unfinished {
        let compacting = self.pending.values().any(|p| match p {
            Pending::Internal(command) => match command {
                Internal::Compact => true,
                Internal::State
                | Internal::Entries
                | Internal::SessionStats
                | Internal::SetModel(_)
                | Internal::SetThinking(_) => false,
            },
            Pending::Client { .. }
            | Pending::View { .. }
            | Pending::Send { .. }
            | Pending::SettledStats
            | Pending::NewConversation { .. } => false,
        });
        Unfinished {
            working: self.replay.working()
                || !self.prompts.is_empty()
                || self.view.arrivals_mut().run_may_be_active()
                || compacting,
            needs_input: self.questions.showing(),
            queued: self.view.queue_mut().messages().len(),
        }
    }

    /// Whether the daemon is restarting this session: prompts are refused until the new pi runs.
    pub(super) fn restarting(&self) -> bool {
        match self.stopping.as_ref().map(|s| s.reason) {
            Some(StopReason::Restart) => true,
            Some(StopReason::Requested | StopReason::DaemonShutdown | StopReason::GivenUp) | None => false,
        }
    }

    pub(super) fn advance_stop(&mut self) {
        let Some(stopping) = &mut self.stopping else {
            return;
        };
        let key = lock(&self.shared).key;
        let (signal, next, after) = match stopping.phase {
            StopPhase::Closing => {
                crate::log!("session {key}: pi didn't exit after stdin closed; sending SIGTERM");
                (
                    Signal::SIGTERM,
                    StopPhase::Terminating,
                    self.config.stop.kill_after.get(),
                )
            }
            StopPhase::Terminating => {
                crate::log!("session {key}: pi didn't exit after SIGTERM; sending SIGKILL");
                (Signal::SIGKILL, StopPhase::Killed, Duration::from_secs(3600))
            }
            StopPhase::Killed => return,
        };
        stopping.phase = next;
        stopping.deadline = Instant::now() + after;
        self.signal(signal);
    }

    pub(super) fn signal(&self, signal: Signal) {
        if let Some(pgid) = self.pgid {
            let _ = killpg(pgid, signal);
        }
    }
}
