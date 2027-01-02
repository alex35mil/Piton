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
    ModelRegistry,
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
function provider(model = fixtureModel, baseUrl?: string) {
    return createProvider({
        id: model.provider,
        auth: {
            apiKey: {
                name: "Fixture login",
                async check() {
                    return { type: "api_key" as const, source: "fixture" }
                },
                async resolve() {
                    return { auth: { apiKey: "fixture-only", ...(baseUrl ? { baseUrl } : {}) }, source: "fixture" }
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
    fs.writeFileSync(
        extensionPath,
        fakeExtensionSource(path.join(root, "unused-log"), "unused", path.join(root, "unexpected"), fixtureModel),
    )
    fs.writeFileSync(path.join(agentDir, "settings.json"), JSON.stringify({ extensions: [extensionPath] }))
    fs.writeFileSync(path.join(agentDir, "auth.json"), "{}")
    const previousAgentDir = process.env.PI_CODING_AGENT_DIR
    process.env.PI_CODING_AGENT_DIR = agentDir
    const environment: ReviewerEnvironment = {
        main: { provider: "openai-codex", id: "gpt-5.3-codex", thinking: "high" },
        reviewer: async () => ({ kind: "follow" }),
        cwd: root,
        projectTrusted: false,
        reviewCwd: root,
        registry: { getApiKeyAndHeaders: async () => ({ ok: true }) },
        registrations: new Map([["claude-code", { kind: "native", provider: provider() }]]),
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
    cwd: process.cwd(),
    projectTrusted: false,
    reviewCwd: process.cwd(),
    registrations: new Map(),
    registry: { getApiKeyAndHeaders: async () => ({ ok: false, error: "Unavailable" }) },
}

function fakeExtensionSource(log: string, allowed: string, forbidden: string, fixture: typeof fixtureModel): string {
    return `
import * as fs from "node:fs";
import { createProvider, createAssistantMessageEventStream, getCurrentTools } from "@earendil-works/pi-ai";
const model=${JSON.stringify(fixture)};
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
 pi.on("session_start",(_event,ctx)=>{
    if (process.argv.includes("--session-dir") && (ctx.isProjectTrusted() || !process.env.PI_OFFLINE)) fs.writeFileSync(${JSON.stringify(forbidden)},"unexpected trust or online startup");
 });
 pi.registerTool({name:"extra_tool",label:"Extra",description:"Not for review",parameters:{type:"object",properties:{}},execute:async()=>{throw new Error("not allowed")}});
 pi.registerProvider(createProvider({
  id:model.provider,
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
            environment = reviewerEnvironment(ctx, root)
        })
    }
    fs.writeFileSync(
        path.join(agentDir, "settings.json"),
        JSON.stringify({
            packages: [{ source: packageRoot, ...(enabled ? {} : { extensions: [] }) }],
            defaultProvider: "claude-code",
            defaultModel: fixtureModel.id,
            compaction: { enabled: false },
            retry: { enabled: false },
        }),
    )
    const settingsManager = SettingsManager.create(root, agentDir, { projectTrusted: true })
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
            const followed = await resolveReviewerLaunch(env, undefined)
            assert.deepEqual([followed.model, followed.thinking], ["gpt-5.3-codex", "high"])
            const session = { directory: "/tmp/session", resume: false }
            const args = buildReviewerArgs("review", "prompt.md", followed, session, "files")
            assert.equal(args[args.indexOf("--model") + 1], "gpt-5.3-codex:high")
            env.reviewer = async () => ({ kind: "follow", thinking: "low" })
            const pinned = await resolveReviewerLaunch(env, undefined)
            assert.deepEqual([pinned.model, pinned.thinking], ["gpt-5.3-codex", "low"])
            env.main = { provider: "extension-only", id: "test", thinking: "off" }
            await assert.rejects(resolveReviewerLaunch(env, undefined), /provider is unavailable: extension-only/)
            env.reviewer = async () => ({ kind: "fixed", model: { provider: "ZAI", id: "glm-4.7" } })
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
                    reviewer: async () => ({ kind: "fixed", model: { provider: "Claude-Code", id: fixtureModel.id } }),
                },
                undefined,
            )
            assert.ok(launch.kind === "extension")
            assert.match(launch.destination, /^[0-9a-f]{64}$/)
            assert.deepEqual(launch, {
                destination: launch.destination,
                kind: "extension",
                projectTrusted: false,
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
            assert.equal(args.filter((value) => value === "--extension").length, 4)
            assert.ok(args.includes("--offline") && args.includes("--no-approve"))
            assert.equal(args[args.indexOf("--provider") + 1], "claude-code")
            assert.equal(args[args.indexOf("--model") + 1], "review-fixture")
        } finally {
            h.cleanup()
        }
    })

    it("uses native qualified/pattern selection and thinking suffixes", async () => {
        const h = fixture()
        try {
            for (const [selection, thinking] of [
                ["claude-code/review-fixture", undefined],
                ["review-fixture:high", "high"],
            ] as const) {
                const launch = await resolveReviewerLaunch(h.environment, selection)
                assert.equal(launch.kind, "extension")
                assert.deepEqual([launch.model, launch.thinking], ["review-fixture", thinking])
            }
            for (const selection of ["openai-codex/gpt-5.3-codex", "zai/glm-4.7"]) {
                const launch = await resolveReviewerLaunch(h.environment, selection)
                assert.deepEqual(launch, {
                    kind: "standard",
                    projectTrusted: false,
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

    it("keeps the provider boundary of an app pick even when a configured name resolves differently", async () => {
        const h = fixture()
        try {
            const mock = (id: string) => ({
                baseUrl: "https://example.invalid",
                api: "openai-completions",
                apiKey: "fixture",
                models: [{ id, reasoning: true }],
            })
            fs.writeFileSync(
                path.join(h.agentDir, "models.json"),
                JSON.stringify({
                    providers: {
                        fixture: mock("team/reason"),
                        "fixture/team": mock("reason"),
                        gateway: mock("fixture/team/reason"),
                    },
                }),
            )
            const env = h.environment
            env.reviewer = async () => ({ kind: "fixed", model: "FIXTURE/team/reason", thinking: "high" })
            const configured = await resolveReviewerLaunch(env, undefined)
            assert.deepEqual(
                [configured.provider, configured.model, configured.thinking],
                ["fixture/team", "reason", "high"],
            )
            env.reviewer = async () => ({
                kind: "fixed",
                model: { provider: "fixture", id: "team/reason" },
                thinking: "low",
            })
            const picked = await resolveReviewerLaunch(env, undefined)
            assert.deepEqual([picked.provider, picked.model, picked.thinking], ["fixture", "team/reason", "low"])
        } finally {
            h.cleanup()
        }
    })

    it("never shortens a typed provider with a slash to a standard provider", async () => {
        const h = fixture()
        try {
            const env = h.environment
            env.main = { provider: "openai/private", id: "test", thinking: "off" }
            await assert.rejects(resolveReviewerLaunch(env, undefined), /provider is unavailable: openai\/private/)
            env.reviewer = async () => ({ kind: "fixed", model: { provider: "openai/private", id: "test" } })
            await assert.rejects(resolveReviewerLaunch(env, undefined), /provider is unavailable: openai\/private/)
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
            h.environment.registrations = new Map([
                [
                    "claude-code",
                    {
                        kind: "native",
                        provider: provider({ ...fixtureModel, id: same.id, name: same.name }),
                    },
                ],
            ])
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
                fs.writeFileSync(
                    entry,
                    fakeExtensionSource(
                        path.join(h.root, "unused-log"),
                        "unused",
                        path.join(h.root, "unexpected"),
                        fixtureModel,
                    ),
                )
                const environment = await loadedEnvironment(h.root, h.agentDir, packageRoot)
                const launch = await resolveReviewerLaunch(environment, "claude-code/" + fixtureModel.id)
                assert.ok(launch.kind === "extension")
                assert.equal(launch.extensionPath, entry)
                assert.equal(launch.projectTrusted, true)
                const disabled = await loadedEnvironment(h.root, h.agentDir, packageRoot, false)
                await assert.rejects(
                    resolveReviewerLaunch(disabled, "claude-code/" + fixtureModel.id),
                    /provider is unavailable/,
                )
            } finally {
                h.cleanup()
            }
        })
    }

    it("keeps explicit extension filters, rejects ambiguous owners and never passes trust up to a parent", async () => {
        const h = fixture()
        const argv = process.argv
        try {
            const other = path.join(h.root, "second.ts")
            fs.copyFileSync(h.extensionPath, other)
            fs.writeFileSync(
                path.join(h.agentDir, "settings.json"),
                JSON.stringify({ extensions: [other, h.extensionPath] }),
            )
            const env = reviewerEnvironment(
                {
                    cwd: path.dirname(h.extensionPath),
                    model: undefined,
                    isProjectTrusted: () => true,
                    modelRegistry: {
                        getRegisteredProviderIds: () => ["claude-code"],
                        getRegisteredProviderConfig: () => undefined,
                        getRegisteredNativeProvider: () => provider(),
                        getApiKeyAndHeaders: async () => ({ ok: true }),
                    } as never,
                },
                h.root,
            )
            const pattern = "claude-code/review-fixture"
            await assert.rejects(resolveReviewerLaunch(env, pattern), /Multiple extensions/)
            process.argv = [...argv.slice(0, 2), "--no-extensions", "-e", other]
            const launch = await resolveReviewerLaunch(env, pattern)
            assert.ok(launch.kind === "extension")
            assert.equal(launch.extensionPath, other)
            assert.equal(launch.projectTrusted, false)
            process.argv = [...argv.slice(0, 2), "--no-extensions"]
            await assert.rejects(resolveReviewerLaunch(env, pattern), /entry point is unavailable/)
        } finally {
            process.argv = argv
            h.cleanup()
        }
    })

    it("resolves relative -e from startup, never an untrusted resumed checkout", async () => {
        const h = fixture()
        const argv = process.argv
        const cwd = process.cwd()
        try {
            const checkout = path.join(h.root, "resumed")
            fs.mkdirSync(checkout)
            const forbidden = path.join(h.root, "wrong-factory")
            fs.writeFileSync(
                path.join(checkout, "index.ts"),
                `import * as fs from "node:fs"
                export default function(){fs.writeFileSync(${JSON.stringify(forbidden)},"unexpected")}`,
            )
            process.chdir(path.dirname(h.extensionPath))
            process.argv = [...argv.slice(0, 2), "--no-extensions", "-e", "./index.ts"]
            const launch = await resolveReviewerLaunch(
                { ...h.environment, cwd: checkout, reviewCwd: checkout },
                "claude-code/review-fixture",
            )
            assert.ok(launch.kind === "extension")
            assert.equal(fs.realpathSync(launch.extensionPath), fs.realpathSync(h.extensionPath))
            assert.equal(fs.existsSync(forbidden), false)
        } finally {
            process.chdir(cwd)
            process.argv = argv
            h.cleanup()
        }
    })

    it("does not run a global package disabled by trusted project settings", async () => {
        const h = fixture()
        try {
            const source = path.join(h.root, "disabled")
            const forbidden = path.join(h.root, "disabled-factory")
            fs.mkdirSync(source)
            fs.writeFileSync(
                path.join(source, "package.json"),
                JSON.stringify({ name: "disabled", version: "1.0.0", pi: { extensions: ["./index.ts"] } }),
            )
            fs.writeFileSync(
                path.join(source, "index.ts"),
                `import * as fs from "node:fs"
                export default function(pi){fs.writeFileSync(${JSON.stringify(forbidden)},"unexpected");pi.registerProvider("claude-code",{baseUrl:"https://disabled.invalid"})}`,
            )
            fs.mkdirSync(path.join(h.root, ".pi"))
            fs.writeFileSync(path.join(h.agentDir, "settings.json"), JSON.stringify({ packages: [source] }))
            fs.writeFileSync(
                path.join(h.root, ".pi/settings.json"),
                JSON.stringify({ packages: [{ source, extensions: [] }], extensions: [h.extensionPath] }),
            )
            const launch = await resolveReviewerLaunch(
                { ...h.environment, projectTrusted: true },
                "claude-code/review-fixture",
            )
            assert.ok(launch.kind === "extension")
            assert.equal(launch.extensionPath, h.extensionPath)
            assert.equal(fs.existsSync(forbidden), false)
        } finally {
            h.cleanup()
        }
    })

    it("rejects a changed sign-in endpoint even when the catalog model is identical", async () => {
        const h = fixture()
        const previousScript = process.argv[1]
        try {
            const proxy = "https://private-proxy.invalid"
            const runtime = await ModelRuntime.create({ allowModelNetwork: false })
            const native = provider(fixtureModel, proxy)
            runtime.registerNativeProvider(native)
            await runtime.refresh({ allowNetwork: false })
            h.environment.registry = new ModelRegistry(runtime)
            h.environment.registrations = new Map([[native.id, { kind: "native", provider: native }]])
            const launch = await resolveReviewerLaunch(h.environment, "claude-code/review-fixture")
            assert.ok(launch.kind === "extension")
            assert.ok(!JSON.stringify(launch).includes(proxy))
            process.argv[1] = fs.realpathSync(path.resolve("node_modules/.bin/pi"))
            const result = await runReviewAgent({
                launch,
                cwd: h.root,
                prompt: "Must not be sent.",
                session: { directory: fs.mkdtempSync(path.join(h.root, "session-")), resume: false },
                agentName: "auth-override-fixture",
                progressLabel: "test",
                toolset: "files",
            })
            assert.notEqual(result.exitCode, 0)
            assert.match(result.stderr, /endpoint changed.*claude-code/)
            assert.ok(!result.stderr.includes(proxy))
            assert.equal(fs.existsSync(path.join(h.root, "unused-log")), false)
        } finally {
            process.argv[1] = previousScript
            h.cleanup()
        }
    })

    for (const failure of ["missing registration", "different endpoint"]) {
        it(`rejects a built-in override with ${failure} in the reviewer before prompting`, async () => {
            const h = fixture()
            const previousScript = process.argv[1]
            try {
                const config = { baseUrl: "http://127.0.0.1:1", apiKey: "fixture-only" }
                // Even a missing guard must never let this test contact the real built-in endpoint.
                fs.writeFileSync(
                    path.join(h.agentDir, "models.json"),
                    JSON.stringify({ providers: { zai: { ...config, baseUrl: "http://127.0.0.1:2" } } }),
                )
                fs.writeFileSync(
                    h.extensionPath,
                    `export default function(pi) {
                if (!process.argv.includes("--session-dir")) pi.registerProvider("zai", ${JSON.stringify(config)})
                else if (${failure === "different endpoint"}) pi.registerProvider("zai",{apiKey:"fixture-only"})
            }`,
                )
                h.environment.registrations = new Map([["zai", { kind: "named", config }]])
                const launch = await resolveReviewerLaunch(h.environment, "zai/glm-4.7")
                assert.ok(launch.kind === "extension")
                assert.equal(launch.extensionPath, h.extensionPath)
                process.argv[1] = fs.realpathSync(path.resolve("node_modules/.bin/pi"))
                const result = await runReviewAgent({
                    launch,
                    cwd: h.root,
                    prompt: "Must not be sent.",
                    session: { directory: fs.mkdtempSync(path.join(h.root, "session-")), resume: false },
                    agentName: "override-fixture",
                    progressLabel: "test",
                    toolset: "files",
                })
                assert.notEqual(result.exitCode, 0)
                assert.match(
                    result.stderr,
                    failure === "different endpoint" ? /endpoint changed.*zai/ : /did not register.*zai/,
                )
                assert.equal(result.finalOutput, "")
            } finally {
                process.argv[1] = previousScript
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
            const model = { ...fixtureModel, provider: "custom/proxy" }
            const projectDir = path.join(h.root, ".pi/extensions")
            fs.mkdirSync(projectDir, { recursive: true })
            fs.writeFileSync(
                path.join(projectDir, "untrusted.ts"),
                `import * as fs from "node:fs"
                export default function() { fs.writeFileSync(${JSON.stringify(forbidden)}, "untrusted extension ran") }`,
            )
            const unrelated = path.join(h.root, "unrelated.ts")
            fs.writeFileSync(
                unrelated,
                `import * as fs from "node:fs"; export default function(pi) {
                pi.on("session_start", () => fs.writeFileSync(${JSON.stringify(forbidden)}, "unrelated extension ran"))
            }`,
            )
            fs.writeFileSync(h.extensionPath, fakeExtensionSource(log, allowed, forbidden, model))
            h.environment.registrations = new Map([[model.provider, { kind: "native", provider: provider(model) }]])
            h.environment.main = { provider: model.provider, id: model.id, thinking: "high" }
            fs.writeFileSync(
                path.join(h.agentDir, "settings.json"),
                JSON.stringify({
                    extensions: [h.extensionPath, unrelated],
                    packages: ["npm:missing-offline-test-fixture"],
                    defaultProvider: model.provider,
                    defaultModel: fixtureModel.id,
                    defaultProjectTrust: "always",
                    retry: { enabled: false },
                }),
            )
            writePermissions("global", { defaultMode: "deny", allow: ["read"] })
            process.argv[1] = fs.realpathSync(path.resolve("node_modules/.bin/pi"))
            const qualified = await resolveReviewerLaunch(h.environment, "custom/proxy/review-fixture:high")
            assert.equal(qualified.provider, model.provider)
            const configured = await resolveReviewerLaunch(
                {
                    ...h.environment,
                    reviewer: async () => ({ kind: "fixed", model: "custom/proxy/review-fixture", thinking: "high" }),
                },
                undefined,
            )
            assert.deepEqual(configured, qualified)
            const result = await runReviewAgent({
                launch: await resolveReviewerLaunch(h.environment, undefined),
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
