import { spawn } from "node:child_process"
import * as fs from "node:fs"
import * as os from "node:os"
import * as path from "node:path"
import { fileURLToPath } from "node:url"

import { parseReviewReport, renderReviewDocument } from "./findings.js"
import type { ReviewerLaunch } from "./model.js"
import { DESTINATION_ENV } from "./provider-guard.js"
import type { ReviewerSubagent } from "./subagent.js"

// The package's general extensions, from this file's place: `extensions/review/engine/`.
const EXTENSIONS_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..")
const RULES_EXTENSION_PATH = path.join(EXTENSIONS_ROOT, "rules/index.ts")
const PERMISSIONS_EXTENSION_PATH = path.join(EXTENSIONS_ROOT, "permissions/index.ts")
const PROVIDER_GUARD_PATH = fileURLToPath(new URL("./provider-guard.ts", import.meta.url))
const GIT_READ_EXTENSION_PATH = path.join(path.dirname(fileURLToPath(import.meta.url)), "git-read.ts")

/**
 * What the reviewer subprocess can use. Entity reviews read the trusted repository with Git too;
 * incoming-PR reviews keep file reads only.
 */
export type ReviewerToolset = "files" | "filesAndGit"

function reviewerTools(toolset: ReviewerToolset): { tools: string; extensions: string[] } {
    switch (toolset) {
        case "files":
            return { tools: "read,grep,find,ls", extensions: [] }
        case "filesAndGit":
            return { tools: "read,grep,find,ls,git_read", extensions: [GIT_READ_EXTENSION_PATH] }
    }
}

type ReviewStatus = "running" | "completed" | "failed"

/** A private reviewer session directory; `resume` continues its only session instead of starting one. */
export interface ReviewerSession {
    directory: string
    resume: boolean
}

export interface ReviewAgentRunOptions {
    launch: ReviewerLaunch
    cwd: string
    prompt: string
    session: ReviewerSession
    toolset: ReviewerToolset
    signal?: AbortSignal
    agentName: string
    progressLabel: string
    jsonlPath?: string
    /** Hears what the reviewer's pi writes, for its usage. */
    subagent?: ReviewerSubagent
    onUpdate?: (update: string) => void
}

export interface ReviewAgentRunResult {
    exitCode: number
    finalOutput: string
    stderr: string
    events: unknown[]
}

export async function runReviewAgent(options: ReviewAgentRunOptions): Promise<ReviewAgentRunResult> {
    const { launch } = options
    const tmpDir = await fs.promises.mkdtemp(path.join(os.tmpdir(), "pi-review-agent-"))
    const promptPath = path.join(tmpDir, "prompt.md")
    await fs.promises.writeFile(promptPath, options.prompt, { encoding: "utf-8", mode: 0o600 })

    const args = buildReviewerArgs(options.agentName, promptPath, launch, options.session, options.toolset)

    const invocation = getPiInvocation(args)
    // One prompt, so one run.
    const runStarted = Date.now()
    const child = spawn(invocation.command, invocation.args, {
        cwd: options.cwd,
        env: launch.kind === "extension" ? { ...process.env, [DESTINATION_ENV]: launch.destination } : process.env,
        stdio: ["ignore", "pipe", "pipe"],
    })
    const abort = () => child.kill("SIGTERM")
    options.signal?.addEventListener("abort", abort, { once: true })

    const events: unknown[] = []
    let stdoutBuffer = ""
    let stderr = ""
    let finalOutput = ""
    let currentActivity = "starting"
    const jsonl = options.jsonlPath
        ? fs.createWriteStream(options.jsonlPath, { encoding: "utf-8", mode: 0o600, flags: "a" })
        : undefined

    const publishUpdate = (status: ReviewStatus) => {
        options.onUpdate?.(formatReviewUpdate(options.progressLabel, status, currentActivity))
    }
    // When the answer that the reviewer is writing started.
    let answeringSince: number | undefined
    const handleEvent = (event: any) => {
        events.push(event)
        options.subagent?.wrote(runStarted, event)
        if (event?.type === "message_start" && event.message?.role === "assistant")
            answeringSince = event.message.timestamp
        if (event?.type === "message_end") answeringSince = undefined
        if (event?.type === "tool_execution_start") {
            currentActivity = formatToolActivity(event.toolName, event.args)
            publishUpdate("running")
        }
        const output = extractFinalOutput(event)
        if (output) finalOutput = output
    }

    publishUpdate("running")
    child.stdout.on("data", (chunk: Buffer) => {
        const text = chunk.toString("utf-8")
        jsonl?.write(text)
        stdoutBuffer += text
        const lines = stdoutBuffer.split("\n")
        stdoutBuffer = lines.pop() ?? ""
        for (const line of lines) {
            const trimmed = line.trim()
            if (!trimmed) continue
            try {
                handleEvent(JSON.parse(trimmed))
            } catch {
                events.push({ type: "unparseable", line: trimmed })
            }
        }
    })
    child.stderr.on("data", (chunk: Buffer) => {
        stderr += chunk.toString("utf-8")
    })

    const exitCode = await new Promise<number>((resolve) => {
        child.on("close", (code) => resolve(code ?? 1))
        child.on("error", () => resolve(1))
    })

    if (stdoutBuffer.trim()) {
        if (jsonl) jsonl.write(stdoutBuffer.endsWith("\n") ? stdoutBuffer : `${stdoutBuffer}\n`)
        try {
            handleEvent(JSON.parse(stdoutBuffer.trim()))
        } catch {
            events.push({ type: "unparseable", line: stdoutBuffer.trim() })
        }
    }

    // One that's stopped while it answers saves the answer with its usage, and writes nothing about it.
    if (answeringSince !== undefined) {
        const message = answerSince(options.session.directory, answeringSince)
        if (message) options.subagent?.wrote(runStarted, { type: "message_end", message })
    }

    if (jsonl) {
        jsonl.end()
        await new Promise<void>((resolve) => jsonl.on("finish", () => resolve()))
    }
    options.signal?.removeEventListener("abort", abort)
    await fs.promises.rm(tmpDir, { recursive: true, force: true })
    currentActivity = exitCode === 0 ? "completed" : `failed with exit code ${exitCode}`
    publishUpdate(exitCode === 0 ? "completed" : "failed")

    return { exitCode, finalOutput, stderr, events }
}

/** The newest answer in the private session's file that started at `since` or later, if the reviewer saved one. */
function answerSince(directory: string, since: number): unknown {
    try {
        const file = fs.readdirSync(directory).find((name) => name.endsWith(".jsonl"))
        if (!file) return undefined
        const entries = fs.readFileSync(path.join(directory, file), "utf-8").trim().split("\n")
        const messages = entries.map((line) => JSON.parse(line).message)
        return messages.reverse().find((message) => message?.role === "assistant" && message.timestamp >= since)
    } catch {
        // Its usage goes uncounted.
        return undefined
    }
}

export function renderReviewTranscript(events: unknown[]): string {
    const lines = ["# Review agent transcript", ""]
    for (const event of events as any[]) {
        if (event?.type === "tool_execution_start") {
            lines.push(`- tool: ${event.toolName} ${JSON.stringify(event.args ?? {})}`)
        } else if (event?.type === "message_end") {
            const text = messageText(event.message)
            if (!text) continue
            try {
                lines.push(`\n## Assistant\n\n${renderReviewDocument(parseReviewReport(text))}`)
            } catch {
                lines.push("\n## Assistant\n\nInvalid structured review output omitted; see agent.jsonl.\n")
            }
        }
    }
    return lines.join("\n")
}

export function buildReviewerArgs(
    agentName: string,
    promptPath: string,
    launch: ReviewerLaunch,
    session: ReviewerSession,
    toolset: ReviewerToolset,
): string[] {
    const { tools, extensions } = reviewerTools(toolset)
    const args = [
        "--mode",
        "json",
        "--session-dir",
        session.directory,
        ...(session.resume ? ["--continue"] : []),
        "--offline",
        launch.projectTrusted ? "--approve" : "--no-approve",
        "--no-extensions",
        "--extension",
        RULES_EXTENSION_PATH,
        "--extension",
        PERMISSIONS_EXTENSION_PATH,
        ...extensions.flatMap((extension) => ["--extension", extension]),
        "--no-skills",
        "--no-prompt-templates",
        "--tools",
        tools,
        "--name",
        agentName,
    ]
    switch (launch.kind) {
        case "standard":
            break
        case "extension":
            args.push("--extension", launch.extensionPath, "--extension", PROVIDER_GUARD_PATH)
            break
    }
    const model = launch.thinking === undefined ? launch.model : `${launch.model}:${launch.thinking}`
    args.push("--provider", launch.provider, "--model", model)
    args.push(`@${promptPath}`)
    return args
}

function getPiInvocation(args: string[]): { command: string; args: string[] } {
    const currentScript = process.argv[1]
    if (currentScript && fs.existsSync(currentScript)) {
        return { command: process.execPath, args: [currentScript, ...args] }
    }
    return { command: "pi", args }
}

function formatReviewUpdate(label: string, status: ReviewStatus, activity: string): string {
    return [`${label}: ${status}`, `Current: ${activity}`].join("\n")
}

function formatToolActivity(toolName: string | undefined, args: unknown): string {
    const input = args && typeof args === "object" && !Array.isArray(args) ? (args as Record<string, unknown>) : {}
    const target =
        typeof input.path === "string"
            ? input.path
            : typeof input.file_path === "string"
              ? input.file_path
              : typeof input.pattern === "string"
                ? input.pattern
                : ""
    return target ? `${toolName ?? "tool"} ${target}` : (toolName ?? "tool")
}

function extractFinalOutput(event: any): string {
    if (event?.type === "agent_end" && Array.isArray(event.messages)) {
        for (let i = event.messages.length - 1; i >= 0; i--) {
            const text = messageText(event.messages[i])
            if (text) return text
        }
    }
    if (event?.type === "message_update" || event?.type === "message_end") return messageText(event.message)
    return ""
}

function messageText(message: any): string {
    if (message?.role !== "assistant" || !Array.isArray(message.content)) return ""
    return message.content
        .filter((part: any) => part?.type === "text" && typeof part.text === "string")
        .map((part: any) => part.text)
        .join("\n")
        .trim()
}
