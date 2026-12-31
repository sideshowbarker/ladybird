"""Loads five sites once each in the built browser, and checks which of them it shows and which it refuses."""

import subprocess
import sys
import time

from PIL import ImageGrab

from trial import RESULTS, find_window, launch, user32

REFUSED = "Can’t connect securely to "
SITES = {
    "https://example.com/": "Example Domain",
    "https://www.w3.org/": "W3C",
    "https://incomplete-chain.badssl.com/": "incomplete-chain.badssl.com",
    "https://untrusted-root.badssl.com/": REFUSED + "untrusted-root.badssl.com",
    "https://expired.badssl.com/": REFUSED + "expired.badssl.com",
}

RESULTS.mkdir(exist_ok=True)
failed = False
for number, (url, title) in enumerate(SITES.items()):
    with (RESULTS / f"site-{number}.log").open("wb") as output:
        process = launch(f"site-{number}", url, "", output)
        try:
            window = find_window(title, 40)
            time.sleep(2)
            ImageGrab.grab().save(RESULTS / f"site-{number}.png")
            # A page that loaded has its own title, so a refused one can't pass for it.
            wrong = title.startswith(REFUSED) != bool(find_window(REFUSED, 1))
            ok = bool(window) and not wrong
            failed |= not ok
            print("PASS" if ok else "FAIL", url, "|", title, flush=True)
        finally:
            subprocess.run(["taskkill", "/T", "/F", "/PID", str(process.pid)], check=False, capture_output=True)
            process.wait(timeout=20)
sys.exit(int(failed))
