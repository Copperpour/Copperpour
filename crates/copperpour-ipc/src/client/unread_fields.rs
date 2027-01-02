//! Fields of a board item that the vendored protocol does not declare.
//!
//! `UpdateItems` replaces a whole item, and decoding drops every field the
//! vendored protocol lacks, so an item read, changed and sent back loses what
//! a newer KiCad added (#1899). Before an update goes out, the item as KiCad
//! sent it is compared with what it re-encodes to. A field in
//! [`stays_valid_when_moved`] is put back into the outgoing item. Any other
//! refuses the update, because its value may need to follow the change. An
//! item that is to be created from one KiCad sent, a copy or one put back,
//! gets them the same way ([`KiCadIpcClient::keep_unread_fields_of`]).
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
    wire_type: prost::encoding::WireType,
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
        wire_type,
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

/// Rewrite selected length-delimited fields in `bytes`, keeping all other
/// bytes verbatim. Returns `None` if nothing changed or `bytes` is malformed.
fn rewrite_length_delimited_fields(
    bytes: &[u8],
    match_field: impl Fn(u32) -> bool,
    mut rewrite: impl FnMut(u32, &[u8]) -> Option<Vec<u8>>,
) -> Option<Vec<u8>> {
    let fields = wire_fields(bytes)?;
    let mut out = Vec::new();
    let mut changed = false;
    for (index, field) in fields.iter().enumerate() {
        let updated = if match_field(field.number) {
            field
                .content
                .and_then(|content| rewrite(field.number, content))
        } else {
            None
        };
        if let Some(updated) = updated {
            if !changed {
                out.reserve(bytes.len());
                for prior in &fields[..index] {
                    out.extend(prior.raw);
                }
                changed = true;
            }
            prost::encoding::bytes::encode(field.number, &updated, &mut out);
        } else if changed {
            out.extend(field.raw);
        }
    }
    changed.then_some(out)
}

/// Whether `field` is a KiCad 10 `int32` varint field of
/// `PostMachiningProperties` (`size`/`depth`/`angle`). KiCad 11 encodes these
/// as `Distance`/`Angle` submessages (`WireType::LengthDelimited`), and
/// corrupt payloads of other wire types fail decode.
fn is_kicad10_post_machining_field(field: &WireField<'_>) -> bool {
    matches!(field.number, 2..=4) && field.wire_type == prost::encoding::WireType::Varint
}

/// Strip KiCad 10 `int32` varint `size`/`depth`/`angle` fields from a
/// `PostMachiningProperties` submessage so the vendored KiCad 11 schema can
/// decode it. Keeps the parent field even when empty so `mode == 0` entries
/// still round-trip via `collect_unread` + `with_field`.
fn strip_kicad10_post_machining_props(bytes: &[u8]) -> Option<Vec<u8>> {
    let fields = wire_fields(bytes)?;
    let mut changed = false;
    let mut out = Vec::new();
    for (index, field) in fields.iter().enumerate() {
        if is_kicad10_post_machining_field(field) {
            if !changed {
                out.reserve(bytes.len());
                for prior in &fields[..index] {
                    out.extend(prior.raw);
                }
                changed = true;
            }
        } else if changed {
            out.extend(field.raw);
        }
    }
    changed.then_some(out)
}

fn strip_kicad10_post_machining_in_pad_stack(bytes: &[u8]) -> Option<Vec<u8>> {
    rewrite_length_delimited_fields(
        bytes,
        |number| matches!(number, 12 | 13),
        |_, content| strip_kicad10_post_machining_props(content),
    )
}

fn strip_kicad10_post_machining_in_item(short_type: &str, bytes: &[u8]) -> Option<Vec<u8>> {
    match short_type {
        "Via" => rewrite_length_delimited_fields(
            bytes,
            |number| number == 3,
            |_, content| strip_kicad10_post_machining_in_pad_stack(content),
        ),
        "Pad" => rewrite_length_delimited_fields(
            bytes,
            |number| number == 6,
            |_, content| strip_kicad10_post_machining_in_pad_stack(content),
        ),
        "Footprint" => rewrite_length_delimited_fields(
            bytes,
            |number| number == 11,
            |_, content| strip_kicad10_post_machining_in_any_bytes(content),
        ),
        "FootprintInstance" => rewrite_length_delimited_fields(
            bytes,
            |number| number == 6,
            |_, definition| {
                rewrite_length_delimited_fields(
                    definition,
                    |number| number == 11,
                    |_, content| strip_kicad10_post_machining_in_any_bytes(content),
                )
            },
        ),
        _ => None,
    }
}

fn strip_kicad10_post_machining_in_any_bytes(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut any = prost_types::Any::decode(bytes).ok()?;
    let updated =
        strip_kicad10_post_machining_in_item(short_name(any_type_name(&any)), &any.value)?;
    any.value = updated;
    Some(any.encode_to_vec())
}

fn strip_kicad10_post_machining_in_net_class(bytes: &[u8]) -> Option<Vec<u8>> {
    rewrite_length_delimited_fields(
        bytes,
        |number| number == 3,
        |_, board| {
            rewrite_length_delimited_fields(
                board,
                |number| matches!(number, 6 | 7),
                |_, stack| strip_kicad10_post_machining_in_pad_stack(stack),
            )
        },
    )
}

/// Strip KiCad 10 `int32` varint `PostMachiningProperties` fields from an IPC
/// reply before callers decode it with the vendored KiCad 11 protocol (#67,
/// #2077). Call [`KiCadIpcClient::remember_read_items`] first so `read_items`
/// keeps KiCad's original bytes for `UpdateItems` round-tripping.
pub(super) fn strip_kicad10_post_machining_in_reply(reply: &mut prost_types::Any) {
    let updated = match any_type_name(reply) {
        "kiapi.common.commands.GetItemsResponse" => rewrite_length_delimited_fields(
            &reply.value,
            |number| number == 3,
            |_, content| strip_kicad10_post_machining_in_any_bytes(content),
        ),
        "kiapi.common.commands.SelectionResponse" => rewrite_length_delimited_fields(
            &reply.value,
            |number| number == 1,
            |_, content| strip_kicad10_post_machining_in_any_bytes(content),
        ),
        "kiapi.common.commands.CreateItemsResponse"
        | "kiapi.common.commands.UpdateItemsResponse"
        | "kiapi.board.commands.FlipItemsResponse" => rewrite_length_delimited_fields(
            &reply.value,
            |number| number == 3,
            |_, result| {
                rewrite_length_delimited_fields(
                    result,
                    |number| number == 2,
                    |_, content| strip_kicad10_post_machining_in_any_bytes(content),
                )
            },
        ),
        "kiapi.common.commands.NetClassesResponse" => rewrite_length_delimited_fields(
            &reply.value,
            |number| number == 1,
            |_, content| strip_kicad10_post_machining_in_net_class(content),
        ),
        "kiapi.board.commands.NetClassForNetsResponse" => rewrite_length_delimited_fields(
            &reply.value,
            |number| number == 1,
            |_, entry| {
                rewrite_length_delimited_fields(
                    entry,
                    |number| number == 2,
                    |_, content| strip_kicad10_post_machining_in_net_class(content),
                )
            },
        ),
        _ => None,
    };
    if let Some(updated) = updated {
        reply.value = updated;
    }
}

/// `item` as the vendored protocol can decode it.
pub(super) fn decodable(item: &prost_types::Any) -> std::borrow::Cow<'_, prost_types::Any> {
    match strip_kicad10_post_machining_in_item(short_name(any_type_name(item)), &item.value) {
        Some(value) => std::borrow::Cow::Owned(prost_types::Any {
            type_url: item.type_url.clone(),
            value,
        }),
        None => std::borrow::Cow::Borrowed(item),
    }
}

/// `item` decoded with the vendored protocol and encoded again.
fn reencoded(item: &prost_types::Any) -> std::result::Result<Vec<u8>, String> {
    use kiapi::board::types as board;

    fn through<M: Message + Default>(bytes: &[u8]) -> Option<Vec<u8>> {
        M::decode(bytes).ok().map(|message| message.encode_to_vec())
    }
    let name = any_type_name(item);
    let decodable = decodable(item);
    let bytes = decodable.value.as_slice();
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
        "Body3D" => through::<board::Body3D>(bytes),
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

/// Whether the field at `path` of an item of type `item` means the same after
/// the item is moved, turned or edited, so that its old value can go back as
/// it was. Geometry never does.
fn stays_valid_when_moved(item: &str, path: &[u32]) -> bool {
    matches!(
        (short_name(item), path),
        // KiCad 10 counterbore/countersink `int32` varints are hole-relative
        // scalars that stay valid when a via or pad moves, rotates, or changes
        // net/teardrops; dropping the submessage itself fails `with_field`
        // (#67, #2077).
        ("Via", [3, 12 | 13, 2..=4]) | ("Pad", [6, 12 | 13, 2..=4])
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
        if let Some(lost) = unread_fields(child)?.first() {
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
            keep_unread_fields(held, item)
                .map_err(|unread| cannot_keep(held, id, &unread, "this update would erase it"))?;
        }
        Ok(())
    }

    /// Give `item`, made from KiCad's message of the track, arc or via `id`
    /// that this client read, the fields that decoding it dropped. Creating an
    /// item does not do this itself: a copy has no KIID to find its source by.
    /// The vendored protocol may not decode `item` afterwards.
    pub fn keep_unread_fields_of(&self, id: &str, item: &mut prost_types::Any) -> Result<()> {
        let read = self.lock_read_items();
        let held = read
            .get(id)
            .with_context(|| format!("item {id} was not read from KiCad"))?;
        keep_unread_fields(held, item)
            .map_err(|unread| cannot_keep(held, id, &unread, "a copy would not have it").into())
    }
}

/// The refusal to write an item without the `unread` field `held` has.
fn cannot_keep(
    held: &prost_types::Any,
    id: &str,
    unread: &str,
    consequence: &str,
) -> PreflightRefusal {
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
         ({unread}), and {consequence}. Make the change in KiCad"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Rewrite a KiCad 11 `PostMachiningProperties` submessage into KiCad 10's
    /// `int32` varint wire form (`size`/`depth`/`angle` as varints).
    fn kicad10_post_machining_props(bytes: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        for field in wire_fields(bytes).unwrap() {
            match field.number {
                2 => prost::encoding::int32::encode(2, &1_600_000, &mut out),
                3 => prost::encoding::int32::encode(3, &500_000, &mut out),
                4 => prost::encoding::int32::encode(4, &900, &mut out),
                _ => out.extend(field.raw),
            }
        }
        out
    }

    fn as_kicad10_post_machined_item(item: &prost_types::Any) -> prost_types::Any {
        let updated = match short_name(any_type_name(item)) {
            "Via" => rewrite_length_delimited_fields(
                &item.value,
                |n| n == 3,
                |_, stack| {
                    rewrite_length_delimited_fields(
                        stack,
                        |n| matches!(n, 12 | 13),
                        |_, pm| Some(kicad10_post_machining_props(pm)),
                    )
                },
            ),
            "Pad" => rewrite_length_delimited_fields(
                &item.value,
                |n| n == 6,
                |_, stack| {
                    rewrite_length_delimited_fields(
                        stack,
                        |n| matches!(n, 12 | 13),
                        |_, pm| Some(kicad10_post_machining_props(pm)),
                    )
                },
            ),
            "FootprintInstance" => rewrite_length_delimited_fields(
                &item.value,
                |n| n == 6,
                |_, def| {
                    rewrite_length_delimited_fields(
                        def,
                        |n| n == 11,
                        |_, child_bytes| {
                            let mut child = prost_types::Any::decode(child_bytes).ok()?;
                            if short_name(any_type_name(&child)) != "Pad" {
                                return None;
                            }
                            let rewritten = as_kicad10_post_machined_item(&child);
                            (rewritten.value != child.value).then(|| {
                                child.value = rewritten.value;
                                child.encode_to_vec()
                            })
                        },
                    )
                },
            ),
            _ => None,
        };
        prost_types::Any {
            type_url: item.type_url.clone(),
            value: updated.unwrap_or_else(|| item.value.clone()),
        }
    }

    #[test]
    fn strip_reply_decodes_echoed_kicad10_items_in_update_and_flip_responses() {
        let capture = kiapi::common::commands::GetItemsResponse::decode(
            include_bytes!("../../tests/fixtures/post_machined_via_kicad11.ipc.bin").as_slice(),
        )
        .unwrap();
        let k11_via = capture
            .items
            .iter()
            .find(|item| {
                any_type_name(item) == "kiapi.board.types.Via"
                    && content_of(content_of(&item.value, 3).unwrap_or(&[]), 12).is_some()
            })
            .unwrap();
        let k11_fp = capture
            .items
            .iter()
            .find(|item| any_type_name(item) == FOOTPRINT)
            .unwrap();

        // KiCad 11 decodes directly under the vendored 11.0.0-rc1 schema.
        assert!(kiapi::board::types::Via::decode(k11_via.value.as_slice()).is_ok());

        let raw_via = as_kicad10_post_machined_item(k11_via);
        let raw_fp = as_kicad10_post_machined_item(k11_fp);
        assert!(kiapi::board::types::Via::decode(raw_via.value.as_slice()).is_err());

        // UpdateItemsResponse echoing a KiCad 10 post-machined via.
        let mut update_reply = crate::builders::pack_any(
            &kiapi::common::commands::UpdateItemsResponse {
                header: None,
                status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                updated_items: vec![kiapi::common::commands::ItemUpdateResult {
                    status: None,
                    item: Some(raw_via),
                }],
            },
            "kiapi.common.commands.UpdateItemsResponse",
        );
        strip_kicad10_post_machining_in_reply(&mut update_reply);
        let decoded_update =
            kiapi::common::commands::UpdateItemsResponse::decode(update_reply.value.as_slice())
                .unwrap();
        let echoed_via = decoded_update.updated_items[0].item.as_ref().unwrap();
        assert!(kiapi::board::types::Via::decode(echoed_via.value.as_slice()).is_ok());

        // FlipItemsResponse echoing a footprint holding a KiCad 10 post-machined pad.
        let mut flip_reply = crate::builders::pack_any(
            &kiapi::board::commands::FlipItemsResponse {
                header: None,
                status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                flipped_items: vec![kiapi::board::commands::ItemFlipResult {
                    status: None,
                    item: Some(raw_fp),
                }],
            },
            "kiapi.board.commands.FlipItemsResponse",
        );
        strip_kicad10_post_machining_in_reply(&mut flip_reply);
        let decoded_flip =
            kiapi::board::commands::FlipItemsResponse::decode(flip_reply.value.as_slice()).unwrap();
        let echoed_fp = kiapi::board::types::FootprintInstance::decode(
            decoded_flip.flipped_items[0]
                .item
                .as_ref()
                .unwrap()
                .value
                .as_slice(),
        )
        .unwrap();
        let pads: Vec<_> = echoed_fp
            .definition
            .unwrap()
            .items
            .into_iter()
            .filter(|item| any_type_name(item) == "kiapi.board.types.Pad")
            .collect();
        assert!(!pads.is_empty());
        for pad in pads {
            assert!(kiapi::board::types::Pad::decode(pad.value.as_slice()).is_ok());
        }
    }

    #[test]
    fn strip_item_handles_bare_footprint_and_pad_back_post_machining() {
        let capture = kiapi::common::commands::GetItemsResponse::decode(
            include_bytes!("../../tests/fixtures/post_machined_via_kicad11.ipc.bin").as_slice(),
        )
        .unwrap();
        let k11_fp = capture
            .items
            .iter()
            .find(|item| any_type_name(item) == FOOTPRINT)
            .unwrap();
        let raw_fp = as_kicad10_post_machined_item(k11_fp);
        let raw_def_bytes = content_of(&raw_fp.value, 6).unwrap();
        let stripped_def_bytes = strip_kicad10_post_machining_in_item("Footprint", raw_def_bytes)
            .expect("bare Footprint must strip nested KiCad 10 post-machined pad");
        let stripped_def =
            kiapi::board::types::Footprint::decode(stripped_def_bytes.as_slice()).unwrap();
        let pads: Vec<_> = stripped_def
            .items
            .into_iter()
            .filter(|item| any_type_name(item) == "kiapi.board.types.Pad")
            .collect();
        assert!(!pads.is_empty());
        for pad in &pads {
            assert!(kiapi::board::types::Pad::decode(pad.value.as_slice()).is_ok());
        }

        // Pad with KiCad 10 varint back_post_machining (field 6 -> 13).
        let k11_back_via = capture
            .items
            .iter()
            .find(|item| {
                any_type_name(item) == "kiapi.board.types.Via"
                    && content_of(content_of(&item.value, 3).unwrap_or(&[]), 13).is_some()
            })
            .unwrap();
        let back_pm = kicad10_post_machining_props(
            content_of(content_of(&k11_back_via.value, 3).unwrap(), 13).unwrap(),
        );
        let mut stack_bytes = Vec::new();
        prost::encoding::bytes::encode(13, &back_pm, &mut stack_bytes);
        let mut pad = kiapi::board::types::Pad::decode(pads[0].value.as_slice()).unwrap();
        pad.pad_stack = None;
        let mut pad_bytes = pad.encode_to_vec();
        prost::encoding::bytes::encode(6, &stack_bytes, &mut pad_bytes);
        assert!(kiapi::board::types::Pad::decode(pad_bytes.as_slice()).is_err());

        let raw_pad_any = prost_types::Any {
            type_url: "type.googleapis.com/kiapi.board.types.Pad".into(),
            value: pad_bytes.clone(),
        };
        let stripped_pad =
            strip_kicad10_post_machining_in_item("Pad", &pad_bytes).expect("Pad strips field 13");
        let decoded_pad = kiapi::board::types::Pad::decode(stripped_pad.as_slice()).unwrap();
        assert_eq!(
            decoded_pad
                .pad_stack
                .as_ref()
                .unwrap()
                .back_post_machining
                .as_ref()
                .unwrap()
                .mode,
            kiapi::board::types::ViaDrillPostMachiningMode::VdpmCountersink as i32
        );
        let mut edited_pad = crate::builders::pack_any(&decoded_pad, "kiapi.board.types.Pad");
        keep_unread_fields(&raw_pad_any, &mut edited_pad).unwrap();
        let round_tripped = content_of(content_of(&edited_pad.value, 6).unwrap(), 13).unwrap();
        let mut before_fields: Vec<_> = wire_fields(&back_pm)
            .unwrap()
            .into_iter()
            .map(|f| f.raw)
            .collect();
        let mut after_fields: Vec<_> = wire_fields(round_tripped)
            .unwrap()
            .into_iter()
            .map(|f| f.raw)
            .collect();
        before_fields.sort_unstable();
        after_fields.sort_unstable();
        assert_eq!(after_fields, before_fields);
    }
}
