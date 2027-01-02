//! The rules a project's items follow. What the user chooses, Priorities and label groups, comes from the project's
//! configuration ([`ItemRules`]), which is the only place their names are. How items nest is the same everywhere
//! ([`nests`]).

use std::path::{Path, PathBuf};

use serde::Serialize;

use super::{item::ItemKind, refusal::ItemRefusal};
use crate::config::{
    ConfigError, Resolved, Role,
    tables::tracker::{
        TrackerProvider,
        labels::{AppliedGroup, Cardinality, GATE, ItemType, KIND},
    },
};

/// The Priorities of a project whose configuration names none: Linear's own, which setup offers for GitHub too.
const PRIORITIES: [&str; 4] = ["Urgent", "High", "Medium", "Low"];

/// A place among the project's Priorities, 1 the most urgent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Priority(pub u32);

/// What a project's configuration says about its items. Only made from a resolved one, and keeps which source checkout
/// that was read from: the state database finds the project by it, and refuses the rules for any other's items.
#[derive(Debug, Clone)]
pub struct ItemRules {
    source: PathBuf,
    /// The most urgent first.
    priorities: Vec<String>,
    epic: Vec<LabelGroup>,
    task: Vec<LabelGroup>,
}

/// A label group as it applies to one type of item.
#[derive(Debug, Clone)]
struct LabelGroup {
    key: String,
    takes: Cardinality,
    names: Vec<String>,
}

impl LabelGroup {
    fn of(group: AppliedGroup<'_>) -> Self {
        LabelGroup {
            key: group.key.to_string(),
            takes: group.cardinality,
            names: group.names.into_iter().map(str::to_string).collect(),
        }
    }

    /// `name` as the configuration spells it, when it's one of this group's.
    fn spelled(&self, name: &str) -> Option<&str> {
        self.names.iter().find(|own| same_label(own, name)).map(String::as_str)
    }
}

/// Whether two names are one label, whatever their case and the spaces around them: trackers don't tell labels apart by
/// case, and a configured name can have a space nobody sees. The only rule for that: a configured name is kept as written.
pub fn same_label(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

/// A label group as the user chooses from it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LabelChoice {
    pub key: String,
    /// An item takes only one of them.
    pub one: bool,
    /// An item should have one.
    pub required: bool,
    pub names: Vec<String>,
}

/// What giving an item a label does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LabelRule {
    /// The label's name, as the configuration spells it when it names it.
    pub name: String,
    /// The labels it can't be together with: the others of a group that allows one.
    pub instead_of: Vec<String>,
}

impl ItemRules {
    /// The rules in `config`, whose resolved `[tracker]` is `tracker`. Without a tracker there are the four
    /// usual Priorities and no label groups.
    pub fn of(config: &Resolved) -> Result<Self, &ConfigError> {
        let usual = || PRIORITIES.map(str::to_string).to_vec();
        let (priorities, tracker) = match config.tracker.as_ref()? {
            Role::Off(_) => (usual(), None),
            Role::On { config, .. } => match config {
                TrackerProvider::GitHub(github) => {
                    let names = github.fields.priority.values.iter();
                    (names.map(|name| name.as_str().to_string()).collect(), Some(config))
                }
                // Linear's are fixed, and these are them.
                TrackerProvider::Linear(_) => (usual(), Some(config)),
            },
        };
        let groups = |item| {
            let groups = tracker.map(|tracker| tracker.label_groups(item)).unwrap_or_default();
            groups.into_iter().map(LabelGroup::of).collect()
        };
        Ok(ItemRules {
            source: config.source.clone(),
            priorities,
            epic: groups(ItemType::Epic),
            task: groups(ItemType::Deliverable),
        })
    }

    /// The source checkout whose configuration these are from.
    pub fn source(&self) -> &Path {
        &self.source
    }

    /// The Priority at `place`.
    pub fn priority(&self, place: u32) -> Result<Priority, ItemRefusal> {
        match (1..=self.priorities.len()).contains(&(place as usize)) {
            true => Ok(Priority(place)),
            false => Err(ItemRefusal::UnknownPriority {
                place,
                names: self.priorities.clone(),
            }),
        }
    }

    /// A Priority's name. None for one the configuration doesn't have any more.
    pub fn priority_name(&self, priority: Priority) -> Option<&str> {
        let index = (priority.0 as usize).checked_sub(1)?;
        self.priorities.get(index).map(String::as_str)
    }

    /// The groups for an item of `kind`. No group is for a review.
    fn groups(&self, kind: ItemKind) -> &[LabelGroup] {
        match kind {
            ItemKind::Epic => &self.epic,
            ItemKind::Task { .. } => &self.task,
            ItemKind::Review => &[],
        }
    }

    /// Whether the label `name` marks where an item of `kind` waits for the user's approval: only they decide that.
    pub fn is_gate(&self, kind: ItemKind, name: &str) -> bool {
        let own = self.groups(kind).iter().find(|group| group.spelled(name).is_some());
        own.is_some_and(|group| group.key == GATE)
    }

    /// What giving an item of `kind` the label `name` does. The group is the one for its kind: Linear's Epics and Tasks
    /// can have different groups with a label of the same name. A label no group has is free.
    pub fn label(&self, kind: ItemKind, name: &str) -> Result<LabelRule, ItemRefusal> {
        let name = name.trim();
        if name.is_empty() || name.contains(['\r', '\n']) {
            return Err(ItemRefusal::NotALabel);
        }
        let own = self
            .groups(kind)
            .iter()
            .find_map(|group| group.spelled(name).map(|spelled| (group, spelled)));
        let Some((group, spelled)) = own else {
            return match self.epic.iter().chain(&self.task).any(|g| g.spelled(name).is_some()) {
                true => Err(ItemRefusal::LabelNotForItem { name: name.to_string() }),
                false => Ok(LabelRule {
                    name: name.to_string(),
                    instead_of: Vec::new(),
                }),
            };
        };
        if group.key == KIND {
            return Err(ItemRefusal::KindLabel {
                name: spelled.to_string(),
            });
        }
        let instead_of = match group.takes {
            Cardinality::ExactlyOne | Cardinality::ZeroOrOne => {
                group.names.iter().filter(|other| *other != spelled).cloned().collect()
            }
            Cardinality::OneOrMore | Cardinality::ZeroOrMore => Vec::new(),
        };
        Ok(LabelRule {
            name: spelled.to_string(),
            instead_of,
        })
    }

    /// The `labels` of an item of `kind` as the configuration spells them for its type, any other as the project had it first.
    pub fn shown_labels<'a>(&'a self, kind: ItemKind, labels: &'a [String]) -> Vec<&'a str> {
        let groups = self.groups(kind);
        let shown = |name: &'a String| groups.iter().find_map(|group| group.spelled(name)).unwrap_or(name);
        labels.iter().map(shown).collect()
    }

    /// The names of the Priorities, the most urgent first.
    pub fn priorities(&self) -> &[String] {
        &self.priorities
    }

    /// The label groups the user can choose from for an item of `kind`. Not `kind`'s own, which the item says itself.
    pub fn label_choices(&self, kind: ItemKind) -> Vec<LabelChoice> {
        let groups = self.groups(kind).iter().filter(|group| group.key != KIND);
        groups
            .map(|group| {
                let (one, required) = match group.takes {
                    Cardinality::ExactlyOne => (true, true),
                    Cardinality::ZeroOrOne => (true, false),
                    Cardinality::OneOrMore => (false, true),
                    Cardinality::ZeroOrMore => (false, false),
                };
                LabelChoice {
                    key: group.key.clone(),
                    one,
                    required,
                    names: group.names.clone(),
                }
            })
            .collect()
    }

    /// The labels a new item of `kind` gets for `names`, each once. Two of a group that allows one are refused, since
    /// nothing says which was meant.
    pub fn labels(&self, kind: ItemKind, names: &[String]) -> Result<Vec<String>, ItemRefusal> {
        let mut labels: Vec<LabelRule> = Vec::new();
        for name in names {
            let label = self.label(kind, name)?;
            if let Some(other) = labels.iter().find(|given| given.instead_of.contains(&label.name)) {
                return Err(ItemRefusal::OnlyOneLabel {
                    names: vec![other.name.clone(), label.name],
                });
            }
            if !labels.iter().any(|given| same_label(&given.name, &label.name)) {
                labels.push(label);
            }
        }
        Ok(labels.into_iter().map(|label| label.name).collect())
    }

    /// The keys of the groups an item of `kind` with `labels` still needs one of: for the caller to ask about. An item
    /// without them is kept all the same. Never `kind`, which the item says itself.
    pub fn missing_labels(&self, kind: ItemKind, labels: &[String]) -> Vec<&str> {
        self.groups(kind)
            .iter()
            .filter(|group| match group.takes {
                Cardinality::ExactlyOne | Cardinality::OneOrMore => {
                    group.key != KIND && !labels.iter().any(|label| group.spelled(label).is_some())
                }
                Cardinality::ZeroOrOne | Cardinality::ZeroOrMore => false,
            })
            .map(|group| group.key.as_str())
            .collect()
    }
}

/// An item's place among others, as far as nesting goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Nested {
    pub kind: ItemKind,
    /// What its parent is; none without one.
    pub under: Option<ItemKind>,
    pub has_children: bool,
}

/// Whether `child` can be under `parent`, another item of its project: an Epic has Tasks, a Task has subtasks, and a
/// subtask has none. So items can't form a circle.
pub fn nests(child: Nested, parent: Nested) -> Result<(), ItemRefusal> {
    match child.kind {
        ItemKind::Epic | ItemKind::Review => return Err(ItemRefusal::TakesNoParent { kind: child.kind }),
        ItemKind::Task { .. } => {}
    }
    match parent.kind {
        ItemKind::Review => Err(ItemRefusal::ReviewAsParent),
        ItemKind::Epic => Ok(()),
        ItemKind::Task { .. } => match (parent.under, child.has_children) {
            (None | Some(ItemKind::Epic), false) => Ok(()),
            (None | Some(ItemKind::Epic), true) | (Some(ItemKind::Task { .. } | ItemKind::Review), _) => {
                Err(ItemRefusal::TooDeep)
            }
        },
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::{
        config::{GrantFilter, Paths, SessionRuntime, resolve},
        project::place::CheckoutPlace,
    };

    const TASK: ItemKind = ItemKind::Task { kind: None };

    /// A group with its values as key and name.
    fn group(applies_to: &[&str], cardinality: &str, values: &[(&str, &str)]) -> Value {
        let values: serde_json::Map<String, Value> = values
            .iter()
            .map(|(key, name)| {
                (
                    key.to_string(),
                    json!({"name": name, "color": "#1D76DB", "description": ""}),
                )
            })
            .collect();
        json!({"applies_to": applies_to, "cardinality": cardinality, "values": values})
    }

    fn statuses() -> Value {
        json!({"backlog": "Backlog", "todo": "Todo", "in_progress": "In Progress", "in_review": "In Review", "done": "Done", "canceled": "Canceled"})
    }

    /// What `source`, an existing folder, resolves to with `config` as its committed file.
    fn resolved(source: &Path, config: Value) -> Resolved {
        let folder = source.join(".piton");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("config.toml"), toml::to_string(&config).unwrap()).unwrap();
        let place = CheckoutPlace::at(source).unwrap();
        let home = place.source().parent().unwrap().to_path_buf();
        let global = home.join("no-global-tier");
        let paths = Paths { home, global };
        resolve(
            &place.workspace(),
            &paths,
            SessionRuntime::Host,
            &GrantFilter::All.into(),
        )
        .unwrap()
    }

    fn with_tracker(source: &Path, tracker: Value) -> ItemRules {
        let config = resolved(source, json!({"tracker": tracker}));
        ItemRules::of(&config).unwrap()
    }

    /// The rules of the project at `source`, which has no tracker.
    pub(crate) fn plain(source: &Path) -> ItemRules {
        ItemRules::of(&resolved(source, json!({}))).unwrap()
    }

    /// The rules `make` gives a project of its own.
    fn made(make: impl FnOnce(&Path) -> ItemRules) -> ItemRules {
        make(tempfile::tempdir().unwrap().path())
    }

    /// A GitHub tracker with every number of values a group can take, and the kind group.
    pub(crate) fn github(source: &Path) -> ItemRules {
        github_with(source, &["Now", "Later"])
    }

    /// The same, one of whose Priorities is called `none`, and one has a space at its end.
    pub(crate) fn with_odd_priorities(source: &Path) -> ItemRules {
        github_with(source, &["Now", "none", "Later "])
    }

    fn github_with(source: &Path, priorities: &[&str]) -> ItemRules {
        let both = ["epic", "deliverable"];
        let kinds = [
            ("epic", "Kind: epic"),
            ("feature", "Kind: feature"),
            ("bugfix", "Kind: bugfix"),
            ("research", "Kind: research"),
            ("refactor", "Kind: refactor"),
            ("audit", "Kind: audit"),
            ("chore", "Kind: chore"),
        ];
        let tracker = json!({
            "provider": "github", "mcp_server": "github",
            "repository": {"owner": "o", "repo": "r"},
            "project": {"owner": "o", "owner_type": "user", "number": 2},
            "labels": {"groups": {
                "kind": group(&both, "exactlyOne", &kinds),
                "area": group(&both, "oneOrMore", &[("cli", "Area: CLI"), ("apps", "Area: Apps")]),
                "size": group(&["deliverable"], "exactlyOne", &[("s", "Small"), ("l", "Large")]),
                "risk": group(&["deliverable"], "zeroOrOne", &[("risky", "Risky"), ("safe", "Safe")]),
                "gate": group(&["deliverable"], "zeroOrMore", &[("plan", "Gate: Plan")]),
            }},
            "fields": {
                "status": {"field": "Status", "values": statuses()},
                "priority": {"scope": "project", "field": "Priority", "values": priorities},
            },
        });
        with_tracker(source, tracker)
    }

    /// A Linear tracker whose Epics and Tasks have a label of the same name, spelled in two ways.
    pub(crate) fn linear(source: &Path) -> ItemRules {
        let scoped = |mut group: Value| {
            group["scope"] = json!("workspace");
            group
        };
        let tracker = json!({
            "provider": "linear", "mcp_server": "linear", "team": "ENG",
            "statuses": {"issues": statuses(), "projects": statuses()},
            "labels": {"groups": {
                "team": scoped(group(&["epic"], "zeroOrOne", &[("core", "Core"), ("web", "Web")])),
                "part": scoped(group(&["deliverable"], "zeroOrMore", &[("core", "CORE"), ("docs", "Docs")])),
            }},
        });
        with_tracker(source, tracker)
    }

    /// A tracker with a size whose name has a space at its end.
    pub(crate) fn spaced(source: &Path) -> ItemRules {
        let mut size = group(&["deliverable"], "exactlyOne", &[("s", "Small "), ("l", "Large")]);
        size["scope"] = json!("workspace");
        let tracker = json!({
            "provider": "linear", "mcp_server": "linear", "team": "ENG",
            "statuses": {"issues": statuses(), "projects": statuses()},
            "labels": {"groups": {"size": size}},
        });
        with_tracker(source, tracker)
    }

    fn names(rules: &ItemRules) -> Vec<&str> {
        (0..6)
            .filter_map(|place| rules.priority_name(Priority(place)))
            .collect()
    }

    #[test]
    fn priorities_come_from_the_configuration_or_are_the_usual_ones() {
        let disabled = made(|source| with_tracker(source, json!({"provider": "none"})));
        for rules in [&made(plain), &disabled, &made(linear)] {
            assert_eq!(names(rules), ["Urgent", "High", "Medium", "Low"]);
        }
        let github = made(github);
        assert_eq!(names(&github), ["Now", "Later"]);
        assert_eq!(github.priority(2), Ok(Priority(2)));
        for place in [0, 3] {
            assert_eq!(
                github.priority(place),
                Err(ItemRefusal::UnknownPriority {
                    place,
                    names: vec!["Now".into(), "Later".into()]
                })
            );
        }
    }

    #[test]
    fn a_gate_is_one_for_the_items_it_is_for() {
        let rules = made(github);
        assert!(rules.is_gate(TASK, " gate: plan"));
        assert!(!rules.is_gate(TASK, "Small") && !rules.is_gate(TASK, "anything"));
        // Linear's Epics can have a label of that name that says something else.
        let rules = made(|source| {
            let scoped = |mut group: Value| {
                group["scope"] = json!("workspace");
                group
            };
            let plan = [("plan", "Plan")];
            let tracker = json!({
                "provider": "linear", "mcp_server": "linear", "team": "ENG",
                "statuses": {"issues": statuses(), "projects": statuses()},
                "labels": {"groups": {
                    "gate": scoped(group(&["deliverable"], "zeroOrMore", &plan)),
                    "part": scoped(group(&["epic"], "zeroOrMore", &plan)),
                }},
            });
            with_tracker(source, tracker)
        });
        assert!(rules.is_gate(TASK, "Plan"));
        assert!(!rules.is_gate(ItemKind::Epic, "Plan"));
    }

    #[test]
    fn a_label_follows_its_groups_number_of_values() {
        let rules = made(github);
        let instead = |name: &str| rules.label(TASK, name).unwrap().instead_of;
        assert_eq!(instead("Small"), ["Large"]);
        assert_eq!(instead("Risky"), ["Safe"]);
        assert_eq!(instead("Area: CLI"), [""; 0]);
        assert_eq!(instead("Gate: Plan"), [""; 0]);
        assert_eq!(instead("anything"), [""; 0]);
        assert_eq!(rules.label(TASK, " area: cli ").unwrap().name, "Area: CLI");
        for name in ["", " ", "a\nb"] {
            assert_eq!(rules.label(TASK, name), Err(ItemRefusal::NotALabel));
        }
    }

    #[test]
    fn a_label_of_a_group_for_other_items_is_refused_and_so_is_a_kind() {
        let rules = made(github);
        let not_for = |name: &str| Err(ItemRefusal::LabelNotForItem { name: name.into() });
        assert_eq!(rules.label(ItemKind::Epic, "Small"), not_for("Small"));
        assert_eq!(rules.label(ItemKind::Review, "Area: CLI"), not_for("Area: CLI"));
        assert!(rules.label(ItemKind::Review, "anything").is_ok());
        for (kind, name) in [(TASK, "Kind: feature"), (ItemKind::Epic, "Kind: epic")] {
            assert_eq!(
                rules.label(kind, name),
                Err(ItemRefusal::KindLabel { name: name.into() })
            );
        }
        assert_eq!(rules.label(TASK, "Kind: epic"), not_for("Kind: epic"));
    }

    /// On Linear, an Epic's and a Task's labels are apart: one name can be in a group of each.
    #[test]
    fn one_name_in_two_groups_follows_the_items_own() {
        let rules = made(linear);
        let label = |kind| rules.label(kind, "core").unwrap();
        let epics = label(ItemKind::Epic);
        assert_eq!(
            (epics.name.as_str(), epics.instead_of),
            ("Core", vec!["Web".to_string()])
        );
        let tasks = label(TASK);
        assert_eq!((tasks.name.as_str(), tasks.instead_of), ("CORE", Vec::new()));
    }

    #[test]
    fn a_new_items_labels_are_checked_together() {
        let rules = made(github);
        let labels = |names: &[&str]| {
            let names: Vec<String> = names.iter().map(|name| name.to_string()).collect();
            rules.labels(TASK, &names)
        };
        assert_eq!(
            labels(&["small", "Area: CLI", "Area: Apps", "AREA: CLI", "x"]).unwrap(),
            ["Small", "Area: CLI", "Area: Apps", "x"]
        );
        assert_eq!(
            labels(&["Small", "Large"]),
            Err(ItemRefusal::OnlyOneLabel {
                names: vec!["Small".into(), "Large".into()]
            })
        );
    }

    #[test]
    fn an_items_missing_labels_are_named() {
        let rules = made(github);
        let missing = |kind, labels: &[&str]| {
            let labels: Vec<String> = labels.iter().map(|name| name.to_string()).collect();
            rules
                .missing_labels(kind, &labels)
                .into_iter()
                .map(str::to_string)
                .collect::<Vec<_>>()
        };
        assert_eq!(missing(TASK, &[]), ["area", "size"]);
        assert_eq!(missing(TASK, &["Large"]), ["area"]);
        assert_eq!(missing(TASK, &["Large", "Area: Apps"]), [""; 0]);
        assert_eq!(missing(ItemKind::Epic, &[]), ["area"]);
        assert_eq!(missing(ItemKind::Review, &[]), [""; 0]);
    }

    #[test]
    fn each_pair_that_nests_and_each_that_does_not() {
        let alone = |kind| Nested {
            kind,
            under: None,
            has_children: false,
        };
        let task = alone(TASK);
        let parent = Nested {
            has_children: true,
            ..task
        };
        let under = |kind| Nested {
            under: Some(kind),
            ..task
        };
        for child in [task, parent] {
            assert_eq!(nests(child, alone(ItemKind::Epic)), Ok(()), "{child:?}");
        }
        assert_eq!(nests(task, task), Ok(()));
        assert_eq!(nests(task, under(ItemKind::Epic)), Ok(()));
        assert_eq!(nests(task, under(TASK)), Err(ItemRefusal::TooDeep));
        assert_eq!(nests(parent, task), Err(ItemRefusal::TooDeep));
        assert_eq!(nests(task, alone(ItemKind::Review)), Err(ItemRefusal::ReviewAsParent));
        for kind in [ItemKind::Epic, ItemKind::Review] {
            assert_eq!(
                nests(alone(kind), alone(ItemKind::Epic)),
                Err(ItemRefusal::TakesNoParent { kind })
            );
        }
    }
}
