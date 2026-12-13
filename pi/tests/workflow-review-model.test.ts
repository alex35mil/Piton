import { resetGlobalSettings } from "./host-runtime.ts"
import { writePermissions } from "./config-fixture.ts"

import assert from "node:assert/strict"
import * as fs from "node:fs"
import * as os from "node:os"
import * as path from "node:path"
import { describe, it } from "node:test"
import { createProvider, createAssistantMessageEventStream, type Model } from "@earendil-works/pi-ai"
import { getBuiltinModels } from "@earendil-works/pi-ai/providers/all"
import {
    createAgentSession,
    DefaultResourceLoader,
    ModelRuntime,
    SessionManager,
    SettingsManager,
    type ExtensionFactory,
} from "@earendil-works/pi-coding-agent"
import { buildReviewerArgs, runReviewAgent } from "../extensions/review/engine/agent.ts"
import {
    resolveReviewerLaunch,
    reviewerEnvironment,
    type ReviewerEnvironment,
} from "../extensions/review/engine/model.ts"

const fixtureModel: Model<"review-fixture"> = {
    id: "review-fixture",
    name: "Isolated reviewer fixture",
    provider: "claude-code",
    api: "review-fixture",
    baseUrl: "process://review-fixture",
    reasoning: true,
    input: ["text"],
    cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
    contextWindow: 65536,
    maxTokens: 4096,
}
function provider(model = fixtureModel) {
    return createProvider({
        id: "claude-code",
        auth: {
            apiKey: {
                name: "Fixture login",
                async check() {
                    return { type: "api_key" as const, source: "fixture" }
                },
                async resolve() {
                    return { auth: { apiKey: "fixture-only" }, source: "fixture" }
                },
            },
        },
        models: [model],
        api: {
            stream() {
                throw new Error("Selection tests must not generate")
            },
            streamSimple() {
                throw new Error("Selection tests must not generate")
            },
        },
    })
}
function fixture() {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), "workflow-review-model-"))
    const agentDir = path.join(root, "agent")
    const extensionPath = path.join(root, "provider/index.ts")
    fs.mkdirSync(agentDir)
    fs.mkdirSync(path.dirname(extensionPath))
    fs.writeFileSync(extensionPath, "export default function () {}\n")
    fs.writeFileSync(path.join(agentDir, "auth.json"), "{}")
    const previousAgentDir = process.env.PI_CODING_AGENT_DIR
    process.env.PI_CODING_AGENT_DIR = agentDir
    const environment: ReviewerEnvironment = {
        main: { provider: "openai-codex", id: "gpt-5.3-codex", thinking: "high" },
        reviewer: async () => ({ kind: "follow" }),
        claudeCode: { kind: "loaded", provider: provider(), extensionPath },
    }
    return {
        root,
        agentDir,
        extensionPath,
        environment,
        cleanup() {
            if (previousAgentDir === undefined) delete process.env.PI_CODING_AGENT_DIR
            else process.env.PI_CODING_AGENT_DIR = previousAgentDir
            fs.rmSync(root, { recursive: true, force: true })
        },
    }
}
const unavailable: ReviewerEnvironment = {
    main: undefined,
    reviewer: async () => ({ kind: "follow" }),
    claudeCode: { kind: "unavailable" },
}

function fakeExtensionSource(log: string, allowed: string, forbidden: string): string {
    return `
import * as fs from "node:fs";
import { createProvider, createAssistantMessageEventStream, getCurrentTools } from "@earendil-works/pi-ai";
const model=${JSON.stringify(fixtureModel)};
function streamFixture(model,context){
   const tools=getCurrentTools(context.messages).map(t=>t.name).sort();
   const results=context.messages.filter(m=>m.role==="toolResult");
   fs.writeFileSync(${JSON.stringify(log)},JSON.stringify({tools,results}));
   const probing=results.length===0;
   const content=probing ? [
    {type:"toolCall",id:"allowed-read",name:"read",arguments:{path:${JSON.stringify(allowed)}}},
    {type:"toolCall",id:"blocked-write",name:"write",arguments:{path:${JSON.stringify(forbidden)},content:"not allowed"}},
    {type:"toolCall",id:"blocked-bash",name:"bash",arguments:{command:"false"}},
    {type:"toolCall",id:"blocked-codemode",name:"codemode",arguments:{code:"text(1)"}}
   ] : [{type:"text",text:JSON.stringify({findings:[],signoff:"approved"})}];
   const message={role:"assistant",content,api:model.api,provider:model.provider,model:model.id,timestamp:Date.now(),stopReason:probing?"toolUse":"stop",usage:{input:1,output:1,cacheRead:0,cacheWrite:0,totalTokens:2,cost:{input:0,output:0,cacheRead:0,cacheWrite:0,total:0}}};
   const stream=createAssistantMessageEventStream();stream.push({type:"start",partial:message});stream.push({type:"done",reason:message.stopReason,message});stream.end();return stream;
}
export default function(pi){
 pi.registerCommand("claude-code-status",{description:"Fixture status",handler:async()=>{}});
 pi.registerProvider(createProvider({
  id:"claude-code",
  auth:{apiKey:{name:"Fixture login",check:async()=>({type:"api_key",source:"fixture"}),resolve:async()=>({auth:{apiKey:"fixture-only"},source:"fixture"})}},
  models:[model],
  api:{stream:streamFixture,streamSimple:streamFixture}
 }));
}
`
}

async function loadedEnvironment(root: string, agentDir: string, packageRoot: string, enabled = true) {
    let environment: ReviewerEnvironment | undefined
    const capture: ExtensionFactory = (pi) => {
        pi.on("session_start", (_event, ctx) => {
            environment = reviewerEnvironment(pi, ctx)
        })
    }
    const settingsManager = SettingsManager.inMemory({
        packages: [{ source: packageRoot, ...(enabled ? {} : { extensions: [] }) }],
        defaultProvider: "claude-code",
        defaultModel: fixtureModel.id,
        compaction: { enabled: false },
        retry: { enabled: false },
    })
    settingsManager.setProjectTrusted(true)
    const loader = new DefaultResourceLoader({
        cwd: root,
        agentDir,
        settingsManager,
        extensionFactories: [capture],
        noSkills: true,
        noPromptTemplates: true,
        noThemes: true,
        noContextFiles: true,
    })
    await loader.reload()
    assert.deepEqual(loader.getExtensions().errors, [])
    const modelRuntime = await ModelRuntime.create({
        modelsPath: null,
        authPath: path.join(agentDir, "auth.json"),
        refreshOnCreate: false,
    })
    const { session } = await createAgentSession({
        cwd: root,
        agentDir,
        settingsManager,
        modelRuntime,
        model: fixtureModel,
        resourceLoader: loader,
        sessionManager: SessionManager.inMemory(root),
        noTools: "all",
    })
    try {
        await session.bindExtensions({ mode: "print" })
        assert.ok(environment)
        return environment
    } finally {
        await session.extensionRunner.emit({ type: "session_shutdown", reason: "quit" })
        session.dispose()
    }
}

describe("reviewer provider loading", () => {
    it("follows the live model, pins thinking and accepts an independent reviewer or a per-call override", async () => {
        const h = fixture()
        try {
            await assert.rejects(resolveReviewerLaunch(unavailable, undefined), /No active/)
            const env = h.environment
            assert.equal((await resolveReviewerLaunch(env, undefined)).model, "gpt-5.3-codex:high")
            env.reviewer = async () => ({ kind: "follow", thinking: "low" })
            assert.equal((await resolveReviewerLaunch(env, undefined)).model, "gpt-5.3-codex:low")
            env.main = { provider: "extension-only", id: "test", thinking: "off" }
            await assert.rejects(resolveReviewerLaunch(env, undefined), /Unsupported reviewer provider extension-only/)
            env.reviewer = async () => ({ kind: "fixed", model: { provider: "zai", id: "glm-4.7" } })
            assert.equal((await resolveReviewerLaunch(env, undefined)).model, "glm-4.7")
            assert.equal((await resolveReviewerLaunch(env, "openai-codex/gpt-5.3-codex")).model, "gpt-5.3-codex")
        } finally {
            h.cleanup()
        }
    })

    it("pins an independent Claude Code reviewer and keeps explicit isolation flags", async () => {
        const h = fixture()
        try {
            const launch = await resolveReviewerLaunch(
                {
                    ...h.environment,
                    reviewer: async () => ({ kind: "fixed", model: { provider: "claude-code", id: fixtureModel.id } }),
                },
                undefined,
            )
            assert.deepEqual(launch, {
                kind: "claude-code",
                provider: "claude-code",
                model: "review-fixture",
                extensionPath: h.extensionPath,
            })
            const args = buildReviewerArgs(
                "review",
                "prompt.md",
                launch,
                { directory: "/tmp/session", resume: false },
                "files",
            )
            assert.equal(args[args.indexOf("--tools") + 1], "read,grep,find,ls")
            for (const flag of ["--no-extensions", "--no-skills", "--no-prompt-templates"])
                assert.ok(args.includes(flag))
            assert.equal(args[args.indexOf("--session-dir") + 1], "/tmp/session")
            assert.equal(args.includes("--no-session"), false)
            assert.equal(args.includes("--continue"), false)
            const resumed = buildReviewerArgs(
                "review",
                "prompt.md",
                launch,
                { directory: "/tmp/session", resume: true },
                "files",
            )
            assert.deepEqual(
                resumed.filter((value) => !args.includes(value)),
                ["--continue"],
            )
            assert.equal(args.filter((value) => value === "--extension").length, 3)
            assert.equal(args[args.indexOf("--provider") + 1], "claude-code")
            assert.equal(args[args.indexOf("--model") + 1], "review-fixture")
        } finally {
            h.cleanup()
        }
    })

    it("uses native qualified/pattern selection and thinking suffixes", async () => {
        const h = fixture()
        try {
            for (const selection of ["claude-code/review-fixture", "review-fixture:high"]) {
                const launch = await resolveReviewerLaunch(h.environment, selection)
                assert.equal(launch.kind, "claude-code")
                assert.equal(launch.model, selection.replace(/^claude-code\//, ""))
            }
            for (const selection of ["openai-codex/gpt-5.3-codex", "zai/glm-4.7"]) {
                const launch = await resolveReviewerLaunch(h.environment, selection)
                assert.deepEqual(launch, {
                    kind: "standard",
                    provider: selection.split("/")[0],
                    model: selection.split("/")[1],
                })
                assert.equal(
                    buildReviewerArgs(
                        "review",
                        "prompt.md",
                        launch,
                        { directory: "/tmp/session", resume: false },
                        "files",
                    ).filter((value) => value === "--extension").length,
                    2,
                )
            }
        } finally {
            h.cleanup()
        }
    })

    it("reports missing or deleted providers without installation or fallback", async () => {
        await assert.rejects(
            resolveReviewerLaunch(unavailable, "claude-code/review-fixture"),
            /provider is unavailable/,
        )
        await assert.rejects(
            resolveReviewerLaunch(
                {
                    ...unavailable,
                    reviewer: async () => ({ kind: "fixed", model: { provider: "claude-code", id: fixtureModel.id } }),
                },
                undefined,
            ),
            /provider is unavailable/,
        )
        const h = fixture()
        try {
            fs.rmSync(h.extensionPath)
            await assert.rejects(
                resolveReviewerLaunch(
                    {
                        ...h.environment,
                        reviewer: async () => ({
                            kind: "fixed",
                            model: { provider: "claude-code", id: fixtureModel.id },
                        }),
                    },
                    undefined,
                ),
                /entry point is unavailable/,
            )
        } finally {
            h.cleanup()
        }
    })

    it("never shortens a typed provider with a slash to a standard provider", async () => {
        const h = fixture()
        try {
            const env = h.environment
            env.main = { provider: "openai/private", id: "test", thinking: "off" }
            await assert.rejects(resolveReviewerLaunch(env, undefined), /Unsupported reviewer provider openai\/private/)
            env.reviewer = async () => ({ kind: "fixed", model: { provider: "openai/private", id: "test" } })
            await assert.rejects(resolveReviewerLaunch(env, undefined), /Unsupported reviewer provider openai\/private/)
        } finally {
            h.cleanup()
        }
    })

    it("keeps the chosen provider when another authenticated provider has the qualified id", async () => {
        const h = fixture()
        try {
            const model = getBuiltinModels("zai")[0]!
            fs.writeFileSync(
                path.join(h.agentDir, "models.json"),
                JSON.stringify({
                    providers: {
                        gateway: {
                            baseUrl: "https://example.invalid",
                            api: "openai-completions",
                            apiKey: "fixture",
                            models: [{ id: "zai/" + model.id }],
                        },
                    },
                }),
            )
            h.environment.main = { provider: "zai", id: model.id, thinking: "off" }
            const launch = await resolveReviewerLaunch(h.environment, undefined)
            assert.equal(launch.provider, "zai")
            const args = buildReviewerArgs("review", "prompt.md", launch, { directory: h.root, resume: false }, "files")
            assert.equal(args[args.indexOf("--provider") + 1], "zai")
            assert.equal(args[args.indexOf("--model") + 1], model.id + ":off")
        } finally {
            h.cleanup()
        }
    })

    it("rejects a native ambiguous model instead of guessing its provider", async () => {
        const h = fixture()
        try {
            fs.writeFileSync(
                path.join(h.agentDir, "models.json"),
                JSON.stringify({ providers: { anthropic: { apiKey: "fixture-only" } } }),
            )
            const same = getBuiltinModels("anthropic")[0]
            assert.ok(same)
            h.environment.claudeCode = {
                kind: "loaded",
                provider: provider({ ...fixtureModel, id: same.id, name: same.name }),
                extensionPath: h.extensionPath,
            }
            await assert.rejects(resolveReviewerLaunch(h.environment, same.id), /ambiguous across providers/)
        } finally {
            h.cleanup()
        }
    })

    for (const layout of [
        "local",
        "npm/node_modules/@earendil-works/pi-claude-code",
        "git/github.com/earendil-works/pi-claude-code",
    ]) {
        it(`uses native enabled entry-point provenance in ${layout} locations`, async () => {
            const h = fixture()
            try {
                const packageRoot = path.join(h.root, layout)
                fs.mkdirSync(path.join(packageRoot, "src"), { recursive: true })
                const entry = path.join(packageRoot, "src/index.ts")
                fs.writeFileSync(
                    path.join(packageRoot, "package.json"),
                    JSON.stringify({
                        name: "@earendil-works/pi-claude-code",
                        version: "0.1.0",
                        pi: { extensions: ["./src/index.ts"] },
                    }),
                )
                fs.writeFileSync(entry, fakeExtensionSource(path.join(h.root, "unused-log"), "unused", "unused"))
                const environment = await loadedEnvironment(h.root, h.agentDir, packageRoot)
                assert.equal(environment.claudeCode.kind, "loaded")
                if (environment.claudeCode.kind === "loaded") assert.equal(environment.claudeCode.extensionPath, entry)
                const disabled = await loadedEnvironment(h.root, h.agentDir, packageRoot, false)
                assert.equal(disabled.claudeCode.kind, "unavailable")
            } finally {
                h.cleanup()
            }
        })
    }

    it("runs the real reviewer subprocess with only read-only tools and blocks undeclared actions", async () => {
        const h = fixture()
        const previousScript = process.argv[1]
        try {
            const log = path.join(h.root, "requests.json")
            const allowed = path.join(h.root, "allowed.txt")
            const forbidden = path.join(h.root, "forbidden.txt")
            fs.writeFileSync(allowed, "READ_ONLY_OK")
            fs.writeFileSync(h.extensionPath, fakeExtensionSource(log, allowed, forbidden))
            fs.writeFileSync(
                path.join(h.agentDir, "settings.json"),
                JSON.stringify({
                    defaultProvider: "claude-code",
                    defaultModel: fixtureModel.id,
                    defaultProjectTrust: "always",
                    retry: { enabled: false },
                }),
            )
            writePermissions("global", { defaultMode: "deny", allow: ["read"] })
            process.argv[1] = fs.realpathSync(path.resolve("node_modules/.bin/pi"))
            const result = await runReviewAgent({
                launch: await resolveReviewerLaunch(h.environment, "claude-code/" + fixtureModel.id),
                cwd: h.root,
                prompt: "Return the structured review report.",
                session: { directory: fs.mkdtempSync(path.join(h.root, "session-")), resume: false },
                agentName: "isolation-fixture",
                progressLabel: "test",
                toolset: "files",
            })
            assert.equal(result.exitCode, 0, result.stderr)
            assert.match(result.finalOutput, /"signoff":"approved"/)
            const captured = JSON.parse(fs.readFileSync(log, "utf8"))
            assert.deepEqual(captured.tools, ["find", "grep", "ls", "read"])
            assert.match(
                JSON.stringify(captured.results.find((r: { toolName: string }) => r.toolName === "read")),
                /READ_ONLY_OK/,
            )
            for (const name of ["write", "bash", "codemode"]) {
                const outcome = captured.results.find((r: { toolName: string }) => r.toolName === name)
                assert.ok(outcome?.isError, `${name} must be unavailable`)
            }
            assert.equal(fs.existsSync(forbidden), false)
        } finally {
            process.argv[1] = previousScript
            resetGlobalSettings()
            h.cleanup()
        }
    })
})
