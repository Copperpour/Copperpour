# `negative_zero_model.kicad_pcb` and `negative_zero_model.ipc.bin`

One stock `R_0603_1608Metric` footprint, R1, whose 3D model has the offset
`(xyz -0 0 0)`, and KiCad 11's `GetItems` answer for it. KiCad sends that `-0` as a
`double`, and decoding drops it like a zero, so it is no data from a newer KiCad. Used by
`unread_fields_test.rs` ([#1899](https://github.com/Copperpour/Copperpour/issues/1899)).
Stock boards hold such offsets: KiCad's `cm5_minima` and `openair-max` demos have them.

## The board

KiCad 10.0.9's `pcbnew` Python module loaded the footprint from the stock library, set
the model offset and saved the board:

```python
fp = pcbnew.FootprintLoad("/usr/share/kicad/footprints/Resistor_SMD.pretty", "R_0603_1608Metric")
fp.SetReference("R1")
fp.SetValue("10k")
fp.SetPosition(pcbnew.VECTOR2I(pcbnew.FromMM(100), pcbnew.FromMM(100)))
board.Add(fp)
fp.Models()[0].m_Offset = pcbnew.VECTOR3D(-0.0, 0.0, 0.0)
board.Save("negative_zero_model.kicad_pcb")
```

KiCad 11.0.0-rc1 then rewrote it:

```sh
kicad-cli pcb upgrade --force negative_zero_model.kicad_pcb
```

## The capture

KiCad 11.0.0-rc1, image `kicad/kicad:11.0.0-rc1`, with `kicad-cli api-server` holding a copy
of the board. The file is an encoded `kiapi.common.commands.GetItemsResponse` with the
footprint as KiCad sent it and no header. To write it again, with the copy open:

```sh
KICAD_API_SOCKET=<socket> COPPERPOUR_CAPTURE_IPC_FIXTURE=1 \
cargo test -p copperpour-ipc --test unread_fields_test -- --ignored kicad_11_edits
```

The test replaces and then removes the model of the open copy but does not save it.
