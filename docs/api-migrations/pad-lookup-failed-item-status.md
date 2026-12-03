### Live pad lookups classify a failed item inventory as a preflight refusal (patch release)

When KiCad reports a non-OK item status while reading the live footprint inventory,
`get_component_pads`, `get_pad_position`, and `route_pad_to_pad` now report
`recovery.cause: preflight_refusal` and `recovery.mutation_outcome: none`.
`recovery.evidence.reason` gives the diagnostic, and `recovery.evidence.status`
carries the KiCad status when it is recognized and specific. No tracks are created.

Confirm the requested board is open and address the reported status before retrying.
For a saved snapshot, the two read tools also accept `board_source: "saved"`.
