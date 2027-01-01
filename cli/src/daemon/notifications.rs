//! The daemon's side of notifications (`crate::notifications`): what the sessions report, whether the user is there to
//! see it, the devices it goes to, and trying again.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::{Duration, Instant},
};

use serde::Serialize;
use tokio::sync::broadcast::error::RecvError;

use super::{Daemon, route::RouteError};
use crate::{
    chat::{ChatId, ChatSubject},
    notifications::{
        LocalNotification, Message, Notification, PushDelivery, Telling, Trigger,
        held::{Held, HeldId},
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
    /// Questions the user saw, by id, aren't open any more: answered, or ended without an answer.
    QuestionsClosed(Vec<String>),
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
    /// The unread sessions whose newest notification still stands: the app removes any other's it still shows.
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

/// Who is where, and what's held for them. The unread sessions are the state database's (`state/unread.rs`).
#[derive(Default)]
pub(super) struct Notifier {
    presence: Presence,
    held: Held,
    /// The sessions whose newest notification is about a question.
    asked: BTreeMap<SessionKey, AskedNotification>,
    /// The sessions deleted while unread, each with when its newest unread thing happened, until their notifications are
    /// taken back ([`Daemon::read_gone`]).
    deleted: Vec<(SessionKey, u64)>,
    /// The log has said there's no relay to send to.
    said_no_relay: bool,
}

/// A notification about a question. It stands while the question is open; the session stays unread after that, since
/// something happened there that the user hasn't seen.
struct AskedNotification {
    question: String,
    at: u64,
    open: bool,
}

impl Notifier {
    /// Whether `session`'s notification of `at` still says something true.
    fn stands(&self, session: SessionKey, at: u64) -> bool {
        self.asked
            .get(&session)
            .is_none_or(|asked| asked.open || asked.at != at)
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
            Attention::QuestionsClosed(questions) => self.questions_closed(key, &questions),
        }
    }

    /// `questions` of session `key` closed: a notification about one of them goes from every device. After an answer the
    /// session is read already, and it went with that.
    fn questions_closed(self: &Arc<Self>, key: SessionKey, questions: &[String]) {
        let at = {
            let mut notifier = lock(&self.notifier);
            let asked = notifier.asked.get_mut(&key);
            let Some(asked) = asked.filter(|asked| asked.open && questions.contains(&asked.question)) else {
                return;
            };
            asked.open = false;
            asked.at
        };
        // Whichever way it was told: push may have been turned on or off since. No receiver: no Mac app is open.
        let _ = self.local_notifications.send(Arc::new(LocalNotification::Handled {
            host: self.host_id.clone(),
            session: key,
            at,
        }));
        let push = Push::Handled {
            host: self.host_id.clone(),
            session: key,
            at,
        };
        self.push(self.notified_devices(), push);
    }

    /// App connection `client`, on `device` when it registered one, says where its user is. A session that comes on
    /// screen is read, but what's held for it waits: a connection made again says so too, with nobody there.
    pub fn present(self: &Arc<Self>, client: ClientId, device: Option<&str>, user: UserAt) {
        let now = Instant::now();
        let (session, input) = match user {
            // Going to another session is input itself.
            UserAt::Session(session) => (Some(session), Some(now)),
            UserAt::Left { idle } => (None, now.checked_sub(idle)),
        };
        self.shows(client, session, input);
        if let Some(session) = session {
            self.read(session, device);
        }
    }

    /// App connection `client` ended, which says nothing about its user.
    pub fn app_gone(self: &Arc<Self>, client: ClientId) {
        self.shows(client, None, None);
    }

    /// App connection `client` shows `session` from now on, or none, its user's last input at `input` when that's known.
    fn shows(self: &Arc<Self>, client: ClientId, session: Option<SessionKey>, input: Option<Instant>) {
        let mut notifier = lock(&self.notifier);
        let Some(left) = notifier.presence.shows(client, session) else {
            return;
        };
        let waits = notifier.held.left(left, input, Instant::now());
        drop(notifier);
        for id in waits {
            self.tell_when_due(left, id);
        }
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

    /// Tells the user what happened in session `key`, as its [`Telling`] says: at once, or when the user seems to be at
    /// it, once it's clear they weren't or left a question unanswered.
    pub(super) fn notify(self: &Arc<Self>, key: SessionKey, event: &Trigger) {
        let telling = event.telling();
        match telling {
            Telling::Push(_) => {}
            // Work an agent drives in any other session is its business: its parent's chat hears of it.
            Telling::Unread if self.runs_parent_chat(key) => {}
            Telling::Unread | Telling::Nothing => return,
        }
        let id = {
            let mut notifier = lock(&self.notifier);
            let now = Instant::now();
            match notifier.presence.at(key, now) {
                true => Some(notifier.held.hold(key, event.clone(), now)),
                false => {
                    match telling {
                        Telling::Push(_) => notifier.held.forget_news(key),
                        // What a push still has to tell stays held.
                        Telling::Unread | Telling::Nothing => notifier.held.forget_unread(key),
                    }
                    None
                }
            }
        };
        let Some(id) = id else { return self.tell(key, event) };
        crate::debug!("session {key}: a notification is held: the user seems to be there");
        self.tell_when_due(key, id);
    }

    /// Comes back for what's held for session `key` when its wait `id` is over.
    fn tell_when_due(self: &Arc<Self>, key: SessionKey, id: HeldId) {
        let daemon = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(daemon.config().notification_hold).await;
            let open = daemon.session(key).map(|s| s.snapshot().questions).unwrap_or_default();
            let due = {
                let mut notifier = lock(&daemon.notifier);
                let there = notifier.presence.at(key, Instant::now());
                notifier.held.due(key, id, there, &open)
            };
            if let Some(event) = due {
                daemon.tell(key, &event);
            }
        });
    }

    /// Marks session `key` unread, and unless that's all, tells the user: their devices by push when that's on, else the
    /// open Mac apps, which show it themselves.
    fn tell(self: &Arc<Self>, key: SessionKey, event: &Trigger) {
        let message = match event.telling() {
            Telling::Push(message) => message,
            Telling::Unread => {
                if let Err(e) = self.keep_unread(key) {
                    crate::log!("session {key}: can't mark it unread: {e}");
                }
                return;
            }
            Telling::Nothing => return,
        };
        let at = match lock(&self.state).put_unread(key, session::now_ms()) {
            Ok(Some(at)) => at,
            // Deleted meanwhile.
            Ok(None) => return,
            Err(e) => {
                crate::log!("session {key}: can't mark it unread: {e}");
                return;
            }
        };
        {
            let asked = &mut lock(&self.notifier).asked;
            match event {
                Trigger::Asked(question) => {
                    let question = question.id.clone();
                    asked.insert(
                        key,
                        AskedNotification {
                            question,
                            at,
                            open: true,
                        },
                    );
                }
                Trigger::Settled(_)
                | Trigger::StartFailed { .. }
                | Trigger::Exited
                | Trigger::DeleteFailed { .. }
                | Trigger::ClearFailed { .. }
                | Trigger::ProcessLeft { .. } => {
                    asked.remove(&key);
                }
            }
        }
        let _ = self.list_changed.send(());
        let Some(notification) = self.notification(key, at, message) else {
            return;
        };
        match &self.config().push {
            PushDelivery::Relay(_) => self.push(self.notified_devices(), Push::Show(Box::new(notification))),
            PushDelivery::NoRelay => {
                if !std::mem::replace(&mut lock(&self.notifier).said_no_relay, true) {
                    crate::log!("notifications: none are pushed: no relay is set ([notifications.push] relay)");
                }
                self.show_on_macs(key, notification);
            }
            PushDelivery::Off => self.show_on_macs(key, notification),
        }
    }

    /// Hands the open Mac apps a notification to show themselves.
    fn show_on_macs(&self, key: SessionKey, notification: Notification) {
        // No receiver: no app is connected, and the session stays unread.
        if let Ok(apps) = self.local_notifications.send(Arc::new(notification.into())) {
            crate::debug!("session {key}: a notification went to {apps} Mac app(s)");
        }
    }

    /// What the open Mac apps show and take back themselves, from now on.
    pub fn local_notifications(&self) -> tokio::sync::broadcast::Receiver<Arc<LocalNotification>> {
        self.local_notifications.subscribe()
    }

    /// `message` about session `key`, with the session's own names. `None` for a session that's gone.
    fn notification(&self, key: SessionKey, at: u64, message: Message) -> Option<Notification> {
        let record = self.records.get(key)?;
        let chat = match record.owner {
            Owner::Chat { chat } => self.chat(chat).ok(),
            Owner::Standalone => None,
        };
        let item = self.current_tracker_items().remove(&key).or(record.item.clone());
        let title = match &chat {
            Some(chat) => super::chats::chat_name(&chat.subject),
            None => record
                .title
                .clone()
                .or_else(|| self.session(key).and_then(|s| s.snapshot().title))
                // One that failed before it had a title.
                .or_else(|| item.as_ref().map(|item| item.title.clone()))
                .unwrap_or_else(|| "Session".into()),
        };
        let project = match chat.as_ref().map(|chat| &chat.subject) {
            // Its project is a folder of Piton's own.
            Some(ChatSubject::App | ChatSubject::Scope { .. }) => None,
            Some(ChatSubject::Project { .. } | ChatSubject::Parent { .. }) | None => {
                record.project.file_name().map(|n| n.to_string_lossy().into_owned())
            }
        };
        let subtitle: Vec<String> = [project, item.and_then(|i| i.reference)]
            .into_iter()
            .flatten()
            .collect();
        Some(Notification {
            host: self.host_id.clone(),
            session: key,
            chat: chat.map(|chat| chat.id),
            at,
            title,
            subtitle: subtitle.join(" · "),
            message,
        })
    }

    /// The user sent or answered session `key` something, on `device` when that's known: nothing held for it is told,
    /// and it's read.
    pub fn dealt_with(self: &Arc<Self>, key: SessionKey, device: Option<&str>) {
        lock(&self.notifier).held.forget_news(key);
        self.read(key, device);
    }

    /// The user keeps session `key` for later: it's unread again, until they open or answer it. No device is notified.
    pub fn mark_unread(&self, key: SessionKey) -> Result<(), RouteError> {
        if self.records.get(key).is_none() {
            return Err(RouteError::Unknown { key });
        }
        // They were there: what's held for them isn't told later.
        lock(&self.notifier).held.forget_all(key);
        match self.keep_unread(key)? {
            true => Ok(()),
            // Deleted since it was looked up.
            false => Err(RouteError::Unknown { key }),
        }
    }

    /// Session `key` is unread, and no device is notified. One that's unread already keeps its time: a notification on its
    /// way is known by it. `false` when there's no such session any more.
    fn keep_unread(&self, key: SessionKey) -> Result<bool, StateError> {
        {
            let state = lock(&self.state);
            if state.unread_at(key)?.is_none() && state.put_unread(key, session::now_ms())?.is_none() {
                return Ok(false);
            }
        }
        let _ = self.list_changed.send(());
        Ok(true)
    }

    /// Whether session `key` runs an Epic's or a parent Task's chat.
    fn runs_parent_chat(&self, key: SessionKey) -> bool {
        self.recipient_of(key)
            .is_some_and(|recipient| self.is_parent_chat(recipient))
    }

    /// Session `key` isn't unread any more: its notification goes from every device but `device`.
    fn read(self: &Arc<Self>, key: SessionKey, device: Option<&str>) {
        let unread = lock(&self.state).take_unread(key).unwrap_or_else(|e| {
            crate::log!("session {key}: can't mark it read: {e}");
            None
        });
        lock(&self.notifier).asked.remove(&key);
        let Some(at) = unread else { return };
        let _ = self.list_changed.send(());
        self.take_back(key, at, device);
    }

    /// Session `key`'s notification, up to `at`, goes from every device but `device`.
    fn take_back(self: &Arc<Self>, key: SessionKey, at: u64, device: Option<&str>) {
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
        let mut open = {
            let state = lock(&self.state);
            state.put_device(&NotifiedDevice { id, address }, session::now_ms())?;
            state.unread_sessions()?
        };
        {
            let notifier = lock(&self.notifier);
            open.retain(|session| notifier.asked.get(session).is_none_or(|asked| asked.open));
        }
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

    /// A device was told what happened in `session` at `at`. Read while that was on its way, or its question closed: it's
    /// taken back.
    fn shown(&self, session: SessionKey, at: u64) -> Option<Push> {
        match self.unread_at(session) {
            Some(_) if lock(&self.notifier).stands(session, at) => {
                crate::log!("session {session}: a device was notified");
                None
            }
            Some(_) | None => Some(Push::Handled {
                host: self.host_id.clone(),
                session,
                at,
            }),
        }
    }

    fn unread_at(&self, session: SessionKey) -> Option<u64> {
        lock(&self.state).unread_at(session).unwrap_or_else(|e| {
            crate::log!("session {session}: can't tell whether it's unread: {e}");
            None
        })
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

    /// The sessions where something happened the user hasn't seen: the session list marks them.
    pub(super) fn unread_sessions(&self) -> BTreeSet<SessionKey> {
        match lock(&self.state).unread_sessions() {
            Ok(sessions) => sessions.into_iter().collect(),
            Err(e) => {
                crate::log!("can't read the unread sessions: {e}");
                BTreeSet::new()
            }
        }
    }

    /// The number on the icons of the apps push reaches, the unread sessions: none while it's off, since a closed app's
    /// number would never change.
    pub(super) fn icon_badge(&self) -> usize {
        match &self.config().push {
            PushDelivery::Off => 0,
            PushDelivery::NoRelay | PushDelivery::Relay(_) => self.unread_sessions().len(),
        }
    }

    /// The number on the icon of a connected app on `device`: a Mac's counts whether or not push is on.
    pub(super) fn connected_badge(&self, device: crate::config::Device) -> usize {
        match device {
            crate::config::Device::Mac => self.unread_sessions().len(),
            crate::config::Device::Iphone | crate::config::Device::Ipad => self.icon_badge(),
        }
    }

    /// Session `key` was deleted, its mark with it, which said that something happened at `at`: its notification is taken
    /// back once the list's change is told, or the daemon has started.
    pub(super) fn unread_deleted(&self, key: SessionKey, at: u64) {
        lock(&self.notifier).deleted.push((key, at));
    }

    /// Takes back the notifications of the sessions that are gone: deleted, or archived with their worker. The user can't
    /// open those any more. An archived one is read, or it would count forever.
    fn read_gone(self: &Arc<Self>) {
        let deleted = std::mem::take(&mut lock(&self.notifier).deleted);
        for (key, at) in deleted {
            {
                let mut notifier = lock(&self.notifier);
                notifier.held.forget_news(key);
                notifier.asked.remove(&key);
            }
            self.take_back(key, at, None);
        }
        for key in self.unread_sessions() {
            let archived = self.records.get(key).is_some_and(|record| match record.placement {
                Placement::Worker {
                    worker: WorkerPlacement::Archived { .. },
                } => true,
                Placement::Source { .. }
                | Placement::Worker {
                    worker: WorkerPlacement::Pending { .. } | WorkerPlacement::Active { .. },
                } => false,
            });
            if archived {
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
            let url = match &self.config().push {
                PushDelivery::Off | PushDelivery::NoRelay => return false,
                PushDelivery::Relay(url) => url.clone(),
            };
            let (reason, pause) = match relay::send(&self.relay, &url, &device.address, push, self.icon_badge()).await {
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
                // Replaced by a newer one, read, or about a question that closed.
                Push::Show(n) => {
                    self.unread_at(n.session) == Some(n.at) && lock(&self.notifier).stands(n.session, n.at)
                }
                Push::Handled { .. } => true,
            };
            if !wanted {
                return false;
            }
        }
    }
}

/// Follows the session list for as long as the daemon runs, so a session that goes isn't unread for good.
pub(super) async fn gone_sessions_watch(daemon: Arc<Daemon>) {
    let mut changed = daemon.list_changed.subscribe();
    loop {
        daemon.read_gone();
        match changed.recv().await {
            Ok(()) | Err(RecvError::Lagged(_)) => {}
            Err(RecvError::Closed) => return,
        }
    }
}
