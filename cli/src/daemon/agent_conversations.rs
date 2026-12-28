//! An agent reads or searches another agent's conversation (`messages/conversation.rs`): any agent it could write to,
//! and an archived session too. It's always read from pi's files, whether the other agent runs or not, so that one is
//! never started, asked, or told. A chat's is its whole chain, a file at a time from the newest.

use std::path::PathBuf;

use super::Daemon;
use crate::{
    messages::{
        AgentAddress, Recipient,
        conversation::{ConversationRefusal, Matches, Page, Reading, Searching},
    },
    session::{Lifecycle, Message, Numbering, Placement, Record, SessionKey, View, WorkerPlacement, chat_base},
};

/// One of a conversation's files.
struct ConversationFile {
    path: PathBuf,
    /// Whose user messages it has, as the view reads them: a chat's carry a stamp.
    numbering: Numbering,
}

/// An agent's conversation, to be read.
struct AgentConversation {
    name: String,
    /// Newest first.
    files: Vec<ConversationFile>,
}

impl Daemon {
    /// A page of the conversation of the agent `agent` names for session `key`'s agent, and that agent's name. Reads
    /// files: off the runtime.
    pub fn read_agent_conversation(
        &self,
        key: SessionKey,
        agent: AgentAddress,
        before: Option<i64>,
        limit: Option<usize>,
    ) -> Result<(String, Page), ConversationRefusal> {
        let conversation = self.agent_conversation(key, agent)?;
        let mut reading = Reading::new(before, limit);
        for file in &conversation.files {
            if reading.take(&messages(key, file)?).is_break() {
                break;
            }
        }
        Ok((conversation.name, reading.page()))
    }

    /// The messages of that agent's conversation with every word of `query`, and its name. Reads files: off the runtime.
    pub fn search_agent_conversation(
        &self,
        key: SessionKey,
        agent: AgentAddress,
        query: &str,
        before: Option<i64>,
    ) -> Result<(String, Matches), ConversationRefusal> {
        let mut searching = Searching::new(query, before)?;
        let conversation = self.agent_conversation(key, agent)?;
        for file in &conversation.files {
            if searching.take(&messages(key, file)?)?.is_break() {
                break;
            }
        }
        Ok((conversation.name, searching.matches()))
    }

    fn agent_conversation(
        &self,
        key: SessionKey,
        agent: AgentAddress,
    ) -> Result<AgentConversation, ConversationRefusal> {
        let recipient = self.agent_at(key, agent)?;
        let name = self.agent_name(recipient)?;
        let files = match recipient {
            Recipient::Session { session } => {
                let record = self
                    .records
                    .get(session)
                    .ok_or_else(|| ConversationRefusal::NoSuchAgent { agent: agent.text() })?;
                session_file(&record)?.into_iter().collect()
            }
            Recipient::Chat { chat } => {
                let chat = self
                    .chat(chat)
                    .map_err(|_| ConversationRefusal::NoSuchAgent { agent: agent.text() })?;
                let links = chat.chain.into_iter().enumerate().rev();
                links
                    // One pi never wrote, or that's gone: the rest is still the conversation.
                    .filter(|(_, link)| link.file.is_file())
                    .map(|(position, link)| ConversationFile {
                        path: link.file,
                        numbering: Numbering::Chat {
                            base: chat_base(position),
                            earlier: false,
                        },
                    })
                    .collect()
            }
        };
        Ok(AgentConversation { name, files })
    }
}

/// A standalone session's file; `None` while it has none, since pi writes it with the first reply.
fn session_file(record: &Record) -> Result<Option<ConversationFile>, ConversationRefusal> {
    let Some(file) = record.placement.file() else {
        return Ok(None);
    };
    if file.is_file() {
        return Ok(Some(ConversationFile {
            path: file.clone(),
            numbering: Numbering::Session,
        }));
    }
    match ended(&record.placement) && record.message_at.is_some() {
        true => Err(ConversationRefusal::Unreadable),
        false => Ok(None),
    }
}

/// Whether nothing will write the session's file as it stands: a run that's starting or going on may not have yet.
fn ended(placement: &Placement) -> bool {
    match placement {
        Placement::Source { lifecycle }
        | Placement::Worker {
            worker: WorkerPlacement::Active { lifecycle, .. },
        } => match lifecycle {
            Lifecycle::Stopped { .. } | Lifecycle::Failed { .. } => true,
            Lifecycle::Creating { .. } | Lifecycle::Live { .. } => false,
        },
        Placement::Worker {
            worker: WorkerPlacement::Archived { .. },
        } => true,
        Placement::Worker {
            worker: WorkerPlacement::Pending { .. },
        } => false,
    }
}

/// A file's messages, oldest first. `key` only numbers a view no one keeps.
fn messages(key: SessionKey, file: &ConversationFile) -> Result<Vec<Message>, ConversationRefusal> {
    View::stopped(key, &file.path, file.numbering)
        .map(|view| view.messages())
        .ok_or(ConversationRefusal::Unreadable)
}
