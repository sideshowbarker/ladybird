"""Opens the trial page in a browser, presses NVDA's keys one after the other, and prints what NVDA said to each."""

import ctypes
import functools
import http.server
import json
import pathlib
import re
import shutil
import subprocess
import sys
import threading
import time
from ctypes import wintypes

ROOT = pathlib.Path(__file__).resolve().parent
RESULTS = ROOT / "results"
user32 = ctypes.WinDLL("user32", use_last_error=True)

KEYS = {
    "insert": 0x2D, "ctrl": 0xA2, "shift": 0xA0, "alt": 0xA4, "tab": 0x09, "enter": 0x0D, "escape": 0x1B, "space": 0x20,
    "home": 0x24, "end": 0x23, "left": 0x25, "up": 0x26, "right": 0x27, "down": 0x28, "f1": 0x70, "f5": 0x74, "f7": 0x76, "period": 0xBE,
}
EXTENDED = {"insert", "home", "end", "left", "up", "right", "down"}

# What to press, and why. The page is the same in every browser, and so is this list.
STEPS = [
    ("page loads again", "f5", 8),
    ("start of the page", "ctrl+home", 2),
    *[("next line", "down", 1)] * 6,
    ("next character", "right", 1),
    ("next word", "ctrl+right", 1),
    ("start of the page", "ctrl+home", 1),
    *[("next heading", "h", 1)] * 6,
    ("previous heading", "shift+h", 1),
    ("start of the page", "ctrl+home", 1),
    *[("next level 2 heading", "2", 1)] * 2,
    *[("next link", "k", 1)] * 3,
    ("next list", "l", 1),
    ("next landmark", "d", 1),
    ("next table", "t", 1),
    ("next row", "ctrl+alt+down", 1),
    ("next column", "ctrl+alt+right", 1),
    ("start of the page", "ctrl+home", 1),
    *[("next form field", "f", 1)] * 4,
    ("start of the page", "ctrl+home", 1),
    ("next text field", "e", 1),
    ("into the field", "enter", 1),
    ("type a letter", "a", 1),
    ("type a letter", "b", 1),
    ("back to browse mode", "escape", 1),
    ("next check box", "x", 1),
    ("check it", "space", 1),
    ("next button", "b", 1),
    ("press it: a live region changes", "enter", 3),
    ("start of the page", "ctrl+home", 1),
    *[("Tab", "tab", 1)] * 8,
    ("Say All", "ctrl+home", 1),
    ("Say All", "insert+down", 10),
    ("window title", "insert+t", 1),
    ("switch modes by hand", "insert+space", 1),
    ("switch modes by hand", "insert+space", 1),
    ("elements list", "insert+f7", 4),
    ("close it", "escape", 1),
    ("start of the page", "ctrl+home", 1),
    ("next link", "k", 1),
    ("follow it", "enter", 6),
]


# What works without browse mode: the keyboard focus, editing, the controls themselves, and moving between objects.
FOCUS_STEPS = [
    ("page loads again", "f5", 6),
    *[("Tab to the name field", "tab", 1)] * 4,
    *[("type", letter, 1) for letter in "one"],
    ("type a space", "space", 1),
    *[("type", letter, 1) for letter in "two"],
    ("caret left", "left", 1),
    ("caret left", "left", 1),
    ("caret by word", "ctrl+left", 1),
    ("start of the text", "home", 1),
    ("select a character", "shift+right", 1),
    ("read the line", "insert+up", 1),
    ("Tab to the check box", "tab", 1),
    ("check it", "space", 1),
    ("uncheck it", "space", 1),
    ("Tab to the combo box", "tab", 1),
    ("choose the next option", "down", 1),
    ("choose the previous option", "up", 1),
    ("Tab to the button", "tab", 1),
    ("press it: a live region changes", "enter", 3),
    ("press it with the space bar", "space", 3),
    ("Tab into the frame", "tab", 1),
    ("Tab in the frame", "tab", 1),
    ("back", "shift+tab", 1),
    ("what has the focus", "insert+tab", 1),
    ("page loads again", "f5", 6),
    ("Tab to the first link", "tab", 1),
    ("follow it", "enter", 6),
    ("what has the focus", "insert+tab", 1),
    ("window title", "insert+t", 1),
]


class KeyboardInput(ctypes.Structure):
    _fields_ = [("vk", wintypes.WORD), ("scan", wintypes.WORD), ("flags", wintypes.DWORD), ("time", wintypes.DWORD),
                ("extra", ctypes.c_size_t)]


class InputUnion(ctypes.Union):
    # The padding gives the union the size of its largest member, the mouse input.
    _fields_ = [("keyboard", KeyboardInput), ("padding", ctypes.c_ubyte * 32)]


class Input(ctypes.Structure):
    _fields_ = [("type", wintypes.DWORD), ("union", InputUnion)]


def send(name, up):
    code = KEYS.get(name) or ord(name.upper())
    flags = (1 if name in EXTENDED else 0) | (2 if up else 0)
    event = Input(1, InputUnion(keyboard=KeyboardInput(code, user32.MapVirtualKeyW(code, 0), flags, 0, 0)))
    if user32.SendInput(1, ctypes.byref(event), ctypes.sizeof(Input)) != 1:
        print("SendInput failed:", ctypes.get_last_error())


def press(combination):
    names = combination.split("+")
    for name in names:
        send(name, False)
        time.sleep(0.03)
    for name in reversed(names):
        send(name, True)
        time.sleep(0.03)


def window_text(window):
    text = ctypes.create_unicode_buffer(512)
    user32.GetWindowTextW(window, text, 512)
    return text.value


def window_class(window):
    text = ctypes.create_unicode_buffer(256)
    user32.GetClassNameW(window, text, 256)
    return text.value


def find_window(title, seconds):
    found = []

    @ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
    def visit(window, _):
        if user32.IsWindowVisible(window) and window_text(window).startswith(title):
            found.append(window)
        return True

    deadline = time.monotonic() + seconds
    while not found and time.monotonic() < deadline:
        user32.EnumWindows(visit, 0)
        time.sleep(0.5)
    return found[0] if found else None


class Log:
    def __init__(self, path):
        self.path = path
        self.position = 0

    def read(self):
        if not self.path.exists():
            return ""
        with self.path.open("rb") as file:
            file.seek(self.position)
            data = file.read()
        self.position += len(data)
        return data.decode("utf-8", "replace")

    # What NVDA logged from now on, until it has been quiet for a while.
    def collect(self, wait):
        text, end, quiet = "", time.monotonic() + wait + 6, time.monotonic() + wait
        while time.monotonic() < min(end, max(quiet, 0)):
            time.sleep(0.1)
            if new := self.read():
                text += new
                quiet = max(quiet, time.monotonic() + 0.6)
        return text


def report(label, combination, text):
    spoken = re.findall(r"^Speaking (.*)$", text, re.M)
    errors = re.findall(r"^(?:ERROR|CRITICAL).*$|^Trial: .*$|^\w*(?:Error|Exception)\b.*$", text, re.M)
    print(f"[{combination:>14}] {label}")
    for line in spoken or ["(nothing)"]:
        print(f"{'':17}{line}")
    for line in errors:
        print(f"{'':17}{line}")
    return {"key": combination, "label": label, "spoken": spoken, "errors": errors}


def screenshot(name):
    subprocess.run(["powershell", "-NoProfile", "-File", ROOT / "screenshot.ps1", RESULTS / f"{name}.png"], check=False)


def main():
    browser = sys.argv[1]
    steps = FOCUS_STEPS if "focus" in sys.argv[2:] else STEPS
    results_name = "-".join(sys.argv[1:])
    RESULTS.mkdir(exist_ok=True)
    handler = functools.partial(http.server.SimpleHTTPRequestHandler, directory=ROOT / "pages")
    handler.func.log_message = lambda *_: None
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    url = f"http://127.0.0.1:{server.server_port}/main.html"

    # Without this, Windows may refuse to bring a window that this process didn't create to the front.
    user32.SystemParametersInfoW(0x2001, 0, None, 0)

    settings = ROOT / "nvda" / "userConfig"
    if "webpage" in sys.argv[2:]:
        shutil.copytree(ROOT / "webpage", settings / "addons" / "trialWebPage", dirs_exist_ok=True)
    if "uia" in sys.argv[2:]:
        # NVDA reads Chrome through IAccessible2 otherwise.
        (settings / "nvda.ini").write_text((ROOT / "nvda.ini").read_text() + "[UIA]\n\tallowInChromium = 2\n")

    log_path = RESULTS / f"{results_name}-nvda.log"
    nvda = subprocess.Popen([ROOT / "nvda" / "nvda.exe", "--minimal", f"--log-file={log_path}", "--log-level=12"])
    log = Log(log_path)
    started = log.collect(12)
    print("NVDA runs:", nvda.poll() is None, "| voice loaded:", "trialVoice" in started)

    profile = ROOT / f"profile-{results_name}"
    if browser == "chrome":
        command = [r"C:\Program Files\Google\Chrome\Application\chrome.exe", f"--user-data-dir={profile}", "--no-first-run",
                   "--no-default-browser-check", url]
    else:
        (profile / "config").mkdir(parents=True)
        (profile / "config" / "Settings.json").write_text('{"firstRunComplete": true}\n')
        command = [next((ROOT / "browser").rglob("ladybird.exe")), "--profile-path", profile, url]
    output = (RESULTS / f"{results_name}-output.txt").open("wb")
    process = subprocess.Popen(command, stdout=output, stderr=subprocess.STDOUT)

    results = []
    try:
        window = find_window("Trial page", 60)
        if not window:
            print("The page's window never showed up. Exit code:", process.poll())
            screenshot(f"{results_name}-no-window")
            return 1
        print("Window class:", window_class(window))
        user32.SetForegroundWindow(window)
        results.append(report("page opens", "", log.collect(6)))
        print("In front:", window_text(user32.GetForegroundWindow()))
        screenshot(f"{results_name}-start")
        for label, combination, wait in steps:
            press(combination)
            results.append(report(label, combination, log.collect(wait)))
        print("In front at the end:", window_text(user32.GetForegroundWindow()))
        screenshot(f"{results_name}-end")
        tree = subprocess.run(["powershell", "-NoProfile", "-File", ROOT / "tree.ps1", str(window)], capture_output=True, text=True,
                              timeout=180, check=False)
        (RESULTS / f"{results_name}-tree.txt").write_text(tree.stdout + tree.stderr, encoding="utf-8")
        print(tree.stdout[:12000], tree.stderr[:2000])
        # Last, since it opens NVDA's log viewer in front of the page.
        press("insert+f1")
        details = log.collect(3)
        print("What NVDA knows about the object it's on:")
        print(details[:5000])
    finally:
        (RESULTS / f"{results_name}.json").write_text(json.dumps(results, indent=1, ensure_ascii=False), encoding="utf-8")
        subprocess.run([ROOT / "nvda" / "nvda.exe", "--quit"], timeout=30, check=False)
        subprocess.run(["taskkill", "/T", "/F", "/PID", str(process.pid)], capture_output=True, check=False)
    return 0


sys.stdout.reconfigure(encoding="utf-8")
sys.exit(main())
