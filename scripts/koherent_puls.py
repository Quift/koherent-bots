#!/usr/bin/env python3
"""Koherent puls v2 -- a zero-token sensor with initiative and no nagging (contract E9b).

Runs as a Hermes cron `script`. It looks often, says rarely, moves focus to what changed and
interrupts at most once per round.  No language model, stdlib only, the database is opened
read-only.  The only file it writes is its own state file (`puls-state.json`).

Normal round (default):
  * outside 07-19 on weekdays (and all weekend): prints `{"wakeAgent": false}`, touches nothing,
    so signals are kept for the next morning round;
  * otherwise: derives the signals, drops what was already reported within 3 days (unless it has
    escalated), and prints one line of deterministic JSON without timestamps:
    `{"batch": [...], "interrupt": {...}, "wakeAgent": true}`; with nothing new the line is
    `{"wakeAgent": false}`.

Brief mode: `--brief morgon|kvall` prints the material for the morning brief / the end-of-day
review (read-only, no state written).  `--baseline` records every current signal as reported
without printing it (run once after grooming, so old debt does not page anyone).

The queue rules (lanes, the three derived states, queue order) are a read-only port of
`src/queue.rs` (contract E9a section 1-2).  It works on a database that has not been migrated to
E9a yet: every open case is then `redo`.
"""
from __future__ import annotations

import argparse
import json
import os
import sqlite3
import sys
import tempfile
from datetime import date, datetime, timedelta, tzinfo
from pathlib import Path

STATE_VERSION = 1

# --- tunables (contract E9b section "Tunables") -----------------------------------------------
QUIET_FROM_HOUR = 7  # puls runs 07:00 ..
QUIET_TO_HOUR = 19  # .. 18:59, Monday-Friday
REPEAT_DAYS = 3  # the same signal is not raised again within 3 days unless it escalated
WAITING_PERSON_WORKDAYS = 5  # vantar_pa_person: waiting_since older than this many workdays
DEADLINE_WINDOW_HOURS = 72  # extern_deadline: due_at within this many hours (E9a wake window)
DEADLINE_OVERDUE_DAYS = 7  # a deadline missed longer ago than this is old debt, not a signal
TOP_IDLE_WORKDAYS = 3  # topp_stillastaende: the top ready case has not moved for this long
KANBAN_STALE_HOURS = 2  # kanban_fast: blocked/running without heartbeat for this long
BATCH_KEEP_DAYS = 7
SIGNAL_KEEP_DAYS = 14
OODA_EXAMPLES = 5

# Escalation thresholds: level = 1 + number of thresholds the measurement has reached.
WAITING_LEVELS = (10, 20)  # workdays waited
TOP_IDLE_LEVELS = (6, 10)  # workdays idle
GATE_LEVELS = (2, 5)  # workdays the gate has been open
KANBAN_LEVELS = (12, 48)  # hours without heartbeat

OPEN_STATUSES = ("active", "waiting", "blocked")
RANKING_PROJECT_STATUSES = ("active", "waiting", "blocked")
CLI_QUEUE_EVENTS = ("case.ranked", "case.scheduled", "case.dependency_added", "case.dependency_removed")

# Priority order of signal kinds (most important first).  The first reportable signal in this
# order (then lane arbete before liv) becomes the interrupt; the rest is batched.
SIGNAL_ORDER = (
    "nyss_redo",
    "vantar_pa_person",
    "extern_deadline",
    "topp_stillastaende",
    "gates",
    "kanban_fast",
    "ooda_drift",
)
LANE_ORDER = {"arbete": 0, "liv": 1, None: 2}
LANES = ("arbete", "liv")
STATES = ("redo", "schemalagt", "beroende")
PRIORITY_ORD = {"critical": 0, "high": 1, "medium": 2}
HUMAN_BLOCK_KINDS = (None, "", "needs_input", "capability")

SILENT = {"wakeAgent": False}


# =============================================================================================
# Small helpers
# =============================================================================================
def dumps(obj) -> str:
    return json.dumps(obj, sort_keys=True, ensure_ascii=False)


def default_db_path() -> Path:
    env = os.environ.get("KOHERENT_RO_DB") or os.environ.get("KOHERENT_DB")
    if env:
        return Path(env)
    mirror = Path.home() / ".local" / "share" / "koherent" / "koherent-ro-mirror.db"
    if mirror.is_file():
        return mirror
    if os.environ.get("HERMES_KANBAN_DB"):
        return Path(os.environ["HERMES_KANBAN_DB"])
    return Path.home() / ".local" / "share" / "koherent" / "koherent.db"


def default_kanban_db_path(main_db: Path) -> Path | None:
    env = os.environ.get("HERMES_KANBAN_DB")
    cand = Path(env) if env else (Path.home() / ".hermes" / "kanban.db")
    try:
        if cand.is_file() and cand.resolve() != main_db.resolve():
            return cand
    except OSError:
        return None
    return None


def default_state_path() -> Path:
    env = os.environ.get("KOHERENT_PULS_STATE")
    if env:
        return Path(env)
    return Path.home() / ".local" / "share" / "koherent" / "puls-state.json"


def parse_ymd(raw) -> date | None:
    s = str(raw or "").strip()
    if len(s) != 10:
        return None
    try:
        return date.fromisoformat(s)
    except ValueError:
        return None


def parse_instant(raw, tz: tzinfo | None) -> datetime | None:
    """RFC 3339 -> aware datetime; anything else with a leading YYYY-MM-DD -> local midnight.

    Same rule as `db::parse_calendar_instant`: Google mixes all-day dates and offset stamps.
    """
    if raw is None:
        return None
    s = str(raw).strip()
    if not s:
        return None
    try:
        dt = datetime.fromisoformat(s)
    except ValueError:
        dt = None
    if dt is not None and dt.tzinfo is not None:
        return dt
    d = parse_ymd(s[:10])
    if d is None:
        return None
    return datetime(d.year, d.month, d.day, tzinfo=tz)


def epoch_to_dt(value, tz: tzinfo | None) -> datetime | None:
    try:
        return datetime.fromtimestamp(int(value), tz)
    except (TypeError, ValueError, OverflowError, OSError):
        return None


def is_workday(d: date) -> bool:
    return d.weekday() < 5


def workdays_between(start: date, end: date) -> int:
    """Number of Monday-Friday days `d` with `start < d <= end` (no holiday calendar)."""
    n = 0
    d = start
    while d < end:
        d += timedelta(days=1)
        if is_workday(d):
            n += 1
    return n


def prev_workday(d: date) -> date:
    d -= timedelta(days=1)
    while not is_workday(d):
        d -= timedelta(days=1)
    return d


def level_for(value: float, thresholds: tuple) -> int:
    return 1 + sum(1 for t in thresholds if value >= t)


def is_quiet(now: datetime) -> bool:
    return not is_workday(now.date()) or not (QUIET_FROM_HOUR <= now.hour < QUIET_TO_HOUR)


def table_columns(conn: sqlite3.Connection, table: str) -> set[str]:
    try:
        return {r[1] for r in conn.execute(f"PRAGMA table_info({table})")}
    except sqlite3.Error:
        return set()


def select_rows(conn: sqlite3.Connection, table: str, wanted: tuple, where: str = "", params=()) -> list[dict]:
    """SELECT only the columns that exist (NULL for the rest), so an unmigrated db still works."""
    have = table_columns(conn, table)
    if not have:
        return []
    cols = ", ".join(c if c in have else f"NULL AS {c}" for c in wanted)
    sql = f"SELECT {cols} FROM {table}" + (f" WHERE {where}" if where else "")
    try:
        cur = conn.execute(sql, params)
    except sqlite3.Error:
        return []
    return [dict(zip(wanted, r)) for r in cur.fetchall()]


def open_readonly(path: Path) -> sqlite3.Connection | None:
    if not path.is_file():
        return None
    try:
        conn = sqlite3.connect(f"file:{path}?mode=ro", uri=True, timeout=3.0)
        conn.execute("PRAGMA query_only = ON")
        conn.execute("SELECT 1 FROM sqlite_master LIMIT 1")
        return conn
    except sqlite3.Error:
        return None


# =============================================================================================
# The queue: a read-only port of src/queue.rs (contract E9a)
# =============================================================================================
def bucket_lane(bucket) -> str:
    return "liv" if bucket == "personal" else "arbete"


def derive_state(now: datetime, not_before, due_at, has_open_deps: bool, waiting_on) -> tuple[str, list[str]]:
    """`beroende` > `schemalagt` > `redo`; a deadline within 72 h wakes `schemalagt` only."""
    tz = now.tzinfo
    today = now.date()
    nb = parse_ymd(str(not_before)[:10]) if not_before else None
    not_before_future = nb is not None and nb > today
    due_raw = str(due_at).strip() if due_at else ""
    due_instant = parse_instant(due_raw, tz) if due_raw else None
    due_soon = due_instant is not None and due_instant - timedelta(hours=DEADLINE_WINDOW_HOURS) <= now
    overdue = False
    if due_instant is not None:
        if len(due_raw) == 10:  # a bare date is "due that day"
            d = parse_ymd(due_raw)
            overdue = d is not None and d < today
        else:
            overdue = due_instant < now
    waiting = has_open_deps or bool(waiting_on and str(waiting_on).strip())
    flags: list[str] = []
    if waiting:
        state = "beroende"
        if due_soon:
            flags.append("deadline_blockerad")
    elif not_before_future:
        if due_soon:
            flags.append("vaknad_av_deadline")
            state = "redo"
        else:
            state = "schemalagt"
    else:
        state = "redo"
    if due_instant is not None:
        flags.append("deadline")
        if overdue:
            flags.append("deadline_forsenad")
        elif due_soon:
            flags.append("deadline_72h")
    return state, flags


def effective_project_rank(project_rank, project_status, project_lane: str, case_lane: str):
    """Only an open project ranks, and only for cases in the project's own lane (contract 2.2)."""
    if project_status in RANKING_PROJECT_STATUSES and project_lane == case_lane:
        return project_rank
    return None


def sort_key(c: dict) -> tuple:
    big = 1 << 62
    return (
        c["project_rank"] if c["project_rank"] is not None else big,
        c["rank"] if c["rank"] is not None else big,
        PRIORITY_ORD.get(c["priority"], 3),
        c["created_at"] or "",
        c["id"],
    )


def viewer_is_member(org: dict | None, viewer: str, viewer_kind: str) -> bool:
    if viewer_kind != "human" or org is None:
        return True
    return viewer in org["members"]


def can_view(viewer: str, viewer_kind: str, owner_id, visibility, assignee_id) -> bool:
    if visibility != "private" or viewer_kind == "system":
        return True
    return viewer == owner_id or viewer == assignee_id


class World:
    """Everything one round needs, loaded once, read-only."""

    def __init__(self, conn: sqlite3.Connection, now: datetime, viewer: str, kanban_conn: sqlite3.Connection | None = None):
        self.conn = conn
        self.kanban_conn = kanban_conn if kanban_conn is not None else conn
        self.now = now
        self.tz = now.tzinfo
        self.viewer = viewer
        self._load()

    # -- loading ----------------------------------------------------------------------------
    def _load(self) -> None:
        conn = self.conn
        self.orgs: dict[str, dict] = {}
        for r in select_rows(conn, "orgs", ("id", "bucket", "status", "members_json")):
            try:
                members = json.loads(r["members_json"] or "[]")
            except ValueError:
                members = []
            self.orgs[r["id"]] = {"bucket": r["bucket"], "status": r["status"], "members": list(members)}
        actor = select_rows(conn, "actors", ("id", "kind"), "id = ?", (self.viewer,))
        self.viewer_kind = actor[0]["kind"] if actor else "human"

        projects = {
            r["id"]: r
            for r in select_rows(conn, "projects", ("id", "title", "status", "org_id", "rank", "goal_id"))
        }
        self.projects = projects
        self.deps: dict[str, list[str]] = {}
        have = table_columns(conn, "case_deps")
        if have:
            for case_id, dep in conn.execute(
                "SELECT d.case_id, d.depends_on_case_id FROM case_deps d "
                "JOIN cases dc ON dc.id = d.depends_on_case_id WHERE dc.status <> 'closed' "
                "ORDER BY d.created_at, d.depends_on_case_id"
            ):
                self.deps.setdefault(case_id, []).append(dep)

        rows = select_rows(
            conn,
            "cases",
            (
                "id", "title", "status", "priority", "project_id", "rank", "assignee_id", "owner_id",
                "visibility", "org_id", "due_at", "not_before", "waiting_on", "waiting_since",
                "agent_state", "gate_prompt", "created_at", "vault_path", "hermes_task_id", "completed_at",
            ),
        )
        self.all_cases: dict[str, dict] = {}
        self.open_cases: list[dict] = []
        for r in rows:
            self.all_cases[r["id"]] = r
            if r["status"] not in OPEN_STATUSES:
                continue
            org = self.orgs.get(r["org_id"]) if r["org_id"] else None
            if not viewer_is_member(org, self.viewer, self.viewer_kind):
                continue
            if not can_view(self.viewer, self.viewer_kind, r["owner_id"], r["visibility"], r["assignee_id"]):
                continue
            proj = projects.get(r["project_id"]) if r["project_id"] else None
            case_bucket = (self.orgs.get(r["org_id"]) or {}).get("bucket") if r["org_id"] else None
            proj_org = (self.orgs.get(proj["org_id"]) or {}) if proj and proj["org_id"] else {}
            bucket = case_bucket or proj_org.get("bucket")
            lane = bucket_lane(bucket)
            project_lane = bucket_lane(proj_org.get("bucket"))
            state, flags = derive_state(
                self.now, r["not_before"], r["due_at"], bool(self.deps.get(r["id"])), r["waiting_on"]
            )
            if bucket is None:
                flags.append("org_saknas")
            if r["agent_state"] == "blocked_on_human":
                flags.append("gate")
            r = dict(r)
            r.update(
                lane=lane,
                state=state,
                flags=flags,
                project_rank=effective_project_rank(
                    proj["rank"] if proj else None, proj["status"] if proj else None, project_lane, lane
                ),
                project_title=proj["title"] if proj else None,
                position=None,
            )
            self.open_cases.append(r)
        for lane in LANES:
            ready = sorted((c for c in self.open_cases if c["lane"] == lane and c["state"] == "redo"), key=sort_key)
            for i, c in enumerate(ready, 1):
                c["position"] = i
        self.queue = {
            lane: sorted(
                (c for c in self.open_cases if c["lane"] == lane and c["state"] == "redo"), key=sort_key
            )
            for lane in LANES
        }
        self.states = {c["id"]: c["state"] for c in self.open_cases}

    # -- helpers ----------------------------------------------------------------------------
    def case_events(self, case_id: str, kinds: tuple | None = None) -> list[tuple[datetime, str, dict]]:
        if not table_columns(self.conn, "events"):
            return []
        out = []
        try:
            cur = self.conn.execute(
                "SELECT created_at, event_kind, payload_json FROM events "
                "WHERE entity_type = 'case' AND entity_id = ? ORDER BY id",
                (case_id,),
            )
        except sqlite3.Error:
            return []
        for created_at, kind, payload in cur:
            if kinds and kind not in kinds:
                continue
            ts = parse_instant(created_at, self.tz)
            if ts is None:
                continue
            try:
                pl = json.loads(payload or "{}")
            except ValueError:
                pl = {}
            out.append((ts, kind, pl))
        return out

    def last_movement(self, case: dict) -> datetime | None:
        """Latest sign of life: case events, mtime of vault_path, work on its kanban card.

        Never `updated_at`: `import-vault` rewrites it for every case.  Falls back to
        `created_at` when there is no other trace at all.
        """
        seen: list[datetime] = []
        evs = self.case_events(case["id"])
        if evs:
            seen.append(max(e[0] for e in evs))
        vp = case.get("vault_path")
        if vp:
            try:
                seen.append(datetime.fromtimestamp(os.stat(vp).st_mtime, self.tz))
            except OSError:
                pass
        if case.get("hermes_task_id") and table_columns(self.conn, "tasks"):
            task = select_rows(
                self.conn, "tasks", ("last_heartbeat_at", "started_at", "completed_at"), "id = ?",
                (case["hermes_task_id"],),
            )
            for t in task:
                for v in (t["last_heartbeat_at"], t["started_at"], t["completed_at"]):
                    dt = epoch_to_dt(v, self.tz) if v is not None else None
                    if dt:
                        seen.append(dt)
        if seen:
            return max(seen)
        return parse_instant(case.get("created_at"), self.tz)

    def lane_for_case(self, c: dict) -> str:
        """Lane of any case (open or not): its own org's bucket, else its project's org, else arbete."""
        bucket = (self.orgs.get(c["org_id"]) or {}).get("bucket") if c["org_id"] else None
        if bucket is None and c["project_id"]:
            proj = self.projects.get(c["project_id"])
            if proj and proj["org_id"]:
                bucket = (self.orgs.get(proj["org_id"]) or {}).get("bucket")
        return bucket_lane(bucket)

    def lane_of_org(self, org_id) -> str:
        return bucket_lane((self.orgs.get(org_id) or {}).get("bucket") if org_id else None)


# =============================================================================================
# Signals
# =============================================================================================
def make_signal(kind: str, lane, ref: str, titel: str, level: int, detalj: dict, members=None,
                edge=False, edge_at=None) -> dict:
    """`edge=True`: an event (a transition), not a state: every occurrence is reported, never anti-tjat'd.
    `edge_at`: when the event happened; it is reported again if it is later than `last_reported`.
    Neither is printed (public_item picks fields) nor stored in the state file."""
    sig = {
        "kind": kind,
        "lane": lane,
        "ref": ref,
        "titel": titel,
        "niva": level,
        "detalj": detalj,
        "key": f"{kind}:{lane or '-'}:{ref}",
    }
    if members is not None:
        sig["members"] = sorted(members)
    if edge:
        sig["edge"] = True
    if edge_at is not None:
        sig["edge_at"] = edge_at
    return sig


def sig_nyss_redo(w: World, prev_states: dict) -> list[dict]:
    out = []
    for c in w.open_cases:
        if c["state"] == "redo" and prev_states.get(c["id"]) in ("beroende", "schemalagt"):
            out.append(
                make_signal(
                    "nyss_redo", c["lane"], c["id"], c["title"], 1,
                    {"fran": prev_states[c["id"]], "position": c["position"]},
                    edge=True,  # already edge-triggered against `states`: one signal per transition
                )
            )
    return out


def sig_vantar_pa_person(w: World) -> list[dict]:
    out = []
    today = w.now.date()
    for c in w.open_cases:
        who = (c["waiting_on"] or "").strip()
        since = parse_instant(c["waiting_since"], w.tz) if c["waiting_since"] else None
        if not who or since is None:
            continue
        waited = workdays_between(since.astimezone(w.tz).date(), today)
        if waited > WAITING_PERSON_WORKDAYS:
            out.append(
                make_signal(
                    "vantar_pa_person", c["lane"], c["id"], c["title"],
                    level_for(waited, WAITING_LEVELS), {"person": who, "arbetsdagar": waited},
                )
            )
    return out


def sig_extern_deadline(w: World) -> list[dict]:
    out = []
    for c in w.open_cases:
        due = parse_instant(c["due_at"], w.tz) if c["due_at"] else None
        if due is None:
            continue
        hours = (due - w.now).total_seconds() / 3600.0
        if hours > DEADLINE_WINDOW_HOURS or hours < -24 * DEADLINE_OVERDUE_DAYS:
            continue
        if hours < 0:
            level, detail = 3, {"forsenad_timmar": int(-hours), "lage": c["state"]}
        else:
            level = 2 if hours <= 24 else 1
            detail = {"timmar_kvar": int(hours), "lage": c["state"]}
        out.append(make_signal("extern_deadline", c["lane"], c["id"], c["title"], level, detail))
    return out


def sig_topp_stillastaende(w: World) -> list[dict]:
    out = []
    today = w.now.date()
    for lane in LANES:
        if not w.queue[lane]:
            continue
        top = w.queue[lane][0]
        moved = w.last_movement(top)
        if moved is None:
            continue
        idle = workdays_between(moved.astimezone(w.tz).date(), today)
        if idle >= TOP_IDLE_WORKDAYS:
            out.append(
                make_signal(
                    "topp_stillastaende", lane, top["id"], top["title"],
                    level_for(idle, TOP_IDLE_LEVELS), {"arbetsdagar_utan_rorelse": idle, "position": 1},
                )
            )
    return out


def sig_gates(w: World) -> list[dict]:
    out = []
    today = w.now.date()
    for c in w.open_cases:
        if c["agent_state"] != "blocked_on_human":
            continue
        opened = [e[0] for e in w.case_events(c["id"], ("case.gate_opened",))]
        level, detail = 1, {}
        newest = max(opened) if opened else None
        if opened:
            days = workdays_between(max(opened).astimezone(w.tz).date(), today)
            level = level_for(days, GATE_LEVELS)
            detail["arbetsdagar_oppen"] = days
        prompt = (c["gate_prompt"] or "").strip().replace("\n", " ")
        if prompt:
            detail["fraga"] = prompt[:160]
        # a gate opened after the last report is a NEW gate, even at the same level (contract 9.3)
        out.append(make_signal("gates", c["lane"], c["id"], c["title"], level, detail, edge_at=newest))
    return out


def sig_kanban_fast(w: World) -> list[dict]:
    out = []
    rows = select_rows(
        w.kanban_conn, "tasks",
        ("id", "title", "status", "assignee", "tenant", "block_kind", "last_heartbeat_at", "started_at", "created_at"),
        "status IN ('blocked', 'running')",
    )
    for t in rows:
        ref = t["last_heartbeat_at"] or t["started_at"] or t["created_at"]
        ref_dt = epoch_to_dt(ref, w.tz) if ref is not None else None
        if ref_dt is None:
            continue
        hours = (w.now - ref_dt).total_seconds() / 3600.0
        if hours <= KANBAN_STALE_HOURS:
            continue
        detail = {"status": t["status"], "timmar_utan_heartbeat": int(hours), "assignee": t["assignee"]}
        if t["tenant"]:
            detail["tenant"] = t["tenant"]
        if t["block_kind"]:
            detail["block_kind"] = t["block_kind"]
        out.append(
            make_signal("kanban_fast", None, t["id"], t["title"], level_for(hours, KANBAN_LEVELS), detail)
        )
    return out


def sig_ooda_drift(w: World) -> list[dict]:
    """The three signals of `koherent_state_monitor.py`, one aggregated signal per kind and lane."""
    inactive = {oid for oid, o in w.orgs.items() if o["status"] == "inactive"}
    buckets: dict[tuple[str, str], list[tuple[str, str]]] = {}

    def add(sub: str, org_id, item_id: str, title: str) -> None:
        if org_id in inactive:
            return
        buckets.setdefault((sub, w.lane_of_org(org_id)), []).append((item_id, title or ""))

    conn = w.conn
    if table_columns(conn, "contracts") and table_columns(conn, "projects"):
        try:
            for cid, title, org in conn.execute(
                "SELECT c.id, c.title, c.org_id FROM contracts c WHERE c.status = 'active' "
                "AND NOT EXISTS (SELECT 1 FROM projects p WHERE p.contract_id = c.id) ORDER BY c.id"
            ):
                add("kontrakt_utan_projekt", org, cid, title)
        except sqlite3.Error:
            pass
        try:
            for pid, title, org in conn.execute(
                "SELECT p.id, p.title, p.org_id FROM projects p WHERE p.status = 'active' "
                "AND EXISTS (SELECT 1 FROM cases c WHERE c.project_id = p.id) "
                "AND NOT EXISTS (SELECT 1 FROM cases c WHERE c.project_id = p.id AND c.status != 'closed') "
                "ORDER BY p.id"
            ):
                add("projekt_klart_for_malrevision", org, pid, title)
        except sqlite3.Error:
            pass
    if table_columns(conn, "documents"):
        try:
            for did, title, org in conn.execute(
                "SELECT d.id, d.title, COALESCE(d.org_id, p.org_id) FROM documents d "
                "LEFT JOIN projects p ON p.id = d.project_id "
                "WHERE d.freshness_state IN ('stale', 'missing') ORDER BY d.id"
            ):
                add("dokument_foraldrat", org, did, title)
        except sqlite3.Error:
            pass
    out = []
    for (sub, lane), items in sorted(buckets.items()):
        items.sort()
        out.append(
            make_signal(
                "ooda_drift", lane, sub, f"{len(items)} x {sub}", 1,
                {
                    "antal": len(items),
                    "exempel": [{"id": i, "titel": t} for i, t in items[:OODA_EXAMPLES]],
                },
                members=[i for i, _ in items],
            )
        )
    return out


def collect_signals(w: World, prev_states: dict) -> list[dict]:
    sigs: list[dict] = []
    sigs += sig_nyss_redo(w, prev_states)
    sigs += sig_vantar_pa_person(w)
    sigs += sig_extern_deadline(w)
    sigs += sig_topp_stillastaende(w)
    sigs += sig_gates(w)
    sigs += sig_kanban_fast(w)
    sigs += sig_ooda_drift(w)
    return sigs


def signal_order(sig: dict) -> tuple:
    return (SIGNAL_ORDER.index(sig["kind"]), LANE_ORDER.get(sig["lane"], 2), -sig["niva"], sig["key"])


# =============================================================================================
# State (the puls log)
# =============================================================================================
def empty_state() -> dict:
    return {"version": STATE_VERSION, "last_round": None, "states": {}, "signals": {}, "batched": []}


def load_state(path: Path) -> dict:
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return empty_state()
    if not isinstance(data, dict) or data.get("version") != STATE_VERSION:
        return empty_state()
    st = empty_state()
    for k in ("states", "signals"):
        if isinstance(data.get(k), dict):
            st[k] = data[k]
    if isinstance(data.get("batched"), list):
        st["batched"] = data["batched"]
    st["last_round"] = data.get("last_round")
    return st


def save_state(path: Path, state: dict) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    fd, tmp = tempfile.mkstemp(prefix=".puls-state.", suffix=".tmp", dir=str(path.parent))
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as f:
            json.dump(state, f, sort_keys=True, ensure_ascii=False, indent=1)
            f.write("\n")
        os.replace(tmp, path)
    except BaseException:
        try:
            os.unlink(tmp)
        except OSError:
            pass
        raise


def is_reportable(sig: dict, prev: dict | None, now: datetime) -> bool:
    """New, escalated (higher level or new members), a new occurrence of an edge-triggered signal,
    or not raised for REPEAT_DAYS."""
    if not prev:
        return True
    if sig.get("edge"):
        return True
    if sig["niva"] > int(prev.get("level", 0)):
        return True
    if set(sig.get("members", [])) - set(prev.get("members", [])):
        return True
    last = parse_instant(prev.get("last_reported"), now.tzinfo)
    if last is None:
        return True
    edge_at = sig.get("edge_at")
    if edge_at is not None and edge_at.replace(microsecond=0) > last:  # last_reported has second precision
        return True
    return now - last >= timedelta(days=REPEAT_DAYS)


def record_reported(state: dict, sig: dict, now: datetime) -> None:
    prev = state["signals"].get(sig["key"]) or {}
    state["signals"][sig["key"]] = {
        "kind": sig["kind"],
        "lane": sig["lane"],
        "level": sig["niva"],
        "members": sig.get("members", []),
        "first_reported": prev.get("first_reported") or now.isoformat(timespec="seconds"),
        "last_reported": now.isoformat(timespec="seconds"),
    }


def prune_state(state: dict, active_keys: set, now: datetime) -> None:
    cutoff = now - timedelta(days=SIGNAL_KEEP_DAYS)
    for key in list(state["signals"]):
        if key in active_keys:
            continue
        last = parse_instant(state["signals"][key].get("last_reported"), now.tzinfo)
        if last is None or last < cutoff:
            del state["signals"][key]
    keep_from = now - timedelta(days=BATCH_KEEP_DAYS)
    state["batched"] = [
        b for b in state["batched"]
        if (parse_instant(b.get("reported_at"), now.tzinfo) or now) >= keep_from
    ]


def public_item(sig: dict) -> dict:
    return {k: sig[k] for k in ("kind", "lane", "ref", "titel", "niva", "detalj")}


# =============================================================================================
# Modes
# =============================================================================================
def run_round(
    conn, state: dict, now: datetime, viewer: str, baseline: bool = False, kanban_conn=None
) -> tuple[dict, dict]:
    """One active round.  Returns (output, new_state).  Pure apart from reading the db/vault."""
    w = World(conn, now, viewer, kanban_conn=kanban_conn)
    sigs = collect_signals(w, state["states"])
    sigs.sort(key=signal_order)
    new_state = {
        "version": STATE_VERSION,
        "last_round": now.isoformat(timespec="seconds"),
        "states": dict(w.states),
        "signals": dict(state["signals"]),
        "batched": list(state["batched"]),
    }
    if baseline:
        for s in sigs:
            record_reported(new_state, s, now)
        prune_state(new_state, {s["key"] for s in sigs}, now)
        return dict(SILENT), new_state
    fresh = [s for s in sigs if is_reportable(s, state["signals"].get(s["key"]), now)]
    prune_state(new_state, {s["key"] for s in sigs}, now)
    if not fresh:
        return dict(SILENT), new_state
    interrupt, batch = fresh[0], fresh[1:]
    for s in fresh:
        record_reported(new_state, s, now)
    for s in batch:
        new_state["batched"].append(
            {
                "key": s["key"], "kind": s["kind"], "lane": s["lane"], "ref": s["ref"],
                "titel": s["titel"], "niva": s["niva"], "reported_at": now.isoformat(timespec="seconds"),
            }
        )
    out = {"interrupt": public_item(interrupt), "batch": [public_item(s) for s in batch], "wakeAgent": True}
    return out, new_state


def case_brief_item(w: World, c: dict) -> dict:
    moved = w.last_movement(c)
    item = {
        "id": c["id"],
        "titel": c["title"],
        "lane": c["lane"],
        "prioritet": c["priority"],
        "flaggor": sorted(c["flags"]),
    }
    if c.get("position") is not None:
        item["position"] = c["position"]
    if c.get("project_id"):
        item["projekt"] = c["project_title"] or c["project_id"]
    if moved is not None:
        item["arbetsdagar_utan_rorelse"] = workdays_between(moved.astimezone(w.tz).date(), w.now.date())
    return item


def window_start(now: datetime) -> datetime:
    """'Since yesterday' = since 07:00 on the previous workday (Friday over a weekend)."""
    d = prev_workday(now.date())
    return datetime(d.year, d.month, d.day, QUIET_FROM_HOUR, tzinfo=now.tzinfo)


def woken_since(w: World, since: datetime) -> list[dict]:
    """Ready cases that were `beroende`/`schemalagt` before `since` and are `redo` now."""
    tz, today = w.tz, w.now.date()
    prev_day = since.date()
    reasons: dict[str, set] = {}
    ready = {c["id"]: c for c in w.open_cases if c["state"] == "redo"}
    for cid, c in ready.items():
        nb = parse_ymd(str(c["not_before"])[:10]) if c["not_before"] else None
        if nb is not None and prev_day < nb <= today:
            reasons.setdefault(cid, set()).add("not_before")
        if "vaknad_av_deadline" in c["flags"]:
            reasons.setdefault(cid, set()).add("deadline")
    # dependencies that were closed (or removed) since `since`
    closed_since: set[str] = set()
    for cid, c in w.all_cases.items():
        if c["status"] != "closed":
            continue
        done = None
        for ts, kind, _ in w.case_events(cid, ("case.closed",)):
            done = ts if done is None else max(done, ts)
        if done is None and c.get("completed_at"):
            cd = parse_ymd(str(c["completed_at"])[:10])
            done = datetime(cd.year, cd.month, cd.day, 23, 59, tzinfo=tz) if cd else None
        if done is not None and done >= since:
            closed_since.add(cid)
    if closed_since and table_columns(w.conn, "case_deps"):
        marks = ",".join("?" * len(closed_since))
        for (cid,) in w.conn.execute(
            f"SELECT DISTINCT case_id FROM case_deps WHERE depends_on_case_id IN ({marks})",
            tuple(sorted(closed_since)),
        ):
            if cid in ready:
                reasons.setdefault(cid, set()).add("beroende_klart")
    for cid in ready:
        for ts, kind, _ in w.case_events(cid, ("case.dependency_removed",)):
            if ts >= since:
                reasons.setdefault(cid, set()).add("beroende_borttaget")
    out = []
    for cid in sorted(reasons, key=lambda i: sort_key(ready[i])):
        c = ready[cid]
        item = case_brief_item(w, c)
        item["orsak"] = sorted(reasons[cid])
        out.append(item)
    return sorted(out, key=lambda i: (LANE_ORDER[i["lane"]], i.get("position") or 0, i["id"]))


def waiting_on_human_tasks(w: World) -> list[dict]:
    rows = select_rows(
        w.kanban_conn, "tasks", ("id", "title", "assignee", "tenant", "block_kind"), "status = 'blocked' ORDER BY id"
    )
    return [
        {"id": t["id"], "titel": t["title"], "assignee": t["assignee"], "block_kind": t["block_kind"]}
        for t in rows
        if t["block_kind"] in HUMAN_BLOCK_KINDS
    ]


def batched_since(state: dict, since: datetime, tz: tzinfo | None) -> list[dict]:
    out = []
    for b in state["batched"]:
        ts = parse_instant(b.get("reported_at"), tz)
        if ts is not None and ts >= since:
            out.append({k: b.get(k) for k in ("kind", "lane", "ref", "titel", "niva")})
    return out


def brief_morgon(w: World, state: dict) -> dict:
    since = window_start(w.now)
    top = {lane: (case_brief_item(w, w.queue[lane][0]) if w.queue[lane] else None) for lane in LANES}
    counts = {
        lane: {s: sum(1 for c in w.open_cases if c["lane"] == lane and c["state"] == s) for s in STATES}
        for lane in LANES
    }
    gates = [
        {**case_brief_item(w, c), "fraga": (c["gate_prompt"] or "").strip().replace("\n", " ")[:160]}
        for c in sorted(w.open_cases, key=lambda c: (LANE_ORDER[c["lane"]], c["id"]))
        if c["agent_state"] == "blocked_on_human"
    ]
    return {
        "batchat": batched_since(state, since, w.tz),
        "brief": "morgon",
        "kon": counts,
        "toppen": top,
        "vaknat": woken_since(w, since),
        "vantar_pa_pierre_emil": {"gates": gates, "kort": waiting_on_human_tasks(w)},
        "wakeAgent": True,
    }


MOVE_EVENTS = {
    "case.ranked": "case",
    "project.ranked": "project",
    "case.scheduled": "case",
    "case.dependency_added": "case",
    "case.dependency_removed": "case",
}


def brief_kvall(w: World, state: dict) -> dict:
    today = w.now.date()
    start = datetime(today.year, today.month, today.day, tzinfo=w.tz)
    done_cases = []
    for cid, c in w.all_cases.items():
        if c["status"] != "closed":
            continue
        org = w.orgs.get(c["org_id"]) if c["org_id"] else None
        if not viewer_is_member(org, w.viewer, w.viewer_kind) or not can_view(
            w.viewer, w.viewer_kind, c["owner_id"], c["visibility"], c["assignee_id"]
        ):
            continue
        closed_today = any(ts.astimezone(w.tz).date() == today for ts, _, _ in w.case_events(cid, ("case.closed",)))
        if closed_today or (c.get("completed_at") and parse_ymd(str(c["completed_at"])[:10]) == today):
            lane = w.lane_for_case(c)
            done_cases.append({"id": cid, "titel": c["title"], "lane": lane})
    done_cases.sort(key=lambda i: (LANE_ORDER[i["lane"]], i["id"]))
    done_tasks = [
        {"id": t["id"], "titel": t["title"], "assignee": t["assignee"]}
        for t in select_rows(w.conn, "tasks", ("id", "title", "assignee", "status", "completed_at"), "status = 'done'")
        if t["completed_at"] is not None
        and (epoch_to_dt(t["completed_at"], w.tz) or start - timedelta(days=1)) >= start
    ]
    done_tasks.sort(key=lambda i: i["id"])
    moved = []
    if table_columns(w.conn, "events"):
        kinds = tuple(MOVE_EVENTS)
        marks = ",".join("?" * len(kinds))
        for eid, kind, etype, ent, payload, created in w.conn.execute(
            f"SELECT id, event_kind, entity_type, entity_id, payload_json, created_at FROM events "
            f"WHERE event_kind IN ({marks}) ORDER BY id",
            kinds,
        ):
            ts = parse_instant(created, w.tz)
            if ts is None or ts.astimezone(w.tz).date() != today:
                continue
            try:
                pl = json.loads(payload or "{}")
            except ValueError:
                pl = {}
            if etype == "case":
                c = w.all_cases.get(ent)
                org = w.orgs.get(c["org_id"]) if c and c["org_id"] else None
                if c is None or not viewer_is_member(org, w.viewer, w.viewer_kind) or not can_view(
                    w.viewer, w.viewer_kind, c["owner_id"], c["visibility"], c["assignee_id"]
                ):
                    continue
                title = c["title"]
            else:
                title = pl.get("title") or (w.projects.get(ent) or {}).get("title") or ent
            item = {"handelse": kind, "id": ent, "titel": title}
            for k_src, k_dst in (("from", "fran"), ("to", "till"), ("not_before", "not_before"), ("previous", "tidigare"),
                                 ("depends_on", "beror_pa"), ("person", "person"), ("lane", "lane")):
                if k_src in pl and pl[k_src] is not None:
                    item[k_dst] = pl[k_src]
            moved.append(item)
    return {
        "batchat": batched_since(state, start, w.tz),
        "brief": "kvall",
        "flyttat_idag": moved,
        "klart_idag": {"arenden": done_cases, "kort": done_tasks},
        "wakeAgent": True,
    }


# =============================================================================================
# CLI
# =============================================================================================
def parse_now(raw: str | None) -> datetime:
    if not raw:
        return datetime.now().astimezone().replace(microsecond=0)
    dt = datetime.fromisoformat(raw)
    if dt.tzinfo is None:
        dt = dt.astimezone()
    return dt


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description="Koherent puls v2 (zero-token sensor)")
    ap.add_argument("--db", type=Path, default=None, help="koherent.db (opened read-only)")
    ap.add_argument("--kanban-db", type=Path, default=None, help="optional separate kanban.db (E10c)")
    ap.add_argument("--state", type=Path, default=None, help="puls-state.json (the only file written)")
    ap.add_argument("--now", default=None, help="ISO time with offset (tests and proofs)")
    ap.add_argument("--viewer", default="pierre-emil", help="whose queue the puls watches")
    ap.add_argument("--brief", choices=("morgon", "kvall"), help="print brief material instead of a round")
    ap.add_argument("--baseline", action="store_true", help="record current signals as reported, print nothing")
    args = ap.parse_args(argv)

    now = parse_now(args.now)
    db_path = args.db or default_db_path()
    state_path = args.state or default_state_path()

    if not args.brief and not args.baseline and is_quiet(now):
        print(dumps(SILENT))
        return 0
    conn = open_readonly(db_path)
    if conn is None:
        print(f"koherent_puls: cannot open {db_path} read-only", file=sys.stderr)
        print(dumps(SILENT))
        return 0
    if args.kanban_db is not None:
        kanban_path = args.kanban_db
    elif table_columns(conn, "tasks"):
        kanban_path = None
    else:
        kanban_path = default_kanban_db_path(db_path)
    kanban_conn = open_readonly(kanban_path) if kanban_path is not None else None
    try:
        state = load_state(state_path)
        if args.brief:
            w = World(conn, now, args.viewer, kanban_conn=kanban_conn)
            out = brief_morgon(w, state) if args.brief == "morgon" else brief_kvall(w, state)
            print(dumps(out))
            return 0
        out, new_state = run_round(conn, state, now, args.viewer, baseline=args.baseline, kanban_conn=kanban_conn)
    finally:
        if kanban_conn is not None:
            kanban_conn.close()
        conn.close()
    try:
        save_state(state_path, new_state)
    except OSError as exc:
        # Printing signals we cannot remember would repeat them every round: stay quiet and fail loudly.
        print(f"koherent_puls: cannot write {state_path}: {exc}", file=sys.stderr)
        print(dumps(SILENT))
        return 2
    print(dumps(out))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
