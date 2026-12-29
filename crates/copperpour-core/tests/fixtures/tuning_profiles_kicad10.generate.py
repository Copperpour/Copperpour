"""Build the tuning_profiles_kicad10 fixture: a project KiCad itself has loaded and saved
with a tuning profile in it and a netclass naming it.

With KiCad 10's Python:

    python3 tuning_profiles_kicad10.generate.py <output directory>

The profile and class below are in the form `set_tuning_profile` and `create_netclass`
write. The script fails unless KiCad saves both back unchanged.
"""
import json
import os
import subprocess
import sys

import pcbnew

PROFILE = {
    "profile_name": "USB",
    "type": 1,
    "target_impedance": 90.0,
    "enable_time_domain_tuning": True,
    "layer_entries": [
        {
            "signal_layer": "F.Cu",
            "top_reference_layer": "UNDEFINED",
            "bottom_reference_layer": "B.Cu",
            "width": 100000,
            "diff_pair_gap": 150000,
            "delay": 7000000,
        }
    ],
    "via_prop_delay": 6500000,
    "via_overrides": [
        {
            "signal_layer_from": "F.Cu",
            "signal_layer_to": "B.Cu",
            "via_layer_from": "F.Cu",
            "via_layer_to": "B.Cu",
            "delay": 12500000,
        }
    ],
}

out = sys.argv[1]
board_path = os.path.join(out, "tuning_profiles_kicad10.kicad_pcb")
project_path = os.path.join(out, "tuning_profiles_kicad10.kicad_pro")

# A board and project of KiCad's own making to add the profile to.
board = pcbnew.NewBoard(board_path)
board.SetCopperLayerCount(2)
pcbnew.SaveBoard(board_path, board)

with open(project_path) as file:
    project = json.load(file)
project["tuning_profiles"]["tuning_profiles_impedance_geometric"] = [PROFILE]
classes = project["net_settings"]["classes"]
classes.append({"name": "Timed", "priority": 0, "tuning_profile": "USB"})
with open(project_path, "w") as file:
    json.dump(project, file, indent=2)

# In a process of its own: this one still holds the project as NewBoard made it.
subprocess.run(
    [
        sys.executable,
        "-c",
        "import pcbnew, sys; pcbnew.SaveBoard(sys.argv[1], pcbnew.LoadBoard(sys.argv[1]))",
        board_path,
    ],
    check=True,
)

with open(project_path) as file:
    saved = json.load(file)
profiles = saved["tuning_profiles"]["tuning_profiles_impedance_geometric"]
assert profiles == [PROFILE], profiles
named = {c["name"]: c["tuning_profile"] for c in saved["net_settings"]["classes"]}
assert named["Timed"] == "USB", named
print("KiCad", pcbnew.GetBuildVersion(), "kept the profile and the class's name for it")
