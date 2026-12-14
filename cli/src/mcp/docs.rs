//! Piton's user documentation, embedded when the binary is built so it matches it: `docs/daemon.md` (running Piton,
//! sessions, workers, configuration, the sandbox) and `docs/logging.md`. Served on demand as MCP resources, one per
//! section, and found with `search_docs`; nothing goes into a system prompt.
//!
//! Each `##`, `###`, and `####` heading starts a section that runs to the next heading of any level, so a section is
//! its own text without its subsections'; the whole file is a resource too.

use serde::Serialize;

/// One embedded file.
struct DocFile {
    /// The resource name: `daemon`, `logging`.
    name: &'static str,
    text: &'static str,
}

const FILES: [DocFile; 2] = [
    DocFile {
        name: "daemon",
        text: include_str!("../../../docs/daemon.md"),
    },
    DocFile {
        name: "logging",
        text: include_str!("../../../docs/logging.md"),
    },
];

const SCHEME: &str = "piton://docs/";

/// A resource: a whole file, or one section of it.
#[derive(Debug, Clone, Serialize)]
pub struct Resource {
    pub uri: String,
    /// The heading path: `Daemon and CLI › Configuration › Sandbox`.
    pub name: String,
    #[serde(rename = "mimeType")]
    pub mime_type: &'static str,
    /// Bytes: what reading it costs a client, before it reads it.
    pub size: usize,
    /// For a whole file: that a section is the cheaper read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip)]
    pub text: String,
}

impl Resource {
    fn new(uri: String, name: String, text: String, description: Option<String>) -> Self {
        Self {
            uri,
            name,
            mime_type: "text/markdown",
            size: text.len(),
            description,
            text,
        }
    }
}

/// Every resource: each file, then its sections in order.
pub fn resources() -> Vec<Resource> {
    let mut out = Vec::new();
    for file in &FILES {
        let title = file
            .text
            .lines()
            .find_map(|line| line.strip_prefix("# "))
            .unwrap_or(file.name)
            .trim()
            .to_string();
        out.push(Resource::new(
            format!("{SCHEME}{}", file.name),
            title.clone(),
            file.text.to_string(),
            Some(format!(
                "The whole file (about {} tokens). Read a section (`{SCHEME}{}/…`) or use search_docs instead.",
                file.text.len() / 4,
                file.name
            )),
        ));
        out.extend(sections(file, &title));
    }
    out
}

/// The resource at `uri`.
pub fn read(uri: &str) -> Option<Resource> {
    resources().into_iter().find(|resource| resource.uri == uri)
}

fn sections(file: &DocFile, title: &str) -> Vec<Resource> {
    let mut out: Vec<Resource> = Vec::new();
    // The heading path so far, by level (2, 3, 4).
    let mut path: Vec<(usize, String)> = Vec::new();
    let mut slugs: Vec<String> = Vec::new();
    let mut fence = false;
    for line in file.text.lines() {
        if line.trim_start().starts_with("```") {
            fence = !fence;
        }
        let heading = match fence {
            true => None,
            false => heading(line),
        };
        match heading {
            Some((level, text)) => {
                path.retain(|(l, _)| *l < level);
                path.push((level, text.to_string()));
                let mut slug = path.iter().map(|(_, t)| slugify(t)).collect::<Vec<_>>().join("/");
                // Two headings with the same path: number the later ones.
                let mut n = 2;
                let base = slug.clone();
                while slugs.contains(&slug) {
                    slug = format!("{base}-{n}");
                    n += 1;
                }
                slugs.push(slug.clone());
                let name = std::iter::once(title)
                    .chain(path.iter().map(|(_, t)| t.as_str()))
                    .collect::<Vec<_>>()
                    .join(" › ");
                out.push(Resource::new(
                    format!("{SCHEME}{}/{slug}", file.name),
                    name,
                    format!("{line}\n"),
                    None,
                ));
            }
            None => {
                if let Some(section) = out.last_mut() {
                    section.text.push_str(line);
                    section.text.push('\n');
                    section.size = section.text.len();
                }
            }
        }
    }
    out
}

/// `## Text` as (2, "Text"), for levels 2 to 4.
fn heading(line: &str) -> Option<(usize, &str)> {
    let level = line.chars().take_while(|c| *c == '#').count();
    match (2..=4).contains(&level) {
        true => line[level..].strip_prefix(' ').map(|text| (level, text.trim())),
        false => None,
    }
}

fn slugify(text: &str) -> String {
    let mut slug = String::new();
    for c in text.chars() {
        match c.is_ascii_alphanumeric() {
            true => slug.push(c.to_ascii_lowercase()),
            false => {
                if !slug.ends_with('-') && !slug.is_empty() {
                    slug.push('-');
                }
            }
        }
    }
    slug.trim_end_matches('-').to_string()
}

/// A section that matched a search.
#[derive(Debug, Clone, Serialize)]
pub struct Hit {
    pub uri: String,
    pub name: String,
    /// The lines around the first match.
    pub excerpt: String,
}

/// The sections that match `query`'s words (case-insensitive), best first: more words in the heading path, then more
/// distinct words in the text, then more matches. At most `limit`.
pub fn search(query: &str, limit: usize) -> Vec<Hit> {
    let words: Vec<String> = query
        .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '.')
        .filter(|w| w.len() > 1)
        .map(str::to_lowercase)
        .collect();
    if words.is_empty() {
        return Vec::new();
    }
    let mut scored: Vec<((usize, usize, usize), Resource)> = resources()
        .into_iter()
        // Sections only: a whole file matches everything a section does.
        .filter(|resource| resource.uri.matches('/').count() > SCHEME.matches('/').count())
        .filter_map(|resource| {
            let name = resource.name.to_lowercase();
            let text = resource.text.to_lowercase();
            let in_name = words.iter().filter(|w| name.contains(w.as_str())).count();
            let in_text = words.iter().filter(|w| text.contains(w.as_str())).count();
            let matches: usize = words.iter().map(|w| text.matches(w.as_str()).count()).sum();
            (in_name + in_text > 0).then_some(((in_name, in_text, matches), resource))
        })
        .collect();
    scored.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    scored
        .into_iter()
        .take(limit)
        .map(|(_, resource)| Hit {
            excerpt: excerpt(&resource.text, &words),
            uri: resource.uri,
            name: resource.name,
        })
        .collect()
}

/// A few lines around the first line that holds a word, else the section's opening lines.
fn excerpt(text: &str, words: &[String]) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let at = lines
        .iter()
        .skip(1)
        .position(|line| {
            let line = line.to_lowercase();
            words.iter().any(|w| line.contains(w.as_str()))
        })
        .map_or(1, |i| i + 1);
    let start = at.saturating_sub(1).max(1);
    let end = (at + 3).min(lines.len());
    lines.get(start..end).unwrap_or_default().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each file and each of its sections is a resource, named by its heading path, with its own text.
    #[test]
    fn sections_are_resources() {
        let all = resources();
        let daemon = all.iter().find(|r| r.uri == "piton://docs/daemon").unwrap();
        assert!(daemon.text.contains("## Configuration"));
        // Its size and a pointer to the cheaper reads, so a client can decide before reading it.
        assert_eq!(daemon.size, daemon.text.len());
        assert!(daemon.description.as_deref().unwrap().contains("search_docs"));
        let trust = all
            .iter()
            .find(|r| r.uri == "piton://docs/daemon/configuration/repository-trust")
            .unwrap();
        assert_eq!(trust.name, "Daemon and CLI › Configuration › Repository trust");
        assert!(trust.text.starts_with("### Repository trust\n"));
        assert!(trust.text.contains("reconfirm"));
        assert!(!trust.text.contains("### State"), "a section stops at the next heading");
        assert_eq!(trust.size, trust.text.len());
        assert!(trust.description.is_none());
        assert!(all.iter().any(|r| r.uri.starts_with("piton://docs/logging/")));
        let uris: std::collections::HashSet<_> = all.iter().map(|r| r.uri.as_str()).collect();
        assert_eq!(uris.len(), all.len(), "URIs are unique");
        assert!(read("piton://docs/daemon/configuration/chats").is_some());
        assert!(read("piton://docs/nope").is_none());
    }

    /// A search finds sections by their words, a heading match first, with an excerpt around the match.
    #[test]
    fn search_ranks_headings_first() {
        let hits = search("repository trust reconfirm", 5);
        assert_eq!(hits[0].uri, "piton://docs/daemon/configuration/repository-trust");
        assert!(hits[0].excerpt.to_lowercase().contains("trust"), "{}", hits[0].excerpt);
        assert!(search("zzzzqqq", 5).is_empty());
        assert!(search("", 5).is_empty());
        assert!(search("sandbox", 3).len() <= 3);
    }
}
