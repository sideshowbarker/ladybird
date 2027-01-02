"""Moves a tab to a new window, and watches if translucent pixels are shown wrong in either window meanwhile.

Usage: python move.py <path to ladybird.exe>

The page shows a layer with a wide opaque tile and a narrow translucent one, white at 50% over red. Once it is in the new
window, it moves the translucent tile out of view, so that the new window shows only the opaque one. Shown without
blending, white at 50% is gray rather than pink.
"""

import ctypes
import http.server
import json
import pathlib
import subprocess
import sys
import tempfile
import threading
import time
from ctypes import wintypes

MOVES = 6
STRIP = (0, 76, 1024, 290)
PINK, GRAY = (128, 128, 255), (128, 128, 128)
MOVING = b"""<!DOCTYPE html><title>moving</title>
    <style>body { margin: 0; height: 100vh; overflow: hidden; background: rgb(255 0 0); }
    #layer { position: fixed; left: -300px; top: 0; width: 1300px; height: 90px; will-change: transform;
        background: linear-gradient(90deg, rgb(0 90 160) 1022px, rgb(255 255 255 / 0.5) 1022px); }</style>
    <div id="layer"></div><script>
        let moved = false;
        function frame() {
            if (!moved && screenY > 100) {
                moved = true;
                layer.style.transform = "translateX(400px)";
                fetch("/moved");
            }
            requestAnimationFrame(frame);
        }
        requestAnimationFrame(frame);
    </script>"""
STAYING = b"""<!DOCTYPE html><title>staying</title><body style="background: white">staying<script>
        document.onvisibilitychange = () => { const end = performance.now() + 400; while (performance.now() < end); };
    </script>"""


class Handler(http.server.BaseHTTPRequestHandler):
    moved = False

    def do_GET(self):
        Handler.moved |= self.path == "/moved"
        content = {"/moving": MOVING, "/staying": STAYING}.get(self.path, b"")
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(content)))
        self.end_headers()
        self.wfile.write(content)

    def log_message(self, *_):
        pass


user32, gdi32 = ctypes.WinDLL("user32"), ctypes.WinDLL("gdi32")
user32.GetDC.restype = gdi32.CreateCompatibleDC.restype = gdi32.CreateDIBSection.restype = gdi32.SelectObject.restype = wintypes.HANDLE
user32.GetDC.argtypes = [wintypes.HWND]
gdi32.CreateCompatibleDC.argtypes = [wintypes.HDC]
gdi32.CreateDIBSection.argtypes = [wintypes.HDC, ctypes.c_void_p, wintypes.UINT, ctypes.POINTER(ctypes.c_void_p), wintypes.HANDLE, wintypes.DWORD]
gdi32.SelectObject.argtypes = [wintypes.HDC, wintypes.HANDLE]
gdi32.BitBlt.argtypes = [wintypes.HDC, *[ctypes.c_int] * 4, wintypes.HDC, ctypes.c_int, ctypes.c_int, wintypes.DWORD]


class Strip:
    """Takes pictures of a strip of the screen, as quickly as it can."""

    def __init__(self):
        left, top, right, bottom = STRIP
        self.width, self.height = right - left, bottom - top
        self.screen = user32.GetDC(None)
        self.memory = gdi32.CreateCompatibleDC(self.screen)
        header = ctypes.create_string_buffer(int.to_bytes(40, 4, "little") + self.width.to_bytes(4, "little")
                                             + (-self.height).to_bytes(4, "little", signed=True) + b"\x01\x00\x20\x00" + bytes(24), 64)
        bits = ctypes.c_void_p()
        bitmap = gdi32.CreateDIBSection(self.screen, header, 0, ctypes.byref(bits), None, 0)
        if not bitmap:
            raise SystemExit("FAILED: no bitmap")
        gdi32.SelectObject(self.memory, bitmap)
        self.bits = bits

    def take(self):
        if not gdi32.BitBlt(self.memory, 0, 0, self.width, self.height, self.screen, STRIP[0], STRIP[1], 0x00CC0020 | 0x40000000):
            raise SystemExit("FAILED: no picture")
        gdi32.GdiFlush()
        return ctypes.string_at(self.bits, self.width * self.height * 4)


def count_near(picture, color):
    """Counts the pixels of a color, in both roundings of a half."""
    count = 0
    for delta in (0, -1):
        pattern = bytes(max(0, c + delta) if c != 255 else c for c in color)
        for alpha in (0, 255):
            pixel = pattern + bytes([alpha])
            start = picture.find(pixel * 8)
            while start >= 0:
                if start % 4 == 0:
                    count += 8
                    start = picture.find(pixel * 8, start + 32)
                else:
                    start = picture.find(pixel * 8, start + 1)
    return count


def click(x, y, right=False):
    user32.SetCursorPos(x, y)
    time.sleep(0.3)
    user32.mouse_event(8 if right else 2, 0, 0, 0, 0)
    user32.mouse_event(16 if right else 4, 0, 0, 0, 0)


def end_browser():
    for name in ("ladybird.exe", "ladybird-hub.exe"):
        subprocess.run(["taskkill", "/F", "/T", "/IM", name], capture_output=True)
    subprocess.run(["powershell", "-NoProfile", "-Command", "Get-Process ladybird* | Stop-Process -Force"], capture_output=True)
    time.sleep(3)


user32.SetProcessDPIAware()
server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
threading.Thread(target=server.serve_forever, daemon=True).start()
base = f"http://127.0.0.1:{server.server_port}"
strip = Strip()
wrong_in_all = 0
for move in range(1, MOVES + 1):
    Handler.moved = False
    profile = pathlib.Path(tempfile.mkdtemp())
    (profile / "config").mkdir()
    (profile / "config" / "Settings.json").write_text(json.dumps({"firstRunComplete": True}))
    with (profile / "log.txt").open("wb") as output:
        subprocess.Popen([sys.argv[1], "--profile-path", str(profile), f"{base}/moving", f"{base}/staying"], stdout=output, stderr=output)
    time.sleep(8)
    click(180, 20)
    time.sleep(2)
    before = strip.take()
    click(180, 20, right=True)
    time.sleep(1)
    user32.keybd_event(0x57, 0, 0, 0)
    user32.keybd_event(0x57, 0, 2, 0)
    start, pictures = time.monotonic(), []
    while time.monotonic() < start + 2.5:
        pictures.append((time.monotonic() - start, strip.take()))
    states, shown = [], None
    for at, picture in pictures:
        pink, gray = count_near(picture, PINK), count_near(picture, GRAY)
        wrong_in_all += gray > 500
        state = f"{'pink' if pink > 500 else '-'}/{'GRAY' if gray > 500 else '-'}"
        if state != shown:
            shown = state
            states.append(f"{at * 1000:.0f} ms {state} ({pink}, {gray})")
    print(f"  move {move}: before, {count_near(before, PINK)} pink and {count_near(before, GRAY)} gray pixels; "
          f"{'moved' if Handler.moved else 'NOT MOVED'}; {len(pictures)} pictures: {', '.join(states)}", flush=True)
    if move == 1:
        subprocess.run([sys.executable, str(pathlib.Path(__file__).parent / "picture.py"), "show", str(profile / "screen")]
                       if subprocess.run([sys.executable, str(pathlib.Path(__file__).parent / "picture.py"), "take", str(profile / "screen")]).returncode == 0 else ["cmd", "/c", "echo no picture"])
    end_browser()
print(f"  pictures with unblended pixels: {wrong_in_all}")
