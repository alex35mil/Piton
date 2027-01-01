/** Setup knows only github.com and Linear: nothing of it runs in a project with a role on another server. */

import { resolveSettings } from "../../../extensions/__lib/settings.js"

/**
 * Why setup can't start: a role on another server than github.com, which none of its steps can read, check, or keep apart
 * from one that was never set up; or a file that doesn't tell. Undefined when it can.
 */
export function otherServer(cwd: string): string | undefined {
    const servers = resolveSettings(cwd).role_servers
    const problems = (["tracker", "forge"] as const).flatMap((role) => {
        const server = servers[role]
        switch (server.state) {
            case "usual":
                return []
            case "other":
                return [`This project’s ${role} is on ${server.host}, set in ${server.path}.`]
            case "unclear":
                return [`${server.path} can't be read far enough to tell which server the ${role} is on.`]
        }
    })
    if (problems.length === 0) return undefined
    return `Setup works only with github.com yet, and changed nothing. ${problems.join(" ")} Change it in the file.`
}

/**
 * Throws {@link otherServer}'s reason. Every setup tool that reaches a provider or writes a setting calls it first: a
 * provider would get the other server's token, and a setting would replace the role.
 */
export function refuseOtherServer(cwd: string): void {
    const problem = otherServer(cwd)
    if (problem) throw new Error(problem)
}
