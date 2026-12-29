//! `cargo xtask kicad-sync <kicad-checkout> <tag>` makes `crates/copperpour-ipc/proto/` the
//! `api/proto` tree of a KiCad release, byte for byte, and rewrites `proto-manifest.toml`
//! to match (#67).
//!
//! A file under the manifest's `[newer]` stays while the release is older than the file's
//! own and lacks something it declares. The new tree must parse before anything is written.
//! Nothing is committed: the diff is there to review, and `build.rs` and the code that uses
//! the messages are changed by hand. So are the supported versions in the manifest.

use crate::kicad_drift::{Protocol, by_file, git, manifest, pinned, protocol};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use toml_edit::{DocumentMut, Item, value};

const PROTO: &str = "crates/copperpour-ipc/proto";
const MANIFEST: &str = "crates/copperpour-ipc/proto-manifest.toml";

pub fn run(args: &[String]) {
    let [kicad, tag] = args else {
        eprintln!("usage: cargo xtask kicad-sync <kicad-checkout> <tag>");
        std::process::exit(2);
    };
    let today = time::OffsetDateTime::now_utc().date().to_string();
    match sync(&crate::repo_root(), Path::new(kicad), tag, &today) {
        Ok(report) => print!("{report}"),
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(1);
        }
    }
}

fn sync(root: &Path, kicad: &Path, tag: &str, today: &str) -> Result<String, String> {
    let status = [
        "status",
        "--porcelain",
        "--untracked-files=all",
        "--ignored",
    ];
    let edited = git(root, &[&status[..], &["--", PROTO, MANIFEST]].concat())?;
    if !edited.is_empty() {
        return Err(format!(
            "a sync overwrites these; commit or drop the changes first:\n{edited}"
        ));
    }
    let release = order(tag).ok_or_else(|| format!("{tag} is no KiCad release, such as 10.0.9"))?;
    let commit = format!("refs/tags/{tag}^{{commit}}");
    let commit = git(kicad, &["rev-parse", "--quiet", "--verify", &commit])?;
    let commit = commit.trim();
    if commit.is_empty() {
        return Err(format!("{} has no tag {tag}", kicad.display()));
    }
    let dated = ["log", "-1", "--no-show-signature", "--format=%cs", commit];
    let dated = git(kicad, &dated)?;

    let old = manifest(root)?;
    let mut tree = tree(kicad, commit, &pinned(&old, "source_root")?)?;
    let released = protocol(&tree)?;
    let kept = newer(root, &old, &release, &released)?;
    let later: BTreeSet<String> = kept.keys().cloned().collect();
    tree.extend(kept);
    let by_hand = "the files kept under [newer] don't fit it; settle them by hand first";
    let new = protocol(&tree).map_err(|error| format!("{tag}: {by_hand}:\n{error}"))?;
    if let Some(((name, _), what)) = released
        .iter()
        .find(|(key, what)| new.get(key) != Some(what))
    {
        return Err(format!("{tag} has {name}, {what}: {by_hand}"));
    }

    let hashes: BTreeMap<&str, String> = tree
        .iter()
        .map(|(path, text)| (path.as_str(), sha256(text)))
        .collect();
    let source = [
        ("tag", tag),
        ("commit", commit),
        ("commit_date", dated.trim()),
        ("synced", today),
    ];
    let new = rewritten(root, source, &hashes, &later)?;
    write(root, &tree, &new).map_err(|error| {
        format!(
            "{error}\n`git checkout -- {PROTO} {MANIFEST}` and `git clean -fd -- {PROTO}` \
             restore what was there"
        )
    })?;

    let mut report = format!("KiCad {} -> {tag}\n", pinned(&old, "tag")?);
    if !later.is_empty() {
        let kept: Vec<&str> = later.iter().map(String::as_str).collect();
        report += &format!("\nKept from a later release:\n  {}\n", kept.join("\n  "));
    }
    report += "\n`git status` lists the changes. build.rs names the files that are compiled.\n";
    Ok(report)
}

/// Where a release stands among the others: 10.0.9, 11.0.0-rc1, 11.0.0.
fn order(tag: &str) -> Option<(Vec<u32>, bool, Vec<u32>)> {
    let numbers = |text: &str| {
        let numbers = text.split('.').map(|number| number.parse().ok());
        numbers.collect::<Option<Vec<u32>>>()
    };
    match tag.split_once("-rc") {
        Some((release, candidate)) => Some((numbers(release)?, false, numbers(candidate)?)),
        None => Some((numbers(tag)?, true, Vec::new())),
    }
}

/// Every file below `source` in one KiCad commit, by its path from there.
fn tree(kicad: &Path, commit: &str, source: &str) -> Result<BTreeMap<String, String>, String> {
    let list = ["ls-tree", "-r", "-z", "--full-tree", "--name-only", commit];
    let paths = git(kicad, &[&list[..], &["--", source]].concat())?;
    let mut tree = BTreeMap::new();
    for path in paths.split_terminator('\0') {
        let text = git(kicad, &["cat-file", "blob", &format!("{commit}:{path}")])?;
        // `git` replaces what is not UTF-8, and the copy would no longer be KiCad's.
        if text.contains(char::REPLACEMENT_CHARACTER) {
            return Err(format!("{path} is not UTF-8"));
        }
        let path = path.strip_prefix(source).unwrap_or(path);
        tree.insert(path.trim_start_matches('/').to_string(), text);
    }
    if tree.is_empty() {
        return Err(format!("{commit} has no files in {source}"));
    }
    Ok(tree)
}

/// The vendored files under `[newer]` that `release`, which declares `released`, doesn't cover.
fn newer(
    root: &Path,
    manifest: &toml::Table,
    release: &(Vec<u32>, bool, Vec<u32>),
    released: &Protocol,
) -> Result<BTreeMap<String, String>, String> {
    let read = |path: &String| {
        let text = std::fs::read_to_string(root.join(PROTO).join(path));
        text.map(|text| (path.clone(), text))
            .map_err(|error| format!("{PROTO}/{path}: {error}"))
    };
    let vendored = manifest.get("files").and_then(toml::Value::as_table);
    let vendored = vendored.into_iter().flat_map(toml::Table::keys).map(read);
    let vendored: BTreeMap<String, String> = vendored.collect::<Result<_, _>>()?;
    let declared = by_file(&vendored)?;

    let mut kept = BTreeMap::new();
    let entries = manifest.get("newer").and_then(toml::Value::as_table);
    for (path, entry) in entries.into_iter().flatten() {
        let tag = entry.get("tag").and_then(toml::Value::as_str);
        let tag = tag.unwrap_or_default();
        let later = order(tag).ok_or_else(|| format!("[newer] {path}: no release {tag:?}"))?;
        let lacks = |(key, what)| released.get(key) != Some(what);
        if *release < later && declared.get(path).into_iter().flatten().any(lacks) {
            kept.insert(path.clone(), vendored[path].clone());
        }
    }
    Ok(kept)
}

fn sha256(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The manifest with the new `source` and `hashes`, and of `[newer]` only `later`. The
/// rest stays, comments too, but for those above an entry that goes.
fn rewritten(
    root: &Path,
    source: [(&str, &str); 4],
    hashes: &BTreeMap<&str, String>,
    later: &BTreeSet<String>,
) -> Result<String, String> {
    let refused = |error: String| format!("{MANIFEST}: {error}");
    let text = std::fs::read_to_string(root.join(MANIFEST));
    let text = text.map_err(|error| refused(error.to_string()))?;
    let mut manifest: DocumentMut = text
        .parse()
        .map_err(|error: toml_edit::TomlError| refused(error.to_string()))?;
    for (key, text) in source {
        manifest[key] = value(text);
    }
    if let Some(newer) = manifest.get_mut("newer").and_then(Item::as_table_mut) {
        newer.retain(|path, _| later.contains(path));
    }
    manifest["files"] = toml_edit::table();
    for (path, hash) in hashes {
        manifest["files"][path] = value(hash);
    }
    Ok(manifest.to_string())
}

/// Replaces the whole of `proto/`, so that no file KiCad dropped stays behind.
fn write(root: &Path, tree: &BTreeMap<String, String>, manifest: &str) -> std::io::Result<()> {
    let proto = root.join(PROTO);
    std::fs::remove_dir_all(&proto)?;
    for (path, text) in tree {
        let path = proto.join(path);
        std::fs::create_dir_all(path.parent().expect("a file has a parent"))?;
        std::fs::write(path, text)?;
    }
    std::fs::write(root.join(MANIFEST), manifest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kicad_drift::tests::{checkout, release};

    /// A manifest of KiCad 10.0.8 whose `[newer]` has one file for each way a sync to
    /// 11.0.0 can take it.
    const OLD: &str = r#"# Where proto/ came from.

upstream = "https://example.org"
tag = "10.0.8"
commit = "e432beac2668303194ba2040274f9e5efe773fc0"
commit_date = "2026-10-29"
synced = "2026-11-04"
source_root = "api/proto"

# Kept by hand.
[supported]
oldest = "10.0.0"
newest = "11.0.0"

# KiCad 11 had it by then.
[newer."board/backport.proto"]
tag = "12.0.0-rc1"

# KiCad 11 dropped one of its fields after the candidate.
[newer."board/early.proto"]
tag = "11.0.0-rc1"

# Not in KiCad 11.
[newer."common/pages.proto"]
excerpt_of = "common/types.proto"
tag = "12.0.0-rc1"

[files]
"board/backport.proto" = "1"
"board/early.proto" = "2"
"board/gone.proto" = "3"
"board/types.proto" = "4"
"common/pages.proto" = "f772fa1eb3d3a6c28d4b30bb429a096b3639f4cfba2969f0bf183597c4c1e964"
"#;
    const PAGES: &str =
        "syntax = \"proto3\"; package kiapi.common;\nmessage Page { int32 width = 1; }\n";
    const GONE: &str = "syntax = \"proto3\"; package kiapi.gone;\n";

    /// One repository that stands for both checkouts: a Copperpour that vendors KiCad
    /// 10.0.8, and KiCad 11.0.0.
    fn checkouts() -> tempfile::TempDir {
        let dir = checkout();
        // Git for Windows would otherwise commit `NEW` with other line endings.
        git(dir.path(), &["config", "core.autocrlf", "false"]).unwrap();
        let vendored = |path| format!("{PROTO}/{path}");
        release(
            dir.path(),
            "10.0.8",
            &[
                (MANIFEST, OLD),
                (
                    &vendored("board/backport.proto"),
                    "syntax = \"proto3\"; package kiapi.board; message Back { int32 a = 1; }",
                ),
                (
                    &vendored("board/early.proto"),
                    "syntax = \"proto3\"; package kiapi.board;
                     message Early { int32 a = 1; int32 b = 2; }",
                ),
                (&vendored("board/gone.proto"), GONE),
                (&vendored("common/pages.proto"), PAGES),
                ("api/proto/board/gone.proto", GONE),
            ],
        );
        release(
            dir.path(),
            "11.0.0",
            &[
                ("api/proto/board/gone.proto", ""),
                ("api/proto/board/types.proto", TYPES),
                ("api/proto/new.proto", NEW),
            ],
        );
        dir
    }
    const TYPES: &str = "syntax = \"proto3\"; package kiapi.board;
message Back { int32 a = 1; }
message Early { int32 a = 1; }
";
    /// Line endings and a last line that a copy by lines would change.
    const NEW: &str = "syntax = \"proto3\";\r\npackage kiapi.added;";

    fn read(dir: &Path, path: &str) -> String {
        std::fs::read_to_string(dir.join(path)).unwrap()
    }

    #[test]
    fn a_sync_takes_the_release_and_keeps_what_it_lacks() {
        let dir = checkouts();
        let dir = dir.path();
        assert_eq!(
            sync(dir, dir, "11.0.0", "2027-01-02").unwrap(),
            "KiCad 10.0.8 -> 11.0.0

Kept from a later release:
  common/pages.proto

`git status` lists the changes. build.rs names the files that are compiled.
"
        );

        for (path, text) in [
            ("board/types.proto", TYPES),
            ("common/pages.proto", PAGES),
            ("new.proto", NEW),
        ] {
            assert_eq!(read(dir, &format!("{PROTO}/{path}")), text);
        }
        for path in ["backport", "early", "gone"] {
            assert!(!dir.join(format!("{PROTO}/board/{path}.proto")).exists());
        }

        let show = ["log", "-1", "--format=%H %cs", "11.0.0"];
        let commit = git(dir, &show).unwrap();
        let (commit, dated) = commit.trim().split_once(' ').unwrap();
        assert_eq!(
            read(dir, MANIFEST),
            format!(
                r#"# Where proto/ came from.

upstream = "https://example.org"
tag = "11.0.0"
commit = "{commit}"
commit_date = "{dated}"
synced = "2027-01-02"
source_root = "api/proto"

# Kept by hand.
[supported]
oldest = "10.0.0"
newest = "11.0.0"

# Not in KiCad 11.
[newer."common/pages.proto"]
excerpt_of = "common/types.proto"
tag = "12.0.0-rc1"

[files]
"board/types.proto" = "79408e49f47d8c2712519e53f4f9d5a1d38a1d04056c127a17da6897b8f194dc"
"common/pages.proto" = "f772fa1eb3d3a6c28d4b30bb429a096b3639f4cfba2969f0bf183597c4c1e964"
"new.proto" = "0ae1440610db8ced7217fa9f30ba6f021ca1d65c3869789b5240bebaa31bdd9a"
"#
            )
        );
    }

    #[test]
    fn a_refused_sync_writes_nothing() {
        let dir = checkouts();
        let dir = dir.path();
        // KiCad 11.0.1 has one message of the file under [newer], not the other.
        let both = "syntax = \"proto3\"; package kiapi.common; message Page { int32 width = 1; }
                    message Frame { int32 width = 1; }";
        let pages = format!("{PROTO}/common/pages.proto");
        release(
            dir,
            "11.0.1",
            &[(&pages, both), ("api/proto/common/types.proto", PAGES)],
        );
        release(dir, "11.0.2", &[("api/proto/new.proto", "message {")]);
        git(dir, &["rm", "-rq", "api"]).unwrap();
        release(dir, "11.0.3", &[("README", "No protocol.")]);
        release(dir, "11.0.4", &[("api/proto/new.proto", NEW)]);
        std::fs::write(dir.join("api/proto/new.proto"), b"// \xe9\n").unwrap();
        release(dir, "11.0.5", &[]);
        let more = PAGES.replace("}", "int32 height = 2; }");
        let files = [
            ("api/proto/new.proto", NEW),
            ("api/proto/common/pages.proto", &more),
        ];
        release(dir, "11.0.6", &files);

        let refused = |tag: &str, refusal: &str| {
            let before = git(dir, &["status", "--porcelain"]).unwrap();
            let error = sync(dir, dir, tag, "2027-01-02").unwrap_err();
            assert!(error.contains(refusal), "{tag}: {error}");
            assert_eq!(git(dir, &["status", "--porcelain"]).unwrap(), before);
        };
        refused("master", "master is no KiCad release, such as 10.0.9");
        refused("12.0.0", "has no tag 12.0.0");
        refused(
            "11.0.1",
            "11.0.1: the files kept under [newer] don't fit it",
        );
        refused("11.0.2", "new.proto:1:9");
        refused("11.0.3", "has no files in api/proto");
        refused("11.0.5", "api/proto/new.proto is not UTF-8");
        refused(
            "11.0.6",
            "11.0.6 has common.Page, int32 height: the files kept",
        );

        for (name, was, now, refusal) in [
            (
                "nameless",
                "12.0.0-rc1",
                "master",
                "[newer] board/backport.proto: no release",
            ),
            (
                "lost",
                "board/gone.proto",
                "board/lost.proto",
                "proto/board/lost.proto: ",
            ),
        ] {
            release(dir, name, &[(MANIFEST, &OLD.replace(was, now))]);
            refused("11.0.4", refusal);
        }

        release(dir, "ignores", &[(".gitignore", "*.orig")]);
        for path in [
            "proto-manifest.toml",
            "proto/stray.proto",
            "proto/stray.orig",
        ] {
            let path = format!("crates/copperpour-ipc/{path}");
            let was = std::fs::read(dir.join(&path)).ok();
            std::fs::write(dir.join(&path), "edited").unwrap();
            refused("11.0.4", &path);
            match was {
                Some(was) => std::fs::write(dir.join(&path), was).unwrap(),
                None => std::fs::remove_file(dir.join(&path)).unwrap(),
            }
        }
    }

    #[test]
    fn a_release_follows_its_candidates() {
        let tags = [
            "9.0.9.1",
            "10.0.0-rc1",
            "10.0.0-rc1.1",
            "10.0.0-rc2",
            "10.0.0",
            "10.0.9",
            "10.0.10",
            "10.99.0",
            "11.0.0-rc1",
            "11.0.0",
        ];
        assert!(
            tags.map(|tag| order(tag).unwrap())
                .is_sorted_by(|a, b| a < b)
        );
    }
}
