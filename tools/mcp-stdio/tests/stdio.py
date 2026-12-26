"""Run with Python 3.9+ after cargo build --release. No network or real credentials."""

import json
import os
from pathlib import Path
import select
import subprocess
import sys
import tempfile
import time
import unittest

HERE = Path(__file__).resolve()
BIN = HERE.parents[1] / "target/release/mcp-stdio"
INIT = {"protocolVersion": "test", "capabilities": {}}
TOOLS = {"tools": [{"name": "echo"}]}


def fake_backend():
    for raw in sys.stdin:
        msg = json.loads(raw)
        method = msg["method"]
        with open("events", "a") as f:
            print(os.getpid(), method, file=f)
        if "id" not in msg:
            continue
        params = msg.get("params", {})
        if params.get("crash"):
            return
        if params.get("delay"):
            time.sleep(0.45)
        result = {"pid": os.getpid(), "echo": params}
        if method == "initialize":
            result = INIT
        if method == "ping":
            result = {}

        if method == "tools/list" and not params.get("cursor"):
            result = TOOLS
        if params.get("notify"):
            print(json.dumps({"jsonrpc": "2.0", "method": "notifications/tools/list_changed"}))
        print(json.dumps({"jsonrpc": "2.0", "id": msg["id"], "result": result}), flush=True)


class Session(unittest.TestCase):
    def start(self, cached=False, stale=False, mismatch=False):
        d = tempfile.TemporaryDirectory()
        self.addCleanup(d.cleanup)
        self.events = Path(d.name) / "events"
        cmd = [sys.executable, str(HERE), "backend"]
        args = [str(BIN), "--cold-ms", "140", "--idle-ms", "170"]
        if cached:
            catalog = Path(d.name) / "catalog"
            stat = HERE.stat()
            catalog.write_text(
                json.dumps(
                    {
                        "command": cmd,
                        "files": {str(HERE): [stat.st_size + stale, stat.st_mtime_ns, stat.st_ino]},
                        "versions": {"test": {} if mismatch else INIT},
                        "tools": TOOLS,
                    }
                )
            )
            args += ["--catalog", str(catalog)]
        self.p = subprocess.Popen(  # noqa: S603 - fixed test binary and this file
            args + ["--"] + cmd,
            cwd=d.name,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            bufsize=0,
        )
        self.addCleanup(self.stop)

    def stop(self):
        self.p.stdin.close()
        try:
            self.assertEqual(self.p.wait(6), 0)
        finally:
            if self.p.poll() is None:
                self.p.kill()
                self.p.wait()
            self.p.stdout.close()

    def send(self, method, ident=None, **params):
        msg = dict(jsonrpc="2.0", method=method, params=params)
        if ident is not None:
            msg["id"] = ident
        raw = memoryview((json.dumps(msg) + "\n").encode())
        while raw:
            raw = raw[self.p.stdin.write(raw) :]

    def recv(self):
        self.assertTrue(select.select([self.p.stdout], [], [], 8)[0])
        return json.loads(self.p.stdout.readline())

    def call(self, method, ident=1, **params):
        self.send(method, ident, **params)
        msg = self.recv()
        self.assertEqual(msg["id"], ident)
        return msg["result"]

    def handshake(self):
        init = self.call("initialize", 0, protocolVersion="test")
        self.send("notifications/initialized")
        self.assertEqual(self.call("tools/list", "中文"), TOOLS)
        return init

    def test_lazy_discovery_replay_and_concurrent_ids(self):
        self.start(cached=True)
        self.send("notifications/example")
        self.send("server/discover", 3)
        self.assertEqual(self.recv()["error"]["code"], -32601)
        self.assertEqual(self.handshake(), INIT)
        self.assertEqual(self.call("ping"), {})
        self.assertFalse(self.events.exists())
        self.send("tools/call", "7", delay=True)
        self.send("tools/call", 7, text="test")
        a, b = self.recv(), self.recv()
        self.assertEqual([a["id"], b["id"]], ["7", 7])
        self.assertEqual(a["result"]["pid"], b["result"]["pid"])
        self.assertEqual(
            [line.split()[1] for line in self.events.read_text().splitlines()],
            [
                "notifications/example",
                "initialize",
                "notifications/initialized",
                "tools/call",
                "tools/call",
            ],
        )
        time.sleep(0.5)
        self.assertNotEqual(self.call("tools/call")["pid"], b["result"]["pid"])
        self.assertEqual(self.events.read_text().count("tools/call"), 3)

    def test_stale_manifest_execs_real_command(self):
        self.start(cached=True, stale=True)
        self.handshake()
        self.assertEqual(self.call("tools/call")["pid"], self.p.pid)

    def test_pagination_and_handshake_drift_disable_cache(self):
        self.start(cached=True, mismatch=True)
        self.assertEqual(self.handshake(), {})
        pid = self.call("tools/list", cursor="page2")["pid"]
        time.sleep(0.5)
        self.assertEqual(self.call("tools/call")["pid"], pid)

    def test_modern_discovery_parks_and_restarts_without_initialize(self):
        self.start()
        meta = {
            "io.modelcontextprotocol/protocolVersion": "2026-07-28",
            "io.modelcontextprotocol/clientCapabilities": {},
        }
        self.call("server/discover", _meta=meta)
        self.assertEqual(self.call("tools/list", _meta=meta), TOOLS)
        first = int(self.events.read_text().split()[0])
        time.sleep(0.55)
        self.assertNotEqual(self.call("tools/call", _meta=meta)["pid"], first)
        self.assertNotIn("initialize", self.events.read_text())

    def test_unsupported_protocol_falls_through_to_server(self):
        self.start(cached=True)
        self.assertEqual(self.call("initialize", protocolVersion="unlisted"), INIT)
        self.assertIn("initialize", self.events.read_text())

    def test_pings_do_not_extend_idle_timeout(self):
        self.start()
        self.handshake()
        first = int(self.events.read_text().split()[0])
        for i in range(10):
            time.sleep(0.05)
            self.assertEqual(self.call("ping", i), {})
        self.assertNotEqual(first, self.call("tools/call")["pid"])

    def test_task_keeps_session(self):
        self.start()
        self.handshake()
        pid = self.call("tools/call", task={})["pid"]
        time.sleep(0.5)
        self.assertEqual(self.call("tools/call")["pid"], pid)

    def test_subscription_stays_connected(self):
        self.start()
        self.handshake()
        pid = self.call("resources/subscribe")["pid"]
        time.sleep(0.5)
        self.assertEqual(self.call("tools/call")["pid"], pid)

    def test_server_notification_pins_backend(self):
        self.start()
        self.handshake()
        self.send("tools/call", "x", notify=True)
        self.assertEqual(self.recv()["method"], "notifications/tools/list_changed")
        pid = self.recv()["result"]["pid"]
        time.sleep(0.5)
        self.assertEqual(self.call("tools/call")["pid"], pid)

    def test_failed_call_is_never_retried(self):
        self.start()
        self.handshake()
        self.send("tools/call", 3, crash=True)
        self.p.wait(6)
        self.assertEqual(self.events.read_text().count("tools/call"), 1)

    def test_terminate_with_open_input_reaps_child(self):
        self.start()
        self.handshake()
        pid = self.call("tools/call", message="a" * 70000)["pid"]
        self.p.terminate()
        self.assertEqual(self.p.wait(6), 0)
        with self.assertRaises(ProcessLookupError):
            os.kill(pid, 0)


if __name__ == "__main__":
    if sys.argv[1:] == ["backend"]:
        fake_backend()
    else:
        unittest.main()
