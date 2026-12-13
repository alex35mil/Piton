// Resolves a pi model pattern to the model it names and the extension that provides it, through pi's own SDK: the
// user's extensions load as pi would load them in the workspace (settings, packages, project trust), with no session,
// so nothing reaches `session_start` and no MCP server connects. Run by the daemon where the workspace's sessions run
// (inside the launch's sandbox for a sandboxed project): it runs the user's extension code.
//
// Run as `node --input-type=module -e <this script> -- <pi package folder> <workspace> <approve|no-approve> [pattern]`
// (under `-e`, the arguments start at `process.argv[1]`). Without a pattern, pi's default model from settings. Prints
// one JSON object on its own line after the marker line `__PITON_PROVIDERS__` (extensions may print while they load):
//   { "kind": "found", "model": { "provider", "id" }, "extension": "<file>" | null }
//   { "kind": "unknown_model", "message": "..." }
//   { "kind": "no_default_model" }
//
// The registration fields read here (`pendingProviderRegistrations`, `pendingNativeProviderRegistrations` on the
// extension runtime) aren't documented API: docs/pi-findings.md records them as verified, with this script as the probe.
import { pathToFileURL } from "node:url"

const [pkg, workspace, approve, pattern] = process.argv.slice(1)
const sdk = await import(pathToFileURL(`${pkg}/dist/index.js`).href)
const projectTrusted = approve === "approve"
const agentDir = sdk.getAgentDir()
const settings = sdk.SettingsManager.create(workspace, agentDir, { projectTrusted })
const loader = new sdk.DefaultResourceLoader({ cwd: workspace, agentDir, settingsManager: settings })
await loader.reload({ resolveProjectTrust: async () => projectTrusted })
const runtime = loader.getExtensions().runtime

// Each extension provider, with the file that registered it; a later registration of the same provider wins, as in pi.
const owners = new Map()
const models = await sdk.ModelRuntime.create({ allowModelNetwork: false })
for (const { name, config, extensionPath } of runtime.pendingProviderRegistrations ?? []) {
    models.registerProvider(name, config)
    owners.set(name, extensionPath)
}
for (const { provider, extensionPath } of runtime.pendingNativeProviderRegistrations ?? []) {
    models.registerNativeProvider(provider)
    owners.set(provider.id, extensionPath)
}
await models.refresh({ providers: [...owners.keys()], allowNetwork: false })

const print = (value) => {
    process.stdout.write(`\n__PITON_PROVIDERS__\n${JSON.stringify(value)}\n`)
    process.exit(0)
}

let cliProvider
let cliModel = pattern
if (!pattern) {
    cliProvider = settings.getDefaultProvider()
    cliModel = settings.getDefaultModel()
    if (!cliProvider || !cliModel) print({ kind: "no_default_model" })
} else if (pattern.includes("/")) {
    // pi permits slashes in provider IDs. Match the longest registered prefix.
    cliProvider = models.getProviders().map(p => p.id)
        .filter(id => pattern.toLowerCase().startsWith(id.toLowerCase() + "/"))
        .sort((a, b) => b.length - a.length)[0] ?? pattern.split("/", 1)[0]
    cliModel = pattern.slice(cliProvider.length + 1)
}
const selection = sdk.resolveCliModel({ cliProvider, cliModel, modelRuntime: models })
if (selection.error || !selection.model || (cliProvider && selection.model.provider.toLowerCase() !== cliProvider.toLowerCase()))
    print({ kind: "unknown_model", message: selection.error ?? `no model matches ${cliModel} from ${cliProvider}` })
const model = selection.model
const thinking = selection.thinkingLevel ? `:${selection.thinkingLevel}` : ""
print({ kind: "found", model: { provider: model.provider, id: model.id + thinking }, extension: owners.get(model.provider) ?? null })
