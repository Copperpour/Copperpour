"""Unit tests for the cross-platform KiCad IPC settings launcher."""

import importlib.util
import tempfile
import unittest
from pathlib import Path
from unittest import mock

_SPEC = importlib.util.spec_from_file_location(
    "settings_launcher", Path(__file__).resolve().parents[1] / "settings_launcher.py"
)
settings_launcher = importlib.util.module_from_spec(_SPEC)
_SPEC.loader.exec_module(settings_launcher)


class ResolveBinaryTests(unittest.TestCase):
    def test_prefers_dual_arch_binary_on_linux_x86_64_and_falls_back_to_single(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            single = root / "bin" / "copperpour"
            single.parent.mkdir(parents=True)
            single.write_bytes(b"single")

            with mock.patch.object(settings_launcher.sys, "platform", "linux"), \
                 mock.patch.object(settings_launcher.platform, "machine", return_value="x86_64"):
                self.assertEqual(settings_launcher.resolve_binary(root), single)

                merged = root / "bin-linux-x86_64" / "copperpour"
                merged.parent.mkdir(parents=True)
                merged.write_bytes(b"merged")
                self.assertEqual(settings_launcher.resolve_binary(root), merged)

    def test_prefers_dual_arch_binary_on_linux_aarch64_and_falls_back_to_single(self):
        for machine in ("aarch64", "arm64"):
            with self.subTest(machine=machine), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                single = root / "bin" / "copperpour"
                single.parent.mkdir(parents=True)
                single.write_bytes(b"single")

                with mock.patch.object(settings_launcher.sys, "platform", "linux"), \
                     mock.patch.object(settings_launcher.platform, "machine", return_value=machine):
                    self.assertEqual(settings_launcher.resolve_binary(root), single)

                    merged = root / "bin-linux-aarch64" / "copperpour"
                    merged.parent.mkdir(parents=True)
                    merged.write_bytes(b"merged")
                    self.assertEqual(settings_launcher.resolve_binary(root), merged)

    def test_prefers_legacy_multi_platform_binary_on_macos_and_falls_back_to_single(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            single = root / "bin" / "copperpour"
            single.parent.mkdir(parents=True)
            single.write_bytes(b"single")

            with mock.patch.object(settings_launcher.sys, "platform", "darwin"):
                self.assertEqual(settings_launcher.resolve_binary(root), single)

                merged = root / "bin-macos" / "copperpour"
                merged.parent.mkdir(parents=True)
                merged.write_bytes(b"merged")
                self.assertEqual(settings_launcher.resolve_binary(root), merged)

    def test_resolves_windows_exe(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            exe = root / "bin" / "copperpour.exe"
            exe.parent.mkdir(parents=True)
            exe.write_bytes(b"MZ")

            with mock.patch.object(settings_launcher.sys, "platform", "win32"):
                self.assertEqual(settings_launcher.resolve_binary(root), exe)

    def test_raises_when_binary_is_missing(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            with mock.patch.object(settings_launcher.sys, "platform", "linux"), \
                 mock.patch.object(settings_launcher.platform, "machine", return_value="x86_64"):
                with self.assertRaises(FileNotFoundError):
                    settings_launcher.resolve_binary(root)

    def test_windows_launch_passes_explicit_stdio_handles(self):
        fake_bin = Path("/fake/bin/copperpour.exe")
        fake_result = mock.Mock(returncode=0)
        with mock.patch.object(settings_launcher, "resolve_binary", return_value=fake_bin), \
             mock.patch.object(settings_launcher.sys, "platform", "win32"), \
             mock.patch.object(settings_launcher.subprocess, "run", return_value=fake_result) as run:
            self.assertEqual(settings_launcher.main(["--no-browser"]), 0)
        run.assert_called_once()
        _, kwargs = run.call_args
        self.assertIsNotNone(kwargs["stdin"])
        self.assertIsNotNone(kwargs["stdout"])
        self.assertIsNotNone(kwargs["stderr"])
        self.assertEqual(run.call_args.args[0], [str(fake_bin), "settings", "--no-browser"])

    def test_annotations_are_deferred_for_python_39(self):
        """KiCad 10 on macOS bundles Python 3.9, which lacks PEP 604 runtime unions."""
        for func in (settings_launcher.resolve_binary, settings_launcher.main):
            for name, annotation in func.__annotations__.items():
                self.assertIsInstance(
                    annotation,
                    str,
                    f"{func.__name__} annotation {name!r} was evaluated at runtime; "
                    "keep `from __future__ import annotations` for Python 3.9",
                )


if __name__ == "__main__":
    unittest.main()
