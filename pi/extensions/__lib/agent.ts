/**
 * The channel to piton's daemon (`agent.sock`), the one way code in pi's process asks the daemon for anything. Every
 * extension and workflow tool uses this module; none opens the socket itself.
 *
 * Each request goes on its own connection as one line, `{"token", "request": {"type", ...}}`, and the daemon answers
 * with lines of that request's own kind, or one `refused` line that says why (an unknown token, a token from the wrong
 * process, a request this caller may not send). The token is this process's own (`PITON_AGENT_TOKEN`): pi's session
 * token, which the daemon accepts only from pi's process. Bash calls get tokens of their own; pi's never reaches them.
 *
 * Outside a session the daemon launched there's no channel ([`noSession`]): a caller does the work itself, so an
 * extension is written once.
 */

import * as net from "node:net"
import * as path from "node:path"

/** The variable this process's own token is in. */
export const TOKEN_ENV = "PITON_AGENT_TOKEN"
/** The variable the socket path is in. */
export const SOCKET_ENV = "PITON_AGENT_SOCKET"

/** Whether this pi runs under piton's daemon, with the socket and its own token. */
export type Channel = { kind: "session"; socket: string; token: string } | { kind: "noSession" }

/** The channel for this process. */
export function channel(env: NodeJS.ProcessEnv = process.env): Channel {
    const socket = env[SOCKET_ENV]
    const token = env[TOKEN_ENV]
    return socket && token ? { kind: "session", socket, token } : { kind: "noSession" }
}

/** A session's channel. */
export type SessionChannel = Extract<Channel, { kind: "session" }>

/** The refusal every request kind shares: the daemon didn't handle the request. */
export interface RefusedLine {
    type: "refused"
    why: "invalid" | "unidentified" | "token" | "not_allowed" | "ended"
    message: string
}

/** The daemon refused a request before handling it. */
export class Refused extends Error {
    constructor(
        readonly why: RefusedLine["why"],
        message: string,
    ) {
        super(`piton's daemon refused: ${message}`)
    }
}

/**
 * Sends `request` and hands each answer line to `onLine` until it returns a result (`{ done }`). Rejects on a refusal,
 * an unreadable line, a closed connection, or when `signal` aborts (the connection closes, which tells the daemon the
 * caller stopped waiting).
 */
export function send<Line extends { type: string }, T>(
    session: SessionChannel,
    request: { type: string } & Record<string, unknown>,
    onLine: (line: Line) => { done: T } | undefined,
    signal?: AbortSignal,
): Promise<T> {
    return new Promise((resolve, reject) => {
        const sock = net.connect(session.socket)
        let buf = ""
        let finished = false
        const finish = (settle: () => void) => {
            if (finished) return
            finished = true
            signal?.removeEventListener("abort", abort)
            sock.destroy()
            settle()
        }
        const abort = () => finish(() => reject(signal?.reason ?? new Error("aborted")))
        if (signal?.aborted) return abort()
        signal?.addEventListener("abort", abort, { once: true })
        sock.setEncoding("utf-8")
        const handle = (text: string) => {
            let parsed: Line | RefusedLine
            try {
                parsed = JSON.parse(text) as Line | RefusedLine
            } catch {
                return finish(() => reject(new Error("piton's daemon sent an unreadable answer")))
            }
            if (parsed.type === "refused") {
                const refused = parsed as RefusedLine
                return finish(() => reject(new Refused(refused.why, refused.message)))
            }
            let result: { done: T } | undefined
            try {
                result = onLine(parsed as Line)
            } catch (error) {
                return finish(() => reject(error))
            }
            if (result) {
                const { done } = result
                finish(() => resolve(done))
            }
        }
        sock.on("data", (chunk: string) => {
            buf += chunk
            let newline: number
            while (!finished && (newline = buf.indexOf("\n")) >= 0) {
                const text = buf.slice(0, newline)
                buf = buf.slice(newline + 1)
                if (text) handle(text)
            }
        })
        sock.on("error", (error) =>
            finish(() => reject(new Error(`can't reach piton's daemon at ${session.socket}: ${error.message}`))),
        )
        sock.on("end", () => finish(() => reject(new Error("piton's daemon closed the connection without an answer"))))
        sock.write(`${JSON.stringify({ token: session.token, request })}\n`)
    })
}

/** Where a session's pi runs. */
export type SessionRuntime = "host" | "sandbox"

/** A checkout's relation: a source checkout, or a worker cloned from one. */
export type FactRelation = { kind: "source" } | { kind: "worker"; source: string; name: string }

/**
 * The session's view, as the daemon decided it at launch: its runtime, the grants it keeps (never more than the
 * launch's), its protected files, the global configuration folder, and its workspace.
 */
export type Reviewer =
    | { kind: "follow"; thinking?: string }
    | { kind: "fixed"; model: string | { provider: string; id: string }; thinking?: string }

/** Which workflow gates wait for the user (`session::gates::Gates` in the CLI): `true` waits, `false` goes on. */
export interface Gates {
    plan: boolean
    submit: boolean
    ship: boolean
}

/** Today's behavior, where no daemon says otherwise: a plan waits only for its label; submitting and shipping wait. */
export const DEFAULT_GATES: Gates = { plan: false, submit: true, ship: true }

export interface Facts {
    /** The reviewers a review uses, in order: one so far (`pi::models::Reviewers` in the CLI, which refuses another length). */
    reviewers: [Reviewer]
    /** The session's gates (its chat's, for a chat's session), read live: the user may change them at any time. */
    gates: Gates
    runtime: SessionRuntime
    /** Which grants of the settings files it keeps (`KeptGrants` in the CLI): only `piton` reads it. */
    grants: unknown
    protected: unknown
    global: string
    workspace: { path: string; checkout: string; relation: FactRelation }
    /** Whose session it is: the user's session, a thread, or a chat's internal one (`extensions/chat` runs in a chat's and a thread's). */
    owner: FactOwner
}

/** What a chat is for (`ChatSubject` in `cli/src/chat/mod.rs`), its project by its source checkout. */
export type ChatSubject =
    | { kind: "app" }
    | { kind: "project"; project: string }
    | { kind: "parent"; project: string; item: TrackerItem }

/** An Epic or a parent Task (`relations::ParentKind`). */
export type ParentKind = "epic" | "task"

/** A chat's subject as the facts name it: a parent's with its kind, absent when nothing has said it. */
export type FactSubject =
    | { kind: "app" }
    | { kind: "project"; source: string }
    | { kind: "parent"; source: string; item: TrackerItem; parent?: ParentKind }

/**
 * Whose session it is: the user's session in a worker, a thread (the user's session at the project's source, sharing
 * its project chat's memory), or a chat's.
 */
export type FactOwner =
    | { kind: "standalone" }
    | { kind: "thread"; chat: number; source: string }
    | { kind: "chat"; chat: number; subject: FactSubject }

/** What the chat extension runs in: a chat, by its subject, or a thread of a project. */
export type ChatAgent = FactSubject | { kind: "thread"; source: string }

/** The chat agent a session's owner is; none for the user's session in a worker. */
export function chatAgentOf(owner: FactOwner): ChatAgent | undefined {
    switch (owner.kind) {
        case "standalone":
            return undefined
        case "thread":
            return { kind: "thread", source: owner.source }
        case "chat":
            return owner.subject
    }
}

type FactsLine = ({ type: "facts" } & Facts) | { type: "ended" }

/** Asks the daemon for the session's facts. */
export function facts(session: SessionChannel, signal?: AbortSignal): Promise<Facts> {
    return send<FactsLine, Facts>(
        session,
        { type: "facts" },
        (line) => {
            switch (line.type) {
                case "facts": {
                    const { type: _, ...facts } = line
                    return { done: facts }
                }
                case "ended":
                    throw new Error("the session ended")
            }
        },
        signal,
    )
}

let cached: Promise<Facts> | undefined

/** Launch facts only. Read facts() directly for the editable reviewers and gates. */
export function sessionFacts(session: SessionChannel): Promise<Omit<Facts, "reviewers" | "gates">> {
    cached ??= facts(session).catch((error: unknown) => {
        cached = undefined
        throw error
    })
    return cached
}

/** What the session's sandbox closes (`launch::sandbox::Limits` in the CLI), as the policy it started with says. */
export interface SandboxLimits {
    /** Open only when the session may connect anywhere: one closed port or host closes the whole. */
    network: "open" | "closed"
    /** Listening on TCP. */
    listening: "open" | "closed"
    closed_to_reading: ({ kind: "subpath" | "literal" | "prefix"; path: string } | { kind: "regex"; pattern: string })[]
}

type SandboxLimitsLine = ({ type: "sandboxed" } & SandboxLimits) | { type: "not_sandboxed" } | { type: "ended" }

/** Asks the daemon what the session's sandbox closes; undefined for a host session, which has none. */
export function sandboxLimits(session: SessionChannel, signal?: AbortSignal): Promise<SandboxLimits | undefined> {
    return send<SandboxLimitsLine, SandboxLimits | undefined>(
        session,
        { type: "sandbox_limits" },
        (line) => {
            switch (line.type) {
                case "sandboxed": {
                    const { type: _, ...limits } = line
                    return { done: limits }
                }
                case "not_sandboxed":
                    return { done: undefined }
                case "ended":
                    throw new Error("the session ended")
            }
        },
        signal,
    )
}

/** How far getting the browser is (`agent/browser.rs` in the CLI). */
export type BrowserProgress =
    | { kind: "looking" }
    | { kind: "downloading"; received: number; total: number }
    | { kind: "unpacking" }

/** The session's running browser: DevTools' messages, as text. It ends with the connection. */
export interface BrowserConnection {
    version: string
    /** The proxy its pages go through, when the session's network is filtered. */
    proxy?: { server: string; username: string; password: string }
    send(message: string): void
    /** Takes each message from now on; those that came before are handed over first. */
    listen(onMessage: (message: string) => void): void
    close(): void
    /** Why it ended, once it has; undefined after `close`. */
    ended: Promise<string | undefined>
}

type BrowserLine =
    | { type: "browser_looking" }
    | { type: "browser_downloading"; received: number; total: number }
    | { type: "browser_unpacking" }
    | { type: "browser_ready"; version: string; proxy?: BrowserConnection["proxy"] }
    | { type: "browser_failed"; message: string }
    | { type: "browser_ended"; message: string }
    | RefusedLine

/**
 * Has the daemon start the session's browser, downloading it first when it isn't there, and stays connected to it. Aborting
 * `signal` before it runs stops waiting; a download goes on without this.
 */
export function openBrowser(
    session: SessionChannel,
    onProgress: (progress: BrowserProgress) => void,
    signal?: AbortSignal,
): Promise<BrowserConnection> {
    return new Promise((resolve, reject) => {
        const sock = net.connect(session.socket)
        let ready = false
        let end!: (why: string | undefined) => void
        const ended = new Promise<string | undefined>((resolve) => (end = resolve))
        const waiting: string[] = []
        let onMessage: (message: string) => void = (message) => void waiting.push(message)
        const over = (why: string | undefined) => {
            signal?.removeEventListener("abort", abort)
            sock.destroy()
            end(why)
            // Nothing once it was ready.
            reject(new Error(why ?? "the browser was closed"))
        }
        const abort = () => {
            reject(signal?.reason ?? new Error("aborted"))
            over(undefined)
        }
        if (signal?.aborted) return abort()
        signal?.addEventListener("abort", abort, { once: true })
        const start = ({ version, proxy }: Extract<BrowserLine, { type: "browser_ready" }>) => {
            ready = true
            // From here on it's closed, not aborted: one call's end isn't the browser's.
            signal?.removeEventListener("abort", abort)
            resolve({
                version,
                ...(proxy ? { proxy } : {}),
                send: (message) => void sock.write(`${message}\n`),
                listen(listener) {
                    onMessage = listener
                    for (const message of waiting.splice(0)) listener(message)
                },
                close: () => over(undefined),
                ended,
            })
        }
        const handle = (text: string) => {
            // DevTools' own messages start with an id or a method, never with a type.
            if (ready && !text.startsWith('{"type":"browser_ended"')) return onMessage(text)
            let line: BrowserLine
            try {
                line = JSON.parse(text) as BrowserLine
            } catch {
                return over("piton's daemon sent an unreadable answer")
            }
            switch (line.type) {
                case "browser_looking":
                    return onProgress({ kind: "looking" })
                case "browser_downloading":
                    return onProgress({ kind: "downloading", received: line.received, total: line.total })
                case "browser_unpacking":
                    return onProgress({ kind: "unpacking" })
                case "browser_ready":
                    return start(line)
                case "browser_failed":
                case "browser_ended":
                    return over(line.message)
                case "refused":
                    reject(new Refused(line.why, line.message))
                    return over(line.message)
            }
        }
        // A message can be megabytes (a picture): its pieces are joined once, when it's whole.
        let pieces: string[] = []
        sock.setEncoding("utf-8")
        sock.on("data", (chunk: string) => {
            const lines = chunk.split("\n")
            pieces.push(lines[0]!)
            for (const next of lines.slice(1)) {
                const text = pieces.join("")
                pieces = [next]
                if (text) handle(text)
            }
        })
        sock.on("error", (error) => over(`can't reach piton's daemon at ${session.socket}: ${error.message}`))
        sock.on("close", () => over("piton's daemon closed the connection"))
        sock.write(`${JSON.stringify({ token: session.token, request: { type: "browser_open" } })}\n`)
    })
}

/** The gates a session's workflow follows, and whose they are. */
export interface GateFacts {
    gates: Gates
    /** The Epic or parent Task whose chat the session is: the gates are that parent's own. Absent in any other session. */
    parent?: TrackerItemId
}

let gatesOverride: GateFacts | undefined

/** Replaces the session's gates (in `parent`'s chat, when given) with a test's; `undefined` restores the session's own. */
export function setSessionGates(gates: Gates | undefined, parent?: TrackerItemId): void {
    gatesOverride = gates && { gates, ...(parent === undefined ? {} : { parent }) }
}

/** The gates in a session's facts, with the parent whose chat it is, when it's one. */
export function gateFactsOf({ gates, owner }: Pick<Facts, "gates" | "owner">): GateFacts {
    const agent = chatAgentOf(owner)
    if (agent === undefined) return { gates }
    switch (agent.kind) {
        case "parent":
            return { gates, parent: agent.item.id }
        case "app":
        case "project":
        case "thread":
            return { gates }
    }
}

/**
 * The gates the session's workflow follows, asked fresh (the user may change them during the session): the daemon's
 * answer in a session, today's behavior outside one. Rejects when the daemon can't be asked.
 */
export async function sessionGates(env: NodeJS.ProcessEnv = process.env): Promise<Gates> {
    return (await gateFacts(env)).gates
}

/** The session's gates as `sessionGates` reads them, with the parent they belong to. */
export async function gateFacts(env: NodeJS.ProcessEnv = process.env): Promise<GateFacts> {
    if (gatesOverride) return gatesOverride
    const current = channel(env)
    switch (current.kind) {
        case "noSession":
            return { gates: DEFAULT_GATES }
        case "session":
            return gateFactsOf(await facts(current))
    }
}

/** Forgets the cached facts, for tests. */
export function clearFactsCache(): void {
    cached = undefined
}

/**
 * Tells the daemon that a call through MCP server `server` that may have changed something succeeded. When it's the
 * project's tracker or forge server, the session's widgets read their facts again. The daemon answers `ok`
 * whether or not it reads anything.
 */
export function reportChanged(session: SessionChannel, server: string, signal?: AbortSignal): Promise<void> {
    return send<{ type: "ok" }, void>(session, { type: "changed", server }, () => ({ done: undefined }), signal)
}

/** What the user is needed for (`cli/src/session/user_request.rs`). */
export const USER_REQUEST_REASONS = ["decision", "approval", "blocked", "review"] as const

/** Why the run ends needing the user. */
export interface UserRequest {
    reason: (typeof USER_REQUEST_REASONS)[number]
    headline: string
    context?: string
}

/** The daemon's answer to what the user hears when the run ends. */
type NotedLine = { type: "noted" } | { type: "ended" }

function noted(line: NotedLine): { done: undefined } {
    switch (line.type) {
        case "noted":
            return { done: undefined }
        case "ended":
            throw new Error("the session ended")
    }
}

function userRequest(session: SessionChannel, op: { kind: string }, signal?: AbortSignal): Promise<void> {
    return send<NotedLine, void>(session, { type: "user_request", op }, noted, signal)
}

/** The user hears `request` when the run ends; it replaces an earlier one. Nothing is asked and nothing waits. */
export function openUserRequest(session: SessionChannel, request: UserRequest, signal?: AbortSignal): Promise<void> {
    return userRequest(session, { kind: "open", request } as { kind: string }, signal)
}

/** The run goes on: it no longer needs the user. */
export function withdrawUserRequest(session: SessionChannel, signal?: AbortSignal): Promise<void> {
    return userRequest(session, { kind: "withdraw" }, signal)
}

/** Something the user should hear when the run ends, that needs nothing from them (`cli/src/session/user_news.rs`). */
export interface UserNews {
    headline: string
    context?: string
}

/** The user hears `news` when the run ends; it replaces earlier news. */
export function tellUser(session: SessionChannel, news: UserNews, signal?: AbortSignal): Promise<void> {
    return send<NotedLine, void>(session, { type: "user_news", news }, noted, signal)
}

// An agent that code in this process runs for the session, such as a reviewer (`cli/src/agent/subagents.rs`).

/** What the daemon is told of a subagent as it starts. */
export interface StartingSubagent {
    works_as: "review"
    model: { provider: string; id: string }
    /** Absent: the model's own default. */
    thinking?: string
}

type SubagentLine =
    | { type: "subagent_started"; subagent: number }
    | { type: "subagent_noted" }
    | { type: "subagent_refused"; message: string }

function subagentRequest(
    session: SessionChannel,
    op: { kind: string } & Record<string, unknown>,
    signal?: AbortSignal,
): Promise<number | undefined> {
    return send<SubagentLine, number | undefined>(
        session,
        { type: "subagent", op },
        (line) => {
            switch (line.type) {
                case "subagent_started":
                    return { done: line.subagent }
                case "subagent_noted":
                    return { done: undefined }
                case "subagent_refused":
                    throw new Error(line.message)
            }
        },
        signal,
    )
}

/** A subagent starts: its number. */
export async function subagentStarted(
    session: SessionChannel,
    subagent: StartingSubagent,
    signal?: AbortSignal,
): Promise<number> {
    const number = await subagentRequest(session, { kind: "started", ...subagent }, signal)
    if (number === undefined) throw new Error("piton's daemon named no subagent")
    return number
}

/** Its pi's `record` has usage, in the run that started at `runStarted` (Unix ms). Never pass a record's content. */
export async function subagentReported(
    session: SessionChannel,
    subagent: number,
    runStarted: number,
    record: object,
    signal?: AbortSignal,
): Promise<void> {
    await subagentRequest(session, { kind: "reported", subagent, run_started: runStarted, record }, signal)
}

/** It ended: whether with an answer the session can use. */
export async function subagentEnded(
    session: SessionChannel,
    subagent: number,
    answered: boolean,
    signal?: AbortSignal,
): Promise<void> {
    await subagentRequest(session, { kind: "ended", subagent, answered }, signal)
}

/** What became of a request to stop a process. */
export type ProcessStopOutcome =
    /** `stopped` names what ran. */
    { kind: "stopped"; stopped: string } | { kind: "refused"; message: string }

/** Stops the command of this session that started process `pid`, with everything it started. */
export function stopProcess(session: SessionChannel, pid: number, signal?: AbortSignal): Promise<ProcessStopOutcome> {
    return send<
        { type: "process_stopped"; stopped: string } | { type: "process_stop_refused"; message: string },
        ProcessStopOutcome
    >(
        session,
        { type: "process_stop", pid },
        (line) => {
            switch (line.type) {
                case "process_stopped":
                    return { done: { kind: "stopped", stopped: line.stopped } }
                case "process_stop_refused":
                    return { done: { kind: "refused", message: line.message } }
            }
        },
        signal,
    )
}

/** A step of a project app (`cli/src/project_apps/state.rs`). */
export type ProjectAppStep = "prepare" | "seed" | "start" | "reload" | "reset"

/** Where a project app is. */
export type ProjectAppState =
    | { kind: "preparing" | "seeding" | "starting" | "ready" | "reloading" | "resetting" | "stopping" | "stopped" }
    | { kind: "failed"; step: ProjectAppStep; reason: string }

/** One of the session's project apps. */
export interface ProjectApp {
    name: string
    state: ProjectAppState
    host: boolean
    address?: string
    /** What last became of changed code, for an app Piton keeps up to date. */
    update?: AppUpdate
}

/** What became of an app's changed code (`cli/src/xcode_app/`). */
export type AppUpdate =
    /** Hot reloaded: these views show it. */
    | { kind: "reloaded"; views: string[] }
    /** Built and opened again. */
    | { kind: "relaunched"; because: string }
    | { kind: "unchanged" }
    /** It couldn't be built: the app runs on as it was. */
    | { kind: "kept"; because: string }

/** What starts an app and brings changed code into it. */
export type AppLaunch =
    | { kind: "command"; start: string; reload: string | null }
    /** A Mac app Piton builds and keeps up to date. */
    | { kind: "xcode"; project: string; scheme: string; configuration: string }

/** A run the project describes in `[apps.<name>]`. */
export interface ProjectAppDescription {
    name: string
    prepare: string | null
    seed: string | null
    launch: AppLaunch
    reset: string | null
    stop: string | null
    needs_host: boolean
    once_per: "checkout" | "mac"
}

/** What the agent asks of its session's project apps (`cli/src/agent/project_apps.rs`). */
export type ProjectAppOp =
    | { kind: "list" }
    | { kind: "start"; name: string; seed?: string; on_host?: boolean; replace?: boolean }
    | { kind: "logs"; name: string; lines?: number }
    | { kind: "reload" | "reset" | "stop"; name: string }

export type ProjectAppOutcome =
    | { kind: "list"; described: ProjectAppDescription[]; runs: ProjectApp[] }
    /**
     * The run after what was asked. `output`: the last lines of one that's over. `reloaded`: what became of the changed
     * code, when Piton reloaded it.
     */
    | { kind: "run"; run: ProjectApp; output?: string; reloaded?: AppUpdate }
    | { kind: "logs"; text: string }
    | { kind: "refused"; message: string }
    /** The user denied it, or nobody answered. */
    | { kind: "notDone"; reason: string }

/**
 * Asks the daemon something about this session's project apps. A start, a reset, and a reload answer once the app is ready or
 * the run ended; aborting stops the wait, never a run that began.
 */
export function projectApp(
    session: SessionChannel,
    op: ProjectAppOp,
    signal?: AbortSignal,
): Promise<ProjectAppOutcome> {
    return send<
        | { type: "project_apps"; described: ProjectAppDescription[]; runs: ProjectApp[] }
        | { type: "project_app"; run: ProjectApp; output?: string; reloaded?: AppUpdate }
        | { type: "project_app_logs"; text: string }
        | { type: "project_app_refused"; message: string }
        | { type: "not_done"; reason: string },
        ProjectAppOutcome
    >(
        session,
        { type: "project_app", op },
        (line) => {
            switch (line.type) {
                case "project_apps":
                    return { done: { kind: "list", described: line.described, runs: line.runs } }
                case "project_app":
                    return { done: { kind: "run", run: line.run, output: line.output, reloaded: line.reloaded } }
                case "project_app_logs":
                    return { done: { kind: "logs", text: line.text } }
                case "project_app_refused":
                    return { done: { kind: "refused", message: line.message } }
                case "not_done":
                    return { done: { kind: "notDone", reason: line.reason } }
            }
        },
        signal,
    )
}

/** One variant of what the agent shows the user (`cli/src/previews/mod.rs`): its name, and what it shows. */
export interface ShownVariant {
    name: string
    content: { kind: "page"; html: string }
}

/** What the agent did about one of the user's comments on a preview, by the comment's number. */
export interface AddressedComment {
    comment: number
    did: string
}

/** What became of showing a preview: its place, or why the daemon wouldn't keep it. */
export type ShowPreviewOutcome =
    | { kind: "shown"; preview: number; revision: number }
    | { kind: "refused"; message: string }

/** Gives the daemon a preview for the user to open: the next revision of this session's one of that title. */
export function showPreview(
    session: SessionChannel,
    shown: { title: string; variants: ShownVariant[]; addressed: AddressedComment[] },
    signal?: AbortSignal,
): Promise<ShowPreviewOutcome> {
    return send<
        { type: "preview_shown"; preview: number; revision: number } | { type: "preview_refused"; message: string },
        ShowPreviewOutcome
    >(
        session,
        { type: "preview_show", ...shown },
        (line) => {
            switch (line.type) {
                case "preview_shown":
                    return { done: { kind: "shown", preview: line.preview, revision: line.revision } }
                case "preview_refused":
                    return { done: { kind: "refused", message: line.message } }
            }
        },
        signal,
    )
}

/** What the user picked: a variant by its name, or what they want instead, in their words. */
export type PickedVariant = { variant: string } | { own: string }

/** The comments that came with a choice, and a picture of each one's part, in order. */
export interface PickComments {
    text: string
    images: { type: "image"; data: string; mimeType: string }[]
}

export type PickVariantOutcome =
    | { kind: "picked"; choice: PickedVariant; comments?: PickComments }
    /** The user chose not to say. */
    | { kind: "skipped" }
    /** It closed unanswered: its run was cancelled or ended, or the session did. */
    | { kind: "closed" }
    /** It wasn't asked, and why. */
    | { kind: "refused"; message: string }

type PickLine =
    | { type: "preview_picked"; choice: PickedVariant; comments?: PickComments }
    | { type: "preview_pick_skipped" }
    | { type: "preview_pick_closed" }
    | { type: "preview_pick_refused"; message: string }

/**
 * Asks the user to pick one of the variants of this session's preview of that title, and waits, however long they take.
 * `signal` withdraws it: it leaves every client, and this rejects.
 */
export function pickVariant(
    session: SessionChannel,
    pick: { title: string; question: string },
    signal?: AbortSignal,
): Promise<PickVariantOutcome> {
    return send<PickLine, PickVariantOutcome>(
        session,
        { type: "preview_pick", ...pick },
        (line) => {
            switch (line.type) {
                case "preview_picked":
                    return { done: { kind: "picked", choice: line.choice, comments: line.comments } }
                case "preview_pick_skipped":
                    return { done: { kind: "skipped" } }
                case "preview_pick_closed":
                    return { done: { kind: "closed" } }
                case "preview_pick_refused":
                    return { done: { kind: "refused", message: line.message } }
            }
        },
        signal,
    )
}

/** What tries a failed MCP server next: Piton on its own, the next prompt, or only the user's `/mcp reconnect`. */
export type McpServerRetry = "background" | "on_prompt" | "by_hand"

/** An MCP server's connection (`cli/src/session/mcp_servers.rs`). */
export type McpServerState =
    | { kind: "opening" }
    | { kind: "connected"; tools: number }
    /** It connected and then dropped: pi reconnects it on the next call. */
    | { kind: "dropped" }
    /** Turned off for this session. */
    | { kind: "disabled" }
    /** `provider`: the pi provider whose login the server uses, when it does. `error`: why the last sign-in failed. */
    | { kind: "needs_sign_in"; provider?: string; error?: string }
    | { kind: "failed"; error: string; retry: McpServerRetry }

export interface McpServerReport {
    name: string
    /** The `mcp.json` its entry came from; none for Piton's own server. */
    file?: string
    state: McpServerState
}

/** Tells the daemon the state of every MCP server this extension registered: it warns the user about broken ones. */
export function reportMcpServers(session: SessionChannel, servers: McpServerReport[]): Promise<void> {
    return send<{ type: "ok" }, void>(session, { type: "mcp_servers", servers }, () => ({ done: undefined }))
}

/** What the daemon did with a protected write. */
export type ProtectedOutcome =
    | { outcome: "approved"; modified: boolean; content: string; notes: unknown[] }
    /** With why, or the user's notes, when they gave some. Without either the daemon stops the run. */
    | { outcome: "rejected"; reason?: string; notes: unknown[] }
    | { outcome: "refused"; reason: string }

type WriteLine = ({ type: "write" } & ProtectedOutcome) | { type: "ended" }

/**
 * Asks the daemon to write `content` to `file` (absolute): it asks the user in every client and writes on approval.
 * Waits as long as the user takes; `signal` stops waiting (the dialog closes).
 */
export function requestWrite(
    session: SessionChannel,
    file: string,
    content: string,
    signal?: AbortSignal,
): Promise<ProtectedOutcome> {
    return send<WriteLine, ProtectedOutcome>(
        session,
        { type: "write", path: path.resolve(file), content },
        (line) => {
            switch (line.type) {
                case "write": {
                    const { type: _, ...outcome } = line
                    return { done: outcome as ProtectedOutcome }
                }
                case "ended":
                    throw new Error("the session ended before the user answered")
            }
        },
        signal,
    )
}

/** What the daemon did with a protected delete or rename. */
export type ChangeOutcome =
    | { outcome: "done" }
    /** With why when the user said; without it the daemon stops the run. */
    | { outcome: "denied"; reason?: string }
    | { outcome: "refused"; reason: string }

function change(
    session: SessionChannel,
    request: { type: "delete" | "rename" } & Record<string, unknown>,
    signal?: AbortSignal,
): Promise<ChangeOutcome> {
    type Line = ({ type: "delete" | "rename" } & ChangeOutcome) | { type: "ended" }
    return send<Line, ChangeOutcome>(
        session,
        request,
        (line) => {
            switch (line.type) {
                case "delete":
                case "rename": {
                    const { type: _, ...outcome } = line
                    return { done: outcome as ChangeOutcome }
                }
                case "ended":
                    throw new Error("the session ended before the user answered")
            }
        },
        signal,
    )
}

/**
 * Asks the daemon to delete the protected file or symlink `file` (the link itself): it asks the user in every client
 * and deletes on approval, with the folders the delete leaves empty.
 */
export function requestDelete(session: SessionChannel, file: string, signal?: AbortSignal): Promise<ChangeOutcome> {
    return change(session, { type: "delete", path: path.resolve(file) }, signal)
}

/**
 * Asks the daemon to rename the protected file or symlink `from` to `to`, also protected, which must not exist: it asks
 * the user in every client and renames on approval.
 */
export function requestRename(
    session: SessionChannel,
    from: string,
    to: string,
    signal?: AbortSignal,
): Promise<ChangeOutcome> {
    return change(session, { type: "rename", from: path.resolve(from), to: path.resolve(to) }, signal)
}

/**
 * What a lift opens in pi's running sandbox (#408): a file or folder to write (also a socket to connect to or create
 * there), a file to read, one Mach service, or TCP listening.
 */
export type LiftTarget =
    | { kind: "write"; path: string }
    | { kind: "read"; path: string }
    | { kind: "service"; name: string }
    | { kind: "listen" }

/** What the daemon answers a lift with. */
export type LiftLine =
    | { type: "granted"; tokens: string[] }
    | { type: "denied"; reason?: string }
    /** Not granted: a floor target, no answer in time, the run ended, a token not issued. (`refused` is the channel's own.) */
    | { type: "not_granted"; reason: string }
    | { type: "unsupported" }
    | { type: "ended" }

/** Asks the daemon to widen pi's sandbox for `targets` (the user answers); resolves with its answer. */
export function requestLift(
    session: SessionChannel,
    targets: LiftTarget[],
    reason: string,
    signal?: AbortSignal,
): Promise<Exclude<LiftLine, { type: "ended" }>> {
    const resolved = targets.map((target) => {
        switch (target.kind) {
            case "write":
            case "read":
                return { ...target, path: path.resolve(target.path) }
            case "service":
            case "listen":
                return target
        }
    })
    return send<LiftLine, Exclude<LiftLine, { type: "ended" }>>(
        session,
        { type: "lift", targets: resolved, reason },
        (line) => {
            switch (line.type) {
                case "ended":
                    throw new Error("the session ended before the user answered")
                case "granted":
                case "denied":
                case "not_granted":
                case "unsupported":
                    return { done: line }
            }
        },
        signal,
    )
}

/** One line of the `lifts` stream: consume a token, or release one. */
export type LiftsLine =
    /** `for_child`: a process pi started (an MCP server) was blocked; it inherits the grant only once started again. */
    | { type: "grant"; id: number; token: string; lift: LiftTarget; for_child: boolean }
    | { type: "revoke"; id: number }
    | { type: "ended" }

/** pi's reply about a grant. */
export type LiftsReply = { type: "consumed"; id: number } | { type: "failed"; id: number; message: string }

/** An open `lifts` stream. */
export interface LiftsStream {
    /** Tells the daemon what became of a grant. */
    reply(reply: LiftsReply): void
    /** Closes the stream: the daemon ends every grant. */
    close(): void
    /** Resolves when the stream closes, from either side. */
    closed: Promise<void>
}

/**
 * Opens pi's `lifts` stream: the daemon sends each grant (a token bound to this process) and each revocation as the
 * user answers block questions and runs settle. Every line goes to `onLine`; the caller replies with `reply`.
 */
export function openLifts(
    session: SessionChannel,
    onLine: (line: Exclude<LiftsLine, { type: "ended" }>) => void,
): LiftsStream {
    const sock = net.connect(session.socket)
    sock.setEncoding("utf-8")
    let buf = ""
    let done: () => void = () => {}
    const closed = new Promise<void>((resolve) => (done = resolve))
    sock.on("data", (chunk: string) => {
        buf += chunk
        let newline: number
        while ((newline = buf.indexOf("\n")) >= 0) {
            const text = buf.slice(0, newline)
            buf = buf.slice(newline + 1)
            if (!text) continue
            let line: LiftsLine | RefusedLine
            try {
                line = JSON.parse(text) as LiftsLine | RefusedLine
            } catch {
                sock.destroy()
                return
            }
            switch (line.type) {
                case "grant":
                case "revoke":
                    onLine(line)
                    break
                case "ended":
                case "refused":
                    sock.destroy()
                    return
            }
        }
    })
    sock.on("close", () => done())
    sock.on("error", () => sock.destroy())
    sock.write(`${JSON.stringify({ token: session.token, request: { type: "lifts" } })}\n`)
    return {
        reply: (reply) => {
            if (!sock.destroyed) sock.write(`${JSON.stringify(reply)}\n`)
        },
        close: () => sock.destroy(),
        closed,
    }
}

/** Where a widened or host run ran: a widened sandbox, or the host with no sandbox. */
export type RanRuntime = "sandbox" | "host"
/** What made it run there: a saved `[[sandbox.commands]]` entry, the user's answer, or their answer for this session. */
export type RanBy = "grant" | "approval" | "session"

/** What the daemon answers a run request with, line by line. */
export type RunLine =
    | { type: "ran"; runtime: RanRuntime; by: RanBy }
    | { type: "output"; data: string }
    | { type: "exit"; code: number }
    | { type: "timed_out" }
    /** Its processes used too much memory and were stopped: what the agent is told. */
    | { type: "over_memory"; message: string }
    /** What the agent is told about the run before how it ended: processes that still run, connections refused and why. */
    | { type: "note"; text: string }
    | { type: "not_run"; reason: string }
    | { type: "error"; message: string }
    /** The blocks the daemon recorded for a failed run (`operation target`, with why one isn't asked about). */
    | { type: "blocks"; blocks: string[]; note?: string }
    /** The run failed on a block and the user is asked to run it again: what follows is the rerun's, or `not_rerun`. */
    | { type: "blocked" }
    /** The user didn't approve running it again: the first run's exit follows. */
    | { type: "not_rerun"; reason: string }

/** The agent's rerun request: the side of the user's question it opens on. */
export interface Rerun {
    runtime: "sandbox" | "host"
}

/** What a run from pi's process runs: a shell command (pi's shell and prefix), or a program with no shell. */
export type Program = { kind: "shell"; command: string } | { kind: "exec"; argv: string[] }

/**
 * Where a run from pi's process asks to run: the session's own sandbox (never asked), the sandbox widened by
 * `[sandbox]` entries (as a narrowed `[[sandbox.commands]]` grant takes them), or the host. The daemon decides.
 */
export type RunWhere = { kind: "sandbox" } | { kind: "widened"; grants: Record<string, unknown> } | { kind: "host" }

/** Who a run is for. */
export type RunOrigin =
    /** The agent's bash tool call; `env` is pi's shell environment, used when it runs with the session's own rules. */
    | { kind: "bash_call"; call_id: string; command: string; env: Record<string, string>; rerun?: Rerun }
    /** A command the user typed (`!`): always the session's own rules. */
    | { kind: "typed"; command: string; env: Record<string, string> }
    /** Code in pi's process (an extension, a workflow tool). */
    | { kind: "pi"; program: Program; runtime: RunWhere }

export interface RunRequest {
    origin: RunOrigin
    cwd: string
    timeout?: number
    /** Why it should run outside the session's sandbox, shown to the user. */
    reason?: string
}

/** A worker, as the daemon reports it. */
export interface WorkerInfo {
    path: string
    source: string
    label: string
    /** The stable ID of the work item the worker is for. */
    item_id: string | null
    /** The branch piton reset the worker to, and why it chose it. */
    base: WorkerBase
}

/** A worker's base branch and why piton chose it (`Base` in `cli/src/project/worker.rs`). */
export type WorkerBase =
    | { kind: "work"; branch: string; from: "task" | "planned_task" | "parent" }
    | { kind: "default"; branch: string; why: "no_item" | "unknown" | "unrecorded" }
    | { kind: "recorded"; branch: string }

/** A worker and its live sessions. */
export interface WorkerEntry extends WorkerInfo {
    sessions: Array<{ key: number; workspace: string }>
}

/** Why the daemon refused a worker operation (`WorkerRefusal`): its `kind`, and what it carries. */
export type WorkerRefusal = { kind: string } & Record<string, unknown>

/** What the daemon answered a worker request with. */
export type WorkerOutcome<T> =
    | { kind: "done"; value: T }
    | { kind: "refused"; refusal: WorkerRefusal }
    /** Not done: the user denied it or didn't answer, or `[sessions.permissions]` turns it off. */
    | { kind: "notDone"; reason: string }

type WorkerLine =
    | { type: "workers"; workers: WorkerEntry[] }
    | { type: "worker_deleted"; stopped: number }
    | { type: "worker_refused"; refusal: WorkerRefusal }
    | { type: "not_done"; reason: string }
    | { type: "ended" }

function workerRequest<T>(
    session: SessionChannel,
    request: { type: string } & Record<string, unknown>,
    done: (line: WorkerLine) => T | undefined,
    signal?: AbortSignal,
): Promise<WorkerOutcome<T>> {
    return send<WorkerLine, WorkerOutcome<T>>(
        session,
        request,
        (line) => {
            switch (line.type) {
                case "worker_refused":
                    return { done: { kind: "refused", refusal: line.refusal } }
                case "not_done":
                    return { done: { kind: "notDone", reason: line.reason } }
                case "ended":
                    throw new Error("the session ended before the daemon answered")
                case "workers":
                case "worker_deleted": {
                    const value = done(line)
                    if (value === undefined)
                        throw new Error(`piton's daemon answered ${request.type} with ${line.type}`)
                    return { done: { kind: "done", value } }
                }
            }
        },
        signal,
    )
}

/** This session's source's workers, with their live sessions. Never asks. */
export function listWorkers(session: SessionChannel, signal?: AbortSignal): Promise<WorkerOutcome<WorkerEntry[]>> {
    return workerRequest(
        session,
        { type: "worker_list" },
        (line) => (line.type === "workers" ? line.workers : undefined),
        signal,
    )
}

/**
 * Asks the daemon to delete one of this session's source's workers, as `[sessions.permissions] delete_worker` says.
 * Its sessions stop; when this session runs in it, this session ends.
 */
export function deleteWorker(
    session: SessionChannel,
    worker: string,
    signal?: AbortSignal,
): Promise<WorkerOutcome<{ stopped: number }>> {
    return workerRequest(
        session,
        { type: "worker_delete", path: path.resolve(worker) },
        (line) => (line.type === "worker_deleted" ? { stopped: line.stopped } : undefined),
        signal,
    )
}

/** What bringing a branch in the session's source checkout up to date came to (`SourceUpdated` in the daemon). */
export type SourceUpdate =
    | { kind: "current" }
    | { kind: "updated"; target: string }
    /** The remote no longer has it. */
    | { kind: "gone" }
    /** Left as it is: the user's work or their answer keeps it there. */
    | { kind: "left"; reason: string }
    /** Neither the default branch nor a base the workflow records name. */
    | { kind: "not_tracked" }
    | { kind: "failed"; reason: string }

type SourceUpdateLine =
    | { type: "source_update"; outcome: Exclude<SourceUpdate, { kind: "failed" }> }
    | { type: "source_not_updated"; reason: string }
    | { type: "ended" }

/**
 * Asks the daemon to bring `branch` up to date in this session's source checkout, after a pull request into it
 * shipped. An update that changes protected files asks the user in this session.
 */
export function updateSource(session: SessionChannel, branch: string, signal?: AbortSignal): Promise<SourceUpdate> {
    return send<SourceUpdateLine, SourceUpdate>(
        session,
        { type: "source_update", branch },
        (line) => {
            switch (line.type) {
                case "source_update":
                    return { done: line.outcome }
                case "source_not_updated":
                    return { done: { kind: "failed", reason: line.reason } }
                case "ended":
                    return { done: { kind: "failed", reason: "the session ended before the daemon answered" } }
            }
        },
        signal,
    )
}

// The merge queue (`cli/src/agent/merge_queue.rs`): agents that ship into the same branch take turns.

/** The workflow tool that asks for the turn: the one the notice names once it's offered. */
export type MergeTurnAskedBy = "submit_task" | "ship_task" | "prepare_integration_merge" | "take_merge_turn"

export interface MergeTurnRequest {
    /** The workflow entity's directory, absolute. */
    directory: string
    /** `<owner>/<repo>` on the forge. */
    repository: string
    /** The branch it merges into. */
    target: string
    asked_by: MergeTurnAskedBy
}

/** The turn, or how many are ahead and the agent that has it. */
export type MergeTurn = { state: "yours" } | { state: "waiting"; ahead: number; first: string }

type MergeTurnLine =
    | { type: "merge_turn_yours" }
    | { type: "merge_turn_waiting"; ahead: number; first: string }
    | { type: "merge_queue_left"; was: boolean }
    | { type: "merge_turn_failed"; message: string }
    | { type: "ended" }

/** Asks for the turn to merge: joins the line for the target, or keeps the place it has. */
export function askMergeTurn(
    session: SessionChannel,
    request: MergeTurnRequest,
    signal?: AbortSignal,
): Promise<MergeTurn> {
    return send<MergeTurnLine, MergeTurn>(
        session,
        { type: "merge_turn", op: { kind: "ask", ...request } },
        (line) => {
            switch (line.type) {
                case "merge_turn_yours":
                    return { done: { state: "yours" } }
                case "merge_turn_waiting":
                    return { done: { state: "waiting", ahead: line.ahead, first: line.first } }
                case "merge_queue_left":
                    throw new Error("piton's daemon answered another request")
                case "merge_turn_failed":
                    throw new Error(`the merge queue: ${line.message}`)
                case "ended":
                    throw new Error("the session ended")
            }
        },
        signal,
    )
}

/** The entity at `directory` merged, or doesn't ship after all: it leaves the line. Whether it was in one. */
export function leaveMergeQueue(session: SessionChannel, directory: string, signal?: AbortSignal): Promise<boolean> {
    return send<MergeTurnLine, boolean>(
        session,
        { type: "merge_turn", op: { kind: "leave", directory } },
        (line) => {
            switch (line.type) {
                case "merge_queue_left":
                    return { done: line.was }
                case "merge_turn_yours":
                case "merge_turn_waiting":
                    throw new Error("piton's daemon answered another request")
                case "merge_turn_failed":
                    throw new Error(`the merge queue: ${line.message}`)
                case "ended":
                    throw new Error("the session ended")
            }
        },
        signal,
    )
}

// Sessions a chat's agent starts for the user (`cli/src/agent/session_starts.rs`): the daemon resolves the work and
// its settings, checks the chat's limit, and asks the user as `[sessions.permissions] start_session` says.

/** What a chat's agent starts: a tracker item by its reference or link, or a prompt for work with no item. */
export type StartWork = { kind: "item"; item: string } | { kind: "prompt"; text: string; title?: string }

/** The session's settings the user named; each one left out is the project's default. */
export interface StartSettings {
    profile?: string
    model?: string
    thinking?: string
    gates?: { plan?: boolean; submit?: boolean; ship?: boolean }
}

export interface StartRequest {
    work: StartWork
    instructions?: string
    settings?: StartSettings
}

/** What a start made: a session, the chat an Epic's item started, or nothing until the user decides trust. */
export type Started =
    | { kind: "session"; session: { key: number; title?: string; workspace?: string } & Record<string, unknown> }
    | { kind: "chat"; chat: number }
    | { kind: "trust_needed" }

/** Why the daemon didn't start it: its `kind`, and what it carries (`limit_reached` names the sessions working in the pool). */
export type StartRefusal = { kind: string } & Record<string, unknown>

export type StartOutcome<T> =
    | { kind: "done"; value: T }
    | { kind: "refused"; refusal: StartRefusal }
    /** Not done: the user denied it or didn't answer, or `[sessions.permissions]` turns it off. */
    | { kind: "notDone"; reason: string }

type StartLine =
    | { type: "session_started"; started: Started }
    | { type: "start_allowed" }
    | { type: "start_refused"; refusal: StartRefusal }
    | { type: "not_done"; reason: string }
    | { type: "ended" }

function startRequest<T>(
    session: SessionChannel,
    request: { type: string } & Record<string, unknown>,
    done: (line: StartLine) => T | undefined,
    signal?: AbortSignal,
): Promise<StartOutcome<T>> {
    return send<StartLine, StartOutcome<T>>(
        session,
        request,
        (line) => {
            switch (line.type) {
                case "start_refused":
                    return { done: { kind: "refused", refusal: line.refusal } }
                case "not_done":
                    return { done: { kind: "notDone", reason: line.reason } }
                case "ended":
                    throw new Error("the session ended before the daemon answered")
                case "session_started":
                case "start_allowed": {
                    const value = done(line)
                    if (value === undefined)
                        throw new Error(`piton's daemon answered ${request.type} with ${line.type}`)
                    return { done: { kind: "done", value } }
                }
            }
        },
        signal,
    )
}

/** Asks the daemon to start a session the user asked for; waits as long as the user takes to answer. */
export function startSession(
    session: SessionChannel,
    request: StartRequest,
    signal?: AbortSignal,
): Promise<StartOutcome<Started>> {
    return startRequest(
        session,
        { type: "session_start", ...request },
        (line) => (line.type === "session_started" ? line.started : undefined),
        signal,
    )
}

/** Asks the user now for this chat's permission to start sessions, so later starts don't ask. */
export function requestStartPermission(
    session: SessionChannel,
    reason: string,
    signal?: AbortSignal,
): Promise<StartOutcome<true>> {
    return startRequest(
        session,
        { type: "session_start_permission", reason },
        (line) => (line.type === "start_allowed" ? true : undefined),
        signal,
    )
}

// An agent retries the failed start of a session it started or manages (`cli/src/agent/failed_starts.rs`).

/** Why the daemon didn't retry it: its `kind`, and what it carries. */
export type RetryRefusal = { kind: string } & Record<string, unknown>

export type RetryOutcome = { kind: "retried" } | { kind: "refused"; refusal: RetryRefusal; message: string }

type RetryLine = { type: "session_retried" } | { type: "retry_refused"; refusal: RetryRefusal; message: string }

/** Retries the start of session `failed`, in place. */
export function retrySession(session: SessionChannel, failed: number, signal?: AbortSignal): Promise<RetryOutcome> {
    return send<RetryLine, RetryOutcome>(
        session,
        { type: "session_retry", session: failed },
        (line) => {
            switch (line.type) {
                case "session_retried":
                    return { done: { kind: "retried" } }
                case "retry_refused":
                    return { done: { kind: "refused", refusal: line.refusal, message: line.message } }
            }
        },
        signal,
    )
}

// Work relations (`cli/src/agent/relations.rs`): the workflow tools record what they make and the state they set, and
// read an entity back. Directories are absolute on the wire; the daemon answers with them relative to the source's
// `.piton/.local/`.

/** A tracker item's stable ID: `github:[<host>/]<owner>/<repo>#<n>` (lowercased names; a host only when it isn't github.com), `linear:issue:<uuid>`, `linear:project:<uuid>`. */
export type TrackerItemId = string

/** A tracker item's facts as last seen. */
export interface TrackerItem {
    id: TrackerItemId
    reference?: string
    title: string
    url?: string
}

/** A parent's branches. */
export interface ParentBranches {
    base: string
    umbrella?: string
    relation: "none" | "umbrella"
}

/** A started entity's kind with its branch contract. */
export type WorkflowEntityShape =
    | { kind: "epic"; branches: ParentBranches }
    | { kind: "task"; branch: { name: string; start: string; target: string } }
    | { kind: "parent_task"; branches: ParentBranches }

/** What an entity is for: a tracker item, or nothing (a local Task, with its own title). */
export type WorkflowEntityOwner = { kind: "tracked"; item: TrackerItem } | { kind: "local"; title: string }

/** A started entity's workflow state: the workflows' own, which the daemon stores whole and never reads inside. */
export type WorkflowState = Record<string, unknown>

/** A value as last known, with where it came from and when. */
export interface Kept<T> {
    value: T
    source: { kind: "intent"; session: number } | { kind: "read" }
    at: number
}

export type Lifecycle = "backlog" | "todo" | "in_progress" | "in_review" | "done" | "canceled"
/** Where a workflow step moves an entity's stage (`StageRequest`): `ready` once its result is reviewed and reported. */
export type StageTarget =
    | { stage: "planning" }
    | { stage: "implementing" }
    | { stage: "ready" }
    | { stage: "shipped" }
    | { stage: "canceled" }
export type PullState = "open" | "draft" | "merged" | "closed"

/** How a request names a workflow entity. */
export type EntityRef = { kind: "directory"; directory: string } | { kind: "tracker_item"; item: TrackerItemId }

/** A tracker item that blocks, with how far it is as just read (`relations/blocker.rs`). */
export interface ItemBlocker {
    item: TrackerItem
    /** Its Status; off the board, whether the tracker has it closed. */
    standing: { kind: "status"; lifecycle: Lifecycle } | { kind: "open" } | { kind: "closed" }
}

/** What a tool does to an entity's blockers (`BlockerRequest`). */
export type BlockerChange =
    /** The tracker's relations as just read: they replace the kept ones with tracker items. */
    | { kind: "read"; blockers: ItemBlocker[] }
    | { kind: "add"; blocker: { kind: "tracker_item"; read: ItemBlocker } | { kind: "directory"; directory: string } }
    | { kind: "remove"; blocker: EntityRef }
    /** The user said to go on despite the open ones. */
    | { kind: "waive" }

/** An open blocker as the daemon keeps it: the entity waits for it, or the user waived it. */
export type BlockerView = (
    | { kind: "tracker_item"; item: TrackerItem }
    | { kind: "task"; directory: string; title: string }
) & { hold: "waits" | "waived" }

export interface TrackerItemView extends TrackerItem {
    status?: Kept<{ kind: "lifecycle"; lifecycle: Lifecycle } | { kind: "unmapped"; name: string }>
}

export interface PullRequestView {
    repository: string
    number: number
    url: string
    head: string
    target: string
    part?: { order: number; title: string }
    state?: Kept<PullState>
    checks?: Kept<unknown>
}

/** A workflow entity and its relations, as stored. */
export type WorkflowEntityView = (
    | { state: "planned" }
    | { state: "started"; directory: string; shape: WorkflowEntityShape; workflow: WorkflowState; revision: number }
) & {
    owner: { kind: "tracked"; item: TrackerItemView } | { kind: "local"; title: string }
    plan?: string
    parent?: { item: TrackerItemId; kind: "epic" | "parent_task"; reference?: string; directory?: string }
    children: Array<TrackerItemView & { directory?: string }>
    pull_requests: PullRequestView[]
    sessions: number[]
}

/** A started workflow entity, as the source's list shows it. */
export interface WorkflowEntitySummary {
    directory: string
    shape: WorkflowEntityShape
    item?: TrackerItemId
    /** Its item's reference (`#12`, `ENG-12`), as last seen. */
    reference?: string
}

/** Why the daemon refused a relation request (`RelationRefusal`); nothing changed. */
export type RelationRefusal =
    | { why: "outside_shared"; directory: string }
    | { why: "workflow_entity_conflict"; directory: string; item: TrackerItemId }
    | { why: "unknown_workflow_entity" }
    | { why: "blocks_itself" }
    | { why: "unknown_tracker_item"; item: TrackerItemId }
    | { why: "unknown_pull_request"; repository: string; number: number }
    | { why: "unknown_parent"; item: TrackerItemId }
    | { why: "parent_is_not_a_parent"; item: TrackerItemId }
    | { why: "local_not_task" }
    | { why: "tracker_item_elsewhere"; item: TrackerItemId }
    | { why: "child_missing"; item: TrackerItemId }
    | { why: "not_a_part_task" }
    | { why: "finished" }
    | { why: "pull_request_elsewhere"; repository: string; number: number }
    | { why: "stale_state"; revision: number | null }

/** The daemon refused a relation request. */
export class RelationRefused extends Error {
    constructor(
        readonly refusal: RelationRefusal,
        message: string,
    ) {
        super(message)
        this.name = "RelationRefused"
    }
}

/**
 * How a tool started an entity in this session: new work, rebuilt from its tracker item and published plan (also by a
 * child's session, which needs its parent's record), or already recorded and gone on with. The daemon decides by it
 * whether the session becomes a parent's chat.
 */
export type WorkflowEntityStart = "new" | "restored" | "resumed"

/** A started workflow entity's facts and workflow state, as `workflow_entity_started` and `workflow_entity_changed` carry them. */
export interface WorkflowEntityFacts {
    directory: string
    owner: WorkflowEntityOwner
    shape: WorkflowEntityShape
    parent?: TrackerItemId
    workflow: WorkflowState
    /** The revision read: none only for an entity not started yet. */
    revision?: number
    /** `workflow_entity_changed` only: the entity's current directory, for a change that moves it and replaces its item. */
    from?: string
}

/** A relation request as it goes on the wire. */
export type RelationRequest =
    | ({ type: "workflow_entity_started"; start: WorkflowEntityStart } & Omit<WorkflowEntityFacts, "from">)
    | ({ type: "workflow_entity_changed" } & WorkflowEntityFacts)
    | { type: "workflow_entity_workflow"; directory: string; revision: number; workflow: WorkflowState }
    | { type: "plan_published"; directory: string; url: string }
    | { type: "children_planned"; parent: TrackerItemId; children: TrackerItem[] }
    | {
          type: "pull_request_recorded"
          directory: string
          repository: string
          number: number
          url: string
          head: string
          target: string
          part?: { title: string }
      }
    | { type: "pull_request_forgotten"; directory: string; repository: string; number: number }
    | { type: "workflow_entity_stage"; directory: string; to: StageTarget }
    | { type: "pull_request_state"; repository: string; number: number; state: PullState }
    | { type: "workflow_entity_blockers"; of: EntityRef; change?: BlockerChange }
    | { type: "relations"; by: EntityRef }
    | { type: "workflow_entities" }

/** What the daemon answers a relation request with. */
export type RelationLine =
    | { type: "relations"; workflow_entity: WorkflowEntityView }
    | { type: "workflow_entities"; workflow_entities: WorkflowEntitySummary[] }
    | { type: "pull_request"; pull_request: PullRequestView }
    | { type: "blockers"; blockers: BlockerView[] }
    | { type: "refused_relation"; refusal: RelationRefusal; message: string }
    | { type: "failed"; message: string }
    | { type: "ended" }

/** Sends one relation request and resolves with the daemon's answer line: the channel, or a test's fake daemon. */
export type RelationTransport = (request: RelationRequest) => Promise<RelationLine>

/** The transport over a session's channel. */
export function channelRelationTransport(session: SessionChannel): RelationTransport {
    return (request) => send<RelationLine, RelationLine>(session, { ...request }, (line) => ({ done: line }))
}

/** A transport for the requests about one source checkout's entities (a test's fake daemon keeps each apart). */
export type RelationTransports = (source: string) => RelationTransport

let relationOverride: RelationTransports | undefined

/** Replaces the relation transport with a test's fake daemon; `undefined` restores the session's channel. */
export function setRelationTransport(transports: RelationTransports | undefined): void {
    relationOverride = transports
}

/**
 * This process's relation transport for `source`. The daemon answers for the session's own source whatever `source`
 * says; outside a Piton session there's no transport, so `who` can't run.
 */
export function relationTransport(who: string, source: string): RelationTransport {
    if (relationOverride) return relationOverride(source)
    const current = channel()
    switch (current.kind) {
        case "session":
            return channelRelationTransport(current)
        case "noSession":
            throw new Error(`${who} need a Piton session: run pi through piton (piton start, or one of the apps)`)
    }
}

/** The answer's value, or the refusal or failure as an error. */
function relationAnswer<T>(
    line: RelationLine,
    request: RelationRequest,
    pick: (
        line: Extract<RelationLine, { type: "relations" | "workflow_entities" | "pull_request" | "blockers" }>,
    ) => T | undefined,
): T {
    switch (line.type) {
        case "refused_relation":
            throw new RelationRefused(line.refusal, `piton's daemon refused ${request.type}: ${line.message}`)
        case "failed":
            throw new Error(`piton's daemon couldn't answer ${request.type}: ${line.message}`)
        case "ended":
            throw new Error("the session ended")
        case "relations":
        case "workflow_entities":
        case "pull_request":
        case "blockers": {
            const value = pick(line)
            if (value === undefined) throw new Error(`piton's daemon answered ${request.type} with ${line.type}`)
            return value
        }
    }
}

/** The daemon's work relations, through one transport. Directories go absolute. */
export class Relations {
    constructor(private readonly transport: RelationTransport) {}

    private async workflowEntity(request: RelationRequest): Promise<WorkflowEntityView> {
        return relationAnswer(await this.transport(request), request, (line) =>
            line.type === "relations" ? line.workflow_entity : undefined,
        )
    }

    /** A workflow entity started, or started again, in this session, which takes its item up. */
    workflowEntityStarted(
        start: WorkflowEntityStart,
        facts: Omit<WorkflowEntityFacts, "from">,
    ): Promise<WorkflowEntityView> {
        return this.workflowEntity({
            ...facts,
            type: "workflow_entity_started",
            start,
            directory: path.resolve(facts.directory),
        })
    }

    /** A started entity's branch, kind, parent, directory, or title changed, over the revision read. */
    workflowEntityChanged(facts: WorkflowEntityFacts & { revision: number }): Promise<WorkflowEntityView> {
        return this.workflowEntity({
            ...facts,
            type: "workflow_entity_changed",
            directory: path.resolve(facts.directory),
            ...(facts.from ? { from: path.resolve(facts.from) } : {}),
        })
    }

    /** A started entity's workflow state, over the revision read. */
    workflowEntityWorkflow(directory: string, revision: number, workflow: WorkflowState): Promise<WorkflowEntityView> {
        return this.workflowEntity({
            type: "workflow_entity_workflow",
            directory: path.resolve(directory),
            revision,
            workflow,
        })
    }

    /** Where a started entity's work stands now. The daemon reads what the branch would ship itself. */
    workflowEntityStage(directory: string, to: StageTarget): Promise<WorkflowEntityView> {
        return this.workflowEntity({ type: "workflow_entity_stage", directory: path.resolve(directory), to })
    }

    planPublished(directory: string, url: string): Promise<WorkflowEntityView> {
        return this.workflowEntity({ type: "plan_published", directory: path.resolve(directory), url })
    }

    childrenPlanned(parent: TrackerItemId, children: TrackerItem[]): Promise<WorkflowEntityView> {
        return this.workflowEntity({ type: "children_planned", parent, children })
    }

    pullRequestRecorded(
        pullRequest: Omit<Extract<RelationRequest, { type: "pull_request_recorded" }>, "type">,
    ): Promise<WorkflowEntityView> {
        return this.workflowEntity({
            ...pullRequest,
            type: "pull_request_recorded",
            directory: path.resolve(pullRequest.directory),
        })
    }

    pullRequestForgotten(directory: string, repository: string, number: number): Promise<WorkflowEntityView> {
        return this.workflowEntity({
            type: "pull_request_forgotten",
            directory: path.resolve(directory),
            repository,
            number,
        })
    }

    async pullRequestState(repository: string, number: number, state: PullState): Promise<PullRequestView> {
        const request: RelationRequest = { type: "pull_request_state", repository, number, state }
        return relationAnswer(await this.transport(request), request, (line) =>
            line.type === "pull_request" ? line.pull_request : undefined,
        )
    }

    /** The open blockers of the entity `of` names, after `change`; none for one that hasn't started. */
    async blockers(of: EntityRef, change?: BlockerChange): Promise<BlockerView[]> {
        const request: RelationRequest = { type: "workflow_entity_blockers", of, ...(change ? { change } : {}) }
        return relationAnswer(await this.transport(request), request, (line) =>
            line.type === "blockers" ? line.blockers : undefined,
        )
    }

    /** The workflow entity at `directory`. */
    byDirectory(directory: string): Promise<WorkflowEntityView> {
        return this.workflowEntity({ type: "relations", by: { kind: "directory", directory: path.resolve(directory) } })
    }

    /** The workflow entity for tracker item `item` in this source, or undefined when none is recorded. */
    async byTrackerItem(item: TrackerItemId): Promise<WorkflowEntityView | undefined> {
        try {
            return await this.workflowEntity({ type: "relations", by: { kind: "tracker_item", item } })
        } catch (error) {
            if (error instanceof RelationRefused && error.refusal.why === "unknown_workflow_entity") return undefined
            throw error
        }
    }

    /** The source's started workflow entities. */
    async workflowEntities(): Promise<WorkflowEntitySummary[]> {
        const request: RelationRequest = { type: "workflow_entities" }
        return relationAnswer(await this.transport(request), request, (line) =>
            line.type === "workflow_entities" ? line.workflow_entities : undefined,
        )
    }
}

/** This process's relations for `source`. Outside a Piton session, `who` can't run. */
export function relations(source: string, who = "workflow tools"): Relations {
    return new Relations(relationTransport(who, source))
}

/** How a run ended, for the caller. */
export type RunEnd =
    | { kind: "exited"; code: number }
    | { kind: "timedOut" }
    /** Stopped over the memory limit: `message` says what used how much. */
    | { kind: "overMemory"; message: string }
    | { kind: "notRun"; reason: string }

/** The exit code of a run stopped over the memory limit: a process ended by SIGKILL. */
export const OVER_MEMORY_EXIT = 137

/**
 * Sends a run request and streams the daemon's answer: every line but the last to `onLine`. Resolves with how it ended:
 * the exit code, a timeout, or why it didn't run (denied, unanswered, refused by the session). Rejects when the daemon
 * couldn't run it, or `signal` stops it (the daemon kills it).
 */
export function run(
    session: SessionChannel,
    request: RunRequest,
    onLine: (line: Extract<RunLine, { type: "ran" | "output" | "note" | "blocks" | "blocked" | "not_rerun" }>) => void,
    signal?: AbortSignal,
): Promise<RunEnd> {
    return send<RunLine, RunEnd>(
        session,
        { type: "run", ...request },
        (line) => {
            switch (line.type) {
                case "exit":
                    return { done: { kind: "exited", code: line.code } }
                case "timed_out":
                    return { done: { kind: "timedOut" } }
                case "over_memory":
                    return { done: { kind: "overMemory", message: line.message } }
                case "not_run":
                    return { done: { kind: "notRun", reason: line.reason } }
                case "error":
                    throw new Error(`piton's daemon couldn't run it: ${line.message}`)
                case "ran":
                case "output":
                case "note":
                case "blocks":
                case "blocked":
                case "not_rerun":
                    onLine(line)
                    return undefined
            }
        },
        signal,
    )
}

/** How a queued message is delivered: a steer at the next turn boundary, a follow-up when the run would stop. */
export type QueueLane = "steer" | "follow_up"

/** One of pi's boundaries: a turn ended, the run would stop, or the run settled. */
export type QueueBoundary = "turn_end" | "agent_end" | "settled"

/** How the turn or run before a boundary ended. */
export type QueueEnded = "normally" | "aborted" | "error" | "length"

/** An image block as pi takes it. */
export interface PiImage {
    type: "image"
    data: string
    mimeType: string
}

/**
 * The one message to hand pi at a boundary: `deliver_as` is pi's (`steer` or `followUp`). The user's goes as a user
 * message; other agents' messages go as one custom message of Piton's type (never a user message, so no skill or
 * template expands from it), its `details` what the apps show and what tells the daemon they arrived.
 */
export type QueueHandover =
    | { kind: "user"; deliver_as: "steer" | "followUp"; text: string; images: PiImage[] }
    | {
          kind: "messages"
          deliver_as: "steer" | "followUp"
          custom_type: string
          text: string
          details: AgentMessageBatch
      }

/** A batch of agent messages, as the daemon sends it and pi's file keeps it (`cli/src/messages/mod.rs`). */
export interface AgentMessageBatch {
    messages: Array<{
        id: number
        kind: "message" | "question" | "reply" | "notice"
        to?: number
        from: { name: string; session?: number; chat?: number }
        text: string
        /** When it was sent, Unix ms. Absent in a batch kept from before it was written. */
        sent_at?: number
    }>
}

type QueueLine =
    | { type: "added" }
    | { type: "next"; handover: QueueHandover | null }
    | { type: "stopped" }
    | { type: "ended" }

/** Hands the daemon a message pi would have queued: the daemon holds it until its boundary. */
export function queueAdd(session: SessionChannel, lane: QueueLane, text: string, images: PiImage[]): Promise<void> {
    return send<QueueLine, void>(session, { type: "queue", op: { kind: "add", lane, text, images } }, (line) => {
        switch (line.type) {
            case "added":
                return { done: undefined }
            case "next":
            case "stopped":
                throw new Error(`piton's daemon answered an add with ${line.type}`)
            case "ended":
                throw new Error("the session ended")
        }
    })
}

/**
 * Asks the daemon for the message to hand pi at `boundary`, after a turn or run that `ended` so. At a turn's end the
 * answer comes only once no queued steer is being edited, however long that takes; `queueStopped` ends the wait.
 */
export function queueNext(
    session: SessionChannel,
    boundary: QueueBoundary,
    ended: QueueEnded,
): Promise<QueueHandover | undefined> {
    return send<QueueLine, QueueHandover | undefined>(
        session,
        { type: "queue", op: { kind: "next", boundary, ended } },
        (line) => {
            switch (line.type) {
                case "next":
                    return { done: line.handover ?? undefined }
                case "added":
                case "stopped":
                    throw new Error(`piton's daemon answered a boundary with ${line.type}`)
                case "ended":
                    return { done: undefined }
            }
        },
    )
}

/** Tells the daemon the run was aborted while a boundary waits: it answers that `queueNext` at once, with nothing. */
export function queueStopped(session: SessionChannel): Promise<void> {
    return send<QueueLine, void>(session, { type: "queue", op: { kind: "stopped" } }, (line) => {
        switch (line.type) {
            case "stopped":
            case "ended":
                return { done: undefined }
            case "added":
            case "next":
                throw new Error(`piton's daemon answered a stop with ${line.type}`)
        }
    })
}

// Messages between agents (`cli/src/agent/messages.rs`): a session's agent writes to its parent or a child, or answers
// a question it got. The daemon resolves the recipient and delivers it; nothing waits for an answer.

/** Who a message is for: the session's parent, (from a parent's chat) one of its children, or any agent of the project. */
export type MessageAddress =
    | { kind: "parent" }
    | { kind: "child"; child: { kind: "item"; item: string } | { kind: "session"; session: number } }
    | { kind: "agent"; agent: AgentAddress }

/** An agent by its global identity (`messages::AgentAddress`): the project's chat, a chat, or a thread or session. */
export type AgentAddress = { kind: "project" } | { kind: "chat"; chat: number } | { kind: "session"; session: number }

/** One agent of the project, as `list_agents` answers (`messages::agents::AgentEntry`). */
export interface AgentEntry {
    address: AgentAddress
    kind: "project_chat" | "parent_chat" | "thread" | "session"
    name: string
    item?: TrackerItem
    /** The name of the worker its session is in. */
    worker?: string
    state: "working" | "idle" | "stopped"
}

export type AgentsOutcome =
    | { kind: "agents"; agents: AgentEntry[] }
    | { kind: "refused"; refusal: MessageRefusal; message: string }

type AgentsLine =
    | { type: "agents"; agents: AgentEntry[] }
    | { type: "message_refused"; refusal: MessageRefusal; message: string }

/** The agents of this session's project it can write to, itself left out. */
export function listAgents(session: SessionChannel, signal?: AbortSignal): Promise<AgentsOutcome> {
    return send<AgentsLine, AgentsOutcome>(
        session,
        { type: "message_send", kind: "list_agents" },
        (line) => {
            switch (line.type) {
                case "agents":
                    return { done: { kind: "agents", agents: line.agents } }
                case "message_refused":
                    return { done: { kind: "refused", refusal: line.refusal, message: line.message } }
            }
        },
        signal,
    )
}

/** Why the daemon didn't send it: its `kind`, and what it carries. */
export type MessageRefusal = { kind: string } & Record<string, unknown>

export type MessageOutcome =
    | { kind: "sent"; id: number; recipient: string; held: boolean }
    | { kind: "refused"; refusal: MessageRefusal; message: string }

type MessageLine =
    | { type: "message_sent"; id: number; recipient: string; held: boolean }
    | { type: "message_refused"; refusal: MessageRefusal; message: string }

function messageRequest(
    session: SessionChannel,
    request: Record<string, unknown>,
    signal?: AbortSignal,
): Promise<MessageOutcome> {
    return send<MessageLine, MessageOutcome>(
        session,
        { type: "message_send", ...request },
        (line) => {
            switch (line.type) {
                case "message_sent":
                    return { done: { kind: "sent", id: line.id, recipient: line.recipient, held: line.held } }
                case "message_refused":
                    return { done: { kind: "refused", refusal: line.refusal, message: line.message } }
            }
        },
        signal,
    )
}

/** Sends `text` to `to`; a question when `expectsReply`, whose answer arrives later as a message. */
export function sendMessage(
    session: SessionChannel,
    to: MessageAddress,
    text: string,
    expectsReply: boolean,
    signal?: AbortSignal,
): Promise<MessageOutcome> {
    return messageRequest(session, { kind: "send", to, text, expects_reply: expectsReply }, signal)
}

/** Answers question `question` this session got: the answer goes to whoever asked. */
export function replyToMessage(
    session: SessionChannel,
    question: number,
    text: string,
    signal?: AbortSignal,
): Promise<MessageOutcome> {
    return messageRequest(session, { kind: "reply", question, text }, signal)
}

// Another agent's conversation (`cli/src/agent/agent_conversations.rs`), read by the daemon from pi's files. Times are
// Unix milliseconds.

export type ConversationRole = "user" | "agent"

/** One message, as `messages::conversation::Spoken`: `omitted` is how many bytes of its end are left out. */
export interface SpokenMessage {
    role: ConversationRole
    at: number
    text: string
    omitted?: number
}

/** A message a search found, with the text around the match. */
export interface ConversationMatch {
    role: ConversationRole
    at: number
    excerpt: string
}

/** Why it isn't read (`messages::conversation::ConversationRefusal`). */
export type ConversationRefusal =
    | { kind: "other_project"; agent: string }
    | { kind: "to_self" }
    | { kind: "no_such_agent"; agent: string }
    | { kind: "no_words" }
    | { kind: "unreadable" }
    | { kind: "failed"; message: string }

type ConversationRefused = { kind: "refused"; refusal: ConversationRefusal; message: string }

/** `messages` are oldest first; `more`: there are older ones. */
export type ConversationPageOutcome =
    | { kind: "page"; name: string; messages: SpokenMessage[]; more: boolean }
    | ConversationRefused

/** `matches` are newest first; `more`: there are older ones. */
export type ConversationMatchesOutcome =
    | { kind: "matches"; name: string; matches: ConversationMatch[]; more: boolean }
    | ConversationRefused

type ConversationRefusedLine = { type: "conversation_refused"; refusal: ConversationRefusal; message: string }

/** A page of `agent`'s conversation: its newest messages, or the ones before `before`. */
export function readAgentConversation(
    session: SessionChannel,
    read: { agent: AgentAddress; before?: number; limit?: number },
    signal?: AbortSignal,
): Promise<ConversationPageOutcome> {
    return send<
        { type: "conversation_page"; name: string; messages: SpokenMessage[]; more: boolean } | ConversationRefusedLine,
        ConversationPageOutcome
    >(
        session,
        { type: "agent_conversation", op: { kind: "read", ...read } },
        (line) => {
            switch (line.type) {
                case "conversation_page":
                    return { done: { kind: "page", name: line.name, messages: line.messages, more: line.more } }
                case "conversation_refused":
                    return { done: { kind: "refused", refusal: line.refusal, message: line.message } }
            }
        },
        signal,
    )
}

/** The newest messages of `agent`'s conversation with every word of `query`. */
export function searchAgentConversation(
    session: SessionChannel,
    search: { agent: AgentAddress; query: string; before?: number },
    signal?: AbortSignal,
): Promise<ConversationMatchesOutcome> {
    return send<
        | { type: "conversation_matches"; name: string; matches: ConversationMatch[]; more: boolean }
        | ConversationRefusedLine,
        ConversationMatchesOutcome
    >(
        session,
        { type: "agent_conversation", op: { kind: "search", ...search } },
        (line) => {
            switch (line.type) {
                case "conversation_matches":
                    return { done: { kind: "matches", name: line.name, matches: line.matches, more: line.more } }
                case "conversation_refused":
                    return { done: { kind: "refused", refusal: line.refusal, message: line.message } }
            }
        },
        signal,
    )
}

/** A child's event a chat may subscribe to (`messages::events::Subscribable`); Done, Canceled, and failures always go. */
export type ChildEvent = "in_progress" | "in_review"

export const CHILD_EVENTS: readonly ChildEvent[] = ["in_progress", "in_review"]

export type SubscriptionsOutcome =
    | { kind: "subscriptions"; events: ChildEvent[] }
    | { kind: "refused"; refusal: MessageRefusal; message: string }

type SubscriptionsLine =
    | { type: "subscriptions"; events: ChildEvent[] }
    | { type: "message_refused"; refusal: MessageRefusal; message: string }

/** Adds (`subscribe`) or removes (`unsubscribe`) child events the chat hears; the answer is what it hears now. */
export function changeChildSubscriptions(
    session: SessionChannel,
    change: "subscribe" | "unsubscribe",
    events: ChildEvent[],
    signal?: AbortSignal,
): Promise<SubscriptionsOutcome> {
    return send<SubscriptionsLine, SubscriptionsOutcome>(
        session,
        { type: "message_send", kind: change, events },
        (line) => {
            switch (line.type) {
                case "subscriptions":
                    return { done: { kind: "subscriptions", events: line.events } }
                case "message_refused":
                    return { done: { kind: "refused", refusal: line.refusal, message: line.message } }
            }
        },
        signal,
    )
}

// Chats (`cli/src/agent/chats.rs`): what a chat session's pi asks about its chat. Only pi's own process of a chat's
// session may ask; the daemon refuses everyone else (`not_a_chat`).

/** How the chat's agent writes to its memory. */
export type MemoryWriteMode = "autonomous" | "save-explicit" | "always-ask" | "manual"

export interface ChatMemorySettings {
    /** In estimated tokens. */
    budget: number
    write_mode: MemoryWriteMode
}

/**
 * How large a rotating chat's session grows before the chat acts on its size: a number of tokens (a long run's earlier
 * steps are summarized past it, and a settled session rotates), or the model's window (pi's own compaction).
 */
export type ChatContextBudget = { kind: "tokens"; tokens: number } | { kind: "window" }

/**
 * A chat's settings, by its kind: a rotating chat (the Assistant's, a project's), a parent's, which keeps one session, or a
 * thread's: its project chat's memory settings, and nothing else of a chat.
 */
export type ChatSettings =
    | {
          kind: "rotating"
          /** Milliseconds. */
          idle_gap: number
          context_budget: ChatContextBudget
          carry_over: { exchanges: number; message_length: number }
          timestamps: boolean
          history_search: { state: "on"; results: number; result_length: number } | { state: "off" }
          memory: ChatMemorySettings
      }
    | { kind: "parent"; timestamps: boolean; memory: ChatMemorySettings }
    | { kind: "thread"; memory: ChatMemorySettings }

/** The chat a session runs, as `state` answers (a thread's: its project's chat). `previous` is the session before this one, by its pi file. */
export interface ChatState {
    chat: number
    subject: ChatSubject
    settings: ChatSettings
    previous?: { file: string; ended_at: number }
    /** The child events the chat subscribed to, beyond Done, Canceled, and failures. */
    child_events: ChildEvent[]
}

/** A history search's hit: a turn of an earlier session's pi file. `at` is Unix ms. */
export interface ChatHit {
    file: string
    turn: number
    at: number
    snippet: string
}

/** A turn of an earlier session, as `history_read` returns it. */
export interface ChatTurn {
    turn: number
    at: number
    user: string
    assistant: string
}

/** Where a memory entry came from: the user, or a session's turn (the pi file's name). */
export type MemorySource = { kind: "user" } | { kind: "session"; file: string; turn: number }

export interface MemoryEntry {
    id: number
    text: string
    source: MemorySource
    at: number
}

/** A chat's memory as it stands, with its size and budget (estimated tokens), and a warning past the budget. */
export interface ChatMemory {
    entries: MemoryEntry[]
    size: number
    budget: number
    write_mode: MemoryWriteMode
    warning?: string
}

/** A change to one memory entry. */
export type MemoryChange =
    | { kind: "add"; text: string }
    | { kind: "replace"; id: number; text: string }
    | { kind: "remove"; id: number }

/** Why the daemon refused a chat request: the chat's own refusal (`ChatError`), with a memory change's nested. */
export type ChatRefusal = { kind: string; error?: { kind: string } & Record<string, unknown> } & Record<string, unknown>

/** The daemon refused a chat request. */
export class ChatRefused extends Error {
    constructor(readonly refusal: ChatRefusal) {
        super(`piton's daemon refused: ${describeChatRefusal(refusal)}`)
        this.name = "ChatRefused"
    }
}

/** A refusal in words: its kind, a memory refusal's own kind, and their values. */
export function describeChatRefusal(refusal: ChatRefusal): string {
    const { kind, error, ...rest } = refusal
    const parts = error ? [kind, describeChatRefusal(error)] : [kind]
    const values = Object.entries(rest).map(([key, value]) => `${key}=${String(value)}`)
    return [...parts, ...values].join(" ")
}

type ChatLine =
    | ({ type: "state" } & ChatState)
    | { type: "hits"; hits: ChatHit[] }
    | { type: "turns"; turns: ChatTurn[] }
    | { type: "memory"; memory: ChatMemory }
    | { type: "chat_refused"; error: ChatRefusal }
    | { type: "ended" }

type ChatOp =
    | { kind: "state" }
    | { kind: "history_search"; query: string; after?: number; before?: number }
    | { kind: "history_read"; file: string; turn: number; around?: number }
    | { kind: "memory_read" }
    | { kind: "memory_write"; change: MemoryChange }

function chatRequest<T>(
    session: SessionChannel,
    op: ChatOp,
    pick: (line: Exclude<ChatLine, { type: "chat_refused" | "ended" }>) => T | undefined,
    signal?: AbortSignal,
): Promise<T> {
    return send<ChatLine, T>(
        session,
        { type: "chat", op },
        (line) => {
            switch (line.type) {
                case "chat_refused":
                    throw new ChatRefused(line.error)
                case "ended":
                    throw new Error("the session ended")
                case "state":
                case "hits":
                case "turns":
                case "memory": {
                    const value = pick(line)
                    if (value === undefined) throw new Error(`piton's daemon answered ${op.kind} with ${line.type}`)
                    return { done: value }
                }
            }
        },
        signal,
    )
}

/** The chat this session runs: its subject, settings, and the session before this one. */
export function chatState(session: SessionChannel, signal?: AbortSignal): Promise<ChatState> {
    return chatRequest(
        session,
        { kind: "state" },
        (line) => {
            if (line.type !== "state") return undefined
            const { type: _, ...state } = line
            return state
        },
        signal,
    )
}

/** The chat's earlier sessions searched for `query`, best first; `after` and `before` are Unix ms. */
export function chatHistorySearch(
    session: SessionChannel,
    search: { query: string; after?: number; before?: number },
    signal?: AbortSignal,
): Promise<ChatHit[]> {
    return chatRequest(
        session,
        { kind: "history_search", ...search },
        (line) => (line.type === "hits" ? line.hits : undefined),
        signal,
    )
}

/** The turns around `turn` of an earlier session's pi `file` (absolute), `around` on each side. */
export function chatHistoryRead(
    session: SessionChannel,
    read: { file: string; turn: number; around?: number },
    signal?: AbortSignal,
): Promise<ChatTurn[]> {
    return chatRequest(
        session,
        { kind: "history_read", ...read, file: path.resolve(read.file) },
        (line) => (line.type === "turns" ? line.turns : undefined),
        signal,
    )
}

/** The chat's memory. */
export function chatMemoryRead(session: SessionChannel, signal?: AbortSignal): Promise<ChatMemory> {
    return chatRequest(
        session,
        { kind: "memory_read" },
        (line) => (line.type === "memory" ? line.memory : undefined),
        signal,
    )
}

/** Changes one memory entry as the chat's agent (the daemon cites the session's current turn); answers the memory. */
export function chatMemoryWrite(
    session: SessionChannel,
    change: MemoryChange,
    signal?: AbortSignal,
): Promise<ChatMemory> {
    return chatRequest(
        session,
        { kind: "memory_write", change },
        (line) => (line.type === "memory" ? line.memory : undefined),
        signal,
    )
}
