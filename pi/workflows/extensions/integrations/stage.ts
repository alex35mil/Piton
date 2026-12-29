import type { StageTarget } from "../../../extensions/__lib/agent.js"
import { entityRelations } from "../__lib/entity-record.js"
import { type KeptStateReport, report } from "./kept-state.js"

// Where an entity's work stands, told to piton's daemon by the step that moves it. The daemon owns the stage and derives
// the Phase the user sees from it (`cli/src/relations/stage.rs`); the tracker knows neither. A report that fails never
// fails the step.

/** Moves the entity's stage. */
export async function reportStage(directory: string, to: StageTarget): Promise<KeptStateReport> {
    return report(() => entityRelations(directory).workflowEntityStage(directory, to))
}
