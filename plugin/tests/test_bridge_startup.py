"""The KiCad 10 SWIG bootstrap starts the bridge only when explicitly enabled."""

import importlib.util
import json
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

PLUGIN_DIR = Path(__file__).resolve().parents[1]


class BridgeStartupTests(unittest.TestCase):
    def test_settings_apply_when_the_plugin_is_loaded(self):
        for value in (None, False, True):
            with self.subTest(value=value), tempfile.TemporaryDirectory() as directory:
                path = Path(directory)
                bootstrap = path / "__init__.py"
                bootstrap.write_bytes((PLUGIN_DIR / "__init__.py").read_bytes())
                if value is not None:
                    (path / "settings.json").write_text(
                        json.dumps({"native_specctra_bridge": value}), encoding="utf-8"
                    )
                spec = importlib.util.spec_from_file_location("copperpour_bootstrap", bootstrap)
                module = importlib.util.module_from_spec(spec)
                bridge = Mock()
                with patch.dict(sys.modules, {
                    "pcbnew": Mock(), "wx": Mock(),
                    "copperpour_bootstrap.native_bridge": bridge,
                }), patch("atexit.register") as register:
                    spec.loader.exec_module(module)
                    register.assert_called_once_with(bridge.NativeSpecctraBridge.return_value.stop)
                self.assertEqual(bridge.NativeSpecctraBridge.return_value.start.call_count, int(value is True))
