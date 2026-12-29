// Bounded scheduling shared by the aggregate and suites whose cases have independent fixtures.
import { availableParallelism } from "node:os";

/// Leave room for the daemon and its children. A small machine gets the serial path.
export const caseJobs = Math.max(1, Math.min(8, Math.floor(availableParallelism() / 2)));

/// Assign each entry once. Wait for all work, including cleanup, even when some of it fails.
/// The caller reports failures in input order, independently of the order they finished in.
export async function runPool(entries, jobs, run) {
    if (!Number.isInteger(jobs) || jobs < 1) throw new RangeError("expected a positive number of jobs");
    const pending = entries.entries();
    const results = [];
    async function next() {
        for (const [index, entry] of pending) {
            try {
                results[index] = { status: "fulfilled", value: await run(entry) };
            } catch (reason) {
                results[index] = { status: "rejected", reason };
            }
        }
    }
    await Promise.all(Array.from({ length: Math.min(entries.length, jobs) }, next));
    return results;
}
