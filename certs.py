"""Loads local and public sites in the built browser, and checks which of them it shows and which it refuses."""

import ctypes
import subprocess
import sys
import time
from ctypes import wintypes

from PIL import ImageGrab

from sites import make_sites
from trial import RESULTS, ROOT, launch, user32, window_text

REFUSED = "Can’t connect securely to "
PUBLIC = [
    ("https://example.com/", "Example Domain", True),
    ("https://www.w3.org/", "W3C", True),
    ("https://incomplete-chain.badssl.com/", "incomplete-chain.badssl.com", True),
    ("https://untrusted-root.badssl.com/", "untrusted-root.badssl.com", False),
    ("https://expired.badssl.com/", "expired.badssl.com", False),
]


def titles():
    found = []

    @ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
    def visit(window, _):
        if user32.IsWindowVisible(window) and window_text(window):
            found.append(window_text(window))
        return True

    user32.EnumWindows(visit, 0)
    return found


def curl(url):
    """If the server answers at all, whatever its certificate."""
    command = ["curl.exe", "-k", "-sS", "-m", "20", "-o", "NUL", "-w", "%{http_code} after %{time_total}s", url]
    result = subprocess.run(command, check=False, capture_output=True, text=True, timeout=40)
    return result.returncode == 0, " ".join((result.stdout + " " + result.stderr).split())


def visit(name, url, title, seconds):
    """Returns "loaded", "refused", or "neither", and the titles of the windows on the screen at that time."""
    with (RESULTS / f"{name}.log").open("wb") as output:
        process = launch(name, url, "", output)
        try:
            deadline = time.monotonic() + seconds
            outcome = "neither"
            while outcome == "neither" and time.monotonic() < deadline:
                time.sleep(0.5)
                shown = titles()
                if any(one.startswith(REFUSED) for one in shown):
                    outcome = "refused"
                elif any(one.startswith(title) for one in shown):
                    outcome = "loaded"
            time.sleep(2)
            shown = titles()
            ImageGrab.grab().save(RESULTS / f"{name}.png")
            return outcome, shown
        finally:
            subprocess.run(["taskkill", "/T", "/F", "/PID", str(process.pid)], check=False, capture_output=True)
            process.wait(timeout=20)


RESULTS.mkdir(exist_ok=True)
sites, install, fetched = make_sites(ROOT / "certificates")
for store, path in install:
    subprocess.run(["certutil", "-f", "-addstore", store, str(path)], check=True, capture_output=True)
    print("installed in", store, path.name)

failed = False
for number, (name, url, title, loads, requests) in enumerate(sites):
    outcome, shown = visit(f"local-{number}", url, title, 40)
    ok = outcome == ("loaded" if loads else "refused") and bool(requests) == loads
    failed |= not ok
    print("PASS" if ok else "FAIL", f"local {number}: {name}: {outcome}, page asked for {len(requests)} times")
    print("  windows:", shown, flush=True)
    if not ok:
        print((RESULTS / f"local-{number}.log").read_text(encoding="utf-8", errors="replace")[-3000:], flush=True)
print("PASS" if fetched else "FAIL", "issuer asked for at its address:", fetched)
failed |= not fetched

# A public server can fail by itself, so what curl gets from it is noted next to each try.
for number, (url, title, loads) in enumerate(PUBLIC):
    expected = "loaded" if loads else "refused"
    for attempt in range(1, 4):
        outcome, shown = visit(f"public-{number}-{attempt}", url, title, 30)
        answers, answer = curl(url)
        verdict = "PASS" if outcome == expected else "UNCLEAR" if outcome == "neither" else "FAIL"
        print(verdict, url, f"try {attempt}: {outcome} | curl: {answer}")
        print("  windows:", shown, flush=True)
        if verdict != "UNCLEAR":
            break
        time.sleep(15)
    failed |= verdict == "FAIL"
sys.exit(int(failed))
