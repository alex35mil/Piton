//! A message's Markdown as the text it shows: no marks, no link addresses, no diagram sources (a diagram is drawn), and
//! none of pi's notes about the images it resized, which the apps take out too (PitonKit's `ImageNotes`). Each block is on
//! a line of its own and a table's cells are tab-separated, as the apps lay them out.

use std::{borrow::Cow, sync::LazyLock};

use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use regex_lite::Regex;

use super::Role;

/// `markdown` as `role`'s message shows it. A user's line breaks stay; the agent's inside a paragraph read as spaces.
pub fn shown(role: Role, markdown: &str) -> String {
    let markdown = without_image_notes(markdown);
    let mut text = String::with_capacity(markdown.len());
    let mut diagram = false;
    for event in Parser::new_ext(&markdown, Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH) {
        match event {
            Event::Text(part) | Event::Code(part) | Event::InlineHtml(part) | Event::Html(part) => {
                if !diagram {
                    text.push_str(&part);
                }
            }
            Event::SoftBreak => text.push(match role {
                Role::User => '\n',
                Role::Agent => ' ',
            }),
            Event::HardBreak => text.push('\n'),
            Event::Start(Tag::CodeBlock(kind)) => {
                end_line(&mut text);
                diagram = match kind {
                    CodeBlockKind::Fenced(info) => info
                        .split_whitespace()
                        .next()
                        .is_some_and(|language| language.eq_ignore_ascii_case("mermaid")),
                    CodeBlockKind::Indented => false,
                };
            }
            Event::End(TagEnd::CodeBlock) => {
                diagram = false;
                end_line(&mut text);
            }
            Event::Start(Tag::Paragraph | Tag::Heading { .. } | Tag::Item) => end_line(&mut text),
            Event::End(TagEnd::TableCell) => text.push('\t'),
            Event::End(TagEnd::TableHead | TagEnd::TableRow) => {
                text.truncate(text.trim_end_matches('\t').len());
                end_line(&mut text);
            }
            // The rest has no text of its own: what's inside starts its line itself, or goes on in it.
            Event::Start(_)
            | Event::End(_)
            | Event::InlineMath(_)
            | Event::DisplayMath(_)
            | Event::FootnoteReference(_)
            | Event::Rule
            | Event::TaskListMarker(_) => {}
        }
    }
    text.trim().to_string()
}

fn end_line(text: &mut String) {
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
}

/// pi's note about an image it resized or converted, on a line of its own (PitonKit's `ImageNotes`).
static IMAGE_NOTE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^(\[Image: original \d+x\d+, displayed at \d+x\d+\. Multiply coordinates by \d+(\.\d+)? to map to original ",
        r"image\.\]|\[Image converted from \S+ to \S+\.\])$"
    ))
    .expect("the note's pattern")
});

fn without_image_notes(text: &str) -> Cow<'_, str> {
    if !text.contains("[Image") {
        return text.into();
    }
    let kept: Vec<&str> = text.split('\n').filter(|line| !IMAGE_NOTE.is_match(line)).collect();
    kept.join("\n").into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_and_addresses_go_and_the_text_stays() {
        let markdown = "# Signing\n\nThe **fire**wall uses `codesign`, see [the docs](https://example.com/x).\nMore.\n\n\
                        - one\n- two\n\n> quoted\n\n~~old~~";
        assert_eq!(
            shown(Role::Agent, markdown),
            "Signing\nThe firewall uses codesign, see the docs. More.\none\ntwo\nquoted\nold"
        );
    }

    #[test]
    fn code_and_tables_are_text_and_diagrams_arent() {
        let markdown = "Run:\n\n```sh\ncargo test\n  --all\n```\n\n```mermaid\ngraph TD\n```\n\n\
                        | a | b |\n| - | - |\n| 1 | 2 |\n\nAfter";
        assert_eq!(
            shown(Role::Agent, markdown),
            "Run:\ncargo test\n  --all\na\tb\n1\t2\nAfter"
        );
    }

    #[test]
    fn a_users_lines_stay_apart() {
        assert_eq!(shown(Role::User, "one\ntwo"), "one\ntwo");
        assert_eq!(shown(Role::Agent, "one\ntwo"), "one two");
    }

    #[test]
    fn pis_notes_about_images_are_left_out() {
        let note = "[Image: original 3604x2440, displayed at 2000x1354. Multiply coordinates by 1.80 to map to \
                    original image.]";
        assert_eq!(shown(Role::User, &format!("look\n\n{note}")), "look");
        assert_eq!(shown(Role::User, "[Image converted from image/heic to image/png.]"), "");
        assert_eq!(shown(Role::User, "an [Image of mine]"), "an [Image of mine]");
    }
}
