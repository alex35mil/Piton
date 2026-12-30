import * as cp from "node:child_process"
import * as fs from "node:fs"
import * as path from "node:path"

/**
 * Gives the test repository at `root` an `origin` with its `main`, and moves that `main` as another clone would: the
 * repository's own branches and working tree stay as they are. It lives in the repository's Git directory, so removing
 * the repository removes it.
 */
export function originFixture(root: string) {
    const run = (cwd: string, ...args: string[]) =>
        cp
            .execFileSync("git", ["-c", "user.name=Test", "-c", "user.email=test@example.com", ...args], {
                cwd,
                encoding: "utf8",
                stdio: "pipe",
            })
            .trim()
    const bare = path.join(root, ".git", "test-origin.git")
    const other = path.join(root, ".git", "test-other")
    run(root, "init", "-q", "--bare", "-b", "main", bare)
    run(root, "remote", "add", "origin", bare)
    run(root, "push", "-q", "origin", "HEAD:refs/heads/main")
    run(root, "clone", "-q", bare, other)
    return {
        /** Commits on origin's `main` and returns the commit; `change` edits the other clone's files. */
        moveMain(subject: string, change: (directory: string) => void): string {
            change(other)
            run(other, "add", "-A")
            run(other, "commit", "-qm", subject)
            run(other, "push", "-q", "origin", "main")
            return run(other, "rev-parse", "HEAD")
        },
        /** Merges origin's `main` into the checked-out branch, as conflict resolution does. */
        takeInMain(): void {
            run(root, "fetch", "-q", "origin")
            run(root, "merge", "-q", "--no-ff", "--no-edit", "origin/main")
        },
        remove(): void {
            fs.rmSync(bare, { recursive: true, force: true })
        },
    }
}

/** A `change` that writes one file. */
export const writes =
    (file: string, content = file) =>
    (directory: string) =>
        fs.writeFileSync(path.join(directory, file), content)
