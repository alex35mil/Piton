//! Previews: what a session's agent shows the user in the apps' Review Panel. A preview has a title and revisions, each
//! with named variants; a changed version of the same thing is a revision, not another preview. It belongs to its session
//! and is deleted with it, and so are the user's comments on it ([`comments`]).
//!
//! The daemon keeps its own copy of every revision ([`files`]), so what the user looks at never changes under them, and
//! every device gets the same. What a variant shows is a sum type ([`Content`]), a page its only kind today. A page is
//! code an agent wrote: the apps give it nothing (`PageIsolation` in PitonUI). See "Previews" in docs/design.md.
//!
//! "Review Panel" is the name the user sees; in code these are previews, since a review here is one of code.

pub mod comments;
mod files;

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

pub use self::files::{Files, Folder};

/// The largest page, in bytes. In base64 it stays well inside one message to an app (16 MiB).
pub const PAGE_LIMIT: usize = 5 * 1024 * 1024;
/// The most variants in a revision.
pub const VARIANT_LIMIT: usize = 6;
/// The longest title or variant name, in characters.
pub const NAME_LIMIT: usize = 80;

pub type PreviewId = u64;

/// A revision's number in its preview, from 1.
pub type RevisionNumber = u32;

/// A preview as the apps list it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Preview {
    pub id: PreviewId,
    pub title: String,
    /// The newest revision the user opened, on any device; 0 for none.
    pub seen: RevisionNumber,
    /// Oldest first; never empty.
    pub revisions: Vec<Revision>,
    /// The user's, by number.
    pub comments: Vec<comments::Comment>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Revision {
    pub number: RevisionNumber,
    /// When it was shown, Unix ms.
    pub at: u64,
    pub variants: Vec<Variant>,
}

/// One variant, as it's kept in the state database and listed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Variant {
    pub name: String,
    pub content: Content,
}

/// What a variant shows. Its data is fetched on its own (`preview.page`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Content {
    /// A self-contained HTML page.
    Page,
}

/// A revision by its preview.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevisionRef {
    pub preview: PreviewId,
    pub revision: RevisionNumber,
}

/// What the session list says of a session's previews.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreviewsMark {
    /// The revision shown last.
    pub newest: RevisionRef,
    /// Some preview's newest revision wasn't opened on any device yet.
    pub unseen: bool,
    /// How often their comments changed: another count, and an app reads them again.
    pub changes: u64,
}

/// What an agent shows, as it asks for it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Shown {
    pub title: String,
    pub variants: Vec<ShownVariant>,
    /// What the agent did about comments on the earlier revisions.
    #[serde(default)]
    pub addressed: Vec<comments::Addressed>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShownVariant {
    pub name: String,
    pub content: ShownContent,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ShownContent {
    Page { html: String },
}

/// What the user is asked to pick from: the newest revision of a preview, and its variants' names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickedFrom {
    pub on: RevisionRef,
    pub title: String,
    pub variants: Vec<String>,
}

/// Why a preview wasn't shown, or can't be read.
#[derive(Debug, thiserror::Error)]
pub enum PreviewError {
    #[error("{what} needs a name")]
    Unnamed { what: &'static str },
    #[error("{name:?} is too long: at most {NAME_LIMIT} characters")]
    NameTooLong { name: String },
    #[error("a mockup has 1 to {VARIANT_LIMIT} variants, not {count}")]
    VariantCount { count: usize },
    #[error("two variants are named {name:?}")]
    RepeatedVariant { name: String },
    #[error("{name:?} is empty")]
    EmptyPage { name: String },
    #[error("{name:?} is {size} bytes; the limit is {PAGE_LIMIT}")]
    PageTooLarge { name: String, size: usize },
    #[error("the session ended")]
    SessionEnded,
    #[error("this mockup isn't kept any more")]
    Gone,
    #[error("this session showed no mockup titled {title:?}")]
    NoSuchTitle { title: String },
    #[error("{title:?} has one variant: there's nothing to pick")]
    NothingToPick { title: String },
    #[error(transparent)]
    Comment(#[from] comments::CommentError),
    #[error("can't keep or read the mockup's pages: {0}")]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    State(#[from] crate::state::StateError),
}

impl Shown {
    /// The same with its names trimmed, once it's something the user can be shown.
    pub fn checked(mut self) -> Result<Self, PreviewError> {
        self.title = name(&self.title, "a mockup")?;
        if self.variants.is_empty() || self.variants.len() > VARIANT_LIMIT {
            return Err(PreviewError::VariantCount {
                count: self.variants.len(),
            });
        }
        let mut names = BTreeSet::new();
        for variant in &mut self.variants {
            variant.name = name(&variant.name, "a variant")?;
            if !names.insert(variant.name.clone()) {
                return Err(PreviewError::RepeatedVariant {
                    name: variant.name.clone(),
                });
            }
            let ShownContent::Page { html } = &variant.content;
            if html.trim().is_empty() {
                return Err(PreviewError::EmptyPage {
                    name: variant.name.clone(),
                });
            }
            if html.len() > PAGE_LIMIT {
                return Err(PreviewError::PageTooLarge {
                    name: variant.name.clone(),
                    size: html.len(),
                });
            }
        }
        Ok(self)
    }

    /// What's kept about its variants beside their data.
    pub fn variants(&self) -> Vec<Variant> {
        self.variants
            .iter()
            .map(|variant| Variant {
                name: variant.name.clone(),
                content: match variant.content {
                    ShownContent::Page { .. } => Content::Page,
                },
            })
            .collect()
    }

    /// Its variants' data, in their order.
    pub fn pages(&self) -> impl Iterator<Item = &str> {
        self.variants.iter().map(|variant| match &variant.content {
            ShownContent::Page { html } => html.as_str(),
        })
    }
}

/// A title or a variant's name on one line, trimmed.
pub fn name(text: &str, what: &'static str) -> Result<String, PreviewError> {
    let name = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() {
        return Err(PreviewError::Unnamed { what });
    }
    if name.chars().count() > NAME_LIMIT {
        return Err(PreviewError::NameTooLong { name });
    }
    Ok(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(title: &str, variants: &[(&str, &str)]) -> Shown {
        Shown {
            title: title.into(),
            variants: variants
                .iter()
                .map(|(name, html)| ShownVariant {
                    name: (*name).into(),
                    content: ShownContent::Page { html: (*html).into() },
                })
                .collect(),
            addressed: Vec::new(),
        }
    }

    #[test]
    fn names_are_one_trimmed_line() {
        let checked = shown("  Settings\n page ", &[(" Cards ", "<p>")]).checked().unwrap();
        assert_eq!(checked.title, "Settings page");
        assert_eq!(
            checked.variants(),
            [Variant {
                name: "Cards".into(),
                content: Content::Page
            }]
        );
        assert_eq!(checked.pages().collect::<Vec<_>>(), ["<p>"]);
    }

    #[test]
    fn what_can_t_be_shown_is_refused() {
        let long = "x".repeat(NAME_LIMIT + 1);
        let large = "x".repeat(PAGE_LIMIT + 1);
        let names: Vec<String> = (0..=VARIANT_LIMIT).map(|n| n.to_string()).collect();
        let many: Vec<(&str, &str)> = names.iter().map(|name| (name.as_str(), "<p>")).collect();
        let refusal = |title: &str, variants: &[(&str, &str)]| shown(title, variants).checked().unwrap_err();
        assert!(matches!(
            refusal(" ", &[("A", "<p>")]),
            PreviewError::Unnamed { what: "a mockup" }
        ));
        assert!(matches!(
            refusal("T", &[("", "<p>")]),
            PreviewError::Unnamed { what: "a variant" }
        ));
        assert!(matches!(
            refusal(&long, &[("A", "<p>")]),
            PreviewError::NameTooLong { .. }
        ));
        assert!(matches!(refusal("T", &[]), PreviewError::VariantCount { count: 0 }));
        assert!(matches!(refusal("T", &many), PreviewError::VariantCount { .. }));
        // The same name once trimmed.
        assert!(matches!(
            refusal("T", &[("A", "<p>"), ("A ", "<b>")]),
            PreviewError::RepeatedVariant { .. }
        ));
        assert!(matches!(refusal("T", &[("A", " \n")]), PreviewError::EmptyPage { .. }));
        assert!(matches!(
            refusal("T", &[("A", &large)]),
            PreviewError::PageTooLarge { .. }
        ));
    }
}
