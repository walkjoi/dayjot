//! Integration tests for the git primitives, exercised against tempdir graphs
//! and a local bare "remote" (libgit2's local transport — no network, no
//! credentials, same code paths as HTTPS apart from auth).

use std::fs;
use std::path::{Path, PathBuf};

use git2::{Repository, RepositoryInitOptions};
use tempfile::{tempdir, TempDir};

use super::commit::commit_all;
use super::merge::{merge_remote, start_merge, MergeKind};
use super::remote::{fetch, push};
use super::{setup, status, MAX_FILE_BYTES};

/// Scaffold a minimal graph layout (what `fs::bootstrap` produces).
fn scaffold_graph(root: &Path) {
    for dir in ["daily", "notes", "assets", ".dayjot"] {
        fs::create_dir_all(root.join(dir)).unwrap();
    }
    fs::write(
        root.join(".gitignore"),
        crate::graph_gitignore::default_contents(),
    )
    .unwrap();
    fs::write(root.join(".dayjot/index.sqlite"), "not a real db").unwrap();
}

fn write(root: &Path, rel: &str, contents: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

fn read(root: &Path, rel: &str) -> String {
    fs::read_to_string(root.join(rel)).unwrap()
}

fn head_message(root: &Path) -> String {
    let repo = Repository::open(root).unwrap();
    let commit = repo.head().unwrap().peel_to_commit().unwrap();
    commit.message().unwrap().trim().to_string()
}

/// A bare remote + a primary graph connected to it.
struct Fixture {
    _dir: TempDir,
    remote_url: String,
    graph_a: PathBuf,
}

fn fixture() -> Fixture {
    let dir = tempdir().unwrap();
    let bare = dir.path().join("remote.git");
    let mut opts = RepositoryInitOptions::new();
    opts.bare(true).initial_head("main");
    Repository::init_opts(&bare, &opts).unwrap();
    let remote_url = bare.to_string_lossy().into_owned();

    let graph_a = dir.path().join("graph-a");
    scaffold_graph(&graph_a);
    setup(&graph_a, Some(remote_url.clone()), None).unwrap();

    Fixture {
        _dir: dir,
        remote_url,
        graph_a,
    }
}

/// Clone the remote into a second "device". `commit_all`/`merge_remote` only
/// need a repo at the root, so the clone stands in for a second graph.
fn second_device(fixture: &Fixture) -> PathBuf {
    let root = fixture._dir.path().join("graph-b");
    Repository::clone(&fixture.remote_url, &root).unwrap();
    root
}

fn head_tree_paths(root: &Path) -> Vec<String> {
    let repo = Repository::open(root).unwrap();
    let tree = repo.head().unwrap().peel_to_tree().unwrap();
    let mut paths = Vec::new();
    tree.walk(git2::TreeWalkMode::PreOrder, |prefix, entry| {
        if entry.kind() == Some(git2::ObjectType::Blob) {
            paths.push(format!("{prefix}{}", entry.name().unwrap_or("")));
        }
        git2::TreeWalkResult::Ok
    })
    .unwrap();
    paths
}

#[test]
fn setup_initializes_main_and_origin() {
    let fixture = fixture();
    let status = status(&fixture.graph_a).unwrap();
    assert!(status.initialized);
    assert_eq!(status.branch.as_deref(), Some("main"));
    assert_eq!(
        status.remote_url.as_deref(),
        Some(fixture.remote_url.as_str())
    );
    assert!(!status.in_progress);
}

#[test]
fn setup_creates_graph_gitignore_defaults_when_missing() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("graph");
    fs::create_dir_all(&root).unwrap();

    setup(&root, None, None).unwrap();

    let gitignore = read(&root, ".gitignore");
    assert!(gitignore.contains("/.dayjot/"));
    assert!(gitignore.contains(".DS_Store"));
    assert!(gitignore.contains("Thumbs.db"));
    assert!(gitignore.contains("*.swp"));
}

#[test]
fn commit_excludes_dayjot_and_skips_when_clean() {
    let fixture = fixture();
    let root = &fixture.graph_a;
    write(root, "notes/a.md", "# A\n");

    let first = commit_all(root, "Update notes", MAX_FILE_BYTES).unwrap();
    assert!(first.committed);
    assert!(first.sha.is_some());

    let paths = head_tree_paths(root);
    assert!(paths.contains(&"notes/a.md".to_string()));
    assert!(paths.contains(&".gitignore".to_string()));
    assert!(
        !paths.iter().any(|path| path.starts_with(".dayjot")),
        ".dayjot/ leaked into backup: {paths:?}"
    );

    let second = commit_all(root, "Update notes", MAX_FILE_BYTES).unwrap();
    assert!(!second.committed, "clean tree must not produce a commit");
}

#[test]
fn commit_describes_single_note_changes() {
    let fixture = fixture();
    let root = &fixture.graph_a;

    write(root, "notes/project-atlas.md", "# Project Atlas\n");
    commit_all(root, "Update notes", MAX_FILE_BYTES).unwrap();
    assert_eq!(head_message(root), "Add Project Atlas");

    write(
        root,
        "notes/project-atlas.md",
        "# Project Atlas\n\nNext step\n",
    );
    commit_all(root, "Update notes", MAX_FILE_BYTES).unwrap();
    assert_eq!(head_message(root), "Update Project Atlas");

    fs::remove_file(root.join("notes/project-atlas.md")).unwrap();
    commit_all(root, "Update notes", MAX_FILE_BYTES).unwrap();
    assert_eq!(head_message(root), "Delete Project Atlas");
}

#[test]
fn commit_uses_authored_note_subjects() {
    let fixture = fixture();
    let root = &fixture.graph_a;

    write(
        root,
        "notes/01arz3ndektsv4rrffq69g5fav.md",
        "---\ntitle: \"Project #1\"\n---\n# Ignored H1\n",
    );
    commit_all(root, "Update notes", MAX_FILE_BYTES).unwrap();
    assert_eq!(head_message(root), "Add Project #1");

    write(
        root,
        "notes/01arz3ndektsv4rrffq69g5fav.md",
        "# Launch Review\n\n- agenda\n",
    );
    commit_all(root, "Update notes", MAX_FILE_BYTES).unwrap();
    assert_eq!(head_message(root), "Update Launch Review");

    fs::remove_file(root.join("notes/01arz3ndektsv4rrffq69g5fav.md")).unwrap();
    commit_all(root, "Update notes", MAX_FILE_BYTES).unwrap();
    assert_eq!(head_message(root), "Delete Launch Review");
}

#[test]
fn commit_describes_note_renames() {
    let fixture = fixture();
    let root = &fixture.graph_a;

    write(
        root,
        "notes/original.md",
        "# Original Name\n\n- stable body line one\n- stable body line two\n- stable body line three\n",
    );
    commit_all(root, "Update notes", MAX_FILE_BYTES).unwrap();

    fs::remove_file(root.join("notes/original.md")).unwrap();
    write(
        root,
        "notes/renamed.md",
        "# Renamed Name\n\n- stable body line one\n- stable body line two\n- stable body line three\n",
    );
    commit_all(root, "Update notes", MAX_FILE_BYTES).unwrap();
    assert_eq!(head_message(root), "Rename Original Name to Renamed Name");
}

#[test]
fn commit_does_not_leak_private_authored_titles() {
    let fixture = fixture();
    let root = &fixture.graph_a;

    write(
        root,
        "notes/private-project.md",
        "---\nprivate: true\ntitle: Secret Plan\n---\n# Secret Heading\n",
    );
    commit_all(root, "Update notes", MAX_FILE_BYTES).unwrap();
    assert_eq!(head_message(root), "Add private note");
}

#[test]
fn commit_summarizes_note_batches() {
    let fixture = fixture();
    let root = &fixture.graph_a;

    write(root, "daily/2026-06-23.md", "# Daily\n");
    write(root, "notes/project-atlas.md", "# Project Atlas\n");
    commit_all(root, "Update notes", MAX_FILE_BYTES).unwrap();
    assert_eq!(head_message(root), "Add 2 notes");

    write(root, "daily/2026-06-23.md", "# Daily\n\n- one\n");
    write(
        root,
        "notes/project-atlas.md",
        "# Project Atlas\n\nNext step\n",
    );
    commit_all(root, "Update notes", MAX_FILE_BYTES).unwrap();
    assert_eq!(head_message(root), "Update 2 notes");
}

#[test]
fn commit_mentions_note_and_attachment_batches() {
    let fixture = fixture();
    let root = &fixture.graph_a;

    write(root, "notes/capture.md", "# Capture\n");
    write(root, "assets/screenshot.png", "not really a png\n");
    commit_all(root, "Update notes", MAX_FILE_BYTES).unwrap();
    assert_eq!(head_message(root), "Add 1 note and 1 attachment");
}

#[test]
fn commit_describes_mixed_note_and_file_batches_by_action() {
    let fixture = fixture();
    let root = &fixture.graph_a;

    write(root, "notes/capture.md", "# Capture\n");
    write(root, "books/book.json", "{}\n");
    commit_all(root, "Update notes", MAX_FILE_BYTES).unwrap();
    assert_eq!(head_message(root), "Add 1 note and 1 file");
}

#[test]
fn commit_falls_back_for_metadata_only_changes() {
    let fixture = fixture();
    let root = &fixture.graph_a;

    commit_all(root, "Update notes", MAX_FILE_BYTES).unwrap();
    assert_eq!(head_message(root), "Update notes");
}

#[test]
fn commit_records_deletions() {
    let fixture = fixture();
    let root = &fixture.graph_a;
    write(root, "notes/gone.md", "# Gone\n");
    commit_all(root, "add", MAX_FILE_BYTES).unwrap();

    fs::remove_file(root.join("notes/gone.md")).unwrap();
    let outcome = commit_all(root, "delete", MAX_FILE_BYTES).unwrap();
    assert!(outcome.committed);
    assert!(!head_tree_paths(root).contains(&"notes/gone.md".to_string()));
}

#[test]
fn oversized_files_are_skipped_and_reported() {
    let fixture = fixture();
    let root = &fixture.graph_a;
    // Commit the scaffold first: tracked-but-unchanged files (like the
    // .gitignore, larger than the tiny test threshold) must NOT be reported —
    // only files whose changes are actually being withheld.
    commit_all(root, "scaffold", MAX_FILE_BYTES).unwrap();

    write(root, "notes/small.md", "tiny\n");
    write(root, "assets/huge.bin", "0123456789abcdef");

    let outcome = commit_all(root, "guarded", 10).unwrap();
    assert!(outcome.committed);
    assert_eq!(
        outcome.skipped_large_files.len(),
        1,
        "{:?}",
        outcome.skipped_large_files
    );
    assert_eq!(outcome.skipped_large_files[0].path, "assets/huge.bin");

    let paths = head_tree_paths(root);
    assert!(paths.contains(&"notes/small.md".to_string()));
    assert!(!paths.contains(&"assets/huge.bin".to_string()));
}

#[test]
fn push_and_fetch_round_trip() {
    let fixture = fixture();
    let root = &fixture.graph_a;
    write(root, "notes/a.md", "# A\n");
    let first = commit_all(root, "first", MAX_FILE_BYTES).unwrap();
    assert!(first.ahead >= 1, "{first:?}");

    let outcome = push(root, None).unwrap();
    assert!(outcome.pushed, "push failed: {outcome:?}");

    let delta = fetch(root, None).unwrap();
    assert_eq!(delta.ahead, 0);
    assert_eq!(delta.behind, 0);

    // The engine's skip condition: a clean no-op commit that is also not
    // ahead means there is nothing to push at all.
    let idle = commit_all(root, "noop", MAX_FILE_BYTES).unwrap();
    assert!(!idle.committed);
    assert_eq!(idle.ahead, 0);
}

#[test]
fn disconnect_drops_origin_but_keeps_history() {
    let fixture = fixture();
    let root = &fixture.graph_a;
    write(root, "notes/a.md", "# A\n");
    commit_all(root, "first", MAX_FILE_BYTES).unwrap();
    push(root, None).unwrap();

    let after = super::disconnect(root).unwrap();
    assert!(after.initialized);
    assert!(after.remote_url.is_none());
    assert!(head_tree_paths(root).contains(&"notes/a.md".to_string()));

    // Idempotent, and reconnecting works.
    super::disconnect(root).unwrap();
    let reconnected = setup(root, Some(fixture.remote_url.clone()), None).unwrap();
    assert!(reconnected.remote_url.is_some());
}

#[test]
fn clone_restores_a_backup_into_an_empty_destination() {
    let fixture = fixture();
    let root = &fixture.graph_a;
    write(root, "notes/a.md", "# A\n");
    commit_all(root, "first", MAX_FILE_BYTES).unwrap();
    push(root, None).unwrap();

    let target = fixture._dir.path().join("restored");
    super::remote::clone(&fixture.remote_url, &target, None).unwrap();
    assert_eq!(read(&target, "notes/a.md"), "# A\n");

    // A non-empty destination is refused — a restore must never overwrite.
    let occupied = fixture._dir.path().join("occupied");
    fs::create_dir_all(&occupied).unwrap();
    fs::write(occupied.join("keep.txt"), "existing").unwrap();
    assert!(super::remote::clone(&fixture.remote_url, &occupied, None).is_err());
}

#[test]
fn first_sync_against_an_empty_remote_pushes() {
    let fixture = fixture();
    let root = &fixture.graph_a;
    write(root, "notes/a.md", "# A\n");
    commit_all(root, "first", MAX_FILE_BYTES).unwrap();

    // The engine's launch cycle is commit → fetch → merge → push. A brand-new
    // backup repo has no remote branch yet; that must not error the cycle
    // before the push that creates it (PR #96 review).
    let delta = fetch(root, None).unwrap();
    assert_eq!(delta.behind, 0);
    assert!(delta.ahead >= 1, "local commits count as ahead: {delta:?}");
    let merged = merge_remote(root).unwrap();
    assert!(matches!(merged.kind, MergeKind::UpToDate), "{merged:?}");
    assert!(push(root, None).unwrap().pushed);
}

#[test]
fn connecting_an_existing_backup_on_another_branch_pulls_its_history() {
    let dir = tempdir().unwrap();
    let bare = dir.path().join("remote.git");
    let mut opts = RepositoryInitOptions::new();
    opts.bare(true).initial_head("master");
    Repository::init_opts(&bare, &opts).unwrap();
    let remote_url = bare.to_string_lossy().into_owned();

    // Seed the remote with existing history on `master` (the user's old repo).
    let seed = dir.path().join("seed");
    fs::create_dir_all(&seed).unwrap();
    let mut seed_opts = RepositoryInitOptions::new();
    seed_opts.initial_head("master");
    Repository::init_opts(&seed, &seed_opts).unwrap();
    setup(&seed, Some(remote_url.clone()), None).unwrap();
    write(&seed, "notes/existing.md", "# Existing\n");
    commit_all(&seed, "seed", MAX_FILE_BYTES).unwrap();
    push(&seed, None).unwrap();

    // A fresh graph (local default would be `main`) connects to it; the
    // GitHub API reports `master` as the default branch and setup aligns the
    // local branch — without this, merge looks for origin/main, sees nothing,
    // and push creates a parallel branch instead of integrating the backup
    // (PR #96 review).
    let root = dir.path().join("graph");
    scaffold_graph(&root);
    setup(&root, Some(remote_url), Some("master".to_string())).unwrap();
    assert_eq!(status(&root).unwrap().branch.as_deref(), Some("master"));

    // The engine's launch cycle: the local root commit and the remote history
    // are unrelated, and the merge must still integrate them.
    commit_all(&root, "local notes", MAX_FILE_BYTES).unwrap();
    fetch(&root, None).unwrap();
    let merged = merge_remote(&root).unwrap();
    assert!(
        matches!(
            merged.kind,
            MergeKind::Merged | MergeKind::MergedWithConflicts
        ),
        "{merged:?}"
    );
    assert!(push(&root, None).unwrap().pushed);

    let paths = head_tree_paths(&root);
    assert!(
        paths.contains(&"notes/existing.md".to_string()),
        "{paths:?}"
    );
    assert!(paths.contains(&".gitignore".to_string()));
}

#[test]
fn aligning_onto_a_stale_local_branch_keeps_the_working_tree() {
    let fixture = fixture();
    let root = &fixture.graph_a;

    // History: commit 1, a stale local `master` pointing at it, then commit 2
    // on `main` with newer content.
    write(root, "notes/ours.md", "# Ours v1\n");
    commit_all(root, "v1", MAX_FILE_BYTES).unwrap();
    {
        let repo = Repository::open(root).unwrap();
        let head = repo.head().unwrap().peel_to_commit().unwrap();
        repo.branch("master", &head, false).unwrap();
    }
    write(root, "notes/ours.md", "# Ours v2\n");
    commit_all(root, "v2", MAX_FILE_BYTES).unwrap();

    // Aligning onto the stale name must keep our content (HEAD's commit and
    // the working tree are untouched — the stale branch loses the name, we
    // don't lose notes to its old tree).
    setup(root, None, Some("master".to_string())).unwrap();
    assert_eq!(status(root).unwrap().branch.as_deref(), Some("master"));
    assert_eq!(read(root, "notes/ours.md"), "# Ours v2\n");
    assert!(head_tree_paths(root).contains(&"notes/ours.md".to_string()));

    // And the repo is immediately usable: a no-op commit stays a no-op (the
    // tree still matches HEAD — nothing was silently reverted).
    let outcome = commit_all(root, "noop", MAX_FILE_BYTES).unwrap();
    assert!(!outcome.committed, "align must not desync tree and HEAD");
}

#[test]
fn non_fast_forward_push_is_rejected_as_data() {
    let fixture = fixture();
    let root_a = &fixture.graph_a;
    write(root_a, "notes/a.md", "# A\n");
    commit_all(root_a, "base", MAX_FILE_BYTES).unwrap();
    push(root_a, None).unwrap();

    let root_b = second_device(&fixture);
    write(&root_b, "notes/b.md", "# B\n");
    commit_all(&root_b, "from b", MAX_FILE_BYTES).unwrap();
    push(&root_b, None).unwrap();

    write(root_a, "notes/c.md", "# C\n");
    commit_all(root_a, "from a", MAX_FILE_BYTES).unwrap();
    let rejected = push(root_a, None).unwrap();
    assert!(!rejected.pushed);
    assert!(
        rejected.non_fast_forward,
        "expected non-fast-forward, got: {rejected:?}"
    );

    // The standard recovery: fetch, merge (clean — different files), push.
    let delta = fetch(root_a, None).unwrap();
    assert_eq!(delta.behind, 1);
    assert_eq!(delta.ahead, 1);
    let merged = merge_remote(root_a).unwrap();
    assert!(matches!(merged.kind, MergeKind::Merged), "{merged:?}");
    // The merge reports what it wrote (b's note) so the caller can reindex
    // without depending on the file watcher — with the file's real mtime.
    assert_eq!(
        merged
            .changed_files
            .iter()
            .map(|change| change.path.as_str())
            .collect::<Vec<_>>(),
        vec!["notes/b.md"],
    );
    assert!(
        merged.changed_files[0].modified_ms.is_some(),
        "upserts carry the written file's mtime: {merged:?}"
    );
    assert!(push(root_a, None).unwrap().pushed);
}

#[test]
fn conflicting_edits_are_committed_with_labeled_markers() {
    let fixture = fixture();
    let root_a = &fixture.graph_a;
    write(root_a, "notes/shared.md", "# Shared\n\noriginal line\n");
    commit_all(root_a, "base", MAX_FILE_BYTES).unwrap();
    push(root_a, None).unwrap();

    let root_b = second_device(&fixture);
    write(&root_b, "notes/shared.md", "# Shared\n\nedited on b\n");
    commit_all(&root_b, "b edit", MAX_FILE_BYTES).unwrap();
    push(&root_b, None).unwrap();

    write(root_a, "notes/shared.md", "# Shared\n\nedited on a\n");
    commit_all(root_a, "a edit", MAX_FILE_BYTES).unwrap();
    fetch(root_a, None).unwrap();
    let merged = merge_remote(root_a).unwrap();
    assert!(
        matches!(merged.kind, MergeKind::MergedWithConflicts),
        "{merged:?}"
    );
    assert_eq!(merged.conflicted_paths, vec!["notes/shared.md".to_string()]);
    assert!(
        merged
            .changed_files
            .iter()
            .any(|change| change.path == "notes/shared.md"),
        "{merged:?}"
    );

    let content = read(root_a, "notes/shared.md");
    assert!(content.contains("<<<<<<< this device"), "{content}");
    assert!(content.contains("edited on a"), "{content}");
    assert!(content.contains("edited on b"), "{content}");
    assert!(content.contains(">>>>>>> other device"), "{content}");

    // The conflict is committed: the repo is never wedged mid-merge, and the
    // push goes through so both devices converge on the same marked-up note.
    let repo = Repository::open(root_a).unwrap();
    assert_eq!(repo.state(), git2::RepositoryState::Clean);
    assert!(push(root_a, None).unwrap().pushed);

    fetch(&root_b, None).unwrap();
    let converged = merge_remote(&root_b).unwrap();
    assert!(
        matches!(converged.kind, MergeKind::FastForward),
        "{converged:?}"
    );
    assert_eq!(read(&root_b, "notes/shared.md"), content);
}

/// Device A plus a clone B, both at one pushed commit holding today's note —
/// so A's next pull of anything B pushes is a fast-forward.
fn synced_devices(fixture: &Fixture) -> PathBuf {
    write(
        &fixture.graph_a,
        "daily/2026-10-16.md",
        "# Today\n\nmorning on a\n",
    );
    commit_all(&fixture.graph_a, "base", MAX_FILE_BYTES).unwrap();
    assert!(push(&fixture.graph_a, None).unwrap().pushed);
    second_device(fixture)
}

/// The engine's launch/focus cycle up to the merge, on a device with nothing
/// of its own to commit: the commit is a no-op, then the fetch goes out.
fn clean_commit_then_fetch(root: &Path) {
    assert!(
        !commit_all(root, "Update notes", MAX_FILE_BYTES)
            .unwrap()
            .committed
    );
    fetch(root, None).unwrap();
}

/// A pull refused because a note was saved after the cycle's commit.
fn assert_blocked_by_local_edit(result: crate::error::AppResult<super::merge::MergeOutcome>) {
    match result {
        Err(crate::error::AppError::Io { message }) => {
            assert!(message.contains("next sync"), "{message}");
        }
        other => panic!("expected the pull to be refused, got {other:?}"),
    }
}

#[test]
fn fast_forward_keeps_a_note_saved_after_the_cycle_commit() {
    let fixture = fixture();
    let root_a = &fixture.graph_a;
    let root_b = synced_devices(&fixture);
    write(&root_b, "notes/groceries.md", "# Groceries\n\nmilk\n");
    commit_all(&root_b, "b", MAX_FILE_BYTES).unwrap();
    assert!(push(&root_b, None).unwrap().pushed);

    clean_commit_then_fetch(root_a);
    // The editor's debounced save lands while the fetch is on the wire.
    let edited = "# Today\n\nmorning on a\ntyped during the fetch\n";
    write(root_a, "daily/2026-10-16.md", edited);

    let merged = merge_remote(root_a).unwrap();
    assert!(matches!(merged.kind, MergeKind::FastForward), "{merged:?}");
    assert_eq!(read(root_a, "daily/2026-10-16.md"), edited);
    assert_eq!(read(root_a, "notes/groceries.md"), "# Groceries\n\nmilk\n");
    assert_eq!(
        merged
            .changed_files
            .iter()
            .map(|change| change.path.as_str())
            .collect::<Vec<_>>(),
        vec!["notes/groceries.md"],
    );

    // The surviving edit is ordinary pending work for the next commit.
    assert!(
        commit_all(root_a, "Update notes", MAX_FILE_BYTES)
            .unwrap()
            .committed
    );
    assert!(push(root_a, None).unwrap().pushed);
}

#[test]
fn fast_forward_refuses_to_overwrite_a_note_the_remote_also_changed() {
    let fixture = fixture();
    let root_a = &fixture.graph_a;
    let root_b = synced_devices(&fixture);
    write(
        &root_b,
        "daily/2026-10-16.md",
        "# Today\n\nmorning on a\nafternoon on b\n",
    );
    write(&root_b, "notes/groceries.md", "# Groceries\n\nmilk\n");
    commit_all(&root_b, "b", MAX_FILE_BYTES).unwrap();
    assert!(push(&root_b, None).unwrap().pushed);

    clean_commit_then_fetch(root_a);
    let edited = "# Today\n\nmorning on a\nevening on a\n";
    write(root_a, "daily/2026-10-16.md", edited);

    assert_blocked_by_local_edit(merge_remote(root_a));
    // Refused whole, before anything was written: the edit is intact, the
    // remote's other note hasn't landed, HEAD hasn't moved, and nothing is
    // left mid-operation.
    assert_eq!(read(root_a, "daily/2026-10-16.md"), edited);
    assert!(!root_a.join("notes/groceries.md").exists());
    assert_eq!(status(root_a).unwrap().behind, 1);
    let repo = Repository::open(root_a).unwrap();
    assert_eq!(repo.state(), git2::RepositoryState::Clean);
    drop(repo);

    // The next cycle commits the edit and merges it with b's for real.
    assert!(
        commit_all(root_a, "Update notes", MAX_FILE_BYTES)
            .unwrap()
            .committed
    );
    let merged = merge_remote(root_a).unwrap();
    assert!(
        matches!(
            merged.kind,
            MergeKind::Merged | MergeKind::MergedWithConflicts
        ),
        "{merged:?}"
    );
    let daily = read(root_a, "daily/2026-10-16.md");
    assert!(daily.contains("evening on a"), "{daily}");
    assert!(daily.contains("afternoon on b"), "{daily}");
    assert_eq!(read(root_a, "notes/groceries.md"), "# Groceries\n\nmilk\n");
    assert!(push(root_a, None).unwrap().pushed);
}

#[test]
fn fast_forward_refuses_to_overwrite_a_note_created_after_the_cycle_commit() {
    let fixture = fixture();
    let root_a = &fixture.graph_a;
    let root_b = synced_devices(&fixture);
    write(
        &root_b,
        "daily/2026-10-17.md",
        "# Tomorrow\n\nwritten on b\n",
    );
    commit_all(&root_b, "b", MAX_FILE_BYTES).unwrap();
    assert!(push(&root_b, None).unwrap().pushed);

    clean_commit_then_fetch(root_a);
    // The first keystrokes create the lazy daily note mid-fetch.
    let created = "# Tomorrow\n\nwritten on a\n";
    write(root_a, "daily/2026-10-17.md", created);

    assert_blocked_by_local_edit(merge_remote(root_a));
    assert_eq!(read(root_a, "daily/2026-10-17.md"), created);

    assert!(
        commit_all(root_a, "Update notes", MAX_FILE_BYTES)
            .unwrap()
            .committed
    );
    merge_remote(root_a).unwrap();
    let daily = read(root_a, "daily/2026-10-17.md");
    assert!(daily.contains("written on a"), "{daily}");
    assert!(daily.contains("written on b"), "{daily}");
}

#[test]
fn merge_refuses_to_overwrite_a_note_saved_after_the_cycle_commit() {
    let fixture = fixture();
    let root_a = &fixture.graph_a;
    let root_b = synced_devices(&fixture);
    write(
        &root_b,
        "daily/2026-10-16.md",
        "# Today\n\nmorning on a\nafternoon on b\n",
    );
    commit_all(&root_b, "b", MAX_FILE_BYTES).unwrap();
    assert!(push(&root_b, None).unwrap().pushed);

    // A has unpushed work of its own, so this pull is a true merge.
    write(root_a, "notes/other.md", "# Other\n");
    assert!(commit_all(root_a, "a", MAX_FILE_BYTES).unwrap().committed);
    fetch(root_a, None).unwrap();
    let edited = "# Today\n\nmorning on a\nevening on a\n";
    write(root_a, "daily/2026-10-16.md", edited);

    assert_blocked_by_local_edit(merge_remote(root_a));
    assert_eq!(read(root_a, "daily/2026-10-16.md"), edited);
    let repo = Repository::open(root_a).unwrap();
    assert_eq!(repo.state(), git2::RepositoryState::Clean);
}

/// The everyday two-Mac shape: each adds a line and sets its own metadata.
#[test]
fn additions_from_two_devices_merge_without_a_review() {
    let fixture = fixture();
    let root_a = &fixture.graph_a;
    let root_b = synced_devices(&fixture);
    let day = "daily/2026-10-16.md";
    let base = read(root_a, day);
    write(
        &root_b,
        day,
        &format!("---\nperiod: true\n---\n{base}下午：买菜\n"),
    );
    commit_all(&root_b, "b", MAX_FILE_BYTES).unwrap();
    assert!(push(&root_b, None).unwrap().pushed);
    write(
        root_a,
        day,
        &format!("---\nmood: 4\n---\n{base}晚上：跑步\n"),
    );
    commit_all(root_a, "a", MAX_FILE_BYTES).unwrap();
    fetch(root_a, None).unwrap();

    let merged = merge_remote(root_a).unwrap();
    assert!(matches!(merged.kind, MergeKind::Merged), "{merged:?}");
    assert!(merged.conflicted_paths.is_empty(), "{merged:?}");
    let expected = format!("---\nmood: 4\nperiod: true\n---\n{base}下午：买菜\n晚上：跑步\n");
    assert_eq!(read(root_a, day), expected);

    // The merge commit holds the same bytes, and the other device pulls them.
    assert!(!commit_all(root_a, "a", MAX_FILE_BYTES).unwrap().committed);
    assert!(push(root_a, None).unwrap().pushed);
    fetch(&root_b, None).unwrap();
    assert!(matches!(
        merge_remote(&root_b).unwrap().kind,
        MergeKind::FastForward
    ));
    assert_eq!(read(&root_b, day), expected);
}

#[test]
fn edit_vs_delete_keeps_the_edit() {
    let fixture = fixture();
    let root_a = &fixture.graph_a;
    write(root_a, "notes/keep.md", "# Keep\n\noriginal\n");
    commit_all(root_a, "base", MAX_FILE_BYTES).unwrap();
    push(root_a, None).unwrap();

    let root_b = second_device(&fixture);
    write(&root_b, "notes/keep.md", "# Keep\n\nedited on b\n");
    commit_all(&root_b, "b edit", MAX_FILE_BYTES).unwrap();
    push(&root_b, None).unwrap();

    fs::remove_file(root_a.join("notes/keep.md")).unwrap();
    commit_all(root_a, "a delete", MAX_FILE_BYTES).unwrap();
    fetch(root_a, None).unwrap();
    let merged = merge_remote(root_a).unwrap();
    assert!(
        matches!(merged.kind, MergeKind::MergedWithConflicts),
        "{merged:?}"
    );

    let content = read(root_a, "notes/keep.md");
    assert!(content.contains("edited on b"), "{content}");
    assert!(head_tree_paths(root_a).contains(&"notes/keep.md".to_string()));
}

#[test]
fn binary_conflict_keeps_both_copies() {
    let fixture = fixture();
    let root_a = &fixture.graph_a;
    fs::write(root_a.join("assets/img.bin"), b"\x00base\x01").unwrap();
    commit_all(root_a, "base", MAX_FILE_BYTES).unwrap();
    push(root_a, None).unwrap();

    let root_b = second_device(&fixture);
    fs::write(root_b.join("assets/img.bin"), b"\x00from-b\x01").unwrap();
    commit_all(&root_b, "b image", MAX_FILE_BYTES).unwrap();
    push(&root_b, None).unwrap();

    fs::write(root_a.join("assets/img.bin"), b"\x00from-a\x01").unwrap();
    commit_all(root_a, "a image", MAX_FILE_BYTES).unwrap();
    fetch(root_a, None).unwrap();
    let merged = merge_remote(root_a).unwrap();
    assert!(
        matches!(merged.kind, MergeKind::MergedWithConflicts),
        "{merged:?}"
    );

    assert_eq!(
        fs::read(root_a.join("assets/img.bin")).unwrap(),
        b"\x00from-a\x01"
    );
    assert_eq!(
        fs::read(root_a.join("assets/img (conflict).bin")).unwrap(),
        b"\x00from-b\x01"
    );
    let paths = head_tree_paths(root_a);
    assert!(paths.contains(&"assets/img.bin".to_string()));
    assert!(paths.contains(&"assets/img (conflict).bin".to_string()));
}

#[test]
fn detached_head_is_a_typed_error_not_a_panic() {
    let fixture = fixture();
    let root = &fixture.graph_a;
    write(root, "notes/a.md", "# A\n");
    commit_all(root, "base", MAX_FILE_BYTES).unwrap();
    {
        let repo = Repository::open(root).unwrap();
        let oid = repo.head().unwrap().target().unwrap();
        repo.set_head_detached(oid).unwrap();
    }

    let err = merge_remote(root).unwrap_err();
    let crate::error::AppError::Io { message } = err else {
        panic!("expected an Io error, got {err:?}");
    };
    assert!(message.contains("detached HEAD"), "{message}");
    assert!(matches!(
        push(root, None).unwrap_err(),
        crate::error::AppError::Io { .. }
    ));
}

#[test]
fn merging_into_an_unborn_repo_adopts_the_remote_history() {
    let fixture = fixture();
    let root_a = &fixture.graph_a;
    write(root_a, "notes/a.md", "# A\n");
    commit_all(root_a, "seed", MAX_FILE_BYTES).unwrap();
    push(root_a, None).unwrap();

    // A graph with no commits yet (unborn HEAD) connects to an existing
    // backup; the merge must adopt the remote history, not error on the
    // missing local branch. The engine commits before every merge, so HEAD
    // is still unborn there only when nothing in the folder is committable —
    // an empty folder (`setup` writes a `.gitignore`, which that commit would
    // pick up).
    let root = fixture._dir.path().join("fresh");
    fs::create_dir_all(&root).unwrap();
    let mut opts = RepositoryInitOptions::new();
    opts.initial_head("main");
    let repo = Repository::init_opts(&root, &opts).unwrap();
    repo.remote("origin", &fixture.remote_url).unwrap();
    drop(repo);
    assert!(
        !commit_all(&root, "Update notes", MAX_FILE_BYTES)
            .unwrap()
            .committed
    );
    fetch(&root, None).unwrap();

    let merged = merge_remote(&root).unwrap();
    assert!(matches!(merged.kind, MergeKind::FastForward), "{merged:?}");
    assert_eq!(read(&root, "notes/a.md"), "# A\n");
    let upsert = merged
        .changed_files
        .iter()
        .find(|change| change.path == "notes/a.md")
        .expect("the adopted file is reported for reindexing");
    assert!(upsert.modified_ms.is_some(), "{merged:?}");
    assert!(head_tree_paths(&root).contains(&"notes/a.md".to_string()));
}

#[test]
fn rename_rename_conflict_keeps_both_names_and_confirms_the_removal() {
    let fixture = fixture();
    let root_a = &fixture.graph_a;
    write(
        root_a,
        "notes/orig.md",
        "# Original\n\nshared content that travels with the rename\n",
    );
    commit_all(root_a, "base", MAX_FILE_BYTES).unwrap();
    push(root_a, None).unwrap();

    let root_b = second_device(&fixture);
    fs::rename(
        root_b.join("notes/orig.md"),
        root_b.join("notes/renamed-b.md"),
    )
    .unwrap();
    commit_all(&root_b, "b rename", MAX_FILE_BYTES).unwrap();
    push(&root_b, None).unwrap();

    fs::rename(
        root_a.join("notes/orig.md"),
        root_a.join("notes/renamed-a.md"),
    )
    .unwrap();
    commit_all(root_a, "a rename", MAX_FILE_BYTES).unwrap();
    fetch(root_a, None).unwrap();

    // Rename detection turns this into three conflict groups: ours-only
    // (renamed-a), theirs-only (renamed-b), and ancestor-only (orig — gone on
    // both sides). The last one must be cleared from the index or the merge
    // tree could not be written at all.
    let merged = merge_remote(root_a).unwrap();
    assert!(
        matches!(merged.kind, MergeKind::MergedWithConflicts),
        "{merged:?}"
    );

    let paths = head_tree_paths(root_a);
    assert!(
        paths.contains(&"notes/renamed-a.md".to_string()),
        "{paths:?}"
    );
    assert!(
        paths.contains(&"notes/renamed-b.md".to_string()),
        "{paths:?}"
    );
    assert!(!paths.contains(&"notes/orig.md".to_string()), "{paths:?}");
    let repo = Repository::open(root_a).unwrap();
    assert_eq!(repo.state(), git2::RepositoryState::Clean);
}

#[cfg(unix)]
#[test]
fn failed_merge_completion_still_clears_the_merge_state() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = fixture();
    let root_a = &fixture.graph_a;
    write(root_a, "notes/keep.md", "# Keep\n\noriginal\n");
    commit_all(root_a, "base", MAX_FILE_BYTES).unwrap();
    push(root_a, None).unwrap();

    let root_b = second_device(&fixture);
    write(&root_b, "notes/keep.md", "# Keep\n\nedited on b\n");
    commit_all(&root_b, "b edit", MAX_FILE_BYTES).unwrap();
    push(&root_b, None).unwrap();

    fs::remove_file(root_a.join("notes/keep.md")).unwrap();
    commit_all(root_a, "a delete", MAX_FILE_BYTES).unwrap();
    fetch(root_a, None).unwrap();

    // Make restoring the surviving edit fail mid-completion: the notes
    // directory refuses new files, so write_blob cannot recreate keep.md.
    let notes_dir = root_a.join("notes");
    fs::set_permissions(&notes_dir, fs::Permissions::from_mode(0o555)).unwrap();
    let result = merge_remote(root_a);
    fs::set_permissions(&notes_dir, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(result.is_err(), "{result:?}");

    // The contract: a failed merge never wedges the repo mid-merge…
    let repo = Repository::open(root_a).unwrap();
    assert_eq!(repo.state(), git2::RepositoryState::Clean);
    drop(repo);

    // …and the next cycle recovers on its own.
    let merged = merge_remote(root_a).unwrap();
    assert!(
        matches!(merged.kind, MergeKind::MergedWithConflicts),
        "{merged:?}"
    );
    assert_eq!(read(root_a, "notes/keep.md"), "# Keep\n\nedited on b\n");
}

#[test]
fn fetch_without_remote_is_a_typed_error() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("graph");
    scaffold_graph(&root);
    setup(&root, None, None).unwrap();
    let err = fetch(&root, None).unwrap_err();
    assert!(matches!(err, crate::error::AppError::NotFound { .. }));
}

#[test]
fn adopting_an_existing_repo_appends_graph_gitignore_defaults() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("graph");
    scaffold_graph(&root);
    fs::write(root.join(".gitignore"), "node_modules/\n").unwrap();
    Repository::init(&root).unwrap();

    setup(&root, None, None).unwrap();
    let gitignore = read(&root, ".gitignore");
    assert!(gitignore.contains("node_modules/"));
    assert!(gitignore.contains("/.dayjot/"));
    assert!(gitignore.contains(".DS_Store"));
    assert!(gitignore.contains("Thumbs.db"));
    assert!(gitignore.contains("*.swp"));

    // Idempotent: a second setup must not duplicate the entry.
    setup(&root, None, None).unwrap();
    let again = read(&root, ".gitignore");
    assert_eq!(again.matches(".dayjot").count(), 1, "{again}");
    assert_eq!(again.matches(".DS_Store").count(), 1, "{again}");
    assert_eq!(again.matches("Thumbs.db").count(), 1, "{again}");
    assert_eq!(again.matches("*.swp").count(), 1, "{again}");
}

// ---- the Plan 17 rename matrix ----------------------------------------------
// Title renames now move files (delete+add in git terms). These pin the three
// new merge shapes: rename+edit must converge via rename detection, and the
// two genuinely new conflict shapes (add/add, rename/rename) must surface
// without wedging or losing content.

#[test]
fn rename_on_one_device_merges_with_edit_on_the_other() {
    let fixture = fixture();
    let root_a = &fixture.graph_a;
    let base = "# Meeting Notes\n\n- agenda point one\n- agenda point two\n- agenda point three\n";
    write(root_a, "notes/01arz3ndektsv4rrffq69g5fav.md", base);
    commit_all(root_a, "base", MAX_FILE_BYTES).unwrap();
    push(root_a, None).unwrap();

    // Device B edits a body line of the old path.
    let root_b = second_device(&fixture);
    write(
        &root_b,
        "notes/01arz3ndektsv4rrffq69g5fav.md",
        "# Meeting Notes\n\n- agenda point one\n- agenda point two EDITED ON B\n- agenda point three\n",
    );
    commit_all(&root_b, "b edit", MAX_FILE_BYTES).unwrap();
    push(&root_b, None).unwrap();

    // Device A renames the file the way the rename pipeline does: the slug
    // path changes and the H1 line with it; the body is untouched.
    fs::remove_file(root_a.join("notes/01arz3ndektsv4rrffq69g5fav.md")).unwrap();
    write(
        root_a,
        "notes/meeting-notes.md",
        "# Meeting Notes\n\n- agenda point one\n- agenda point two\n- agenda point three\n",
    );
    commit_all(root_a, "rename", MAX_FILE_BYTES).unwrap();
    fetch(root_a, None).unwrap();
    let merged = merge_remote(root_a).unwrap();

    // Rename detection (libgit2 merge default) lands B's edit in the moved
    // file — no conflict, no resurrected ULID path.
    assert!(matches!(merged.kind, MergeKind::Merged), "{merged:?}");
    assert!(merged.conflicted_paths.is_empty(), "{merged:?}");
    let content = read(root_a, "notes/meeting-notes.md");
    assert!(content.contains("EDITED ON B"), "{content}");
    assert!(!root_a.join("notes/01arz3ndektsv4rrffq69g5fav.md").exists());
    assert!(push(root_a, None).unwrap().pushed);
}

#[test]
fn same_title_created_on_two_devices_surfaces_as_a_review_conflict() {
    // New with slug filenames: two offline devices can create the same path.
    // The merge must surface it through the existing marker flow, not wedge.
    let fixture = fixture();
    let root_a = &fixture.graph_a;
    write(root_a, "notes/seed.md", "# Seed\n");
    commit_all(root_a, "base", MAX_FILE_BYTES).unwrap();
    push(root_a, None).unwrap();

    let root_b = second_device(&fixture);
    write(
        &root_b,
        "notes/meeting.md",
        "# Meeting\n\nnotes from device b\n",
    );
    commit_all(&root_b, "b creates", MAX_FILE_BYTES).unwrap();
    push(&root_b, None).unwrap();

    write(
        root_a,
        "notes/meeting.md",
        "# Meeting\n\nnotes from device a\n",
    );
    commit_all(root_a, "a creates", MAX_FILE_BYTES).unwrap();
    fetch(root_a, None).unwrap();
    let merged = merge_remote(root_a).unwrap();

    assert!(
        matches!(merged.kind, MergeKind::MergedWithConflicts),
        "{merged:?}"
    );
    assert_eq!(
        merged.conflicted_paths,
        vec!["notes/meeting.md".to_string()]
    );
    let content = read(root_a, "notes/meeting.md");
    assert!(content.contains("notes from device a"), "{content}");
    assert!(content.contains("notes from device b"), "{content}");
    let repo = Repository::open(root_a).unwrap();
    assert_eq!(repo.state(), git2::RepositoryState::Clean);
    assert!(push(root_a, None).unwrap().pushed);
}

#[test]
fn diverging_renames_keep_both_files_and_never_wedge() {
    // Both devices retitle the same note differently while offline: the note
    // forks into two paths. Accepted outcome (the duplicate-id flag surfaces
    // the fork at index time): both files survive, nothing wedges.
    let fixture = fixture();
    let root_a = &fixture.graph_a;
    let base = "# Shared\n\n- line one\n- line two\n- line three\n";
    write(root_a, "notes/01arz3ndektsv4rrffq69g5fav.md", base);
    commit_all(root_a, "base", MAX_FILE_BYTES).unwrap();
    push(root_a, None).unwrap();

    let root_b = second_device(&fixture);
    fs::remove_file(root_b.join("notes/01arz3ndektsv4rrffq69g5fav.md")).unwrap();
    write(
        &root_b,
        "notes/title-b.md",
        "# Title B\n\n- line one\n- line two\n- line three\n",
    );
    commit_all(&root_b, "b rename", MAX_FILE_BYTES).unwrap();
    push(&root_b, None).unwrap();

    fs::remove_file(root_a.join("notes/01arz3ndektsv4rrffq69g5fav.md")).unwrap();
    write(
        root_a,
        "notes/title-a.md",
        "# Title A\n\n- line one\n- line two\n- line three\n",
    );
    commit_all(root_a, "a rename", MAX_FILE_BYTES).unwrap();
    fetch(root_a, None).unwrap();
    let merged = merge_remote(root_a).unwrap();

    // Whatever the merge classifies this as, the invariants hold: no wedge,
    // both titles' content present, the old path gone, and the result pushes.
    let repo = Repository::open(root_a).unwrap();
    assert_eq!(repo.state(), git2::RepositoryState::Clean, "{merged:?}");
    assert!(root_a.join("notes/title-a.md").exists(), "{merged:?}");
    assert!(root_a.join("notes/title-b.md").exists(), "{merged:?}");
    assert!(!root_a.join("notes/01arz3ndektsv4rrffq69g5fav.md").exists());
    assert!(read(root_a, "notes/title-a.md").contains("Title A"));
    assert!(read(root_a, "notes/title-b.md").contains("Title B"));
    assert!(push(root_a, None).unwrap().pushed);
}

/// Two devices with every kind of pulled change, A committed and fetched but
/// not merged: a clean merge, an addition on both sides, a real conflict, and
/// a new note and a deleted note from B.
fn ready_to_merge(fixture: &Fixture) {
    let root_a = &fixture.graph_a;
    let clean = "# Clean\n\ntop\n\n\n\nbottom\n";
    write(root_a, "notes/clean.md", clean);
    write(root_a, "daily/2026-01-01.md", "morning\n");
    write(root_a, "notes/clash.md", "original\n");
    write(root_a, "notes/gone.md", "bye\n");
    commit_all(root_a, "base", MAX_FILE_BYTES).unwrap();
    push(root_a, None).unwrap();

    let root_b = second_device(fixture);
    write(&root_b, "notes/clean.md", &clean.replace("top", "top b"));
    write(&root_b, "daily/2026-01-01.md", "morning\nfrom b\n");
    write(&root_b, "notes/clash.md", "b says\n");
    write(&root_b, "notes/new.md", "new\n");
    fs::remove_file(root_b.join("notes/gone.md")).unwrap();
    commit_all(&root_b, "b", MAX_FILE_BYTES).unwrap();
    push(&root_b, None).unwrap();

    write(
        root_a,
        "notes/clean.md",
        &clean.replace("bottom", "bottom a"),
    );
    write(root_a, "daily/2026-01-01.md", "morning\nfrom a\n");
    write(root_a, "notes/clash.md", "a says\n");
    commit_all(root_a, "a", MAX_FILE_BYTES).unwrap();
    fetch(root_a, None).unwrap();
}

/// Run the merge up to the point where a crash would leave it unfinished.
fn crash_mid_merge(root: &Path) {
    let repo = Repository::open(root).unwrap();
    let remote = repo.refname_to_id("refs/remotes/origin/main").unwrap();
    start_merge(&repo, &repo.find_annotated_commit(remote).unwrap()).unwrap();
    assert_eq!(repo.state(), git2::RepositoryState::Merge);
}

fn head_tree(root: &Path) -> git2::Oid {
    let repo = Repository::open(root).unwrap();
    let tree = repo.head().unwrap().peel_to_tree().unwrap();
    tree.id()
}

#[test]
fn an_interrupted_merge_is_redone_with_the_same_result() {
    let control = fixture();
    ready_to_merge(&control);
    merge_remote(&control.graph_a).unwrap();

    // Crashed once every file was written, and with some still to come.
    for unwritten in [&[][..], &["notes/clean.md", "daily/2026-01-01.md"][..]] {
        let crashed = fixture();
        ready_to_merge(&crashed);
        let root = &crashed.graph_a;
        let before: Vec<String> = unwritten.iter().map(|path| read(root, path)).collect();
        crash_mid_merge(root);
        for (path, contents) in unwritten.iter().zip(&before) {
            write(root, path, contents);
        }

        commit_all(root, "next cycle", MAX_FILE_BYTES).unwrap();
        let merged = merge_remote(root).unwrap();
        assert_eq!(merged.conflicted_paths, vec!["notes/clash.md".to_string()]);
        assert_eq!(head_tree(root), head_tree(&control.graph_a));
        assert!(!status(root).unwrap().in_progress);
        assert!(!root.join(".git/dayjot-merge").exists());
    }
}

#[test]
fn edits_made_after_an_interrupted_merge_are_kept() {
    let fixture = fixture();
    ready_to_merge(&fixture);
    let root = &fixture.graph_a;
    crash_mid_merge(root);
    let resolved = "a and b agree\n";
    write(root, "notes/clash.md", resolved);
    write(root, "notes/unrelated.md", "typed offline\n");

    commit_all(root, "next cycle", MAX_FILE_BYTES).unwrap();
    assert_eq!(read(root, "notes/clash.md"), resolved);
    merge_remote(root).unwrap();
    assert!(read(root, "notes/clash.md").contains(resolved));
    assert_eq!(read(root, "notes/unrelated.md"), "typed offline\n");
}

#[test]
fn a_merge_stopped_after_its_commit_only_loses_the_leftovers() {
    let fixture = fixture();
    ready_to_merge(&fixture);
    let root = &fixture.graph_a;
    crash_mid_merge(root);
    let git_dir = root.join(".git");
    let leftovers: Vec<(PathBuf, Vec<u8>)> = ["dayjot-merge", "MERGE_HEAD", "MERGE_MSG"]
        .map(|name| git_dir.join(name))
        .into_iter()
        .map(|path| (path.clone(), fs::read(path).unwrap()))
        .collect();
    commit_all(root, "next cycle", MAX_FILE_BYTES).unwrap();
    merge_remote(root).unwrap();
    let merged = head_tree(root);
    let head = |root: &Path| {
        let repo = Repository::open(root).unwrap();
        let commit = repo.head().unwrap().peel_to_commit().unwrap();
        (
            commit.id(),
            commit.parent_id(0).unwrap(),
            commit.parent_id(1).unwrap(),
        )
    };
    let (_, first, second) = head(root);
    for (path, contents) in &leftovers {
        fs::write(path, contents).unwrap();
    }
    fs::write(git_dir.join("dayjot-merge"), format!("{first} {second}\n")).unwrap();

    let outcome = commit_all(root, "nothing new", MAX_FILE_BYTES).unwrap();
    assert!(!outcome.committed);
    assert_eq!(head_tree(root), merged);
    assert!(!status(root).unwrap().in_progress);
}

#[test]
fn an_index_lock_left_by_the_crash_is_cleared_but_a_live_one_is_not() {
    let fixture = fixture();
    ready_to_merge(&fixture);
    let root = &fixture.graph_a;
    crash_mid_merge(root);
    let lock = root.join(".git/index.lock");
    let file = fs::File::create(&lock).unwrap();
    assert!(commit_all(root, "locked", MAX_FILE_BYTES).is_err());
    assert!(lock.exists());

    file.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(600))
        .unwrap();
    commit_all(root, "next cycle", MAX_FILE_BYTES).unwrap();
    assert!(!lock.exists());
}

#[test]
fn a_merge_the_user_started_is_left_alone() {
    let fixture = fixture();
    ready_to_merge(&fixture);
    let root = &fixture.graph_a;
    crash_mid_merge(root);
    // What `git merge` leaves: the same state, without DayJot's record.
    fs::remove_file(root.join(".git/dayjot-merge")).unwrap();
    let marked = read(root, "notes/clash.md");

    assert!(commit_all(root, "next cycle", MAX_FILE_BYTES).is_err());
    assert!(merge_remote(root).is_err());
    assert_eq!(read(root, "notes/clash.md"), marked);
    assert!(status(root).unwrap().in_progress);
}
