"""Runs the page test that leaves a tab stuck, with its neighbors, again and again for some minutes, and counts the
stuck tabs: those in which a later test never gets to start, as the tab doesn't navigate any more."""

import argparse
import os
import re
import subprocess
import sys
import time

TEST = "Text/input/SiteIsolation/iframe/remote-iframe-removed-while-coming-back-to-this-process.html"
NEIGHBORS = "Text/input/SiteIsolation/iframe/remote-iframe-*.html"
LINE = re.compile(r"\[ *(\d+)\] +(\d+)/\d+: +(Start|Finish) (\S+?\.\w+)(?:\?\S*)?(?: .*?)?(?:: (\d+)ms)?\s*$")
UNRESPONSIVE = re.compile(r"Timeout during pre-navigation for (\S+?),")


def count(lines, timeout):
    unresponsive = {m.group(1) for line in lines if (m := UNRESPONSIVE.search(line))}
    runs, stuck, last, views = 0, [], {}, set()
    for line in lines:
        m = LINE.search(line)
        if not m or m.group(3) != "Finish":
            continue
        view, name, milliseconds = m.group(1), m.group(4), int(m.group(5) or 0)
        if name == TEST:
            runs += 1
        if name in unresponsive and milliseconds >= timeout * 1000:
            if view not in views:
                stuck.append((view, last.get(view), name))
            views.add(view)
        else:
            last[view] = name
    return runs, stuck


def stop(process):
    if os.name == "nt":
        subprocess.run(["taskkill", "/PID", str(process.pid), "/T", "/F"], capture_output=True)
    else:
        process.kill()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--program")
    parser.add_argument("--name")
    parser.add_argument("--minutes", type=float)
    parser.add_argument("--jobs", type=int, default=6)
    parser.add_argument("--timeout", type=int, default=60)
    parser.add_argument("--logs")
    parser.add_argument("--parse", nargs="*")
    arguments = parser.parse_args()

    if arguments.parse:
        for path in arguments.parse:
            with open(path, encoding="utf-8", errors="replace") as log:
                print(os.path.basename(path), *count(log.readlines(), arguments.timeout))
        return 0

    os.makedirs(arguments.logs, exist_ok=True)
    end = time.time() + arguments.minutes * 60
    rounds = total_runs = failed_to_run = 0
    all_stuck = []
    while time.time() < end:
        rounds += 1
        # Every other round competes with busy processes, as the tests do in CI.
        load = [subprocess.Popen([sys.executable, "-c", "while True: pass"]) for _ in range(4 * (rounds % 2))]
        path = os.path.join(arguments.logs, f"{arguments.name}-{rounds}.log")
        command = [arguments.program, "-v", "-v", "-j", str(arguments.jobs), "--repeat", "3"]
        command += ["--per-test-timeout", str(arguments.timeout), "-f", NEIGHBORS]
        command += ["--results-dir", os.path.join(arguments.logs, f"{arguments.name}-{rounds}-results")]
        with open(path, "wb") as log:
            process = subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT)
            try:
                code = process.wait(900)
            except subprocess.TimeoutExpired:
                stop(process)
                code = "stopped after 15 minutes"
        for busy in load:
            busy.kill()
        with open(path, encoding="utf-8", errors="replace") as log:
            lines = log.readlines()
        runs, stuck = count(lines, arguments.timeout)
        total_runs += runs
        failed_to_run += runs == 0
        all_stuck += stuck
        print(f"{arguments.name}, round {rounds}: {runs} runs of the test, {len(stuck)} stuck tabs, exit {code}", flush=True)
        for view, before, name in stuck:
            print(f"    tab {view}: stuck after {before}, at {name}", flush=True)
        if runs == 0:
            print("".join(lines[-40:]), flush=True)
            if failed_to_run == 3:
                break
    after_test = sum(before == TEST for _, before, _ in all_stuck)
    summary = (
        f"{arguments.name}: {len(all_stuck)} stuck tabs in {total_runs} runs of the test ({rounds} rounds), "
        f"{after_test} of them right after it"
    )
    print(f"=== {summary}", flush=True)
    if os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as file:
            file.write(summary + "\n\n")
    return 0


sys.exit(main())
