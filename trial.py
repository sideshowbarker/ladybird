"""Opens the trial page in a browser, presses NVDA's keys one after the other, and prints what NVDA said to each."""

import ctypes
import functools
import http.server
import json
import pathlib
import re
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

STEPS = [
    ("reload", "f5", 6),
    ("start", "ctrl+home", 1),
    ("Say All", "insert+down", 10),
    ("start", "ctrl+home", 1),
    *[("next heading", "h", 1)] * 4,
    ("start", "ctrl+home", 1),
    *[("next link", "k", 1)] * 4,
    ("start", "ctrl+home", 1),
    *[("next line", "down", 1)] * 24,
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
    subprocess.run(["powershell", "-NoProfile", "-File", ROOT / "screenshot.ps1", RESULTS / f"{name}.png"], timeout=20, check=False)


def main():
    results_name = "chrome-uia"
    RESULTS.mkdir(exist_ok=True)
    handler = functools.partial(http.server.SimpleHTTPRequestHandler, directory=ROOT / "pages")
    handler.func.log_message = lambda *_: None
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    url = f"http://127.0.0.1:{server.server_port}/main.html"

    # Without this, Windows may refuse to bring a window that this process didn't create to the front.
    user32.SystemParametersInfoW(0x2001, 0, None, 0)

    settings = ROOT / "nvda" / "userConfig"
    (settings / "nvda.ini").write_text((ROOT / "nvda.ini").read_text() + "[UIA]\n\tallowInChromium = 2\n")

    log_path = RESULTS / f"{results_name}-nvda.log"
    nvda = subprocess.Popen([ROOT / "nvda" / "nvda.exe", "--minimal", f"--log-file={log_path}", "--log-level=12"])
    log = Log(log_path)
    started = log.collect(12)
    print("NVDA runs:", nvda.poll() is None, "| voice loaded:", "trialVoice" in started)

    profile = ROOT / f"profile-{results_name}"
    command = [r"C:\Program Files\Google\Chrome\Application\chrome.exe", f"--user-data-dir={profile}",
               "--no-first-run", "--no-default-browser-check", "--site-per-process", url]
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
        for label, combination, wait in STEPS:
            press(combination)
            results.append(report(label, combination, log.collect(wait)))
        print("In front at the end:", window_text(user32.GetForegroundWindow()))
        screenshot(f"{results_name}-end")
        with (RESULTS / "chrome-tree.txt").open("wb") as out:
            tree = subprocess.run([ROOT / "target/debug/check.exe", "chrome", str(window)], stdout=out,
                                  stderr=subprocess.STDOUT, timeout=150, check=False)
        print((RESULTS / "chrome-tree.txt").read_text(encoding="utf-8", errors="replace"))
        if tree.returncode:
            print("FAIL Chrome tree | checker exit", tree.returncode)
        # Last, since it opens NVDA's log viewer in front of the page.
        press("insert+f1")
        details = log.collect(3)
        print("What NVDA knows about the object it's on:")
        print(details[:5000])
    finally:
        (RESULTS / f"{results_name}.json").write_text(json.dumps(results, indent=1, ensure_ascii=False), encoding="utf-8")
        subprocess.run([ROOT / "nvda" / "nvda.exe", "--quit"], timeout=30, check=False)
        subprocess.run(["taskkill", "/T", "/F", "/PID", str(process.pid)], capture_output=True, timeout=15, check=False)
    with (RESULTS / "speech-summary.txt").open("w", encoding="utf-8") as summary:
        for key, markers in [
            ("insert+down", ["Pear trees", "Apple trees", "Last line"]),
            ("h", ["Pear trees", "Apple trees"]),
            ("k", ["Pear varieties", "Apple varieties"]),
            ("down", ["Pear trees", "Apple trees", "Last line"]),
        ]:
            spoken = " ".join(line for r in results if r["key"] == key for line in r["spoken"])
            found = [marker for marker in markers if marker.lower() in spoken.lower()]
            status = "PASS" if found == markers else "FAIL"
            line = f"{status} NVDA {key} | heard {found} of {markers}"
            print(line)
            print(line, file=summary)
    return tree.returncode


sys.stdout.reconfigure(encoding="utf-8")
sys.exit(main())
