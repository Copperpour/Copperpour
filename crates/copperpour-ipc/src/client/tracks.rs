//! Track, via, zone and pad-net operations on the live board.

use super::*;

/// A zone [`KiCadIpcClient::add_zone`] created: its id when KiCad reported
/// one, and how the refill KiCad was asked for after it went.
#[derive(Debug)]
pub struct AddedZone {
    pub id: Option<String>,
    pub refill: Result<()>,
}

/// Whether `after` has what `sent` set. KiCad 10.0.6 reads a track back with
/// its parent board and its net by name, without the net code, so the
/// message is not compared whole.
fn holds_edit(after: &kiapi::board::types::Track, sent: &kiapi::board::types::Track) -> bool {
    after.start == sent.start
        && after.end == sent.end
        && after.width == sent.width
        && after.layer == sent.layer
        && after.net.as_ref().map(|net| &net.name) == sent.net.as_ref().map(|net| &net.name)
}

/// A read inside a commit, before any change is sent. Its reply may be lost
/// (`IpcOutcomeUnknown`), but a read changes nothing, so the loss is raised as
/// a plain failure: the commit helper then drops the open commit and requires
/// KiCad to confirm the drop, rather than leaving the commit open.
fn read_inside<T>(read: Result<T>) -> Result<T> {
    read.map_err(|error| {
        if error.downcast_ref::<IpcOutcomeUnknown>().is_some() {
            anyhow::anyhow!("a read before the change got no usable reply: {error:#}")
        } else {
            error
        }
    })
}

/// The routing copper KiCad's net propagation can move onto another net when
/// a commit connects it: tracks, arcs and vias (`CN_LIST::Add`,
/// `pcbnew/connectivity/connectivity_items.cpp`, KiCad 10.0.8). Pads and
/// zones keep their nets.
const RENETTABLE: [kiapi::common::types::KiCadObjectType; 3] = [
    kiapi::common::types::KiCadObjectType::KotPcbTrace,
    kiapi::common::types::KiCadObjectType::KotPcbArc,
    kiapi::common::types::KiCadObjectType::KotPcbVia,
];

/// An item [`RENETTABLE`] names: its kind, its net's name and KiCad's own
/// message.
struct NetHolder {
    kind: &'static str,
    net: String,
    message: prost_types::Any,
}

/// What a commit wrote besides the copper KiCad re-netted, for its undoing.
enum Wrote<'a> {
    /// These new items.
    Created(&'a [String]),
    /// An edit of this item, which read back as the message.
    Edited(&'a str, &'a prost_types::Any),
}

/// Whether two messages of KiCad's hold the same track or via.
fn reads_as(held: &prost_types::Any, wanted: &prost_types::Any) -> bool {
    use kiapi::board::types::{Track, Via};
    match (
        decode_as::<Track>(held, "kiapi.board.types.Track"),
        decode_as::<Track>(wanted, "kiapi.board.types.Track"),
    ) {
        (Some(held), Some(wanted)) => holds_edit(&held, &wanted),
        _ => {
            let via = |item| decode_as::<Via>(item, "kiapi.board.types.Via").map(|v| ipc_via(&v));
            via(held).is_some_and(|held| Some(held) == via(wanted))
        }
    }
}

/// The items on another net in `now` than in `before`, but `written`.
fn renetted(
    before: &std::collections::BTreeMap<String, NetHolder>,
    now: &std::collections::BTreeMap<String, NetHolder>,
    written: Option<&str>,
) -> Vec<IpcNetChange> {
    now.iter()
        .filter(|(id, _)| Some(id.as_str()) != written)
        .filter_map(|(id, held)| {
            let had = before.get(id).filter(|had| had.net != held.net)?;
            Some(IpcNetChange {
                uuid: id.clone(),
                kind: held.kind,
                net: had.net.clone(),
                stored: held.net.clone(),
                written: None,
            })
        })
        .collect()
}

/// A new track, arc or via in words, by where it goes: once it is removed
/// again its KIID names nothing.
fn new_item(item: &prost_types::Any) -> String {
    use kiapi::board::types::{Arc, Track, Via};
    let at = |point: Option<kiapi::common::types::Vector2>| {
        let point = point_in_mm(point.unwrap_or_default());
        format!("({}, {})", point.x, point.y)
    };
    if let Some(track) = decode_as::<Track>(item, "kiapi.board.types.Track") {
        format!("the new track {} to {}", at(track.start), at(track.end))
    } else if let Some(arc) = decode_as::<Arc>(item, "kiapi.board.types.Arc") {
        format!("the new arc {} to {}", at(arc.start), at(arc.end))
    } else {
        let via = decode_as::<Via>(item, "kiapi.board.types.Via").unwrap_or_default();
        format!("the new via at {}", at(via.position))
    }
}

/// The KIID and [`NetHolder`] of a track, arc or via; `None` for any other
/// item.
fn net_holder(item: &prost_types::Any) -> Result<Option<(String, NetHolder)>> {
    use crate::builders::any_is;
    use kiapi::board::types as board;
    let unreadable = || format!("KiCad returned an unreadable {}", item.type_url);
    let (kind, id, net) = if any_is(item, "kiapi.board.types.Track") {
        let track = board::Track::decode(item.value.as_slice()).with_context(unreadable)?;
        ("track", track.id, track.net)
    } else if any_is(item, "kiapi.board.types.Arc") {
        let arc = board::Arc::decode(item.value.as_slice()).with_context(unreadable)?;
        ("arc", arc.id, arc.net)
    } else if any_is(item, "kiapi.board.types.Via") {
        let via = board::Via::decode(item.value.as_slice()).with_context(unreadable)?;
        ("via", via.id, via.net)
    } else {
        return Ok(None);
    };
    let holder = NetHolder {
        kind,
        net: net.map(|net| net.name).unwrap_or_default(),
        message: item.clone(),
    };
    Ok(Some((kiid_value(id), holder)))
}

/// A via message as the read-back type, with every field taken from KiCad.
fn ipc_via(via: &kiapi::board::types::Via) -> IpcVia {
    use kiapi::board::types::ViaType;
    let stack = via.pad_stack.as_ref();
    let drill = stack.and_then(|stack| stack.drill.as_ref());
    IpcVia {
        uuid: kiid_value(via.id.clone()),
        net_name: via
            .net
            .as_ref()
            .map(|net| net.name.clone())
            .unwrap_or_default(),
        position: point_in_mm(via.position.unwrap_or_default()),
        drill_mm: drill
            .and_then(|drill| drill.diameter)
            .map(|diameter| nm_to_mm(diameter.x_nm)),
        pad_size_mm: stack
            .and_then(|stack| stack.copper_layers.first())
            .and_then(|layer| layer.size)
            .map(|size| nm_to_mm(size.x_nm)),
        via_type: match ViaType::try_from(via.r#type).ok() {
            Some(ViaType::VtThrough) => Some("through".to_string()),
            Some(ViaType::VtBlindBuried) => Some("blind_buried".to_string()),
            Some(ViaType::VtMicro) => Some("micro".to_string()),
            Some(ViaType::VtBlind) => Some("blind".to_string()),
            Some(ViaType::VtBuried) => Some("buried".to_string()),
            Some(ViaType::VtUnknown) | None => None,
        },
        start_layer: drill.map(|drill| layer_enum_to_name(drill.start_layer).to_string()),
        end_layer: drill.map(|drill| layer_enum_to_name(drill.end_layer).to_string()),
        locked: via.locked == kiapi::common::types::LockedState::LsLocked as i32,
    }
}

impl KiCadIpcClient {
    /// Refill zones on the board.
    pub fn refill_zones(&self) -> Result<()> {
        let doc = self.get_board_document()?;
        self.refill_zones_in(doc)
    }

    /// As [`Self::refill_zones`], targeting a specific open document.
    pub fn refill_zones_in(&self, document: kiapi::common::types::DocumentSpecifier) -> Result<()> {
        let cmd = kiapi::board::commands::RefillZones {
            board: Some(document),
            zones: vec![],
        };
        self.send_command(&cmd, "kiapi.board.commands.RefillZones")?;
        Ok(())
    }
    /// Add a track segment to the board.
    #[allow(clippy::too_many_arguments)]
    pub fn add_track(
        &self,
        net_name: &str,
        layer: &str,
        width: f64,
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
    ) -> Result<IpcCopperWrite<Vec<prost_types::Any>>> {
        self.add_tracks_in(
            self.get_board_document()?,
            net_name,
            layer,
            width,
            &[(x1, y1, x2, y2)],
        )
    }

    /// Add track segments `(x1, y1, x2, y2)` of one net to a specific open
    /// document, as [`Self::create_copper_in`] does.
    pub fn add_tracks_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        net_name: &str,
        layer: &str,
        width: f64,
        segments: &[(f64, f64, f64, f64)],
    ) -> Result<IpcCopperWrite<Vec<prost_types::Any>>> {
        let net_code = self.resolve_net_code_in(document.clone(), net_name)?;
        let items = segments
            .iter()
            .map(|&(x1, y1, x2, y2)| {
                let track =
                    crate::builders::build_track(net_name, net_code, layer, width, x1, y1, x2, y2);
                crate::builders::pack_any(&track, "kiapi.board.types.Track")
            })
            .collect();
        self.create_copper_in(document, "Add track", items)
    }

    /// Create tracks, arcs and vias in one commit, leaving no copper on a net
    /// it was not asked for or did not have (#2154).
    ///
    /// On commit KiCad gives each connected run one net (see
    /// [`Self::modify_trace_segment_verified`]), so a new item can move copper
    /// it touches onto its own net, or take that copper's. The nets of the
    /// board's tracks, arcs and vias are read inside the commit and again
    /// after it. If any changed, a second commit removes every new item and
    /// puts the others back, unless all that changed is copper with no net
    /// taking a new item's. What cannot be confirmed is an
    /// [`IpcOutcomeUnknown`] error. Returns the items as KiCad holds them.
    pub fn create_copper_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        description: &str,
        items: Vec<prost_types::Any>,
    ) -> Result<IpcCopperWrite<Vec<prost_types::Any>>> {
        let asked: Vec<(String, String)> = items
            .iter()
            .map(|item| {
                // A copy has KiCad 11's own encoding of what its source has.
                let item = unread_fields::decodable(item);
                let (_, holder) = net_holder(&item)?.context("not a track, arc or via")?;
                Ok((new_item(&item), holder.net))
            })
            .collect::<Result<_>>()?;
        let mut before = std::collections::BTreeMap::new();
        let created = self.run_commit(description, |client| {
            before = read_inside(client.net_holders_in(document.clone()))?;
            client.create_items_in_returning(document.clone(), items)
        })?;
        let read_back = || {
            let ids: Vec<String> = created
                .iter()
                .filter_map(|item| net_holder(item).transpose())
                .map(|held| held.map(|(id, _)| id))
                .collect::<Result<_>>()?;
            anyhow::ensure!(
                ids.len() == asked.len(),
                "KiCad did not return each item it created, so their nets cannot be read back"
            );
            let now = self.net_holders_in(document.clone())?;
            let missing: Vec<&str> = ids
                .iter()
                .filter(|id| !now.contains_key(*id))
                .map(String::as_str)
                .collect();
            anyhow::ensure!(
                missing.is_empty(),
                "readback does not list {}",
                missing.join(", ")
            );
            Ok((ids, now))
        };
        let (ids, now) = verify_after_write("CreateItems", &document, "new copper", read_back())?;
        let held: Vec<&NetHolder> = ids.iter().map(|id| &now[id]).collect();
        let mut changes: Vec<IpcNetChange> = held
            .iter()
            .zip(&ids)
            .zip(asked)
            .filter(|((held, _), (_, net))| held.net != *net)
            .map(|((held, id), (name, net))| IpcNetChange {
                uuid: id.clone(),
                kind: held.kind,
                net,
                stored: held.net.clone(),
                written: Some(name),
            })
            .collect();
        changes.extend(renetted(&before, &now, None));
        if changes.iter().all(IpcNetChange::only_gained_a_net) {
            let held = held.into_iter().map(|held| held.message.clone());
            return Ok(IpcCopperWrite::Written(held.collect()));
        }
        self.undo_or_uncertain(
            document,
            "CreateItems",
            Wrote::Created(&ids),
            &before,
            changes,
        )
    }

    /// [`Self::restore_renetted`] for a caller with nothing else to say: an
    /// undoing that did not happen or cannot be confirmed is an
    /// [`IpcOutcomeUnknown`] error naming what KiCad moved.
    fn undo_or_uncertain<T>(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        command: &str,
        wrote: Wrote<'_>,
        before: &std::collections::BTreeMap<String, NetHolder>,
        changes: Vec<IpcNetChange>,
    ) -> Result<IpcCopperWrite<T>> {
        let moved: Vec<String> = changes.iter().map(IpcNetChange::describe).collect();
        let uncertain = |reason: String| IpcOutcomeUnknown {
            command: command.into(),
            reason,
        };
        match self.restore_renetted(document, wrote, before, changes) {
            Ok(Ok((changes, lost_teardrops))) => Ok(IpcCopperWrite::NetChanged {
                changes,
                lost_teardrops,
            }),
            Ok(Err(reason)) => {
                Err(uncertain(format!("KiCad committed the write, but {reason}")).into())
            }
            Err(error) => {
                let reason = format!(
                    "KiCad committed the write but stored copper on another net ({}), and \
                     undoing it could not be confirmed: {error:#}",
                    moved.join("; ")
                );
                Err(error.context(uncertain(reason)))
            }
        }
    }

    /// Add a through via (F.Cu → B.Cu) to the board.
    ///
    /// Uses the protobuf `Via` message via `create_items`, the same path as
    /// [`add_track`](Self::add_track). The previous implementation sent a bare
    /// `(via …)` S-expression through `ParseAndCreateItemsFromString`, which
    /// returned success but never created the via (see `builders::build_via`).
    pub fn add_via(&self, net_name: &str, x: f64, y: f64, drill: f64, pad_size: f64) -> Result<()> {
        let net_code = self.resolve_net_code(net_name)?;
        let via = crate::builders::build_via(net_name, net_code, x, y, drill, pad_size);
        let any = crate::builders::pack_any(&via, "kiapi.board.types.Via");
        self.create_items(vec![any])?;
        Ok(())
    }

    /// Add a copper zone to the live board and refill it, returning the KIID
    /// KiCad assigned if it reported one.
    ///
    /// The refill is part of the operation rather than the caller's problem: a
    /// zone created over IPC arrives unfilled, so without it the user sees an
    /// outline and no copper and reasonably concludes the tool did nothing.
    ///
    /// An error KiCad answered with a status means no zone was created. An
    /// error carrying [`IpcOutcomeUnknown`] means the reply to `CreateItems`
    /// was lost: the zone may exist, so inspect the board before adding it
    /// again. Once the zone exists, the refill's outcome is reported beside
    /// its id: a refill KiCad refuses leaves the zone in place, and adding it
    /// again would duplicate it.
    pub fn add_zone(&self, spec: &crate::builders::ZoneSpec<'_>) -> Result<AddedZone> {
        let net_code = self.resolve_net_code(spec.net_name)?;
        let zone = crate::builders::build_zone(spec, net_code);
        let any = crate::builders::pack_any(&zone, "kiapi.board.types.Zone");
        let created = self.create_items_returning(vec![any])?;
        // The zone exists from here on: a refill that fails is reported
        // beside it, not in place of it.
        let refill = self.refill_zones();
        // Discriminate on the declared type, never on whether a decode happens
        // to succeed — see `builders::any_is` for why that distinction cost
        // every synced footprint its graphics (#244).
        let id = created
            .iter()
            .find(|item| crate::builders::any_is(item, "kiapi.board.types.Zone"))
            .and_then(|item| kiapi::board::types::Zone::decode(item.value.as_slice()).ok())
            .and_then(|zone| zone.id)
            .map(|id| id.value)
            .filter(|id| !id.is_empty());
        Ok(AddedZone { id, refill })
    }

    /// A BGA fanout: its vias and the stub tracks reaching them, in one undo
    /// step, as [`Self::create_copper_in`] creates them.
    #[allow(clippy::too_many_arguments)]
    pub fn apply_fanout(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        net_stubs: &[(String, f64, f64, f64, f64)],
        vias: &[(String, f64, f64)],
        layer: &str,
        track_width: f64,
        via_drill: f64,
        via_pad: f64,
    ) -> Result<IpcCopperWrite<Vec<prost_types::Any>>> {
        // Netless copper (a fanout of unconnected BGA pads) uses net code 0
        // rather than failing name resolution on "".
        let code = |net: &str| match net {
            "" => Ok(0),
            net => self.resolve_net_code_in(document.clone(), net),
        };
        let mut items = Vec::with_capacity(net_stubs.len() + vias.len());
        for (net, x1, y1, x2, y2) in net_stubs {
            let track = crate::builders::build_track(
                net,
                code(net)?,
                layer,
                track_width,
                *x1,
                *y1,
                *x2,
                *y2,
            );
            items.push(crate::builders::pack_any(&track, "kiapi.board.types.Track"));
        }
        for (net, x, y) in vias {
            let via = crate::builders::build_via(net, code(net)?, *x, *y, via_drill, via_pad);
            items.push(crate::builders::pack_any(&via, "kiapi.board.types.Via"));
        }
        self.create_copper_in(document, "BGA fanout", items)
    }

    /// Delete one observed trace segment from the requested board.
    ///
    /// `DeleteItems` accepts any board-item KIID, so the item must first be
    /// proven to belong to the requested board's trace set. KiCad before 10.0.7
    /// omits per-item deletion results (10.0.7 added them, KiCad 77e2d53da2); a
    /// second trace query therefore proves the observed segment is gone before
    /// this reports success.
    pub fn delete_trace_segment_verified(
        &self,
        requested: &Path,
        uuid: &str,
    ) -> Result<Option<IpcTrack>> {
        let document = self.find_open_board(requested)?;
        let before = self
            .read_tracks_in(document.clone(), None, None, true)
            .map_err(delete_inventory_refusal)?;
        let Some(track) = before.into_iter().find(|track| track.uuid == uuid) else {
            return Ok(None);
        };

        self.delete_items_in(document.clone(), vec![uuid.to_string()])?;
        let readback = (|| {
            let tracks = self.read_tracks_in(document.clone(), None, None, true)?;
            anyhow::ensure!(
                !tracks.iter().any(|track| track.uuid == uuid),
                "trace is still present"
            );
            Ok(())
        })();
        verify_after_write(
            "DeleteItems",
            &document,
            &format!("trace '{uuid}'"),
            readback,
        )?;
        Ok(Some(track))
    }

    /// Change one observed trace segment in place, keeping its KIID.
    ///
    /// The layer and net are checked against the board before anything is
    /// sent, and the update is one `UpdateItems` in one commit, so a refusal
    /// leaves the track as it was and a success is one undo step (#366).
    /// Fields `edit` does not name, such as the lock, are carried over from
    /// KiCad's own message.
    ///
    /// On commit KiCad gives each connected run of tracks, arcs and vias the
    /// net of the pads it reaches, or with none the net of one of its items,
    /// unless it reaches pads of two nets
    /// (`CN_CONNECTIVITY_ALGO::propagateConnections`,
    /// `pcbnew/connectivity/connectivity_algo.cpp`, KiCad 10.0.8). A segment
    /// moved onto another net's pad can so take its whole run onto that net.
    /// KiCad 10.0.8 propagates when it loads a board and on every commit, so
    /// before the edit each run already holds the net it would be given, and
    /// what the commit changes is the edit's doing. The nets of the board's
    /// tracks, arcs and vias are read inside the commit, before the update,
    /// and again after it; if KiCad stored the segment, or any other, on
    /// another net, the segment and every changed item are put back as they
    /// were in a second commit, unless one of them changed again first.
    pub fn modify_trace_segment_verified(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        uuid: &str,
        edit: &IpcTrackEdit<'_>,
    ) -> Result<IpcTraceModify> {
        let Some(mut track) = self.find_track_in(document.clone(), uuid)? else {
            return Ok(IpcTraceModify::NotFound);
        };
        let layer = crate::builders::try_layer_from_name(edit.layer)? as i32;
        let enabled = self.get_layers_in(document.clone())?;
        if !enabled.iter().any(|enabled| enabled.id == layer) {
            return Ok(IpcTraceModify::LayerNotOnBoard {
                copper: enabled
                    .into_iter()
                    .filter(|l| copperpour_sexp::layers::is_copper_name(&l.name))
                    .map(|l| l.name)
                    .collect(),
            });
        }
        let Some(net) = self
            .get_nets_in(document.clone())?
            .into_iter()
            .find(|net| net.name == edit.net_name)
        else {
            return Ok(IpcTraceModify::UnknownNet);
        };

        track.start = Some(crate::builders::vec2(edit.start.x, edit.start.y));
        track.end = Some(crate::builders::vec2(edit.end.x, edit.end.y));
        track.width = Some(crate::builders::distance(edit.width));
        track.layer = layer;
        track.net = Some(crate::builders::net(&net.name, net.netcode));
        let packed = crate::builders::pack_any(&track, "kiapi.board.types.Track");
        // Read inside the commit, so no other commit on this endpoint lands
        // between this read and the update.
        let mut before = std::collections::BTreeMap::new();
        self.run_commit("Modify trace", |client| {
            before = read_inside(client.net_holders_in(document.clone()))?;
            client.update_items_in(document.clone(), vec![packed])
        })?;

        let unproven = |reason: String| {
            Ok(IpcTraceModify::Unproven(format!(
                "trace segment '{uuid}' {reason}"
            )))
        };
        let after = match self.find_track_in(document.clone(), uuid) {
            Ok(Some(after)) => after,
            Ok(None) => return unproven("is no longer on the board".to_string()),
            Err(error) => return unproven(format!("could not be read back: {error:#}")),
        };
        let stored = after.net.as_ref().map_or("", |net| net.name.as_str());
        let mut as_sent = after.clone();
        as_sent.net.clone_from(&track.net);
        if !holds_edit(&as_sent, &track) {
            return unproven(format!("reads back as {after:?}, not as sent"));
        }
        let mut changes = Vec::new();
        if stored != edit.net_name {
            changes.push(IpcNetChange {
                uuid: uuid.to_string(),
                kind: "track",
                net: edit.net_name.to_string(),
                stored: stored.to_string(),
                written: Some(format!("trace segment '{uuid}'")),
            });
        }
        let now = match self.net_holders_in(document.clone()) {
            Ok(now) => now,
            Err(error) => {
                return unproven(format!(
                    "reads back as sent, but the nets of the board's copper could not be read \
                     back: {error:#}"
                ));
            }
        };
        changes.extend(renetted(&before, &now, Some(uuid)));
        if changes.is_empty() {
            return Ok(IpcTraceModify::Modified);
        }
        let moved: Vec<String> = changes.iter().map(IpcNetChange::describe).collect();
        let after = crate::builders::pack_any(&after, "kiapi.board.types.Track");
        self.restore_renetted(document, Wrote::Edited(uuid, &after), &before, changes)
            .map(|restored| match restored {
                Ok((changes, lost_teardrops)) => IpcTraceModify::NetChanged {
                    changes,
                    lost_teardrops,
                },
                Err(reason) => IpcTraceModify::Unproven(reason),
            })
            .map_err(|error| {
                error.context(IpcOutcomeUnknown {
                    command: "UpdateItems".into(),
                    reason: format!(
                        "KiCad committed the modify_trace update but stored copper on another \
                         net ({}), and putting it and trace segment '{uuid}' back could not be \
                         confirmed",
                        moved.join("; ")
                    ),
                })
            })
    }

    /// Every item [`RENETTABLE`] names on one exact open board, by KIID.
    fn net_holders_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
    ) -> Result<std::collections::BTreeMap<String, NetHolder>> {
        self.get_items_of_types_verified_in(document, &RENETTABLE)?
            .iter()
            .filter_map(|item| net_holder(item).transpose())
            .collect()
    }

    /// Undo what a commit `wrote` and put every other item in `changes` back
    /// as `before` holds it, in one commit. Inside that commit each is read
    /// again first: an edited item that no longer reads as it did, or another
    /// no longer on the net KiCad stored it on, was changed since, so the
    /// commit is dropped with nothing written and the reason is returned. Once
    /// written, an error unless a fresh read of the board shows no new item,
    /// the edited one as it was and every track, arc and via on the net
    /// `before` holds. Returns the changes and the vias that lost their
    /// teardrop settings.
    #[allow(clippy::type_complexity)]
    fn restore_renetted(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        wrote: Wrote<'_>,
        before: &std::collections::BTreeMap<String, NetHolder>,
        changes: Vec<IpcNetChange>,
    ) -> Result<std::result::Result<(Vec<IpcNetChange>, Vec<String>), String>> {
        let (created, edited) = match wrote {
            Wrote::Created(ids) => (ids, None),
            Wrote::Edited(uuid, after) => (&[][..], Some((uuid, after))),
        };
        let own = |change: &&IpcNetChange| edited.is_some_and(|(uuid, _)| change.uuid == uuid);
        let mut ids: Vec<String> = edited.iter().map(|(uuid, _)| uuid.to_string()).collect();
        ids.extend(changes.iter().filter(|c| !own(c)).map(|c| c.uuid.clone()));
        let items: Vec<prost_types::Any> = ids
            .iter()
            .filter_map(|id| before.get(id))
            .map(|had| had.message.clone())
            .collect();
        let mut changed_since = Vec::new();
        let mut lost_teardrops = Vec::new();
        // A commit whose outcome is unknown stays unresolved and blocks the
        // next write, whatever a read shows, so it is never reported as done.
        let put_back = self.run_commit("Undo: copper KiCad moved to another net", |client| {
            let held: std::collections::BTreeMap<String, NetHolder> =
                read_inside(client.get_items_by_id_in(document.clone(), &ids))?
                    .iter()
                    .filter_map(|item| net_holder(item).transpose())
                    .collect::<Result<_>>()?;
            if let Some((uuid, after)) = edited
                && !held
                    .get(uuid)
                    .is_some_and(|held| reads_as(&held.message, after))
            {
                let kind = before.get(uuid).map_or("item", |had| had.kind);
                changed_since.push(format!("{kind} '{uuid}'"));
            }
            changed_since.extend(
                changes
                    .iter()
                    .filter(|change| {
                        !own(change)
                            && !held
                                .get(&change.uuid)
                                .is_some_and(|held| held.net == change.stored)
                    })
                    .map(|change| format!("{} '{}'", change.kind, change.uuid)),
            );
            anyhow::ensure!(
                changed_since.is_empty(),
                "copper changed before it could be put back"
            );
            client.delete_items_in(document.clone(), created.to_vec())?;
            lost_teardrops = client.put_back_items_in(document.clone(), items)?;
            Ok(())
        });
        if let Err(error) = put_back {
            if changed_since.is_empty() || error.downcast_ref::<IpcOutcomeUnknown>().is_some() {
                return Err(error);
            }
            let moved: Vec<String> = changes.iter().map(IpcNetChange::describe).collect();
            return Ok(Err(format!(
                "it stored copper on another net ({}), and before that could be put back {} \
                 changed again; nothing was put back",
                moved.join("; "),
                changed_since.join(", ")
            )));
        }
        let back = self
            .net_holders_in(document)
            .context("the board's copper could not be read back")?;
        if let Some((uuid, _)) = edited {
            anyhow::ensure!(
                back.get(uuid)
                    .zip(before.get(uuid))
                    .is_some_and(|(held, had)| reads_as(&held.message, &had.message)),
                "the edited item does not read back as it was"
            );
        }
        anyhow::ensure!(
            !created.iter().any(|id| back.contains_key(id)),
            "a new item is still on the board"
        );
        let astray: Vec<&str> = before
            .iter()
            .filter(|(id, had)| !back.get(*id).is_some_and(|held| held.net == had.net))
            .map(|(id, _)| id.as_str())
            .collect();
        anyhow::ensure!(
            astray.is_empty(),
            "these do not read back on their nets: {}",
            astray.join(", ")
        );
        Ok(Ok((changes, lost_teardrops)))
    }

    /// The straight track carrying `uuid` on one exact open board, as KiCad's
    /// message. `GetItemsById` takes any item's KIID, so the type is checked.
    fn find_track_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        uuid: &str,
    ) -> Result<Option<kiapi::board::types::Track>> {
        for item in self.get_items_by_id_in(document, &[uuid.to_string()])? {
            if !crate::builders::any_is(&item, "kiapi.board.types.Track") {
                continue;
            }
            let track = kiapi::board::types::Track::decode(item.value.as_slice())
                .context("KiCad returned an unreadable track")?;
            if track.id.as_ref().map(|id| id.value.as_str()) == Some(uuid) {
                return Ok(Some(track));
            }
        }
        Ok(None)
    }

    /// Query tracks, optionally filtered by net and/or layer.
    pub fn get_tracks(
        &self,
        net_filter: Option<&str>,
        layer_filter: Option<&str>,
    ) -> Result<Vec<IpcTrack>> {
        self.get_tracks_in(self.get_board_document()?, net_filter, layer_filter)
    }

    /// As [`Self::get_tracks`], targeting one exact open document.
    pub fn get_tracks_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        net_filter: Option<&str>,
        layer_filter: Option<&str>,
    ) -> Result<Vec<IpcTrack>> {
        self.read_tracks_in(document, net_filter, layer_filter, false)
    }

    fn read_tracks_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        net_filter: Option<&str>,
        layer_filter: Option<&str>,
        strict: bool,
    ) -> Result<Vec<IpcTrack>> {
        let kind = kiapi::common::types::KiCadObjectType::KotPcbTrace;
        let items = if strict {
            self.read_item_inventory::<kiapi::board::types::Track>(
                &document,
                kind,
                "kiapi.board.types.Track",
                |track| track.id.as_ref(),
            )?
            .into_values()
            .collect()
        } else {
            self.get_items_in(document, kind)?
                .into_iter()
                .filter_map(|item| {
                    decode_as::<kiapi::board::types::Track>(&item, "kiapi.board.types.Track")
                })
                .collect::<Vec<_>>()
        };
        let mut tracks = Vec::new();
        for track in &items {
            let net_name = track.net.as_ref().map(|n| n.name.as_str()).unwrap_or("");
            let layer_name = layer_enum_to_name(track.layer);

            // Apply net filter
            if let Some(nf) = net_filter
                && net_name != nf
            {
                continue;
            }
            // Apply layer filter
            if let Some(lf) = layer_filter
                && layer_name != lf
            {
                continue;
            }

            let start = track.start.as_ref();
            let end = track.end.as_ref();
            let uuid = track
                .id
                .as_ref()
                .map(|id| id.value.clone())
                .unwrap_or_default();
            tracks.push(IpcTrack {
                uuid,
                net_name: net_name.to_string(),
                layer: layer_name.to_string(),
                width: track
                    .width
                    .as_ref()
                    .map(|w| crate::builders::nm_to_mm(w.value_nm))
                    .unwrap_or(0.25),
                start: IpcVector2 {
                    x: start
                        .map(|p| crate::builders::nm_to_mm(p.x_nm))
                        .unwrap_or(0.0),
                    y: start
                        .map(|p| crate::builders::nm_to_mm(p.y_nm))
                        .unwrap_or(0.0),
                },
                end: IpcVector2 {
                    x: end
                        .map(|p| crate::builders::nm_to_mm(p.x_nm))
                        .unwrap_or(0.0),
                    y: end
                        .map(|p| crate::builders::nm_to_mm(p.y_nm))
                        .unwrap_or(0.0),
                },
            });
        }
        Ok(tracks)
    }
    /// Every via on one exact open board, as KiCad holds it.
    pub fn get_vias_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
    ) -> Result<Vec<IpcVia>> {
        let items =
            self.get_items_in(document, kiapi::common::types::KiCadObjectType::KotPcbVia)?;
        items
            .iter()
            // Type-check before decoding, as `get_tracks_in` does: protobuf
            // decoding accepts compatible bytes under the wrong declared type.
            .filter(|item| crate::builders::any_is(item, "kiapi.board.types.Via"))
            .map(|item| {
                kiapi::board::types::Via::decode(item.value.as_slice())
                    .map(|via| ipc_via(&via))
                    .context("KiCad returned an unreadable via")
            })
            .collect()
    }

    /// The via carrying `uuid` on one exact open board, as KiCad's message.
    pub fn find_via_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        uuid: &str,
    ) -> Result<Option<kiapi::board::types::Via>> {
        Ok(self
            .read_item_inventory::<kiapi::board::types::Via>(
                &document,
                kiapi::common::types::KiCadObjectType::KotPcbVia,
                "kiapi.board.types.Via",
                |via| via.id.as_ref(),
            )?
            .remove(uuid))
    }

    /// Add a through via on `net_name` to an exact open board, as
    /// [`Self::create_copper_in`] does.
    pub fn add_via_verified_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        net_name: &str,
        x: f64,
        y: f64,
        drill: f64,
        pad_size: f64,
    ) -> Result<IpcCopperWrite<IpcVia>> {
        let net_code = self.resolve_net_code_in(document.clone(), net_name)?;
        let via = crate::builders::build_via(net_name, net_code, x, y, drill, pad_size);
        let item = crate::builders::pack_any(&via, "kiapi.board.types.Via");
        let held = match self.create_copper_in(document.clone(), "Add via", vec![item])? {
            IpcCopperWrite::Written(held) => held,
            IpcCopperWrite::NetChanged {
                changes,
                lost_teardrops,
            } => {
                return Ok(IpcCopperWrite::NetChanged {
                    changes,
                    lost_teardrops,
                });
            }
        };
        let read_back = || {
            let stored = held
                .first()
                .and_then(|item| {
                    decode_as::<kiapi::board::types::Via>(item, "kiapi.board.types.Via")
                })
                .context("readback lists the created via as another item")?;
            let uuid = ipc_via(&stored).uuid;
            anyhow::ensure!(stored.net.is_some(), "readback of '{uuid}' has no via net");
            anyhow::ensure!(
                stored.position == via.position,
                "readback of '{uuid}' has an unexpected via position"
            );
            Ok(IpcCopperWrite::Written(ipc_via(&stored)))
        };
        let target = format!("via at ({x}, {y})");
        verify_after_write("CreateItems", &document, &target, read_back())
    }

    /// Delete one observed via from the requested board.
    ///
    /// As [`Self::delete_trace_segment_verified`]: `DeleteItems` accepts any
    /// KIID, so the item is first proven to be a via on this board, and a
    /// second read proves it is gone. `None` means no via carries `uuid`, and
    /// nothing was sent.
    pub fn delete_via_verified(&self, requested: &Path, uuid: &str) -> Result<Option<IpcVia>> {
        let document = self.find_open_board(requested)?;
        let Some(via) = self
            .find_via_in(document.clone(), uuid)
            .map_err(delete_inventory_refusal)?
        else {
            return Ok(None);
        };
        self.check_generated_vias_in(&document, &[uuid.to_string()])?;
        self.delete_items_in(document.clone(), vec![uuid.to_string()])?;
        let readback = self.find_via_in(document.clone(), uuid).and_then(|held| {
            anyhow::ensure!(held.is_none(), "via is still present");
            Ok(())
        });
        verify_after_write("DeleteItems", &document, &format!("via '{uuid}'"), readback)?;
        Ok(Some(ipc_via(&via)))
    }

    /// Move one observed via to `(x, y)` on the requested board; `None` when
    /// it holds no such via. Returns the via as it was and as it is.
    ///
    /// Only the position changes; drill, size, layers and net are carried
    /// over from KiCad's own message. Where the via joins copper of another
    /// net KiCad moves one of them onto the other's net on commit; the via and
    /// what it moved are then put back, as
    /// [`Self::modify_trace_segment_verified`] does.
    pub fn move_via_verified(
        &self,
        requested: &Path,
        uuid: &str,
        x: f64,
        y: f64,
    ) -> Result<Option<IpcCopperWrite<(IpcVia, IpcVia)>>> {
        let document = self.find_open_board(requested)?;
        let Some(original) = self.find_via_in(document.clone(), uuid)? else {
            return Ok(None);
        };
        self.check_generated_vias_in(&document, &[uuid.to_string()])?;
        let mut moved = original.clone();
        moved.position = Some(crate::builders::vec2(x, y));
        let packed = crate::builders::pack_any(&moved, "kiapi.board.types.Via");
        let mut before = std::collections::BTreeMap::new();
        self.run_commit("Move via", |client| {
            before = read_inside(client.net_holders_in(document.clone()))?;
            client.update_items_in(document.clone(), vec![packed])
        })?;
        let readback = self.net_holders_in(document.clone()).and_then(|now| {
            let item = &now
                .get(uuid)
                .context("readback does not list the moved via")?
                .message;
            let via = decode_as::<kiapi::board::types::Via>(item, "kiapi.board.types.Via")
                .context("readback lists the moved via as another item")?;
            anyhow::ensure!(
                via.position == moved.position,
                "readback has an unexpected via position"
            );
            anyhow::ensure!(via.net.is_some(), "readback has no via net");
            Ok((ipc_via(&via), item.clone(), now))
        });
        let target = format!("via '{uuid}' toward ({x}, {y})");
        let (after, item, now) = verify_after_write("UpdateItems", &document, &target, readback)?;
        let original = ipc_via(&original);
        let mut changes = Vec::new();
        if after.net_name != original.net_name {
            changes.push(IpcNetChange {
                uuid: uuid.to_string(),
                kind: "via",
                net: original.net_name.clone(),
                stored: after.net_name.clone(),
                written: Some(format!("via '{uuid}' at ({x}, {y})")),
            });
        }
        changes.extend(renetted(&before, &now, Some(uuid)));
        if changes.iter().all(IpcNetChange::only_gained_a_net) {
            return Ok(Some(IpcCopperWrite::Written((original, after))));
        }
        self.undo_or_uncertain(
            document,
            "UpdateItems",
            Wrote::Edited(uuid, &item),
            &before,
            changes,
        )
        .map(Some)
    }

    /// Assign `net_name` to every pad numbered `pad_number` on one placed
    /// footprint; an empty name leaves the pads unconnected.
    ///
    /// On a KiCad 10 board without a schematic this is how the netlist is
    /// edited. KiCad resolves the net by name and creates it when the board
    /// has none of that name, which is the same rule copper items follow.
    /// Pads sharing a number are one pin to KiCad, so all of them move
    /// together. The whole footprint is sent back in one undo step and a
    /// fresh read-back is the only evidence of the result.
    pub fn set_pad_net_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        reference: &str,
        pad_number: &str,
        net_name: &str,
    ) -> Result<IpcPadNetOutcome> {
        let footprint = self.find_footprint_instance_in(document.clone(), reference)?;
        let kiid = footprint
            .id
            .as_ref()
            .map(|id| id.value.clone())
            .filter(|value| !value.is_empty())
            .ok_or_else(|| PreflightRefusal::missing_footprint_kiid(reference))?;
        let definition = footprint.definition.as_ref().ok_or_else(|| {
            PreflightRefusal::check_failed(format!("footprint '{reference}' carries no definition"))
        })?;
        let mut available = BTreeSet::new();
        let mut changes = Vec::new();
        for item in &definition.items {
            if !crate::builders::any_is(item, "kiapi.board.types.Pad") {
                continue;
            }
            let pad = kiapi::board::types::Pad::decode(item.value.as_slice()).map_err(|error| {
                PreflightRefusal::check_failed(format!(
                    "footprint '{reference}' has an unreadable pad: {error}"
                ))
            })?;
            available.insert(pad.number.clone());
            if pad.number != pad_number {
                continue;
            }
            let uuid = kiid_value(pad.id.clone());
            changes.push(IpcPadNetChange {
                uuid: (!uuid.is_empty()).then_some(uuid),
                number: pad.number.clone(),
                previous_net: pad
                    .net
                    .as_ref()
                    .map(|net| net.name.clone())
                    .unwrap_or_default(),
                net: net_name.to_string(),
            });
        }
        if changes.is_empty() {
            return Ok(IpcPadNetOutcome::NoSuchPad {
                available: available.into_iter().collect(),
            });
        }
        if changes.iter().all(|change| change.previous_net == net_name) {
            self.check_staged_read("Set pad net")?;
            return Ok(IpcPadNetOutcome::Applied {
                kiid,
                changes,
                changed: false,
            });
        }

        let mut previous_nets = std::collections::BTreeMap::new();
        for change in &changes {
            let Some(id) = &change.uuid else {
                return Ok(IpcPadNetOutcome::Stale {
                    reason: format!("pad '{pad_number}' of '{reference}' has no KIID"),
                });
            };
            if previous_nets
                .insert(id.as_str(), change.previous_net.as_str())
                .is_some()
            {
                return Ok(IpcPadNetOutcome::Stale {
                    reason: format!("pad {id} is listed more than once"),
                });
            }
        }
        let required = previous_nets.keys().map(|id| id.to_string()).collect();
        let update = self.update_footprint_pads_in(
            document,
            "Set pad net",
            std::slice::from_ref(&kiid),
            &required,
            Vec::new(),
            |_| Ok((Vec::new(), Vec::new())),
            |_, pad| {
                if pad.number != pad_number {
                    return Ok(false);
                }
                let id = kiid_value(pad.id.clone());
                let net = pad.net.as_ref().map_or("", |net| net.name.as_str());
                if previous_nets.remove(id.as_str()) != Some(net) {
                    return Err(FootprintEditTargetError {
                        reason: format!(
                            "pad '{pad_number}' of '{reference}' changed before the write"
                        ),
                    }
                    .into());
                }
                // KiCad resolves the net by name, not by its deprecated code.
                pad.net = Some(kiapi::board::types::Net {
                    code: None,
                    name: net_name.to_string(),
                });
                Ok(true)
            },
        );
        match update {
            Ok(footprint_pads::FootprintPadUpdate::Applied { .. }) => {}
            // Its pads changed between the two reads: nothing was sent.
            Ok(footprint_pads::FootprintPadUpdate::Unchanged) => {
                return Ok(IpcPadNetOutcome::Stale {
                    reason: format!("'{reference}' no longer has a pad numbered '{pad_number}'"),
                });
            }
            Ok(footprint_pads::FootprintPadUpdate::PreviousValues(error)) => {
                return Err(super::text_edit::readback_error(
                    error,
                    format!(
                        "KiCad rejected the pad-net update of '{reference}'; a fresh read confirmed \
                         the footprint is unchanged"
                    ),
                ));
            }
            Ok(footprint_pads::FootprintPadUpdate::Uncertain { mismatches, reason }) => {
                return Ok(IpcPadNetOutcome::Uncertain {
                    reason: if mismatches.is_empty() {
                        reason
                    } else {
                        format!("{reason}: {}", mismatches.join("; "))
                    },
                });
            }
            // Nothing was sent: a refusal, never "uncertain".
            Err(error) => {
                return match error.downcast_ref::<FootprintEditTargetError>() {
                    Some(stale) => Ok(IpcPadNetOutcome::Stale {
                        reason: stale.reason.clone(),
                    }),
                    None => Err(error),
                };
            }
        }
        // The shared readback verified the requested net on every required UUID.
        Ok(IpcPadNetOutcome::Applied {
            kiid,
            changes,
            changed: true,
        })
    }
}
