"""Measures the shared GPU memory of dwm.exe while Ladybird shows pages with small layers whose text keeps changing.

Usage: python measure.py <path to ladybird.exe> <file for a picture of the page "still">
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

SECONDS_PER_PAGE = 40
SECONDS_PER_LINE = 10

PAGES = {
    "one": ("one small bar, whose text changes", [0.5]),
    "two": ("two small bars, whose texts change at the same time", [0.5, 0.5]),
    "opaque": ("the same, with opaque bars", [1, 1]),
    "mixed": ("the same, with one opaque and one translucent bar", [1, 0.5]),
    "document": ("text that changes all over the document", []),
    "scrolling": ("the same document, scrolled for as long as it shows", []),
    "still": ("a page that stays the same, with small layers that are scaled and rotated", [1, 0.5, 1, 0.5]),
}
TRANSFORMS = ["none", "none", "scale(1.37)", "rotate(7deg) scale(0.83)"]


def page(name):
    """Each text differs from the others, since Ladybird paints equal tiles only once."""
    still = name == "still"
    bars = "".join(
        f'<div class="bar" style="left: {20 + i % 2 * 420}px; top: {20 + i // 2 * 130}px; background: rgb({i * 60} 60 90 / {opacity});'
        f' transform: {TRANSFORMS[i] if still else "none"}"></div>'
        for i, opacity in enumerate(PAGES[name][1]))
    lines = "".join("<p></p>" for _ in range(40 if name in ("document", "scrolling", "still") else 0))
    large = '<div class="large">large</div>' if still else ""
    return f"""<!DOCTYPE html><title>{name}</title>
        <style>
            body {{ margin: 0; height: 5000px; background: linear-gradient(white, lightblue); }}
            .bar {{ position: fixed; width: 300px; height: 60px; color: white; font: 24px sans-serif; will-change: transform; }}
            .large {{ position: fixed; top: 300px; left: 60px; width: 900px; height: 700px; transform: scale(0.71) rotate(-4deg);
                      transform-origin: 0 0; will-change: transform; font: 40px sans-serif;
                      background: repeating-conic-gradient(rgb(255 200 0 / 0.6) 0 25%, rgb(0 90 200 / 0.6) 0 50%) 0 0 / 40px 40px; }}
            p {{ margin: 0; height: 30px; font: 20px sans-serif; }}
        </style>{bars}{large}{lines}<script>
            let count = 0;
            const changing = [...document.querySelectorAll(".bar, p")];
            function change() {{
                count++;
                changing.forEach((element, index) => element.textContent = `text ${{index}} changed ${{count}} times`);
            }}
            change();
            if ({str(name not in ("scrolling", "still")).lower()}) setInterval(change, 500);
            function scroll(time) {{
                scrollTo(0, 2000 + 1500 * Math.sin(time / 500));
                requestAnimationFrame(scroll);
            }}
            if ({str(name == "scrolling").lower()}) requestAnimationFrame(scroll);
        </script>"""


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


def processor_time():
    """The processor time that dwm.exe has used, in seconds."""
    command = "(Get-Process dwm | Measure-Object CPU -Sum).Sum"
    output = subprocess.run(["powershell", "-NoProfile", "-Command", command], capture_output=True, text=True).stdout
    return float(output.strip() or 0)


def end_browser():
    for name in set(process_ids("ladybird").values()):
        subprocess.run(["taskkill", "/F", "/IM", name], capture_output=True)
    time.sleep(8)


def main():
    browser = sys.argv[1]
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    kept = []
    for name, (description, _) in PAGES.items():
        print(f"\n{name}: {description}", flush=True)
        profile = pathlib.Path(tempfile.mkdtemp())
        (profile / "config").mkdir()
        (profile / "config" / "Settings.json").write_text(json.dumps({"firstRunComplete": True}))
        before, _ = read()
        log = profile / "log.txt"
        with log.open("wb") as output:
            subprocess.Popen([browser, "--profile-path", str(profile), f"http://127.0.0.1:{server.server_port}/{name}"],
                             stdout=output, stderr=output)
        start = time.monotonic()
        time.sleep(5)
        processor_time_before, since = processor_time(), time.monotonic()
        for line in range(1, SECONDS_PER_PAGE // SECONDS_PER_LINE + 1):
            time.sleep(max(0, start + line * SECONDS_PER_LINE - time.monotonic()))
            manager, own = read()
            print(f"  {line * SECONDS_PER_LINE:>3} s: dwm.exe {manager:8.1f} MB ({manager - before:+8.1f}), Ladybird {own:8.1f} MB", flush=True)
        used = processor_time() - processor_time_before
        print(f"  dwm.exe used {used / (time.monotonic() - since):.1%} of a processor", flush=True)
        if name == "still":
            subprocess.run([sys.executable, str(pathlib.Path(__file__).with_name("picture.py")), "take", sys.argv[2]])
        end_browser()
        lines = [line for line in log.read_text(errors="replace").splitlines() if "trial:" in line or "Compositor" in line]
        print("\n".join(f"  {line}" for line in lines[:12]))
        print(f"  {len(lines)} such lines", flush=True)
        kept.append((name, read()[0] - before))
    print("\nWhat dwm.exe kept after Ladybird ended:")
    for name, megabytes in kept:
        print(f"  {name:<9} {megabytes:+8.1f} MB")


main()
