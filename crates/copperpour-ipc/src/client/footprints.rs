//! Footprint placement, movement, rotation and deletion.

use super::*;
use crate::transform::FootprintZoneFrame;

/// True when `rotation` keeps axis-aligned shapes axis-aligned.
pub(super) fn is_cardinal_rotation(rotation_deg: f64) -> bool {
    let r = rotation_deg.rem_euclid(90.0);
    r.abs() < 1e-9 || (90.0 - r).abs() < 1e-9
}

impl KiCadIpcClient {
    /// The frame the running KiCad gives `footprints`' zone outlines in. The
    /// version is asked only when one owns a zone.
    pub fn footprint_zone_frame(
        &self,
        footprints: impl IntoIterator<
            Item = impl std::borrow::Borrow<kiapi::board::types::FootprintInstance>,
        >,
    ) -> Result<FootprintZoneFrame> {
        if !footprints
            .into_iter()
            .any(|footprint| crate::transform::owns_zone(footprint.borrow()))
        {
            return Ok(FootprintZoneFrame::Board);
        }
        Ok(FootprintZoneFrame::of(&self.get_kicad_version()?))
    }

    /// Move a footprint to a new position.
    pub fn move_footprint(&self, reference: &str, x: f64, y: f64) -> Result<()> {
        self.send_footprint_move_in(self.get_board_document()?, reference, x, y)
            .map(|_| ())
    }

    /// Move one footprint and verify that KiCad holds the original KIID at the new anchor.
    pub fn move_footprint_verified_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        reference: &str,
        x: f64,
        y: f64,
    ) -> Result<IpcVector2> {
        let sent = self.send_footprint_move_in(document.clone(), reference, x, y)?;
        let target = format!(
            "footprint '{reference}', KIID {:?}",
            sent.id.as_ref().map(|id| &id.value)
        );
        let readback = (|| {
            let id = sent
                .id
                .as_ref()
                .map(|id| id.value.as_str())
                .filter(|id| !id.is_empty())
                .context("the moved footprint has no readable KIID")?;
            let held = self
                .read_item_inventory::<kiapi::board::types::FootprintInstance>(
                    &document,
                    kiapi::common::types::KiCadObjectType::KotPcbFootprint,
                    "kiapi.board.types.FootprintInstance",
                    |fp| fp.id.as_ref(),
                )?
                .remove(id)
                .context("readback does not list the moved footprint")?;
            anyhow::ensure!(
                crate::builders::footprint_reference(&held) == reference
                    && held.layer == sent.layer
                    && held.orientation == sent.orientation,
                "readback has an unexpected footprint reference, layer, or rotation"
            );
            let position = held
                .position
                .context("readback has no footprint position")?;
            anyhow::ensure!(
                Some(position) == sent.position,
                "readback has an unexpected footprint position"
            );
            Ok(point_in_mm(position))
        })();
        verify_after_write("UpdateItems", &document, &target, readback)
    }

    fn send_footprint_move_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        reference: &str,
        x: f64,
        y: f64,
    ) -> Result<kiapi::board::types::FootprintInstance> {
        // Find the footprint, update position, send UpdateItems
        let items = self.get_items_in(
            document.clone(),
            kiapi::common::types::KiCadObjectType::KotPcbFootprint,
        )?;
        for item in &items {
            if let Ok(mut fp) =
                kiapi::board::types::FootprintInstance::decode(item.value.as_slice())
            {
                let ref_text = crate::builders::footprint_reference(&fp);
                if ref_text == reference {
                    let old = fp.position.unwrap_or_default();
                    let new_pos = crate::builders::vec2(x, y);
                    fp.position = Some(new_pos);
                    // KiCAD carries the footprint's children (pads, silk,
                    // text) in absolute board coordinates and re-creates them
                    // verbatim on update, so they must be shifted along with
                    // the anchor (issue #23).
                    let zone_frame = self.footprint_zone_frame([&fp])?;
                    crate::transform::transform_footprint_children(
                        &mut fp,
                        &crate::transform::Xform::Translate {
                            dx_nm: new_pos.x_nm - old.x_nm,
                            dy_nm: new_pos.y_nm - old.y_nm,
                        },
                        zone_frame,
                    )?;
                    let any = crate::builders::pack_any(&fp, "kiapi.board.types.FootprintInstance");
                    self.update_items_in(document.clone(), vec![any])?;
                    return Ok(fp);
                }
            }
        }
        Err(missing_footprint(reference).into())
    }
    /// Flip a placed footprint to `target_layer` ("F.Cu" or "B.Cu") using
    /// KiCad 10.0.6's native `FlipItems` command, when the board is open live
    /// in KiCad.
    ///
    /// Implements the contract accepted for issue #604:
    ///
    /// * The footprint is resolved by reference, or by the caller's exact
    ///   `kiid`, to its live KIID first — reference is discovery input, KIID
    ///   is mutation identity, exactly like [`Self::move_footprint`]. A
    ///   reference several footprints carry, given without `kiid`, is refused
    ///   with their KIIDs, as `edit_footprint_in` refuses it.
    /// * Already on the requested layer → no `FlipItems` call. A staged
    ///   read subject to rollback cannot confirm the layer.
    /// * Otherwise `FlipItems` is sent with `BFD_TOP_BOTTOM` (the same
    ///   Y-coordinate reflection the closed-board file fallback performs)
    ///   inside one KiCad commit/undo transaction. This method never saves.
    /// * The protocol explicitly allows an envelope `IRS_OK` even when zero
    ///   items were flipped, so that status is never treated as proof.
    ///   Success requires exactly one `flipped_items` entry whose status is
    ///   `ISC_OK` and whose returned item is a `FootprintInstance` carrying
    ///   the requested KIID.
    /// * After the mutation, a *fresh* read (never the mutation response)
    ///   independently confirms the target layer, identity, and the
    ///   footprint's 3D-model state.
    /// * `AS_UNHANDLED`/`AS_UNIMPLEMENTED` is authoritative evidence that
    ///   this KiCad build predates native `FlipItems`, never inferred from a
    ///   version string.
    pub fn flip_footprint(
        &self,
        reference: &str,
        kiid: Option<&str>,
        target_layer: &str,
    ) -> Result<crate::types::IpcFlipOutcome> {
        use crate::types::IpcFlipOutcome;
        use footprint_edit::SelectedTarget;

        let target_board_layer = crate::builders::layer_from_name(target_layer);
        let inventory = self.active_footprints()?;
        let fp = match footprint_edit::select_footprint_target(&inventory, reference, kiid)? {
            SelectedTarget::Found(fp) => fp,
            SelectedTarget::StaleTarget { target, reason } => {
                return Ok(IpcFlipOutcome::StaleTarget { target, reason });
            }
            SelectedTarget::Ambiguous {
                target,
                candidates,
                reason,
            } => {
                return Ok(IpcFlipOutcome::AmbiguousTarget {
                    target,
                    candidates,
                    reason,
                });
            }
        };
        let kiid = fp
            .id
            .as_ref()
            .map(|id| id.value.clone())
            .filter(|value| !value.is_empty())
            .with_context(|| format!("footprint '{reference}' has no KIID to flip"))?;
        let previous_layer = layer_enum_to_name(fp.layer).to_string();

        if fp.layer == target_board_layer as i32 {
            self.check_staged_read("Flip footprint")?;
            return Ok(IpcFlipOutcome::Flipped {
                reference: reference.to_string(),
                kiid,
                previous_layer: previous_layer.clone(),
                layer: previous_layer,
                already_on_layer: true,
                models: Self::footprint_3d_models(fp)?,
            });
        }

        let flip_kiid = kiid.clone();
        let commit_result = self.run_commit("Flip footprint", move |client| {
            let doc = client.get_board_document()?;
            let header = header_for(doc);
            let cmd = kiapi::board::commands::FlipItems {
                header: Some(header),
                items: vec![kiapi::common::types::Kiid {
                    value: flip_kiid.clone(),
                }],
                direction: kiapi::board::commands::BoardFlipDirection::BfdTopBottom as i32,
            };
            let response_any = client.send_command(&cmd, "kiapi.board.commands.FlipItems")?;
            let response: kiapi::board::commands::FlipItemsResponse =
                unpack_required(response_any, "FlipItems")?;

            // The 10.0.6 protocol explicitly permits IRS_OK with zero flipped
            // items (board_commands.proto, FlipItemsResponse.status doc
            // comment) — envelope success is never, by itself, proof.
            if response.flipped_items.len() != 1 {
                anyhow::bail!(
                    "KiCad returned {} flip results for 1 requested item",
                    response.flipped_items.len()
                );
            }
            let result = &response.flipped_items[0];
            let status = result
                .status
                .as_ref()
                .context("KiCad returned a flip result without an item status")?;
            if status.code() != kiapi::common::commands::ItemStatusCode::IscOk {
                anyhow::bail!(
                    "KiCad footprint flip failed: {} ({})",
                    status.error_message,
                    status.code().as_str_name()
                );
            }
            let item_any = result
                .item
                .as_ref()
                .context("KiCad returned an ISC_OK flip result without an item")?;
            if !crate::builders::any_is(item_any, "kiapi.board.types.FootprintInstance") {
                anyhow::bail!(
                    "KiCad returned a flip result of unexpected type '{}'",
                    crate::builders::any_type_name(item_any)
                );
            }
            let flipped =
                kiapi::board::types::FootprintInstance::decode(item_any.value.as_slice())
                    .context("KiCad returned an unreadable flipped footprint")?;
            let returned_kiid = flipped.id.as_ref().map(|k| k.value.as_str()).unwrap_or("");
            if returned_kiid != flip_kiid {
                anyhow::bail!(
                    "KiCad flipped item '{returned_kiid}' does not match requested KIID '{flip_kiid}'"
                );
            }
            Ok(())
        });

        if let Err(error) = commit_result {
            if !error.is::<IpcOutcomeUnknown>()
                && let Some(status) = ApiStatusError::from_error(&error)
                && status.is_unsupported()
            {
                let kicad_version = self.get_kicad_version().ok();
                return Ok(IpcFlipOutcome::Unsupported { kicad_version });
            }
            return Err(error);
        }

        // Fresh readback — never the mutation response — is the only
        // evidence that counts for the final layer, identity and 3D-model
        // state (accepted #604 contract). It reads by the KIID the flip
        // keeps, since another footprint may carry the same reference.
        let readback = self.active_footprints().and_then(|footprints| {
            let mut matches: Vec<_> = footprints
                .into_iter()
                .filter(|footprint| text_edit::footprint_kiid(footprint) == kiid)
                .collect();
            anyhow::ensure!(
                matches.len() == 1,
                "KiCad lists {} footprints with KIID '{kiid}'",
                matches.len()
            );
            Ok(matches.remove(0))
        });
        let readback_fp = match readback {
            Ok(found) => found,
            Err(error) => {
                return Ok(IpcFlipOutcome::Uncertain {
                    reference: reference.to_string(),
                    kiid,
                    requested_layer: target_layer.to_string(),
                    reason: format!(
                        "post-flip readback could not resolve the footprint: {error:#}"
                    ),
                });
            }
        };
        if readback_fp.layer != target_board_layer as i32 {
            return Ok(IpcFlipOutcome::Uncertain {
                reference: reference.to_string(),
                kiid,
                requested_layer: target_layer.to_string(),
                reason: format!(
                    "post-flip readback reports layer '{}', not the requested '{target_layer}'",
                    layer_enum_to_name(readback_fp.layer)
                ),
            });
        }

        let models = match Self::footprint_3d_models(&readback_fp) {
            Ok(models) => models,
            Err(error) => {
                return Ok(IpcFlipOutcome::Uncertain {
                    reference: reference.to_string(),
                    kiid,
                    requested_layer: target_layer.to_string(),
                    reason: format!(
                        "post-flip readback could not establish 3D-model state: {error:#}"
                    ),
                });
            }
        };

        Ok(IpcFlipOutcome::Flipped {
            reference: reference.to_string(),
            kiid,
            previous_layer,
            layer: layer_enum_to_name(readback_fp.layer).to_string(),
            already_on_layer: false,
            models,
        })
    }

    /// Rotate a footprint to a new angle.
    pub fn rotate_footprint(&self, reference: &str, angle: f64) -> Result<()> {
        let items = self.get_items(kiapi::common::types::KiCadObjectType::KotPcbFootprint)?;
        for item in &items {
            if let Ok(mut fp) =
                kiapi::board::types::FootprintInstance::decode(item.value.as_slice())
            {
                let ref_text = crate::builders::footprint_reference(&fp);
                if ref_text == reference {
                    let old_deg = fp
                        .orientation
                        .as_ref()
                        .map(|a| a.value_degrees)
                        .unwrap_or(0.0);
                    fp.orientation = Some(kiapi::common::types::Angle {
                        value_degrees: angle,
                    });
                    // Children are carried in absolute board coordinates and
                    // angles; rotate them around the anchor like KiCAD's
                    // FOOTPRINT::SetOrientation does natively (issue #23).
                    let anchor = fp.position.unwrap_or_default();
                    let zone_frame = self.footprint_zone_frame([&fp])?;
                    crate::transform::transform_footprint_children(
                        &mut fp,
                        &crate::transform::Xform::Rotate {
                            cx_nm: anchor.x_nm,
                            cy_nm: anchor.y_nm,
                            delta_deg: angle - old_deg,
                        },
                        zone_frame,
                    )?;
                    let any = crate::builders::pack_any(&fp, "kiapi.board.types.FootprintInstance");
                    self.update_items(vec![any])?;
                    return Ok(());
                }
            }
        }
        Err(missing_footprint(reference).into())
    }

    /// Set the complete placement of several footprints in one KiCad undo
    /// transaction and one `UpdateItems` request.
    ///
    /// KiCad serializes footprint children in absolute board coordinates, so
    /// every child must receive the same rigid transform as its parent. Doing
    /// that from one board snapshot also avoids the transient state and the
    /// two IPC round trips produced by a separate move followed by a rotate.
    /// Returns the placements as the board holds them after the commit —
    /// read back from KiCad, never echoed from the request (the #294/#232
    /// standard). KiCad may normalize what it stores (angles in particular),
    /// so the response has to come from the result.
    pub fn set_footprint_placements(
        &self,
        placements: &[IpcFootprintPlacement],
    ) -> Result<Vec<IpcFootprintPlacement>> {
        if placements.is_empty() {
            return Ok(Vec::new());
        }
        self.set_footprint_placements_then(placements, |_| Ok(()))
            .map(|(applied, ())| applied)
    }

    /// As [`Self::set_footprint_placements`], running `then` in the same
    /// commit once the footprints are updated, so one undo step reverses
    /// both. A readback that fails after the commit is published is an
    /// [`IpcOutcomeUnknown`] under [`UnconfirmedCommit`]. Changes may remain
    /// after any [`IpcOutcomeUnknown`]; any other error means nothing was kept.
    pub fn set_footprint_placements_then<T>(
        &self,
        placements: &[IpcFootprintPlacement],
        then: impl FnOnce(&Self) -> Result<T>,
    ) -> Result<(Vec<IpcFootprintPlacement>, T)> {
        let mut requested = std::collections::HashSet::new();
        for placement in placements {
            if !requested.insert(placement.reference.as_str()) {
                anyhow::bail!(
                    "placement request contains duplicate footprint reference '{}'",
                    placement.reference
                );
            }
        }

        let (document, then_value) = self.run_commit("Set component placements", |client| {
            let items = client.get_items(kiapi::common::types::KiCadObjectType::KotPcbFootprint)?;
            let mut matched = std::collections::HashSet::new();
            let mut updates = Vec::with_capacity(placements.len());
            // Asked once, for the first footprint that owns a zone.
            let mut zone_frame = None;

            for item in items {
                if !crate::builders::any_is(&item, "kiapi.board.types.FootprintInstance") {
                    continue;
                }
                let mut footprint =
                    kiapi::board::types::FootprintInstance::decode(item.value.as_slice())?;
                let reference = crate::builders::footprint_reference(&footprint);
                let Some(target) = placements
                    .iter()
                    .find(|placement| placement.reference == reference)
                else {
                    continue;
                };
                if !matched.insert(reference.to_string()) {
                    return Err(PreflightRefusal::new(
                        PreflightCause::DuplicateReference {
                            reference: reference.to_string(),
                        },
                        format!(
                            "footprint reference '{reference}' appears more than once on the board"
                        ),
                    )
                    .into());
                }

                if zone_frame.is_none() && crate::transform::owns_zone(&footprint) {
                    zone_frame = Some(FootprintZoneFrame::of(&client.get_kicad_version()?));
                }
                let frame = zone_frame.unwrap_or(FootprintZoneFrame::Board);
                // Rotation about the held anchor, then translation: the same
                // transforms the copper check (#96) moves pad outlines by.
                let new_position = crate::builders::vec2(target.x, target.y);
                for xform in
                    crate::transform::placement_xforms(&footprint, new_position, target.rotation)
                {
                    crate::transform::transform_footprint_children(&mut footprint, &xform, frame)?;
                }
                footprint.position = Some(new_position);
                footprint.orientation = Some(kiapi::common::types::Angle {
                    value_degrees: target.rotation,
                });
                updates.push(crate::builders::pack_any(
                    &footprint,
                    "kiapi.board.types.FootprintInstance",
                ));
            }

            let missing: Vec<_> = placements
                .iter()
                .filter(|placement| !matched.contains(&placement.reference))
                .map(|placement| placement.reference.as_str())
                .collect();
            if !missing.is_empty() {
                return Err(PreflightRefusal::new(
                    PreflightCause::MissingReferences {
                        references: missing
                            .iter()
                            .map(|reference| reference.to_string())
                            .collect(),
                    },
                    format!(
                        "footprint{} {} not found on board",
                        if missing.len() == 1 { "" } else { "s" },
                        missing.join(", ")
                    ),
                )
                .into());
            }

            let document = client.get_board_document()?;
            client.update_items_in(document.clone(), updates)?;
            Ok((document, then(client)?))
        })?;

        let references: Vec<_> = placements
            .iter()
            .map(|placement| format!("'{}'", placement.reference))
            .collect();
        let target = format!("footprint {}", references.join(", "));
        let readback = self.held_placements(placements);
        let applied = verify_after_write("EndCommit", &document, &target, readback)
            .context(UnconfirmedCommit)?;
        Ok((applied, then_value))
    }

    /// The placements the board holds for the footprints of `placements`, in
    /// their order.
    fn held_placements(
        &self,
        placements: &[IpcFootprintPlacement],
    ) -> Result<Vec<IpcFootprintPlacement>> {
        let items = self.get_items(kiapi::common::types::KiCadObjectType::KotPcbFootprint)?;
        let mut held = std::collections::HashMap::new();
        for item in &items {
            if !crate::builders::any_is(item, "kiapi.board.types.FootprintInstance") {
                continue;
            }
            let footprint = kiapi::board::types::FootprintInstance::decode(item.value.as_slice())?;
            let reference = crate::builders::footprint_reference(&footprint).to_string();
            let position = footprint.position.unwrap_or_default();
            held.insert(
                reference.clone(),
                IpcFootprintPlacement {
                    reference,
                    x: nm_to_mm(position.x_nm),
                    y: nm_to_mm(position.y_nm),
                    rotation: footprint
                        .orientation
                        .as_ref()
                        .map(|angle| angle.value_degrees)
                        .unwrap_or(0.0),
                },
            );
        }
        placements
            .iter()
            .map(|placement| {
                held.remove(&placement.reference).with_context(|| {
                    format!(
                        "footprint '{}' was updated but is missing from the post-commit read-back",
                        placement.reference
                    )
                })
            })
            .collect()
    }

    /// Delete a footprint by reference.
    pub fn delete_footprint(&self, reference: &str) -> Result<()> {
        self.delete_footprint_in(self.get_board_document()?, reference)
    }

    /// Delete a footprint on the bound board and verify absence by its original KIID.
    pub fn delete_footprint_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        reference: &str,
    ) -> Result<()> {
        self.delete_footprint_in_checked(document, reference, |_| Ok(()))
    }

    /// Check the unique footprint selected for deletion before sending its KIID.
    /// The check and the delete use the same inventory, even if a reference is
    /// reassigned between IPC calls.
    pub fn delete_footprint_in_checked(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        reference: &str,
        check: impl FnOnce(&kiapi::board::types::FootprintInstance) -> Result<()>,
    ) -> Result<()> {
        if reference.is_empty() {
            return Err(PreflightRefusal::missing_footprint(reference).into());
        }
        let before = self
            .footprints_by_kiid(&document)
            .map_err(delete_inventory_refusal)?;
        let mut matches = before
            .iter()
            .filter(|(_, fp)| crate::builders::footprint_reference(fp) == reference);
        let (id, footprint) = matches
            .next()
            .ok_or_else(|| PreflightRefusal::missing_footprint(reference))?;
        if matches.next().is_some() {
            return Err(PreflightRefusal::new(
                PreflightCause::DuplicateReference {
                    reference: reference.to_owned(),
                },
                format!("footprint reference '{reference}' is ambiguous"),
            )
            .into());
        }
        check(footprint)?;
        self.delete_listed_footprint(&document, reference, id)
    }

    /// Delete the footprint with this KIID and verify its absence, whatever
    /// reference it carries by now. `reference` only names it in errors.
    /// `false` when the board did not list it, so there was nothing to delete.
    pub fn delete_footprint_by_kiid(&self, reference: &str, kiid: &str) -> Result<bool> {
        let document = self.get_board_document()?;
        let before = self
            .footprints_by_kiid(&document)
            .map_err(delete_inventory_refusal)?;
        if !before.contains_key(kiid) {
            // An unresolved commit makes this a read of staged changes.
            self.check_staged_read("Delete footprint")?;
            return Ok(false);
        }
        self.delete_listed_footprint(&document, reference, kiid)?;
        Ok(true)
    }

    /// The 3D models of the footprint with this KIID, whatever reference it
    /// carries by now. `None` when the board does not list it.
    pub fn footprint_3d_models_by_kiid_in(
        &self,
        document: &kiapi::common::types::DocumentSpecifier,
        kiid: &str,
    ) -> Result<Option<Vec<crate::types::IpcFootprint3DModel>>> {
        self.footprints_by_kiid(document)?
            .get(kiid)
            .map(Self::footprint_3d_models)
            .transpose()
    }

    fn footprints_by_kiid(
        &self,
        document: &kiapi::common::types::DocumentSpecifier,
    ) -> Result<std::collections::BTreeMap<String, kiapi::board::types::FootprintInstance>> {
        self.read_item_inventory(
            document,
            kiapi::common::types::KiCadObjectType::KotPcbFootprint,
            "kiapi.board.types.FootprintInstance",
            |fp: &kiapi::board::types::FootprintInstance| fp.id.as_ref(),
        )
    }

    /// Delete a footprint the board lists, by KIID, and verify its absence.
    fn delete_listed_footprint(
        &self,
        document: &kiapi::common::types::DocumentSpecifier,
        reference: &str,
        kiid: &str,
    ) -> Result<()> {
        let target = format!("footprint '{reference}', KIID '{kiid}'");
        self.delete_items_in(document.clone(), vec![kiid.to_string()])
            .map_err(|error| self.unread_delete_reply(error, document, &target))?;
        let readback = self.footprints_by_kiid(document).and_then(|after| {
            anyhow::ensure!(!after.contains_key(kiid), "footprint is still present");
            Ok(())
        });
        verify_after_write("DeleteItems", document, &target, readback)
    }

    /// `error` from a `DeleteItems` of one item, as an unknown outcome when
    /// KiCad accepted the command but its reply does not say what became of
    /// the item. An explicit status or per-item refusal is kept: it says so.
    fn unread_delete_reply(
        &self,
        error: anyhow::Error,
        document: &kiapi::common::types::DocumentSpecifier,
        target: &str,
    ) -> anyhow::Error {
        let explained = error.is::<ItemRejection>()
            || error
                .downcast_ref::<ItemStatusError>()
                .is_some_and(|status| status.code_name.is_some())
            || error.is::<IpcOutcomeUnknown>()
            || ApiStatusError::from_error(&error).is_some();
        if explained || self.accepted_change.get().is_none() {
            return error;
        }
        IpcOutcomeUnknown {
            command: "DeleteItems".into(),
            reason: format!(
                "{target} on {:?}: KiCad accepted the delete, but its reply does not say \
                 whether the item was deleted: {error:#}",
                board_document_path(document)
            ),
        }
        .into()
    }

    /// Place and verify a footprint instance through the typed KiCad API.
    #[allow(clippy::too_many_arguments)]
    pub fn place_footprint(
        &self,
        board: &Path,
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
    ) -> Result<IpcFootprint> {
        // Target the document matching `board`, not whichever board is first
        // in KiCad's open list — with several boards open, first-document
        // targeting mutates the wrong one (caught in live verification).
        let document = self.find_open_board(board)?;
        self.refuse_existing_footprint_in(&document, reference)?;
        let item = Self::build_footprint_item(
            lib_id, reference, value, pads, graphics, fields, x, y, rotation, layer,
        )?;
        self.create_placed_footprint_in(document, reference, item)
    }

    /// Place an already-built `FootprintInstance` on the open `board` and
    /// verify it by reference.
    ///
    /// For a caller that adds library data [`Self::build_footprint_item`]
    /// does not carry — 3D models, attributes, description — to the item
    /// before it is sent, so that the part arrives complete in one creation
    /// rather than being patched afterwards.
    pub fn place_footprint_item(
        &self,
        board: &Path,
        reference: &str,
        item: prost_types::Any,
    ) -> Result<IpcFootprint> {
        let document = self.find_open_board(board)?;
        self.refuse_existing_footprint_in(&document, reference)?;
        self.create_placed_footprint_in(document, reference, item)
    }

    fn refuse_existing_footprint_in(
        &self,
        document: &kiapi::common::types::DocumentSpecifier,
        reference: &str,
    ) -> Result<()> {
        if self
            .list_footprints_in(document.clone())?
            .iter()
            .any(|footprint| footprint.reference == reference)
        {
            return Err(PreflightRefusal::new(
                PreflightCause::DuplicateReference {
                    reference: reference.to_owned(),
                },
                format!("footprint reference '{reference}' already exists on the board"),
            )
            .into());
        }
        Ok(())
    }

    fn create_placed_footprint_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        reference: &str,
        item: prost_types::Any,
    ) -> Result<IpcFootprint> {
        let sent: kiapi::board::types::FootprintInstance = unpack_any(&item)?;
        let created = self.create_items_in_returning(document.clone(), vec![item])?;
        let id = verify_after_write(
            "CreateItems",
            &document,
            reference,
            (|| {
                let [item] = created.as_slice() else {
                    anyhow::bail!("creation did not identify exactly one footprint");
                };
                anyhow::ensure!(
                    crate::builders::any_is(item, "kiapi.board.types.FootprintInstance"),
                    "creation returned an unexpected item type"
                );
                let footprint: kiapi::board::types::FootprintInstance = unpack_any(item)?;
                footprint
                    .id
                    .map(|id| id.value)
                    .filter(|id| !id.is_empty())
                    .context("creation did not report the footprint KIID")
            })(),
        )?;
        let readback = self
            .read_footprints_in(document.clone(), Some(&id))
            .and_then(|footprints| {
                let footprint = footprints
                    .into_iter()
                    .next()
                    .context("readback does not list the created footprint")?;
                anyhow::ensure!(
                    footprint.reference == reference,
                    "readback has an unexpected footprint reference"
                );
                let expected_position =
                    point_in_mm(sent.position.context("the placement has no position")?);
                let expected_rotation = sent.orientation.unwrap_or_default().value_degrees;
                let rotation_delta = (footprint.rotation - expected_rotation).rem_euclid(360.0);
                anyhow::ensure!(
                    footprint.position.x == expected_position.x
                        && footprint.position.y == expected_position.y
                        && footprint.layer == layer_enum_to_name(sent.layer)
                        && rotation_delta.min(360.0 - rotation_delta) < 1e-9,
                    "readback has an unexpected footprint pose"
                );
                Ok(footprint)
            });
        verify_after_write(
            "CreateItems",
            &document,
            &format!("footprint '{reference}', KIID '{id}'"),
            readback,
        )
    }
}
