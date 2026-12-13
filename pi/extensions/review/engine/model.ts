import * as fs from "node:fs"
import {
    ModelRuntime,
    resolveCliModel,
    type ExtensionAPI,
    type ExtensionContext,
} from "@earendil-works/pi-coding-agent"
import type { Provider } from "@earendil-works/pi-ai"

import { channel, facts, type Reviewer } from "../../__lib/agent.js"

export interface ReviewerEnvironment {
    main: { provider: string; id: string; thinking: string } | undefined
    reviewer: (signal?: AbortSignal) => Promise<Reviewer>
    claudeCode: { kind: "loaded"; provider: Provider; extensionPath: string } | { kind: "unavailable" }
}

export type ReviewerLaunch =
    | { kind: "standard"; provider: string; model: string }
    | { kind: "claude-code"; provider: "claude-code"; model: string; extensionPath: string }

export class ReviewerSelectionError extends Error {}

/** Native command provenance already reflects package resolution, resource filters and project trust. */
export function reviewerEnvironment(
    pi: Pick<ExtensionAPI, "getCommands">,
    ctx: Pick<ExtensionContext, "model" | "modelRegistry" | "thinkingLevel">,
): ReviewerEnvironment {
    const provider = ctx.modelRegistry.getRegisteredNativeProvider("claude-code")
    const command = pi
        .getCommands()
        .find((command) => command.name === "claude-code-status" && command.source === "extension")
    return {
        main: ctx.model && { provider: ctx.model.provider, id: ctx.model.id, thinking: ctx.thinkingLevel ?? "off" },
        reviewer: async (signal) => {
            const current = channel()
            switch (current.kind) {
                case "noSession":
                    return { kind: "follow" }
                case "session":
                    return (await facts(current, signal)).reviewer
            }
        },
        claudeCode:
            provider && command
                ? { kind: "loaded", provider, extensionPath: command.sourceInfo.path }
                : { kind: "unavailable" },
    }
}

function claudeLaunch(environment: ReviewerEnvironment, model: string): ReviewerLaunch {
    if (environment.claudeCode.kind !== "loaded")
        throw new Error(
            "Claude Code reviewer provider is unavailable. Install and enable pi-claude-code, log in with Claude Code, and reload Pi before selecting claude-code/model. No provider was installed or substituted.",
        )
    const extensionPath = environment.claudeCode.extensionPath
    if (!fs.existsSync(extensionPath) || !fs.statSync(extensionPath).isFile())
        throw new Error(
            "The loaded Claude Code provider entry point is unavailable. Restore its configured package and reload Pi; the reviewer will not install or substitute a provider.",
        )
    return { kind: "claude-code", provider: "claude-code", model, extensionPath }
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
        throw new ReviewerSelectionError(cause instanceof Error ? cause.message : String(cause), { cause })
    }
}

async function select(
    environment: ReviewerEnvironment,
    model: string | undefined,
    signal?: AbortSignal,
): Promise<ReviewerLaunch> {
    const runtime = await ModelRuntime.create({ allowModelNetwork: false, signal })
    const providers = runtime.getProviders().map((p) => p.id.toLowerCase())
    let prefix: string | undefined
    if (model === undefined) {
        // A provider ID may itself contain slashes. Never parse a typed choice as a CLI pattern.
        const choice = await environment.reviewer(signal)
        switch (choice.kind) {
            case "follow": {
                const main = environment.main
                if (!main) throw new Error("No active main model to follow. Select a reviewer model.")
                prefix = main.provider.toLowerCase()
                model = `${main.id}:${choice.thinking ?? main.thinking}`
                break
            }
            case "fixed":
                prefix = choice.model.provider.toLowerCase()
                model = choice.model.id + (choice.thinking ? ":" + choice.thinking : "")
                break
        }
    } else if (model.includes("/")) {
        const pattern = model.toLowerCase()
        prefix =
            [...providers, "claude-code"]
                .filter((p) => pattern.startsWith(p + "/"))
                .sort((a, b) => b.length - a.length)[0] ?? pattern.split("/", 1)[0]
        model = model.slice(prefix.length + 1)
    }
    if (prefix === "claude-code" && environment.claudeCode.kind !== "loaded") return claudeLaunch(environment, model)

    const explicitStandard = prefix !== undefined && prefix !== "claude-code" && providers.includes(prefix)
    if (prefix !== undefined && !explicitStandard && prefix !== "claude-code")
        throw new Error(
            `Unsupported reviewer provider ${prefix}: select a standard model or the enabled Claude Code provider. The read-only reviewer cannot load other extensions.`,
        )
    if (!explicitStandard && environment.claudeCode.kind === "loaded") {
        runtime.registerNativeProvider(environment.claudeCode.provider)
        await runtime.refresh({ providers: ["claude-code"], allowNetwork: false, signal })
    }
    const selection = resolveCliModel({ cliProvider: prefix, cliModel: model, modelRuntime: runtime })
    if (selection.error) throw new Error(`Reviewer model selection failed: ${selection.error}`)
    if (!selection.model) throw new Error("Reviewer model selection did not resolve a provider; use provider/model.")
    const provider = selection.model.provider
    if (prefix !== undefined && provider.toLowerCase() !== prefix)
        throw new Error(`Reviewer model resolved to ${provider} instead of ${prefix}. Choose provider/model.`)
    const selected = selection.model.id + (selection.thinkingLevel ? ":" + selection.thinkingLevel : "")
    if (provider === "claude-code") {
        if (!runtime.hasConfiguredAuth("claude-code"))
            throw new Error(
                "Claude Code reviewer authentication is unavailable. Log in with the configured Claude Code CLI; no login or provider substitution was attempted.",
            )
        return claudeLaunch(environment, selected)
    }
    return { kind: "standard", provider, model: selected }
}
