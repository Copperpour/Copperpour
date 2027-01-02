//! Board item queries and create/update/delete operations.

use super::*;
use std::collections::BTreeMap;

/// What one per-item result of `CreateItems` says: KiCad's status code, and
/// whether the item counts as created.
///
/// `created_items` is documented as the status of each item *to be* created:
/// a rejected item still occupies a result slot (with e.g.
/// `ISC_INVALID_DATA` and no item attached). Only `ISC_OK` counts, or a
/// status left at the protobuf default while an item came back, since proto3
/// cannot distinguish "unset" from an explicit `ISC_UNKNOWN`. (Outcome
/// semantics follow emolitor's PR #66.)
fn creation_outcome(
    result: &kiapi::common::commands::ItemCreationResult,
) -> (kiapi::common::commands::ItemStatusCode, bool) {
    use kiapi::common::commands::ItemStatusCode;
    let code = result
        .status
        .as_ref()
        .map(|status| status.code())
        .unwrap_or(ItemStatusCode::IscUnknown);
    let created = match code {
        ItemStatusCode::IscOk => true,
        // A defaulted status is only evidence of success when the created
        // item itself came back alongside it.
        ItemStatusCode::IscUnknown => result.item.is_some(),
        _ => false,
    };
    (code, created)
}

/// The IDs a short `DeleteItems` reply left unreported, sorted so the
/// rollback evidence a caller reads is deterministic: `expected_ids`
/// iterates in `HashSet` order, which varies between runs (#673).
fn sorted_unreported_kiids(kiids: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut kiids: Vec<String> = kiids.into_iter().collect();
    kiids.sort_unstable();
    kiids
}

/// One per-item answer of KiCad's `CreateItems`, in request order
/// ([`KiCadIpcClient::create_items_in_reporting`]).
#[derive(Debug, Clone, PartialEq)]
pub struct IpcItemCreation {
    /// KiCad's per-item status, by its protobuf name (`ISC_OK`,
    /// `ISC_INVALID_DATA`, …).
    pub status: String,
    /// KiCad's reason when it refused the item; empty otherwise.
    pub error_message: String,
    /// Whether KiCad created the item, by the rule of `creation_outcome`.
    pub created: bool,
    /// The item as KiCad created it, carrying the KIID it assigned. KiCad
    /// serializes it before the commit is pushed, so its other fields echo
    /// the request: the net in it is the one asked for, not necessarily the
    /// one KiCad stores (recorded on KiCad 10.0.8 for #95).
    pub item: Option<prost_types::Any>,
}

/// KiCad's refusal of a `GetItemsById` that resolves none of its IDs:
/// `AS_BAD_REQUEST` with this text, not an empty list (KiCad 10.0.8,
/// recorded for #95). [`KiCadIpcClient::get_items_by_id_in`] reads it as
/// "none of these items exist"; no other refusal is.
pub const GET_ITEMS_BY_ID_NONE_FOUND: &str = "none of the requested IDs were found or valid";

#[derive(Debug)]
pub(super) struct ItemStatusError {
    pub(super) code_name: Option<&'static str>,
    /// The refused request only reads items.
    pub(super) read: bool,
    message: String,
}

impl std::fmt::Display for ItemStatusError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for ItemStatusError {}

pub(super) fn ensure_item_request_ok(status: i32, operation: &str) -> Result<()> {
    use kiapi::common::types::ItemRequestStatus;
    match ItemRequestStatus::try_from(status) {
        Ok(ItemRequestStatus::IrsOk) => Ok(()),
        Ok(ItemRequestStatus::IrsUnknown) | Err(_) => Err(ItemStatusError {
            code_name: None,
            read: false,
            message: format!("KiCad {operation} request failed with IRS_UNKNOWN"),
        }
        .into()),
        Ok(status) => Err(ItemStatusError {
            code_name: Some(status.as_str_name()),
            read: false,
            message: format!(
                "KiCad {operation} request failed with {}",
                status.as_str_name()
            ),
        }
        .into()),
    }
}

/// As [`ensure_item_request_ok`], for a request that only reads items.
pub(super) fn ensure_item_read_ok(status: i32, operation: &str) -> Result<()> {
    ensure_item_request_ok(status, operation).map_err(|error| {
        match error.downcast::<ItemStatusError>() {
            Ok(status) => ItemStatusError {
                read: true,
                ..status
            }
            .into(),
            Err(error) => error,
        }
    })
}

impl KiCadIpcClient {
    /// Get all nets on the board.
    pub fn get_nets(&self) -> Result<Vec<IpcNet>> {
        self.get_nets_in(self.get_board_document()?)
    }

    /// As [`Self::get_nets`], targeting a specific open document.
    /// An explicit empty list is valid; an absent response is unavailable evidence.
    pub fn get_nets_in(&self, doc: kiapi::common::types::DocumentSpecifier) -> Result<Vec<IpcNet>> {
        let cmd = kiapi::board::commands::GetNets {
            board: Some(doc),
            netclass_filter: vec![],
        };
        let resp: kiapi::board::commands::NetsResponse = unpack_typed(
            self.send_command(&cmd, "kiapi.board.commands.GetNets")?,
            "GetNets",
            "kiapi.board.commands.NetsResponse",
        )?;
        Ok(resp
            .nets
            .iter()
            .map(|n| IpcNet {
                name: n.name.clone(),
                netcode: n.code.as_ref().map(|c| c.value).unwrap_or(0),
            })
            .collect())
    }

    /// Compatibility alias for [`Self::get_nets_in`], which also requires a response.
    pub fn get_nets_required_in(
        &self,
        doc: kiapi::common::types::DocumentSpecifier,
    ) -> Result<Vec<IpcNet>> {
        self.get_nets_in(doc)
    }

    /// Return the effective merged routing rules for every connected net in
    /// one open board.
    ///
    /// KiCad performs the class-priority merge. Copperpour preserves missing
    /// protobuf values as `None` so callers can fail closed.
    pub fn get_effective_routing_rules_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
    ) -> Result<IpcEffectiveRoutingRules> {
        let mut rules = IpcEffectiveRoutingRules::new();
        for (net, class) in self.get_effective_net_classes_in(document)? {
            rules.insert(net, routing_rules(&class));
        }
        Ok(rules)
    }

    /// The effective (merged) net class of each named net of `document`, as
    /// KiCad gives it.
    pub fn get_effective_net_classes_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
    ) -> Result<BTreeMap<String, kiapi::common::project::NetClass>> {
        let nets = self.get_nets_in(document)?;
        if nets.is_empty() {
            return Ok(BTreeMap::new());
        }
        let command = kiapi::board::commands::GetNetClassForNets {
            net: nets
                .iter()
                .map(|net| kiapi::board::types::Net {
                    code: Some(kiapi::board::types::NetCode { value: net.netcode }),
                    name: net.name.clone(),
                })
                .collect(),
        };
        let mut response = unpack_required::<kiapi::board::commands::NetClassForNetsResponse>(
            self.send_command(&command, "kiapi.board.commands.GetNetClassForNets")?,
            "GetNetClassForNets",
        )?;

        let mut classes = BTreeMap::new();
        for net in nets.into_iter().filter(|net| !net.name.is_empty()) {
            let class = response.classes.remove(&net.name).with_context(|| {
                format!(
                    "KiCad returned no effective netclass for net '{}'",
                    net.name
                )
            })?;
            classes.insert(net.name, class);
        }
        Ok(classes)
    }

    /// The net classes of the project KiCad holds open, the Default first.
    pub fn get_net_classes(&self) -> Result<Vec<kiapi::common::project::NetClass>> {
        let response = unpack_required::<kiapi::common::commands::NetClassesResponse>(
            self.send_command(
                &kiapi::common::commands::GetNetClasses { project: None },
                "kiapi.common.commands.GetNetClasses",
            )?,
            "GetNetClasses",
        )?;
        Ok(response.net_classes)
    }

    /// Merge `classes` by name into the net classes of the project KiCad
    /// holds open. A class KiCad lacks is added; one it has takes every value
    /// sent and keeps the rest, but its priority is always replaced. KiCad
    /// neither saves the project nor marks it modified.
    pub fn merge_net_classes(&self, classes: Vec<kiapi::common::project::NetClass>) -> Result<()> {
        let command = kiapi::common::commands::SetNetClasses {
            net_classes: classes,
            merge_mode: kiapi::common::types::MapMergeMode::MmmMerge as i32,
            project: None,
        };
        self.send_command(&command, "kiapi.common.commands.SetNetClasses")?;
        Ok(())
    }

    /// Get board items by type.
    pub fn get_items(
        &self,
        item_type: kiapi::common::types::KiCadObjectType,
    ) -> Result<Vec<prost_types::Any>> {
        self.get_items_in(self.get_board_document()?, item_type)
    }

    /// Read native item boxes for an exact document. Missing, duplicated or
    /// unexpected IDs are not geometry evidence (KiCad omits unresolved IDs).
    pub fn get_item_boxes_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        ids: &[String],
    ) -> Result<std::collections::BTreeMap<String, kiapi::common::types::Box2>> {
        let expected: std::collections::BTreeSet<_> = ids.iter().cloned().collect();
        anyhow::ensure!(
            expected.len() == ids.len(),
            "duplicate bounding-box request IDs"
        );
        if ids.is_empty() {
            return Ok(Default::default());
        }
        let command = kiapi::common::commands::GetBoundingBox {
            header: Some(header_for(document)),
            items: kiids(ids),
            mode: kiapi::common::commands::BoundingBoxMode::BbmItemOnly as i32,
        };
        let response = unpack_required::<kiapi::common::commands::GetBoundingBoxResponse>(
            self.send_command(&command, "kiapi.common.commands.GetBoundingBox")?,
            "GetBoundingBox",
        )?;
        anyhow::ensure!(
            response.items.len() == ids.len() && response.boxes.len() == ids.len(),
            "incomplete native bounding-box response"
        );
        let mut boxes = std::collections::BTreeMap::new();
        for (id, bounds) in response.items.into_iter().zip(response.boxes) {
            anyhow::ensure!(
                expected.contains(&id.value),
                "unexpected bounding-box ID {}",
                id.value
            );
            let size = bounds.size.as_ref().context("bounding box missing size")?;
            anyhow::ensure!(
                bounds.position.is_some() && size.x_nm >= 0 && size.y_nm >= 0,
                "invalid native bounding box"
            );
            anyhow::ensure!(
                boxes.insert(id.value, bounds).is_none(),
                "duplicate native bounding-box ID"
            );
        }
        Ok(boxes)
    }

    /// As [`Self::get_items`], targeting a specific open document.
    pub fn get_items_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        item_type: kiapi::common::types::KiCadObjectType,
    ) -> Result<Vec<prost_types::Any>> {
        self.get_items_of_types_in(document, &[item_type])
    }

    /// Fetch a complete typed item inventory. A missing or unrelated
    /// response is not evidence that the board has no items of this type.
    pub fn get_footprints_verified_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
    ) -> Result<Vec<prost_types::Any>> {
        let items = self.get_items_of_types_verified_in(
            document,
            &[kiapi::common::types::KiCadObjectType::KotPcbFootprint],
        )?;
        let mut seen = std::collections::BTreeSet::new();
        for item in &items {
            anyhow::ensure!(
                crate::builders::any_is(item, "kiapi.board.types.FootprintInstance"),
                "unexpected footprint inventory item type {}",
                item.type_url,
            );
            let footprint: kiapi::board::types::FootprintInstance = unpack_any(item)?;
            // A missing KIID is diagnosed by the caller when that item is
            // selected. Duplicate IDs make any read by ID ambiguous.
            if let Some(id) = footprint.id.filter(|id| !id.value.is_empty()) {
                anyhow::ensure!(
                    seen.insert(id.value.clone()),
                    "duplicate footprint KIID '{}'",
                    id.value
                );
            }
        }
        Ok(items)
    }

    /// As [`Self::get_items_in`], asking for several types at once.
    ///
    /// `GetItems.types` is repeated, and every `send_command` dials a fresh NNG
    /// socket, so one request for four types costs a quarter of what four
    /// requests do against a KiCad that may be mid-refill. Items come back in
    /// KiCad's own order, not grouped by type — callers dispatch on
    /// `type_url`.
    pub fn get_items_of_types_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        item_types: &[kiapi::common::types::KiCadObjectType],
    ) -> Result<Vec<prost_types::Any>> {
        let response_any = self.get_items_response_in(document, item_types)?;
        if let Some(any) = response_any {
            let resp: kiapi::common::commands::GetItemsResponse = unpack_any(&any)?;
            // Without this a failed request is indistinguishable from an empty
            // board, and one failure now zeroes every type in the batch.
            ensure_item_read_ok(resp.status, "item retrieval")?;
            Ok(resp.items)
        } else {
            Ok(vec![])
        }
    }

    /// As [`Self::get_items_of_types_in`], requiring KiCad's typed
    /// `GetItemsResponse`: a missing or unrelated reply is refused, not read as
    /// a board without such items, while a typed reply with no items is an
    /// empty list. A reply naming another board is refused.
    pub fn get_items_of_types_verified_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        item_types: &[kiapi::common::types::KiCadObjectType],
    ) -> Result<Vec<prost_types::Any>> {
        let reply = self.get_items_response_in(document.clone(), item_types)?;
        let response: kiapi::common::commands::GetItemsResponse =
            unpack_typed(reply, "GetItems", "kiapi.common.commands.GetItemsResponse")?;
        ensure_item_read_ok(response.status, "item retrieval")?;
        if let Some(observed) = response.header.and_then(|header| header.document) {
            anyhow::ensure!(
                observed == document
                    || matches!(
                        (board_document_path(&observed), board_document_path(&document)),
                        (Some(observed), Some(expected)) if observed == expected
                    ),
                "GetItems response names a different board"
            );
        }
        Ok(response.items)
    }

    pub(super) fn get_items_response_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        item_types: &[kiapi::common::types::KiCadObjectType],
    ) -> Result<Option<prost_types::Any>> {
        let cmd = kiapi::common::commands::GetItems {
            header: Some(header_for(document)),
            types: item_types.iter().map(|t| *t as i32).collect(),
        };
        self.send_command(&cmd, "kiapi.common.commands.GetItems")
    }

    /// The items of `item_types` copper-connected to the item `id`, as
    /// KiCad's connectivity holds them (`GetConnectedItems`, KiCad 10.0.1+):
    /// its whole copper cluster on its net, the item itself included when it
    /// is of a requested type.
    pub fn get_connected_items_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        id: &str,
        item_types: &[kiapi::common::types::KiCadObjectType],
    ) -> Result<Vec<prost_types::Any>> {
        let cmd = kiapi::board::commands::GetConnectedItems {
            header: Some(header_for(document)),
            items: vec![kiapi::common::types::Kiid {
                value: id.to_string(),
            }],
            types: item_types.iter().map(|t| *t as i32).collect(),
        };
        // No reply, or another message, is not an empty cluster.
        let response = unpack_typed::<kiapi::common::commands::GetItemsResponse>(
            self.send_command(&cmd, "kiapi.board.commands.GetConnectedItems")?,
            "GetConnectedItems",
            "kiapi.common.commands.GetItemsResponse",
        )?;
        ensure_item_read_ok(response.status, "connected item retrieval")?;
        Ok(response.items)
    }

    pub(super) fn read_item_inventory<M: Message + Default>(
        &self,
        document: &kiapi::common::types::DocumentSpecifier,
        kind: kiapi::common::types::KiCadObjectType,
        expected: &str,
        kiid: impl Fn(&M) -> Option<&kiapi::common::types::Kiid>,
    ) -> Result<std::collections::BTreeMap<String, M>> {
        Ok(self
            .read_item_inventory_in_order(document, kind, expected, kiid)?
            .into_iter()
            .collect())
    }

    /// Read typed items in KiCad's order, rejecting invalid or ambiguous replies.
    pub fn read_item_inventory_in_order<M: Message + Default>(
        &self,
        document: &kiapi::common::types::DocumentSpecifier,
        kind: kiapi::common::types::KiCadObjectType,
        expected: &str,
        kiid: impl Fn(&M) -> Option<&kiapi::common::types::Kiid>,
    ) -> Result<Vec<(String, M)>> {
        let items = self.get_items_of_types_verified_in(document.clone(), &[kind])?;
        let mut inventory = Vec::with_capacity(items.len());
        let mut ids = std::collections::BTreeSet::new();
        for item in items {
            anyhow::ensure!(
                crate::builders::any_is(&item, expected),
                "unexpected inventory item type {}",
                item.type_url
            );
            let item = unpack_any(&item)?;
            let id = kiid(&item)
                .map(|id| id.value.as_str())
                .filter(|id| !id.is_empty())
                .with_context(|| format!("{expected} has no readable KIID"))?;
            let id = id.to_owned();
            anyhow::ensure!(ids.insert(id.clone()), "duplicate KIID '{id}' in inventory");
            inventory.push((id, item));
        }
        Ok(inventory)
    }

    /// The items carrying `ids` on one exact open board, as KiCad holds
    /// them, through `GetItemsById`.
    ///
    /// KiCad leaves out an ID it cannot resolve. When it resolves none of
    /// them it refuses the request instead of answering with an empty list
    /// ([`GET_ITEMS_BY_ID_NONE_FOUND`]); that one answer is returned as an
    /// empty list, because it is KiCad saying none of these items exist.
    /// Every other refusal stays an error: a read that failed says nothing
    /// about whether the items are there. An empty `ids` sends nothing.
    /// Callers check the returned items against what they asked for. A reply
    /// whose header names another board is refused.
    pub fn get_items_by_id_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        ids: &[String],
    ) -> Result<Vec<prost_types::Any>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let cmd = kiapi::common::commands::GetItemsById {
            header: Some(header_for(document.clone())),
            items: kiids(ids),
        };
        let response = match self.send_command(&cmd, "kiapi.common.commands.GetItemsById") {
            Ok(response) => response,
            Err(error)
                if ApiStatusError::from_error(&error).is_some_and(|status| {
                    status.code == kiapi::common::ApiStatusCode::AsBadRequest as i32
                        && status.message == GET_ITEMS_BY_ID_NONE_FOUND
                }) =>
            {
                return Ok(Vec::new());
            }
            Err(error) => return Err(error),
        };
        let response =
            unpack_required::<kiapi::common::commands::GetItemsResponse>(response, "GetItemsById")?;
        ensure_item_read_ok(response.status, "item lookup")?;
        if let Some(observed) = response.header.and_then(|header| header.document) {
            anyhow::ensure!(
                observed == document
                    || matches!(
                        (board_document_path(&observed), board_document_path(&document)),
                        (Some(observed), Some(expected)) if observed == expected
                    ),
                "GetItemsById response names a different board"
            );
        }
        Ok(response.items)
    }
    /// Create items on the board.
    ///
    /// `created_items` is documented as the status of each item *to be*
    /// created: a rejected item still occupies a result slot (with e.g.
    /// `ISC_INVALID_DATA` and no item attached), so counting the vector's
    /// length would report phantom successes. Only results whose status is
    /// `ISC_OK` — or whose status was left at the protobuf default while an
    /// item came back, since proto3 cannot distinguish "unset" from an
    /// explicit `ISC_UNKNOWN` — count as created; anything else fails with
    /// KiCad's own per-item reasons. (Outcome semantics follow emolitor's
    /// PR #66.)
    pub fn create_items(&self, items: Vec<prost_types::Any>) -> Result<()> {
        self.create_items_in(self.get_board_document()?, items)
    }

    /// As [`Self::create_items`], handing back the items KiCad actually
    /// created. Their `id` is the only place a caller can learn the KIID KiCad
    /// assigned, since the request carries none.
    pub fn create_items_returning(
        &self,
        items: Vec<prost_types::Any>,
    ) -> Result<Vec<prost_types::Any>> {
        self.create_items_in_returning(self.get_board_document()?, items)
    }

    /// As [`Self::create_items`], targeting a specific open document.
    pub fn create_items_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        items: Vec<prost_types::Any>,
    ) -> Result<()> {
        self.create_items_in_returning(document, items).map(|_| ())
    }

    /// The shared body of [`Self::create_items_in`], returning the created
    /// items rather than discarding them.
    pub fn create_items_in_returning(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        items: Vec<prost_types::Any>,
    ) -> Result<Vec<prost_types::Any>> {
        if items.is_empty() {
            return Ok(Vec::new());
        }
        let expected_count = items.len();
        let header = header_for(document);
        let cmd = kiapi::common::commands::CreateItems {
            header: Some(header),
            items,
            container: None,
        };
        let reply = self.send_command(&cmd, "kiapi.common.commands.CreateItems")?;
        // Decodable bytes alone are not evidence of a create refusal. Keep the
        // existing accept/refuse decision, but only attribute typed rows to this reply.
        let exact_type = reply.as_ref().is_some_and(|reply| {
            crate::builders::any_is(reply, "kiapi.common.commands.CreateItemsResponse")
        });
        let response =
            unpack_required::<kiapi::common::commands::CreateItemsResponse>(reply, "CreateItems")?;
        ensure_item_request_ok(response.status, "item creation")?;
        if response.created_items.is_empty() {
            // KiCad 10.0's observed behaviour for a request it ignores: an
            // IRS_OK response carrying no per-item results at all.
            anyhow::bail!(
                "KiCad created no items: the CreateItems response carried no items at all \
                 ({expected_count} requested)"
            );
        }
        let mut created = 0usize;
        let mut created_items = Vec::new();
        let mut rejections = Vec::new();
        let mut rejected_items = Vec::new();
        for (index, result) in response.created_items.iter().enumerate() {
            let (code, is_created) = creation_outcome(result);
            if is_created {
                created += 1;
                // An IscOk result may omit the echoed item. The create
                // acknowledgement still counts it; callers that verify the
                // assigned KIID must check the returned items separately.
                if let Some(item) = result.item.clone() {
                    created_items.push(item);
                }
            } else {
                if let Some(status) = result
                    .status
                    .as_ref()
                    .filter(|_| code != kiapi::common::commands::ItemStatusCode::IscUnknown)
                {
                    rejected_items.push(CreateItemRejection {
                        reply_index: index,
                        status: code,
                        error_message: status.error_message.clone(),
                    });
                }
                let message = result
                    .status
                    .as_ref()
                    .map(|status| status.error_message.as_str())
                    .filter(|message| !message.is_empty())
                    .unwrap_or("no error message");
                rejections.push(format!("item {index}: {} ({message})", code.as_str_name()));
            }
        }
        if created != expected_count {
            let diagnostic = format!(
                "KiCad created {created} of {expected_count} requested items{}{}",
                if rejections.is_empty() { "" } else { ": " },
                rejections.join("; ")
            );
            if !exact_type || rejected_items.is_empty() {
                anyhow::bail!(diagnostic);
            }
            return Err(ItemRejection::Create {
                requested_count: expected_count,
                reported_created_count: created,
                rejected_items,
                diagnostic,
            }
            .into());
        }
        Ok(created_items)
    }

    /// As [`Self::create_items_in_returning`], reporting what KiCad did with
    /// each item instead of failing when it refused some of them.
    ///
    /// KiCad answers `CreateItems` per item, in request order, and creates the
    /// items it accepts even when it refuses others, so a caller that must
    /// undo a partial batch needs the KIIDs of the ones it did create. The
    /// results come back one per requested item, in that order; a response
    /// that does not carry exactly one result per item cannot be matched to
    /// the request and is an error. Inside an explicit commit the created
    /// items are staged, not yet on the board.
    pub fn create_items_in_reporting(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        items: Vec<prost_types::Any>,
    ) -> Result<Vec<IpcItemCreation>> {
        if items.is_empty() {
            return Ok(Vec::new());
        }
        let expected_count = items.len();
        let cmd = kiapi::common::commands::CreateItems {
            header: Some(header_for(document)),
            items,
            container: None,
        };
        let response = unpack_required::<kiapi::common::commands::CreateItemsResponse>(
            self.send_command(&cmd, "kiapi.common.commands.CreateItems")?,
            "CreateItems",
        )?;
        ensure_item_request_ok(response.status, "item creation")?;
        if response.created_items.len() != expected_count {
            anyhow::bail!(
                "KiCad answered {} per-item results for {expected_count} requested items, so \
                 its answer cannot be matched to the request",
                response.created_items.len()
            );
        }
        Ok(response
            .created_items
            .into_iter()
            .map(|result| {
                let (code, created) = creation_outcome(&result);
                IpcItemCreation {
                    status: code.as_str_name().to_string(),
                    error_message: result
                        .status
                        .map(|status| status.error_message)
                        .unwrap_or_default(),
                    created,
                    item: result.item,
                }
            })
            .collect())
    }

    /// Update existing items by KIID. Generic wrapper mirroring create_items/delete_items;
    /// each `Any` must be a fully-formed board item with an existing `id` populated.
    pub fn update_items(&self, items: Vec<prost_types::Any>) -> Result<()> {
        self.update_items_in(self.get_board_document()?, items)
    }

    /// As [`Self::update_items`], targeting a specific open document.
    ///
    /// A footprint or a board-level graphic among `items` goes out with each
    /// outline whose last point repeats its first marked open
    /// ([`keep_repeated_closing_points`]), so a move, rotation or any other
    /// update that resends a whole footprint or polygon keeps the points it did
    /// not edit (#1326, #1362).
    ///
    /// Data from a newer KiCad that decoding an item dropped is put back, or
    /// the update is refused with a [`PreflightRefusal`] before it is sent
    /// (#1899). Read the items through this client, not another one: it
    /// compares them with what it read. So is an update that would erase the
    /// teardrop settings of a via on KiCad before 10.0.7 (#2111). The other
    /// settings it resets there are noted ([`Self::take_settings_reset`]).
    pub fn update_items_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        items: Vec<prost_types::Any>,
    ) -> Result<()> {
        self.check_via_teardrops_in(&document, &items)?;
        let reset = self.settings_reset_in(&document, &items);
        let in_commit = self.commit_open.load(std::sync::atomic::Ordering::SeqCst);
        let sent = self.send_update_in(document, items);
        // A failed update may stand if its answer was lost, or in a commit
        // until KiCad confirms the drop (`run_commit_with_reply_policy`).
        if sent
            .as_ref()
            .err()
            .is_none_or(|error| in_commit || error.is::<IpcOutcomeUnknown>())
        {
            self.settings_reset().merge(reset);
        }
        sent
    }

    pub(super) fn send_update_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        mut items: Vec<prost_types::Any>,
    ) -> Result<()> {
        if items.is_empty() {
            return Ok(());
        }
        keep_repeated_closing_points(&mut items);
        self.keep_unread_fields_in(&mut items)?;
        let expected_count = items.len();
        let header = header_for(document);
        let cmd = kiapi::common::commands::UpdateItems {
            header: Some(header),
            items,
        };
        let response = unpack_required::<kiapi::common::commands::UpdateItemsResponse>(
            self.send_command(&cmd, "kiapi.common.commands.UpdateItems")?,
            "UpdateItems",
        )?;
        ensure_item_request_ok(response.status, "item update")?;
        if response.updated_items.len() != expected_count {
            anyhow::bail!(
                "KiCad returned {} update results for {} requested items",
                response.updated_items.len(),
                expected_count
            );
        }
        for result in response.updated_items {
            let Some(status) = result.status else {
                anyhow::bail!("KiCad returned an update result without item status");
            };
            use kiapi::common::commands::ItemStatusCode;
            match ItemStatusCode::try_from(status.code) {
                Ok(ItemStatusCode::IscOk) => {}
                Ok(ItemStatusCode::IscUnknown) | Err(_) => {
                    anyhow::bail!(
                        "KiCad item update failed: {} (ISC_UNKNOWN)",
                        status.error_message
                    );
                }
                Ok(code) => {
                    return Err(ItemStatusError {
                        code_name: Some(code.as_str_name()),
                        read: false,
                        message: format!(
                            "KiCad item update failed: {} ({})",
                            status.error_message,
                            code.as_str_name()
                        ),
                    }
                    .into());
                }
            }
        }
        Ok(())
    }

    /// Delete items by KIID.
    pub fn delete_items(&self, ids: Vec<String>) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        self.delete_items_in(self.get_board_document()?, ids)
    }

    /// As [`Self::delete_items`], targeting a specific open document — so a
    /// path-bearing request deletes from the board it names, not from whichever
    /// board KiCad lists first.
    pub fn delete_items_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        ids: Vec<String>,
    ) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let expected_count = ids.len();
        let mut expected_ids = ids
            .iter()
            .cloned()
            .collect::<std::collections::HashSet<_>>();
        if expected_ids.len() != expected_count {
            anyhow::bail!("delete request contains duplicate item identifiers");
        }
        let header = header_for(document);
        let cmd = kiapi::common::commands::DeleteItems {
            header: Some(header),
            item_ids: kiids(&ids),
        };
        let reply = self.send_command(&cmd, "kiapi.common.commands.DeleteItems")?;
        // As for CreateItems, the type only gates how we report an existing failure.
        let exact_type = reply.as_ref().is_some_and(|reply| {
            crate::builders::any_is(reply, "kiapi.common.commands.DeleteItemsResponse")
        });
        let response =
            unpack_required::<kiapi::common::commands::DeleteItemsResponse>(reply, "DeleteItems")?;
        ensure_item_request_ok(response.status, "item deletion")?;
        // KiCad before 10.0.7 builds per-item results in
        // API_HANDLER_EDITOR::handleDeleteItems and then never attaches them
        // to the response, so `deleted_items` comes back empty on every
        // successful delete. Treating that as failure made delete_component
        // report "0 deletion results" for deletions that had in fact happened
        // (#116). An empty list carries no information either way, so callers
        // that need certainty verify the item is gone. KiCad 10.0.7 and later
        // return one result per requested item (KiCad 77e2d53da2;
        // common/api/api_handler_editor.cpp at 10.0.8), and a non-empty list
        // is validated strictly below.
        if response.deleted_items.is_empty() {
            return Ok(());
        }
        let mut first_failure = (response.deleted_items.len() != expected_count).then(|| {
            format!(
                "KiCad returned {} deletion results for {} requested items",
                response.deleted_items.len(),
                expected_count
            )
        });
        use kiapi::common::commands::ItemDeletionStatus;
        let mut rejected_items = Vec::new();
        let mut reported_deleted_kiids = Vec::new();
        let mut unclassified_kiids = Vec::new();
        for result in response.deleted_items {
            let status = result.status();
            let Some(id) = result.id.map(|id| id.value) else {
                first_failure.get_or_insert_with(|| {
                    "KiCad returned a deletion result without an item identifier".into()
                });
                continue;
            };
            if !expected_ids.remove(&id) {
                first_failure.get_or_insert_with(|| {
                    format!("KiCad returned a deletion result for unexpected item '{id}'")
                });
                continue;
            }
            if status != ItemDeletionStatus::IdsOk {
                first_failure.get_or_insert_with(|| {
                    format!(
                        "KiCad failed to delete item '{id}': {}",
                        status.as_str_name()
                    )
                });
            }
            match status {
                ItemDeletionStatus::IdsOk => reported_deleted_kiids.push(id),
                ItemDeletionStatus::IdsUnknown => unclassified_kiids.push(id),
                _ => rejected_items.push(DeleteItemRejection { kiid: id, status }),
            }
        }
        if let Some(diagnostic) = first_failure {
            if !exact_type || rejected_items.is_empty() {
                anyhow::bail!(diagnostic);
            }
            return Err(ItemRejection::Delete {
                reported_deleted_kiids,
                rejected_items,
                unclassified_kiids,
                unreported_kiids: sorted_unreported_kiids(expected_ids),
                diagnostic,
            }
            .into());
        }
        Ok(())
    }
    /// Resolve a net name to its net code by querying GetNets.
    pub fn resolve_net_code(&self, net_name: &str) -> Result<i32> {
        self.resolve_net_code_in(self.get_board_document()?, net_name)
    }

    /// As [`Self::resolve_net_code`], targeting a specific open document.
    pub fn resolve_net_code_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        net_name: &str,
    ) -> Result<i32> {
        self.get_nets_in(document)?
            .iter()
            .find(|n| n.name == net_name)
            .map(|n| n.netcode)
            .ok_or_else(|| {
                PreflightRefusal::check_failed(format!("Net '{net_name}' not found on board"))
                    .into()
            })
    }
    /// Every item of an exact open board by KIID: each class of board item
    /// listed with `GetItems`, one class per request (#688), but for the
    /// classes `skip` names by response key, which a caller reads by their own
    /// messages (#653).
    ///
    /// A class KiCad declines to list (`AS_BAD_REQUEST`) is named in
    /// `unavailable` with KiCad's answer instead of vanishing from the read.
    /// KiCad 10.0.5 declines tables, points and generators; KiCad 10.0.7+ lists
    /// tables as `kiapi.board.types.Table` and points as
    /// `kiapi.board.types.ReferencePoint`, and still declines generators.
    /// Generators have no message in the bundled protocol yet, so a KiCad that
    /// lists them is reported too, with how many it listed. Any other failure
    /// still fails the read.
    ///
    /// KiCad 10.0.5 can list a KIID more than once (zones it generates on load
    /// share them). Each KIID is listed once, and the answer says how many
    /// were shared rather than failing the read.
    pub fn list_board_items_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        skip: &[&str],
    ) -> Result<IpcBoardItems> {
        use kiapi::board::types as board;
        use kiapi::common::types::KiCadObjectType as Kind;

        fn kiid<M: Message + Default>(
            item: &prost_types::Any,
            id: impl Fn(&M) -> Option<&kiapi::common::types::Kiid>,
        ) -> Result<String> {
            let message = M::decode(item.value.as_slice())
                .with_context(|| format!("KiCad sent an unreadable {}", item.type_url))?;
            id(&message)
                .map(|id| id.value.clone())
                .filter(|id| !id.is_empty())
                .with_context(|| format!("KiCad sent a {} without a KIID", item.type_url))
        }

        // (GetItems class, the message KiCad answers with, the response key)
        const CLASSES: [(Kind, &str, &str); 13] = [
            (
                Kind::KotPcbFootprint,
                "kiapi.board.types.FootprintInstance",
                "footprints",
            ),
            (
                Kind::KotPcbShape,
                "kiapi.board.types.BoardGraphicShape",
                "shapes",
            ),
            (Kind::KotPcbText, "kiapi.board.types.BoardText", "text"),
            (
                Kind::KotPcbTextbox,
                "kiapi.board.types.BoardTextBox",
                "text_boxes",
            ),
            (Kind::KotPcbTrace, "kiapi.board.types.Track", "tracks"),
            (Kind::KotPcbArc, "kiapi.board.types.Arc", "arcs"),
            (Kind::KotPcbVia, "kiapi.board.types.Via", "vias"),
            (Kind::KotPcbZone, "kiapi.board.types.Zone", "zones"),
            (
                Kind::KotPcbDimension,
                "kiapi.board.types.Dimension",
                "dimensions",
            ),
            (Kind::KotPcbBarcode, "kiapi.board.types.Barcode", "barcodes"),
            (
                Kind::KotPcbReferenceImage,
                "kiapi.board.types.ReferenceImage",
                "reference_images",
            ),
            (Kind::KotPcbTable, "kiapi.board.types.Table", "tables"),
            (
                Kind::KotPcbPoint,
                "kiapi.board.types.ReferencePoint",
                "points",
            ),
        ];

        // Classes the bundled protocol has no item message for. A generator's
        // own box can reach past anything listed above: on the Jetson demo,
        // 164 of 167 tuning patterns extend up to 3.99 mm beyond their member
        // tracks.
        const UNREADABLE: [(Kind, &str); 1] = [(Kind::KotPcbGenerator, "generators")];

        let mut ids = Vec::new();
        let mut seen = BTreeSet::new();
        let mut listed = std::collections::BTreeMap::new();
        let mut shared_kiid_count = 0;
        let mut unavailable = Vec::new();
        for (kind, message, key) in CLASSES {
            if skip.contains(&key) {
                continue;
            }
            let items = match self.list_class_in(document.clone(), kind, key)? {
                Listed::Items(items) => items,
                Listed::Refused(reason) => {
                    unavailable.push(IpcUnavailableItemClass {
                        class: key.to_string(),
                        reason,
                    });
                    continue;
                }
            };
            for item in &items {
                anyhow::ensure!(
                    crate::builders::any_is(item, message),
                    "KiCad answered a request for {key} with a {}",
                    item.type_url
                );
                let id = match kind {
                    Kind::KotPcbFootprint => {
                        kiid::<board::FootprintInstance>(item, |m| m.id.as_ref())
                    }
                    Kind::KotPcbShape => kiid::<board::BoardGraphicShape>(item, |m| m.id.as_ref()),
                    Kind::KotPcbText => kiid::<board::BoardText>(item, |m| m.id.as_ref()),
                    Kind::KotPcbTextbox => kiid::<board::BoardTextBox>(item, |m| m.id.as_ref()),
                    Kind::KotPcbTrace => kiid::<board::Track>(item, |m| m.id.as_ref()),
                    Kind::KotPcbArc => kiid::<board::Arc>(item, |m| m.id.as_ref()),
                    Kind::KotPcbVia => kiid::<board::Via>(item, |m| m.id.as_ref()),
                    Kind::KotPcbZone => kiid::<board::Zone>(item, |m| m.id.as_ref()),
                    Kind::KotPcbDimension => kiid::<board::Dimension>(item, |m| m.id.as_ref()),
                    Kind::KotPcbBarcode => kiid::<board::Barcode>(item, |m| m.id.as_ref()),
                    Kind::KotPcbReferenceImage => {
                        kiid::<board::ReferenceImage>(item, |m| m.id.as_ref())
                    }
                    Kind::KotPcbTable => kiid::<board::Table>(item, |m| m.id.as_ref()),
                    Kind::KotPcbPoint => kiid::<board::ReferencePoint>(item, |m| m.id.as_ref()),
                    _ => unreachable!("unhandled board bounds class {kind:?}"),
                }?;
                if seen.insert(id.clone()) {
                    ids.push((key.to_string(), id));
                } else {
                    shared_kiid_count += 1;
                }
            }
            if !items.is_empty() {
                listed.insert(key.to_string(), items.len());
            }
        }
        for (kind, key) in UNREADABLE {
            let reason = match self.list_class_in(document.clone(), kind, key)? {
                Listed::Refused(reason) => reason,
                Listed::Items(items) if items.is_empty() => continue,
                Listed::Items(items) => UnavailableReason::Undecodable {
                    listed_count: items.len(),
                },
            };
            unavailable.push(IpcUnavailableItemClass {
                class: key.to_string(),
                reason,
            });
        }
        Ok(IpcBoardItems {
            ids,
            listed,
            shared_kiid_count,
            unavailable,
        })
    }

    /// Measure every item of an exact open board (#688).
    ///
    /// KiCad answers `GetBoundingBox` only for the KIIDs a request names: an
    /// empty list returns no boxes on every board (measured on KiCad 10.0.5),
    /// which is how this read used to report an empty board for all of them.
    /// So every item but a point, which a board's extent does not count, is
    /// listed by [`Self::list_board_items_in`], and every KIID is measured in
    /// one `BBM_ITEM_ONLY` request through [`Self::get_item_boxes_in`], which
    /// requires exactly one box back for each.
    ///
    /// `BBM_ITEM_ONLY` leaves a footprint's text out of its box: board extents
    /// mean board geometry, and footprint text can sit tens of millimetres off
    /// a real board.
    pub fn get_board_bounds_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
    ) -> Result<IpcBoardBounds> {
        let listed = self.list_board_items_in(document.clone(), &["points"])?;
        let ids: Vec<String> = listed.ids.into_iter().map(|(_, id)| id).collect();
        let boxes = self.get_item_boxes_in(document, &ids)?;
        let mut extents: Option<IpcBoardExtents> = None;
        for bounds in boxes.values() {
            let (position, size) = (bounds.position.as_ref(), bounds.size.as_ref());
            let (Some(position), Some(size)) = (position, size) else {
                anyhow::bail!("KiCad returned a bounding box without a position or size");
            };
            let (x0, y0) = (
                crate::builders::nm_to_mm(position.x_nm),
                crate::builders::nm_to_mm(position.y_nm),
            );
            let (x1, y1) = (
                crate::builders::nm_to_mm(position.x_nm + size.x_nm),
                crate::builders::nm_to_mm(position.y_nm + size.y_nm),
            );
            extents = Some(match extents {
                None => IpcBoardExtents {
                    min: IpcVector2 { x: x0, y: y0 },
                    max: IpcVector2 { x: x1, y: y1 },
                },
                Some(e) => IpcBoardExtents {
                    min: IpcVector2 {
                        x: e.min.x.min(x0),
                        y: e.min.y.min(y0),
                    },
                    max: IpcVector2 {
                        x: e.max.x.max(x1),
                        y: e.max.y.max(y1),
                    },
                },
            });
        }
        Ok(IpcBoardBounds {
            extents,
            measured: listed.listed,
            shared_kiid_count: listed.shared_kiid_count,
            unavailable: listed.unavailable,
        })
    }

    /// List one class for [`Self::list_board_items_in`], separating KiCad's
    /// refusal of the class from a failure of the read.
    fn list_class_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        kind: kiapi::common::types::KiCadObjectType,
        key: &str,
    ) -> Result<Listed> {
        match self.get_items_of_types_in(document, &[kind]) {
            Ok(items) => Ok(Listed::Items(items)),
            Err(error) => match ApiStatusError::from_error(&error) {
                Some(status)
                    if status.code == kiapi::common::ApiStatusCode::AsBadRequest as i32 =>
                {
                    Ok(Listed::Refused(UnavailableReason::Refused {
                        status: status.code_name.clone(),
                        message: status.message.clone(),
                    }))
                }
                _ => Err(error.context(format!("KiCad did not list the board's {key}"))),
            },
        }
    }
}

/// The sizes a router needs of a net class; one KiCad leaves out or gives as
/// zero is `None`.
fn routing_rules(class: &kiapi::common::project::NetClass) -> IpcRoutingRules {
    let board = class.board.as_ref();
    let via_stack = board.and_then(|settings| settings.via_stack.as_ref());
    let via_diameter_mm = via_stack.and_then(|stack| {
        stack
            .copper_layers
            .iter()
            .filter_map(|layer| layer.size.as_ref())
            .map(|size| nm_to_mm(size.x_nm.max(size.y_nm)))
            .filter(|diameter| *diameter > 0.0)
            .reduce(f64::max)
    });
    let via_drill_mm = via_stack
        .and_then(|stack| stack.drill.as_ref())
        .and_then(|drill| drill.diameter.as_ref())
        .map(|diameter| nm_to_mm(diameter.x_nm.max(diameter.y_nm)))
        .filter(|diameter| *diameter > 0.0);
    let class_name = if class.name.is_empty() {
        class.constituents.join("+")
    } else {
        class.name.clone()
    };
    IpcRoutingRules {
        class_name,
        constituents: class.constituents.clone(),
        track_width_mm: board
            .and_then(|settings| settings.track_width.as_ref())
            .map(|distance| nm_to_mm(distance.value_nm))
            .filter(|value| *value > 0.0),
        clearance_mm: board
            .and_then(|settings| settings.clearance.as_ref())
            .map(|distance| nm_to_mm(distance.value_nm))
            .filter(|value| *value >= 0.0),
        via_diameter_mm,
        via_drill_mm,
    }
}

#[cfg(test)]
mod tests {
    use super::sorted_unreported_kiids;

    /// #673: the input arrives in a known, unsorted order, so dropping the
    /// sort in `sorted_unreported_kiids` fails this test on every run —
    /// unlike the mock-server test, whose `HashSet` order is random.
    #[test]
    fn unreported_kiids_are_sorted() {
        let sorted = sorted_unreported_kiids(
            ["omitted-z", "omitted-f", "omitted-c", "omitted-a"].map(String::from),
        );

        assert_eq!(sorted, ["omitted-a", "omitted-c", "omitted-f", "omitted-z"]);
    }
}
