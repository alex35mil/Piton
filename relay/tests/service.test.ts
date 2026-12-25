// The local relay's installer (scripts/relay-service.sh), in a copy of the checkout with a home folder of its own and
// stand-ins for launchctl and curl: which fnox files the installed relay ends up with.

import assert from "node:assert/strict"
import { spawnSync } from "node:child_process"
import { chmodSync, cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"
import { describe, it } from "node:test"

const root = resolve(import.meta.dirname, "../..")
const KEY = 'PITON_LOCAL_APNS_KEY = { provider = "op", value = "op://v/i/k.p8" }'

function machine() {
    const dir = mkdtempSync(join(tmpdir(), "piton-relay-service-"))
    const [bin, home] = [join(dir, "bin"), join(dir, "home")]
    mkdirSync(bin)
    mkdirSync(home)
    const loaded = join(dir, "loaded")
    // Loaded from its bootstrap to its bootout, and answering while it's loaded.
    const commands = {
        launchctl: `case "$1" in bootstrap) touch "${loaded}" ;; bootout) rm -f "${loaded}" ;; print) [ -f "${loaded}" ] ;; esac`,
        curl: `[ -f "${loaded}" ]`,
    }
    for (const [name, script] of Object.entries(commands)) {
        writeFileSync(join(bin, name), `#!/bin/bash\n${script}\n`)
        chmodSync(join(bin, name), 0o755)
    }
    const env = { HOME: home, PATH: `${bin}:/usr/bin:/bin` }
    return {
        /** Installs from a checkout with these fnox files, and returns what the installer said. */
        install(files: Record<string, string>): string {
            const checkout = mkdtempSync(join(dir, "checkout-"))
            for (const part of ["relay/src", "relay/package.json", "scripts/relay.sh", "scripts/relay-service.sh"])
                cpSync(join(root, part), join(checkout, part), { recursive: true })
            for (const [name, text] of Object.entries(files)) writeFileSync(join(checkout, name), text)
            const ran = spawnSync("bash", [join(checkout, "scripts/relay-service.sh"), "install"], {
                env,
                encoding: "utf8",
            })
            assert.equal(ran.status, 0, ran.stdout + ran.stderr)
            return ran.stdout
        },
        /** The installed relay's fnox file, when it has one. */
        installed(name: string): string | undefined {
            const file = join(home, ".local/share/piton/relay", name)
            return existsSync(file) ? readFileSync(file, "utf8") : undefined
        },
        remove: () => rmSync(dir, { recursive: true }),
    }
}

describe("installing the local relay", () => {
    it("keeps the key's entry it has when the checkout's fnox files have none", () => {
        const mac = machine()
        try {
            const own = `[secrets]\n${KEY}\n`
            mac.install({ "fnox.local.toml": own })
            assert.equal(mac.installed("fnox.local.toml"), own)
            const said = mac.install({
                "fnox.local.toml": '[secrets]\nLINEAR_API_KEY = "x"\n# PITON_LOCAL_APNS_KEY = 1\n',
            })
            assert.equal(mac.installed("fnox.local.toml"), own, "a worker's file without the key")
            assert.match(said, /keeps the fnox files it has/)
            mac.install({})
            assert.equal(mac.installed("fnox.local.toml"), own, "a checkout without fnox files")
        } finally {
            mac.remove()
        }
    })

    it("takes the checkout's fnox files, all of them, when one has the key", () => {
        const mac = machine()
        try {
            mac.install({ "fnox.local.toml": `[secrets]\n${KEY}\n` })
            const providers = '[providers.op]\ntype = "1password"\n'
            const table = '[secrets.PITON_LOCAL_APNS_KEY]\nprovider = "op"\n'
            mac.install({ "fnox.toml": providers + table })
            assert.equal(mac.installed("fnox.toml"), providers + table)
            assert.equal(
                mac.installed("fnox.local.toml"),
                undefined,
                "nothing of the earlier ones is left to win over it",
            )
        } finally {
            mac.remove()
        }
    })
})
