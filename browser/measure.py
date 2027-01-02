"""Measures the shared GPU memory of dwm.exe while Ladybird shows pages with small layers whose text keeps changing.

Usage: python measure.py <path to ladybird.exe>
"""

import csv
import http.server
import io
import json
import pathlib
import subprocess
import sys
import tempfile
import threading
import time

SECONDS_PER_PAGE = 60
SECONDS_PER_LINE = 10

PAGES = {
    "still": (0, "two small bars, whose text stays the same"),
    "one": (1, "one small bar, whose text changes twice a second"),
    "two": (2, "two small bars, whose text changes twice a second at the same time"),
}


def page(name):
    changing = PAGES[name][0]
    bars = "".join(f'<div style="left: {20 + i * 340}px">0</div>' for i in range(1 if name == "one" else 2))
    script = f"""
        let count = 0;
        const bars = [...document.querySelectorAll("div")].slice(0, {changing});
        setInterval(() => {{ count++; for (const bar of bars) bar.textContent = "changed " + count; }}, 500);
    """
    return f"""<!DOCTYPE html><title>{name}</title>
        <style>
            body {{ margin: 0; height: 5000px; background: linear-gradient(white, lightblue); }}
            div {{ position: fixed; top: 20px; width: 300px; height: 60px; background: rgb(0 60 90 / 0.5); color: white;
                   font: 24px sans-serif; will-change: transform; }}
        </style>{bars}<script>{script}</script>"""


class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        name = self.path.strip("/")
        content = page(name).encode() if name in PAGES else b""
        self.send_response(200 if content else 404)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(content)))
        self.end_headers()
        self.wfile.write(content)

    def log_message(self, *_):
        pass


def process_ids(prefix):
    output = subprocess.run(["tasklist", "/FO", "CSV", "/NH"], capture_output=True, text=True, check=True).stdout
    return {row[1]: row[0] for row in csv.reader(io.StringIO(output)) if row and row[0].lower().startswith(prefix)}


def shared_memory():
    """The shared GPU memory of each process, in MB."""
    command = r"(Get-Counter '\GPU Process Memory(*)\Shared Usage').CounterSamples | ForEach-Object { $_.InstanceName + ' ' + $_.RawValue }"
    output = subprocess.run(["powershell", "-NoProfile", "-Command", command], capture_output=True, text=True).stdout
    by_process = {}
    for line in output.splitlines():
        instance, _, value = line.strip().rpartition(" ")
        process_id = instance.split("_")[1]
        by_process[process_id] = by_process.get(process_id, 0) + int(value) / 1048576
    return by_process


def read():
    memory = shared_memory()
    manager = sum(memory.get(process_id, 0) for process_id in process_ids("dwm.exe"))
    browser = sum(memory.get(process_id, 0) for process_id in process_ids("ladybird"))
    return manager, browser


def end_browser():
    for name in set(process_ids("ladybird").values()):
        subprocess.run(["taskkill", "/F", "/IM", name], capture_output=True)
    time.sleep(8)


def main():
    browser = sys.argv[1]
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    kept = []
    for name, (_, description) in PAGES.items():
        print(f"\n{name}: {description}", flush=True)
        profile = pathlib.Path(tempfile.mkdtemp())
        (profile / "config").mkdir()
        (profile / "config" / "Settings.json").write_text(json.dumps({"firstRunComplete": True}))
        before, _ = read()
        subprocess.Popen([browser, "--profile-path", str(profile), f"http://127.0.0.1:{server.server_port}/{name}"],
                         stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        start = time.monotonic()
        for line in range(1, SECONDS_PER_PAGE // SECONDS_PER_LINE + 1):
            time.sleep(max(0, start + line * SECONDS_PER_LINE - time.monotonic()))
            manager, own = read()
            print(f"  {line * SECONDS_PER_LINE:>3} s: dwm.exe {manager:8.1f} MB ({manager - before:+8.1f}), Ladybird {own:8.1f} MB", flush=True)
        end_browser()
        kept.append((name, read()[0] - before))
    print("\nWhat dwm.exe kept after Ladybird ended:")
    for name, megabytes in kept:
        print(f"  {name:<6} {megabytes:+8.1f} MB")


main()
