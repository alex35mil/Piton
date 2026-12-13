import { createHash } from "node:crypto"
import { parseArgs, type ExtensionAPI, type ExtensionContext } from "@earendil-works/pi-coding-agent"

export const DESTINATION_ENV = "PITON_REVIEW_DESTINATION"

// A provider may register under the same ID without the selected proxy. Never put its URL in logs or argv.
export async function destination(
    model: NonNullable<ExtensionContext["model"]>,
    registry: Pick<ExtensionContext["modelRegistry"], "getApiKeyAndHeaders">,
): Promise<string> {
    // As in Pi's prepareRequest, request authentication can override the catalog URL.
    const auth = await registry.getApiKeyAndHeaders(model)
    if (!auth.ok)
        throw new Error(`Cannot verify the reviewer destination for ${model.provider}. Check sign-in and reload Pi.`)
    return createHash("sha256")
        .update(JSON.stringify([model.provider, model.id, model.api, auth.baseUrl || model.baseUrl]))
        .digest("hex")
}

/** Loaded last in an extension-backed reviewer only. Pi can continue after an extension fails to load,
 * even sending to a built-in provider of the same name. A thrown hook error would also just be logged. */
export default function guardProvider(pi: ExtensionAPI): void {
    const { provider } = parseArgs(process.argv.slice(2))
    pi.on("session_start", async (_event, ctx) => {
        if (
            !provider ||
            ctx.model?.provider !== provider ||
            !ctx.modelRegistry.getRegisteredProviderIds().includes(provider)
        ) {
            console.error(
                `Reviewer extension did not register the selected provider ${provider}. Check the extension and reload Pi.`,
            )
            process.exit(1)
        }
        // A hook exception would let Pi continue. A failed auth lookup must also stop the child.
        const actual = await destination(ctx.model, ctx.modelRegistry).catch(() => undefined)
        if (!actual || actual !== process.env[DESTINATION_ENV]) {
            console.error(`Reviewer model or endpoint changed for ${provider}. Check the extension and reload Pi.`)
            process.exit(1)
        }
    })
}
