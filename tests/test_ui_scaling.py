"""Tests for HiDPI / 4K Windows UI scaling, manifest, and layout invariants."""

from __future__ import annotations

import os
import sys
import types
import unittest
import xml.etree.ElementTree as ET
from unittest import mock

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
import flash_banana as fb


PROJECT_ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def _has_tk_display() -> bool:
    """Return True if a Tk root window can be created in this environment."""
    try:
        root = fb.tk.Tk()
        root.withdraw()
        root.destroy()
        return True
    except Exception:
        return False


class ManifestTests(unittest.TestCase):
    """Verify the Windows PE manifest declares System DPI awareness cleanly."""

    def test_manifest_exists_and_declares_system_dpi_awareness(self):
        path = os.path.join(PROJECT_ROOT, "BananaLinuxFlasher.manifest")
        self.assertTrue(os.path.isfile(path), "Missing BananaLinuxFlasher.manifest")

        tree = ET.parse(path)
        root = tree.getroot()

        ns_2005 = "{http://schemas.microsoft.com/SMI/2005/WindowsSettings}"
        ns_2016 = "{http://schemas.microsoft.com/SMI/2016/WindowsSettings}"
        ns_v3 = "{urn:schemas-microsoft-com:asm.v3}"
        ns_v1 = "{urn:schemas-microsoft-com:asm.v1}"
        ns_compat = "{urn:schemas-microsoft-com:compatibility.v1}"

        dpi_aware = root.find(f".//{ns_2005}dpiAware")
        dpi_awareness = root.find(f".//{ns_2016}dpiAwareness")
        long_path = root.find(f".//{ns_2016}longPathAware")
        exec_level = root.find(f".//{ns_v3}requestedExecutionLevel")
        common_ctrls = root.find(f".//{ns_v1}dependentAssembly/{ns_v1}assemblyIdentity")
        supported_os = root.findall(f".//{ns_compat}supportedOS")

        self.assertIsNotNone(dpi_aware)
        self.assertEqual(dpi_aware.text.strip().lower(), "true")
        self.assertIsNotNone(dpi_awareness)
        self.assertEqual(dpi_awareness.text.strip(), "System")
        self.assertIsNotNone(long_path)
        self.assertEqual(long_path.text.strip().lower(), "true")
        self.assertIsNotNone(exec_level)
        self.assertEqual(exec_level.attrib.get("level"), "asInvoker")
        self.assertIsNotNone(common_ctrls)
        self.assertEqual(
            common_ctrls.attrib.get("name"),
            "Microsoft.Windows.Common-Controls",
        )
        self.assertGreaterEqual(len(supported_os), 5)

    def test_spec_wires_manifest(self):
        spec_path = os.path.join(PROJECT_ROOT, "BananaLinuxFlasher.spec")
        with open(spec_path, encoding="utf-8") as fh:
            text = fh.read()
        self.assertIn("BananaLinuxFlasher.manifest", text)
        self.assertIn("manifest=app_manifest", text)


class DpiAwarenessTests(unittest.TestCase):
    """Test Win32 DPI awareness opt-in and DPI / work-area detection."""

    def test_noop_on_non_windows(self):
        with mock.patch.object(fb, "IS_WINDOWS", False):
            self.assertFalse(fb.enable_windows_dpi_awareness())

    def test_windows_shcore_success_and_already_set(self):
        for hr in (0, -2147024891, 0x80070005):
            calls = []

            class FakeShcore:
                def SetProcessDpiAwareness(self, mode):
                    calls.append(mode)
                    return hr

            fake_ctypes = types.SimpleNamespace(
                windll=types.SimpleNamespace(shcore=FakeShcore())
            )
            with mock.patch.object(fb, "IS_WINDOWS", True), \
                 mock.patch.dict(sys.modules, {"ctypes": fake_ctypes}):
                self.assertTrue(fb.enable_windows_dpi_awareness())
                self.assertEqual(calls, [1])

    def test_windows_fallback_to_user32(self):
        called = []

        class FakeShcore:
            def SetProcessDpiAwareness(self, mode):
                raise OSError("missing")

        class FakeUser32:
            def SetProcessDPIAware(self):
                called.append(True)
                return 1

        fake_ctypes = types.SimpleNamespace(
            windll=types.SimpleNamespace(
                shcore=FakeShcore(),
                user32=FakeUser32(),
            )
        )
        with mock.patch.object(fb, "IS_WINDOWS", True), \
             mock.patch.dict(sys.modules, {"ctypes": fake_ctypes}):
            self.assertTrue(fb.enable_windows_dpi_awareness())
            self.assertEqual(called, [True])

    def test_detect_system_dpi_windows_uses_window_dpi(self):
        fake_root = types.SimpleNamespace(
            winfo_id=lambda: 12345,
            winfo_fpixels=lambda _: 96.0,
        )

        class FakeUser32:
            def GetDpiForWindow(self, hwnd):
                return 192 if hwnd == 12345 else 96

        fake_ctypes = types.SimpleNamespace(
            windll=types.SimpleNamespace(user32=FakeUser32())
        )
        with mock.patch.object(fb, "IS_WINDOWS", True), \
             mock.patch.dict(sys.modules, {"ctypes": fake_ctypes}):
            self.assertEqual(fb._detect_system_dpi(fake_root), 192.0)

    def test_detect_system_dpi_windows_falls_back_to_system_dpi(self):
        fake_root = types.SimpleNamespace(
            winfo_id=lambda: 12345,
            winfo_fpixels=lambda _: 96.0,
        )

        class FakeUser32:
            def GetDpiForWindow(self, hwnd):
                return 0

            def GetDpiForSystem(self):
                return 144

        fake_ctypes = types.SimpleNamespace(
            windll=types.SimpleNamespace(user32=FakeUser32())
        )
        with mock.patch.object(fb, "IS_WINDOWS", True), \
             mock.patch.dict(sys.modules, {"ctypes": fake_ctypes}):
            self.assertEqual(fb._detect_system_dpi(fake_root), 144.0)

    def test_get_work_area_windows_falls_back_to_screen_size(self):
        import ctypes as real_ctypes

        class FakeUser32:
            def SystemParametersInfoW(self, action, param, rect, flags):
                return 0

        fake_ctypes = types.SimpleNamespace(
            c_long=real_ctypes.c_long,
            windll=types.SimpleNamespace(user32=FakeUser32()),
        )
        fake_root = types.SimpleNamespace(
            winfo_screenwidth=lambda: 3840,
            winfo_screenheight=lambda: 2160,
        )
        with mock.patch.object(fb, "IS_WINDOWS", True), \
             mock.patch.dict(sys.modules, {"ctypes": fake_ctypes}):
            self.assertEqual(fb._get_work_area(fake_root), (3840, 2160))

    def test_detect_system_dpi_linux_uses_fpixels(self):
        fake_root = types.SimpleNamespace(winfo_fpixels=lambda _: 144.0)
        with mock.patch.object(fb, "IS_WINDOWS", False):
            self.assertEqual(fb._detect_system_dpi(fake_root), 144.0)

    def test_get_work_area_windows_reads_spi_getworkarea(self):
        import ctypes as real_ctypes

        class FakeUser32:
            def SystemParametersInfoW(self, action, param, rect, flags):
                if action == 0x0030:
                    rect[0], rect[1], rect[2], rect[3] = 0, 0, 3840, 2060
                    return 1
                return 0

        fake_ctypes = types.SimpleNamespace(
            c_long=real_ctypes.c_long,
            windll=types.SimpleNamespace(user32=FakeUser32()),
        )
        fake_root = types.SimpleNamespace(
            winfo_screenwidth=lambda: 3840,
            winfo_screenheight=lambda: 2160,
        )
        with mock.patch.object(fb, "IS_WINDOWS", True), \
             mock.patch.dict(sys.modules, {"ctypes": fake_ctypes}):
            self.assertEqual(fb._get_work_area(fake_root), (3840, 2060))


class ScaleAndGeometryMathTests(unittest.TestCase):
    """Pure math tests for scale factors and work-area clamping."""

    def test_96dpi_returns_exact_1x(self):
        self.assertEqual(fb.compute_ui_scale(96.0, 1920, 1080), 1.0)
        self.assertEqual(
            fb.compute_window_geometry(1.0, 1920, 1080),
            (860, 820, 780, 700),
        )

    def test_4k_150_200_225_scale_exact_and_fit(self):
        for pct in (150, 200, 225):
            dpi = 96.0 * pct / 100.0
            scale = fb.compute_ui_scale(dpi, 3840, 2070)
            self.assertAlmostEqual(scale, pct / 100.0, places=2)
            w, h, mw, mh = fb.compute_window_geometry(scale, 3840, 2070)
            self.assertLessEqual(w, 3840)
            self.assertLessEqual(h, 2070)
            self.assertLessEqual(mw, w)
            self.assertLessEqual(mh, h)

    def test_4k_250_caps_scale_so_window_fits_above_taskbar(self):
        scale = fb.compute_ui_scale(240.0, 3840, 2060)
        self.assertGreater(scale, 2.2)
        self.assertLess(scale, 2.5)
        w, h, mw, mh = fb.compute_window_geometry(scale, 3840, 2060)
        self.assertLessEqual(w, 3840)
        self.assertLessEqual(h, 2060)
        self.assertLessEqual(mw, w)
        self.assertLessEqual(mh, h)

    def test_1080p_150_caps_scale_to_avoid_vertical_overflow(self):
        scale = fb.compute_ui_scale(144.0, 1920, 1020)
        self.assertGreater(scale, 1.0)
        self.assertLess(scale, 1.5)
        w, h, mw, mh = fb.compute_window_geometry(scale, 1920, 1020)
        self.assertLessEqual(h, 1020)
        self.assertLessEqual(mh, h)

    def test_env_override_parsing_and_clamping(self):
        with mock.patch.dict(os.environ, {"BANANA_UI_SCALE": "2.0"}):
            self.assertEqual(fb._read_ui_scale_override(), 2.0)
        with mock.patch.dict(os.environ, {"BANANA_UI_SCALE": "bogus"}):
            self.assertIsNone(fb._read_ui_scale_override())
        with mock.patch.dict(os.environ, {"BANANA_UI_SCALE": "-1"}):
            self.assertIsNone(fb._read_ui_scale_override())
        self.assertEqual(fb.compute_ui_scale(96.0, 1920, 1080, override=0.1), 0.75)
        self.assertEqual(fb.compute_ui_scale(96.0, 1920, 1080, override=9.0), 3.0)

    def test_macos_font_uses_72dpi_logical_ratio(self):
        dummy = types.SimpleNamespace(_scale=1.0)
        with mock.patch.object(fb, "IS_MACOS", True):
            self.assertEqual(fb.BananaFlasherApp._font(dummy, "Helvetica", 10), ("Helvetica", -10))
        with mock.patch.object(fb, "IS_MACOS", False):
            self.assertEqual(fb.BananaFlasherApp._font(dummy, "Helvetica", 10), ("Helvetica", -13))


@unittest.skipUnless(_has_tk_display(), "No Tk display available")
class TkLayoutScalingTests(unittest.TestCase):
    """Real Tk layout and widget-scaling checks across 100%–250% DPI profiles."""

    PROFILES = (
        ("Linux 1080p 100%", 96.0, 1920, 1080),
        ("Win 1080p 150%", 144.0, 1920, 1020),
        ("Win 4K 150%", 144.0, 3840, 2100),
        ("Win 4K 200%", 192.0, 3840, 2080),
        ("Win 4K 225%", 216.0, 3840, 2070),
        ("Win 4K 250%", 240.0, 3840, 2060),
    )

    def _spawn_hidden_app(self, dpi: float, work_w: int, work_h: int):
        orig_init = fb.tk.Tk.__init__

        def hidden_init(app_self, *args, **kwargs):
            orig_init(app_self, *args, **kwargs)
            app_self.withdraw()

        with mock.patch.dict(os.environ, {"BANANA_UI_SCALE": ""}), \
             mock.patch.object(fb.tk.Tk, "__init__", hidden_init), \
             mock.patch.object(fb, "_detect_system_dpi", return_value=dpi), \
             mock.patch.object(fb, "_get_work_area", return_value=(work_w, work_h)), \
             mock.patch.object(fb, "list_devices", return_value=[]), \
             mock.patch.object(fb.BananaFlasherApp, "_query_release_async", lambda s: None), \
             mock.patch.object(fb.BananaFlasherApp, "_report_elevation_status", lambda s: None):
            app = fb.BananaFlasherApp()
            app.update_idletasks()
            return app

    def test_all_profiles_fit_without_clipping_and_scale_proportionally(self):
        metrics = {}
        for label, dpi, ww, wh in self.PROFILES:
            app = self._spawn_hidden_app(dpi, ww, wh)
            try:
                req_w, req_h = app.winfo_reqwidth(), app.winfo_reqheight()
                win_w, win_h, min_w, min_h = fb.compute_window_geometry(
                    app._scale, ww, wh, req_w, req_h
                )
                self.assertLessEqual(req_w, win_w, f"{label}: req_w overflow")
                self.assertLessEqual(req_h, win_h, f"{label}: req_h overflow")
                self.assertLessEqual(win_w, ww, f"{label}: exceeds work_w")
                self.assertLessEqual(win_h, wh, f"{label}: exceeds work_h")
                self.assertLessEqual(min_w, win_w)
                self.assertLessEqual(min_h, win_h)

                # PixelButton pad must prevent top/left hover-stroke clipping
                btn = app.start_btn
                self.assertGreaterEqual(
                    btn._pad,
                    abs(btn._hover_lift) + (btn._outline_w + 1) // 2,
                    f"{label}: PixelButton pad too small for hover stroke",
                )

                style = fb.ttk.Style(app)
                radio_ind = int(style.lookup("TRadiobutton", "indicatorsize"))
                prog_thick = int(style.lookup("Horizontal.TProgressbar", "thickness"))
                metrics[label] = {
                    "scale": app._scale,
                    "btn_w": btn.winfo_reqwidth(),
                    "btn_h": btn.winfo_reqheight(),
                    "sprite_w": app._sprite_image.width() if app._sprite_image else 0,
                    "radio_ind": radio_ind,
                    "prog_thick": prog_thick,
                }
            finally:
                app.destroy()

        # Verify monotonic scaling from 100% -> 4K 150% -> 4K 200% -> 4K 250%
        m100 = metrics["Linux 1080p 100%"]
        m150 = metrics["Win 4K 150%"]
        m200 = metrics["Win 4K 200%"]
        m250 = metrics["Win 4K 250%"]

        for key in ("btn_w", "btn_h", "radio_ind", "prog_thick"):
            self.assertLess(m100[key], m150[key], f"{key} did not grow 100->150%")
            self.assertLess(m150[key], m200[key], f"{key} did not grow 150->200%")
            self.assertLess(m200[key], m250[key], f"{key} did not grow 200->250%")

        self.assertEqual(m100["sprite_w"], 96)
        self.assertEqual(m200["sprite_w"], 192)


if __name__ == "__main__":
    unittest.main()
