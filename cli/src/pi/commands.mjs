// Prints the commands a session in a workspace would list, as pi's `get_commands` does, and the files they came from:
// `{ "commands": [{ "name", "description", "source" }], "files": ["/path", ...] }` after a marker line. Loads the
// extensions, prompt templates, and skills with pi's own SDK and asks the extensions for more resources
// (`resources_discover`), with no session: no `session_start`, no MCP connection. Runs in the workspace's launch.
// node --input-type=module -e <source> -- <pi package> <workspace> <approve|no-approve>, the session's pi arguments as
// JSON on stdin.
//
// `ExtensionRunner`'s `emitResourcesDiscover`, the loader's `extendResources`, and pi's list of built-in extensions, which
// its CLI loads into every session (`/mcp` is one's), aren't documented API:
// docs/pi-findings.md records them as verified, with this script as the probe.
import { readFileSync } from "node:fs"
import { dirname } from "node:path"
import { pathToFileURL } from "node:url"

const [pkg, workspace, approve] = process.argv.slice(1)
// Discovery must not install packages ahead of the actual session.
process.env.PI_OFFLINE = "1"
const sdk = await import(pathToFileURL(`${pkg}/dist/index.js`).href)
const { isLocalPath, resolvePath } = await import(pathToFileURL(`${pkg}/dist/utils/paths.js`).href)
const { builtInExtensions } = await import(pathToFileURL(`${pkg}/dist/extensions/index.js`).href)
const args = sdk.parseArgs(JSON.parse(readFileSync(0, "utf8")))
const paths = (given) => given?.map((source) => (isLocalPath(source) ? resolvePath(source, workspace) : source))
const agentDir = sdk.getAgentDir()
const loader = new sdk.DefaultResourceLoader({
    cwd: workspace,
    agentDir,
    settingsManager: sdk.SettingsManager.create(workspace, agentDir, { projectTrusted: approve === "approve" }),
    additionalExtensionPaths: paths(args.extensions),
    additionalSkillPaths: paths(args.skills),
    additionalPromptTemplatePaths: paths(args.promptTemplates),
    extensionFactories: builtInExtensions,
    noExtensions: args.noExtensions,
    disabledBuiltinExtensions: args.noMcp ? ["mcp"] : undefined,
    noSkills: args.noSkills,
    noPromptTemplates: args.noPromptTemplates,
})
await loader.reload()

const { extensions, runtime } = loader.getExtensions()
const runner = new sdk.ExtensionRunner(extensions, runtime, workspace)
const found = await runner.emitResourcesDiscover(workspace, "startup")
const resources = (entries) =>
    entries.map(({ path, extensionPath }) => ({
        path,
        metadata: { source: extensionPath, scope: "temporary", origin: "top-level", baseDir: dirname(extensionPath) },
    }))
loader.extendResources({ skillPaths: resources(found.skillPaths), promptPaths: resources(found.promptPaths) })

const templates = loader.getPrompts().prompts
const { skills } = loader.getSkills()
const files = new Set([...found.skillPaths, ...found.promptPaths].map(({ path }) => path))
for (const extension of extensions) files.add(extension.resolvedPath)
for (const template of templates) files.add(template.filePath).add(dirname(template.filePath))
// A skill is a folder's SKILL.md, or a file: a new one beside it changes the folder that holds them.
for (const { filePath } of skills) {
    files.add(filePath).add(dirname(filePath)).add(dirname(dirname(filePath)))
}
const answer = {
    commands: [
        ...runner.getRegisteredCommands().map(({ invocationName, description }) => ({
            name: invocationName,
            description,
            source: "extension",
        })),
        ...templates.map(({ name, description }) => ({ name, description, source: "prompt" })),
        ...skills.map(({ name, description }) => ({ name: `skill:${name}`, description, source: "skill" })),
    ],
    files: [...files].filter((file) => file.startsWith("/")),
}
// Extensions can print during startup. Return only the answer after the marker.
process.stdout.write(`\n__PITON_COMMANDS__\n${JSON.stringify(answer)}\n`, () => process.exit(0))
