"""Measures the shared GPU memory of dwm.exe while Ladybird shows pages that repaint one or several tiles at a time.

Usage: python repaints.py <path to ladybird.exe>
"""

import collections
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
HERE = pathlib.Path(__file__).parent

# A tile is 1022x510 pixels, so a layer that fills the window has small tiles at its right and bottom edges.
# A transform is given a layer only while it changes in nearly every frame, so these layers move by a pixel all the time.
# A tile is known to be opaque only if one fill of a single color covers it and the few pixels around it that its content
# may reach. So, a small tile is opaque only at the edge of the window, where it's cut off, and a tile of a moving layer
# only if the layer goes on past it. A tile is still shown until it is half the width of the window away.
PAGES = {
    "leaves": "a translucent moving tile, in one surface with an opaque tile of the page, leaves the window and comes back",
    "halves": "an opaque moving tile needs blending only while its layer is moved by half a pixel",
}
COLOR = "hsl(${count * 40 % 360} 60% 50% / ALPHA)"
BACKGROUND = f"`linear-gradient(30deg, {COLOR}, rgb(20 60 90 / ALPHA))`"


def page(name):
    alpha = "1" if name in ("opaque", "document", "scales", "mixed") else "0.6"
    size = "width: 1000px; height: 500px" if name == "one tile" else "width: 100vw; height: 100vh"
    layer = f'<div id="layer" style="position: fixed; left: 0; top: 0; {size}; will-change: transform"><p id="text"></p></div>'
    change_all = f"layer.style.background = {BACKGROUND.replace('ALPHA', alpha)};"
    if name == "part":
        layer = layer.replace("will-change", "background: linear-gradient(30deg, rgb(90 60 20 / 0.6), rgb(20 60 90 / 0.6)); will-change")
        change_all = ""
    if name == "scales":
        layer = layer.replace("will-change", "background: linear-gradient(30deg, rgb(90 60 20), rgb(20 60 90)); will-change")
        change_all = "layer.style.transform = count % 2 ? 'none' : 'scale(0.99)';"
    if name == "mixed":
        layer = layer.replace('<p id="text">', '<p id="bottom" style="position: absolute; left: 0; top: 520px; width: 60%; height: 100px"></p><p id="text">')
        change_all = f"layer.style.background = `linear-gradient(90deg, hsl(${{count * 40 % 360}} 60% 50%) 90%, rgb(20 60 90 / ${{count % 2}}) 95%)`;"
    if name in ("leaves", "halves"):
        # The page's own tile is drawn anew once the layer starts to move, so both tiles are drawn in the same frame.
        left, top, width, height, color, box_left, box_top, moved = (
            (50, 530, 300, 80, "rgb(255 255 255 / 0.5)", 30, 20, 1700) if name == "leaves"
            else (-1100, -600, 4000, 2000, "rgb(0 90 160)", 1400, 800, 0.5))
        layer = f"""<style>
            body {{ background: rgb(255 0 0); }} i {{ position: absolute; width: 60px; height: 30px; background: rgb(0 50 90); }}
            #layer {{ position: fixed; left: {left}px; top: {top}px; width: {width}px; height: {height}px; background: {color}; }}
            </style><i style="left: 700px; top: 550px"></i><div id="layer"><i style="left: {box_left}px; top: {box_top}px"></i></div>
            <script>
                let frame = 0;
                function move() {{
                    frame++;
                    const moved = frame > 120 && Math.floor(frame / 20) % 2 ? {moved} : 0;
                    layer.style.transform = `translateX(${{moved + frame % 2}}px)`;
                    requestAnimationFrame(move);
                }}
                requestAnimationFrame(move);
            </script>"""
        change_all = ""
    if name == "document":
        layer = '<p id="text"></p>'
        change_all = f"document.body.style.background = {BACKGROUND.replace('ALPHA', alpha)};"
    if name == "slides":
        pictures = "".join(f'<svg style="left: {i % 13 * 145}px; top: {i // 13 * 340 + 60}px" viewBox="0 0 10 10"><circle cx="5" cy="5" r="{i % 4 + 1}" fill="hsl({i * 9} 70% 50%)"/></svg>'
                           for i in range(39))
        slides = "".join(f'<div class="slide" style="visibility: {"visible" if i == 0 else "hidden"}">{pictures if i == 0 else i}</div>' for i in range(5))
        layer = f"""<style>
            .slide, svg, #text {{ position: absolute; }} .slide {{ inset: 0; will-change: transform; }} svg {{ width: 120px; }}
            #stage {{ position: absolute; width: 1920px; height: 1080px; transform-origin: 0 0; background: #123; }}
            #text {{ left: 0; bottom: 0; width: 1920px; font-size: 90px; background: rgb(255 255 255 / 0.3); }}
            </style><div id="stage">{slides}<p id="text"></p></div>
            <script>stage.style.transform = `scale(${{Math.min(innerWidth / 1920, innerHeight / 1080)}})`;</script>"""
        change_all = ""
    return f"""<!DOCTYPE html><title>{name}</title>
        <style>body {{ margin: 0; height: 100vh; overflow: hidden; }} p {{ margin: 0; font: 30px sans-serif; }}</style>
        {layer}<script>
            let count = 0;
            function change() {{
                count++;
                {change_all}
                if (document.getElementById("text")) document.getElementById("text").textContent = `changed ${{count}} times `.repeat({6 if name == "slides" else 1});
                if (count % 10 == 0) fetch(`/count/${{count}}`);
            }}
            change();
            setInterval(change, 500);
        </script>"""


class Handler(http.server.BaseHTTPRequestHandler):
    page = ""
    count = 0

    def do_GET(self):
        if self.path.startswith("/count/"):
            Handler.count = int(self.path.rpartition("/")[2])
        content = page(Handler.page).encode() if self.path == "/" else b""
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(content)))
        self.end_headers()
        self.wfile.write(content)

    def log_message(self, *_):
        pass


def process_ids(prefix):
    output = subprocess.run(["tasklist", "/FO", "CSV", "/NH"], capture_output=True, text=True, check=True).stdout
    return {row[1]: row[0] for row in csv.reader(io.StringIO(output)) if row and row[0].lower().startswith(prefix)}


def read():
    """The shared GPU memory of dwm.exe and of the browser, in MB."""
    command = r"(Get-Counter '\GPU Process Memory(*)\Shared Usage').CounterSamples | ForEach-Object { $_.InstanceName + ' ' + $_.RawValue }"
    output = subprocess.run(["powershell", "-NoProfile", "-Command", command], capture_output=True, text=True).stdout
    memory = {}
    for line in output.splitlines():
        instance, _, value = line.strip().rpartition(" ")
        process_id = instance.split("_")[1]
        memory[process_id] = memory.get(process_id, 0) + int(value) / 1048576
    return tuple(sum(memory.get(process_id, 0) for process_id in process_ids(prefix)) for prefix in ("dwm.exe", "ladybird"))


def end_browser():
    for name in set(process_ids("ladybird").values()):
        subprocess.run(["taskkill", "/F", "/IM", name], capture_output=True)
    time.sleep(8)


def main():
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    results = []
    for name, description in PAGES.items():
        print(f"\n{name}: {description}", flush=True)
        Handler.page, Handler.count = name, 0
        profile = pathlib.Path(tempfile.mkdtemp())
        (profile / "config").mkdir()
        (profile / "config" / "Settings.json").write_text(json.dumps({"firstRunComplete": True}))
        before, _ = read()
        log = profile / "log.txt"
        with log.open("wb") as output:
            subprocess.Popen([sys.argv[1], "--profile-path", str(profile), f"http://127.0.0.1:{server.server_port}/"], stdout=output, stderr=output)
        start = time.monotonic()
        for line in range(1, SECONDS_PER_PAGE // SECONDS_PER_LINE + 1):
            time.sleep(max(0, start + line * SECONDS_PER_LINE - time.monotonic()))
            manager, own = read()
            print(f"  {line * SECONDS_PER_LINE:>3} s: dwm.exe {manager:8.1f} MB ({manager - before:+8.1f}), Ladybird {own:8.1f} MB, {Handler.count} changes", flush=True)
        pictures = [str(profile / f"{i}.picture") for i in range(2)]
        for picture in pictures:
            subprocess.run([sys.executable, str(HERE / "picture.py"), "take", picture])
            time.sleep(1.2)
        subprocess.run([sys.executable, str(HERE / "picture.py"), "compare", *pictures])
        if name == "leaves":
            counts = []
            for i in range(12):
                subprocess.run([sys.executable, str(HERE / "picture.py"), "take", pictures[0]])
                content = pathlib.Path(pictures[0]).read_bytes()[8:]
                counts.append("/".join(str(sum(content.count((bytes([value] * 2 + [red, alpha])) * 8) for value in (127, 128) for alpha in (0, 255) for red in reds) * 8)
                                       for reds in ((255,), (127, 128))))
                time.sleep(0.3)
            print(f"  blended/unblended pixels of the translucent tile in 12 pictures: {', '.join(counts)}", flush=True)
        end_browser()
        kept = read()[0] - before
        lines = [line for line in log.read_text(errors="replace").splitlines() if "trial:" in line or "Compositor" in line]
        print("\n".join(f"  {line}" for line in lines[:12]))
        kinds = collections.Counter(line.partition(" shows ")[2] for line in lines if " shows " in line)
        print("\n".join(f"  {count} times: {kind}" for kind, count in kinds.most_common(6)))
        results.append((name, manager - before, kept, Handler.count))
    print("\ndwm.exe, after 40 s and once Ladybird had ended:")
    for name, grown, kept, count in results:
        print(f"  {name:<9} {grown:+8.1f} MB, kept {kept:+8.1f} MB, {count} changes")


main()
