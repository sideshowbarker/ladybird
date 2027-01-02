"""Starts Ladybird on a Windows that makes no Unix domain sockets, and prints how far each launch gets.

Usage: python check.py <without|step-1|step-2> <folder with the programs> <source folder>

Windows' driver for these sockets is stopped first. If sockets can still be made after that, the browser is told to
act as if they couldn't (the steps up to step 1 have a switch for it), and WebDriver is tried only for step 2, which makes
no such socket at all.
"""

import ctypes
import http.server
import json
import os
import pathlib
import subprocess
import sys
import tempfile
import threading
import time
from ctypes import wintypes

phase, programs, source = sys.argv[1], pathlib.Path(sys.argv[2]), pathlib.Path(sys.argv[3])
results = pathlib.Path(os.environ["GITHUB_WORKSPACE"]) / "results"
requests = []
failures = []

user32 = ctypes.WinDLL("user32", use_last_error=True)
winsock = ctypes.WinDLL("ws2_32")
winsock.socket.restype = ctypes.c_size_t
winsock.closesocket.argtypes = [ctypes.c_size_t]
EnumWindowsProc = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)


class Pages(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        requests.append(self.path)
        body = f"<!DOCTYPE html><title>{self.path[1:]}</title>{self.path[1:]}".encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass


def unix_socket_error():
    """0 if Windows makes a Unix domain socket, and its error otherwise."""
    winsock.WSAStartup(0x0202, ctypes.create_string_buffer(1024))
    handle = winsock.socket(1, 1, 0)
    if handle == ctypes.c_size_t(-1).value:
        return winsock.WSAGetLastError()
    winsock.closesocket(handle)
    return 0


def control_driver(action):
    answer = subprocess.run(["sc.exe", action, "afunix"], capture_output=True, text=True)
    print(f"sc {action} afunix: exit {answer.returncode}", " ".join(answer.stdout.split())[:300], flush=True)


def wait_for(condition, seconds):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if condition():
            return True
        time.sleep(0.2)
    return bool(condition())


def launch(label, profile, page):
    log = results / f"{phase}-{label}.txt"
    process = subprocess.Popen(
        [programs / "ladybird.exe", "--profile-path", profile, f"http://127.0.0.1:{server.server_port}/{page}"],
        stdout=log.open("wb"), stderr=subprocess.STDOUT, env=environment)
    return process, log


def check(label, expected, seen):
    print("PASS" if expected == seen else "FAIL", f"{label}: {seen}", "" if expected == seen else f"(expected: {expected})", flush=True)
    if expected != seen:
        failures.append(label)


def describe(process, page, log, seconds):
    """Waits until the page was asked for or the process ended, and says which."""
    started = time.monotonic()
    wait_for(lambda: f"/{page}" in requests or process.poll() is not None, seconds)
    loaded = wait_for(lambda: f"/{page}" in requests, 3)
    print(f"   after {time.monotonic() - started:.1f} s: page {'asked for' if loaded else 'not asked for'}, exit code {process.poll()}")
    for line in log.read_text("utf-8", "replace").splitlines()[-12:]:
        print("   |", line)
    return loaded


def close(process):
    @EnumWindowsProc
    def visit(window, _):
        pid = wintypes.DWORD()
        user32.GetWindowThreadProcessId(window, ctypes.byref(pid))
        if pid.value == process.pid and user32.IsWindowVisible(window):
            user32.PostMessageW(window, 0x0010, 0, 0)  # WM_CLOSE
        return True

    user32.EnumWindows(visit, 0)
    return wait_for(lambda: process.poll() is not None, 60)


server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Pages)
threading.Thread(target=server.serve_forever, daemon=True).start()
results.mkdir(exist_ok=True)
environment = dict(os.environ, LADYBIRD_ATTACH_CONSOLE="1")
print("making a Unix socket, before: error", unix_socket_error())
control_driver("stop")
time.sleep(2)
error = unix_socket_error()
print("making a Unix socket, after: error", error, flush=True)
real = error == 10047
if not real:
    print("NOTE: this isn't the error from the report (10047), so the browser's own switch is used, and only step 2 tries WebDriver")
    environment["TRIAL_NO_UNIX_SOCKETS"] = "1"

browser = None
try:
    profile = pathlib.Path(tempfile.mkdtemp())
    (profile / "config").mkdir()
    (profile / "config" / "Settings.json").write_text(json.dumps({"firstRunComplete": True}))

    print("first launch", flush=True)
    browser, log = launch("first", profile, "one")
    loaded = describe(browser, "one", log, 90)
    check("the browser starts", phase != "without", loaded and browser.poll() is None)

    if browser.poll() is None:
        print("second launch, with the same profile", flush=True)
        second, log = launch("second", profile, "two")
        loaded = describe(second, "two", log, 40)
        ended = wait_for(lambda: second.poll() is not None, 30)
        check("the second launch opens its page in the first browser", phase == "step-2", loaded and ended and second.poll() == 0)
        check("the first browser still runs", True, browser.poll() is None)
        check("the browser quits", True, close(browser))
        print("launch after quitting", flush=True)
        browser, log = launch("third", profile, "three")
        loaded = describe(browser, "three", log, 90)
        check("the browser starts again", True, loaded and browser.poll() is None)
        close(browser)

    if real or phase == "step-2":
        print("WebDriver", flush=True)
        script = source / "Tests" / "LibWebView" / "test-webdriver-element-attribute.py"
        try:
            answer = subprocess.run([sys.executable, script, programs / "ladybird-driver.exe"], capture_output=True, text=True, timeout=180)
            for line in (answer.stdout + answer.stderr).splitlines()[-12:]:
                print("   |", line)
            passed = answer.returncode == 0
        except subprocess.TimeoutExpired:
            print("   timed out")
            passed = False
        check("WebDriver starts a browser", phase == "step-2", passed)
finally:
    subprocess.run(["taskkill", "/F", "/T", "/IM", "ladybird.exe"], capture_output=True)
    control_driver("start")

print("== starts", phase, "as expected" if not failures else f"NOT as expected: {failures}", flush=True)
sys.exit(1 if failures else 0)
