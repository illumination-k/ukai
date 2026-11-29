//! What a relay answers about the reports of its workspace.

use serde::{Deserialize, Serialize};

use crate::publication::{Publication, Published};

/// Suffix of an agent's ACP endpoint that lists its workspace's reports. One
/// file is `<it>/files<project-relative URL path>`.
pub const REPORTS_PATH: &str = "/reports";

/// Path under [`REPORTS_PATH`] holding the files themselves.
pub const FILES_PATH: &str = "/files";

/// Path under [`REPORTS_PATH`] naming every file of the reports tree,
/// assets included, for the gateway to keep a copy of.
pub const TREE_PATH: &str = "/tree";

/// What a relay or gateway answers at [`REPORTS_PATH`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Listing {
    pub reports: Vec<Entry>,
    /// Set when the workspace is not running and the gateway answers from
    /// the copy it kept: when that copy was last brought up to date, in
    /// seconds since the epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub synced: Option<u64>,
}

/// What a relay answers at [`TREE_PATH`] under [`REPORTS_PATH`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tree {
    pub files: Vec<TreeEntry>,
}

/// One file of a [`Tree`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeEntry {
    /// Relative to the agent's checkout.
    pub path: String,
    /// Changes when the file does: its `ETag` when served.
    pub version: String,
}

/// One report in a [`Listing`]; newest first, as the relay lists them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// Relative to the agent's checkout, e.g. `reports/run.html`.
    pub path: String,
    /// When it last changed, in seconds since the epoch; absent when the
    /// server could not tell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified: Option<u64>,
    /// The sessions that published it, newest first, as the gateway adds
    /// them from what `ukai-store` keeps; empty for a report no session
    /// published (one the relay lists alone).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub published: Vec<Published>,
}

impl Listing {
    /// Add to each listed report the sessions that published it, newest
    /// first. A publication of a report no longer listed is left out: the
    /// listing is what can be opened.
    pub fn annotate(&mut self, publications: impl IntoIterator<Item = Publication>) {
        for publication in publications {
            if let Some(entry) = self
                .reports
                .iter_mut()
                .find(|entry| entry.path == publication.path)
            {
                entry
                    .published
                    .retain(|p| p.session != publication.published.session);
                entry.published.push(publication.published);
            }
        }
        for entry in &mut self.reports {
            entry.published.sort_by_key(|p| std::cmp::Reverse(p.at));
        }
    }
}

impl Entry {
    /// Whether `session` published this report.
    pub fn published_by(&self, session: &str) -> bool {
        self.published.iter().any(|p| p.session == session)
    }

    /// The title the latest publication gave it.
    pub fn title(&self) -> Option<&str> {
        self.published.iter().find_map(|p| p.title.as_deref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listings_round_trip() {
        let listing = Listing {
            reports: vec![
                Entry {
                    path: "reports/run.html".into(),
                    modified: Some(1_700_000_000),
                    published: Vec::new(),
                },
                Entry {
                    path: "reports/img/plot.png".into(),
                    modified: None,
                    published: Vec::new(),
                },
            ],
            synced: None,
        };
        let json = serde_json::to_string(&listing).unwrap_or_default();
        assert_eq!(serde_json::from_str::<Listing>(&json).ok(), Some(listing));
        assert!(!json.contains("null"), "{json}");
        // A listing from a relay that could not stat a file.
        assert_eq!(
            serde_json::from_str::<Listing>(r#"{"reports":[{"path":"reports/run.html"}]}"#)
                .ok()
                .and_then(|listing| listing.reports.first().cloned()),
            Some(Entry {
                path: "reports/run.html".into(),
                modified: None,
                published: Vec::new(),
            })
        );
    }

    fn publication(path: &str, session: &str, at: u64) -> Publication {
        Publication {
            path: path.into(),
            published: Published {
                session: session.into(),
                title: Some(format!("{session} at {at}")),
                at,
            },
        }
    }

    #[test]
    fn a_listing_says_who_published_each_report() {
        let entry = |path: &str| Entry {
            path: path.into(),
            modified: None,
            published: Vec::new(),
        };
        let mut listing = Listing {
            reports: vec![entry("reports/b.html"), entry("reports/a.html")],
            synced: None,
        };
        listing.annotate([
            publication("reports/a.html", "s1", 10),
            publication("reports/a.html", "s2", 30),
            publication("reports/b.html", "s1", 20),
            // Deleted since, so not listed.
            publication("reports/gone.html", "s1", 40),
        ]);
        let [b, a] = &listing.reports[..] else {
            panic!("{listing:?}");
        };
        assert!(b.published_by("s1") && !b.published_by("s2"));
        assert_eq!(
            a.published
                .iter()
                .map(|p| p.session.as_str())
                .collect::<Vec<_>>(),
            ["s2", "s1"]
        );
        assert_eq!(a.title(), Some("s2 at 30"));
        let json = serde_json::to_string(&listing).unwrap_or_default();
        assert_eq!(serde_json::from_str::<Listing>(&json).ok(), Some(listing));
    }

    #[test]
    fn publications_cross_the_wire() {
        let publication = publication("reports/a.html", "s1", 10);
        let pb = ukai_proto::reports::v1::Publication::from(publication.clone());
        assert_eq!(Publication::from(pb), publication);
    }
}
