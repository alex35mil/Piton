/**
 * Guided setup: project setup as a short series of forms, filled in from what was inspected. Code asks and applies every
 * step; the agent gets an outcome, and steps in only to explain or fix something. The answers are kept after each step
 * (`progress.ts`), so leaving loses nothing and running it again goes on there.
 *
 * What changes anything is approved where it's shown: the tracker's changes as one preview bound to its plans' hashes
 * (`provision.ts`), and the files as one save with every diff (`files.ts`), a new server's registration before them.
 */

import type { TrackerConfig } from "../../integrations/config.js"
import { clientFor } from "../github-project.js"
import { excludeFromGit } from "../local-settings.js"
import { otherServer } from "../other-server.js"
import { ask, NeedsHelp, providerOptions, type SetupHost, type Snapshot, warnings } from "./asking.js"
import { branchRow, readBranches, usernameProblem } from "./branches.js"
import { askPermissions, askPolicies, filesToSave, type Saving, saveFiles } from "./files.js"
import { askGitHubSheet } from "./github.js"
import { askLabels, type LabelPlace, openingLabels, readCatalog, settleLabels } from "./labels.js"
import { askLinearSheet } from "./linear.js"
import {
    type Applied,
    forgetProgress,
    type GitHubSheet,
    keepProgress,
    type LinearSheet,
    type Progress,
    readProgress,
    SETUP_STEPS,
    type SetupStep,
    type Sheet,
    type Tools,
} from "./progress.js"
import { applyLabelPlan, applyTracker, approveChanges, askManualStep, changesOf, planTracker } from "./provision.js"
import { askTools, connect, currentRoles, currentTools, providersOf, requireServers, trackerIsBound } from "./tools.js"

export { NeedsHelp, type SetupHost, type Snapshot } from "./asking.js"
export { SetupStepSchema, type SetupStep } from "./progress.js"

export interface SetupOptions {
    /** The step to open at, instead of where it was left. */
    from?: SetupStep
    /** Nothing of setup is tracked by Git; only when the user asked for it. */
    private?: boolean
}

/** What setup did, for the agent to report. */
export interface SetupReport {
    files: string[]
    branches: Sheet["branches"]
    tracker?: TrackerConfig
    forge: Tools["forge"]
    permissions: NonNullable<Progress["permissions"]>
    /** The step on GitHub: done as the user says, skipped, or not needed. */
    defaultStatus: "confirmed" | "skipped" | "notNeeded"
    /** What still has to happen before the fork intake works. */
    intake?: Saving["intake"]
    /** Why the saved configuration can't be read. */
    errors?: unknown
}

export type SetupOutcome =
    | { state: "done"; report: SetupReport }
    /** The user left at this step. */
    | { state: "left"; step: SetupStep }
    /** The user denied an approval, with why when they said. */
    | { state: "denied"; step: SetupStep; reason?: string }
    /** Nobody answered an approval in time. */
    | { state: "not_answered"; step: SetupStep; reason: string }
    /** A new server is registered: the session reloads, and setup goes on by itself. */
    | { state: "reloading" }
    /** Something the forms can't settle. */
    | { state: "needs_help"; step: SetupStep; problem: string }

type Moved = { go: SetupStep; problems?: string[] } | { stop: SetupOutcome }

/** Runs setup from where it was left, until it's done or something stops it. */
export async function runGuidedSetup(host: SetupHost, options: SetupOptions = {}): Promise<SetupOutcome> {
    const problem = otherServer(host.cwd)
    if (problem) return { state: "needs_help", step: "tools", problem }
    const snapshot = await host.inspect()
    const run = new Run(host, snapshot, options)
    return run.steps()
}

class Run {
    private progress: Progress
    /** What the next step has to say first: conflicts found after its form was answered. */
    private problems: string[] = []

    constructor(
        private readonly host: SetupHost,
        private snapshot: Snapshot,
        options: SetupOptions,
    ) {
        const root = snapshot.repositoryRoot
        const kept = readProgress(root)
        const tools = kept ? undefined : currentTools(host.cwd, snapshot)
        // A project that's set up opens on its sheet, with what it has.
        const { reloading: _, ...progress } = kept ?? {
            step: tools ? "sheet" : "tools",
            private: false,
            ...(tools ? { tools } : {}),
        }
        this.progress = { ...progress, private: options.private ?? progress.private }
        if (options.from) this.progress.step = options.from
        this.progress.step = this.reachable(this.progress.step)
    }

    /** The step, or the first one before it that isn't answered yet. */
    private reachable(step: SetupStep): SetupStep {
        const { tools, sheet, labels, applied } = this.progress
        const tracked = tools !== undefined && tools.tracker !== "none"
        const needs: [SetupStep, boolean][] = [
            ["tools", tools !== undefined],
            ["connect", tools !== undefined && providersOf(tools).every((provider) => tools.servers[provider])],
            ["sheet", sheet !== undefined],
            ["labels", !tracked || labels !== undefined],
            ["preview", !tracked || applied?.labels === true],
        ]
        const missing = needs.find(([, answered]) => !answered)?.[0]
        const at = SETUP_STEPS.indexOf(step)
        return missing && SETUP_STEPS.indexOf(missing) < at ? missing : step
    }

    async steps(): Promise<SetupOutcome> {
        let hidden = !this.progress.private
        while (true) {
            let moved: Moved
            try {
                if (!hidden) this.keepPrivate()
                hidden = true
                moved = await this.step()
            } catch (error) {
                if (this.host.signal?.aborted) return { state: "left", step: this.progress.step }
                const problem = error instanceof Error ? error.message : String(error)
                moved = { stop: { state: "needs_help", step: this.progress.step, problem } }
            }
            if ("stop" in moved) return moved.stop
            this.problems = moved.problems ?? []
            this.keep({ step: moved.go })
        }
    }

    /** `/.piton` goes out of Git before anything is written there. */
    private keepPrivate(): void {
        const { repositoryRoot, projectPathsInGit, stagedProjectPaths } = this.snapshot
        const tracked = [...projectPathsInGit, ...stagedProjectPaths]
        if (tracked.length > 0)
            throw new NeedsHelp(
                `A private setup isn’t possible while Git tracks ${tracked[0]}. Taking files out of Git is a separate step.`,
            )
        excludeFromGit(repositoryRoot, "/.piton")
    }

    private keep(changes: Partial<Progress>): void {
        this.progress = { ...this.progress, ...changes }
        keepProgress(this.snapshot.repositoryRoot, this.progress)
    }

    private left(): Moved {
        return { stop: { state: "left", step: this.progress.step } }
    }

    private async step(): Promise<Moved> {
        const { step } = this.progress
        switch (step) {
            case "tools":
                return this.tools()
            case "connect":
                return this.connect()
            case "sheet":
                return this.sheet()
            case "labels":
                return this.labels()
            case "preview":
                return this.preview()
            case "manual":
                return this.manual()
            case "permissions": {
                const asked = await askPermissions(this.host, this.progress.tools!, this.progress.permissions)
                switch (asked.state) {
                    case "left":
                        return this.left()
                    case "not_asked":
                        this.keep({ permissions: undefined })
                        break
                    case "answered":
                        this.keep({ permissions: asked.permissions })
                }
                return { go: "policies" }
            }
            case "policies": {
                const policies = await askPolicies(this.host, this.snapshot, this.progress.policies)
                if (policies === undefined) return this.left()
                this.keep({ policies })
                return { go: "save" }
            }
            case "save":
                return this.save()
        }
    }

    private async tools(): Promise<Moved> {
        const before = this.progress.tools
        const tools = await askTools(this.host, this.snapshot, before)
        if (!tools) return this.left()
        // Answers about another tracker, or another repository's, don't fit this one.
        const moved =
            before &&
            JSON.stringify([before.tracker, before.repository]) !== JSON.stringify([tools.tracker, tools.repository])
        this.keep({
            tools,
            ...(moved ? { sheet: undefined, labels: undefined, applied: undefined, manual: undefined } : {}),
        })
        return { go: providersOf(tools).every((provider) => tools.servers[provider]) ? "sheet" : "connect" }
    }

    private async connect(): Promise<Moved> {
        const connected = await connect(this.host, this.snapshot, this.progress.tools!)
        switch (connected.kind) {
            case "back":
                return this.host.signal?.aborted ? this.left() : { go: "tools" }
            case "denied":
                return { stop: { state: "denied", step: "connect", reason: connected.reason } }
            case "not_answered":
                return { stop: { state: "not_answered", step: "connect", reason: connected.reason } }
            case "registered": {
                const { tools } = connected
                const unset = providersOf(tools)
                    .map((provider) => tools.servers[provider]!.credentialEnv)
                    .filter((name) => !this.host.env[name])
                this.keep({ tools, step: "sheet", ...(unset.length === 0 ? { reloading: true } : {}) })
                return {
                    stop:
                        unset.length === 0
                            ? { state: "reloading" }
                            : {
                                  state: "needs_help",
                                  step: "sheet",
                                  problem: `The server is registered, and ${unset.join(" and ")} isn’t set in this session. Set it where the session gets its environment, restart the session, then run setup again: it goes on from here.`,
                              },
                }
            }
        }
    }

    /** The tracker the project has: what this setup already applied, else what's configured. */
    private savedTracker(): TrackerConfig | undefined {
        return this.progress.applied?.tracker ?? currentRoles(this.host.cwd).tracker
    }

    private async sheet(): Promise<Moved> {
        const { host, snapshot } = this
        const tools = this.progress.tools!
        await requireServers(host, tools)
        const saved = this.savedTracker()
        const bound = trackerIsBound(host.cwd, snapshot)
        const kept = this.progress.sheet
        let sheet: Sheet | undefined
        switch (tools.tracker) {
            case "github":
                sheet = await askGitHubSheet(host, snapshot, tools, {
                    ...(kept?.provider === "github" ? { kept: withApplied(kept, this.progress.applied) } : {}),
                    ...(saved?.provider === "github" ? { current: saved } : {}),
                    bound,
                    private: this.progress.private,
                    creating: this.progress.creating,
                    problems: this.problems,
                })
                break
            case "linear":
                sheet = await askLinearSheet(host, tools, {
                    ...(kept?.provider === "linear" ? { kept } : {}),
                    ...(saved?.provider === "linear" ? { current: saved } : {}),
                    bound,
                    problems: this.problems,
                })
                break
            case "none":
                sheet = await this.plainSheet(kept)
        }
        if (!sheet) return this.left()
        // It's planned again: what's already there then has nothing left to change.
        const { applied } = this.progress
        const project = sheet.provider === "github" ? sheet.specification.project : undefined
        const sameProject =
            applied?.tracker.provider === "github" &&
            project !== undefined &&
            project.mode !== "new" &&
            project.number === applied.tracker.project.number
        this.keep({ sheet, applied: undefined, ...(sameProject ? {} : { manual: undefined }) })
        if (sheet.provider === "none") return { go: "permissions" }
        const planned = await planTracker(host, tools, sheet, undefined, saved)
        return planned.kind === "blocked" ? { go: "sheet", problems: planned.problems } : { go: "labels" }
    }

    /** Without a tracker there's only the branch format to choose. */
    private async plainSheet(kept: Sheet | undefined): Promise<Sheet | undefined> {
        let branches = kept?.branches
        let problems: string[] = []
        do {
            const answers = await ask(this.host, {
                title: "How should branches be named?",
                notes: [
                    { text: "Without a tracker, Tasks run locally, and Epics aren’t available." },
                    ...warnings(problems),
                ],
                fields: [{ id: "setup", kind: "settings", settings: [branchRow(this.host.cwd, branches, "none")] }],
            })
            if (!answers) return undefined
            branches = readBranches(answers, branches)
            problems = usernameProblem(branches)
        } while (problems.length > 0)
        return { provider: "none", branches: branches! }
    }

    private trackerSheet(): GitHubSheet | LinearSheet {
        const sheet = this.progress.sheet!
        if (sheet.provider === "none") throw new Error("there's no tracker to set up")
        return sheet
    }

    private credential(sheet: GitHubSheet | LinearSheet): string {
        return this.progress.tools!.servers[sheet.provider]!.credentialEnv
    }

    private async labels(): Promise<Moved> {
        const { host } = this
        const sheet = this.trackerSheet()
        await requireServers(host, this.progress.tools!)
        const planned = await planTracker(host, this.progress.tools!, sheet, this.progress.applied, this.savedTracker())
        if (planned.kind === "blocked") return { go: "sheet", problems: planned.problems }
        const { tracker } = planned
        const credential = this.credential(sheet)
        const catalog = await readCatalog(host, credential, tracker)
        const place: LabelPlace =
            sheet.provider === "github" ? { provider: "github" } : { provider: "linear", scope: sheet.scope }
        const keep = (tracker.labels?.unmanaged?.keep ?? []).map(({ name }) => name)
        const opening = this.progress.labels ?? openingLabels(catalog, place, tracker.labels?.groups)
        const labels = await askLabels(host, place, catalog, opening, { keep }, this.problems)
        if (!labels) return this.left()
        const { applied } = this.progress
        this.keep({ labels, ...(applied ? { applied: { ...applied, labels: false } } : {}) })
        const settled = await settleLabels(host, credential, tracker, labels)
        switch (settled.kind) {
            case "left":
                return this.left()
            case "conflicts":
                return { go: "labels", problems: settled.problems }
            case "ready":
                this.keep({ labels: settled.labels })
                return { go: "preview" }
        }
    }

    private async preview(): Promise<Moved> {
        const { host, progress } = this
        const tools = progress.tools!
        if (progress.applied?.labels) return { go: "manual" }
        const sheet = this.trackerSheet()
        await requireServers(host, tools)
        const saved = this.savedTracker()
        const planned = await planTracker(host, tools, sheet, progress.applied, saved)
        if (planned.kind === "blocked") return { go: "sheet", problems: planned.problems }
        const { tracker, plan } = planned
        const credential = this.credential(sheet)
        const settled = await settleLabels(host, credential, tracker, progress.labels!)
        if (settled.kind === "conflicts") return { go: "labels", problems: settled.problems }
        if (settled.kind === "left") return this.left()
        if (changesOf(plan, settled.plan).changes.length > 0) {
            const answer = await approveChanges(host, sheet.provider, plan, settled.plan)
            switch (answer.outcome) {
                case "approved":
                    break
                case "applied":
                    throw new Error("the daemon answered a preview as a file change")
                case "denied":
                    // What they want changed is most likely on the sheet; the agent can open another step.
                    this.keep({ step: "sheet" })
                    return { stop: { state: "denied", step: "preview", reason: answer.reason } }
                case "not_answered":
                    return { stop: { state: "not_answered", step: "preview", reason: answer.reason } }
            }
        }
        try {
            let { applied } = progress
            if (!applied) {
                if (sheet.provider === "github" && sheet.specification.project.mode === "new")
                    this.keep({ creating: sheet.specification.project.title })
                applied = await applyTracker(host, tools, sheet, plan!, tracker, saved)
                // Kept at once: whatever fails from here, it isn't created twice.
                this.keep({ applied, creating: undefined })
            }
            this.keep({ applied: await applyLabelPlan(host, credential, applied, settled.labels, settled.plan) })
        } catch (error) {
            const message = error instanceof Error ? error.message : String(error)
            // Nothing was written: the tracker isn't as the approval showed it, so the new plan is asked about.
            if (/changed after approval/.test(message)) return { go: "preview" }
            // A Project that was only begun is there to choose on the sheet.
            if (!this.progress.applied) this.keep({ step: "sheet" })
            throw error
        }
        return { go: "manual" }
    }

    private async manual(): Promise<Moved> {
        const { applied, tools, manual: before } = this.progress
        if (!applied?.project || before === "confirmed") return { go: "permissions" }
        const manual = await askManualStep(this.host, applied, await this.deletesMergedBranches(tools!))
        if (!manual) return this.left()
        this.keep({ manual })
        return { go: "permissions" }
    }

    /** Whether GitHub deletes a merged branch; also when there's no pull request to merge. */
    private async deletesMergedBranches(tools: Tools): Promise<boolean> {
        if (tools.forge !== "github") return true
        try {
            const client = clientFor(tools.servers.github!.credentialEnv, providerOptions(this.host))
            return (await client.getRepository(tools.repository!)).headBranchDeletion === "on"
        } catch {
            // Only a suggestion depends on it.
            return false
        }
    }

    private async save(): Promise<Moved> {
        // The files as they are now: they may have changed since setup started.
        this.snapshot = await this.host.inspect()
        const { files, intake } = filesToSave(this.host, this.snapshot, this.progress)
        const outcome = await saveFiles(this.host, files)
        switch (outcome.outcome) {
            case "changed":
                return { go: "save" }
            case "denied":
                this.keep({ step: "sheet" })
                return { stop: { state: "denied", step: "save", reason: outcome.reason } }
            case "not_answered":
                return { stop: { state: "not_answered", step: "save", reason: outcome.reason } }
            case "refused":
                throw new NeedsHelp(`The files can’t be saved: ${outcome.reason}`)
            case "failed": {
                const left = outcome.left.length > 0 ? ` These couldn’t be put back: ${outcome.left.join(", ")}.` : ""
                throw new NeedsHelp(`${outcome.file} couldn’t be written: ${outcome.reason}.${left}`)
            }
            case "saved": {
                const { sheet, tools, applied, manual, permissions } = this.progress
                forgetProgress(this.snapshot.repositoryRoot)
                const { configuration } = await this.host.inspect()
                const errors = "error" in configuration ? configuration.error : configuration.errors
                return {
                    stop: {
                        state: "done",
                        report: {
                            files: outcome.files,
                            branches: sheet!.branches,
                            ...(applied ? { tracker: applied.tracker } : {}),
                            forge: tools!.forge,
                            permissions: permissions ?? { target: "local", allow: [] },
                            defaultStatus: applied?.project ? (manual ?? "skipped") : "notNeeded",
                            ...(intake ? { intake } : {}),
                            ...(errors ? { errors } : {}),
                        },
                    },
                }
            }
        }
    }
}

/** The kept sheet, once its Project exists: it's changed there, not created again. */
function withApplied(sheet: GitHubSheet, applied: Applied | undefined): GitHubSheet {
    if (applied?.tracker.provider !== "github" || sheet.specification.project.mode !== "new") return sheet
    const { title: _, ...project } = sheet.specification.project
    return {
        ...sheet,
        specification: {
            ...sheet.specification,
            project: { ...project, mode: "existing", number: applied.tracker.project.number },
        },
    }
}

/** The outcome in words for the agent: what happened, and what it does now. */
export function describeOutcome(outcome: SetupOutcome): string {
    switch (outcome.state) {
        case "done":
            return `Setup is done and saved. Report it briefly from this, and claim nothing it doesn't say:\n${JSON.stringify(outcome.report)}`
        case "left":
            return `The user left setup at the step "${outcome.step}". Their answers are kept: setup goes on there when it runs again. End the turn; run it again only when they ask.`
        case "denied":
            return outcome.reason
                ? `The user denied the "${outcome.step}" approval, and nothing of it was done. Their reason: ${outcome.reason}\nWhen it says what to change, run setup again with "from" at the step that has it. Otherwise ask them.`
                : `The user denied the "${outcome.step}" approval, and nothing of it was done. End the turn.`
        case "not_answered":
            return `Nobody answered the "${outcome.step}" approval (${outcome.reason}), so nothing of it was done. Setup goes on there when it runs again. End the turn.`
        case "reloading":
            return "The server is registered. The session reloads as this turn ends, and setup then goes on by itself. End the turn now, with one short line."
        case "needs_help":
            return `Setup stopped at the step "${outcome.step}": ${outcome.problem}\nExplain it to the user, help them fix it, then run setup again: it goes on there with their answers.`
    }
}
