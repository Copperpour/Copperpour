//! ISO-10303-21 (Part 21) STEP reader for computing model and transformed
//! footprint bounding boxes without an external CAD kernel.

use serde::Serialize;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::f64::consts::PI;

const MAX_DEPTH: usize = 64;
const MAX_REP_VISITS: usize = 100_000;
const MAX_ITEM_VISITS: usize = 1_000_000;
const MAX_BSPLINE_SAMPLES_PER_SPAN: usize = 16;
const MAX_BSPLINE_TOTAL_SAMPLES: usize = 1024;
const MAX_BSPLINE_SAMPLE_WORK: usize = 2_000_000;
const MAX_POINT_PUSHES: usize = 50_000_000;
const SHAPE_REPS: &[&str] = &[
    "SHAPE_REPRESENTATION",
    "ADVANCED_BREP_SHAPE_REPRESENTATION",
    "FACETED_BREP_SHAPE_REPRESENTATION",
    "MANIFOLD_SURFACE_SHAPE_REPRESENTATION",
    "NON_MANIFOLD_SURFACE_SHAPE_REPRESENTATION",
    "GEOMETRICALLY_BOUNDED_SURFACE_SHAPE_REPRESENTATION",
    "GEOMETRICALLY_BOUNDED_WIREFRAME_SHAPE_REPRESENTATION",
    "EDGE_BASED_WIREFRAME_SHAPE_REPRESENTATION",
    "SHAPE_REPRESENTATION_WITH_PARAMETERS",
];

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum StepError {
    #[error("{0}")]
    Malformed(String),
    #[error("{reason}")]
    NonFiniteTransform { field: &'static str, reason: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Box3D {
    pub min: [f64; 3],
    pub max: [f64; 3],
    pub size: [f64; 3],
    pub center: [f64; 3],
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Box2D {
    pub min: [f64; 2],
    pub max: [f64; 2],
    pub size: [f64; 2],
    pub center: [f64; 2],
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Affine3 {
    pub lin: [[f64; 3]; 3],
    pub trans: [f64; 3],
}

impl Affine3 {
    pub const IDENTITY: Self = Self {
        lin: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
        trans: [0.0; 3],
    };

    pub fn from_translation(trans: [f64; 3]) -> Self {
        Self {
            lin: Self::IDENTITY.lin,
            trans,
        }
    }

    pub fn from_scale(s: [f64; 3]) -> Self {
        Self {
            lin: [[s[0], 0.0, 0.0], [0.0, s[1], 0.0], [0.0, 0.0, s[2]]],
            trans: [0.0; 3],
        }
    }

    fn from_rot(axis: usize, deg: f64) -> Self {
        let (s, c) = deg.to_radians().sin_cos();
        let lin = match axis {
            0 => [[1.0, 0.0, 0.0], [0.0, c, -s], [0.0, s, c]],
            1 => [[c, 0.0, s], [0.0, 1.0, 0.0], [-s, 0.0, c]],
            _ => [[c, -s, 0.0], [s, c, 0.0], [0.0, 0.0, 1.0]],
        };
        Self {
            lin,
            trans: [0.0; 3],
        }
    }

    /// KiCad's footprint 3D model transform:
    /// `translate(offset) * rotate_z(-rz) * rotate_y(-ry) * rotate_x(-rx) * scale(s)`.
    pub fn from_kicad_model_transform(
        offset: [f64; 3],
        scale: [f64; 3],
        rotate_deg: [f64; 3],
    ) -> Result<Self, StepError> {
        let m = Self::from_translation(offset)
            .mul(&Self::from_rot(2, -rotate_deg[2]))
            .mul(&Self::from_rot(1, -rotate_deg[1]))
            .mul(&Self::from_rot(0, -rotate_deg[0]))
            .mul(&Self::from_scale(scale));
        if !m.is_finite() {
            return Err(StepError::NonFiniteTransform {
                field: "scale",
                reason: "model transform produced non-finite values".into(),
            });
        }
        Ok(m)
    }

    pub fn is_finite(&self) -> bool {
        self.lin.iter().flatten().all(|v| v.is_finite()) && self.trans.iter().all(|v| v.is_finite())
    }

    pub fn mul(&self, rhs: &Self) -> Self {
        let lin = std::array::from_fn(|i| {
            std::array::from_fn(|j| {
                self.lin[i][0] * rhs.lin[0][j]
                    + self.lin[i][1] * rhs.lin[1][j]
                    + self.lin[i][2] * rhs.lin[2][j]
            })
        });
        Self {
            lin,
            trans: self.apply_point(rhs.trans),
        }
    }

    pub fn inverse_rigid(&self) -> Self {
        let lin = std::array::from_fn(|i| std::array::from_fn(|j| self.lin[j][i]));
        let t = self.trans;
        let trans =
            std::array::from_fn(|i| -(lin[i][0] * t[0] + lin[i][1] * t[1] + lin[i][2] * t[2]));
        Self { lin, trans }
    }

    pub fn apply_point(&self, p: [f64; 3]) -> [f64; 3] {
        std::array::from_fn(|i| dot(self.lin[i], p) + self.trans[i])
    }

    pub fn apply_linear(&self, v: [f64; 3]) -> [f64; 3] {
        std::array::from_fn(|i| dot(self.lin[i], v))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct StepModelInfo {
    pub source_length_unit: String,
    pub exact: bool,
    pub approximation_reasons: Vec<String>,
    pub solid_count: usize,
    pub face_count: usize,
    pub edge_count: usize,
    pub vertex_count: usize,
    pub model_bounds_mm: Box3D,
    pub footprint_3d_bounds_mm: Box3D,
    pub footprint_2d_bounds_mm: Box2D,
}

#[derive(Debug, Clone)]
enum Arg {
    Ref(u64),
    Number(f64),
    Str(String),
    Enum(String),
    Null,
    Derived,
    List(Vec<Arg>),
    Typed { name: String, args: Vec<Arg> },
}

#[derive(Debug, Clone)]
struct Clause {
    name: String,
    args: Vec<Arg>,
}

impl Clause {
    fn ref_at(&self, idx: usize) -> Option<u64> {
        match self.args.get(idx) {
            Some(Arg::Ref(r)) => Some(*r),
            _ => None,
        }
    }
    fn list_at(&self, idx: usize) -> Option<&[Arg]> {
        match self.args.get(idx) {
            Some(Arg::List(v)) => Some(v),
            _ => None,
        }
    }
    fn num_at(&self, idx: usize) -> Option<f64> {
        match self.args.get(idx) {
            Some(Arg::Number(v)) => Some(*v),
            _ => None,
        }
    }
    fn enum_at(&self, idx: usize) -> Option<&str> {
        match self.args.get(idx) {
            Some(Arg::Enum(s)) => Some(s),
            _ => None,
        }
    }
    fn str_at(&self, idx: usize) -> Option<&str> {
        match self.args.get(idx) {
            Some(Arg::Str(s)) => Some(s),
            _ => None,
        }
    }
    fn refs_at(&self, idx: usize) -> impl Iterator<Item = u64> + '_ {
        self.list_at(idx)
            .into_iter()
            .flatten()
            .filter_map(|a| match a {
                Arg::Ref(r) => Some(*r),
                _ => None,
            })
    }
}

#[derive(Debug, Clone)]
struct Entity {
    clauses: Vec<Clause>,
}

impl Entity {
    fn simple(&self) -> Option<&Clause> {
        (self.clauses.len() == 1).then(|| &self.clauses[0])
    }
    fn clause(&self, name: &str) -> Option<&Clause> {
        self.clauses.iter().find(|c| c.name == name)
    }
    fn has(&self, name: &str) -> bool {
        self.clause(name).is_some()
    }
}

#[derive(Debug, Clone)]
struct LengthUnit {
    name: String,
    mm_per_unit: f64,
}

fn nz(v: f64) -> f64 {
    if v == 0.0 { 0.0 } else { v }
}
fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn vec_norm(v: [f64; 3]) -> Option<[f64; 3]> {
    let len = dot(v, v).sqrt();
    (len.is_finite() && len > 0.0).then(|| [v[0] / len, v[1] / len, v[2] / len])
}
fn malformed(msg: impl Into<String>) -> StepError {
    StepError::Malformed(msg.into())
}

struct Accumulator {
    min: [f64; 3],
    max: [f64; 3],
    has_point: bool,
    non_finite_field: Option<&'static str>,
}

impl Accumulator {
    fn new(non_finite_field: Option<&'static str>) -> Self {
        Self {
            min: [f64::INFINITY; 3],
            max: [f64::NEG_INFINITY; 3],
            has_point: false,
            non_finite_field,
        }
    }

    fn non_finite(&self, what: &str) -> StepError {
        if let Some(field) = self.non_finite_field {
            StepError::NonFiniteTransform {
                field,
                reason: format!("transformed {what} overflowed to non-finite values"),
            }
        } else {
            malformed(format!("STEP {what} contains non-finite values"))
        }
    }

    fn push(&mut self, p: [f64; 3]) -> Result<(), StepError> {
        for (i, &v) in p.iter().enumerate() {
            if !v.is_finite() {
                return Err(self.non_finite("model coordinates"));
            }
            self.min[i] = self.min[i].min(v);
            self.max[i] = self.max[i].max(v);
        }
        self.has_point = true;
        Ok(())
    }

    fn finish(self) -> Result<Box3D, StepError> {
        if !self.has_point {
            return Err(malformed("STEP file contains no measurable geometry"));
        }
        let min = self.min.map(nz);
        let max = self.max.map(nz);
        let size = std::array::from_fn(|i| nz(max[i] - min[i]));
        let center = std::array::from_fn(|i| nz(f64::midpoint(min[i], max[i])));
        if !size.iter().chain(&center).all(|v| v.is_finite()) {
            return Err(self.non_finite("bounding box"));
        }
        Ok(Box3D {
            min,
            max,
            size,
            center,
        })
    }
}

fn to_footprint_2d(b: Box3D) -> Box2D {
    // KiCad 3D frame is Y-up; footprint-local 2D frame is Y-down (y_2d = -y_3d).
    let min = [nz(b.min[0]), nz(-b.max[1])];
    let max = [nz(b.max[0]), nz(-b.min[1])];
    let size = [b.size[0], b.size[1]];
    let center = [b.center[0], nz(-b.center[1])];
    Box2D {
        min,
        max,
        size,
        center,
    }
}

/// Parse a STEP ISO-10303-21 text and compute model and transformed bounds.
pub fn read_step_info(
    source: &str,
    offset_mm: [f64; 3],
    scale: [f64; 3],
    rotate_deg: [f64; 3],
) -> Result<StepModelInfo, StepError> {
    read_step_info_with_point_limit(source, offset_mm, scale, rotate_deg, MAX_POINT_PUSHES)
}

fn read_step_info_with_point_limit(
    source: &str,
    offset_mm: [f64; 3],
    scale: [f64; 3],
    rotate_deg: [f64; 3],
    max_point_pushes: usize,
) -> Result<StepModelInfo, StepError> {
    let kicad = Affine3::from_kicad_model_transform(offset_mm, scale, rotate_deg)?;
    let stripped = strip_comments(source)?;
    let entities = parse_entities(extract_data_section(&stripped)?)?;
    let default_unit = find_default_length_unit(&entities)?;
    let context_units = resolve_context_units(&entities)?;
    let rep_units: HashMap<u64, LengthUnit> = entities
        .iter()
        .filter_map(|(&id, ent)| {
            let ctx = shape_rep_clause(ent)?.ref_at(2)?;
            Some((id, context_units.get(&ctx)?.clone()))
        })
        .collect();
    let graph = build_shape_graph(&entities, &rep_units, &default_unit)?;
    let has_non_unit_scale = scale != [1.0; 3];
    let lin_field = if has_non_unit_scale {
        "scale"
    } else {
        "rotate"
    };
    let mut ctx = Traversal {
        entities: &entities,
        rep_units: &rep_units,
        default_unit: &default_unit,
        graph: &graph,
        kicad,
        lin_field,
        model_acc: Accumulator::new(None),
        fp_acc: Accumulator::new(Some(lin_field)),
        reasons: BTreeSet::new(),
        solid_count: 0,
        face_count: 0,
        edge_count: 0,
        vertex_count: 0,
        rep_visits: 0,
        item_visits: 0,
        bspline_sample_work: 0,
        point_pushes: 0,
        max_point_pushes,
    };
    if graph.skipped_unsupported_reps {
        ctx.reasons.insert("unsupported_representations".into());
    }
    for &root in &graph.roots {
        ctx.visit_rep(root, Affine3::IDENTITY, &mut vec![root])?;
    }
    let solid_count = ctx.solid_count;
    let face_count = ctx.face_count;
    let edge_count = ctx.edge_count;
    let vertex_count = ctx.vertex_count;
    let model_bounds_mm = ctx.model_acc.finish()?;
    let footprint_3d_bounds_mm = ctx.fp_acc.finish()?;
    let footprint_2d_bounds_mm = to_footprint_2d(footprint_3d_bounds_mm);
    let approximation_reasons: Vec<String> = ctx.reasons.into_iter().collect();
    Ok(StepModelInfo {
        source_length_unit: default_unit.name,
        exact: approximation_reasons.is_empty(),
        approximation_reasons,
        solid_count,
        face_count,
        edge_count,
        vertex_count,
        model_bounds_mm,
        footprint_3d_bounds_mm,
        footprint_2d_bounds_mm,
    })
}

fn strip_comments(source: &str) -> Result<std::borrow::Cow<'_, str>, StepError> {
    let b = source.as_bytes();
    if !source.contains("/*") {
        let (mut i, mut in_str) = (0, false);
        while i < b.len() {
            if b[i] == b'\'' {
                if in_str && b.get(i + 1) == Some(&b'\'') {
                    i += 2;
                    continue;
                }
                in_str = !in_str;
            }
            i += 1;
        }
        if in_str {
            return Err(malformed("unterminated STEP string literal"));
        }
        return Ok(std::borrow::Cow::Borrowed(source));
    }
    let mut out = String::with_capacity(source.len());
    let (mut i, mut in_str) = (0, false);
    while i < b.len() {
        if in_str {
            let ch = source[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
            if ch == '\'' {
                if b.get(i) == Some(&b'\'') {
                    out.push('\'');
                    i += 1;
                } else {
                    in_str = false;
                }
            }
        } else if b[i] == b'\'' {
            in_str = true;
            out.push('\'');
            i += 1;
        } else if b[i] == b'/' && b.get(i + 1) == Some(&b'*') {
            i += 2;
            while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                i += 1;
            }
            if i + 1 >= b.len() {
                return Err(malformed("unterminated STEP block comment"));
            }
            i += 2;
            out.push(' ');
        } else {
            let ch = source[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    if in_str {
        return Err(malformed("unterminated STEP string literal"));
    }
    Ok(std::borrow::Cow::Owned(out))
}

fn split_keyword<'a>(input: &'a str, kw: &str) -> Option<(&'a str, &'a str)> {
    let b = input.as_bytes();
    let kw_b = kw.as_bytes();
    let (mut i, mut in_str) = (0, false);
    while i < b.len() {
        if in_str {
            if b[i] == b'\'' {
                if b.get(i + 1) == Some(&b'\'') {
                    i += 2;
                } else {
                    i += 1;
                    in_str = false;
                }
            } else {
                i += 1;
            }
        } else if b[i] == b'\'' {
            in_str = true;
            i += 1;
        } else if b[i..].starts_with(kw_b)
            && (i == 0
                || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_' || b[i - 1] == b'-'))
        {
            return Some((&input[..i], &input[i + kw.len()..]));
        } else {
            i += 1;
        }
    }
    None
}

fn extract_data_section(text: &str) -> Result<&str, StepError> {
    let t = text.trim_start_matches('\u{feff}').trim();
    let inner = t
        .strip_prefix("ISO-10303-21;")
        .ok_or_else(|| malformed("missing ISO-10303-21; file header marker"))?
        .strip_suffix("END-ISO-10303-21;")
        .ok_or_else(|| malformed("missing END-ISO-10303-21; file footer marker"))?;
    let (before_hdr, rest) =
        split_keyword(inner, "HEADER;").ok_or_else(|| malformed("missing HEADER; section"))?;
    if !before_hdr.trim().is_empty() {
        return Err(malformed("unexpected content before HEADER; section"));
    }
    let (_, after_hdr) = split_keyword(rest, "ENDSEC;")
        .ok_or_else(|| malformed("missing ENDSEC; for HEADER section"))?;
    let (between, after_data) =
        split_keyword(after_hdr, "DATA;").ok_or_else(|| malformed("missing DATA; section"))?;
    if !between.trim().is_empty() {
        return Err(malformed(
            "unexpected content between HEADER and DATA sections",
        ));
    }
    let (data_body, trailing) = split_keyword(after_data, "ENDSEC;")
        .ok_or_else(|| malformed("missing ENDSEC; for DATA section"))?;
    if !trailing.trim().is_empty() {
        return Err(malformed("unexpected content after DATA ENDSEC;"));
    }
    Ok(data_body)
}

struct Parser<'a> {
    b: &'a [u8],
    src: &'a str,
    pos: usize,
}

impl<'a> Parser<'a> {
    fn skip_ws(&mut self) {
        while self.pos < self.b.len() && self.b[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }
    fn peek(&self) -> Option<u8> {
        self.b.get(self.pos).copied()
    }
    fn expect(&mut self, ch: u8) -> Result<(), StepError> {
        self.skip_ws();
        if self.peek() == Some(ch) {
            self.pos += 1;
            Ok(())
        } else {
            Err(malformed(format!(
                "expected '{}' in STEP DATA section",
                ch as char
            )))
        }
    }
    fn take_while(&mut self, pred: impl Fn(u8) -> bool) -> &'a str {
        let start = self.pos;
        while self.pos < self.b.len() && pred(self.b[self.pos]) {
            self.pos += 1;
        }
        &self.src[start..self.pos]
    }
    fn parse_u64(&mut self) -> Result<u64, StepError> {
        self.skip_ws();
        self.take_while(|c| c.is_ascii_digit())
            .parse::<u64>()
            .map_err(|_| malformed("invalid integer entity ID"))
    }
    fn parse_ident(&mut self) -> Result<String, StepError> {
        self.skip_ws();
        let s = self.take_while(|c| c.is_ascii_alphanumeric() || c == b'_');
        if s.is_empty() {
            return Err(malformed("expected STEP keyword"));
        }
        Ok(s.to_ascii_uppercase())
    }
    fn parse_string(&mut self) -> Result<String, StepError> {
        self.expect(b'\'')?;
        let mut s = String::new();
        while self.pos < self.b.len() {
            let ch = self.src[self.pos..].chars().next().unwrap();
            self.pos += ch.len_utf8();
            if ch == '\'' {
                if self.peek() == Some(b'\'') {
                    s.push('\'');
                    self.pos += 1;
                } else {
                    return Ok(s);
                }
            } else {
                s.push(ch);
            }
        }
        Err(malformed("unterminated string"))
    }
    fn parse_number(&mut self) -> Result<f64, StepError> {
        self.skip_ws();
        let start = self.pos;
        if matches!(self.peek(), Some(b'+' | b'-')) {
            self.pos += 1;
        }
        self.take_while(|c| c.is_ascii_digit());
        if self.peek() == Some(b'.') {
            self.pos += 1;
            self.take_while(|c| c.is_ascii_digit());
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            self.take_while(|c| c.is_ascii_digit());
        }
        let tok = &self.src[start..self.pos];
        tok.parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
            .ok_or_else(|| malformed(format!("invalid or non-finite numeric literal '{tok}'")))
    }
    fn parse_arg_list(&mut self, depth: usize) -> Result<Vec<Arg>, StepError> {
        if depth > MAX_DEPTH {
            return Err(malformed("STEP nesting exceeds maximum depth"));
        }
        self.expect(b'(')?;
        self.skip_ws();
        if self.peek() == Some(b')') {
            self.pos += 1;
            return Ok(Vec::new());
        }
        let mut args = Vec::new();
        loop {
            args.push(self.parse_arg(depth + 1)?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b')') => {
                    self.pos += 1;
                    return Ok(args);
                }
                _ => return Err(malformed("expected ',' or ')' in STEP argument list")),
            }
        }
    }
    fn parse_arg(&mut self, depth: usize) -> Result<Arg, StepError> {
        self.skip_ws();
        match self.peek() {
            Some(b'#') => {
                self.pos += 1;
                Ok(Arg::Ref(self.parse_u64()?))
            }
            Some(b'$') => {
                self.pos += 1;
                Ok(Arg::Null)
            }
            Some(b'*') => {
                self.pos += 1;
                Ok(Arg::Derived)
            }
            Some(b'\'') => Ok(Arg::Str(self.parse_string()?)),
            Some(b'.') => {
                self.pos += 1;
                let name = self
                    .take_while(|c| c.is_ascii_alphanumeric() || c == b'_')
                    .to_ascii_uppercase();
                if name.is_empty() {
                    return Err(malformed("empty STEP enum literal"));
                }
                self.expect(b'.')?;
                Ok(Arg::Enum(name))
            }
            Some(b'(') => Ok(Arg::List(self.parse_arg_list(depth)?)),
            Some(b'+' | b'-' | b'0'..=b'9') => Ok(Arg::Number(self.parse_number()?)),
            Some(b'A'..=b'Z' | b'a'..=b'z' | b'_') => Ok(Arg::Typed {
                name: self.parse_ident()?,
                args: self.parse_arg_list(depth)?,
            }),
            other => Err(malformed(format!(
                "unexpected token {other:?} in STEP argument"
            ))),
        }
    }
    fn parse_clause(&mut self) -> Result<Clause, StepError> {
        Ok(Clause {
            name: self.parse_ident()?,
            args: self.parse_arg_list(0)?,
        })
    }
    fn parse_entity(&mut self) -> Result<(u64, Entity), StepError> {
        self.expect(b'#')?;
        let id = self.parse_u64()?;
        self.expect(b'=')?;
        self.skip_ws();
        let clauses = if self.peek() == Some(b'(') {
            self.pos += 1;
            let mut cs = Vec::new();
            loop {
                self.skip_ws();
                if self.peek() == Some(b')') {
                    self.pos += 1;
                    break;
                }
                if cs.len() >= MAX_DEPTH {
                    return Err(malformed(format!(
                        "complex entity #{id} exceeds maximum clause count"
                    )));
                }
                cs.push(self.parse_clause()?);
            }
            if cs.is_empty() {
                return Err(malformed(format!("empty complex entity #{id}")));
            }
            cs
        } else {
            vec![self.parse_clause()?]
        };
        self.expect(b';')?;
        Ok((id, Entity { clauses }))
    }
}

fn parse_entities(data: &str) -> Result<HashMap<u64, Entity>, StepError> {
    let mut p = Parser {
        b: data.as_bytes(),
        src: data,
        pos: 0,
    };
    let mut map = HashMap::new();
    loop {
        p.skip_ws();
        if p.pos >= p.b.len() {
            break;
        }
        let (id, ent) = p.parse_entity()?;
        if map.insert(id, ent).is_some() {
            return Err(malformed(format!("duplicate entity ID #{id}")));
        }
    }
    Ok(map)
}

fn si_prefix(prefix: Option<&str>) -> Option<(f64, &'static str)> {
    Some(match prefix {
        None => (1.0, "metre"),
        Some("EXA") => (1e18, "exametre"),
        Some("PETA") => (1e15, "petametre"),
        Some("TERA") => (1e12, "terametre"),
        Some("GIGA") => (1e9, "gigametre"),
        Some("MEGA") => (1e6, "megametre"),
        Some("KILO") => (1e3, "kilometre"),
        Some("HECTO") => (1e2, "hectometre"),
        Some("DECA") => (1e1, "decametre"),
        Some("DECI") => (1e-1, "decimetre"),
        Some("CENTI") => (1e-2, "centimetre"),
        Some("MILLI") => (1e-3, "millimetre"),
        Some("MICRO") => (1e-6, "micrometre"),
        Some("NANO") => (1e-9, "nanometre"),
        Some("PICO") => (1e-12, "picometre"),
        Some("FEMTO") => (1e-15, "femtometre"),
        Some("ATTO") => (1e-18, "attometre"),
        Some(_) => return None,
    })
}

fn resolve_length_unit(
    entities: &HashMap<u64, Entity>,
    unit_id: u64,
    visited: &mut HashSet<u64>,
) -> Result<Option<LengthUnit>, StepError> {
    if visited.len() >= MAX_DEPTH {
        return Err(malformed("STEP length unit nesting exceeds maximum depth"));
    }
    if !visited.insert(unit_id) {
        return Err(malformed("cyclic length unit definition"));
    }
    let res = (|| {
        let Some(ent) = entities.get(&unit_id).filter(|e| e.has("LENGTH_UNIT")) else {
            return Ok(None);
        };
        if let Some(conv) = ent.clause("CONVERSION_BASED_UNIT") {
            let measure_id = conv
                .ref_at(1)
                .ok_or_else(|| malformed("CONVERSION_BASED_UNIT is missing measure reference"))?;
            let m = entities
                .get(&measure_id)
                .and_then(|e| {
                    e.clause("LENGTH_MEASURE_WITH_UNIT")
                        .filter(|c| !c.args.is_empty())
                        .or_else(|| e.clause("MEASURE_WITH_UNIT"))
                })
                .ok_or_else(|| {
                    malformed(format!(
                        "entity #{measure_id} is not a LENGTH_MEASURE_WITH_UNIT"
                    ))
                })?;
            let factor = match m.args.first() {
                Some(Arg::Typed { name, args }) if name == "LENGTH_MEASURE" => match args.first() {
                    Some(Arg::Number(v)) => *v,
                    _ => return Err(malformed("invalid LENGTH_MEASURE value")),
                },
                Some(Arg::Number(v)) => *v,
                _ => return Err(malformed("invalid conversion factor in length unit")),
            };
            if !factor.is_finite() || factor <= 0.0 {
                return Err(malformed(
                    "length unit conversion factor must be finite and positive",
                ));
            }
            let base_id = m
                .ref_at(1)
                .ok_or_else(|| malformed("length unit conversion is missing base unit"))?;
            let base = resolve_length_unit(entities, base_id, visited)?
                .ok_or_else(|| malformed("unrecognized base unit in length unit conversion"))?;
            let name = conv
                .str_at(0)
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .unwrap_or(base.name);
            let mm_per_unit = factor * base.mm_per_unit;
            if !mm_per_unit.is_finite() || mm_per_unit <= 0.0 {
                return Err(malformed(
                    "length unit conversion factor overflowed to non-finite or non-positive value",
                ));
            }
            return Ok(Some(LengthUnit { name, mm_per_unit }));
        }
        let si = ent
            .clause("SI_UNIT")
            .ok_or_else(|| malformed(format!("unrecognized LENGTH_UNIT definition #{unit_id}")))?;
        let prefix = match si.args.first() {
            Some(Arg::Enum(p)) => Some(p.as_str()),
            Some(Arg::Null) | None => None,
            _ => return Err(malformed("invalid SI_UNIT prefix on LENGTH_UNIT")),
        };
        let unit_name = si
            .enum_at(1)
            .ok_or_else(|| malformed("missing SI_UNIT base name on LENGTH_UNIT"))?;
        if unit_name != "METRE" {
            return Err(malformed(format!(
                "unrecognized LENGTH_UNIT SI name '.{unit_name}.'"
            )));
        }
        let (factor, name) = si_prefix(prefix).ok_or_else(|| {
            malformed(format!(
                "unrecognized SI prefix '.{}.' on LENGTH_UNIT",
                prefix.unwrap_or("")
            ))
        })?;
        Ok(Some(LengthUnit {
            name: name.into(),
            mm_per_unit: factor * 1000.0,
        }))
    })();
    visited.remove(&unit_id);
    res
}

fn find_default_length_unit(entities: &HashMap<u64, Entity>) -> Result<LengthUnit, StepError> {
    let mut ids: Vec<u64> = entities.keys().copied().collect();
    ids.sort_unstable();
    for id in ids {
        if let Some(guac) = entities[&id].clause("GLOBAL_UNIT_ASSIGNED_CONTEXT") {
            for uid in guac.refs_at(0) {
                if let Some(lu) = resolve_length_unit(entities, uid, &mut HashSet::new())? {
                    return Ok(lu);
                }
            }
        }
    }
    Err(malformed(
        "STEP file is missing a recognized LENGTH_UNIT in GLOBAL_UNIT_ASSIGNED_CONTEXT",
    ))
}

fn resolve_context_units(
    entities: &HashMap<u64, Entity>,
) -> Result<HashMap<u64, LengthUnit>, StepError> {
    let mut ids: Vec<u64> = entities.keys().copied().collect();
    ids.sort_unstable();
    let mut out = HashMap::new();
    for id in ids {
        let Some(guac) = entities[&id].clause("GLOBAL_UNIT_ASSIGNED_CONTEXT") else {
            continue;
        };
        for uid in guac.refs_at(0) {
            if let Some(lu) = resolve_length_unit(entities, uid, &mut HashSet::new())? {
                out.insert(id, lu);
                break;
            }
        }
    }
    Ok(out)
}

fn shape_rep_clause(ent: &Entity) -> Option<&Clause> {
    ent.clauses
        .iter()
        .find(|c| SHAPE_REPS.contains(&c.name.as_str()))
}

struct RepEdge {
    child_rep: u64,
    transform: Affine3,
}

struct ShapeGraph {
    children: HashMap<u64, Vec<RepEdge>>,
    roots: Vec<u64>,
    skipped_unsupported_reps: bool,
}

fn scale_placement_to_mm(mut m: Affine3, scale_mm: f64) -> Result<Affine3, StepError> {
    m.trans = m.trans.map(|v| v * scale_mm);
    if !m.is_finite() {
        return Err(malformed(
            "STEP assembly placement overflowed to non-finite values",
        ));
    }
    Ok(m)
}

fn build_shape_graph(
    entities: &HashMap<u64, Entity>,
    rep_units: &HashMap<u64, LengthUnit>,
    default_unit: &LengthUnit,
) -> Result<ShapeGraph, StepError> {
    let rep_scale = |id: u64| rep_units.get(&id).unwrap_or(default_unit).mm_per_unit;
    let mut shape_reps = BTreeSet::new();
    let mut rep_items: HashMap<u64, HashSet<u64>> = HashMap::new();
    for (&id, ent) in entities {
        if let Some(c) = shape_rep_clause(ent) {
            shape_reps.insert(id);
            rep_items.insert(id, c.refs_at(1).collect());
        }
    }
    let mut rep_to_pd = HashMap::new();
    let mut skipped_unsupported_reps = false;
    for ent in entities.values() {
        if let Some(sdr) = ent.clause("SHAPE_DEFINITION_REPRESENTATION")
            && let (Some(pds_id), Some(rep_id)) = (sdr.ref_at(0), sdr.ref_at(1))
            && let Some(pd_id) = entities
                .get(&pds_id)
                .and_then(|e| e.clause("PRODUCT_DEFINITION_SHAPE"))
                .and_then(|p| p.ref_at(2))
        {
            if shape_reps.contains(&rep_id) {
                rep_to_pd.insert(rep_id, pd_id);
            } else if !entities.get(&rep_id).is_some_and(|e| {
                e.clauses
                    .iter()
                    .any(|c| c.name.contains("PRESENTATION_REPRESENTATION"))
            }) {
                skipped_unsupported_reps = true;
            }
        }
    }

    let mut children: HashMap<u64, Vec<RepEdge>> = HashMap::new();
    let mut has_parent = HashSet::new();
    let mut linked_srr_ids = HashSet::new();
    let link = |children: &mut HashMap<u64, Vec<RepEdge>>,
                has_parent: &mut HashSet<u64>,
                p: u64,
                c: u64,
                transform: Affine3| {
        children.entry(p).or_default().push(RepEdge {
            child_rep: c,
            transform,
        });
        has_parent.insert(c);
    };

    let resolve_rr_transform = |srr_ent: &Entity,
                                parent_rep: u64,
                                child_rep: u64,
                                r1_is_child: bool|
     -> Result<Affine3, StepError> {
        let Some(rrwt) = srr_ent.clause("REPRESENTATION_RELATIONSHIP_WITH_TRANSFORMATION") else {
            return Ok(Affine3::IDENTITY);
        };
        let op_id = rrwt.ref_at(0).ok_or_else(|| {
            malformed(
                "REPRESENTATION_RELATIONSHIP_WITH_TRANSFORMATION is missing operator reference",
            )
        })?;
        let op_ent = entities
            .get(&op_id)
            .ok_or_else(|| malformed(format!("missing transformation operator entity #{op_id}")))?;
        if let Some(idt) = op_ent.clause("ITEM_DEFINED_TRANSFORMATION") {
            let (Some(i1), Some(i2)) = (idt.ref_at(2), idt.ref_at(3)) else {
                return Err(malformed(format!(
                    "ITEM_DEFINED_TRANSFORMATION #{op_id} is missing placement references"
                )));
            };
            let m1 = read_placement(entities, i1).ok_or_else(|| {
                malformed(format!(
                    "ITEM_DEFINED_TRANSFORMATION #{op_id} references unreadable placement #{i1}"
                ))
            })?;
            let m2 = read_placement(entities, i2).ok_or_else(|| {
                malformed(format!(
                    "ITEM_DEFINED_TRANSFORMATION #{op_id} references unreadable placement #{i2}"
                ))
            })?;
            let c_has = |id: u64| rep_items.get(&child_rep).is_some_and(|s| s.contains(&id));
            let p_has = |id: u64| rep_items.get(&parent_rep).is_some_and(|s| s.contains(&id));
            let (i1_c2p, i2_c2p) = (c_has(i1) && p_has(i2), c_has(i2) && p_has(i1));
            let (c_mm, p_mm) = (rep_scale(child_rep), rep_scale(parent_rep));
            let (m_child, m_parent) = if i1_c2p && !i2_c2p || (i1_c2p == i2_c2p && r1_is_child) {
                (
                    scale_placement_to_mm(m1, c_mm)?,
                    scale_placement_to_mm(m2, p_mm)?,
                )
            } else {
                (
                    scale_placement_to_mm(m2, c_mm)?,
                    scale_placement_to_mm(m1, p_mm)?,
                )
            };
            let xf = m_parent.mul(&m_child.inverse_rigid());
            if !xf.is_finite() {
                return Err(malformed(
                    "STEP assembly transform overflowed to non-finite values",
                ));
            }
            return Ok(xf);
        }
        if let Some(op) = read_cartesian_transform_op(entities, op_id) {
            return scale_placement_to_mm(op, rep_scale(parent_rep));
        }
        Err(malformed(format!(
            "unsupported or unreadable transformation operator #{op_id}"
        )))
    };

    // 1. CONTEXT_DEPENDENT_SHAPE_REPRESENTATION (assembly edges with transforms).
    for ent in entities.values() {
        let Some(cdsr) = ent.clause("CONTEXT_DEPENDENT_SHAPE_REPRESENTATION") else {
            continue;
        };
        let (Some(srr_id), Some(pds_id)) = (cdsr.ref_at(0), cdsr.ref_at(1)) else {
            continue;
        };
        let Some(srr_ent) = entities.get(&srr_id) else {
            continue;
        };
        let Some(rr) = srr_ent.clause("REPRESENTATION_RELATIONSHIP") else {
            continue;
        };
        let (Some(r1), Some(r2)) = (rr.ref_at(2), rr.ref_at(3)) else {
            continue;
        };
        if !shape_reps.contains(&r1) || !shape_reps.contains(&r2) {
            continue;
        }
        let nauo = entities
            .get(&pds_id)
            .and_then(|e| e.clause("PRODUCT_DEFINITION_SHAPE"))
            .and_then(|p| p.ref_at(2))
            .and_then(|id| entities.get(&id))
            .and_then(|e| e.clause("NEXT_ASSEMBLY_USAGE_OCCURRENCE"));
        let r1_is_child = !matches!(
            (
                nauo.and_then(|n| n.ref_at(3)),
                nauo.and_then(|n| n.ref_at(4)),
                rep_to_pd.get(&r1).copied(),
                rep_to_pd.get(&r2).copied(),
            ),
            (Some(rel), Some(reld), pd1, pd2) if pd2 == Some(reld) && pd1 == Some(rel)
        );
        let (parent_rep, child_rep) = if r1_is_child { (r2, r1) } else { (r1, r2) };
        let transform = resolve_rr_transform(srr_ent, parent_rep, child_rep, r1_is_child)?;
        linked_srr_ids.insert(srr_id);
        link(
            &mut children,
            &mut has_parent,
            parent_rep,
            child_rep,
            transform,
        );
    }

    // 2. Standalone SHAPE_REPRESENTATION_RELATIONSHIP /
    //    REPRESENTATION_RELATIONSHIP_WITH_TRANSFORMATION not linked by a CDSR.
    for (&srr_id, ent) in entities {
        if linked_srr_ids.contains(&srr_id) {
            continue;
        }
        let rr = if let Some(srr) = ent.clause("SHAPE_REPRESENTATION_RELATIONSHIP") {
            ent.clause("REPRESENTATION_RELATIONSHIP").unwrap_or(srr)
        } else if ent.has("REPRESENTATION_RELATIONSHIP_WITH_TRANSFORMATION") {
            let Some(rr) = ent.clause("REPRESENTATION_RELATIONSHIP") else {
                continue;
            };
            rr
        } else {
            continue;
        };
        let (Some(r1), Some(r2)) = (rr.ref_at(2), rr.ref_at(3)) else {
            continue;
        };
        if !shape_reps.contains(&r1) || !shape_reps.contains(&r2) {
            continue;
        }
        let is_generic = |id: u64| {
            entities
                .get(&id)
                .and_then(Entity::simple)
                .is_some_and(|c| c.name == "SHAPE_REPRESENTATION")
        };
        let r1_is_child = !(is_generic(r1) && !is_generic(r2));
        let (p, c) = if r1_is_child { (r2, r1) } else { (r1, r2) };
        let transform = resolve_rr_transform(ent, p, c, r1_is_child)?;
        link(&mut children, &mut has_parent, p, c, transform);
    }

    // 3. MAPPED_ITEM -> REPRESENTATION_MAP.
    for (&parent_rep, ent) in entities {
        let Some(clause) = shape_rep_clause(ent) else {
            continue;
        };
        for item_id in clause.refs_at(1) {
            let Some(mi) = entities.get(&item_id).and_then(|e| e.clause("MAPPED_ITEM")) else {
                continue;
            };
            let (Some(rm_id), Some(target_id)) = (mi.ref_at(1), mi.ref_at(2)) else {
                return Err(malformed(format!(
                    "MAPPED_ITEM #{item_id} is missing map or target reference"
                )));
            };
            let Some(rm) = entities
                .get(&rm_id)
                .and_then(|e| e.clause("REPRESENTATION_MAP"))
            else {
                return Err(malformed(format!(
                    "MAPPED_ITEM #{item_id} references missing REPRESENTATION_MAP #{rm_id}"
                )));
            };
            let (Some(origin_id), Some(child_rep)) = (rm.ref_at(0), rm.ref_at(1)) else {
                return Err(malformed(format!(
                    "REPRESENTATION_MAP #{rm_id} is missing origin or mapped representation"
                )));
            };
            if shape_reps.contains(&child_rep) {
                let origin = read_placement(entities, origin_id).ok_or_else(|| {
                    malformed(format!(
                        "REPRESENTATION_MAP #{rm_id} references unreadable origin placement #{origin_id}"
                    ))
                })?;
                let origin_mm = scale_placement_to_mm(origin, rep_scale(child_rep))?;
                let target_mm = if let Some(target) = read_placement(entities, target_id) {
                    scale_placement_to_mm(target, rep_scale(parent_rep))?
                } else if let Some(op) = read_cartesian_transform_op(entities, target_id) {
                    scale_placement_to_mm(op, rep_scale(parent_rep))?
                } else {
                    return Err(malformed(format!(
                        "MAPPED_ITEM #{item_id} references unreadable target transform #{target_id}"
                    )));
                };
                let xf = target_mm.mul(&origin_mm.inverse_rigid());
                if !xf.is_finite() {
                    return Err(malformed(
                        "STEP MAPPED_ITEM transform overflowed to non-finite values",
                    ));
                }
                link(&mut children, &mut has_parent, parent_rep, child_rep, xf);
            } else {
                skipped_unsupported_reps = true;
            }
        }
    }

    let roots: Vec<u64> = shape_reps
        .iter()
        .copied()
        .filter(|id| !has_parent.contains(id))
        .collect();
    let mut in_degree: HashMap<u64, usize> = shape_reps.iter().map(|&id| (id, 0)).collect();
    for edge in children.values().flatten() {
        *in_degree.entry(edge.child_rep).or_default() += 1;
    }
    let mut queue: std::collections::VecDeque<u64> = roots.iter().copied().collect();
    let mut visited = 0usize;
    while let Some(u) = queue.pop_front() {
        visited += 1;
        for edge in children.get(&u).into_iter().flatten() {
            if let Some(deg) = in_degree.get_mut(&edge.child_rep) {
                *deg -= 1;
                if *deg == 0 {
                    queue.push_back(edge.child_rep);
                }
            }
        }
    }
    if visited < shape_reps.len() {
        return Err(malformed("cyclic STEP assembly reference detected"));
    }
    Ok(ShapeGraph {
        children,
        roots,
        skipped_unsupported_reps,
    })
}

fn read_vec3(entities: &HashMap<u64, Entity>, id: u64, kind: &str) -> Option<[f64; 3]> {
    let coords = entities.get(&id)?.clause(kind)?.list_at(1)?;
    if !(2..=3).contains(&coords.len()) {
        return None;
    }
    let num = |a: &Arg| match a {
        Arg::Number(v) if v.is_finite() => Some(*v),
        _ => None,
    };
    let x = num(&coords[0])?;
    let y = num(&coords[1])?;
    let z = match coords.get(2) {
        Some(a) => num(a)?,
        None => 0.0,
    };
    Some([x, y, z])
}
fn read_point(entities: &HashMap<u64, Entity>, id: u64) -> Option<[f64; 3]> {
    read_vec3(entities, id, "CARTESIAN_POINT")
}
fn read_dir(entities: &HashMap<u64, Entity>, id: u64) -> Option<[f64; 3]> {
    read_vec3(entities, id, "DIRECTION").and_then(vec_norm)
}
fn orthogonal_axis(z: [f64; 3]) -> [f64; 3] {
    // ISO-10303-42 first_proj_axis: project reference axis orthogonal to z.
    let ref_v = if z[0].abs() < 0.9 {
        [1.0, 0.0, 0.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let p = dot(ref_v, z);
    vec_norm(std::array::from_fn(|i| ref_v[i] - p * z[i])).unwrap_or([1.0, 0.0, 0.0])
}
fn optional_dir(
    entities: &HashMap<u64, Entity>,
    arg: Option<&Arg>,
) -> Result<Option<[f64; 3]>, ()> {
    match arg {
        None | Some(Arg::Null) => Ok(None),
        Some(Arg::Ref(r)) => read_dir(entities, *r).map(Some).ok_or(()),
        _ => Err(()),
    }
}
fn optional_scale(arg: Option<&Arg>) -> Result<Option<f64>, ()> {
    match arg {
        None | Some(Arg::Null) => Ok(None),
        Some(Arg::Number(v)) if v.is_finite() => Ok(Some(*v)),
        _ => Err(()),
    }
}
fn read_cartesian_transform_op(entities: &HashMap<u64, Entity>, id: u64) -> Option<Affine3> {
    let ent = entities.get(&id)?;
    let (a1_arg, a2_arg, origin_arg, s1_arg, a3_arg, s2_arg, s3_arg) = if let Some(c) =
        ent.clause("CARTESIAN_TRANSFORMATION_OPERATOR_3D_NON_UNIFORM")
        && ent.clauses.len() == 1
    {
        (
            c.args.get(1),
            c.args.get(2),
            c.args.get(3),
            c.args.get(4),
            c.args.get(5),
            c.args.get(6),
            c.args.get(7),
        )
    } else if let Some(c) = ent.clause("CARTESIAN_TRANSFORMATION_OPERATOR_3D")
        && ent.clauses.len() == 1
    {
        (
            c.args.get(1),
            c.args.get(2),
            c.args.get(3),
            c.args.get(4),
            c.args.get(5),
            None,
            None,
        )
    } else if let Some(base) = ent.clause("CARTESIAN_TRANSFORMATION_OPERATOR")
        && ent.has("CARTESIAN_TRANSFORMATION_OPERATOR_3D")
    {
        let op3d = ent.clause("CARTESIAN_TRANSFORMATION_OPERATOR_3D")?;
        let nu = ent.clause("CARTESIAN_TRANSFORMATION_OPERATOR_3D_NON_UNIFORM");
        (
            base.args.first(),
            base.args.get(1),
            base.args.get(2),
            base.args.get(3),
            op3d.args.first(),
            nu.and_then(|n| n.args.first()),
            nu.and_then(|n| n.args.get(1)),
        )
    } else {
        return None;
    };
    let origin = match origin_arg {
        Some(Arg::Ref(r)) => read_point(entities, *r)?,
        _ => return None,
    };
    let a1 = optional_dir(entities, a1_arg).ok()?;
    let a2 = optional_dir(entities, a2_arg).ok()?;
    let a3 = optional_dir(entities, a3_arg).ok()?;
    let s1 = optional_scale(s1_arg).ok()?.unwrap_or(1.0);
    let s2 = optional_scale(s2_arg).ok()?.unwrap_or(s1);
    let s3 = optional_scale(s3_arg).ok()?.unwrap_or(s1);

    let z = a3
        .or_else(|| match (a1, a2) {
            (Some(u), Some(v)) => vec_norm(cross(u, v)),
            _ => None,
        })
        .unwrap_or([0.0, 0.0, 1.0]);
    let x = a1
        .and_then(|xr| {
            let p = dot(xr, z);
            vec_norm(std::array::from_fn(|i| xr[i] - p * z[i]))
        })
        .unwrap_or_else(|| orthogonal_axis(z));
    let y = a2
        .and_then(|yr| {
            let px = dot(yr, x);
            let pz = dot(yr, z);
            vec_norm(std::array::from_fn(|i| yr[i] - px * x[i] - pz * z[i]))
        })
        .or_else(|| vec_norm(cross(z, x)))
        .unwrap_or([0.0, 1.0, 0.0]);
    let xf = Affine3 {
        lin: [
            [x[0] * s1, y[0] * s2, z[0] * s3],
            [x[1] * s1, y[1] * s2, z[1] * s3],
            [x[2] * s1, y[2] * s2, z[2] * s3],
        ],
        trans: origin,
    };
    xf.is_finite().then_some(xf)
}
fn read_placement(entities: &HashMap<u64, Entity>, id: u64) -> Option<Affine3> {
    let ent = entities.get(&id)?;
    let (origin, z, x_raw) = if let Some(ax) = ent.clause("AXIS2_PLACEMENT_3D") {
        (
            read_point(entities, ax.ref_at(1)?)?,
            optional_dir(entities, ax.args.get(2))
                .ok()?
                .unwrap_or([0.0, 0.0, 1.0]),
            optional_dir(entities, ax.args.get(3)).ok()?,
        )
    } else {
        let ax = ent.clause("AXIS2_PLACEMENT_2D")?;
        (
            read_point(entities, ax.ref_at(1)?)?,
            [0.0, 0.0, 1.0],
            optional_dir(entities, ax.args.get(2)).ok()?,
        )
    };
    let x = x_raw
        .and_then(|xr| {
            let p = dot(xr, z);
            vec_norm(std::array::from_fn(|i| xr[i] - p * z[i]))
        })
        .unwrap_or_else(|| orthogonal_axis(z));
    let y = vec_norm(cross(z, x)).unwrap_or([0.0, 1.0, 0.0]);
    Some(Affine3 {
        lin: [[x[0], y[0], z[0]], [x[1], y[1], z[1]], [x[2], y[2], z[2]]],
        trans: origin,
    })
}

#[derive(Default)]
struct RepState {
    edges: HashSet<u64>,
    verts: HashSet<u64>,
    curves: HashSet<u64>,
    items: Vec<u64>,
}

struct Traversal<'a> {
    entities: &'a HashMap<u64, Entity>,
    rep_units: &'a HashMap<u64, LengthUnit>,
    default_unit: &'a LengthUnit,
    graph: &'a ShapeGraph,
    kicad: Affine3,
    lin_field: &'static str,
    model_acc: Accumulator,
    fp_acc: Accumulator,
    reasons: BTreeSet<String>,
    solid_count: usize,
    face_count: usize,
    edge_count: usize,
    vertex_count: usize,
    rep_visits: usize,
    item_visits: usize,
    bspline_sample_work: usize,
    point_pushes: usize,
    max_point_pushes: usize,
}

impl<'a> Traversal<'a> {
    fn charge_points(&mut self, n: usize) -> Result<(), StepError> {
        self.point_pushes = self.point_pushes.saturating_add(n);
        if self.point_pushes > self.max_point_pushes {
            return Err(malformed(
                "STEP geometry evaluation exceeded maximum point limit",
            ));
        }
        Ok(())
    }

    fn transform_err(&self, field: &'static str, what: &str) -> StepError {
        StepError::NonFiniteTransform {
            field,
            reason: format!("transformed {what} overflowed to non-finite values"),
        }
    }

    fn transform_point_fp(&self, p_mm: [f64; 3]) -> Result<[f64; 3], StepError> {
        let lin_p = self.kicad.apply_linear(p_mm);
        if !lin_p.iter().all(|v| v.is_finite()) {
            return Err(self.transform_err(self.lin_field, "model coordinates"));
        }
        let out = std::array::from_fn(|i| lin_p[i] + self.kicad.trans[i]);
        if !out.iter().all(|v| v.is_finite()) {
            return Err(self.transform_err("offset", "model coordinates"));
        }
        Ok(out)
    }

    fn push_mm(&mut self, p_mm: [f64; 3]) -> Result<(), StepError> {
        self.charge_points(1)?;
        self.model_acc.push(p_mm)?;
        self.fp_acc.push(self.transform_point_fp(p_mm)?)
    }

    fn record_unreadable_point(&mut self, id: u64) {
        let reason = if self.entities.contains_key(&id) {
            "unsupported_geometry"
        } else {
            "dangling_references"
        };
        self.reasons.insert(reason.into());
    }

    fn record_unreadable_vertex(&mut self, vertex_id: u64) {
        match self
            .entities
            .get(&vertex_id)
            .and_then(|e| e.clause("VERTEX_POINT"))
            .and_then(|c| c.ref_at(1))
        {
            Some(pt_id) => self.record_unreadable_point(pt_id),
            None => self.record_unreadable_point(vertex_id),
        }
    }

    fn visit_point_list(&mut self, c: &Clause, to_mm: Affine3) -> Result<(), StepError> {
        let Some(list) = c.list_at(1) else {
            self.reasons.insert("unsupported_geometry".into());
            return Ok(());
        };
        self.charge_points(list.len())?;
        for arg in list {
            match arg {
                Arg::Ref(pid) => match read_point(self.entities, *pid) {
                    Some(pt) => self.push_mm(to_mm.apply_point(pt))?,
                    None => self.record_unreadable_point(*pid),
                },
                _ => {
                    self.reasons.insert("unsupported_geometry".into());
                }
            }
        }
        Ok(())
    }

    fn visit_ref_list(
        &mut self,
        c: &Clause,
        idx: usize,
        to_mm: Affine3,
        st: &mut RepState,
    ) -> Result<(), StepError> {
        let Some(list) = c.list_at(idx) else {
            self.reasons.insert("unsupported_geometry".into());
            return Ok(());
        };
        self.charge_points(list.len())?;
        for arg in list {
            match arg {
                Arg::Ref(cid) => self.visit_item(*cid, to_mm, st)?,
                _ => {
                    self.reasons.insert("unsupported_geometry".into());
                }
            }
        }
        Ok(())
    }

    fn visit_req_ref(
        &mut self,
        target: Option<u64>,
        to_mm: Affine3,
        st: &mut RepState,
    ) -> Result<(), StepError> {
        match target {
            Some(id) => self.visit_item(id, to_mm, st),
            None => {
                self.reasons.insert("unsupported_geometry".into());
                Ok(())
            }
        }
    }

    fn visit_rep(
        &mut self,
        rep_id: u64,
        xform_mm: Affine3,
        stack: &mut Vec<u64>,
    ) -> Result<(), StepError> {
        if stack.len() > MAX_DEPTH {
            return Err(malformed("STEP assembly nesting exceeds maximum depth"));
        }
        self.rep_visits += 1;
        if self.rep_visits > MAX_REP_VISITS {
            return Err(malformed(
                "STEP assembly traversal exceeded maximum representation visits",
            ));
        }
        let Some(clause) = self.entities.get(&rep_id).and_then(shape_rep_clause) else {
            return Ok(());
        };
        let scale_mm = self
            .rep_units
            .get(&rep_id)
            .unwrap_or(self.default_unit)
            .mm_per_unit;
        let to_mm = xform_mm.mul(&Affine3::from_scale([scale_mm; 3]));
        let mut st = RepState::default();
        self.visit_ref_list(clause, 1, to_mm, &mut st)?;
        if let Some(edges) = self.graph.children.get(&rep_id) {
            for edge in edges {
                if stack.contains(&edge.child_rep) {
                    return Err(malformed("cyclic STEP assembly reference detected"));
                }
                stack.push(edge.child_rep);
                self.visit_rep(edge.child_rep, xform_mm.mul(&edge.transform), stack)?;
                stack.pop();
            }
        }
        Ok(())
    }

    fn visit_item(&mut self, id: u64, to_mm: Affine3, st: &mut RepState) -> Result<(), StepError> {
        if st.items.len() >= MAX_DEPTH {
            return Err(malformed("STEP geometry nesting exceeds maximum depth"));
        }
        if st.items.contains(&id) {
            return Err(malformed("cyclic STEP geometry reference detected"));
        }
        self.item_visits += 1;
        if self.item_visits > MAX_ITEM_VISITS {
            return Err(malformed(
                "STEP geometry traversal exceeded maximum item visits",
            ));
        }
        let Some(ent) = self.entities.get(&id) else {
            self.reasons.insert("dangling_references".into());
            return Ok(());
        };
        st.items.push(id);
        let result = (|| {
            let mut saw_handled = false;
            let mut saw_unknown = false;
            let mut unknown_reason = "unsupported_geometry";
            for c in &ent.clauses {
                match c.name.as_str() {
                    "AXIS2_PLACEMENT_3D"
                    | "AXIS2_PLACEMENT_2D"
                    | "MAPPED_ITEM"
                    | "STYLED_ITEM"
                    | "DESCRIPTIVE_REPRESENTATION_ITEM"
                    | "MEASURE_REPRESENTATION_ITEM"
                    | "VALUE_REPRESENTATION_ITEM"
                    | "GEOMETRIC_REPRESENTATION_ITEM"
                    | "REPRESENTATION_ITEM"
                    | "TOPOLOGICAL_REPRESENTATION_ITEM"
                    | "SOLID_MODEL"
                    | "CURVE"
                    | "BOUNDED_CURVE"
                    | "SURFACE"
                    | "BOUNDED_SURFACE"
                    | "ELEMENTARY_SURFACE"
                    | "SWEPT_SURFACE"
                    | "CARTESIAN_TRANSFORMATION_OPERATOR"
                    | "CARTESIAN_TRANSFORMATION_OPERATOR_3D"
                    | "CARTESIAN_TRANSFORMATION_OPERATOR_3D_NON_UNIFORM"
                    | "CONIC" => {}
                    "MANIFOLD_SOLID_BREP" | "FACETED_BREP" => {
                        saw_handled = true;
                        self.solid_count += 1;
                        self.visit_req_ref(c.ref_at(1), to_mm, st)?;
                    }
                    "BREP_WITH_VOIDS" => {
                        saw_handled = true;
                        self.solid_count += 1;
                        self.visit_req_ref(c.ref_at(1), to_mm, st)?;
                        self.visit_ref_list(c, 2, to_mm, st)?;
                    }
                    "ORIENTED_CLOSED_SHELL" | "ORIENTED_OPEN_SHELL" => {
                        saw_handled = true;
                        self.visit_req_ref(c.ref_at(2), to_mm, st)?;
                    }
                    "SHELL_BASED_SURFACE_MODEL"
                    | "SHELL_BASED_WIREFRAME_MODEL"
                    | "GEOMETRIC_SET"
                    | "GEOMETRIC_CURVE_SET"
                    | "CLOSED_SHELL"
                    | "OPEN_SHELL"
                    | "CONNECTED_FACE_SET"
                    | "WIRE_SHELL"
                    | "EDGE_LOOP" => {
                        saw_handled = true;
                        self.visit_ref_list(c, 1, to_mm, st)?;
                    }
                    "ADVANCED_FACE" | "FACE_SURFACE" => {
                        saw_handled = true;
                        self.face_count += 1;
                        self.visit_ref_list(c, 1, to_mm, st)?;
                        if let Some(sid) = c.ref_at(2) {
                            self.check_surface(sid);
                        } else {
                            self.reasons.insert("unsupported_surfaces".into());
                        }
                    }
                    "FACE" if !ent.has("ADVANCED_FACE") && !ent.has("FACE_SURFACE") => {
                        saw_handled = true;
                        self.face_count += 1;
                        self.visit_ref_list(c, 1, to_mm, st)?;
                    }
                    "FACE" => {}
                    "FACE_BOUND" | "FACE_OUTER_BOUND" | "VERTEX_SHELL" => {
                        saw_handled = true;
                        self.visit_req_ref(c.ref_at(1), to_mm, st)?;
                    }
                    "VERTEX_LOOP" => {
                        saw_handled = true;
                        match c.ref_at(1) {
                            Some(vid) => self.visit_vertex(vid, to_mm, &mut st.verts)?,
                            None => {
                                self.reasons.insert("unsupported_geometry".into());
                            }
                        }
                    }
                    "POLY_LOOP" | "POLYLINE" => {
                        saw_handled = true;
                        if !st.curves.insert(id) {
                            continue;
                        }
                        self.visit_point_list(c, to_mm)?;
                    }
                    "CARTESIAN_POINT" => {
                        saw_handled = true;
                        if let Some(pt) = read_point(self.entities, id) {
                            self.push_mm(to_mm.apply_point(pt))?;
                        } else {
                            self.record_unreadable_point(id);
                        }
                    }
                    "ORIENTED_EDGE" => {
                        saw_handled = true;
                        self.visit_req_ref(c.ref_at(3), to_mm, st)?;
                    }
                    "EDGE_CURVE" => {
                        saw_handled = true;
                        if !st.edges.insert(id) {
                            continue;
                        }
                        self.edge_count += 1;
                        let (s_id, e_id, c_id) = (c.ref_at(1), c.ref_at(2), c.ref_at(3));
                        let same_sense = c.enum_at(4) != Some("F");
                        let s_pt = s_id.and_then(|v| self.vertex_point(v));
                        let e_pt = e_id.and_then(|v| self.vertex_point(v));
                        if s_pt.is_none() || e_pt.is_none() {
                            self.reasons.insert("unsupported_curves".into());
                        }
                        for vid in s_id.into_iter().chain(e_id) {
                            self.visit_vertex(vid, to_mm, &mut st.verts)?;
                        }
                        let is_closed = matches!((s_id, e_id), (Some(a), Some(b)) if a == b);
                        if let Some(cid) = c_id {
                            self.visit_curve(
                                cid,
                                s_pt,
                                e_pt,
                                same_sense,
                                is_closed,
                                to_mm,
                                &mut Vec::new(),
                            )?;
                        } else {
                            self.reasons.insert("unsupported_curves".into());
                        }
                    }
                    "VERTEX_POINT" => {
                        saw_handled = true;
                        self.visit_vertex(id, to_mm, &mut st.verts)?;
                    }
                    n if matches!(
                        n,
                        "CIRCLE"
                            | "ELLIPSE"
                            | "BEZIER_CURVE"
                            | "SURFACE_CURVE"
                            | "SEAM_CURVE"
                            | "INTERSECTION_CURVE"
                    ) || n.contains("B_SPLINE_CURVE") =>
                    {
                        saw_handled = true;
                        if st.curves.insert(id) {
                            self.visit_curve(id, None, None, true, true, to_mm, &mut Vec::new())?;
                        }
                        break;
                    }
                    n if matches!(
                        n,
                        "TRIMMED_CURVE"
                            | "PARABOLA"
                            | "HYPERBOLA"
                            | "OFFSET_CURVE_3D"
                            | "COMPOSITE_CURVE"
                            | "LINE"
                    ) || n.contains("CURVE") =>
                    {
                        saw_unknown = true;
                        unknown_reason = "unsupported_curves";
                    }
                    n if matches!(
                        n,
                        "REVOLVED_AREA_SOLID"
                            | "EXTRUDED_AREA_SOLID"
                            | "CSG_SOLID"
                            | "SWEPT_DISK_SOLID"
                    ) || n.contains("SOLID") =>
                    {
                        saw_unknown = true;
                        unknown_reason = "unsupported_solids";
                    }
                    n if n.contains("SURFACE") => {
                        saw_unknown = true;
                        unknown_reason = "unsupported_surfaces";
                    }
                    _ => {
                        saw_unknown = true;
                    }
                }
            }
            if saw_unknown && !saw_handled {
                self.reasons.insert(unknown_reason.into());
            }
            Ok(())
        })();
        st.items.pop();
        result
    }

    fn vertex_point(&self, vertex_id: u64) -> Option<[f64; 3]> {
        let pt_id = self
            .entities
            .get(&vertex_id)?
            .clause("VERTEX_POINT")?
            .ref_at(1)?;
        read_point(self.entities, pt_id)
    }

    fn visit_vertex(
        &mut self,
        vertex_id: u64,
        to_mm: Affine3,
        seen_verts: &mut HashSet<u64>,
    ) -> Result<(), StepError> {
        if seen_verts.insert(vertex_id) {
            if let Some(pt) = self.vertex_point(vertex_id) {
                self.vertex_count += 1;
                self.push_mm(to_mm.apply_point(pt))?;
            } else {
                self.record_unreadable_vertex(vertex_id);
            }
        }
        Ok(())
    }

    fn check_surface(&mut self, surf_id: u64) {
        let Some(ent) = self.entities.get(&surf_id) else {
            self.reasons.insert("unsupported_surfaces".into());
            return;
        };
        let mut saw_concrete = false;
        for c in &ent.clauses {
            match c.name.as_str() {
                "PLANE"
                | "CYLINDRICAL_SURFACE"
                | "CONICAL_SURFACE"
                | "SURFACE_OF_LINEAR_EXTRUSION" => {
                    saw_concrete = true;
                }
                "ELEMENTARY_SURFACE"
                | "SWEPT_SURFACE"
                | "BOUNDED_SURFACE"
                | "GEOMETRIC_REPRESENTATION_ITEM"
                | "REPRESENTATION_ITEM"
                | "SURFACE" => {}
                "SPHERICAL_SURFACE" => {
                    saw_concrete = true;
                    self.reasons.insert("spherical_surfaces".into());
                }
                "TOROIDAL_SURFACE" => {
                    saw_concrete = true;
                    self.reasons.insert("toroidal_surfaces".into());
                }
                "SURFACE_OF_REVOLUTION" => {
                    saw_concrete = true;
                    self.reasons.insert("surfaces_of_revolution".into());
                }
                n if n.contains("B_SPLINE_SURFACE") || n.contains("BEZIER_SURFACE") => {
                    saw_concrete = true;
                    self.reasons.insert("b_spline_surfaces".into());
                }
                _ => {
                    saw_concrete = true;
                    self.reasons.insert("unsupported_surfaces".into());
                }
            }
        }
        if !saw_concrete {
            self.reasons.insert("unsupported_surfaces".into());
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn visit_curve(
        &mut self,
        curve_id: u64,
        start_pt: Option<[f64; 3]>,
        end_pt: Option<[f64; 3]>,
        same_sense: bool,
        is_closed: bool,
        to_mm: Affine3,
        curve_stack: &mut Vec<u64>,
    ) -> Result<(), StepError> {
        if curve_stack.len() >= MAX_DEPTH {
            return Err(malformed("STEP curve nesting exceeds maximum depth"));
        }
        if curve_stack.contains(&curve_id) {
            return Err(malformed("cyclic STEP curve reference detected"));
        }
        let Some(ent) = self.entities.get(&curve_id) else {
            self.reasons.insert("dangling_references".into());
            return Ok(());
        };
        curve_stack.push(curve_id);
        let result = (|| {
            for wrapper in ["SURFACE_CURVE", "SEAM_CURVE", "INTERSECTION_CURVE"] {
                if let Some(inner) = ent
                    .clause(wrapper)
                    .and_then(|wc| wc.ref_at(1).or_else(|| wc.ref_at(0)))
                {
                    return self.visit_curve(
                        inner,
                        start_pt,
                        end_pt,
                        same_sense,
                        is_closed,
                        to_mm,
                        curve_stack,
                    );
                }
            }
            if ent.has("LINE") {
                if start_pt.is_none() || end_pt.is_none() {
                    self.reasons.insert("unsupported_curves".into());
                }
                return Ok(());
            }
            if let Some(c) = ent.clause("CIRCLE") {
                return match (
                    c.ref_at(1).and_then(|id| read_placement(self.entities, id)),
                    c.num_at(2),
                ) {
                    (Some(pl), Some(r)) => {
                        self.visit_conic(pl, r, r, start_pt, end_pt, same_sense, is_closed, to_mm)
                    }
                    _ => {
                        self.reasons.insert("unsupported_curves".into());
                        Ok(())
                    }
                };
            }
            if let Some(e) = ent.clause("ELLIPSE") {
                return match (
                    e.ref_at(1).and_then(|id| read_placement(self.entities, id)),
                    e.num_at(2),
                    e.num_at(3),
                ) {
                    (Some(pl), Some(r1), Some(r2)) => {
                        self.visit_conic(pl, r1, r2, start_pt, end_pt, same_sense, is_closed, to_mm)
                    }
                    _ => {
                        self.reasons.insert("unsupported_curves".into());
                        Ok(())
                    }
                };
            }
            if let Some(poly) = ent.clause("POLYLINE") {
                return self.visit_point_list(poly, to_mm);
            }
            if ent
                .clauses
                .iter()
                .any(|c| c.name.contains("B_SPLINE_CURVE") || c.name == "BEZIER_CURVE")
            {
                return self.visit_bspline_curve(ent, to_mm);
            }
            self.reasons.insert("unsupported_curves".into());
            Ok(())
        })();
        curve_stack.pop();
        result
    }

    #[allow(clippy::too_many_arguments)]
    fn visit_conic(
        &mut self,
        placement: Affine3,
        r1: f64,
        r2: f64,
        start_pt: Option<[f64; 3]>,
        end_pt: Option<[f64; 3]>,
        same_sense: bool,
        is_closed: bool,
        to_mm: Affine3,
    ) -> Result<(), StepError> {
        if !r1.is_finite() || !r2.is_finite() || r1 <= 0.0 || r2 <= 0.0 {
            self.reasons.insert("unsupported_curves".into());
            return Ok(());
        }
        let u = std::array::from_fn(|i| placement.lin[i][0]);
        let v = std::array::from_fn(|i| placement.lin[i][1]);
        let c = placement.trans;
        let is_full = is_closed || start_pt.is_none() || end_pt.is_none();
        let a_mm = to_mm.apply_linear(u.map(|x| x * r1));
        let b_mm = to_mm.apply_linear(v.map(|x| x * r2));
        let c_mm = to_mm.apply_point(c);

        if is_full {
            let ext_mm: [f64; 3] = std::array::from_fn(|k| a_mm[k].hypot(b_mm[k]));
            self.model_acc
                .push(std::array::from_fn(|k| c_mm[k] - ext_mm[k]))?;
            self.model_acc
                .push(std::array::from_fn(|k| c_mm[k] + ext_mm[k]))?;
            let ctr_fp = self.transform_point_fp(c_mm)?;
            let a_fp = self.kicad.apply_linear(a_mm);
            let b_fp = self.kicad.apply_linear(b_mm);
            let ext_fp: [f64; 3] = std::array::from_fn(|k| a_fp[k].hypot(b_fp[k]));
            if !a_fp
                .iter()
                .chain(&b_fp)
                .chain(&ext_fp)
                .all(|v| v.is_finite())
            {
                return Err(self.transform_err(self.lin_field, "model coordinates"));
            }
            let lo_fp = std::array::from_fn(|k| ctr_fp[k] - ext_fp[k]);
            let hi_fp = std::array::from_fn(|k| ctr_fp[k] + ext_fp[k]);
            if !lo_fp.iter().chain(&hi_fp).all(|v| v.is_finite()) {
                let lin_ctr = self.kicad.apply_linear(c_mm);
                let lin_lo: [f64; 3] = std::array::from_fn(|k| lin_ctr[k] - ext_fp[k]);
                let lin_hi: [f64; 3] = std::array::from_fn(|k| lin_ctr[k] + ext_fp[k]);
                let field = if lin_lo.iter().chain(&lin_hi).all(|v| v.is_finite()) {
                    "offset"
                } else {
                    self.lin_field
                };
                return Err(self.transform_err(field, "model coordinates"));
            }
            self.fp_acc.push(lo_fp)?;
            self.fp_acc.push(hi_fp)?;
            return Ok(());
        }

        let angle = |p: [f64; 3]| {
            let d: [f64; 3] = std::array::from_fn(|i| p[i] - c[i]);
            (dot(d, v) / r2).atan2(dot(d, u) / r1)
        };
        let (ts, te) = (angle(start_pt.unwrap()), angle(end_pt.unwrap()));
        let (t_lo, t_hi) = if same_sense { (ts, te) } else { (te, ts) };
        let sweep = (t_hi - t_lo).rem_euclid(2.0 * PI);
        let (a_fp, b_fp) = (self.kicad.apply_linear(a_mm), self.kicad.apply_linear(b_mm));
        for (a, b) in [(a_mm, b_mm), (a_fp, b_fp)] {
            for k in 0..3 {
                if a[k] == 0.0 && b[k] == 0.0 {
                    continue;
                }
                let t1 = b[k].atan2(a[k]);
                for t in [t1, t1 + PI] {
                    if (t - t_lo).rem_euclid(2.0 * PI) <= sweep + 1e-12 {
                        let (st, ct) = t.sin_cos();
                        self.push_mm(std::array::from_fn(|i| {
                            c_mm[i] + a_mm[i] * ct + b_mm[i] * st
                        }))?;
                    }
                }
            }
        }
        Ok(())
    }

    fn visit_bspline_curve(&mut self, ent: &Entity, to_mm: Affine3) -> Result<(), StepError> {
        let Some(base) = ent
            .clause("B_SPLINE_CURVE")
            .or_else(|| ent.clause("B_SPLINE_CURVE_WITH_KNOTS"))
            .or_else(|| ent.clause("BEZIER_CURVE"))
        else {
            self.reasons.insert("unsupported_curves".into());
            return Ok(());
        };
        let off = usize::from(base.str_at(0).is_some());
        if let Some(refs) = base.list_at(off + 1) {
            self.charge_points(refs.len())?;
        }
        let parsed = base
            .num_at(off)
            .filter(|d| *d >= 1.0 && d.fract() == 0.0)
            .zip(base.list_at(off + 1))
            .and_then(|(d, refs)| {
                let pts: Option<Vec<[f64; 3]>> = refs
                    .iter()
                    .map(|a| match a {
                        Arg::Ref(pid) => read_point(self.entities, *pid),
                        _ => None,
                    })
                    .collect();
                Some((d as usize, pts?))
            });
        let Some((degree, pts)) = parsed else {
            self.reasons.insert("unsupported_curves".into());
            return Ok(());
        };
        let is_rational = ent.has("RATIONAL_B_SPLINE_CURVE");
        let weights: Option<Vec<f64>> = ent
            .clause("RATIONAL_B_SPLINE_CURVE")
            .and_then(|c| c.list_at(0))
            .filter(|ws| ws.len() == pts.len())
            .and_then(|ws| {
                ws.iter()
                    .map(|w| match w {
                        Arg::Number(v) if *v > 0.0 && v.is_finite() => Some(*v),
                        _ => None,
                    })
                    .collect()
            });
        if (is_rational && weights.is_none()) || degree > MAX_DEPTH || pts.len() <= degree {
            for p in pts {
                self.push_mm(to_mm.apply_point(p))?;
            }
            self.reasons.insert("b_spline_curve_control_points".into());
            return Ok(());
        }
        let max_knots = pts.len() + degree + 1;
        let knots = if let Some(wk) = ent.clause("B_SPLINE_CURVE_WITH_KNOTS") {
            let idx = if wk.name == base.name { 6 } else { 0 };
            self.charge_points(wk.list_at(idx).map_or(0, <[Arg]>::len))?;
            expand_knots(wk.list_at(idx), wk.list_at(idx + 1), max_knots)
        } else if ent.has("BEZIER_CURVE") && pts.len() == degree + 1 {
            let mut kv = vec![0.0; degree + 1];
            kv.extend(std::iter::repeat_n(1.0, degree + 1));
            Some(kv)
        } else {
            None
        };
        let spans: Vec<(usize, f64, f64)> = knots
            .as_deref()
            .filter(|kv| pts.len() > degree && kv.len() == pts.len() + degree + 1)
            .map(|kv| {
                (degree..pts.len())
                    .filter(|&i| kv[i + 1] > kv[i])
                    .map(|i| (i, kv[i], kv[i + 1]))
                    .collect()
            })
            .unwrap_or_default();
        if spans.is_empty() {
            for p in pts {
                self.push_mm(to_mm.apply_point(p))?;
            }
            self.reasons.insert("b_spline_curve_control_points".into());
            return Ok(());
        }
        let remaining = MAX_BSPLINE_SAMPLE_WORK.saturating_sub(self.bspline_sample_work);
        let Some((samples, eval_cost)) = bspline_sample_plan(spans.len(), degree, remaining) else {
            for p in pts {
                self.push_mm(to_mm.apply_point(p))?;
            }
            self.reasons.insert("b_spline_curve_control_points".into());
            return Ok(());
        };
        self.bspline_sample_work = self.bspline_sample_work.saturating_add(eval_cost);
        let kv = knots.unwrap();
        for (span, u0, u1) in spans {
            for s in 0..=samples {
                let t = u0 + (u1 - u0) * (s as f64 / samples as f64);
                self.push_mm(to_mm.apply_point(eval_de_boor(
                    &pts,
                    weights.as_deref(),
                    &kv,
                    degree,
                    span,
                    t,
                )))?;
            }
        }
        self.reasons.insert("b_spline_curves_sampled".into());
        Ok(())
    }
}

fn bspline_sample_plan(
    span_count: usize,
    degree: usize,
    remaining_work: usize,
) -> Option<(usize, usize)> {
    if span_count == 0 || span_count > MAX_BSPLINE_TOTAL_SAMPLES {
        return None;
    }
    let samples_per_span = (MAX_BSPLINE_TOTAL_SAMPLES / span_count)
        .saturating_sub(1)
        .min(MAX_BSPLINE_SAMPLES_PER_SPAN);
    if samples_per_span < 1 {
        return None;
    }
    let total_samples = span_count.saturating_mul(samples_per_span + 1);
    let eval_cost = total_samples.saturating_mul((degree + 1).saturating_mul(degree + 1));
    (eval_cost <= remaining_work).then_some((samples_per_span, eval_cost))
}

fn expand_knots(mults: Option<&[Arg]>, knots: Option<&[Arg]>, max_len: usize) -> Option<Vec<f64>> {
    let (ms, ks) = (mults?, knots?);
    if ms.len() != ks.len() || ms.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(max_len);
    let mut prev = f64::NEG_INFINITY;
    for (m, k) in ms.iter().zip(ks) {
        let (Arg::Number(mn), Arg::Number(kv)) = (m, k) else {
            return None;
        };
        if *mn < 1.0 || mn.fract() != 0.0 || !kv.is_finite() || *kv < prev {
            return None;
        }
        prev = *kv;
        if *mn > (max_len - out.len()) as f64 {
            return None;
        }
        out.extend(std::iter::repeat_n(*kv, *mn as usize));
    }
    Some(out)
}

fn eval_de_boor(
    pts: &[[f64; 3]],
    weights: Option<&[f64]>,
    knots: &[f64],
    degree: usize,
    span: usize,
    t: f64,
) -> [f64; 3] {
    let mut d: Vec<[f64; 4]> = (0..=degree)
        .map(|j| {
            let idx = span - degree + j;
            let p = pts[idx];
            let w = weights.map_or(1.0, |ws| ws[idx]);
            [p[0] * w, p[1] * w, p[2] * w, w]
        })
        .collect();
    for r in 1..=degree {
        for j in (r..=degree).rev() {
            let i = span - degree + j;
            let denom = knots[i + degree + 1 - r] - knots[i];
            let alpha = if denom.abs() > 0.0 {
                (t - knots[i]) / denom
            } else {
                0.0
            };
            for c in 0..4 {
                d[j][c] = (1.0 - alpha) * d[j - 1][c] + alpha * d[j][c];
            }
        }
    }
    let last = d[degree];
    if last[3] != 0.0 {
        [last[0] / last[3], last[1] / last[3], last[2] / last[3]]
    } else {
        [last[0], last[1], last[2]]
    }
}

/// Format a summary of the coordinate frames returned by `get_3d_model_info`.
pub fn coordinate_frames_json() -> serde_json::Value {
    serde_json::json!({
        "model": "STEP model axes in millimetres (after resolving source length units and assembly transforms)",
        "footprint_3d": "KiCad footprint 3D frame in millimetres (X right, Y up, Z above PCB surface); transformed as translate(offset) * rotate_z(-rotate.z) * rotate_y(-rotate.y) * rotate_x(-rotate.x) * scale",
        "footprint_2d": "KiCad footprint-local 2D frame in millimetres (X right, Y down); derived by negating Y (y_2d = -y_3d)"
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model_3d::{BoxSolid, write_step};

    const UNIT_MM: &str = "#10=(LENGTH_UNIT() NAMED_UNIT(*) SI_UNIT(.MILLI.,.METRE.));";
    fn bare_step(body: &str) -> String {
        format!(
            "ISO-10303-21;\nHEADER;\nENDSEC;\nDATA;\n{UNIT_MM}\n#20=(GEOMETRIC_REPRESENTATION_CONTEXT(3) GLOBAL_UNIT_ASSIGNED_CONTEXT((#10)) REPRESENTATION_CONTEXT('',''));\n{body}\nENDSEC;\nEND-ISO-10303-21;\n"
        )
    }
    fn parse0(s: &str) -> Result<StepModelInfo, StepError> {
        read_step_info(s, [0.0; 3], [1.0; 3], [0.0; 3])
    }
    fn mm(body: &str, items: &str) -> Result<StepModelInfo, StepError> {
        parse0(&minimal_step(UNIT_MM, body, items))
    }
    fn expect_malformed(res: Result<StepModelInfo, StepError>, needle: &str) {
        let err = res.unwrap_err();
        assert!(
            matches!(err, StepError::Malformed(ref m) if m.contains(needle)),
            "{needle}: {err}"
        );
    }
    fn assert_close3(actual: [f64; 3], expected: [f64; 3], tol: f64, label: &str) {
        for i in 0..3 {
            assert!(
                (actual[i] - expected[i]).abs() <= tol,
                "{label}[{i}]: actual={} expected={} (tol={tol})",
                actual[i],
                expected[i]
            );
        }
    }

    fn counts(i: &StepModelInfo) -> (usize, usize, usize, usize) {
        (i.solid_count, i.face_count, i.edge_count, i.vertex_count)
    }
    fn minimal_step(unit_defs: &str, body: &str, rep_items: &str) -> String {
        format!(
            "ISO-10303-21;\nHEADER;\nFILE_DESCRIPTION(('t'),'2;1');\nFILE_NAME('t.step','1970-01-01T00:00:00',(''),(''),'','','');\nFILE_SCHEMA(('AUTOMOTIVE_DESIGN'));\nENDSEC;\nDATA;\n{unit_defs}\n#20=(GEOMETRIC_REPRESENTATION_CONTEXT(3) GLOBAL_UNIT_ASSIGNED_CONTEXT((#10)) REPRESENTATION_CONTEXT('',''));\n#21=SHAPE_REPRESENTATION('r',({rep_items}),#20);\n{body}\nENDSEC;\nEND-ISO-10303-21;\n"
        )
    }

    #[test]
    fn round_trip_generated_box_with_multiaxis_rotate_offset_and_negative_scale() {
        let solid = BoxSolid {
            name: "asym".into(),
            min: [1.0, 2.0, 0.5],
            max: [4.0, 6.0, 2.5],
            color: [0.2, 0.3, 0.4],
        };
        let (off, sc, rot) = ([1.5, -2.0, 0.5], [-1.2, 0.8, 1.5], [30.0, -45.0, 60.0]);
        let info = read_step_info(&write_step("O'Brien", &[solid]).unwrap(), off, sc, rot).unwrap();
        assert!(info.exact);
        assert_eq!(info.source_length_unit, "millimetre");
        assert_eq!(counts(&info), (1, 6, 12, 8));
        assert_close3(info.model_bounds_mm.min, [1.0, 2.0, 0.5], 1e-9, "m.min");
        assert_close3(info.model_bounds_mm.max, [4.0, 6.0, 2.5], 1e-9, "m.max");
        let m = Affine3::from_kicad_model_transform(off, sc, rot).unwrap();
        let (mut lo, mut hi) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
        for x in [1.0, 4.0] {
            for y in [2.0, 6.0] {
                for z in [0.5, 2.5] {
                    let p = m.apply_point([x, y, z]);
                    for k in 0..3 {
                        lo[k] = lo[k].min(p[k]);
                        hi[k] = hi[k].max(p[k]);
                    }
                }
            }
        }
        assert_close3(info.footprint_3d_bounds_mm.min, lo, 1e-9, "fp3d.min");
        assert_close3(info.footprint_3d_bounds_mm.max, hi, 1e-9, "fp3d.max");
        assert!((info.footprint_2d_bounds_mm.min[1] + hi[1]).abs() < 1e-9);
        assert!((info.footprint_2d_bounds_mm.max[1] + lo[1]).abs() < 1e-9);
    }

    #[test]
    fn stock_resistor_step_exact_bounds_and_rotated_arc_beats_aabb_corners() {
        let step = include_str!("../../copperpour-core/tests/fixtures/models-3d/resistor.step");
        let info = read_step_info(step, [0.0; 3], [1.0; 3], [0.0; 3]).unwrap();
        assert!(info.exact, "{:?}", info.approximation_reasons);
        assert_eq!(counts(&info), (1, 26, 68, 44));
        assert_close3(info.model_bounds_mm.min, [-1.0, -0.6, 0.0], 1e-12, "min");
        assert_close3(info.model_bounds_mm.max, [1.0, 0.6, 0.45], 1e-12, "max");

        let rot = read_step_info(step, [0.0; 3], [1.0; 3], [0.0, 45.0, 0.0]).unwrap();
        let a = 45.0_f64.to_radians();
        let exp_max_x = 0.955 * a.cos() - 0.045 * a.sin() + 0.045;
        let corner_max_x = a.cos(); // transformed (1.0, *, 0.0)
        assert!(rot.footprint_3d_bounds_mm.max[0] < corner_max_x - 0.01);
        assert!((rot.footprint_3d_bounds_mm.max[0] - exp_max_x).abs() < 1e-9);
    }

    #[test]
    fn kicad10_rotated_box_assembly_fixture_matches_independent_bounds() {
        let step =
            include_str!("../../copperpour-core/tests/fixtures/model-3d/rotated-box-assembly.step");
        let info = read_step_info(step, [0.0; 3], [1.0; 3], [0.0; 3]).unwrap();
        // KiCad 10.0.9 exports non-uniformly scaled solids using degree-1 B-splines.
        assert!(
            !info.exact
                && info.approximation_reasons == ["b_spline_curves_sampled", "b_spline_surfaces"]
        );
        assert_eq!(counts(&info), (2, 12, 24, 16));
        assert_close3(
            info.model_bounds_mm.min,
            [0.0, -20.0, -2.536889498],
            1e-6,
            "min",
        );
        assert_close3(
            info.model_bounds_mm.max,
            [20.0, 0.0, 2.977183071],
            1e-6,
            "max",
        );
        // rotate_z(-90) maps (x, y, z) -> (y, -x, z), then + (1, 2, 3).
        let x = read_step_info(step, [1.0, 2.0, 3.0], [1.0; 3], [0.0, 0.0, 90.0]).unwrap();
        let (f3, f2) = (x.footprint_3d_bounds_mm, x.footprint_2d_bounds_mm);
        assert_close3(f3.min, [-19.0, -18.0, 0.463110502], 1e-6, "fp3d.min");
        assert_close3(f3.max, [1.0, 2.0, 5.977183071], 1e-6, "fp3d.max");
        assert_close3(
            [f2.min[0], f2.min[1], f2.max[0]],
            [-19.0, -2.0, 1.0],
            1e-6,
            "fp2d.a",
        );
        assert!((f2.max[1] - 18.0).abs() < 1e-6);
    }

    #[test]
    fn length_unit_conversion_handles_metre_inch_and_refuses_missing_or_unknown() {
        let p = |s: &str| read_step_info(s, [0.0; 3], [1.0; 3], [0.0; 3]);
        let info = p(&minimal_step(
            "#10=(LENGTH_UNIT() NAMED_UNIT(*) SI_UNIT($,.METRE.));",
            "#30=CARTESIAN_POINT('',(0.001,0.002,0.003));\n#31=VERTEX_POINT('',#30);",
            "#31",
        ))
        .unwrap();
        assert_eq!(info.source_length_unit, "metre");
        assert_close3(info.model_bounds_mm.min, [1.0, 2.0, 3.0], 1e-12, "metre");
        let info = p(&minimal_step("#11=(LENGTH_UNIT() NAMED_UNIT(*) SI_UNIT(.MILLI.,.METRE.));\n#12=LENGTH_MEASURE_WITH_UNIT(LENGTH_MEASURE(25.4),#11);\n#10=(CONVERSION_BASED_UNIT('INCH',#12) LENGTH_UNIT() NAMED_UNIT(*));", "#30=CARTESIAN_POINT('',(1.0,2.0,-0.5));\n#31=VERTEX_POINT('',#30);", "#31")).unwrap();
        assert_eq!(info.source_length_unit, "inch");
        assert_close3(info.model_bounds_mm.min, [25.4, 50.8, -12.7], 1e-12, "inch");
        let missing = "ISO-10303-21;\nHEADER;\nENDSEC;\nDATA;\n#30=CARTESIAN_POINT('',(1.,2.,3.));\n#31=VERTEX_POINT('',#30);\n#21=SHAPE_REPRESENTATION('',(#31),#99);\nENDSEC;\nEND-ISO-10303-21;\n";
        let unknown = minimal_step(
            "#10=(LENGTH_UNIT() NAMED_UNIT(*) SI_UNIT(.MILLI.,.FOOT.));",
            "#30=CARTESIAN_POINT('',(1.,2.,3.));\n#31=VERTEX_POINT('',#30);",
            "#31",
        );
        assert!(
            matches!(p(missing), Err(StepError::Malformed(_)))
                && matches!(p(&unknown), Err(StepError::Malformed(_)))
        );
    }

    #[test]
    fn full_circle_rotated_and_partial_arc_same_sense_give_exact_extrema() {
        let c = minimal_step(
            UNIT_MM,
            "#30=CARTESIAN_POINT('',(0.,0.,0.));\n#31=DIRECTION('',(0.,0.,1.));\n#32=DIRECTION('',(1.,0.,0.));\n#33=AXIS2_PLACEMENT_3D('',#30,#31,#32);\n#34=CIRCLE('',#33,2.0);",
            "#34",
        );
        let i = read_step_info(&c, [0.0; 3], [2.0, 1.0, 1.0], [0.0, 0.0, 45.0]).unwrap();
        let e = 10.0_f64.sqrt();
        assert!(i.exact);
        assert_close3(i.footprint_3d_bounds_mm.max, [e, e, 0.0], 1e-12, "c.fp");
        let arc = |s: &str| {
            mm(&format!("#30=CARTESIAN_POINT('',(0.,0.,0.));\n#31=DIRECTION('',(0.,0.,1.));\n#32=DIRECTION('',(1.,0.,0.));\n#33=AXIS2_PLACEMENT_3D('',#30,#31,#32);\n#34=CIRCLE('',#33,1.0);\n#35=CARTESIAN_POINT('',(1.,0.,0.));\n#36=CARTESIAN_POINT('',(0.,1.,0.));\n#37=VERTEX_POINT('',#35);\n#38=VERTEX_POINT('',#36);\n#39=EDGE_CURVE('',#37,#38,#34,{s});\n#40=GEOMETRIC_CURVE_SET('',(#39));"), "#40").unwrap()
        };
        assert_close3(
            arc(".T.").model_bounds_mm.min,
            [0.0, 0.0, 0.0],
            1e-12,
            "ccw",
        );
        assert_close3(
            arc(".F.").model_bounds_mm.min,
            [-1.0, -1.0, 0.0],
            1e-12,
            "cw",
        );
    }

    #[test]
    fn bspline_and_spherical_surface_mark_approximate_with_reasons() {
        let i = mm("#30=CARTESIAN_POINT('',(0.,0.,0.));\n#31=CARTESIAN_POINT('',(1.,2.,0.));\n#32=CARTESIAN_POINT('',(2.,0.,0.));\n#33=B_SPLINE_CURVE_WITH_KNOTS('',2,(#30,#31,#32),.UNSPECIFIED.,.F.,.F.,(3,3),(0.,1.),.UNSPECIFIED.);", "#33").unwrap();
        assert!(!i.exact && i.approximation_reasons == ["b_spline_curves_sampled"]);
        assert_close3(i.model_bounds_mm.max, [2.0, 1.0, 0.0], 1e-9, "bezier");
        let i = mm("#30=CARTESIAN_POINT('',(0.,0.,0.));\n#31=CARTESIAN_POINT('',(1.,2.,0.));\n#32=CARTESIAN_POINT('',(2.,0.,0.));\n#33=B_SPLINE_CURVE('',2,(#30,#31,#32),.UNSPECIFIED.,.F.,.F.);", "#33").unwrap();
        assert!(!i.exact && i.approximation_reasons == ["b_spline_curve_control_points"]);
        assert_close3(i.model_bounds_mm.max, [2.0, 2.0, 0.0], 1e-9, "cp");
        let i = mm("#30=CARTESIAN_POINT('',(0.,0.,0.));\n#31=DIRECTION('',(0.,0.,1.));\n#32=DIRECTION('',(1.,0.,0.));\n#33=AXIS2_PLACEMENT_3D('',#30,#31,#32);\n#34=SPHERICAL_SURFACE('',#33,1.0);\n#35=CARTESIAN_POINT('',(1.,0.,0.));\n#36=VERTEX_POINT('',#35);\n#37=VERTEX_LOOP('',#36);\n#38=FACE_OUTER_BOUND('',#37,.T.);\n#39=ADVANCED_FACE('',(#38),#34,.T.);\n#40=OPEN_SHELL('',(#39));", "#40").unwrap();
        assert!(!i.exact && i.approximation_reasons == ["spherical_surfaces"]);
    }

    #[test]
    fn refuses_bad_envelopes_empty_geometry_comments_and_transform_overflow() {
        for bad in [
            "",
            "HEADER;\nENDSEC;\nDATA;\nENDSEC;\nEND-ISO-10303-21;",
            "ISO-10303-21;\nHEADER;\nENDSEC;\nDATA;\nENDSEC;",
            "ISO-10303-21;\nHEADER;\n/* unclosed\nENDSEC;\nDATA;\nENDSEC;\nEND-ISO-10303-21;",
        ] {
            assert!(matches!(parse0(bad), Err(StepError::Malformed(_))));
        }
        assert!(matches!(mm("", ""), Err(StepError::Malformed(_))));
        let pt = minimal_step(
            UNIT_MM,
            "/* block 'comment' */\n#30=CARTESIAN_POINT('O''Brien /* keep */',(10.,2.,3.));\n#31=VERTEX_POINT('',#30);",
            "#31",
        );
        assert_close3(
            parse0(&pt).unwrap().model_bounds_mm.min,
            [10.0, 2.0, 3.0],
            1e-12,
            "esc",
        );
        assert!(matches!(
            read_step_info(&pt, [0.0; 3], [1e308, 1.0, 1.0], [0.0; 3]),
            Err(StepError::NonFiniteTransform { field: "scale", .. })
        ));
    }

    #[test]
    fn non_mm_assembly_scales_translations_and_default_axis2_is_identity() {
        let step = "ISO-10303-21;\nHEADER;\nENDSEC;\nDATA;\n#10=(LENGTH_UNIT() NAMED_UNIT(*) SI_UNIT(.MILLI.,.METRE.));\n#11=LENGTH_MEASURE_WITH_UNIT(LENGTH_MEASURE(25.4),#10);\n#12=(CONVERSION_BASED_UNIT('INCH',#11) LENGTH_UNIT() NAMED_UNIT(*));\n#20=(GEOMETRIC_REPRESENTATION_CONTEXT(3) GLOBAL_UNIT_ASSIGNED_CONTEXT((#12)) REPRESENTATION_CONTEXT('',''));\n#30=CARTESIAN_POINT('',(0.,0.,0.));\n#31=AXIS2_PLACEMENT_3D('',#30,$,$);\n#32=CARTESIAN_POINT('',(1.,0.,0.));\n#33=AXIS2_PLACEMENT_3D('',#32,$,$);\n#34=CARTESIAN_POINT('',(0.5,0.,0.));\n#35=VERTEX_POINT('',#34);\n#40=SHAPE_REPRESENTATION('parent',(#31,#33),#20);\n#41=SHAPE_REPRESENTATION('child',(#31,#35),#20);\n#42=PRODUCT_DEFINITION('p','','',#99);\n#43=PRODUCT_DEFINITION('c','','',#99);\n#44=PRODUCT_DEFINITION_SHAPE('','',#42);\n#45=PRODUCT_DEFINITION_SHAPE('','',#43);\n#46=SHAPE_DEFINITION_REPRESENTATION(#44,#40);\n#47=SHAPE_DEFINITION_REPRESENTATION(#45,#41);\n#48=NEXT_ASSEMBLY_USAGE_OCCURRENCE('1','c','',#42,#43,$);\n#49=PRODUCT_DEFINITION_SHAPE('','',#48);\n#50=ITEM_DEFINED_TRANSFORMATION('','',#31,#33);\n#51=(REPRESENTATION_RELATIONSHIP('','',#41,#40) REPRESENTATION_RELATIONSHIP_WITH_TRANSFORMATION(#50) SHAPE_REPRESENTATION_RELATIONSHIP());\n#52=CONTEXT_DEPENDENT_SHAPE_REPRESENTATION(#51,#49);\nENDSEC;\nEND-ISO-10303-21;\n";
        let entities = parse_entities(extract_data_section(step).unwrap()).unwrap();
        assert_eq!(
            read_placement(&entities, 33).unwrap(),
            Affine3::from_translation([1.0, 0.0, 0.0])
        );
        let info = parse0(step).unwrap();
        assert!(info.exact, "{:?}", info.approximation_reasons);
        // 1.0 in translation + 0.5 in vertex = 1.5 in = 38.1 mm.
        assert_close3(
            info.model_bounds_mm.min,
            [38.1, 0.0, 0.0],
            1e-12,
            "inch asm",
        );
    }

    #[test]
    fn refuses_utf8_outside_strings_cycles_huge_knots_and_bad_secondary_unit() {
        let bad_utf8 =
            "ISO-10303-21;\n/*ok*/\u{00e9} HEADER;\nENDSEC;\nDATA;\nENDSEC;\nEND-ISO-10303-21;\n";
        let bad_secondary = minimal_step(
            "#10=(LENGTH_UNIT() NAMED_UNIT(*) SI_UNIT(.MILLI.,.METRE.));\n#11=(LENGTH_UNIT() NAMED_UNIT(*) SI_UNIT(.MILLI.,.FOOT.));\n#22=(GEOMETRIC_REPRESENTATION_CONTEXT(3) GLOBAL_UNIT_ASSIGNED_CONTEXT((#11)) REPRESENTATION_CONTEXT('',''));",
            "#30=CARTESIAN_POINT('',(1.,2.,3.));\n#31=VERTEX_POINT('',#30);",
            "#31",
        );
        for bad in [bad_utf8, &bad_secondary] {
            assert!(matches!(parse0(bad), Err(StepError::Malformed(_))));
        }
        assert!(matches!(
            mm("#30=GEOMETRIC_SET('',(#30));", "#30"),
            Err(StepError::Malformed(_))
        ));
        assert!(matches!(
            mm("#30=SURFACE_CURVE('',#30,(),.CURVE_3D.);", "#30"),
            Err(StepError::Malformed(_))
        ));
        // Huge knot multiplicity or huge degree must not OOM; both fall back to control points.
        let pts = "#30=CARTESIAN_POINT('',(0.,0.,0.));\n#31=CARTESIAN_POINT('',(1.,2.,0.));\n#32=CARTESIAN_POINT('',(2.,0.,0.));\n";
        for spec in [
            "2,(#30,#31,#32),.UNSPECIFIED.,.F.,.F.,(1000000000000,3),(0.,1.)",
            "1000000000000,(#30,#31,#32),.UNSPECIFIED.,.F.,.F.,(3,3),(0.,1.)",
        ] {
            let info = mm(
                &format!("{pts}#33=B_SPLINE_CURVE_WITH_KNOTS('',{spec},.UNSPECIFIED.);"),
                "#33",
            )
            .unwrap();
            assert!(!info.exact && info.approximation_reasons == ["b_spline_curve_control_points"]);
        }
    }

    #[test]
    fn guards_diamond_item_dag_deep_units_and_cyclic_assembly() {
        let mut dag =
            String::from("#30=CARTESIAN_POINT('',(1.,0.,0.));\n#31=VERTEX_POINT('',#30);\n");
        for lvl in 0..30 {
            let (id, prev) = (100 + lvl, if lvl == 0 { 31 } else { 99 + lvl });
            dag.push_str(&format!("#{id}=GEOMETRIC_SET('',(#{prev},#{prev}));\n"));
        }
        expect_malformed(mm(&dag, "#129"), "maximum item visits");
        let mut units =
            String::from("#100=(LENGTH_UNIT() NAMED_UNIT(*) SI_UNIT(.MILLI.,.METRE.));\n");
        for i in 1..=70 {
            units.push_str(&format!("#{}=LENGTH_MEASURE_WITH_UNIT(LENGTH_MEASURE(1.0),#{});\n#{}=(CONVERSION_BASED_UNIT('U',#{}) LENGTH_UNIT() NAMED_UNIT(*));\n", 1000 + i, 99 + i, 100 + i, 1000 + i));
        }
        expect_malformed(
            parse0(&format!(
                "ISO-10303-21;\nHEADER;\nENDSEC;\nDATA;\n{units}#20=(GEOMETRIC_REPRESENTATION_CONTEXT(3) GLOBAL_UNIT_ASSIGNED_CONTEXT((#170)) REPRESENTATION_CONTEXT('',''));\n#30=CARTESIAN_POINT('',(1.,0.,0.));\n#31=VERTEX_POINT('',#30);\n#21=SHAPE_REPRESENTATION('r',(#31),#20);\nENDSEC;\nEND-ISO-10303-21;\n"
            )),
            "maximum depth",
        );
        let cyc = bare_step(
            "#30=CARTESIAN_POINT('',(0.,0.,0.));\n#31=AXIS2_PLACEMENT_3D('',#30,$,$);\n#40=SHAPE_REPRESENTATION('a',(#31),#20);\n#41=SHAPE_REPRESENTATION('b',(#31),#20);\n#50=PRODUCT_DEFINITION('pa','','',#99);\n#51=PRODUCT_DEFINITION('pb','','',#99);\n#52=PRODUCT_DEFINITION_SHAPE('','',#50);\n#53=PRODUCT_DEFINITION_SHAPE('','',#51);\n#54=SHAPE_DEFINITION_REPRESENTATION(#52,#40);\n#55=SHAPE_DEFINITION_REPRESENTATION(#53,#41);\n#60=NEXT_ASSEMBLY_USAGE_OCCURRENCE('1','b','',#50,#51,$);\n#61=PRODUCT_DEFINITION_SHAPE('','',#60);\n#62=NEXT_ASSEMBLY_USAGE_OCCURRENCE('2','a','',#51,#50,$);\n#63=PRODUCT_DEFINITION_SHAPE('','',#62);\n#70=(REPRESENTATION_RELATIONSHIP('','',#41,#40) SHAPE_REPRESENTATION_RELATIONSHIP());\n#71=(REPRESENTATION_RELATIONSHIP('','',#40,#41) SHAPE_REPRESENTATION_RELATIONSHIP());\n#80=CONTEXT_DEPENDENT_SHAPE_REPRESENTATION(#70,#61);\n#81=CONTEXT_DEPENDENT_SHAPE_REPRESENTATION(#71,#63);",
        );
        expect_malformed(parse0(&cyc), "cyclic");
    }

    #[test]
    fn mapped_item_cartesian_op_and_dangling_present_transforms() {
        let info = parse0(&bare_step("#30=CARTESIAN_POINT('',(0.,0.,0.));\n#31=AXIS2_PLACEMENT_3D('',#30,$,$);\n#32=CARTESIAN_POINT('',(1.,2.,3.));\n#33=VERTEX_POINT('',#32);\n#34=CARTESIAN_POINT('',(10.,20.,30.));\n#35=CARTESIAN_TRANSFORMATION_OPERATOR_3D('',$,$,#34,2.0,$);\n#40=SHAPE_REPRESENTATION('child',(#31,#33),#20);\n#41=REPRESENTATION_MAP(#31,#40);\n#42=MAPPED_ITEM('',#41,#35);\n#43=SHAPE_REPRESENTATION('parent',(#31,#42),#20);")).unwrap();
        assert!(info.exact, "{:?}", info.approximation_reasons);
        // (1,2,3) * 2.0 + (10,20,30) = (12,24,36).
        assert_close3(
            info.model_bounds_mm.min,
            [12.0, 24.0, 36.0],
            1e-12,
            "mapped op",
        );
        for bad in [
            bare_step(
                "#30=CARTESIAN_POINT('',(0.,0.,0.));\n#31=AXIS2_PLACEMENT_3D('',#30,$,$);\n#32=CARTESIAN_POINT('',(1.,0.,0.));\n#33=VERTEX_POINT('',#32);\n#40=SHAPE_REPRESENTATION('parent',(#31),#20);\n#41=SHAPE_REPRESENTATION('child',(#31,#33),#20);\n#50=ITEM_DEFINED_TRANSFORMATION('','',#31,#999);\n#51=(REPRESENTATION_RELATIONSHIP('','',#41,#40) REPRESENTATION_RELATIONSHIP_WITH_TRANSFORMATION(#50) SHAPE_REPRESENTATION_RELATIONSHIP());",
            ),
            bare_step(
                "#30=CARTESIAN_POINT('',(0.,0.,0.));\n#31=AXIS2_PLACEMENT_3D('',#30,$,$);\n#40=SHAPE_REPRESENTATION('child',(#31),#20);\n#41=REPRESENTATION_MAP(#31,#40);\n#42=MAPPED_ITEM('',#41,#999);\n#43=SHAPE_REPRESENTATION('parent',(#31,#42),#20);",
            ),
        ] {
            assert!(matches!(parse0(&bad), Err(StepError::Malformed(_))));
        }
    }

    #[test]
    fn shells_missing_surface_unbounded_line_mixed_solids_ellipse_and_rational_bspline() {
        let info = mm("#30=CARTESIAN_POINT('',(0.,0.,0.));\n#31=CARTESIAN_POINT('',(5.,6.,7.));\n#32=VERTEX_POINT('',#30);\n#33=VERTEX_POINT('',#31);\n#34=VERTEX_LOOP('',#32);\n#35=VERTEX_LOOP('',#33);\n#36=FACE_OUTER_BOUND('',#34,.T.);\n#37=FACE_OUTER_BOUND('',#35,.T.);\n#38=AXIS2_PLACEMENT_3D('',#30,$,$);\n#39=PLANE('',#38);\n#40=ADVANCED_FACE('',(#36),#39,.T.);\n#41=ADVANCED_FACE('',(#37),#39,.T.);\n#42=CLOSED_SHELL('',(#40));\n#43=CLOSED_SHELL('',(#41));\n#44=ORIENTED_CLOSED_SHELL('',*,#43,.T.);\n#45=BREP_WITH_VOIDS('b',#42,(#44));", "#45").unwrap();
        assert!(info.exact, "{:?}", info.approximation_reasons);
        assert_close3(info.model_bounds_mm.max, [5.0, 6.0, 7.0], 1e-12, "voids");
        for (body, items, reason) in [
            (
                "#30=CARTESIAN_POINT('',(1.,2.,3.));\n#31=VERTEX_POINT('',#30);\n#32=(SOLID_MODEL() SWEPT_DISK_SOLID(#31,1.0,0.0,1.0));",
                "#31,#32",
                "unsupported_solids",
            ),
            (
                "#30=CARTESIAN_POINT('',(1.,2.,3.));\n#31=VERTEX_POINT('',#30);\n#32=VERTEX_LOOP('',#31);\n#33=FACE_OUTER_BOUND('',#32,.T.);\n#34=ADVANCED_FACE('',(#33),$,.T.);\n#35=OPEN_SHELL('',(#34));",
                "#35",
                "unsupported_surfaces",
            ),
            (
                "#30=CARTESIAN_POINT('',(0.,0.,0.));\n#31=DIRECTION('',(1.,0.,0.));\n#32=VECTOR('',#31,1.0);\n#33=LINE('',#30,#32);\n#34=SURFACE_CURVE('',#33,(),.CURVE_3D.);\n#35=VERTEX_POINT('',#30);",
                "#34,#35",
                "unsupported_curves",
            ),
        ] {
            let info = mm(body, items).unwrap();
            assert!(
                !info.exact && info.approximation_reasons == [reason],
                "{reason}: {:?}",
                info.approximation_reasons
            );
        }
        let info = mm("#30=CARTESIAN_POINT('',(0.,0.,0.));\n#31=AXIS2_PLACEMENT_3D('',#30,$,$);\n#32=ELLIPSE('',#31,3.0,1.5);", "#32").unwrap();
        assert!(info.exact);
        assert_close3(info.model_bounds_mm.max, [3.0, 1.5, 0.0], 1e-12, "ellipse");
        let info = mm("#30=CARTESIAN_POINT('',(0.,0.,0.));\n#31=CARTESIAN_POINT('',(1.,2.,0.));\n#32=CARTESIAN_POINT('',(2.,0.,0.));\n#33=(BOUNDED_CURVE() B_SPLINE_CURVE(2,(#30,#31,#32),.UNSPECIFIED.,.F.,.F.) B_SPLINE_CURVE_WITH_KNOTS((3,3),(0.,1.),.UNSPECIFIED.) RATIONAL_B_SPLINE_CURVE((1.,2.,1.)) REPRESENTATION_ITEM(''));", "#33").unwrap();
        assert!(!info.exact && info.approximation_reasons == ["b_spline_curves_sampled"]);
        // At t=0.5 with weights (1,2,1): y = (0 + 0.5*2*2 + 0) / (0.25 + 1.0 + 0.25) = 4/3.
        assert_close3(
            info.model_bounds_mm.max,
            [2.0, 4.0 / 3.0, 0.0],
            1e-6,
            "rational",
        );
    }

    #[test]
    fn pins_nesting_duplicate_visit_budget_dedup_bspline_cap_and_dangling_refs() {
        let pt_lim = |s: &str, lim: usize| {
            expect_malformed(
                read_step_info_with_point_limit(s, [0.0; 3], [1.0; 3], [0.0; 3], lim),
                "maximum point limit",
            )
        };
        let id_refs =
            |r: std::ops::Range<u64>| r.map(|i| format!("#{i}")).collect::<Vec<_>>().join(",");
        // 1-2. Arg nesting depth & duplicate ID.
        expect_malformed(
            mm(
                &format!("#30=FOO({}{});", "(".repeat(70), ")".repeat(70)),
                "",
            ),
            "maximum depth",
        );
        expect_malformed(
            mm(
                "#30=CARTESIAN_POINT('',(0.,0.,0.));\n#30=CARTESIAN_POINT('',(1.,0.,0.));",
                "#30",
            ),
            "duplicate entity ID",
        );
        // 3. Assembly nesting depth (70-deep MAPPED_ITEM chain).
        let mut s = String::from(
            "#30=CARTESIAN_POINT('',(0.,0.,0.));\n#31=VERTEX_POINT('',#30);\n#32=AXIS2_PLACEMENT_3D('',#30,$,$);\n#100=SHAPE_REPRESENTATION('r',(#31,#32),#20);\n",
        );
        for i in 1..=70 {
            s.push_str(&format!("#{}=REPRESENTATION_MAP(#32,#{});\n#{}=MAPPED_ITEM('',#{},#32);\n#{}=SHAPE_REPRESENTATION('r',(#32,#{}),#20);\n", 200+i, 99+i, 300+i, 200+i, 100+i, 300+i));
        }
        expect_malformed(
            parse0(&bare_step(&s)),
            "assembly nesting exceeds maximum depth",
        );
        // 4. MAX_REP_VISITS (20-level diamond of SHAPE_REPRESENTATIONs).
        let diamond_reps = |levels: u64, leaf: &str| {
            let mut b = format!(
                "#30=CARTESIAN_POINT('',(1.,0.,0.));\n#31={leaf};\n#100=SHAPE_REPRESENTATION('r',(#31),#20);\n"
            );
            for l in 1..=levels {
                b.push_str(&format!("#{}=SHAPE_REPRESENTATION('r',(),#20);\n#{}=(REPRESENTATION_RELATIONSHIP('','',#{},#{}) SHAPE_REPRESENTATION_RELATIONSHIP());\n#{}=(REPRESENTATION_RELATIONSHIP('','',#{},#{}) SHAPE_REPRESENTATION_RELATIONSHIP());\n", 100+l, 200+l*2, 99+l, 100+l, 201+l*2, 99+l, 100+l));
            }
            bare_step(&b)
        };
        expect_malformed(
            parse0(&diamond_reps(20, "VERTEX_POINT('',#30)")),
            "maximum representation visits",
        );
        // 5-6. Geometry & curve wrapper nesting depth (70-deep chains).
        let mut dg = String::from(
            "#30=CARTESIAN_POINT('',(0.,0.,0.));\n#31=VERTEX_POINT('',#30);\n#100=GEOMETRIC_SET('',(#31));\n",
        );
        let mut dc = String::from(
            "#30=CARTESIAN_POINT('',(0.,0.,0.));\n#31=DIRECTION('',(1.,0.,0.));\n#32=VECTOR('',#31,1.0);\n#100=LINE('',#30,#32);\n",
        );
        for i in 1..=70 {
            dg.push_str(&format!("#{}=GEOMETRIC_SET('',(#{}));\n", 100 + i, 99 + i));
            dc.push_str(&format!(
                "#{}=SURFACE_CURVE('',#{},(),.CURVE_3D.);\n",
                100 + i,
                99 + i
            ));
        }
        expect_malformed(mm(&dg, "#170"), "geometry nesting exceeds maximum depth");
        expect_malformed(mm(&dc, "#170"), "curve nesting exceeds maximum depth");
        // 7. High-span B-spline cap (>256 spans <= MAX_BSPLINE_TOTAL_SAMPLES; >512 falls back).
        let (s300, _) = bspline_sample_plan(300, 1, MAX_BSPLINE_SAMPLE_WORK).unwrap();
        assert!(
            300 * (s300 + 1) <= MAX_BSPLINE_TOTAL_SAMPLES
                && bspline_sample_plan(600, 1, MAX_BSPLINE_SAMPLE_WORK).is_none()
        );
        let mut bs: String = (0..=300)
            .map(|i| format!("#{}=CARTESIAN_POINT('',({i}.,0.,0.));\n", 100 + i))
            .collect();
        let (mults, knots) = (
            format!("2,{},2", vec!["1"; 299].join(",")),
            (0..=300)
                .map(|i| format!("{i}.0"))
                .collect::<Vec<_>>()
                .join(","),
        );
        bs.push_str(&format!("#500=B_SPLINE_CURVE_WITH_KNOTS('',1,({}),.UNSPECIFIED.,.F.,.F.,({mults}),({knots}),.UNSPECIFIED.);\n", id_refs(100..401)));
        let info = mm(&bs, "#500").unwrap();
        assert_eq!(info.approximation_reasons, vec!["b_spline_curves_sampled"]);
        assert_close3(info.model_bounds_mm.max, [300.0, 0.0, 0.0], 1e-9, "300span");
        // 8. Polyline dedup & diamond POLY_LOOP hard point-push limit.
        let d = "#30=CARTESIAN_POINT('',(1.,0.,0.));\n#31=POLYLINE('',(";
        let pts_512 = vec!["#30"; 512].join(",");
        let dup_poly = minimal_step(
            UNIT_MM,
            &format!(
                "{d}{pts_512}));\n#32=GEOMETRIC_SET('',({}));",
                vec!["#31"; 5000].join(",")
            ),
            "#32",
        );
        assert!(
            read_step_info_with_point_limit(&dup_poly, [0.0; 3], [1.0; 3], [0.0; 3], 10_000)
                .unwrap()
                .exact
        );
        pt_lim(
            &diamond_reps(12, &format!("POLY_LOOP('',({pts_512}))")),
            100_000,
        );
        // 8b. Soft B-spline sampling budget falls back to control points without error.
        let mut soft: String = (0..=10)
            .map(|i| {
                format!(
                    "#{}=CARTESIAN_POINT('',({i}.,{},0.));\n",
                    100 + i,
                    if i == 5 { 10.0 } else { 0.0 }
                )
            })
            .collect();
        let cp11 = id_refs(100..111);
        for i in 1000..2000 {
            soft.push_str(&format!("#{i}=B_SPLINE_CURVE_WITH_KNOTS('',10,({cp11}),.UNSPECIFIED.,.F.,.F.,(11,11),(0.,1.),.UNSPECIFIED.);\n"));
        }
        let info = mm(&soft, &id_refs(1000..2000)).unwrap();
        assert!(
            !info.exact
                && info.approximation_reasons
                    == ["b_spline_curve_control_points", "b_spline_curves_sampled"]
        );
        assert_close3(info.model_bounds_mm.max, [10.0, 10.0, 0.0], 1e-9, "soft_cp");
        // 8c-d. Upfront charging for unreadable refs, non-ref container elements, and complex clause cap.
        let (bad100, zeros) = (vec!["#999999"; 100].join(","), vec!["0"; 100].join(","));
        let edges: String = (200..400)
            .map(|i| format!("#{i}=EDGE_CURVE('',#31,#31,#50,.T.);\n"))
            .collect();
        for c in [
            format!("#50=B_SPLINE_CURVE('',2,({bad100}),.UNSPECIFIED.,.F.,.F.);"),
            format!("#50=POLYLINE('',({bad100}));"),
        ] {
            pt_lim(
                &minimal_step(
                    UNIT_MM,
                    &format!(
                        "#30=CARTESIAN_POINT('',(0.,0.,0.));\n#31=VERTEX_POINT('',#30);\n{c}\n{edges}"
                    ),
                    &id_refs(200..400),
                ),
                10_000,
            );
        }
        pt_lim(
            &minimal_step(
                UNIT_MM,
                &format!(
                    "#30=EDGE_LOOP('',({zeros}));\n#31=GEOMETRIC_SET('',({}));",
                    vec!["#30"; 200].join(",")
                ),
                "#31",
            ),
            10_000,
        );
        expect_malformed(
            mm(&format!("#30=({});", vec!["DUMMY()"; 65].join(" ")), ""),
            "maximum clause count",
        );
        // 9. Dangling item ref alongside a valid point marks exact == false.
        let info = mm("#30=CARTESIAN_POINT('',(1.,2.,3.));\n#31=VERTEX_POINT('',#30);\n#32=GEOMETRIC_SET('',(#31,#999));", "#32").unwrap();
        assert!(!info.exact && info.approximation_reasons == ["dangling_references"]);
    }

    #[test]
    fn handles_plain_face_midpoint_mapped_rep_cycle_dangling_and_circle_closure() {
        // Plain FACE inside FACETED_BREP.
        let i = mm("#30=CARTESIAN_POINT('',(0.,0.,0.));\n#31=CARTESIAN_POINT('',(2.,3.,4.));\n#32=POLY_LOOP('',(#30,#31));\n#33=FACE_OUTER_BOUND('',#32,.T.);\n#34=FACE('',(#33));\n#35=CLOSED_SHELL('',(#34));\n#36=FACETED_BREP('b',#35);", "#36").unwrap();
        assert!(i.exact && (i.solid_count, i.face_count) == (1, 1));
        assert_close3(i.model_bounds_mm.max, [2.0, 3.0, 4.0], 1e-12, "face");
        // Zero-copy comment fast path: borrowed when no /*, rejects unbalanced quote.
        assert!(
            matches!(
                strip_comments("DATA; 'O''Brien' ENDSEC;"),
                Ok(std::borrow::Cow::Borrowed(_))
            ) && matches!(
                strip_comments("DATA; 'unclosed ENDSEC;"),
                Err(StepError::Malformed(_))
            )
        );
        // Overflow-safe midpoint, subnormal exactness, and genuinely non-representable span.
        let i = mm("#30=CARTESIAN_POINT('',(1e308,1e308,0.));", "#30").unwrap();
        let sub = f64::from_bits(1);
        assert_eq!(
            (i.model_bounds_mm.center, i.model_bounds_mm.size),
            ([1e308, 1e308, 0.0], [0.0; 3])
        );
        assert_eq!(
            mm(&format!("#30=CARTESIAN_POINT('',({sub:?},0.,0.));"), "#30")
                .unwrap()
                .model_bounds_mm
                .center[0]
                .to_bits(),
            1
        );
        assert!(
            mm(
                "#30=CARTESIAN_POINT('',(-1e308,0.,0.));\n#31=CARTESIAN_POINT('',(1e308,0.,0.));",
                "#30,#31"
            )
            .is_err()
        );
        // Skipped mapped and direct SDR non-shape reps set unsupported_representations.
        for s in [
            minimal_step(
                UNIT_MM,
                "#30=CARTESIAN_POINT('',(1.,0.,0.));\n#31=AXIS2_PLACEMENT_3D('',#30,$,$);\n#32=TESSELLATED_SHAPE_REPRESENTATION('t',(),#20);\n#33=REPRESENTATION_MAP(#31,#32);\n#34=MAPPED_ITEM('',#33,#31);",
                "#30,#34",
            ),
            bare_step(
                "#30=CARTESIAN_POINT('',(1.,0.,0.));\n#31=SHAPE_REPRESENTATION('ok',(#30),#20);\n#32=TESSELLATED_SHAPE_REPRESENTATION('t',(),#20);\n#33=PRODUCT_DEFINITION('p','','',#99);\n#34=PRODUCT_DEFINITION_SHAPE('','',#33);\n#35=SHAPE_DEFINITION_REPRESENTATION(#34,#32);",
            ),
        ] {
            let i = parse0(&s).unwrap();
            assert!(!i.exact && i.approximation_reasons == ["unsupported_representations"]);
        }
        // Disconnected 2-node assembly cycle alongside an independent root.
        let d = bare_step(
            "#30=CARTESIAN_POINT('',(1.,0.,0.));\n#31=AXIS2_PLACEMENT_3D('',#30,$,$);\n#40=SHAPE_REPRESENTATION('ok',(#30),#20);\n#41=SHAPE_REPRESENTATION('a',(#31),#20);\n#42=SHAPE_REPRESENTATION('b',(#31),#20);\n#50=PRODUCT_DEFINITION('pa','','',#99);\n#51=PRODUCT_DEFINITION('pb','','',#99);\n#52=PRODUCT_DEFINITION_SHAPE('','',#50);\n#53=PRODUCT_DEFINITION_SHAPE('','',#51);\n#54=SHAPE_DEFINITION_REPRESENTATION(#52,#41);\n#55=SHAPE_DEFINITION_REPRESENTATION(#53,#42);\n#60=NEXT_ASSEMBLY_USAGE_OCCURRENCE('1','b','',#50,#51,$);\n#61=PRODUCT_DEFINITION_SHAPE('','',#60);\n#62=NEXT_ASSEMBLY_USAGE_OCCURRENCE('2','a','',#51,#50,$);\n#63=PRODUCT_DEFINITION_SHAPE('','',#62);\n#70=(REPRESENTATION_RELATIONSHIP('','',#42,#41) SHAPE_REPRESENTATION_RELATIONSHIP());\n#71=(REPRESENTATION_RELATIONSHIP('','',#41,#42) SHAPE_REPRESENTATION_RELATIONSHIP());\n#80=CONTEXT_DEPENDENT_SHAPE_REPRESENTATION(#70,#61);\n#81=CONTEXT_DEPENDENT_SHAPE_REPRESENTATION(#71,#63);",
        );
        expect_malformed(parse0(&d), "cyclic STEP assembly reference");
        // Dangling POLYLINE ref, non-ref FACE/POLYLINE/SHAPE_REPRESENTATION args, and missing EDGE_CURVE end.
        let sr = parse0(&bare_step(
            "#30=CARTESIAN_POINT('',(0.,0.,0.));\n#31=SHAPE_REPRESENTATION('r',(#30,$),#20);",
        ))
        .unwrap();
        assert!(!sr.exact && sr.approximation_reasons == ["unsupported_geometry"]);
        for (b, r, reason) in [
            (
                "#30=CARTESIAN_POINT('',(1.,2.,3.));\n#31=POLYLINE('',(#30,#999));",
                "#31",
                "dangling_references",
            ),
            (
                "#30=CARTESIAN_POINT('',(0.,0.,0.));\n#31=POLY_LOOP('',(#30));\n#32=FACE_OUTER_BOUND('',#31,.T.);\n#33=FACE('',(#32,$));",
                "#33",
                "unsupported_geometry",
            ),
            (
                "#30=CARTESIAN_POINT('',(0.,0.,0.));\n#31=POLYLINE('',(#30,$));",
                "#31",
                "unsupported_geometry",
            ),
            (
                "#30=CARTESIAN_POINT('',(0.,0.,0.));\n#31=VERTEX_LOOP('',$);\n#32=VERTEX_SHELL('',#31);",
                "#30,#32",
                "unsupported_geometry",
            ),
            (
                "#30=CARTESIAN_POINT('',(0.,0.,0.));\n#31=AXIS2_PLACEMENT_3D('',#30,$,$);\n#32=CIRCLE('',#31,1.0);\n#33=CARTESIAN_POINT('',(1.,0.,0.));\n#35=VERTEX_POINT('',#33);\n#37=EDGE_CURVE('',#35,$,#32,.T.);",
                "#37",
                "unsupported_curves",
            ),
        ] {
            let i = mm(b, r).unwrap();
            assert!(!i.exact && i.approximation_reasons == [reason]);
        }
        // Topological closure on large-radius circle & full-conic overflow vs offset-saved bounds.
        let b = "#30=CARTESIAN_POINT('',(0.,0.,0.));\n#31=AXIS2_PLACEMENT_3D('',#30,$,$);\n#32=CIRCLE('',#31,1000000.0);\n#33=CARTESIAN_POINT('',(1000000.0,0.0,0.0));\n#34=CARTESIAN_POINT('',(999999.999999875,0.0005,0.0));\n#35=VERTEX_POINT('',#33);\n#36=VERTEX_POINT('',#34);\n";
        let (o, c) = (
            mm(&format!("{b}#37=EDGE_CURVE('',#35,#36,#32,.T.);"), "#37").unwrap(),
            mm(&format!("{b}#37=EDGE_CURVE('',#35,#35,#32,.T.);"), "#37").unwrap(),
        );
        assert!(
            o.exact
                && o.model_bounds_mm.min[0] > 999_999.0
                && c.exact
                && (c.model_bounds_mm.min[0] + 1e6).abs() < 1e-6
                && (c.model_bounds_mm.max[0] - 1e6).abs() < 1e-6
        );
        let big_c = minimal_step(
            UNIT_MM,
            "#30=CARTESIAN_POINT('',(1e307,0.,0.));\n#31=AXIS2_PLACEMENT_3D('',#30,$,$);\n#32=CIRCLE('',#31,1e307);",
            "#32",
        );
        assert!(matches!(
            read_step_info(&big_c, [0.0; 3], [10.0; 3], [0.0; 3]),
            Err(StepError::NonFiniteTransform { field: "scale", .. })
        ));
        let saved = read_step_info(&minimal_step(UNIT_MM, "#30=CARTESIAN_POINT('',(6e307,0.,0.));\n#31=AXIS2_PLACEMENT_3D('',#30,$,$);\n#32=CIRCLE('',#31,3e307);", "#32"), [-6e307, 0.0, 0.0], [2.0, 1.0, 1.0], [0.0; 3]).unwrap();
        assert_eq!(
            (
                saved.footprint_3d_bounds_mm.min[0],
                saved.footprint_3d_bounds_mm.max[0]
            ),
            (0.0, 1.2e308)
        );
    }
}
