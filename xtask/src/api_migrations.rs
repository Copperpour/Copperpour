//! `cargo xtask collect-api-migrations <version>` moves the unreleased notes in
//! `docs/api-migrations/` into `docs/API_MIGRATIONS.md`, under a `## <version>`
//! heading above the previous release, and archives releases older than the
//! two most recent minor series into `docs/api-migrations/archive/<version>.md`.
//!
//! Why this exists: every PR used to add its note at the top of
//! `API_MIGRATIONS.md`, so any two open PRs conflicted there even when their
//! code merged cleanly. Each PR now adds a file of its own instead.

use crate::markdown_links;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub const NOTES_DIR: &str = "docs/api-migrations";
pub const ARCHIVE_DIR: &str = "docs/api-migrations/archive";
pub const MIGRATIONS: &str = "docs/API_MIGRATIONS.md";
pub const ARCHIVE_HEADING: &str = "## Archived releases";
pub const RECENT_MINOR_SERIES: usize = 2;

pub struct Note {
    pub path: PathBuf,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CollectResult {
    pub moved: usize,
    pub archived: usize,
}

pub type Semver = (u64, u64, u64);
type ArchiveEntry = (String, Semver, PathBuf);

#[derive(Debug, Clone)]
struct ReleaseSection<'a> {
    version: &'a str,
    parsed: Semver,
    start: usize,
    end: usize,
}

/// The notes waiting for a release, by file name. The directory's README and
/// subdirectories (such as `archive/`) are not notes.
pub fn notes(root: &Path) -> Result<Vec<Note>, String> {
    let dir = root.join(NOTES_DIR);
    let entries = std::fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path.extension().is_some_and(|ext| ext == "md")
                && path.file_name().is_some_and(|name| name != "README.md")
        })
        .collect();
    paths.sort();
    paths
        .into_iter()
        .map(|path| {
            let text =
                std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            check(&text).map_err(|e| format!("{}: {e}", path.display()))?;
            Ok(Note { path, text })
        })
        .collect()
}

/// A note is a `### ` heading on its first line, then text. A `#`, `##` or
/// second `###` heading would split the release section it is folded into.
pub fn check(text: &str) -> Result<(), String> {
    let mut lines = text.lines();
    match lines.next() {
        Some(first) if first.starts_with("### ") && !first[4..].trim().is_empty() => {}
        _ => return Err("must start with a `### ` heading".into()),
    }
    let mut fenced = false;
    let mut body = false;
    for line in lines {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
        } else if !fenced && ["# ", "## ", "### "].iter().any(|h| line.starts_with(h)) {
            return Err(format!(
                "only the first line may be a `###` heading: {line}"
            ));
        }
        body |= !line.trim().is_empty();
    }
    if !body {
        return Err("has a heading but no text".into());
    }
    Ok(())
}

/// Parses a `vMAJOR.MINOR.PATCH` release tag.
pub fn parse_version(version: &str) -> Option<(u64, u64, u64)> {
    let numbers = version.strip_prefix('v')?;
    let mut parts = numbers.split('.');
    let major = parse_u64_digits(parts.next()?)?;
    let minor = parse_u64_digits(parts.next()?)?;
    let patch = parse_u64_digits(parts.next()?)?;
    parts.next().is_none().then_some((major, minor, patch))
}

fn parse_u64_digits(part: &str) -> Option<u64> {
    (!part.is_empty() && part.chars().all(|c| c.is_ascii_digit()))
        .then(|| part.parse().ok())
        .flatten()
}

/// `vMAJOR.MINOR.PATCH`, as the release tags are spelled.
pub fn is_version(version: &str) -> bool {
    parse_version(version).is_some()
}

fn find_release_sections(doc: &str) -> Vec<ReleaseSection<'_>> {
    let mut headers = Vec::new();
    let mut fence: Option<(u8, usize)> = None;
    let mut offset = 0usize;

    for segment in doc.split_inclusive('\n') {
        let line = segment.trim_end_matches(['\r', '\n']);
        if !markdown_links::step_fence(line, &mut fence)
            && let Some(version) = line.strip_prefix("## ").map(str::trim_end)
            && let Some(parsed) = parse_version(version)
        {
            headers.push((version, parsed, offset));
        }
        offset += segment.len();
    }

    let mut sections = Vec::with_capacity(headers.len());
    for (idx, (version, parsed, start)) in headers.iter().enumerate() {
        let end = headers.get(idx + 1).map_or(doc.len(), |(_, _, s)| *s);
        sections.push(ReleaseSection {
            version,
            parsed: *parsed,
            start: *start,
            end,
        });
    }
    sections
}

/// `doc` with a `## <version>` section of `notes` inserted above the newest
/// inline release (keeping any `## Archived releases` index above it), or
/// appended when there is no release heading yet. Keeps CRLF if `doc` has it.
pub fn fold(doc: &str, version: &str, notes: &[&str]) -> Result<String, String> {
    let heading = format!("## {version}");
    if doc.lines().any(|line| line.trim_end() == heading) {
        return Err(format!("{MIGRATIONS} already has `{heading}`"));
    }
    let mut lines = vec![heading, String::new()];
    for note in notes {
        lines.extend(note.trim_end().lines().map(str::to_string));
        lines.push(String::new());
    }
    let sep = if doc.contains("\r\n") { "\r\n" } else { "\n" };
    let section = lines.join(sep);
    Ok(match find_release_sections(doc).first() {
        Some(first) => format!(
            "{}{section}{sep}{}",
            &doc[..first.start],
            &doc[first.start..]
        ),
        None => format!("{}{sep}{sep}{}{sep}", doc.trim_end(), section.trim_end()),
    })
}

/// Adjusts relative links inside a note that is moving one directory up from
/// `docs/api-migrations/<note>.md` into `docs/API_MIGRATIONS.md`.
///
/// - `../<rest>` becomes `<rest>` when it resolves from `docs/API_MIGRATIONS.md`.
/// - Sibling links to non-removed files in `docs/api-migrations/` (such as
///   `README.md`) become `api-migrations/<target>`.
///
/// `planned_archives` are the archive files this collect will write, which
/// count as existing.
pub fn rewrite_note_links_for_fold(
    text: &str,
    note_path: &Path,
    migrations_path: &Path,
    removed: &BTreeSet<PathBuf>,
    planned_archives: &BTreeSet<PathBuf>,
) -> String {
    let will_exist = |path: &Path| path.exists() || planned_archives.contains(path);
    let mut out = text.to_string();
    let mut links = markdown_links::relative_links(text);
    links.sort_by_key(|b| std::cmp::Reverse(b.span.start));
    for link in links {
        let (wrapped, inner) = match link
            .target
            .strip_prefix('<')
            .and_then(|s| s.strip_suffix('>'))
        {
            Some(inner) => (true, inner),
            None => (false, link.target.as_str()),
        };
        let replacement = if let (Some(rest_target), Some(rest_path)) =
            (inner.strip_prefix("../"), link.path.strip_prefix("../"))
        {
            will_exist(&markdown_links::resolve(migrations_path, rest_path))
                .then(|| rest_target.to_string())
        } else {
            let orig_resolved = markdown_links::resolve(note_path, &link.path);
            let shifted_target = format!("api-migrations/{inner}");
            let shifted_path = format!("api-migrations/{}", link.path);
            (!removed.contains(&orig_resolved)
                && will_exist(&orig_resolved)
                && markdown_links::resolve(migrations_path, &shifted_path) == orig_resolved)
                .then_some(shifted_target)
        };
        if let Some(new_inner) = replacement {
            let new_target = if wrapped {
                format!("<{new_inner}>")
            } else {
                new_inner
            };
            out.replace_range(link.span, &new_target);
        }
    }
    out
}

/// Adjusts local links inside a release section moving two directories down
/// from `docs/API_MIGRATIONS.md` into `docs/api-migrations/archive/<ver>.md`.
///
/// `own_anchors` takes precedence over `anchor_to_archive_version` so a
/// same-file link to a heading that also exists in another release stays local
/// to this archive file.
pub fn rewrite_links_for_archive(
    text: &str,
    migrations_path: &Path,
    archive_path: &Path,
    own_anchors: &BTreeSet<String>,
    anchor_to_archive_version: &BTreeMap<String, String>,
) -> String {
    let norm_migrations = markdown_links::normalize(migrations_path);
    let migrations_dir =
        markdown_links::normalize(migrations_path.parent().unwrap_or_else(|| Path::new("")));
    let notes_dir = markdown_links::normalize(&migrations_dir.join("api-migrations"));
    let archive_dir = markdown_links::normalize(&notes_dir.join("archive"));

    let mut out = text.to_string();
    let mut links = markdown_links::all_local_links(text);
    links.sort_by_key(|b| std::cmp::Reverse(b.span.start));

    for link in links {
        let (wrapped, inner) = match link
            .target
            .strip_prefix('<')
            .and_then(|s| s.strip_suffix('>'))
        {
            Some(inner) => (true, inner),
            None => (false, link.target.as_str()),
        };
        let suffix = &inner[link.path.len()..];
        let replacement = if link.path.is_empty() {
            match link.fragment() {
                Some(frag) if own_anchors.contains(frag) => None,
                Some(frag) => match anchor_to_archive_version.get(frag) {
                    Some(target_ver) => Some(format!("{target_ver}.md{suffix}")),
                    None => Some(format!("../../API_MIGRATIONS.md{suffix}")),
                },
                None => None,
            }
        } else {
            let orig_resolved = markdown_links::resolve(migrations_path, &link.path);
            if orig_resolved == norm_migrations {
                match link.fragment() {
                    Some(frag) if own_anchors.contains(frag) => Some(if suffix.starts_with('#') {
                        suffix.to_string()
                    } else {
                        format!("#{frag}")
                    }),
                    Some(frag) => match anchor_to_archive_version.get(frag) {
                        Some(target_ver) => Some(format!("{target_ver}.md{suffix}")),
                        None => Some(format!("../../API_MIGRATIONS.md{suffix}")),
                    },
                    None => Some(format!("../../API_MIGRATIONS.md{suffix}")),
                }
            } else if link.path.starts_with('/') {
                None
            } else {
                let candidate_path = if let Ok(rel) = orig_resolved.strip_prefix(&archive_dir) {
                    rel.display().to_string().replace('\\', "/")
                } else if let Ok(rel) = orig_resolved.strip_prefix(&notes_dir) {
                    format!("../{}", rel.display().to_string().replace('\\', "/"))
                } else {
                    format!("../../{}", link.path)
                };
                (markdown_links::resolve(archive_path, &candidate_path) == orig_resolved)
                    .then(|| format!("{candidate_path}{suffix}"))
            }
        };

        if let Some(new_inner) = replacement {
            let new_target = if wrapped {
                format!("<{new_inner}>")
            } else {
                new_inner
            };
            out.replace_range(link.span, &new_target);
        }
    }
    out
}

fn archive_file_content(
    version: &str,
    section_text: &str,
    migrations_path: &Path,
    archive_path: &Path,
    anchor_to_archive_version: &BTreeMap<String, String>,
    sep: &str,
) -> String {
    let trimmed = section_text.trim_end();
    let own_anchors = markdown_links::heading_anchors(trimmed);
    let rewritten = rewrite_links_for_archive(
        trimmed,
        migrations_path,
        archive_path,
        &own_anchors,
        anchor_to_archive_version,
    );
    format!(
        "# Copperpour MCP API migrations — {version}{sep}{sep}\
         Archived from [`docs/API_MIGRATIONS.md`](../../API_MIGRATIONS.md).{sep}{sep}\
         {rewritten}{sep}"
    )
}

fn is_archive_index_bullet(line: &str) -> bool {
    let Some(rest) = line.strip_prefix("- [`v") else {
        return false;
    };
    let Some((ver, tail)) = rest.split_once("`](api-migrations/archive/") else {
        return false;
    };
    let Some(file_ver) = tail.strip_suffix(".md)") else {
        return false;
    };
    let full_ver = format!("v{ver}");
    is_version(&full_ver) && full_ver == file_ver
}

fn update_archive_index(doc: &str, versions_desc: &[String], sep: &str) -> String {
    let bullets = versions_desc
        .iter()
        .map(|v| format!("- [`{v}`](api-migrations/archive/{v}.md)"))
        .collect::<Vec<_>>()
        .join(sep);

    let mut fence: Option<(u8, usize)> = None;
    let mut offset = 0usize;
    let mut heading_range: Option<(usize, usize)> = None;
    let mut section_end = doc.len();

    for segment in doc.split_inclusive('\n') {
        let line = segment.trim_end_matches(['\r', '\n']);
        if !markdown_links::step_fence(line, &mut fence) {
            if heading_range.is_none() {
                if line.trim_end() == ARCHIVE_HEADING {
                    heading_range = Some((offset, offset + segment.len()));
                }
            } else if line.starts_with("## ") {
                section_end = offset;
                break;
            }
        }
        offset += segment.len();
    }

    let Some((_, body_start)) = heading_range else {
        let block = format!("{ARCHIVE_HEADING}{sep}{sep}{bullets}{sep}{sep}");
        return match find_release_sections(doc).first() {
            Some(first) => format!("{}{block}{}", &doc[..first.start], &doc[first.start..]),
            None => format!(
                "{}{sep}{sep}{ARCHIVE_HEADING}{sep}{sep}{bullets}{sep}",
                doc.trim_end()
            ),
        };
    };

    let section_body = &doc[body_start..section_end];
    let mut first_bullet: Option<usize> = None;
    let mut last_bullet_end: Option<usize> = None;
    let mut body_fence: Option<(u8, usize)> = None;
    let mut rel_offset = 0usize;
    for segment in section_body.split_inclusive('\n') {
        let line = segment.trim_end_matches(['\r', '\n']);
        if !markdown_links::step_fence(line, &mut body_fence) && is_archive_index_bullet(line) {
            if first_bullet.is_none() {
                first_bullet = Some(body_start + rel_offset);
            }
            last_bullet_end = Some(body_start + rel_offset + line.len());
        } else if first_bullet.is_some() {
            // Stop at the end of the first contiguous bullet block so prose or
            // custom entries between separate lists are never removed.
            break;
        }
        rel_offset += segment.len();
    }

    if let (Some(start), Some(end)) = (first_bullet, last_bullet_end) {
        format!("{}{bullets}{}", &doc[..start], &doc[end..])
    } else {
        let head = &doc[..body_start];
        let lead = if head.ends_with('\n') {
            sep.to_string()
        } else {
            format!("{sep}{sep}")
        };
        let tail = &doc[body_start..];
        let trimmed_tail = tail.trim_start_matches(['\r', '\n']);
        format!("{head}{lead}{bullets}{sep}{sep}{trimmed_tail}")
    }
}

fn existing_archive_files(root: &Path) -> Result<Vec<ArchiveEntry>, String> {
    let dir = root.join(ARCHIVE_DIR);
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let entries = std::fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut files = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() || path.extension().is_none_or(|ext| ext != "md") {
            continue;
        }
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        if let Some(parsed) = parse_version(stem) {
            files.push((stem.to_string(), parsed, path));
        }
    }
    files.sort_by_key(|(_, parsed, _)| std::cmp::Reverse(*parsed));
    Ok(files)
}

fn remove_ranges(doc: &str, ranges: &[(usize, usize)]) -> String {
    let mut out = doc.to_string();
    let mut sorted = ranges.to_vec();
    sorted.sort_by_key(|(start, _)| std::cmp::Reverse(*start));
    for (start, end) in sorted {
        out.replace_range(start..end, "");
    }
    out
}

/// Checks every link targeting `docs/API_MIGRATIONS.md#<anchor>` or
/// `docs/api-migrations/archive/<ver>.md#<anchor>`, plus same-file `#<anchor>`
/// links inside those files.
#[cfg(test)]
pub fn broken_migration_anchors(root: &Path) -> Vec<String> {
    let migrations_path = markdown_links::normalize(&root.join(MIGRATIONS));
    let mut targets: BTreeMap<PathBuf, BTreeSet<String>> = BTreeMap::new();

    if let Ok(text) = std::fs::read_to_string(&migrations_path) {
        targets.insert(
            migrations_path.clone(),
            markdown_links::heading_anchors(&text),
        );
    }
    if let Ok(archives) = existing_archive_files(root) {
        for (_, _, path) in archives {
            if let Ok(text) = std::fs::read_to_string(&path) {
                targets.insert(
                    markdown_links::normalize(&path),
                    markdown_links::heading_anchors(&text),
                );
            }
        }
    }

    let mut broken = Vec::new();
    for file in markdown_links::markdown_files(root) {
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        let normalized_file = markdown_links::normalize(&file);
        let rel_file = markdown_links::rel_display(root, &file);
        for link in markdown_links::all_local_links(&text) {
            let Some(frag) = link.fragment() else {
                continue;
            };
            let target = if link.path.is_empty() {
                normalized_file.clone()
            } else {
                markdown_links::resolve(&file, &link.path)
            };
            let Some(anchors) = targets.get(&target) else {
                continue;
            };
            if !anchors.contains(frag) {
                broken.push(format!(
                    "{rel_file}:{}: `{}` -> missing anchor `#{frag}` in `{}`",
                    link.line,
                    link.target,
                    markdown_links::rel_display(root, &target)
                ));
            }
        }
    }
    broken
}

/// Checks consistency between `docs/API_MIGRATIONS.md`'s `## Archived releases`
/// index and the files under `docs/api-migrations/archive/`.
#[cfg(test)]
pub fn archive_layout_issues(root: &Path) -> Vec<String> {
    let mut issues = Vec::new();
    let migrations_path = root.join(MIGRATIONS);
    let doc = match std::fs::read_to_string(&migrations_path) {
        Ok(text) => text,
        Err(e) => return vec![format!("{MIGRATIONS}: {e}")],
    };
    let inline_versions: BTreeSet<String> = find_release_sections(&doc)
        .into_iter()
        .map(|s| s.version.to_string())
        .collect();

    // Parse links inside `## Archived releases`.
    let mut indexed_versions: Vec<(String, (u64, u64, u64))> = Vec::new();
    let mut seen_index: BTreeSet<String> = BTreeSet::new();
    let mut fence: Option<(u8, usize)> = None;
    let mut in_archive_section = false;
    let mut seen_archive_heading = false;
    for (idx, raw) in doc.lines().enumerate() {
        let line = raw.trim_end_matches('\r');
        if markdown_links::step_fence(line, &mut fence) {
            continue;
        }
        if line.trim_end() == ARCHIVE_HEADING {
            if seen_archive_heading {
                issues.push(format!(
                    "{MIGRATIONS}:{}: duplicate `{ARCHIVE_HEADING}` heading",
                    idx + 1
                ));
                continue;
            }
            seen_archive_heading = true;
            in_archive_section = true;
            continue;
        }
        if in_archive_section && line.starts_with("## ") {
            in_archive_section = false;
            continue;
        }
        if !in_archive_section {
            continue;
        }
        for link in markdown_links::relative_links(line) {
            let Some(filename) = link.path.strip_prefix("api-migrations/archive/") else {
                continue;
            };
            let resolved = markdown_links::resolve(&migrations_path, &link.path);
            if !resolved.is_file() {
                issues.push(format!(
                    "{MIGRATIONS}:{}: archive index link `{}` does not exist",
                    idx + 1,
                    link.target
                ));
                continue;
            }
            let Some(ver) = filename.strip_suffix(".md") else {
                issues.push(format!(
                    "{MIGRATIONS}:{}: archive index link `{}` is not a `.md` file",
                    idx + 1,
                    link.target
                ));
                continue;
            };
            let Some(parsed) = parse_version(ver) else {
                issues.push(format!(
                    "{MIGRATIONS}:{}: archive index version `{ver}` is not `vMAJOR.MINOR.PATCH`",
                    idx + 1
                ));
                continue;
            };
            if !seen_index.insert(ver.to_string()) {
                issues.push(format!(
                    "{MIGRATIONS}:{}: duplicate archive index entry for `{ver}`",
                    idx + 1
                ));
                continue;
            }
            if let Some((prev_ver, prev_parsed)) = indexed_versions.last()
                && parsed >= *prev_parsed
            {
                issues.push(format!(
                    "{MIGRATIONS}:{}: archive index out of descending order (`{ver}` after `{prev_ver}`)",
                    idx + 1
                ));
            }
            indexed_versions.push((ver.to_string(), parsed));
        }
    }

    let archive_dir = root.join(ARCHIVE_DIR);
    if archive_dir.is_dir() {
        let mut entries: Vec<PathBuf> = std::fs::read_dir(&archive_dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|ext| ext == "md"))
            .collect();
        entries.sort();
        for path in entries {
            let rel = markdown_links::rel_display(root, &path);
            if !path.is_file() {
                issues.push(format!("{rel}: archive entry must be a regular file"));
                continue;
            }
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or_default();
            if !is_version(stem) {
                issues.push(format!(
                    "{rel}: archive filename must be `vMAJOR.MINOR.PATCH.md`"
                ));
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                issues.push(format!("{rel}: unreadable archive file"));
                continue;
            };
            let sections = find_release_sections(&text);
            if !sections.iter().any(|s| s.version == stem) {
                issues.push(format!("{rel}: missing `## {stem}` heading"));
            }
            for extra in sections.iter().filter(|s| s.version != stem) {
                issues.push(format!(
                    "{rel}: unexpected release heading `## {}` inside `{stem}.md`",
                    extra.version
                ));
            }
            if inline_versions.contains(stem) {
                issues.push(format!(
                    "{rel}: release `{stem}` is also present inline in `{MIGRATIONS}`"
                ));
            }
            if !seen_index.contains(stem) {
                issues.push(format!(
                    "{rel}: missing link under `{ARCHIVE_HEADING}` in `{MIGRATIONS}`"
                ));
            }
        }
    }

    issues
}

/// Checks for links that would break once `notes` are folded into
/// `docs/API_MIGRATIONS.md` and removed from `docs/api-migrations/`.
pub fn find_dangling_links_after_collect(
    root: &Path,
    notes: &[Note],
    rewritten_notes: &[(&Path, String)],
    planned_archives: &BTreeSet<PathBuf>,
) -> Vec<String> {
    let removed: BTreeSet<PathBuf> = notes
        .iter()
        .map(|n| markdown_links::normalize(&n.path))
        .collect();
    let migrations_path = root.join(MIGRATIONS);
    let mut issues = Vec::new();

    for file in markdown_links::markdown_files(root) {
        let normalized_file = markdown_links::normalize(&file);
        if removed.contains(&normalized_file) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        let rel_file = markdown_links::rel_display(root, &file);
        for link in markdown_links::relative_links(&text) {
            let resolved = markdown_links::resolve(&file, &link.path);
            if removed.contains(&resolved) {
                issues.push(format!(
                    "{rel_file}:{}: links to removed note `{}` — point it at `{MIGRATIONS}#<section>` first",
                    link.line, link.target
                ));
            }
        }
    }

    for (note_path, rewritten) in rewritten_notes {
        let rel_note = markdown_links::rel_display(root, note_path);
        for link in markdown_links::relative_links(rewritten) {
            let resolved = markdown_links::resolve(&migrations_path, &link.path);
            if removed.contains(&resolved)
                || !(resolved.exists() || planned_archives.contains(&resolved))
            {
                issues.push(format!(
                    "{rel_note}:{}: link `{}` would break once folded into `{MIGRATIONS}`",
                    link.line, link.target
                ));
            }
        }
    }

    issues
}

/// Where line `line` of `collected`, a file this collect would write, comes
/// from: a pending note, or a release section of the current `doc`. `None` for
/// a line outside the release sections.
fn source_location(
    root: &Path,
    doc: &str,
    version: &str,
    notes: &[Note],
    collected: &str,
    line: usize,
) -> Option<String> {
    let line_of = |text: &str, offset: usize| text[..offset].matches('\n').count() + 1;
    let (section_version, offset) = find_release_sections(collected)
        .iter()
        .map(|s| (s.version, line_of(collected, s.start)))
        .take_while(|(_, start)| *start <= line)
        .last()
        .map(|(v, start)| (v, line - start))?;
    if section_version != version {
        let sections = find_release_sections(doc);
        let section = sections.iter().find(|s| s.version == section_version)?;
        return Some(format!(
            "{MIGRATIONS}:{}",
            line_of(doc, section.start) + offset
        ));
    }
    // As `fold` lays them out: heading, blank, then each note and a blank.
    let mut start = 2;
    for note in notes {
        let end = start + note.text.trim_end().lines().count();
        if (start..end).contains(&offset) {
            let rel_note = markdown_links::rel_display(root, &note.path);
            return Some(format!("{rel_note}:{}", offset - start + 1));
        }
        start = end + 1;
    }
    None
}

fn find_dangling_archive_links_after_collect(
    root: &Path,
    locate: impl Fn(&str, usize) -> Option<String>,
    removed: &BTreeSet<PathBuf>,
    new_migrations_doc: &str,
    planned_archives: &BTreeMap<PathBuf, String>,
    anchor_to_archive_version: &BTreeMap<String, String>,
) -> Vec<String> {
    let migrations_path = markdown_links::normalize(&root.join(MIGRATIONS));
    let planned_keys: BTreeSet<PathBuf> = planned_archives
        .keys()
        .map(|p| markdown_links::normalize(p))
        .collect();
    let mut target_anchors: BTreeMap<PathBuf, BTreeSet<String>> = BTreeMap::new();
    target_anchors.insert(
        migrations_path.clone(),
        markdown_links::heading_anchors(new_migrations_doc),
    );
    if let Ok(existing) = existing_archive_files(root) {
        for (_, _, path) in existing {
            if let Ok(text) = std::fs::read_to_string(&path) {
                target_anchors.insert(
                    markdown_links::normalize(&path),
                    markdown_links::heading_anchors(&text),
                );
            }
        }
    }
    for (path, text) in planned_archives {
        target_anchors.insert(
            markdown_links::normalize(path),
            markdown_links::heading_anchors(text),
        );
    }

    let mut files_to_scan: BTreeMap<PathBuf, String> = BTreeMap::new();
    for file in markdown_links::markdown_files(root) {
        let norm = markdown_links::normalize(&file);
        if removed.contains(&norm) {
            continue;
        }
        if norm == migrations_path {
            files_to_scan.insert(norm, new_migrations_doc.to_string());
        } else if let Ok(text) = std::fs::read_to_string(&file) {
            files_to_scan.insert(norm, text);
        }
    }
    for (path, text) in planned_archives {
        files_to_scan.insert(markdown_links::normalize(path), text.clone());
    }

    let mut issues = Vec::new();
    for (file, text) in &files_to_scan {
        let rel_file = markdown_links::rel_display(root, file);
        let is_planned_archive = planned_keys.contains(file);
        let is_collected = is_planned_archive || *file == migrations_path;
        for link in markdown_links::all_local_links(text) {
            let resolved = if link.path.is_empty() {
                file.clone()
            } else {
                markdown_links::resolve(file, &link.path)
            };
            let location = || {
                is_collected
                    .then(|| locate(text, link.line))
                    .flatten()
                    .unwrap_or_else(|| format!("{rel_file}:{}", link.line))
            };
            if is_planned_archive
                && !link.path.is_empty()
                && !resolved.exists()
                && !planned_keys.contains(&resolved)
            {
                issues.push(format!(
                    "{}: link to `{}` would break once archived",
                    location(),
                    markdown_links::rel_display(root, &resolved)
                ));
                continue;
            }
            let Some(frag) = link.fragment() else {
                continue;
            };
            let Some(anchors) = target_anchors.get(&resolved) else {
                continue;
            };
            if !anchors.contains(frag) {
                if resolved == migrations_path {
                    if let Some(arch_ver) = anchor_to_archive_version.get(frag) {
                        issues.push(format!(
                            "{}: links to archived anchor `{}` — point it at `{ARCHIVE_DIR}/{arch_ver}.md#{frag}` first",
                            location(), link.target
                        ));
                    } else {
                        issues.push(format!(
                            "{}: link `{}` targets missing anchor `#{frag}` in `{MIGRATIONS}`",
                            location(),
                            link.target
                        ));
                    }
                } else {
                    issues.push(format!(
                        "{}: link `{}` targets missing anchor `#{frag}` in `{}`",
                        location(),
                        link.target,
                        markdown_links::rel_display(root, &resolved)
                    ));
                }
            }
        }
    }
    issues
}

/// Folds unreleased notes under `root` into `docs/API_MIGRATIONS.md`, archives
/// releases older than the two most recent minor series into
/// `docs/api-migrations/archive/`, and refuses before modifying any file if a
/// link or anchor would be left dangling.
pub fn collect_with_archive_in(root: &Path, version: &str) -> Result<CollectResult, String> {
    if !is_version(version) {
        return Err(format!("invalid release version `{version}`"));
    }
    let version_archive = root.join(ARCHIVE_DIR).join(format!("{version}.md"));
    if version_archive.exists() {
        return Err(format!(
            "{ARCHIVE_DIR}/{version}.md already exists; `{version}` is already archived"
        ));
    }

    let notes = notes(root)?;
    if notes.is_empty() {
        return Ok(CollectResult {
            moved: 0,
            archived: 0,
        });
    }
    let path = root.join(MIGRATIONS);
    let removed: BTreeSet<PathBuf> = notes
        .iter()
        .map(|n| markdown_links::normalize(&n.path))
        .collect();
    let doc = std::fs::read_to_string(&path).map_err(|e| format!("{MIGRATIONS}: {e}"))?;
    let new_release = parse_version(version).map(|parsed| (version, parsed));
    let releases: Vec<(&str, (u64, u64, u64))> = find_release_sections(&doc)
        .iter()
        .map(|s| (s.version, s.parsed))
        .chain(new_release)
        .collect();
    let mut minor_series: Vec<(u64, u64)> = releases.iter().map(|(_, p)| (p.0, p.1)).collect();
    minor_series.sort_by_key(|mm| std::cmp::Reverse(*mm));
    minor_series.dedup();
    let kept_series: BTreeSet<(u64, u64)> =
        minor_series.into_iter().take(RECENT_MINOR_SERIES).collect();
    let planned_paths: BTreeSet<PathBuf> = releases
        .iter()
        .filter(|(_, p)| !kept_series.contains(&(p.0, p.1)))
        .map(|(v, _)| markdown_links::normalize(&root.join(ARCHIVE_DIR).join(format!("{v}.md"))))
        .collect();
    let rewritten: Vec<(&Path, String)> = notes
        .iter()
        .map(|n| {
            (
                n.path.as_path(),
                rewrite_note_links_for_fold(&n.text, &n.path, &path, &removed, &planned_paths),
            )
        })
        .collect();
    let mut dangling = find_dangling_links_after_collect(root, &notes, &rewritten, &planned_paths);

    let sep = if doc.contains("\r\n") { "\r\n" } else { "\n" };
    let texts: Vec<&str> = rewritten.iter().map(|(_, t)| t.as_str()).collect();
    let folded = fold(&doc, version, &texts)?;

    let existing_archives = existing_archive_files(root)?;
    let sections = find_release_sections(&folded);
    let to_archive: Vec<&ReleaseSection<'_>> = sections
        .iter()
        .filter(|s| !kept_series.contains(&(s.parsed.0, s.parsed.1)))
        .collect();

    for section in &to_archive {
        let dest = root
            .join(ARCHIVE_DIR)
            .join(format!("{}.md", section.version));
        if dest.exists() {
            return Err(format!(
                "{ARCHIVE_DIR}/{}.md already exists; refusing to overwrite",
                section.version
            ));
        }
    }

    let mut anchor_to_archive_version: BTreeMap<String, String> = BTreeMap::new();
    for (arch_ver, _, arch_path) in &existing_archives {
        if let Ok(text) = std::fs::read_to_string(arch_path) {
            let body = find_release_sections(&text)
                .first()
                .map_or(text.as_str(), |s| &text[s.start..]);
            for anchor in markdown_links::heading_anchors(body) {
                anchor_to_archive_version
                    .entry(anchor)
                    .or_insert_with(|| arch_ver.clone());
            }
        }
    }
    for section in &to_archive {
        for anchor in markdown_links::heading_anchors(&folded[section.start..section.end]) {
            anchor_to_archive_version
                .entry(anchor)
                .or_insert_with(|| section.version.to_string());
        }
    }

    let mut planned_archives: BTreeMap<PathBuf, String> = BTreeMap::new();
    for section in &to_archive {
        let dest = root
            .join(ARCHIVE_DIR)
            .join(format!("{}.md", section.version));
        let content = archive_file_content(
            section.version,
            &folded[section.start..section.end],
            &path,
            &dest,
            &anchor_to_archive_version,
            sep,
        );
        planned_archives.insert(dest, content);
    }

    let new_migrations_doc = if to_archive.is_empty() {
        folded.clone()
    } else {
        let ranges: Vec<(usize, usize)> = to_archive.iter().map(|s| (s.start, s.end)).collect();
        let trimmed = remove_ranges(&folded, &ranges);
        let mut all_versions: Vec<(String, (u64, u64, u64))> = existing_archives
            .iter()
            .map(|(v, p, _)| (v.clone(), *p))
            .collect();
        for section in &to_archive {
            all_versions.push((section.version.to_string(), section.parsed));
        }
        all_versions.sort_by_key(|(_, p)| std::cmp::Reverse(*p));
        let version_names: Vec<String> = all_versions.into_iter().map(|(v, _)| v).collect();
        let updated = update_archive_index(&trimmed, &version_names, sep);
        format!("{}{sep}", updated.trim_end())
    };

    dangling.extend(find_dangling_archive_links_after_collect(
        root,
        |text, line| source_location(root, &doc, version, &notes, text, line),
        &removed,
        &new_migrations_doc,
        &planned_archives,
        &anchor_to_archive_version,
    ));
    if !dangling.is_empty() {
        return Err(format!(
            "refusing to collect API migrations; {} link(s) would break:\n  {}",
            dangling.len(),
            dangling.join("\n  ")
        ));
    }

    let mut created_archives: Vec<&PathBuf> = Vec::new();
    if !planned_archives.is_empty() {
        let archive_dir = root.join(ARCHIVE_DIR);
        std::fs::create_dir_all(&archive_dir).map_err(|e| format!("{ARCHIVE_DIR}: {e}"))?;
        for (dest, content) in &planned_archives {
            use std::io::Write;
            let write_res = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(dest)
                .and_then(|mut file| file.write_all(content.as_bytes()));
            if let Err(e) = write_res {
                for created in &created_archives {
                    let _ = std::fs::remove_file(created);
                }
                return Err(format!("{}: {e}", dest.display()));
            }
            created_archives.push(dest);
        }
    }
    if let Err(e) = std::fs::write(&path, new_migrations_doc) {
        for created in &created_archives {
            let _ = std::fs::remove_file(created);
        }
        return Err(format!("{MIGRATIONS}: {e}"));
    }
    for note in &notes {
        std::fs::remove_file(&note.path)
            .map_err(|e| format!("remove {}: {e}", note.path.display()))?;
    }
    Ok(CollectResult {
        moved: notes.len(),
        archived: planned_archives.len(),
    })
}

/// Folds unreleased notes under `root` into `docs/API_MIGRATIONS.md`, refusing
/// before modifying any file if a link would be left dangling.
#[cfg(test)]
pub fn collect_in(root: &Path, version: &str) -> Result<usize, String> {
    collect_with_archive_in(root, version).map(|r| r.moved)
}

pub fn collect(version: Option<&str>) {
    let Some(version) = version.filter(|v| is_version(v)) else {
        eprintln!("usage: cargo xtask collect-api-migrations vMAJOR.MINOR.PATCH");
        std::process::exit(2);
    };
    let root = crate::repo_root();
    match collect_with_archive_in(&root, version) {
        Ok(CollectResult { moved: 0, .. }) => {
            println!("no unreleased API migrations; nothing to do")
        }
        Ok(CollectResult { moved, archived: 0 }) => {
            println!("moved {moved} note(s) into {MIGRATIONS} under `## {version}`")
        }
        Ok(CollectResult { moved, archived }) => println!(
            "moved {moved} note(s) into {MIGRATIONS} under `## {version}` and archived {archived} release(s) to {ARCHIVE_DIR}/"
        ),
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTE: &str = "### `run_drc` drops `tests` (minor release)\n\nUse a full run.\n";

    #[test]
    fn a_note_is_one_heading_then_text() {
        assert!(check(NOTE).is_ok());
        assert!(
            check("#### Detail\n\ntext\n").is_err(),
            "first line must be ###"
        );
        assert!(check("text first\n### Heading\n").is_err());
        assert!(check("### Heading\n\n").is_err(), "no text");
        assert!(check("### Heading\n\n## Split\n").is_err());
        assert!(check("### Heading\n\n### Second\n").is_err());
        assert!(check("### Heading\n\n#### Detail\n\ntext\n").is_ok());
        assert!(check("### Heading\n\n```sh\n## a shell comment\n```\n").is_ok());
    }

    #[test]
    fn versions_are_spelled_like_the_tags() {
        assert!(is_version("v0.15.0"));
        assert!(is_version("v1.20.3"));
        for bad in ["0.15.0", "v0.15", "v0.15.0-rc1", "v.1.2", "v0..1"] {
            assert!(!is_version(bad), "{bad}");
        }
    }

    #[test]
    fn a_release_goes_above_the_previous_one() {
        let doc = "# Migrations\n\nIntro.\n\n## v0.15.0\n\n### Old\n\nOld text.\n";
        let notes = ["### A\n\nA text.\n", "### B\n\nB text.\n\n"];
        assert_eq!(
            fold(doc, "v0.16.0", &notes).unwrap(),
            "# Migrations\n\nIntro.\n\n## v0.16.0\n\n### A\n\nA text.\n\n### B\n\nB text.\n\n\
             ## v0.15.0\n\n### Old\n\nOld text.\n"
        );
    }

    #[test]
    fn the_first_release_is_appended() {
        let doc = "# Migrations\n\nIntro.\n";
        assert_eq!(
            fold(doc, "v0.15.0", &["### A\n\nA text.\n"]).unwrap(),
            "# Migrations\n\nIntro.\n\n## v0.15.0\n\n### A\n\nA text.\n"
        );
    }

    #[test]
    fn crlf_documents_stay_crlf() {
        let doc = "# Migrations\r\n\r\n## v0.15.0\r\n\r\n### Old\r\n\r\nOld.\r\n";
        let folded = fold(doc, "v0.16.0", &["### A\n\nA text.\n"]).unwrap();
        assert!(!folded.replace("\r\n", "").contains('\n'), "{folded:?}");
    }

    #[test]
    fn a_release_is_collected_once() {
        let doc = "# Migrations\n\n## v0.15.0\n\n### Old\n\nOld.\n";
        assert!(fold(doc, "v0.15.0", &[NOTE]).is_err());
    }

    #[test]
    fn the_repository_notes_are_well_formed() {
        notes(&crate::repo_root()).unwrap();
    }

    fn temp_repo(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("copperpour-xtask-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(NOTES_DIR)).unwrap();
        std::fs::write(
            dir.join(MIGRATIONS),
            "# Migrations\n\n## v0.17.0\n\n### Old\n\nOld text.\n",
        )
        .unwrap();
        dir
    }

    #[test]
    fn collect_refuses_when_another_doc_links_to_a_removed_note() {
        let root = temp_repo("dangling-external");
        let note_path = root.join(NOTES_DIR).join("foo.md");
        std::fs::write(&note_path, NOTE).unwrap();
        std::fs::write(
            root.join("README.md"),
            "See [the migration](docs/api-migrations/foo.md).\n",
        )
        .unwrap();

        let err = collect_in(&root, "v0.18.0").unwrap_err();
        assert!(err.contains("README.md:1"), "{err}");
        assert!(err.contains("docs/api-migrations/foo.md"), "{err}");
        assert!(note_path.exists(), "refused collect must not delete note");
        let migrations = std::fs::read_to_string(root.join(MIGRATIONS)).unwrap();
        assert!(
            !migrations.contains("## v0.18.0"),
            "refused collect must not modify API_MIGRATIONS.md"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn collect_rewrites_parent_and_kept_sibling_links_inside_folded_notes() {
        let root = temp_repo("rewrite-parent");
        std::fs::write(root.join("docs/TROUBLESHOOTING.md"), "# Troubleshooting\n").unwrap();
        std::fs::write(root.join(NOTES_DIR).join("README.md"), "# Notes\n").unwrap();
        let note_path = root.join(NOTES_DIR).join("note.md");
        std::fs::write(
            &note_path,
            "### Change (minor release)\n\nSee [guide](../TROUBLESHOOTING.md#sec), [alt](<../TROUBLESHOOTING.md>), and [format](README.md).\n",
        )
        .unwrap();

        assert_eq!(collect_in(&root, "v0.18.0").unwrap(), 1);
        assert!(!note_path.exists(), "note should be removed after fold");
        let migrations = std::fs::read_to_string(root.join(MIGRATIONS)).unwrap();
        assert!(
            migrations.contains("[guide](TROUBLESHOOTING.md#sec)"),
            "expected rewritten parent link in:\n{migrations}"
        );
        assert!(
            migrations.contains("[alt](<TROUBLESHOOTING.md>)"),
            "expected rewritten angle-bracketed link in:\n{migrations}"
        );
        assert!(
            migrations.contains("[format](api-migrations/README.md)"),
            "expected rewritten kept-sibling link in:\n{migrations}"
        );
        assert!(
            markdown_links::broken_relative_links(&root).is_empty(),
            "folded repo should have no broken links"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn collect_refuses_when_folded_note_links_to_sibling_note() {
        let root = temp_repo("dangling-sibling");
        let a = root.join(NOTES_DIR).join("a.md");
        let b = root.join(NOTES_DIR).join("b.md");
        // `../api-migrations/b.md` is rewritten to `api-migrations/b.md`, which
        // still exists until the fold: only the removed-note check catches it.
        std::fs::write(
            &a,
            "### First (minor release)\n\nSee [second](b.md) and [again](../api-migrations/b.md).\n",
        )
        .unwrap();
        std::fs::write(&b, "### Second (minor release)\n\nDetails.\n").unwrap();

        let err = collect_in(&root, "v0.18.0").unwrap_err();
        assert!(err.contains("2 link(s) would break"), "{err}");
        assert!(err.contains("docs/api-migrations/a.md:3"), "{err}");
        assert!(err.contains("b.md"), "{err}");
        assert!(a.exists() && b.exists(), "refused collect must keep notes");
        let migrations = std::fs::read_to_string(root.join(MIGRATIONS)).unwrap();
        assert!(
            !migrations.contains("## v0.18.0"),
            "refused collect must not modify API_MIGRATIONS.md"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn fold_inserts_below_archived_releases_section() {
        let doc = "# Migrations\n\nIntro.\n\n## Archived releases\n\n\
                   - [`v0.14.0`](api-migrations/archive/v0.14.0.md)\n\n\
                   ## v0.16.0\n\n### Old\n\nOld text.\n";
        let folded = fold(doc, "v0.17.0", &["### New\n\nNew text.\n"]).unwrap();
        assert_eq!(
            folded,
            "# Migrations\n\nIntro.\n\n## Archived releases\n\n\
             - [`v0.14.0`](api-migrations/archive/v0.14.0.md)\n\n\
             ## v0.17.0\n\n### New\n\nNew text.\n\n\
             ## v0.16.0\n\n### Old\n\nOld text.\n"
        );
    }

    #[test]
    fn collect_refuses_version_already_in_archive() {
        let root = temp_repo("already-archived");
        let archive_dir = root.join(ARCHIVE_DIR);
        std::fs::create_dir_all(&archive_dir).unwrap();
        std::fs::write(archive_dir.join("v0.16.0.md"), "# Archived\n\n## v0.16.0\n").unwrap();
        std::fs::write(root.join(NOTES_DIR).join("foo.md"), NOTE).unwrap();

        let err = collect_in(&root, "v0.16.0").unwrap_err();
        assert!(err.contains("already archived"), "{err}");
        assert!(root.join(NOTES_DIR).join("foo.md").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn collect_keeps_two_recent_minor_series_and_archives_older_ones() {
        let root = temp_repo("auto-archive");
        std::fs::write(root.join("README.md"), "# Root\n\n## Step 2\n").unwrap();
        std::fs::write(root.join("docs/GUIDE.md"), "# Guide\n").unwrap();
        std::fs::create_dir_all(root.join(ARCHIVE_DIR)).unwrap();
        std::fs::write(
            root.join(ARCHIVE_DIR).join("v0.15.0.md"),
            "# Copperpour MCP API migrations — v0.15.0\n\n\
             Archived from [`docs/API_MIGRATIONS.md`](../../API_MIGRATIONS.md).\n\n\
             ## v0.15.0\n\n### Earlier change (minor release)\n\nDetails.\n",
        )
        .unwrap();
        std::fs::write(
            root.join(MIGRATIONS),
            "# Migrations\n\nIntro.\n\n## Archived releases\n\n\
             - [`v0.15.0`](api-migrations/archive/v0.15.0.md)\n\n\
             Konnect note.\n\n\
             ## v0.17.1\n\n### Patch\n\nPatch text.\n\n\
             ## v0.17.0\n\n### Minor\n\nMinor text.\n\n\
             ## v0.16.0\n\n### Old change (minor release)\n\n\
             See [guide](GUIDE.md), [root](../README.md#step-2), \
             [same](#old-change-minor-release), and \
             [earlier](API_MIGRATIONS.md#earlier-change-minor-release).\n",
        )
        .unwrap();
        std::fs::write(root.join(NOTES_DIR).join("new.md"), NOTE).unwrap();

        let res = collect_with_archive_in(&root, "v0.18.0").unwrap();
        assert_eq!(
            res,
            CollectResult {
                moved: 1,
                archived: 1
            }
        );
        assert!(!root.join(NOTES_DIR).join("new.md").exists());

        let migrations = std::fs::read_to_string(root.join(MIGRATIONS)).unwrap();
        assert!(migrations.contains("## v0.18.0"));
        assert!(migrations.contains("## v0.17.1"));
        assert!(migrations.contains("## v0.17.0"));
        assert!(!migrations.contains("## v0.16.0"));
        assert!(migrations.contains("- [`v0.16.0`](api-migrations/archive/v0.16.0.md)"));
        assert!(migrations.contains("- [`v0.15.0`](api-migrations/archive/v0.15.0.md)"));
        assert!(migrations.contains("Konnect note."));

        let archived = std::fs::read_to_string(root.join(ARCHIVE_DIR).join("v0.16.0.md")).unwrap();
        assert!(archived.contains("[guide](../../GUIDE.md)"), "{archived}");
        assert!(
            archived.contains("[root](../../../README.md#step-2)"),
            "{archived}"
        );
        assert!(
            archived.contains("[same](#old-change-minor-release)"),
            "{archived}"
        );
        assert!(
            archived.contains("[earlier](v0.15.0.md#earlier-change-minor-release)"),
            "{archived}"
        );
        assert!(markdown_links::broken_relative_links(&root).is_empty());
        assert!(broken_migration_anchors(&root).is_empty());
        assert!(archive_layout_issues(&root).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn collect_patch_within_two_recent_minor_series_does_not_archive() {
        let root = temp_repo("patch-no-archive");
        std::fs::write(
            root.join(MIGRATIONS),
            "# Migrations\n\n## v0.17.0\n\n### Current\n\nText.\n\n\
             ## v0.16.0\n\n### Previous\n\nText.\n",
        )
        .unwrap();
        std::fs::write(root.join(NOTES_DIR).join("new.md"), NOTE).unwrap();

        let res = collect_with_archive_in(&root, "v0.17.1").unwrap();
        assert_eq!(
            res,
            CollectResult {
                moved: 1,
                archived: 0
            }
        );
        assert!(!root.join(ARCHIVE_DIR).exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn collect_refuses_when_external_doc_links_to_archived_anchor() {
        let root = temp_repo("dangling-archived-anchor");
        std::fs::write(
            root.join(MIGRATIONS),
            "# Migrations\n\n## v0.17.0\n\n### Current\n\nText.\n\n\
             ## v0.16.0\n\n### Old change (minor release)\n\nText.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("README.md"),
            "See [old](docs/API_MIGRATIONS.md#old-change-minor-release).\n",
        )
        .unwrap();
        std::fs::write(root.join(NOTES_DIR).join("new.md"), NOTE).unwrap();

        let err = collect_in(&root, "v0.18.0").unwrap_err();
        assert!(err.contains("README.md:1"), "{err}");
        assert!(
            err.contains("docs/api-migrations/archive/v0.16.0.md#old-change-minor-release"),
            "{err}"
        );
        assert!(root.join(NOTES_DIR).join("new.md").exists());
        assert!(!root.join(ARCHIVE_DIR).join("v0.16.0.md").exists());
        let migrations = std::fs::read_to_string(root.join(MIGRATIONS)).unwrap();
        assert!(migrations.contains("## v0.16.0"));
        assert!(!migrations.contains("## v0.18.0"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn broken_migration_anchors_detects_missing_fragments() {
        let root = temp_repo("broken-anchors");
        std::fs::create_dir_all(root.join(ARCHIVE_DIR)).unwrap();
        std::fs::write(
            root.join(ARCHIVE_DIR).join("v0.16.0.md"),
            "# Archive\n\n## v0.16.0\n\n### Kept\n\nSee [bad](#nope).\n",
        )
        .unwrap();
        std::fs::write(
            root.join("README.md"),
            "Bad [live](docs/API_MIGRATIONS.md#missing) and \
             [arch](docs/api-migrations/archive/v0.16.0.md#gone).\n",
        )
        .unwrap();

        let broken = broken_migration_anchors(&root);
        assert_eq!(broken.len(), 3, "{broken:?}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn collect_keeps_same_file_anchor_when_heading_collides_across_releases() {
        let root = temp_repo("anchor-collision");
        std::fs::create_dir_all(root.join(ARCHIVE_DIR)).unwrap();
        std::fs::write(
            root.join(ARCHIVE_DIR).join("v0.15.0.md"),
            "# Copperpour MCP API migrations — v0.15.0\n\n\
             Archived from [`docs/API_MIGRATIONS.md`](../../API_MIGRATIONS.md).\n\n\
             ## v0.15.0\n\n### Refusals and recovery\n\nOlder text.\n",
        )
        .unwrap();
        std::fs::write(
            root.join(MIGRATIONS),
            "# Migrations\n\n## Archived releases\n\n\
             - [`v0.15.0`](api-migrations/archive/v0.15.0.md)\n\n\
             ## v0.17.0\n\n### Current\n\nText.\n\n\
             ## v0.16.0\n\n### Refusals and recovery\n\n\
             See [above](#refusals-and-recovery) and \
             [again](API_MIGRATIONS.md#refusals-and-recovery).\n",
        )
        .unwrap();
        std::fs::write(root.join(NOTES_DIR).join("new.md"), NOTE).unwrap();

        let res = collect_with_archive_in(&root, "v0.18.0").unwrap();
        assert_eq!(
            res,
            CollectResult {
                moved: 1,
                archived: 1
            }
        );
        let archived = std::fs::read_to_string(root.join(ARCHIVE_DIR).join("v0.16.0.md")).unwrap();
        assert!(
            archived.contains("[above](#refusals-and-recovery)"),
            "{archived}"
        );
        assert!(
            archived.contains("[again](#refusals-and-recovery)"),
            "{archived}"
        );
        assert!(
            !archived.contains("v0.15.0.md#refusals-and-recovery"),
            "{archived}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn rewrite_links_for_archive_handles_angle_brackets_queries_kept_and_sibling_links() {
        let root = Path::new("/repo");
        let mig = root.join(MIGRATIONS);
        let arch = root.join(ARCHIVE_DIR).join("v0.16.0.md");
        let own: BTreeSet<String> = ["own-sec".to_string()].into_iter().collect();
        let archived: BTreeMap<String, String> = [("other-sec".to_string(), "v0.15.0".to_string())]
            .into_iter()
            .collect();
        let input = "\
            [kept](#kept-sec), [ang](<#other-sec>), [own](API_MIGRATIONS.md#own-sec), \
            [ang-mig](<API_MIGRATIONS.md#other-sec>), [query](GUIDE.md?a=1#sec), \
            [notes](api-migrations/README.md), [abs](/abs.md).\n";
        let got = rewrite_links_for_archive(input, &mig, &arch, &own, &archived);
        assert!(
            got.contains("[kept](../../API_MIGRATIONS.md#kept-sec)"),
            "{got}"
        );
        assert!(got.contains("[ang](<v0.15.0.md#other-sec>)"), "{got}");
        assert!(got.contains("[own](#own-sec)"), "{got}");
        assert!(got.contains("[ang-mig](<v0.15.0.md#other-sec>)"), "{got}");
        assert!(got.contains("[query](../../GUIDE.md?a=1#sec)"), "{got}");
        assert!(got.contains("[notes](../README.md)"), "{got}");
        assert!(got.contains("[abs](/abs.md)"), "{got}");
    }

    #[test]
    fn update_archive_index_inserts_and_preserves_non_bullet_lines() {
        let versions = vec!["v0.16.0".to_string(), "v0.15.0".to_string()];
        let no_section = "# Migrations\n\n## v0.17.0\n\n### New\n\nText.\n";
        let inserted = update_archive_index(no_section, &versions, "\n");
        assert!(
            inserted.contains(
                "## Archived releases\n\n\
                 - [`v0.16.0`](api-migrations/archive/v0.16.0.md)\n\
                 - [`v0.15.0`](api-migrations/archive/v0.15.0.md)\n\n\
                 ## v0.17.0"
            ),
            "{inserted}"
        );

        let empty_eof = "# Migrations\n\n## Archived releases";
        let filled = update_archive_index(empty_eof, &versions, "\n");
        assert!(
            filled.starts_with(
                "# Migrations\n\n## Archived releases\n\n\
                 - [`v0.16.0`](api-migrations/archive/v0.16.0.md)"
            ),
            "{filled:?}"
        );

        let split_lists = "# Migrations\n\n## Archived releases\n\n\
                           - [`v0.15.0`](api-migrations/archive/v0.15.0.md)\n\n\
                           Keep this prose.\n\n\
                           - [`v0.14.0`](api-migrations/archive/v0.14.0.md)\n\n\
                           ## v0.17.0\n";
        let updated = update_archive_index(split_lists, &versions, "\n");
        assert!(updated.contains("Keep this prose."), "{updated}");
    }

    #[test]
    fn collect_preserves_crlf_when_archiving() {
        let root = temp_repo("archive-crlf");
        std::fs::write(
            root.join(MIGRATIONS),
            "# Migrations\r\n\r\n## v0.17.0\r\n\r\n### Current\r\n\r\nText.\r\n\r\n\
             ## v0.16.0\r\n\r\n### Old\r\n\r\nOld text.\r\n",
        )
        .unwrap();
        std::fs::write(root.join(NOTES_DIR).join("new.md"), NOTE).unwrap();

        let res = collect_with_archive_in(&root, "v0.18.0").unwrap();
        assert_eq!(
            res,
            CollectResult {
                moved: 1,
                archived: 1
            }
        );
        let mig = std::fs::read_to_string(root.join(MIGRATIONS)).unwrap();
        let arch = std::fs::read_to_string(root.join(ARCHIVE_DIR).join("v0.16.0.md")).unwrap();
        assert!(!mig.replace("\r\n", "").contains('\n'), "{mig:?}");
        assert!(!arch.replace("\r\n", "").contains('\n'), "{arch:?}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn collect_refuses_when_older_release_archive_already_exists() {
        let root = temp_repo("archive-collision");
        std::fs::create_dir_all(root.join(ARCHIVE_DIR)).unwrap();
        std::fs::write(
            root.join(ARCHIVE_DIR).join("v0.16.0.md"),
            "# Preexisting\n\n## v0.16.0\n",
        )
        .unwrap();
        std::fs::write(
            root.join(MIGRATIONS),
            "# Migrations\n\n## v0.17.0\n\n### Current\n\nText.\n\n\
             ## v0.16.0\n\n### Old\n\nText.\n",
        )
        .unwrap();
        std::fs::write(root.join(NOTES_DIR).join("new.md"), NOTE).unwrap();

        let err = collect_in(&root, "v0.18.0").unwrap_err();
        assert!(err.contains("refusing to overwrite"), "{err}");
        assert!(root.join(NOTES_DIR).join("new.md").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn collect_refuses_when_folded_note_links_to_newly_archived_anchor() {
        let root = temp_repo("note-to-archived");
        std::fs::write(
            root.join(MIGRATIONS),
            "# Migrations\n\n## v0.17.0\n\n### Current\n\nText.\n\n\
             ## v0.16.0\n\n### Old change (minor release)\n\nText.\n",
        )
        .unwrap();
        std::fs::write(
            root.join(NOTES_DIR).join("new.md"),
            "### New (minor release)\n\nSee [old](../API_MIGRATIONS.md#old-change-minor-release).\n",
        )
        .unwrap();

        let err = collect_in(&root, "v0.18.0").unwrap_err();
        assert!(
            err.contains("docs/api-migrations/archive/v0.16.0.md#old-change-minor-release"),
            "{err}"
        );
        assert!(err.contains("docs/api-migrations/new.md:3:"), "{err}");
        assert!(root.join(NOTES_DIR).join("new.md").exists());
        assert!(!root.join(ARCHIVE_DIR).join("v0.16.0.md").exists());

        // Following the refusal's advice works, in either spelling.
        std::fs::write(
            root.join(NOTES_DIR).join("new.md"),
            "### New (minor release)\n\n\
             See [old](archive/v0.16.0.md#old-change-minor-release) and \
             [again](../api-migrations/archive/v0.16.0.md#old-change-minor-release).\n",
        )
        .unwrap();
        collect_in(&root, "v0.18.0").unwrap();
        let migrations = std::fs::read_to_string(root.join(MIGRATIONS)).unwrap();
        let target = "(api-migrations/archive/v0.16.0.md#old-change-minor-release)";
        assert_eq!(migrations.matches(target).count(), 2, "{migrations}");
        assert!(markdown_links::broken_relative_links(&root).is_empty());
        assert!(broken_migration_anchors(&root).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn collect_refusals_name_the_line_to_edit() {
        let root = temp_repo("refusal-source");
        std::fs::write(
            root.join(MIGRATIONS),
            "# Migrations\n\n## v0.17.0\n\n### Current\n\nSee [old](#old).\n\n\
             ## v0.16.0\n\n### Old\n\nSee [gone](GONE.md).\n",
        )
        .unwrap();
        std::fs::write(root.join(NOTES_DIR).join("a.md"), NOTE).unwrap();
        std::fs::write(
            root.join(NOTES_DIR).join("b.md"),
            "### Second (minor release)\n\nText.\nSee [typo](../API_MIGRATIONS.md#typo).\n",
        )
        .unwrap();

        let err = collect_in(&root, "v0.18.0").unwrap_err();
        assert!(err.contains("3 link(s) would break"), "{err}");
        assert!(
            err.contains("docs/API_MIGRATIONS.md:7: links to archived anchor"),
            "{err}"
        );
        assert!(
            err.contains(
                "docs/API_MIGRATIONS.md:13: link to `docs/GONE.md` would break once archived"
            ),
            "{err}"
        );
        assert!(err.contains("docs/api-migrations/b.md:4: link"), "{err}");
        assert!(root.join(NOTES_DIR).join("a.md").exists());
        assert!(!root.join(ARCHIVE_DIR).exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn notes_skips_subdirectories_and_parse_version_orders_numerically() {
        let root = temp_repo("notes-skip-dir");
        std::fs::create_dir_all(root.join(ARCHIVE_DIR)).unwrap();
        std::fs::write(root.join(ARCHIVE_DIR).join("v0.16.0.md"), "# Not a note\n").unwrap();
        std::fs::write(root.join(NOTES_DIR).join("real.md"), NOTE).unwrap();
        let found = notes(&root).unwrap();
        assert_eq!(found.len(), 1);
        assert!(found[0].path.ends_with("real.md"));
        assert!(parse_version("v0.16.10").unwrap() > parse_version("v0.16.2").unwrap());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn archive_layout_issues_reports_inconsistent_index_and_files() {
        let root = temp_repo("layout-issues");
        std::fs::create_dir_all(root.join(ARCHIVE_DIR)).unwrap();
        std::fs::write(
            root.join(ARCHIVE_DIR).join("v0.16.0.md"),
            "# Archive\n\n## v0.16.0\n\n## v0.15.0\n",
        )
        .unwrap();
        std::fs::write(
            root.join(ARCHIVE_DIR).join("v0.17.0.md"),
            "# Archive\n\n## v0.17.0\n",
        )
        .unwrap();
        std::fs::write(
            root.join(ARCHIVE_DIR).join("v0.14.0.md"),
            "# Archive without heading\n",
        )
        .unwrap();
        std::fs::write(
            root.join(MIGRATIONS),
            "# Migrations\n\n## Archived releases\n\n\
             - [`v0.16.0`](api-migrations/archive/v0.16.0.md)\n\
             - [`v0.17.0`](api-migrations/archive/v0.17.0.md)\n\
             - [`v0.16.0`](api-migrations/archive/v0.16.0.md)\n\n\
             ## v0.17.0\n\n### Inline\n\nText.\n",
        )
        .unwrap();

        let issues = archive_layout_issues(&root);
        let joined = issues.join("\n");
        assert!(joined.contains("out of descending order"), "{joined}");
        assert!(joined.contains("duplicate archive index entry"), "{joined}");
        assert!(
            joined.contains("unexpected release heading `## v0.15.0`"),
            "{joined}"
        );
        assert!(joined.contains("missing `## v0.14.0` heading"), "{joined}");
        assert!(joined.contains("also present inline"), "{joined}");
        assert!(
            joined.contains("missing link under `## Archived releases`"),
            "{joined}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn migration_anchor_links_resolve() {
        let broken = broken_migration_anchors(&crate::repo_root());
        assert!(
            broken.is_empty(),
            "repository docs contain broken API migration anchors:\n  {}",
            broken.join("\n  ")
        );
    }

    #[test]
    fn archive_layout_is_consistent() {
        let issues = archive_layout_issues(&crate::repo_root());
        assert!(
            issues.is_empty(),
            "API migration archive layout issues:\n  {}",
            issues.join("\n  ")
        );
    }
}
