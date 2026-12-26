/**
 * The GitHub setup sheet: the Project, its statuses, phase, branch names, and the fork intake, as the specification that
 * `github-project.ts` previews and applies. A choice that needs more, such as a Project to adopt, asks it in a form of
 * its own right after.
 */

import type { Field, Option, Setting } from "../../../../extensions/__lib/form.js"
import type { GitHubTracker } from "../../integrations/config.js"
import { clientFor, GITHUB_PROJECT_DEFAULTS, type GitHubProjectSpecification } from "../github-project.js"
import { INCOMING_PR_WORKFLOW_PATH } from "../incoming-pr-intake.js"
import {
    type Answers,
    ask,
    listed,
    NeedsHelp,
    providerOptions,
    repeated,
    row,
    type SetupHost,
    type Snapshot,
    warnings,
    yesNo,
} from "./asking.js"
import { branchRow, readBranches, usernameProblem } from "./branches.js"
import { type Branches, type GitHubSheet, STATUS_KEYS, type Tools } from "./progress.js"

type Client = ReturnType<typeof clientFor>
type Owner = GitHubProjectSpecification["projectOwner"]
type Projects = Awaited<ReturnType<Client["listOwnerProjects"]>>["projects"]
type Project = Awaited<ReturnType<Client["getProject"]>>
type View = Awaited<ReturnType<Client["listProjectViews"]>>[number]
type Fields = GitHubProjectSpecification["fields"]
type StatusKey = (typeof STATUS_KEYS)[number]
type Presentation = GitHubProjectSpecification["presentation"]
type ChoiceOption = Fields["status"]["options"]["backlog"]

const STATUS_NAMES: Record<StatusKey, string> = {
    backlog: "Backlog",
    todo: "Todo",
    inProgress: "In progress",
    inReview: "In review",
    done: "Done",
    canceled: "Canceled",
}
const DEFAULTS = GITHUB_PROJECT_DEFAULTS
/** The fields a new Project's view can show; the workflow's own three are named for what they are. */
const VIEW_FIELDS = [
    "Title",
    "Assignees",
    "Status",
    "Linked pull requests",
    "Sub-issues progress",
    "Labels",
    "Priority",
    "Phase",
]

/** Where the Project shows up in the repository. */
type Link = "default" | "linked" | "none"
/** What the sheet asks, as it's shown again when something has to change. */
interface Draft {
    owner: Owner
    project: { kind: "new"; title: string } | { kind: "existing"; number: number }
    visibility: "private" | "public"
    fields: Fields
    link: Link
    /** For a new Project only: an adopted one keeps its view. */
    view: { name: string; layout: Presentation["layout"]; fields: string[] }
    branches?: Branches
    intakeSecret?: string
}

interface Repository {
    id: string
    owner: string
    repo: string
    ownerType: "user" | "org"
}

const named = (defaults: ChoiceOption, name: string): ChoiceOption => ({ ...defaults, name })

/** The fields with a saved tracker's names, over the defaults' colors and descriptions. */
function fieldsOf(tracker: GitHubTracker): Fields {
    const { status, phase, priority } = tracker.fields
    const statuses = Object.fromEntries(
        STATUS_KEYS.map((key) => [key, named(DEFAULTS.status.options[key], status.values[key])]),
    ) as Fields["status"]["options"]
    const options = priorities([...priority.values])
    return {
        status: { field: status.field, options: statuses },
        ...(phase
            ? {
                  phase: {
                      field: phase.field,
                      options: {
                          planning: named(DEFAULTS.phase.options.planning, phase.values.planning),
                          execution: named(DEFAULTS.phase.options.execution, phase.values.execution),
                          selfReview: named(DEFAULTS.phase.options.selfReview, phase.values.selfReview),
                      },
                  },
              }
            : {}),
        priority:
            priority.scope === "issue"
                ? { scope: "issue", field: priority.field, options, provisionMissing: false, visibility: "all" }
                : { scope: "project", field: priority.field, options },
    }
}

/** Priority's options by name: a default's color and description where the name is one of theirs. */
function priorities(names: string[]): ChoiceOption[] {
    return names.map(
        (name) =>
            DEFAULTS.priority.options.find((option) => option.name === name) ?? {
                name,
                description: "",
                color: "gray",
            },
    )
}

const defaultFields = (): Fields =>
    structuredClone({
        status: DEFAULTS.status,
        phase: DEFAULTS.phase,
        priority: { scope: "project", field: DEFAULTS.priority.field, options: [...DEFAULTS.priority.options] },
    }) as Fields

/** What the sheet opens with: the answers kept, the tracker the project has, or the defaults. */
function opening(
    host: SetupHost,
    snapshot: Snapshot,
    repository: Repository,
    kept: GitHubSheet | undefined,
    current: GitHubTracker | undefined,
): Draft {
    const view = {
        name: DEFAULTS.presentation.name as string,
        layout: DEFAULTS.presentation.layout as "board",
        fields: VIEW_FIELDS,
    }
    const existingIntake = snapshot.files.find((file) => file.path === INCOMING_PR_WORKFLOW_PATH)
    const savedSecret =
        existingIntake && "content" in existingIntake
            ? /secrets\.([A-Za-z_][A-Za-z0-9_]*)/.exec(String(existingIntake.content))?.[1]
            : undefined
    if (kept) {
        const { project, presentation, projectOwner, defaultRepository, fields } = kept.specification
        return {
            owner: projectOwner,
            project:
                project.mode === "new"
                    ? { kind: "new", title: project.title }
                    : { kind: "existing", number: project.number },
            visibility: project.visibility,
            fields,
            link: linkOf(project.associateRepository, defaultRepository),
            view:
                project.mode === "new"
                    ? {
                          name: presentation.name,
                          layout: presentation.layout,
                          fields: presentation.visibleFields.map(viewFieldName),
                      }
                    : view,
            branches: kept.branches,
            ...(kept.intakeSecret ? { intakeSecret: kept.intakeSecret } : {}),
        }
    }
    const owner: Owner = current
        ? { login: current.project.owner, type: current.project.ownerType }
        : { login: repository.owner, type: repository.ownerType }
    return {
        owner,
        project: current
            ? { kind: "existing", number: current.project.number }
            : { kind: "new", title: repository.repo },
        visibility: "private",
        fields: current ? fieldsOf(current) : defaultFields(),
        link: "default",
        view,
        ...(savedSecret ? { intakeSecret: savedSecret } : {}),
    }
}

function linkOf(associated: boolean, defaultRepository: GitHubProjectSpecification["defaultRepository"]): Link {
    if (!associated) return "none"
    return defaultRepository === "setup-repository" ? "default" : "linked"
}

function viewFieldName(field: Presentation["visibleFields"][number]): string {
    if (field.kind === "field") return field.name
    switch (field.field) {
        case "status":
            return "Status"
        case "priority":
            return "Priority"
        case "phase":
            return "Phase"
    }
}

/** Asks the GitHub sheet, and what the chosen Project needs. Nothing when the user left. */
export async function askGitHubSheet(
    host: SetupHost,
    snapshot: Snapshot,
    tools: Tools,
    state: {
        kept?: GitHubSheet
        current?: GitHubTracker
        /** Started work uses the current Project: it can't be replaced. */
        bound: boolean
        private: boolean
        /** A Project an interrupted run was creating, by its title. */
        creating?: string
        problems: string[]
    },
): Promise<GitHubSheet | undefined> {
    const server = tools.servers.github!
    const client = clientFor(server.credentialEnv, providerOptions(host))
    const repository = await client.getRepository(tools.repository!)
    const intakeAllowed = tools.forge === "github" && !state.private
    let draft = opening(host, snapshot, repository, state.kept, state.current)
    let problems = state.problems
    while (true) {
        const { projects } = await client.listOwnerProjects(draft.owner)
        draft.project = projectToOffer(draft.project, projects, state.kept !== undefined, state.creating)
        if (
            state.bound &&
            !projects.some((project) => !project.closed && projectOption(project.number) === chosenProject(draft))
        )
            throw new NeedsHelp(
                `Started work uses the GitHub Project ${state.current?.project.number} of ${draft.owner.login}, and it isn’t open or can’t be read with ${server.credentialEnv}. Setup doesn’t replace it.`,
            )
        const answers = await ask(host, {
            title: "Use this setup?",
            notes: [
                { text: "Everything is filled in. Change what you want, or just continue." },
                ...warnings(problems),
            ],
            fields: sheetFields(host.cwd, draft, projects, repository, { ...state, intakeAllowed }),
        })
        if (!answers) return undefined
        const before = draft.owner
        const read = await readSheet(client, draft, answers, projects)
        draft = read.draft
        problems = read.problems
        // Another owner has other Projects: the sheet shows them.
        const moved = draft.owner.login !== before.login || draft.owner.type !== before.type
        if (problems.length > 0) continue
        if (moved) {
            draft.project = { kind: "new", title: repository.repo }
            continue
        }
        const chosen =
            draft.project.kind === "new"
                ? newProject(draft, draft.project.title)
                : await adopt(host, client, draft, draft.project.number, repository, state)
        if (chosen === "left") return undefined
        if (chosen === "back") continue
        return {
            provider: "github",
            branches: draft.branches!,
            specification: {
                credentialEnv: server.credentialEnv,
                mcpServer: server.name,
                repository: { owner: repository.owner, repo: repository.repo },
                projectOwner: draft.owner,
                ...chosen,
            },
            ...(intakeAllowed && draft.intakeSecret ? { intakeSecret: draft.intakeSecret } : {}),
        }
    }
}

/** A Project that has the new one's title is offered instead of creating a second; one that's gone isn't offered. */
function projectToOffer(
    project: Draft["project"],
    projects: Projects,
    answered: boolean,
    creating: string | undefined,
): Draft["project"] {
    switch (project.kind) {
        case "existing":
            return project
        case "new": {
            const same = projects.find((candidate) => !candidate.closed && candidate.title === project.title)
            return same && (!answered || project.title === creating)
                ? { kind: "existing", number: same.number }
                : project
        }
    }
}

const projectOption = (number: number) => `project-${number}`

function sheetFields(
    cwd: string,
    draft: Draft,
    projects: Projects,
    repository: Repository,
    state: { bound: boolean; creating?: string; intakeAllowed: boolean },
): Field[] {
    const title = draft.project.kind === "new" ? draft.project.title : repository.repo
    const taken = projects.some((project) => project.title === title)
    const open = projects.filter(
        (project) => !project.closed && (!state.bound || projectOption(project.number) === chosenProject(draft)),
    )
    const projectOptions: Option[] = [
        ...(state.bound || taken
            ? []
            : [
                  {
                      id: "new",
                      label: `New: ${title}`,
                      reveals: {
                          fields: [
                              {
                                  id: "new",
                                  kind: "settings" as const,
                                  settings: [visibleRow(draft.visibility)],
                              },
                          ],
                      },
                  },
              ]),
        ...open.map((project) => ({
            id: projectOption(project.number),
            label: `${project.title} (#${project.number})`,
            ...(project.title === state.creating ? { description: "From the setup that was interrupted" } : {}),
        })),
    ]
    const chosen = projectOptions.some((option) => option.id === chosenProject(draft))
        ? chosenProject(draft)
        : undefined
    const names = STATUS_KEYS.map((key) => draft.fields.status.options[key].name)
    const statusTexts: Field[] = [
        {
            id: "status-field",
            label: "The field’s name",
            kind: "text",
            value: draft.fields.status.field,
            required: true,
        },
        ...STATUS_KEYS.map(
            (key, at): Field => ({
                id: `status-${key}`,
                label: STATUS_NAMES[key],
                kind: "text",
                value: names[at],
                required: true,
            }),
        ),
    ]
    const settings: Setting[] = [
        {
            ...row("project", "GitHub Project", projectOptions, chosen, state.bound ? {} : { own: true }),
            ...(state.bound
                ? { description: "Started work uses it, so it stays" }
                : { description: "Type a title to create one with another name" }),
        },
        row(
            "statuses",
            "Statuses",
            [
                { id: "same", label: names.join(", ") },
                { id: "change", label: "Change names…", reveals: { fields: statusTexts } },
            ],
            "same",
        ),
        yesNo("phase", "Show the current phase", draft.fields.phase !== undefined, {
            description: phaseNames(draft.fields.phase).join(", "),
        }),
        branchRow(cwd, draft.branches, "github"),
        ...(state.intakeAllowed
            ? [
                  yesNo("intake", "Add pull requests from forks to the Project", draft.intakeSecret !== undefined, {
                      yes: {
                          notes: [
                              {
                                  text: "A workflow file does it. It needs an Actions secret with a token that can write the Project; you add the secret on GitHub.",
                              },
                          ],
                          fields: [
                              {
                                  id: "intake-secret",
                                  label: "The secret’s name",
                                  kind: "text",
                                  value: draft.intakeSecret ?? "PROJECT_TOKEN",
                                  required: true,
                              },
                          ],
                      },
                  }),
              ]
            : []),
        row(
            "other",
            "Other Project settings",
            [
                { id: "same", label: draft.project.kind === "new" ? "Piton’s defaults" : "As they are" },
                { id: "change", label: "Change…", reveals: { fields: otherFields(draft, repository, state.bound) } },
            ],
            "same",
        ),
    ]
    return [{ id: "setup", kind: "settings", settings }]
}

const chosenProject = (draft: Draft) => (draft.project.kind === "new" ? "new" : projectOption(draft.project.number))

const phaseNames = (phase: Fields["phase"]) =>
    Object.values(phase?.options ?? DEFAULTS.phase.options).map((option) => option.name)

const visibleRow = (visibility: Draft["visibility"]) =>
    row(
        "visible",
        "Visible to",
        [
            { id: "private", label: "Only people you add" },
            { id: "public", label: "Everyone" },
        ],
        visibility,
    )

/** The rarer settings, behind one row of the sheet. */
function otherFields(draft: Draft, repository: Repository, bound: boolean): Field[] {
    const priority = draft.fields.priority
    const organization = repository.ownerType === "org"
    const rows: Setting[] = [
        ...(bound
            ? []
            : [
                  row("owner", "Owner", [{ id: draft.owner.login, label: draft.owner.login }], draft.owner.login, {
                      own: true,
                      description: "The account the Project belongs to",
                  }),
              ]),
        row(
            "link",
            "In the repository",
            [
                {
                    id: "default",
                    label: "Listed, and gets new issues",
                    description: "New issues made in the Project go to the repository",
                },
                { id: "linked", label: "Listed" },
                { id: "none", label: "Not listed" },
            ],
            draft.link,
        ),
        ...(organization
            ? [
                  row(
                      "priority-scope",
                      "Priority is a field of",
                      [
                          { id: "project", label: "The Project" },
                          { id: "issue", label: "The organization", description: "It has to be there already" },
                          {
                              id: "issue-create",
                              label: "The organization, created if missing",
                              description: `Every repository of ${repository.owner} gets it`,
                          },
                      ],
                      priority.scope === "project" ? "project" : priority.provisionMissing ? "issue-create" : "issue",
                  ),
              ]
            : []),
        ...(draft.project.kind === "new"
            ? [
                  row(
                      "layout",
                      "View",
                      [
                          { id: "board", label: "Board" },
                          { id: "table", label: "Table" },
                          { id: "roadmap", label: "Roadmap" },
                      ],
                      draft.view.layout,
                  ),
              ]
            : []),
    ]
    return [
        { id: "other", kind: "settings", settings: rows },
        {
            id: "priority-field",
            label: "The priority field’s name",
            kind: "text",
            value: priority.field,
            required: true,
        },
        {
            id: "priorities",
            label: "Priorities, the highest first",
            kind: "text",
            value: priority.options.map((option) => option.name).join(", "),
            required: true,
        },
        ...(draft.project.kind === "new"
            ? [
                  {
                      id: "view-name",
                      label: "The view’s name",
                      kind: "text" as const,
                      value: draft.view.name,
                      required: true,
                  },
                  {
                      id: "view-fields",
                      label: "On each card",
                      kind: "choices" as const,
                      options: VIEW_FIELDS.map((name) => ({ id: name, label: name })),
                      chosen: draft.view.fields,
                  },
              ]
            : []),
    ]
}

/** The sheet's answers over the draft, and what about them can't work. */
async function readSheet(
    client: Client,
    draft: Draft,
    answers: Answers,
    projects: Projects,
): Promise<{ draft: Draft; problems: string[] }> {
    const next: Draft = structuredClone(draft)
    const problems: string[] = []
    const option = answers.option("setup", "project")
    const title = answers.own("setup", "project")
    if (title) next.project = { kind: "new", title }
    else if (option !== "new") next.project = { kind: "existing", number: Number(option!.slice("project-".length)) }
    if (title && projects.some((project) => project.title === title))
        problems.push(`A Project named “${title}” is there already. Choose it, or type another title.`)
    next.visibility = (answers.option("new", "visible") as Draft["visibility"] | undefined) ?? draft.visibility
    if (answers.option("setup", "statuses") === "change") {
        next.fields.status.field = answers.text("status-field") ?? draft.fields.status.field
        for (const key of STATUS_KEYS)
            next.fields.status.options[key].name =
                answers.text(`status-${key}`) ?? draft.fields.status.options[key].name
        problems.push(
            ...distinct(
                "statuses",
                STATUS_KEYS.map((key) => next.fields.status.options[key].name),
            ),
        )
    }
    if (answers.option("setup", "phase") === "no") delete next.fields.phase
    else next.fields.phase ??= structuredClone(DEFAULTS.phase) as Fields["phase"]
    next.branches = readBranches(answers, draft.branches)
    problems.push(...usernameProblem(next.branches))
    if (answers.option("setup", "intake") === "yes") {
        const secret = answers.text("intake-secret")!
        next.intakeSecret = secret
        if (!/^[A-Za-z_][A-Za-z0-9_]*$/.test(secret) || /^github_/i.test(secret))
            problems.push(
                `“${secret}” can’t name an Actions secret: use letters, digits, and _, and don’t start with GITHUB_.`,
            )
    } else delete next.intakeSecret
    if (answers.option("setup", "other") === "change") {
        next.link = answers.option("other", "link") as Link
        const names = listed(answers.text("priorities"))
        const field = answers.text("priority-field") ?? draft.fields.priority.field
        const scope = answers.option("other", "priority-scope") ?? "project"
        const options = priorities(names)
        next.fields.priority =
            scope === "project"
                ? { scope: "project", field, options }
                : { scope: "issue", field, options, provisionMissing: scope === "issue-create", visibility: "all" }
        problems.push(...distinct("priorities", names))
        if (names.length === 0) problems.push("Write at least one priority.")
        if (names.includes("not set"))
            problems.push("“not set” can’t be a priority: Piton says that of an issue without one.")
        next.view = {
            name: answers.text("view-name") ?? draft.view.name,
            layout: (answers.option("other", "layout") as Draft["view"]["layout"] | undefined) ?? draft.view.layout,
            fields: answers.several("view-fields") ?? draft.view.fields,
        }
        if (next.view.layout !== "roadmap" && next.view.fields.length === 0)
            problems.push("Choose at least one field to show on each card.")
        const owner = answers.own("other", "owner")
        if (owner)
            try {
                next.owner = await client.getOwner(owner)
            } catch (error) {
                problems.push(
                    `GitHub doesn’t show an account “${owner}”: ${error instanceof Error ? error.message : String(error)}`,
                )
            }
    }
    const fieldNames = [
        next.fields.status.field,
        next.fields.priority.field,
        ...(next.fields.phase ? [next.fields.phase.field] : []),
    ]
    problems.push(...distinct("fields", fieldNames))
    return { draft: next, problems }
}

function distinct(what: string, names: string[]): string[] {
    const twice = repeated(names)
    return twice.length > 0 ? [`Two ${what} are named “${twice[0]}”. Each needs its own name.`] : []
}

type ProjectParts = Pick<GitHubProjectSpecification, "project" | "presentation" | "defaultRepository" | "fields">

const linkParts = (link: Link) => ({
    associateRepository: link !== "none",
    defaultRepository: link === "default" ? ("setup-repository" as const) : ("unmanaged" as const),
})

function newProject(draft: Draft, title: string): ProjectParts {
    const { associateRepository, defaultRepository } = linkParts(draft.link)
    const workflow: Record<string, "status" | "priority" | "phase"> = {
        Status: "status",
        Priority: "priority",
        Phase: "phase",
    }
    const fields = VIEW_FIELDS.filter(
        (name) => draft.view.fields.includes(name) && (name !== "Phase" || draft.fields.phase),
    )
    return {
        project: { mode: "new", title, visibility: draft.visibility, associateRepository },
        presentation: {
            target: { mode: "initial" },
            name: draft.view.name,
            layout: draft.view.layout,
            visibleFields:
                draft.view.layout === "roadmap"
                    ? []
                    : fields.map((name) =>
                          workflow[name]
                              ? { kind: "workflow" as const, field: workflow[name] }
                              : { kind: "field" as const, name },
                      ),
        },
        defaultRepository,
        fields: draft.fields,
    }
}

/**
 * What an existing Project needs: which view, and which of its statuses means what. It keeps its view, title, and
 * visibility, and its own priorities are used as they are. Asked only where it isn't clear.
 */
async function adopt(
    host: SetupHost,
    client: Client,
    draft: Draft,
    number: number,
    repository: Repository,
    state: { current?: GitHubTracker; creating?: string; kept?: GitHubSheet },
): Promise<ProjectParts | "left" | "back"> {
    const already =
        state.current?.project.number === number &&
        state.current.project.owner.toLowerCase() === draft.owner.login.toLowerCase()
    let problems: string[] = []
    while (true) {
        const summary = (await client.listOwnerProjects(draft.owner)).projects.find(
            (project) => project.number === number,
        )
        if (!summary) return "back"
        const project = await client.getProject(summary.id)
        const views = await client.listProjectViews(summary.id)
        // One that setup itself was creating, still empty: its statuses may be replaced, as a new Project's are.
        const unfinished = state.creating === project.title && project.itemCount === 0
        const status = statusField(project, draft)
        const matched = unfinished ? {} : matchStatuses(draft.fields.status.options, status.options)
        const unmatched = unfinished ? [] : STATUS_KEYS.filter((key) => !matched[key] && key !== "canceled")
        if (unmatched.length > 0 && status.options.length < STATUS_KEYS.length - 1) {
            const answers = await ask(host, {
                title: `${project.title} needs more statuses`,
                notes: [
                    {
                        text: `It has ${status.options.join(", ") || "none"}. Piton needs one for each step: ${STATUS_KEYS.map((key) => draft.fields.status.options[key].name).join(", ")}.`,
                    },
                    {
                        text: "Setup never changes the statuses of a Project in use. Add the missing ones on GitHub, then check again.",
                    },
                ],
                link: `${project.url}/settings`,
                send: "Check again",
                dismiss: "Choose another Project",
            })
            if (host.signal?.aborted) return "left"
            if (!answers) return "back"
            continue
        }
        const keptView = state.kept?.specification.presentation.target
        const boards = views.filter((view) => view.layout === "board")
        const likely =
            views.find((view) => keptView?.mode === "selected" && view.id === keptView.viewId) ??
            boards.find((view) => view.name === draft.view.name) ??
            boards[0] ??
            views[0]
        if (!likely)
            throw new NeedsHelp(
                `${project.title} has no view. Add one on GitHub (${project.url}), then run setup again.`,
            )
        let view = likely
        // An unfinished one has GitHub's own first view, which setup makes its Board.
        const askView = views.length > 1 && !already
        const askStatuses = unmatched.length > 0
        if (askView || askStatuses) {
            const rows: Setting[] = [
                ...(askView
                    ? [
                          row(
                              "view",
                              "Its view",
                              views.map((view) => ({
                                  id: view.id,
                                  label: `${view.name} (${view.layout}, ${view.number})`,
                              })),
                              likely.id,
                          ),
                      ]
                    : []),
                ...(askStatuses
                    ? STATUS_KEYS.map((key) =>
                          row(
                              key,
                              STATUS_NAMES[key],
                              [
                                  ...status.options.map((name) => ({ id: name, label: name })),
                                  ...(key === "canceled" &&
                                  !status.options.includes(draft.fields.status.options.canceled.name)
                                      ? [
                                            {
                                                id: "new-canceled",
                                                label: `New: ${draft.fields.status.options.canceled.name}`,
                                            },
                                        ]
                                      : []),
                              ],
                              matched[key] ?? (key === "canceled" ? "new-canceled" : undefined),
                          ),
                      )
                    : []),
            ]
            const answers = await ask(host, {
                title: askStatuses
                    ? `Match Piton’s steps to ${project.title}’s statuses`
                    : `Which view of ${project.title}?`,
                notes: warnings(problems),
                fields: [{ id: "adopt", kind: "settings", settings: rows }],
            })
            if (!answers) return "left"
            view = views.find((candidate) => candidate.id === answers.option("adopt", "view")) ?? likely
            if (askStatuses) {
                for (const key of STATUS_KEYS) {
                    const name = answers.option("adopt", key)!
                    if (name === "new-canceled") delete matched[key]
                    else matched[key] = name
                }
                problems = distinct(
                    "steps",
                    STATUS_KEYS.map((key) => matched[key] ?? draft.fields.status.options[key].name),
                )
                if (problems.length > 0) continue
            }
        }
        const fields = structuredClone(draft.fields)
        if (!unfinished) fields.status.field = status.field
        for (const key of STATUS_KEYS) fields.status.options[key].name = matched[key] ?? fields.status.options[key].name
        const own = project.fields.filter((field) => field.name === fields.priority.field && !field.isIssueField)
        if (!already && fields.priority.scope === "project" && own.length === 1 && own[0].options?.length)
            fields.priority.options = priorities(own[0].options.map((option) => option.name))
        // A Project the setup already has keeps its link as it is, unless the user changed it.
        const link: Link =
            already && draft.link === "default" && !state.kept
                ? project.repositoryIds.includes(repository.id)
                    ? "linked"
                    : "none"
                : draft.link
        const { associateRepository, defaultRepository } = linkParts(link)
        return {
            project: {
                mode: unfinished ? "resume-created" : "existing",
                number,
                visibility: project.public ? "public" : "private",
                associateRepository,
            },
            presentation: unfinished
                ? { ...newProject(draft, project.title).presentation, target: { mode: "selected", viewId: view.id } }
                : { target: { mode: "selected", viewId: view.id }, ...viewAsItIs(view, project) },
            defaultRepository,
            fields,
        }
    }
}

/** The Project's Status field: the configured one, or GitHub's own. */
function statusField(project: Project, draft: Draft): { field: string; options: string[] } {
    const field =
        project.fields.find((candidate) => candidate.name === draft.fields.status.field) ??
        project.fields.find((candidate) => candidate.name === "Status")
    return {
        field: field?.name ?? draft.fields.status.field,
        options: (field?.options ?? []).map((option) => option.name),
    }
}

/** The Project's status for each step that has one of the same name, ignoring case. */
function matchStatuses(wanted: Fields["status"]["options"], options: string[]): Partial<Record<StatusKey, string>> {
    return Object.fromEntries(
        STATUS_KEYS.flatMap((key) => {
            const match = options.find((option) => option.toLowerCase() === wanted[key].name.toLowerCase())
            return match ? [[key, match]] : []
        }),
    )
}

/** The view's own name, layout, and fields, so adopting it changes nothing there. */
function viewAsItIs(view: View, project: Project): Omit<Presentation, "target"> {
    const names = view.visibleFieldIds.flatMap((id) => {
        const field = project.fields.find((candidate) => candidate.id === id)
        return field ? [field.name] : []
    })
    return {
        name: view.name,
        layout: view.layout,
        visibleFields:
            view.layout === "roadmap"
                ? []
                : (names.length > 0 ? names : ["Title"]).map((name) => ({ kind: "field" as const, name })),
    }
}
