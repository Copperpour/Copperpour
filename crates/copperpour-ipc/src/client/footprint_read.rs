//! Footprint readers, parsers and builders.

use super::*;
use crate::transform::readable_text_angle;

/// The fields every KiCad footprint carries. A custom field may not take one
/// of these names: the footprint would then hold two fields called, say,
/// "Value", and each reader would see whichever it found first.
pub const MANDATORY_FOOTPRINT_FIELDS: &[&str] = &[
    "Reference",
    "Value",
    "Footprint",
    "Datasheet",
    "Description",
];

/// A footprint shape as KiCad receives it: its line style, and the solder
/// mask it opens over copper (#1187), as `PCB_SHAPE::Deserialize` reads
/// `BoardGraphicShape.solder_mask` (`pcbnew/pcb_shape.cpp`, KiCad 10.0.7+).
fn shape_child(
    shape: kiapi::board::types::BoardGraphicShape,
    line_style: crate::IpcLineStyle,
    solder_mask: &Option<crate::IpcSolderMask>,
) -> prost_types::Any {
    let mut shape = crate::builders::with_line_style(shape, line_style);
    shape.solder_mask = solder_mask.map(|mask| kiapi::board::types::SolderMaskOverrides {
        solder_mask_margin: mask.margin_mm.map(crate::builders::distance),
        expose_copper: true,
    });
    crate::builders::pack_any(&shape, "kiapi.board.types.BoardGraphicShape")
}

/// Transform one footprint-local graphic into an absolute-board-space child
/// item for a `FootprintInstance` (see [`KiCadIpcClient::build_footprint_item`]).
fn build_graphic_child(
    graphic: &IpcGraphicDefinition,
    x: f64,
    y: f64,
    rotation: f64,
) -> prost_types::Any {
    use crate::builders;
    let xf =
        |(px, py): (f64, f64)| copperpour_sexp::geometry::transform_pad(px, py, x, y, rotation);
    match graphic {
        IpcGraphicDefinition::Line {
            start,
            end,
            layer,
            width,
            line_style,
            solder_mask,
        } => {
            let (x1, y1) = xf(*start);
            let (x2, y2) = xf(*end);
            shape_child(
                builders::board_segment(layer, *width, x1, y1, x2, y2),
                *line_style,
                solder_mask,
            )
        }
        IpcGraphicDefinition::Rect {
            start,
            end,
            layer,
            width,
            line_style,
            filled,
            solder_mask,
        } => {
            if is_cardinal_rotation(rotation) {
                // A 90°-multiple keeps the rectangle axis-aligned. KiCad keeps
                // the rotated corners in order, so it saves the library's own
                // start and end.
                let (x1, y1) = xf(*start);
                let (x2, y2) = xf(*end);
                shape_child(
                    builders::board_rectangle(layer, *width, x1, y1, x2, y2, *filled),
                    *line_style,
                    solder_mask,
                )
            } else {
                // The Rectangle message is axis-aligned by construction, so a
                // non-cardinal rotation emits the four rotated corners as a
                // polygon — the same degradation EDA_SHAPE::Rotate applies.
                let corners = vec![
                    xf(*start),
                    xf((end.0, start.1)),
                    xf(*end),
                    xf((start.0, end.1)),
                ];
                shape_child(
                    builders::board_polygon(layer, *width, *filled, &[corners]),
                    *line_style,
                    solder_mask,
                )
            }
        }
        IpcGraphicDefinition::Circle {
            center,
            end,
            layer,
            width,
            line_style,
            filled,
            solder_mask,
        } => {
            // KiCad keeps the library's circumference point and turns it
            // with the footprint, and its library parity check compares that
            // point, not only the radius (`shapeNeedsUpdate` in
            // `drc_test_provider_library_parity.cpp`). A point re-derived as
            // centre + (radius, 0) reads as a changed circle wherever the
            // library's point lies elsewhere, as on TestPoint_THTPad's
            // silkscreen circle.
            shape_child(
                builders::board_circle_through(layer, *width, xf(*center), xf(*end), *filled),
                *line_style,
                solder_mask,
            )
        }
        IpcGraphicDefinition::Arc {
            start,
            mid,
            end,
            layer,
            width,
            line_style,
            solder_mask,
        } => {
            let (sx, sy) = xf(*start);
            let (mx, my) = xf(*mid);
            let (ex, ey) = xf(*end);
            shape_child(
                builders::board_arc(layer, *width, sx, sy, mx, my, ex, ey),
                *line_style,
                solder_mask,
            )
        }
        IpcGraphicDefinition::Poly {
            points,
            layer,
            width,
            line_style,
            filled,
            solder_mask,
        } => {
            let transformed: Vec<(f64, f64)> = points.iter().map(|p| xf(*p)).collect();
            shape_child(
                builders::board_polygon(layer, *width, *filled, &[transformed]),
                *line_style,
                solder_mask,
            )
        }
        IpcGraphicDefinition::Text {
            text,
            position,
            rotation: text_rotation,
            layer,
            size,
            stroke_width_mm,
            keep_upright,
            style,
        } => {
            use kiapi::common::types::{HorizontalAlignment, VerticalAlignment};
            let (tx, ty) = xf(*position);
            let mut text = builders::board_text_with_style(
                layer,
                text,
                tx,
                ty,
                *size,
                // KiCad keeps the angle as placed and turns keep-upright
                // text for reading itself.
                (text_rotation + rotation).rem_euclid(360.0),
                builders::BoardTextStyle {
                    stroke_width_mm: *stroke_width_mm,
                    mirror: style.mirrored,
                    bold: style.bold,
                    italic: style.italic,
                },
            );
            if let Some(attributes) = text.text.as_mut().and_then(|text| text.attributes.as_mut()) {
                // KiCad loads footprint text as multiline.
                attributes.multiline = true;
                attributes.keep_upright = *keep_upright;
                attributes.line_spacing = style.line_spacing;
                attributes.size = Some(builders::vec2(style.width.unwrap_or(*size), *size));
                attributes.horizontal_alignment = match style.horizontal {
                    crate::IpcTextHorizontal::Left => HorizontalAlignment::HaLeft,
                    crate::IpcTextHorizontal::Center => HorizontalAlignment::HaCenter,
                    crate::IpcTextHorizontal::Right => HorizontalAlignment::HaRight,
                } as i32;
                attributes.vertical_alignment = match style.vertical {
                    crate::IpcTextVertical::Top => VerticalAlignment::VaTop,
                    crate::IpcTextVertical::Center => VerticalAlignment::VaCenter,
                    crate::IpcTextVertical::Bottom => VerticalAlignment::VaBottom,
                } as i32;
            }
            builders::pack_any(&text, "kiapi.board.types.BoardText")
        }
    }
}

impl KiCadIpcClient {
    /// List all footprints on the board.
    pub fn list_footprints(&self) -> Result<Vec<IpcFootprint>> {
        self.list_footprints_in(self.get_board_document()?)
    }

    /// As [`Self::list_footprints`], targeting a specific open document.
    pub fn list_footprints_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
    ) -> Result<Vec<IpcFootprint>> {
        self.read_footprints_in(document, None)
    }

    pub(super) fn read_footprints_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        created_id: Option<&str>,
    ) -> Result<Vec<IpcFootprint>> {
        let kind = kiapi::common::types::KiCadObjectType::KotPcbFootprint;
        let items: Vec<kiapi::board::types::FootprintInstance> = if let Some(id) = created_id {
            let mut inventory = self.read_item_inventory(
                &document,
                kind,
                "kiapi.board.types.FootprintInstance",
                |fp: &kiapi::board::types::FootprintInstance| fp.id.as_ref(),
            )?;
            vec![
                inventory
                    .remove(id)
                    .context("readback does not list the created footprint KIID")?,
            ]
        } else {
            self.get_items_in(document, kind)?
                .into_iter()
                .filter_map(|item| unpack_any(&item).ok())
                .collect()
        };
        let mut footprints = Vec::new();
        for fp in items {
            anyhow::ensure!(
                created_id.is_none() || fp.position.is_some(),
                "footprint has no readable position"
            );
            anyhow::ensure!(
                created_id.is_none() || fp.orientation.is_some(),
                "footprint has no readable orientation"
            );
            footprints.push(Self::ipc_footprint(&fp));
        }
        Ok(footprints)
    }

    /// A placed footprint as `list_footprints` reports it, read from the one
    /// `FootprintInstance` it describes.
    pub fn ipc_footprint(fp: &kiapi::board::types::FootprintInstance) -> IpcFootprint {
        let pos = fp.position.as_ref();
        let ref_text = crate::builders::footprint_reference(fp).to_string();
        let val_text = crate::builders::field_text(fp.value_field.as_ref()).to_string();
        let lib_id = fp
            .definition
            .as_ref()
            .and_then(|d| d.id.as_ref())
            .map(|id| format!("{}:{}", id.library_nickname, id.entry_name))
            .unwrap_or_default();
        IpcFootprint {
            kiid: text_edit::footprint_kiid(fp),
            reference: ref_text,
            value: val_text,
            footprint: lib_id,
            position: IpcVector2 {
                x: pos.map(|p| nm_to_mm(p.x_nm)).unwrap_or(0.0),
                y: pos.map(|p| nm_to_mm(p.y_nm)).unwrap_or(0.0),
            },
            rotation: fp
                .orientation
                .as_ref()
                .map(|a| a.value_degrees)
                .unwrap_or(0.0),
            layer: layer_enum_to_name(fp.layer).to_string(),
            // KiCad sends the sheet's path here and leaves the symbol
            // path's `path_human_readable` empty.
            sheet_name: Some(fp.symbol_sheet_name.clone()).filter(|sheet| !sheet.is_empty()),
        }
    }
    /// Find a footprint by reference and return its IpcFootprint + KIID.
    pub fn get_footprint(&self, reference: &str) -> Result<Option<IpcFootprint>> {
        let footprints = self.list_footprints()?;
        Ok(footprints.into_iter().find(|fp| fp.reference == reference))
    }

    /// Read a placed footprint's pads from the open board, or `None` when no
    /// footprint carries `reference`.
    ///
    /// Pads come back in absolute board coordinates, because that is how
    /// KiCad serializes a footprint's children (see the `transform` module) —
    /// the anchor/rotation transform the file path has to apply is already
    /// baked in here.
    pub fn get_footprint_pads_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        reference: &str,
    ) -> Result<Option<Vec<IpcPad>>> {
        let footprints = self
            .read_footprint_inventory_in(document)
            .map_err(|error| {
                if error.downcast_ref::<ItemStatusError>().is_some() {
                    let refusal = PreflightRefusal::check_incomplete(
                        "Cannot read footprint inventory",
                        &error,
                    );
                    return error.context(refusal);
                }
                error
            })?;
        let mut found = None;
        for fp in &footprints {
            let footprint_reference = crate::builders::footprint_reference(fp);
            // An empty reference designates no footprint, even if a caller
            // requests it and the inventory contains an unreferenced footprint.
            if footprint_reference.is_empty() || footprint_reference != reference {
                continue;
            }
            if found.is_some() {
                return Err(PreflightRefusal::new(
                    PreflightCause::DuplicateReference {
                        reference: reference.to_owned(),
                    },
                    format!(
                        "footprint reference '{reference}' appears more than once on the board"
                    ),
                )
                .into());
            }

            let definition = fp
                .definition
                .as_ref()
                .with_context(|| format!("footprint '{reference}' has no definition"))?;
            let mut pads = Vec::new();
            for child in &definition.items {
                if !crate::builders::any_is(child, "kiapi.board.types.Pad") {
                    continue;
                }
                let pad = kiapi::board::types::Pad::decode(child.value.as_slice())
                    .with_context(|| format!("footprint '{reference}' has an unreadable pad"))?;
                let position = pad.position.with_context(|| {
                    format!(
                        "footprint '{reference}' pad '{}' has no position",
                        pad.number
                    )
                })?;
                let layers = pad
                    .pad_stack
                    .as_ref()
                    .map(|stack| {
                        stack
                            .layers
                            .iter()
                            .map(|layer| layer_enum_to_name(*layer).to_string())
                            .collect()
                    })
                    .unwrap_or_default();
                let geometry = pad_geometry(&pad);
                let uuid = kiid_value(pad.id.clone());
                pads.push(IpcPad {
                    uuid: (!uuid.is_empty()).then_some(uuid),
                    number: pad.number,
                    x: nm_to_mm(position.x_nm),
                    y: nm_to_mm(position.y_nm),
                    net: pad.net.map(|net| net.name).unwrap_or_default(),
                    layers,
                    pad_type: pad_type_name(pad.r#type),
                    rotation_deg: geometry.rotation_deg,
                    shape: geometry.shape,
                    size: geometry.size,
                    drill: geometry.drill,
                    copper_layers: geometry.copper_layers,
                });
            }
            found = Some(pads);
        }
        Ok(found)
    }

    /// Each pad's copper outline on `layer` as KiCad computes it
    /// (`GetPadShapeAsPolygon`), in the order of `pad_ids`.
    ///
    /// KiCad answers for a layer a pad has no copper on as well: 10.0.8
    /// returned an SMD pad's F.Cu outline when asked for B.Cu. An outline
    /// coming back therefore says nothing about presence; ask
    /// [`Self::check_padstack_presence_in`] which layers hold copper. Every
    /// pad asked for must be answered exactly once, because a missing outline
    /// is not an empty one.
    pub fn get_pad_shapes_as_polygons_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        pad_ids: &[String],
        layer: kiapi::board::types::BoardLayer,
    ) -> Result<Vec<kiapi::common::types::PolygonWithHoles>> {
        let layer_label = crate::builders::layer_name(layer).unwrap_or(layer.as_str_name());
        let mut by_pad = self.get_answered_pad_shapes_in(document, pad_ids, layer)?;
        pad_ids
            .iter()
            .map(|id| {
                by_pad.remove(id).with_context(|| {
                    format!("KiCad returned no copper outline for pad {id} on {layer_label}")
                })
            })
            .collect()
    }

    /// The copper outlines on `layer` KiCad answered for the pads in
    /// `pad_ids`, keyed by pad KIID: as [`Self::get_pad_shapes_as_polygons_in`],
    /// except that a pad KiCad left out is absent from the map rather than an
    /// error, for a caller that can do without that one outline. A transport
    /// or document failure, a reply pairing pads and outlines unevenly, a pad
    /// answered twice or one not asked for are still errors.
    pub fn get_answered_pad_shapes_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        pad_ids: &[String],
        layer: kiapi::board::types::BoardLayer,
    ) -> Result<std::collections::HashMap<String, kiapi::common::types::PolygonWithHoles>> {
        let mut by_pad = std::collections::HashMap::new();
        if pad_ids.is_empty() {
            return Ok(by_pad);
        }
        let layer_label = crate::builders::layer_name(layer).unwrap_or(layer.as_str_name());
        let command = kiapi::board::commands::GetPadShapeAsPolygon {
            board: Some(document),
            pads: kiids(pad_ids),
            layer: layer as i32,
        };
        let response: kiapi::board::commands::PadShapeAsPolygonResponse = unpack_required(
            self.send_command(&command, "kiapi.board.commands.GetPadShapeAsPolygon")?,
            "GetPadShapeAsPolygon",
        )?;
        anyhow::ensure!(
            response.pads.len() == response.polygons.len(),
            "KiCad's pad outlines on {layer_label} pair {} pads with {} outlines",
            response.pads.len(),
            response.polygons.len()
        );
        for (pad, polygon) in response.pads.into_iter().zip(response.polygons) {
            anyhow::ensure!(
                pad_ids.contains(&pad.value),
                "KiCad returned an outline for pad {}, which was not asked for",
                pad.value
            );
            anyhow::ensure!(
                by_pad.insert(pad.value.clone(), polygon).is_none(),
                "KiCad answered pad {} twice for its outline on {layer_label}",
                pad.value
            );
        }
        Ok(by_pad)
    }

    /// Whether each pad or via in `item_ids` has copper on each of `layers`
    /// (`CheckPadstackPresenceOnLayers`), keyed by item KIID and layer.
    ///
    /// KiCad answers only the pairs it finds valid, so a pair it left out is
    /// absent from the map, for the caller to treat as unknown.
    pub fn check_padstack_presence_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        item_ids: &[String],
        layers: &[kiapi::board::types::BoardLayer],
    ) -> Result<std::collections::HashMap<(String, i32), kiapi::board::commands::PadstackPresence>>
    {
        if item_ids.is_empty() || layers.is_empty() {
            return Ok(Default::default());
        }
        let command = kiapi::board::commands::CheckPadstackPresenceOnLayers {
            board: Some(document),
            items: kiids(item_ids),
            layers: layers.iter().map(|layer| *layer as i32).collect(),
        };
        let response: kiapi::board::commands::PadstackPresenceResponse = unpack_required(
            self.send_command(
                &command,
                "kiapi.board.commands.CheckPadstackPresenceOnLayers",
            )?,
            "CheckPadstackPresenceOnLayers",
        )?;
        Ok(response
            .entries
            .into_iter()
            .map(|entry| {
                let presence = kiapi::board::commands::PadstackPresence::try_from(entry.presence)
                    .unwrap_or(kiapi::board::commands::PadstackPresence::PspUnknown);
                ((kiid_value(entry.item), entry.layer), presence)
            })
            .collect())
    }
    /// List the graphic items inside a placed footprint.
    ///
    /// Points come back in footprint-local millimetres — the coordinates the
    /// `.kicad_mod` shows — not the absolute board coordinates KiCad carries
    /// them in over IPC. See `set_footprint_graphic_points` for why. With
    /// `board_coordinates` they come back as KiCad sent them, in absolute
    /// board millimetres, which is where the graphic stands on the board.
    pub fn list_footprint_graphics(
        &self,
        reference: &str,
        board_coordinates: bool,
    ) -> Result<Vec<IpcFootprintGraphic>> {
        let (fp, _) = self.find_footprint_instance(reference)?;
        let (anchor, angle) = footprint_frame(&fp);
        let to_local = crate::transform::Xform::Rotate {
            cx_nm: anchor.0,
            cy_nm: anchor.1,
            delta_deg: -angle,
        };

        let mut out = Vec::new();
        for any in &fp
            .definition
            .as_ref()
            .map(|d| d.items.clone())
            .unwrap_or_default()
        {
            let Some(shape) = decode_as::<kiapi::board::types::BoardGraphicShape>(
                any,
                "kiapi.board.types.BoardGraphicShape",
            ) else {
                continue;
            };
            let Some(geometry) = shape.shape.as_ref().and_then(|s| s.geometry.as_ref()) else {
                continue;
            };
            let uuid = shape
                .id
                .as_ref()
                .map(|k| k.value.clone())
                .unwrap_or_default();
            let kind = geometry_kind(geometry).to_string();
            let (outlines, holes) = polygon_extent(geometry);
            // `PCB_SHAPE::Serialize` sends `solder_mask` only when the mask is
            // open, with the margin only when the shape has its own
            // (`pcbnew/pcb_shape.cpp`, KiCad 10.0.7+). It sends the flag on
            // any layer, and `SetLayer` keeps it when the shape leaves outer
            // copper, but `PCB_SHAPE::GetLayerSet` opens a mask only over F.Cu
            // and B.Cu: elsewhere the shape opens none.
            let layer = layer_enum_to_name(shape.layer);
            let mask = shape
                .solder_mask
                .as_ref()
                .filter(|mask| mask.expose_copper && matches!(layer, "F.Cu" | "B.Cu"));
            out.push(IpcFootprintGraphic {
                solder_mask: mask.map(|_| true),
                solder_mask_margin_mm: mask
                    .and_then(|mask| mask.solder_mask_margin.as_ref())
                    .map(|margin| crate::builders::nm_to_mm(margin.value_nm)),
                editable: kind == "polygon" && outlines == 1 && holes == 0 && !uuid.is_empty(),
                uuid,
                kind,
                outlines,
                holes,
                layer: layer.to_string(),
                points: geometry_points(geometry)
                    .into_iter()
                    .map(|(x, y)| {
                        if board_coordinates {
                            return IpcVector2 {
                                x: nm_to_mm(x),
                                y: nm_to_mm(y),
                            };
                        }
                        let (lx, ly) = to_local.point(x, y);
                        IpcVector2 {
                            x: nm_to_mm(lx - anchor.0),
                            y: nm_to_mm(ly - anchor.1),
                        }
                    })
                    .collect(),
            });
        }
        Ok(out)
    }

    /// Replace the vertices of one graphic item inside a placed footprint.
    ///
    /// `points_mm` are footprint-local, matching what the `.kicad_mod` shows.
    /// KiCad carries a footprint's children in absolute board coordinates over
    /// IPC and re-creates them verbatim on update (the same reason
    /// `move_footprint` has to shift them), so they are rotated by the
    /// instance's orientation and translated onto its position here rather
    /// than making every caller redo that arithmetic against the wrong frame.
    pub fn set_footprint_graphic_points(
        &self,
        reference: &str,
        uuid: &str,
        points_mm: &[(f64, f64)],
    ) -> Result<String> {
        let (mut fp, _) = self.find_footprint_instance(reference)?;
        let (anchor, angle) = footprint_frame(&fp);
        let to_board = crate::transform::Xform::Rotate {
            cx_nm: 0,
            cy_nm: 0,
            delta_deg: angle,
        };

        let definition = fp.definition.as_mut().ok_or_else(|| {
            PreflightRefusal::check_failed(format!("footprint '{reference}' carries no definition"))
        })?;

        for any in definition.items.iter_mut() {
            // Discriminate before decoding. A pad decodes happily as a
            // `BoardGraphicShape`, so this loop was selecting candidates the
            // same way `apply_footprint_fields` did when it destroyed every
            // footprint's artwork (#244).
            //
            // Measured, so as not to overstate it: today the pad cannot
            // actually reach the write. `Pad.id` is tag 1 and
            // `BoardGraphicShape.id` is tag 4, so a pad's KIID does *not* land
            // in `shape.id`, the uuid never matches, and the geometry guard
            // would refuse it anyway. Both of those are accidents of the
            // current schema. The check makes the safety a property of this
            // code instead of of KiCad's field numbering.
            let Some(mut shape) = decode_as::<kiapi::board::types::BoardGraphicShape>(
                any,
                "kiapi.board.types.BoardGraphicShape",
            ) else {
                continue;
            };
            if shape.id.as_ref().map(|k| k.value.as_str()) != Some(uuid) {
                continue;
            }

            let kind =
                replace_polygon_outline(&mut shape, reference, uuid, points_mm, anchor, &to_board)
                    .map_err(|error| PreflightRefusal::check_failed(error.to_string()))?;

            *any = pack_any(&shape, "kiapi.board.types.BoardGraphicShape");
            let packed = pack_any(&fp, "kiapi.board.types.FootprintInstance");
            self.update_items(vec![packed])?;
            return Ok(kind.to_string());
        }

        Err(PreflightRefusal::check_failed(format!(
            "graphic '{}' not found on footprint '{}' — call list_board_footprint_graphics \
             for the UUIDs it does have",
            uuid, reference
        ))
        .into())
    }

    /// The footprints on the active board that decode, in KiCad's order.
    pub(super) fn active_footprints(&self) -> Result<Vec<kiapi::board::types::FootprintInstance>> {
        Ok(self
            .get_items(kiapi::common::types::KiCadObjectType::KotPcbFootprint)?
            .iter()
            .filter_map(|item| {
                kiapi::board::types::FootprintInstance::decode(item.value.as_slice()).ok()
            })
            .collect())
    }

    /// The placed footprint carrying `reference`, and its index among items.
    fn find_footprint_instance(
        &self,
        reference: &str,
    ) -> Result<(kiapi::board::types::FootprintInstance, usize)> {
        let items = self.get_items(kiapi::common::types::KiCadObjectType::KotPcbFootprint)?;
        for (i, item) in items.iter().enumerate() {
            if let Ok(fp) = kiapi::board::types::FootprintInstance::decode(item.value.as_slice()) {
                let ref_text = crate::builders::footprint_reference(&fp);
                if ref_text == reference {
                    return Ok((fp, i));
                }
            }
        }
        Err(missing_footprint(reference).into())
    }

    /// The 3D models a placed footprint carries, read straight off its
    /// `definition.items`. Used only for readback evidence — `flip_footprint`
    /// never computes or writes a model transform itself; that is native
    /// KiCad's job via `FlipItems`.
    pub(super) fn footprint_3d_models(
        fp: &kiapi::board::types::FootprintInstance,
    ) -> Result<Vec<crate::types::IpcFootprint3DModel>> {
        let definition = fp
            .definition
            .as_ref()
            .context("footprint readback has no definition, so its 3D models are unknown")?;
        definition
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| crate::builders::any_is(item, "kiapi.board.types.Footprint3DModel"))
            .map(|(index, item)| {
                let model = kiapi::board::types::Footprint3DModel::decode(item.value.as_slice())
                    .with_context(|| {
                        format!("3D model {index} is not valid Footprint3DModel evidence")
                    })?;
                let vector = |value: Option<kiapi::common::types::Vector3D>, field: &str| {
                    value
                        .map(|value| crate::types::IpcVector3 {
                            x: value.x_nm,
                            y: value.y_nm,
                            z: value.z_nm,
                        })
                        .with_context(|| format!("3D model {index} has no {field} readback"))
                };
                Ok(crate::types::IpcFootprint3DModel {
                    filename: model.filename,
                    offset_mm: vector(model.offset, "offset_mm")?,
                    rotation_degrees: vector(model.rotation, "rotation_degrees")?,
                    scale: vector(model.scale, "scale")?,
                    visible: model.visible,
                    opacity: model.opacity,
                })
            })
            .collect()
    }

    fn footprint_3d_model_message(
        model: &crate::types::IpcFootprint3DModel,
    ) -> kiapi::board::types::Footprint3DModel {
        let vector = |value: crate::types::IpcVector3| kiapi::common::types::Vector3D {
            x_nm: value.x,
            y_nm: value.y,
            z_nm: value.z,
        };
        kiapi::board::types::Footprint3DModel {
            filename: model.filename.clone(),
            scale: Some(vector(model.scale)),
            rotation: Some(vector(model.rotation_degrees)),
            offset: Some(vector(model.offset_mm)),
            visible: model.visible,
            opacity: model.opacity,
        }
    }

    pub(super) fn footprint_inventory_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
    ) -> Result<Vec<kiapi::board::types::FootprintInstance>> {
        let footprints = self.read_footprint_inventory_in(document)?;
        if footprints
            .iter()
            .any(|fp| crate::builders::footprint_reference(fp).is_empty())
        {
            return Err(PreflightRefusal::check_failed(
                "Cannot read footprint inventory: footprint has no readable reference",
            )
            .into());
        }
        Ok(footprints)
    }

    fn read_footprint_inventory_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
    ) -> Result<Vec<kiapi::board::types::FootprintInstance>> {
        let reply = self.get_items_response_in(
            document,
            &[kiapi::common::types::KiCadObjectType::KotPcbFootprint],
        )?;
        let inventory: kiapi::common::commands::GetItemsResponse = unpack_typed(
            reply,
            "GetItems",
            "kiapi.common.commands.GetItemsResponse",
        )
        .map_err(|error| {
            PreflightRefusal::check_failed(format!("Cannot read footprint inventory: {error:#}"))
        })?;
        ensure_item_request_ok(inventory.status, "item retrieval")?;
        let mut footprints = Vec::with_capacity(inventory.items.len());
        for item in inventory.items {
            let footprint = (|| -> Result<_> {
                anyhow::ensure!(
                    crate::builders::any_is(&item, "kiapi.board.types.FootprintInstance"),
                    "unexpected inventory item type {}",
                    item.type_url
                );
                kiapi::board::types::FootprintInstance::decode(item.value.as_slice())
                    .map_err(Into::into)
            })()
            .map_err(|error| {
                PreflightRefusal::check_failed(format!(
                    "Cannot read footprint inventory: {error:#}"
                ))
            })?;
            footprints.push(footprint);
        }
        Ok(footprints)
    }

    pub(super) fn find_footprint_instance_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        reference: &str,
    ) -> Result<kiapi::board::types::FootprintInstance> {
        let mut matches: Vec<_> = self
            .footprint_inventory_in(document)?
            .into_iter()
            .filter(|footprint| crate::builders::footprint_reference(footprint) == reference)
            .collect();
        match matches.len() {
            0 => Err(FootprintTargetError::Missing {
                reference: reference.to_string(),
            }
            .into()),
            1 => Ok(matches.remove(0)),
            matches => Err(FootprintTargetError::Ambiguous {
                reference: reference.to_string(),
                matches,
            }
            .into()),
        }
    }

    /// Read one exact placed footprint's ordered 3D-model list from live KiCad.
    pub fn footprint_3d_model_snapshot_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        reference: &str,
    ) -> Result<crate::types::IpcFootprint3DModelSnapshot> {
        let footprint = self.find_footprint_instance_in(document, reference)?;
        let kiid = footprint
            .id
            .as_ref()
            .map(|id| id.value.clone())
            .filter(|value| !value.is_empty())
            .with_context(|| format!("footprint '{reference}' has no KIID"))?;
        Ok(crate::types::IpcFootprint3DModelSnapshot {
            reference: reference.to_string(),
            kiid,
            models: Self::footprint_3d_models(&footprint)?,
        })
    }

    /// Edit one exact ordered 3D-model entry by updating the complete parent
    /// footprint in one KiCad undo transaction, then prove the result through
    /// a fresh readback. This method never saves the board.
    pub fn edit_footprint_3d_models_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        reference: &str,
        expected_before: crate::types::IpcFootprint3DModelSnapshot,
        edit: crate::types::IpcFootprint3DModelEdit,
    ) -> Result<crate::types::IpcFootprint3DModelEditOutcome> {
        use crate::types::IpcFootprint3DModelEdit::{Append, Remove, Replace};
        use crate::types::IpcFootprint3DModelEditOutcome::{Applied, Conflict, Uncertain};

        let mut footprint = self.find_footprint_instance_in(document.clone(), reference)?;
        let before = crate::types::IpcFootprint3DModelSnapshot {
            reference: reference.to_string(),
            kiid: footprint
                .id
                .as_ref()
                .map(|id| id.value.clone())
                .filter(|value| !value.is_empty())
                .with_context(|| format!("footprint '{reference}' has no KIID"))?,
            models: Self::footprint_3d_models(&footprint)?,
        };
        if before != expected_before {
            return Ok(Conflict {
                expected: expected_before,
                observed: before,
            });
        }
        let definition = footprint
            .definition
            .as_mut()
            .with_context(|| format!("footprint '{reference}' carries no definition"))?;
        let model_positions = definition
            .items
            .iter()
            .enumerate()
            .filter_map(|(position, item)| {
                crate::builders::any_is(item, "kiapi.board.types.Footprint3DModel")
                    .then_some(position)
            })
            .collect::<Vec<_>>();

        match &edit {
            Append { model } => {
                let insert_at = model_positions
                    .last()
                    .map(|position| position + 1)
                    .unwrap_or(definition.items.len());
                definition.items.insert(
                    insert_at,
                    crate::builders::pack_any(
                        &Self::footprint_3d_model_message(model),
                        "kiapi.board.types.Footprint3DModel",
                    ),
                );
            }
            Replace { index, model } => {
                let position = *model_positions.get(*index).with_context(|| {
                    format!(
                        "3D-model index {index} is out of range for {} entries",
                        model_positions.len()
                    )
                })?;
                definition.items[position] = crate::builders::pack_any(
                    &Self::footprint_3d_model_message(model),
                    "kiapi.board.types.Footprint3DModel",
                );
            }
            Remove { index } => {
                let position = *model_positions.get(*index).with_context(|| {
                    format!(
                        "3D-model index {index} is out of range for {} entries",
                        model_positions.len()
                    )
                })?;
                definition.items.remove(position);
            }
        }

        let expected_models = Self::footprint_3d_models(&footprint)?;
        if expected_models == before.models {
            self.check_staged_read("Edit placed footprint 3D models")?;
            return Ok(Applied {
                before: before.clone(),
                after: before,
                changed: false,
            });
        }

        let packed = crate::builders::pack_any(&footprint, "kiapi.board.types.FootprintInstance");
        let mutation = self.run_commit("Edit placed footprint 3D models", |client| {
            client.update_items_in(document.clone(), vec![packed])
        });
        let readback = self.footprint_3d_model_snapshot_in(document, reference);

        match (mutation, readback) {
            (Err(error), _) if error.is::<CommitBlocked>() => Err(error),
            (Ok(()), Ok(after)) if after.kiid == before.kiid && after.models == expected_models => {
                Ok(Applied {
                    before,
                    after,
                    changed: true,
                })
            }
            (Err(error), Ok(after))
                if after.kiid == before.kiid && after.models == expected_models =>
            {
                if error.is::<IpcOutcomeUnknown>() {
                    Ok(Uncertain {
                        reference: reference.to_string(),
                        kiid: before.kiid,
                        expected_models,
                        observed_models: Some(after.models),
                        reason: format!(
                            "the parent-footprint update outcome is unknown; fresh readback matched the requested 3D-model list, which does not confirm publication or rollback: {error:#}"
                        ),
                    })
                } else {
                    Ok(Applied {
                        before,
                        after,
                        changed: true,
                    })
                }
            }
            (Err(error), Ok(after)) if after.kiid == before.kiid && after.models == before.models => {
                Err(super::text_edit::readback_error(
                    error,
                    "KiCad rejected the 3D-model edit; fresh readback confirmed the footprint is unchanged",
                ))
            }
            (mutation, readback) => Ok(Uncertain {
                reference: reference.to_string(),
                kiid: before.kiid,
                expected_models,
                observed_models: readback.ok().map(|snapshot| snapshot.models),
                reason: match mutation {
                    Ok(()) => "KiCad accepted the parent-footprint update, but fresh readback did not confirm the requested 3D-model list".to_string(),
                    Err(error) => format!(
                        "the parent-footprint update returned an error and fresh readback did not prove either the old or requested 3D-model list: {error:#}"
                    ),
                },
            }),
        }
    }

    /// A pad's own copper, as the builder sends it on F_Cu: its shape, size,
    /// rounding, offset, trapezoid, chamfer and a custom pad's anchor and
    /// primitives.
    pub fn pad_copper(pad: &IpcPadDefinition) -> kiapi::board::types::PadStackLayer {
        let shape = match pad.shape.as_str() {
            _ if pad.custom.is_some() => kiapi::board::types::PadStackShape::PssCustom,
            "circle" => kiapi::board::types::PadStackShape::PssCircle,
            "rect" => kiapi::board::types::PadStackShape::PssRectangle,
            "oval" => kiapi::board::types::PadStackShape::PssOval,
            "trapezoid" => kiapi::board::types::PadStackShape::PssTrapezoid,
            "roundrect"
                if pad.metadata.chamfer_ratio > 0.0 || pad.metadata.chamfered_corners.is_some() =>
            {
                kiapi::board::types::PadStackShape::PssChamferedrect
            }
            "roundrect" => kiapi::board::types::PadStackShape::PssRoundrect,
            "chamfered_rect" => kiapi::board::types::PadStackShape::PssChamferedrect,
            _ => kiapi::board::types::PadStackShape::PssRectangle,
        };
        // A custom pad's anchor and primitives, pad-local and
        // unrotated, as KiCad's own GetItems reports them
        // (`custom_pads_ipc.README.md`).
        let (anchor, custom_shapes) = match &pad.custom {
            Some(custom) => (
                match custom.anchor {
                    crate::IpcCustomPadAnchor::Circle => {
                        kiapi::board::types::PadStackShape::PssCircle
                    }
                    crate::IpcCustomPadAnchor::Rect => {
                        kiapi::board::types::PadStackShape::PssRectangle
                    }
                },
                custom
                    .primitives
                    .iter()
                    .map(crate::builders::pad_primitive)
                    .collect(),
            ),
            None => (shape, Vec::new()),
        };
        // Always F_Cu: it is KiCad's ALL_LAYERS sentinel for a
        // PST_NORMAL stack, not a statement about which side the pad
        // is on (that is `layers`). PADSTACK::unpackCopperLayer
        // rejects any other value while the mode is NORMAL, failing
        // the whole deserialization — see #117.
        kiapi::board::types::PadStackLayer {
            layer: kiapi::board::types::BoardLayer::BlFCu as i32,
            shape: shape as i32,
            size: Some(crate::builders::vec2(pad.size_x, pad.size_y)),
            corner_rounding_ratio: pad.roundrect_ratio,
            custom_anchor_shape: anchor as i32,
            custom_shapes,
            offset: Some(pad.metadata.offset),
            trapezoid_delta: pad.metadata.trapezoid_delta,
            chamfer_ratio: pad.metadata.chamfer_ratio,
            chamfered_corners: pad.metadata.chamfered_corners,
            ..Default::default()
        }
    }

    /// Build a typed footprint item suitable for [`Self::create_items`].
    ///
    /// Children (pads and graphics) are emitted in ABSOLUTE board
    /// coordinates: KiCAD serializes `FootprintInstance` children that way
    /// and re-creates them verbatim (issue #23 — see the `transform` module
    /// docs), so every footprint-local point is rotated and translated here.
    ///
    /// An associated function rather than a method: it is pure construction,
    /// and callers that never dial KiCAD (library-side planning) must not
    /// need a client to reach it.
    #[allow(clippy::too_many_arguments)]
    pub fn build_footprint_item(
        lib_id: &str,
        reference: &str,
        value: &str,
        pads: &[IpcPadDefinition],
        graphics: &[IpcGraphicDefinition],
        fields: &IpcFieldPlacement,
        x: f64,
        y: f64,
        rotation: f64,
        layer: &str,
    ) -> Result<prost_types::Any> {
        let (library_nickname, entry_name) = lib_id
            .split_once(':')
            .context("footprint identifier must use Library:Footprint syntax")?;

        // Refuse an unrepresentable layer here, before a single child is built.
        //
        // KiCAD 10.0.5 does not validate the scalar layer field on an incoming
        // item: it indexes its layer bitset with whatever value arrives, so a
        // `BL_UNDEFINED` is answered with an access violation that kills the
        // process and takes the user's unsaved board with it (#237). There is
        // no error to catch downstream — the transport just times out — so the
        // check has to happen while a refusal is still possible.
        crate::builders::try_layer_from_name(layer)
            .with_context(|| format!("footprint '{lib_id}' cannot be placed"))?;
        for pad in pads {
            for name in &pad.layers {
                // `*.Cu`/`*.Mask`/`*.Paste` are KiCAD's own wildcards, expanded
                // below rather than mapped.
                if name.starts_with("*.") {
                    continue;
                }
                crate::builders::try_layer_from_name(name).with_context(|| {
                    format!("footprint '{lib_id}' pad '{}' cannot be placed", pad.number)
                })?;
            }
        }
        for graphic in graphics {
            crate::builders::try_layer_from_name(graphic.layer()).with_context(|| {
                format!(
                    "footprint '{lib_id}' has a {} this build cannot place",
                    graphic.kind()
                )
            })?;
        }

        let text_field = |name: &str, text: &str, local: (f64, f64, f64), visible: bool| {
            // Field text positions come footprint-local from the library and
            // are transformed exactly like pads, so the placed part keeps the
            // library's text layout instead of a synthesized offset that can
            // sit on the part's own silkscreen.
            let (fx, fy, frot) = local;
            let (bx, by) = copperpour_sexp::geometry::transform_pad(fx, fy, x, y, rotation);
            kiapi::board::types::Field {
                id: None,
                name: name.to_string(),
                text: Some(kiapi::board::types::BoardText {
                    id: None,
                    text: Some(kiapi::common::types::Text {
                        position: Some(crate::builders::vec2(bx, by)),
                        attributes: Some(kiapi::common::types::TextAttributes {
                            size: Some(crate::builders::vec2(1.0, 1.0)),
                            angle: Some(kiapi::common::types::Angle {
                                // Turned by hand and not kept upright: #971.
                                value_degrees: readable_text_angle(rotation + frot),
                            }),
                            ..Default::default()
                        }),
                        text: text.to_string(),
                        hyperlink: String::new(),
                    }),
                    layer: crate::builders::layer_from_name(if layer == "B.Cu" {
                        "B.SilkS"
                    } else {
                        "F.SilkS"
                    }) as i32,
                    knockout: false,
                    locked: kiapi::common::types::LockedState::LsUnlocked as i32,
                    parent: None,
                }),
                visible,
            }
        };
        let reference_field = text_field(
            "Reference",
            reference,
            fields.reference_at.unwrap_or((0.0, -1.0, 0.0)),
            true,
        );
        let value_field = text_field(
            "Value",
            value,
            fields.value_at.unwrap_or((0.0, 1.0, 0.0)),
            false,
        );
        let mut child_items: Vec<prost_types::Any> = pads
            .iter()
            .map(|pad| {
                // Canonical KiCAD footprint-local → board transform; see
                // copperpour_sexp::geometry::transform_pad for why the sin terms
                // are not the textbook rotation matrix (Y axis points down).
                let (board_x, board_y) =
                    copperpour_sexp::geometry::transform_pad(pad.x, pad.y, x, y, rotation);
                let mut layers = Vec::new();
                for name in &pad.layers {
                    match name.as_str() {
                        "*.Cu" => layers.extend(3..=34),
                        "*.Mask" => layers.extend([
                            kiapi::board::types::BoardLayer::BlFMask as i32,
                            kiapi::board::types::BoardLayer::BlBMask as i32,
                        ]),
                        "*.Paste" => layers.extend([
                            kiapi::board::types::BoardLayer::BlFPaste as i32,
                            kiapi::board::types::BoardLayer::BlBPaste as i32,
                        ]),
                        name => layers.push(crate::builders::layer_from_name(name) as i32),
                    }
                }
                layers
                    .retain(|layer| *layer != kiapi::board::types::BoardLayer::BlUndefined as i32);
                layers.sort_unstable();
                layers.dedup();

                let copper = Self::pad_copper(pad);
                // Every pad gets a drill, a pad without a hole a zero-size
                // one from F.Cu to B.Cu, as KiCad reports it for SMD pads on
                // either side (`c_0603_ipc.README.md`). `PAD::Deserialize`
                // sets the pad's layer from the drill's start layer
                // (`SetLayer( m_padStack.StartLayer() )`, pcbnew/pad.cpp), and
                // `GetPrincipalLayer` returns it for SMD and connector pads:
                // with no drill it was UNDEFINED_LAYER, and KiCad's DRC
                // crashed on it (#1129). F.Cu to B.Cu is also what a pad
                // loaded from a file holds: the parser leaves PADSTACK's
                // default drill layers (pcbnew/padstack.cpp).
                let (diameter, shape) = match pad.drill_x {
                    Some(drill_x) => (
                        crate::builders::vec2(drill_x, pad.drill_y.unwrap_or(drill_x)),
                        if pad.drill_oval {
                            kiapi::board::types::DrillShape::DsOblong
                        } else {
                            kiapi::board::types::DrillShape::DsCircle
                        },
                    ),
                    None => (
                        crate::builders::vec2(0.0, 0.0),
                        kiapi::board::types::DrillShape::DsCircle,
                    ),
                };
                let drill = Some(kiapi::board::types::DrillProperties {
                    start_layer: kiapi::board::types::BoardLayer::BlFCu as i32,
                    end_layer: kiapi::board::types::BoardLayer::BlBCu as i32,
                    diameter: Some(diameter),
                    shape: shape as i32,
                    ..Default::default()
                });
                // A front/inner/back stack names its three entries F_Cu,
                // In1_Cu and B_Cu, in that order, as KiCad's
                // `PADSTACK::Serialize` reports them (`ForEachUniqueLayer`).
                // A custom stack's entries go in layer order, F_Cu first,
                // which is where KiCad keeps the pad's own settings.
                let (stack_type, copper_layers) = match &pad.metadata.front_inner_back {
                    None => match &pad.metadata.custom_stack {
                        None => (kiapi::board::types::PadStackType::PstNormal, vec![copper]),
                        Some(stack) => {
                            let mut own = copper;
                            own.layer = if stack.flipped {
                                kiapi::board::types::BoardLayer::BlBCu
                            } else {
                                kiapi::board::types::BoardLayer::BlFCu
                            } as i32;
                            let mut layers = stack.layers.clone();
                            layers.push(own);
                            layers.sort_by_key(|layer| layer.layer);
                            (kiapi::board::types::PadStackType::PstCustom, layers)
                        }
                    },
                    Some(layers) => {
                        let (mut front, mut back) = if layers.flipped {
                            (layers.back.clone(), copper)
                        } else {
                            (copper, layers.back.clone())
                        };
                        let mut inner = layers.inner.clone();
                        front.layer = kiapi::board::types::BoardLayer::BlFCu as i32;
                        inner.layer = kiapi::board::types::BoardLayer::BlIn1Cu as i32;
                        back.layer = kiapi::board::types::BoardLayer::BlBCu as i32;
                        (
                            kiapi::board::types::PadStackType::PstFrontInnerBack,
                            vec![front, inner, back],
                        )
                    }
                };
                let stack = kiapi::board::types::PadStack {
                    r#type: stack_type as i32,
                    layers,
                    drill,
                    unconnected_layer_removal: pad
                        .metadata
                        .unconnected_layer_removal
                        .unwrap_or(kiapi::board::types::UnconnectedLayerRemoval::UlrKeep)
                        as i32,
                    copper_layers,
                    angle: Some(kiapi::common::types::Angle {
                        value_degrees: rotation + pad.rotation,
                    }),
                    ..Default::default()
                };
                let pad_type = match pad.pad_type.as_str() {
                    "thru_hole" => kiapi::board::types::PadType::PtPth,
                    "np_thru_hole" => kiapi::board::types::PadType::PtNpth,
                    "connect" => kiapi::board::types::PadType::PtEdgeConnector,
                    _ => kiapi::board::types::PadType::PtSmd,
                };
                let item = kiapi::board::types::Pad {
                    number: pad.number.clone(),
                    r#type: pad_type as i32,
                    pad_stack: Some(stack),
                    copper_clearance_override: pad.metadata.clearance,
                    position: Some(crate::builders::vec2(board_x, board_y)),
                    locked: kiapi::common::types::LockedState::LsUnlocked as i32,
                    ..Default::default()
                };
                crate::builders::pack_any(&item, "kiapi.board.types.Pad")
            })
            .collect();
        child_items.extend(
            graphics
                .iter()
                .map(|graphic| build_graphic_child(graphic, x, y, rotation)),
        );
        let definition = kiapi::board::types::Footprint {
            id: Some(kiapi::common::types::LibraryIdentifier {
                library_nickname: library_nickname.to_string(),
                entry_name: entry_name.to_string(),
            }),
            reference_field: Some(reference_field.clone()),
            value_field: Some(value_field.clone()),
            items: child_items,
            ..Default::default()
        };
        let footprint = kiapi::board::types::FootprintInstance {
            position: Some(crate::builders::vec2(x, y)),
            orientation: Some(kiapi::common::types::Angle {
                value_degrees: rotation,
            }),
            layer: crate::builders::layer_from_name(layer) as i32,
            locked: kiapi::common::types::LockedState::LsUnlocked as i32,
            definition: Some(definition),
            reference_field: Some(reference_field),
            value_field: Some(value_field),
            ..Default::default()
        };
        Ok(crate::builders::pack_any(
            &footprint,
            "kiapi.board.types.FootprintInstance",
        ))
    }
}

#[cfg(test)]
mod footprint_graphics_tests {
    use super::*;
    use prost::Message;

    fn build(
        graphics: &[IpcGraphicDefinition],
        x: f64,
        y: f64,
        rotation: f64,
    ) -> kiapi::board::types::FootprintInstance {
        let any = KiCadIpcClient::build_footprint_item(
            "Lib:Fp",
            "R1",
            "R",
            &[],
            graphics,
            &crate::types::IpcFieldPlacement::default(),
            x,
            y,
            rotation,
            "F.Cu",
        )
        .unwrap();
        kiapi::board::types::FootprintInstance::decode(any.value.as_slice()).unwrap()
    }

    fn shapes(
        fp: &kiapi::board::types::FootprintInstance,
    ) -> Vec<kiapi::board::types::BoardGraphicShape> {
        fp.definition
            .as_ref()
            .unwrap()
            .items
            .iter()
            .filter(|any| any.type_url.ends_with("BoardGraphicShape"))
            .map(|any| {
                kiapi::board::types::BoardGraphicShape::decode(any.value.as_slice()).unwrap()
            })
            .collect()
    }

    fn texts(fp: &kiapi::board::types::FootprintInstance) -> Vec<kiapi::board::types::BoardText> {
        fp.definition
            .as_ref()
            .unwrap()
            .items
            .iter()
            .filter(|any| any.type_url.ends_with("BoardText"))
            .map(|any| kiapi::board::types::BoardText::decode(any.value.as_slice()).unwrap())
            .collect()
    }

    /// Courtyard rect + silk line + fab text at rotation 90 must come out on
    /// their own layers, at absolute board coordinates rotated with the part.
    ///
    /// transform_pad at 90°: (lx, ly) → (x + ly, y − lx).
    #[test]
    fn rotation_90_pretransforms_graphics_to_absolute_board_space() {
        let graphics = vec![
            IpcGraphicDefinition::Rect {
                start: (-1.0, -2.0),
                end: (1.0, 2.0),
                layer: "F.CrtYd".to_string(),
                width: 0.05,
                line_style: crate::IpcLineStyle::Solid,
                filled: false,
                solder_mask: None,
            },
            IpcGraphicDefinition::Line {
                start: (-1.0, 0.0),
                end: (1.0, 0.0),
                layer: "F.SilkS".to_string(),
                width: 0.12,
                line_style: crate::IpcLineStyle::Solid,
                solder_mask: None,
            },
            IpcGraphicDefinition::Text {
                text: "hello".to_string(),
                position: (0.0, 2.0),
                rotation: 0.0,
                layer: "F.Fab".to_string(),
                size: 0.5,
                stroke_width_mm: 0.075,
                keep_upright: true,
                style: Default::default(),
            },
        ];
        let fp = build(&graphics, 100.0, 50.0, 90.0);

        let shapes = shapes(&fp);
        assert_eq!(shapes.len(), 2);

        // The rectangle stays axis-aligned at a cardinal rotation: corners
        // (-1,-2) → (98, 51) and (1,2) → (102, 49), kept in that order as
        // KiCad keeps them.
        let rect = &shapes[0];
        assert_eq!(rect.layer, kiapi::board::types::BoardLayer::BlFCrtYd as i32);
        let geometry = rect.shape.as_ref().unwrap().geometry.as_ref().unwrap();
        let kiapi::common::types::graphic_shape::Geometry::Rectangle(r) = geometry else {
            panic!("expected Rectangle geometry, got {geometry:?}");
        };
        assert_eq!(r.top_left.unwrap().x_nm, 98_000_000);
        assert_eq!(r.top_left.unwrap().y_nm, 51_000_000);
        assert_eq!(r.bottom_right.unwrap().x_nm, 102_000_000);
        assert_eq!(r.bottom_right.unwrap().y_nm, 49_000_000);

        // Silk line (-1,0)→(1,0) rotates to (100,51)→(100,49).
        let line = &shapes[1];
        assert_eq!(line.layer, kiapi::board::types::BoardLayer::BlFSilkS as i32);
        let geometry = line.shape.as_ref().unwrap().geometry.as_ref().unwrap();
        let kiapi::common::types::graphic_shape::Geometry::Segment(s) = geometry else {
            panic!("expected Segment geometry, got {geometry:?}");
        };
        assert_eq!(s.start.unwrap().x_nm, 100_000_000);
        assert_eq!(s.start.unwrap().y_nm, 51_000_000);
        assert_eq!(s.end.unwrap().x_nm, 100_000_000);
        assert_eq!(s.end.unwrap().y_nm, 49_000_000);

        // Fab text at local (0,2) lands at (102, 50) with its angle rotated.
        let texts = texts(&fp);
        assert_eq!(texts.len(), 1);
        let text = texts[0].text.as_ref().unwrap();
        assert_eq!(
            texts[0].layer,
            kiapi::board::types::BoardLayer::BlFFab as i32
        );
        assert_eq!(text.position.unwrap().x_nm, 102_000_000);
        assert_eq!(text.position.unwrap().y_nm, 50_000_000);
        assert_eq!(
            text.attributes
                .as_ref()
                .unwrap()
                .angle
                .unwrap()
                .value_degrees,
            90.0
        );
    }

    /// KiCad saves each footprint shape with the line style it is given and an
    /// unknown one as `default`, so the library's style must reach the shape.
    /// Text keeps its upright flag, and is multiline as KiCad loads it.
    #[test]
    fn graphics_carry_their_line_style_and_text_its_upright_flag() {
        use kiapi::common::types::StrokeLineStyle;
        let line = |line_style| IpcGraphicDefinition::Line {
            start: (0.0, 0.0),
            end: (1.0, 0.0),
            layer: "F.SilkS".to_string(),
            width: 0.12,
            line_style,
            solder_mask: None,
        };
        let text = |keep_upright| IpcGraphicDefinition::Text {
            text: "hello".to_string(),
            position: (0.0, 0.0),
            rotation: 0.0,
            layer: "F.Fab".to_string(),
            size: 0.5,
            stroke_width_mm: 0.075,
            keep_upright,
            style: Default::default(),
        };
        let graphics = vec![
            line(crate::IpcLineStyle::Default),
            line(crate::IpcLineStyle::Solid),
            line(crate::IpcLineStyle::Dash),
            IpcGraphicDefinition::Rect {
                start: (-1.0, -1.0),
                end: (1.0, 1.0),
                layer: "F.CrtYd".to_string(),
                width: 0.05,
                line_style: crate::IpcLineStyle::DashDotDot,
                filled: false,
                solder_mask: None,
            },
            text(true),
            text(false),
        ];
        let fp = build(&graphics, 0.0, 0.0, 0.0);
        let styles: Vec<_> = shapes(&fp)
            .iter()
            .map(|shape| {
                let stroke = shape.shape.as_ref().unwrap().attributes.as_ref().unwrap();
                stroke.stroke.as_ref().unwrap().style()
            })
            .collect();
        assert_eq!(
            styles,
            [
                StrokeLineStyle::SlsDefault,
                StrokeLineStyle::SlsSolid,
                StrokeLineStyle::SlsDash,
                StrokeLineStyle::SlsDashdotdot,
            ]
        );
        let flags: Vec<_> = texts(&fp)
            .iter()
            .map(|text| {
                let attributes = text.text.as_ref().unwrap().attributes.as_ref().unwrap();
                (attributes.keep_upright, attributes.multiline)
            })
            .collect();
        assert_eq!(flags, [(true, true), (false, true)]);
    }

    /// #949: a library polygon whose last point repeats its first reaches
    /// KiCad open with that point, placed and turned, so KiCad keeps it, as
    /// placement, the refresh and the sync's replace all build it here.
    #[test]
    fn a_polygon_repeating_its_first_point_is_sent_open_with_every_point() {
        use kiapi::common::types::graphic_shape::Geometry;
        let poly = |points: Vec<(f64, f64)>| IpcGraphicDefinition::Poly {
            points,
            layer: "B.SilkS".to_string(),
            width: 0.12,
            line_style: crate::IpcLineStyle::Solid,
            filled: true,
            solder_mask: None,
        };
        let graphics = vec![
            poly(vec![
                (-3.18, 7.52),
                (-3.18, 8.0),
                (-3.66, 7.52),
                (-3.18, 7.52),
            ]),
            poly(vec![(-3.18, 7.52), (-3.18, 8.0), (-3.66, 7.52)]),
        ];
        let fp = build(&graphics, 100.0, 50.0, 30.0);
        let outlines: Vec<_> = shapes(&fp)
            .iter()
            .map(
                |shape| match shape.shape.as_ref().unwrap().geometry.as_ref().unwrap() {
                    Geometry::Polygon(set) => set.polygons[0].outline.clone().unwrap(),
                    other => panic!("expected a polygon, got {other:?}"),
                },
            )
            .collect();
        assert_eq!(outlines.len(), 2);
        assert!(!outlines[0].closed);
        assert_eq!(outlines[0].nodes.len(), 4);
        assert_eq!(outlines[0].nodes.first(), outlines[0].nodes.last());
        assert!(outlines[1].closed);
        assert_eq!(outlines[1].nodes.len(), 3);
    }

    /// KiCad keeps a footprint text's angle as placed, 180° here, and turns
    /// keep-upright text for reading on its own; flipping it here would turn
    /// `(unlocked yes)` text upside down.
    #[test]
    fn text_angles_turn_with_the_footprint() {
        let graphics = vec![IpcGraphicDefinition::Text {
            text: "hello".to_string(),
            position: (0.0, 0.0),
            rotation: 0.0,
            layer: "F.Fab".to_string(),
            size: 0.5,
            stroke_width_mm: 0.075,
            keep_upright: true,
            style: Default::default(),
        }];
        let fp = build(&graphics, 0.0, 0.0, 180.0);
        let texts = texts(&fp);
        assert_eq!(
            texts[0]
                .text
                .as_ref()
                .unwrap()
                .attributes
                .as_ref()
                .unwrap()
                .angle
                .unwrap()
                .value_degrees,
            180.0
        );
    }

    /// The Rectangle protobuf message is axis-aligned by construction, so a
    /// non-cardinal rotation must degrade the rect to its four rotated corners
    /// as a polygon — mirroring EDA_SHAPE::Rotate.
    #[test]
    fn non_cardinal_rotation_emits_rect_as_polygon() {
        let graphics = vec![IpcGraphicDefinition::Rect {
            start: (-1.0, -1.0),
            end: (1.0, 1.0),
            layer: "F.CrtYd".to_string(),
            width: 0.05,
            line_style: crate::IpcLineStyle::Solid,
            filled: false,
            solder_mask: None,
        }];
        let fp = build(&graphics, 0.0, 0.0, 45.0);
        let shapes = shapes(&fp);
        assert_eq!(shapes.len(), 1);
        let geometry = shapes[0].shape.as_ref().unwrap().geometry.as_ref().unwrap();
        let kiapi::common::types::graphic_shape::Geometry::Polygon(poly) = geometry else {
            panic!("expected Polygon geometry for a 45-degree rect, got {geometry:?}");
        };
        let outline = poly.polygons[0].outline.as_ref().unwrap();
        assert!(outline.closed);
        assert_eq!(outline.nodes.len(), 4);
        // Corner (-1,-1) at 45°: bx = -cos45 - sin45 = -√2, by = sin45 - cos45 = 0.
        let first = match outline.nodes[0].geometry.as_ref().unwrap() {
            kiapi::common::types::poly_line_node::Geometry::Point(p) => p,
            other => panic!("expected Point node, got {other:?}"),
        };
        let sqrt2_nm = (std::f64::consts::SQRT_2 * 1_000_000.0) as i64;
        assert!((first.x_nm + sqrt2_nm).abs() < 10, "x={}", first.x_nm);
        assert!(first.y_nm.abs() < 10, "y={}", first.y_nm);
    }

    /// A circle's circumference point turns with the footprint, as KiCad
    /// turns it, so the radius and the point's direction both survive.
    #[test]
    fn circle_center_and_circumference_point_rotate_together() {
        let graphics = vec![IpcGraphicDefinition::Circle {
            center: (1.0, 0.0),
            end: (1.5, 0.0),
            layer: "F.Fab".to_string(),
            width: 0.1,
            line_style: crate::IpcLineStyle::Solid,
            filled: true,
            solder_mask: None,
        }];
        let fp = build(&graphics, 10.0, 10.0, 90.0);
        let shapes = shapes(&fp);
        let geometry = shapes[0].shape.as_ref().unwrap().geometry.as_ref().unwrap();
        let kiapi::common::types::graphic_shape::Geometry::Circle(c) = geometry else {
            panic!("expected Circle geometry, got {geometry:?}");
        };
        // Center (1,0) at 90° around (10,10): (10, 9).
        assert_eq!(c.center.unwrap().x_nm, 10_000_000);
        assert_eq!(c.center.unwrap().y_nm, 9_000_000);
        // The point (1.5,0) turns the same way: (10, 8.5), still 0.5 mm out.
        assert_eq!(c.radius_point.unwrap().x_nm, 10_000_000);
        assert_eq!(c.radius_point.unwrap().y_nm, 8_500_000);
    }

    /// A library circle whose circumference point is not to the right of its
    /// centre keeps that point, as KiCad does: TestPoint_THTPad's silkscreen
    /// circle is `(center 0 0) (end 0 1.2)`.
    #[test]
    fn a_circle_keeps_its_library_circumference_point() {
        let graphics = vec![IpcGraphicDefinition::Circle {
            center: (0.0, 0.0),
            end: (0.0, 1.2),
            layer: "F.SilkS".to_string(),
            width: 0.12,
            line_style: crate::IpcLineStyle::Solid,
            filled: false,
            solder_mask: None,
        }];
        let fp = build(&graphics, 122.3, 65.2, 0.0);
        let shapes = shapes(&fp);
        let geometry = shapes[0].shape.as_ref().unwrap().geometry.as_ref().unwrap();
        let kiapi::common::types::graphic_shape::Geometry::Circle(c) = geometry else {
            panic!("expected Circle geometry, got {geometry:?}");
        };
        assert_eq!(c.center.unwrap().x_nm, 122_300_000);
        assert_eq!(c.center.unwrap().y_nm, 65_200_000);
        assert_eq!(c.radius_point.unwrap().x_nm, 122_300_000);
        assert_eq!(c.radius_point.unwrap().y_nm, 66_400_000);
    }

    /// #117 guard for the pad path: the same PST_NORMAL rule that broke
    /// `add_via` applies to every pad we build, including the back-side case
    /// that B.Cu placement (#115) will eventually exercise.
    #[test]
    fn pad_stacks_are_unpackable_on_both_sides() {
        use crate::builders::tests::assert_normal_padstack_is_unpackable;

        let pad = |layer: &str| IpcPadDefinition {
            number: "1".to_string(),
            pad_type: "smd".to_string(),
            shape: "rect".to_string(),
            x: 0.0,
            y: 0.0,
            size_x: 1.0,
            size_y: 1.0,
            layers: vec![layer.to_string()],
            drill_x: None,
            drill_y: None,
            drill_oval: false,
            roundrect_ratio: 0.0,
            metadata: Default::default(),
            custom: None,
            rotation: 0.0,
        };

        for layer in ["F.Cu", "B.Cu"] {
            let any = KiCadIpcClient::build_footprint_item(
                "Lib:Fp",
                "R1",
                "R",
                &[pad(layer)],
                &[],
                &crate::types::IpcFieldPlacement::default(),
                10.0,
                10.0,
                0.0,
                "F.Cu",
            )
            .unwrap();
            let fp = kiapi::board::types::FootprintInstance::decode(any.value.as_slice()).unwrap();
            let pad_any = fp
                .definition
                .as_ref()
                .unwrap()
                .items
                .iter()
                .find(|any| any.type_url.ends_with("types.Pad"))
                .expect("pad item");
            let decoded = kiapi::board::types::Pad::decode(pad_any.value.as_slice()).unwrap();
            assert_normal_padstack_is_unpackable(
                decoded.pad_stack.as_ref().expect("pad_stack"),
                &format!("build_footprint_item pad on {layer}"),
            );
        }
    }

    /// A `Dwgs.User` graphic is ordinary, official-library content and must
    /// place — this is the exact shape that terminated KiCAD 10.0.5 in #237,
    /// via `Connector_USB:USB_C_Receptacle_GCT_USB4105-xx-A_16P_TopMnt_Horizontal`
    /// (two such children) and
    /// `Connector:BJB_Pico_46.110.1001_Receptacle_Horizontal` (eight).
    #[test]
    fn user_layer_graphics_reach_kicad_on_their_real_layer() {
        let graphics = vec![
            IpcGraphicDefinition::Line {
                start: (0.0, 0.0),
                end: (1.0, 0.0),
                layer: "Dwgs.User".to_string(),
                width: 0.1,
                line_style: crate::IpcLineStyle::Solid,
                solder_mask: None,
            },
            IpcGraphicDefinition::Text {
                text: "PCB Edge".to_string(),
                position: (0.0, 3.1),
                rotation: 0.0,
                layer: "Dwgs.User".to_string(),
                size: 1.0,
                stroke_width_mm: 0.15,
                keep_upright: true,
                style: Default::default(),
            },
        ];
        let any = KiCadIpcClient::build_footprint_item(
            "Connector_USB:USB_C_Receptacle_GCT_USB4105-xx-A_16P_TopMnt_Horizontal",
            "J1",
            "USB_C",
            &[],
            &graphics,
            &crate::types::IpcFieldPlacement::default(),
            100.0,
            100.0,
            0.0,
            "F.Cu",
        )
        .expect("a Dwgs.User graphic must place");

        let fp = kiapi::board::types::FootprintInstance::decode(any.value.as_slice()).unwrap();
        let undefined = kiapi::board::types::BoardLayer::BlUndefined as i32;
        let drawings = kiapi::board::types::BoardLayer::BlDwgsUser as i32;
        let mut seen = 0;
        for item in &fp.definition.as_ref().unwrap().items {
            let layer = if item.type_url.ends_with("BoardGraphicShape") {
                kiapi::board::types::BoardGraphicShape::decode(item.value.as_slice())
                    .unwrap()
                    .layer
            } else if item.type_url.ends_with("BoardText") {
                kiapi::board::types::BoardText::decode(item.value.as_slice())
                    .unwrap()
                    .layer
            } else {
                continue;
            };
            if layer == drawings {
                seen += 1;
            }
            assert_ne!(
                layer, undefined,
                "no child may carry BL_UNDEFINED — KiCAD crashes on it, it does not refuse it"
            );
        }
        assert_eq!(seen, 2, "both Dwgs.User children must survive");
    }

    /// And a layer this build genuinely cannot represent is refused before any
    /// item is constructed, rather than silently downgraded to `BL_UNDEFINED`.
    ///
    /// Widening `layer_from_name` fixed the layers KiCAD 10 has today; this is
    /// what stops the next one KiCAD adds from crashing it again.
    #[test]
    fn an_unmappable_layer_refuses_the_whole_footprint() {
        let build = |pads: &[IpcPadDefinition], graphics: &[IpcGraphicDefinition], layer: &str| {
            KiCadIpcClient::build_footprint_item(
                "Lib:Fp",
                "R1",
                "R",
                pads,
                graphics,
                &crate::types::IpcFieldPlacement::default(),
                0.0,
                0.0,
                0.0,
                layer,
            )
        };

        let graphic = vec![IpcGraphicDefinition::Line {
            start: (0.0, 0.0),
            end: (1.0, 1.0),
            layer: "In99.Cu".to_string(),
            width: 0.1,
            line_style: crate::IpcLineStyle::Solid,
            solder_mask: None,
        }];
        let error = format!(
            "{:#}",
            build(&[], &graphic, "F.Cu").expect_err("graphic layer")
        );
        assert!(error.contains("In99.Cu"), "{error}");
        assert!(error.contains("fp_line"), "{error}");

        let pad = vec![IpcPadDefinition {
            number: "1".to_string(),
            pad_type: "smd".to_string(),
            shape: "rect".to_string(),
            x: 0.0,
            y: 0.0,
            size_x: 1.0,
            size_y: 1.0,
            layers: vec!["Nope.Cu".to_string()],
            drill_x: None,
            drill_y: None,
            drill_oval: false,
            roundrect_ratio: 0.0,
            metadata: Default::default(),
            custom: None,
            rotation: 0.0,
        }];
        let error = format!("{:#}", build(&pad, &[], "F.Cu").expect_err("pad layer"));
        assert!(error.contains("Nope.Cu"), "{error}");

        let error = format!(
            "{:#}",
            build(&[], &[], "Middle.Cu").expect_err("root layer")
        );
        assert!(error.contains("Middle.Cu"), "{error}");

        // The wildcards KiCAD itself writes are expanded, not mapped, so they
        // must keep working.
        let through_hole = vec![IpcPadDefinition {
            layers: vec!["*.Cu".to_string(), "*.Mask".to_string()],
            ..pad[0].clone()
        }];
        assert!(build(&through_hole, &[], "F.Cu").is_ok());
    }
}

#[cfg(test)]
mod footprint_graphic_tests {
    use super::*;
    use crate::builders;
    use crate::transform::Xform;

    /// A footprint at (100, 100) rotated `angle` degrees, carrying `items`.
    fn instance(
        angle: f64,
        items: Vec<prost_types::Any>,
    ) -> kiapi::board::types::FootprintInstance {
        kiapi::board::types::FootprintInstance {
            position: Some(builders::vec2(100.0, 100.0)),
            orientation: Some(kiapi::common::types::Angle {
                value_degrees: angle,
            }),
            definition: Some(kiapi::board::types::Footprint {
                items,
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn frame_reports_anchor_and_orientation() {
        let ((x, y), angle) = footprint_frame(&instance(90.0, vec![]));
        assert_eq!(
            (x, y),
            (builders::mm_to_nm(100.0), builders::mm_to_nm(100.0))
        );
        assert_eq!(angle, 90.0);
    }

    #[test]
    fn frame_defaults_to_the_origin_unrotated() {
        let fp = kiapi::board::types::FootprintInstance::default();
        assert_eq!(footprint_frame(&fp), ((0, 0), 0.0));
    }

    #[test]
    fn geometry_kind_names_each_shape() {
        use kiapi::common::types::graphic_shape::Geometry;
        let poly = builders::board_polygon("F.SilkS", 0.1, true, &[vec![(0.0, 0.0)]]);
        let seg = builders::board_segment("F.SilkS", 0.1, 0.0, 0.0, 1.0, 0.0);
        let of = |s: &kiapi::board::types::BoardGraphicShape| -> &'static str {
            geometry_kind(s.shape.as_ref().unwrap().geometry.as_ref().unwrap())
        };
        assert_eq!(of(&poly), "polygon");
        assert_eq!(of(&seg), "segment");
        // The remaining names are not decoration: `replace_polygon_outline`
        // interpolates this string into the refusal a caller reads when they
        // aim a vertex list at the wrong graphic. A wrong name there sends
        // someone looking for a shape that isn't the one they picked.
        assert_eq!(
            of(&builders::board_rectangle(
                "F.SilkS", 0.1, 0.0, 0.0, 1.0, 1.0, false
            )),
            "rectangle"
        );
        assert_eq!(
            of(&builders::board_circle(
                "F.SilkS", 0.1, 0.0, 0.0, 1.0, false
            )),
            "circle"
        );
        assert_eq!(
            of(&builders::board_arc(
                "F.SilkS", 0.1, 0.0, 0.0, 1.0, 1.0, 2.0, 0.0
            )),
            "arc"
        );
        // Exhaustiveness is enforced by the match, not by listing every arm here.
        let _ = |g: &Geometry| geometry_kind(g);
    }

    #[test]
    fn geometry_points_reads_a_polygon_outline_in_order() {
        let poly = builders::board_polygon(
            "F.SilkS",
            0.1,
            true,
            &[vec![(13.9, -0.5), (13.9, 0.5), (13.0, 0.0)]],
        );
        let pts = geometry_points(poly.shape.as_ref().unwrap().geometry.as_ref().unwrap());
        assert_eq!(
            pts,
            vec![
                (builders::mm_to_nm(13.9), builders::mm_to_nm(-0.5)),
                (builders::mm_to_nm(13.9), builders::mm_to_nm(0.5)),
                (builders::mm_to_nm(13.0), builders::mm_to_nm(0.0)),
            ]
        );
    }

    #[test]
    fn geometry_points_reads_a_segment_as_start_then_end() {
        let seg = builders::board_segment("F.SilkS", 0.1, -19.0, 0.0, -17.0, 0.0);
        let pts = geometry_points(seg.shape.as_ref().unwrap().geometry.as_ref().unwrap());
        assert_eq!(
            pts,
            vec![
                (builders::mm_to_nm(-19.0), builders::mm_to_nm(0.0)),
                (builders::mm_to_nm(-17.0), builders::mm_to_nm(0.0)),
            ]
        );
    }

    /// A vertex KiCad did not populate is dropped, not reported as the origin.
    /// (0, 0) is a plausible-looking coordinate, so substituting it turns a
    /// malformed shape into a well-formed one in the wrong place.
    #[test]
    fn geometry_points_omits_a_missing_vertex() {
        let mut seg = builders::board_segment("F.SilkS", 0.1, -19.0, 0.0, -17.0, 0.0);
        match seg
            .shape
            .as_mut()
            .and_then(|s| s.geometry.as_mut())
            .unwrap()
        {
            kiapi::common::types::graphic_shape::Geometry::Segment(s) => s.end = None,
            other => panic!("expected a segment, got {other:?}"),
        }

        let pts = geometry_points(seg.shape.as_ref().unwrap().geometry.as_ref().unwrap());
        assert_eq!(
            pts,
            vec![(builders::mm_to_nm(-19.0), builders::mm_to_nm(0.0))],
            "the absent end is missing from the list, not reported as (0, 0)"
        );
    }

    /// A polygon carrying a cutout or a second outline must be countable, since
    /// both the read and the write path only handle the first outline.
    #[test]
    fn polygon_extent_counts_outlines_and_holes() {
        let simple = builders::board_polygon(
            "F.SilkS",
            0.1,
            true,
            &[vec![(0.0, 0.0), (1.0, 0.0), (1.0, 1.0)]],
        );
        let geom = |s: &kiapi::board::types::BoardGraphicShape| {
            s.shape.as_ref().unwrap().geometry.as_ref().unwrap().clone()
        };
        assert_eq!(polygon_extent(&geom(&simple)), (1, 0));

        let two = builders::board_polygon(
            "F.SilkS",
            0.1,
            true,
            &[
                vec![(0.0, 0.0), (1.0, 0.0), (1.0, 1.0)],
                vec![(5.0, 5.0), (6.0, 5.0), (6.0, 6.0)],
            ],
        );
        assert_eq!(polygon_extent(&geom(&two)), (2, 0));

        // A hole on the first outline — what board_polygon never builds.
        let mut holed = simple.clone();
        if let kiapi::common::types::graphic_shape::Geometry::Polygon(ps) = holed
            .shape
            .as_mut()
            .and_then(|s| s.geometry.as_mut())
            .unwrap()
        {
            ps.polygons[0].holes.push(kiapi::common::types::PolyLine {
                nodes: vec![],
                closed: true,
            });
        }
        assert_eq!(polygon_extent(&geom(&holed)), (1, 1));

        // Every other kind reports nothing rather than a misleading 1.
        let seg = builders::board_segment("F.SilkS", 0.1, 0.0, 0.0, 1.0, 0.0);
        assert_eq!(polygon_extent(&geom(&seg)), (0, 0));
    }

    /// The arithmetic both new methods stand on: a footprint-local point
    /// pushed into board space and read back must land where it started, at a
    /// rotation where getting the sign wrong is visible.
    #[test]
    fn local_to_board_and_back_round_trips_under_rotation() {
        let fp = instance(90.0, vec![]);
        let (anchor, angle) = footprint_frame(&fp);

        let to_board = Xform::Rotate {
            cx_nm: 0,
            cy_nm: 0,
            delta_deg: angle,
        };
        let to_local = Xform::Rotate {
            cx_nm: anchor.0,
            cy_nm: anchor.1,
            delta_deg: -angle,
        };

        for &(x_mm, y_mm) in &[(13.5, -0.5), (13.5, 0.5), (12.7, 0.0), (-19.0, 3.25)] {
            let (rx, ry) = to_board.point(builders::mm_to_nm(x_mm), builders::mm_to_nm(y_mm));
            let (bx, by) = (anchor.0 + rx, anchor.1 + ry);
            let (lx, ly) = to_local.point(bx, by);
            assert_eq!(
                (
                    builders::nm_to_mm(lx - anchor.0),
                    builders::nm_to_mm(ly - anchor.1)
                ),
                (x_mm, y_mm),
                "round trip lost ({x_mm}, {y_mm})"
            );
        }
    }
    /// #1326, #1362: before `UpdateItems`, a footprint holding a closed
    /// outline that repeats its first point, and a board-level graphic that is
    /// one, are re-encoded with that outline open; any other item, and a
    /// footprint or graphic without one, goes out as packed.
    #[test]
    fn only_items_with_a_repeated_closing_point_are_re_encoded() {
        let closed_repeat = || {
            let mut shape = builders::board_polygon(
                "F.SilkS",
                0.12,
                true,
                &[vec![(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (0.0, 0.0)]],
            );
            if let Some(kiapi::common::types::graphic_shape::Geometry::Polygon(set)) = shape
                .shape
                .as_mut()
                .and_then(|shape| shape.geometry.as_mut())
            {
                set.polygons[0].outline.as_mut().unwrap().closed = true;
            }
            builders::pack_any(&shape, "kiapi.board.types.BoardGraphicShape")
        };
        let footprint = |items: Vec<prost_types::Any>| {
            builders::pack_any(
                &kiapi::board::types::FootprintInstance {
                    definition: Some(kiapi::board::types::Footprint {
                        items,
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                "kiapi.board.types.FootprintInstance",
            )
        };
        let plain = footprint(vec![builders::pack_any(
            &builders::board_segment("F.SilkS", 0.12, 0.0, 0.0, 1.0, 0.0),
            "kiapi.board.types.BoardGraphicShape",
        )]);
        let segment = builders::pack_any(
            &builders::board_segment("F.SilkS", 0.12, 0.0, 0.0, 1.0, 0.0),
            "kiapi.board.types.BoardGraphicShape",
        );
        let mut items = vec![
            footprint(vec![closed_repeat()]),
            closed_repeat(),
            plain.clone(),
            segment.clone(),
        ];

        keep_repeated_closing_points(&mut items);

        let sent =
            kiapi::board::types::FootprintInstance::decode(items[0].value.as_slice()).unwrap();
        let mut expected = kiapi::board::types::FootprintInstance::decode(
            footprint(vec![closed_repeat()]).value.as_slice(),
        )
        .unwrap();
        assert!(builders::open_repeated_closing_points(&mut expected));
        assert_eq!(sent, expected);
        assert!(builders::footprint_holds_open_polygon(&sent));
        let graphic =
            kiapi::board::types::BoardGraphicShape::decode(items[1].value.as_slice()).unwrap();
        let mut expected =
            kiapi::board::types::BoardGraphicShape::decode(closed_repeat().value.as_slice())
                .unwrap();
        assert!(builders::open_graphic_repeated_closing_points(
            &mut expected
        ));
        assert_eq!(graphic, expected);
        assert_eq!(items[2], plain);
        assert_eq!(items[3], segment);
    }

    // ─── replace_polygon_outline: every refusal, and the rebuild ───────────
    //
    // These guards sit between a caller's request and an `UpdateItems` that
    // KiCad applies to a live board. Until this module they were unreachable
    // without a running KiCad, so nothing checked that a refused request
    // leaves the shape alone — which is what a test has to prove, not just
    // that an `Err` comes back.

    fn no_rotation() -> Xform {
        Xform::Rotate {
            cx_nm: 0,
            cy_nm: 0,
            delta_deg: 0.0,
        }
    }

    fn square() -> Vec<(f64, f64)> {
        vec![(0.0, 0.0), (2.0, 0.0), (2.0, 2.0), (0.0, 2.0)]
    }

    /// The outline vertices of a polygon shape, in board nanometres.
    fn outline_of(shape: &kiapi::board::types::BoardGraphicShape) -> Vec<(i64, i64)> {
        geometry_points(shape.shape.as_ref().unwrap().geometry.as_ref().unwrap())
    }

    #[test]
    fn a_non_polygon_is_refused_by_name_and_left_alone() {
        let mut seg = builders::board_segment("F.SilkS", 0.1, 0.0, 0.0, 1.0, 0.0);
        let before = seg.clone();

        let err = replace_polygon_outline(&mut seg, "J2", "u-1", &square(), (0, 0), &no_rotation())
            .expect_err("a segment must not take a vertex list");

        let message = format!("{err:#}");
        assert!(
            message.contains("is a segment"),
            "the refusal must name the kind it found, so the caller knows why: {message}"
        );
        assert_eq!(
            seg, before,
            "a refused edit must not mutate the shape — the caller still sends it"
        );
    }

    #[test]
    fn fewer_than_three_points_is_refused_and_leaves_the_outline_intact() {
        let mut poly = builders::board_polygon("F.SilkS", 0.1, true, &[square()]);
        let before = outline_of(&poly);

        let err = replace_polygon_outline(
            &mut poly,
            "J2",
            "u-1",
            &[(0.0, 0.0), (1.0, 0.0)],
            (0, 0),
            &no_rotation(),
        )
        .expect_err("two points cannot be a polygon");

        assert!(format!("{err:#}").contains("at least 3 points"), "{err:#}");
        assert_eq!(
            outline_of(&poly),
            before,
            "the original outline must survive a refused edit"
        );
    }

    #[test]
    fn a_second_outline_is_refused_rather_than_discarded() {
        let mut poly = builders::board_polygon(
            "F.SilkS",
            0.1,
            true,
            &[square(), vec![(5.0, 5.0), (6.0, 5.0), (6.0, 6.0)]],
        );
        let before = poly.clone();

        let err =
            replace_polygon_outline(&mut poly, "J2", "u-1", &square(), (0, 0), &no_rotation())
                .expect_err("two outlines cannot be rebuilt as one");

        let message = format!("{err:#}");
        assert!(message.contains("2 outline(s)"), "{message}");
        assert_eq!(
            poly, before,
            "refusing is the whole point: rebuilding would delete the second outline"
        );
    }

    #[test]
    fn a_hole_is_refused_rather_than_discarded() {
        use kiapi::common::types::graphic_shape::Geometry;
        let mut poly = builders::board_polygon("F.SilkS", 0.1, true, &[square()]);
        // `board_polygon` cannot build a hole, so inject one.
        if let Some(Geometry::Polygon(ps)) = poly.shape.as_mut().and_then(|s| s.geometry.as_mut()) {
            ps.polygons[0].holes.push(kiapi::common::types::PolyLine {
                nodes: vec![],
                closed: true,
            });
        }
        let before = poly.clone();

        let err =
            replace_polygon_outline(&mut poly, "J2", "u-1", &square(), (0, 0), &no_rotation())
                .expect_err("a cutout must not be silently dropped");

        assert!(format!("{err:#}").contains("1 hole(s)"), "{err:#}");
        assert_eq!(poly, before, "the cutout must still be there");
    }

    #[test]
    fn the_rebuilt_outline_is_closed_and_anchored() {
        let mut poly = builders::board_polygon("F.SilkS", 0.1, true, &[vec![(9.0, 9.0)]]);
        let anchor = (builders::mm_to_nm(100.0), builders::mm_to_nm(50.0));

        let kind =
            replace_polygon_outline(&mut poly, "J2", "u-1", &square(), anchor, &no_rotation())
                .expect("a single-outline polygon is editable");
        assert_eq!(kind, "polygon");

        // Footprint-local mm in, absolute board nm out: anchor + local.
        let expected: Vec<(i64, i64)> = square()
            .iter()
            .map(|&(x, y)| {
                (
                    anchor.0 + builders::mm_to_nm(x),
                    anchor.1 + builders::mm_to_nm(y),
                )
            })
            .collect();
        assert_eq!(outline_of(&poly), expected);

        use kiapi::common::types::graphic_shape::Geometry;
        let Some(Geometry::Polygon(ps)) = poly.shape.as_ref().and_then(|s| s.geometry.as_ref())
        else {
            panic!("still a polygon");
        };
        assert_eq!(ps.polygons.len(), 1, "exactly one outline is written");
        assert!(ps.polygons[0].holes.is_empty());
        assert!(
            ps.polygons[0].outline.as_ref().unwrap().closed,
            "an open outline renders as a polyline, not a filled pour"
        );
    }

    #[test]
    fn the_rebuilt_outline_follows_the_footprints_rotation() {
        let mut poly = builders::board_polygon("F.SilkS", 0.1, true, &[vec![(0.0, 0.0)]]);
        let anchor = (builders::mm_to_nm(10.0), builders::mm_to_nm(20.0));
        let rotate = Xform::Rotate {
            cx_nm: 0,
            cy_nm: 0,
            delta_deg: 90.0,
        };

        replace_polygon_outline(&mut poly, "J2", "u-1", &square(), anchor, &rotate)
            .expect("editable");

        // A point 2mm along local +X lands 2mm along board -Y at 90 degrees.
        // Getting this backwards mirrors the artwork, which reads as plausible
        // silkscreen and is exactly what nobody would notice in a diff.
        let got = outline_of(&poly);
        assert_eq!(got[0], anchor, "the first vertex is the anchor itself");
        assert_eq!(
            got[1],
            (anchor.0, anchor.1 - builders::mm_to_nm(2.0)),
            "local +X must rotate to board -Y"
        );
    }
}
