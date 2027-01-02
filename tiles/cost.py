"""Measures the processor time per frame of dwm.exe and each Ladybird process while an ordinary page scrolls.

Usage: python cost.py <path to one ladybird.exe> <path to another ladybird.exe>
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

ROUNDS = 5
SECONDS = 12
PAGE = ("""<!DOCTYPE html><title>cost</title>
    <style>body { margin: 0; padding: 20px; font: 18px sans-serif; background: linear-gradient(white, lightblue); }</style>"""
    + "".join(f"<h2>Part {i}</h2><p>{'An ordinary paragraph with some text in it. ' * 12}</p>" for i in range(60))
    + """<script>
        let frames = 0;
        function frame(time) {
            frames++;
            scrollTo(0, 2000 + 1500 * Math.sin(time / 500));
            if (frames % 20 == 0) fetch(`/frames/${frames}`);
            requestAnimationFrame(frame);
        }
        requestAnimationFrame(frame);
    </script>""").encode()
frames = 0


class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        global frames
        if self.path.startswith("/frames/"):
            frames = int(self.path.rpartition("/")[2])
        content = PAGE if self.path == "/" else b""
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(content)))
        self.end_headers()
        self.wfile.write(content)

    def log_message(self, *_):
        pass


def processor_times():
    command = "Get-Process | Where-Object { $_.Name -like 'ladybird*' -or $_.Name -eq 'dwm' } | ForEach-Object { $_.Name + ' ' + $_.CPU }"
    output = subprocess.run(["powershell", "-NoProfile", "-Command", command], capture_output=True, text=True).stdout
    times = {}
    for line in output.splitlines():
        name, _, seconds = line.strip().rpartition(" ")
        if name:
            times[name] = times.get(name, 0) + float(seconds or 0)
    return times


def end_browser():
    output = subprocess.run(["tasklist", "/FO", "CSV", "/NH"], capture_output=True, text=True).stdout
    for name in {row[0] for row in csv.reader(io.StringIO(output)) if row and row[0].lower().startswith("ladybird")}:
        subprocess.run(["taskkill", "/F", "/IM", name], capture_output=True)
    time.sleep(4)


server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
threading.Thread(target=server.serve_forever, daemon=True).start()
for round_number in range(1, ROUNDS + 1):
    for name, browser in (("without", sys.argv[1]), ("with", sys.argv[2])):
        profile = pathlib.Path(tempfile.mkdtemp())
        (profile / "config").mkdir()
        (profile / "config" / "Settings.json").write_text(json.dumps({"firstRunComplete": True}))
        frames = 0
        log = profile / "log.txt"
        with log.open("wb") as output:
            subprocess.Popen([browser, "--profile-path", str(profile), f"http://127.0.0.1:{server.server_port}/"], stdout=output, stderr=output)
        time.sleep(8)
        before, frames_before, since = processor_times(), frames, time.monotonic()
        time.sleep(SECONDS)
        after, count, seconds = processor_times(), frames - frames_before, time.monotonic() - since
        per_process = ", ".join(f"{name} {(after[name] - before.get(name, 0)) * 1000 / max(count, 1):.2f}" for name in sorted(after))
        print(f"  round {round_number}, {name}: {count / seconds:.1f} frames per second; ms per frame: {per_process}", flush=True)
        end_browser()
        for line in [line for line in log.read_text(errors="replace").splitlines() if "Compositor" in line][:5]:
            print(f"    {line}", flush=True)
