#!/usr/bin/env python3
#
# Copyright (c) 2027-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause
#

import subprocess
import sys
import tempfile
import time
import unittest

from pathlib import Path

from devtools import Connection
from devtools import wait_for_port


class ConsoleHelpers(unittest.TestCase):
    def open_page(self, script=""):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        page = Path(directory.name) / "console.html"
        page.write_text(f"""<!doctype html><p id="first"></p><p></p>
            <script>{script}</script>
            <script>onload = () => document.title = "ready";</script>""")
        log = tempfile.TemporaryFile()
        self.addCleanup(log.close)
        self.browser = subprocess.Popen(
            [binary, "--headless=manual", "--temporary-profile", "--devtools=0", page.as_uri()],
            stdout=log,
            stderr=log,
        )
        self.addCleanup(self.stop_browser)
        self.client = Connection(wait_for_port(self.browser, log), timeout=15)
        self.addCleanup(self.client.socket.close)
        self.client.receive()
        tab = self.wait_for_title("ready")
        watcher = self.request(tab["actor"], "getWatcher")["actor"]
        self.client.send({"to": watcher, "type": "watchTargets", "targetType": "frame"})
        self.wait_for_target()

    def stop_browser(self):
        self.browser.terminate()
        try:
            self.browser.wait(timeout=5)
        except subprocess.TimeoutExpired:
            self.browser.kill()
            self.browser.wait()

    def request(self, actor, kind, **params):
        self.client.send({"to": actor, "type": kind, **params})
        reply = self.client.wait_for(lambda packet: packet.get("from") == actor and "type" not in packet)
        self.assertNotIn("error", reply)
        return reply

    def wait_for_title(self, title):
        deadline = time.monotonic() + 15
        while time.monotonic() < deadline:
            for tab in self.request("root", "listTabs")["tabs"]:
                if tab["title"] == title:
                    return tab
            time.sleep(0.05)
        self.fail(f"Timed out waiting for title {title!r}")

    def wait_for_target(self):
        self.target = self.client.wait_for(lambda packet: packet.get("type") == "target-available-form")["target"]

    def evaluate(self, text, *, throws=False, **options):
        actor = self.target["consoleActor"]
        identifier = self.request(actor, "evaluateJSAsync", text=text, **options)["resultID"]
        reply = self.client.wait_for(
            lambda packet: packet.get("type") == "evaluationResult" and packet["resultID"] == identifier
        )
        self.assertEqual(reply["hasException"], throws, reply)
        return reply["result"]

    def test_selectors_and_last_result(self):
        self.open_page()
        self.assertEqual(self.evaluate("typeof $"), "function")
        self.assertEqual(self.evaluate("$('p').id"), "first")
        self.assertEqual(self.evaluate("$$('p').length"), 2)
        self.assertEqual(self.evaluate("$_ + 1"), 3)
        self.assertTrue(self.evaluate("eval('$') === window.$ && $$('p', document.body)[0] === $('p')"))
        self.assertTrue(
            self.evaluate("""['$', '$$', '$0', '$_'].every(name => {
                const d = Object.getOwnPropertyDescriptor(window, name);
                return d.writable && d.configurable && !d.enumerable;
            })""")
        )

    def test_inspected_node(self):
        self.open_page()
        inspector = self.target["inspectorActor"]
        walker = self.request(inspector, "getWalker")["walker"]
        root = walker["root"]["actor"]
        node = self.request(walker["actor"], "querySelector", node=root, selector="p")["node"]["actor"]
        style = self.request(inspector, "getPageStyle")["pageStyle"]["actor"]
        self.request(style, "getComputed", node=node)
        self.assertEqual(self.evaluate("$0.id"), "first")
        self.assertEqual(self.evaluate("window.temp0 = $0; 'temp0'", selectedNodeActor=node), "temp0")
        self.assertTrue(self.evaluate("temp0 === $('p')"))

    def test_assignment(self):
        self.open_page()
        self.assertEqual(self.evaluate("$ = 1"), 1)
        self.assertEqual(self.evaluate("$"), 1)
        self.assertEqual(self.evaluate("window.$"), 1)

    def test_destructuring(self):
        self.open_page()
        self.evaluate("[$] = [4]")
        self.assertEqual(self.evaluate("$"), 4)

    def test_loop(self):
        self.open_page()
        self.evaluate("for ($ of [1]);")
        self.assertEqual(self.evaluate("$"), 1)

    def test_declarations(self):
        self.open_page()
        for declaration, expression, expected in [
            ("let $ = 5", "$", 5),
            ("const $$ = 6", "$$", 6),
            ("class $0 {}", "$0.name", "$0"),
            ("function $_() { return 7 }", "$_()", 7),
        ]:
            with self.subTest(declaration=declaration):
                self.evaluate(declaration)
                self.assertEqual(self.evaluate(expression), expected)

    def test_var_and_delete(self):
        self.open_page()
        self.assertTrue(self.evaluate("delete $"))
        self.assertEqual(self.evaluate("typeof $"), "function")
        self.assertEqual(self.evaluate("delete $; typeof $"), "undefined")
        self.evaluate("var $_; 5")
        self.assertEqual(self.evaluate("$_"), 5)
        self.evaluate("var $ = 8")
        self.assertEqual(self.evaluate("$"), 8)

    def test_page_property(self):
        self.open_page("window.$ = 9")
        self.assertEqual(self.evaluate("$"), 9)
        self.evaluate("$ = 10")
        self.assertEqual(self.evaluate("$"), 10)

    def test_undefined_property(self):
        self.open_page("window.$ = undefined")
        self.assertEqual(self.evaluate("typeof $"), "undefined")

    def test_page_binding(self):
        self.open_page("let $ = 9")
        self.assertEqual(self.evaluate("$"), 9)
        self.assertEqual(self.evaluate("typeof window.$"), "function")

    def test_page_accessor(self):
        self.open_page("""
            let calls = 0;
            Object.defineProperty(window, '$', { configurable: true,
                get() { return ++calls }, set(value) { ++calls }
            });
        """)
        self.evaluate("1")
        self.assertEqual(self.evaluate("calls"), 0)
        self.assertEqual(self.evaluate("$"), 1)
        self.assertEqual(self.evaluate("calls"), 1)

    def test_inherited_and_named_properties(self):
        self.open_page("document.querySelector('p').id = '$'")
        self.assertEqual(self.evaluate("typeof $"), "function")
        self.evaluate("document.querySelector('p').id = ''; Object.prototype.$ = 9")
        self.assertEqual(self.evaluate("typeof $"), "function")
        self.assertEqual(self.evaluate("Object.prototype.$"), 9)

    def test_replacements(self):
        self.open_page("let calls = 0")
        self.evaluate("$ = $; setTimeout(() => document.title = typeof $)")
        self.wait_for_title("function")
        self.evaluate("void Object.defineProperty(window, '$$', { get() { return ++calls } })")
        self.assertEqual(self.evaluate("calls"), 0)
        self.assertEqual(self.evaluate("$$"), 1)
        self.evaluate("void Object.defineProperty(window, '$0', { writable: false })")
        self.assertFalse(self.evaluate("Object.getOwnPropertyDescriptor(window, '$0').writable"))
        self.evaluate("$_ = 3; throw 42", throws=True)
        self.evaluate("4")
        self.assertEqual(self.evaluate("$_"), 3)
        self.evaluate("delete $_; 6")
        self.assertEqual(self.evaluate("$_"), 6)

    def test_cleanup(self):
        self.open_page("""
            const names = ['$', '$$', '$0', '$_'];
            const keys = JSON.stringify(Object.keys(window));
            function clean() {
                return names.every(name => !(name in window)) && keys === JSON.stringify(Object.keys(window));
            }
            const before = clean();
        """)
        self.assertTrue(self.evaluate("before && JSON.stringify(Object.keys(window)) === keys"))
        self.assertTrue(self.evaluate("!clean()"))
        self.evaluate("(async () => { await 1; document.title = typeof $ })(); 0")
        self.wait_for_title("function")
        self.evaluate("setTimeout(() => document.title = clean() ? 'clean' : 'leaked')")
        self.wait_for_title("clean")
        self.evaluate(
            "setTimeout(() => document.title = clean() ? 'clean after throw' : 'leaked'); throw 42", throws=True
        )
        self.wait_for_title("clean after throw")

    def test_prevent_extensions(self):
        self.open_page()
        self.assertFalse(self.evaluate("Reflect.preventExtensions(window)"))
        self.assertEqual(self.evaluate("typeof $"), "function")

    def test_navigation_and_close(self):
        self.open_page("const atLoad = typeof $")
        self.client.send(
            {"to": self.target["consoleActor"], "type": "evaluateJSAsync", "text": "location.replace('?next')"}
        )
        self.wait_for_target()
        self.assertEqual(self.evaluate("atLoad"), "undefined")
        self.assertEqual(self.evaluate("typeof $"), "function")
        self.client.send({"to": self.target["consoleActor"], "type": "evaluateJSAsync", "text": "window.close()"})
        self.assertEqual(self.browser.wait(timeout=15), 0)


if __name__ == "__main__":
    binary = sys.argv.pop(1)
    unittest.main()
