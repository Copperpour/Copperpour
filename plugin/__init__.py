"""KiCad 10 SWIG bootstrap for the optional native Specctra bridge."""

import atexit
import json
import sys
from pathlib import Path

import pcbnew
import wx

from .native_bridge import NativeSpecctraBridge

SETTINGS_PATH = Path(__file__).with_name("settings.json")
_native_bridge = NativeSpecctraBridge(pcbnew, wx)


def _start_native_bridge():
    """Read the opt-in once, when PCB Editor loads the plugin."""
    try:
        with SETTINGS_PATH.open(encoding="utf-8") as stream:
            settings = json.load(stream)
    except FileNotFoundError:
        return
    except (OSError, ValueError) as error:
        print(f"[Copperpour] Could not read settings: {error}", file=sys.stderr)
        return

    if isinstance(settings, dict) and settings.get("native_specctra_bridge") is True:
        try:
            _native_bridge.start()
        except Exception as error:
            print(f"[Copperpour] Native Specctra bridge failed to start: {error}", file=sys.stderr)


atexit.register(_native_bridge.stop)
_start_native_bridge()
