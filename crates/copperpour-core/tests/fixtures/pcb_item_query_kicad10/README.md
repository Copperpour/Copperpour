# Query fixture board for KiCad 10

`pcb_item_query_kicad10.kicad_pcb` is a small two-layer board of board-level drawings,
two points, one track and one group. Its items were made in pcbnew 10.0.8's PCB
Editor through the IPC API (`CreateItems`) on a copy of
`board_polygon_closing_kicad10/board_polygon_closing_kicad10.kicad_pcb`, and KiCad
saved it (`SaveDocument`). The one thing the API cannot set, a hatched fill, was set on
the saved board by pcbnew's Python (`SetFillMode(FILL_T_HATCH)`, `SaveBoard`); KiCad
saved that too. The board was then closed, opened again in a fresh pcbnew, and the
captures below were taken from that open board. `kicad-cli version` printed `10.0.8` in
the same run.

The `*.ipc.bin` files are KiCad's answers to its IPC API, byte for byte, each the reply's
`Any.value`. Each has an `X.ipc.README.md` beside it. The `parent` KIID of every item,
`be44775b-9f54-4fe1-b2ba-3b1a954c8499`, is the board's own KIID, which KiCad gives the
board each time it opens it and which the board file does not hold.

## What the board holds

| UUID | Item | Layer | What it is |
|---|---|---|---|
| `ac7cd94c-9bf5-4cc8-a6e9-e584330ce48d` | graphic | F.SilkS | the copied board's filled triangle |
| `83b10aa2-695e-4862-850d-493c587604ea` | graphic | F.SilkS | unfilled circle, centre (110, 100) mm, radius 5 mm, stroke 0.2 mm |
| `39d977b0-afac-4c92-aba0-ce72ea15bf9e` | graphic | F.SilkS | unfilled polygon (120, 95), (130, 95), (132, 100), (125, 105), (120, 102) mm, stroke 0.2 mm |
| `bdf88496-ed7a-46f5-a47a-231ec6818064` | graphic | User.1 | filled rounded rectangle (140, 95) to (150, 105) mm, corner radius 3 mm, stroke 0.2 mm |
| `32f629e0-1786-45cb-9c38-3485172735ff` | graphic | User.2 | hatched rectangle (160, 95) to (170, 105) mm, stroke 0.2 mm; the file has `(fill hatch)`, the API sends it unfilled |
| `c2c3ed17-916a-48fe-b3d5-c1da008b745e` | graphic | User.3 | unfilled polygon of two points and one arc node: (180, 95), arc (185, 95) through (190, 100) to (185, 105), (180, 105) mm, stroke 0.2 mm |
| `8557baa1-fa97-4dd0-b8d3-f6975e5a1c73` | graphic | F.Cu | segment (100, 112) to (110, 112) mm, 0.2 mm, on no net |
| `dcc38b4e-2f85-4448-85ea-779f105e573a` | dimension | Dwgs.User | aligned, (100, 120) to (170, 120) mm, crossbar 20 mm off, text "70.00 mm"; its box (`GetBoundingBox`) is x 99.925 to 170.075, y 120.425 to 141.075 mm |
| `068fb9e8-ff9d-488c-ba79-fe23ff7d4c8f` | point | F.Fab | at (110, 135) mm, size 1 mm, in the group |
| `8c68083f-d9ab-466b-acae-fc2d81996dea` | track | F.Cu | (105, 135) to (120, 135) mm, 0.25 mm, on no net, in the group |
| `35d68e18-d5d8-4773-a5a6-df1e546e5656` | group | | "point_and_track": the point `068fb9e8` and the track `8c68083f` |
| `910ad21f-1851-459d-9d19-28d0d01e0ff7` | point | F.Fab | at (150, 135) mm, size 1 mm, in no group |

The board has no footprints, vias, arcs, texts, text boxes, zones or nets.

## The captures

| File | Message | Request |
|------|---------|---------|
| `shapes.ipc.bin` | `GetItemsResponse` | `GetItems` `KOT_PCB_SHAPE`: the 7 graphics, in KiCad's order |
| `points.ipc.bin` | `GetItemsResponse` | `GetItems` `KOT_PCB_POINT`: the 2 points |
| `dimensions.ipc.bin` | `GetItemsResponse` | `GetItems` `KOT_PCB_DIMENSION`: the dimension |
| `groups.ipc.bin` | `GetItemsResponse` | `GetItems` `KOT_PCB_GROUP`: the group |
| `tracks.ipc.bin` | `GetItemsResponse` | `GetItems` `KOT_PCB_TRACE`: the track |
| `item_boxes.ipc.bin` | `GetBoundingBoxResponse` | `GetBoundingBox` `BBM_ITEM_ONLY`: the 11 items above in UUID order, then the group |
| `enabled_layers.ipc.bin` | `BoardEnabledLayersResponse` | `GetBoardEnabledLayers` |

`GetItems` of footprints, vias, arcs, texts, text boxes and zones answered with no items
and was not kept. Nothing was rebuilt, edited or removed after capture.

## What the captures show

- The hatched rectangle comes as `GFT_UNFILLED` (`fill_type` 1); only the board file says
  `hatch`.
- The polygon with an arc node comes with its arc as a `PolyLineNode` arc between two
  point nodes.
- The rounded rectangle carries `corner_radius` 3 mm and `GFT_FILLED`.
- The grouped point and track are listed like any other: `GetItems` shows no group on an
  item, and the group lists its members by KIID.

## The scripts

The items were made by a throwaway Rust test in `copperpour-ipc`'s client module (it uses
`pub(super)` calls), run against pcbnew 10.0.8 with its API on:

```rust
//! Scratch, never committed: makes the query fixture board's items in pcbnew 10.0.8 through
//! the IPC API, and captures KiCad's answers on the reopened board.
use super::*;
use crate::builders::*;
use crate::builders::pack_any;
use crate::gen::kiapi::board::types as bt;
use crate::gen::kiapi::common::commands;
use crate::gen::kiapi::common::types as ct;
use ct::KiCadObjectType as Kot;

fn client() -> KiCadIpcClient {
    KiCadIpcClient::new(std::env::var("KICAD_API_SOCKET").unwrap())
}

fn out() -> PathBuf {
    PathBuf::from(std::env::var("SCRATCH_OUT").unwrap())
}

fn stroke(width: f64) -> ct::StrokeAttributes {
    ct::StrokeAttributes {
        width: Some(distance(width)),
        style: ct::StrokeLineStyle::SlsDefault as i32,
        color: None,
    }
}

fn id_of(any: &prost_types::Any) -> String {
    let name = any.type_url.rsplit('/').next().unwrap();
    match name {
        "kiapi.board.types.BoardGraphicShape" => {
            bt::BoardGraphicShape::decode(any.value.as_slice()).unwrap().id.unwrap().value
        }
        "kiapi.board.types.Track" => bt::Track::decode(any.value.as_slice()).unwrap().id.unwrap().value,
        "kiapi.board.types.ReferencePoint" => {
            bt::ReferencePoint::decode(any.value.as_slice()).unwrap().id.unwrap().value
        }
        "kiapi.board.types.Dimension" => {
            bt::Dimension::decode(any.value.as_slice()).unwrap().id.unwrap().value
        }
        "kiapi.board.types.Group" => bt::Group::decode(any.value.as_slice()).unwrap().id.unwrap().value,
        other => panic!("no id of {other}"),
    }
}

fn make(c: &KiCadIpcClient, what: &str, any: prost_types::Any) -> String {
    let made = c.create_items_returning(vec![any]).unwrap();
    assert_eq!(made.len(), 1, "{what}");
    let id = id_of(&made[0]);
    println!("made {what} {id}");
    id
}

fn shape(s: bt::BoardGraphicShape) -> prost_types::Any {
    pack_any(&s, "kiapi.board.types.BoardGraphicShape")
}

#[test]
#[ignore]
fn create() {
    let c = client();
    // An unfilled circle: centre (110,100), radius 5.
    make(&c, "circle_unfilled", shape(board_circle("F.SilkS", 0.2, 110.0, 100.0, 5.0, false)));
    // An unfilled pentagon.
    make(
        &c,
        "polygon_unfilled",
        shape(board_polygon(
            "F.SilkS",
            0.2,
            false,
            &[vec![(120.0, 95.0), (130.0, 95.0), (132.0, 100.0), (125.0, 105.0), (120.0, 102.0)]],
        )),
    );
    // A filled rounded rectangle, corner radius 3.
    let mut rr = board_rectangle("User.1", 0.2, 140.0, 95.0, 150.0, 105.0, true);
    if let Some(ct::graphic_shape::Geometry::Rectangle(r)) =
        rr.shape.as_mut().unwrap().geometry.as_mut()
    {
        r.corner_radius = Some(distance(3.0));
    }
    make(&c, "rounded_filled", shape(rr));
    // A rectangle that pcbnew's Python hatches afterwards (the API has no hatch).
    make(&c, "rectangle_to_hatch", shape(board_rectangle("User.2", 0.2, 160.0, 95.0, 170.0, 105.0, false)));
    // A D-shaped polygon: two points and one arc node, unfilled.
    let mut d = board_polygon("User.3", 0.2, false, &[vec![(180.0, 95.0), (180.0, 105.0)]]);
    if let Some(ct::graphic_shape::Geometry::Polygon(set)) = d.shape.as_mut().unwrap().geometry.as_mut() {
        let outline = set.polygons[0].outline.as_mut().unwrap();
        outline.nodes = vec![
            ct::PolyLineNode { geometry: Some(ct::poly_line_node::Geometry::Point(vec2(180.0, 95.0))) },
            ct::PolyLineNode {
                geometry: Some(ct::poly_line_node::Geometry::Arc(ct::ArcStartMidEnd {
                    start: Some(vec2(185.0, 95.0)),
                    mid: Some(vec2(190.0, 100.0)),
                    end: Some(vec2(185.0, 105.0)),
                })),
            },
            ct::PolyLineNode { geometry: Some(ct::poly_line_node::Geometry::Point(vec2(180.0, 105.0))) },
        ];
        outline.closed = true;
    }
    make(&c, "polygon_with_arc", shape(d));
    // An unconnected graphic on F.Cu.
    make(&c, "copper_segment_no_net", shape(board_segment("F.Cu", 0.2, 100.0, 112.0, 110.0, 112.0)));
    // An aligned dimension 70 mm long, its crossbar 20 mm off.
    let dim = bt::Dimension {
        id: None,
        locked: ct::LockedState::LsUnlocked as i32,
        layer: layer_from_name("Dwgs.User") as i32,
        text: Some(ct::Text {
            position: Some(vec2(135.0, 140.0)),
            attributes: Some(ct::TextAttributes {
                size: Some(vec2(1.0, 1.0)),
                stroke_width: Some(distance(0.15)),
                horizontal_alignment: ct::HorizontalAlignment::HaCenter as i32,
                vertical_alignment: ct::VerticalAlignment::VaCenter as i32,
                ..Default::default()
            }),
            text: "70".into(),
            hyperlink: String::new(),
        }),
        dimension_style: Some(bt::dimension::DimensionStyle::Aligned(bt::AlignedDimensionAttributes {
            start: Some(vec2(100.0, 120.0)),
            end: Some(vec2(170.0, 120.0)),
            height: Some(distance(20.0)),
            extension_height: Some(distance(1.0)),
        })),
        line_thickness: Some(distance(0.15)),
        arrow_length: Some(distance(1.27)),
        extension_offset: Some(distance(0.5)),
        unit: bt::DimensionUnit::DuMillimeters as i32,
        unit_format: bt::DimensionUnitFormat::DufBareSuffix as i32,
        arrow_direction: bt::DimensionArrowDirection::DadOutward as i32,
        precision: bt::DimensionPrecision::DpFixed2 as i32,
        text_position: bt::DimensionTextPosition::DtpOutside as i32,
        ..Default::default()
    };
    make(&c, "dimension", pack_any(&dim, "kiapi.board.types.Dimension"));
    // A point and a track, in one group; and a point on its own.
    let point = |x: f64, y: f64| bt::ReferencePoint {
        id: None,
        layer: layer_from_name("F.Fab") as i32,
        position: Some(vec2(x, y)),
        size: Some(distance(1.0)),
        locked: ct::LockedState::LsUnlocked as i32,
        parent: None,
    };
    let grouped_point = make(&c, "point_grouped", pack_any(&point(110.0, 135.0), "kiapi.board.types.ReferencePoint"));
    make(&c, "point_alone", pack_any(&point(150.0, 135.0), "kiapi.board.types.ReferencePoint"));
    let track = bt::Track {
        id: None,
        start: Some(vec2(105.0, 135.0)),
        end: Some(vec2(120.0, 135.0)),
        width: Some(distance(0.25)),
        locked: ct::LockedState::LsUnlocked as i32,
        layer: layer_from_name("F.Cu") as i32,
        net: None,
        parent: None,
        solder_mask: None,
    };
    let grouped_track = make(&c, "track_grouped", pack_any(&track, "kiapi.board.types.Track"));
    let group = bt::Group {
        id: None,
        name: "point_and_track".into(),
        items: vec![ct::Kiid { value: grouped_point }, ct::Kiid { value: grouped_track }],
        ..Default::default()
    };
    make(&c, "group", pack_any(&group, "kiapi.board.types.Group"));
    c.save_board().unwrap();
    let _ = stroke(0.2);
    println!("saved");
}

fn write(name: &str, bytes: &[u8]) {
    std::fs::write(out().join(name), bytes).unwrap();
    println!("wrote {name} {} bytes", bytes.len());
}

#[test]
#[ignore]
fn capture() {
    let c = client();
    let doc = c.get_board_document().unwrap();
    println!("kicad {:?}", c.get_kicad_version());
    let mut ids: Vec<String> = Vec::new();
    let mut groups: Vec<String> = Vec::new();
    for (file, kot) in [
        ("shapes", Kot::KotPcbShape),
        ("points", Kot::KotPcbPoint),
        ("dimensions", Kot::KotPcbDimension),
        ("groups", Kot::KotPcbGroup),
        ("tracks", Kot::KotPcbTrace),
        ("footprints", Kot::KotPcbFootprint),
        ("vias", Kot::KotPcbVia),
        ("arcs", Kot::KotPcbArc),
        ("texts", Kot::KotPcbText),
        ("text_boxes", Kot::KotPcbTextbox),
        ("zones", Kot::KotPcbZone),
    ] {
        let cmd = commands::GetItems { header: Some(header_for(doc.clone())), types: vec![kot as i32] };
        let any = c.send_command(&cmd, "kiapi.common.commands.GetItems").unwrap().unwrap();
        let resp = commands::GetItemsResponse::decode(any.value.as_slice()).unwrap();
        println!("{file}: {} items, status {}", resp.items.len(), resp.status);
        if resp.items.is_empty() {
            continue;
        }
        write(&format!("{file}.ipc.bin"), &any.value);
        for item in &resp.items {
            let id = match item.type_url.rsplit('/').next().unwrap() {
                "kiapi.board.types.BoardGraphicShape"
                | "kiapi.board.types.Track"
                | "kiapi.board.types.ReferencePoint"
                | "kiapi.board.types.Dimension"
                | "kiapi.board.types.Group" => id_of(item),
                _ => continue,
            };
            if kot == Kot::KotPcbGroup { groups.push(id) } else { ids.push(id) }
        }
    }
    ids.sort();
    groups.sort();
    ids.extend(groups);
    let cmd = commands::GetBoundingBox {
        header: Some(header_for(doc.clone())),
        items: ids.iter().map(|id| ct::Kiid { value: id.clone() }).collect(),
        mode: commands::BoundingBoxMode::BbmItemOnly as i32,
    };
    let any = c.send_command(&cmd, "kiapi.common.commands.GetBoundingBox").unwrap().unwrap();
    write("item_boxes.ipc.bin", &any.value);
    let boxes = commands::GetBoundingBoxResponse::decode(any.value.as_slice()).unwrap();
    for (id, b) in boxes.items.iter().zip(&boxes.boxes) {
        let p = b.position.as_ref().unwrap();
        let s = b.size.as_ref().unwrap();
        println!("box {} x {} y {} w {} h {}", id.value, p.x_nm, p.y_nm, s.x_nm, s.y_nm);
    }
    let cmd = kiapi::board::commands::GetBoardEnabledLayers { board: Some(doc.clone()) };
    let any = c.send_command(&cmd, "kiapi.board.commands.GetBoardEnabledLayers").unwrap().unwrap();
    write("enabled_layers.ipc.bin", &any.value);
}
```

The hatch, in pcbnew's Python, on the board KiCad had saved:

```python
import sys
import pcbnew
path = sys.argv[1]
board = pcbnew.LoadBoard(path)
done = 0
for d in board.GetDrawings():
    if isinstance(d, pcbnew.PCB_SHAPE) and d.GetShape() == pcbnew.SHAPE_T_RECT \
            and board.GetLayerName(d.GetLayer()) == "User.2":
        print("hatching", d.m_Uuid.AsString(), "was fill", d.GetFillMode())
        d.SetFillMode(pcbnew.FILL_T_HATCH)
        done += 1
assert done == 1, done
pcbnew.SaveBoard(path, board)
print("saved", path)
```
