"""E10c plugin tests: remote mode (REST bridge as the laptop's person) vs local mode.

Run: python3 -m unittest discover -s tests/hermes_plugin
(`cargo test --test e10c_plugin` runs this with KOHERENT_BIN pointing at the freshly built CLI.)

Two layers:
* a fake `koherent` that records argv/env: asserts *how* the plugin calls the CLI (no
  `--actor hermes` in remote mode, KOHERENT_URL passed, KOHERENT_ACTOR scrubbed, HERMES_KANBAN_DB
  not pinned to koherent.db, local mode unchanged);
* the real binary against a real `koherent serve` (needs KOHERENT_BIN): `koherent_sync` creates the
  card in the laptop's kanban.db and `koherent_notify` reaches the server, as the token's person.
"""
import importlib.util
import json
import os
import socket
import sqlite3
import stat
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
PLUGIN = ROOT / "hermes-plugin" / "__init__.py"
KOHERENT_BIN = os.environ.get("KOHERENT_BIN")


def load_plugin():
    spec = importlib.util.spec_from_file_location("koherent_plugin_under_test", PLUGIN)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    mod._PERSON_CACHE.clear()
    return mod


class Ctx:
    """Minimal stand-in for the Hermes plugin context."""

    def __init__(self, config):
        self.plugin_config = config
        self.tools = {}
        self.hooks = {}

    def register_tool(self, name, handler, **kw):
        self.tools[name] = handler

    def register_hook(self, name, fn):
        self.hooks[name] = fn


class EnvGuard:
    """Restores os.environ after a test (the plugin mutates it in local mode)."""

    KEYS = ("KOHERENT_URL", "KOHERENT_ACTOR", "KOHERENT_TOKEN", "KOHERENT_PERSON", "HERMES_KANBAN_DB")

    def __enter__(self):
        self.saved = {k: os.environ.get(k) for k in self.KEYS}
        for k in self.KEYS:
            os.environ.pop(k, None)
        return self

    def __exit__(self, *exc):
        for k, v in self.saved.items():
            if v is None:
                os.environ.pop(k, None)
            else:
                os.environ[k] = v


def fake_koherent(tmp: Path) -> Path:
    """A `koherent` that appends {argv, env subset} to calls.jsonl and answers {"ok": true}."""
    path = tmp / "koherent-fake"
    path.write_text(
        "#!/usr/bin/env python3\n"
        "import json, os, sys\n"
        f"log = open({str(tmp / 'calls.jsonl')!r}, 'a')\n"
        "env = {k: os.environ.get(k) for k in ('KOHERENT_URL','KOHERENT_ACTOR','KOHERENT_TOKEN_FILE','HERMES_KANBAN_DB')}\n"
        "log.write(json.dumps({'argv': sys.argv[1:], 'env': env}) + '\\n')\n"
        "if 'summary' in sys.argv:\n"
        "    print(json.dumps({'actor_id': 'solveig'}))\n"
        "else:\n"
        "    print(json.dumps({'ok': True}))\n"
    )
    path.chmod(path.stat().st_mode | stat.S_IEXEC)
    return path


def calls(tmp: Path):
    f = tmp / "calls.jsonl"
    return [json.loads(line) for line in f.read_text().splitlines()] if f.exists() else []


class FakeBinaryTests(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="plugin-test-"))
        self.bin = fake_koherent(self.tmp)

    def register(self, **cfg):
        plugin = load_plugin()
        ctx = Ctx({"koherent_bin": str(self.bin), **cfg})
        plugin.register(ctx)
        return plugin, ctx

    def test_remote_mode_runs_as_the_token_person_and_keeps_its_own_kanban(self):
        with EnvGuard():
            plugin, ctx = self.register(koherent_url="http://192.168.1.247:8787", token_file="/home/x/token")
            self.assertNotIn("HERMES_KANBAN_DB", os.environ, "remote mode must not pin koherent.db")
            os.environ["KOHERENT_ACTOR"] = "hermes"  # must be scrubbed for the call
            out = ctx.tools["koherent_sync"]({"profile": "writer"})
            self.assertIn("ok", out)
            (call,) = calls(self.tmp)
            self.assertEqual(call["argv"], ["--json", "hermes", "sync", "--profile", "writer"])
            self.assertNotIn("--actor", call["argv"])
            self.assertEqual(call["env"]["KOHERENT_URL"], "http://192.168.1.247:8787")
            self.assertEqual(call["env"]["KOHERENT_TOKEN_FILE"], "/home/x/token")
            self.assertIsNone(call["env"]["KOHERENT_ACTOR"])
            self.assertIsNone(call["env"]["HERMES_KANBAN_DB"])

    def test_remote_mode_via_environment(self):
        with EnvGuard():
            os.environ["KOHERENT_URL"] = "http://srv:8787"
            plugin, ctx = self.register()
            ctx.tools["koherent_sync"]({})
            (call,) = calls(self.tmp)
            self.assertEqual(call["env"]["KOHERENT_URL"], "http://srv:8787")
            self.assertNotIn("--actor", call["argv"])

    def test_notify_defaults_to_the_laptops_person_not_pierre_emil(self):
        with EnvGuard():
            plugin, ctx = self.register(koherent_url="http://srv:8787")
            ctx.tools["koherent_notify"]({"title": "Klart", "body": "Rapporten"})
            ctx.tools["koherent_notify"]({"title": "Två"})  # person is asked once
            seen = calls(self.tmp)
            self.assertEqual([c["argv"][1] for c in seen], ["summary", "notify", "notify"])
            for c in seen[1:]:
                self.assertEqual(c["argv"][c["argv"].index("--to") + 1], "solveig")
                self.assertNotIn("--actor", c["argv"])
            # An explicit recipient wins and needs no lookup.
            ctx.tools["koherent_notify"]({"title": "Till båda", "recipient": "both"})
            last = calls(self.tmp)[-1]["argv"]
            self.assertEqual(last[last.index("--to") + 1], "both")
            self.assertEqual(len(calls(self.tmp)), 4)

    def test_hooks_use_the_bridge_in_remote_mode(self):
        with EnvGuard():
            plugin, ctx = self.register(koherent_url="http://srv:8787", sync_interval_seconds=2)
            plugin._LAST_TICK_SYNC_MONOTONIC = 0.0
            ctx.hooks["on_kanban_dispatch_tick"](dry_run=False)
            ctx.hooks["on_kanban_worker_exited"](task_id="hk_1")
            argvs = [c["argv"] for c in calls(self.tmp)]
            self.assertEqual(argvs[0], ["--json", "hermes", "sync"])
            self.assertEqual(argvs[1], ["--json", "hermes", "on-exit", "--task-id", "hk_1"])

    def test_local_mode_is_unchanged(self):
        with EnvGuard():
            plugin, ctx = self.register()
            self.assertTrue(os.environ["HERMES_KANBAN_DB"].endswith("koherent/koherent.db"))
            ctx.tools["koherent_sync"]({})
            ctx.tools["koherent_notify"]({"title": "Hej"})
            sync_call, notify_call = calls(self.tmp)
            self.assertEqual(sync_call["argv"][:3], ["--actor", "hermes", "--json"])
            self.assertEqual(notify_call["argv"][notify_call["argv"].index("--to") + 1], "pierre-emil")
            self.assertIsNone(sync_call["env"]["KOHERENT_URL"])


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


@unittest.skipUnless(KOHERENT_BIN and os.path.exists(KOHERENT_BIN), "KOHERENT_BIN not set")
class RealBinaryTests(unittest.TestCase):
    """The plugin against the real CLI and a real `koherent serve` (loopback)."""

    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="plugin-real-"))
        self.db = self.tmp / "server" / "koherent.db"
        self.db.parent.mkdir()
        env = {**os.environ, "KOHERENT_SERVER_HERMES": "0"}
        for k in ("KOHERENT_URL", "KOHERENT_TOKEN", "KOHERENT_ACTOR"):
            env.pop(k, None)
        mk = subprocess.run(
            [KOHERENT_BIN, "--db", str(self.db), "--json", "token", "create", "--for-actor", "solveig", "--label", "plugin-test"],
            capture_output=True, text=True, env=env, check=True,
        )
        self.token = json.loads(mk.stdout)["token"]
        self.token_file = self.tmp / "token"
        self.token_file.write_text(self.token + "\n")
        self.token_file.chmod(0o600)
        port = free_port()
        self.url = f"http://127.0.0.1:{port}"
        self.server = subprocess.Popen(
            [KOHERENT_BIN, "--db", str(self.db), "serve", "--bind", f"127.0.0.1:{port}"],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, env=env,
        )
        deadline = time.time() + 10
        while time.time() < deadline:
            try:
                socket.create_connection(("127.0.0.1", port), timeout=0.2).close()
                break
            except OSError:
                time.sleep(0.05)
        sql = sqlite3.connect(self.db)
        ts = "2026-12-01T10:00:00+00:00"
        for cid, owner, vis in (("sv-job", "solveig", "shared"), ("pe-job", "pierre-emil", "shared")):
            sql.execute(
                "INSERT INTO cases (id, title, status, priority, owner_id, assignee_id, visibility, agent_state,"
                " org_id, body_md, created_at, updated_at) VALUES (?, ?, 'active', 'medium', ?, 'hermes', ?,"
                " 'queued', 'famille', 'b', ?, ?)",
                (cid, cid, owner, vis, ts, ts),
            )
        sql.commit()
        sql.close()
        self.kanban = self.tmp / "laptop" / "kanban.db"

    def tearDown(self):
        self.server.kill()
        self.server.wait()

    def test_sync_and_notify_over_rest_as_solveig(self):
        with EnvGuard():
            plugin = load_plugin()
            ctx = Ctx({
                "koherent_bin": KOHERENT_BIN,
                "koherent_url": self.url,
                "token_file": str(self.token_file),
                "kanban_db": str(self.kanban),
            })
            plugin.register(ctx)
            self.assertNotIn("HERMES_KANBAN_DB", os.environ)

            out = json.loads(ctx.tools["koherent_sync"]({"profile": "builder"}))
            self.assertEqual(out["pushed_to_hermes"], 1, out)
            keys = [r[0] for r in sqlite3.connect(self.kanban).execute("SELECT idempotency_key FROM tasks")]
            self.assertEqual(keys, ["koherent:sv-job"], "Solveig's laptop only gets Solveig's case")

            note = json.loads(ctx.tools["koherent_notify"]({"title": "Hej från Hermes", "body": "Klart"}))
            self.assertEqual(note["recipient_id"], "solveig", note)
            row = sqlite3.connect(self.db).execute(
                "SELECT sender_id, recipient_id FROM notifications WHERE title = 'Hej från Hermes'"
            ).fetchone()
            self.assertEqual(row, ("solveig", "solveig"))


if __name__ == "__main__":
    unittest.main()
