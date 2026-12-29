//! Relative Markdown link scanning for repository documentation checks and
//! `cargo xtask collect-api-migrations`.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::path::{Component, Path, PathBuf};

/// A relative link found in a Markdown file, ignoring external URLs.
/// `relative_links` excludes same-file `#fragment` links; `all_local_links`
/// keeps them with an empty `path`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelativeLink {
    /// 1-based line number in the source document.
    pub line: usize,
    /// Byte range of the raw destination (excluding any optional title) in the
    /// source text.
    pub span: Range<usize>,
    /// The raw destination string (may include `#fragment` or `?query`).
    pub target: String,
    /// The path portion of `target`, before any `#` or `?`.
    pub path: String,
}

impl RelativeLink {
    /// The non-empty `#fragment` portion of `target`, if present.
    pub fn fragment(&self) -> Option<&str> {
        let unwrapped = self
            .target
            .strip_prefix('<')
            .and_then(|s| s.strip_suffix('>'))
            .unwrap_or(&self.target);
        let (_, frag) = unwrapped.split_once('#')?;
        (!frag.is_empty()).then_some(frag)
    }
}

/// Relative links that are intentionally materialized only when bundled assets
/// are installed (not stored beside the source Markdown in the repository).
#[cfg(test)]
const INSTALL_TIME_LINKS: &[(&str, &str)] = &[(
    "crates/copperpour/assets/skills/copperpour/SKILL.md",
    "references/reliability-contract.md",
)];

/// Extracts every relative Markdown link `[...](target)` (and image
/// `![...](target)`) from `text`, skipping fenced code blocks, inline code
/// spans, external URLs, and same-file `#fragment` links.
pub fn relative_links(text: &str) -> Vec<RelativeLink> {
    all_local_links(text)
        .into_iter()
        .filter(|link| !link.path.is_empty())
        .collect()
}

/// Extracts every local Markdown link from `text`, including same-file
/// `#fragment` links (represented with an empty `path`).
pub fn all_local_links(text: &str) -> Vec<RelativeLink> {
    let mut links = Vec::new();
    let mut fence: Option<(u8, usize)> = None;
    let mut offset = 0usize;

    for (idx, segment) in text.split_inclusive('\n').enumerate() {
        let line_no = idx + 1;
        let line = segment.trim_end_matches(['\r', '\n']);

        if step_fence(line, &mut fence) {
            offset += segment.len();
            continue;
        }

        if !scan_reference_definition(line, line_no, offset, &mut links) {
            scan_line_links(line, line_no, offset, &mut links);
        }
        offset += segment.len();
    }

    links
}

/// Advances fenced-code-block state for `line`. Returns `true` when `line` is
/// a fence delimiter or falls inside an open fence.
pub fn step_fence(line: &str, fence: &mut Option<(u8, usize)>) -> bool {
    if let Some((fc, flen)) = *fence {
        if is_closing_fence(line, fc, flen) {
            *fence = None;
        }
        return true;
    }
    if let Some(opened) = opening_fence(line) {
        *fence = Some(opened);
        return true;
    }
    false
}

/// Computes the GitHub-compatible heading anchor slug for ATX heading text.
pub fn github_slug(heading: &str) -> String {
    let trimmed = strip_closing_hashes(heading.trim());
    let text = unwrap_markdown_links(trimmed);
    let mut out = String::with_capacity(text.len());
    for ch in text.chars().flat_map(char::to_lowercase) {
        if ch.is_alphanumeric() || ch == '_' || ch == '-' {
            out.push(ch);
        } else if ch == ' ' {
            out.push('-');
        }
    }
    out
}

/// Returns every GitHub-compatible ATX heading anchor in `text`, skipping
/// fenced code blocks and deduplicating repeated slugs with `-1`, `-2`, ...
pub fn heading_anchors(text: &str) -> BTreeSet<String> {
    let mut anchors = BTreeSet::new();
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut fence: Option<(u8, usize)> = None;

    for raw in text.lines() {
        let line = raw.trim_end_matches('\r');
        if step_fence(line, &mut fence) {
            continue;
        }
        let Some(heading) = atx_heading_text(line) else {
            continue;
        };
        let base = github_slug(heading);
        if base.is_empty() {
            continue;
        }
        let count = counts.entry(base.clone()).or_insert(0);
        let mut slug = if *count == 0 {
            base.clone()
        } else {
            format!("{base}-{count}")
        };
        *count += 1;
        while anchors.contains(&slug) {
            slug = format!("{base}-{count}");
            *count += 1;
        }
        anchors.insert(slug);
    }

    anchors
}

fn atx_heading_text(line: &str) -> Option<&str> {
    let trimmed = line.trim_start_matches(' ');
    if line.len() - trimmed.len() > 3 {
        return None;
    }
    let level = trimmed.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&level) {
        return None;
    }
    let rest = &trimmed[level..];
    if rest.is_empty() {
        return Some("");
    }
    (rest.starts_with(' ') || rest.starts_with('\t')).then(|| rest.trim_start_matches([' ', '\t']))
}

fn strip_closing_hashes(heading: &str) -> &str {
    let stripped = heading.trim_end_matches('#');
    if stripped.len() == heading.len() {
        return heading;
    }
    if stripped.is_empty() {
        return "";
    }
    if stripped.ends_with([' ', '\t']) {
        stripped.trim_end()
    } else {
        heading
    }
}

fn unwrap_markdown_links(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            let next = text[i..].chars().nth(1);
            let step = 1 + next.map_or(0, char::len_utf8);
            out.push_str(&text[i..i + step]);
            i += step;
            continue;
        }
        if bytes[i] == b'`' {
            let end = skip_code_span(bytes, i);
            out.push_str(&text[i..end]);
            i = end;
            continue;
        }
        if bytes[i] == b'['
            && let Some(close_bracket) = find_closing_bracket(bytes, i + 1)
            && bytes.get(close_bracket + 1) == Some(&b'(')
            && let Some((_, _, close_paren)) = parse_destination(bytes, close_bracket + 2)
        {
            out.push_str(&unwrap_markdown_links(&text[i + 1..close_bracket]));
            i = close_paren + 1;
            continue;
        }
        let ch = text[i..].chars().next().expect("valid char boundary");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Parses a Markdown reference-style link definition (`[label]: dest`).
/// Returns `true` when the line is a definition so inline scanning does not
/// also treat it as ordinary text.
fn scan_reference_definition(
    line: &str,
    line_no: usize,
    line_offset: usize,
    out: &mut Vec<RelativeLink>,
) -> bool {
    let trimmed = line.trim_start_matches(' ');
    let indent = line.len() - trimmed.len();
    if indent > 3 || !trimmed.starts_with('[') {
        return false;
    }
    let bytes = line.as_bytes();
    let Some(close_bracket) = find_closing_bracket(bytes, indent + 1) else {
        return false;
    };
    if bytes.get(close_bracket + 1) != Some(&b':') {
        return false;
    }
    let mut i = close_bracket + 2;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if i >= bytes.len() {
        return true;
    }
    let (dest_start, dest_end) = if bytes[i] == b'<' {
        let start = i;
        i += 1;
        while i < bytes.len() && bytes[i] != b'>' {
            if bytes[i] == b'\\' {
                i += 2;
            } else {
                i += 1;
            }
        }
        if i >= bytes.len() {
            return true;
        }
        (start, i + 1)
    } else {
        let start = i;
        while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        (start, i)
    };
    let target = &line[dest_start..dest_end];
    if let Some(path) = local_path_part(target) {
        out.push(RelativeLink {
            line: line_no,
            span: (line_offset + dest_start)..(line_offset + dest_end),
            target: target.to_string(),
            path: path.to_string(),
        });
    }
    true
}

fn opening_fence(line: &str) -> Option<(u8, usize)> {
    let trimmed = line.trim_start_matches(' ');
    let indent = line.len() - trimmed.len();
    if indent > 3 {
        return None;
    }
    let first = *trimmed.as_bytes().first()?;
    if first != b'`' && first != b'~' {
        return None;
    }
    let count = trimmed.bytes().take_while(|&b| b == first).count();
    if count < 3 {
        return None;
    }
    if first == b'`' && trimmed[count..].contains('`') {
        return None;
    }
    Some((first, count))
}

fn is_closing_fence(line: &str, fence_char: u8, min_len: usize) -> bool {
    let trimmed = line.trim_start_matches(' ');
    let indent = line.len() - trimmed.len();
    if indent > 3 {
        return false;
    }
    let count = trimmed.bytes().take_while(|&b| b == fence_char).count();
    count >= min_len && trimmed[count..].trim().is_empty()
}

fn skip_code_span(bytes: &[u8], i: usize) -> usize {
    let ticks = bytes[i..].iter().take_while(|&&b| b == b'`').count();
    let after_open = i + ticks;
    let mut j = after_open;
    while j < bytes.len() {
        if bytes[j] == b'`' {
            let run = bytes[j..].iter().take_while(|&&b| b == b'`').count();
            j += run;
            if run == ticks {
                return j;
            }
        } else {
            j += 1;
        }
    }
    after_open
}

fn scan_line_links(line: &str, line_no: usize, line_offset: usize, out: &mut Vec<RelativeLink>) {
    let bytes = line.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        match bytes[i] {
            b'\\' => {
                i = (i + 2).min(bytes.len());
            }
            b'`' => {
                i = skip_code_span(bytes, i);
            }
            b'[' => {
                let Some(close_bracket) = find_closing_bracket(bytes, i + 1) else {
                    i += 1;
                    continue;
                };
                if bytes.get(close_bracket + 1) != Some(&b'(') {
                    i += 1;
                    continue;
                }
                let Some((dest_start, dest_end, close_paren)) =
                    parse_destination(bytes, close_bracket + 2)
                else {
                    i += 1;
                    continue;
                };
                // Also scan inside the link label (e.g. `[![alt](img.png)](target.md)`).
                scan_line_links(
                    &line[i + 1..close_bracket],
                    line_no,
                    line_offset + i + 1,
                    out,
                );
                let target = &line[dest_start..dest_end];
                if let Some(path) = local_path_part(target) {
                    out.push(RelativeLink {
                        line: line_no,
                        span: (line_offset + dest_start)..(line_offset + dest_end),
                        target: target.to_string(),
                        path: path.to_string(),
                    });
                }
                i = close_paren + 1;
            }
            _ => i += 1,
        }
    }
}

fn find_closing_bracket(bytes: &[u8], mut i: usize) -> Option<usize> {
    let mut depth = 1usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'`' => i = skip_code_span(bytes, i),
            b'[' => {
                depth += 1;
                i += 1;
            }
            b']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    None
}

/// Parses the destination inside `(...)`, returning `(dest_start, dest_end, close_paren)`.
fn parse_destination(bytes: &[u8], mut i: usize) -> Option<(usize, usize, usize)> {
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if i >= bytes.len() {
        return None;
    }

    if bytes[i] == b'<' {
        let start = i;
        i += 1;
        while i < bytes.len() && bytes[i] != b'>' {
            if bytes[i] == b'\\' {
                i += 2;
            } else {
                i += 1;
            }
        }
        if i >= bytes.len() {
            return None;
        }
        let end = i + 1;
        i = end;
        while i < bytes.len() {
            match bytes[i] {
                b'\\' => i += 2,
                b')' => return Some((start, end, i)),
                _ => i += 1,
            }
        }
        return None;
    }

    let start = i;
    let mut paren_depth = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'(' => {
                paren_depth += 1;
                i += 1;
            }
            b')' => {
                if paren_depth == 0 {
                    return Some((start, i, i));
                }
                paren_depth -= 1;
                i += 1;
            }
            b if b.is_ascii_whitespace() => {
                let end = i;
                while i < bytes.len() {
                    match bytes[i] {
                        b'\\' => i += 2,
                        b')' => return Some((start, end, i)),
                        _ => i += 1,
                    }
                }
                return None;
            }
            _ => i += 1,
        }
    }
    None
}

/// Returns the relative path portion of a local link destination (empty for
/// same-file `#fragment` links), or `None` for external URLs and `<url>`
/// template placeholders.
fn local_path_part(target: &str) -> Option<&str> {
    if target.is_empty() || target == "<url>" {
        return None;
    }
    let unwrapped = target
        .strip_prefix('<')
        .and_then(|s| s.strip_suffix('>'))
        .unwrap_or(target);
    if unwrapped.is_empty()
        || unwrapped == "#"
        || unwrapped.starts_with("http://")
        || unwrapped.starts_with("https://")
        || unwrapped.starts_with("mailto:")
    {
        return None;
    }
    if unwrapped.starts_with('#') {
        return Some("");
    }
    let path = unwrapped.split(['#', '?']).next().unwrap_or("");
    if path.is_empty() { None } else { Some(path) }
}

/// Lexically resolves `rel_target` relative to `base_file`'s parent directory
/// without touching the filesystem.
pub fn resolve(base_file: &Path, rel_target: &str) -> PathBuf {
    let base_dir = base_file.parent().unwrap_or_else(|| Path::new(""));
    normalize(&base_dir.join(rel_target))
}

/// Lexically collapses `.` and `..` components so paths can be compared even
/// when targets do not exist on disk.
pub fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => match out.components().next_back() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                Some(Component::RootDir | Component::Prefix(_)) => {}
                None | Some(Component::ParentDir | Component::CurDir) => {
                    out.push(component.as_os_str());
                }
            },
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Formats `path` relative to `root` with forward slashes for stable diagnostics.
pub fn rel_display(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .display()
        .to_string()
        .replace('\\', "/")
}

/// Returns every Markdown file under `root` (skipping build/vendored dirs).
pub fn markdown_files(root: &Path) -> Vec<PathBuf> {
    crate::text_files(root)
        .into_iter()
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("md"))
        .collect()
}

/// Checks every relative Markdown link across `root` and returns descriptions
/// of links whose target path does not exist.
#[cfg(test)]
pub fn broken_relative_links(root: &Path) -> Vec<String> {
    let mut broken = Vec::new();
    for file in markdown_files(root) {
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        let rel_file = rel_display(root, &file);
        for link in relative_links(&text) {
            if INSTALL_TIME_LINKS
                .iter()
                .any(|&(f, t)| f == rel_file && t == link.path)
            {
                continue;
            }
            let resolved = resolve(&file, &link.path);
            if !resolved.exists() {
                broken.push(format!(
                    "{rel_file}:{}: `{}` -> missing `{}`",
                    link.line,
                    link.target,
                    rel_display(root, &resolved)
                ));
            }
        }
    }
    broken
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skips_code_fences_inline_code_external_and_anchors() {
        let md = "\
See [ok](docs/guide.md#intro) and [titled](a.md \"title\").
Ignore [web](https://example.com), [mail](mailto:a@b), [sec](#local), [tpl](<url>).
Ignore `[inline](missing.md)` and escaped \\[not](missing.md).
```markdown
[fenced](missing.md)
```
~~~
[tilde-fenced](missing.md)
~~~
Nested [`arr[0]`](real.md) still matches.
";
        let found: Vec<(usize, String, String)> = relative_links(md)
            .into_iter()
            .map(|l| (l.line, l.target, l.path))
            .collect();
        assert_eq!(
            found,
            vec![
                (1, "docs/guide.md#intro".into(), "docs/guide.md".into()),
                (1, "a.md".into(), "a.md".into()),
                (10, "real.md".into(), "real.md".into()),
            ]
        );
    }

    #[test]
    fn scans_reference_defs_nested_images_bracketed_links_and_unclosed_backticks() {
        let md = "\
Unclosed `tick before [after](one.md).
Bracketed [note: see [inner](two.md)].
Linked image [![alt](img.png)](three.md).
[ref]: docs/four.md#sec
";
        let found: Vec<(usize, String, String)> = relative_links(md)
            .into_iter()
            .map(|l| (l.line, l.target, l.path))
            .collect();
        assert_eq!(
            found,
            vec![
                (1, "one.md".into(), "one.md".into()),
                (2, "two.md".into(), "two.md".into()),
                (3, "img.png".into(), "img.png".into()),
                (3, "three.md".into(), "three.md".into()),
                (4, "docs/four.md#sec".into(), "docs/four.md".into()),
            ]
        );
    }

    #[test]
    fn normalize_preserves_leading_parent_dirs_and_clamps_at_root() {
        assert_eq!(
            normalize(Path::new("../../docs/a.md")),
            PathBuf::from("../../docs/a.md")
        );
        assert_eq!(
            normalize(Path::new("/a/../../b.md")),
            PathBuf::from("/b.md")
        );
        assert_eq!(
            normalize(Path::new("docs/api-migrations/../TROUBLESHOOTING.md")),
            PathBuf::from("docs/TROUBLESHOOTING.md")
        );
    }

    #[test]
    fn broken_relative_links_reports_missing_target() {
        let dir = std::env::temp_dir().join(format!(
            "copperpour-xtask-broken-links-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("ok.md"), "# Ok\n").unwrap();
        std::fs::write(
            dir.join("README.md"),
            "Good [ok](ok.md) and bad [gone](missing.md#sec).\n",
        )
        .unwrap();

        let broken = broken_relative_links(&dir);
        assert_eq!(broken.len(), 1, "{broken:?}");
        assert!(broken[0].contains("README.md:1"), "{broken:?}");
        assert!(broken[0].contains("missing.md#sec"), "{broken:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn all_local_links_keeps_same_file_fragments() {
        let md = "See [sec](#my-section), [ang](<#other>), [empty](#), and [ext](https://x.com#y).\n\
                  And [file](doc.md#part).\n";
        let links = all_local_links(md);
        let found: Vec<(String, String, Option<&str>)> = links
            .iter()
            .map(|l| (l.target.clone(), l.path.clone(), l.fragment()))
            .collect();
        assert_eq!(
            found,
            vec![
                ("#my-section".into(), "".into(), Some("my-section")),
                ("<#other>".into(), "".into(), Some("other")),
                ("doc.md#part".into(), "doc.md".into(), Some("part")),
            ]
        );
    }

    #[test]
    fn github_slug_and_heading_anchors_match_github_rules() {
        assert_eq!(
            github_slug(
                "`calls.jsonl` honors `COPPERPOUR_STATE_DIR` and rotates at 10 MiB (patch release)"
            ),
            "callsjsonl-honors-copperpour_state_dir-and-rotates-at-10-mib-patch-release"
        );
        assert_eq!(
            github_slug(
                "`open_schematic_viewer` uses the browser service; standalone Tauri viewer deprecated (minor release)"
            ),
            "open_schematic_viewer-uses-the-browser-service-standalone-tauri-viewer-deprecated-minor-release"
        );
        assert_eq!(github_slug("See [guide](docs/guide.md) ##"), "see-guide");
        assert_eq!(github_slug("Handle `[a](b)` syntax"), "handle-ab-syntax");
        assert_eq!(github_slug("Literal \\[a](b)"), "literal-ab");
        assert_eq!(github_slug("Use C#"), "use-c");
        let md =
            "# Title\n\n## Repeated\n\n```md\n## Ignored\n```\n\n## Repeated\n\n## Repeated 1\n";
        let anchors = heading_anchors(md);
        assert!(anchors.contains("title"));
        assert!(anchors.contains("repeated"));
        assert!(anchors.contains("repeated-1"));
        assert!(anchors.contains("repeated-1-1"));
        assert!(!anchors.contains("ignored"));
    }

    #[test]
    fn all_relative_markdown_links_resolve() {
        let broken = broken_relative_links(&crate::repo_root());
        assert!(
            broken.is_empty(),
            "repository Markdown files contain broken relative links:\n  {}",
            broken.join("\n  ")
        );
    }
}
