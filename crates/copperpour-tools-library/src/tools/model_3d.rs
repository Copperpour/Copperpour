//! Generate deliberately approximate package solids; attachment remains an
//! explicit call to the existing library/live-footprint model tools.
use crate::mcp::{error::ToolErrorKind, protocol::CallToolResult};
use crate::model_3d::{self, BoxSolid};
use crate::step_reader::{self, StepError};
use crate::tool;
use crate::tools::{ToolContext, ToolDef, get_path, invalid_arg, require_f64, require_str};
use copperpour_sexp::SexpNode;
use serde_json::{Value, json};
use std::path::Path;

pub fn tools<F: crate::tools::ContextFlavor>() -> Vec<ToolDef<F>> {
    let dimension = json!({"type":"number","minimum":0.001,"maximum":10000});
    let coordinate = json!({"type":"number","minimum":-10000,"maximum":10000});
    let color = json!({"type":"array","minItems":3,"maxItems":3,"items":{"type":"number","minimum":0,"maximum":1},"description":"RGB components from 0 to 1"});
    let mut tools = vec![tool!(
        "create_3d_model",
        "Create a new AP214 STEP approximation from axis-aligned body and pin-row boxes, in millimetres with X right, Y up, Z above the PCB surface. No CAD kernel, network or KiCad runtime is required. Body dimensions are explicit or read from an unambiguous axis-aligned rectangular F.Fab outline in a saved .kicad_mod (F.CrtYd only if F.Fab has no outline). Does not modify or attach to the footprint. Refuses existing output paths; parent directory must exist. Separate solids are not fused and are not a manufacturing-accurate model.",
        json!({"type":"object","properties":{
            "output":{"type":"string","description":"New .step or .stp file; existing paths are refused"},
            "name":{"type":"string","description":"1..128 printable ASCII characters, excluding backslash; default package"},
            "body":{"type":"object","properties":{
                "width_mm":dimension,"length_mm":dimension,"height_mm":dimension,
                "footprint_path":{"type":"string","description":"Saved library .kicad_mod; mutually exclusive with explicit width_mm/length_mm"},
                "standoff_mm":{"type":"number","minimum":0,"maximum":10000,"default":0},
                "color":color
            },"required":["height_mm"],"oneOf":[{"required":["width_mm","length_mm"],"not":{"required":["footprint_path"]}},{"required":["footprint_path"],"not":{"anyOf":[{"required":["width_mm"]},{"required":["length_mm"]}]}}]},
            "pin_rows":{"type":"array","maxItems":16,"description":"Optional rows centred at the supplied XY coordinates; at most 256 pins in total","items":{"type":"object","properties":{
                "axis":{"type":"string","enum":["x","y"]},
                "count":{"type":"integer","minimum":1,"maximum":128},
                "pitch_mm":dimension,"width_mm":dimension,"length_mm":dimension,"height_mm":dimension,
                "center_x_mm":coordinate,"center_y_mm":coordinate,"bottom_z_mm":coordinate,
                "color":color
            },"required":["axis","count","pitch_mm","width_mm","length_mm","height_mm","center_x_mm","center_y_mm"]}}
        },"required":["output","body"]}),
        |args, ctx| async move { handle_create_3d_model(args, ctx).await }
    )];
    tools.push(get_3d_model_info_tool());
    tools
}

fn get_3d_model_info_tool<F: crate::tools::ContextFlavor>() -> ToolDef<F> {
    let vec3 = |default: f64, desc: &str| {
        json!({
            "type": "object",
            "description": desc,
            "properties": {
                "x": { "type": "number", "default": default },
                "y": { "type": "number", "default": default },
                "z": { "type": "number", "default": default }
            },
            "additionalProperties": false
        })
    };
    tool!(
        "get_3d_model_info",
        "Read an ISO-10303-21 STEP (.step/.stp) 3D model offline without an external CAD kernel and report its millimetres bounding box, topology counts, and where it lands in a KiCad footprint when transformed by optional offset, scale, and rotate. Transform order matches KiCad 10.0.9: translate(offset) * rotate_z(-rotate.z) * rotate_y(-rotate.y) * rotate_x(-rotate.x) * scale. Rotate values are in degrees as stored in .kicad_mod / KiCad's API (KiCad's 3D model dialog shows and edits them with the opposite sign). Returns model_bounds_mm, footprint_3d_bounds_mm (X right, Y up, Z above PCB), and footprint_2d_bounds_mm (X right, Y down, y_2d = -y_3d), with exact=false and approximation_reasons when curves or surfaces require sampling or cannot be bounded analytically. Read-only and never modifies files.",
        json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Path to a saved .step or .stp file" },
                "offset": vec3(0.0, "Optional {x, y, z} translation in mm in KiCad's 3D frame (default 0,0,0)"),
                "scale": vec3(1.0, "Optional {x, y, z} scale factors (default 1,1,1); non-uniform and negative values are supported"),
                "rotate": vec3(0.0, "Optional {x, y, z} rotation in degrees as stored in the .kicad_mod file (default 0,0,0); KiCad's 3D model dialog shows and edits these values with the opposite sign (-value)")
            },
            "required": ["path"],
            "additionalProperties": false
        }),
        |args, ctx| async move { handle_get_3d_model_info(args, ctx).await }
    )
}

fn number(obj: &Value, key: &str, default: Option<f64>) -> Result<f64, CallToolResult> {
    if obj.get(key).is_none()
        && let Some(default) = default
    {
        return Ok(default);
    }
    require_f64(obj, key)
}
fn dimension(obj: &Value, key: &str) -> Result<f64, CallToolResult> {
    let value = number(obj, key, None)?;
    if !(0.001..=10_000.).contains(&value) {
        return Err(invalid_arg(key, "must be between 0.001 and 10000 mm"));
    }
    Ok(value)
}
fn color(obj: &Value, default: [f64; 3]) -> Result<[f64; 3], CallToolResult> {
    let Some(value) = obj.get("color") else {
        return Ok(default);
    };
    let Some(array) = value.as_array().filter(|a| a.len() == 3) else {
        return Err(invalid_arg(
            "color",
            "must be an RGB array of three numbers from 0 to 1",
        ));
    };
    let mut rgb = [0.; 3];
    for (i, v) in array.iter().enumerate() {
        rgb[i] = v
            .as_f64()
            .filter(|v| (0.0..=1.).contains(v))
            .ok_or_else(|| invalid_arg("color", "components must be finite numbers from 0 to 1"))?;
    }
    Ok(rgb)
}

struct Plan {
    name: String,
    solids: Vec<BoxSolid>,
    source: Value,
}
fn plan(args: &Value) -> Result<Plan, CallToolResult> {
    let name = if args.get("name").is_some() {
        require_str(args, "name")?
    } else {
        "package"
    };
    model_3d::step_string(name).map_err(|e| invalid_arg("name", &e))?;
    let body = &args["body"];
    if !body.is_object() {
        return Err(invalid_arg("body", "must be an object"));
    }
    let height = dimension(body, "height_mm")?;
    let standoff = number(body, "standoff_mm", Some(0.))?;
    if !(0.0..=10_000.).contains(&standoff) {
        return Err(invalid_arg("standoff_mm", "must be between 0 and 10000 mm"));
    }
    let (min, max, source) = if body.get("footprint_path").is_some() {
        if body.get("width_mm").is_some() || body.get("length_mm").is_some() {
            return Err(invalid_arg(
                "body",
                "footprint_path and explicit dimensions are mutually exclusive",
            ));
        }
        let path = Path::new(require_str(body, "footprint_path")?);
        footprint_rectangle(path)?
    } else {
        let width = dimension(body, "width_mm")?;
        let length = dimension(body, "length_mm")?;
        (
            [-width / 2., -length / 2.],
            [width / 2., length / 2.],
            json!({"mode":"explicit"}),
        )
    };
    let mut solids = vec![BoxSolid {
        name: "body".into(),
        min: [min[0], min[1], standoff],
        max: [max[0], max[1], standoff + height],
        color: color(body, [0.15; 3])?,
    }];
    if let Some(rows) = args.get("pin_rows") {
        let rows = rows
            .as_array()
            .filter(|r| r.len() <= 16)
            .ok_or_else(|| invalid_arg("pin_rows", "must be an array of at most 16 rows"))?;
        for (row_idx, row) in rows.iter().enumerate() {
            if !row.is_object() {
                return Err(invalid_arg("pin_rows", "each row must be an object"));
            }
            let axis = match require_str(row, "axis")? {
                "x" => 0,
                "y" => 1,
                _ => return Err(invalid_arg("axis", "must be x or y")),
            };
            let count = match crate::tools::require_u64(row, "count") {
                Ok(count) => count,
                Err(error) => {
                    // JSON Schema accepts integral floating-point numbers as
                    // integers too. Bound before narrowing; never truncate.
                    let value = require_f64(row, "count")?;
                    if value.fract() != 0.0 || !(1.0..=128.0).contains(&value) {
                        return Err(error);
                    }
                    value as u64
                }
            };
            if !(1..=128).contains(&count) || solids.len() + count as usize > 257 {
                return Err(invalid_arg(
                    "count",
                    "each row requires 1..128 pins and the model at most 256 pins",
                ));
            }
            let pitch = dimension(row, "pitch_mm")?;
            let size = [
                dimension(row, "width_mm")?,
                dimension(row, "length_mm")?,
                dimension(row, "height_mm")?,
            ];
            let center = [
                number(row, "center_x_mm", None)?,
                number(row, "center_y_mm", None)?,
            ];
            let z = number(row, "bottom_z_mm", Some(0.))?;
            let rgb = color(row, [0.75; 3])?;
            for pin in 0..count {
                let mut p = center;
                p[axis] += (pin as f64 - (count - 1) as f64 / 2.) * pitch;
                solids.push(BoxSolid {
                    name: format!("pin_{}_{}", row_idx + 1, pin + 1),
                    min: [p[0] - size[0] / 2., p[1] - size[1] / 2., z],
                    max: [p[0] + size[0] / 2., p[1] + size[1] / 2., z + size[2]],
                    color: rgb,
                });
            }
        }
    }
    for (index, solid) in solids.iter().enumerate() {
        solid
            .validate()
            .map_err(|e| invalid_arg(if index == 0 { "body" } else { "pin_rows" }, &e))?;
    }
    Ok(Plan {
        name: name.into(),
        solids,
        source,
    })
}

fn point(node: &SexpNode, tag: &str) -> Result<[f64; 2], String> {
    let p = node
        .find(tag)
        .ok_or_else(|| format!("outline is missing {tag}"))?;
    let x = p
        .get_f64(1)
        .filter(|v| v.is_finite())
        .ok_or("invalid outline X coordinate")?;
    let y = p
        .get_f64(2)
        .filter(|v| v.is_finite())
        .ok_or("invalid outline Y coordinate")?;
    Ok([x, y])
}
type Rectangle = ([f64; 2], [f64; 2]);

fn rectangle_on_layer(root: &SexpNode, layer: &str) -> Result<Option<Rectangle>, String> {
    let mut edges = Vec::new();
    for node in root.children().unwrap_or(&[]) {
        if node.find_str("layer") != Some(layer) {
            continue;
        }
        match node.head() {
            Some("fp_line") => edges.push((point(node, "start")?, point(node, "end")?)),
            Some("fp_rect") => {
                let a = point(node, "start")?;
                let b = point(node, "end")?;
                edges.extend([
                    (a, [b[0], a[1]]),
                    ([b[0], a[1]], b),
                    (b, [a[0], b[1]]),
                    ([a[0], b[1]], a),
                ]);
            }
            Some(tag) if crate::tools::FOOTPRINT_SHAPES.contains(&tag) => {
                return Err(format!(
                    "{layer} has unsupported non-rectangular outline graphics"
                ));
            }
            _ => {}
        }
    }
    if edges.is_empty() {
        return Ok(None);
    }
    if edges.len() != 4 {
        return Err(format!(
            "{layer} must contain exactly one rectangle or four closed rectangle edges"
        ));
    }
    let mut min = [f64::INFINITY; 2];
    let mut max = [f64::NEG_INFINITY; 2];
    for (a, b) in &edges {
        for p in [a, b] {
            for i in 0..2 {
                min[i] = min[i].min(p[i]);
                max[i] = max[i].max(p[i]);
            }
        }
    }
    let corners = [min, [max[0], min[1]], max, [min[0], max[1]]];
    for i in 0..4 {
        let a = corners[i];
        let b = corners[(i + 1) % 4];
        if a == b
            || edges
                .iter()
                .filter(|(u, v)| (*u == a && *v == b) || (*u == b && *v == a))
                .count()
                != 1
        {
            return Err(format!(
                "{layer} is not a single closed axis-aligned rectangle"
            ));
        }
    }
    // Footprint XY is Y-down; model XY is Y-up, matching KiCad 3D model offsets.
    Ok(Some(([min[0], -max[1]], [max[0], -min[1]])))
}
fn footprint_rectangle(path: &Path) -> Result<([f64; 2], [f64; 2], Value), CallToolResult> {
    if path.extension().and_then(|e| e.to_str()) != Some("kicad_mod") {
        return Err(invalid_arg(
            "footprint_path",
            "must name a saved .kicad_mod library footprint",
        ));
    }
    let text = match super::read_file_or_refusal(path, "Footprint file", "Cannot read footprint") {
        Ok(Ok(text)) => text,
        Ok(Err(refusal)) => return Err(refusal),
        Err(error) => {
            return Err(CallToolResult::error_kind(
                ToolErrorKind::HandlerError {
                    reason: error.to_string(),
                },
                error.to_string(),
            ));
        }
    };
    let root = crate::tools::parse_footprint(&text)
        .map_err(|e| invalid_arg("footprint_path", e.to_string()))?;
    if root.head() != Some("footprint") {
        return Err(invalid_arg(
            "footprint_path",
            crate::tools::footprint_root_reason(root.head()),
        ));
    }
    for layer in ["F.Fab", "F.CrtYd"] {
        if let Some((min, max)) =
            rectangle_on_layer(&root, layer).map_err(|e| invalid_arg("footprint_path", &e))?
        {
            return Ok((
                min,
                max,
                json!({"mode":"footprint_outline","footprint_path":path,"layer":layer,"state":"saved"}),
            ));
        }
    }
    Err(invalid_arg(
        "footprint_path",
        "no rectangular F.Fab or F.CrtYd outline was found",
    ))
}

async fn handle_create_3d_model<F: crate::tools::ContextFlavor>(
    args: &Value,
    _ctx: &ToolContext<F>,
) -> anyhow::Result<CallToolResult> {
    create_with_writer(args, |path, text| {
        crate::tools::write_if_unchanged(
            path,
            "STEP model",
            "Create 3D model",
            None,
            text.to_owned(),
        )
    })
}

fn has_step_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "step" | "stp"))
}

fn parse_vec3_opt(args: &Value, key: &str, default: f64) -> Result<[f64; 3], CallToolResult> {
    let Some(value) = args.get(key) else {
        return Ok([default; 3]);
    };
    let Some(obj) = value.as_object() else {
        return Err(invalid_arg(
            key,
            "must be an object with optional x, y, z numbers",
        ));
    };
    for field in obj.keys() {
        if !matches!(field.as_str(), "x" | "y" | "z") {
            return Err(invalid_arg(&format!("{key}.{field}"), "unknown field"));
        }
    }
    let mut out = [default; 3];
    for (idx, axis) in ["x", "y", "z"].into_iter().enumerate() {
        if let Some(raw) = obj.get(axis) {
            let Some(v) = raw.as_f64().filter(|v| v.is_finite()) else {
                return Err(invalid_arg(
                    &format!("{key}.{axis}"),
                    "must be a finite number",
                ));
            };
            out[idx] = v;
        }
    }
    Ok(out)
}

const MAX_STEP_BYTES: u64 = 128 * 1024 * 1024;

fn read_step_file_with_limit(
    path: &Path,
    max_bytes: u64,
) -> anyhow::Result<Result<String, CallToolResult>> {
    use std::io::{ErrorKind, Read as _};
    let classify = |err: std::io::Error| {
        let non_dir = || {
            path.ancestors()
                .skip(1)
                .any(|a| std::fs::metadata(a).is_ok_and(|m| !m.is_dir()))
        };
        let is_eloop = (cfg!(target_os = "linux") && err.raw_os_error() == Some(40))
            || (cfg!(any(
                target_os = "macos",
                target_os = "freebsd",
                target_os = "openbsd",
                target_os = "netbsd"
            )) && err.raw_os_error() == Some(62));
        let msg = match err.kind() {
            ErrorKind::NotADirectory => "parent path component is not a directory".into(),
            ErrorKind::NotFound if non_dir() => "parent path component is not a directory".into(),
            ErrorKind::IsADirectory => "must name a regular file".into(),
            _ if is_eloop => "path contains a symlink loop".into(),
            ErrorKind::InvalidFilename | ErrorKind::InvalidInput => {
                format!("{err}. Choose a shorter, valid filename and retry.")
            }
            _ => {
                return crate::tools::classify_required_file_read(
                    Err(copperpour_sexp::SexpError::Io(err)),
                    path,
                    "STEP model",
                    "Cannot read STEP model",
                );
            }
        };
        Ok(Err(invalid_arg("path", msg)))
    };
    if let Ok(meta) = std::fs::metadata(path)
        && !meta.is_file()
    {
        return Ok(Err(invalid_arg("path", "must name a regular file")));
    }
    let file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) => return classify(e),
    };
    let meta = match file.metadata() {
        Ok(m) => m,
        Err(e) => return classify(e),
    };
    if !meta.is_file() {
        return Ok(Err(invalid_arg("path", "must name a regular file")));
    }
    let too_large = || {
        invalid_arg(
            "path",
            format!("exceeds maximum supported STEP file size ({max_bytes} bytes)"),
        )
    };
    if meta.len() > max_bytes {
        return Ok(Err(too_large()));
    }
    let mut buf = Vec::new();
    if let Err(e) = file.take(max_bytes.saturating_add(1)).read_to_end(&mut buf) {
        return classify(e);
    }
    if buf.len() as u64 > max_bytes {
        return Ok(Err(too_large()));
    }
    match String::from_utf8(buf) {
        Ok(text) => Ok(Ok(text)),
        Err(e) => classify(std::io::Error::new(std::io::ErrorKind::InvalidData, e)),
    }
}

async fn handle_get_3d_model_info<F: crate::tools::ContextFlavor>(
    args: &Value,
    _ctx: &ToolContext<F>,
) -> anyhow::Result<CallToolResult> {
    if let Some(obj) = args.as_object() {
        for field in obj.keys() {
            if !matches!(field.as_str(), "path" | "offset" | "scale" | "rotate") {
                return Ok(invalid_arg(field, "unknown field"));
            }
        }
    }
    let path = get_path(args, "path")?;
    let path_str = path.to_string_lossy();
    if path_str.trim().is_empty() || path_str.contains('\0') {
        return Ok(invalid_arg(
            "path",
            "must be a non-empty path without NUL characters",
        ));
    }
    if !has_step_extension(&path) {
        return Ok(invalid_arg("path", "must end in .step or .stp"));
    }
    let offset = match parse_vec3_opt(args, "offset", 0.0) {
        Ok(v) => v,
        Err(refusal) => return Ok(refusal),
    };
    let scale = match parse_vec3_opt(args, "scale", 1.0) {
        Ok(v) => v,
        Err(refusal) => return Ok(refusal),
    };
    let rotate = match parse_vec3_opt(args, "rotate", 0.0) {
        Ok(v) => v,
        Err(refusal) => return Ok(refusal),
    };
    let text = match read_step_file_with_limit(&path, MAX_STEP_BYTES)? {
        Ok(text) => text,
        Err(refusal) => return Ok(refusal),
    };
    let info = match step_reader::read_step_info(&text, offset, scale, rotate) {
        Ok(info) => info,
        Err(StepError::Malformed(reason)) => {
            return Ok(crate::tools::malformed_file_refusal(
                &path,
                "Cannot parse STEP model",
                reason,
            ));
        }
        Err(StepError::NonFiniteTransform { field, reason }) => {
            return Ok(invalid_arg(field, reason));
        }
    };
    let nz = |v: f64| if v == 0.0 { 0.0 } else { v };
    let xyz = |v: [f64; 3]| json!({ "x": nz(v[0]), "y": nz(v[1]), "z": nz(v[2]) });
    Ok(CallToolResult::json(&json!({
        "path": path.display().to_string(),
        "format": "step",
        "units": "mm",
        "source_length_unit": info.source_length_unit,
        "exact": info.exact,
        "approximation_reasons": info.approximation_reasons,
        "solid_count": info.solid_count,
        "face_count": info.face_count,
        "edge_count": info.edge_count,
        "vertex_count": info.vertex_count,
        "model_bounds_mm": info.model_bounds_mm,
        "transform": {
            "offset": xyz(offset),
            "scale": xyz(scale),
            "rotate": xyz(rotate)
        },
        "footprint_3d_bounds_mm": info.footprint_3d_bounds_mm,
        "footprint_2d_bounds_mm": info.footprint_2d_bounds_mm,
        "coordinate_frames": step_reader::coordinate_frames_json()
    })))
}

fn create_with_writer<F>(args: &Value, write: F) -> anyhow::Result<CallToolResult>
where
    F: FnOnce(&Path, &str) -> anyhow::Result<Option<CallToolResult>>,
{
    let path = get_path(args, "output")?;
    if !has_step_extension(&path) {
        return Ok(invalid_arg("output", "must end in .step or .stp"));
    }
    let plan = match plan(args) {
        Ok(p) => p,
        Err(e) => return Ok(e),
    };
    let text = match model_3d::write_step(&plan.name, &plan.solids) {
        Ok(t) => t,
        Err(e) => return Ok(invalid_arg("body", &e)),
    };
    match write(&path, &text) {
        Ok(Some(result)) => return Ok(result),
        Ok(None) => {}
        Err(error) if path.exists() => {
            return Ok(crate::tools::file_outcome_uncertain(
                &path,
                "Create 3D model",
                error.to_string(),
            ));
        }
        Err(error) => return Err(error),
    }
    let boxes: Vec<_> = plan
        .solids
        .iter()
        .map(|s| json!({"name":s.name,"min_mm":s.min,"max_mm":s.max,"color":s.color}))
        .collect();
    Ok(CallToolResult::json(
        &json!({"success":true,"output":path,"format":"step_ap214","units":"mm","approximation":"independent_axis_aligned_boxes","solid_count":boxes.len(),"solids":boxes,"body_source":plan.source,"attached":false,"verification":{"file_readback":"matches_generated_step","cad_kernel":"not_run"}}),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use copperpour_sexp::parse_sexp;
    fn args(path: &Path) -> Value {
        json!({"output":path,"body":{"width_mm":4.,"length_mm":6.,"height_mm":2.,"standoff_mm":0.3},
        "pin_rows":[{"axis":"x","count":3,"pitch_mm":1.5,"width_mm":0.4,"length_mm":0.8,"height_mm":0.3,"center_x_mm":0.,"center_y_mm":-3.4}]})
    }
    #[test]
    fn step_model_pin_rows_are_centred_and_bounds_are_checked_before_write() {
        let a = args(Path::new("unused.step"));
        let p = plan(&a).unwrap();
        assert_eq!(p.solids.len(), 4);
        assert_eq!(p.solids[0].min, [-2., -3., 0.3]);
        assert_eq!(p.solids[1].min, [-1.7, -3.8, 0.]);
        assert_eq!(p.solids[3].max, [1.7, -3., 0.3]);
        let mut a = a.clone();
        a["pin_rows"][0]["axis"] = json!("y");
        let p = plan(&a).unwrap();
        assert_eq!(p.solids[1].min[0], -0.2);
        assert!((p.solids[1].min[1] + 5.3).abs() < 1e-12);
        assert_eq!(p.solids[1].min[2], 0.);
        for (field, value) in [
            ("count", json!(1.5)),
            ("count", json!(129)),
            ("count", json!(0)),
            ("pitch_mm", json!(0)),
            ("center_x_mm", json!(10001)),
            ("color", json!([1, 2, 3])),
        ] {
            let mut a = args(Path::new("unused.step"));
            a["pin_rows"][0][field] = value;
            assert!(
                create_with_writer(&a, |_, _| panic!("invalid geometry reached writer"))
                    .unwrap()
                    .is_error,
                "{field}"
            );
        }
    }
    #[test]
    fn step_model_total_pin_limit_names_count_before_publication() {
        let mut a = args(Path::new("unused.step"));
        let mut row = a["pin_rows"][0].clone();
        row["count"] = json!(128);
        a["pin_rows"] = json!([row.clone(), row.clone()]);
        assert_eq!(
            plan(&a)
                .unwrap_or_else(|_| panic!("256 pins must be accepted"))
                .solids
                .len(),
            257
        );
        a["pin_rows"].as_array_mut().unwrap().push(row);
        let result = create_with_writer(&a, |_, _| panic!("excess pins reached writer")).unwrap();
        assert!(result.is_error);
        let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
            panic!("expected structured error")
        };
        let body: Value = serde_json::from_str(text).unwrap();
        assert_eq!(body["error"]["kind"], "invalid_argument");
        assert_eq!(body["error"]["field"], "count");
    }

    #[test]
    fn step_model_rectangles_require_a_closed_unambiguous_outline() {
        let root = parse_sexp("(footprint X (fp_rect (start 1 2)(end 5 8)(layer F.Fab)))").unwrap();
        assert_eq!(
            rectangle_on_layer(&root, "F.Fab").unwrap(),
            Some(([1., -8.], [5., -2.]))
        );
        for graphics in [
            "(fp_line(start 0 0)(end 1 1)(layer F.Fab))",
            "(fp_rect(start 1 2)(end 5 8)(layer F.Fab))(fp_line(start 1 3)(end 2 2)(layer F.Fab))",
            "(fp_rect(start 0 0)(end 1 1)(layer F.Fab))(fp_rect(start 2 2)(end 3 3)(layer F.Fab))",
            "(fp_circle(center 0 0)(end 1 0)(layer F.Fab))",
            "(fp_rect(start nan 0)(end 1 1)(layer F.Fab))",
            "(fp_rect(start 0 0)(end 1 1)(layer F.Fab))(fp_arc(layer F.Fab))",
        ] {
            let root = parse_sexp(&format!("(footprint X {graphics})")).unwrap();
            assert!(rectangle_on_layer(&root, "F.Fab").is_err());
        }
        let root=parse_sexp("(footprint X (fp_line(start 1 2)(end 5 2)(layer F.Fab))(fp_line(start 5 8)(end 1 8)(layer F.Fab))(fp_line(start 1 8)(end 1 2)(layer F.Fab))(fp_line(start 5 2)(end 5 8)(layer F.Fab)))").unwrap();
        assert_eq!(
            rectangle_on_layer(&root, "F.Fab").unwrap(),
            Some(([1., -8.], [5., -2.]))
        );
    }
    #[test]
    fn step_model_post_write_readback_failure_is_uncertain_and_preserved() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model.step");
        let result = create_with_writer(&args(&path), |p, text| {
            copperpour_sexp::writer::write_new_atomic_verified(p, text)?;
            crate::tools::replace_outcome(
                p,
                "STEP model",
                "Create 3D model",
                Err(copperpour_sexp::SexpError::ReadbackMismatch { path: p.into() }),
            )
        })
        .unwrap();
        assert!(result.is_error);
        assert!(path.is_file());
        let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
            panic!()
        };
        assert_eq!(
            serde_json::from_str::<Value>(text).unwrap()["error"]["kind"],
            "mutation_outcome_uncertain"
        );
    }
    #[test]
    fn step_model_writer_error_after_publication_is_uncertain_and_preserved() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model.step");
        let mut expected = String::new();
        let result = create_with_writer(&args(&path), |p, text| {
            expected = text.to_owned();
            copperpour_sexp::writer::write_new_atomic_verified(p, text)?;
            anyhow::bail!("injected error after publication")
        })
        .unwrap();
        assert!(result.is_error);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
        let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
            panic!("expected structured error")
        };
        let body: Value = serde_json::from_str(text).unwrap();
        assert_eq!(body["error"]["kind"], "mutation_outcome_uncertain");
    }

    #[tokio::test]
    async fn get_3d_model_info_validates_direct_handler_arguments_and_transforms() {
        let dir = tempfile::tempdir().unwrap();
        let step_path = dir.path().join("box.step");
        let step = model_3d::write_step(
            "box",
            &[BoxSolid {
                name: "body".into(),
                min: [1.0, 2.0, 0.5],
                max: [4.0, 6.0, 2.5],
                color: [0.2, 0.3, 0.4],
            }],
        )
        .unwrap();
        std::fs::write(&step_path, step).unwrap();

        let ctx = copperpour_tool_api::test_support::test_ctx();
        let call = |args: Value| {
            let ctx = &ctx;
            async move { handle_get_3d_model_info(&args, ctx).await }
        };

        // Wrong extension, empty path, NUL, directory (with .step extension so it hits !is_file()).
        let folder_step = dir.path().join("folder.step");
        std::fs::create_dir(&folder_step).unwrap();
        let err_body = |r: CallToolResult| {
            let crate::mcp::protocol::ToolContent::Text { text } = &r.content[0] else {
                panic!()
            };
            serde_json::from_str::<Value>(text).unwrap()
        };
        assert!(call(json!({})).await.is_err());
        for (bad_path, label, msg) in [
            (json!("model.wrl"), "wrong ext", ".step or .stp"),
            (json!("   "), "empty", "non-empty"),
            (json!("bad\0.step"), "nul", "NUL"),
            (json!(folder_step), "directory", "regular file"),
        ] {
            let b = err_body(call(json!({ "path": bad_path })).await.unwrap());
            assert_eq!(
                (&b["error"]["kind"], &b["error"]["field"]),
                (&json!("invalid_argument"), &json!("path")),
                "{label}: {b}"
            );
            assert!(
                b["message"].as_str().is_some_and(|m| m.contains(msg)),
                "{label}: {b}"
            );
        }
        // Unknown top-level key rejected directly to match additionalProperties: false.
        let b = err_body(
            call(json!({ "path": step_path, "extra": 1 }))
                .await
                .unwrap(),
        );
        assert_eq!(
            (&b["error"]["kind"], &b["error"]["field"]),
            (&json!("invalid_argument"), &json!("extra"))
        );
        // Byte limit, NotADirectory, and missing-file checks.
        let (small, big) = (dir.path().join("small.step"), dir.path().join("big.step"));
        std::fs::write(&small, "x".repeat(64)).unwrap();
        std::fs::write(&big, "x".repeat(100)).unwrap();
        assert_eq!(
            read_step_file_with_limit(&small, 64)
                .unwrap()
                .unwrap()
                .len(),
            64
        );
        for p in [big, small.join("child.step")] {
            let b = err_body(read_step_file_with_limit(&p, 64).unwrap().unwrap_err());
            assert_eq!(
                (&b["error"]["kind"], &b["error"]["field"]),
                (&json!("invalid_argument"), &json!("path"))
            );
        }
        assert_eq!(
            err_body(
                read_step_file_with_limit(&dir.path().join("missing.step"), 64)
                    .unwrap()
                    .unwrap_err()
            )["error"]["kind"],
            "file_not_found"
        );
        // Operation-based transform overflow attribution.
        let unit = "#10=(LENGTH_UNIT() NAMED_UNIT(*) SI_UNIT(.MILLI.,.METRE.));";
        let (huge_scale, huge_off) = (
            dir.path().join("huge_scale.step"),
            dir.path().join("huge_off.step"),
        );
        for (p, x) in [(&huge_scale, "1e120"), (&huge_off, "1e308")] {
            std::fs::write(p, format!("ISO-10303-21;\nHEADER;\nENDSEC;\nDATA;\n{unit}\n#20=(GEOMETRIC_REPRESENTATION_CONTEXT(3) GLOBAL_UNIT_ASSIGNED_CONTEXT((#10)) REPRESENTATION_CONTEXT('',''));\n#30=CARTESIAN_POINT('',({x},0.,0.));\n#31=VERTEX_POINT('',#30);\n#21=SHAPE_REPRESENTATION('r',(#31),#20);\nENDSEC;\nEND-ISO-10303-21;\n")).unwrap();
        }
        // Transform validation: null, non-object, unknown key, non-number, and overflow attribution.
        for (args, expected_field) in [
            (
                json!({ "path": huge_scale, "scale": { "x": 1e190 }, "offset": { "y": 1e250 } }),
                "scale",
            ),
            (
                json!({ "path": huge_off, "offset": { "x": 1e308 } }),
                "offset",
            ),
            (json!({ "path": step_path, "offset": null }), "offset"),
            (json!({ "path": step_path, "scale": [1, 1, 1] }), "scale"),
            (
                json!({ "path": step_path, "offset": { "w": 1.0 } }),
                "offset.w",
            ),
            (
                json!({ "path": step_path, "rotate": { "x": "30" } }),
                "rotate.x",
            ),
            (
                json!({ "path": step_path, "scale": { "x": 1e308 } }),
                "scale",
            ),
        ] {
            let b = err_body(call(args.clone()).await.unwrap());
            assert_eq!(
                (&b["error"]["kind"], &b["error"]["field"]),
                (&json!("invalid_argument"), &json!(expected_field)),
                "{args}: {b}"
            );
        }

        // Valid call reports exact metadata and all three coordinate frames.
        let body = err_body(call(json!({ "path": step_path, "offset": { "x": 1.5, "y": -2.0, "z": 0.5 }, "scale": { "x": 1.2 }, "rotate": { "z": 90.0 } })).await.unwrap());
        assert_eq!(body["format"], "step");
        assert_eq!(body["units"], "mm");
        assert_eq!(body["source_length_unit"], "millimetre");
        assert_eq!(
            (&body["exact"], &body["solid_count"]),
            (&json!(true), &json!(1))
        );
        assert_eq!(
            body["transform"]["scale"],
            json!({ "x": 1.2, "y": 1.0, "z": 1.0 })
        );
        assert!(
            body["coordinate_frames"]["footprint_2d"]
                .as_str()
                .unwrap()
                .contains("y_2d = -y_3d")
        );
        // Negative zero echoed in transform is normalized to +0.0.
        let body = err_body(
            call(json!({ "path": step_path, "offset": { "x": -0.0 } }))
                .await
                .unwrap(),
        );
        assert!(
            body["transform"]["offset"]["x"]
                .as_f64()
                .unwrap()
                .is_sign_positive(),
            "{body}"
        );
    }

    #[tokio::test]
    async fn get_3d_model_info_standalone_served_refusals_do_not_capture_reports() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("absent.step");
        let broken = dir.path().join("broken.step");
        std::fs::write(&broken, "not a step file").unwrap();
        let non_utf8 = dir.path().join("non-utf8.step");
        std::fs::write(&non_utf8, [0xff, 0xfe, 0x00, 0x28]).unwrap();
        let valid = dir.path().join("valid.step");
        std::fs::write(&valid, "").unwrap();
        let too_long = dir.path().join(format!("{}.step", "a".repeat(300)));
        async fn check(args: Value, kind: &str, field: &str) {
            let (is_err, body, cap) =
                crate::test_support::served_tool("get_3d_model_info", args).await;
            let got = body["error"]["kind"].as_str().unwrap_or_default();
            assert!(is_err && got == kind, "{body}");
            if !field.is_empty() {
                assert_eq!(body["error"]["field"], field, "{body}");
            }
            assert!(body["message"].as_str().is_some_and(|m| !m.is_empty()));
            assert_eq!(cap, 0, "{body}");
        }
        check(json!({}), "invalid_argument", "").await;
        let (wrl, child) = (dir.path().join("model.wrl"), valid.join("child.step"));
        check(json!({ "path": wrl }), "invalid_argument", "path").await;
        check(json!({ "path": child }), "invalid_argument", "path").await;
        check(json!({ "path": missing }), "file_not_found", "").await;
        check(json!({ "path": broken }), "malformed_file", "").await;
        check(json!({ "path": non_utf8 }), "malformed_file", "").await;
        #[cfg(unix)]
        {
            let loop_step = dir.path().join("loop.step");
            std::os::unix::fs::symlink(&loop_step, &loop_step).unwrap();
            check(json!({ "path": loop_step }), "invalid_argument", "path").await;
        }
        let (is_err, body, cap) =
            crate::test_support::served_tool("get_3d_model_info", json!({ "path": too_long }))
                .await;
        let got = body["error"]["kind"].as_str().unwrap_or_default();
        let ok = got == "invalid_argument" || (!cfg!(unix) && got == "file_not_found");
        assert!(is_err && ok && cap == 0, "{body}");
        if got == "invalid_argument" {
            assert_eq!(body["error"]["field"], "path", "{body}");
        }
        assert!(body["message"].as_str().is_some_and(|m| !m.is_empty()));
    }
}
