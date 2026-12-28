/**
 * Previews Extension
 *
 * What the agent shows the user in the apps' Review Panel: `show_mockup` (`show.ts`) shows a mockup, and
 * `pick_variant` (`pick.ts`) waits for the user to choose between its variants. Outside a session piton's daemon
 * launched, nothing is registered.
 */

import type { ExtensionAPI } from "@earendil-works/pi-coding-agent"

import { channel } from "../__lib/agent.js"
import { registerPickVariantTool } from "./pick.js"
import { registerShowMockupTool } from "./show.js"

export default function previews(pi: ExtensionAPI): void {
    const session = channel()
    switch (session.kind) {
        case "noSession":
            return
        case "session":
            registerShowMockupTool(pi, session)
            registerPickVariantTool(pi, session)
    }
}
