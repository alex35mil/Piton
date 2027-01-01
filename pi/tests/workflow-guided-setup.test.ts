import { resetGlobalSettings } from "./host-runtime.ts"

import assert from "node:assert/strict"
import { beforeEach, describe, it } from "node:test"

import { clearSettingsCache } from "../extensions/__lib/settings.ts"
import { loadProjectConfig } from "../workflows/extensions/__lib/project-config.ts"
import {
    type GitHubTracker,
    loadIntegrationRoles,
    type LinearTracker,
} from "../workflows/extensions/integrations/config.ts"
import { runGuidedSetup, type SetupOutcome } from "../workflows/extensions/project-setup/guided/index.ts"
import { RELOAD_COMMAND, setupReload } from "../workflows/extensions/project-setup/guided/reload.ts"
import { SetupProject } from "./setup-host-fixture.ts"

const KEPT = ".git/piton/project-setup.json"

const subject = (project: SetupProject) => {
    const request = project.approvals.at(-1)!
    assert.equal(request.subject.kind, "text")
    return request.subject.kind === "text" ? request.subject.text : ""
}
function done(outcome: SetupOutcome) {
    assert.equal(outcome.state, "done", JSON.stringify(outcome))
    return (outcome as Extract<SetupOutcome, { state: "done" }>).report
}
const tracker = (project: SetupProject) => {
    clearSettingsCache()
    const role = loadIntegrationRoles(project.root).tracker
    assert.equal(role.state, "on")
    return role.state === "on" ? role.config : assert.fail()
}

beforeEach(() => resetGlobalSettings())

describe("guided setup on GitHub", () => {
    it("sets a new project up when every form is sent as it opens", async () => {
        const project = new SetupProject()
        project.trackers.githubLabels.add("bug", { usage: 3 })
        project.trackers.githubLabels.add("enhancement")
        project.trackers.githubLabels.add("question")

        const report = done(await runGuidedSetup(project.host()))

        assert.deepEqual(project.asked, [
            "Where do you keep work for this project?",
            "Use this setup?",
            "Which labels should Piton use?",
            "Set the default status on GitHub",
            "What may agents do on GitHub without asking?",
            "Any rules for how agents work here?",
        ])
        assert.equal(project.approvals.length, 1, "one approval for everything at GitHub")
        assert.equal(project.saves.length, 1, "and one for every file")
        const [created] = project.trackers.github.projects
        assert.equal(created.title, "example")
        assert.equal(created.public, false)
        assert.deepEqual(created.repositoryIds, ["repo-node"])

        // The preview names what's made, and only that.
        const shown = subject(project)
        for (const part of ["Private Project “example”", "Backlog", "Board “Board”", "Kind: Refactor", "Gate: Plan"])
            assert.ok(shown.includes(part), part)
        assert.doesNotMatch(shown, /bug|enhancement|question/)
        assert.ok(
            project.trackers.githubLabels.writes.every((write) => write.startsWith("POST")),
            "no label is renamed or removed",
        )

        const saved = tracker(project) as GitHubTracker
        assert.equal(saved.project.number, created.number)
        assert.equal(saved.labels!.groups!.kind.values.bugfix.name, "bug")
        assert.equal(saved.labels!.groups!.kind.values.feature.name, "enhancement")
        assert.deepEqual(saved.labels!.unmanaged, { keep: [{ name: "question" }] })
        assert.equal(loadProjectConfig(project.root).branches.format, "identifier-title")
        assert.match(project.read(".piton/config.local.toml")!, /mcp\(github, issue_write\)/, "personal permissions")
        assert.equal(project.read(".gitignore"), "/.piton/.local\n")
        assert.equal(project.read(".piton/POLICIES.md"), undefined)
        assert.equal(project.read(KEPT), undefined, "nothing is kept once it's done")
        assert.equal(report.defaultStatus, "confirmed")
        assert.equal(report.errors, undefined)
        assert.ok(!JSON.stringify([project.forms, project.approvals, project.saves, report]).includes("github-secret"))
    })

    it("saves shared permissions with the tracker, and personal ones with the username", async () => {
        const shared = new SetupProject()
        shared.replies = { "What may agents": { "for.target": "project" } }
        done(await runGuidedSetup(shared.host()))
        const config = shared.read(".piton/config.toml")!
        assert.match(config, /\[workflows\.tracker\]/)
        assert.match(config, /mcp\(github, hint: readOnly\)/)

        const personal = new SetupProject()
        personal.replies = { "Use this setup?": { "setup.branches": "username/identifier-title", username: "alex" } }
        done(await runGuidedSetup(personal.host()))
        const local = personal.read(".piton/config.local.toml")!
        assert.match(local, /username = "alex"/)
        assert.match(local, /mcp\(github, issue_write\)/)
        assert.doesNotMatch(personal.read(".piton/config.toml")!, /alex"/)
        assert.equal(personal.git("status", "--porcelain", "--", ".piton/config.local.toml"), "")
    })

    it("refuses a personal file that's in Git before it asks to save", async () => {
        const project = new SetupProject({ files: { ".piton/config.local.toml": "" } })
        const outcome = await runGuidedSetup(project.host())
        assert.equal(outcome.state, "needs_help")
        assert.equal(project.saves.length, 0)
    })

    it("keeps the answers when the user leaves, out of Git, and goes on there", async () => {
        const project = new SetupProject()
        project.replies = { "Which labels": "leave", "Use this setup?": { "setup.project": { own: "Roadmap" } } }
        assert.deepEqual(await runGuidedSetup(project.host()), { state: "left", step: "labels" })
        assert.ok(project.read(KEPT))
        assert.equal(project.git("status", "--porcelain"), "")
        assert.equal(project.trackers.github.projects.length, 0)

        project.again()
        done(await runGuidedSetup(project.host()))
        assert.equal(project.asked[0], "Which labels should Piton use?")
        assert.equal(project.trackers.github.projects[0].title, "Roadmap")
    })

    it("creates nothing in the project before a save", async () => {
        const project = new SetupProject({ servers: [], files: { "a.txt": "a" } })
        project.replies = {
            "Where do you keep": { "tools.tracker": "none", "tools.forge": "none" },
            "How should branches": "leave",
        }
        assert.deepEqual(await runGuidedSetup(project.host()), { state: "left", step: "sheet" })
        assert.ok(project.read(KEPT))
        assert.equal(project.read(".piton"), undefined, "a sandbox can't create it")
    })

    it("keeps a private setup out of Git altogether", async () => {
        const project = new SetupProject({ servers: [], files: { "a.txt": "a" } })
        project.replies = { "Where do you keep": { "tools.tracker": "none", "tools.forge": "none" } }
        done(await runGuidedSetup(project.host(), { private: true }))
        assert.equal(project.git("status", "--porcelain"), "")
        assert.equal(project.read(".gitignore"), undefined)
        assert.ok(project.read(".piton/config.toml"))

        const tracked = new SetupProject()
        const outcome = await runGuidedSetup(tracked.host(), { private: true })
        assert.equal(outcome.state, "needs_help", "its server's file is in Git")
        assert.equal(tracked.forms.length, 0)
    })

    it("changes nothing in a project with a role on another server, whichever file sets it", async () => {
        const project = new SetupProject()
        done(await runGuidedSetup(project.host()))
        const shared = project.read(".piton/config.toml")!
        const forge =
            '[forge]\nprovider = "github"\nhost = "ghe.acme.com"\nmcp_server = "ghe"\nrepository = { owner = "o", repo = "r" }\n'
        const local = ".piton/config.local.toml"
        const start = async () => {
            clearSettingsCache()
            project.again({ "Where do you keep": { "tools.tracker": "none", "tools.forge": "none" } })
            const outcome = await runGuidedSetup(project.host())
            assert.equal(outcome.state, "needs_help")
            assert.deepEqual([project.asked, project.saves.length], [[], 0])
            return outcome.state === "needs_help" ? outcome.problem : ""
        }
        // Beside a tracker that works: setup would start from it, and take the forge for none.
        project.write(local, forge)
        assert.match(await start(), /forge is on ghe\.acme\.com, set in .*config\.local\.toml/)
        assert.deepEqual([project.read(".piton/config.toml"), project.read(local)], [shared, forge])
        project.write(local, "")
        project.write(".piton/config.toml", forge)
        assert.match(await start(), /config\.toml/)
        assert.equal(project.read(".piton/config.toml"), forge)
        // The other role's broken table hides neither it nor one that can't be read itself.
        const broken = '[workflows.tracker]\nprovider = "github"\n'
        project.write(".piton/config.toml", broken + forge)
        assert.match(await start(), /forge is on ghe\.acme\.com/)
        project.write(".piton/config.toml", broken + 'host = "ghe.acme.com"\n')
        assert.match(await start(), /tracker is on ghe\.acme\.com/)
        project.write(".piton/config.toml", broken + '"h\\u006fst" = "ghe.acme.com"\n')
        assert.match(await start(), /tracker is on ghe\.acme\.com/)
        project.write(".piton/config.toml", 'host = "ghe.acme.com\n')
        assert.match(await start(), /config\.toml can't be read far enough to tell which server the tracker is on/)
    })

    it("repairs a broken table that names no server", async () => {
        const project = new SetupProject()
        // A comment names none.
        project.write(".piton/config.toml", '[workflows.tracker]\n# host = "ghe.acme.com"\nprovider = "github"\n')
        done(await runGuidedSetup(project.host()))
        assert.equal(tracker(project).provider, "github")
    })

    it("ticks no permission again for a user who wants to be asked", async () => {
        const project = new SetupProject()
        const ticked = () => project.form("What may agents").fields!.find((field) => field.id === "allow")!
        project.replies = { "What may agents": "leave" }
        project.saved = () => ({ outcome: "denied", reason: "another branch format" })
        assert.equal((await runGuidedSetup(project.host())).state, "denied")
        const opened = ticked()
        assert.ok(opened.kind === "choices" && opened.chosen!.length > 0, "ticked until they answer")

        project.again()
        project.saved = () => undefined
        const report = done(await runGuidedSetup(project.host()))
        const again = ticked()
        assert.ok(again.kind === "choices")
        assert.deepEqual(again.chosen, [])
        assert.deepEqual(report.permissions.allow, [])
        assert.doesNotMatch(project.read(".piton/config.local.toml") ?? "", /mcp\(github/)
    })

    it("does nothing at GitHub without the approval", async () => {
        const project = new SetupProject()
        project.approve = () => ({ outcome: "denied", reason: "call it Roadmap", notes: [] })
        assert.deepEqual(await runGuidedSetup(project.host()), {
            state: "denied",
            step: "preview",
            reason: "call it Roadmap",
        })
        assert.equal(project.trackers.github.projects.length, 0)
        assert.deepEqual(project.trackers.githubLabels.writes, [])

        project.again()
        project.approve = () => ({ outcome: "not_answered", reason: "nobody answered" })
        assert.equal((await runGuidedSetup(project.host(), { from: "sheet" })).state, "not_answered")
        assert.equal(project.asked[0], "Use this setup?")

        project.again()
        project.approve = () => ({ outcome: "approved" })
        done(await runGuidedSetup(project.host()))
        assert.notEqual(project.asked[0], "Use this setup?", "it went on at the approval")
        assert.equal(project.trackers.github.projects.length, 1)
    })

    it("asks again when GitHub changed between the approval and the write", async () => {
        const project = new SetupProject()
        let asked = 0
        project.approve = () => {
            if (asked++ === 0) project.trackers.githubLabels.add("Kind: Chore")
            return { outcome: "approved" }
        }
        done(await runGuidedSetup(project.host()))
        assert.equal(project.approvals.length, 2)
        // The Project was made by the first yes: the second is about the labels alone.
        assert.doesNotMatch(subject(project), /Private Project/)
        assert.equal(project.trackers.github.projects.length, 1)
    })

    it("never creates a Project twice when the labels fail after it", async () => {
        const project = new SetupProject()
        project.trackers.githubLabels.failNextWrite = true
        const outcome = await runGuidedSetup(project.host())
        assert.equal(outcome.state, "needs_help")
        assert.equal(project.trackers.github.projects.length, 1)

        project.again()
        done(await runGuidedSetup(project.host()))
        assert.equal(project.trackers.github.projects.length, 1)
        assert.equal(project.approvals.length, 1)
    })

    it("offers the Project an interrupted creation left, and finishes it", async () => {
        const project = new SetupProject()
        project.trackers.github.loseNextProjectCreateResponse = true
        const outcome = await runGuidedSetup(project.host())
        assert.equal(outcome.state, "needs_help")
        assert.equal(outcome.state === "needs_help" && outcome.step, "sheet")

        project.again()
        done(await runGuidedSetup(project.host()))
        assert.equal(project.trackers.github.projects.length, 1)
        const names = project.trackers.github.projects[0].fields
            .find((field) => field.name === "Status")!
            .options!.map(({ name }) => name)
        assert.ok(names.includes("In Review"))
    })

    it("asks again about files that changed meanwhile", async () => {
        const project = new SetupProject()
        project.saved = (request) => {
            if (project.saves.length > 1) return undefined
            project.write(".gitignore", "target\n")
            return { outcome: "changed", files: [request.files.at(-1)!.path] }
        }
        done(await runGuidedSetup(project.host()))
        assert.equal(project.saves.length, 2)
        assert.equal(project.read(".gitignore"), "target\n/.piton/.local\n")
    })

    it("changes an existing setup from its sheet, with nothing to approve when nothing changes", async () => {
        const project = new SetupProject()
        done(await runGuidedSetup(project.host()))
        const before = project.read(".piton/config.toml")
        const writes = project.trackers.github.viewWrites.length

        project.again()
        const report = done(await runGuidedSetup(project.host()))
        assert.equal(project.asked[0], "Use this setup?")
        assert.deepEqual(project.approvals, [])
        assert.deepEqual(project.saves, [], "nor to save")
        assert.equal(project.read(".piton/config.toml"), before)
        assert.equal(project.trackers.github.viewWrites.length, writes)
        assert.equal(report.defaultStatus, "notNeeded")

        // A label group more: only its labels are created.
        project.again({
            "Which labels": [{ "more.add": "add", "group-name": "Area", "group-labels": "API, Web" }, {}],
        })
        done(await runGuidedSetup(project.host(), { from: "labels" }))
        assert.match(subject(project), /Area: API, Area: Web/)
        assert.deepEqual(Object.keys((tracker(project) as GitHubTracker).labels!.groups!.area.values), ["api", "web"])
    })

    it("adopts a Project as it is, with its own statuses, priorities, and view", async () => {
        const project = new SetupProject()
        const { github } = project.trackers
        github.initialViewCount = 2
        project.trackers.addProject("Roadmap", {
            statuses: ["Backlog", "Ready", "In progress", "Reviewing", "Done", "Canceled"],
            priorities: ["P0", "P1"],
            items: 9,
            shortDescription: "Ours",
            public: true,
        })
        project.replies = {
            "Use this setup?": { "setup.project": "Roadmap (#1)" },
            "Match Piton’s steps": { "adopt.todo": "Ready", "adopt.inReview": "Reviewing" },
        }
        done(await runGuidedSetup(project.host()))
        const saved = tracker(project) as GitHubTracker
        assert.deepEqual(saved.fields.status.values, {
            backlog: "Backlog",
            todo: "Ready",
            inProgress: "In progress",
            inReview: "Reviewing",
            done: "Done",
            canceled: "Canceled",
        })
        assert.deepEqual(saved.fields.priority.values, ["P0", "P1"])
        assert.deepEqual(github.viewWrites, [], "its view stays")
        assert.match(subject(project), /instead of “Ours”/)
        assert.equal(github.projects.length, 1)
        assert.equal(github.projects[0].public, true)
    })

    it("sends the user to GitHub for statuses a Project in use lacks", async () => {
        const project = new SetupProject()
        project.trackers.addProject("example", { statuses: ["Todo", "Done"], items: 4 })
        // The Project of the repository's name is what the sheet opens on; another title makes a new one.
        project.replies = {
            "needs more statuses": "leave",
            "Use this setup?": [{}, { "setup.project": { own: "Board" } }],
        }
        done(await runGuidedSetup(project.host()))
        assert.equal(project.trackers.github.projects.at(-1)!.title, "Board")
    })

    it("uses the organization's priority field when asked, and says who gets it", async () => {
        const project = new SetupProject()
        project.replies = {
            "Use this setup?": {
                "setup.other": "change",
                "other.priority-scope": "issue-create",
                "other.layout": "table",
                "view-fields": ["Title", "Status"],
            },
        }
        const outcome = await runGuidedSetup(project.host())
        done(outcome)
        assert.deepEqual(
            project.trackers.github.issueFields.map(({ name }) => name),
            ["Priority"],
        )
        assert.ok(project.approvals[0].notes!.some((note) => note.tone === "warning" && /acme/.test(note.text)))
        assert.equal((tracker(project) as GitHubTracker).fields.priority.scope, "issue")
    })

    it("says what can't work on the form it's about", async () => {
        const project = new SetupProject()
        project.replies = {
            "Use this setup?": [
                { "setup.statuses": "change", "status-todo": "Backlog" },
                {
                    "setup.branches": "username/identifier-title",
                    username: "a/b",
                    "setup.statuses": "change",
                    "status-todo": "Next",
                },
                { "setup.other": "change", "other.owner": { own: "nobody" } },
                "leave",
            ],
        }
        assert.equal((await runGuidedSetup(project.host())).state, "left")
        const warned = project.forms.slice(2).map((form) =>
            form
                .notes!.filter((note) => note.tone === "warning")
                .map(({ text }) => text)
                .join(),
        )
        assert.match(warned[0], /“Backlog”/)
        assert.match(warned[1], /a\/b/)
        assert.match(warned[2], /nobody/)
    })

    it("removes only the labels the user picked, and shows it as a loss", async () => {
        const project = new SetupProject()
        project.trackers.githubLabels.add("wontfix", { usage: 2 })
        project.trackers.githubLabels.add("question")
        project.replies = {
            "Which labels": { "more.others": "remove", remove: ["unknown:repository:repository:wontfix"] },
        }
        done(await runGuidedSetup(project.host()))
        assert.ok(project.approvals[0].notes!.some((note) => note.tone === "loss" && /wontfix/.test(note.text)))
        const labels = project.trackers.githubLabels.labels
        assert.ok(labels.find((label) => label.name === "wontfix")!.archived_at)
        assert.equal(labels.find((label) => label.name === "question")!.archived_at, null)
    })

    it("writes the fork intake with the rest, and reports what's left to do", async () => {
        const project = new SetupProject()
        project.replies = { "Use this setup?": { "setup.intake": "yes", "intake-secret": "BOARD_TOKEN" } }
        const report = done(await runGuidedSetup(project.host()))
        assert.match(project.read(".github/workflows/incoming-pr-project.yml")!, /secrets\.BOARD_TOKEN/)
        assert.ok(report.intake!.some((step) => step.kind === "actionsSecret"))
    })
})

describe("guided setup's servers", () => {
    it("registers a missing one with its own approval, then goes on after the reload", async () => {
        const project = new SetupProject({ servers: [] })
        project.env = { GITHUB_PERSONAL_ACCESS_TOKEN: "github-secret" }
        assert.deepEqual(await runGuidedSetup(project.host()), { state: "reloading" })
        assert.deepEqual(project.asked, ["Where do you keep work for this project?", "Connect GitHub"])
        assert.deepEqual(
            project.saves.map(({ files }) => files.map((file) => file.path)),
            [[`${project.root}/.piton/mcp.local.json`]],
        )
        assert.equal(project.git("status", "--porcelain"), "")
        assert.ok(!project.read(".piton/mcp.local.json")!.includes("github-secret"))

        // The reloaded session has the server.
        clearSettingsCache()
        project.again()
        const host = { ...project.host(), catalog: new SetupProject().host().catalog }
        done(await runGuidedSetup(host))
        assert.equal(project.asked[0], "Use this setup?")
    })

    it("reloads once the run has settled, and goes on once after it", async () => {
        const project = new SetupProject({ servers: [] })
        project.env = { GITHUB_PERSONAL_ACCESS_TOKEN: "github-secret" }
        assert.equal((await runGuidedSetup(project.host())).state, "reloading")

        const handlers = new Map<string, (event: unknown, ctx: unknown) => void>()
        const commands = new Map<string, { handler: (args: string, ctx: unknown) => Promise<void> }>()
        const sent: string[] = []
        const pi = {
            on: (name: string, handler: (event: unknown, ctx: unknown) => void) => handlers.set(name, handler),
            registerCommand: (name: string, command: { handler: (args: string, ctx: unknown) => Promise<void> }) =>
                commands.set(name, command),
            sendUserMessage: (text: string) => sent.push(text),
        }
        const reloadAfterRun = setupReload(pi as never, "go on")
        const settle = () => handlers.get("agent_settled")!({}, {})
        settle()
        assert.deepEqual(sent, [], "a run that asked for nothing reloads nothing")
        reloadAfterRun()
        settle()
        settle()
        assert.deepEqual(sent, [`/${RELOAD_COMMAND}`])
        let reloads = 0
        await commands.get(RELOAD_COMMAND)!.handler("", { reload: async () => void reloads++ })
        assert.equal(reloads, 1)

        const start = (reason: string) => handlers.get("session_start")!({ reason }, { cwd: project.root })
        start("startup")
        assert.equal(sent.length, 1, "another session of the project takes nothing over")
        start("reload")
        start("reload")
        assert.deepEqual(sent.slice(1), ["go on"])
    })

    it("says when its key isn't set, instead of reloading", async () => {
        const project = new SetupProject({ servers: [] })
        const outcome = await runGuidedSetup(project.host())
        assert.equal(outcome.state, "needs_help")
        assert.match(outcome.state === "needs_help" ? outcome.problem : "", /GITHUB_PERSONAL_ACCESS_TOKEN/)
        assert.ok(project.form("Connect GitHub").notes!.some((note) => note.tone === "warning"))
    })

    it("asks which repository when several remotes fit", async () => {
        const project = new SetupProject()
        project.git("remote", "add", "upstream", "https://github.com/other/example.git")
        project.replies = { "Which ones": { repository: "acme/example" } }
        done(await runGuidedSetup(project.host()))
        assert.ok(project.asked.includes("Which ones does this project use?"))
    })
})

describe("guided setup on Linear", () => {
    it("sets a project up when every form is sent as it opens", async () => {
        const project = new SetupProject({ servers: ["linear"], remote: null })
        project.replies = { "Where do you keep": { "tools.forge": "none" } }
        const report = done(await runGuidedSetup(project.host()))
        assert.deepEqual(project.asked, [
            "Where do you keep work for this project?",
            "Match Piton’s steps to your Linear statuses",
            "Which labels should Piton use?",
            "What may agents do on Linear without asking?",
            "Any rules for how agents work here?",
        ])
        assert.equal(project.approvals.length, 1)
        assert.match(subject(project), /“In Review”/)
        const saved = tracker(project) as LinearTracker
        assert.equal(saved.statuses.issues.inReview, "In Review")
        assert.equal(saved.statuses.projects.todo, "Planned")
        assert.equal(saved.labels!.groups!.kind.values.epic, undefined)
        assert.equal(loadProjectConfig(project.root).branches.format, "tracker")
        assert.equal(report.defaultStatus, "notNeeded")
    })

    it("asks only for the statuses that conflict, and never twice for one status", async () => {
        const project = new SetupProject({ servers: ["linear"], remote: null })
        // The default's name, on a status of another kind.
        project.trackers.linear.issues.push({
            id: "s-review",
            name: "In Review",
            type: "completed",
            color: "#000000",
            position: 9,
        })
        project.replies = {
            "Where do you keep": { "tools.forge": "none" },
            "Match Piton’s steps": [{ "issues.inReview": "existing:Done" }, { "issues.inReview": { own: "Review" } }],
        }
        done(await runGuidedSetup(project.host()))
        const open = project.forms[1].fields!.flatMap((field) =>
            field.kind === "settings"
                ? field.settings.filter((setting) => !setting.chosen).map(({ id }) => `${field.id}.${id}`)
                : [],
        )
        assert.deepEqual(open, ["issues.inReview"])
        assert.ok(project.forms[2].notes!.some((note) => /“Done”/.test(note.text)))
        assert.equal((tracker(project) as LinearTracker).statuses.issues.inReview, "Review")
    })
})
