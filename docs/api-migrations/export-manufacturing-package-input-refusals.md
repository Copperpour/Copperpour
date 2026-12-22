### `export_manufacturing_package` refuses assembly without its input files and names the failed steps (minor release)

Issue #1571. `include_assembly` defaults to true, and an assembly package needs a
BOM. Without `schematic`, `export_manufacturing_package` used to export the other
files and then return a reportable `handler_error` for an incomplete package. It now
returns `invalid_argument` with `error.field` `schematic`. When the file that
`schematic` or `jlcpcb_cpl_corrections_path` names does not exist, an assembly
package now returns `file_not_found` with that path (`error.path`). None of these
refusals exports or writes anything or is reported as an issue.
`generate_jlcpcb_order_link` builds the same package, so an assembly order with a
missing input file returns the same `file_not_found` instead of `plan_blocked`.

A package left incomplete by a failed export still returns `handler_error` with its
files and warnings. Its `message` and `error.reason` now name the steps that failed,
for example `the package is incomplete (failed: drill_export): resolve its warnings
and export again`. The steps are `gerber_export`, `drill_export`, `position_export`,
`orientation_evidence`, `bom_export`, `hand_fitted_bom`, `bom_validation` and
`bom_cpl_mismatch`. Successful responses are unchanged.

Callers that want only Gerbers and drill files pass `include_assembly: false`; for
positions without a BOM, call `export_position_file`. Callers that compared
`message` with its earlier fixed text should branch on `complete` and `error.kind`.
