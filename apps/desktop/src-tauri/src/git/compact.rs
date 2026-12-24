//! Packs the loose objects that backup commits pile up.
//!
//! Every commit writes one small file per note, folder and commit it touches,
//! and libgit2 never gathers them the way `git` itself does (`gc --auto`), so a
//! graph edited daily collects thousands. [`compact`] does the same as
//! `git repack` followed by `git prune-packed`: history is not rewritten and no
//! object is dropped, reachable or not.
//!
//! A loose file is removed only once its object has been read back from the new
//! pack with the same content hash.

use std::fs;
use std::path::{Path, PathBuf};

use git2::{Odb, Oid, Repository};
use serde::Serialize;

use crate::error::{AppError, AppResult};

use super::repo::open_existing;

/// Below this many loose objects packing isn't worth the work. Git's own
/// default (`gc.auto`) is 6700; a graph reaches this in a few weeks.
pub(super) const MIN_LOOSE_OBJECTS: usize = 2000;

/// Result of a [`compact`] run; `packed: 0` means there was too little to do.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactOutcome {
    pub packed: usize,
}

/// Move the repository's loose objects into one pack, once there are at least
/// `min_objects` of them.
pub(super) fn compact(root: &Path, min_objects: usize) -> AppResult<CompactOutcome> {
    let repo = open_existing(root)?;
    let objects = repo.commondir().join("objects");
    let loose = loose_objects(&objects)?;
    if loose.len() < min_objects.max(1) {
        return Ok(CompactOutcome { packed: 0 });
    }

    // Staged inside `objects/` so moving the pack into place is a rename.
    // Dropping the guard removes it, whatever happens below.
    let staging = tempfile::Builder::new()
        .prefix("tmp_dayjot_pack_")
        .tempdir_in(&objects)?;
    let staged_packs = staging.path().join("pack");
    fs::create_dir(&staged_packs)?;
    write_pack(&repo, &loose, &staged_packs)?;
    verify_pack(staging.path(), &loose)?;
    install_pack(&staged_packs, &objects.join("pack"))?;

    for (_, path) in &loose {
        // One that can't be removed is only a duplicate; the next run retries.
        let _ = fs::remove_file(path);
    }
    Ok(CompactOutcome {
        packed: loose.len(),
    })
}

/// Every loose object with its file: `objects/<2 hex>/<38 hex>`.
fn loose_objects(objects: &Path) -> AppResult<Vec<(Oid, PathBuf)>> {
    let mut found = Vec::new();
    for dir in fs::read_dir(objects)? {
        let dir = dir?;
        let prefix = dir.file_name().to_string_lossy().into_owned();
        if prefix.len() != 2 || !dir.file_type()?.is_dir() {
            continue;
        }
        for file in fs::read_dir(dir.path())? {
            let file = file?;
            let name = format!("{prefix}{}", file.file_name().to_string_lossy());
            // Skips an object still being written under a temporary name.
            if name.len() != 40 {
                continue;
            }
            if let Ok(oid) = Oid::from_str(&name) {
                found.push((oid, file.path()));
            }
        }
    }
    Ok(found)
}

fn write_pack(repo: &Repository, loose: &[(Oid, PathBuf)], dir: &Path) -> AppResult<()> {
    let mut builder = repo.packbuilder()?;
    for (oid, _) in loose {
        builder.insert_object(*oid, None)?;
    }
    builder.write(dir, 0o444)?;
    Ok(())
}

/// Read every object back from the staged pack alone.
fn verify_pack(staging: &Path, loose: &[(Oid, PathBuf)]) -> AppResult<()> {
    let odb = Odb::new()?;
    odb.add_disk_alternate(&staging.to_string_lossy())?;
    for (oid, _) in loose {
        let object = odb.read(*oid)?;
        if Oid::hash_object(object.kind(), object.data())? != *oid {
            return Err(AppError::io(format!(
                "packed object {oid} doesn't match its original"
            )));
        }
    }
    Ok(())
}

/// Move the pack into the repository, its index last: Git finds a pack by its
/// index, so it never sees half of one. Both are on disk before this returns.
fn install_pack(from: &Path, to: &Path) -> AppResult<()> {
    fs::create_dir_all(to)?;
    let mut files = fs::read_dir(from)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<std::io::Result<Vec<PathBuf>>>()?;
    files.sort_by_key(|path| path.extension().is_some_and(|extension| extension == "idx"));
    for file in files {
        fs::File::open(&file)?.sync_all()?;
        let Some(name) = file.file_name() else {
            continue;
        };
        fs::rename(&file, to.join(name))?;
    }
    fs::File::open(to)?.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn repo_with_history(commits: usize) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("notes")).unwrap();
        crate::git::setup(dir.path(), None, None).unwrap();
        for number in 0..commits {
            let text = format!("line {number}\n").repeat(number + 1);
            fs::write(dir.path().join("notes/a.md"), text).unwrap();
            crate::git::commit::commit_all(dir.path(), "edit", u64::MAX).unwrap();
        }
        dir
    }

    /// Every object with its content, read through a fresh handle.
    fn contents(root: &Path) -> BTreeSet<(String, Vec<u8>)> {
        let repo = Repository::open(root).unwrap();
        let odb = repo.odb().unwrap();
        let mut found = BTreeSet::new();
        odb.foreach(|oid| {
            let object = odb.read(*oid).unwrap();
            found.insert((oid.to_string(), object.data().to_vec()));
            true
        })
        .unwrap();
        found
    }

    fn loose_count(root: &Path) -> usize {
        loose_objects(&root.join(".git/objects")).unwrap().len()
    }

    #[test]
    fn packs_everything_loose_and_loses_nothing() {
        let dir = repo_with_history(12);
        let root = dir.path();
        // Unreachable content is recoverable history too: it must survive.
        let orphan = Repository::open(root)
            .unwrap()
            .blob(b"overwritten long ago")
            .unwrap();
        let before = contents(root);

        let outcome = compact(root, 1).unwrap();
        assert_eq!(outcome.packed, before.len());
        assert_eq!(contents(root), before);
        assert_eq!(loose_count(root), 0);
        let repo = Repository::open(root).unwrap();
        assert!(repo.find_blob(orphan).is_ok());

        // Only the pack and its index are left behind, and backup carries on.
        let names = |path: &str| fs::read_dir(root.join(path)).unwrap().count();
        assert_eq!(names(".git/objects/pack"), 2);
        assert!(
            !fs::read_dir(root.join(".git/objects")).unwrap().any(|dir| {
                dir.unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with("tmp_")
            })
        );
        fs::write(root.join("notes/a.md"), "after\n").unwrap();
        let commit = crate::git::commit::commit_all(root, "edit", u64::MAX).unwrap();
        assert!(commit.committed);
        compact(root, 1).unwrap();
        assert!(contents(root).is_superset(&before));
    }

    #[test]
    fn does_nothing_below_the_threshold() {
        let dir = repo_with_history(2);
        let loose = loose_count(dir.path());
        assert_eq!(compact(dir.path(), loose + 1).unwrap().packed, 0);
        assert_eq!(loose_count(dir.path()), loose);
    }

    #[test]
    fn a_damaged_object_stops_the_run_with_every_file_in_place() {
        let dir = repo_with_history(3);
        let loose = loose_objects(&dir.path().join(".git/objects")).unwrap();
        let (_, victim) = &loose[0];
        fs::remove_file(victim).unwrap();
        fs::write(victim, b"garbage").unwrap();

        assert!(compact(dir.path(), 1).is_err());
        assert_eq!(loose_count(dir.path()), loose.len());
    }
}
