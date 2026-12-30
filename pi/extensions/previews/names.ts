/** A mockup's title and its variants' names, as the daemon keeps them (`cli/src/previews/mod.rs`). */

/** The longest one, said in the schemas so the agent meets the limit first. */
export const NAME_LIMIT = 80

/** A name on one line. */
export const oneLine = (text: string) => text.trim().replace(/\s+/g, " ")
