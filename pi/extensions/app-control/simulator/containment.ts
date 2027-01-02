/**
 * The sandbox of a Simulator's apps. macOS starts them outside the session's, with the user's access, so each gets one of
 * its own (`native/contain.m` applies it) that closes what a session's does, or more: app control never gives an agent more
 * access than its session has.
 */

import { type Channel, type SandboxLimits, sandboxLimits } from "../../__lib/agent.js"

const NONE: SandboxLimits = { network: "open", listening: "open", closed_to_reading: [] }

/** What the session `channel` is of adds to the profile: nothing on the host. Rejects when the daemon can't say. */
export async function limitsOf(channel: Channel): Promise<SandboxLimits> {
    switch (channel.kind) {
        case "noSession":
            return NONE
        case "session":
            return (await sandboxLimits(channel)) ?? NONE
    }
}

/** The profile's source; its parameter `DEVICES` is the session's device set. */
export function profile(limits: SandboxLimits): string {
    const closed = limits.closed_to_reading.map((rule) => {
        switch (rule.kind) {
            case "subpath":
            case "literal":
            case "prefix":
                return `(${rule.kind} ${JSON.stringify(rule.path)})`
            case "regex":
                return `(regex #"${rule.pattern}")`
        }
    })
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
