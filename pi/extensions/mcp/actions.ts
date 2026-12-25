/**
 * What the user does to an MCP server from the apps: the daemon sends pi `/piton-mcp <action> <server>`
 * (`cli/src/session/mcp_servers.rs`), and this runs it. Reconnecting and signing in are pi's own `/mcp`; turning a
 * server off unregisters it for the session, which no file hears about.
 */

import type { ExtensionAPI, ExtensionContext } from "@earendil-works/pi-coding-agent"

import { type Field, type Form, type FormOutcome, type Given, LONE_TEXT } from "../__lib/form.js"
import type { McpServer } from "./recovery.js"

export const MCP_ACTION_COMMAND = "piton-mcp"

/** Shows a notice, as pi's `ui.notify` does. */
export type Notify = (text: string, type?: "info" | "warning" | "error") => void

/** How a command's questions reach the user. */
export type CommandQuestions =
    /** As forms of piton's daemon. Aborting the signal withdraws one. */
    | { kind: "forms"; ask: (form: Form, signal: AbortSignal) => Promise<FormOutcome> }
    /** As pi's own dialogs, outside a session of the daemon's. */
    | { kind: "dialogs" }

/** The daemon's words for the actions (`Action` in `cli/src/session/mcp_servers.rs`). */
type McpAction = "reconnect" | "sign_in" | "turn_off" | "turn_on"

export interface McpActionsOptions {
    pi: Pick<ExtensionAPI, "getMcpServers" | "registerMcpServer" | "unregisterMcpServer">
    servers: ReadonlyMap<string, McpServer>
    /** Runs pi's `/mcp` command with `args` and returns what it reported; `cancel` ends a question it asks. */
    runCommand: (args: string, cancel?: AbortSignal) => Promise<string>
    /** The servers changed: their states are read and reported again. */
    changed: () => void
}

function parseAction(word: string | undefined): McpAction | undefined {
    switch (word) {
        case "reconnect":
        case "sign_in":
        case "turn_off":
        case "turn_on":
            return word
        default:
            return undefined
    }
}

/**
 * Starts an action and returns: pi holds the user's next messages until a command's handler ends, and a sign-in or a
 * server that doesn't answer can take a minute or more. How it ends shows in the server's state.
 */
export function startMcpAction(args: string, options: McpActionsOptions): void {
    const [word, name = ""] = args.trim().split(/\s+/)
    const action = parseAction(word)
    const server = options.servers.get(name)
    if (!action || !server) return
    void runAction(action, name, server, options)
        .catch(() => {})
        .finally(options.changed)
    // Once pi has started on it, so its state says it's connecting.
    setImmediate(options.changed)
}

async function runAction(
    action: McpAction,
    name: string,
    server: McpServer,
    options: McpActionsOptions,
): Promise<void> {
    const { pi, runCommand } = options
    switch (action) {
        case "reconnect":
            await runCommand(`reconnect ${name}`)
            return
        case "sign_in": {
            server.signIn?.abort()
            const signIn = new AbortController()
            server.signIn = signIn
            server.signInError = undefined
            const said = await runCommand(`login ${name}`, signIn.signal)
            // Another one took its place.
            if (server.signIn !== signIn) return
            server.signIn = undefined
            // pi says how it ended in words alone; the state says whether it worked.
            server.signInError = /^Sign-in failed: (.+)/m.exec(said)?.[1]
            return
        }
        case "turn_off": {
            const config = pi.getMcpServers().find((registered) => registered.name === name)?.config
            if (!config || server.registration.kind === "off") return
            server.registration = { kind: "off", config }
            server.signIn?.abort()
            server.signIn = undefined
            pi.unregisterMcpServer(name)
            return
        }
        case "turn_on": {
            if (server.registration.kind === "on") return
            const { config } = server.registration
            server.registration = { kind: "on" }
            pi.registerMcpServer(name, config)
            return
        }
    }
}

/**
 * A context for pi's `/mcp` outside a terminal. pi announces a sign-in page's address in a notice and then asks for the
 * redirected address: as a form, the question has the page as its link. It's withdrawn when the sign-in ends without an
 * answer (the browser completed it, it failed, or `cancel` ended it), and it answers `undefined` then, as pi's dialogs do.
 */
export function mcpCommandContext<C extends ExtensionContext>(
    context: C,
    notify: Notify,
    questions: CommandQuestions,
    cancel?: AbortSignal,
): C {
    const shown = context.ui
    let page: string | undefined
    const until = (signal: AbortSignal | undefined) =>
        AbortSignal.any([signal, cancel].filter((one) => one !== undefined))
    /** The value of the form's one field; undefined without an answer. */
    const ask = async (
        forms: Extract<CommandQuestions, { kind: "forms" }>,
        form: Pick<Form, "title" | "link">,
        field: Field,
        signal: AbortSignal,
    ): Promise<Given | undefined> => {
        try {
            const outcome = await forms.ask({ ...form, asker: "extension", fields: [field], dismiss: "Cancel" }, signal)
            return outcome.kind === "answered" ? outcome.fields[field.id] : undefined
        } catch (error) {
            if (signal.aborted) return undefined
            throw error
        }
    }
    const input: typeof shown.input = async (title, placeholder, options) => {
        const signal = until(options?.signal)
        if (questions.kind === "dialogs") return shown.input(title, placeholder, { ...options, signal })
        const field: Field = { id: LONE_TEXT, kind: "text", placeholder, required: true }
        const given = await ask(questions, { title, link: page }, field, signal)
        return typeof given === "string" ? given : undefined
    }
    const select: typeof shown.select = async (title, choices, options) => {
        const signal = until(options?.signal)
        if (questions.kind === "dialogs") return shown.select(title, choices, { ...options, signal })
        const field: Field = { id: "choice", kind: "choice", options: choices.map((id) => ({ id, label: id })) }
        const given = await ask(questions, { title }, field, signal)
        return choices.find((choice) => typeof given === "object" && "option" in given && given.option === choice)
    }
    const ui = Object.create(shown, {
        notify: {
            value: (text: string, type?: "info" | "warning" | "error") => {
                page = /https?:\/\/\S+/.exec(text)?.[0] ?? page
                notify(text, type)
            },
        },
        input: { value: input },
        select: { value: select },
    })
    // Never "tui", where `/mcp` opens its manager instead of reporting.
    return Object.create(context, { ui: { value: ui }, mode: { value: "rpc" } })
}
