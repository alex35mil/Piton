/**
 * The answers guided setup keeps, so leaving loses nothing: the step it's at, what was answered, and what was already
 * created at the tracker. One file per source checkout, `.piton/.local/project-setup.json`, removed once setup is done.
 * It approves nothing: whatever it says is previewed and asked about again before anything changes.
 */

import * as fs from "node:fs"
import * as path from "node:path"

import { type Static, Type } from "typebox"

import * as Git from "../../../../extensions/__lib/git.js"
import { compile } from "../../../../extensions/__lib/schema.js"
import { BranchFormatSchema, LifecycleStateSchema, PROJECT_LOCAL_ROOT } from "../../__lib/domain.js"
import { PROJECT_LOCAL_IGNORE } from "../../__lib/project-config.js"
import { TrackerConfigSchema } from "../../integrations/config.js"
import { GitHubLabelGroupSchema, LinearLabelGroupSchema } from "../../integrations/labels/labels.js"
import { GitHubProjectSpecificationSchema } from "../github-project.js"
import { excludeFromGit } from "../local-settings.js"
import { PreviewLinearStatusSetupSchema } from "../linear-statuses.js"

const object = <T extends Parameters<typeof Type.Object>[0]>(properties: T) =>
    Type.Object(properties, { additionalProperties: false })

/** The steps, in order. */
export const SETUP_STEPS = [
    "tools",
    "connect",
    "sheet",
    "labels",
    "preview",
    "manual",
    "permissions",
    "policies",
    "save",
] as const
export const SetupStepSchema = Type.Enum([...SETUP_STEPS], { type: "string" })
export type SetupStep = (typeof SETUP_STEPS)[number]

const ServerSchema = object({ name: Type.String(), credentialEnv: Type.String() })
/** A connected provider's server, and the variable its key is in. */
export type Server = Static<typeof ServerSchema>

const ToolsSchema = object({
    tracker: Type.Enum(["github", "linear", "none"], { type: "string" }),
    forge: Type.Enum(["github", "none"], { type: "string" }),
    repository: Type.Optional(object({ owner: Type.String(), repo: Type.String() })),
    servers: object({ github: Type.Optional(ServerSchema), linear: Type.Optional(ServerSchema) }),
})
/** Where issues and pull requests live, and the servers they're reached through. */
export type Tools = Static<typeof ToolsSchema>

const BranchesSchema = object({ format: BranchFormatSchema, username: Type.Optional(Type.String()) })
export type Branches = Static<typeof BranchesSchema>

const SheetSchema = Type.Union([
    object({
        provider: Type.Enum(["github"], { type: "string" }),
        branches: BranchesSchema,
        specification: GitHubProjectSpecificationSchema,
        /** The Actions secret of the fork intake; without one there's no intake. */
        intakeSecret: Type.Optional(Type.String()),
    }),
    object({
        provider: Type.Enum(["linear"], { type: "string" }),
        branches: BranchesSchema,
        team: Type.String(),
        statuses: PreviewLinearStatusSetupSchema.properties.statuses,
        phase: Type.Boolean(),
        /** Where the labels setup creates go. */
        scope: Type.Enum(["workspace", "team"], { type: "string" }),
    }),
    object({ provider: Type.Enum(["none"], { type: "string" }), branches: BranchesSchema }),
])
/** The setup sheet's answers, by tracker. */
export type Sheet = Static<typeof SheetSchema>
export type GitHubSheet = Extract<Sheet, { provider: "github" }>
export type LinearSheet = Extract<Sheet, { provider: "linear" }>

const LabelsSchema = object({
    groups: Type.Record(Type.String(), Type.Union([LinearLabelGroupSchema, GitHubLabelGroupSchema])),
    /** The labels to remove, by the id of the decision about them; every other label outside the groups is kept. */
    remove: Type.Array(Type.String()),
    /** The answers to what only the user can decide, by decision. */
    answers: Type.Record(Type.String(), Type.String()),
})
export type Labels = Static<typeof LabelsSchema>

const ManualStepSchema = object({
    setting: Type.String(),
    desired: Type.String(),
    instructions: Type.String(),
    verification: Type.String(),
})
const AppliedSchema = object({
    /** The tracker as it's to be saved. */
    tracker: TrackerConfigSchema,
    /** Whether its labels are done too. */
    labels: Type.Boolean(),
    /** The Project's page and what's left to do there, for a Project setup created or adopted. */
    project: Type.Optional(object({ url: Type.String(), manualSteps: Type.Array(ManualStepSchema) })),
})
export type Applied = Static<typeof AppliedSchema>

const ProgressSchema = object({
    step: SetupStepSchema,
    /** Nothing of setup is tracked by Git. */
    private: Type.Boolean(),
    /** The session reloads for a new server, and goes on by itself. */
    reloading: Type.Optional(Type.Boolean()),
    tools: Type.Optional(ToolsSchema),
    sheet: Type.Optional(SheetSchema),
    labels: Type.Optional(LabelsSchema),
    /** The title of a Project being created, until it's known to be done. */
    creating: Type.Optional(Type.String()),
    applied: Type.Optional(AppliedSchema),
    manual: Type.Optional(Type.Enum(["confirmed", "skipped"], { type: "string" })),
    permissions: Type.Optional(
        object({ target: Type.Enum(["project", "local"], { type: "string" }), allow: Type.Array(Type.String()) }),
    ),
    policies: Type.Optional(Type.String()),
})
const ProgressValidator = compile(ProgressSchema)
export type Progress = Static<typeof ProgressSchema>

/** The lifecycle keys, in order. */
export const STATUS_KEYS = LifecycleStateSchema.enum as readonly (keyof LinearSheet["statuses"]["issues"])[]

const progressFile = (root: string) => path.join(root, PROJECT_LOCAL_ROOT, "project-setup.json")

/** What an earlier run kept; nothing when there's none, or it isn't one this version reads. */
export function readProgress(root: string): Progress | undefined {
    try {
        const value: unknown = JSON.parse(fs.readFileSync(progressFile(root), "utf-8"))
        return ProgressValidator.check(value) ? value : undefined
    } catch {
        return undefined
    }
}

/** Keeps the answers, out of Git from the first one on: a new repository has no ignore rule for them yet. */
export function keepProgress(root: string, progress: Progress): void {
    const file = progressFile(root)
    if (!Git.succeeds(root, ["check-ignore", "--quiet", "--no-index", "--", path.relative(root, file)]))
        excludeFromGit(root, PROJECT_LOCAL_IGNORE)
    fs.mkdirSync(path.dirname(file), { recursive: true })
    fs.writeFileSync(file, `${JSON.stringify(progress, null, 4)}\n`)
}

/** Whether the session reloaded for a new server, so setup goes on by itself; says so once. */
export function takeReload(root: string): boolean {
    const progress = readProgress(root)
    if (!progress?.reloading) return false
    const { reloading: _, ...rest } = progress
    keepProgress(root, rest)
    return true
}

export function forgetProgress(root: string): void {
    fs.rmSync(progressFile(root), { force: true })
}
