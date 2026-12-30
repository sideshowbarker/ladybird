# Opens an HTTPS site while the first read of the certificate stores takes 45 seconds, and tries again after that.
import http.client
import json
import os
import subprocess
import sys
import tempfile
import time

ELEMENT = "element-6066-11e4-a52e-4f735466cecf"
start = time.monotonic()


def say(text):
    print(f"slow read, {time.monotonic() - start:5.1f} s: {text}", flush=True)


def request(port, method, path, body=None):
    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=120)
    connection.request(method, path, None if body is None else json.dumps(body), {"Content-Type": "application/json"})
    value = json.loads(connection.getresponse().read())["value"]
    connection.close()
    if isinstance(value, dict) and "error" in value:
        raise RuntimeError(value)
    return value


profile = tempfile.mkdtemp()
driver = subprocess.Popen(
    [sys.argv[1], "--headless", "--force-cpu-painting", "--profile-path", profile, "-l", "127.0.0.1", "-p", "0"],
    stdout=subprocess.PIPE,
    env={**os.environ, "LADYBIRD_TRIAL_SLOW_FIRST_READ": "45"},
)
try:
    port = int(driver.stdout.readline().rsplit(b":", 1)[1])
    session = "/session/" + request(port, "POST", "/session", {"capabilities": {"alwaysMatch": {"ladybird:headless": True}}})["sessionId"]

    def page():
        script = "return [document.title, document.body ? document.body.innerText : ''];"
        return request(port, "POST", session + "/execute/sync", {"script": script, "args": []})

    request(port, "POST", session + "/timeouts", {"pageLoad": 100000})
    say("opening example.com")
    try:
        request(port, "POST", session + "/url", {"url": "https://example.com/"})
    except RuntimeError as error:
        say(f"navigation answered {error}")
    title, text = page()
    shown_after = time.monotonic() - start
    say(f"the page is {title!r}: {text!r}")
    first = "Unable to load the trusted root certificates" in text and 25 < shown_after < 44
    say("OK" if first else "WRONG, expected the error about the root certificates after 30 seconds")

    time.sleep(max(0, 50 - (time.monotonic() - start)))
    button = request(port, "POST", session + "/element", {"using": "css selector", "value": "#try-again"})
    request(port, "POST", session + f"/element/{button[ELEMENT]}/click", {})
    deadline = time.monotonic() + 20
    while page()[0] != "Example Domain" and time.monotonic() < deadline:
        time.sleep(0.2)
    second = page()[0] == "Example Domain"
    say(f"OK, {page()[0]!r} after one Try again" if second else f"WRONG, the page is {page()!r}")
    request(port, "DELETE", session)
    sys.exit(not (first and second))
finally:
    driver.kill()
