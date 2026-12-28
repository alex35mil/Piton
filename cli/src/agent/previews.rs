//! A session's agent shows the user a preview (`preview_show`): the daemon keeps its own copy, and the user sees it when
//! they open it. Nothing is asked. pi's process reads the files, inside the session's sandbox, and sends their text: the
//! daemon never opens a path an agent names.

use serde::Serialize;

use crate::{
    daemon::Daemon,
    previews::{RevisionRef, Shown},
    session::SessionKey,
};

/// What's answered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PreviewShowResponse {
    PreviewShown {
        #[serde(flatten)]
        shown: RevisionRef,
    },
    PreviewRefused {
        message: String,
    },
}

pub fn serve(daemon: &Daemon, session: SessionKey, shown: Shown) -> PreviewShowResponse {
    match daemon.show_preview(session, shown) {
        Ok(shown) => PreviewShowResponse::PreviewShown { shown },
        Err(refusal) => {
            crate::log!("session {session}: preview refused: {refusal}");
            PreviewShowResponse::PreviewRefused {
                message: refusal.to_string(),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::previews::{ShownContent, ShownVariant};

    #[test]
    fn on_the_wire() {
        let parse = |content: serde_json::Value| {
            serde_json::from_value::<Shown>(json!({
                "title": "Settings", "variants": [{"name": "A", "content": content}]
            }))
        };
        assert_eq!(
            parse(json!({"kind": "page", "html": "<p>"})).unwrap(),
            Shown {
                title: "Settings".into(),
                variants: vec![ShownVariant {
                    name: "A".into(),
                    content: ShownContent::Page { html: "<p>".into() }
                }],
                addressed: Vec::new(),
            }
        );
        // Neither a path nor an address is content: the daemon reads nothing for an agent.
        assert!(parse(json!({"kind": "page", "path": "/etc/hosts"})).is_err());
        assert!(parse(json!({"kind": "address", "url": "http://localhost"})).is_err());
        let shown = RevisionRef {
            preview: 3,
            revision: 2,
        };
        assert_eq!(
            serde_json::to_value(PreviewShowResponse::PreviewShown { shown }).unwrap(),
            json!({"type": "preview_shown", "preview": 3, "revision": 2})
        );
    }
}
