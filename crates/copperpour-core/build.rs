use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    println!("cargo:rerun-if-env-changed=COPPERPOUR_BUILD_COMMIT");

    let manifest_dir = env::var("CARGO_MANIFEST_DIR").expect("Cargo sets CARGO_MANIFEST_DIR");
    let repo_root = Path::new(&manifest_dir)
        .join("../..")
        .canonicalize()
        .unwrap_or_else(|_| Path::new(&manifest_dir).join("../.."));

    let (commit, source) = match env::var("COPPERPOUR_BUILD_COMMIT")
        .ok()
        .filter(|value| is_commit_id(value))
    {
        Some(commit) => (Some(commit), "build_environment"),
        None => {
            let (commit, watched) = commit_from_git_files(&repo_root);
            for path in watched {
                println!("cargo:rerun-if-changed={}", path.display());
            }
            (commit, "git_head")
        }
    };

    if let Some(commit) = commit {
        println!("cargo:rustc-env=COPPERPOUR_BUILD_COMMIT={commit}");
        println!("cargo:rustc-env=COPPERPOUR_BUILD_COMMIT_SOURCE={source}");
    }
}

/// Read Git's public repository metadata directly so source builds do not
/// depend on a `git` executable being available to Cargo build scripts.
///
/// Also returns the paths whose change can change the commit. All of them exist,
/// because Cargo reruns the script on every build for a path that is missing (#2208).
pub fn commit_from_git_files(repo_root: &Path) -> (Option<String>, Vec<PathBuf>) {
    let mut watched = Vec::new();
    let commit = find_commit(repo_root, &mut watched);
    watched.retain(|path| path.exists());
    (commit, watched)
}

fn find_commit(repo_root: &Path, watched: &mut Vec<PathBuf>) -> Option<String> {
    let git_dir = resolve_git_dir(repo_root)?;
    let head_path = git_dir.join("HEAD");
    watched.push(head_path.clone());
    let head = fs::read_to_string(&head_path).ok()?;
    let head = head.trim();
    if is_commit_id(head) {
        return Some(head.to_string());
    }

    let reference = head.strip_prefix("ref: ")?.trim();
    let common_dir = resolve_common_dir(&git_dir);
    for root in [&git_dir, &common_dir] {
        let reference_path = root.join(reference);
        watched.push(reference_path.clone());
        if let Ok(value) = fs::read_to_string(&reference_path) {
            let value = value.trim();
            if is_commit_id(value) {
                return Some(value.to_string());
            }
        }
    }

    // The next commit writes the ref as a loose file and leaves `packed-refs` alone.
    // Creating that file changes the nearest directory above it that exists now.
    let reference_path = common_dir.join(reference);
    let existing_parent = reference_path.ancestors().skip(1).find(|dir| dir.exists());
    watched.extend(existing_parent.map(Path::to_path_buf));

    let packed_refs = common_dir.join("packed-refs");
    watched.push(packed_refs.clone());
    let packed = fs::read_to_string(packed_refs).ok()?;
    packed.lines().find_map(|line| {
        let (commit, name) = line.split_once(' ')?;
        (name == reference && is_commit_id(commit)).then(|| commit.to_string())
    })
}

fn resolve_git_dir(repo_root: &Path) -> Option<PathBuf> {
    let dot_git = repo_root.join(".git");
    if dot_git.is_dir() {
        return Some(dot_git);
    }
    let pointer = fs::read_to_string(dot_git).ok()?;
    let value = pointer.trim().strip_prefix("gitdir: ")?;
    let path = PathBuf::from(value);
    Some(if path.is_absolute() {
        path
    } else {
        repo_root.join(path)
    })
}

fn resolve_common_dir(git_dir: &Path) -> PathBuf {
    let Ok(value) = fs::read_to_string(git_dir.join("commondir")) else {
        return git_dir.to_path_buf();
    };
    let path = PathBuf::from(value.trim());
    if path.is_absolute() {
        path
    } else {
        git_dir.join(path)
    }
}

fn is_commit_id(value: &str) -> bool {
    (7..=64).contains(&value.len()) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}
