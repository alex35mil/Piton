/**
 * What the user does to an MCP server from the apps: the daemon sends pi `/piton-mcp <action> <server>`
 * (`cli/src/session/mcp_servers.rs`), and this runs it. Reconnecting and signing in are pi's own `/mcp`; turning a
 * server off unregisters it for the session, which no file hears about.
 */

import type { ExtensionAPI, ExtensionContext } from "@earendil-works/pi-coding-agent"

import type { McpServer } from "./recovery.js"

export const MCP_ACTION_COMMAND = "piton-mcp"

/** Shows a notice, as pi's `ui.notify` does. */
export type Notify = (text: string, type?: "info" | "warning" | "error") => void

/** What happens to the questions a command asks. */
export interface CommandQuestions {
    /** It's about to be asked: it's the command's, not a run's, though the command may have ended. */
    asking: (title: string) => void
    /** pi dropped it without an answer. */
    closed: (title: string) => void
}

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
 * redirected address, but the apps show only the question: its title gets the address. When the sign-in ends without an
 * answer (the browser completed it, it failed, or `cancel` ended it), pi drops the question without telling its clients:
 * `questions` hears it, and each question before it's asked.
 */
export function mcpCommandContext<C extends ExtensionContext>(
    context: C,
    notify: Notify,
    questions: CommandQuestions,
    cancel?: AbortSignal,
): C {
    const shown = context.ui
    let page: string | undefined
    const input: typeof shown.input = async (title, placeholder, options) => {
        const asked = page ? `${title}\n${page}` : title
        const signal = AbortSignal.any([options?.signal, cancel].filter((one) => one !== undefined))
        questions.asking(asked)
        const answer = await shown.input(asked, placeholder, { ...options, signal })
        if (signal.aborted) questions.closed(asked)
        return answer
    }
    const select: typeof shown.select = (title, choices, options) => {
        questions.asking(title)
        return shown.select(title, choices, options)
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
