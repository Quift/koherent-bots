"""Tests for scripts/koherent_puls.py (contract E9b).  Stdlib only:

    python3 -m unittest discover -s tests/puls -v

Every test builds a small fixture database with the real column names and runs the sensor
against it at a fixed `now` (Thursday 2026-12-10 11:00 +01:00 unless stated otherwise).
"""
from __future__ import annotations

import contextlib
import hashlib
import importlib.util
import io
import json
import os
import re
import sqlite3
import stat
import subprocess
import sys
import tempfile
import unittest
from datetime import datetime, timedelta
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
SCRIPT = REPO / "scripts" / "koherent_puls.py"

_spec = importlib.util.spec_from_file_location("koherent_puls", SCRIPT)
assert _spec is not None and _spec.loader is not None
puls = importlib.util.module_from_spec(_spec)
sys.modules["koherent_puls"] = puls
_spec.loader.exec_module(puls)

NOW = datetime.fromisoformat("2026-12-10T11:00:00+01:00")  # a Thursday
SILENT = '{"wakeAgent": false}'

DDL = """
CREATE TABLE actors (id TEXT PRIMARY KEY, kind TEXT NOT NULL, display_name TEXT NOT NULL DEFAULT '');
CREATE TABLE orgs (id TEXT PRIMARY KEY, bucket TEXT NOT NULL, kind TEXT NOT NULL DEFAULT 'internal',
                   status TEXT NOT NULL DEFAULT 'active', members_json TEXT NOT NULL DEFAULT '["pierre-emil"]');
CREATE TABLE contracts (id TEXT PRIMARY KEY, title TEXT NOT NULL, status TEXT NOT NULL, org_id TEXT);
CREATE TABLE projects (id TEXT PRIMARY KEY, contract_id TEXT, goal_id TEXT, title TEXT NOT NULL,
                       status TEXT NOT NULL, org_id TEXT, rank INTEGER);
CREATE TABLE cases (
    id TEXT PRIMARY KEY, project_id TEXT, title TEXT NOT NULL, status TEXT NOT NULL,
    priority TEXT NOT NULL DEFAULT 'medium', owner_id TEXT NOT NULL DEFAULT 'pierre-emil',
    assignee_id TEXT NOT NULL DEFAULT 'pierre-emil', visibility TEXT NOT NULL DEFAULT 'shared',
    agent_state TEXT NOT NULL DEFAULT 'idle', gate_prompt TEXT, due_at TEXT, completed_at TEXT,
    vault_path TEXT, created_at TEXT NOT NULL, updated_at TEXT NOT NULL, hermes_task_id TEXT, org_id TEXT,
    rank INTEGER, not_before TEXT, waiting_on TEXT, waiting_since TEXT);
CREATE TABLE case_deps (case_id TEXT NOT NULL, depends_on_case_id TEXT NOT NULL, created_at TEXT NOT NULL,
                        PRIMARY KEY (case_id, depends_on_case_id));
CREATE TABLE documents (id TEXT PRIMARY KEY, project_id TEXT, title TEXT NOT NULL, file_path TEXT,
                        freshness_state TEXT NOT NULL DEFAULT 'fresh', org_id TEXT);
CREATE TABLE events (id INTEGER PRIMARY KEY AUTOINCREMENT, actor_id TEXT NOT NULL DEFAULT 'x',
                     event_kind TEXT NOT NULL, entity_type TEXT NOT NULL, entity_id TEXT NOT NULL,
                     payload_json TEXT NOT NULL DEFAULT '{}', created_at TEXT NOT NULL);
CREATE TABLE tasks (id TEXT PRIMARY KEY, title TEXT NOT NULL, assignee TEXT, status TEXT NOT NULL,
                    created_at INTEGER NOT NULL, started_at INTEGER, completed_at INTEGER, tenant TEXT,
                    last_heartbeat_at INTEGER, block_kind TEXT);
"""

# An E9a-unaware database: no rank / not_before / waiting_*, no case_deps (the live db before migration).
OLD_DDL = """
CREATE TABLE orgs (id TEXT PRIMARY KEY, bucket TEXT NOT NULL, status TEXT NOT NULL DEFAULT 'active',
                   members_json TEXT NOT NULL DEFAULT '["pierre-emil"]');
CREATE TABLE projects (id TEXT PRIMARY KEY, title TEXT NOT NULL, status TEXT NOT NULL, org_id TEXT);
CREATE TABLE cases (
    id TEXT PRIMARY KEY, project_id TEXT, title TEXT NOT NULL, status TEXT NOT NULL,
    priority TEXT NOT NULL DEFAULT 'medium', owner_id TEXT NOT NULL DEFAULT 'pierre-emil',
    assignee_id TEXT NOT NULL DEFAULT 'pierre-emil', visibility TEXT NOT NULL DEFAULT 'shared',
    agent_state TEXT NOT NULL DEFAULT 'idle', gate_prompt TEXT, due_at TEXT, completed_at TEXT,
    vault_path TEXT, created_at TEXT NOT NULL, updated_at TEXT NOT NULL, org_id TEXT);
"""


def ts(dt: datetime) -> str:
    """Timestamps as koherent writes them: UTC with an offset."""
    return dt.astimezone(datetime.fromisoformat("2000-01-01T00:00:00+00:00").tzinfo).isoformat()


def ago(**kw) -> datetime:
    return NOW - timedelta(**kw)


class Fx:
    """A throw-away koherent.db + vault + state file."""

    def __init__(self, test: unittest.TestCase, ddl: str = DDL):
        self.test = test
        self.dir = tempfile.TemporaryDirectory()
        test.addCleanup(self.dir.cleanup)
        self.root = Path(self.dir.name)
        self.db = self.root / "koherent.db"
        self.state = self.root / "puls-state.json"
        self.vault = self.root / "vault"
        self.vault.mkdir()
        self.conn = sqlite3.connect(self.db)
        test.addCleanup(self.conn.close)
        self.conn.execute("PRAGMA synchronous = OFF")  # fixtures are throw-away; fsync makes tests slow
        self.conn.execute("PRAGMA journal_mode = MEMORY")
        self.conn.executescript(ddl)
        self.conn.executemany(
            "INSERT INTO orgs (id, bucket, members_json) VALUES (?, ?, ?)",
            [
                ("merlinstruction", "professional", '["pierre-emil"]'),
                ("koherent", "professional", '["pierre-emil"]'),
                ("pierre-emil", "personal", '["pierre-emil"]'),
                ("solveig", "personal", '["solveig"]'),
                ("famille", "personal", '["pierre-emil","solveig"]'),
            ],
        )
        if "CREATE TABLE actors" in ddl:
            self.conn.executemany(
                "INSERT INTO actors (id, kind) VALUES (?, ?)",
                [("pierre-emil", "human"), ("solveig", "human"), ("hermes", "agent")],
            )
        self.conn.commit()

    def sql(self, q: str, *a) -> None:
        self.conn.execute(q, a)
        self.conn.commit()

    def case(self, cid: str, **kw) -> str:
        row = {
            "title": f"Ärende {cid}",
            "status": "active",
            "org_id": "merlinstruction",
            "created_at": "2026-12-01T09:00:00+00:00",
            "updated_at": "2026-12-10T09:00:00+00:00",
        }
        row.update(kw)
        if "vault_path" not in kw:
            # a vault file that moved recently, so only the case under test is "still"
            f = self.vault / f"{cid}.md"
            f.write_text("x")
            self.touch(f, ago(hours=1))
            row["vault_path"] = str(f)
        row["id"] = cid
        cols = ", ".join(row)
        marks = ", ".join("?" * len(row))
        self.conn.execute(f"INSERT INTO cases ({cols}) VALUES ({marks})", tuple(row.values()))
        self.conn.commit()
        return cid

    def touch(self, path: Path, when: datetime) -> None:
        os.utime(path, (when.timestamp(), when.timestamp()))

    def stale_vault(self, cid: str, when: datetime) -> None:
        self.touch(self.vault / f"{cid}.md", when)

    def event(self, kind: str, entity: str, when: datetime, etype: str = "case", **payload) -> None:
        self.sql(
            "INSERT INTO events (event_kind, entity_type, entity_id, payload_json, created_at) VALUES (?,?,?,?,?)",
            kind, etype, entity, json.dumps(payload), ts(when),
        )

    def task(self, tid: str, status: str, **kw) -> None:
        row = {"title": f"Kort {tid}", "assignee": "builder", "created_at": int(ago(days=3).timestamp())}
        row.update(kw)
        row.update(id=tid, status=status)
        cols = ", ".join(row)
        self.conn.execute(f"INSERT INTO tasks ({cols}) VALUES ({', '.join('?' * len(row))})", tuple(row.values()))
        self.conn.commit()

    def dep(self, case: str, on: str) -> None:
        self.sql("INSERT INTO case_deps VALUES (?,?,?)", case, on, "2026-12-01T00:00:00+00:00")

    # -- running ---------------------------------------------------------------------------
    def run(self, now: datetime = NOW, *extra: str) -> tuple[str, int]:
        out = io.StringIO()
        err = io.StringIO()
        argv = ["--db", str(self.db), "--state", str(self.state), "--now", now.isoformat(), *extra]
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = puls.main(argv)
        return out.getvalue().rstrip("\n"), code

    def round(self, now: datetime = NOW, *extra: str) -> dict:
        out, code = self.run(now, *extra)
        assert code == 0, out
        assert "\n" not in out, "output must be one line"
        return json.loads(out)

    def settle(self) -> None:
        """A first round that records the present state (and nothing else is reported later)."""
        self.round(NOW - timedelta(hours=1), "--baseline")

    def world(self, now: datetime = NOW):
        conn = puls.open_readonly(self.db)
        self.test.addCleanup(conn.close)
        return puls.World(conn, now, "pierre-emil")


def signals_of(out: dict) -> list[dict]:
    items = []
    if out.get("interrupt"):
        items.append(out["interrupt"])
    items += out.get("batch", [])
    return items


def kinds_of(out: dict) -> list[str]:
    return [s["kind"] for s in signals_of(out)]


class DeriveStateTests(unittest.TestCase):
    def test_precedence_beroende_schemalagt_redo(self):
        d = puls.derive_state
        self.assertEqual(d(NOW, None, None, False, None)[0], "redo")
        self.assertEqual(d(NOW, "2026-12-10", None, False, None)[0], "redo")  # today is not the future
        self.assertEqual(d(NOW, "2026-12-11", None, False, None)[0], "schemalagt")
        self.assertEqual(d(NOW, None, None, True, None)[0], "beroende")
        self.assertEqual(d(NOW, None, None, False, "anna-berg")[0], "beroende")
        # waiting beats a future date
        self.assertEqual(d(NOW, "2026-12-31", None, False, "anna-berg")[0], "beroende")
        self.assertEqual(d(NOW, "2026-12-31", None, True, None)[0], "beroende")
        self.assertEqual(d(NOW, None, None, False, "  ")[0], "redo")

    def test_deadline_wakes_schemalagt_but_not_beroende(self):
        due_in_48h = ts(NOW + timedelta(hours=48))
        due_in_96h = ts(NOW + timedelta(hours=96))
        state, flags = puls.derive_state(NOW, "2026-12-30", due_in_48h, False, None)
        self.assertEqual(state, "redo")
        self.assertIn("vaknad_av_deadline", flags)
        self.assertEqual(puls.derive_state(NOW, "2026-12-30", due_in_96h, False, None)[0], "schemalagt")
        state, flags = puls.derive_state(NOW, None, due_in_48h, True, None)
        self.assertEqual(state, "beroende")
        self.assertIn("deadline_blockerad", flags)

    def test_bare_date_deadline_is_local_midnight(self):
        # due 2026-12-13 -> local midnight, 61 h away -> inside the 72 h window
        state, flags = puls.derive_state(NOW, "2027-01-05", "2026-12-13", False, None)
        self.assertEqual(state, "redo")
        # due today (date only) is not overdue until the day has passed
        self.assertNotIn("deadline_forsenad", puls.derive_state(NOW, None, "2026-12-10", False, None)[1])
        self.assertIn("deadline_forsenad", puls.derive_state(NOW, None, "2026-12-09", False, None)[1])


class QueueTests(unittest.TestCase):
    def test_order_project_rank_case_rank_priority_created(self):
        fx = Fx(self)
        fx.sql("INSERT INTO projects (id, title, status, org_id, rank) VALUES ('p1','P1','active','merlinstruction',2)")
        fx.sql("INSERT INTO projects (id, title, status, org_id, rank) VALUES ('p2','P2','active','merlinstruction',1)")
        fx.case("unranked-high", priority="high")
        fx.case("p1-case", project_id="p1")
        fx.case("p2-case-b", project_id="p2", rank=2)
        fx.case("p2-case-a", project_id="p2", rank=1)
        fx.case("p2-case-norank", project_id="p2", priority="critical")
        fx.case("old-medium", created_at="2026-11-01T00:00:00+00:00")
        fx.case("new-medium")
        w = fx.world()
        self.assertEqual(
            [c["id"] for c in w.queue["arbete"]],
            ["p2-case-a", "p2-case-b", "p2-case-norank", "p1-case", "unranked-high", "old-medium", "new-medium"],
        )
        self.assertEqual([c["position"] for c in w.queue["arbete"]], [1, 2, 3, 4, 5, 6, 7])

    def test_lane_comes_from_org_bucket_and_project_rank_stays_in_its_lane(self):
        fx = Fx(self)
        # a project in `liv` ranked #1 must not lift its `arbete` case (contract 2.1/2.2)
        fx.sql("INSERT INTO projects (id, title, status, org_id, rank) VALUES ('pl','PL','active','pierre-emil',1)")
        fx.case("work-in-life-project", project_id="pl", org_id="merlinstruction")
        fx.case("work-other", priority="critical")
        fx.case("life-in-life-project", project_id="pl", org_id="pierre-emil")
        fx.case("no-org", org_id=None)
        w = fx.world()
        self.assertEqual([c["id"] for c in w.queue["arbete"]], ["work-other", "no-org", "work-in-life-project"])
        self.assertEqual([c["id"] for c in w.queue["liv"]], ["life-in-life-project"])
        by_id = {c["id"]: c for c in w.open_cases}
        self.assertIsNone(by_id["work-in-life-project"]["project_rank"])
        self.assertEqual(by_id["life-in-life-project"]["project_rank"], 1)
        self.assertEqual(by_id["life-in-life-project"]["lane"], "liv")
        self.assertEqual(by_id["no-org"]["lane"], "arbete")
        self.assertIn("org_saknas", by_id["no-org"]["flags"])

    def test_closed_or_parked_project_gives_no_rank(self):
        fx = Fx(self)
        fx.sql("INSERT INTO projects (id, title, status, org_id, rank) VALUES ('pc','PC','closed','merlinstruction',1)")
        fx.case("in-closed", project_id="pc", priority="low")
        fx.case("plain", priority="critical")
        self.assertEqual(fx.world().queue["arbete"][0]["id"], "plain")

    def test_works_on_a_database_without_e9a_columns(self):
        fx = Fx(self, OLD_DDL)
        fx.case("a")
        fx.case("b", status="waiting")
        fx.case("c", status="closed")
        fx.stale_vault("a", ago(days=10))
        w = fx.world()
        self.assertEqual({c["id"]: c["state"] for c in w.open_cases}, {"a": "redo", "b": "redo"})
        self.assertEqual([c["id"] for c in w.queue["arbete"]], ["a", "b"])  # created_at, then id
        out = fx.round()  # must not raise on the old schema
        self.assertEqual((out["interrupt"]["kind"], out["interrupt"]["ref"]), ("topp_stillastaende", "a"))

    def test_visibility_mirrors_can_view_in_org(self):
        fx = Fx(self)
        fx.case("shared-mine")
        fx.case("private-solveig", visibility="private", owner_id="solveig", assignee_id="solveig", org_id="famille")
        fx.case("private-mine", visibility="private", org_id="pierre-emil")
        fx.case("in-foreign-org", org_id="solveig")  # shared, but Pierre-Emil is not a member of that org
        fx.case("private-assigned-to-me", visibility="private", owner_id="solveig", assignee_id="pierre-emil", org_id="famille")
        ids = {c["id"] for c in fx.world().open_cases}
        self.assertEqual(ids, {"shared-mine", "private-mine", "private-assigned-to-me"})


class SignalTests(unittest.TestCase):
    def sigs(self, fx: Fx, kind: str, prev=None) -> list[dict]:
        w = fx.world()
        return [s for s in puls.collect_signals(w, prev or {}) if s["kind"] == kind]

    # -- vantar_pa_person -------------------------------------------------------------------
    def test_waiting_on_person_needs_more_than_five_workdays(self):
        fx = Fx(self)
        # Thu 12-10: workdays after Thu 12-03 = 04,07,08,09,10 = 5 -> not older than 5
        fx.case("five", waiting_on="anna", waiting_since="2026-12-03T10:00:00+00:00")
        fx.case("six", waiting_on="berit", waiting_since="2026-12-02T10:00:00+00:00")
        fx.case("no-since", waiting_on="carl")
        fx.case("no-person", waiting_since="2026-10-01T10:00:00+00:00")
        got = self.sigs(fx, "vantar_pa_person")
        self.assertEqual([s["ref"] for s in got], ["six"])
        self.assertEqual(got[0]["detalj"], {"person": "berit", "arbetsdagar": 6})
        self.assertEqual(got[0]["niva"], 1)

    def test_weekends_do_not_count_as_waiting_days(self):
        fx = Fx(self)
        # since Fri 12-04: workdays Mon 7, Tue 8, Wed 9, Thu 10 = 4
        fx.case("c", waiting_on="anna", waiting_since="2026-12-04T10:00:00+00:00")
        self.assertEqual(self.sigs(fx, "vantar_pa_person"), [])

    def test_waiting_escalates_by_level(self):
        fx = Fx(self)
        fx.case("w11", waiting_on="a", waiting_since="2026-11-25T10:00:00+00:00")  # 11 workdays
        fx.case("w21", waiting_on="b", waiting_since="2026-11-11T10:00:00+00:00")
        lv = {s["ref"]: s["niva"] for s in self.sigs(fx, "vantar_pa_person")}
        self.assertEqual(lv, {"w11": 2, "w21": 3})

    # -- extern_deadline --------------------------------------------------------------------
    def test_deadline_within_72_hours(self):
        fx = Fx(self)
        fx.case("in71", due_at=ts(NOW + timedelta(hours=71)))
        fx.case("in73", due_at=ts(NOW + timedelta(hours=73)))
        fx.case("in10", due_at=ts(NOW + timedelta(hours=10)))
        fx.case("late2d", due_at=ts(NOW - timedelta(days=2)))
        fx.case("late30d", due_at=ts(NOW - timedelta(days=30)))
        fx.case("blocked", due_at=ts(NOW + timedelta(hours=30)), waiting_on="anna")
        got = {s["ref"]: s for s in self.sigs(fx, "extern_deadline")}
        self.assertEqual(set(got), {"in71", "in10", "late2d", "blocked"})
        self.assertEqual(got["in71"]["niva"], 1)
        self.assertEqual(got["in10"]["niva"], 2)
        self.assertEqual(got["late2d"]["niva"], 3)
        self.assertEqual(got["blocked"]["detalj"]["lage"], "beroende")

    # -- topp_stillastaende -----------------------------------------------------------------
    def test_top_ready_case_still_for_three_workdays(self):
        fx = Fx(self)
        fx.case("top", rank=1)
        fx.case("below", rank=2)
        fx.stale_vault("below", ago(days=60))  # idle, but not on top: intentionally ignored
        fx.stale_vault("top", NOW - timedelta(days=2))  # Tue 12-08 -> 2 workdays
        self.assertEqual(self.sigs(fx, "topp_stillastaende"), [])
        fx.stale_vault("top", NOW - timedelta(days=3))  # Mon 12-07 -> 3 workdays
        got = self.sigs(fx, "topp_stillastaende")
        self.assertEqual([(s["ref"], s["lane"]) for s in got], [("top", "arbete")])
        self.assertEqual(got[0]["detalj"]["arbetsdagar_utan_rorelse"], 3)

    def test_an_event_counts_as_movement_but_updated_at_does_not(self):
        fx = Fx(self)
        fx.case("top", rank=1, updated_at=ts(ago(minutes=5)))  # import-vault rewrote it just now
        fx.stale_vault("top", ago(days=30))
        got = self.sigs(fx, "topp_stillastaende")
        self.assertEqual([s["ref"] for s in got], ["top"])  # updated_at is ignored
        fx.event("case.ranked", "top", ago(hours=3), **{"from": 2, "to": 1})
        self.assertEqual(self.sigs(fx, "topp_stillastaende"), [])  # a real event moves it

    def test_weekend_is_not_idle_time(self):
        fx = Fx(self)
        fx.case("top", rank=1)
        monday = datetime.fromisoformat("2026-12-14T09:00:00+01:00")
        fx.stale_vault("top", datetime.fromisoformat("2026-12-11T16:00:00+01:00"))  # Friday afternoon
        w = fx.world(monday)
        self.assertEqual([s for s in puls.collect_signals(w, {}) if s["kind"] == "topp_stillastaende"], [])

    def test_top_is_per_lane_and_scheduled_or_waiting_cases_are_not_top(self):
        fx = Fx(self)
        fx.case("work-top", rank=1)
        fx.stale_vault("work-top", ago(days=10))
        fx.case("sched", rank=0, not_before="2027-02-01")
        fx.stale_vault("sched", ago(days=90))
        fx.case("life-top", org_id="pierre-emil", rank=1)
        fx.stale_vault("life-top", ago(days=20))
        got = {(s["lane"], s["ref"]): s for s in self.sigs(fx, "topp_stillastaende")}
        self.assertEqual(set(got), {("arbete", "work-top"), ("liv", "life-top")})

    def test_no_trace_at_all_falls_back_to_created_at(self):
        fx = Fx(self)
        fx.case("top", rank=1, vault_path=str(fx.root / "missing.md"), created_at="2026-11-01T00:00:00+00:00")
        self.assertEqual([s["ref"] for s in self.sigs(fx, "topp_stillastaende")], ["top"])

    # -- gates ------------------------------------------------------------------------------
    def test_gates_are_cases_blocked_on_a_human(self):
        fx = Fx(self)
        fx.case("gate", agent_state="blocked_on_human", gate_prompt="Godkänn migreringen?\nSvara ja/nej")
        fx.case("running", agent_state="running")
        fx.case("closed-gate", status="closed", agent_state="blocked_on_human")
        fx.event("case.gate_opened", "gate", ago(days=7))
        got = self.sigs(fx, "gates")
        self.assertEqual([s["ref"] for s in got], ["gate"])
        self.assertEqual(got[0]["niva"], 3)
        self.assertEqual(got[0]["detalj"]["fraga"], "Godkänn migreringen? Svara ja/nej")

    # -- kanban_fast ------------------------------------------------------------------------
    def test_kanban_cards_without_heartbeat_for_over_two_hours(self):
        fx = Fx(self)
        fx.task("t-fresh", "running", last_heartbeat_at=int(ago(hours=1).timestamp()))
        fx.task("t-stale", "running", last_heartbeat_at=int(ago(hours=3).timestamp()))
        fx.task("t-blocked", "blocked", last_heartbeat_at=int(ago(hours=30).timestamp()), block_kind="needs_input")
        fx.task("t-noheart", "running", started_at=int(ago(hours=5).timestamp()))
        fx.task("t-done", "done", last_heartbeat_at=int(ago(days=9).timestamp()))
        fx.task("t-ready", "ready", last_heartbeat_at=int(ago(days=9).timestamp()))
        got = {s["ref"]: s for s in self.sigs(fx, "kanban_fast")}
        self.assertEqual(set(got), {"t-stale", "t-blocked", "t-noheart"})
        self.assertIsNone(got["t-stale"]["lane"])
        self.assertEqual(got["t-blocked"]["niva"], 2)
        self.assertEqual(got["t-stale"]["niva"], 1)

    def test_kanban_two_hour_boundary(self):
        fx = Fx(self)
        fx.task("t-119", "running", last_heartbeat_at=int(ago(minutes=119).timestamp()))
        fx.task("t-120", "running", last_heartbeat_at=int(ago(minutes=120).timestamp()))  # exactly 2 h: "över 2 h" is not met
        fx.task("t-121", "running", last_heartbeat_at=int(ago(minutes=121).timestamp()))
        self.assertEqual([s["ref"] for s in self.sigs(fx, "kanban_fast")], ["t-121"])

    # -- ooda_drift -------------------------------------------------------------------------
    def test_ooda_drift_keeps_the_three_monitor_signals(self):
        fx = Fx(self)
        fx.sql("INSERT INTO contracts (id, title, status, org_id) VALUES ('c-empty','Tomt','active','merlinstruction')")
        fx.sql("INSERT INTO contracts (id, title, status, org_id) VALUES ('c-ok','Ok','active','merlinstruction')")
        fx.sql("INSERT INTO contracts (id, title, status, org_id) VALUES ('c-parked','Parkerat','parked','merlinstruction')")
        fx.sql("INSERT INTO projects (id, contract_id, title, status, org_id) VALUES ('p-done','c-ok','Klart','active','merlinstruction')")
        fx.case("closed-1", project_id="p-done", status="closed")
        fx.sql("INSERT INTO projects (id, title, status, org_id) VALUES ('p-open','Pågår','active','merlinstruction')")
        fx.case("open-1", project_id="p-open")
        fx.sql("INSERT INTO documents (id, title, freshness_state, org_id) VALUES ('d-stale','Gammalt','stale','pierre-emil')")
        fx.sql("INSERT INTO documents (id, title, freshness_state, org_id) VALUES ('d-fresh','Färskt','fresh','pierre-emil')")
        got = {(s["lane"], s["ref"]): s for s in self.sigs(fx, "ooda_drift")}
        self.assertEqual(
            set(got),
            {("arbete", "kontrakt_utan_projekt"), ("arbete", "projekt_klart_for_malrevision"), ("liv", "dokument_foraldrat")},
        )
        self.assertEqual(got[("arbete", "kontrakt_utan_projekt")]["members"], ["c-empty"])
        self.assertEqual(got[("arbete", "projekt_klart_for_malrevision")]["members"], ["p-done"])

    def test_ooda_drift_skips_inactive_orgs(self):
        fx = Fx(self)
        fx.sql("UPDATE orgs SET status = 'inactive' WHERE id = 'merlinstruction'")
        fx.sql("INSERT INTO contracts (id, title, status, org_id) VALUES ('c-empty','Tomt','active','merlinstruction')")
        self.assertEqual(self.sigs(fx, "ooda_drift"), [])


class RoundTests(unittest.TestCase):
    def test_first_round_reports_then_the_same_state_is_silent(self):
        fx = Fx(self)
        fx.case("c", waiting_on="anna", waiting_since="2026-11-20T10:00:00+00:00")
        first = fx.round()
        self.assertTrue(first["wakeAgent"])
        self.assertEqual(first["interrupt"]["ref"], "c")
        self.assertEqual(fx.run(NOW + timedelta(minutes=30))[0], SILENT)

    def test_nothing_to_say_is_the_exact_silent_line(self):
        fx = Fx(self)
        fx.case("fine", rank=1)
        out, code = fx.run()
        self.assertEqual((out, code), (SILENT, 0))

    def test_at_most_one_interrupt_the_most_important_first(self):
        fx = Fx(self)
        fx.case("blocker", agent_state="blocked_on_human")  # gates (5)
        fx.case("late", due_at=ts(NOW + timedelta(hours=20)))  # extern_deadline (3)
        fx.case("waiter", waiting_on="anna", waiting_since="2026-11-20T10:00:00+00:00")  # vantar (2)
        fx.task("t-old", "running", last_heartbeat_at=int(ago(hours=5).timestamp()))  # kanban_fast (6)
        out = fx.round()
        self.assertEqual(out["interrupt"]["kind"], "vantar_pa_person")
        self.assertIsInstance(out["interrupt"], dict)
        self.assertEqual(out["batch"][0]["kind"], "extern_deadline")
        order = puls.SIGNAL_ORDER
        kinds = kinds_of(out)
        self.assertEqual(kinds, sorted(kinds, key=order.index))
        self.assertEqual(len([1 for k in kinds if k == "vantar_pa_person"]), 1)
        self.assertIn("gates", kinds)
        self.assertIn("kanban_fast", kinds)

    def test_nyss_redo_when_a_dependency_is_cleared_between_rounds(self):
        fx = Fx(self)
        fx.case("blocker")
        fx.case("waiter")
        fx.dep("waiter", "blocker")
        fx.case("sched", not_before="2026-12-11")
        fx.round(NOW - timedelta(hours=2))  # round 1: records beroende + schemalagt
        self.assertNotIn("nyss_redo", kinds_of(fx.round(NOW - timedelta(hours=1))))  # nothing changed
        fx.sql("UPDATE cases SET status = 'closed' WHERE id = 'blocker'")
        fx.sql("UPDATE cases SET not_before = '2026-12-10' WHERE id = 'sched'")
        out = fx.round()
        self.assertEqual(out["interrupt"]["kind"], "nyss_redo")
        refs = sorted(s["ref"] for s in signals_of(out) if s["kind"] == "nyss_redo")
        self.assertEqual(refs, ["sched", "waiter"])
        froms = {s["ref"]: s["detalj"]["fran"] for s in signals_of(out) if s["kind"] == "nyss_redo"}
        self.assertEqual(froms, {"waiter": "beroende", "sched": "schemalagt"})
        self.assertEqual(fx.run(NOW + timedelta(minutes=30))[0], SILENT)  # edge-triggered

    def test_a_case_that_was_always_ready_is_not_nyss_redo(self):
        fx = Fx(self)
        fx.round(NOW - timedelta(hours=1))
        fx.case("brand-new")
        self.assertNotIn("nyss_redo", kinds_of(fx.round()))

    def test_the_same_signal_is_not_repeated_within_three_days(self):
        fx = Fx(self)
        mon = datetime.fromisoformat("2026-12-07T11:00:00+01:00")
        fx.case("c", waiting_on="anna", waiting_since="2026-11-20T10:00:00+00:00")  # level 2 all week
        self.assertEqual(fx.round(mon)["interrupt"]["ref"], "c")
        self.assertEqual(fx.run(mon + timedelta(hours=6))[0], SILENT)
        self.assertEqual(fx.run(mon + timedelta(days=2, hours=22))[0], SILENT)  # Wed 09:00: 2 d 22 h
        again = fx.round(mon + timedelta(days=3, minutes=1))  # Thu 11:01: >= 3 days, raised again
        self.assertEqual(again["interrupt"]["ref"], "c")
        self.assertEqual(fx.run(mon + timedelta(days=3, hours=2))[0], SILENT)

    def test_a_second_nyss_redo_transition_inside_three_days_is_raised_again(self):
        """Contract 9.3: nyss_redo is edge-triggered and comes once per transition, not once per 3 days."""
        fx = Fx(self)
        t0 = NOW - timedelta(hours=3)  # 08:00, then half-hour rounds, all inside the puls hours
        fx.case("blocker")
        fx.case("blocker2")
        fx.case("x")
        fx.dep("x", "blocker")
        fx.round(t0)  # x is beroende
        fx.sql("UPDATE cases SET status = 'closed' WHERE id = 'blocker'")
        first = fx.round(t0 + timedelta(minutes=30))  # transition 1
        self.assertEqual((first["interrupt"]["kind"], first["interrupt"]["ref"]), ("nyss_redo", "x"))
        fx.dep("x", "blocker2")
        self.assertNotIn("nyss_redo", kinds_of(fx.round(t0 + timedelta(minutes=60))))  # beroende again
        fx.sql("UPDATE cases SET status = 'closed' WHERE id = 'blocker2'")
        second = fx.round(t0 + timedelta(minutes=90))  # transition 2, an hour after the first report
        self.assertEqual((second["interrupt"]["kind"], second["interrupt"]["ref"]), ("nyss_redo", "x"))
        self.assertEqual(fx.run(t0 + timedelta(minutes=120))[0], SILENT)  # still edge-triggered: no third

    def test_a_new_gate_on_the_same_case_inside_three_days_is_raised_again(self):
        fx = Fx(self)
        t0 = NOW - timedelta(hours=3)
        fx.case("g", agent_state="blocked_on_human", gate_prompt="Första frågan?")
        fx.event("case.gate_opened", "g", t0 - timedelta(minutes=30))
        first = fx.round(t0)
        self.assertEqual((first["interrupt"]["kind"], first["interrupt"]["ref"]), ("gates", "g"))
        self.assertEqual(fx.run(t0 + timedelta(minutes=30))[0], SILENT)  # the same open gate does not nag
        fx.sql("UPDATE cases SET agent_state = 'idle' WHERE id = 'g'")  # the gate is resolved
        self.assertEqual(fx.run(t0 + timedelta(minutes=60))[0], SILENT)
        fx.sql("UPDATE cases SET agent_state = 'blocked_on_human', gate_prompt = 'Andra frågan?' WHERE id = 'g'")
        fx.event("case.gate_opened", "g", t0 + timedelta(minutes=70))  # a NEW gate, same level 1
        second = fx.round(t0 + timedelta(minutes=90))
        self.assertEqual((second["interrupt"]["kind"], second["interrupt"]["ref"]), ("gates", "g"))
        self.assertEqual(second["interrupt"]["detalj"]["fraga"], "Andra frågan?")
        self.assertEqual(fx.run(t0 + timedelta(minutes=120))[0], SILENT)  # and that one does not nag either

    def test_a_gate_opened_in_the_same_second_as_the_round_is_not_new_next_round(self):
        # production: now is whole seconds, last_reported is stored in seconds, gate stamps carry
        # fractions. A gate opened 300 ms after the whole-second `now` must not be 'newer' than the
        # round that reported it (kills: dropped microsecond truncation, `>=` in the edge compare).
        fx = Fx(self)
        fx.case("g", agent_state="blocked_on_human")
        fx.event("case.gate_opened", "g", NOW + timedelta(microseconds=300000))
        self.assertEqual(fx.round()["interrupt"]["ref"], "g")
        self.assertEqual(fx.run(NOW + timedelta(minutes=30))[0], SILENT)

    def test_an_escalated_signal_is_raised_again_inside_three_days(self):
        fx = Fx(self)
        # 9 workdays waited at NOW: level 1; the day after it is the 10th workday: level 2
        fx.case("c", waiting_on="anna", waiting_since="2026-11-27T10:00:00+00:00")
        first = fx.round()
        self.assertEqual(first["interrupt"]["niva"], 1)
        self.assertEqual(fx.run(NOW + timedelta(hours=2))[0], SILENT)
        nxt = fx.round(NOW + timedelta(days=1))  # Fri 12-11
        self.assertEqual(nxt["interrupt"]["ref"], "c")
        self.assertEqual(nxt["interrupt"]["niva"], 2)

    def test_a_new_member_in_an_aggregated_signal_counts_as_escalation(self):
        fx = Fx(self)
        fx.sql("INSERT INTO contracts (id, title, status, org_id) VALUES ('c1','Ett','active','merlinstruction')")
        self.assertEqual(fx.round()["interrupt"]["detalj"]["antal"], 1)
        self.assertEqual(fx.run(NOW + timedelta(hours=1))[0], SILENT)
        fx.sql("INSERT INTO contracts (id, title, status, org_id) VALUES ('c2','Två','active','merlinstruction')")
        out = fx.round(NOW + timedelta(hours=2))
        self.assertEqual(out["interrupt"]["detalj"]["antal"], 2)

    def test_batched_signals_are_not_repeated_either(self):
        fx = Fx(self)
        fx.case("a", waiting_on="x", waiting_since="2026-11-20T10:00:00+00:00")
        fx.case("b", waiting_on="y", waiting_since="2026-11-20T10:00:00+00:00")
        out = fx.round()
        self.assertEqual(len(signals_of(out)), 2)
        self.assertEqual(len(out["batch"]), 1)
        self.assertEqual(fx.run(NOW + timedelta(hours=3))[0], SILENT)

    def test_baseline_records_everything_and_prints_nothing(self):
        fx = Fx(self)
        fx.case("a", waiting_on="x", waiting_since="2026-11-20T10:00:00+00:00")
        out, code = fx.run(NOW, "--baseline")
        self.assertEqual((out, code), (SILENT, 0))
        self.assertEqual(fx.run(NOW + timedelta(hours=1))[0], SILENT)
        # ... and works in quiet hours too (it is an activation step, not a round)
        sat = datetime.fromisoformat("2026-12-12T11:00:00+01:00")
        self.assertTrue(json.loads(fx.run(sat, "--baseline")[0]) == {"wakeAgent": False})

    def test_state_file_format(self):
        fx = Fx(self)
        fx.case("blocker")
        fx.case("waiter")
        fx.dep("waiter", "blocker")
        fx.case("late", waiting_on="x", waiting_since="2026-11-20T10:00:00+00:00")
        fx.round()
        st = json.loads(fx.state.read_text())
        self.assertEqual(st["version"], 1)
        self.assertEqual(st["states"]["waiter"], "beroende")
        self.assertEqual(st["states"]["blocker"], "redo")
        rec = st["signals"]["vantar_pa_person:arbete:late"]
        self.assertEqual(rec["level"], 2)
        self.assertEqual(rec["kind"], "vantar_pa_person")
        self.assertEqual(rec["last_reported"], NOW.isoformat(timespec="seconds"))
        self.assertEqual(rec["first_reported"], rec["last_reported"])
        self.assertIn("batched", st)

    def test_corrupt_state_is_treated_as_empty(self):
        fx = Fx(self)
        fx.case("c", waiting_on="a", waiting_since="2026-11-20T10:00:00+00:00")
        fx.state.write_text("{not json")
        self.assertEqual(fx.round()["interrupt"]["ref"], "c")
        self.assertEqual(json.loads(fx.state.read_text())["version"], 1)

    def test_unwritable_state_is_loud_not_nagging(self):
        fx = Fx(self)
        fx.case("c", waiting_on="a", waiting_since="2026-11-20T10:00:00+00:00")
        ro = fx.root / "ro"
        ro.mkdir()
        ro.chmod(stat.S_IRUSR | stat.S_IXUSR)
        self.addCleanup(lambda: ro.chmod(stat.S_IRWXU))
        if os.access(ro, os.W_OK):
            self.skipTest("running as a user that can write to read-only directories")
        fx.state = ro / "puls-state.json"
        out, code = fx.run()
        self.assertEqual((out, code), (SILENT, 2))


class QuietHoursTests(unittest.TestCase):
    def test_quiet_outside_07_19_on_weekdays_and_all_weekend(self):
        cases = {
            "Thu 06:59": ("2026-12-10T06:59:00+01:00", True),
            "Thu 07:00": ("2026-12-10T07:00:00+01:00", False),
            "Thu 18:59": ("2026-12-10T18:59:00+01:00", False),
            "Thu 19:00": ("2026-12-10T19:00:00+01:00", True),
            "Sat 11:00": ("2026-12-12T11:00:00+01:00", True),
            "Sun 09:00": ("2026-12-13T09:00:00+01:00", True),
            "Mon 07:30": ("2026-12-14T07:30:00+01:00", False),
        }
        for name, (raw, quiet) in cases.items():
            with self.subTest(name):
                self.assertEqual(puls.is_quiet(datetime.fromisoformat(raw)), quiet)

    def test_quiet_tick_prints_silent_and_writes_nothing(self):
        fx = Fx(self)
        fx.case("c", waiting_on="a", waiting_since="2026-11-20T10:00:00+00:00")
        for raw in ("2026-12-12T11:00:00+01:00", "2026-12-10T06:00:00+01:00", "2026-12-10T21:00:00+01:00"):
            self.assertEqual(fx.run(datetime.fromisoformat(raw))[0], SILENT)
        self.assertFalse(fx.state.exists())

    def test_quiet_tick_does_not_even_open_the_database(self):
        fx = Fx(self)
        fx.db = fx.root / "does-not-exist.db"
        out, code = fx.run(datetime.fromisoformat("2026-12-13T10:00:00+01:00"))
        self.assertEqual((out, code), (SILENT, 0))

    def test_signals_are_kept_for_the_next_morning_round(self):
        fx = Fx(self)
        fx.case("c", waiting_on="a", waiting_since="2026-11-20T10:00:00+00:00")
        fx.case("blocker")
        fx.case("waiter")
        fx.dep("waiter", "blocker")
        fx.round(datetime.fromisoformat("2026-12-10T18:00:00+01:00"))  # Thu evening, records states
        fx.sql("UPDATE cases SET status='closed' WHERE id='blocker'")  # happens during the night
        self.assertEqual(fx.run(datetime.fromisoformat("2026-12-12T10:00:00+01:00"))[0], SILENT)  # Saturday
        monday = fx.round(datetime.fromisoformat("2026-12-14T07:00:00+01:00"))
        self.assertEqual(monday["interrupt"]["kind"], "nyss_redo")
        self.assertEqual(monday["interrupt"]["ref"], "waiter")


class OutputTests(unittest.TestCase):
    def test_output_is_deterministic_and_has_no_timestamps(self):
        fx = Fx(self)
        fx.case("w", waiting_on="a", waiting_since="2026-11-20T10:00:00+00:00", due_at=ts(NOW + timedelta(hours=20)))
        fx.case("top", rank=1)
        fx.stale_vault("top", ago(days=9))
        fx.task("t-old", "running", last_heartbeat_at=int(ago(hours=5).timestamp()))
        first, _ = fx.run()
        saved = fx.state.read_text()
        fx.state.unlink()
        second, _ = fx.run()
        self.assertEqual(first, second)
        self.assertEqual(saved, fx.state.read_text())
        self.assertIsNone(re.search(r"\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2}", first), first)
        # sorted keys, one line, valid JSON
        self.assertEqual(first, json.dumps(json.loads(first), sort_keys=True, ensure_ascii=False))
        out = json.loads(first)
        self.assertEqual(sorted(out), ["batch", "interrupt", "wakeAgent"])
        self.assertTrue(out["wakeAgent"])

    def test_the_sensor_never_writes_to_the_database(self):
        fx = Fx(self)
        fx.case("c", waiting_on="a", waiting_since="2026-11-20T10:00:00+00:00")
        fx.conn.close()
        before = hashlib.sha256(fx.db.read_bytes()).hexdigest()
        mtime = fx.db.stat().st_mtime_ns
        fx.round()
        fx.run(NOW, "--brief", "morgon")
        fx.run(NOW, "--brief", "kvall")
        self.assertEqual(hashlib.sha256(fx.db.read_bytes()).hexdigest(), before)
        self.assertEqual(fx.db.stat().st_mtime_ns, mtime)
        conn = puls.open_readonly(fx.db)
        with self.assertRaises(sqlite3.OperationalError):
            conn.execute("INSERT INTO events (event_kind, entity_type, entity_id, created_at) VALUES ('x','x','x','x')")
        with self.assertRaises(sqlite3.OperationalError):
            conn.execute("DELETE FROM cases")
        conn.close()

    def test_cli_as_a_subprocess(self):
        fx = Fx(self)
        fx.case("c", waiting_on="a", waiting_since="2026-11-20T10:00:00+00:00")
        fx.conn.close()
        cmd = [sys.executable, str(SCRIPT), "--db", str(fx.db), "--state", str(fx.state), "--now", NOW.isoformat()]
        first = subprocess.run(cmd, capture_output=True, text=True, check=True)
        self.assertEqual(json.loads(first.stdout)["interrupt"]["ref"], "c")
        second = subprocess.run(cmd, capture_output=True, text=True, check=True)
        self.assertEqual(second.stdout.strip(), SILENT)

    def test_missing_database_is_silent(self):
        fx = Fx(self)
        fx.db = fx.root / "gone.db"
        out, code = fx.run()
        self.assertEqual((out, code), (SILENT, 0))

    def test_uses_no_third_party_or_network_modules(self):
        src = SCRIPT.read_text()
        imported = set(re.findall(r"^(?:from|import)\s+([a-z_0-9]+)", src, re.M))
        self.assertTrue(imported <= set(sys.stdlib_module_names), imported - set(sys.stdlib_module_names))
        for banned in ("urllib", "http", "socket", "requests", "subprocess", "openai", "anthropic"):
            self.assertNotIn(banned, imported)


class BriefTests(unittest.TestCase):
    def test_morning_brief(self):
        fx = Fx(self)
        fx.case("work-top", rank=1, title="Arbete överst")
        fx.case("work-2", rank=2)
        fx.case("life-top", org_id="pierre-emil", rank=1, title="Liv överst")
        fx.case("dep-closed-yesterday")
        fx.case("closer")
        fx.dep("dep-closed-yesterday", "closer")
        fx.sql("UPDATE cases SET status='closed' WHERE id='closer'")
        fx.event("case.closed", "closer", ago(hours=20))  # Wed 12-09 15:00 local
        fx.case("dep-closed-long-ago")
        fx.case("closer-old")
        fx.dep("dep-closed-long-ago", "closer-old")
        fx.sql("UPDATE cases SET status='closed' WHERE id='closer-old'")
        fx.event("case.closed", "closer-old", ago(days=5))
        fx.case("unlinked-yesterday")
        fx.event("case.dependency_removed", "unlinked-yesterday", ago(hours=20), person="anna")
        fx.case("unlinked-long-ago")
        fx.event("case.dependency_removed", "unlinked-long-ago", ago(days=5))
        fx.case("sched-today", not_before="2026-12-10")
        fx.case("sched-before-yesterday", not_before="2026-12-08")
        fx.case("sched-future", not_before="2026-12-20")
        fx.case("gate", agent_state="blocked_on_human", gate_prompt="Godkänn?")
        fx.task("t-human", "blocked", block_kind="needs_input")
        fx.task("t-dep", "blocked", block_kind="dependency")
        out = fx.round(NOW, "--brief", "morgon")
        self.assertEqual(out["brief"], "morgon")
        self.assertEqual(out["toppen"]["arbete"]["id"], "work-top")
        self.assertEqual(out["toppen"]["liv"]["id"], "life-top")
        self.assertEqual(out["toppen"]["liv"]["position"], 1)
        woken = {i["id"]: i["orsak"] for i in out["vaknat"]}
        self.assertEqual(
            woken,
            {
                "dep-closed-yesterday": ["beroende_klart"],
                "sched-today": ["not_before"],
                "unlinked-yesterday": ["beroende_borttaget"],
            },
        )
        self.assertEqual([g["id"] for g in out["vantar_pa_pierre_emil"]["gates"]], ["gate"])
        self.assertEqual([t["id"] for t in out["vantar_pa_pierre_emil"]["kort"]], ["t-human"])
        self.assertEqual(out["kon"]["arbete"]["schemalagt"], 1)

    def test_monday_morning_looks_back_to_friday(self):
        fx = Fx(self)
        monday = datetime.fromisoformat("2026-12-14T07:30:00+01:00")
        fx.case("sat", not_before="2026-12-12")
        fx.case("mon", not_before="2026-12-14")
        fx.case("fri", not_before="2026-12-11")
        fx.case("closer")
        fx.case("waiter")
        fx.dep("waiter", "closer")
        fx.sql("UPDATE cases SET status='closed' WHERE id='closer'")
        fx.event("case.closed", "closer", datetime.fromisoformat("2026-12-11T16:00:00+01:00"))
        out = fx.round(monday, "--brief", "morgon")
        self.assertEqual({i["id"] for i in out["vaknat"]}, {"sat", "mon", "waiter"})

    def test_morning_brief_includes_what_was_batched_since_yesterday(self):
        fx = Fx(self)
        fx.case("a", waiting_on="x", waiting_since="2026-11-20T10:00:00+00:00")
        fx.case("b", waiting_on="y", waiting_since="2026-11-20T10:00:00+00:00")
        fx.round(NOW - timedelta(hours=20))  # Wed 15:00: one interrupt, one batched
        out = fx.round(NOW, "--brief", "morgon")
        self.assertEqual(len(out["batchat"]), 1)
        self.assertEqual(out["batchat"][0]["kind"], "vantar_pa_person")

    def test_evening_brief_done_and_moved_today(self):
        fx = Fx(self)
        eve = datetime.fromisoformat("2026-12-10T18:30:00+01:00")
        fx.case("done-today", status="closed", completed_at="2026-12-10")
        fx.event("case.closed", "done-today", datetime.fromisoformat("2026-12-10T10:00:00+01:00"))
        fx.case("done-yesterday", status="closed", completed_at="2026-12-09")
        fx.event("case.closed", "done-yesterday", datetime.fromisoformat("2026-12-09T10:00:00+01:00"))
        fx.case("life-done", status="closed", org_id="pierre-emil")
        fx.event("case.closed", "life-done", datetime.fromisoformat("2026-12-10T12:00:00+01:00"))
        fx.case("ranked")
        fx.event("case.ranked", "ranked", datetime.fromisoformat("2026-12-10T09:00:00+01:00"), **{"from": 5, "to": 1})
        fx.event("case.ranked", "ranked", datetime.fromisoformat("2026-12-09T09:00:00+01:00"), **{"from": 9, "to": 5})
        fx.case("scheduled")
        fx.event("case.scheduled", "scheduled", datetime.fromisoformat("2026-12-10T10:30:00+01:00"),
                 not_before="2027-01-15", previous=None)
        fx.event("project.ranked", "p1", datetime.fromisoformat("2026-12-10T10:45:00+01:00"), etype="project",
                 title="Projekt ett", **{"from": 2, "to": 1})
        fx.event("case.created", "ranked", datetime.fromisoformat("2026-12-10T08:00:00+01:00"))  # not a move
        fx.case("private-solveig", visibility="private", owner_id="solveig", assignee_id="solveig", org_id="famille")
        fx.event("case.ranked", "private-solveig", datetime.fromisoformat("2026-12-10T11:00:00+01:00"), **{"to": 1})
        fx.task("t-done-today", "done", completed_at=int(datetime.fromisoformat("2026-12-10T14:00:00+01:00").timestamp()))
        fx.task("t-done-before", "done", completed_at=int(datetime.fromisoformat("2026-12-08T14:00:00+01:00").timestamp()))
        fx.task("t-done-yesterday", "done", completed_at=int(datetime.fromisoformat("2026-12-09T14:00:00+01:00").timestamp()))
        fx.task("t-done-late-yesterday", "done", completed_at=int(datetime.fromisoformat("2026-12-09T23:59:59+01:00").timestamp()))
        fx.task("t-done-midnight", "done", completed_at=int(datetime.fromisoformat("2026-12-10T00:00:00+01:00").timestamp()))
        out = fx.round(eve, "--brief", "kvall")
        self.assertEqual(out["brief"], "kvall")
        self.assertEqual(
            out["klart_idag"]["arenden"],
            [{"id": "done-today", "lane": "arbete", "titel": "Ärende done-today"},
             {"id": "life-done", "lane": "liv", "titel": "Ärende life-done"}],
        )
        # only cards done today: yesterday (also 23:59:59) is out, local midnight is in
        self.assertEqual([t["id"] for t in out["klart_idag"]["kort"]], ["t-done-midnight", "t-done-today"])
        moved = [(m["handelse"], m["id"]) for m in out["flyttat_idag"]]
        self.assertEqual(moved, [("case.ranked", "ranked"), ("case.scheduled", "scheduled"), ("project.ranked", "p1")])
        self.assertEqual(out["flyttat_idag"][0]["fran"], 5)
        self.assertEqual(out["flyttat_idag"][0]["till"], 1)
        self.assertEqual(out["flyttat_idag"][1]["not_before"], "2027-01-15")
        self.assertEqual(out["flyttat_idag"][2]["titel"], "Projekt ett")

    def test_briefs_have_no_timestamps_and_write_no_state(self):
        fx = Fx(self)
        fx.case("c", rank=1)
        for which in ("morgon", "kvall"):
            out, code = fx.run(NOW, "--brief", which)
            self.assertEqual(code, 0)
            self.assertIsNone(re.search(r"\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2}", out))
            self.assertEqual(out, fx.run(NOW, "--brief", which)[0])
        self.assertFalse(fx.state.exists())

    def test_briefs_ignore_quiet_hours(self):
        fx = Fx(self)
        fx.case("c", rank=1)
        sat = datetime.fromisoformat("2026-12-12T08:00:00+01:00")
        self.assertEqual(fx.round(sat, "--brief", "morgon")["brief"], "morgon")


class WorkdayTests(unittest.TestCase):
    def test_workdays_between(self):
        d = datetime.fromisoformat
        f = lambda a, b: puls.workdays_between(d(a).date(), d(b).date())  # noqa: E731
        self.assertEqual(f("2026-12-03", "2026-12-10"), 5)
        self.assertEqual(f("2026-12-04", "2026-12-07"), 1)  # Fri -> Mon
        self.assertEqual(f("2026-12-05", "2026-12-06"), 0)  # Sat -> Sun
        self.assertEqual(f("2026-12-10", "2026-12-10"), 0)
        self.assertEqual(f("2026-12-11", "2026-12-10"), 0)

    def test_parse_instant_handles_koherent_timestamps(self):
        tz = NOW.tzinfo
        a = puls.parse_instant("2026-12-10T14:21:06.211189492+00:00", tz)
        self.assertEqual(a.isoformat()[:19], "2026-12-10T14:21:06")
        b = puls.parse_instant("2026-12-13", tz)
        self.assertEqual((b.hour, b.utcoffset()), (0, NOW.utcoffset()))
        self.assertIsNone(puls.parse_instant("imorgon", tz))
        self.assertIsNone(puls.parse_instant("", tz))
        self.assertIsNone(puls.parse_instant(None, tz))


if __name__ == "__main__":
    unittest.main()
