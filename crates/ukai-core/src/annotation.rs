//! An agent's review of a checkout's diff ([`ukai_domain::review`]) as the
//! diff pane shows it: where on the diff an annotation goes, which ones a
//! filter lets through, and how the user's reply reads to the agent. What a
//! review may hold is `ukai_domain::annotation`'s.

use ukai_domain::review::{Annotation, Priority, Review};

use crate::diff::FileChange;
use crate::review::{DiffLine, LineKind, ReviewComment};

/// Where an annotation shows on its file's diff.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    /// It is about the file as a whole.
    File,
    /// Under line `index` of hunk `hunk`; `outdated` when that line no
    /// longer reads as it did when the annotation was written.
    Line {
        hunk: usize,
        index: usize,
        outdated: bool,
    },
    /// Its line is not in the diff (any more), so it shows above it.
    Outside,
}

/// Where `annotation` shows on `file`'s diff.
pub fn place(annotation: &Annotation, file: &FileChange) -> Placement {
    let Some(at) = annotation.shown_at() else {
        return Placement::File;
    };
    let at = at as usize;
    for (hunk, lines) in file.hunks.iter().enumerate() {
        for (index, line) in lines.iter().enumerate() {
            if line.kind != LineKind::Removed && line.new == Some(at) {
                let outdated = !annotation.anchor.is_empty() && line.text != annotation.anchor;
                return Placement::Line {
                    hunk,
                    index,
                    outdated,
                };
            }
        }
    }
    Placement::Outside
}

/// Which annotations the diff pane shows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filter {
    /// Only these priorities; all when empty.
    pub priorities: Vec<Priority>,
    /// Only those with this tag.
    pub tag: Option<String>,
    /// Resolved ones too.
    pub resolved: bool,
}

impl Filter {
    pub fn shows(&self, annotation: &Annotation) -> bool {
        (self.resolved || !annotation.resolved)
            && (self.priorities.is_empty()
                || annotation
                    .priority
                    .is_some_and(|priority| self.priorities.contains(&priority)))
            && self
                .tag
                .as_ref()
                .is_none_or(|tag| annotation.tags.contains(tag))
    }

    /// Show `priority` too, or no longer, as a toggle of a chip.
    pub fn toggle(&mut self, priority: Priority) {
        match self.priorities.iter().position(|p| *p == priority) {
            Some(index) => {
                self.priorities.remove(index);
            }
            None => {
                self.priorities.push(priority);
                self.priorities.sort();
            }
        }
    }
}

/// The open annotations of `review` per priority, most pressing first, and
/// those with none.
pub fn open_counts(review: &Review) -> (Vec<(Priority, usize)>, usize) {
    let open = || review.annotations.iter().filter(|a| !a.resolved);
    let counts = Priority::ALL
        .into_iter()
        .map(|priority| {
            (
                priority,
                open().filter(|a| a.priority == Some(priority)).count(),
            )
        })
        .filter(|(_, count)| *count > 0)
        .collect();
    (counts, open().filter(|a| a.priority.is_none()).count())
}

/// The tags `review` uses, in order.
pub fn tags(review: &Review) -> Vec<String> {
    let mut tags: Vec<String> = review
        .annotations
        .iter()
        .flat_map(|annotation| annotation.tags.iter().cloned())
        .collect();
    tags.sort();
    tags.dedup();
    tags
}

/// The most pressing priority of the open annotations on `path`, and how
/// many there are.
pub fn file_mark(review: &Review, path: &str) -> Option<(Option<Priority>, usize)> {
    let open: Vec<&Annotation> = review
        .annotations
        .iter()
        .filter(|a| a.path == path && !a.resolved)
        .collect();
    (!open.is_empty()).then(|| (open.iter().filter_map(|a| a.priority).min(), open.len()))
}

/// The user's `reply` to `annotation`, as a comment for the agent's next
/// prompt, naming the annotation so the agent can answer it in its thread.
pub fn reply_comment(annotation: &Annotation, reply: &str) -> ReviewComment {
    ReviewComment {
        path: annotation.path.clone(),
        line: DiffLine {
            kind: LineKind::Context,
            old: None,
            new: annotation.shown_at().map(|line| line as usize),
            text: annotation.anchor.clone(),
        },
        body: format!(
            "(on your annotation `{}`: {}) {}",
            annotation.id,
            first_line(&annotation.body),
            reply.trim()
        ),
    }
}

fn first_line(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default();
    let mut short: String = line.chars().take(80).collect();
    if short.len() < line.len() {
        short.push('…');
    }
    short
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;
    use crate::diff::ChangeKind;

    fn file() -> FileChange {
        let line = |kind, old, new, text: &str| DiffLine {
            kind,
            old,
            new,
            text: text.into(),
        };
        FileChange {
            path: "a.rs".into(),
            kind: ChangeKind::Modified,
            binary: false,
            hunks: vec![
                vec![
                    line(LineKind::Context, Some(1), Some(1), "fn a() {}"),
                    line(LineKind::Removed, Some(2), None, "fn b() {}"),
                    line(LineKind::Added, None, Some(2), "fn b() -> u8 { 1 }"),
                ],
                vec![line(LineKind::Added, None, Some(20), "fn z() {}")],
            ],
        }
    }

    fn at(line: Option<u32>, anchor: &str) -> Annotation {
        Annotation {
            id: "a1".into(),
            path: "a.rs".into(),
            line,
            anchor: anchor.into(),
            body: "x".into(),
            ..Annotation::default()
        }
    }

    #[rstest]
    #[case::whole_file(at(None, ""), Placement::File)]
    #[case::on_its_line(at(Some(2), "fn b() -> u8 { 1 }"), Placement::Line { hunk: 0, index: 2, outdated: false })]
    #[case::changed_under_it(at(Some(2), "fn b() {}"), Placement::Line { hunk: 0, index: 2, outdated: true })]
    #[case::second_hunk(at(Some(20), "fn z() {}"), Placement::Line { hunk: 1, index: 0, outdated: false })]
    #[case::not_in_the_diff(at(Some(9), "x"), Placement::Outside)]
    fn places_an_annotation(#[case] annotation: Annotation, #[case] expected: Placement) {
        assert_eq!(place(&annotation, &file()), expected);
    }

    #[test]
    fn filters_by_priority_tag_and_resolution() {
        let annotation = |priority, tags: &[&str], resolved| Annotation {
            priority,
            tags: tags.iter().map(|t| (*t).to_owned()).collect(),
            resolved,
            ..Annotation::default()
        };
        let p1_risk = annotation(Some(Priority::P1), &["risk"], false);
        let p3 = annotation(Some(Priority::P3), &[], false);
        let none = annotation(None, &["risk"], false);
        let done = annotation(Some(Priority::P1), &[], true);

        let mut filter = Filter::default();
        assert!(filter.shows(&p1_risk) && filter.shows(&p3) && filter.shows(&none));
        assert!(!filter.shows(&done));
        filter.toggle(Priority::P1);
        assert!(filter.shows(&p1_risk) && !filter.shows(&p3) && !filter.shows(&none));
        filter.toggle(Priority::P1);
        filter.tag = Some("risk".into());
        assert!(filter.shows(&p1_risk) && filter.shows(&none) && !filter.shows(&p3));
        filter.tag = None;
        filter.resolved = true;
        assert!(filter.shows(&done));
    }

    #[test]
    fn counts_and_marks() {
        let review = Review {
            annotations: vec![
                Annotation {
                    path: "a.rs".into(),
                    priority: Some(Priority::P2),
                    tags: vec!["perf".into()],
                    ..Annotation::default()
                },
                Annotation {
                    path: "a.rs".into(),
                    priority: Some(Priority::P0),
                    tags: vec!["risk".into(), "perf".into()],
                    ..Annotation::default()
                },
                Annotation {
                    path: "b.rs".into(),
                    ..Annotation::default()
                },
                Annotation {
                    path: "b.rs".into(),
                    priority: Some(Priority::P0),
                    resolved: true,
                    ..Annotation::default()
                },
            ],
            ..Review::default()
        };
        assert_eq!(
            open_counts(&review),
            (vec![(Priority::P0, 1), (Priority::P2, 1)], 1)
        );
        assert_eq!(tags(&review), ["perf", "risk"]);
        assert_eq!(file_mark(&review, "a.rs"), Some((Some(Priority::P0), 2)));
        assert_eq!(file_mark(&review, "b.rs"), Some((None, 1)));
        assert_eq!(file_mark(&review, "c.rs"), None);
    }

    #[test]
    fn a_reply_names_the_annotation_for_the_agent() {
        let annotation = Annotation {
            id: "a3".into(),
            path: "src/lib.rs".into(),
            line: Some(10),
            end_line: Some(12),
            anchor: "    x.unwrap()".into(),
            body: "This unwraps a user's input.\nMore here.".into(),
            ..Annotation::default()
        };
        let comment = reply_comment(&annotation, " Use `?` instead. ");
        assert_eq!(comment.location(), "src/lib.rs:12");
        assert_eq!(
            comment.body,
            "(on your annotation `a3`: This unwraps a user's input.) Use `?` instead."
        );
    }
}
