//! A note and its revisions.
//!
//! A note is a named piece of Markdown with a one-line description: a
//! convention, a decision, a pitfall, something learnt about the codebase
//! that should outlive one session without being committed to it.
//!
//! Every write and delete makes a [`Revision`]; nothing is lost, and a
//! deleted note can be written again. What a person writes is approved as
//! it is written; what an agent writes waits for a person to approve it
//! ([`Note::approved`] keeps the last approved revision meanwhile), and only
//! approved notes are put before every session, except those
//! [`NoteSpec::on_demand`], which are only listed when asked for. A write
//! names the revision it read ([`NoteWrite::base_revision`], 0 for a new
//! note), and is refused when the note has moved on since.

use serde::{Deserialize, Serialize};

/// The part of a note its writer sets; the name is in the URL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteSpec {
    /// One line telling what the note is about, so a reader can decide
    /// whether to read it.
    pub description: String,
    /// Markdown.
    pub body: String,
    /// Words to find the note by, like `research` or `build`.
    #[serde(
        default,
        deserialize_with = "or_default",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub tags: Vec<String>,
    /// Whether sessions are left to ask for the note (`list_knowledge` by
    /// tag) rather than shown it from the start: for research and other
    /// notes only some tasks need.
    #[serde(
        default,
        deserialize_with = "or_default",
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub on_demand: bool,
    /// Where what the note says comes from, when that is outside the
    /// repositories: the URLs of the papers, releases, issues, and pages a
    /// reader can check it against.
    #[serde(
        default,
        deserialize_with = "or_default",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub sources: Vec<String>,
}

/// Who last wrote a note.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Editor {
    /// Someone through the app.
    User,
    /// An agent, through the relay's MCP server.
    Agent,
}

/// What a write sends: the note, and the revision it was based on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteWrite {
    #[serde(flatten)]
    pub spec: NoteSpec,
    /// The revision the writer read: 0 to create a note (or write one that
    /// was deleted), refused when it is not the note's current one.
    #[serde(default)]
    pub base_revision: u64,
    /// The commit the writer's checkout was at, as it says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
}

/// Where a revision came from, beyond who wrote it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Provenance {
    /// The gateway workspace of the agent pod that wrote it, as the gateway
    /// found it from the pod's token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    /// The commit the writer's checkout was at, as the writer said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
}

/// A scope's notes, as `GET .../knowledge` lists them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Listing {
    /// What the notes are kept under: agents with the same scope share them.
    pub scope: String,
    pub notes: Vec<NoteSummary>,
}

/// A note as listed: everything but the body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteSummary {
    pub name: String,
    pub description: String,
    #[serde(
        default,
        deserialize_with = "or_default",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub tags: Vec<String>,
    #[serde(
        default,
        deserialize_with = "or_default",
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub on_demand: bool,
    pub revision: u64,
    /// Unix seconds.
    pub updated: i64,
    pub updated_by: Editor,
    /// The last revision a person approved, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved: Option<ApprovedSummary>,
}

impl NoteSummary {
    /// Whether the latest revision waits for a person to approve it.
    pub fn awaits_review(&self) -> bool {
        self.approved
            .as_ref()
            .is_none_or(|approved| approved.revision != self.revision)
    }
}

/// The approved revision of a listed note.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovedSummary {
    pub revision: u64,
    pub description: String,
    #[serde(
        default,
        deserialize_with = "or_default",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub tags: Vec<String>,
    #[serde(
        default,
        deserialize_with = "or_default",
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub on_demand: bool,
}

/// The last revision of a note a person approved, whole.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Approved {
    pub revision: u64,
    #[serde(flatten)]
    pub spec: NoteSpec,
    pub updated: i64,
    pub updated_by: Editor,
    #[serde(default)]
    pub provenance: Provenance,
}

/// A whole note, as it is now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    pub name: String,
    #[serde(flatten)]
    pub spec: NoteSpec,
    /// Counts every write and delete of the name, from 1.
    pub revision: u64,
    pub updated: i64,
    pub updated_by: Editor,
    #[serde(default)]
    pub provenance: Provenance,
    /// The last revision a person approved: this one, an earlier one while
    /// a later one waits, or none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved: Option<Approved>,
}

impl Note {
    pub fn summary(&self) -> NoteSummary {
        NoteSummary {
            name: self.name.clone(),
            description: self.spec.description.clone(),
            tags: self.spec.tags.clone(),
            on_demand: self.spec.on_demand,
            revision: self.revision,
            updated: self.updated,
            updated_by: self.updated_by,
            approved: self.approved.as_ref().map(|approved| ApprovedSummary {
                revision: approved.revision,
                description: approved.spec.description.clone(),
                tags: approved.spec.tags.clone(),
                on_demand: approved.spec.on_demand,
            }),
        }
    }

    /// Whether the latest revision waits for a person to approve it.
    pub fn awaits_review(&self) -> bool {
        self.approved
            .as_ref()
            .is_none_or(|approved| approved.revision != self.revision)
    }
}

/// One write or delete of a note, kept for good.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Revision {
    pub revision: u64,
    /// The note as written; for a delete, as it was before.
    #[serde(flatten)]
    pub spec: NoteSpec,
    pub updated: i64,
    pub updated_by: Editor,
    #[serde(default)]
    pub provenance: Provenance,
    /// Whether this revision deleted the note.
    #[serde(default)]
    pub deleted: bool,
}

/// A field notes written before it existed have as `null`, read as its
/// default.
fn or_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Option::unwrap_or_default)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_note_reads_back_flat() {
        let note = Note {
            name: "build".into(),
            spec: NoteSpec {
                description: "How to build on macOS".into(),
                body: "Set `GGML_NATIVE=OFF`.".into(),
                tags: vec!["build".into()],
                on_demand: false,
                sources: Vec::new(),
            },
            revision: 3,
            updated: 1,
            updated_by: Editor::Agent,
            provenance: Provenance {
                workspace: Some("0a1b2c3d4e5f".into()),
                commit: None,
            },
            approved: None,
        };
        assert!(note.awaits_review());
        let json = serde_json::to_value(&note).unwrap_or_default();
        assert_eq!(json["description"], "How to build on macOS");
        assert_eq!(json["updated_by"], "agent");
        assert_eq!(json["tags"], serde_json::json!(["build"]));
        assert_eq!(json.get("on_demand"), None);
        assert_eq!(
            json["provenance"],
            serde_json::json!({ "workspace": "0a1b2c3d4e5f" })
        );
        assert_eq!(serde_json::from_value::<Note>(json).ok(), Some(note));
    }

    #[test]
    fn a_note_written_before_tags_reads_with_none() {
        let note: NoteSummary = serde_json::from_value(serde_json::json!({
            "name": "build", "description": "d", "tags": null, "on_demand": null,
            "revision": 1, "updated": 0, "updated_by": "user",
        }))
        .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!((note.tags, note.on_demand), (Vec::new(), false));
    }

    #[test]
    fn a_write_without_a_base_creates() {
        let write: NoteWrite =
            serde_json::from_value(serde_json::json!({ "description": "d", "body": "b" }))
                .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(write.base_revision, 0);
        assert_eq!(write.commit, None);
        assert_eq!(write.spec.tags, Vec::<String>::new());
        assert!(!write.spec.on_demand);
    }
}
