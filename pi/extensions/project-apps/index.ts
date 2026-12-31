/**
 * Project Apps Extension
 *
 * The project's app, run from this session's checkout as `[apps.<name>]` in the project's configuration describes
 * it. The agent names an app and a seed, never a command; piton's daemon runs it, asks the user before one leaves the
 * sandbox or takes another session's place, and ends it with the session (`cli/src/project_apps/`). The tools are there only
 * in a session piton's daemon launched, in a project that describes an app.
 */

import type { ExtensionAPI } from "@earendil-works/pi-coding-agent"
import { Type } from "typebox"

import {
    projectApp,
    channel,
    type AppLaunch,
    type ProjectApp,
    type ProjectAppDescription,
    type ProjectAppOp,
    type ProjectAppOutcome,
    type AppUpdate,
    type SessionChannel,
} from "../__lib/agent.js"
import { resolveSettingsAsync, section } from "../__lib/settings.js"

export const PROJECT_APP_TOOLS = ["list_apps", "start_app", "app_logs", "reload_app", "reset_app", "stop_app"] as const

function describeUpdate(update: AppUpdate): string {
    switch (update.kind) {
        case "reloaded":
            return `hot reloaded, and on screen in ${update.views.join(", ")}`
        case "relaunched":
            return `built and opened again (${update.because})`
        case "unchanged":
            return "it already ran this code"
        case "kept":
            return `the app runs older code, as the new doesn't build: ${update.because}`
    }
}

function describeRun(run: ProjectApp): string {
    const where = run.host ? "on the host" : "in the sandbox"
    const at = run.address ? ` at ${run.address}` : ""
    switch (run.state.kind) {
        case "failed":
            return `${run.name} failed at its ${run.state.step} step: ${run.state.reason}`
        case "stopped":
            return `${run.name} is stopped`
        case "ready": {
            const update = run.update ? `; last change: ${describeUpdate(run.update)}` : ""
            return `${run.name} is ready ${where}${at}${update}`
        }
        case "preparing":
        case "seeding":
        case "starting":
        case "reloading":
        case "resetting":
        case "stopping":
            return `${run.name} is ${run.state.kind} ${where}`
    }
}

function describeLaunch(launch: AppLaunch): [string, string | null][] {
    switch (launch.kind) {
        case "command":
            return [
                ["start", launch.start],
                ["reload", launch.reload],
            ]
        case "xcode": {
            const app = `${launch.scheme} from ${launch.project} (${launch.configuration})`
            return [["xcode", `${app}, which Piton builds, opens, and updates as its files are saved`]]
        }
    }
}

function describeDefinition(run: ProjectAppDescription): string {
    const commands = [
        ["prepare", run.prepare],
        ["seed", run.seed],
        ...describeLaunch(run.launch),
        ["reset", run.reset],
        ["stop", run.stop],
    ].flatMap(([key, command]) => (command === null ? [] : [`  ${key}: ${command}`]))
    const notes = [
        ...(run.needs_host ? ["runs on the host, which the user allows"] : []),
        ...(run.once_per === "mac" ? ["one at a time on this Mac"] : []),
    ]
    return [`${run.name}${notes.length > 0 ? ` (${notes.join("; ")})` : ""}`, ...commands].join("\n")
}

/** What the agent reads; a run that failed, a refusal, and a denial fail the call. */
export function describeOutcome(outcome: ProjectAppOutcome): string {
    switch (outcome.kind) {
        case "list": {
            const runs = outcome.runs.map(describeRun)
            return [
                "The apps the project describes:",
                ...outcome.described.map(describeDefinition),
                runs.length > 0 ? `This session's apps:\n${runs.join("\n")}` : "This session runs none of them.",
            ].join("\n")
        }
        case "run": {
            if (outcome.reloaded) return `${outcome.run.name}: ${describeUpdate(outcome.reloaded)}`
            const text = describeRun(outcome.run)
            if (outcome.run.state.kind === "failed")
                throw new Error(outcome.output ? `${text}\n\nIts last output:\n${outcome.output}` : text)
            return text
        }
        case "logs":
            return outcome.text === "" ? "No output." : outcome.text
        case "refused":
            throw new Error(outcome.message)
        case "notDone":
            throw new Error(`Not done: ${outcome.reason}`)
    }
}

export function registerProjectAppTools(
    pi: Pick<ExtensionAPI, "registerTool">,
    session: SessionChannel,
    ask: typeof projectApp = projectApp,
): void {
    const answer = async (op: ProjectAppOp, signal: AbortSignal | undefined) => {
        const outcome = await ask(session, op, signal)
        return { content: [{ type: "text" as const, text: describeOutcome(outcome) }], details: outcome }
    }
    const name = Type.String({ description: "The app's name, from list_apps" })

    pi.registerTool({
        name: "list_apps",
        label: "list apps",
        description:
            "List the project's apps you can run, as its configuration describes them with their commands, and the ones this session runs.",
        parameters: Type.Object({}),
        execute: (_id, _params, signal) => answer({ kind: "list" }, signal),
    })

    pi.registerTool({
        name: "start_app",
        label: "start app",
        description:
            "Run the project's app from this session's checkout, with a seed you wrote for the change, so the user can try it. Waits until it's ready and returns its address, or fails with its last output. The user sees it in Piton's apps and opens it there; it ends with this session. A Mac app described by its Xcode project then shows your changes by itself as you save files, by hot reload or by a build and relaunch. Use this instead of starting the app with bash. To see or use an app yourself, open it with open_page or open_ios_app.",
        parameters: Type.Object({
            name,
            seed: Type.Optional(
                Type.String({
                    description:
                        "A seed file, from the checkout's top folder: data that shows the change, in the form the project's seed command takes",
                }),
            ),
            on_host: Type.Optional(
                Type.Boolean({
                    description:
                        "Run it outside the sandbox, only when it can't work inside or the user asked: Piton asks them",
                }),
            ),
            replace: Type.Optional(
                Type.Boolean({
                    description:
                        "Stop the running app that holds this one's place. Yours: starts over. Another session's: only when the user wants it; Piton asks them",
                }),
            ),
        }),
        execute: (_id, params, signal) => answer({ kind: "start", ...params }, signal),
    })

    pi.registerTool({
        name: "app_logs",
        label: "app logs",
        description:
            "The last lines the project's app printed, started with start_app in this session, also after it stopped or failed. For what you opened to look at, use read_screen_output.",
        parameters: Type.Object({
            name,
            lines: Type.Optional(Type.Integer({ minimum: 1, maximum: 2000, description: "Default 100" })),
        }),
        execute: (_id, params, signal) => answer({ kind: "logs", ...params }, signal),
    })

    pi.registerTool({
        name: "reload_app",
        label: "reload app",
        description:
            "Make the project's running app take the code you changed, keeping its data. An app described by its Xcode project does that by itself as you save: call this only to have it now, to learn what became of a change, or after changing a resource or the project. It fails with the compiler's errors when the code doesn't build. Refused when the app has no reload command: it reloads by itself, or needs start_app with replace.",
        parameters: Type.Object({ name }),
        execute: (_id, params, signal) => answer({ kind: "reload", ...params }, signal),
    })

    pi.registerTool({
        name: "reset_app",
        label: "reset app",
        description:
            "Put the project's running app back to its seed, read again from its file. Returns once it's ready.",
        parameters: Type.Object({ name }),
        execute: (_id, params, signal) => answer({ kind: "reset", ...params }, signal),
    })

    pi.registerTool({
        name: "stop_app",
        label: "stop app",
        description:
            "End the project's running app, started with start_app in this session, with everything it started: the user can't use it any more either. To close only what you opened to look at, use close_screen.",
        parameters: Type.Object({ name }),
        execute: (_id, params, signal) => answer({ kind: "stop", ...params }, signal),
    })
}

/** Whether the project at `cwd` describes an app. A broken table counts: the daemon's answer then says what's wrong. */
async function describesApps(cwd: string): Promise<boolean> {
    const part = (await resolveSettingsAsync(cwd)).apps
    return "error" in part || Object.keys(section(part)).length > 0
}

export default async function projectApps(
    pi: ExtensionAPI,
    env: NodeJS.ProcessEnv = process.env,
    describes: (cwd: string) => Promise<boolean> = describesApps,
): Promise<void> {
    const session = channel(env)
    switch (session.kind) {
        case "noSession":
            return
        case "session":
            if (await describes(process.cwd())) registerProjectAppTools(pi, session)
    }
}
