"""Exercise a real top-level window. All coordinates on this side are physical screen pixels."""

import ctypes as c
import functools
import http.server
import json
import os
import queue
import re
import subprocess
import sys
import threading
import time
import traceback
from ctypes import wintypes as w
from pathlib import Path

import psutil
from PIL import Image, ImageChops, ImageGrab

from trial import RESULTS, ROOT, find_window, launch, press, window_text
from trial import user32 as win

SCALE = float(os.environ["QT_SCALE_FACTOR"])
CPU = sys.argv[1] == "cpu"
STATES = {}
blocked = threading.Event()
release = threading.Event()
FAILURES = []
NAMES = {
    "heading": "Garden",
    "paragraph": "Plant seeds in spring",
    "link": "Seed guide",
    "field": "Notes",
}
win.SetProcessDpiAwarenessContext(c.c_void_p(-4))
win.SystemParametersInfoW(0x2001, 0, None, 0)
win.SetWinEventHook.restype = w.HANDLE
tick = c.WinDLL("kernel32").GetTickCount
tick.restype = w.DWORD
win.GetKeyboardLayout.restype = w.HANDLE
win.GetKeyboardLayoutList.argtypes = [c.c_int, c.POINTER(w.HANDLE)]
imm = c.WinDLL("imm32")
imm.ImmIsIME.argtypes = [w.HANDLE]


class Fixture(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        if self.path != "/hold":
            return super().do_GET()
        blocked.set()
        release.wait(12)
        blocked.clear()
        self.send_response(204)
        self.end_headers()

    def do_POST(self):
        state = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        STATES[state["page"]] = state
        self.send_response(204)
        self.end_headers()


def wait(predicate, seconds=5):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if result := predicate():
            return result
        time.sleep(0.1)
    return None


def record(status, label, evidence=""):
    line = f"{status} {prefix} {label} | {evidence}"
    print(line, flush=True)
    with (RESULTS / "checks.txt").open("a", encoding="utf8") as out:
        print(line, file=out)
    if status == "FAIL":
        FAILURES.append(line)


def check(ok, label, evidence=""):
    record("PASS" if ok else "FAIL", label, evidence)
    return bool(ok)


def client(window):
    rect, point = w.RECT(), w.POINT()
    if not win.GetClientRect(window, c.byref(rect)) or not win.ClientToScreen(
        window, c.byref(point)
    ):
        raise RuntimeError("lost client area")
    return (point.x, point.y, point.x + rect.right, point.y + rect.bottom)


def center(rect):
    x, y, right, bottom = rect
    return ((x + right) // 2, (y + bottom) // 2)


def click(point, right=False):
    win.SetCursorPos(*point)
    time.sleep(0.12)
    win.mouse_event(8 if right else 2, 0, 0, 0, 0)
    win.mouse_event(16 if right else 4, 0, 0, 0, 0)
    time.sleep(0.5)


def type_text(text):
    for ch in text:
        press(ch)


def process_id(window):
    pid = w.DWORD()
    win.GetWindowThreadProcessId(window, c.byref(pid))
    return pid.value


def drawing(window):
    children = []

    @c.WINFUNCTYPE(w.BOOL, w.HWND, w.LPARAM)
    def visit(child, _):
        if win.IsWindowVisible(child):
            children.append(
                (child, win.GetParent(child), process_id(child), client(child))
            )
        return True

    win.EnumChildWindows(window, visit, 0)
    remote = [child for child in children if child[2] != process_id(window)]
    print("visible child windows", children)
    if enabled:
        for child, parent, pid, rect in children:
            if (
                pid == process.pid
                and rect[2] - rect[0] > 350
                and rect[3] - rect[1] > 200
            ):
                direct = tree(child)
                print(
                    "direct HWND",
                    child,
                    [(n["id"], n["type"], n["name"]) for n in direct[:10]],
                )
    return "layers" if remote else "Qt"


class Probe:
    def __init__(self):
        self.answers = queue.Queue()
        self.process = subprocess.Popen(
            [ROOT / "target/debug/check.exe", "probe"],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            encoding="utf8",
        )
        self.log = RESULTS / f"{prefix}-tree.txt"
        threading.Thread(target=self.read, daemon=True).start()

    def read(self):
        with self.log.open("w", encoding="utf8") as out:
            for line in self.process.stdout:
                print(tick(), line, file=out, end="")
                if line.startswith("REPLY "):
                    out.flush()
                    self.answers.put(json.loads(line[6:]))
        self.answers.put({"error": "probe exited"})

    def ask(self, op, **args):
        print(json.dumps(dict(op=op, **args)), file=self.process.stdin, flush=True)
        result = self.answers.get(timeout=40)
        if result and "error" in result:
            check(False, op, result)
            return {}
        return result

    def close(self):
        self.process.stdin.close()
        try:
            check(
                self.process.wait(timeout=10) == 0,
                "checker exit",
                self.process.returncode,
            )
        except subprocess.TimeoutExpired:
            self.process.kill()
            check(False, "checker hung")


def trace_focus(pid, path):
    @c.WINFUNCTYPE(None, w.HANDLE, w.DWORD, w.HWND, w.LONG, w.LONG, w.DWORD, w.DWORD)
    def event(_, kind, hwnd, obj, child, thread, stamp):
        with path.open("a") as out:
            print(
                stamp,
                "EVENT_OBJECT_FOCUS",
                hex(hwnd or 0),
                obj,
                child,
                thread,
                file=out,
            )

    if not win.SetWinEventHook(0x8005, 0x8005, None, event, pid, 0, 0):
        print("No WinEvent trace", c.get_last_error())
        return
    msg = w.MSG()
    while win.GetMessageW(c.byref(msg), None, 0, 0) > 0:
        win.TranslateMessage(c.byref(msg))
        win.DispatchMessageW(c.byref(msg))


def shot(label, image=None):
    image = image if image is not None else ImageGrab.grab(client(window))
    image.save(RESULTS / f"{prefix}-{label}.png")
    if enabled:
        baseline = RESULTS / f"{prefix.replace('on', 'off', 1)}-{label}.png"
        if not check(baseline.exists(), label + " control image"):
            return image
        with Image.open(baseline) as ref:
            if check(
                ref.size == image.size, label + " client size", (ref.size, image.size)
            ):
                delta = ImageChops.difference(ref, image)
                if not check(
                    delta.getbbox() is None, label + " pixels", delta.getbbox()
                ):
                    delta.save(RESULTS / f"diff-{label}.png")
    return image


def geometry():
    global origin
    area = client(window)
    image = ImageGrab.grab(area)
    mask = ImageChops.difference(image, Image.new("RGB", image.size, "#12ca8e"))
    matches = [band.point(lambda x: 255 if x <= 2 else 0) for band in mask.split()]
    box = ImageChops.multiply(ImageChops.multiply(*matches[:2]), matches[2]).getbbox()
    if not box:
        image.save(RESULTS / f"{prefix}-no-marker.png")
        raise RuntimeError("page origin marker is not visible")
    origin = area[0] + box[0], area[1] + box[1]
    state = STATES["one"]
    check(
        abs(state["scale"] - SCALE) < 0.01,
        "devicePixelRatio",
        (state["scale"], origin, area),
    )
    return state


def rect(key, state=None):
    state = state or STATES["one"]
    return [
        round(origin[i % 2] + v * state["scale"])
        for i, v in enumerate(state["boxes"][key])
    ]


def tree(hwnd=None, **args):
    return probe.ask("tree", window=hwnd or window, **args).get("nodes", [])


def document(label, heading="Garden", hwnd=None, hold=False, verify=True):
    for control in (False, True):
        view = label + (" control" if control else " raw")
        result = probe.ask(
            "tree",
            window=hwnd or window,
            control=control,
            verify=verify,
            hold=hold and not control,
        )
        nodes = result.get("nodes", [])
        docs = [n for n in nodes if n["type"] == 50030]
        if verify:
            check(
                result.get("errors") == [],
                view + " reverse edges",
                result.get("errors", [])[:5],
            )
        if not check(len(docs) == 1, view + " document count", len(docs)):
            continue
        doc = docs[0]
        descendants = []
        for n in nodes[nodes.index(doc) + 1 :]:
            if n["depth"] <= doc["depth"]:
                break
            descendants.append(n)
        check(
            any(n["name"] == heading for n in descendants),
            view + " active heading",
            heading,
        )
        if enabled:
            check(
                doc["id"].startswith("page-") and heading in (doc["text"] or ""),
                view + " range",
                doc,
            )
        if label.startswith("position"):
            state = STATES["one"]
            viewport = [
                *origin,
                origin[0] + round(state["width"] * SCALE),
                origin[1] + round(state["height"] * SCALE),
            ]
            check(
                doc["rect"]
                and max(abs(a - b) for a, b in zip(doc["rect"], viewport)) <= 2,
                view + " viewport",
                (doc["rect"], viewport),
            )
            x, y = center(viewport)
            under = next(
                (
                    key
                    for key in NAMES
                    if rect(key)[0] <= x < rect(key)[2]
                    and rect(key)[1] <= y < rect(key)[3]
                ),
                None,
            )
            hit = probe.ask("hit", x=x, y=y)
            check(
                hit.get("name") == NAMES[under] if under else hit.get("type") == 50030,
                view + " viewport center",
                hit,
            )
            for key, name in NAMES.items():
                found = [n for n in descendants if n["name"] == name]
                if not check(len(found) == 1, view + " " + key, found):
                    continue
                actual = found[0]["rect"]
                expected = rect(key)
                check(
                    actual and max(abs(a - b) for a, b in zip(actual, expected)) <= 2,
                    view + " bounds " + key,
                    (actual, expected),
                )
                x, y = center(expected)
                hit = probe.ask("hit", x=x, y=y)
                check(
                    hit.get("name") == name
                    and hit.get("id") == found[0]["id"]
                    and hit.get("rect") == actual,
                    view + " hit " + key,
                    hit,
                )


def focus(label, action, key):
    probe.ask("clear")
    action()
    time.sleep(0.8)
    result = probe.ask("focus")
    events = [e for e in result.get("events", []) if e["pid"] == process.pid]
    current = result.get("current") or {}
    state = STATES["one"]

    def matches(node):
        if node.get("pid") != process.pid:
            return False
        if key == "toolbar":
            return (
                node.get("type") == 50004
                and node["rect"]
                and node["rect"][1] < origin[1]
            )
        return node.get("name") == NAMES[key] and (
            not enabled or node["id"].startswith("page-")
        )

    check(
        not state["active"]
        if key == "toolbar"
        else state["active"] and state["focus"] == key,
        label + " DOM",
        (state["active"], state["focus"]),
    )
    check(matches(current), label + " GetFocusedElement", current)
    check(events and matches(events[-1]), label + " final event", events)
    check(
        not any(
            e["framework"] == "Qt"
            and e["type"] in (50033, 50025, 50026)
            and not e["name"]
            for e in events
        ),
        label + " no extra Qt pane",
        len(events),
    )


def stale(label):
    result = probe.ask("stale")
    for kind in ["element", "range"]:
        if kind == "range" and not enabled and not result.get("hasRange"):
            record("NOT RUN", label + " range", "no Text pattern on control document")
            continue
        status = result.get(kind)
        ok = status and status not in {"80131505", "800705b4", "8001011f"}
        if enabled and label == "tab close":
            ok = status == "80040201"
        check(ok, label + " held " + kind, status)


def composition():
    count = win.GetKeyboardLayoutList(0, None)
    layouts = (w.HANDLE * count)()
    win.GetKeyboardLayoutList(count, layouts)
    available = [value for value in layouts if imm.ImmIsIME(value)]
    if not available:
        record("NOT RUN", "Windows IME", f"no IME in loaded layouts {list(layouts)}")
        return
    original = win.GetKeyboardLayout(win.GetWindowThreadProcessId(window, None))
    win.PostMessageW(window, 0x50, 0, c.c_void_p(available[0]))
    time.sleep(0.4)
    thread = win.GetWindowThreadProcessId(window, None)
    previous = STATES["one"]["value"]
    check(win.GetKeyboardLayout(thread) == available[0], "IME activated", available)
    press("ime")
    press("a")
    press("space")
    press("enter")
    check(
        wait(
            lambda: (
                STATES["one"]["compositions"] > 0 and STATES["one"]["value"] != previous
            )
        ),
        "Windows IME commit",
        STATES["one"],
    )
    win.PostMessageW(window, 0x50, 0, c.c_void_p(original))


def inputs():
    focus("click link", lambda: click(center(rect("link"))), "link")
    check(STATES["one"]["clicks"] == 1, "link activated")
    focus("Tab", lambda: press("tab"), "field")
    focus("Shift+Tab", lambda: press("shift+tab"), "link")
    focus("Ctrl+L", lambda: press("ctrl+l"), "toolbar")
    focus("F6 to page", lambda: press("f6"), "link")
    focus("F6 to toolbar", lambda: press("f6"), "toolbar")
    focus("click field", lambda: click(center(rect("field"))), "field")
    type_text("garden")
    check(
        wait(lambda: STATES["one"]["value"] == "garden"),
        "typing",
        STATES["one"]["value"],
    )
    composition()
    left, top, right, bottom = rect("paragraph")
    y = (top + bottom) // 2
    win.SetCursorPos(left + 1, y)
    win.mouse_event(2, 0, 0, 0, 0)
    for x in range(left + 2, right - 5, 10):
        win.SetCursorPos(x, y)
        time.sleep(0.02)
    win.mouse_event(4, 0, 0, 0, 0)
    time.sleep(0.5)
    check(
        "seeds" in STATES["one"]["selected"],
        "drag selection",
        STATES["one"]["selected"],
    )
    click(center(rect("heading")))
    win.SetCursorPos(*center(rect("paragraph")))
    win.mouse_event(0x800, 0, 0, -120, 0)
    check(wait(lambda: STATES["one"]["scroll"] > 0), "wheel", STATES["one"]["scroll"])
    time.sleep(0.8)
    geometry()
    document("position scrolled")
    press("ctrl+home")
    time.sleep(0.8)


def find_control(text, kind=None, hwnd=None):
    return next(
        (
            n
            for n in tree(hwnd)
            if (not kind or n["type"] == kind)
            and text.lower() in n["name"].replace("&", "").lower()
            and n["rect"]
            and n["rect"][2] > n["rect"][0]
        ),
        None,
    )


def overlays():
    win.SetCursorPos(1, 1)
    time.sleep(0.7)
    plain = ImageGrab.grab(client(window))
    click(center(rect("paragraph")), right=True)
    menu = shot("menu")
    check(
        STATES["one"]["menus"] and ImageChops.difference(plain, menu).getbbox(),
        "context menu over page",
    )
    press("down")
    time.sleep(0.3)
    focused = probe.ask("focus").get("current") or {}
    check(focused.get("type") == 50011, "menu takes input", focused)
    press("escape")
    press("ctrl+f")
    time.sleep(0.6)
    type_text("spring")
    time.sleep(0.6)
    find = shot("find")
    focused = probe.ask("focus").get("current") or {}
    check(
        focused.get("name") == "Find in page"
        and ImageChops.difference(find, plain).getbbox(),
        "find bar takes input",
        focused,
    )
    press("escape")
    time.sleep(0.6)
    click(center(rect("alertButton")))
    win.SetCursorPos(1, 1)
    time.sleep(0.5)
    dialog = shot("alert")
    check(
        not STATES["one"]["alerts"] and ImageChops.difference(dialog, plain).getbbox(),
        "alert over page",
    )
    ok = find_control("OK", 50000)
    if ok:
        click(center(ok["rect"]))
    else:
        press("enter")
    if not check(wait(lambda: STATES["one"]["alerts"]), "alert dismissed", ok):
        press("enter")
    click(center(rect("choice")))
    shot("select")
    press("down")
    press("enter")
    check(wait(lambda: STATES["one"]["choice"] == "May"), "selection popup")
    click(center(rect("animate")))
    win.SetCursorPos(1, 1)
    time.sleep(0.4)
    area = client(window)
    x, y = center(rect("tile"))
    frames = {}
    until = time.monotonic() + 4
    while time.monotonic() < until:
        image = ImageGrab.grab(area)
        pixel = image.getpixel((x - area[0], y - area[1]))
        frames.setdefault("blue" if pixel[2] > pixel[0] else "red", image)
        if len(frames) == 2:
            break
        time.sleep(0.11)
    check(len(frames) == 2, "CSS animation updates", list(frames))
    for color, frame in frames.items():
        shot("animation-" + color, frame)
    click(center(rect("animate")))
    time.sleep(0.5)


def open_second():
    STATES.pop("two", None)
    press("ctrl+t")
    time.sleep(1)
    press("ctrl+l")
    subprocess.run(
        ["pwsh", "-NoProfile", "-Command", "Set-Clipboard -Value $env:TRIAL_URL"],
        env=dict(os.environ, TRIAL_URL=url + "?two"),
        check=True,
        timeout=10,
    )
    press("ctrl+v")
    time.sleep(0.3)
    press("enter")
    if not check(
        wait(lambda: "two" in STATES and "Surface two" in window_text(window), 15),
        "open second tab",
        window_text(window),
    ):
        raise RuntimeError("second page not loaded")
    time.sleep(1)


def bookmarks():
    press("ctrl+d")
    time.sleep(0.7)
    shot("popover")
    type_text("trial")
    press("enter")
    time.sleep(0.7)
    win.SetCursorPos(1, 1)
    open_second()
    time.sleep(0.8)
    without_bar = ImageGrab.grab(client(window))
    win.SetCursorPos(origin[0] + round(55 * SCALE), origin[1] - round(15 * SCALE))
    time.sleep(0.8)
    with_bar = shot("bookmarks")
    left, top, right, _ = client(window)
    strip = (0, origin[1] - top, right - left, origin[1] - top + round(26 * SCALE))
    check(
        ImageChops.difference(with_bar, without_bar).crop(strip).getbbox(),
        "bookmarks bar over page",
    )
    item = find_control("trial", 50000)
    check(
        item and center(item["rect"])[1] >= origin[1],
        "bookmark popover accepted name",
        item,
    )
    if item:
        click(center(item["rect"]))
    else:
        click((origin[0] + round(45 * SCALE), origin[1] + round(14 * SCALE)))
    check(
        wait(lambda: "Surface one" in window_text(window)),
        "bookmarks bar click",
        window_text(window),
    )
    press("ctrl+w")
    time.sleep(0.7)
    win.SetCursorPos(1, 1)


def blocked_page():
    document("before blocking", hold=True)
    release.clear()
    try:
        click(center(rect("hold")))
        if not check(blocked.wait(3), "page blocked in synchronous request"):
            return
        status = probe.ask("stale")
        check(
            blocked.is_set()
            and status.get("element", "missing") is None
            and (not enabled or status.get("range", "missing") is None),
            "read while page blocked",
            status,
        )
    finally:
        release.set()
        wait(lambda: not blocked.is_set())


def tabs(vertical):
    open_second()
    document("second", "Orchard")
    if vertical:
        win.SetCursorPos(origin[0] - round(16 * SCALE), center(client(window))[1])
        time.sleep(1.2)
        shot("vertical")
        tab = find_control("Surface one", 50019)
        if tab:
            check(
                tab["rect"][0] < origin[0] < tab["rect"][2],
                "sidebar expanded over page",
                tab,
            )
            click(center(tab["rect"]))
        else:
            click((origin[0] // 2, origin[1] + round(20 * SCALE)))
    else:
        press("ctrl+shift+tab")
    if not check(
        wait(lambda: "Surface one" in window_text(window)),
        "switch to first",
        window_text(window),
    ):
        press("ctrl+1")
    time.sleep(0.8)
    document("first again")
    press("ctrl+tab")
    time.sleep(1)
    document("before tab close", "Orchard", hold=True)
    closing = threading.Thread(target=press, args=("ctrl+w",))
    closing.start()
    during = [probe.ask("stale") for _ in range(6)]
    closing.join()
    print("Held calls during close", during)
    check(wait(lambda: "Surface one" in window_text(window)), "close second tab")
    time.sleep(1)
    stale("tab close")
    document("after tab close")
    if vertical:
        return
    open_second()
    target = find_control("Surface two", 50019)
    if not check(target, "tab for detach", target):
        press("ctrl+w")
        return
    click(center(target["rect"]), right=True)
    shot("tab-menu")
    press("w")
    moved = (
        find_window("Surface two", 8)
        if wait(lambda: "Surface one" in window_text(window))
        else None
    )
    if not check(
        moved and moved != window and process_id(moved) == process.pid,
        "move to new window",
        moved,
    ):
        press("escape")
        press("ctrl+w")
        return
    time.sleep(0.8)
    document("source after move")
    document("destination", "Orchard", moved, hold=True)
    win.PostMessageW(moved, 0x10, 0, 0)
    check(wait(lambda: not win.IsWindow(moved)), "second window closed")
    stale("window close")
    win.SetForegroundWindow(window)
    document("after window close")


def recovery():
    document("before process exit", hold=True)
    expected = ROOT / "runtime/bin/ladybird-render.exe"
    children = psutil.Process(process.pid).children(recursive=True)
    pages = [p for p in children if p.is_running() and Path(p.exe()) == expected]
    if not check(
        len(pages) == 1,
        "identify sole renderer by process list",
        [(p.pid, p.name()) for p in children],
    ):
        return
    old = STATES["one"]["token"]
    renderer = pages[0]
    print("Ending page process by PID", renderer.pid)
    renderer.kill()
    renderer.wait(10)
    time.sleep(2)
    shot("error")
    button = next(
        (
            n
            for n in tree()
            if n["name"] == "Reload" and n["rect"] and n["rect"][1] >= origin[1]
        ),
        None,
    )
    label = find_control("This tab crashed")
    focused = probe.ask("focus").get("current") or {}
    if focused.get("name") == "Reload":
        button = focused
    check(
        label or (button and button["rect"][1] >= origin[1]),
        "error overlay",
        (label, button),
    )
    if enabled:
        stale("renderer exit")
    if button and button["rect"]:
        click(center(button["rect"]))
    else:
        press("enter")
    if not wait(lambda: STATES["one"]["token"] != old, 8):
        press("f5")
    check(wait(lambda: STATES["one"]["token"] != old, 15), "replacement page loaded")
    time.sleep(1)
    document("replacement")
    shot("reloaded")


def threads():
    data = (RESULTS / f"{prefix}.log").read_text(errors="replace")
    calls = re.findall(
        r"call (\d+) (\d+) (\d+) (\d+) (-?\d+) (\S+) raising=(\d+) live=(\w+)", data
    )
    ui = re.search(r"ui (\d+) agile=false", data)
    requests = re.findall(r"WM_GETOBJECT (\d+) host=", data)
    if not enabled:
        check(not (calls or ui or requests), "no custom provider")
        return
    bad = [v for v in calls if not ui or v[0] != v[1] or v[0] != ui[1]]
    check(
        ui and requests and all(t == ui[1] for t in requests),
        "WM_GETOBJECT on UI thread",
        len(requests),
    )
    check(calls and not bad, "provider calls on UI thread", (len(calls), bad[:5]))
    check(any(v[5] == "range.GetText" for v in calls), "text range called")
    print(
        "Calls during event delivery",
        sum(int(v[6]) > 0 for v in calls),
        "calls on stale objects",
        sum(v[7] == "false" for v in calls),
    )
    check("closed " in data, "provider disconnected on close")


def stage(label, fn):
    try:
        fn()
    except Exception as error:
        check(False, label, repr(error))
        traceback.print_exc()
        ImageGrab.grab().save(RESULTS / f"{prefix}-{label}-failure.png")
        if (
            process.poll() is not None
            or probe.process.poll() is not None
            or isinstance(error, queue.Empty)
        ):
            raise
        press("escape")
        time.sleep(0.5)


def run(on, vertical=False):
    global enabled, prefix, probe, process, window
    enabled = on
    prefix = ("on" if on else "off") + ("-vertical" if vertical else "")
    mode = ("native-cpu" if on else "cpu") if CPU else ("native" if on else "")
    STATES.clear()
    probe = Probe()
    with (RESULTS / f"{prefix}.log").open("wb") as output:
        process = launch(prefix, url, mode, output, vertical)
        window = None
        try:
            window = find_window("Surface one", 50)
            if (
                not window
                or process_id(window) != process.pid
                or not wait(lambda: STATES.get("one"))
            ):
                raise RuntimeError(
                    f"no fixture: window {window}, process {process.poll()}"
                )
            threading.Thread(
                target=trace_focus,
                args=(process.pid, RESULTS / f"{prefix}-events.txt"),
                daemon=True,
            ).start()
            win.ShowWindow(window, 9)
            win.SetForegroundWindow(window)
            win.SetCursorPos(1, 1)
            win.MoveWindow(window, 12, 8, 964, 692, True)
            time.sleep(1.6)
            path = drawing(window)
            paths[prefix] = path
            check(not CPU or path == "Qt", "drawing path", path)
            if on:
                check(
                    path == paths.get(prefix.replace("on", "off", 1)),
                    "same drawing path",
                    paths,
                )
            if path == "Qt" and not CPU:
                record("NOT RUN", "layers", "no visible compositor child")
            tree()
            time.sleep(1)
            geometry()
            if vertical:
                stage("sidebar", lambda: tabs(True))
                return
            shot("plain")
            document("position initial")
            initial = client(window)
            win.MoveWindow(window, 42, 20, 964, 692, True)
            time.sleep(0.9)
            geometry()
            moved = client(window)
            check(moved[:2] != initial[:2], "window moved", (initial, moved))
            document("position moved")
            win.MoveWindow(window, 42, 20, 916, 660, True)
            time.sleep(1)
            geometry()
            resized = client(window)
            check(
                resized[2] - resized[0] != moved[2] - moved[0]
                and resized[3] - resized[1] != moved[3] - moved[1],
                "window resized",
                (moved, resized),
            )
            shot("resized")
            document("position resized")
            stage("overlays", overlays)
            stage("input", inputs)
            stage("blocked", blocked_page)
            stage("recovery", recovery)
            stage("tabs", lambda: tabs(False))
            stage("bookmarks", bookmarks)
        finally:
            if window and win.IsWindow(window):
                win.PostMessageW(window, 0x10, 0, 0)
            try:
                check(process.wait(timeout=25) == 0, "normal exit", process.returncode)
            except subprocess.TimeoutExpired:
                check(False, "browser hung")
                subprocess.run(
                    ["taskkill", "/T", "/F", "/PID", str(process.pid)],
                    timeout=12,
                    check=False,
                )
            probe.close()
            threads()


RESULTS.mkdir(exist_ok=True)
server = http.server.ThreadingHTTPServer(
    ("127.0.0.1", 0), functools.partial(Fixture, directory=ROOT / "pages")
)
threading.Thread(target=server.serve_forever, daemon=True).start()
url = f"http://127.0.0.1:{server.server_port}/surface.html"
print(f"QT_SCALE_FACTOR={SCALE} (Qt scaling, not Windows display scaling)")
paths = {}
for sidebar in (False, True):
    for native in (False, True):
        try:
            run(native, sidebar)
        except Exception as error:  # noqa: BLE001
            check(False, "run", repr(error))
            traceback.print_exc()
            ImageGrab.grab().save(RESULTS / f"{prefix}-failure.png")
print("Paths", paths, "failures", len(FAILURES))
sys.exit(int(bool(FAILURES)))
