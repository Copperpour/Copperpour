//! Shared board doubles with a standalone PCB context.

pub use copperpour_tool_api::test_support::board_mock::*;

use copperpour_ipc::builders::any_is;
use copperpour_ipc::proto::kiapi::board::types as board;
use prost::Message as _;
use prost::encoding::{WireType, bytes, decode_key, encode_key, encode_varint, skip_field};

/// The numbers and raw contents of the length-delimited fields of `message`.
fn submessages(mut message: &[u8]) -> Vec<(u32, Vec<u8>)> {
    let mut found = Vec::new();
    while !message.is_empty() {
        let (number, wire_type) = decode_key(&mut message).unwrap();
        if wire_type == WireType::LengthDelimited {
            let mut content = Vec::new();
            bytes::merge(wire_type, &mut content, &mut message, Default::default()).unwrap();
            found.push((number, content));
        } else {
            skip_field(wire_type, number, &mut message, Default::default()).unwrap();
        }
    }
    found
}

/// The front and back post-machining of a via as KiCad's message has it:
/// fields 12 and 13 of its padstack.
pub(crate) fn post_machining(via: &prost_types::Any) -> Vec<(u32, Vec<u8>)> {
    submessages(&via.value)
        .into_iter()
        .filter(|(number, _)| *number == 3)
        .flat_map(|(_, pad_stack)| submessages(&pad_stack))
        .filter(|(number, _)| matches!(number, 12 | 13))
        .collect()
}

/// `via` with `machining` in its padstack, in place of what it has.
fn with_post_machining(via: &prost_types::Any, machining: &[(u32, Vec<u8>)]) -> prost_types::Any {
    let without = |mut message: &[u8], dropped: &[u32]| {
        let mut kept = Vec::new();
        while !message.is_empty() {
            let field = message;
            let (number, wire_type) = decode_key(&mut message).unwrap();
            skip_field(wire_type, number, &mut message, Default::default()).unwrap();
            if !dropped.contains(&number) {
                kept.extend(&field[..field.len() - message.len()]);
            }
        }
        kept
    };
    let fields = submessages(&via.value);
    let (_, pad_stack) = fields.iter().find(|(number, _)| *number == 3).unwrap();
    let mut pad_stack = without(pad_stack, &[12, 13]);
    for (number, content) in machining {
        bytes::encode(*number, content, &mut pad_stack);
    }
    let mut value = without(&via.value, &[3]);
    bytes::encode(3, &pad_stack, &mut value);
    prost_types::Any {
        type_url: via.type_url.clone(),
        value,
    }
}

/// `via` with the front counterbore and the back countersink KiCad
/// 11.0.0-rc1 sent for two vias (`post_machined_via_kicad11.README.md`).
pub(crate) fn post_machined(via: &prost_types::Any) -> prost_types::Any {
    let capture = copperpour_ipc::proto::kiapi::common::commands::GetItemsResponse::decode(
        include_bytes!(
            "../../../../copperpour-ipc/tests/fixtures/post_machined_via_kicad11.ipc.bin"
        )
        .as_slice(),
    )
    .unwrap();
    let mut machining: Vec<_> = capture
        .items
        .iter()
        .filter(|item| any_is(item, "kiapi.board.types.Via"))
        .flat_map(post_machining)
        .filter(|(_, content)| !submessages(content).is_empty())
        .collect();
    machining.sort();
    let sides: Vec<_> = machining.iter().map(|(number, _)| *number).collect();
    assert_eq!(sides, [12, 13]);
    let machined = with_post_machining(via, &machining);
    assert!(board::Via::decode(machined.value.as_slice()).is_err());
    machined
}

/// `item` without the post-machining that keeps a via from decoding.
pub(crate) fn not_post_machined(item: &prost_types::Any) -> prost_types::Any {
    if any_is(item, "kiapi.board.types.Via") && !post_machining(item).is_empty() {
        with_post_machining(item, &[])
    } else {
        item.clone()
    }
}

/// `item` with a field no KiCad sends, whose meaning is not known.
pub(crate) fn with_unknown_field(item: &prost_types::Any) -> prost_types::Any {
    let mut item = item.clone();
    encode_key(1000, WireType::Varint, &mut item.value);
    encode_varint(1, &mut item.value);
    item
}
