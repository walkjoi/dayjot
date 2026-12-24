//! Recovery from a pull merge that a crash or power cut stopped halfway.
//!
//! Git then reports a merge in progress, and sync refuses to touch a merge it
//! may not own, so the backup would stay stuck until someone ran `git` by hand.
//! [`begin`] leaves a record beside the repository's own merge state, which
//! tells DayJot's merges from ones the user started; only the former are undone.
//!
//! Undoing keeps every file as it stands, except notes the merge had just
//! filled with conflict markers: those go back to this device's version, or the
//! next merge would nest markers inside markers. The next cycle then commits
//! and merges as usual.

use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use git2::{MergeFileOptions, Oid, Repository, RepositoryState};

use crate::error::AppResult;

use super::merge::{OUR_LABEL, THEIR_LABEL};

/// Lives in the Git directory, so it never syncs and is never committed.
const RECORD_FILE: &str = "dayjot-merge";

/// A lock on Git's index older than this has no live owner: Git holds it for
/// moments, and a merge that died while writing files leaves it behind.
const STALE_LOCK_AGE: Duration = Duration::from_secs(60);

fn record_path(repo: &Repository) -> PathBuf {
    repo.path().join(RECORD_FILE)
}

fn record_for(head: Oid, remote: Oid) -> String {
    format!("{head} {remote}\n")
}

/// Record that DayJot is about to merge `remote` into the current commit.
pub(super) fn begin(repo: &Repository, remote: Oid) -> AppResult<()> {
    let head = repo.head()?.peel_to_commit()?.id();
    fs::write(record_path(repo), record_for(head, remote))?;
    Ok(())
}

/// Drop the record: the merge finished, or its state was cleared.
pub(super) fn end(repo: &Repository) {
    let _ = fs::remove_file(record_path(repo));
}

/// Undo an interrupted DayJot merge. Returns false, having changed nothing,
/// when the state in progress isn't one.
pub(super) fn recover(repo: &Repository) -> AppResult<bool> {
    if repo.state() != RepositoryState::Merge {
        return Ok(false);
    }
    let Ok(record) = fs::read_to_string(record_path(repo)) else {
        return Ok(false);
    };
    let merge_head = fs::read_to_string(repo.path().join("MERGE_HEAD"))?;
    let Ok(remote) = Oid::from_str(merge_head.trim()) else {
        return Ok(false); // an octopus merge: not ours
    };
    let head = repo.head()?.peel_to_commit()?;

    if record != record_for(head.id(), remote) {
        // Stopped between committing the merge and clearing its state: HEAD is
        // already the merge commit, and only the leftovers need to go.
        let committed = head.parent_count() == 2
            && head.parent_id(1)? == remote
            && record == record_for(head.parent_id(0)?, remote);
        if !committed {
            return Ok(false);
        }
        remove_stale_index_lock(repo);
        repo.cleanup_state()?;
        end(repo);
        return Ok(true);
    }

    remove_stale_index_lock(repo);
    restore_marked_files(repo, &head, remote)?;
    repo.reset(head.as_object(), git2::ResetType::Mixed, None)?;
    repo.cleanup_state()?;
    end(repo);
    Ok(true)
}

fn remove_stale_index_lock(repo: &Repository) {
    let lock = repo.path().join("index.lock");
    let age = fs::metadata(&lock)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|modified| modified.elapsed().ok());
    if age.is_some_and(|age| age > STALE_LOCK_AGE) {
        let _ = fs::remove_file(lock);
    }
}

/// Put back this device's version of each file that holds exactly the conflict
/// markers the merge wrote. One edited since is the user's work and stays.
fn restore_marked_files(repo: &Repository, head: &git2::Commit, remote: Oid) -> AppResult<()> {
    let Some(root) = repo.workdir() else {
        return Ok(());
    };
    let merged = repo.merge_commits(head, &repo.find_commit(remote)?, None)?;
    if !merged.has_conflicts() {
        return Ok(());
    }
    for conflict in merged.conflicts()? {
        let conflict = conflict?;
        let (Some(ours), Some(theirs)) = (conflict.our, conflict.their) else {
            continue; // edited here, deleted there: no markers are written
        };
        let path = root.join(String::from_utf8_lossy(&ours.path).as_ref());
        let Ok(on_disk) = fs::read(&path) else {
            continue;
        };
        let our_blob = repo.find_blob(ours.id)?;
        let their_blob = repo.find_blob(theirs.id)?;
        if our_blob.is_binary() || their_blob.is_binary() {
            continue;
        }
        let base_blob = match &conflict.ancestor {
            Some(ancestor) => Some(repo.find_blob(ancestor.id)?),
            None => None,
        };
        if on_disk == marked(base_blob.as_ref(), &our_blob, &their_blob)? {
            crate::fs::atomic_write_bytes(root, &path, our_blob.content())?;
        }
    }
    Ok(())
}

/// What the merge checkout writes for a conflicted text file.
fn marked(base: Option<&git2::Blob>, ours: &git2::Blob, theirs: &git2::Blob) -> AppResult<Vec<u8>> {
    let input = |content| {
        let mut file = git2::MergeFileInput::new();
        file.content(content);
        file
    };
    let mut options = MergeFileOptions::new();
    options
        .our_label(OUR_LABEL)
        .their_label(THEIR_LABEL)
        .style_standard(true);
    let result = git2::merge_file(
        &input(base.map_or(&[][..], |blob| blob.content())),
        &input(ours.content()),
        &input(theirs.content()),
        Some(&mut options),
    )?;
    Ok(result.content().to_vec())
}
