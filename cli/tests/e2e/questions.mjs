// What a `view` client does with a question (the state's `question`): reads what it offers and builds an answer from the
// values it shows, as the apps do.

/// The value a field opens with; a choice the user has to make has none.
function opensWith(field) {
    switch (field.kind) {
        case "choice":
            return field.chosen;
        case "choices":
            return field.chosen ?? [];
        case "text":
            return field.value;
        case "settings":
            return Object.fromEntries(field.settings.map((s) => [s.id, s.chosen]));
        default:
            throw new Error(`a field of an unknown kind: ${field.kind}`);
    }
}

/// `fields` with their values, `given` over what they open with, and what their chosen options reveal.
function filled(fields, given) {
    const values = {};
    for (const field of fields) {
        const value = given[field.id] ?? opensWith(field);
        values[field.id] = value;
        const chosen = field.kind === "choices" ? value : [value?.option];
        const options = (field.options ?? []).filter((o) => chosen.includes(o.id));
        for (const option of options) Object.assign(values, filled(option.reveals?.fields ?? [], given));
    }
    return values;
}

/// The answer `kind` to `question` with what it shows, `given` over it.
export function answering(question, kind, { fields: given = {}, reason } = {}) {
    const offered = question.answers.find((a) => a.answer === kind);
    if (!offered) throw new Error(`${question.id} doesn't offer ${kind}: ${question.answers.map((a) => a.answer)}`);
    const says = ["deny", "no", "dismiss"].includes(kind) ? {} : filled([...(question.fields ?? []), ...(offered.fields ?? [])], given);
    return { answer: kind, fields: says, ...(reason ? { reason } : {}) };
}

/// The answer that picks `label`, for a question that's one choice (pi's `select`).
export function picking(question, label) {
    const field = question.fields[0];
    const option = field.options.find((o) => o.label === label);
    if (!option) throw new Error(`${question.id} has no option ${label}`);
    return answering(question, "send", { fields: { [field.id]: { option: option.id } } });
}

/// Everything the question says, in one text.
export function said(question) {
    const subject = question.subject ? Object.values(question.subject).join(" ") : "";
    const notes = (question.notes ?? []).map((n) => n.text);
    const details = (question.details ?? []).flatMap((d) => [d.title, ...d.lines]);
    return [question.title, question.asker.reason, subject, ...notes, ...details].filter(Boolean).join("\n");
}
