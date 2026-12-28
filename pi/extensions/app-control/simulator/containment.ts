/**
 * The sandbox of a Simulator's apps. macOS starts them outside the session's, with the user's access, so each gets one of
 * its own (`native/contain.m` applies it) that closes what a session's does, or more: app control never gives an agent more
 * access than its session has.
 */

import { type Channel, sessionFacts } from "../../__lib/agent.js"
import { runPitonAsync } from "../../__lib/settings.js"

/** What this session's own sandbox adds to the profile. */
export interface SessionLimits {
    /** Open only when the session may connect anywhere: with any port or host closed to it, an app connects to none. */
    network: "open" | "closed"
    /** Listening on TCP. */
    listening: "open" | "closed"
    closedToReading: { kind: "subpath" | "literal" | "prefix"; path: string }[]
}

const NONE: SessionLimits = { network: "open", listening: "open", closedToReading: [] }

/** The part of `piton sandbox show` that's read here. */
interface ShownSandbox {
    policy: {
        network: { kind: string; grants?: { effect: string }[] }
        listen: { kind: string }
        rules: { effect: string; access: string[]; target: { kind: string; path?: string } }[]
    }
}

export function limitsOf({ policy }: ShownSandbox): SessionLimits {
    const { network, listen } = policy
    // Everything but these is closed, a kind this doesn't know too.
    const anywhere =
        network.kind === "open" ||
        (network.kind === "direct" && (network.grants ?? []).every(({ effect }) => effect === "allow"))
    return {
        network: anywhere ? "open" : "closed",
        listening: listen.kind === "open" ? "open" : "closed",
        closedToReading: policy.rules.flatMap(({ effect, access, target }) => {
            if (effect !== "deny" || !access.includes("read") || target.path === undefined) return []
            switch (target.kind) {
                case "subpath":
                case "literal":
                case "prefix":
                    return [{ kind: target.kind, path: target.path }]
                default:
                    // Protected files, Git's, and fnox's: under home folders, which are closed whole.
                    return []
            }
        }),
    }
}

/** The limits of the session `channel` is of, in `cwd`. A host session has none. */
export async function sessionLimits(channel: Channel, cwd: string): Promise<SessionLimits> {
    switch (channel.kind) {
        case "noSession":
            return NONE
        case "session":
            break
    }
    switch ((await sessionFacts(channel)).runtime) {
        case "host":
            return NONE
        case "sandbox": {
            const shown = await runPitonAsync(["sandbox", "show", "--workspace", cwd], "piton sandbox show")
            return limitsOf(JSON.parse(shown) as ShownSandbox)
        }
    }
}

/** The profile's source; its parameter `DEVICES` is the session's device set. */
export function profile(limits: SessionLimits): string {
    const closed = limits.closedToReading.map(({ kind, path }) => `(${kind} ${JSON.stringify(path)})`)
    const reads = "file-read-data file-read-xattr"
    return [
        "(version 1)",
        "(allow default)",
        "(deny file-write*)",
        '(allow file-write* (subpath (param "DEVICES")) (subpath "/dev"))',
        // The operations are the same in both rules: a deny of these outweighs an allow of all reading.
        `(deny ${reads} (subpath "/Users") (subpath "/Volumes") (subpath "/private/tmp") (subpath "/private/var/folders") (subpath "/private/var/root"))`,
        ...(closed.length > 0 ? [`(deny ${reads} ${closed.join(" ")})`] : []),
        `(allow ${reads} (subpath (param "DEVICES")))`,
        // Another program's socket is a way to have it do things.
        ...(limits.listening === "closed" ? ['(deny network-inbound (local tcp "*:*"))'] : []),
        ...(limits.network === "closed" ? ["(deny network*)"] : ["(deny network-outbound (remote unix-socket))"]),
        '(allow network-outbound (remote unix-socket (subpath (param "DEVICES"))) (literal "/private/var/run/mDNSResponder") (literal "/private/var/run/syslog"))',
        "(deny lsopen)",
        "(deny appleevent-send)",
        "(deny job-creation)",
    ].join("\n")
}
