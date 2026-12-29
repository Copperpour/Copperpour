# Tuning profile fixture

`tuning_profiles_kicad10.kicad_pcb` and `.kicad_pro` were saved by KiCad 10.0.8's `pcbnew`
Python API, by `tuning_profiles_kicad10.generate.py`:

```sh
python3 tuning_profiles_kicad10.generate.py <output directory>
```

An empty 2-layer board, and a project with the differential tuning profile `USB` and a
netclass `Timed` that names it. The script writes both into the project in the form
`set_tuning_profile` and `create_netclass` use, a second KiCad process loads and saves the
project, and the script fails unless KiCad kept them.
