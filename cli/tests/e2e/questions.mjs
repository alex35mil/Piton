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
        const options =
            field.kind === "settings"
                ? field.settings.flatMap((s) => s.options.filter((o) => o.id === value[s.id]?.option))
                : (field.options ?? []).filter((o) => chosen.includes(o.id));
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

/// The states a watched session showed, through the client `c`.
export const statesOf = (c, key) =>
    c.lines
        .filter((l) => l.session === key && (l.type === "snapshot" || l.change?.op === "state"))
        .map((l) => (l.type === "snapshot" ? l.state : l.change.state));

/// Answers every question session `key` asks, as it opens or with `given` by title, until its run ends: the titles.
/// Approvals are approved.
export async function answerAll(c, key, given = {}) {
    const titles = [];
    let last;
    while (true) {
        let question;
        for (let i = 0; !question; i++) {
            const state = statesOf(c, key).at(-1);
            if (state?.question && state.question.id !== last) question = state.question;
            else if (state?.status === "idle" && !state.question) return titles;
            else if (i === 600) throw new Error(`it waits after ${titles.at(-1)}`);
            else await new Promise((done) => setTimeout(done, 50));
        }
        last = question.id;
        titles.push(question.title);
        const answer = answering(question, question.class === "approval" ? "once" : "send", { fields: given[question.title] });
        await c.req("session.answer", { session: key, question: question.id, answer });
    }
}

/// What each session of the `questions` seed asks first, by title: its question's class and what its title says.
/// `sandbox`: only a sandboxed session is asked (seed.mjs runs the others on the host, dev.mjs all of them).
export const seeded = {
    "Command on the host": { class: "approval", asks: /on the host/, sandbox: true },
    "Long command, long reason": { class: "approval", asks: /on the host/, sandbox: true },
    "Your rule asks about a command": { class: "approval", asks: /Run this command/ },
    "No rule allows these commands": { class: "approval", asks: /Run this command/ },
    "Tool call": { class: "approval", asks: /deploy_preview/ },
    "File review": { class: "approval", asks: /Edit `README\.md`/ },
    "Protected file, long diff": { class: "approval", asks: /config\.toml/ },
    "Save several files": { class: "approval", asks: /Save this setup/ },
    "Delete protected file": { class: "approval", asks: /Delete `old\.toml`/ },
    "Delete worker, losing its work": { class: "approval", asks: /Delete this worker/ },
    "Start session": { class: "approval", asks: /session/ },
    "Blocked process": { class: "notice", asks: /The sandbox blocked/, sandbox: true },
    "Pick one": { class: "input", asks: /Which Task/ },
    "Pick several": { class: "input", asks: /file as Todos/ },
    "Form with settings": { class: "input", asks: /Use this setup/ },
    "One line of text": { class: "input", asks: /branch/ },
    "Several lines of text": { class: "input", asks: /rules/ },
    "Sign in": { class: "input", asks: /Sign in to Linear/ },
    "Several at once": { class: "approval", asks: /Delete `old\.toml`/, waiting: 2 },
    Connection: { class: "approval", asks: /www\.iana\.org/, sandbox: true },
};

/// Whether `question` is what the seed's session `title` asks first.
export function asksAsSeeded(title, question) {
    const expected = seeded[title];
    return (
        question?.class === expected.class && expected.asks.test(question.title) && question.waiting >= (expected.waiting ?? 0)
    );
}

/// Everything the question says, in one text.
export function said(question) {
    const { files, ...rest } = question.subject ?? {};
    const changed = (files ?? []).flatMap((f) => [f.path, ...(f.notes ?? []).map((n) => n.text)]);
    const subject = [...Object.values(rest), ...changed].join(" ");
    const notes = (question.notes ?? []).map((n) => n.text);
    const details = (question.details ?? []).flatMap((d) => [d.title, ...d.lines]);
    return [question.title, question.asker.reason, subject, ...notes, ...details].filter(Boolean).join("\n");
}
