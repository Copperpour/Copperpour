//! Pure `.kicad_dru` rule-file lexer, parser, and dependency-independence
//! checker shared by PCB custom-rule tools and schematic transfer preflight.

use super::netclass_pattern::wildcard_matches;
use copperpour_sexp::layers::{Layer, layers};
use copperpour_sexp::parser::MAX_NESTING_DEPTH;
use std::collections::BTreeSet;

/// Every constraint type KiCad 10's rule parser reads, plus KiCad 11's
/// `NET_CHAIN_TYPES` and `HOLE_STACK_TYPES`.
pub const FILE_TYPES: &[&str] = &[
    "annular_width",
    "assertion",
    "bridged_mask",
    "clearance",
    "connection_width",
    "courtyard_clearance",
    "creepage",
    "diff_pair_gap",
    "diff_pair_uncoupled",
    "disallow",
    "edge_clearance",
    "hole_aspect_ratio",
    "hole_clearance",
    "hole_size",
    "hole_to_hole",
    "length",
    "microvia_stack_depth",
    "min_resolved_spokes",
    "net_chain_length",
    "physical_clearance",
    "physical_hole_clearance",
    "return_path",
    "silk_clearance",
    "skew",
    "solder_mask_expansion",
    "solder_mask_sliver",
    "solder_paste_abs_margin",
    "solder_paste_rel_margin",
    "stub_length",
    "text_height",
    "text_thickness",
    "thermal_relief_gap",
    "thermal_spoke_width",
    "track_angle",
    "track_segment_length",
    "track_width",
    "via_count",
    "via_dangling",
    "via_diameter",
    "zone_connection",
];

/// The constraint types KiCad 11 added for net chains, the nets of one signal
/// through its series parts. KiCad 10 drops a rules file that has one.
const NET_CHAIN_TYPES: &[&str] = &["net_chain_length", "return_path", "stub_length"];

/// The constraint types KiCad 11 added for microvia stacks and plated-hole
/// aspect ratios. KiCad 10 drops a rules file that has one.
const HOLE_STACK_TYPES: &[&str] = &["hole_aspect_ratio", "microvia_stack_depth"];

/// The first board format that stores net chains
/// (`pcbnew/pcb_io/kicad_sexpr/pcb_io_kicad_sexpr.h`). KiCad 10 opens no board
/// this new, so it never reads the rules beside one.
const NET_CHAIN_FORMAT: u64 = 20260512;

/// KiCad 10's last board format (`pcbnew/pcb_io/kicad_sexpr/pcb_io_kicad_sexpr.h`).
/// KiCad 10 opens no newer board, so it never reads the rules beside one.
const KICAD_10_FORMAT: u64 = 20260206;

/// Old names the parser still reads as their replacements, and KiCad 11's
/// name for `text_thickness`, which only KiCad 11 reads.
pub const RENAMED_TYPES: &[(&str, &str)] = &[
    ("line_width", "text_thickness"),
    ("mechanical_clearance", "physical_clearance"),
    ("mechanical_hole_clearance", "physical_hole_clearance"),
    ("hole", "hole_size"),
];

/// Types whose values KiCad reads with no units at all.
pub const UNITLESS_TYPES: &[&str] = &[
    "via_count",
    "min_resolved_spokes",
    "microvia_stack_depth",
    "hole_aspect_ratio",
    "track_angle",
    "via_dangling",
    "bridged_mask",
];

/// Types whose values may be times, for time-domain tuning.
const TIME_TYPES: &[&str] = &["length", "net_chain_length", "skew", "stub_length"];

pub const DISALLOW_ITEMS: &[&str] = &[
    "track",
    "via",
    "through_via",
    "blind_via",
    "buried_via",
    "micro_via",
    "pad",
    "zone",
    "text",
    "graphic",
    "hole",
    "footprint",
];

pub const SEVERITIES: &[&str] = &["ignore", "warning", "error", "exclusion"];

/// The units `PCBEXPR_UNIT_RESOLVER` reads, in the order its lexer tries them.
pub const PCB_UNITS: &[&str] = &["mil", "mm", "in", "deg", "fs", "ps"];

/// The functions `PCBEXPR_BUILTIN_FUNCTIONS::RegisterAllFunctions` registers,
/// with how many arguments each signature takes. KiCad matches the name
/// without regard to case.
pub const FUNCTIONS: &[(&str, usize)] = &[
    ("existsOnLayer", 1),
    ("isPlated", 0),
    ("insideCourtyard", 1),
    ("insideFrontCourtyard", 1),
    ("insideBackCourtyard", 1),
    ("intersectsCourtyard", 1),
    ("intersectsFrontCourtyard", 1),
    ("intersectsBackCourtyard", 1),
    ("insideArea", 1),
    ("intersectsArea", 1),
    ("enclosedByArea", 1),
    ("isMicroVia", 0),
    ("isBlindVia", 0),
    ("isBuriedVia", 0),
    ("isBlindBuriedVia", 0),
    ("memberOf", 1),
    ("memberOfGroup", 1),
    ("memberOfFootprint", 1),
    ("memberOfSheet", 1),
    ("memberOfSheetOrChildren", 1),
    ("fromTo", 2),
    ("isCoupledDiffPair", 0),
    ("inDiffPair", 1),
    ("getField", 1),
    ("hasNetclass", 1),
    ("hasExactNetclass", 1),
    ("hasComponentClass", 1),
];

/// Fields `PCBEXPR_UCODE::CreateVarRef` resolves itself, for `A` and `B` only.
pub const ITEM_FIELDS: &[&str] = &["NetClass", "ComponentClass", "NetName", "Type"];

pub fn line_of(text: &str, offset: usize) -> usize {
    text[..offset].matches('\n').count() + 1
}

// ─── The rules file, as DSNLEXER and DRC_RULES_PARSER read it ────────────────

#[derive(Debug, Clone, PartialEq)]
pub enum Tok {
    Open,
    Close,
    /// A quoted string, its escapes decoded.
    Quoted(String),
    /// Anything else up to a separator: a keyword, a symbol or a number.
    Bare(String),
}

impl Tok {
    fn text(&self) -> &str {
        match self {
            Tok::Open => "(",
            Tok::Close => ")",
            Tok::Quoted(text) | Tok::Bare(text) => text,
        }
    }

    /// `DSNLEXER::IsSymbol`: a string, a symbol or a keyword, not a number.
    fn is_symbol(&self) -> bool {
        match self {
            Tok::Quoted(_) => true,
            Tok::Bare(text) => !is_number(text),
            _ => false,
        }
    }

    fn is_keyword(&self, keyword: &str) -> bool {
        matches!(self, Tok::Bare(text) if text == keyword)
    }
}

pub struct Token {
    pub tok: Tok,
    pub start: usize,
    pub end: usize,
    /// What the lexer skipped before the token, which a value expression
    /// keeps between its tokens.
    pub separator: String,
}

pub fn is_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\n' | b'\r' | b'\t' | b'\0')
}

/// `DSNLEXER`'s number: `[-+]?[0-9]*\.?[0-9]+([eE][-+]?[0-9]+)?`, whole.
fn is_number(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut at = usize::from(matches!(bytes.first(), Some(b'-' | b'+')));
    let mut digits = false;
    while bytes.get(at).is_some_and(u8::is_ascii_digit) {
        at += 1;
        digits = true;
    }
    if bytes.get(at) == Some(&b'.') {
        at += 1;
        while bytes.get(at).is_some_and(u8::is_ascii_digit) {
            at += 1;
            digits = true;
        }
    }
    if digits && matches!(bytes.get(at), Some(b'e' | b'E')) {
        at += 1;
        digits = false;
        if matches!(bytes.get(at), Some(b'-' | b'+')) {
            at += 1;
        }
        while bytes.get(at).is_some_and(u8::is_ascii_digit) {
            at += 1;
            digits = true;
        }
    }
    digits && at == bytes.len()
}

/// The file's tokens, or the offset and text of a string left open. A line
/// whose first non-blank character is `#` is a comment; anywhere else `#` is
/// text.
pub fn lex(text: &str) -> Result<Vec<Token>, (usize, String)> {
    let mut tokens = Vec::new();
    let mut separator = String::new();
    let mut base = 0;
    for line in text.split_inclusive('\n') {
        let bytes = line.as_bytes();
        let lead = bytes.iter().take_while(|byte| is_space(**byte)).count();
        if bytes.get(lead) == Some(&b'#') {
            separator.push_str(&line[..lead]);
            base += line.len();
            continue;
        }
        let mut at = 0;
        while at < bytes.len() {
            if is_space(bytes[at]) {
                separator.push(bytes[at] as char);
                at += 1;
                continue;
            }
            let start = at;
            let tok = match bytes[at] {
                b'(' => {
                    at += 1;
                    Tok::Open
                }
                b')' => {
                    at += 1;
                    Tok::Close
                }
                b'"' => {
                    let (decoded, end) = quoted(bytes, at + 1).ok_or_else(|| {
                        (
                            base + start,
                            "a quoted string is not closed on its line".to_string(),
                        )
                    })?;
                    at = end;
                    Tok::Quoted(decoded)
                }
                _ => {
                    while at < bytes.len()
                        && !matches!(bytes[at], b'(' | b')')
                        && !is_space(bytes[at])
                    {
                        at += 1;
                    }
                    Tok::Bare(line[start..at].to_string())
                }
            };
            tokens.push(Token {
                tok,
                start: base + start,
                end: base + at,
                separator: std::mem::take(&mut separator),
            });
        }
        base += line.len();
    }
    Ok(tokens)
}

/// A quoted string's text from just after its opening quote, with the escapes
/// `DSNLEXER` decodes, and the offset after its closing quote; `None` when
/// the line ends first.
fn quoted(bytes: &[u8], mut at: usize) -> Option<(String, usize)> {
    let mut text = Vec::new();
    loop {
        match *bytes.get(at)? {
            b'"' => return Some((String::from_utf8_lossy(&text).into_owned(), at + 1)),
            b'\\' => {
                let escaped = *bytes.get(at + 1)?;
                at += 2;
                match escaped {
                    b'"' | b'\\' => text.push(escaped),
                    b'a' => text.push(0x07),
                    b'b' => text.push(0x08),
                    b'f' => text.push(0x0c),
                    b'n' => text.push(b'\n'),
                    b'r' => text.push(b'\r'),
                    b't' => text.push(b'\t'),
                    b'v' => text.push(0x0b),
                    b'x' => {
                        let digits = bytes[at..]
                            .iter()
                            .take(2)
                            .take_while(|byte| byte.is_ascii_hexdigit())
                            .count();
                        let value = std::str::from_utf8(&bytes[at..at + digits]).ok()?;
                        text.push(u8::from_str_radix(value, 16).unwrap_or(b'x'));
                        at += digits;
                    }
                    _ => {
                        // An octal escape of up to three digits; with none,
                        // the backslash stands and the next character is read
                        // as itself.
                        at -= 1;
                        let digits = bytes[at..]
                            .iter()
                            .take(3)
                            .take_while(|byte| (b'0'..=b'7').contains(*byte))
                            .count();
                        if digits == 0 {
                            text.push(b'\\');
                        } else {
                            let value = std::str::from_utf8(&bytes[at..at + digits]).ok()?;
                            text.push(u32::from_str_radix(value, 8).ok()? as u8);
                            at += digits;
                        }
                    }
                }
            }
            byte => {
                text.push(byte);
                at += 1;
            }
        }
    }
}

/// Where a rule sits in the file text, from its `(` to its `)`.
#[derive(Debug, Clone)]
pub struct RuleSpan {
    pub name: String,
    pub start: usize,
    pub end: usize,
}

/// What a rule that parsed in full says: its constraint types and its
/// condition text, if it has one.
#[derive(Debug, Clone, Default)]
pub struct RuleBody {
    pub constraint_types: Vec<String>,
    pub condition: Option<String>,
    pub has_layer: bool,
}

/// Constraint types that bind only the pad, hole or silkscreen an item
/// already has: a route adds tracks and vias and never adds, moves or
/// resizes a pad, a hole or silkscreen.
const ROUTER_INVARIANT_TYPES: &[&str] = &["annular_width", "hole_size", "silk_clearance"];

/// Every rule of a custom rules file whose constraints the Specctra router
/// cannot break, by name, or why the file is not one.
///
/// A rule qualifies when it has no layer clause, every constraint type is in
/// [`ROUTER_INVARIANT_TYPES`], and its condition is exactly one or more
/// `A.Type == 'Pad'` / `A.Pad_Type == '<type>'` tests joined by `&&`. Such a
/// rule constrains a pad and nothing a route creates, so routes need not be
/// told about it; the import's candidate DRC still checks it. This matches
/// the condition's text, it does not evaluate it: any other condition, an
/// unconditional rule, a layer clause or any other constraint type
/// disqualifies the whole file, and the error names the first such rule.
pub fn router_invariant_rules(text: &str) -> Result<Vec<String>, String> {
    let checked = check_rules(text, &RulesBoard::default());
    if let Some(fault) = checked.faults.first() {
        return Err(format!("the rules file does not parse: {fault}"));
    }
    let mut names = Vec::new();
    for (span, body) in checked.rules.iter().zip(&checked.bodies) {
        let name = &span.name;
        if body.has_layer {
            return Err(format!("rule '{name}' has a layer clause"));
        }
        if let Some(kind) = body
            .constraint_types
            .iter()
            .find(|kind| !ROUTER_INVARIANT_TYPES.contains(&kind.as_str()))
        {
            return Err(format!(
                "rule '{name}' has a '{kind}' constraint, which a route can break"
            ));
        }
        let Some(condition) = body.condition.as_deref() else {
            return Err(format!(
                "rule '{name}' has no condition, so it binds vias and other items too"
            ));
        };
        if !restricts_a_to_pads(condition) {
            return Err(format!(
                "rule '{name}' does not limit its first item to pads with only \
                 A.Type == 'Pad' and A.Pad_Type == '<type>' tests joined by && \
                 (condition \"{condition}\")"
            ));
        }
        names.push(name.clone());
    }
    Ok(names)
}

/// True when `condition` is one or more `A.Type == 'Pad'` or
/// `A.Pad_Type == '<type>'` tests joined by `&&`, with any spaces round the
/// names and operators. The quoted value is taken as written: `'Pad'` must be
/// exactly that, and a `<type>` is any non-empty text without a quote.
fn restricts_a_to_pads(condition: &str) -> bool {
    condition.split("&&").all(|test| {
        let Some((property, value)) = test.split_once("==") else {
            return false;
        };
        let Some(value) = value
            .trim()
            .strip_prefix('\'')
            .and_then(|value| value.strip_suffix('\''))
            .filter(|value| !value.is_empty() && !value.contains('\''))
        else {
            return false;
        };
        match property.trim() {
            "A.Type" => value == "Pad",
            "A.Pad_Type" => true,
            _ => false,
        }
    })
}

/// What the check of a rules file needs from the board it belongs to.
#[derive(Debug, Default)]
pub struct RulesBoard {
    /// Its layer table; KiCad matches a rule's layer against the names the
    /// board gives its layers and the canonical ones.
    pub layers: Vec<Layer>,
    /// The board file's format version, 0 for a board that states none; `None`
    /// when there is no board to read it from.
    format: Option<u64>,
}

impl RulesBoard {
    pub fn of(board: &copperpour_sexp::SexpNode) -> Self {
        Self {
            layers: layers(board),
            format: Some(board.find_f64("version").unwrap_or_default() as u64),
        }
    }

    /// The fault in a rule with a KiCad 11 constraint, when KiCad 10 may open
    /// the board: it then drops the whole file.
    fn kicad_11_fault(&self, body: &RuleBody) -> Option<String> {
        let format = self.format?;
        body.constraint_types.iter().find_map(|kind| {
            if NET_CHAIN_TYPES.contains(&kind.as_str()) && format < NET_CHAIN_FORMAT {
                Some(format!(
                    "'{kind}' is a KiCad 11 constraint, and the board is saved in an older format \
                     ({format}), which has no net chains; KiCad 10 drops a rules file with it. Save \
                     the board in KiCad 11 first"
                ))
            } else if HOLE_STACK_TYPES.contains(&kind.as_str()) && format <= KICAD_10_FORMAT {
                Some(format!(
                    "'{kind}' is a KiCad 11 constraint, and the board is saved in an older format \
                     ({format}); KiCad 10 drops a rules file with it. Save the board in KiCad 11 \
                     first"
                ))
            } else {
                None
            }
        })
    }
}

#[derive(Debug, Default)]
pub struct Checked {
    pub rules: Vec<RuleSpan>,
    /// What each rule of `rules` says, in the same order; empty for a rule
    /// that did not parse, which also has a fault.
    pub bodies: Vec<RuleBody>,
    /// Each fault, naming its rule and line.
    pub faults: Vec<String>,
    /// Property names the conditions use, which KiCad resolves at run time.
    pub properties: BTreeSet<String>,
}

/// Check `text` as KiCad's rule parser reads it, against `board`'s layer names
/// and format; the default board knows neither, and faults no KiCad 11
/// constraint. KiCad stops at the first error; the check
/// carries on to the next rule, so every faulty rule is named.
pub fn check_rules(text: &str, board: &RulesBoard) -> Checked {
    let mut checked = Checked::default();
    let tokens = match lex(text) {
        Ok(tokens) => tokens,
        Err((offset, fault)) => {
            checked
                .faults
                .push(format!("line {}: {fault}", line_of(text, offset)));
            return checked;
        }
    };
    if let Some(variable) = tokens.iter().find(|token| token.tok.text().contains("${")) {
        checked.faults.push(format!(
            "line {}: '{}' holds a text variable, which KiCad expands from the board and project \
             before it reads the rules; Copperpour does not",
            line_of(text, variable.start),
            variable.tok.text()
        ));
        return checked;
    }
    let mut parser = RuleParser {
        tokens: &tokens,
        at: 0,
        layers: &board.layers,
        properties: &mut checked.properties,
    };
    let mut have_version = false;
    while parser.at < tokens.len() {
        let open = parser.at;
        let line = line_of(text, tokens[open].start);
        if parser.next() != Some(Tok::Open) {
            checked.faults.push(format!(
                "line {line}: expected '(' to open a rule or the version"
            ));
            return checked;
        }
        let head = parser.next();
        let is_version = head.as_ref().is_some_and(|tok| tok.is_keyword("version"));
        if !have_version && !is_version {
            checked
                .faults
                .push(format!("line {line}: the file must open with (version 1)"));
            return checked;
        }
        if is_version {
            have_version = true;
            if let Err(fault) = parser.version() {
                checked.faults.push(format!("line {line}: {fault}"));
                return checked;
            }
            continue;
        }
        if !head.as_ref().is_some_and(|tok| tok.is_keyword("rule")) {
            checked.faults.push(format!(
                "line {line}: expected (rule …) or (version …), found '{}'",
                head.as_ref().map_or("the end of the file", Tok::text)
            ));
            return checked;
        }
        let Some(close) = closing(&tokens, open) else {
            checked
                .faults
                .push(format!("line {line}: the rule opened here is never closed"));
            return checked;
        };
        match parser.rule() {
            Ok((name, body)) => {
                let fault = if parser.at == close + 1 {
                    board.kicad_11_fault(&body)
                } else {
                    Some("KiCad reads its last ')' as closing something else".to_string())
                };
                if let Some(fault) = fault {
                    checked
                        .faults
                        .push(format!("rule '{name}', line {line}: {fault}"));
                }
                checked.rules.push(RuleSpan {
                    name,
                    start: tokens[open].start,
                    end: tokens[close].end,
                });
                checked.bodies.push(body);
            }
            Err((name, fault)) => {
                let what = match &name {
                    Some(name) => format!("rule '{name}', line {line}"),
                    None => format!("line {line}"),
                };
                checked.faults.push(format!("{what}: {fault}"));
                if let Some(name) = name {
                    checked.rules.push(RuleSpan {
                        name,
                        start: tokens[open].start,
                        end: tokens[close].end,
                    });
                    checked.bodies.push(RuleBody::default());
                }
            }
        }
        parser.at = close + 1;
    }
    checked
}

/// The index of the `)` that closes the `(` at `open`.
fn closing(tokens: &[Token], open: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (index, token) in tokens.iter().enumerate().skip(open) {
        match token.tok {
            Tok::Open => depth += 1,
            Tok::Close => {
                depth -= 1;
                if depth == 0 {
                    return Some(index);
                }
            }
            _ => {}
        }
    }
    None
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum RuleDependency {
    NetNames,
    FootprintSheets { dynamic_component_classes: bool },
}

/// Check conditions and assertions for one dependency. This does not simulate DRC.
pub fn check_rule_independence(text: &str, dependency: RuleDependency) -> Result<(), String> {
    // KiCad expands raw lines before recognizing comments. A substitution
    // can add a newline followed by a live rule.
    if text.lines().any(|line| {
        let line = line.trim_start();
        line.starts_with('#') && line.contains("${")
    }) {
        return Err("a text variable in a comment may expand into a rule".into());
    }
    let tokens = lex(text).map_err(|(offset, fault)| {
        format!("custom rule at line {}: {fault}", line_of(text, offset))
    })?;
    // KiCad expands text variables before parsing the rules, so a token
    // containing one is not proof of the structure KiCad will evaluate.
    if tokens.iter().any(|t| {
        let text = t.tok.text();
        let mut rest = text;
        while let Some((_, suffix)) = rest.split_once("${") {
            let Some((selector, tail)) = suffix.split_once('}') else {
                return true;
            };
            if !selector
                .strip_prefix("Class:")
                .is_some_and(|name| !name.is_empty() && !name.contains(['$', '{', '\'', '"']))
            {
                return true;
            }
            if matches!(
                dependency,
                RuleDependency::FootprintSheets {
                    dynamic_component_classes: true
                }
            ) {
                return true;
            }
            rest = tail;
        }
        false
    }) {
        return Err("a text variable may change how the rule is evaluated".into());
    }
    let mut start = 0;
    while start < tokens.len() {
        if tokens[start].tok != Tok::Open {
            return Err("invalid custom rule block".into());
        }
        let end = closing(&tokens, start).ok_or("unbalanced custom rules")?;
        if end <= start + 1 {
            return Err("invalid custom rule block".into());
        }
        let head = &tokens[start + 1].tok;
        if head.is_keyword("rule") {
            if !tokens.get(start + 2).is_some_and(|t| t.tok.is_symbol()) || end < start + 3 {
                return Err("custom rule has no name".into());
            }
            let mut clause = start + 3;
            while clause < end {
                if tokens[clause].tok != Tok::Open {
                    return Err("invalid custom rule clause".into());
                }
                let close = closing(&tokens, clause)
                    .filter(|&i| i < end)
                    .ok_or("unbalanced custom rule clause")?;
                if close <= clause + 1 {
                    return Err("invalid custom rule clause".into());
                }
                let kind = &tokens[clause + 1].tok;
                if kind.is_keyword("condition") {
                    if close != clause + 3 || !tokens[clause + 2].tok.is_symbol() {
                        return Err("invalid custom rule condition".into());
                    }
                    check_rule_expression(tokens[clause + 2].tok.text(), dependency)?;
                } else if kind.is_keyword("constraint")
                    && tokens[clause + 2].tok.is_keyword("assertion")
                {
                    if close != clause + 4 || !tokens[clause + 3].tok.is_symbol() {
                        return Err("invalid custom rule assertion".into());
                    }
                    check_rule_expression(tokens[clause + 3].tok.text(), dependency)?;
                } else if kind.is_keyword("constraint")
                    && dependency == RuleDependency::NetNames
                    && tokens[clause + 2].tok.is_keyword("return_path")
                    && tokens[clause + 3..close]
                        .iter()
                        .any(|token| token.tok.is_keyword("net"))
                {
                    return Err("a return_path constraint names its reference net".into());
                } else if !["constraint", "layer", "severity"]
                    .iter()
                    .any(|name| kind.is_keyword(name))
                {
                    return Err(format!("unknown custom rule clause '{}'", kind.text()));
                }
                clause = close + 1;
            }
        } else if !head.is_keyword("version") {
            return Err(format!("unknown custom rule block '{}'", head.text()));
        }
        start = end + 1;
    }
    Ok(())
}

struct RuleParser<'a> {
    tokens: &'a [Token],
    at: usize,
    layers: &'a [Layer],
    properties: &'a mut BTreeSet<String>,
}

impl RuleParser<'_> {
    fn next(&mut self) -> Option<Tok> {
        let tok = self.tokens.get(self.at).map(|token| token.tok.clone());
        self.at += 1;
        tok
    }

    fn close(&mut self, what: &str) -> Result<(), String> {
        match self.next() {
            Some(Tok::Close) => Ok(()),
            _ => Err(format!("{what} is missing its ')'")),
        }
    }

    fn version(&mut self) -> Result<(), String> {
        match self.next() {
            Some(Tok::Bare(number)) if is_number(&number) => self.close("the version"),
            _ => Err("the version needs a number, as (version 1)".to_string()),
        }
    }

    /// One rule, after its `(rule`: its name and what it says, or the fault
    /// and the name when it was read.
    fn rule(&mut self) -> Result<(String, RuleBody), (Option<String>, String)> {
        let name = match self.next() {
            Some(tok) if tok.is_symbol() => tok.text().to_string(),
            _ => return Err((None, "the rule has no name".to_string())),
        };
        let mut types = Vec::new();
        let mut has_layer = false;
        let mut condition = None;
        loop {
            let fault = match self.next() {
                Some(Tok::Close) => {
                    return Ok((
                        name,
                        RuleBody {
                            constraint_types: types,
                            condition,
                            has_layer,
                        },
                    ));
                }
                Some(Tok::Open) => match self.next() {
                    Some(tok) if tok.is_keyword("constraint") => self.constraint(&mut types),
                    Some(tok) if tok.is_keyword("condition") => {
                        self.condition().map(|text| condition = Some(text))
                    }
                    Some(tok) if tok.is_keyword("layer") => {
                        if has_layer {
                            Err("the rule has a second layer clause".to_string())
                        } else {
                            has_layer = true;
                            self.layer()
                        }
                    }
                    Some(tok) if tok.is_keyword("severity") => self.severity(),
                    other => Err(format!(
                        "'{}' is not a rule clause; KiCad takes constraint, condition, layer \
                         and severity",
                        other.as_ref().map_or("", Tok::text)
                    )),
                },
                Some(other) => Err(format!("expected '(' before '{}'", other.text())),
                None => Err("the file ends inside the rule".to_string()),
            };
            if let Err(fault) = fault {
                return Err((Some(name), fault));
            }
        }
    }

    /// The condition's expression text, once checked.
    fn condition(&mut self) -> Result<String, String> {
        match self.next() {
            Some(tok) if tok.is_symbol() => {
                let text = tok.text().to_string();
                check_expression(&text, Resolver::Pcb, self.properties)
                    .map_err(|fault| format!("condition \"{text}\": {fault}"))?;
                self.close("the condition")?;
                Ok(text)
            }
            _ => Err("the condition needs a quoted expression".to_string()),
        }
    }

    fn layer(&mut self) -> Result<(), String> {
        match self.next() {
            None | Some(Tok::Close) => Err("the layer clause names no layer".to_string()),
            Some(tok) if tok.is_keyword("outer") || tok.is_keyword("inner") => {
                self.close("the layer clause")
            }
            Some(tok) => {
                let pattern = tok.text();
                let found = copperpour_sexp::layers::canonical_names()
                    .chain(
                        self.layers
                            .iter()
                            .filter_map(|layer| layer.user_name.clone()),
                    )
                    .any(|name| wildcard_matches(pattern, &name));
                if !found {
                    return Err(format!(
                        "'{pattern}' is not a layer name, 'outer' or 'inner' on this board"
                    ));
                }
                self.close("the layer clause")
            }
        }
    }

    fn severity(&mut self) -> Result<(), String> {
        match self.next() {
            Some(Tok::Bare(severity)) if SEVERITIES.contains(&severity.as_str()) => {
                self.close("the severity clause")
            }
            other => Err(format!(
                "'{}' is not a severity; KiCad takes ignore, warning, error and exclusion",
                other.as_ref().map_or("", Tok::text)
            )),
        }
    }

    fn constraint(&mut self, types: &mut Vec<String>) -> Result<(), String> {
        let kind = match self.next() {
            Some(Tok::Bare(name)) => {
                let name = RENAMED_TYPES
                    .iter()
                    .find(|(old, _)| *old == name)
                    .map_or(name.as_str(), |(_, new)| new)
                    .to_string();
                if !FILE_TYPES.contains(&name.as_str()) {
                    return Err(format!("'{name}' is not a constraint type"));
                }
                name
            }
            Some(Tok::Close) | None => return Err("the constraint has no type".to_string()),
            Some(other) => return Err(format!("'{}' is not a constraint type", other.text())),
        };
        if types.contains(&kind) {
            return Err(format!("the rule has a second '{kind}' constraint"));
        }
        types.push(kind.clone());
        match kind.as_str() {
            "disallow" => loop {
                match self.next() {
                    Some(Tok::Close) => return Ok(()),
                    Some(Tok::Bare(item) | Tok::Quoted(item))
                        if DISALLOW_ITEMS.contains(&item.as_str()) => {}
                    Some(other) => {
                        return Err(format!("disallow does not take '{}'", other.text()));
                    }
                    None => return Err("disallow is missing its ')'".to_string()),
                }
            },
            "zone_connection" => match self.next() {
                Some(Tok::Bare(mode) | Tok::Quoted(mode))
                    if ["solid", "thermal_reliefs", "none"].contains(&mode.as_str()) =>
                {
                    self.close("zone_connection")
                }
                _ => Err("zone_connection takes solid, thermal_reliefs or none".to_string()),
            },
            "min_resolved_spokes" => match self.next() {
                Some(Tok::Bare(number)) if is_number(&number) => self.close("min_resolved_spokes"),
                _ => Err("min_resolved_spokes takes a number".to_string()),
            },
            "assertion" => match self.next() {
                Some(tok) if tok.is_symbol() => {
                    check_expression(tok.text(), Resolver::Pcb, self.properties)
                        .map_err(|fault| format!("assertion \"{}\": {fault}", tok.text()))?;
                    self.close("the assertion")
                }
                _ => Err("the assertion needs a quoted expression".to_string()),
            },
            "return_path" => self.return_path(),
            _ => self.values(&kind),
        }
    }

    /// `(layer …)` and `(net …)`, up to the constraint's `)`. KiCad skips
    /// anything else up to the first `)`, which in a nested clause is not the
    /// clause's own; `check_rules` finds the rule closed early then.
    fn return_path(&mut self) -> Result<(), String> {
        loop {
            let mut tok = self.next();
            if tok == Some(Tok::Close) {
                return Ok(());
            }
            if tok == Some(Tok::Open) {
                tok = self.next();
            }
            match tok {
                Some(tok) if tok.is_keyword("layer") || tok.is_keyword("net") => {
                    let key = tok.text();
                    if !matches!(self.next(), Some(Tok::Quoted(_) | Tok::Bare(_))) {
                        return Err(format!("return_path's {key} has no name"));
                    }
                    self.close(&format!("return_path's {key}"))?;
                }
                Some(_) => while !matches!(self.next(), Some(Tok::Close) | None) {},
                None => return Err("return_path is missing its ')'".to_string()),
            }
        }
    }

    /// `(min …)`, `(opt …)`, `(max …)` and skew's `(within_diff_pairs)`, up
    /// to the constraint's `)`.
    fn values(&mut self, kind: &str) -> Result<(), String> {
        let resolver = if UNITLESS_TYPES.contains(&kind) {
            Resolver::Unitless
        } else {
            Resolver::Pcb
        };
        let mut previous: Option<Quantity> = None;
        loop {
            match self.next() {
                Some(Tok::Close) => return Ok(()),
                Some(Tok::Open) => {}
                Some(other) => return Err(format!("expected '(' before '{}'", other.text())),
                None => return Err(format!("{kind} is missing its ')'")),
            }
            match self.next() {
                Some(tok) if tok.is_keyword("within_diff_pairs") => {
                    if kind != "skew" {
                        return Err(format!("{kind} does not take within_diff_pairs"));
                    }
                    self.close("within_diff_pairs")?;
                }
                Some(Tok::Bare(key)) if ["min", "opt", "max"].contains(&key.as_str()) => {
                    let value = self.value_expression();
                    if value.is_empty() {
                        return Err(format!("{kind}'s {key} has no value"));
                    }
                    let mut properties = BTreeSet::new();
                    let quantity = check_expression(&value, resolver, &mut properties)
                        .map_err(|fault| format!("{kind}'s {key} '{value}': {fault}"))?;
                    if quantity == Quantity::Time && !TIME_TYPES.contains(&kind) {
                        return Err(format!(
                            "{kind}'s {key} '{value}' is a time; only {} take one",
                            TIME_TYPES.join(", ")
                        ));
                    }
                    if previous.is_some_and(|previous| previous != quantity) {
                        return Err(format!("{kind} mixes units across its values"));
                    }
                    previous = Some(quantity);
                }
                other => {
                    return Err(format!(
                        "{kind} does not take '{}'; KiCad takes min, opt and max",
                        other.as_ref().map_or("", Tok::text)
                    ));
                }
            }
        }
    }

    /// `DRC_RULES_PARSER::parseExpression`: the tokens up to the `)` that
    /// closes the value, joined by what separated them.
    fn value_expression(&mut self) -> String {
        let mut text = String::new();
        let mut depth = 1;
        while let Some(token) = self.tokens.get(self.at) {
            self.at += 1;
            match token.tok {
                Tok::Open => depth += 1,
                Tok::Close => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            }
            if !text.is_empty() {
                text.push_str(&token.separator);
            }
            text.push_str(token.tok.text());
        }
        text
    }
}

// ─── Conditions and values, as KiCad's expression compiler reads them ───────

/// Which units the expression's lexer knows: a value of one of the parser's
/// unitless types takes none.
#[derive(Clone, Copy, PartialEq)]
pub enum Resolver {
    Pcb,
    Unitless,
}

/// What a value measures, as `UNITS_PROVIDER::GetTypeFromUnits` sorts its
/// units; KiCad refuses a constraint whose values mix them.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Quantity {
    Distance,
    Time,
    Unitless,
}

#[derive(Debug, Clone, PartialEq)]
enum Lexeme {
    Value,
    Unit(usize),
    Str,
    Ident(String),
    Op(&'static str),
    Open,
    Close,
    Comma,
    Dot,
    Semicolon,
    End,
}

fn match_ahead(chars: &[char], at: usize, text: &str, stop: impl Fn(char) -> bool) -> bool {
    let wanted: Vec<char> = text.chars().collect();
    chars.len() >= at + wanted.len()
        && chars[at..at + wanted.len()] == wanted[..]
        && chars.get(at + wanted.len()).is_none_or(|next| stop(*next))
}

/// `COMPILER::lexDefault`: only a space separates tokens.
fn lex_expression(text: &str, resolver: Resolver) -> Result<Vec<Lexeme>, String> {
    let chars: Vec<char> = text.chars().collect();
    let decimal = |c: char| c == '.' || c == ',';
    let mut lexemes = Vec::new();
    let mut at = 0;
    'next: loop {
        while chars.get(at) == Some(&' ') {
            at += 1;
        }
        let Some(&c) = chars.get(at) else {
            lexemes.push(Lexeme::End);
            return Ok(lexemes);
        };
        if c.is_ascii_digit() {
            // One decimal separator at most; a second ends the number.
            let mut separator = false;
            while let Some(&c) = chars.get(at) {
                if !(c.is_ascii_digit() || decimal(c)) || (decimal(c) && separator) {
                    break;
                }
                separator |= decimal(c);
                at += 1;
            }
            lexemes.push(Lexeme::Value);
            continue;
        }
        if resolver == Resolver::Pcb {
            for (index, unit) in PCB_UNITS.iter().enumerate() {
                if match_ahead(&chars, at, unit, |next| !next.is_ascii_alphanumeric()) {
                    lexemes.push(Lexeme::Unit(index));
                    at += unit.len();
                    continue 'next;
                }
            }
        }
        if c == '\'' {
            // To the next unescaped quote, or to the end: KiCad does not
            // complain of an unclosed string.
            at += 1;
            while let Some(&c) = chars.get(at) {
                if c == '\'' {
                    break;
                }
                if c == '\\' && chars.get(at + 1) == Some(&'\'') {
                    at += 1;
                }
                at += 1;
            }
            at += 1;
            lexemes.push(Lexeme::Str);
            continue;
        }
        if c.is_ascii_alphabetic() || c == '_' {
            let start = at;
            while chars
                .get(at)
                .is_some_and(|c| c.is_ascii_alphanumeric() || *c == '_')
            {
                at += 1;
            }
            lexemes.push(Lexeme::Ident(chars[start..at].iter().collect()));
            continue;
        }
        for (op, repeated) in [
            ("==", '='),
            ("!=", '='),
            ("<=", '='),
            (">=", '='),
            ("&&", '&'),
            ("||", '|'),
        ] {
            if match_ahead(&chars, at, op, |next| next != repeated) {
                lexemes.push(Lexeme::Op(op));
                at += 2;
                continue 'next;
            }
        }
        lexemes.push(match c {
            '+' => Lexeme::Op("+"),
            '!' => Lexeme::Op("!"),
            '-' => Lexeme::Op("-"),
            '*' => Lexeme::Op("*"),
            '/' => Lexeme::Op("/"),
            '<' => Lexeme::Op("<"),
            '>' => Lexeme::Op(">"),
            '(' => Lexeme::Open,
            ')' => Lexeme::Close,
            ';' => Lexeme::Semicolon,
            '.' => Lexeme::Dot,
            ',' => Lexeme::Comma,
            _ if match_ahead(&chars, at, "${", |next| next != '{') => {
                return Err("unresolved text variable".to_string());
            }
            _ => return Err(format!("unrecognized character '{c}'")),
        });
        at += 1;
    }
}

#[derive(Debug)]
enum Node {
    Number(Option<usize>),
    /// Unary minus, which KiCad compiles as `0 - x`.
    Negate(Box<Node>),
    Not(Box<Node>),
    Str,
    Ident(String),
    Call(String, Vec<Node>),
    Member(Box<Node>, Box<Node>),
    Binary(&'static str, Box<Node>, Box<Node>),
}

impl Node {
    /// Whether this node has no child nodes, so dropping it recurses no further.
    fn is_leaf(&self) -> bool {
        match self {
            Node::Number(_) | Node::Str | Node::Ident(_) => true,
            Node::Call(_, arguments) => arguments.is_empty(),
            Node::Negate(_) | Node::Not(_) | Node::Member(..) | Node::Binary(..) => false,
        }
    }

    /// Move the children of this node that have children of their own into
    /// `into`; the others are dropped where they are.
    fn detach_children(&mut self, into: &mut Vec<Node>) {
        let mut detach = |child: &mut Node| {
            if !child.is_leaf() {
                into.push(std::mem::replace(child, Node::Str));
            }
        };
        match self {
            Node::Negate(inner) | Node::Not(inner) => detach(inner),
            Node::Member(left, right) | Node::Binary(_, left, right) => {
                detach(left);
                detach(right);
            }
            Node::Call(_, arguments) => arguments.iter_mut().for_each(detach),
            Node::Number(_) | Node::Str | Node::Ident(_) => {}
        }
    }
}

/// Drops the tree one node at a time. A chain such as `a && b && c ...` is
/// parsed in a loop, without recursion, but builds a tree as deep as the chain
/// is long, and the default recursive drop of 10,000 terms overflows a 2 MiB
/// stack (#1399).
impl Drop for Node {
    fn drop(&mut self) {
        let mut pending = Vec::new();
        self.detach_children(&mut pending);
        while let Some(mut node) = pending.pop() {
            node.detach_children(&mut pending);
        }
    }
}

/// The precedence `grammar.lemon` gives a binary operator, lowest first, and
/// whether it is non-associative.
fn binary(lexeme: &Lexeme) -> Option<(&'static str, u8, bool)> {
    Some(match lexeme {
        Lexeme::Comma => (",", 1, false),
        Lexeme::Op("&&") => ("&&", 2, false),
        Lexeme::Op("||") => ("||", 3, false),
        Lexeme::Op(op @ ("<" | ">" | "<=" | ">=" | "==" | "!=")) => (op, 5, true),
        Lexeme::Op(op @ ("+" | "-")) => (op, 7, false),
        Lexeme::Op(op @ ("*" | "/")) => (op, 8, false),
        Lexeme::Dot => (".", 9, true),
        _ => return None,
    })
}

const NOT_BINDS: u8 = 6;
const SIGN_BINDS: u8 = 7;

struct ExpressionParser {
    lexemes: Vec<Lexeme>,
    at: usize,
    /// How many calls of [`ExpressionParser::expression`] are open.
    depth: usize,
}

impl ExpressionParser {
    fn peek(&self) -> &Lexeme {
        self.lexemes.get(self.at).unwrap_or(&Lexeme::End)
    }

    fn take(&mut self) -> Lexeme {
        let lexeme = self.peek().clone();
        self.at += 1;
        lexeme
    }

    /// Every recursion of the parser goes through here, so counting the open
    /// calls bounds its stack. Past [`MAX_NESTING_DEPTH`] levels below the top
    /// one the expression is refused instead of overflowing the stack (#1399).
    /// KiCad's own parser is lemon's, with the default stack of 100 entries
    /// (`grammar.lemon` sets no `%stack_size`): kicad-cli 10.0.8 drops a rules
    /// file whose condition nests 97 parentheses.
    fn expression(&mut self, lowest: u8) -> Result<Node, String> {
        if self.depth > MAX_NESTING_DEPTH {
            return Err(format!(
                "the expression is nested deeper than {MAX_NESTING_DEPTH} levels"
            ));
        }
        self.depth += 1;
        let node = self.operators(lowest);
        self.depth -= 1;
        node
    }

    fn operators(&mut self, lowest: u8) -> Result<Node, String> {
        let mut left = self.prefix()?;
        while let Some((op, binds, non_associative)) = binary(self.peek()) {
            if binds < lowest {
                break;
            }
            self.at += 1;
            let right = self.expression(binds + 1)?;
            left = match op {
                "." => Node::Member(Box::new(left), Box::new(right)),
                _ => Node::Binary(op, Box::new(left), Box::new(right)),
            };
            if non_associative && binary(self.peek()).is_some_and(|(_, next, _)| next == binds) {
                return Err("syntax error".to_string());
            }
        }
        Ok(left)
    }

    fn prefix(&mut self) -> Result<Node, String> {
        Ok(match self.take() {
            Lexeme::Op("!") => Node::Not(Box::new(self.expression(NOT_BINDS + 1)?)),
            Lexeme::Op("-") => Node::Negate(Box::new(self.expression(SIGN_BINDS + 1)?)),
            Lexeme::Op("+") => self.expression(SIGN_BINDS + 1)?,
            Lexeme::Value => match self.peek() {
                Lexeme::Unit(unit) => {
                    let unit = *unit;
                    self.at += 1;
                    Node::Number(Some(unit))
                }
                _ => Node::Number(None),
            },
            Lexeme::Str => Node::Str,
            Lexeme::Ident(name) if *self.peek() == Lexeme::Open => {
                self.at += 1;
                let mut arguments = Vec::new();
                if *self.peek() == Lexeme::Close {
                    self.at += 1;
                } else {
                    // `squashParamList`: the left spine of a comma list.
                    let mut list = self.expression(1)?;
                    while let Node::Binary(",", rest, last) = &mut list {
                        arguments.push(std::mem::replace(&mut **last, Node::Str));
                        let rest = std::mem::replace(&mut **rest, Node::Str);
                        list = rest;
                    }
                    arguments.push(list);
                    arguments.reverse();
                    if self.take() != Lexeme::Close {
                        return Err("syntax error".to_string());
                    }
                }
                Node::Call(name, arguments)
            }
            Lexeme::Ident(name) => Node::Ident(name),
            Lexeme::Open => {
                let inner = self.expression(1)?;
                if self.take() != Lexeme::Close {
                    return Err("syntax error".to_string());
                }
                inner
            }
            _ => return Err("syntax error".to_string()),
        })
    }
}

/// `PCBEXPR_UCODE::CreateVarRef`'s items.
fn is_item(name: &str) -> bool {
    name.eq_ignore_ascii_case("null") || matches!(name, "A" | "B" | "AB" | "L")
}

/// What `COMPILER::generateUCode` reports, short of property names.
struct Codegen<'a> {
    numbers: usize,
    bare_number: bool,
    first_unit: Option<usize>,
    properties: &'a mut BTreeSet<String>,
    dependency: Option<RuleDependency>,
}

impl Codegen<'_> {
    /// Walks the tree depth first, left before right, with its own stack: a
    /// chain such as `a && b && c ...` is as deep as it is long (#1399), as
    /// `COMPILER::generateUCode` in KiCad's `libeval_compiler.cpp` walks it.
    fn visit(&mut self, root: &Node) -> Result<(), String> {
        let mut pending = vec![root];
        while let Some(node) = pending.pop() {
            match node {
                Node::Number(unit) => {
                    self.numbers += 1;
                    match unit {
                        Some(unit) => {
                            self.first_unit.get_or_insert(*unit);
                        }
                        None => self.bare_number = true,
                    }
                }
                Node::Negate(inner) => {
                    self.numbers += 1;
                    pending.push(inner);
                }
                Node::Not(inner) => pending.push(inner),
                Node::Str => {}
                Node::Ident(name) if is_item(name) => {}
                Node::Ident(name) => {
                    return Err(format!(
                        "'{name}' is not an item; KiCad's are A, B, AB, L and null"
                    ));
                }
                Node::Call(name, _) => {
                    return Err(format!("{name}() is called on no item, as in A.{name}()"));
                }
                Node::Binary(_, left, right) => {
                    pending.push(right);
                    pending.push(left);
                }
                Node::Member(item, field) => {
                    pending.extend(self.member(item, field)?.iter().rev());
                }
            }
        }
        Ok(())
    }

    /// Checks `item.field`; gives the arguments of a function call to walk next.
    fn member<'n>(&mut self, item: &'n Node, field: &'n Node) -> Result<&'n [Node], String> {
        let Node::Ident(item) = item else {
            return Err("a property or function must follow an item, as in A.Type".into());
        };
        match field {
            Node::Ident(property) => {
                if let Some(dependency) = self.dependency {
                    let independent: &[&str] = match dependency {
                        RuleDependency::NetNames => &["NetClass", "ComponentClass", "Type"],
                        RuleDependency::FootprintSheets {
                            dynamic_component_classes: true,
                        } => &["NetClass", "NetName", "Type"],
                        RuleDependency::FootprintSheets { .. } => ITEM_FIELDS,
                    };
                    if !independent
                        .iter()
                        .any(|name| property.eq_ignore_ascii_case(name))
                    {
                        return Err(format!("cannot classify rule property {property}"));
                    }
                }
                let item_field = ITEM_FIELDS
                    .iter()
                    .any(|field| field.eq_ignore_ascii_case(property));
                if item.eq_ignore_ascii_case("null") {
                    Ok(&[])
                } else if item_field && is_item(item) {
                    if matches!(item.as_str(), "A" | "B") {
                        Ok(&[])
                    } else {
                        Err(format!("'{item}.{property}' is read for A and B only"))
                    }
                } else if is_item(item) {
                    self.properties.insert(property.clone());
                    Ok(&[])
                } else {
                    Err(format!(
                        "'{item}' is not an item; KiCad's are A, B, AB, L and null"
                    ))
                }
            }
            Node::Call(function, arguments) => {
                let dependent: &[&str] = match self.dependency {
                    Some(RuleDependency::NetNames) => &["inDiffPair", "isCoupledDiffPair"],
                    Some(RuleDependency::FootprintSheets {
                        dynamic_component_classes: true,
                    }) => &[
                        "memberOfSheet",
                        "memberOfSheetOrChildren",
                        "hasComponentClass",
                    ],
                    Some(RuleDependency::FootprintSheets { .. }) => {
                        &["memberOfSheet", "memberOfSheetOrChildren"]
                    }
                    None => &[],
                };
                if dependent
                    .iter()
                    .any(|name| function.eq_ignore_ascii_case(name))
                {
                    return Err(format!("rule calls {function}()"));
                }
                if !is_item(item) {
                    return Err(format!(
                        "'{item}' is not an item; KiCad's are A, B, AB, L and null"
                    ));
                }
                let Some((_, takes)) = FUNCTIONS
                    .iter()
                    .find(|(name, _)| name.eq_ignore_ascii_case(function))
                else {
                    return Err(format!("'{function}' is not a function KiCad 10 knows"));
                };
                if arguments.len() < *takes {
                    return Err(format!(
                        "{function}() takes {takes} argument{}",
                        if *takes == 1 { "" } else { "s" }
                    ));
                }
                Ok(arguments)
            }
            _ => Err(format!(
                "only a property or a function can follow '{item}.'"
            )),
        }
    }
}

fn check_rule_expression(text: &str, dependency: RuleDependency) -> Result<(), String> {
    check_expression_with_policy(text, Resolver::Pcb, &mut BTreeSet::new(), Some(dependency))
        .map(|_| ())
}

/// Check one condition, assertion or value as KiCad's compiler reads it, and
/// say what it measures.
pub fn check_expression(
    text: &str,
    resolver: Resolver,
    properties: &mut BTreeSet<String>,
) -> Result<Quantity, String> {
    check_expression_with_policy(text, resolver, properties, None)
}

fn check_expression_with_policy(
    text: &str,
    resolver: Resolver,
    properties: &mut BTreeSet<String>,
    dependency: Option<RuleDependency>,
) -> Result<Quantity, String> {
    let lexemes = lex_expression(text, resolver)?;
    if lexemes.first() == Some(&Lexeme::End) {
        return Ok(Quantity::Unitless);
    }
    let mut parser = ExpressionParser {
        lexemes,
        at: 0,
        depth: 0,
    };
    let tree = parser.expression(1)?;
    if *parser.peek() != Lexeme::End {
        return Err("syntax error".to_string());
    }
    let mut codegen = Codegen {
        numbers: 0,
        bare_number: false,
        first_unit: None,
        properties,
        dependency,
    };
    codegen.visit(&tree)?;
    // KiCad flags a lone number without units, which it would read in nm.
    if resolver == Resolver::Pcb && codegen.numbers == 1 && codegen.bare_number {
        return Err("the number needs units: mm, in, mil, deg, fs or ps".to_string());
    }
    Ok(match codegen.first_unit.map(|unit| PCB_UNITS[unit]) {
        Some("mil" | "mm" | "in") => Quantity::Distance,
        Some("fs" | "ps") => Quantity::Time,
        _ => Quantity::Unitless,
    })
}
