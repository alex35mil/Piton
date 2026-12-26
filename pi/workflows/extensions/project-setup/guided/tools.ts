/** The first steps: where issues and pull requests live, and connecting a server that's missing. */

import { mcpDisconnected } from "../../../../extensions/__lib/mcp.js"
import type { Field } from "../../../../extensions/__lib/form.js"
import { type GitHubForge, loadIntegrationRoles, type TrackerConfig } from "../../integrations/config.js"
import { ensureLocalSettingsExclusion } from "../local-settings.js"
import { LOCAL_MCP_SETTINGS_FILE, planProjectMcp } from "../mcp.js"
import { ask, NeedsHelp, row, type SetupHost, type Snapshot, warnings } from "./asking.js"
import type { Server, Tools } from "./progress.js"

export type Provider = "github" | "linear"
const NAMES: Record<Provider, string> = { github: "GitHub", linear: "Linear" }
const DEFAULT_KEYS: Record<Provider, string> = { github: "GITHUB_PERSONAL_ACCESS_TOKEN", linear: "LINEAR_API_KEY" }

/** The roles as the project has them now; off when its configuration can't be read. */
export function currentRoles(cwd: string): { tracker?: TrackerConfig; forge?: GitHubForge } {
    try {
        const { tracker, forge } = loadIntegrationRoles(cwd)
        return {
            ...(tracker.state === "on" ? { tracker: tracker.config } : {}),
            ...(forge.state === "on" ? { forge: forge.config } : {}),
        }
    } catch {
        return {}
    }
}

/** The servers of `provider` whose key setup can read. */
function serversOf(snapshot: Snapshot, provider: Provider): Server[] {
    return snapshot.mcp.effectiveServers.flatMap((server) =>
        "provider" in server && server.provider === provider && server.credentialEnv
            ? [{ name: server.name, credentialEnv: server.credentialEnv }]
            : [],
    )
}

/** The providers the tools need, each once. */
export function providersOf(tools: Pick<Tools, "tracker" | "forge">): Provider[] {
    return [...new Set([tools.tracker, tools.forge])].filter((provider) => provider !== "none")
}

/** The tools a project that's set up already has, when each of its servers is there. */
export function currentTools(cwd: string, snapshot: Snapshot): Tools | undefined {
    const { tracker, forge } = currentRoles(cwd)
    if (!tracker && !forge) return undefined
    const repository = tracker?.provider === "github" ? tracker.repository : forge?.repository
    const servers: Tools["servers"] = {}
    for (const role of [forge, tracker]) {
        if (!role) continue
        const server = serversOf(snapshot, role.provider).find(({ name }) => name === role.mcpServer)
        if (!server) return undefined
        servers[role.provider] = server
    }
    return {
        tracker: tracker?.provider ?? "none",
        forge: forge?.provider ?? "none",
        ...(repository ? { repository } : {}),
        servers,
    }
}

/** What the forms start with: what was answered, what the project has, or what was found. */
function proposed(cwd: string, snapshot: Snapshot, kept: Tools | undefined): Pick<Tools, "tracker" | "forge"> {
    if (kept) return kept
    const { tracker, forge } = currentRoles(cwd)
    if (tracker || forge) return { tracker: tracker?.provider ?? "none", forge: forge?.provider ?? "none" }
    const onGitHub = snapshot.repositoryIdentity.githubCandidates.length > 0 || serversOf(snapshot, "github").length > 0
    const linearOnly = serversOf(snapshot, "linear").length > 0 && serversOf(snapshot, "github").length === 0
    return { tracker: linearOnly ? "linear" : onGitHub ? "github" : "none", forge: onGitHub ? "github" : "none" }
}

/** What was found, in a sentence. */
function found(snapshot: Snapshot): string {
    const repositories = snapshot.repositoryIdentity.githubCandidates.map(
        ({ owner, repo }) => `github.com/${owner}/${repo}`,
    )
    const servers = (["github", "linear"] as const)
        .filter((provider) => serversOf(snapshot, provider).length > 0)
        .map((provider) => `a ${NAMES[provider]} server`)
    const all = [...repositories, ...servers]
    if (all.length === 0) return "No GitHub repository or connected server was found, so both start turned off."
    return `Found ${all.length === 1 ? all[0] : `${all.slice(0, -1).join(", ")} and ${all.at(-1)}`}.`
}

/** The work whose tracker can't be replaced: what setup says about it, and which tracker it is. */
function boundTracker(cwd: string, snapshot: Snapshot): { tracker: Tools["tracker"]; why: string } | undefined {
    const tracker = currentRoles(cwd).tracker?.provider
    if (!tracker) return undefined
    const bound = snapshot.boundEntityTrackers
    switch (bound.state) {
        case "unknown":
            return { tracker, why: `The tracker stays: Piton can’t tell whether work uses it (${bound.reason}).` }
        case "listed": {
            const using = bound.entities.filter((entity) => entity.provider === tracker)
            if (using.length === 0) return undefined
            const [first] = using
            const work = using.length === 1 ? first.reference : `${first.reference} and ${using.length - 1} more`
            return { tracker, why: `The tracker stays: started work uses it (${work}). Moving it is a separate job.` }
        }
    }
}

/** Whether started work uses the configured tracker, so its Project or team can't be replaced either. */
export function trackerIsBound(cwd: string, snapshot: Snapshot): boolean {
    return boundTracker(cwd, snapshot) !== undefined
}

export async function askTools(
    host: SetupHost,
    snapshot: Snapshot,
    kept: Tools | undefined,
): Promise<Tools | undefined> {
    const start = proposed(host.cwd, snapshot, kept)
    const bound = boundTracker(host.cwd, snapshot)
    const trackers = (["github", "linear", "none"] as const).filter((id) => !bound || id === bound.tracker)
    const label = (id: Provider | "none") => (id === "none" ? "None" : NAMES[id])
    const answers = await ask(host, {
        title: "Where do you keep work for this project?",
        notes: [{ text: found(snapshot) }, ...(bound ? [{ text: bound.why }] : [])],
        fields: [
            {
                id: "tools",
                kind: "settings",
                settings: [
                    row(
                        "tracker",
                        "Issues",
                        trackers.map((id) => ({ id, label: label(id) })),
                        bound?.tracker ?? start.tracker,
                    ),
                    row(
                        "forge",
                        "Pull requests",
                        (["github", "none"] as const).map((id) => ({ id, label: label(id) })),
                        start.forge,
                    ),
                ],
            },
        ],
    })
    if (!answers) return undefined
    const roles = {
        tracker: answers.option("tools", "tracker") as Tools["tracker"],
        forge: answers.option("tools", "forge") as Tools["forge"],
    }
    return which(host, snapshot, roles, kept)
}

/** The repository and the servers, asked only where several fit or none was found. */
async function which(
    host: SetupHost,
    snapshot: Snapshot,
    roles: Pick<Tools, "tracker" | "forge">,
    kept: Tools | undefined,
): Promise<Tools | undefined> {
    const now = currentRoles(host.cwd)
    const configured = now.tracker?.provider === "github" ? now.tracker.repository : now.forge?.repository
    const candidates = snapshot.repositoryIdentity.githubCandidates
    const name = ({ owner, repo }: { owner: string; repo: string }) => `${owner}/${repo}`
    const providers = providersOf(roles)
    let repository = kept?.repository ?? configured ?? (candidates.length === 1 ? candidates[0] : undefined)
    const servers: Tools["servers"] = {}
    const several: Provider[] = []
    for (const provider of providers) {
        const fitting = serversOf(snapshot, provider)
        const known =
            kept?.servers[provider]?.name ?? [now.tracker, now.forge].find((r) => r?.provider === provider)?.mcpServer
        const server = fitting.length === 1 ? fitting[0] : fitting.find((candidate) => candidate.name === known)
        if (server) servers[provider] = server
        else if (fitting.length > 1) several.push(provider)
    }
    const problems: string[] = []
    while ((providers.includes("github") && !repository) || several.length > 0) {
        const fields: Field[] = []
        if (providers.includes("github") && !repository)
            fields.push(
                candidates.length > 0
                    ? {
                          id: "repository",
                          label: "GitHub repository",
                          kind: "choice",
                          own: true,
                          options: candidates.map((candidate) => ({
                              id: name(candidate),
                              label: name(candidate),
                              description: `The remote ${candidate.remotes.join(", ")}`,
                          })),
                      }
                    : {
                          id: "repository",
                          label: "GitHub repository",
                          kind: "text",
                          placeholder: "owner/repository",
                          required: true,
                      },
            )
        if (several.length > 0)
            fields.push({
                id: "servers",
                label: "Connected servers",
                kind: "settings",
                settings: several.map((provider) => {
                    const options = serversOf(snapshot, provider).map((server) => ({
                        id: server.name,
                        label: server.name,
                        description: `Its key is in ${server.credentialEnv}`,
                    }))
                    return row(provider, NAMES[provider], options, options[0].id)
                }),
            })
        const answers = await ask(host, {
            title: "Which ones does this project use?",
            notes: warnings(problems.splice(0)),
            fields,
        })
        if (!answers) return undefined
        for (const provider of several.splice(0))
            servers[provider] = serversOf(snapshot, provider).find(
                ({ name }) => name === answers.option("servers", provider),
            )
        if (providers.includes("github") && !repository) {
            const text = answers.text("repository") ?? answers.choice("repository") ?? ""
            const match = /^([A-Za-z0-9-]+)\/([A-Za-z0-9_.-]+)$/.exec(text)
            if (match) repository = { owner: match[1], repo: match[2] }
            else problems.push(`“${text}” isn’t a repository. Write its owner and name, such as octocat/hello-world.`)
        }
    }
    return {
        ...roles,
        ...(providers.includes("github") && repository
            ? { repository: { owner: repository.owner, repo: repository.repo } }
            : {}),
        servers,
    }
}

export type Connected =
    /** Registered; the session has to reload before its tools are there. */
    | { kind: "registered"; tools: Tools }
    | { kind: "back" }
    | { kind: "denied"; reason?: string }
    | { kind: "not_answered"; reason: string }

/** Registers the servers the chosen tools are missing, with an approval of its own. */
export async function connect(host: SetupHost, snapshot: Snapshot, tools: Tools): Promise<Connected> {
    if (!host.trusted)
        throw new NeedsHelp(
            "A new server is saved in the project, and Piton loads a project’s servers only once you trust it. Trust the project, then run setup again.",
        )
    const missing = providersOf(tools).filter((provider) => !tools.servers[provider])
    const values = Object.fromEntries(
        missing.map((provider) => [provider, { name: provider as string, credentialEnv: DEFAULT_KEYS[provider] }]),
    ) as Record<Provider, Server>
    let shared = false
    let problems: string[] = []
    while (true) {
        const unset = missing.map((provider) => values[provider].credentialEnv).filter((name) => !host.env[name])
        const names = missing.map((provider) => NAMES[provider]).join(" and ")
        const answers = await ask(host, {
            title: `Connect ${names}`,
            notes: [
                { text: `This project has no ${names} server yet. Piton stores the variable’s name, never the key.` },
                ...warnings(problems),
                ...warnings(
                    unset.map(
                        (name) =>
                            `${name} isn’t set in this session. Setup goes on once it is, and the session restarted.`,
                    ),
                ),
            ],
            fields: [
                ...missing.flatMap((provider): Field[] => {
                    const which = missing.length > 1 ? `${NAMES[provider]}: ` : ""
                    return [
                        {
                            id: `${provider}-name`,
                            label: `${which}Server name`,
                            kind: "text",
                            value: values[provider].name,
                            required: true,
                        },
                        {
                            id: `${provider}-key`,
                            label: `${which}Key is in variable`,
                            kind: "text",
                            value: values[provider].credentialEnv,
                            required: true,
                        },
                    ]
                }),
                {
                    id: "for",
                    kind: "settings",
                    settings: [
                        row(
                            "share",
                            "Save for",
                            [
                                { id: "local", label: "Only me", description: "Stays out of Git" },
                                { id: "project", label: "Everyone", description: "Committed with the project" },
                            ],
                            shared ? "project" : "local",
                        ),
                    ],
                },
            ],
            send: "Add and restart session",
            dismiss: "Back",
        })
        if (!answers) return { kind: "back" }
        shared = answers.option("for", "share") === "project"
        for (const provider of missing)
            values[provider] = {
                name: answers.text(`${provider}-name`) ?? values[provider].name,
                credentialEnv: answers.text(`${provider}-key`) ?? values[provider].credentialEnv,
            }
        problems = missing.flatMap((provider) => {
            const { name, credentialEnv } = values[provider]
            return [
                ...(/^[A-Za-z0-9_-]+$/.test(name)
                    ? []
                    : [`“${name}” can’t name a server: use letters, digits, - and _.`]),
                ...(/^[A-Za-z_][A-Za-z0-9_]*$/.test(credentialEnv)
                    ? []
                    : ["Write the variable’s name there, not the key itself."]),
            ]
        })
        if (problems.length > 0) continue
        let plan
        try {
            plan = planProjectMcp(host.cwd, {
                target: shared ? "project" : "local",
                registrations: missing.map((provider) => ({ provider, ...values[provider] })),
            })
        } catch (error) {
            problems = [error instanceof Error ? error.message : String(error)]
            continue
        }
        const registered: Connected = {
            kind: "registered",
            tools: { ...tools, servers: { ...tools.servers, ...values } },
        }
        if (plan.content === null) return registered
        if (!shared) ensureLocalSettingsExclusion(snapshot.repositoryRoot, LOCAL_MCP_SETTINGS_FILE)
        const outcome = await host.save({
            title: `Add the ${names} server${missing.length > 1 ? "s" : ""}?`,
            asker: {
                kind: "extension",
                reason: "Setup reads the tracker through it. The session then restarts, and setup goes on.",
            },
            files: [{ path: plan.path, content: plan.content }],
        })
        switch (outcome.outcome) {
            case "saved":
                return registered
            case "changed":
                continue
            case "denied":
                return { kind: "denied", reason: outcome.reason }
            case "not_answered":
                return { kind: "not_answered", reason: outcome.reason }
            case "refused":
                throw new NeedsHelp(`The server’s registration can’t be saved: ${outcome.reason}`)
            case "failed":
                throw new NeedsHelp(`${outcome.file} couldn’t be written: ${outcome.reason}`)
        }
    }
}

/** How long a server gets to connect, after a reload above all. */
const CONNECT_MS = 20_000

/** Waits until the chosen servers are connected and their keys are there; says what's wrong when they aren't. */
export async function requireServers(host: SetupHost, tools: Tools): Promise<void> {
    const servers = providersOf(tools).map((provider) => tools.servers[provider]!)
    const unset = servers
        .filter(({ credentialEnv }) => !host.env[credentialEnv])
        .map(({ credentialEnv }) => credentialEnv)
    if (unset.length > 0)
        throw new NeedsHelp(
            `${unset.join(" and ")} isn’t set in this session. Set it where the session gets its environment, restart the session, then run setup again: it goes on from here.`,
        )
    const until = Date.now() + CONNECT_MS
    for (const { name } of servers) {
        let problem = mcpDisconnected(name, host.catalog())
        while (problem && Date.now() < until && !host.signal?.aborted) {
            await new Promise((resolve) => setTimeout(resolve, 250))
            problem = mcpDisconnected(name, host.catalog())
        }
        if (problem) throw new NeedsHelp(problem)
    }
}
