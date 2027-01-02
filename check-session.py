"""Checks what Ladybird brings back after Windows ended the session, compared with an ordinary close.

Usage: python check.py <path to ladybird.exe>

A session end is simulated the way Windows does it: Every top-level window gets WM_QUERYENDSESSION, then WM_ENDSESSION,
and then all processes are ended. The Restart Manager, which installers use, sends the same messages by itself.
Everything runs in new profiles under the temporary directory.
"""

import ctypes
import functools
import http.server
import json
import pathlib
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
from ctypes import wintypes

WM_CLOSE, WM_QUERYENDSESSION, WM_ENDSESSION = 0x0010, 0x0011, 0x0016
SMTO_ABORTIFHUNG = 0x0002
PROCESS_QUERY_LIMITED_INFORMATION = 0x1000
TABS = 3

user32 = ctypes.WinDLL("user32", use_last_error=True)
kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
EnumWindowsProc = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
user32.EnumWindows.argtypes = [EnumWindowsProc, wintypes.LPARAM]
user32.GetWindowThreadProcessId.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.DWORD)]
user32.IsWindowVisible.argtypes = [wintypes.HWND]
user32.PostMessageW.argtypes = [wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM]
user32.SendMessageTimeoutW.argtypes = [wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM, wintypes.UINT,
                                       wintypes.UINT, ctypes.POINTER(ctypes.c_size_t)]
kernel32.OpenProcess.restype = wintypes.HANDLE
kernel32.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
kernel32.CloseHandle.argtypes = [wintypes.HANDLE]
kernel32.QueryFullProcessImageNameW.argtypes = [wintypes.HANDLE, wintypes.DWORD, wintypes.LPWSTR,
                                                ctypes.POINTER(wintypes.DWORD)]


def image_name(pid):
    handle = kernel32.OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, False, pid)
    if not handle:
        return ""
    path, size = ctypes.create_unicode_buffer(1024), wintypes.DWORD(1024)
    found = kernel32.QueryFullProcessImageNameW(handle, 0, path, ctypes.byref(size))
    kernel32.CloseHandle(handle)
    return pathlib.PureWindowsPath(path.value).name.lower() if found else ""


def windows_of_ladybird():
    found = []

    def visit(window, _):
        pid = wintypes.DWORD()
        user32.GetWindowThreadProcessId(window, ctypes.byref(pid))
        if image_name(pid.value).startswith("ladybird"):
            found.append(window)
        return True

    user32.EnumWindows(EnumWindowsProc(visit), 0)
    return found


def running():
    lines = subprocess.run(["tasklist", "/FO", "CSV", "/NH"], capture_output=True, text=True, check=True).stdout
    return sorted({name for line in lines.splitlines() if (name := line.split(",")[0].strip('"')).startswith("ladybird")})


def end_all():
    for name in running():
        subprocess.run(["taskkill", "/F", "/IM", name], capture_output=True)
    wait_for(lambda: not running(), 20)


def wait_for(condition, seconds):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if condition():
            return True
        time.sleep(0.5)
    return False


def read_store(profile):
    """The open tabs, the tabs that a card offers to restore, and how the run is recorded."""
    store = next(profile.rglob("Sessions.db"), None)
    if not store:
        return None
    with tempfile.TemporaryDirectory() as directory:
        for file in store.parent.glob("Sessions.db*"):
            shutil.copy(file, directory)
        database = sqlite3.connect(pathlib.Path(directory) / "Sessions.db")
        try:
            query = "SELECT count(*) FROM SessionTabs JOIN Sessions ON Sessions.id = session_id WHERE active_url LIKE 'http:%' AND "
            open_tabs = database.execute(query + "kind = 0").fetchone()[0]
            offered = database.execute(query + "kind <> 0 AND origin = 1").fetchone()[0]
            clean, unclean_runs = database.execute("SELECT clean_exit, consecutive_unclean_exits FROM SessionLifecycle").fetchone()
        except (sqlite3.Error, TypeError) as error:
            print("   (store not readable yet:", error, ")")
            return None
        finally:
            database.close()
    return {"open": open_tabs, "offered": offered, "recorded": "normal end" if clean else "no normal end", "unclean runs": unclean_runs}


def start(browser, profile, urls):
    subprocess.Popen([browser, "--profile-path", str(profile), *urls], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    if not wait_for(lambda: any(map(user32.IsWindowVisible, windows_of_ladybird())), 60):
        raise SystemExit("FAILED: no window after 60 seconds")


def close(profile):
    for window in windows_of_ladybird():
        if user32.IsWindowVisible(window):
            user32.PostMessageW(window, WM_CLOSE, 0, 0)
    if not wait_for(lambda: not running(), 60):
        print("   did not quit within 60 seconds, still running:", running())
        end_all()


def report_what_still_runs():
    started = time.monotonic()
    if wait_for(lambda: not running(), 15):
        print(f"   everything ended by itself, {time.monotonic() - started:.1f} seconds later")
    else:
        print("   still running after 15 seconds:", running())


def call_off_session_end(profile):
    for message in (WM_QUERYENDSESSION, WM_ENDSESSION):
        for window in windows_of_ladybird():
            answer = ctypes.c_size_t()
            user32.SendMessageTimeoutW(window, message, 0, 0, SMTO_ABORTIFHUNG, 5000, ctypes.byref(answer))
    time.sleep(5)
    print("   still running after the call-off:", running())
    close(profile)


def end_through_restart_manager(profile, browser):
    manager = ctypes.WinDLL("rstrtmgr")
    session, key = wintypes.DWORD(), ctypes.create_unicode_buffer(64)
    files = (wintypes.LPCWSTR * 1)(str(browser))
    print("   start", manager.RmStartSession(ctypes.byref(session), 0, key), end=", ")
    print("register", manager.RmRegisterResources(session, 1, files, 0, None, 0, None), end=", ")
    print("shutdown", manager.RmShutdown(session, 0, None))
    report_what_still_runs()
    manager.RmEndSession(session)
    end_all()


def end_session(profile):
    started = time.monotonic()
    windows = windows_of_ladybird()
    for message, wparam in ((WM_QUERYENDSESSION, 0), (WM_ENDSESSION, 1)):
        refused = 0
        for window in windows:
            answer = ctypes.c_size_t()
            sent = user32.SendMessageTimeoutW(window, message, wparam, 0, SMTO_ABORTIFHUNG, 5000, ctypes.byref(answer))
            refused += message == WM_QUERYENDSESSION and bool(sent) and not answer.value
        if refused:
            print(f"   {refused} of {len(windows)} windows refused")
    print(f"   the messages took {time.monotonic() - started:.1f} seconds")
    report_what_still_runs()
    end_all()


def check(browser, name, end, restores, port):
    print(f"\n{name}, restoring the previous session is {'on' if restores else 'off'}", flush=True)
    profile = pathlib.Path(tempfile.mkdtemp())
    (profile / "config").mkdir()
    (profile / "config" / "Settings.json").write_text(json.dumps({"firstRunComplete": True, "restorePreviousSession": restores}))
    urls = [f"http://127.0.0.1:{port}/page{number}" for number in range(TABS)]
    for run in range(1, 5):
        start(browser, profile, urls if run == 1 else [])
        if run == 1 and not wait_for(lambda: (read_store(profile) or {}).get("open") == TABS, 90):
            print("   the tabs never reached the store")
        time.sleep(10)
        print(f"   run {run}, while open:", read_store(profile), flush=True)
        end(profile)
        print(f"   run {run}, after its end:", read_store(profile), flush=True)
    reports = [str(file.relative_to(profile)) for file in profile.rglob("*") if file.is_file() and "crash" in str(file).lower()]
    print("   files about crashes:", reports, flush=True)


class Pages(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        body = f"<!DOCTYPE html><title>{self.path[1:]}</title>{self.path[1:]}".encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass


def main():
    browser = sys.argv[1]
    end_all()
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Pages)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    run = functools.partial(check, browser, port=server.server_port)
    run("Ordinary close", close, True)
    run("Session end", end_session, True)
    run("Session end", end_session, False)
    run("Session end that is called off, then an ordinary close", call_off_session_end, True)
    run("Restart Manager", functools.partial(end_through_restart_manager, browser=browser), False)


if __name__ == "__main__":
    main()
