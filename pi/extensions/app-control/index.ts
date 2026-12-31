/**
 * App Control Extension
 *
 * An agent opens an app, sees it, acts in it, and reads its output. The tools that see and act (`tools.ts`) work on any
 * open app; each kind of app adds the tool that opens it: an iOS app in a Simulator (`simulator/`), a web page in a browser
 * (`page/`). What's open closes when the agent's run ends, however it ends, and is deleted with the session. The tools are
 * there on a Mac, in every session.
 */

import type { ExtensionAPI } from "@earendil-works/pi-coding-agent"

import { channel } from "../__lib/agent.js"
import { OpenApps } from "./app.js"
import { PAGE } from "./page/app.js"
import { SessionBrowser } from "./page/browser.js"
import { starting } from "./page/connection.js"
import { registerPageTools } from "./page/open.js"
import { SIMULATOR } from "./simulator/app.js"
import { limitsOf } from "./simulator/containment.js"
import { SessionSimulator } from "./simulator/device.js"
import { registerOpenIosAppTool } from "./simulator/open.js"
import { registerScreenTools } from "./tools.js"

export default function appControl(pi: ExtensionAPI, platform: NodeJS.Platform = process.platform): void {
    if (platform !== "darwin") return
    const apps = new OpenApps()
    const simulator = new SessionSimulator(
        () => limitsOf(channel()),
        () => apps.clear("the Simulator ended by itself", SIMULATOR),
    )
    const browser = new SessionBrowser(starting(channel()), (why) => apps.clear(`the browser ended (${why})`, PAGE))
    registerOpenIosAppTool(pi, apps, simulator)
    registerPageTools(pi, apps, browser)
    registerScreenTools(pi, apps)
    // Not waited for, but asked for at once: a new run that opens an app then waits its turn. What follows an app's output
    // ends with the Simulator.
    pi.on("agent_settled", () => {
        apps.clear("it closed as your last run ended")
        void simulator.shutDown()
        void browser.close()
    })
    pi.on("session_shutdown", async () => {
        apps.clear("the session ended")
        await Promise.all([simulator.delete(), browser.delete()])
    })
}
