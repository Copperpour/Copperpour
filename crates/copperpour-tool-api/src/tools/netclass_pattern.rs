//! Pure netclass wildcard/regex matching and reference-prefix helpers shared
//! by schematic transfer/readability and PCB placement tools.

use std::collections::BTreeMap;

/// Match `name` against KiCad's `*` / `?` wildcard pattern (case-sensitive).
pub fn wildcard_matches(pattern: &str, name: &str) -> bool {
    let pat: Vec<char> = pattern.chars().collect();
    let txt: Vec<char> = name.chars().collect();
    let (mut p, mut t) = (0usize, 0usize);
    let (mut star, mut retry) = (None, 0usize);

    while t < txt.len() {
        // A `*` in the pattern is a wildcard even where the name has a `*`.
        if p < pat.len() && pat[p] == '*' {
            star = Some(p);
            retry = t;
            p += 1;
        } else if p < pat.len() && (pat[p] == '?' || pat[p] == txt[t]) {
            p += 1;
            t += 1;
        } else if let Some(s) = star {
            p = s + 1;
            retry += 1;
            t = retry;
        } else {
            return false;
        }
    }
    while p < pat.len() && pat[p] == '*' {
        p += 1;
    }
    p == pat.len()
}

/// A netclass pattern from the project file, matched as KiCad matches it:
/// against the whole net name, case-sensitively, as a wildcard pattern or as
/// a regular expression, whichever names the net. `A.B` therefore names
/// `AxB`, and `+3V3`, no valid expression, still names `+3V3`.
///
/// Measured against pcbnew 10.0.7; the fixture
/// `placement_overview_kicad10` records the patterns. Two kinds of pattern
/// are matched as wildcards only, where KiCad may name more nets: one with a
/// brace, which KiCad reads as a repeat count only in some positions, and
/// one the `regex` crate does not accept, such as look-around or `\Q...\E`.
/// One that repeats a repeat, such as `D???` or `GND?*`, is no expression to
/// KiCad, though the `regex` crate accepts it: a wildcard pattern only.
pub struct NetclassPattern {
    wildcard: String,
    pub expression: Option<regex::Regex>,
}

impl NetclassPattern {
    pub fn new(pattern: &str) -> Self {
        let expression = (!pattern.contains(['{', '}']) && !repeats_a_repeat(pattern))
            .then(|| regex::Regex::new(&format!("^(?:{pattern})$")).ok())
            .flatten();
        Self {
            wildcard: pattern.to_string(),
            expression,
        }
    }

    pub fn names(&self, net: &str) -> bool {
        wildcard_matches(&self.wildcard, net)
            || self.expression.as_ref().is_some_and(|e| e.is_match(net))
    }
}

/// Whether a repeat (`*`, `+`, `?`) follows a whole one: `*?` and `*+` are one
/// repeat, while `**`, `???` and `?*` are two. KiCad compiles a pattern with
/// wxWidgets' regex, which refuses those and leaves the pattern its wildcard
/// reading (`EDA_COMBINED_MATCHER::AddMatcher`, `common/eda_pattern_match.cpp`).
fn repeats_a_repeat(pattern: &str) -> bool {
    let mut chars = pattern.chars().peekable();
    // How much of a repeat has just been read: nothing, its sign, all it can have.
    let mut read = 0;
    while let Some(c) = chars.next() {
        read = match c {
            '*' | '+' | '?' if read == 0 => 1,
            '+' | '?' if read == 1 => 2,
            '*' | '+' | '?' => return true,
            _ => 0,
        };
        match c {
            '\\' => drop(chars.next()),
            '[' => {
                // A bracket that comes first stands for itself.
                chars.next_if_eq(&'^');
                let mut first = true;
                while let Some(c) = chars.next() {
                    match c {
                        ']' if !first => break,
                        '\\' => drop(chars.next()),
                        _ => {}
                    }
                    first = false;
                }
            }
            _ => {}
        }
    }
    false
}

/// For mutation preflight, a wildcard-only approximation is not evidence.
/// A pattern that repeats a repeat is a wildcard to KiCad too, so it is.
pub fn check_netclass_rename_pattern(
    pattern: &str,
    mapping: &BTreeMap<String, String>,
) -> anyhow::Result<()> {
    if mapping
        .iter()
        .all(|(old, new)| wildcard_matches(pattern, old) && wildcard_matches(pattern, new))
    {
        return Ok(());
    }
    // KiCad adds an end anchor only when the pattern does not end in '$'.
    // An escaped final '$' can therefore match a prefix there. Use only
    // simple regex atoms here rather than assuming wxRegEx and Rust agree.
    let supported = pattern
        .bytes()
        .all(|c| c.is_ascii_alphanumeric() || b" /_-:~#=%@.,+*?^$".contains(&c))
        && mapping
            .iter()
            .all(|(old, new)| !old.contains(['\r', '\n']) && !new.contains(['\r', '\n']));
    let matcher = NetclassPattern::new(pattern);
    anyhow::ensure!(
        (matcher.expression.is_some() || repeats_a_repeat(pattern)) && supported,
        "Cannot prove a net rename preserves unsupported netclass pattern {pattern:?}"
    );
    for (old, new) in mapping {
        anyhow::ensure!(
            matcher.names(old) == matcher.names(new),
            "Renaming {old:?} to {new:?} changes the match of netclass pattern {pattern:?}"
        );
    }
    Ok(())
}

/// Leading ASCII alphabetic reference designator prefix (`"R12"` -> `"R"`).
pub fn ref_prefix(reference: &str) -> &str {
    let end = reference
        .find(|c: char| !c.is_ascii_alphabetic())
        .unwrap_or(reference.len());
    &reference[..end]
}

/// KiCad 10.0.8 DRC_ENGINE::MatchDpSuffix skips digits and underscores
/// after the polarity marker. Keep the peer identity and polarity, not
/// the spelling of its name.
pub fn pcb_diff_pair_peer(name: &str) -> Option<(bool, String)> {
    let tail = name.trim_end_matches(|c: char| c.is_ascii_digit() || c == '_');
    let marker = tail.chars().next_back()?;
    let (positive, opposite) = match marker {
        '+' => (true, '-'),
        '-' => (false, '+'),
        'P' => (true, 'N'),
        'N' => (false, 'P'),
        _ => return None,
    };
    let prefix = &tail[..tail.len() - 1];
    Some((
        positive,
        format!("{prefix}{opposite}{}", &name[tail.len()..]),
    ))
}

#[cfg(test)]
mod tests {
    use super::{NetclassPattern, check_netclass_rename_pattern, wildcard_matches};
    use std::collections::BTreeMap;

    /// Each row is a pattern and the nets KiCad 10.0.8 puts in its netclass,
    /// out of the nets below: `A.hasNetclass` in a custom rule, by
    /// `kicad-cli pcb drc`.
    #[test]
    fn a_pattern_that_repeats_a_repeat_is_a_wildcard_only() {
        const NETS: [&str; 13] = [
            "GN", "GND", "GND1", "D", "DD", "DDD", "DAB", "DABC", "Dx", "D*", "*", "*?*", "DDx",
        ];
        const D: [&str; 8] = ["D", "DD", "DDD", "DAB", "DABC", "Dx", "D*", "DDx"];
        let kicad: [(&str, &[&str]); 20] = [
            ("GND?*", &["GND1"]),
            ("D???", &["DABC"]),
            ("D**", &D),
            ("D+*", &[]),
            ("D?*", &["DD", "DDD", "DAB", "DABC", "Dx", "D*", "DDx"]),
            ("[*?]+*", &[]),
            ("D+++", &[]),
            ("D??", &["D", "DDD", "DAB", "DDx"]),
            ("D*?", &D),
            ("D++", &["D", "DD", "DDD"]),
            ("D*+", &["D", "DD", "DDD"]),
            ("D+?", &["D", "DD", "DDD"]),
            ("[*?]+", &["*", "*?*"]),
            ("[?*]+", &["*", "*?*"]),
            (r"D\*?", &["D", "D*"]),
            ("(D)??", &["D"]),
            (r"D\**", &["D", "D*"]),
            ("[]?*]+", &["*", "*?*"]),
            (
                "[^]?*]+",
                &[
                    "GN", "GND", "GND1", "D", "DD", "DDD", "DAB", "DABC", "Dx", "DDx",
                ],
            ),
            (r"[\]?*]+", &["*", "*?*"]),
        ];
        for (pattern, expected) in kicad {
            let matcher = NetclassPattern::new(pattern);
            let named: Vec<&str> = NETS.into_iter().filter(|n| matcher.names(n)).collect();
            let expected: Vec<&str> = NETS.into_iter().filter(|n| expected.contains(n)).collect();
            assert_eq!(named, expected, "pattern {pattern}");
        }
    }

    #[test]
    fn a_rename_is_judged_by_the_wildcard_of_a_pattern_that_repeats_a_repeat() {
        let rename = |old: &str, new: &str| {
            let mapping = BTreeMap::from([(old.to_string(), new.to_string())]);
            check_netclass_rename_pattern("GND?*", &mapping)
        };
        assert!(rename("/a/SIG", "/b/SIG").is_ok());
        let changed = rename("GND", "GND1").unwrap_err().to_string();
        assert!(changed.contains("changes the match"), "{changed}");
    }

    #[test]
    fn a_star_matches_a_name_that_contains_a_star() {
        assert!(wildcard_matches("CS*", "CS*_FLASH"));
        assert!(wildcard_matches("*?", "*"));
        assert!(wildcard_matches("*B", "*AB"));
    }
}
