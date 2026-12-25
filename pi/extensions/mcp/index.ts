/** Native MCP composition: Pi owns connections, authentication, discovery, results, and shutdown. */
import {
    createMcpExtension,
    type ExtensionAPI,
    type ExtensionCommandContext,
    type ExtensionContext,
    type McpExtensionOptions,
    type RegisteredCommand,
    type ToolDefinition,
} from "@earendil-works/pi-coding-agent"

import {
    isMcpRecord,
    MCP_TOOL_CATALOG_EVENT,
    MCP_TOOL_DECORATORS_EVENT,
    readMcpConfiguration,
    type McpServerTransport,
    type McpToolDecorator,
    type McpToolDecorators,
    type McpToolMetadata,
} from "../__lib/mcp.js"
import { channel, reportDialogClosed, reportMcpServers } from "../__lib/agent.js"
import { LIFT_GRANTED_EVENT, type LiftGranted } from "../__lib/lift.js"
import { MCP_ACTION_COMMAND, mcpCommandContext, startMcpAction, type CommandQuestions, type Notify } from "./actions.js"
import { changeReporter } from "./changes.js"
import { createMcpRecovery, type McpRecoveryOptions, type McpServer } from "./recovery.js"

export default function (pi: ExtensionAPI) {
    return registerNativeMcp(pi)
}

export type NativeMcpOptions = Omit<McpExtensionOptions, "loadConfig"> & {
    /** For tests: the schedule, and where the states go instead of the daemon. */
    recovery?: Partial<Pick<McpRecoveryOptions, "delaysMs" | "promptIntervalMs" | "report">>
    /** For tests: hears a question of pi's that closed without an answer, instead of the daemon. */
    dialogClosed?: (title: string) => void
}

function reportClosed(title: string): void {
    const session = channel()
    if (session.kind === "session") reportDialogClosed(session, title).catch(() => {})
}

export function registerNativeMcp(
    pi: ExtensionAPI,
    { recovery: recoveryOptions, dialogClosed = reportClosed, ...options }: NativeMcpOptions = {},
) {
    const catalog = new Map<string, McpToolMetadata>()
    const ownedServers = new Map<string, McpServer>()
    let autoEnableCodemode: boolean | undefined
    const publish = () => pi.events.emit(MCP_TOOL_CATALOG_EVENT, new Map(catalog))
    // The session's UI, for notices outside a hook (a lift granted on pi's stream).
    let notify: ((message: string) => void) | undefined
    let sessionContext: ExtensionContext | undefined
    // pi's own `/mcp`, which recovery runs.
    let mcpCommand: RegisteredCommand["handler"] | undefined

    /** In a Piton session, each question is named on pi's stream just before it, where only the daemon reads it. */
    const questionsIn = (ctx: ExtensionContext): CommandQuestions => ({
        asking(title) {
            if (channel().kind === "session") ctx.ui.setStatus("piton:command_dialog", title)
        },
        closed: dialogClosed,
    })

    /** Runs pi's `/mcp` outside a user's command, returning what it reports; `show` hears it as it comes. */
    const runMcpCommand = async (args: string, cancel?: AbortSignal, show?: Notify): Promise<string> => {
        if (!mcpCommand || !sessionContext) throw new Error("The session's /mcp command isn't available")
        const notices: string[] = []
        const notice: Notify = (text, type) => {
            notices.push(text)
            show?.(text, type)
        }
        const context = mcpCommandContext(sessionContext, notice, questionsIn(sessionContext), cancel)
        await mcpCommand(args, context as ExtensionCommandContext)
        return notices.join("\n")
    }

    const recovery = createMcpRecovery({
        runCommand: runMcpCommand,
        servers: () => ownedServers,
        onRecovered: (server) => {
            if (sessionContext?.hasUI) sessionContext.ui.notify(`Reconnected to MCP server "${server}".`, "info")
        },
        report: (servers) => {
            const session = channel()
            // A failed report changes nothing for the session.
            if (session.kind === "session") reportMcpServers(session, servers).catch(() => {})
        },
        ...recoveryOptions,
    })

    pi.on("session_start", (_event, ctx) => {
        sessionContext = ctx
        notify = ctx.hasUI ? (message) => ctx.ui.notify(message, "warning") : undefined
        catalog.clear()
        publish()
        for (const name of ownedServers.keys()) pi.unregisterMcpServer(name)
        ownedServers.clear()
        const configured = readMcpConfiguration(ctx.cwd, ctx.isProjectTrusted())
        autoEnableCodemode = configured.autoEnableCodemode
        for (const { name, config, origin } of configured.servers) {
            if (!isMcpRecord(config)) throw new Error(`Invalid MCP registration ${JSON.stringify(name)}`)
            // Turned off: an entry may say only that, such as `{"piton": {"enabled": false}}` over the built-in server.
            if (config.enabled === false) continue
            // Native registration validates the remaining fields; references stay unresolved here.
            if (typeof config.command === "string") pi.registerMcpServer(name, { ...config, command: config.command })
            else if (typeof config.url === "string") pi.registerMcpServer(name, { ...config, url: config.url })
            else throw new Error(`MCP registration ${JSON.stringify(name)} needs command or url`)
            const auth = isMcpRecord(config.auth) ? config.auth.provider : undefined
            ownedServers.set(name, {
                place: typeof config.command === "string" ? "local" : "remote",
                ...(origin.kind === "file" ? { file: origin.path } : {}),
                ...(typeof auth === "string" ? { provider: auth } : {}),
                registration: { kind: "on" },
            })
        }
        // Also with no server left: the report then clears what the conversation says about one turned off since.
        recovery.start()
    })

    const startAction = (args: string, show?: Notify) =>
        startMcpAction(args, {
            pi,
            servers: ownedServers,
            runCommand: (command, cancel) => runMcpCommand(command, cancel, show),
            changed: recovery.refresh,
        })
    pi.registerCommand(MCP_ACTION_COMMAND, {
        description: "Piton: reconnect, sign in to, or turn off an MCP server (the daemon sends it)",
        handler: async (args) => startAction(args),
    })

    // A prompt may need the server now. A script that calls its tools waits for the attempt, so the prompt doesn't.
    pi.on("before_agent_start", () => recovery.checkNow())

    // A live lift widened pi's sandbox (#408) for a block in a process pi started: a stdio server is pi's child and kept
    // the sandbox it started with, so the servers this extension registered start again to inherit the grant. Others are
    // named in a notice. A grant for pi's own process restarts nothing.
    const disposeLifts = pi.events.on(LIFT_GRANTED_EVENT, (data) => {
        if (!(data as LiftGranted).forChild) return
        const restarted: string[] = []
        const others: string[] = []
        for (const server of pi.getMcpServers()) {
            if (!("command" in server.config)) continue
            if (!ownedServers.has(server.name)) {
                others.push(server.name)
                continue
            }
            const config = { ...server.config }
            pi.unregisterMcpServer(server.name)
            pi.registerMcpServer(server.name, config)
            restarted.push(server.name)
        }
        if (restarted.length > 0) recovery.start()
        if (others.length > 0)
            notify?.(
                `pi's sandbox was widened. ${others.join(", ")} started before it: restart with /mcp reconnect <name> to use it.`,
            )
        return restarted
    })

    pi.on("session_shutdown", () => {
        recovery.stop()
        sessionContext = undefined
        catalog.clear()
        publish()
        disposeLifts()
    })

    const transportFor = (server: string): McpServerTransport => {
        const config = pi.getMcpServers().find((entry) => entry.name === server)?.config
        if (!config) throw new Error(`Missing configuration for native MCP server ${JSON.stringify(server)}`)
        // pi's validated configuration is either a Streamable HTTP server (`url`) or a stdio one (`command`).
        return "url" in config ? { type: "streamable-http", url: config.url } : { type: "stdio" }
    }

    const registerTool = (native: ToolDefinition) => {
        if (!native.name.startsWith("mcp__")) {
            pi.registerTool(native)
            return
        }
        if (native.exposure === "hidden") {
            catalog.delete(native.name)
            publish()
            pi.registerTool(native)
            return
        }
        // Pi 1.5.2 supplies the original server/tool in its label. Never split its
        // model-facing name: that name may be normalized, truncated, or hashed.
        const separator = native.label.indexOf("/")
        if (separator < 1) throw new Error("Native MCP registration is missing its original server/tool label")
        const metadata: McpToolMetadata = {
            serverName: native.label.slice(0, separator),
            serverToolName: native.label.slice(separator + 1),
            inputSchema: structuredClone(native.parameters as Record<string, unknown>),
            ...(native.annotations ? { annotations: { ...native.annotations } } : {}),
        }
        const transport = transportFor(metadata.serverName)
        // The extension's own decorator first: a write reports itself to piton's daemon (`changes.ts`).
        const decorators: McpToolDecorator[] = [changeReporter()]
        pi.events.emit(MCP_TOOL_DECORATORS_EVENT, {
            use: (decorate) => decorators.push(decorate),
        } satisfies McpToolDecorators)
        const definition = decorators.reduce((tool, decorate) => decorate(tool, metadata, transport), native)
        if (definition.name !== native.name) throw new Error("MCP decorators must preserve tool names")
        catalog.set(native.name, metadata)
        publish()
        pi.registerTool(definition)
    }

    const registerCommand: ExtensionAPI["registerCommand"] = (name, command) => {
        if (name !== "mcp") {
            pi.registerCommand(name, command)
            return
        }
        const { handler } = command
        mcpCommand = handler
        pi.registerCommand(name, {
            ...command,
            // The user's own `/mcp` may change a server: the apps hear it at once.
            handler: async (args, ctx) => {
                const inTerminal = ctx.mode === "tui"
                const notify: Notify = (text, type) => ctx.ui.notify(text, type)
                const [action, name = ""] = args.trim().split(/\s+/)
                if (!inTerminal && action === "login" && ownedServers.has(name)) {
                    // The same sign-in as the widget's: turning the server off ends it, and nothing waits behind it.
                    startAction(`sign_in ${name}`, notify)
                    return
                }
                const running = handler(args, inTerminal ? ctx : mcpCommandContext(ctx, notify, questionsIn(ctx)))
                if (!inTerminal && action === "login") {
                    // pi picks the server, and may ask which: the user's messages don't wait for the sign-in either.
                    void Promise.resolve(running)
                        .catch((error: unknown) => notify(`Sign-in failed: ${String(error)}`, "error"))
                        .finally(recovery.refresh)
                    return
                }
                await running
                recovery.refresh()
            },
        })
    }

    return createMcpExtension({
        // In a Piton session the client opens a sign-in's page, on the user's device: pi's own `open` is blocked in the
        // sandbox, and outside it opens on the daemon's Mac, wherever the user is.
        ...(channel().kind === "session" ? { openUrl: () => {} } : {}),
        ...options,
        // The adapter owns file discovery. Native Pi consumes extension registrations only.
        loadConfig: () => ({ servers: [], errors: [], autoEnableCodemode }),
    })(
        new Proxy(pi, {
            get(target, property, receiver) {
                switch (property) {
                    case "registerTool":
                        return registerTool
                    case "registerCommand":
                        return registerCommand
                    default:
                        return Reflect.get(target, property, receiver)
                }
            },
        }),
    )
}
