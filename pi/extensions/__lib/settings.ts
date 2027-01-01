/**
 * piton's resolved configuration for a workspace, from `piton config resolve`, and changes to it through
 * `piton config set`.
 *
 * The Rust resolver in the daemon's binary is the only implementation of the chains and merge rules: the global tier
 * (`$XDG_CONFIG_HOME/piton/`), parent folders, and the repository's `.piton/` and `.agents/`, each level's settings in
 * one `config.toml` (and `config.local.toml`). The global tier's own files (`config.host.toml`, `config.client.toml`)
 * belong to the daemon and the apps; the pi package reads only `[development]` from the host file, through
 * {@link resolveGlobalSettings}. This client runs the resolver, caches the result, and runs it again only when a file
 * or folder it depends on changed, so per-tool-call loads cost a few `stat` calls.
 *
 * The file's keys are snake_case (`default_mode`, `mcp_server`); the pi package's own types are camelCase.
 * {@link camelKeys} and {@link snakeKeys} translate at this boundary, so the rest of the package keeps its names.
 *
 * The binary is `PITON_BIN` when set (the daemon sets it after the workspace's mise environment, so a repository can't
 * swap it), else `piton` on PATH.
 */

import { execFile, execFileSync } from "node:child_process"
import * as fs from "node:fs"
import * as path from "node:path"

import type { SessionRuntime } from "./runtime.js"

export const BIN_ENV = "PITON_BIN"
/** The `piton config resolve` output version this client understands. */
export const RESOLVE_FORMAT = 1

export type PermissionMode = "allow" | "ask" | "deny"
export type LevelKind = "global" | "parent" | "repository"

/** Permission rules as the file has them. */
export interface ResolvedPermissions {
    default_mode?: PermissionMode
    allow: string[]
    ask: string[]
    deny: string[]
}

export interface ResolvedMcpServer {
    name: string
    config: Record<string, unknown>
    origin: McpOrigin
}

/** Where a resolved server's entry comes from: a file and its level, or Piton's own server (`piton mcp`). */
export type McpOrigin = { kind: "file"; path: string; level: LevelKind } | { kind: "built_in" }

/** What to name an origin in a message: the file, or Piton itself. */
export function describeMcpOrigin(origin: McpOrigin): string {
    switch (origin.kind) {
        case "file":
            return origin.path
        case "built_in":
            return "Piton (built in)"
    }
}

export interface ResolvedMcp {
    servers: ResolvedMcpServer[]
    autoEnableCodemode?: boolean
}

export type PermissionScope = "shared" | SessionRuntime
/** Which file of a level's pair: `config.toml` (shared) or `config.local.toml` (this machine's). */
export type Sharing = "shared" | "local"

/** One permission table that sets something: `[tools.permissions]` (`shared`) or `[tools.permissions.<runtime>]`. */
export interface ResolvedPermissionSource {
    path: string
    level: LevelKind
    scope: PermissionScope
    sharing: Sharing
    settings: ResolvedPermissions
}

/** `[tools.bash] timeout`, piton's default filled in: seconds, and the text the file would have (`"10m"`). */
export type ResolvedTimeLimit = { kind: "after"; seconds: number; text: string } | { kind: "never" }

/**
 * One part of the configuration: its merged value, or why its files can't be used.
 * Each consumer fails only on the parts it reads, so a broken `[workflows.tracker]` never stops permission checks.
 */
export type Section<T> = { ok: T } | { error: { message: string } }

/** The part's value; throws the resolver's message when the part's files can't be used. */
export function section<T>(part: Section<T>): T {
    if ("error" in part) throw new Error(part.error.message)
    return part.ok
}

/** The parts the pi package reads. */
const PARTS = [
    "tools",
    "mcp",
    "mcp_global",
    "tools.web_search",
    "workflows.branches",
    "workflows.tracker",
    "forge",
    "policies",
    "role_instructions",
    "instructions",
    "rules",
    "workflows",
    "apps",
] as const satisfies readonly (keyof ResolvedSettings)[]

/** Every part whose files can't be used, with the resolver's message. */
export function settingsErrors(settings: ResolvedSettings): { part: (typeof PARTS)[number]; message: string }[] {
    return PARTS.flatMap((part) => {
        const value: Section<unknown> = settings[part]
        return "error" in value ? [{ part, message: value.error.message }] : []
    })
}

export interface ResolvedBranches {
    format?: "identifier-title" | "username/identifier-title" | "tracker"
    /** Personal: only `config.local.toml` may set it. */
    username?: string
}

export interface FileValue<T> {
    path: string
    value: T
}

/**
 * An integration role (`[workflows.tracker]` or `[forge]`) as the nearest table sets it: on, with its file and its configuration,
 * validated by piton (keys as the file has them); or off, because no level has the table, or because the nearest one
 * says `provider = "none"`.
 */
export type ResolvedRole =
    | { state: "on"; path: string; config: unknown }
    | { state: "off"; reason: "absent" }
    | { state: "off"; reason: "disabled"; path: string }

/**
 * Where a role is, as its nearest table says, also when that table can't be used: the usual servers (github.com, Linear, or
 * no table), another one, or a file that can't be read far enough to tell.
 */
export type RoleServer =
    | { state: "usual" }
    | { state: "other"; host: string; path: string }
    | { state: "unclear"; path: string }

export interface ResolvedSettings {
    format: typeof RESOLVE_FORMAT
    workspace: string
    /** The checkout whose `.piton/` was read: a worker's source. */
    source: string
    /** The workspace's own checkout. */
    checkout: string
    global: string
    /** The user's home folder (from the user database), for `~` in path values. */
    home: string
    runtime: SessionRuntime
    /**
     * `[tools]`: the merged permission rules, and each permission table of the runtime that sets something, in merge
     * order; and the bash tool's settings.
     */
    tools: Section<{
        permissions: { merged: ResolvedPermissions; sources: ResolvedPermissionSource[] }
        bash: { timeout: ResolvedTimeLimit }
    }>
    /** Every level's servers. */
    mcp: Section<ResolvedMcp>
    /** The global tier's servers alone: what pi loads in a project it doesn't trust. */
    mcp_global: Section<ResolvedMcp>
    "tools.web_search": Section<{ api_key?: string }>
    "workflows.branches": Section<ResolvedBranches>
    /** The tracker: the nearest `[workflows.tracker]`, whole. */
    "workflows.tracker": Section<ResolvedRole>
    /** The forge: the nearest `[forge]`, whole. */
    forge: Section<ResolvedRole>
    role_servers: { tracker: RoleServer; forge: RoleServer }
    /** Every `POLICIES[.local].md`, farthest first, a level's shared file before its local one. */
    policies: Section<FileValue<string>[]>
    /** Each chat role's own instructions from the user. */
    role_instructions: Section<RoleInstructions>
    instructions: Section<{
        /** Rule folders, farthest first. */
        rules: string[]
        /** Skill folders piton adds to pi's own discovery, farthest first. */
        skills: string[]
    }>
    /** `[rules]`: base rule names to on or off, each rule's nearest; an absent name is on. */
    rules: Section<Record<string, boolean>>
    /** `[workflows]`: whether the workspace uses workflows, and which file turned them off. */
    workflows: Section<ResolvedWorkflows>
    /** `[apps]`: the project's apps by name, each as its files set it. */
    apps: Section<Record<string, Record<string, unknown>>>
    files: { path: string; level: LevelKind }[]
    watch: string[]
}

/** A chat role the user can give instructions of their own (`ChatRole` in `cli/src/config/read/resolve.rs`). */
export type ChatRole = "project_agent" | "thread"

/** Each role's own instructions. */
export type RoleInstructions = Record<ChatRole, RoleFiles>

/**
 * One role's own instructions: the nearest replacing file (`PROJECT_AGENT[.local].md`, `THREAD[.local].md`), which
 * replaces Piton's default role text, and every added file (`APPEND_PROJECT_AGENT[.local].md`,
 * `APPEND_THREAD[.local].md`), farthest first.
 */
export interface RoleFiles {
    replace?: FileValue<string>
    append: FileValue<string>[]
}

/**
 * Whether a workspace uses workflows: on, with whether its agents take turns to merge (`[workflows] merge_queue`), unless
 * the nearest `[workflows] enabled = false` (in `path`) turns them off.
 */
export type ResolvedWorkflows = { state: "on"; merge_queue: boolean } | { state: "off"; path: string }

/** `piton config resolve --global`: the global tier's settings for the pi package, from `config.host.toml`. */
export interface GlobalSettings {
    format: typeof RESOLVE_FORMAT
    global: string
    /** `[development]`: switches for a development install of piton. */
    development: Section<{ session_analysis?: boolean }>
    watch: string[]
}

interface ResolveError {
    format: number
    error: { kind: "invalid" | "workspace"; message: string }
}

interface CacheEntry<T> {
    settings: T
    fingerprint: string
}

const cache = new Map<string, CacheEntry<ResolvedSettings>>()
let globalCache: CacheEntry<GlobalSettings> | undefined

/** The binary that resolves configuration. */
export function pitonBinary(env: NodeJS.ProcessEnv = process.env): string {
    const configured = env[BIN_ENV]
    return configured && configured.length > 0 ? configured : "piton"
}

/**
 * The resolved configuration for `cwd`, in `runtime`, or when none is given the current one (the session's, which the
 * binary asks the daemon for; outside a session, the host's). Each part carries its own error (read it with
 * {@link section}); this throws only when nothing can be resolved: the binary is missing, the workspace is invalid, a
 * level folder exists but can't be listed, or the session's facts can't be read.
 */
export function resolveSettings(cwd: string, runtime?: SessionRuntime): ResolvedSettings {
    const workspace = path.resolve(cwd)
    const key = `${runtime ?? "current"}\0${workspace}`
    const cached = cache.get(key)
    if (cached && fingerprint(cached.settings.watch) === cached.fingerprint) return cached.settings
    const args = ["config", "resolve", "--workspace", workspace]
    if (runtime) args.push("--runtime", runtime)
    const settings = runResolve(args)
    cache.set(key, { settings, fingerprint: fingerprint(settings.watch) })
    return settings
}

/**
 * {@link resolveSettings} without blocking pi's process: for code that runs while the daemon (or a test's fake one in
 * this process) must keep answering. Shares the cache.
 */
export async function resolveSettingsAsync(cwd: string): Promise<ResolvedSettings> {
    const workspace = path.resolve(cwd)
    const key = `current\0${workspace}`
    const cached = cache.get(key)
    if (cached && fingerprint(cached.settings.watch) === cached.fingerprint) return cached.settings
    const command = "piton config resolve"
    let stdout: string
    try {
        stdout = await runPitonAsync(["config", "resolve", "--workspace", workspace], command)
    } catch (error) {
        stdout = pitonOutput(error as PitonFailure, command)
    }
    const settings = parseOutput(stdout, command) as ResolvedSettings
    cache.set(key, { settings, fingerprint: fingerprint(settings.watch) })
    return settings
}

/** The global tier's settings for the pi package, which never depend on the current project. */
export function resolveGlobalSettings(): GlobalSettings {
    if (globalCache && fingerprint(globalCache.settings.watch) === globalCache.fingerprint) return globalCache.settings
    const settings = runPiton(["config", "resolve", "--global"], "piton config resolve") as GlobalSettings
    globalCache = { settings, fingerprint: fingerprint(settings.watch) }
    return settings
}

/** Forgets cached results, for tests that change files faster than the file system's timestamps. */
export function clearSettingsCache(): void {
    cache.clear()
    globalCache = undefined
}

/** The folder piton's tools read in a repository or parent folder; a repository's also holds workflow artifacts. */
export const PITON_DIR = ".piton"

/** A level's configuration file of one sharing: `config.toml`, or `config.local.toml` for this machine's values. */
export function configFileName(sharing: Sharing): string {
    switch (sharing) {
        case "shared":
            return "config.toml"
        case "local":
            return "config.local.toml"
    }
}

/** A repository's configuration file, relative to its root, for messages and Git paths. */
export function repositoryConfigFile(sharing: Sharing): string {
    return `${PITON_DIR}/${configFileName(sharing)}`
}

/** The source checkout's configuration file: where setup writes settings. */
export function projectConfigPath(settings: ResolvedSettings, sharing: Sharing): string {
    return path.join(settings.source, repositoryConfigFile(sharing))
}

/** The source checkout's `mcp.json`, or `mcp.local.json`: MCP servers stay JSON, the format other harnesses read. */
export function projectMcpPath(settings: ResolvedSettings, sharing: Sharing): string {
    switch (sharing) {
        case "shared":
            return path.join(settings.source, PITON_DIR, "mcp.json")
        case "local":
            return path.join(settings.source, PITON_DIR, "mcp.local.json")
    }
}

/**
 * The repository's configuration file with `changes` applied (dotted keys as in the file; `null` removes a key; an
 * object becomes a table), without writing it: `piton config set --dry-run`, which keeps the file's comments and layout
 * and refuses a result the resolver wouldn't accept. `content` is `null` when nothing changes. The caller writes the
 * file (a protected one goes through the daemon).
 */
export function plannedConfigEdit(
    cwd: string,
    changes: Record<string, unknown>,
    sharing: Sharing,
): { path: string; content: string | null } {
    const args = ["config", "set", JSON.stringify(changes), "--changes", "--dry-run", "--workspace", path.resolve(cwd)]
    if (sharing === "local") args.push("--local")
    const output = runPiton(args, "piton config set") as { path?: unknown; content?: unknown }
    if (typeof output.path !== "string" || (typeof output.content !== "string" && output.content !== null)) {
        throw new Error("piton config set printed an unexpected result")
    }
    return { path: output.path, content: output.content }
}

/**
 * `value` checked as `table` of a `config.toml` (keys as the file has them) by piton's own schema and checks, without a
 * file: `piton config validate`. Returns the value as the file would hold it; throws piton's message, which names the
 * key at fault. What setup checks before changing anything at a provider, so the rules have one implementation.
 */
export function validateTable(role: "tracker" | "forge", value: unknown): unknown {
    const table = role === "tracker" ? "workflows.tracker" : "forge"
    const output = runPiton(["config", "validate", table, JSON.stringify(value)], "piton config validate") as {
        ok?: unknown
    }
    if (!("ok" in output)) throw new Error("piton config validate printed an unexpected result")
    return output.ok
}

/** `mcp_server` -> `mcpServer`. */
function camel(name: string): string {
    return name.replace(/_([a-z0-9])/g, (_, c: string) => c.toUpperCase())
}

/** `mcpServer` -> `mcp_server`. */
function snake(name: string): string {
    return name.replace(/[A-Z]/g, (c) => `_${c.toLowerCase()}`)
}

/**
 * Whether the keys of the map at `at` (camelCase names from the root, `*` for a data key) are data, copied as they are:
 * label keys like `pi-workflows` are names, not schema.
 */
export type DataKeys = (at: readonly string[]) => boolean

/** A value from the file with its schema keys in camelCase. */
export function camelKeys(value: unknown, data: DataKeys = () => false): unknown {
    return translate(value, camel, data, [])
}

/** A value with its schema keys in snake_case, for the file. */
export function snakeKeys(value: unknown, data: DataKeys = () => false): unknown {
    return translate(value, snake, data, [])
}

function translate(value: unknown, rename: (name: string) => string, data: DataKeys, at: string[]): unknown {
    if (Array.isArray(value)) return value.map((item) => translate(item, rename, data, at))
    if (!value || typeof value !== "object") return value
    const keys = data(at)
    return Object.fromEntries(
        Object.entries(value).map(([key, inner]) => [
            keys ? key : rename(key),
            translate(inner, rename, data, [...at, keys ? "*" : camel(key)]),
        ]),
    )
}

function runResolve(args: string[]): ResolvedSettings {
    return runPiton(args, "piton config resolve") as ResolvedSettings
}

/**
 * The longest a synchronous `piton` call may block pi's process. The binary answers from files and, in a session, one
 * request to the daemon, which it gives up on after 10 s; this is the backstop above that, so a stuck call fails with a
 * reason instead of freezing pi (or a test whose fake daemon lives in this process) forever.
 */
export const PITON_TIMEOUT_MS = 20_000

/** A synchronous `piton` call that failed: its stderr and stdout when it ran, and whether it was stopped at the cap. */
export type PitonFailure = NodeJS.ErrnoException & { stdout?: string; stderr?: string; status?: number }

/**
 * Runs `piton <args>` synchronously for its stdout, stopped after {@link PITON_TIMEOUT_MS}: every synchronous call of
 * the binary goes through here. Throws a {@link PitonFailure}; a stopped call throws one whose message says so.
 */
export function runPitonSync(args: string[], command: string): string {
    try {
        return execFileSync(pitonBinary(), args, {
            encoding: "utf-8",
            stdio: ["ignore", "pipe", "pipe"],
            maxBuffer: 16 * 1024 * 1024,
            timeout: PITON_TIMEOUT_MS,
            killSignal: "SIGKILL",
        })
    } catch (error) {
        const failure = error as PitonFailure & { signal?: string }
        if (failure.code === "ETIMEDOUT" || failure.signal === "SIGKILL") {
            const stopped: PitonFailure = new Error(
                `${command} didn't finish within ${PITON_TIMEOUT_MS / 1000} s and was stopped`,
            )
            stopped.code = "ETIMEDOUT"
            throw stopped
        }
        throw failure
    }
}

/** {@link runPitonSync} without blocking: the same limit, the same failures. */
export function runPitonAsync(args: string[], command: string): Promise<string> {
    return new Promise((resolve, reject) => {
        execFile(
            pitonBinary(),
            args,
            { encoding: "utf-8", maxBuffer: 16 * 1024 * 1024, timeout: PITON_TIMEOUT_MS, killSignal: "SIGKILL" },
            (error, stdout, stderr) => {
                if (!error) return resolve(stdout)
                const failure = error as PitonFailure & { killed?: boolean; signal?: string }
                if (failure.killed || failure.signal === "SIGKILL") {
                    const stopped: PitonFailure = new Error(
                        `${command} didn't finish within ${PITON_TIMEOUT_MS / 1000} s and was stopped`,
                    )
                    stopped.code = "ETIMEDOUT"
                    return reject(stopped)
                }
                reject(Object.assign(failure, { stdout, stderr }))
            },
        )
    })
}

/** The output of a call that failed, when it printed a JSON answer (an `{error}`); otherwise why it failed. */
function pitonOutput(failure: PitonFailure, command: string): string {
    if (failure.code === "ETIMEDOUT") throw new Error(failure.message)
    if (failure.code === "ENOENT") {
        throw new Error(
            `piton's configuration can't be read: ${JSON.stringify(pitonBinary())} wasn't found (install piton, or set ${BIN_ENV})`,
        )
    }
    if (typeof failure.stdout === "string" && failure.stdout.trim().length > 0) return failure.stdout
    throw new Error(`${command} failed: ${failure.stderr?.trim() || failure.message}`)
}

/** Runs the binary for one JSON result; throws its error (an `{error}` result, or a failure to run it). */
function runPiton(args: string[], command: string): unknown {
    let stdout: string
    try {
        stdout = runPitonSync(args, command)
    } catch (error) {
        stdout = pitonOutput(error as PitonFailure, command)
    }
    return parseOutput(stdout, command)
}

/** One JSON result of the binary in the format this client understands; throws an `{error}` result's message. */
function parseOutput(stdout: string, command: string): unknown {
    let parsed: unknown
    try {
        parsed = JSON.parse(stdout)
    } catch {
        throw new Error(`${command} printed invalid JSON`)
    }
    const output = parsed as { format?: unknown } & Partial<ResolveError>
    if (output.format !== RESOLVE_FORMAT) {
        throw new Error(
            `${command} printed format ${JSON.stringify(output.format)}; this pi package understands ${RESOLVE_FORMAT} (update piton and the pi package together)`,
        )
    }
    if (output.error) throw new Error(output.error.message)
    return output
}

/** Existence, size, and modification time of every watched path. */
function fingerprint(paths: readonly string[]): string {
    return paths
        .map((file) => {
            try {
                const stat = fs.statSync(file, { bigint: true })
                return `${stat.ino}:${stat.size}:${stat.mtimeNs}`
            } catch (error) {
                const code = (error as NodeJS.ErrnoException).code
                if (code === "ENOENT" || code === "ENOTDIR") return "-"
                return `!${code}`
            }
        })
        .join("|")
}
