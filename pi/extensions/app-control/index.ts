/**
 * App Control Extension
 *
 * An agent opens an app, sees it, acts in it, and reads its output. The tools that see and act (`tools.ts`) work on any
 * open app; each kind of app adds the tool that opens it: an iOS app in a Simulator (`simulator/`). What's open closes when
 * the agent's run ends, however it ends, and is deleted with the session. The tools are there on a Mac, in every session.
 */

import type { ExtensionAPI } from "@earendil-works/pi-coding-agent"

import { channel } from "../__lib/agent.js"
import { OpenApps } from "./app.js"
import { sessionLimits } from "./simulator/containment.js"
import { SessionSimulator } from "./simulator/device.js"
import { registerOpenIosAppTool } from "./simulator/open.js"
import { registerAppTools } from "./tools.js"

export default function appControl(pi: ExtensionAPI, platform: NodeJS.Platform = process.platform): void {
    if (platform !== "darwin") return
    const apps = new OpenApps()
    const simulator = new SessionSimulator(
        () => sessionLimits(channel(), process.cwd()),
        () => apps.clear("the Simulator ended by itself"),
    )
    registerOpenIosAppTool(pi, apps, simulator)
    registerAppTools(pi, apps)
    // Not waited for, but asked for at once: a new run that opens an app then waits its turn. What follows an app's output
    // ends with the Simulator.
    pi.on("agent_settled", () => {
        apps.clear("it closed as your last run ended")
        void simulator.shutDown()
    })
    pi.on("session_shutdown", async () => {
        apps.clear("the session ended")
        await simulator.delete()
    })
}
