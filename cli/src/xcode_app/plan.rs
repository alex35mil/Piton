//! What of a changed Swift file can be replaced in the running app, and the source that replaces it.
//!
//! Only the bodies of computed properties and methods can be, in types and extensions that aren't classes, generic, or
//! nested. Everything else about the file must be the same but for comments and whitespace. What isn't sure needs a build:
//! that only costs time, while a wrong replacement would show something the code doesn't do.

use tree_sitter::{Node, Parser};

/// What it takes to bring the app from one version of a file to another.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plan {
    /// Nothing but comments or whitespace changed.
    Same,
    Replace(Replacement),
    /// Only a build can, and why.
    Build {
        because: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Replacement {
    /// A Swift file that replaces the changed bodies.
    pub source: String,
    /// The types they're in.
    pub types: Vec<String>,
}

/// A body that may be replaced.
struct Body<'t> {
    type_name: &'t str,
    /// As `@_dynamicReplacement(for:)` names it: `body`, `row(at:)`.
    target: String,
    /// Its declaration up to the body, with [`NAME`] for the name.
    declaration: String,
    statements: &'t str,
    node: Node<'t>,
    refusal: Option<&'static str>,
}

/// Stands for a replacement's name in its declaration.
const NAME: &str = "\u{0}";

/// Attributes a replacement repeats. With any other, the declaration does more than its body says.
const KNOWN_ATTRIBUTES: [&str; 3] = ["@ViewBuilder", "@MainActor", "@discardableResult"];

/// The plan for `module`'s file `file_name` from `old`, which the app runs, to `new`. `generation` makes the
/// replacements' names unique in the app.
pub fn plan(old: &str, new: &str, module: &str, file_name: &str, generation: u32) -> Plan {
    let build = |because: String| Plan::Build {
        because: format!("{file_name}: {because}"),
    };
    let (Some(old_tree), Some(new_tree)) = (parse(old), parse(new)) else {
        return build("it couldn't be read".into());
    };
    // A file that doesn't compile yet, or Swift this grammar doesn't know: the compiler tells.
    if new_tree.root_node().has_error() || old_tree.root_node().has_error() {
        return build("it couldn't be read whole".into());
    }
    let (old_bodies, new_bodies) = (bodies(old_tree.root_node(), old), bodies(new_tree.root_node(), new));
    if outline(old_tree.root_node(), old, &old_bodies) != outline(new_tree.root_node(), new, &new_bodies) {
        return build("more than a body changed".into());
    }
    // The outlines have the declarations in them, so the bodies pair up.
    let changed: Vec<&Body> = old_bodies
        .iter()
        .zip(&new_bodies)
        .filter(|(a, b)| outline(a.node, old, &[]) != outline(b.node, new, &[]))
        .map(|(_, b)| b)
        .collect();
    if changed.is_empty() {
        return Plan::Same;
    }
    let mut types: Vec<String> = Vec::new();
    let mut extensions = String::new();
    for (index, body) in changed.iter().enumerate() {
        if let Some(refusal) = body.refusal {
            return build(format!("{} of {} {refusal}", body.target, body.type_name));
        }
        let twins = new_bodies
            .iter()
            .filter(|other| other.type_name == body.type_name && other.target == body.target);
        if twins.count() > 1 {
            return build(format!("{} of {} has overloads", body.target, body.type_name));
        }
        let name = format!("__piton_{generation}_{index}");
        extensions.push_str(&format!(
            "\nextension {} {{\n@_dynamicReplacement(for: {})\n{} {{\n{}\n}}\n}}\n",
            body.type_name,
            body.target,
            body.declaration.replace(NAME, &name),
            body.statements
        ));
        if !types.iter().any(|name| name == body.type_name) {
            types.push(body.type_name.to_string());
        }
    }
    Plan::Replace(Replacement {
        source: format!(
            "@_private(sourceFile: \"{file_name}\") import {module}\n{}{extensions}",
            imports(new_tree.root_node(), new)
        ),
        types,
    })
}

fn parse(source: &str) -> Option<tree_sitter::Tree> {
    let mut parser = Parser::new();
    parser.set_language(&tree_sitter_swift::LANGUAGE.into()).ok()?;
    parser.parse(source, None)
}

fn text<'t>(node: Node<'t>, source: &'t str) -> &'t str {
    source.get(node.byte_range()).unwrap_or_default()
}

fn children(node: Node<'_>) -> Vec<Node<'_>> {
    let mut cursor = node.walk();
    node.children(&mut cursor).collect()
}

fn child_of_kind<'t>(node: Node<'t>, kind: &str) -> Option<Node<'t>> {
    children(node).into_iter().find(|child| child.kind() == kind)
}

/// `node` as its parts and words, without comments and with only `{}` for each of `bodies`.
fn outline(node: Node<'_>, source: &str, bodies: &[Body]) -> Vec<String> {
    let mut parts = Vec::new();
    // Not recursion: a long chain of modifiers is as deep as it's long.
    let mut left = vec![Some(node)];
    while let Some(next) = left.pop() {
        let Some(node) = next else {
            parts.push(")".to_string());
            continue;
        };
        if matches!(node.kind(), "comment" | "multiline_comment") {
            continue;
        }
        if bodies.iter().any(|body| body.node == node) {
            parts.push("{}".into());
            continue;
        }
        if node.child_count() == 0 {
            parts.push(text(node, source).to_string());
            continue;
        }
        parts.push(format!("({}", node.kind()));
        left.push(None);
        left.extend(children(node).into_iter().rev().map(Some));
    }
    parts
}

/// The file's imports, with the `#if`s around them.
fn imports(root: Node<'_>, source: &str) -> String {
    children(root)
        .into_iter()
        .filter(|node| matches!(node.kind(), "import_declaration" | "directive"))
        .map(|node| format!("{}\n", text(node, source)))
        .collect()
}

fn bodies<'t>(root: Node<'t>, source: &'t str) -> Vec<Body<'t>> {
    let mut found = Vec::new();
    for node in children(root) {
        if node.kind() == "class_declaration" {
            in_type(node, source, None, &mut found);
        }
    }
    found
}

/// The bodies of the type or extension `node`. `outer`: why nothing in it can be replaced, from the type around it.
fn in_type<'t>(node: Node<'t>, source: &'t str, outer: Option<&'static str>, found: &mut Vec<Body<'t>>) {
    let field = |name: &str| node.child_by_field_name(name).map(|child| text(child, source));
    let (Some(kind), Some(type_name), Some(members)) = (
        field("declaration_kind"),
        field("name"),
        node.child_by_field_name("body"),
    ) else {
        return;
    };
    let generic = child_of_kind(node, "type_parameters").is_some() || child_of_kind(node, "type_constraints").is_some();
    let refusal = outer.or(if matches!(kind, "class" | "actor") {
        Some("is in a class")
    } else if generic {
        Some("is in a generic type")
    } else if type_name.contains(['.', '<']) {
        Some("is in a nested type")
    } else {
        None
    });
    for member in children(members) {
        let body = match member.kind() {
            "class_declaration" => {
                in_type(member, source, Some(refusal.unwrap_or("is in a nested type")), found);
                continue;
            }
            "property_declaration" => property(member, source),
            "function_declaration" => method(member, source),
            _ => None,
        };
        if let Some(body) = body {
            found.push(Body {
                type_name,
                refusal: refusal.or(body.refusal),
                ..body
            });
        }
    }
}

/// What a replacement repeats of a declaration's attributes and modifiers, or why it can't be one.
fn prefix(node: Node<'_>, source: &str) -> Result<String, &'static str> {
    let mut kept = String::new();
    for part in child_of_kind(node, "modifiers").map(children).unwrap_or_default() {
        let word = text(part, source);
        let keep = match (part.kind(), word) {
            ("attribute", word) if KNOWN_ATTRIBUTES.contains(&word) => word,
            ("attribute", _) => return Err("has an attribute only a build can apply"),
            (_, "static" | "class") => "static",
            (_, "nonisolated" | "mutating") => word,
            // Who may call it, which a replacement doesn't change.
            (_, _) => continue,
        };
        kept.push_str(keep);
        kept.push(' ');
    }
    Ok(kept)
}

/// Why a declaration that returns `returned` can't be replaced. SwiftUI erases only `some View` for this.
fn opaque(returned: &str) -> Option<&'static str> {
    let other = returned.starts_with("some ") && !matches!(returned, "some View" | "some SwiftUI.View");
    other.then_some("returns an opaque type")
}

/// `var name: Type { statements }`. One with `get` or `set` isn't: a change in it needs a build.
fn property<'t>(node: Node<'t>, source: &'t str) -> Option<Body<'t>> {
    let mut cursor = node.walk();
    let names: Vec<Node> = node.children_by_field_name("name", &mut cursor).collect();
    let [name] = names.as_slice() else { return None };
    let body = node.child_by_field_name("computed_value")?;
    let statements = child_of_kind(body, "statements")?;
    let annotation = text(child_of_kind(node, "type_annotation")?, source);
    let (prefix, refused) = match prefix(node, source) {
        Ok(prefix) => (prefix, None),
        Err(refusal) => (String::new(), Some(refusal)),
    };
    Some(Body {
        type_name: "",
        target: text(*name, source).to_string(),
        declaration: format!("{prefix}var {NAME}{annotation}"),
        statements: text(statements, source),
        node: body,
        refusal: refused.or(opaque(annotation.trim_start_matches(':').trim())),
    })
}

fn method<'t>(node: Node<'t>, source: &'t str) -> Option<Body<'t>> {
    let body = node.child_by_field_name("body")?;
    // Not by its field: the grammar gives the return type the same one.
    let name = child_of_kind(node, "simple_identifier")?;
    let labels: String = children(node)
        .into_iter()
        .filter(|child| child.kind() == "parameter")
        .filter_map(|parameter| {
            let label = parameter
                .child_by_field_name("external_name")
                .or_else(|| parameter.child_by_field_name("name"))?;
            Some(format!("{}:", text(label, source)))
        })
        .collect();
    let (prefix, refused) = match prefix(node, source) {
        Ok(prefix) => (prefix, None),
        Err(refusal) => (String::new(), Some(refusal)),
    };
    let signature = signature(node, name, body, source);
    let returned = signature
        .rsplit_once("->")
        .map_or("", |(_, returned)| returned.trim())
        .to_string();
    let generic = child_of_kind(node, "type_parameters").is_some()
        || child_of_kind(node, "type_constraints").is_some()
        || signature
            .strip_suffix(&returned)
            .unwrap_or(&signature)
            .contains("some ");
    Some(Body {
        type_name: "",
        target: format!("{}({labels})", text(name, source)),
        declaration: format!("{prefix}func {NAME}{signature}"),
        statements: child_of_kind(body, "statements").map_or("", |statements| text(statements, source)),
        node: body,
        refusal: refused.or(generic.then_some("is generic")).or(opaque(&returned)),
    })
}

/// A method's text from after its name to its body, without default values: a replacement can't have any.
fn signature(node: Node<'_>, name: Node<'_>, body: Node<'_>, source: &str) -> String {
    let mut kept = String::new();
    let mut at = name.end_byte();
    let mut equals = None;
    let mut cursor = node.walk();
    let defaults: Vec<usize> = node
        .children_by_field_name("default_value", &mut cursor)
        .map(|value| value.id())
        .collect();
    for child in children(node) {
        if child.kind() == "=" {
            equals = Some(child.start_byte());
        } else if defaults.contains(&child.id())
            && let Some(equals) = equals.take()
        {
            kept.push_str(source.get(at..equals).unwrap_or_default());
            at = child.end_byte();
        }
    }
    kept.push_str(source.get(at..body.start_byte()).unwrap_or_default());
    kept.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    const CARD: &str = r#"import SwiftUI
#if canImport(AppKit)
import AppKit
#endif

public struct Card: View {
    let title: String
    @State private var count = 0
    public init(title: String) { self.title = title }

    public var body: some View {
        VStack {
            Text(title) // the title
            caption
        }
    }

    @ViewBuilder
    private var caption: some View { Text("one") }

    private func label(for number: Int, _ more: String = "x(,", big: Bool = true) -> String { "\(number)" }
    func label(for number: Int) -> String { "" }
    func label(for text: String) -> String { "" }
    func pick<T>(_ value: T) -> T { value }
    @available(macOS 27, *) func new() -> Int { 1 }
    var made: some Sequence { [1] }
}

final class Drawn: NSView {
    override func draw(_ rect: NSRect) { print("one") }
}

struct Box<Content: View>: View {
    var body: some View { Text("box") }
}

enum Outer {
    struct Inner: View { var body: some View { Text("inner") } }
}

extension Card {
    static func total(of cards: [Card]) async throws -> Int { cards.count }
}

func global() -> Int { 1 }
"#;

    fn edit(from: &str, to: &str) -> Plan {
        assert!(CARD.contains(from), "{from}");
        plan(CARD, &CARD.replace(from, to), "Parts", "Card.swift", 3)
    }

    fn replaced(from: &str, to: &str) -> Replacement {
        match edit(from, to) {
            Plan::Replace(replacement) => replacement,
            other @ (Plan::Same | Plan::Build { .. }) => panic!("{from}: {other:?}"),
        }
    }

    fn built(from: &str, to: &str) -> String {
        match edit(from, to) {
            Plan::Build { because } => because,
            other @ (Plan::Same | Plan::Replace(_)) => panic!("{from}: {other:?}"),
        }
    }

    #[test]
    fn a_body_is_replaced_in_a_file_of_its_own() {
        let Replacement { source, types } =
            replaced("caption\n        }", "caption\n            Text(\"new\")\n        }");
        assert_eq!(types, ["Card"]);
        let start = "@_private(sourceFile: \"Card.swift\") import Parts\nimport SwiftUI\n#if canImport(AppKit)\n\
                     import AppKit\n#endif\n";
        assert!(source.starts_with(start), "{source}");
        let body = "extension Card {\n@_dynamicReplacement(for: body)\nvar __piton_3_0: some View {";
        assert!(source.contains(body), "{source}");
        assert!(
            source.contains("Text(\"new\")") && !source.contains("\"one\""),
            "only what changed: {source}"
        );
    }

    #[test]
    fn a_replacement_repeats_what_its_declaration_needs() {
        let source = replaced("Text(\"one\")", "Text(\"two\")").source;
        assert!(source.contains("@ViewBuilder var __piton_3_0: some View {"), "{source}");
        let source = replaced("{ \"\\(number)\" }", "{ \"no. \\(number)\" }").source;
        assert!(
            source.contains("@_dynamicReplacement(for: label(for:_:big:))"),
            "{source}"
        );
        assert!(
            source.contains("func __piton_3_0(for number: Int, _ more: String , big: Bool ) -> String {"),
            "without the defaults: {source}"
        );
        let source = replaced("cards.count", "cards.count + 1").source;
        assert!(
            source.contains("static func __piton_3_0(of cards: [Card]) async throws -> Int {"),
            "{source}"
        );
    }

    /// Two bodies in one save, and back: an undone edit is a change like any other.
    #[test]
    fn several_bodies_and_an_undo() {
        let edited = CARD
            .replace("\"one\") }\n\n", "\"two\") }\n\n")
            .replace("cards.count", "0");
        let there = plan(CARD, &edited, "Parts", "Card.swift", 1);
        let back = plan(&edited, CARD, "Parts", "Card.swift", 2);
        for (plan, says) in [(there, "Text(\"two\")"), (back, "Text(\"one\")")] {
            let Plan::Replace(replacement) = plan else {
                panic!("{plan:?}")
            };
            assert_eq!(replacement.types, ["Card"]);
            assert_eq!(replacement.source.matches("@_dynamicReplacement").count(), 2);
            assert!(replacement.source.contains(says));
        }
    }

    #[test]
    fn comments_and_whitespace_change_nothing() {
        assert_eq!(edit("// the title", "// a title"), Plan::Same);
        assert_eq!(
            edit("    let title: String\n", "    /* its */ let title: String\n\n"),
            Plan::Same
        );
    }

    #[test]
    fn what_only_a_build_can_do() {
        for (from, to) in [
            ("let title: String\n", "let title: String\n    let other = 1\n"),
            ("init(title: String) {", "init(title: String, x: Int = 1) {"),
            ("self.title = title }", "self.title = title + \"\" }"),
            ("count = 0", "count = 1"),
            ("func global() -> Int { 1 }", "func global() -> Int { 2 }"),
            ("big: Bool = true", "big: Bool = false"),
            ("import SwiftUI\n", "import SwiftUI\nimport Charts\n"),
            ("enum Outer {", "struct Fresh {}\nenum Outer {"),
            ("caption\n        }", "caption\n        "),
        ] {
            built(from, to);
        }
    }

    #[test]
    fn a_refusal_says_which_body_and_why() {
        for (from, to, why) in [
            ("print(\"one\")", "print(\"two\")", "draw(_:) of Drawn is in a class"),
            ("Text(\"box\")", "Text(\"b\")", "body of Box is in a generic type"),
            ("Text(\"inner\")", "Text(\"i\")", "body of Inner is in a nested type"),
            ("{ value }", "{ print(1); return value }", "pick(_:) of Card is generic"),
            (
                "-> Int { 1 }\n    var",
                "-> Int { 2 }\n    var",
                "new() of Card has an attribute",
            ),
            ("[1]", "[2]", "made of Card returns an opaque type"),
            (
                "(for number: Int) -> String { \"\" }",
                "(for number: Int) -> String { \"a\" }",
                "label(for:) of Card has overloads",
            ),
        ] {
            let because = built(from, to);
            assert!(because.contains(why), "{from}: {because}");
        }
    }
}
