# Pad clearance and thermal relief footprints

Three footprints written by KiCad, used to check that `edit_footprint_pad`
writes a pad's own `clearance`, `thermal_bridge_width`, `thermal_gap` and
`thermal_bridge_angle` exactly as KiCad does
([#26](https://github.com/Copperpour/Copperpour/issues/26)).

## Provenance

KiCad 10.0.9's own footprint writer wrote them on Linux x86_64, through its
Python bindings (`pcbnew.PCB_IO_KICAD_SEXPR`): `FootprintLoad(library, name,
True)`, the setters named below, then `FootprintSave`. Nothing was edited by
hand. They end their lines with LF; both sources have CRLF.

| Fixture | Written from | Change made in KiCad | SHA-256 (first 16) |
|---|---|---|---|
| `pad_clearance_thermal_kicad10.kicad_mod` | `solder_margins_none_kicad10` | pad `9` (rect): `SetLocalClearance(0.3 mm)`, `SetLocalThermalSpokeWidthOverride(0.4 mm)`, `SetThermalGap(0.25 mm)`, `SetThermalSpokeAngleDegrees(45)`, `SetLocalZoneConnection(ZONE_CONNECTION_THERMAL)` | `6ceb426e259dc0e2` |
| `pad_clearance_thermal_zero_kicad10.kicad_mod` | `solder_margins_none_kicad10` | pad `9`: the same, with the three lengths and the angle 0 | `a071444b43d996c6` |
| `pad_thermal_angle_circle_kicad10.kicad_mod` | `pad_zone_connect_kicad10` | all three circle pads: `SetThermalSpokeAngleDegrees(90)` | `959b1147e82c918a` |

## What they show

- KiCad writes `(clearance …)`, `(zone_connect …)`, `(thermal_bridge_width …)`,
  `(thermal_bridge_angle …)` and `(thermal_gap …)` in that order, before the
  pad's `(uuid …)`. A length of 0 is written like any other.
- It leaves out the angle that is its default for the pad's shape.

## What KiCad 10.0.9 reads

Loading variants of pad `9` through the same bindings and reading them back
with `GetLocalClearance`, `GetLocalThermalSpokeWidthOverride`,
`GetLocalThermalGapOverride` and `GetThermalSpokeAngleDegrees` gave:

| Pad | Result |
|---|---|
| no angle; circle | 45° |
| no angle; custom with a circle anchor or no `options`, format 20211014 or older | 90° |
| no angle; the same custom pads, format 20211015 or later | 45° |
| no angle; rect, oval, roundrect, chamfered, trapezoid, or custom with a rect anchor | 90° |
| lengths of 0 in formats 20211014 to 20240201 | clearance inherited; width and gap 0 |
| lengths of 0 in formats 20240202 to 20260206 | all three 0 |
| `(thermal_width 0.4)` | a spoke width of 0.4 mm |
| negative lengths | kept as given, with no warning on load |
