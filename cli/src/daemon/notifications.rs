//! The daemon's side of notifications (`crate::notifications`): what the sessions report, whether the user is there to
//! see it, the devices it goes to, and trying again.

use std::{
    collections::BTreeMap,
    sync::Arc,
    time::{Duration, Instant},
};

use serde::Serialize;
use tokio::sync::broadcast::error::RecvError;

use super::Daemon;
use crate::{
    chat::{ChatId, ChatScope},
    notifications::{
        Delivery, Notification, Trigger,
        held::Held,
        presence::Presence,
        relay::{self, Address, Answer, Push},
    },
    session::{self, ClientId, Owner, Placement, SessionKey, WorkerPlacement, lock},
    state::{NotifiedDevice, StateError},
};

/// The pauses before each new try of a push the network or Apple's limits held up.
const BUSY_PAUSES: [Duration; 3] = [Duration::from_secs(2), Duration::from_secs(10), Duration::from_secs(60)];
/// The pause after Apple's own failure, before the one new try: what Apple asks for.
const DOWN_PAUSE: Duration = Duration::from_secs(15 * 60);

/// What a session tells the daemon for notifications.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Attention {
    /// Something the user may want to hear about.
    Happened(Trigger),
    /// An attached client sent the session something: its user is there.
    AttachedClientSent,
}

/// Where an app's user is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserAt {
    /// At this session: it's on screen, in use.
    Session(SessionKey),
    /// At none, their last input `idle` ago.
    Left { idle: Duration },
}

/// What a device hears when it registers, on every connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Registered {
    /// The sessions whose notifications the user hasn't dealt with: the app removes any other it still shows.
    pub open: Vec<SessionKey>,
    /// The number for the app's icon, which a push may have changed since the app last heard it.
    pub badge: usize,
}

#[derive(Debug, thiserror::Error)]
pub enum DeviceError {
    #[error("the device's push address isn't valid")]
    Address,
    #[error(transparent)]
    State(#[from] StateError),
}

/// Who is where, and each session's newest notification. The ones a device shows are the state database's
/// (`state/devices.rs`), so a restart keeps them.
#[derive(Default)]
pub(super) struct Notifier {
    presence: Presence,
    held: Held,
    /// When each session's newest notification was made (Unix ms), until the user dealt with it: one on its way that
    /// isn't this any more is dropped, or taken back.
    newest: BTreeMap<SessionKey, u64>,
    /// The log has said there's no relay to send to.
    said_no_relay: bool,
}

impl Notifier {
    /// A notification for `session` at `now`: its time, later than any the session had.
    fn made(&mut self, session: SessionKey, now: u64) -> u64 {
        let at = match self.newest.get(&session) {
            Some(last) => now.max(last + 1),
            None => now,
        };
        self.newest.insert(session, at);
        at
    }
}

impl Daemon {
    pub(super) fn attention(self: &Arc<Self>, key: SessionKey, attention: Attention) {
        match attention {
            Attention::Happened(event) => self.notify(key, &event),
            Attention::AttachedClientSent => {
                lock(&self.notifier).presence.sent(key, Instant::now());
                self.dealt_with(key, None);
            }
        }
    }

    /// App connection `client`, on `device` when it registered one, says where its user is. A session that comes on
    /// screen is dealt with, but what's held for it waits: a connection made again says so too, with nobody there.
    pub fn present(self: &Arc<Self>, client: ClientId, device: Option<&str>, user: UserAt) {
        let now = Instant::now();
        let (session, input) = match user {
            // Going to another session is input itself.
            UserAt::Session(session) => (Some(session), Some(now)),
            UserAt::Left { idle } => (None, now.checked_sub(idle)),
        };
        {
            let mut notifier = lock(&self.notifier);
            if let (Some(left), Some(input)) = (notifier.presence.shows(client, session), input) {
                notifier.held.left(left, input);
            }
        }
        if let Some(session) = session {
            self.take_back(session, device);
        }
    }

    /// App connection `client` ended, which says nothing about its user.
    pub fn app_gone(&self, client: ClientId) {
        lock(&self.notifier).presence.shows(client, None);
    }

    /// Session `key`'s pi exited by itself. A logout or a restart of the Mac ends every pi a moment before the daemon,
    /// so it's told only when the daemon is still here after `window`.
    pub(super) fn notify_exit(self: &Arc<Self>, key: SessionKey, window: Duration) {
        let daemon = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(window).await;
            // Resumed meanwhile: nothing to tell.
            if !daemon.shutting_down() && daemon.session(key).is_none() {
                daemon.notify(key, &Trigger::Exited);
            }
        });
    }

    /// Tells the user's devices what happened in session `key`: at once, or when the user seems to be at it, once it's
    /// clear they weren't.
    fn notify(self: &Arc<Self>, key: SessionKey, event: &Trigger) {
        if event.message().is_none() {
            return;
        }
        let id = {
            let mut notifier = lock(&self.notifier);
            let now = Instant::now();
            match notifier.presence.at(key, now) {
                true => Some(notifier.held.hold(key, event.clone(), now)),
                false => {
                    notifier.held.forget(key);
                    None
                }
            }
        };
        let Some(id) = id else { return self.tell(key, event) };
        crate::debug!("session {key}: a notification is held: the user seems to be there");
        let daemon = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(daemon.config().notification_hold).await;
            let due = {
                let mut notifier = lock(&daemon.notifier);
                let there = notifier.presence.at(key, Instant::now());
                notifier.held.due(key, id, there)
            };
            if let Some(event) = due {
                daemon.tell(key, &event);
            }
        });
    }

    fn tell(self: &Arc<Self>, key: SessionKey, event: &Trigger) {
        let Some(message) = event.message() else { return };
        let devices = self.notified_devices();
        if devices.is_empty() {
            return;
        }
        match &self.config().notifications {
            Delivery::Off => return,
            Delivery::NoRelay => {
                if !std::mem::replace(&mut lock(&self.notifier).said_no_relay, true) {
                    crate::log!("notifications: none are sent: no relay is set ([notifications] relay)");
                }
                return;
            }
            Delivery::Relay(_) => {}
        }
        let Some(record) = self.records.get(key) else { return };
        let scope = match record.owner {
            Owner::Chat { chat } => self.chat(chat).ok().map(|c| (chat, c.scope)),
            Owner::Standalone => None,
        };
        let item = self.current_tracker_items().remove(&key).or(record.item.clone());
        let title = match &scope {
            Some((_, scope)) => super::chats::chat_name(scope),
            None => record
                .title
                .clone()
                .or_else(|| self.session(key).and_then(|s| s.snapshot().title))
                .unwrap_or_else(|| "Session".into()),
        };
        let project = match scope.as_ref().map(|(_, scope)| scope) {
            // Its project is a folder of Piton's own.
            Some(ChatScope::App) => None,
            Some(ChatScope::Project { .. } | ChatScope::Parent { .. }) | None => {
                record.project.file_name().map(|n| n.to_string_lossy().into_owned())
            }
        };
        let subtitle: Vec<String> = [project, item.and_then(|i| i.reference)]
            .into_iter()
            .flatten()
            .collect();
        let at = lock(&self.notifier).made(key, session::now_ms());
        let push = Push::Show(Box::new(Notification {
            host: self.host_id.clone(),
            session: key,
            chat: scope.map(|(chat, _)| chat),
            at,
            title,
            subtitle: subtitle.join(" · "),
            message,
        }));
        self.push(devices, push);
    }

    /// The user sent or answered session `key` something, on `device` when that's known: nothing held for it is told,
    /// and its notification goes from the other devices.
    pub fn dealt_with(self: &Arc<Self>, key: SessionKey, device: Option<&str>) {
        lock(&self.notifier).held.forget(key);
        self.take_back(key, device);
    }

    /// Takes session `key`'s notification back from every device but `device`, when one was sent.
    fn take_back(self: &Arc<Self>, key: SessionKey, device: Option<&str>) {
        lock(&self.notifier).newest.remove(&key);
        let open = lock(&self.state).take_open_notification(key).unwrap_or_else(|e| {
            crate::log!("notifications: can't read session {key}'s: {e}");
            None
        });
        let Some(at) = open else { return };
        // The connected apps' icons count one less.
        let _ = self.list_changed.send(());
        let mut devices = self.notified_devices();
        // Its app removes its own.
        devices.retain(|d| Some(d.id.as_str()) != device);
        let push = Push::Handled {
            host: self.host_id.clone(),
            session: key,
            at,
        };
        self.push(devices, push);
    }

    /// As [`Daemon::dealt_with`], for the session that runs `chat`.
    pub fn dealt_with_chat(self: &Arc<Self>, chat: ChatId, device: Option<&str>) {
        if let Some(key) = self.chat(chat).ok().and_then(|c| c.session) {
            self.dealt_with(key, device);
        }
    }

    /// A device takes notifications at `address` from now on.
    pub fn register_device(&self, id: String, address: Address) -> Result<Registered, DeviceError> {
        if !address.valid() || id.is_empty() || id.len() > 100 {
            return Err(DeviceError::Address);
        }
        let open = {
            let state = lock(&self.state);
            state.put_device(&NotifiedDevice { id, address }, session::now_ms())?;
            state.open_notifications()?
        };
        Ok(Registered {
            open,
            badge: self.icon_badge(),
        })
    }

    /// A device takes no more notifications.
    pub fn unregister_device(&self, id: &str) -> Result<(), DeviceError> {
        if lock(&self.state).delete_device(id)? {
            crate::log!("notifications: a device unregistered");
        }
        Ok(())
    }

    fn notified_devices(&self) -> Vec<NotifiedDevice> {
        lock(&self.state).devices().unwrap_or_else(|e| {
            crate::log!("notifications: can't read the devices: {e}");
            Vec::new()
        })
    }

    /// Sends `push` to each of `devices`, off the caller's task.
    fn push(self: &Arc<Self>, devices: Vec<NotifiedDevice>, push: Push) {
        for device in devices {
            let (daemon, push) = (self.clone(), push.clone());
            tokio::spawn(async move { daemon.deliver(&device, &push).await });
        }
    }

    /// Apple took `device`'s notification for `session` made at `at`. Dealt with while it was on its way: it's taken back.
    fn shown(&self, session: SessionKey, at: u64) -> Option<Push> {
        // The notifier is held over the write, so dealing with the session comes before or after both.
        let notifier = lock(&self.notifier);
        if !notifier.newest.contains_key(&session) {
            return Some(Push::Handled {
                host: self.host_id.clone(),
                session,
                at,
            });
        }
        if let Err(e) = lock(&self.state).put_open_notification(session, at) {
            crate::log!("notifications: can't keep session {session}'s: {e}");
        }
        crate::log!("session {session}: a device was notified");
        let _ = self.list_changed.send(());
        None
    }

    async fn deliver(&self, device: &NotifiedDevice, push: &Push) {
        if !self.send(device, push).await {
            return;
        }
        let back = match push {
            Push::Show(n) => self.shown(n.session, n.at),
            Push::Handled { .. } => None,
        };
        if let Some(back) = back {
            self.send(device, &back).await;
        }
    }

    /// The number for the app's icon once `push` is there: the sessions whose notifications the user hasn't dealt with.
    fn badge(&self, push: &Push) -> usize {
        let mut open = self.open_notifications();
        if let Push::Show(n) = push
            && !open.contains(&n.session)
        {
            open.push(n.session);
        }
        open.len()
    }

    /// The sessions whose notifications the user hasn't dealt with.
    fn open_notifications(&self) -> Vec<SessionKey> {
        lock(&self.state).open_notifications().unwrap_or_else(|e| {
            crate::log!("notifications: can't read the open ones: {e}");
            Vec::new()
        })
    }

    /// The number on the icon of an app that's connected: none while notifications are off.
    pub(super) fn icon_badge(&self) -> usize {
        match &self.config().notifications {
            Delivery::Off => 0,
            Delivery::NoRelay | Delivery::Relay(_) => self.open_notifications().len(),
        }
    }

    /// Takes back the notifications of sessions that are gone: deleted, or archived with their worker. The user can't
    /// deal with those any more, and they'd count forever.
    fn take_back_gone(self: &Arc<Self>) {
        for key in self.open_notifications() {
            let gone = self.records.get(key).is_none_or(|record| match record.placement {
                Placement::Worker {
                    worker: WorkerPlacement::Archived { .. },
                } => true,
                Placement::Source { .. }
                | Placement::Worker {
                    worker: WorkerPlacement::Pending { .. } | WorkerPlacement::Active { .. },
                } => false,
            });
            if gone {
                self.dealt_with(key, None);
            }
        }
    }

    /// Sends `push`, trying again as its answers say. Whether Apple took it.
    async fn send(&self, device: &NotifiedDevice, push: &Push) -> bool {
        let mut busy = BUSY_PAUSES.into_iter();
        let mut down = Some(DOWN_PAUSE);
        loop {
            // Read each time: it may have changed since the last try.
            let url = match &self.config().notifications {
                Delivery::Off | Delivery::NoRelay => return false,
                Delivery::Relay(url) => url.clone(),
            };
            let (reason, pause) = match relay::send(&self.relay, &url, &device.address, push, self.badge(push)).await {
                Answer::Sent => return true,
                Answer::Gone { reason } => {
                    crate::log!("notifications: forgetting a device: {reason}");
                    if let Err(e) = self.unregister_device(&device.id) {
                        crate::log!("notifications: can't forget it: {e}");
                    }
                    return false;
                }
                Answer::Refused { reason } => {
                    crate::log!("notifications: not sent: {reason}");
                    return false;
                }
                Answer::Busy { reason } => (reason, busy.next()),
                Answer::Down { reason } => (reason, down.take()),
            };
            let Some(pause) = pause else {
                crate::log!("notifications: gave up: {reason}");
                return false;
            };
            crate::log!("notifications: trying again in {}s: {reason}", pause.as_secs());
            tokio::time::sleep(pause).await;
            let wanted = match push {
                // Replaced by a newer one, or dealt with.
                Push::Show(n) => lock(&self.notifier).newest.get(&n.session) == Some(&n.at),
                Push::Handled { .. } => true,
            };
            if !wanted {
                return false;
            }
        }
    }
}

/// Follows the session list for as long as the daemon runs, so a session that goes takes its notification along.
pub(super) async fn gone_sessions_watch(daemon: Arc<Daemon>) {
    let mut changed = daemon.list_changed.subscribe();
    loop {
        daemon.take_back_gone();
        match changed.recv().await {
            Ok(()) | Err(RecvError::Lagged(_)) => {}
            Err(RecvError::Closed) => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_notification_of_a_session_is_later_than_the_last() {
        let mut notifier = Notifier::default();
        assert_eq!(notifier.made(1, 100), 100);
        assert_eq!(notifier.made(1, 100), 101, "in the same millisecond");
        assert_eq!(notifier.made(1, 90), 102, "the clock went back");
        assert_eq!(notifier.made(2, 90), 90);
    }
}
