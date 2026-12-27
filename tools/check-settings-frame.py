"""Windows regression check. Run with Python + Pillow and the path to the release exe."""
import ctypes as c
from ctypes import wintypes as w
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import time

from PIL import Image

user = c.windll.user32
user.SetProcessDPIAware()
exe = Path(sys.argv[1]).resolve(strict=True)


def window_for(process):
    found = []

    @c.WINFUNCTYPE(w.BOOL, w.HWND, w.LPARAM)
    def collect(handle, _):
        owner = w.DWORD()
        hwnd = w.HWND(handle)
        user.GetWindowThreadProcessId(hwnd, c.byref(owner))
        if owner.value == process.pid and user.IsWindowVisible(hwnd):
            title = c.create_unicode_buffer(256)
            user.GetWindowTextW(hwnd, title, len(title))
            if "PetalClip" in title.value:
                found.append(hwnd)
        return True

    for _ in range(60):
        user.EnumWindows(collect, 0)
        if found:
            return found[0]
        time.sleep(0.02)
    raise RuntimeError("Missing PetalClip test window")


def check(profile, theme, width, height):
    profile.mkdir()
    (profile / "native-profile.txt").write_text("beetroot-native-profile-v1")
    (profile / "settings.json").write_text(json.dumps({"theme": theme}))
    snapshot = profile / "settings.png"
    args = [exe, "--smoke", "--profile", profile, "--view", "settings",
            "--width", str(width), "--height", str(height),
            "--snapshot", snapshot, "--exit-after", "3"]
    with subprocess.Popen(args) as process:
        hwnd = window_for(process)
        time.sleep(0.5)
        for active in [0, 1] * 4:
            user.SendMessageW(hwnd, 0x86, active, 0)  # WM_NCACTIVATE
            user.SendMessageW(hwnd, 0x85, 1, 0)       # WM_NCPAINT
        style = user.GetWindowLongW(hwnd, -16)
        # WS_CAPTION | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX
        assert not style & 0x00C70000, hex(style)
        assert process.wait(timeout=8) == 0

    image = Image.open(snapshot).convert("RGB")
    inset = round(20 * image.width / width)
    for x in (inset, image.width - 1 - inset):
        for y in (inset, image.height - 1 - inset):
            # Only the dimmed backdrop should be visible outside the radius.
            assert max(image.getpixel((x, y))) < 160, (theme, x, y)
    print("PASS", theme, image.size)


with tempfile.TemporaryDirectory() as directory:
    for name, size in [("berry-mint", (760, 560)), ("petal", (640, 360)),
                       ("mint-sky", (760, 560)), ("peach-lemon", (760, 560)),
                       ("lilac-rose", (760, 560))]:
        check(Path(directory) / name, "wash-" + name, *size)
