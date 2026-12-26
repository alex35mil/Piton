import * as path from "node:path"

import { Type } from "typebox"

import { writeProtected } from "../../../extensions/__lib/protected.js"
import { compile, parse } from "../../../extensions/__lib/schema.js"
import {
    clearSettingsCache,
    plannedConfigEdit,
    repositoryConfigFile,
    type Sharing,
} from "../../../extensions/__lib/settings.js"
import { BranchFormatSchema } from "../__lib/domain.js"
import {
    DisabledRoleSchema,
    GitHubForgeSchema,
    integrationsToFile,
    TrackerConfigSchema,
} from "../integrations/config.js"
import { ensureLocalSettingsExclusion } from "./local-settings.js"
import { setupRoot } from "./root.js"

/**
 * The approved workflow configuration of a repository. Each part is optional: omitted parts stay as they are. The
 * tracker and forge are the exact objects the setup tools returned (`trackerConfig`, label setup's `configuration`), in
 * the tools' own key names, or `{ provider: "none" }` to turn a role off; they're written as `[workflows.tracker]` and `[workflows.forge]`
 * with the file's key names.
 */
export const ProjectConfigurationSchema = Type.Object(
    {
        branchFormat: Type.Optional(BranchFormatSchema),
        tracker: Type.Optional(Type.Union([TrackerConfigSchema, DisabledRoleSchema])),
        forge: Type.Optional(Type.Union([GitHubForgeSchema, DisabledRoleSchema])),
        /** Personal: written to `.piton/config.local.toml`, which stays outside Git. */
        username: Type.Optional(Type.String({ minLength: 1, pattern: "^[^\\s/]+$" })),
    },
    { additionalProperties: false },
)
export const ProjectConfigurationValidator = compile(ProjectConfigurationSchema)

/** The keys setup changes in `.piton/config.toml` (`shared`) and `.piton/config.local.toml` (`local`), as the files name them. */
export type ConfigChanges = Record<Sharing, Record<string, unknown>>

/** The keys the approved configuration changes. */
export function workflowChanges(input: unknown): ConfigChanges {
    const parsed = parse(ProjectConfigurationValidator, input)
    const shared: Record<string, unknown> = {}
    if (parsed.branchFormat !== undefined) shared["workflows.branches.format"] = parsed.branchFormat
    if (parsed.tracker !== undefined) shared["workflows.tracker"] = integrationsToFile(parsed.tracker)
    if (parsed.forge !== undefined) shared["workflows.forge"] = integrationsToFile(parsed.forge)
    const local: Record<string, unknown> =
        parsed.username === undefined ? {} : { "workflows.branches.username": parsed.username }
    return { shared, local }
}

/** Each file `changes` touches, with its whole new content: `null` when it already says so. */
export function plannedConfigFiles(cwd: string, changes: ConfigChanges) {
    return (["shared", "local"] as const)
        .filter((sharing) => Object.keys(changes[sharing]).length > 0)
        .map((sharing) => ({ sharing, ...plannedConfigEdit(cwd, changes[sharing], sharing) }))
}

/**
 * Writes the approved configuration: `[workflows.branches] format`, `[workflows.tracker]`, and `[workflows.forge]` in `.piton/config.toml`, the
 * username in `.piton/config.local.toml`. `piton config set` makes each file's new text (keeping its comments and
 * layout, refusing a result the resolver wouldn't accept); each file is then written as one protected write, which
 * under piton's daemon shows the user the diff for approval. Both files are planned before either is written.
 */
export async function configureProject(cwd: string, input: unknown) {
    const changes = workflowChanges(input)
    const root = setupRoot(cwd)
    const planned = plannedConfigFiles(cwd, changes)
    if (planned.length === 0) throw new Error("nothing to configure")
    const written: string[] = []
    for (const edit of planned) {
        if (edit.content === null) continue
        if (edit.sharing === "local") ensureLocalSettingsExclusion(root, repositoryConfigFile("local"))
        await writeProtected(edit.path, edit.content)
        written.push(path.relative(root, edit.path))
    }
    clearSettingsCache()
    return { changed: written, unchanged: planned.length - written.length }
}
