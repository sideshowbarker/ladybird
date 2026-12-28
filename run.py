"""Bound the whole client process too, including calls that never return from COM."""
from pathlib import Path
import subprocess
import sys

mode = sys.argv[1]
runs = []
for scale in ["1", "1.5"]:
    runs.append(["qt-only", scale])
    if mode != "qt-only":
        runs.append([mode, scale])
if mode != "qt-only":
    runs.append([mode, "1", "--agile"])

results = Path("results")
results.mkdir(exist_ok=True)
failed = False
for args in runs:
    path = results / ("-".join(args).replace("---", "-") + "-checks.txt")
    print("Starting", args, flush=True)
    with path.open("wb") as log:
        client = subprocess.Popen(["target/debug/check.exe", *args], stdout=log, stderr=subprocess.STDOUT)
        try:
            code = client.wait(timeout=115)
        except subprocess.TimeoutExpired:
            subprocess.run(["taskkill", "/PID", str(client.pid), "/T", "/F"], timeout=10, check=False)
            code = "timeout"
        if code:
            failed = True
            log.write(f"\nFAIL checker | exit {code}\n".encode())
    print(path.read_text(encoding="utf-8", errors="replace"), flush=True)
sys.exit(int(failed))
