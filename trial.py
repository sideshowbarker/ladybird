"""Opens the trial page in a browser, presses NVDA's keys one after the other, and prints what NVDA said to each."""

import ctypes
import functools
import http.server
import json
import os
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
    "insert": 0x2D,
    "ctrl": 0xA2,
    "shift": 0xA0,
    "alt": 0xA4,
    "tab": 0x09,
    "enter": 0x0D,
    "escape": 0x1B,
    "space": 0x20,
    "home": 0x24,
    "end": 0x23,
    "left": 0x25,
    "up": 0x26,
    "right": 0x27,
    "down": 0x28,
    "f1": 0x70,
    "f5": 0x74,
    "f6": 0x75,
    "ime": 0x16,
    "f7": 0x76,
    "period": 0xBE,
}
EXTENDED = {"insert", "home", "end", "left", "up", "right", "down"}

STEPS = [
    ("next control", "tab", 2),
    ("report focus", "insert+tab", 2),
    ("next control", "tab", 2),
    ("report focus", "insert+tab", 2),
    ("toolbar", "ctrl+l", 2),
    ("page", "f6", 2),
    ("reload", "f5", 6),
    ("before Say All", "ctrl+home", 2),
    ("Say All", "insert+down", 10),
    ("before heading", "ctrl+home", 2),
    ("next heading", "h", 2),
    ("before link", "ctrl+home", 2),
    ("next link", "k", 2),
    ("before lines", "ctrl+home", 2),
    ("down to heading", "down", 2),
    ("down to paragraph", "down", 2),
    ("down to link", "down", 2),
    ("down past link", "down", 2),
    ("up to link", "up", 2),
]

EXPECTED = {
    "Say All": [
        "Growing tips",
        "Garden",
        "Plant seeds in spring",
        "Seed guide",
        "Water daily",
    ],
    "next heading": ["Garden"],
    "next link": ["Seed guide"],
    "down to heading": ["Garden"],
    "down to paragraph": ["Plant seeds in spring"],
    "down to link": ["Seed guide"],
    "down past link": ["Water daily"],
    "up to link": ["Seed guide"],
}


def speech_checks(results):
    by_command = {step["label"]: step["spoken"] for step in results}
    passed = True
    for label, phrases in EXPECTED.items():
        speech = " ".join(by_command.get(label, [])).casefold()
        missing = []
        for phrase in phrases:
            _, match, rest = speech.partition(phrase.casefold())
            if not match:
                missing.append(phrase)
            else:
                speech = rest
        print(
            "FAIL" if missing else "PASS",
            label,
            "expected in order",
            phrases,
            "missing",
            missing,
        )
        passed &= not missing
    return passed


def diagnostics(path):
    text = path.read_text(encoding="utf-8", errors="replace") if path.exists() else ""
    for entry in re.split(r"(?m)(?=^[A-Z]+ - [^\n]+ \(\d\d:\d\d:)", text):
        if (
            entry.startswith(("ERROR -", "CRITICAL -"))
            or "Traceback (" in entry
            or "Trial: " in entry
        ):
            print(entry.rstrip())
    return "Trial: web document" in text


class KeyboardInput(ctypes.Structure):
    _fields_ = [
        ("vk", wintypes.WORD),
        ("scan", wintypes.WORD),
        ("flags", wintypes.DWORD),
        ("time", wintypes.DWORD),
        ("extra", ctypes.c_size_t),
    ]


class InputUnion(ctypes.Union):
    # The padding gives the union the size of its largest member, the mouse input.
    _fields_ = [("keyboard", KeyboardInput), ("padding", ctypes.c_ubyte * 32)]


class Input(ctypes.Structure):
    _fields_ = [("type", wintypes.DWORD), ("union", InputUnion)]


def send(name, up):
    code = KEYS.get(name) or ord(name.upper())
    flags = (1 if name in EXTENDED else 0) | (2 if up else 0)
    event = Input(
        1,
        InputUnion(
            keyboard=KeyboardInput(code, user32.MapVirtualKeyW(code, 0), flags, 0, 0)
        ),
    )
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
    spoken = re.findall(r"^Speaking (.*)$", text, re.MULTILINE)
    errors = re.findall(
        r"^(?:ERROR|CRITICAL).*$|^Trial: .*$|^\w*(?:Error|Exception)\b.*$",
        text,
        re.MULTILINE,
    )
    print(f"[{combination:>14}] {label}")
    for line in spoken or ["(nothing)"]:
        print(f"{'':17}{line}")
    for line in errors:
        print(f"{'':17}{line}")
    return {"key": combination, "label": label, "spoken": spoken, "errors": errors}


def screenshot(name):
    subprocess.run(
        [
            "powershell",
            "-NoProfile",
            "-File",
            ROOT / "screenshot.ps1",
            RESULTS / f"{name}.png",
        ],
        timeout=20,
        check=False,
    )


def launch(profile, url, mode, output, vertical=False):
    settings = ROOT / f"profile-{profile}" / "config" / "Settings.json"
    settings.parent.mkdir(parents=True, exist_ok=True)
    settings.write_text(
        json.dumps(
            {
                "firstRunComplete": True,
                "restorePreviousSession": False,
                "appearance": {
                    "interfaceTheme": "light",
                    "showBookmarksBar": "onHover",
                },
                "tabs": {
                    "tabProcesses": "perTab",
                    "keepSpareWebContentProcess": False,
                    "verticalTabsEnabled": vertical,
                    "verticalTabsExpanded": False,
                    "verticalTabsExpandOnHover": vertical,
                },
                "backgroundNetworking": {"enabled": False},
                "crashReportSending": "never",
                "configVariables": {"ui.window.use_client_side_decorations": False},
            }
        )
    )
    env = dict(os.environ, LADYBIRD_ATTACH_CONSOLE="1")
    env.pop("PAGE_TRIAL", None)
    if mode:
        env["PAGE_TRIAL"] = mode
    return subprocess.Popen(
        [
            ROOT / "runtime/bin/ladybird.exe",
            f"--profile-path={settings.parent.parent}",
            *(["--force-cpu-painting"] if mode == "cpu" else []),
            url,
        ],
        env=env,
        stdout=output,
        stderr=subprocess.STDOUT,
    )


def main():
    results_name = "speech"
    RESULTS.mkdir(exist_ok=True)
    handler = functools.partial(
        http.server.SimpleHTTPRequestHandler, directory=ROOT / "pages"
    )
    handler.func.log_message = lambda *_: None
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    url = f"http://127.0.0.1:{server.server_port}/surface.html?speech"

    # Without this, Windows may refuse to bring a window that this process didn't create to the front.
    user32.SystemParametersInfoW(0x2001, 0, None, 0)

    settings = ROOT / "nvda" / "userConfig"
    (settings / "nvda.ini").write_text((ROOT / "nvda.ini").read_text())

    log_path = RESULTS / "speech.log"
    nvda = subprocess.Popen(
        [
            ROOT / "nvda" / "nvda.exe",
            "--minimal",
            f"--log-file={log_path}",
            "--log-level=12",
        ]
    )
    log = Log(log_path)
    started = log.collect(12)
    print("NVDA runs:", nvda.poll() is None, "| voice loaded:", "trialVoice" in started)

    output = (RESULTS / "output.txt").open("wb")
    process = launch("speech", url, "native", output)

    window = None
    results = []
    try:
        window = find_window("Surface one", 60)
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
        press("insert+f1")
        print(log.collect(3))
    finally:
        (RESULTS / "speech.json").write_text(
            json.dumps(results, indent=1, ensure_ascii=False), encoding="utf-8"
        )
        try:
            subprocess.run(
                [ROOT / "nvda" / "nvda.exe", "--quit"], timeout=30, check=False
            )
        finally:
            recognized = diagnostics(log_path)
        if process.poll() is None and window:
            user32.PostMessageW(window, 0x10, 0, 0)
        process.wait(timeout=30)
        output.close()
    spoken = [line for step in results for line in step["spoken"]]
    recorded = bool(spoken) and "trialVoice" in started
    trace = (RESULTS / "output.txt").read_text(errors="replace")
    for line in trace.splitlines():
        if line.startswith(("snapshot ", "Qt focus ", "focus ", "page hwnd=")):
            print(line)
    provider = "WM_GETOBJECT" in trace
    calls = re.findall(r"call (\d+) (\d+) \d+ \d+ -?\d+ (\S+)", trace)
    ui = re.search(r"ui (\d+) agile=false", trace)
    on_ui = bool(
        ui
        and calls
        and all(thread == expected == ui[1] for thread, expected, _ in calls)
    )
    print(
        "Provider calls on UI thread",
        on_ui,
        "methods",
        sorted({method for _, _, method in calls}),
    )
    print(
        "Speech lines",
        len(spoken),
        "provider queried",
        provider,
        "exit",
        process.returncode,
    )
    passed = speech_checks(results)
    print("Web document recognized", recognized)
    return int(
        not (recorded and recognized and provider and on_ui and passed)
        or process.returncode != 0
    )


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    sys.exit(main())
