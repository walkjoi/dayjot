//! A Git pull finds a note both devices changed: settle what a line merge
//! can't, so an ordinary day on two devices doesn't end in a review.
//!
//! Git merges the file as plain lines, and two everyday daily-note shapes
//! always collide there: both devices adding lines at the end, and both
//! setting a different frontmatter key. This merges the parts by meaning:
//!
//! - **Frontmatter** — per key. The same key set to two values is a conflict.
//! - **Body** — three-way, then append-union when both sides only added to the
//!   ancestor: the other device's lines first, this device's last, the same
//!   order as [`super::unsaved`].
//!
//! It needn't be deterministic across devices the way the iCloud ladder is: the
//! remote branch takes one push at a time, so two devices never merge the same
//! pair of commits.

use crate::error::AppResult;
use crate::git::{OUR_LABEL, THEIR_LABEL};

use super::frontmatter::{merge_headers, split};
use super::markers::contains_conflict_markers;
use super::merge3::{diff3, Diff3Outcome};
use super::union::{append_union, appends_to};
use super::{ConflictSide, Resolution};

/// Merge a note Git left in conflict. `base` is the common ancestor, `None`
/// when both devices created the file; only daily notes combine then, because
/// two regular notes sharing a name may be unrelated. `None` means keep the
/// markers Git already wrote.
pub fn merge_committed(
    path: &str,
    base: Option<&str>,
    ours: &str,
    theirs: &str,
) -> AppResult<Option<Resolution>> {
    if base.is_none() && !path.starts_with("daily/") {
        return Ok(None);
    }
    // Markers from an earlier conflict would nest.
    if contains_conflict_markers(ours) || contains_conflict_markers(theirs) {
        return Ok(None);
    }
    let base = split(base.unwrap_or(""));
    let ours = split(ours);
    let theirs = split(theirs);

    let Some(header) = merge_header(base.header, ours.header, theirs.header) else {
        return Ok(None);
    };
    let with_header = |body: &str| match header.as_deref() {
        Some(header) if !header.is_empty() => format!("---\n{header}\n---\n{body}"),
        _ => body.to_string(),
    };

    let marked = match diff3(
        base.body,
        &side(ours.body, OUR_LABEL),
        &side(theirs.body, THEIR_LABEL),
    )? {
        Diff3Outcome::Clean(body) => {
            return Ok(Some(Resolution::Merged {
                content: with_header(&body),
            }))
        }
        Diff3Outcome::Conflicted(body) => body,
    };
    if appends_to(base.body, ours.body) && appends_to(base.body, theirs.body) {
        if let Some(body) = append_union(theirs.body, ours.body) {
            return Ok(Some(Resolution::Merged {
                content: with_header(&body),
            }));
        }
    }
    Ok(Some(Resolution::Marked {
        content: with_header(&marked),
    }))
}

/// The merged header, or `None` for a real conflict. An untouched side yields
/// the other byte for byte; only a two-sided change is rebuilt key by key.
fn merge_header(
    base: Option<&str>,
    ours: Option<&str>,
    theirs: Option<&str>,
) -> Option<Option<String>> {
    if ours == theirs || theirs == base {
        return Some(ours.map(str::to_string));
    }
    if ours == base {
        return Some(theirs.map(str::to_string));
    }
    merge_headers(base, ours.unwrap_or(""), theirs.unwrap_or("")).map(Some)
}

fn side(content: &str, label: &str) -> ConflictSide {
    ConflictSide {
        content: content.to_string(),
        label: label.to_string(),
        modified_ms: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAILY: &str = "daily/2026-10-05.md";

    fn merge(base: Option<&str>, ours: &str, theirs: &str) -> Option<Resolution> {
        merge_committed(DAILY, base, ours, theirs).unwrap()
    }

    fn merged(content: &str) -> Option<Resolution> {
        Some(Resolution::Merged {
            content: content.to_string(),
        })
    }

    #[test]
    fn both_devices_adding_lines_keeps_both() {
        assert_eq!(
            merge(Some("早上\n"), "早上\n晚上：跑步\n", "早上\n下午：买菜\n"),
            merged("早上\n下午：买菜\n晚上：跑步\n"),
        );
    }

    #[test]
    fn different_keys_and_added_lines_merge_together() {
        assert_eq!(
            merge(
                Some("早上\n"),
                "---\nmood: 4\n---\n早上\n跑步\n",
                "---\nperiod: true\n---\n早上\n买菜\n",
            ),
            merged("---\nmood: 4\nperiod: true\n---\n早上\n买菜\n跑步\n"),
        );
    }

    #[test]
    fn both_creating_the_day_keeps_both_but_same_named_notes_stay_apart() {
        assert_eq!(merge(None, "a\n", "b\n"), merged("b\na\n"));
        assert_eq!(
            merge_committed("notes/idea.md", None, "a\n", "b\n").unwrap(),
            None
        );
    }

    #[test]
    fn one_key_with_two_values_is_left_for_review() {
        let result = merge(
            Some("day\n"),
            "---\nmood: 4\n---\nday\n",
            "---\nmood: 2\n---\nday\n",
        );
        assert_eq!(result, None);
    }

    #[test]
    fn a_body_conflict_keeps_the_merged_header_readable() {
        let Some(Resolution::Marked { content }) = merge(
            Some("---\nprivate: true\n---\nline\n"),
            "---\nprivate: true\nmood: 4\n---\nline here\n",
            "---\nprivate: true\nperiod: true\n---\nline there\n",
        ) else {
            panic!("expected markers");
        };
        assert!(
            content.starts_with(
                "---\nprivate: true\nmood: 4\nperiod: true\n---\n<<<<<<< this device\n"
            ),
            "{content}"
        );
        assert!(contains_conflict_markers(&content));
    }

    #[test]
    fn a_rewritten_line_never_unions_into_a_duplicate() {
        let result = merge(Some("- a\n- b\n"), "- a\n- B\n", "- a\n- b\n- c\n");
        assert!(
            matches!(result, Some(Resolution::Marked { .. })),
            "{result:?}"
        );
    }

    #[test]
    fn an_existing_conflict_is_left_alone() {
        let marked = "<<<<<<< this device\na\n=======\nb\n>>>>>>> other device\n";
        assert_eq!(merge(Some("x\n"), marked, "y\n"), None);
    }
}
