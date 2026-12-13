/** The status extension harness shared by `status.test.ts` and its socket half in `sockets/`. */

import assert from "node:assert/strict"

import type { AssistantMessageDiagnostic } from "@earendil-works/pi-ai"
import type { ExtensionAPI } from "@earendil-works/pi-coding-agent"

import status from "../extensions/status/index.ts"

type Handler = (event: unknown, ctx: unknown) => unknown

export function harness(provider: string | undefined) {
    const handlers = new Map<string, Handler>()
    const statuses = new Map<string, string | undefined>()
    const ctx = {
        model: provider === undefined ? undefined : { provider },
        modelRegistry: {
            getAll: () => [{ provider: "fixture" }, { provider: "fixture" }],
            getRegisteredProviderIds: () => ["fixture/team"],
        },
        ui: { setStatus: (key: string, text: string | undefined) => statuses.set(key, text) },
    }
    // The extension's clock: each report arrives at `clock.now`, which tests move forward.
    const clock = { now: 1000 }
    status(
        { on: (name: string, handler: Handler) => handlers.set(name, handler) } as unknown as ExtensionAPI,
        () => clock.now,
    )
    const emit = (name: string, event: Record<string, unknown>) => {
        const handler = handlers.get(name)
        assert.ok(handler, `missing handler for ${name}`)
        return handler({ type: name, ...event }, ctx)
    }
    return {
        statuses,
        clock,
        selectModel(next: string) {
            ctx.model = { provider: next }
            emit("model_select", { model: { provider: next }, previousModel: undefined, source: "set" })
        },
        start: () => emit("session_start", { reason: "startup" }),
        claudeMessage: (diagnostics: AssistantMessageDiagnostic[]) =>
            emit("message_end", { message: { role: "assistant", provider: "claude-code", diagnostics } }),
        response: (status: number, headers: Record<string, string>) =>
            handlers.get("after_provider_response")?.({ type: "after_provider_response", status, headers }, ctx),
        stream: (provider: "openai" | "openai-codex", data: unknown) =>
            emit("provider_stream_event", {
                provider,
                api: `${provider}-responses`,
                model: "m",
                data,
            }),
    }
}
