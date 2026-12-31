"""Ends a tab's page process, brings the page back in each way that a user can, and checks that it can be seen and used."""

from pathlib import Path

source = Path("desktop.py").read_text(encoding="utf8").split("\nRESULTS.mkdir(exist_ok=True)\n")[0]
expected_path = 'check(path == ("Qt" if CPU else "layers"), "drawing path", path)'
assert source.count(expected_path) == 1
source = source.replace(expected_path, 'print("Drawing path", path)')
exec(compile(source, "desktop.py", "exec"))

RENDERER = ROOT / "runtime/bin/ladybird-render.exe"


def renderers():
    children = psutil.Process(process.pid).children(recursive=True)
    return [p for p in children if p.is_running() and Path(p.exe()) == RENDERER]


def paste_address(address):
    press("ctrl+l")
    subprocess.run(
        ["pwsh", "-NoProfile", "-Command", "Set-Clipboard -Value $env:TRIAL_URL"],
        env=dict(os.environ, TRIAL_URL=address),
        check=True,
        timeout=10,
    )
    press("ctrl+v")
    time.sleep(0.3)
    press("enter")


def marker_in(image):
    mask = ImageChops.difference(image.convert("RGB"), Image.new("RGB", image.size, "#12ca8e"))
    bands = [band.point(lambda x: 255 if x <= 2 else 0) for band in mask.split()]
    return ImageChops.multiply(ImageChops.multiply(*bands[:2]), bands[2]).getbbox()


def crash(renderer):
    print("Ending page process by PID", renderer.pid)
    renderer.kill()
    renderer.wait(10)
    time.sleep(2)
    image = shot("crashed")
    check(not marker_in(image), "page is covered")
    # The crash screen isn't in the accessibility tree, so it's known by covering the page with something.
    page = image.crop((0, origin[1] - client(window)[1] + 8, image.width, image.height)).convert("L")
    require(len(page.getcolors()) > 8, "crash screen", "recovery", len(page.getcolors()))


def watch_recovery(seconds=6):
    """What the window shows while the page comes back: the page, or a hash of whatever else it is."""
    seen = []
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        image = ImageGrab.grab(client(window))
        what = "page" if marker_in(image) else hash(image.resize((32, 24)).tobytes()) & 0xFFFF
        if not seen or seen[-1][1] != what:
            seen.append((tick(), what))
            image.save(RESULTS / f"{prefix}-frame-{len(seen):02}.png")
        time.sleep(0.03)
    print("Frames", prefix, seen)


def usable(page, old):
    require(
        wait(lambda: page in STATES and STATES[page]["token"] != old, 15),
        "page loaded again",
        "visible and usable",
    )
    watch_recovery()
    image = shot("recovered")
    box = marker_in(image)
    if not check(box, "page is visible"):
        return
    area = client(window)
    state = STATES[page]
    corner = area[0] + box[0], area[1] + box[1]
    link = [round(corner[i % 2] + v * state["scale"]) for i, v in enumerate(state["boxes"]["link"])]
    before = STATES[page]["clicks"]
    click((link[0] + round(20 * SCALE), center(link)[1]))
    check(wait(lambda: STATES[page]["clicks"] > before), "page takes a click", STATES[page]["clicks"])


def sole_renderer():
    pages = renderers()
    require(len(pages) == 1, "one page process", "recovery", [p.pid for p in pages])
    return pages[0]


def by_reload():
    old = STATES["one"]["token"]
    crash(sole_renderer())
    # The crash screen's Reload button has the focus.
    press("enter")
    usable("one", old)


def by_address():
    crash(sole_renderer())
    paste_address(url + "?two")
    usable("two", None)


def by_going_back():
    paste_address(url + "?two")
    require(wait(lambda: "two" in STATES, 15), "second address", "going back")
    time.sleep(1)
    old = STATES["one"]["token"]
    crash(sole_renderer())
    press("alt+left")
    usable("one", old)


def in_the_background():
    first = sole_renderer()
    old = STATES["one"]["token"]
    open_second()
    press("ctrl+shift+tab")
    require(wait(lambda: "Surface one" in window_text(window)), "first tab again", "recovery")
    time.sleep(1)
    crash(first)
    press("f5")
    press("ctrl+tab")
    require(wait(lambda: STATES["one"]["token"] != old, 15), "page loaded in the background", "recovery")
    time.sleep(2)
    press("ctrl+shift+tab")
    usable("one", old)


RESULTS.mkdir(exist_ok=True)
server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), functools.partial(Fixture, directory=ROOT / "pages"))
threading.Thread(target=server.serve_forever, daemon=True).start()
url = f"http://127.0.0.1:{server.server_port}/surface.html"
paths = {}
for label, action in {
    "reload": by_reload,
    "address": by_address,
    "back": by_going_back,
    "background": in_the_background,
}.items():
    stage(label, action, False)
print("Paths", paths, "failures", len(FAILURES))
sys.exit(int(bool(FAILURES)))
