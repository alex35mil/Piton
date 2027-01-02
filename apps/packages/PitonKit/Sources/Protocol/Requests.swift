import Foundation

// Requests on a `view` connection, and the hello that opens one.
// Mirrored from the daemon: see `Protocol.swift`.

/// A request on a `view` connection (without its id).
public enum Request: Sendable, Hashable {
    case sessionsList
    case sessionsSubscribe
    case daemonState
    /// Changes one setting of `scope`; `value: .null` returns it to the default (for a client setting, removes the
    /// section). `target` is a file for host and project settings, a device section for client ones.
    case settingsSet(scope: SettingScope, key: String, value: JSON, target: SettingTarget)
    /// Changes one entry of a per-entry setting (a map, the presets, `workers.clone.skipped_paths`), in the file `file` names only.
    case settingsEntry(
        scope: SettingScope, key: String, entry: String, file: SettingPlacement, change: SettingEntryChange)
    /// Changes bindings in the client file's keymap blocks, in one write: each edit to the last block with its context
    /// and device (appended when there's none), or to the block at an index.
    case keyboardEdit([KeymapBlockEdit])
    /// Switches host logging until the policy expires or the daemon restarts.
    case daemonLogging(LoggingPolicy)
    /// Every project under the daemon's roots, in their folders.
    case workspacesTree
    /// One list of the project's tracker's open items that no worker is for yet, for a creation route tab.
    case trackerIssues(project: ProjectID, list: TrackerList)
    /// The open items of the project's tracker that `query` finds: the item a reference names, or a text search.
    case trackerSearch(project: ProjectID, query: String)
    /// Favorites and recent projects.
    case projectsList
    /// Adds a project to the host's favorites, or removes it, by its folder: replies with the projects as they are now.
    case projectFavorite(project: String, favorite: Bool)
    /// A project's workers.
    case projectWorkers(project: ProjectID)
    /// A page of a project's stopped sessions.
    case projectSessions(project: ProjectID, before: UInt64?, limit: Int?)
    /// Opens a board or an item's page: all of it comes, then what changes.
    case workWatch(WorkSubject)
    case workUnwatch(WorkSubject)
    /// Items by number, reference, or words, in one project or all.
    case itemsSearch(query: String, project: ProjectID?)
    /// A change of the user's work. The same `key` again is applied once.
    case workChange(key: String, WorkChange)
    case documentRevisions(DocumentID)
    /// A piece of a revision's text, from the byte `from` on.
    case documentText(DocumentID, revision: Int, from: Int)
    /// A piece of a file of an item's work folder.
    case itemFile(content: String, from: Int)
    /// The scratch files of an attempt whose item is finished.
    case attemptScratch(AttemptID)
    /// Removes them, when they're still what was `seen`.
    case attemptRemoveScratch(AttemptID, seen: RemovableScratch)
    /// A project chosen for a new session, by its folder: its trust question first, else what the flow does next.
    case projectOpen(project: String)
    /// Saves a prompt box's text under its draft id: creates, saves, or (empty) deletes the draft. `at` is when it was
    /// typed (Unix ms).
    case draftSave(key: String, target: DraftTarget, text: MessageText, at: UInt64)
    /// Changes what a new session's draft is for.
    case draftRetarget(key: String, target: DraftTarget)
    /// Adds an image to a draft as `image` (this client's id for it), creating the draft for `target` when needed. Sent
    /// again with the same id, it adds nothing.
    case draftAttach(key: String, image: String, target: DraftTarget, mimeType: String, data: Data, at: UInt64)
    /// Removes one image from a draft.
    case draftDetach(key: String, image: String)
    /// One image of a draft, with its data.
    case draftImage(key: String, image: String)
    /// Creates a session from a saved new-session draft.
    case sessionCreate(draft: String, expected: DraftTarget)
    /// Runs a failed session's steps again; `approve` answers a new worker's protected-files question.
    case sessionRetry(SessionKey, approve: String?)
    /// Resumes a stopped session.
    case sessionResume(SessionKey)
    /// Resumes a project's pi session file that no record has.
    case sessionResumeFile(project: ProjectID, file: String)
    /// Discards a draft or a failed first run; cancels a failed resume.
    case sessionDiscard(SessionKey)
    case sessionRename(SessionKey, title: String)
    /// Marks a session unread, to keep it for later.
    case sessionMarkUnread(SessionKey)
    /// Flags a session with one of the host's kinds, or changes its flag; an empty note is none.
    case sessionFlag(SessionKey, kind: String, note: String)
    case sessionClearFlag(SessionKey)
    /// Every session with this kind of flag gets another, or none: the user removes the kind.
    case sessionReplaceFlag(kind: String, with: String?)
    /// The models a session can use, and what it starts with.
    case modelsList(ModelsFor)
    /// What a prompt box offers after a `/`.
    case commandsList(PromptPlace)
    /// A complete model choice: a live session's pi takes it from its next turn; a failed first run's retry launches
    /// with it.
    case sessionChoose(SessionKey, ModelChoice)
    /// Which workflow gates wait for the user in a session, live or stopped.
    case sessionSetGates(SessionKey, Gates)
    case sessionMcpServer(SessionKey, server: String, McpServerAction)
    case sessionProjectApp(SessionKey, name: String, ProjectAppAction)
    /// Deletes a session for good: its record and pi's file.
    case sessionDelete(SessionKey)
    /// Deletes a project's pi session file that no record has.
    case sessionDeleteFile(project: ProjectID, file: String)
    /// What deleting a worker would do.
    case workerDeleteCheck(path: String)
    /// Deletes a worker the user confirmed, with the check's `seen`.
    case workerDelete(path: String, seen: JSON, deleteSessions: Bool)
    /// Keep a worker whose deletion failed.
    case workerKeep(path: String)
    /// Try again to remove what's left of a deleted worker's files.
    case workerClear(path: String)
    /// The user's answer to a question `workspace` asked: for the repository and the grants it showed them.
    case trustDecide(workspace: String, TrustNeeded, decision: TrustDecision)
    case sessionStop(SessionKey)
    /// Restarts a live session on its conversation; without `interrupt`, one that would lose something isn't touched.
    case sessionRestart(SessionKey, interrupt: Bool)
    /// Has pi summarize a session's conversation now, between runs.
    case sessionCompact(SessionKey)
    /// Watches a session: a snapshot, or with `from` (a copy of its view) a catch-up.
    case sessionWatch(SessionKey, from: ResumePoint?, limit: Int?)
    case sessionUnwatch(SessionKey)
    case conversationHistory(SessionKey, before: ItemID, limit: Int?)
    /// The newest messages of any session, running or not, with every word of `query`.
    case sessionsSearch(query: String)
    /// Where `text` is in a session's whole conversation.
    case conversationFind(SessionKey, TextMatcher)
    /// The item that shows a message in a session's conversation.
    case conversationLocate(SessionKey, MessageRef)
    case sessionToolOutput(SessionKey, callID: String)
    /// One image's data, by the id in its reference block.
    case sessionImage(SessionKey, image: ImageID)
    /// What a session's agent showed the user, running or not.
    case previewsList(SessionKey)
    /// One variant's page, which the user opens: its revision is seen from now on.
    case previewPage(PreviewPageRef)
    /// Begins a comment on a preview, as a draft.
    case commentAdd(NewPreviewComment)
    /// A draft's text.
    case commentEdit(PreviewCommentRef, text: String)
    /// Deletes a draft.
    case commentDelete(PreviewCommentRef)
    /// Sends a preview's drafts to its session's agent.
    case commentsSend(PreviewID)
    /// The diff of the change a question is about, highlighted, by the question's id.
    case sessionFileReview(SessionKey, question: String)
    /// An `edit` or `write` call's diff, highlighted, by its call id.
    case sessionToolDiff(SessionKey, callID: String)
    /// The files of the session's checkout.
    case filesList(PromptPlace)
    case agentsList(PromptPlace)
    case agentFind(AgentAddress)
    /// One of a session's, highlighted; `preview`: only its first lines.
    case sessionFile(SessionKey, path: String, preview: Bool)
    /// The checkout's unstaged and staged changes.
    case sessionChanges(SessionKey)
    /// One changed file's diff, highlighted.
    case sessionChangeDiff(SessionKey, path: String, scope: DiffScope, preview: Bool)
    /// `code` highlighted as `language` (a fence's name); plain without one the core knows.
    case codeHighlight(language: String?, code: String)
    /// `messageID` is this client's id for the message: the daemon passes a message to pi once however often it's sent
    /// with the same id, so a send whose reply was lost can be repeated safely.
    /// A message; `draft` is the prompt box's draft, whose images go with it.
    case sessionSend(SessionKey, messageID: String, text: MessageText, mode: SendMode, draft: String?)
    case sessionAbort(SessionKey)
    /// A change to a queued message (the state's `queue`).
    case queue(SessionKey, QueueChange)
    case sessionAnswer(SessionKey, question: String, answer: QuestionAnswer)
    /// A plain yes to a question, from its notification: the host gives its first answer, as it was asked.
    case sessionApprove(SessionKey, question: String)
    /// The secrets the live sessions' fnox proxies use.
    case credentialsList
    /// Clears `secrets` from fnox's daemon and restarts the sessions that use them; `wait` once the user agreed to wait
    /// for busy ones.
    case credentialsRefresh(CredentialSecrets, wait: Bool)
    /// Cancels the refresh that waits.
    case credentialsCancel
    /// Opens the chat of a subject: finds or saves it; no pi starts.
    case chatOpen(ChatSubject)
    /// Sends a message to a chat: its session starts on the first one.
    case chatSend(ChatID, messageID: String, text: MessageText, mode: SendMode, draft: String?)
    /// Stops a chat's session; the next message resumes it.
    case chatStop(ChatID)
    /// Clear Context: the Assistant's or a project's chat starts a new session now.
    case chatClear(ChatID)
    /// Which workflow gates wait for the user in a chat, kept until changed: the changed ones, the others staying as the
    /// host has them.
    case chatSetGates(ChatID, [Gates.Gate: Bool])
    /// A chat's models, its own or the followed default; a live session takes them from its next turn. `over` is the
    /// default an own choice changes a part of: refused when the host's is another by now.
    case chatChoose(ChatID, ChatModels, over: ModelChoice?)
    /// A chat's essential memory.
    case chatMemory(ChatID)
    /// Changes one memory entry, as the user.
    case chatMemoryChange(ChatID, MemoryChange)
    /// The exchange a memory entry cites.
    case chatMemorySource(ChatID, entry: UInt32)
    /// Lists a chat in History again.
    case chatRestore(ChatID)
    /// Deletes a chat in History for good.
    case chatDelete(ChatID)
    /// Where the user is here: what happens in the session they're looking at is held.
    case presence(Presence.User)
    /// Sends notifications to this device: `device` is the app's own id for itself.
    case devicesRegister(device: String, PushAddress)
    /// Sends this device no more notifications.
    case devicesUnregister(device: String)

    /// Whether the reply can be large (an image's data, a file): such a reply holds the connection's probe back while it
    /// arrives (`Liveness.largeReply`).
    var hasLargeReply: Bool {
        switch self {
        case .sessionImage, .draftImage, .previewPage, .filesList, .sessionFile, .sessionChangeDiff,
            .documentText, .itemFile:
            true
        case .agentsList, .agentFind, .sessionsList, .sessionsSubscribe, .daemonState, .settingsSet, .settingsEntry,
            .keyboardEdit,
            .daemonLogging,
            .workspacesTree, .trackerIssues, .trackerSearch, .projectsList, .projectFavorite, .projectWorkers,
            .projectSessions, .workWatch, .workUnwatch, .itemsSearch, .workChange, .documentRevisions, .attemptScratch,
            .attemptRemoveScratch, .projectOpen,
            .draftSave, .draftRetarget, .draftAttach, .draftDetach, .sessionCreate,
            .sessionRetry, .sessionResume, .sessionResumeFile, .sessionDiscard, .sessionRename, .sessionMarkUnread,
            .sessionFlag, .sessionClearFlag, .sessionReplaceFlag,
            .modelsList, .commandsList,
            .sessionChoose, .sessionSetGates, .sessionMcpServer, .sessionProjectApp,
            .sessionDelete,
            .sessionDeleteFile,
            .workerDeleteCheck,
            .workerDelete, .workerKeep, .workerClear, .trustDecide, .sessionStop, .sessionRestart, .sessionCompact,
            .sessionWatch,
            .sessionUnwatch,
            .conversationHistory, .sessionsSearch, .conversationFind, .conversationLocate,
            .sessionToolOutput, .previewsList, .commentAdd, .commentEdit, .commentDelete, .commentsSend,
            .sessionFileReview, .sessionToolDiff, .sessionChanges, .codeHighlight,
            .sessionSend,
            .sessionAbort,
            .queue,
            .sessionAnswer, .sessionApprove, .credentialsList, .credentialsRefresh, .credentialsCancel, .chatOpen,
            .chatSend, .chatStop, .chatClear, .chatSetGates, .chatChoose, .chatMemory, .chatMemoryChange,
            .chatMemorySource, .chatRestore,
            .chatDelete, .presence, .devicesRegister, .devicesUnregister:
            false
        }
    }

    /// The request as a JSON object with `id`.
    public func json(id: String) -> JSON {
        var fields: [String: JSON] = ["id": .string(id)]
        func session(_ key: SessionKey) { fields["session"] = .integer(Int64(key)) }
        func comment(_ of: PreviewCommentRef) {
            fields["preview"] = .integer(Int64(of.preview))
            fields["number"] = .integer(Int64(of.number))
        }
        switch self {
        case .sessionsList:
            fields["type"] = .string("sessions.list")
        case .daemonState:
            fields["type"] = .string("daemon.state")
        case .settingsSet(let scope, let key, let value, let target):
            fields["type"] = .string("settings.set")
            fields["scope"] = .string(scope.rawValue)
            fields["key"] = .string(key)
            fields["value"] = value
            switch target {
            case .file(let local): if let local { fields["local"] = .bool(local) }
            case .section(let section): fields["section"] = .string(section.rawValue)
            }
        case .settingsEntry(let scope, let key, let entry, let file, let change):
            fields["type"] = .string("settings.entry")
            fields["scope"] = .string(scope.rawValue)
            fields["key"] = .string(key)
            fields["entry"] = .string(entry)
            fields["file"] = .string(file.rawValue)
            fields["change"] =
                switch change {
                case .set(let value): .object(["kind": .string("set"), "value": value])
                case .add(let value): .object(["kind": .string("add"), "value": value])
                case .rename(let to): .object(["kind": .string("rename"), "to": .string(to)])
                case .remove: .object(["kind": .string("remove")])
                case .move: .object(["kind": .string("move")])
                }
        case .keyboardEdit(let edits):
            fields["type"] = .string("keyboard.edit")
            fields["edits"] = .array(
                edits.map { edit in
                    func json(_ action: KeyAction) -> JSON {
                        switch action {
                        case .action(let action): .string(action.rawValue)
                        case .off: .bool(false)
                        }
                    }
                    var object: [String: JSON] = [
                        "context": .array(edit.context.map { .string($0.rawValue) }),
                        "block": {
                            switch edit.target {
                            case .last: .string("last")
                            case .at(let index): .object(["at": .integer(Int64(index))])
                            }
                        }(),
                        "changes": .array(
                            edit.changes.map { change in
                                let binding: JSON =
                                    switch change.value {
                                    case .some(.every(let action)): json(action)
                                    case .some(.perKind(let kinds)):
                                        .object(
                                            Dictionary(
                                                uniqueKeysWithValues: kinds.map { ($0.key.rawValue, json($0.value)) }))
                                    case nil: .null
                                    }
                                return .object(["sequence": .string(change.sequence.description), "binding": binding])
                            }),
                    ]
                    if let device = edit.device { object["device"] = .string(device.rawValue) }
                    return .object(object)
                })
        case .daemonLogging(let policy):
            fields["type"] = .string("daemon.logging")
            // Encoding a plain Codable enum can't fail.
            fields["policy"] = try! JSONDecoder().decode(JSON.self, from: JSONEncoder().encode(policy))
        case .sessionsSubscribe:
            fields["type"] = .string("sessions.subscribe")
        case .workspacesTree:
            fields["type"] = .string("workspaces.tree")
        case .trackerIssues(let project, let list):
            fields["type"] = .string("tracker.issues")
            fields["project"] = .integer(Int64(project))
            fields["list"] = .string(list.rawValue)
        case .trackerSearch(let project, let query):
            fields["type"] = .string("tracker.search")
            fields["project"] = .integer(Int64(project))
            fields["query"] = .string(query)
        case .projectsList:
            fields["type"] = .string("projects.list")
        case .projectFavorite(let project, let favorite):
            fields["type"] = .string("project.favorite")
            fields["project"] = .string(project)
            fields["favorite"] = .bool(favorite)
        case .projectWorkers(let project):
            fields["type"] = .string("project.workers")
            fields["project"] = .integer(Int64(project))
        case .projectSessions(let project, let before, let limit):
            fields["type"] = .string("project.sessions")
            fields["project"] = .integer(Int64(project))
            if let before { fields["before"] = .integer(Int64(before)) }
            if let limit { fields["limit"] = .integer(Int64(limit)) }
        case .projectOpen(let project):
            fields["type"] = .string("project.open")
            fields["project"] = .string(project)
        case .chatOpen(let subject):
            fields["type"] = .string("chat.open")
            fields["subject"] = subject.json
        case .chatSend(let chat, let messageID, let text, let mode, let draft):
            fields["type"] = .string("chat.send")
            fields["chat"] = .integer(Int64(chat))
            fields["message_id"] = .string(messageID)
            fields["text"] = text.json
            fields["mode"] = .string(mode.rawValue)
            if let draft { fields["draft"] = .string(draft) }
        case .draftSave(let key, let target, let text, let at):
            fields["type"] = .string("draft.save")
            fields["draft"] = .string(key)
            fields["target"] = target.json
            fields["text"] = text.json
            fields["at"] = .integer(Int64(at))
        case .draftAttach(let key, let image, let target, let mimeType, let data, let at):
            fields["type"] = .string("draft.attach")
            fields["draft"] = .string(key)
            fields["image"] = .string(image)
            fields["target"] = target.json
            fields["mime_type"] = .string(mimeType)
            fields["data"] = .string(data.base64EncodedString())
            fields["at"] = .integer(Int64(at))
        case .draftDetach(let key, let image):
            fields["type"] = .string("draft.detach")
            fields["draft"] = .string(key)
            fields["image"] = .string(image)
        case .draftImage(let key, let image):
            fields["type"] = .string("draft.image")
            fields["draft"] = .string(key)
            fields["image"] = .string(image)
        case .draftRetarget(let key, let target):
            fields["type"] = .string("draft.retarget")
            fields["draft"] = .string(key)
            fields["target"] = target.json
        case .sessionCreate(let draft, let expected):
            fields["type"] = .string("session.create")
            fields["expected"] = expected.json
            fields["draft"] = .string(draft)
        case .sessionRetry(let key, let approve):
            fields["type"] = .string("session.retry")
            session(key)
            if let approve { fields["approve"] = .string(approve) }
        case .sessionResume(let key):
            fields["type"] = .string("session.resume")
            session(key)
        case .sessionResumeFile(let project, let file):
            fields["type"] = .string("session.resume")
            fields["project"] = .integer(Int64(project))
            fields["file"] = .string(file)
        case .sessionDiscard(let key):
            fields["type"] = .string("session.discard")
            session(key)
        case .sessionRename(let key, let title):
            fields["type"] = .string("session.rename")
            session(key)
            fields["title"] = .string(title)
        case .sessionMarkUnread(let key):
            fields["type"] = .string("session.mark_unread")
            session(key)
        case .sessionFlag(let key, let kind, let note):
            fields["type"] = .string("session.flag")
            session(key)
            fields["kind"] = .string(kind)
            fields["note"] = .string(note)
        case .sessionClearFlag(let key):
            fields["type"] = .string("session.clear_flag")
            session(key)
        case .sessionReplaceFlag(let kind, let with):
            fields["type"] = .string("session.replace_flag")
            fields["kind"] = .string(kind)
            fields["with"] = with.map(JSON.string)
        case .modelsList(let target):
            fields["type"] = .string("models.list")
            switch target {
            case .prompt(let place): fields[place.field.name] = place.field.value
            case .settings: fields["settings"] = .string("models")
            }
        case .commandsList(let place):
            fields["type"] = .string("commands.list")
            fields[place.field.name] = place.field.value
        case .sessionChoose(let key, let choice):
            fields["type"] = .string("session.choose")
            session(key)
            if case .object(let chosen) = choice.json {
                for (name, value) in chosen { fields[name] = value }
            }
        case .sessionSetGates(let key, let gates):
            fields["type"] = .string("session.set_gates")
            session(key)
            fields["gates"] = gates.json
        case .sessionMcpServer(let key, let server, let action):
            fields["type"] = .string("session.mcp_server")
            session(key)
            fields["server"] = .string(server)
            fields["action"] = .string(action.rawValue)
        case .sessionProjectApp(let key, let name, let action):
            fields["type"] = .string("session.project_app")
            session(key)
            fields["name"] = .string(name)
            fields["action"] = .string(action.rawValue)
        case .sessionDelete(let key):
            fields["type"] = .string("session.delete")
            session(key)
        case .sessionDeleteFile(let project, let file):
            fields["type"] = .string("session.delete")
            fields["project"] = .integer(Int64(project))
            fields["file"] = .string(file)
        case .workerDeleteCheck(let path):
            fields["type"] = .string("worker.delete_check")
            fields["path"] = .string(path)
        case .workerDelete(let path, let seen, let deleteSessions):
            fields["type"] = .string("worker.delete")
            fields["path"] = .string(path)
            fields["seen"] = seen
            fields["delete_sessions"] = .bool(deleteSessions)
        case .workerKeep(let path):
            fields["type"] = .string("worker.keep")
            fields["path"] = .string(path)
        case .workerClear(let path):
            fields["type"] = .string("worker.clear")
            fields["path"] = .string(path)
        case .trustDecide(let workspace, let needed, let decision):
            fields["type"] = .string("trust.decide")
            fields["workspace"] = .string(workspace)
            fields["about"] = .string(needed.about.rawValue)
            fields["source"] = .string(needed.source)
            fields["decision"] = .string(decision.rawValue)
            fields["repository"] = .integer(Int64(needed.repository))
            fields["grants"] = .array(needed.grants.map { .string($0) })
        case .sessionStop(let key):
            fields["type"] = .string("session.stop")
            session(key)
        case .sessionRestart(let key, let interrupt):
            fields["type"] = .string("session.restart")
            session(key)
            fields["interrupt"] = .bool(interrupt)
        case .sessionCompact(let key):
            fields["type"] = .string("session.compact")
            session(key)
        case .sessionWatch(let key, let from, let limit):
            fields["type"] = .string("session.watch")
            session(key)
            if let from {
                fields["from"] = .object(["view": .integer(Int64(from.view)), "seq": .integer(Int64(from.seq))])
            }
            if let limit { fields["limit"] = .integer(Int64(limit)) }
        case .sessionUnwatch(let key):
            fields["type"] = .string("session.unwatch")
            session(key)
        case .conversationHistory(let key, let before, let limit):
            fields["type"] = .string("conversation.history")
            session(key)
            fields["before"] = .integer(Int64(before))
            if let limit { fields["limit"] = .integer(Int64(limit)) }
        case .workWatch(.board(let project)):
            fields["type"] = .string("board.watch")
            fields["project"] = .integer(Int64(project))
        case .workWatch(.page(let item)):
            fields["type"] = .string("item.watch")
            fields["item"] = .integer(Int64(item))
        case .workUnwatch(.board(let project)):
            fields["type"] = .string("board.unwatch")
            fields["project"] = .integer(Int64(project))
        case .workUnwatch(.page(let item)):
            fields["type"] = .string("item.unwatch")
            fields["item"] = .integer(Int64(item))
        case .itemsSearch(let query, let project):
            fields["type"] = .string("items.search")
            fields["query"] = .string(query)
            if let project { fields["project"] = .integer(Int64(project)) }
        case .workChange(let key, let change):
            fields["type"] = .string("work.change")
            fields["key"] = .string(key)
            fields["change"] = change.json
        case .documentRevisions(let document):
            fields["type"] = .string("document.revisions")
            fields["document"] = .integer(Int64(document))
        case .documentText(let document, let revision, let from):
            fields["type"] = .string("document.text")
            fields["document"] = .integer(Int64(document))
            fields["revision"] = .integer(Int64(revision))
            fields["from"] = .integer(Int64(from))
        case .itemFile(let content, let from):
            fields["type"] = .string("item.file")
            fields["content"] = .string(content)
            fields["from"] = .integer(Int64(from))
        case .attemptScratch(let attempt):
            fields["type"] = .string("attempt.scratch")
            fields["attempt"] = .integer(Int64(attempt))
        case .attemptRemoveScratch(let attempt, let seen):
            fields["type"] = .string("attempt.remove_scratch")
            fields["attempt"] = .integer(Int64(attempt))
            fields["seen"] = .object([
                "folder": .string(seen.folder), "files": .integer(Int64(seen.files)), "bytes": .integer(seen.bytes),
            ])
        case .sessionsSearch(let query):
            fields["type"] = .string("sessions.search")
            fields["query"] = .string(query)
        case .conversationFind(let key, let sought):
            fields["type"] = .string("conversation.find")
            session(key)
            switch sought {
            case .phrase(let text): fields["text"] = .string(text)
            case .words(let words): fields["words"] = .array(words.map(JSON.string))
            }
        case .conversationLocate(let key, let message):
            fields["type"] = .string("conversation.locate")
            session(key)
            fields["role"] = .string(message.role.rawValue)
            fields["at"] = .integer(message.at)
        case .sessionToolOutput(let key, let callID):
            fields["type"] = .string("session.tool_output")
            session(key)
            fields["call_id"] = .string(callID)
        case .sessionImage(let key, let image):
            fields["type"] = .string("session.image")
            session(key)
            fields["image"] = .integer(Int64(image))
        case .previewsList(let key):
            fields["type"] = .string("previews.list")
            session(key)
        case .previewPage(let page):
            fields["type"] = .string("preview.page")
            fields["preview"] = .integer(Int64(page.revision.preview))
            fields["revision"] = .integer(Int64(page.revision.revision))
            fields["variant"] = .integer(Int64(page.variant))
        case .commentAdd(let comment):
            fields["type"] = .string("comment.add")
            fields["preview"] = .integer(Int64(comment.on.revision.preview))
            fields["revision"] = .integer(Int64(comment.on.revision.revision))
            fields["variant"] = .integer(Int64(comment.on.variant))
            fields["key"] = .string(comment.key)
            fields["size"] = comment.size.json
            fields["target"] = comment.target.json
            fields["text"] = .string(comment.text)
            fields["picture"] = .string(comment.picture.base64EncodedString())
        case .commentEdit(let of, let text):
            fields["type"] = .string("comment.edit")
            comment(of)
            fields["text"] = .string(text)
        case .commentDelete(let of):
            fields["type"] = .string("comment.delete")
            comment(of)
        case .commentsSend(let preview):
            fields["type"] = .string("comments.send")
            fields["preview"] = .integer(Int64(preview))
        case .sessionFileReview(let key, let question):
            fields["type"] = .string("session.file_review")
            session(key)
            fields["question"] = .string(question)
        case .sessionToolDiff(let key, let callID):
            fields["type"] = .string("session.tool_diff")
            session(key)
            fields["call_id"] = .string(callID)
        case .filesList(let place):
            fields["type"] = .string("files.list")
            fields[place.field.name] = place.field.value
        case .agentsList(let place):
            fields["type"] = .string("agents.list")
            fields[place.field.name] = place.field.value
        case .agentFind(let agent):
            fields["type"] = .string("agent.find")
            fields["agent"] = agent.json
        case .sessionFile(let key, let path, let preview):
            fields["type"] = .string("session.file")
            session(key)
            fields["path"] = .string(path)
            fields["preview"] = .bool(preview)
        case .sessionChanges(let key):
            fields["type"] = .string("session.changes")
            session(key)
        case .sessionChangeDiff(let key, let path, let scope, let preview):
            fields["type"] = .string("session.change_diff")
            session(key)
            fields["path"] = .string(path)
            fields["scope"] = .string(scope.rawValue)
            fields["preview"] = .bool(preview)
        case .codeHighlight(let language, let code):
            fields["type"] = .string("code.highlight")
            if let language { fields["language"] = .string(language) }
            fields["code"] = .string(code)
        case .sessionSend(let key, let messageID, let text, let mode, let draft):
            fields["type"] = .string("session.send")
            session(key)
            fields["message_id"] = .string(messageID)
            fields["text"] = text.json
            fields["mode"] = .string(mode.rawValue)
            if let draft { fields["draft"] = .string(draft) }
        case .chatStop(let chat):
            fields["type"] = .string("chat.stop")
            fields["chat"] = .integer(Int64(chat))
        case .chatClear(let chat):
            fields["type"] = .string("chat.clear")
            fields["chat"] = .integer(Int64(chat))
        case .chatSetGates(let chat, let gates):
            fields["type"] = .string("chat.set_gates")
            fields["chat"] = .integer(Int64(chat))
            fields["gates"] = .object(Dictionary(uniqueKeysWithValues: gates.map { ($0.rawValue, .bool($1)) }))
        case .chatChoose(let chat, let models, let over):
            fields["type"] = .string("chat.choose")
            fields["chat"] = .integer(Int64(chat))
            fields["models"] = models.json
            if let over { fields["over"] = over.json }
        case .chatRestore(let chat):
            fields["type"] = .string("chat.restore")
            fields["chat"] = .integer(Int64(chat))
        case .chatDelete(let chat):
            fields["type"] = .string("chat.delete")
            fields["chat"] = .integer(Int64(chat))
        case .presence(let user):
            fields["type"] = .string("presence")
            fields["user"] = user.json
        case .devicesRegister(let device, let address):
            fields["type"] = .string("devices.register")
            fields["device"] = .string(device)
            fields["address"] = address.json
        case .devicesUnregister(let device):
            fields["type"] = .string("devices.unregister")
            fields["device"] = .string(device)
        case .chatMemory(let chat):
            fields["type"] = .string("chat.memory")
            fields["chat"] = .integer(Int64(chat))
        case .chatMemoryChange(let chat, let change):
            fields["type"] = .string("chat.memory_change")
            fields["chat"] = .integer(Int64(chat))
            fields["change"] = change.json
        case .chatMemorySource(let chat, let entry):
            fields["type"] = .string("chat.memory_source")
            fields["chat"] = .integer(Int64(chat))
            fields["entry"] = .integer(Int64(entry))
        case .sessionAbort(let key):
            fields["type"] = .string("session.abort")
            session(key)
        case .queue(let key, let change):
            session(key)
            switch change {
            case .remove(let message):
                fields["type"] = .string("queue.remove")
                fields["message"] = .integer(Int64(message))
            case .switchLane(let message):
                fields["type"] = .string("queue.switch")
                fields["message"] = .integer(Int64(message))
            case .sendNow(let message):
                fields["type"] = .string("queue.send")
                fields["message"] = .integer(Int64(message))
            case .edit(let message, let draft):
                fields["type"] = .string("queue.edit")
                fields["message"] = .integer(Int64(message))
                fields["draft"] = .string(draft)
            case .cancelEdit(let draft):
                fields["type"] = .string("queue.cancel_edit")
                fields["draft"] = .string(draft)
            }
        case .sessionAnswer(let key, let question, let answer):
            fields["type"] = .string("session.answer")
            session(key)
            fields["question"] = .string(question)
            fields["answer"] = answer.json
        case .sessionApprove(let key, let question):
            fields["type"] = .string("session.approve")
            session(key)
            fields["question"] = .string(question)
        case .credentialsList:
            fields["type"] = .string("credentials.list")
        case .credentialsRefresh(let secrets, let wait):
            fields["type"] = .string("credentials.refresh")
            fields["secrets"] = secrets.json
            fields["wait"] = .bool(wait)
        case .credentialsCancel:
            fields["type"] = .string("credentials.cancel")
        }
        return .object(fields)
    }
}

/// The hello that opens a `view` connection from a client on `device`.
public func viewHello(client: String, device: ClientDevice) -> JSON {
    .object([
        "protocol": .string("view"), "version": .integer(Int64(protocolVersion)), "client": .string(client),
        "device": .string(device.rawValue),
    ])
}
