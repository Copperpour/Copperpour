//! The commit `build.rs` embeds, and the paths it asks Cargo to watch for it.
//! Cargo reruns a build script on every build when a watched path is missing (#2208).

use std::fs;
use std::path::{Path, PathBuf};

#[allow(dead_code)]
#[path = "../../build.rs"]
mod build_script;

use build_script::commit_from_git_files;

const OLD: &str = "1111111111111111111111111111111111111111";
const NEW: &str = "2222222222222222222222222222222222222222";
const REFERENCE: &str = "refs/heads/topic/one";

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// A main checkout on `REFERENCE`, with `refs/heads` and no branches yet.
fn checkout(root: &Path) -> PathBuf {
    let git_dir = root.join(".git");
    write(&git_dir.join("HEAD"), &format!("ref: {REFERENCE}\n"));
    fs::create_dir_all(git_dir.join("refs/heads")).unwrap();
    git_dir
}

fn commit_and_existing_paths(root: &Path) -> (Option<String>, Vec<PathBuf>) {
    let (commit, watched) = commit_from_git_files(root);
    for path in &watched {
        assert!(path.exists(), "{} is missing", path.display());
    }
    (commit, watched)
}

/// A worktree of `root/main` on `REFERENCE`, with no branches yet.
/// Returns the worktree, its git dir and the shared git dir, as `build.rs` spells them.
fn worktree(root: &Path) -> (PathBuf, PathBuf, PathBuf) {
    let git_dir = root.join("main/.git/worktrees/probe");
    let worktree = root.join("probe");
    write(
        &worktree.join(".git"),
        &format!("gitdir: {}\n", git_dir.display()),
    );
    write(&git_dir.join("HEAD"), &format!("ref: {REFERENCE}\n"));
    write(&git_dir.join("commondir"), "../..\n");
    let common_dir = git_dir.join("../..");
    fs::create_dir_all(common_dir.join("refs/heads")).unwrap();
    (worktree, git_dir, common_dir)
}

#[test]
fn worktree_watches_its_head_and_the_shared_branch_ref() {
    let temp = tempfile::tempdir().unwrap();
    let (worktree, git_dir, common_dir) = worktree(temp.path());
    write(&common_dir.join(REFERENCE), &format!("{OLD}\n"));

    let (commit, watched) = commit_and_existing_paths(&worktree);

    assert_eq!(commit.as_deref(), Some(OLD));
    assert_eq!(watched, [git_dir.join("HEAD"), common_dir.join(REFERENCE)]);
}

#[test]
fn worktree_with_a_packed_ref_watches_the_shared_git_dir() {
    let temp = tempfile::tempdir().unwrap();
    let (worktree, git_dir, common_dir) = worktree(temp.path());
    write(
        &common_dir.join("packed-refs"),
        &format!("{OLD} {REFERENCE}\n"),
    );

    let (commit, watched) = commit_and_existing_paths(&worktree);

    assert_eq!(commit.as_deref(), Some(OLD));
    assert_eq!(
        watched,
        [
            git_dir.join("HEAD"),
            common_dir.join("refs/heads"),
            common_dir.join("packed-refs"),
        ]
    );
}

#[test]
fn packed_ref_watches_the_directory_its_loose_file_will_change() {
    let temp = tempfile::tempdir().unwrap();
    let git_dir = checkout(temp.path());
    write(
        &git_dir.join("packed-refs"),
        &format!("# pack-refs with: peeled fully-peeled sorted\n{OLD} {REFERENCE}\n"),
    );

    let (commit, watched) = commit_and_existing_paths(temp.path());
    assert_eq!(commit.as_deref(), Some(OLD));
    assert!(watched.contains(&git_dir.join("packed-refs")));
    assert!(watched.contains(&git_dir.join("refs/heads")));

    // With a sibling branch on disk, the new file changes `topic`, not `heads`.
    write(&git_dir.join("refs/heads/topic/two"), OLD);
    let (_, watched) = commit_and_existing_paths(temp.path());
    assert!(watched.contains(&git_dir.join("refs/heads/topic")));

    // The next commit: the loose file wins over the packed line.
    write(&git_dir.join(REFERENCE), &format!("{NEW}\n"));
    let (commit, watched) = commit_and_existing_paths(temp.path());
    assert_eq!(commit.as_deref(), Some(NEW));
    assert!(watched.contains(&git_dir.join(REFERENCE)));
}

#[test]
fn branch_without_commits_or_packed_refs_watches_only_existing_paths() {
    let temp = tempfile::tempdir().unwrap();
    let git_dir = checkout(temp.path());

    let (commit, watched) = commit_and_existing_paths(temp.path());

    assert_eq!(commit, None);
    assert_eq!(watched, [git_dir.join("HEAD"), git_dir.join("refs/heads")]);
}
