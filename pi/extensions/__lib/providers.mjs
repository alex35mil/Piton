// Shared Node probe. Load Pi's enabled extension factories with the invoking workspace's trust but no
// session (no session_start or MCP connections). Runs inside the caller's runtime, never in the reviewer.
// node --input-type=module -e <source> -- <pi package> <workspace> <approve|no-approve> title [pattern]
// or: ... main <pattern> or list (session arguments as JSON on stdin)
// or: ... review <provider> <JSON extension options>. Nothing else from the parent CLI is replayed.
//
// The registration fields read here (`pendingProviderRegistrations`, `pendingNativeProviderRegistrations` on the
// extension runtime) aren't documented API: docs/pi-findings.md records them as verified, with this script as the probe.
import { readFileSync } from "node:fs"
import { pathToFileURL } from "node:url"

const [pkg, workspace, approve, purpose, selection, options] = process.argv.slice(1)
// Discovery must not install packages ahead of the actual session.
if (purpose === "main" || purpose === "list") process.env.PI_OFFLINE = "1"
const sdk = await import(pathToFileURL(`${pkg}/dist/index.js`).href)
const projectTrusted = approve === "approve"
const agentDir = sdk.getAgentDir()
const settings = sdk.SettingsManager.create(workspace, agentDir, { projectTrusted })
const resources =
    purpose === "review"
        ? JSON.parse(options)
        : purpose === "main" || purpose === "list"
          ? { ...sdk.parseArgs(JSON.parse(readFileSync(0, "utf8"))), startupCwd: workspace }
          : {}
// Pi resolves local CLI paths from startup, not the resumed session's cwd.
const { isLocalPath, resolvePath } = await import(pathToFileURL(`${pkg}/dist/utils/paths.js`).href)
const loader = new sdk.DefaultResourceLoader({
    cwd: workspace,
    agentDir,
    settingsManager: settings,
    additionalExtensionPaths: resources.extensions?.map((source) =>
        isLocalPath(source) ? resolvePath(source, resources.startupCwd) : source,
    ),
    noExtensions: resources.noExtensions,
})
// Trust is already known. Asking for a preliminary trust pass would run globally enabled
// packages even when trusted project settings disable them.
await loader.reload()
const runtime = loader.getExtensions().runtime

// Pi binds named registrations before native ones. Read their source paths before binding empties both queues.
const registrations = [
    ...runtime.pendingProviderRegistrations.map(({ name, config, extensionPath }) => ({
        id: name,
        extensionPath,
        register: (models) => models.registerProvider(name, config),
    })),
    ...runtime.pendingNativeProviderRegistrations.map(({ provider, extensionPath }) => ({
        id: provider.id,
        extensionPath,
        register: (models) => models.registerNativeProvider(provider),
    })),
]

// Extensions can print during startup. Return only the lookup result after the marker.
const answer = purpose === "review" ? owner(selection) : await resolveModel(selection)
const marker = purpose === "list" ? "__PITON_MODELS__" : "__PITON_PROVIDERS__"
process.stdout.write(`\n${marker}\n${JSON.stringify(answer)}\n`, () => process.exit(0))

function owner(id) {
    const paths = new Set(registrations.filter((r) => r.id === id).map((r) => r.extensionPath))
    if (!paths.size) return { kind: "missing" }
    if (paths.size > 1) return { kind: "ambiguous" }
    return { kind: "owner", extension: [...paths][0] }
}

async function resolveModel(pattern) {
    const models = await sdk.ModelRuntime.create({ allowModelNetwork: false })
    const owners = new Map()
    for (const registration of registrations) {
        registration.register(models)
        owners.set(registration.id, registration.extensionPath)
    }
    await models.refresh({ providers: [...owners.keys()], allowNetwork: false })

    if (purpose === "list") return listModels(models)

    let cliProvider
    let cliModel = pattern
    if (!pattern) {
        cliProvider = settings.getDefaultProvider()
        cliModel = settings.getDefaultModel()
        if (!cliProvider || !cliModel) return { kind: "no_default_model" }
    } else if (pattern.includes("/")) {
        // pi permits slashes in provider IDs. Match the longest registered prefix.
        cliProvider =
            models
                .getProviders()
                .map((p) => p.id)
                .filter((id) => pattern.toLowerCase().startsWith(id.toLowerCase() + "/"))
                .sort((a, b) => b.length - a.length)[0] ?? pattern.split("/", 1)[0]
        cliModel = pattern.slice(cliProvider.length + 1)
    }
    const selection = sdk.resolveCliModel({ cliProvider, cliModel, modelRuntime: models })
    if (
        selection.error ||
        !selection.model ||
        (cliProvider && selection.model.provider.toLowerCase() !== cliProvider.toLowerCase())
    )
        return { kind: "unknown_model", message: selection.error ?? `no model matches ${cliModel} from ${cliProvider}` }
    const model = selection.model
    const thinking = selection.thinkingLevel ? `:${selection.thinkingLevel}` : ""
    return {
        kind: "found",
        model: { provider: model.provider, id: model.id + thinking },
        extension: owners.get(model.provider) ?? null,
    }
}

async function listModels(models) {
    const { findPackageJSON } = await import("node:module")
    const resolver = await import(pathToFileURL(`${pkg}/dist/core/model-resolver.js`).href)
    const piAi = findPackageJSON("@earendil-works/pi-ai", pathToFileURL(`${pkg}/dist/index.js`)).replace(
        /package\.json$/,
        "",
    )
    const ai = await import(pathToFileURL(`${piAi}dist/index.js`).href)

    // getAvailable waits for a fresh availability pass after all extension registrations.
    const available = [...(await models.getAvailable())]
    const preferences = {
        isContinuing: false,
        defaultProvider: settings.getDefaultProvider(),
        defaultModelId: settings.getDefaultModel(),
        defaultThinkingLevel: settings.getDefaultThinkingLevel(),
        modelThinkingLevels: settings.getAllModelThinkingLevels(),
        modelRuntime: models,
    }
    const initial = await resolver.findInitialModel({ ...preferences, scopedModels: [] })
    const thinking = initial.model ? ai.clampThinkingLevel(initial.model, initial.thinkingLevel) : "off"

    return {
        providers: models.getProviders().map((provider) => provider.id),
        models: await Promise.all(
            available.map(async (model) => ({
                provider: model.provider,
                id: model.id,
                name: model.name ?? model.id,
                thinking: ai.getSupportedThinkingLevels(model),
                default_thinking: ai.clampThinkingLevel(
                    model,
                    (await resolver.findInitialModel({ ...preferences, scopedModels: [{ model }] })).thinkingLevel,
                ),
            })),
        ),
        default: {
            model: initial.model ? { provider: initial.model.provider, id: initial.model.id } : null,
            thinking,
        },
    }
}
