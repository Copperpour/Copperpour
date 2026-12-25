//! Fields of a board item that the vendored protocol does not declare.
//!
//! `UpdateItems` replaces a whole item, and decoding drops every field the
//! vendored protocol lacks, so an item read, changed and sent back loses what
//! a newer KiCad added (#1899). Before an update goes out, the item as KiCad
//! sent it is compared with what it re-encodes to. A field in
//! [`stays_valid_when_moved`] is put back into the outgoing item. Any other
//! refuses the update, because its value may need to follow the change.
//!
//! The comparison works on the wire format, so it also finds fields of KiCad
//! versions that did not exist when this was written.

use super::*;
use crate::builders::any_type_name;

const FOOTPRINT: &str = "kiapi.board.types.FootprintInstance";
const FIELD: &str = "kiapi.board.types.Field";
const GRAPHIC: &str = "kiapi.board.types.BoardGraphicShape";

fn short_name(item: &str) -> &str {
    item.strip_prefix("kiapi.board.types.").unwrap_or(item)
}

/// One field of an encoded message.
struct WireField<'a> {
    number: u32,
    /// The content of a length-delimited field.
    content: Option<&'a [u8]>,
    /// The whole field, tag included.
    raw: &'a [u8],
    /// A `double` or `float` holding `-0.0`, which encodes the same value
    /// as no field.
    is_negative_zero: bool,
}

/// Take the first field off the encoded fields in `rest`, or `None` when they
/// are not a message.
fn take_field<'a>(rest: &mut &'a [u8]) -> Option<WireField<'a>> {
    use prost::encoding::{WireType, decode_key, decode_varint};

    let start = *rest;
    let (number, wire_type) = decode_key(rest).ok()?;
    let length = match wire_type {
        WireType::Varint => {
            decode_varint(rest).ok()?;
            0
        }
        WireType::SixtyFourBit => 8,
        WireType::ThirtyTwoBit => 4,
        WireType::LengthDelimited => usize::try_from(decode_varint(rest).ok()?).ok()?,
        // proto3 has no groups.
        WireType::StartGroup | WireType::EndGroup => return None,
    };
    let content = rest.get(..length)?;
    *rest = &rest[length..];
    // KiCad sends `-0.0`, which prost re-encodes as no field, like `0.0`.
    let is_negative_zero = match wire_type {
        WireType::SixtyFourBit => content == (-0.0f64).to_le_bytes(),
        WireType::ThirtyTwoBit => content == (-0.0f32).to_le_bytes(),
        _ => false,
    };
    Some(WireField {
        number,
        content: (wire_type == WireType::LengthDelimited).then_some(content),
        raw: &start[..start.len() - rest.len()],
        is_negative_zero,
    })
}

/// The fields of an encoded message, or `None` when `bytes` is not one.
fn wire_fields(mut bytes: &[u8]) -> Option<Vec<WireField<'_>>> {
    let mut fields = Vec::new();
    while !bytes.is_empty() {
        fields.push(take_field(&mut bytes)?);
    }
    Some(fields)
}

/// The content of the first field `number` of an encoded message.
fn content_of(mut bytes: &[u8], number: u32) -> Option<&[u8]> {
    loop {
        let field = take_field(&mut bytes)?;
        if field.number == number {
            return field.content;
        }
    }
}

/// A field KiCad sent that decoding dropped.
#[derive(Debug, PartialEq)]
struct UnreadField {
    /// Field numbers from the item down to the field.
    path: Vec<u32>,
    raw: Vec<u8>,
}

/// Collect the fields of `held` that `decoded`, its re-encoding, lacks.
fn collect_unread(held: &[u8], decoded: &[u8], path: &[u32], unread: &mut Vec<UnreadField>) {
    let (Some(held), Some(mut decoded)) = (wire_fields(held), wire_fields(decoded)) else {
        // Differing content that is no message: the value itself was not kept.
        unread.push(UnreadField {
            path: path.to_vec(),
            raw: held.to_vec(),
        });
        return;
    };
    // Equal fields pair first, since KiCad writes map entries in any order.
    let mut changed = Vec::new();
    for field in held {
        match decoded.iter().position(|other| other.raw == field.raw) {
            Some(index) => {
                decoded.remove(index);
            }
            None if field.is_negative_zero => {}
            None => changed.push(field),
        }
    }
    for field in changed {
        let path = [path, &[field.number]].concat();
        let pair = decoded
            .iter()
            .position(|other| other.number == field.number)
            .map(|index| decoded.remove(index));
        match (field.content, pair.and_then(|other| other.content)) {
            (Some(held), Some(decoded)) => collect_unread(held, decoded, &path, unread),
            _ => unread.push(UnreadField {
                path,
                raw: field.raw.to_vec(),
            }),
        }
    }
}

/// `item` decoded with the vendored protocol and encoded again.
fn reencoded(item: &prost_types::Any) -> std::result::Result<Vec<u8>, String> {
    use kiapi::board::types as board;

    fn through<M: Message + Default>(bytes: &[u8]) -> Option<Vec<u8>> {
        M::decode(bytes).ok().map(|message| message.encode_to_vec())
    }
    let bytes = item.value.as_slice();
    let name = any_type_name(item);
    match short_name(name) {
        "Track" => through::<board::Track>(bytes),
        "Arc" => through::<board::Arc>(bytes),
        "Via" => through::<board::Via>(bytes),
        "BoardGraphicShape" => through::<board::BoardGraphicShape>(bytes),
        "BoardText" => through::<board::BoardText>(bytes),
        "BoardTextBox" => through::<board::BoardTextBox>(bytes),
        "Barcode" => through::<board::Barcode>(bytes),
        "Pad" => through::<board::Pad>(bytes),
        "Zone" => through::<board::Zone>(bytes),
        "Dimension" => through::<board::Dimension>(bytes),
        "ReferenceImage" => through::<board::ReferenceImage>(bytes),
        "ReferencePoint" => through::<board::ReferencePoint>(bytes),
        "Group" => through::<board::Group>(bytes),
        "Field" => through::<board::Field>(bytes),
        "Table" => through::<board::Table>(bytes),
        "Footprint3DModel" => through::<board::Footprint3DModel>(bytes),
        "FootprintInstance" => through::<board::FootprintInstance>(bytes),
        _ => return Err(format!("an item of type {name}")),
    }
    .ok_or_else(|| format!("a {name} it cannot decode"))
}

fn unread_fields(item: &prost_types::Any) -> std::result::Result<Vec<UnreadField>, String> {
    let decoded = reencoded(item)?;
    let mut unread = Vec::new();
    if decoded != item.value {
        collect_unread(&item.value, &decoded, &[], &mut unread);
    }
    Ok(unread)
}

/// Whether the field at `path` of an item of type `item` (a KiCad 11.0.0-rc1
/// field number) means the same after the item is moved, turned or edited, so
/// that its old value can go back as it was. Geometry never does.
fn stays_valid_when_moved(item: &str, path: &[u32]) -> bool {
    // A footprint's mandatory fields, on the instance and in its definition.
    let (item, path) = match path {
        [7..=10, field @ ..] | [6, 7..=10, field @ ..] if item == FOOTPRINT => (FIELD, field),
        _ => (item, path),
    };
    is_always_sent(item, path)
        || matches!(
            (short_name(item), path),
            // Custom properties, a field's text having its own.
            ("Track", [10])
                | ("Arc" | "Via", [11])
                | ("BoardGraphicShape", [8])
                | ("BoardText" | "BoardTextBox" | "Group" | "ReferencePoint", [7])
                | ("Field", [5] | [3, 7])
                | ("Pad", [17])
                | ("Zone" | "Table", [15])
                | ("Dimension", [25])
                | ("Barcode", [16])
                | ("ReferenceImage", [9])
                | ("FootprintInstance", [19])
                // Line endings.
                | ("BoardGraphicShape", [1, 12 | 13])
                // Simulation role of a pad.
                | ("Pad", [12])
                // Exclusion from simulation, and height above the board.
                | ("FootprintInstance", [11, 10] | [6, 3, 10] | [6, 13])
        )
}

/// Whether KiCad 11 sends the field at `path` for every item of this type, so
/// that its presence does not mean anyone set it: the copper thieving settings
/// of a zone, and the border stroke of a text box.
fn is_always_sent(item: &str, path: &[u32]) -> bool {
    matches!(
        (short_name(item), path),
        ("Zone", [6, 10]) | ("BoardTextBox", [8])
    )
}

/// `message` with `raw` added to its submessage at `parents`, or `None` when
/// it has no such submessage.
fn with_field(message: &[u8], parents: &[u32], raw: &[u8]) -> Option<Vec<u8>> {
    let Some((parent, parents)) = parents.split_first() else {
        return Some([message, raw].concat());
    };
    let fields = wire_fields(message)?;
    let index = fields.iter().position(|field| field.number == *parent)?;
    let content = with_field(fields[index].content?, parents, raw)?;
    let mut result = Vec::with_capacity(message.len() + raw.len() + 8);
    for (position, field) in fields.iter().enumerate() {
        if position == index {
            prost::encoding::bytes::encode(field.number, &content, &mut result);
        } else {
            result.extend(field.raw);
        }
    }
    Some(result)
}

/// The KIID of an encoded item. It is field 1, except that a graphic has it
/// after its shape, and a footprint field on its text.
fn item_kiid(item: &prost_types::Any) -> Option<String> {
    let bytes = item.value.as_slice();
    let kiid = match any_type_name(item) {
        GRAPHIC => content_of(bytes, 4)?,
        FIELD => content_of(content_of(bytes, 3)?, 1)?,
        _ => content_of(bytes, 1)?,
    };
    let kiid = kiapi::common::types::Kiid::decode(kiid).ok()?;
    (!kiid.value.is_empty()).then_some(kiid.value)
}

fn describe(item: &str, field: &UnreadField) -> String {
    let path: Vec<String> = field.path.iter().map(u32::to_string).collect();
    format!("field {} of {item}", path.join("."))
}

/// Put the fields of `held` that decoding dropped back into `sent`, the item
/// about to replace it. The error names what cannot be put back.
fn keep_unread_fields(
    held: &prost_types::Any,
    sent: &mut prost_types::Any,
) -> std::result::Result<(), String> {
    if held.value == sent.value {
        return Ok(());
    }
    let name = any_type_name(held);
    if name == FOOTPRINT {
        keep_unread_children(held, sent)?;
    }
    let mut lost = unread_fields(held)?;
    if !lost.is_empty() {
        // A footprint's children keep theirs when only the footprint was
        // decoded, as in one sent back to undo a move.
        let present = unread_fields(sent)?;
        lost.retain(|field| !present.contains(field));
    }
    for field in lost {
        let kept = stays_valid_when_moved(name, &field.path)
            .then(|| with_field(&sent.value, &field.path[..field.path.len() - 1], &field.raw))
            .flatten();
        sent.value = kept.ok_or_else(|| describe(name, &field))?;
    }
    Ok(())
}

/// [`keep_unread_fields`] for the items inside a footprint, which travel
/// encoded and so compare equal in the footprint's own fields.
fn keep_unread_children(
    held: &prost_types::Any,
    sent: &mut prost_types::Any,
) -> std::result::Result<(), String> {
    let decode = |item: &prost_types::Any| {
        kiapi::board::types::FootprintInstance::decode(item.value.as_slice())
            .map_err(|_| "a footprint it cannot decode".to_string())
    };
    let children = decode(held)?.definition.unwrap_or_default().items;
    let mut footprint = decode(sent)?;
    let mut definition = footprint.definition.take().unwrap_or_default();
    let key = |item: &prost_types::Any| Some((any_type_name(item).to_owned(), item_kiid(item)?));
    // By KIID, since a large footprint has thousands of pads.
    let successors: std::collections::HashMap<_, _> = definition
        .items
        .iter()
        .enumerate()
        .filter_map(|(index, item)| Some((key(item)?, index)))
        .collect();
    for child in &children {
        let successor = match key(child) {
            Some(key) => successors.get(&key).copied(),
            // A 3D model has no KIID.
            None => definition.items.iter().position(|item| item == child),
        };
        if let Some(index) = successor {
            keep_unread_fields(child, &mut definition.items[index])?;
            continue;
        }
        // The update removes or replaces this child, so there is nothing to
        // put its fields back into.
        let name = any_type_name(child);
        if let Some(lost) = unread_fields(child)?
            .iter()
            .find(|field| !is_always_sent(name, &field.path))
        {
            return Err(describe(name, lost));
        }
    }
    footprint.definition = Some(definition);
    sent.value = footprint.encode_to_vec();
    Ok(())
}

/// The items a client has read, by KIID, as KiCad sent them.
pub(super) type ReadItems = std::collections::HashMap<String, prost_types::Any>;

impl KiCadIpcClient {
    /// Remember the items of `reply`, if it is a `GetItemsResponse`, for
    /// [`Self::keep_unread_fields_in`].
    pub(super) fn remember_read_items(&self, reply: Option<&prost_types::Any>) {
        const REPLY: &str = "kiapi.common.commands.GetItemsResponse";
        // The caller reports a reply that does not decode.
        let Some(response) = reply
            .and_then(|reply| decode_as::<kiapi::common::commands::GetItemsResponse>(reply, REPLY))
        else {
            return;
        };
        self.lock_read_items().extend(
            response
                .items
                .into_iter()
                .filter_map(|item| Some((item_kiid(&item)?, item))),
        );
    }

    fn lock_read_items(&self) -> std::sync::MutexGuard<'_, ReadItems> {
        // A panic elsewhere leaves the map whole.
        self.read_items
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Make `items`, about to replace items on the board, keep the fields
    /// that decoding them dropped, or refuse the update.
    ///
    /// They are compared with what this client last read, which is what the
    /// caller edited. KiCad is not asked again: after an update its
    /// `GetItemsById` can answer with the commit's undo copy.
    pub(super) fn keep_unread_fields_in(&self, items: &mut [prost_types::Any]) -> Result<()> {
        let read = self.lock_read_items();
        for item in items {
            let Some((id, held)) = item_kiid(item).and_then(|id| read.get_key_value(&id)) else {
                tracing::warn!(
                    item = any_type_name(item),
                    "updating an item this client has not read: fields of a newer KiCad are lost"
                );
                continue;
            };
            keep_unread_fields(held, item).map_err(|unread| {
                let label = decode_as::<kiapi::board::types::FootprintInstance>(held, FOOTPRINT)
                    .map(|footprint| {
                        format!(
                            "footprint '{}'",
                            crate::builders::footprint_reference(&footprint)
                        )
                    })
                    .unwrap_or_else(|| any_type_name(held).to_string());
                PreflightRefusal::check_failed(format!(
                    "{label} ({id}) holds data from a newer KiCad that Copperpour cannot read \
                     ({unread}), and this update would erase it. Make the change in KiCad"
                ))
            })?;
        }
        Ok(())
    }
}
