use super::SexpNode;
use base64::{Engine, engine::general_purpose::STANDARD};

/// KiCad's resolution for an image that doesn't state one.
const DEFAULT_PPI: f64 = 300.0;

/// Width and height in millimetres at which KiCad draws a saved PNG image.
/// `legacy` is for files up to version 20230121, which it draws at 300 PPI
/// whatever the image says.
pub(super) fn drawn_size(node: &SexpNode, legacy: bool) -> Result<(f64, f64), &'static str> {
    let data: String = node
        .find("data")
        .and_then(SexpNode::children)
        .unwrap_or_default()
        .iter()
        .skip(1)
        .filter_map(SexpNode::as_str)
        .collect();
    let data = STANDARD.decode(data).map_err(|_| "invalid_image_data")?;
    let (width, height, ppi) = png_size(&data)?;
    let scale = match node.find("scale") {
        Some(scale) => scale.get_f64(1).ok_or("invalid_item_geometry")?,
        None => 1.0,
    };
    // KiCad ignores a scale it can't use.
    let scale = if scale.is_normal() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let pixel = 25.4 / if legacy { DEFAULT_PPI } else { ppi } * scale;
    Ok((f64::from(width) * pixel, f64::from(height) * pixel))
}

fn word(bytes: &[u8]) -> u32 {
    u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

/// The checksum that ends a PNG chunk, over its kind and body.
pub(super) fn crc32(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(u32::MAX, |crc, byte| {
        (0..8).fold(crc ^ u32::from(*byte), |crc, _| {
            (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg())
        })
    })
}

/// A PNG's pixel size and the resolution KiCad reads from it.
fn png_size(data: &[u8]) -> Result<(u32, u32, f64), &'static str> {
    let invalid = "invalid_image_data";
    let mut rest = data
        .strip_prefix(b"\x89PNG\r\n\x1a\n")
        .ok_or("image_format_not_measured")?;
    let mut size = None;
    let mut resolution = None;
    let mut has_pixels = false;
    loop {
        if rest.len() < 8 {
            return Err(invalid);
        }
        let kind = &rest[4..8];
        let end = 8_usize.saturating_add(word(rest) as usize);
        let body = rest.get(8..end).ok_or(invalid)?;
        let checksum = rest.get(end..end.saturating_add(4)).ok_or(invalid)?;
        // The pixels don't affect the size, and can be large.
        if kind != b"IDAT" && word(checksum) != crc32(&rest[4..end]) {
            return Err(invalid);
        }
        match kind {
            b"IHDR" if body.len() == 13 => size = Some((word(body), word(&body[4..]))),
            // libpng keeps the first one, and none after the pixels.
            b"pHYs" if body.len() == 9 && !has_pixels => {
                resolution.get_or_insert(body);
            }
            b"IDAT" => has_pixels |= !body.is_empty(),
            b"IEND" => break,
            _ => {}
        }
        rest = &rest[end + 4..];
    }
    let (width, height) = size
        .filter(|(w, h)| has_pixels && *w > 0 && *h > 0)
        .ok_or(invalid)?;
    let ppi = resolution.and_then(phys_ppi).unwrap_or(DEFAULT_PPI);
    Ok((width, height, ppi))
}

/// `BITMAP_BASE::updatePPI`: the horizontal resolution alone, in whole pixels
/// per centimetre when the unit is the metre. KiCad reads it as a signed number and
/// skips one below two.
fn phys_ppi(body: &[u8]) -> Option<f64> {
    let across = i32::try_from(word(body)).ok()?;
    let (dots, ppi) = if body[8] == 1 {
        let per_cm = across / 100;
        (per_cm, (f64::from(per_cm) * 2.54).round())
    } else {
        (across, f64::from(across))
    };
    (dots > 1).then_some(ppi)
}
