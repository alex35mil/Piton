/**
 * Processes Extension
 *
 * `stop_process`: the agent stops a process one of its commands left running. In a sandboxed session every command has a
 * sandbox of its own, so `kill` from a later one is refused; piton's daemon, which follows what each command started,
 * stops it instead (`cli/src/processes/`), for this session's commands only. In a host session `kill` works and the
 * tool isn't registered; nor is it outside a session piton's daemon launched.
 */

import type { ExtensionAPI } from "@earendil-works/pi-coding-agent"
import { Type } from "typebox"

import {
    channel,
    sessionFacts,
    stopProcess,
    type ProcessStopOutcome,
    type SessionChannel,
    type SessionRuntime,
} from "../__lib/agent.js"

export const STOP_PROCESS_TOOL = "stop_process"

export function registerStopProcessTool(
    pi: Pick<ExtensionAPI, "registerTool">,
    session: SessionChannel,
    stop: typeof stopProcess = stopProcess,
): void {
    pi.registerTool({
        name: STOP_PROCESS_TOOL,
        label: "stop process",
        description:
            "Stop a process one of this session's bash commands left running (a background server, a hung test), with everything that command started. `kill` can't reach it: each command runs in its own sandbox. Takes a pid from that command's result or from `pgrep`. A command that times out or is stopped needs none of this: its processes already ended with it.",
        parameters: Type.Object({
            pid: Type.Integer({ minimum: 2, description: "The process's pid" }),
        }),
        async execute(_id, params, signal) {
            const outcome: ProcessStopOutcome = await stop(session, params.pid, signal)
            switch (outcome.kind) {
                case "stopped":
                    return {
                        content: [{ type: "text" as const, text: `Stopped ${outcome.stopped}.` }],
                        details: outcome,
                    }
                case "refused":
                    throw new Error(outcome.message)
            }
        },
    })
}

export default async function processes(
    pi: ExtensionAPI,
    env: NodeJS.ProcessEnv = process.env,
    runtime: (session: SessionChannel) => Promise<SessionRuntime> = async (session) =>
        (await sessionFacts(session)).runtime,
): Promise<void> {
    const session = channel(env)
    switch (session.kind) {
        case "noSession":
            return
        case "session":
            break
    }
    switch (await runtime(session)) {
        case "host":
            return
        case "sandbox":
            registerStopProcessTool(pi, session)
    }
}
