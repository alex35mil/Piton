import type { GateFacts, Gates } from "../../../extensions/__lib/agent.js"
import type { DeliveryGate, Gate } from "../__lib/domain.js"
import { entityItem, type EntityStatus } from "../__lib/entity.js"
import type { UserWait } from "../__lib/user-wait.js"
import type { TrackerConfig } from "./config.js"
import { type LabelFacts, linearLabelFacts, linearLabelsNamed } from "./labels/selection.js"
import { type LabelGate, GATE_GROUP_KEY } from "./labels/labels.js"

/**
 * Whether the work waits at one gate, and what decided it: the item's gate label (the user marked it), the session's
 * gates (whoever started the session chose them; the user may change them), or that the work is a parent's completion,
 * which only its own chat's gates let go on, and the session isn't that chat's.
 */
export type GateOutcome =
    | { gate: "awaitApproval"; by: "label"; label: string }
    | { gate: "awaitApproval"; by: "session" }
    | { gate: "awaitApproval"; by: "parent" }
    | { gate: "continue"; by: "session" }

/** What an item's labels say about one gate: marked, unmarked, or the project configures no label for it. */
export type LabelMark =
    | { kind: "marked"; label: string }
    | { kind: "unmarked"; label: string }
    | { kind: "unconfigured" }

/** Whether the project configures the plan gate's label, so a Task's labels need reading for it. */
export function planGateConfigured(tracker: TrackerConfig): boolean {
    return tracker.labels?.groups?.[GATE_GROUP_KEY]?.values.plan !== undefined
}

/**
 * Decides one gate. The label wins: a marked item waits whatever the session says. Otherwise the session's mode
 * decides. Only `plan` has a label; `submit` and `ship` follow the session alone.
 */
export function decideGate(gate: Gate, gates: Gates, mark: LabelMark): GateOutcome {
    switch (mark.kind) {
        case "marked":
            return { gate: "awaitApproval", by: "label", label: mark.label }
        case "unmarked":
        case "unconfigured":
            return sessionOutcome(gates[gate])
    }
}

function sessionOutcome(waits: boolean): GateOutcome {
    return waits ? { gate: "awaitApproval", by: "session" } : { gate: "continue", by: "session" }
}

/**
 * Decides a delivery gate of an entity. A parent's `ship` is whether it completes without asking, which the user turns off
 * for that parent alone: only its own chat's gates say so. Any other session's may be a default, or chosen for other work,
 * so there it waits. Everything else follows the session's gates.
 */
export function deliveryGate(status: EntityStatus, gate: DeliveryGate, facts: GateFacts): GateOutcome {
    switch (gate) {
        case "submit":
            return sessionOutcome(facts.gates.submit)
        case "ship":
            switch (status.entity) {
                case "task":
                    return sessionOutcome(facts.gates.ship)
                case "epic":
                case "parentTask": {
                    const item = entityItem(status)?.id
                    return item !== undefined && item === facts.parent
                        ? sessionOutcome(facts.gates.ship)
                        : { gate: "awaitApproval", by: "parent" }
                }
            }
    }
}

/** What the user is told a delivery gate waits for: a parent's `ship` is its completion, with a merge or without. */
export function deliveryWait(status: EntityStatus, gate: DeliveryGate): UserWait {
    switch (gate) {
        case "submit":
            return "submit"
        case "ship":
            switch (status.entity) {
                case "task":
                    return "ship"
                case "epic":
                case "parentTask":
                    return status.umbrella ? "completeUmbrella" : "complete"
            }
    }
}

/** The plan gate, from the session's gates and the item's labels. */
export function planGate(tracker: TrackerConfig, gates: Gates, labels: LabelFacts): GateOutcome {
    return decideGate("plan", gates, labelMark(tracker, "plan", labels))
}

/** Linear label facts as the steps take them (`{ catalog, applied }`, with `groupType`), for a gate decision. */
export function linearGateLabels(input: {
    catalog: ({ groupType?: unknown } & Extract<LabelFacts, { provider: "linear" }>["catalog"][number])[]
    applied: string[]
}): LabelFacts {
    return {
        provider: "linear",
        catalog: input.catalog.map(({ groupType: _groupType, ...label }) => label),
        applied: input.applied,
    }
}

/** What the item's fresh labels say about a gate that has a label. */
export function labelMark(tracker: TrackerConfig, gate: LabelGate, current: LabelFacts): LabelMark {
    switch (tracker.provider) {
        case "github": {
            if (current.provider !== "github") throw new Error("label facts don't match the configured GitHub tracker")
            const label = tracker.labels?.groups?.[GATE_GROUP_KEY]?.values[gate]?.name
            if (label === undefined) return { kind: "unconfigured" }
            const marked = current.names.some((name) => name.toLowerCase() === label.toLowerCase())
            return marked ? { kind: "marked", label } : { kind: "unmarked", label }
        }
        case "linear": {
            if (current.provider !== "linear") throw new Error("label facts don't match the configured Linear tracker")
            const group = tracker.labels?.groups?.[GATE_GROUP_KEY]
            const label = group?.values[gate]?.name
            if (group === undefined || label === undefined) return { kind: "unconfigured" }
            const facts = linearLabelFacts(current)
            const applied = new Set(facts.applied)
            // Only the configured label in the group's scope counts; a same-named label elsewhere doesn't.
            const marked = linearLabelsNamed(facts.catalog, label, group.scope, tracker.team).some((candidate) =>
                applied.has(candidate.id),
            )
            return marked ? { kind: "marked", label } : { kind: "unmarked", label }
        }
    }
}

/** What a reply says to do at a gate: wait for the user (naming why), or go on. */
export function gateInstruction(outcome: GateOutcome, approval: string, next: string): string {
    switch (outcome.gate) {
        case "awaitApproval":
            switch (outcome.by) {
                case "label":
                    return `The issue carries ${outcome.label}: ${approval}.`
                case "session":
                    return `The session's gates wait here: ${approval}.`
                case "parent":
                    return `Only the parent's own chat can go on here without asking: ${approval}.`
            }
        case "continue":
            return `The session's gates don't wait here: ${next}, without asking.`
    }
}
