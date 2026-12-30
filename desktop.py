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

from trial import RESULTS, ROOT, find_window, launch, press, window_class, window_text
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
win.GetParent.argtypes = [w.HWND]
win.GetParent.restype = w.HWND
win.WindowFromPoint.argtypes = [w.POINT]
win.WindowFromPoint.restype = w.HWND
win.GetKeyboardLayout.restype = w.HANDLE
win.GetKeyboardLayoutList.argtypes = [c.c_int, c.POINTER(w.HANDLE)]
imm = c.WinDLL("imm32")
imm.ImmIsIME.argtypes = [w.HANDLE]
imm.ImmGetDescriptionW.argtypes = [w.HANDLE, w.LPWSTR, w.UINT]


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


class MissingPrerequisite(Exception):
    pass


def require(ok, label, dependent, evidence=""):
    if not check(ok, label, evidence):
        raise MissingPrerequisite(dependent, label)


def popups():
    visible = []

    @c.WINFUNCTYPE(w.BOOL, w.HWND, w.LPARAM)
    def visit(hwnd, _):
        if (
            hwnd != window
            and win.IsWindowVisible(hwnd)
            and process_id(hwnd) == process.pid
        ):
            visible.append(hwnd)
        return True

    win.EnumWindows(visit, 0)
    return visible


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
    hwnd = win.WindowFromPoint(w.POINT(*point))
    chain = []
    while hwnd and hwnd not in [row[0] for row in chain]:
        chain.append((hwnd, window_class(hwnd), process_id(hwnd)))
        hwnd = win.GetParent(hwnd)
    print(tick(), "WindowFromPoint", point, "right" if right else "left", chain)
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


def windows(hwnd):
    children = []

    @c.WINFUNCTYPE(w.BOOL, w.HWND, w.LPARAM)
    def visit(child, _):
        if win.IsWindowVisible(child):
            children.append(
                (
                    child,
                    win.GetParent(child),
                    process_id(child),
                    client(child),
                    window_class(child),
                )
            )
        return True

    win.EnumChildWindows(hwnd, visit, 0)
    return children


def drawing(window):
    children = windows(window)
    print("visible child windows", children)
    return "layers" if any(row[2] != process.pid for row in children) else "Qt"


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
        try:
            result = self.answers.get(timeout=15)
        except queue.Empty:
            self.process.kill()
            self.process.wait(timeout=3)
            raise
        if result and "error" in result:
            check(False, op, result)
            return {}
        return result

    def close(self):
        if self.process.poll() is not None:
            return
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
        if not baseline.exists():
            record("NOT RUN", label + " pixels", "no matching control image")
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


def dump(label, nodes):
    print("TREE", prefix, label, len(nodes))
    for n in nodes:
        print(
            n["depth"],
            n["runtime"],
            hex(n["hwnd"]),
            n["type"],
            repr(n["name"]),
            n["id"],
            n["rect"],
        )


def direct(label, hwnd, heading, hold):
    if not enabled:
        return []
    children = windows(hwnd)
    print(label, "HWND, parent, PID, bounds, class", children)
    surfaces = []
    remote = [row for row in children if row[2] != process.pid]
    if heading:
        check(
            bool(remote) == (not CPU) and all(row[1] == hwnd for row in remote),
            label + " drawing path and parent",
            remote,
        )
    for child, parent, pid, area, _ in children:
        if pid != process.pid or area[2] - area[0] < 350 or area[3] - area[1] < 200:
            continue
        nodes = tree(child, textProbe=label == "position initial")
        if nodes and nodes[0]["id"].startswith("page-"):
            dump(f"{label} direct {child}", nodes)
            surfaces.append((child, nodes))
            check(
                parent == hwnd
                and not any(row[1] == child and row[2] != pid for row in children),
                label + " separate page and Compositor windows",
                (child, parent),
            )
        else:
            dump(f"{label} unrecognized direct {child}", nodes)
    if not check(len(surfaces) == 1, label + " direct page window", len(surfaces)):
        return []
    child, nodes = surfaces[0]
    return tree(child, hold=True) if hold else nodes


def positions(view, doc, descendants):
    state = STATES["one"]
    viewport = [
        *origin,
        origin[0] + round(state["width"] * SCALE),
        origin[1] + round(state["height"] * SCALE),
    ]

    def close(a, b):
        return a and max(abs(x - y) for x, y in zip(a, b)) <= 2

    if not doc:
        record("NOT RUN", view + " viewport bounds", "no document")
    elif not enabled and doc["rect"] and not close(doc["rect"], viewport):
        record("KNOWN", view + " Qt document size", (doc["rect"], viewport))
    else:
        check(close(doc["rect"], viewport), view + " viewport", (doc["rect"], viewport))

    x, y = center(viewport)
    under = next(
        (
            key
            for key in NAMES
            if rect(key)[0] <= x < rect(key)[2] and rect(key)[1] <= y < rect(key)[3]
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
        expected = rect(key)
        x, y = center(expected)
        hit = probe.ask("hit", x=x, y=y)
        if not descendants:
            record("NOT RUN", view + " bounds " + key, "no document subtree")
            check(hit.get("name") == name, view + " hit " + key, hit)
            continue
        found = [n for n in descendants if n["name"] == name]
        candidates = found
        if not enabled and key == "paragraph" and len(found) == 2:
            i = descendants.index(found[0])
            if (
                descendants[i + 1] == found[1]
                and found[1]["depth"] == found[0]["depth"] + 1
            ):
                record(
                    "KNOWN",
                    view + " Qt paragraph and text share a name",
                    [n["rect"] for n in found],
                )
                found = found[:1]
        if check(len(found) == 1, view + " " + key, len(found)):
            actual = found[0]["rect"]
            check(close(actual, expected), view + " bounds " + key, (actual, expected))
        else:
            record("NOT RUN", view + " bounds " + key, "ambiguous or missing element")
        check(
            hit.get("name") == name
            and any(
                n["runtime"]
                and n["runtime"] == hit.get("runtime")
                and n["rect"] == hit.get("rect")
                for n in candidates
            ),
            view + " hit " + key,
            hit,
        )


def ranges(doc):
    data = doc.get("probe", {})
    if not check(
        data and "error" not in data, "direct text probe", data.get("error", "")
    ):
        record("NOT RUN", "text range checks", "probe failed")
        return
    check(
        data.get("selected")
        and data.get("caret") == 0
        and data.get("selection") == ""
        and "Garden" in data.get("visible", ""),
        "selection, caret and visible range",
        data,
    )
    units = data.get("units", [])
    check(
        len(units) == 5
        and all(
            fwd == 1
            and back == -1
            and equal
            and text
            and expanded == text
            and (unit == 6 or (moved == 1 and second != text))
            for unit, fwd, text, back, equal, expanded, moved, second in units
        ),
        "move, expand and compare text ranges",
        units,
    )
    blocks = data.get("blocks", [])
    check(
        len(blocks) >= 4
        and blocks[0] == ["Garden", "Garden", "Garden", 70001]
        and all(name == enclosing for name, _, enclosing, _ in blocks),
        "heading style and child ranges",
        blocks,
    )


def document(label, heading="Garden", hwnd=None, hold=False, initial=False):
    hwnd = hwnd or window
    before = len(FAILURES)
    trees = {}
    held = False
    surface = direct(label, hwnd, heading, hold)
    direct_docs = [n for n in surface if n["type"] == 50030]
    if enabled and label == "position initial":
        if len(direct_docs) == 1:
            ranges(direct_docs[0])
        else:
            record("NOT RUN", "direct text probe", "ambiguous or missing document")
    if surface:
        check(
            len(direct_docs) == int(bool(heading)),
            label + " direct document count",
            len(direct_docs),
        )
    for control in (False, True):
        view = label + (" control" if control else " raw")
        result = probe.ask(
            "tree",
            window=hwnd,
            control=control,
            verify=True,
            hold=hold and not control and not surface,
        )
        nodes = result.get("nodes", [])
        trees[view] = nodes
        docs = [n for n in nodes if n["type"] == 50030]
        check(
            result.get("errors") == [],
            view + " reverse edges",
            result.get("errors", [])[:5],
        )
        check(len(docs) == int(bool(heading)), view + " document count", len(docs))
        if not heading:
            continue
        if not control:
            held_docs = direct_docs if surface else docs
            held = (
                hold
                and len(held_docs) == 1
                and (not enabled or held_docs[0].get("text") is not None)
            )
        if enabled and len(docs) == 1 and len(direct_docs) == 1:
            check(
                docs[0]["runtime"] and docs[0]["runtime"] == direct_docs[0]["runtime"],
                view + " same direct document",
                docs[0]["runtime"],
            )
        source = nodes if docs else surface
        doc = next(iter(docs or direct_docs), None)
        descendants = []
        if doc:
            for n in source[source.index(doc) + 1 :]:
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
                    doc["text"],
                )
        else:
            record("NOT RUN", view + " contents", "document missing")
        if label.startswith("position"):
            positions(view, doc, descendants)
    if initial or len(FAILURES) > before:
        for name, nodes in trees.items():
            dump(name, nodes)
    return held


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

    ready = check(
        not state["active"]
        if key == "toolbar"
        else state["active"] and state["focus"] == key,
        label + " DOM",
        (state["active"], state["focus"]),
    )
    if not ready:
        record("NOT RUN", label + " focus checks", "DOM focus did not move")
        return False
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
        events,
    )
    return True


def stale(label, held):
    if not held:
        record(
            "NOT RUN", label + " held element and range", "could not hold one document"
        )
        return
    result = probe.ask("stale")
    for kind in ["element", "range"]:
        if kind == "range" and not enabled and not result.get("hasRange"):
            record("NOT RUN", label + " range", "no Text pattern on control document")
            continue
        status = result.get(kind)
        ok = status and status not in {"80131505", "800705b4", "8001011f"}
        if enabled:
            ok = status == "80040201"
        check(ok, label + " held " + kind, status)


def composition():
    count = win.GetKeyboardLayoutList(0, None)
    layouts = (w.HANDLE * count)()
    win.GetKeyboardLayoutList(count, layouts)
    available = []
    for value in layouts:
        description = c.create_unicode_buffer(256)
        if (
            value
            and value & 0xFFFF == 0x0411
            and imm.ImmIsIME(value)
            and imm.ImmGetDescriptionW(value, description, 256)
        ):
            available.append((value, description.value))
    if not available:
        record(
            "NOT RUN",
            "Windows IME",
            f"no Japanese IME in loaded layouts {list(layouts)}",
        )
        return
    thread = win.GetWindowThreadProcessId(window, None)
    original = win.GetKeyboardLayout(thread)
    layout, name = available[0]
    try:
        win.PostMessageW(window, 0x50, 0, c.c_void_p(layout))
        if not wait(lambda: win.GetKeyboardLayout(thread) == layout, 2):
            record("NOT RUN", "Windows IME", f"could not activate {name}")
            return
        previous = STATES["one"]["value"]
        press("ime")
        press("a")
        press("space")
        press("enter")
        check(
            wait(
                lambda: (
                    STATES["one"]["compositions"] and STATES["one"]["value"] != previous
                )
            ),
            "Windows IME commit",
            (name, STATES["one"]),
        )
    finally:
        win.PostMessageW(window, 0x50, 0, c.c_void_p(original))
        check(
            wait(lambda: win.GetKeyboardLayout(thread) == original, 2),
            "restore keyboard layout",
        )


def inputs():
    link = focus("click link", lambda: click(center(rect("link"))), "link")
    check(STATES["one"]["clicks"] == 1, "link activated")
    field = link and focus("Tab", lambda: press("tab"), "field")
    if not link:
        record("NOT RUN", "Tab", "link not focused")
    if field:
        link = focus("Shift+Tab", lambda: press("shift+tab"), "link")
    else:
        record("NOT RUN", "Shift+Tab", "field not focused")
        link = False
    toolbar = focus("Ctrl+L", lambda: press("ctrl+l"), "toolbar")
    if toolbar and link and focus("F6 to page", lambda: press("f6"), "link"):
        focus("F6 to toolbar", lambda: press("f6"), "toolbar")
    else:
        if not (link and toolbar):
            record("NOT RUN", "F6 to page", "missing focus prerequisite")
        record("NOT RUN", "F6 to toolbar", "link not focused")
    if not focus("click field", lambda: click(center(rect("field"))), "field"):
        record("NOT RUN", "typing and IME", "field not focused")
        return
    type_text("garden")
    if check(
        wait(lambda: STATES["one"]["value"] == "garden"),
        "typing",
        STATES["one"]["value"],
    ):
        composition()
    else:
        record("NOT RUN", "Windows IME", "typing failed")


def drag():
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


def scroll():
    click(center(rect("heading")))
    win.SetCursorPos(*center(rect("paragraph")))
    win.mouse_event(0x800, 0, 0, -120, 0)
    require(
        wait(lambda: STATES["one"]["scroll"] > 0),
        "wheel",
        "position scrolled",
        STATES["one"]["scroll"],
    )
    time.sleep(0.8)
    geometry()
    document("position scrolled")
    press("ctrl+home")
    require(
        wait(lambda: STATES["one"]["scroll"] == 0), "scroll back", "position restored"
    )
    time.sleep(0.8)
    geometry()
    document("position restored")


def find_control(text, kind=None, hwnd=None, within=""):
    return next(
        (
            n
            for n in tree(hwnd)
            if (not kind or n["type"] == kind)
            and text == n["name"].replace("&", "")
            and within in n["id"]
            and n["rect"]
            and n["rect"][2] > n["rect"][0]
        ),
        None,
    )


def no_overlays():
    nodes = tree()
    return (
        nodes
        and not popups()
        and not any(
            "LadybirdFindInPageBar" in n["id"]
            or "LadybirdJavaScriptDialogOverlay" in n["id"]
            for n in nodes
        )
    )


def dismiss():
    win.SetCursorPos(1, 1)
    for _ in range(3):
        if no_overlays():
            return True
        press("escape")
        time.sleep(0.4)
    return no_overlays()


def context_menu():
    old = STATES["one"]["token"]
    click(center(rect("paragraph")), right=True)
    require(
        wait(lambda: STATES["one"]["menus"] and popups(), 3),
        "context menu over page",
        "menu Reload",
    )
    shot("menu")
    press("down")
    press("enter")
    require(
        wait(lambda: STATES["one"]["token"] != old, 8),
        "menu Reload",
        "after menu reload",
    )
    time.sleep(0.8)
    check(no_overlays(), "menu closed")
    document("menu reload")


def find():
    press("ctrl+f")
    time.sleep(0.6)
    focused = probe.ask("focus").get("current") or {}
    require(
        focused.get("name") == "Find in page"
        and "LadybirdFindInPageBar" in focused["id"],
        "find bar takes input",
        "find text and dismiss",
        focused,
    )
    type_text("spring")
    time.sleep(0.6)
    shot("find")
    press("escape")
    check(wait(no_overlays, 3), "find bar closed")


def alert():
    click(center(rect("alertButton")))
    win.SetCursorPos(1, 1)
    time.sleep(0.5)
    ok = wait(
        lambda: find_control("OK", 50000, within="LadybirdJavaScriptDialogOverlay"), 3
    )
    require(ok and not STATES["one"]["alerts"], "alert over page", "dismiss alert", ok)
    shot("alert")
    click(center(ok["rect"]))
    check(
        wait(lambda: STATES["one"]["alerts"] == 1 and no_overlays()),
        "alert dismissed",
        ok,
    )


def select():
    click(center(rect("choice")))
    require(wait(popups, 3), "select popup opened", "select May")
    shot("select")
    press("m")
    press("enter")
    check(
        wait(lambda: STATES["one"]["choice"] == "May" and not popups()),
        "selection popup",
        STATES["one"]["choice"],
    )


def animation():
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
    if not check(len(frames) == 2, "CSS animation updates", list(frames)):
        record("NOT RUN", "animation pixels", "incomplete animation")
        return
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
        raise MissingPrerequisite("second tab checks", "second page not loaded")
    time.sleep(1)


def bookmarks():
    press("ctrl+d")
    time.sleep(0.7)
    popup = wait(popups, 3)
    require(popup, "bookmark popover opened", "popover click and bookmarks bar")
    shot("popover")
    type_text("trial")
    done = next(
        (
            node
            for hwnd in popup
            if (
                node := find_control("Done", 50000, hwnd, "LadybirdBookmarkPopoverDone")
            )
        ),
        None,
    )
    if not done:
        done = find_control("Done", 50000, within="LadybirdBookmarkPopoverDone")
    if check(done, "bookmark Done button", done):
        click(center(done["rect"]))
        check(wait(lambda: not popups(), 2), "popover Done click")
    else:
        record("NOT RUN", "popover Done click", "button missing")
    if popups():
        press("enter")
    require(wait(no_overlays, 3), "bookmark popover closed", "bookmarks bar")
    win.SetCursorPos(1, 1)
    open_second()
    time.sleep(0.8)
    without_bar = ImageGrab.grab(client(window))
    win.SetCursorPos(origin[0] + round(55 * SCALE), origin[1] - round(15 * SCALE))
    time.sleep(0.8)
    with_bar = shot("bookmarks")
    left, top, right, _ = client(window)
    strip = (0, origin[1] - top, right - left, origin[1] - top + round(26 * SCALE))
    require(
        ImageChops.difference(with_bar, without_bar).crop(strip).getbbox(),
        "bookmarks bar over page",
        "bookmark click",
    )
    item = find_control("trial", 50000)
    require(
        item and center(item["rect"])[1] >= origin[1],
        "bookmark popover accepted name",
        "bookmark click",
        item,
    )
    click(center(item["rect"]))
    check(
        wait(lambda: "Surface one" in window_text(window)),
        "bookmarks bar click",
        window_text(window),
    )
    press("ctrl+w")
    time.sleep(0.7)
    win.SetCursorPos(1, 1)


def blocked_page():
    held = document("before blocking", hold=True)
    release.clear()
    try:
        click(center(rect("hold")))
        require(
            blocked.wait(3), "page blocked in synchronous request", "read while blocked"
        )
        if not held:
            record("NOT RUN", "read while blocked", "could not hold one document")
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
        require(
            tab and tab["rect"][0] < origin[0] < center(tab["rect"])[0],
            "sidebar expanded over page",
            "sidebar click and tab close",
            tab,
        )
        click(center(tab["rect"]))
    else:
        press("ctrl+shift+tab")
    require(
        wait(lambda: "Surface one" in window_text(window)),
        "switch to first",
        "first again and close second",
        window_text(window),
    )
    win.SetCursorPos(1, 1)
    time.sleep(0.8)
    document("first again")
    press("ctrl+tab")
    require(
        wait(lambda: "Surface two" in window_text(window)),
        "switch back to second",
        "close second",
    )
    time.sleep(0.8)
    held = document("before tab close", "Orchard", hold=True)
    closing = threading.Thread(target=press, args=("ctrl+w",))
    closing.start()
    if held:
        print("Held calls during close", [probe.ask("stale") for _ in range(6)])
    else:
        record("NOT RUN", "calls during close", "could not hold one document")
    closing.join()
    require(
        wait(lambda: "Surface one" in window_text(window)),
        "close second tab",
        "after tab close",
    )
    time.sleep(1)
    stale("tab close", held)
    document("after tab close")


def detach():
    open_second()
    target = find_control("Surface two", 50019)
    require(target, "tab for detach", "move and close window", target)
    click(center(target["rect"]), right=True)
    require(wait(popups, 2), "tab menu opened", "move and close window")
    shot("tab-menu")
    press("w")
    moved = (
        find_window("Surface two", 8)
        if wait(lambda: "Surface one" in window_text(window))
        else None
    )
    require(
        moved and moved != window and process_id(moved) == process.pid,
        "move to new window",
        "source, destination and window close",
        moved,
    )
    time.sleep(0.8)
    document("source after move")
    held = document("destination", "Orchard", moved, hold=True)
    win.PostMessageW(moved, 0x10, 0, 0)
    require(
        wait(lambda: not win.IsWindow(moved)),
        "second window closed",
        "after window close",
    )
    stale("window close", held)
    win.SetForegroundWindow(window)
    document("after window close")


def recovery():
    held = document("before process exit", hold=True)
    expected = ROOT / "runtime/bin/ladybird-render.exe"
    children = psutil.Process(process.pid).children(recursive=True)
    pages = [p for p in children if p.is_running() and Path(p.exe()) == expected]
    if not check(
        len(pages) == 1,
        "identify sole renderer by process list",
        [(p.pid, p.name()) for p in children],
    ):
        raise MissingPrerequisite("renderer exit and replacement", "no sole renderer")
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
        stale("renderer exit", held)
        document("renderer gone", heading=None)
    else:
        for control in (False, True):
            nodes = tree(control=control)
            print(
                "Qt documents under crash overlay",
                [n for n in nodes if n["type"] == 50030],
            )
    require(
        button and button["rect"] and button["rect"][1] >= origin[1],
        "crash Reload button",
        "replacement checks",
        button,
    )
    click(center(button["rect"]))
    require(
        wait(lambda: STATES["one"]["token"] != old, 15),
        "replacement page loaded",
        "replacement checks",
    )
    time.sleep(1)
    document("replacement")
    shot("reloaded")


def threads():
    data = (RESULTS / f"{prefix}.log").read_text(errors="replace")
    events = RESULTS / f"{prefix}-events.txt"
    if events.exists():
        print(prefix, "Win32 focus", events.read_text())
    for line in data.splitlines():
        if line.startswith(
            ("snapshot ", "page hwnd=", "focus ", "click ", "Qt focus ")
        ):
            print(prefix, line)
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
    if any(v[5] == "DocumentRange" for v in calls):
        check(any(v[5] == "range.GetText" for v in calls), "text range called")
    else:
        record("NOT RUN", "text range called", "no document range available")
    print(
        "Calls during event delivery",
        sum(int(v[6]) > 0 for v in calls),
        "calls on stale objects",
        sum(v[7] == "false" for v in calls),
    )
    check("closed " in data, "provider disconnected on close")


def resize():
    shot("plain")
    initial = client(window)
    win.MoveWindow(window, 42, 20, 964, 692, True)
    time.sleep(0.9)
    prior = geometry()
    moved = client(window)
    if check(moved[:2] != initial[:2], "window moved", (initial, moved)):
        document("position moved")
    else:
        record("NOT RUN", "position moved", "move failed")
    win.MoveWindow(window, 42, 20, 916, 660, True)
    time.sleep(1)
    require(
        wait(
            lambda: (
                STATES["one"]["width"] != prior["width"]
                and STATES["one"]["boxes"]["heading"][0] != prior["boxes"]["heading"][0]
            )
        ),
        "fixture reflowed",
        "position resized",
    )
    geometry()
    resized = client(window)
    require(
        resized[2] - resized[0] != moved[2] - moved[0]
        and resized[3] - resized[1] != moved[3] - moved[1],
        "window resized",
        "position resized",
        (moved, resized),
    )
    shot("resized")
    document("position resized")


def reload_page():
    old = STATES["one"]["token"]
    held = document("before reload", hold=True)
    press("f5")
    require(
        wait(lambda: STATES["one"]["token"] != old, 10),
        "F5 loads new page",
        "after reload",
    )
    time.sleep(1)
    if enabled:
        stale("reload", held)
    document("after reload")
    shot("reload")


def stage(label, action, on):
    global enabled, prefix, probe, process, window
    enabled = on
    prefix = ("on-" if on else "off-") + label
    vertical = label == "vertical"
    mode = ("native-cpu" if on else "cpu") if CPU else ("native" if on else "")
    STATES.clear()
    window = None
    before = len(FAILURES)
    probe = Probe()
    with (RESULTS / f"{prefix}.log").open("wb") as output:
        process = launch(prefix, url, mode, output, vertical)
        try:
            window = find_window("Surface one", 20)
            require(
                window
                and process_id(window) == process.pid
                and wait(lambda: STATES.get("one")),
                "fixture opened",
                label,
                (window, process.poll()),
            )
            if label == "input":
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
            check(path == ("Qt" if CPU else "layers"), "drawing path", path)
            if on:
                control = paths.get(prefix.replace("on-", "off-", 1))
                if control:
                    check(path == control, "same drawing path", control)
                else:
                    record("NOT RUN", "same drawing path", "control run missing")
            require(dismiss(), "no dialogs, popups or find bar", label)
            time.sleep(0.8)
            state = geometry()
            require(
                not any(
                    state[k]
                    for k in (
                        "scroll",
                        "clicks",
                        "alerts",
                        "menus",
                        "value",
                        "selected",
                    )
                )
                and state["choice"] == "April"
                and win.GetForegroundWindow() == window,
                "clean fixture",
                label,
                state["token"],
            )
            if label in ("resize", "vertical"):
                document(
                    "position initial" if not vertical else "vertical initial",
                    initial=True,
                )
            action()
        except MissingPrerequisite as error:
            record("NOT RUN", *error.args)
        except Exception as error:  # noqa: BLE001
            check(False, label, repr(error))
            record("NOT RUN", label + " remaining checks", "stage interrupted")
            traceback.print_exc()
        finally:
            try:
                if (
                    window
                    and win.IsWindow(window)
                    and process_id(window) == process.pid
                ):
                    if len(FAILURES) > before:
                        ImageGrab.grab().save(RESULTS / f"{prefix}-failure.png")
                        if probe.process.poll() is None:
                            dump("stage failure raw", tree())
                            dump("stage failure control", tree(control=True))
                            for hwnd in popups():
                                dump(f"popup {hwnd}", tree(hwnd))
                    if probe.process.poll() is None:
                        check(dismiss(), "dialogs, popups and find bar closed")
            finally:
                if (
                    window
                    and win.IsWindow(window)
                    and process_id(window) == process.pid
                ):
                    win.PostMessageW(window, 0x10, 0, 0)
                try:
                    check(
                        process.wait(timeout=10) == 0, "normal exit", process.returncode
                    )
                except subprocess.TimeoutExpired:
                    check(False, "browser hung")
                    subprocess.run(
                        ["taskkill", "/T", "/F", "/PID", str(process.pid)],
                        timeout=12,
                        check=False,
                    )
                    process.wait(timeout=5)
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
stages = {
    "resize": resize,
    "reload": reload_page,
    "menu": context_menu,
    "find": find,
    "alert": alert,
    "select": select,
    "animation": animation,
    "input": inputs,
    "drag": drag,
    "scroll": scroll,
    "blocked": blocked_page,
    "recovery": recovery,
    "tabs": lambda: tabs(False),
    "move": detach,
    "bookmarks": bookmarks,
    "vertical": lambda: tabs(True),
}
for label, action in stages.items():
    for native in (False, True):
        try:
            stage(label, action, native)
        except Exception as error:  # noqa: BLE001
            check(False, "stage", repr(error))
            traceback.print_exc()
print("Paths", paths, "failures", len(FAILURES))
sys.exit(int(bool(FAILURES)))
