import { execFile } from "node:child_process"
import * as fs from "node:fs"
import * as path from "node:path"
import { promisify } from "node:util"
import {
    getPackageDir,
    ModelRuntime,
    parseArgs,
    resolveCliModel,
    type ExtensionContext,
} from "@earendil-works/pi-coding-agent"

import { channel, facts, type Reviewer } from "../../__lib/agent.js"
import { destination } from "./provider-guard.js"

type Registry = ExtensionContext["modelRegistry"]
type Registration =
    | { kind: "native"; provider: NonNullable<ReturnType<Registry["getRegisteredNativeProvider"]>> }
    | { kind: "named"; config: NonNullable<ReturnType<Registry["getRegisteredProviderConfig"]>> }

export interface ReviewerEnvironment {
    main: { provider: string; id: string; thinking: string } | undefined
    reviewer: (signal?: AbortSignal) => Promise<Reviewer>
    registrations: ReadonlyMap<string, Registration>
    registry: Pick<Registry, "getApiKeyAndHeaders">
    cwd: string
    projectTrusted: boolean
    reviewCwd: string
}

/** `model` is its ID in `provider`; without `thinking`, it runs at its own default. */
export type ReviewerLaunch = { provider: string; model: string; thinking?: string; projectTrusted: boolean } & (
    | { kind: "standard" }
    | { kind: "extension"; extensionPath: string; destination: string }
)

export class ReviewerSelectionError extends Error {}

export function reviewerEnvironment(
    ctx: Pick<ExtensionContext, "cwd" | "isProjectTrusted" | "model" | "modelRegistry" | "thinkingLevel">,
    reviewCwd: string,
): ReviewerEnvironment {
    const registry = ctx.modelRegistry
    const registrations = new Map<string, Registration>()
    for (const id of registry.getRegisteredProviderIds()) {
        const provider = registry.getRegisteredNativeProvider(id)
        const config = registry.getRegisteredProviderConfig(id)
        if (provider) registrations.set(id, { kind: "native", provider })
        else if (config) registrations.set(id, { kind: "named", config })
    }
    return {
        cwd: ctx.cwd,
        projectTrusted: ctx.isProjectTrusted(),
        reviewCwd,
        registrations,
        registry,
        main: ctx.model && { provider: ctx.model.provider, id: ctx.model.id, thinking: ctx.thinkingLevel ?? "off" },
        reviewer: async (signal) => {
            const current = channel()
            switch (current.kind) {
                case "noSession":
                    return { kind: "follow" }
                case "session": {
                    const [reviewer] = (await facts(current, signal)).reviewers
                    return reviewer
                }
            }
        },
    }
}

// The live registry knows the active providers, not which files supplied them. Use the title probe
// before binding, in a separate process: discovery runs extension factories, never the review prompt.
async function providerEntry(
    environment: ReviewerEnvironment,
    provider: string,
    signal?: AbortSignal,
): Promise<string> {
    const { extensions, noExtensions } = parseArgs(process.argv.slice(2))
    const source = await fs.promises.readFile(new URL("../../__lib/providers.mjs", import.meta.url), "utf8")
    const args = [
        "--input-type=module",
        "-e",
        source,
        "--",
        getPackageDir(),
        environment.cwd,
        environment.projectTrusted ? "approve" : "no-approve",
        "review",
        provider,
        JSON.stringify({ extensions, noExtensions, startupCwd: process.cwd() }),
    ]
    const remedy = `Check the enabled extension for ${provider} and reload Pi.`
    let result: unknown
    try {
        const { stdout } = await promisify(execFile)(process.execPath, args, {
            cwd: environment.cwd,
            env: { ...process.env, PI_OFFLINE: "1" },
            timeout: 30_000,
            signal,
        })
        const marker = "\n__PITON_PROVIDERS__\n"
        const index = stdout.lastIndexOf(marker)
        if (index < 0) throw new Error("No provider lookup result")
        result = JSON.parse(stdout.slice(index + marker.length))
    } catch (cause) {
        // The child's output can include private extension diagnostics.
        throw new ReviewerSelectionError(`Reviewer provider lookup failed. ${remedy}`, { cause })
    }
    if (result && typeof result === "object" && "kind" in result) {
        if (result.kind === "ambiguous")
            throw new ReviewerSelectionError(`Multiple extensions register ${provider}. Enable just one and reload Pi.`)
        if (
            result.kind === "owner" &&
            "extension" in result &&
            typeof result.extension === "string" &&
            path.isAbsolute(result.extension) &&
            fs.statSync(result.extension, { throwIfNoEntry: false })?.isFile()
        )
            return result.extension
    }
    throw new ReviewerSelectionError(`Reviewer provider entry point is unavailable. ${remedy}`)
}

export async function resolveReviewerLaunch(
    environment: ReviewerEnvironment,
    model: string | undefined,
    signal?: AbortSignal,
): Promise<ReviewerLaunch> {
    signal?.throwIfAborted()
    try {
        return await select(environment, model, signal)
    } catch (cause) {
        signal?.throwIfAborted()
        if (cause instanceof ReviewerSelectionError) throw cause
        throw new ReviewerSelectionError(cause instanceof Error ? cause.message : String(cause), { cause })
    }
}

async function select(
    environment: ReviewerEnvironment,
    model: string | undefined,
    signal?: AbortSignal,
): Promise<ReviewerLaunch> {
    const runtime = await ModelRuntime.create({ allowModelNetwork: false, signal })
    const providers = [...runtime.getProviders().map((p) => p.id), ...environment.registrations.keys()]
    let prefix: string | undefined
    if (model === undefined) {
        // A provider ID may itself contain slashes. Never parse a typed choice as a CLI pattern.
        const choice = await environment.reviewer(signal)
        switch (choice.kind) {
            case "follow": {
                const main = environment.main
                if (!main) throw new Error("No active main model to follow. Select a reviewer model.")
                prefix = main.provider
                model = `${main.id}:${choice.thinking ?? main.thinking}`
                break
            }
            case "fixed":
                if (typeof choice.model === "string") {
                    model = choice.model
                } else {
                    prefix = choice.model.provider
                    model = choice.model.id
                }
                if (choice.thinking) model += ":" + choice.thinking
                break
        }
    }
    if (prefix === undefined && model.includes("/")) {
        const pattern = model.toLowerCase()
        prefix =
            providers.filter((p) => pattern.startsWith(p.toLowerCase() + "/")).sort((a, b) => b.length - a.length)[0] ??
            pattern.split("/", 1)[0]
        model = model.slice(prefix.length + 1)
    }
    if (prefix !== undefined) {
        const requested = prefix.toLowerCase()
        const canonical = providers.find((id) => id.toLowerCase() === requested)
        if (!canonical)
            throw new Error(
                `Reviewer provider is unavailable: ${prefix}. Enable the provider and reload Pi or choose another reviewer.`,
            )
        prefix = canonical
    }
    const registered: string[] = []
    for (const [id, registration] of environment.registrations) {
        if (prefix !== undefined && id !== prefix) continue
        switch (registration.kind) {
            case "native":
                runtime.registerNativeProvider(registration.provider)
                break
            case "named":
                runtime.registerProvider(id, registration.config)
                break
        }
        registered.push(id)
    }
    if (registered.length) await runtime.refresh({ providers: registered, allowNetwork: false, signal })
    const selection = resolveCliModel({ cliProvider: prefix, cliModel: model, modelRuntime: runtime })
    if (selection.error) throw new Error(`Reviewer model selection failed: ${selection.error}`)
    if (!selection.model) throw new Error("Reviewer model selection did not resolve a provider; use provider/model.")
    const provider = selection.model.provider
    if (prefix !== undefined && provider !== prefix)
        throw new Error(`Reviewer model resolved to ${provider} instead of ${prefix}. Choose provider/model.`)
    // Standalone and incoming PR reviews can run at a parent root. Never widen the invoking trust.
    const projectTrusted =
        environment.projectTrusted && fs.realpathSync(environment.cwd) === fs.realpathSync(environment.reviewCwd)
    const launch = {
        provider,
        model: selection.model.id,
        ...(selection.thinkingLevel ? { thinking: selection.thinkingLevel } : {}),
        projectTrusted,
    }
    if (!environment.registrations.has(provider)) return { kind: "standard", ...launch }
    if (!runtime.hasConfiguredAuth(provider))
        throw new Error(
            `Reviewer authentication is unavailable for ${provider}. Sign in to the provider and reload Pi.`,
        )
    return {
        kind: "extension",
        ...launch,
        destination: await destination(selection.model, environment.registry),
        extensionPath: await providerEntry(environment, provider, signal),
    }
}
