#!/usr/bin/env bash
# Run the #[ignore]d live IPC tests, each against a fresh pcbnew on a fresh copy of its
# fixture, with a private seeded KiCad profile. CI runs it under Xvfb (e2e-kicad.yml);
# locally, give it a display of its own (for example a headless Weston).
#
# usage: scripts/live-ipc-tests.sh [name-regex]
#   DISPLAY           required; pcbnew needs a display
#   CARGO_TARGET_DIR  as for cargo (default: target)
#   LIVE_IPC_OUT      logs and board copies (default: $CARGO_TARGET_DIR/live-ipc)
#   PCBNEW            pcbnew executable (default: pcbnew on PATH)
#   KICAD_CLI         the kicad-cli beside it (default: kicad-cli on PATH)
#
# run/commands.txt in the output lists the IPC commands that Copperpour sent in the passing
# tests, for `cargo xtask kicad-matrix`: each with KiCad's status and the last tool called
# before it, or `test:` and the test's name if there was none.
#
# KiCad's IPC socket is /tmp/kicad/api*.sock. The script refuses to start while a
# process listens there, since that is a PCB Editor it does not own.
set -u
ONLY=${1:-.}
ROOT=$(cd "$(dirname "$0")/.." && pwd)
TARGET=${CARGO_TARGET_DIR:-$ROOT/target}
OUT=${LIVE_IPC_OUT:-$TARGET/live-ipc}
PCBNEW=${PCBNEW:-pcbnew}
FX=$ROOT/crates/copperpour-ipc/tests/fixtures
SOCK_DIR=/tmp/kicad

[ -n "${DISPLAY:-}" ] || { echo "DISPLAY is not set; pcbnew needs a display" >&2; exit 2; }
command -v "$PCBNEW" > /dev/null || { echo "pcbnew not found: $PCBNEW" >&2; exit 2; }
if command -v ss > /dev/null && ss -xlH 2>/dev/null | grep -q "$SOCK_DIR/api"; then
  echo "a process already listens on $SOCK_DIR/api*.sock; close that PCB Editor first" >&2
  exit 2
fi

# name | cargo args | fixture (a file in $FX, or a path from the repo root) |
#   extra (PRO: write a .kicad_pro, SHARED: shared-reference board)
TESTS="
editor_state_observation_reports_real_version_and_honest_capabilities|-p copperpour-ipc --test live_kicad_test|live_ipc.kicad_pcb|
kicad_reports_an_empty_sheet_path_for_a_board_only_footprint|-p copperpour-ipc --test live_kicad_test|live_ipc.kicad_pcb|
kicad_reports_the_same_reference_for_two_board_only_footprints|-p copperpour-ipc --test live_kicad_test|board_only_shared_reference.kicad_pcb|SHARED
moving_and_rotating_footprint_preserves_child_geometry|-p copperpour-ipc --test live_kicad_test|live_ipc.kicad_pcb|
adding_a_via_actually_creates_it_on_the_board|-p copperpour-ipc --test live_kicad_test|live_ipc.kicad_pcb|
verified_trace_delete_round_trips_through_live_kicad|-p copperpour-ipc --test live_kicad_test|live_ipc.kicad_pcb|
adding_a_zone_creates_it_on_the_live_board|-p copperpour-ipc --test live_kicad_test|live_ipc.kicad_pcb|
the_live_stackup_is_the_one_the_board_file_declares|-p copperpour-ipc --test live_kicad_test|four_layer_stackup_kicad10.kicad_pcb|
live_teardrop_test::native_teardrop_settings_reach_the_board_and_its_copper|-p copperpour-ipc --test integration|teardrops_kicad10.kicad_pcb|
tools::pcb_teardrops::tests::live_teardrop_tools_change_settings_and_copper|-p copperpour-tools-pcb --lib|teardrops_kicad10.kicad_pcb|
place_component_loads_real_library_geometry|-p copperpour --test live_kicad_tools|live_ipc.kicad_pcb|
add_mounting_hole_round_trips_through_live_kicad|-p copperpour --test live_kicad_tools|live_ipc.kicad_pcb|
import_svg_logo_keeps_holes_through_live_kicad|-p copperpour --test live_kicad_tools|live_ipc.kicad_pcb|
footprint_library_update_apply_then_dry_run_is_noop|-p copperpour --test live_kicad_tools|live_ipc.kicad_pcb|PRO
custom_padstack_places_and_refreshes_on_both_sides|-p copperpour --test live_kicad_tools|four_layer_stackup_kicad10.kicad_pcb|PRO
custom_padstack_shapes_place_and_refresh_on_both_sides|-p copperpour --test live_kicad_tools|four_layer_stackup_kicad10.kicad_pcb|PRO
schematic_sync_refuses_staging_past_the_coordinate_limit|-p copperpour --test live_kicad_tools|live_ipc.kicad_pcb|PRO
schematic_sync_leaves_copper_where_kicad_update_pcb_leaves_it|-p copperpour --test live_kicad_tools|crates/copperpour-core/tests/fixtures/pcb_sync_unused_net_kicad10/t1224b.kicad_pcb|PRO
flip_component_refuses_pads_kicad_would_renet_copper_under|-p copperpour --test live_kicad_tools|crates/copperpour-core/tests/fixtures/issue_261_flip.kicad_pcb|
repair_corrupted_back_side_footprint_preserves_back_layers_and_fields|-p copperpour --test live_kicad_tools|live_ipc.kicad_pcb|PRO
expand_copper_layers_keeps_content_and_survives_a_reload|-p copperpour --test live_kicad_tools|live_ipc.kicad_pcb|PRO
a_whole_routing_result_applies_and_undoes_as_one_step|-p copperpour --test live_kicad_tools|live_ipc.kicad_pcb|
a_board_routed_elsewhere_is_imported_and_undone_as_one_step|-p copperpour --test live_kicad_tools|live_ipc.kicad_pcb|PRO
set_routing_net_round_trips_through_live_kicad|-p copperpour --test live_kicad_tools|crates/copperpour-core/tests/fixtures/pcb_item_transform_kicad10/pcb_item_transform_kicad10.kicad_pcb|
real_kicad_open_documents_resolve_to_comparable_paths|-p copperpour --test live_kicad_tools|live_ipc.kicad_pcb|
board_extents_live_and_saved_agree_on_an_unedited_board|-p copperpour --test live_kicad_tools|live_ipc.kicad_pcb|
pcb_text_edits_round_trip_through_live_kicad|-p copperpour --test live_kicad_tools|live_ipc.kicad_pcb|
footprint_field_style_round_trips_through_live_kicad|-p copperpour --test live_kicad_tools|live_ipc.kicad_pcb|
footprint_field_layer_and_visibility_round_trip_through_live_kicad|-p copperpour --test live_kicad_tools|live_ipc.kicad_pcb|
tools::pcb_routing_delete::tests::live_routing_delete_and_restore|-p copperpour-tools-pcb --lib|teardrops_kicad10.kicad_pcb|
add_stackup_table_round_trips_through_live_kicad|-p copperpour --test live_kicad_tools|four_layer_stackup_kicad10.kicad_pcb|
tools::pcb_item_transform::tests::live_transform_block_and_benchmark|-p copperpour-tools-pcb --lib|crates/copperpour-core/tests/fixtures/pcb_item_transform_kicad10/pcb_item_transform_kicad10.kicad_pcb|
tools::pcb_item_transform::tests::live_transform_fixture_kinds_and_groups|-p copperpour-tools-pcb --lib|crates/copperpour-core/tests/fixtures/pcb_item_transform_kicad10/pcb_item_transform_kicad10.kicad_pcb|
tools::pcb_item_query::tests::live_queried_arcs_move_with_their_block|-p copperpour-tools-pcb --lib|crates/copperpour-core/tests/fixtures/pcb_item_transform_kicad10/pcb_item_transform_kicad10.kicad_pcb|
tools::pcb_item_query::tests::live_queried_zones_move_with_their_block|-p copperpour-tools-pcb --lib|crates/copperpour-core/tests/fixtures/pcb_item_transform_kicad10/pcb_item_transform_kicad10.kicad_pcb|
tools::pcb_item_query::tests::live_queried_texts_and_graphics_move_with_their_block|-p copperpour-tools-pcb --lib|crates/copperpour-core/tests/fixtures/pcb_item_transform_kicad10/pcb_item_transform_kicad10.kicad_pcb|
tools::pcb_item_query::tests::live_queried_group_moves_whole_by_its_uuid|-p copperpour-tools-pcb --lib|crates/copperpour-core/tests/fixtures/pcb_item_transform_kicad10/pcb_item_transform_kicad10.kicad_pcb|
"

rm -rf "$OUT"; mkdir -p "$OUT"
export CARGO_TARGET_DIR=$TARGET

# A private KiCad 10 profile, seeded as e2e_macos_open_board_live_kicad does: API server
# on, first-run and update prompts off, and KiCad's template footprint table so
# place_component resolves stock libraries.
CFG=$OUT/kicad-config
mkdir -p "$CFG/10.0"
cat > "$CFG/10.0/kicad_common.json" <<'JSON'
{
  "api": { "enable_server": true },
  "do_not_show_again": { "data_collection_prompt": true, "update_check_prompt": true },
  "session": { "remember_open_files": false }
}
JSON
cat > "$CFG/10.0/kicad.json" <<'JSON'
{ "system": { "first_run_shown": true, "check_for_kicad_updates": false } }
JSON
TEMPLATE=""
for d in /usr/share/kicad/template /usr/local/share/kicad/template; do
  [ -f "$d/fp-lib-table" ] && { TEMPLATE=$d; break; }
done
if [ -n "$TEMPLATE" ]; then
  cp "$TEMPLATE/fp-lib-table" "$CFG/10.0/fp-lib-table"
else
  printf '(fp_lib_table\n  (version 7)\n)\n' > "$CFG/10.0/fp-lib-table"
fi
printf '(sym_lib_table\n  (version 7)\n)\n' > "$CFG/10.0/sym-lib-table"
printf '(design_block_lib_table\n  (version 7)\n)\n' > "$CFG/10.0/design-block-lib-table"

# Build every test binary first, so no test spends its pcbnew's lifetime compiling.
echo "$TESTS" | cut -d'|' -f2 | sort -u | while read -r args; do
  [ -n "$args" ] || continue
  # shellcheck disable=SC2086
  cargo test --locked $args --no-run || exit 1
done || { echo "FAIL build"; exit 1; }

mkdir -p "$OUT/run"
echo "PCB Editor, KiCad $("${KICAD_CLI:-kicad-cli}" version | tail -n 1), $(uname -sm)," \
  "$(date -u +%F)" > "$OUT/run/commands.txt"
pass=0; fail=0; failed=""
while IFS='|' read -r name args fixture extra; do
  [ -n "$name" ] || continue
  echo "$name" | grep -Eq "$ONLY" || continue
  short=${name##*::}
  d=$OUT/run/$short; mkdir -p "$d"
  case $fixture in */*) cp "$ROOT/$fixture" "$d/" ;; *) cp "$FX/$fixture" "$d/" ;; esac
  board=$d/${fixture##*/}
  # A project file only where a test needs one (library refresh resolves fp-lib-table through it).
  [ "$extra" = PRO ] && printf '{"meta":{"filename":"%s","version":3}}\n' \
    "$(basename "${board%.kicad_pcb}").kicad_pro" > "${board%.kicad_pcb}.kicad_pro"
  rm -f "$SOCK_DIR"/api*.sock
  KICAD_CONFIG_HOME=$CFG "$PCBNEW" "$board" > "$d/pcbnew.log" 2>&1 < /dev/null &
  pid=$!
  sock=""
  for _ in $(seq 90); do
    sock=$(ls "$SOCK_DIR"/api*.sock 2>/dev/null | head -1)
    [ -n "$sock" ] && break
    kill -0 $pid 2>/dev/null || break
    sleep 1
  done
  if [ -z "$sock" ]; then
    command -v import > /dev/null && import -window root "$d/screen.png" 2>/dev/null
    echo "FAIL $short (no IPC socket; see $d/pcbnew.log)"
    fail=$((fail + 1)); failed="$failed $short"
    kill $pid 2>/dev/null; wait $pid 2>/dev/null
    continue
  fi
  sleep 5
  shared=""
  [ "$extra" = SHARED ] && shared="COPPERPOUR_LIVE_KICAD_SHARED_REFERENCE_BOARD=$board"
  # shellcheck disable=SC2086
  env KICAD_API_SOCKET="ipc://$sock" KICAD_CONFIG_HOME="$CFG" \
      COPPERPOUR_LIVE_KICAD_BOARD="$board" COPPERPOUR_LIVE_TEARDROP_BOARD="$board" \
      COPPERPOUR_LIVE_TRANSFORM_BOARD="$board" COPPERPOUR_LIVE_TRANSFORM_FIXTURE="$board" \
      COPPERPOUR_LIVE_ROUTING_BOARD="$board" $shared \
      RUST_LOG=copperpour_ipc=debug NO_COLOR=1 \
      timeout 600 cargo test --locked $args -- --ignored --exact "$name" --nocapture \
      > "$d/test.log" 2>&1 < /dev/null
  if grep -q 'test result: ok. 1 passed' "$d/test.log"; then
    echo "PASS $short"; pass=$((pass + 1))
    # ... IPC kiapi.common.commands.GetItems ← AS_OK
    awk -v by="test:$short" '
      $1 == "tool:" { by = $2 }
      { for (i = 1; i < NF - 1; i++) if ($i ~ /^kiapi\./ && $(i + 2) ~ /^AS_/) {
          sub(/.*\./, "", $i); sub(/:$/, "", $(i + 2)); print $i, $(i + 2), by } }
    ' "$d/test.log" | sort -u >> "$OUT/run/commands.txt"
  else
    command -v import > /dev/null && import -window root "$d/screen.png" 2>/dev/null
    echo "FAIL $short (see $d/test.log)"; grep -E 'panicked|assert' "$d/test.log" | head -5
    fail=$((fail + 1)); failed="$failed $short"
  fi
  kill $pid 2>/dev/null; sleep 2; kill -9 $pid 2>/dev/null; wait $pid 2>/dev/null
done <<< "$TESTS"

echo "live IPC: $pass passed, $fail failed"
if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
  { echo "### Live IPC tests"; echo; echo "$pass passed, $fail failed."
    for t in $failed; do echo "- FAIL \`$t\`"; done; } >> "$GITHUB_STEP_SUMMARY"
fi
[ $((pass + fail)) -gt 0 ] || { echo "no test matched '$ONLY'"; exit 1; }
[ $fail -eq 0 ]
