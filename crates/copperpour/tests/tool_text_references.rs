//! Tool responses tell the caller which tool to use next, in string literals
//! that nothing compiles against the registry. `estimate_cost` told callers to
//! "use generate_bom with supply chain data" for a tool that has never existed
//! (#92). `asset_references.rs` checks the bundled skills for the same class;
//! this checks the server's own text.

use copperpour_core::router::{ToolRouter, meta_tools, registry};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Words after which the next `snake_case` word is meant as a tool to call.
const TRIGGERS: &[&str] = &[
    "use", "run", "call", "try", "invoke", "via", "with", "then", "first",
];

/// Words that follow a trigger in tool text but are not tools: vocabulary
/// and values, not parameters, which come from the schemas.
const NOT_TOOLS: &[&str] = &[
    // A property of each `set_board_stackup` layer, nested below the
    // top-level properties this check reads.
    "thickness_mm",
    // An `ipc_failure.kind` value of `check_kicad_ui`.
    "timed_out",
    // A property of `set_footprint_graphics` `selector` and `get_footprint_info` graphics,
    // nested below the top-level properties this check reads.
    "item_id",
];

/// Every file with extension `ext` under `dirs`, sorted.
fn files_under(dirs: Vec<PathBuf>, ext: &str) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut stack = dirs;
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|found| found == ext) {
                files.push(path);
            }
        }
    }
    files.sort();
    assert!(!files.is_empty(), "no .{ext} files found to check");
    files
}

fn source_files() -> Vec<PathBuf> {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let dirs = [
        "copperpour-core/src",
        "copperpour-tool-api/src",
        "copperpour-tools-library/src",
        "copperpour-routing/src",
        "copperpour-tools-schematic/src",
        "copperpour-tools-pcb/src",
        "copperpour-tools-fab/src",
        "copperpour-tools-design/src",
    ];
    files_under(dirs.map(|dir| crates.join(dir)).into(), "rs")
}

/// The contents of the string literals on a line, split at unescaped quotes.
fn string_literals(line: &str) -> Vec<String> {
    let mut literals = Vec::new();
    let mut current = None::<String>;
    let mut escaped = false;
    for ch in line.chars() {
        match (&mut current, ch) {
            (Some(text), _) if escaped => {
                text.push(ch);
                escaped = false;
            }
            (Some(_), '\\') => escaped = true,
            (Some(text), '"') => {
                literals.push(std::mem::take(text));
                current = None;
            }
            (Some(text), _) => text.push(ch),
            (None, '"') => current = Some(String::new()),
            (None, _) => {}
        }
    }
    literals
}

/// The lines of `source` to check, with their 0-based numbers: every line
/// except comments and the items gated by `#[cfg(test)]`, whose strings are
/// fixtures.
///
/// A gated item ends at its first line indented no deeper than the attribute,
/// unless that line closes the item (`}`). Production code often follows a
/// `#[cfg(test)]` item, so the scan must not stop there. If a line inside the
/// item is less indented, such as a raw string's content, the skip ends early
/// and the rest of the item is scanned: a false alarm, never a missed file.
fn scanned_lines(source: &str) -> Vec<(usize, &str)> {
    fn indent(line: &str) -> usize {
        line.len() - line.trim_start().len()
    }
    let mut lines = Vec::new();
    // While skipping: the attribute's indent, and whether the gated item's
    // first line (after any further attributes) has been seen.
    let mut skip: Option<(usize, bool)> = None;
    for (lineno, line) in source.lines().enumerate() {
        let trimmed = line.trim_start();
        if let Some((depth, started)) = skip {
            if trimmed.is_empty() || indent(line) > depth {
                continue;
            }
            if !started {
                let header = trimmed.starts_with("#[") || trimmed.starts_with("///");
                skip = Some((depth, !header));
                continue;
            }
            skip = None;
            if trimmed.starts_with('}') {
                continue;
            }
        }
        if let Some(rest) = trimmed.strip_prefix("#[cfg(test)]") {
            skip = Some((indent(line), !rest.trim().is_empty()));
            continue;
        }
        if !trimmed.starts_with("//") {
            lines.push((lineno, line));
        }
    }
    lines
}

/// `snake_case` words with at least two parts that directly follow a trigger
/// word, with any backticks around them removed.
fn tool_like_words_after_triggers(text: &str) -> Vec<String> {
    let words: Vec<&str> = text.split_whitespace().collect();
    words
        .windows(2)
        .filter(|pair| {
            let trigger = pair[0].trim_matches(|c: char| !c.is_ascii_alphabetic());
            TRIGGERS.contains(&trigger.to_ascii_lowercase().as_str())
        })
        .filter_map(|pair| {
            let word = pair[1].trim_matches(|c: char| !(c.is_ascii_alphanumeric() || c == '_'));
            let parts: Vec<&str> = word.split('_').collect();
            (word.starts_with(|c: char| c.is_ascii_lowercase())
                && parts.len() >= 2
                && parts.iter().all(|part| {
                    !part.is_empty()
                        && part
                            .chars()
                            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
                }))
            .then(|| word.to_string())
        })
        .collect()
}

#[test]
#[cfg_attr(
    not(all(feature = "jlcpcb", feature = "freerouting")),
    ignore = "the tool text names the default build's tools (#210)"
)]
fn tool_text_names_only_tools_that_exist() {
    let tools = registry::ALL_TOOLSETS
        .iter()
        .flat_map(|ts| registry::tools_for(ts.name).unwrap_or_default());
    let mut known: BTreeSet<String> = tools.clone().map(|d| d.name.to_string()).collect();
    known.extend(
        meta_tools::meta_tool_descriptions_for(true)
            .into_iter()
            .map(|d| d.name),
    );
    known.extend(
        ToolRouter::new()
            .all_toolsets()
            .iter()
            .map(|t| t.name.to_string()),
    );
    let parameters: BTreeSet<String> = tools
        .filter_map(|d| {
            d.input_schema
                .get("properties")
                .and_then(|p| p.as_object())
                .map(|o| o.keys().cloned().collect::<Vec<_>>())
        })
        .flatten()
        .collect();

    let mut phantom = Vec::new();
    for path in source_files() {
        let source = std::fs::read_to_string(&path).unwrap();
        for (lineno, line) in scanned_lines(&source) {
            for literal in string_literals(line) {
                for word in tool_like_words_after_triggers(&literal) {
                    if known.contains(&word)
                        || parameters.contains(&word)
                        || NOT_TOOLS.contains(&word.as_str())
                    {
                        continue;
                    }
                    phantom.push(format!(
                        "{}:{}: `{word}` reads like a tool but is in no toolset",
                        path.file_name().unwrap().to_string_lossy(),
                        lineno + 1
                    ));
                }
            }
        }
    }

    assert!(
        phantom.is_empty(),
        "tool text names tools that do not exist:\n  {}\n\n\
         Either the tool was renamed or removed, or the text invented it. If the \
         word is not a tool, add it to NOT_TOOLS.",
        phantom.join("\n  ")
    );
}

/// `(tool, toolset)` pairs written as "`tool` (`toolset`)", "tool (in the
/// toolset ...)" or "`tool` (from `toolset`)", which tell the caller what to
/// load. `text` is one string, so a pair may wrap over lines.
fn tools_with_a_toolset_in_parentheses(
    text: &str,
    is_toolset: impl Fn(&str) -> bool,
) -> Vec<(String, String)> {
    fn name(word: &str) -> &str {
        word.trim_matches(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
    }
    let words: Vec<&str> = text.split_whitespace().collect();
    words
        .windows(2)
        .enumerate()
        .filter(|(_, pair)| {
            // `"tool"), ("toolset"` in a list of tuples is not such a pair.
            let tool = pair[0].trim_end_matches('`');
            pair[1].starts_with('(') && tool.ends_with(|c: char| c.is_ascii_alphanumeric())
        })
        .filter_map(|(i, pair)| {
            let toolset = words[i + 1..]
                .iter()
                .map(|word| name(word))
                .find(|word| !["in", "from", "the", "toolset"].contains(word))?;
            is_toolset(toolset).then(|| (name(pair[0]).to_string(), toolset.to_string()))
        })
        .collect()
}

/// The scanned lines of a source as one text, without the `\` that continues a
/// string literal on the next line, so a pair may wrap there.
fn scanned_text(source: &str) -> String {
    let lines: Vec<&str> = scanned_lines(source)
        .into_iter()
        .map(|(_, line)| line.trim_end().trim_end_matches('\\'))
        .collect();
    lines.join("\n")
}

/// A toolset named in parentheses after a tool owns that tool. Otherwise the
/// caller loads the named toolset and still gets `toolset_not_loaded`, as the
/// `plan_zone_stitching` row did when `refill_zones` moved (#1765).
#[test]
#[cfg_attr(
    not(all(feature = "jlcpcb", feature = "freerouting")),
    ignore = "the tool text names the default build's tools (#210)"
)]
fn a_toolset_in_parentheses_after_a_tool_owns_it() {
    let router = ToolRouter::new();
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut docs = files_under(vec![crates.join("copperpour/assets")], "md");
    docs.push(crates.parent().unwrap().join("tool-directory.md"));
    let mut texts: Vec<(PathBuf, String)> = docs
        .into_iter()
        .map(|path| {
            let text = std::fs::read_to_string(&path).unwrap();
            (path, text)
        })
        .collect();
    for path in source_files() {
        let source = std::fs::read_to_string(&path).unwrap();
        texts.push((path, scanned_text(&source)));
    }

    let is_toolset = |word: &str| registry::ALL_TOOLSETS.iter().any(|ts| ts.name == word);
    let mut checked = BTreeSet::new();
    let mut wrong = Vec::new();
    for (path, text) in &texts {
        for (tool, toolset) in tools_with_a_toolset_in_parentheses(text, is_toolset) {
            let Some(owner) = router.find_toolset_for_tool(&tool) else {
                continue; // prose, not a tool name
            };
            checked.insert(path.extension().unwrap().to_owned());
            if owner != toolset {
                wrong.push(format!(
                    "{}: `{tool}` ({toolset}) lives in `{owner}`",
                    path.strip_prefix(crates).unwrap_or(path).display()
                ));
            }
        }
    }

    assert_eq!(checked.len(), 2, "no pair found in the docs or the sources");
    assert!(
        wrong.is_empty(),
        "text names the wrong toolset for a tool:\n  {}",
        wrong.join("\n  ")
    );
}

#[test]
fn the_scan_finds_a_toolset_in_parentheses() {
    let is_toolset = |word: &str| ["pcb_zones", "verification"].contains(&word);
    let pairs = |text| tools_with_a_toolset_in_parentheses(text, is_toolset);
    let expected = [("refill_zones".to_string(), "pcb_zones".to_string())];
    for text in [
        "then `refill_zones` (`pcb_zones`) and `run_drc`",
        "call refill_zones (in the pcb_zones toolset) first",
        "call `refill_zones` (from\n  `pcb_zones`)",
        "refill_zones (toolset pcb_zones)",
    ] {
        assert_eq!(pairs(text), expected, "{text}");
    }
    for text in [
        "`refill_zones` (needs `pcb_zones`)",
        r#"("pcb_zones", "refill_zones"), ("verification", "run_drc")"#,
    ] {
        assert!(pairs(text).is_empty(), "{text}");
    }

    let continued = r#"
        "call `refill_zones` \
         (`pcb_zones`) first",
"#;
    assert_eq!(pairs(&scanned_text(continued)), expected);
}

#[test]
fn the_scan_finds_a_phantom_in_a_string_literal() {
    let line = r#"        "Component costs are rough averages — use generate_bom for pricing","#;
    let literals = string_literals(line);
    assert_eq!(literals.len(), 1);
    assert_eq!(
        tool_like_words_after_triggers(&literals[0]),
        ["generate_bom"]
    );
    assert_eq!(
        tool_like_words_after_triggers("then call `export_bom`, then use the file"),
        ["export_bom"]
    );
    assert!(string_literals(r#"let x = 1; // use generate_bom"#).is_empty());
}

#[test]
fn the_scan_skips_only_the_items_gated_by_cfg_test() {
    let source = r#"fn before() -> &'static str { "use before_tool" }
#[cfg(test)] mod inline_tests;
fn after_inline() -> &'static str { "use after_inline" }
#[cfg(test)]
#[allow(dead_code)]
/// Doc.
mod tests {
    fn fixture() -> &'static str {
        "use test_fixture"
    }

    #[cfg(test)]
    fn nested() {}
}
fn after_mod() -> &'static str { "use after_mod" }
struct Flags {
    #[cfg(test)]
    test_field: bool,
    real_field: bool,
}
// use commented_out
fn last() -> &'static str { "use last_tool" }
"#;
    let scanned: Vec<&str> = scanned_lines(source)
        .into_iter()
        .map(|(_, line)| line.trim())
        .collect();
    assert_eq!(
        scanned,
        [
            r#"fn before() -> &'static str { "use before_tool" }"#,
            r#"fn after_inline() -> &'static str { "use after_inline" }"#,
            r#"fn after_mod() -> &'static str { "use after_mod" }"#,
            "struct Flags {",
            "real_field: bool,",
            "}",
            r#"fn last() -> &'static str { "use last_tool" }"#,
        ]
    );
}
