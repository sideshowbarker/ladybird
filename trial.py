"""Downloads a file over a slow link again and again, and tells which downloads stop."""

import concurrent.futures
import json
import os
import re
import shutil
import subprocess
import sys
import time
from pathlib import Path

BROWSER = sys.argv[1]
ROUNDS = int(sys.argv[2])
CASES = sys.argv[3].split(",")
ROOT = Path(__file__).resolve().parent
RESULTS = ROOT / "results"
RATE = 2_300_000
SIZE = 33_400_000
TIMEOUT = int(os.environ.get("TRIAL_TIMEOUT", "80"))
RELEASE = "https://download.ladybird.org/windows/2026.53.2/ladybird-2026.53.2-Windows-x64.exe"
RELEASE_SIZE = 89_574_696
WINDOWS = os.name == "nt"


def describe(path):
    """Tells which parts of an unfinished file have data."""
    ranges = []
    with open(path, "rb") as file:
        offset = 0
        while block := file.read(65536):
            has_data = any(block)
            if not ranges or ranges[-1][2] != has_data:
                ranges.append([offset, 0, has_data])
            offset += len(block)
            ranges[-1][1] = offset
    return f"{path.name}, {offset} bytes, data in " + ", ".join(f"{a}-{b}" for a, b, has_data in ranges if has_data)


def stop(process):
    if WINDOWS:
        subprocess.run(["taskkill", "/PID", str(process.pid), "/T", "/F"], capture_output=True)
    else:
        process.terminate()
    process.wait()


def run(case, number, port):
    name = f"{case}-{number}"
    folder = RESULTS / name
    home = folder / "home"
    profile = folder / "profile"
    (profile / "config").mkdir(parents=True)
    downloads = Path.home() / "Downloads" if WINDOWS else home / "Downloads"
    downloads.mkdir(parents=True, exist_ok=True)
    settings = {"firstRunComplete": True, "backgroundNetworking": {"enabled": False}}
    if case.endswith("-one"):
        settings["configVariables"] = {"downloads.maximum_connections_per_download": 1}
    (profile / "config/Settings.json").write_text(json.dumps(settings))

    protocol = case.split("-")[0]
    environment = dict(os.environ)
    if not WINDOWS:
        environment |= {"HOME": str(home), "QT_QPA_PLATFORM": "offscreen"}
    if protocol == "proxy":
        environment["https_proxy"] = f"http://127.0.0.1:{port}"
        url, size, file_name = RELEASE, RELEASE_SIZE, RELEASE.rsplit("/", 1)[1]
    else:
        url, size, file_name = f"https://localhost:{port}/file-{name}", SIZE, f"file-{name}.zip"

    with open(folder / "server.log", "wb") as server_log, open(folder / "browser.log", "wb") as browser_log:
        server = subprocess.Popen(["node", "server.js", str(port), protocol, str(RATE), str(size)], cwd=ROOT, stdout=server_log, stderr=subprocess.STDOUT)
        time.sleep(1)
        command = [BROWSER, "--profile-path", str(profile), "--certificate", str(ROOT / "cert.out"), url]
        browser = subprocess.Popen(command, env=environment, stdout=browser_log, stderr=subprocess.STDOUT)
        began = time.monotonic()
        path = downloads / file_name
        while time.monotonic() - began < TIMEOUT:
            if path.exists() and path.stat().st_size == size:
                break
            time.sleep(0.25)
        seconds = time.monotonic() - began
        finished = path.exists() and path.stat().st_size == size
        if not finished:
            stem = file_name.rsplit(".", 1)[0]
            left = [describe(part) for part in sorted(downloads.glob(f"*{stem}*")) if part.is_file()]
            (folder / "left.txt").write_text("\n".join(left) + "\n")
            (folder / "processes.txt").write_bytes(subprocess.run(["tasklist", "/V"] if WINDOWS else ["ps", "-ax"], capture_output=True).stdout)
        time.sleep(0.5)
        stop(browser)
        server.terminate()
        server.wait()
    for part in downloads.glob(f"*{file_name.rsplit('.', 1)[0]}*"):
        part.unlink(missing_ok=True)
    shutil.rmtree(profile, ignore_errors=True)
    requests = len(re.findall(r"GET /file-", (folder / "server.log").read_text(errors="replace")))
    return name, finished, seconds, requests


def main():
    shutil.rmtree(RESULTS, ignore_errors=True)
    lines = []
    for number in range(ROUNDS):
        # NB: The release always gets the same file name, so only one of its downloads runs at a time.
        with concurrent.futures.ThreadPoolExecutor(len(CASES)) as pool:
            jobs = [pool.submit(run, case, number, 18600 + index) for index, case in enumerate(CASES)]
            for job in jobs:
                name, finished, seconds, requests = job.result()
                lines.append(f"{'done   ' if finished else 'STOPPED'} {name:14} {seconds:5.1f} s, {requests} requests")
                print(lines[-1], flush=True)
    (RESULTS / "summary.txt").write_text("\n".join(lines) + "\n")
    print(f"{sum(line.startswith('STOPPED') for line in lines)} of {len(lines)} downloads stopped")


main()
