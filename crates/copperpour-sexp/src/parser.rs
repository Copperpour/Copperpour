//! nom-based S-expression parser for KiCAD files.
//!
//! Produces a lightweight `SexpNode` tree used for **reading** data only.
//! All writes are done as targeted text edits (see `writer.rs`).

use crate::SexpError;
use nom::{
    branch::alt,
    bytes::complete::{escaped, take_while1},
    character::complete::{char, multispace0, none_of},
    combinator::{cut, map, recognize},
    multi::many0,
    sequence::{preceded, terminated},
    IResult, Parser,
};

// ─── AST ─────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq)]
pub enum SexpNode {
    /// A bare atom (identifier, number, uuid, etc.)
    Atom(String),
    /// A double-quoted string
    Str(String),
    /// A list: `(head child child ...)`
    List(Vec<SexpNode>),
}

impl SexpNode {
    /// Return the string value if this is an Atom or Str.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            SexpNode::Atom(s) | SexpNode::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    /// Return the children if this is a List.
    pub fn children(&self) -> Option<&[SexpNode]> {
        match self {
            SexpNode::List(v) => Some(v),
            _ => None,
        }
    }

    /// Return the head (first child) of a List, if any.
    pub fn head(&self) -> Option<&str> {
        self.children()?.first()?.as_str()
    }

    /// Find the first direct child List whose head matches `tag`.
    pub fn find(&self, tag: &str) -> Option<&SexpNode> {
        self.children()?.iter().find(|n| n.head() == Some(tag))
    }

    /// Collect all direct child Lists whose head matches `tag`.
    pub fn find_all(&self, tag: &str) -> Vec<&SexpNode> {
        self.children()
            .unwrap_or(&[])
            .iter()
            .filter(|n| n.head() == Some(tag))
            .collect()
    }

    /// Get the n-th child (0-indexed).
    pub fn get(&self, n: usize) -> Option<&SexpNode> {
        self.children()?.get(n)
    }

    /// Parse the n-th child as f64.
    pub fn get_f64(&self, n: usize) -> Option<f64> {
        self.get(n)?.as_str()?.parse().ok()
    }

    /// Convenience: find a child by tag and return its 1st data child as str.
    pub fn find_str(&self, tag: &str) -> Option<&str> {
        self.find(tag)?.get(1)?.as_str()
    }

    /// Convenience: find a child by tag and return its 1st data child as f64.
    pub fn find_f64(&self, tag: &str) -> Option<f64> {
        self.find(tag)?.get(1)?.as_str()?.parse().ok()
    }

    /// The value of the first direct `(property "name" "value" …)` child
    /// named `name`.
    pub fn property_value(&self, name: &str) -> Option<&str> {
        self.find_all("property")
            .into_iter()
            .find(|property| property.get(1).and_then(SexpNode::as_str) == Some(name))?
            .get(2)?
            .as_str()
    }

    /// `(tag x y …)` as a finite coordinate pair, or `None` when either is
    /// missing, not a number or not finite.
    pub fn finite_pair(&self) -> Option<(f64, f64)> {
        let (x, y) = (self.get_f64(1)?, self.get_f64(2)?);
        (x.is_finite() && y.is_finite()).then_some((x, y))
    }
}

// ─── Parser ───────────────────────────────────────────────────────────────────

const MAX_PARSE_ERROR_EXCERPT_CHARS: usize = 160;

/// The deepest list nesting [`parse_sexp`] reads; a list one level deeper
/// is a [`SexpError::Parse`] at its `(` (#1291).
///
/// The parser recurses once per level, and Rust aborts the process on a stack
/// overflow instead of returning an error: on `main` in a debug build a
/// 1 MiB stack (a Windows main thread) gave out after about 1,500 levels.
/// KiCad 10.0's own files nest at most 9 deep, so 256 leaves room for any
/// real file and stays well inside that stack, for the parse and for the
/// code that walks the tree afterwards (`Clone`, `PartialEq` and `Drop` on
/// [`SexpNode`] recurse too).
pub const MAX_NESTING_DEPTH: usize = 256;

/// The error code that marks a list nested past [`MAX_NESTING_DEPTH`]: no
/// other parser here produces it, so [`format_nom_error`] can name it.
const TOO_DEEP: nom::error::ErrorKind = nom::error::ErrorKind::TooLarge;

/// Format a UTF-8-safe, single-line prefix of `input` whose escaped length is
/// at most `max_chars` characters (plus a trailing `…` when truncated).
fn bounded_input_excerpt(input: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut count = 0usize;
    let mut truncated = false;
    for ch in input.chars() {
        let escaped_len = ch.escape_debug().count();
        if count + escaped_len > max_chars {
            truncated = true;
            break;
        }
        out.extend(ch.escape_debug());
        count += escaped_len;
    }
    if truncated {
        out.push('…');
    }
    out
}

fn format_nom_error(input: &str, err: nom::Err<nom::error::Error<&str>>) -> SexpError {
    let (label, e) = match err {
        nom::Err::Error(e) => ("Parsing Error", e),
        nom::Err::Failure(e) => ("Parsing Failure", e),
        nom::Err::Incomplete(needed) => {
            return SexpError::Parse {
                offset: input.len(),
                message: format!("Parsing Incomplete: {needed:?}"),
            };
        }
    };
    let offset = input.len().saturating_sub(e.input.len());
    let message = if e.code == TOO_DEEP {
        format!("lists nested deeper than {MAX_NESTING_DEPTH} levels")
    } else if e.input.is_empty() {
        format!("{label}: {:?} at end of input", e.code)
    } else {
        let excerpt = bounded_input_excerpt(e.input, MAX_PARSE_ERROR_EXCERPT_CHARS);
        format!("{label}: {:?} near \"{excerpt}\"", e.code)
    };
    SexpError::Parse { offset, message }
}

/// Parse a full KiCAD S-expression document into a `SexpNode::List`.
///
/// Lists nested deeper than [`MAX_NESTING_DEPTH`] are a
/// [`SexpError::Parse`], in the first top-level node and in any after it.
pub fn parse_sexp(input: &str) -> Result<SexpNode, SexpError> {
    match sexp(input, 0) {
        Ok(("", node)) => Ok(node),
        Ok((rest, node)) => {
            // Some remaining input is acceptable (e.g. trailing whitespace)
            if rest.trim().is_empty() {
                Ok(node)
            } else {
                // Multiple top-level nodes — wrap in implicit List.
                // `remaining` stays a suffix of `input`, so an error's offset
                // is right. `trim_start` as well as `sexp`'s own skip: `sexp`
                // skips ASCII whitespace only, and a node after other
                // whitespace was read before.
                let mut nodes = vec![node];
                let mut remaining = rest;
                while !remaining.trim().is_empty() {
                    match sexp(remaining.trim_start(), 0) {
                        Ok((r, n)) => {
                            nodes.push(n);
                            remaining = r;
                        }
                        Err(nom::Err::Failure(e)) if e.code == TOO_DEEP => {
                            return Err(format_nom_error(input, nom::Err::Failure(e)));
                        }
                        Err(_) => break,
                    }
                }
                Ok(SexpNode::List(nodes))
            }
        }
        Err(e) => Err(format_nom_error(input, e)),
    }
}

/// One node, inside `depth` enclosing lists.
fn sexp(input: &str, depth: usize) -> IResult<&str, SexpNode> {
    preceded(
        multispace0,
        alt((
            |input| parse_list(input, depth),
            parse_quoted_string,
            parse_atom,
        )),
    )
    .parse(input)
}

/// A list inside `depth` enclosing lists. Past [`MAX_NESTING_DEPTH`] it is a
/// failure at its `(` before anything in it is read, so the recursion stops
/// there; a failure, not an error, so `alt` does not try another reading.
fn parse_list(input: &str, depth: usize) -> IResult<&str, SexpNode> {
    if depth >= MAX_NESTING_DEPTH && input.starts_with('(') {
        return Err(nom::Err::Failure(nom::error::Error::new(input, TOO_DEEP)));
    }
    map(
        preceded(
            char('('),
            cut(terminated(
                many0(|input| sexp(input, depth + 1)),
                preceded(multispace0, char(')')),
            )),
        ),
        SexpNode::List,
    )
    .parse(input)
}

fn parse_quoted_string(input: &str) -> IResult<&str, SexpNode> {
    // Handle empty strings "" as a special case, then fall back to escaped content.
    let (input, _) = char('"').parse(input)?;
    if let Ok((rest, _)) = char::<&str, nom::error::Error<&str>>('"').parse(input) {
        return Ok((rest, SexpNode::Str(String::new())));
    }
    let (input, content) = recognize(escaped(
        none_of("\\\""),
        '\\',
        nom::character::complete::anychar,
    ))
    .parse(input)?;
    let (input, _) = char('"').parse(input)?;
    Ok((input, SexpNode::Str(unescape(content))))
}

fn parse_atom(input: &str) -> IResult<&str, SexpNode> {
    map(
        take_while1(|c: char| !c.is_whitespace() && c != '(' && c != ')' && c != '"'),
        |s: &str| SexpNode::Atom(s.to_string()),
    )
    .parse(input)
}

/// Decode the escape sequences KiCad writes inside quoted strings.
///
/// Must be a single left-to-right pass. Chained `replace` calls collapse
/// backslashes *last*, so an already-escaped backslash gets re-read as the
/// introducer of the following escape: `C:\\new` (a literal `C:\new`) came
/// back as `C:\` + a newline, and `a\\tb` as `a\` + a tab. KiCad escapes
/// backslashes in property values, so any Windows path whose next character
/// was `n` or `t` decoded wrongly.
pub(crate) fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();

    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('"') => out.push('"'),
            Some('\\') => out.push('\\'),
            // Unknown escape: keep both characters rather than guessing, so
            // the value round-trips instead of silently losing a backslash.
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }

    out
}

// ─── Tests ────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atom() {
        let n = parse_sexp("hello").unwrap();
        assert_eq!(n.as_str(), Some("hello"));
    }

    #[test]
    fn quoted_string() {
        let n = parse_sexp(r#""hello world""#).unwrap();
        assert_eq!(n.as_str(), Some("hello world"));
    }

    #[test]
    fn simple_list() {
        let n = parse_sexp("(wire (start 1.0 2.0) (end 3.0 4.0))").unwrap();
        assert_eq!(n.head(), Some("wire"));
        let start = n.find("start").unwrap();
        assert_eq!(start.get_f64(1), Some(1.0));
        assert_eq!(start.get_f64(2), Some(2.0));
    }

    #[test]
    fn nested() {
        let s = r#"(kicad_sch (version 20231120) (generator "eeschema"))"#;
        let n = parse_sexp(s).unwrap();
        assert_eq!(n.head(), Some("kicad_sch"));
        assert_eq!(n.find_f64("version"), Some(20231120.0));
        assert_eq!(n.find_str("generator"), Some("eeschema"));
    }

    #[test]
    fn quoted_uuid() {
        // KiCAD 9+ requires quoted UUIDs
        let s = r#"(uuid "abc-123-def")"#;
        let n = parse_sexp(s).unwrap();
        assert_eq!(n.find_str("uuid"), None); // uuid is the head
        assert_eq!(n.get(1).and_then(|n| n.as_str()), Some("abc-123-def"));
    }

    /// Chained `replace` collapsed backslashes last, so an escaped backslash
    /// followed by `n` or `t` was re-read as a control escape. KiCad escapes
    /// backslashes in property values, so Windows paths decoded wrongly.
    #[test]
    fn escaped_backslash_is_not_reread_as_an_escape() {
        // Serialized `C:\\new\\temp` is the literal path `C:\new\temp`.
        let n = parse_sexp(r#"(p "C:\\new\\temp")"#).unwrap();
        assert_eq!(n.get(1).and_then(|c| c.as_str()), Some(r"C:\new\temp"));

        let n = parse_sexp(r#"(p "a\\tb")"#).unwrap();
        assert_eq!(n.get(1).and_then(|c| c.as_str()), Some(r"a\tb"));
    }

    /// Genuine control escapes must still decode.
    #[test]
    fn control_escapes_still_decode() {
        let n = parse_sexp(r#"(p "line1\nline2\tend")"#).unwrap();
        assert_eq!(n.get(1).and_then(|c| c.as_str()), Some("line1\nline2\tend"));
    }

    /// An escaped quote inside a string stays a quote.
    #[test]
    fn escaped_quote_decodes() {
        let n = parse_sexp(r#"(p "say \"hi\"")"#).unwrap();
        assert_eq!(n.get(1).and_then(|c| c.as_str()), Some(r#"say "hi""#));
    }

    #[test]
    fn large_truncated_fixture_reports_real_offset_and_bounded_message() {
        let fixture = include_str!("../tests/fixtures/pic_programmer.kicad_pcb");
        assert!(fixture.len() > 100_000, "fixture should be a large board");

        // End-of-input truncation at ~75% of the fixture: reports the EOF offset
        // with readable `at end of input` wording instead of `offset 0` or `near ""`.
        let mut eof_cut = (fixture.len() * 3) / 4;
        while !fixture.is_char_boundary(eof_cut) {
            eof_cut -= 1;
        }
        // Back up to a newline so we cut between complete lines (not mid-string).
        let eof_cut = fixture[..eof_cut].rfind('\n').unwrap();
        let eof_err = parse_sexp(&fixture[..eof_cut]).unwrap_err();
        let SexpError::Parse { offset, message } = &eof_err else {
            panic!("expected SexpError::Parse, got {eof_err:?}");
        };
        assert_eq!(*offset, eof_cut);
        assert_eq!(message, "Parsing Failure: Char at end of input");
        assert!(
            eof_err.to_string().chars().count() <= 240,
            "formatted SexpError::Parse exceeded bound: {}",
            eof_err.to_string().chars().count()
        );

        // Mid-quoted-string truncation past 10 KiB with a long tail after the
        // opening quote: reports the exact non-zero byte offset of the
        // unterminated string and bounds the escaped excerpt with a trailing
        // ellipsis.
        let quote_offset = fixture[10_000..]
            .find('"')
            .map(|rel| 10_000 + rel)
            .expect("fixture should contain a quoted string past 10 KiB");
        let truncated_with_long_tail =
            format!("{}{}", &fixture[..quote_offset + 1], "a".repeat(64 * 1024));
        let mid_err = parse_sexp(&truncated_with_long_tail).unwrap_err();
        let SexpError::Parse { offset, message } = &mid_err else {
            panic!("expected SexpError::Parse, got {mid_err:?}");
        };
        assert_eq!(*offset, quote_offset);
        assert!(
            message.starts_with("Parsing Failure: Char near \"\\\""),
            "unexpected message prefix: {message}"
        );
        assert!(
            message.ends_with("…\""),
            "truncated excerpt should end with ellipsis: {message}"
        );
        assert!(
            message.chars().count() <= 200,
            "parse error message exceeded bound ({} chars): {message}",
            message.chars().count()
        );
        assert!(
            mid_err.to_string().chars().count() <= 240,
            "formatted SexpError::Parse exceeded bound: {}",
            mid_err.to_string().chars().count()
        );
    }

    #[test]
    fn parse_error_reports_nonzero_byte_offset_after_leading_whitespace() {
        let input = "  \n\t)unexpected";
        let err = parse_sexp(input).unwrap_err();
        let SexpError::Parse { offset, message } = err else {
            panic!("expected SexpError::Parse, got {err:?}");
        };
        assert_eq!(offset, 4);
        assert!(
            message.contains(")unexpected"),
            "short error excerpt should include failing token: {message}"
        );
        assert!(
            !message.contains('…'),
            "short error excerpt should not be marked truncated: {message}"
        );
    }

    #[test]
    fn parse_error_truncates_multibyte_utf8_and_escapes_cleanly() {
        for input in [
            format!("(a \"{}", "Ω".repeat(400)),
            format!("(a \"{}", "😀".repeat(400)),
            format!("(a \"{}", "\n".repeat(400)),
            format!("(a \"{}", "\0".repeat(400)),
        ] {
            let err = parse_sexp(&input).unwrap_err();
            let SexpError::Parse { offset, message } = err else {
                panic!("expected SexpError::Parse, got {err:?}");
            };
            assert_eq!(offset, 3);
            assert!(
                message.chars().count() <= 200,
                "escaped error message exceeded bound ({} chars): {message}",
                message.chars().count()
            );
            assert!(
                message.ends_with("…\""),
                "truncated excerpt should end with ellipsis: {message}"
            );
            assert!(
                !message.contains('\n'),
                "escaped error message should remain single-line: {message}"
            );
        }
    }

    #[test]
    fn format_nom_error_handles_error_failure_and_incomplete_variants() {
        let input = format!("   {}", "x".repeat(500));
        let tail = &input[3..];

        let err = format_nom_error(
            &input,
            nom::Err::Error(nom::error::Error::new(tail, nom::error::ErrorKind::Char)),
        );
        let SexpError::Parse { offset, message } = err else {
            panic!("expected SexpError::Parse");
        };
        assert_eq!(offset, 3);
        assert!(
            message.starts_with("Parsing Error: Char near \""),
            "{message}"
        );
        assert!(message.ends_with("…\""), "{message}");
        assert!(message.chars().count() <= 200, "{message}");

        let fail = format_nom_error(
            &input,
            nom::Err::Failure(nom::error::Error::new(tail, nom::error::ErrorKind::Tag)),
        );
        let SexpError::Parse { offset, message } = fail else {
            panic!("expected SexpError::Parse");
        };
        assert_eq!(offset, 3);
        assert!(
            message.starts_with("Parsing Failure: Tag near \""),
            "{message}"
        );
        assert!(message.ends_with("…\""), "{message}");
        assert!(message.chars().count() <= 200, "{message}");

        let eof = format_nom_error(
            &input,
            nom::Err::Failure(nom::error::Error::new("", nom::error::ErrorKind::Char)),
        );
        let SexpError::Parse { offset, message } = eof else {
            panic!("expected SexpError::Parse");
        };
        assert_eq!(offset, input.len());
        assert_eq!(message, "Parsing Failure: Char at end of input");

        let incomplete = format_nom_error(&input, nom::Err::Incomplete(nom::Needed::Unknown));
        let SexpError::Parse { offset, message } = incomplete else {
            panic!("expected SexpError::Parse");
        };
        assert_eq!(offset, input.len());
        assert!(message.starts_with("Parsing Incomplete:"), "{message}");
        assert!(message.chars().count() <= 200, "{message}");
    }

    #[test]
    fn bounded_input_excerpt_respects_exact_and_escape_boundaries() {
        assert_eq!(bounded_input_excerpt("", 10), "");
        assert_eq!(bounded_input_excerpt("", 0), "");
        assert_eq!(bounded_input_excerpt("a", 0), "…");
        assert_eq!(bounded_input_excerpt("abcd", 4), "abcd");
        assert_eq!(bounded_input_excerpt("abcde", 4), "abcd…");
        // `\n` escapes to 2 chars, so with max_chars == 2 after `a` (1 char),
        // it must truncate cleanly before `\n` rather than splitting the escape.
        assert_eq!(bounded_input_excerpt("a\nb", 2), "a…");
    }

    /// `depth` lists, each with a head atom, around `inner`.
    fn nested_lists(depth: usize, inner: &str) -> String {
        format!("{}{inner}{}", "(x ".repeat(depth), ")".repeat(depth))
    }

    fn too_deep_offset(input: &str) -> usize {
        match parse_sexp(input) {
            Err(SexpError::Parse { offset, message }) => {
                assert_eq!(message, "lists nested deeper than 256 levels");
                offset
            }
            other => panic!("expected the nesting error, got {other:?}"),
        }
    }

    #[test]
    fn lists_nested_to_the_limit_parse() {
        let root = parse_sexp(&nested_lists(MAX_NESTING_DEPTH, "end")).unwrap();
        let mut node = &root;
        let mut depth = 1;
        while let Some(child @ SexpNode::List(_)) = node.get(1) {
            node = child;
            depth += 1;
        }
        assert_eq!(depth, MAX_NESTING_DEPTH);
        assert_eq!(node.get(1).and_then(SexpNode::as_str), Some("end"));
    }

    #[test]
    fn a_list_one_level_past_the_limit_is_an_error_at_its_parenthesis() {
        let input = nested_lists(MAX_NESTING_DEPTH + 1, "end");
        // Each level is `(x `, three bytes: the 257th `(` is at 256 * 3.
        assert_eq!(too_deep_offset(&input), MAX_NESTING_DEPTH * 3);
        assert_eq!(&input[MAX_NESTING_DEPTH * 3..][..1], "(");
    }

    #[test]
    fn a_later_top_level_node_past_the_limit_is_an_error_too() {
        let first = "(kicad_symbol_lib (version 20251024))\n";
        let input = format!("{first}{}", nested_lists(MAX_NESTING_DEPTH + 1, "end"));
        assert_eq!(too_deep_offset(&input), first.len() + MAX_NESTING_DEPTH * 3);
    }

    /// The nesting from the issue, far past what the stack holds without the
    /// limit, parsed on a thread with a 1 MiB stack (a Windows main thread's):
    /// without the limit the process aborts instead of passing.
    #[test]
    fn a_deeply_nested_file_is_an_error_not_a_stack_overflow() {
        let input = format!(
            "(kicad_symbol_lib (symbol \"A\" {}))",
            nested_lists(100_000, "")
        );
        let offset = std::thread::Builder::new()
            .stack_size(1 << 20)
            .spawn(move || too_deep_offset(&input))
            .unwrap()
            .join()
            .unwrap();
        // Two lists of the file's own, then 254 of `(x `.
        let head = "(kicad_symbol_lib (symbol \"A\" ".len();
        assert_eq!(offset, head + (MAX_NESTING_DEPTH - 2) * 3);
    }

    /// Later top-level nodes are still read after any whitespace, as they
    /// were when the loop parsed a trimmed copy of the rest.
    #[test]
    fn later_top_level_nodes_after_unicode_whitespace_are_read() {
        let node = parse_sexp("(a)\u{a0}(b)\u{3000}(c)").unwrap();
        let heads = node
            .children()
            .unwrap()
            .iter()
            .map(|child| child.head().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(heads, ["a", "b", "c"]);
    }

    #[test]
    fn parentheses_in_quoted_strings_are_not_nesting() {
        let parens = "(".repeat(1_000);
        let input = nested_lists(MAX_NESTING_DEPTH, &format!("\"{parens} \\\" {parens}\""));
        let root = parse_sexp(&input).unwrap();
        let mut node = &root;
        while let Some(child @ SexpNode::List(_)) = node.get(1) {
            node = child;
        }
        assert_eq!(
            node.get(1).and_then(SexpNode::as_str),
            Some(format!("{parens} \" {parens}").as_str())
        );
    }
}
