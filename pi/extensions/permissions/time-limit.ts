/**
 * How long a bash call of the agent's may run: the `timeout` it gave, else `[tools.bash] timeout` as piton resolves it
 * for the call's folder. The limit is the bash tool's own `timeout`, so pi (a host session) or piton's daemon (a
 * sandboxed one) enforces it, and a call from a codemode script has it too. The user's `!` commands never come here.
 */

import type { BashOperations } from "@earendil-works/pi-coding-agent"
import { Type } from "typebox"

import { resolveSettingsAsync, section } from "../__lib/settings.js"

/** One call's limit, and whose it is. */
export type CallLimit =
    | { kind: "agent"; seconds: number }
    | { kind: "default"; seconds: number; text: string }
    | { kind: "none" }

/** The bash tool's `timeout`: pi's own says there's no default. */
export const TimeoutSchema = Type.Number({
    description:
        "Time limit in seconds. Without it the default limit applies (10 minutes, unless the user configured another): " +
        "set it for a command that needs longer.",
})

/** The limit of a call in `cwd` with the agent's `timeout`, if it gave one. */
export async function callLimit(cwd: string, timeout: number | undefined): Promise<CallLimit> {
    if (timeout !== undefined) return { kind: "agent", seconds: timeout }
    const configured = section((await resolveSettingsAsync(cwd)).tools).bash.timeout
    switch (configured.kind) {
        case "after":
            return { kind: "default", seconds: configured.seconds, text: configured.text }
        case "never":
            return { kind: "none" }
    }
}

/** What the agent is told when the default limit ended its command: a slow command isn't a failed one. */
export function defaultLimitLine(text: string): string {
    return (
        `This was the default time limit (${text}, \`[tools.bash] timeout\` in Piton's config.toml), not a failure of the ` +
        "command. If it needs longer, run it again with `timeout` in seconds; if it was waiting for something that never " +
        "came, fix that first."
    )
}

/**
 * Runs a bash call under `limit`: `run` gets the seconds to pass on and `operations` to run it with. A command the
 * default limit ended fails with {@link defaultLimitLine} after pi's own message.
 */
export async function withLimit<T>(
    limit: CallLimit,
    operations: BashOperations,
    run: (timeout: number | undefined, operations: BashOperations) => Promise<T>,
): Promise<T> {
    switch (limit.kind) {
        case "agent":
            return run(limit.seconds, operations)
        case "none":
            return run(undefined, operations)
        case "default":
            break
    }
    let ended = false
    const watched: BashOperations = {
        async exec(command, cwd, options) {
            try {
                return await operations.exec(command, cwd, options)
            } catch (error) {
                // How bash operations report a timeout to pi's tool.
                ended = error instanceof Error && error.message.startsWith("timeout:")
                throw error
            }
        },
    }
    try {
        return await run(limit.seconds, watched)
    } catch (error) {
        if (!ended || !(error instanceof Error)) throw error
        throw new Error(`${error.message}\n\n${defaultLimitLine(limit.text)}`)
    }
}
