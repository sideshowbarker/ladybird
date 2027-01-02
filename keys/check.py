"""Presses keys on a German, a Spanish, and a US layout in a browser, and prints what the page saw.

Usage: python check.py <name> <program> [arguments...]   (the URL is added at the end)
       python check.py Firefox geckodriver <path to geckodriver.exe>
"""
import ctypes as c
from ctypes import wintypes as w
import http.server
import json
import os
import secrets
import subprocess
import sys
import threading
import time
import urllib.request
from pathlib import Path

u = c.WinDLL("user32", use_last_error=True)
def api(name, result, *args):
    f = getattr(u, name)
    f.restype, f.argtypes = result, args
    return f

class KEYBDINPUT(c.Structure):
    _fields_ = [("vk", w.WORD), ("scan", w.WORD), ("flags", w.DWORD),
                ("time", w.DWORD), ("extra", c.c_size_t)]

class MOUSEINPUT(c.Structure):
    _fields_ = [("x", w.LONG), ("y", w.LONG), ("data", w.DWORD),
                ("flags", w.DWORD), ("time", w.DWORD), ("extra", c.c_size_t)]

class Data(c.Union):
    _fields_ = [("key", KEYBDINPUT), ("mouse", MOUSEINPUT)]

class INPUT(c.Structure):
    _fields_ = [("kind", w.DWORD), ("data", Data)]

assert c.sizeof(INPUT) == 40, "use 64-bit Python"
foreground = api("GetForegroundWindow", w.HWND)
title_of = api("GetWindowTextW", c.c_int, w.HWND, w.LPWSTR, c.c_int)
thread_of = api("GetWindowThreadProcessId", w.DWORD, w.HWND, c.c_void_p)
layout_of = api("GetKeyboardLayout", w.HANDLE, w.DWORD)
load = api("LoadKeyboardLayoutW", w.HANDLE, w.LPCWSTR, w.UINT)
activate = api("ActivateKeyboardLayout", w.HANDLE, w.HANDLE, w.UINT)
request = api("SendMessageTimeoutW", c.c_ssize_t, w.HWND, w.UINT, w.WPARAM,
              w.LPARAM, w.UINT, w.UINT, c.POINTER(c.c_size_t))
send = api("SendInput", w.UINT, w.UINT, c.POINTER(INPUT), c.c_int)
enum_windows = api("EnumWindows", w.BOOL, c.c_void_p, w.LPARAM)
visible = api("IsWindowVisible", w.BOOL, w.HWND)
bring_to_front = api("SetForegroundWindow", w.BOOL, w.HWND)
client_rect = api("GetClientRect", w.BOOL, w.HWND, c.POINTER(w.RECT))
to_screen = api("ClientToScreen", w.BOOL, w.HWND, c.POINTER(w.POINT))
move_to = api("SetCursorPos", w.BOOL, c.c_int, c.c_int)
RESULTS = Path(os.environ["GITHUB_WORKSPACE"]) / "results"
ROOT = Path(__file__).resolve().parent.parent
name_of_browser = sys.argv[1]
layouts = {}
for name, klid in [("de", "00000407"), ("es", "0000040A"), ("us", "00000409")]:
    layouts[name] = load(klid, 0)
    print(f"layout {name}:", hex(layouts[name]) if layouts[name] else c.WinError(c.get_last_error()), flush=True)
if not all(layouts.values()):
    raise SystemExit("FAILED: not every layout could be loaded")
token = secrets.token_hex(8)
title = "AltGraph " + token
page = Path(__file__).with_name("page.html").read_text(encoding="utf-8").replace("TITLE", title)
done = threading.Event()
outcome = ""
original = None

def check_focus():
    name = c.create_unicode_buffer(512)
    hwnd = foreground()
    title_of(hwnd, name, len(name))
    if not hwnd or title not in name.value or (original and hwnd != original[0]):
        raise RuntimeError("Trial tab lost foreground focus. Stopped.")
    return hwnd

def select(hwnd, hkl):
    # WM_INPUTLANGCHANGEREQUEST targets the browser's UI thread.
    result = c.c_size_t()
    if not request(hwnd, 0x0050, 0, hkl, 2, 2000, c.byref(result)):
        raise c.WinError(c.get_last_error())
    for _ in range(30):
        if layout_of(thread_of(hwnd, None)) == hkl:
            return
        time.sleep(.03)
    raise RuntimeError("The browser did not activate the requested layout")

def key(scan, up=False):
    return INPUT(1, Data(key=KEYBDINPUT(0, scan & 255, 8 | int(scan > 255) | (2 if up else 0), 0, 0)))

def mouse(flags, data=0):
    return INPUT(0, Data(mouse=MOUSEINPUT(0, 0, data, flags, 0, 0)))

right = [0xe038]
both = [0x1d, 0x38]
cases = {
    "q": (right, 0x10), "two": (right, 3), "a": (right, 0x1e),
    "f1": (right, 0x3b), "dead": (right, 5), "leftq": (both, 0x10),
    "lefta": (both, 0x1e), "lefttwo": (both, 3), "leftdead": (both, 5),
    "space": (right, 0x39), "left": (right, 0xe04b), "down": (right, 0xe050),
    "mouse": (right, None), "fastmouse": (right, None), "ctrlright": ([0x1d, 0xe038], 0x10),
}

def trial(layout, case):
    global original
    hwnd = check_focus()
    if original is None:
        original = hwnd, layout_of(thread_of(hwnd, None))
    if case == "restore":
        select(hwnd, original[1])
        original = None
        return
    select(hwnd, layouts[layout])
    mods, code = cases[case]
    actions = [key(m) for m in mods]
    if code is None:
        actions.extend([mouse(2), mouse(4), mouse(0x0800, 120)])
    else:
        actions.extend([key(code), key(code, True)])
    actions.extend(key(m, True) for m in reversed(mods))
    if case in ("dead", "leftdead"):
        actions.extend([key(0x31), key(0x31, True)])  # n
    check_focus()
    if case == "mouse":
        # A person lets go of AltGr some time after the click.
        batches = [actions[:-len(mods)], actions[-len(mods):]]
    else:
        batches = [actions]
    for number, batch in enumerate(batches):
        if number:
            time.sleep(.2)
        batch = (INPUT * len(batch))(*batch)
        if send(len(batch), batch, c.sizeof(INPUT)) != len(batch):
            raise RuntimeError("SendInput failed or sent only part of a chord")

class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def reply(self, status, body):
        data = body.encode()
        self.send_response(status)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(data)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        if self.path == "/" + token:
            self.reply(200, page)
        else:
            self.send_error(404)

    def do_POST(self):
        global outcome
        body = self.rfile.read(int(self.headers.get("Content-Length") or 0)).decode("utf-8", "replace")
        if self.path == f"/{token}/done":
            outcome = body
            self.reply(200, "ok")
            done.set()
            return
        try:
            _, _, layout, case = self.path.split("/")
            trial(layout, case)
            self.reply(200, "ok")
        except Exception as e:
            self.reply(409, str(e))


def find_window():
    found = []

    @c.WINFUNCTYPE(w.BOOL, w.HWND, w.LPARAM)
    def visit(hwnd, _):
        text = c.create_unicode_buffer(512)
        title_of(hwnd, text, len(text))
        if visible(hwnd) and title in text.value:
            found.append(hwnd)
        return True

    enum_windows(visit, 0)
    return found[0] if found else None


def screenshot(name):
    subprocess.run(["powershell", "-NoProfile", "-File", ROOT / "screenshot.ps1", RESULTS / f"{name}.png"], timeout=30, check=False)


def command(url, body):
    request = urllib.request.Request(url, json.dumps(body).encode(), {"Content-Type": "application/json"})
    return json.load(urllib.request.urlopen(request, timeout=90))["value"]


def start(url, output):
    if sys.argv[2] != "geckodriver":
        return subprocess.Popen([*sys.argv[2:], url], stdout=output, stderr=subprocess.STDOUT,
                                env=dict(os.environ, LADYBIRD_ATTACH_CONSOLE="1"))
    process = subprocess.Popen([sys.argv[3], "--port", "4445"], stdout=output, stderr=subprocess.STDOUT)
    time.sleep(3)
    session = command("http://127.0.0.1:4445/session", {"capabilities": {"alwaysMatch": {"browserName": "firefox"}}})
    print("Firefox", session["capabilities"]["browserVersion"])
    command(f"http://127.0.0.1:4445/session/{session['sessionId']}/url", {"url": url})
    return process


def main():
    u.SystemParametersInfoW(0x2001, 0, None, 0)  # Lets this process bring another one's window to the front.
    u.SetProcessDpiAwarenessContext(c.c_void_p(-4))
    RESULTS.mkdir(exist_ok=True)
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    with (RESULTS / f"{name_of_browser}-output.txt").open("wb") as output:
        process = start(f"http://127.0.0.1:{server.server_port}/{token}", output)
        try:
            deadline = time.monotonic() + 90
            while not (hwnd := find_window()) and time.monotonic() < deadline:
                time.sleep(0.5)
            if not hwnd:
                screenshot(f"{name_of_browser}-no-window")
                print("FAILED: the page's window never showed up. Exit code:", process.poll())
                return 1
            time.sleep(4)
            bring_to_front(hwnd)
            time.sleep(1)
            text = c.create_unicode_buffer(512)
            title_of(foreground(), text, len(text))
            print("in front:", text.value)
            rect, corner = w.RECT(), w.POINT()
            client_rect(hwnd, c.byref(rect))
            to_screen(hwnd, c.byref(corner))
            move_to(corner.x + rect.right // 2, corner.y + rect.bottom * 5 // 6)
            time.sleep(0.3)
            screenshot(f"{name_of_browser}-start")
            click = (INPUT * 2)(mouse(2), mouse(4))
            send(2, click, c.sizeof(INPUT))
            finished = done.wait(120)
            screenshot(f"{name_of_browser}-end")
            if not finished:
                print("FAILED: the page never finished")
                return 1
            (RESULTS / f"{name_of_browser}-log.txt").write_text(outcome, encoding="utf-8")
            print(outcome)
            return 0 if outcome.startswith("PASS") else 1
        finally:
            subprocess.run(["taskkill", "/PID", str(process.pid), "/T", "/F"], capture_output=True)


sys.exit(main())
