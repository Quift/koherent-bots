#!/usr/bin/env python3
"""E10c cutover step 3b: split the unified koherent.db into the server database and a laptop kanban.db.

    scripts/e10c-split-db.py <unified koherent.db .backup copy> \\
        --server-out <koherent.db for the server> \\
        --kanban-out <kanban.db for the laptop that owns the existing cards> \\
        [--empty-kanban-out <empty kanban.db for the other laptop>]

Before E10c the Koherent tables and Hermes' kanban tables shared one file (`HERMES_KANBAN_DB =
koherent.db`). Option B (contracts/e10-server-backend.md §E10c.2) separates them:

* server database  = every table except the Hermes kernel tables (ids, rows, indexes and
  `sqlite_sequence` are the source's own, nothing is re-numbered);
* kanban.db        = the seven Hermes tables (tasks, task_links, task_comments, task_events,
  task_runs, task_attachments, kanban_notify_subs) with their DDL, indexes and rows. The two
  foreign keys `tasks.case_id -> cases` and `tasks.ooda_doc_id -> documents` point into the other
  file and are dropped (the contract: `tasks.case_id` is text, no FK). `idempotency_key`
  (`koherent:<case_id>`) and all ids are preserved as they are.

Safety:
* the source is only ever opened read-only/immutable. Use a `sqlite3 .backup` copy, never the live
  file (a live WAL database is refused);
* nothing is overwritten. Outputs are built next to their final names and renamed into place only
  after every check passed; a failed run leaves no output behind;
* idempotent: when the outputs already exist the script does not write at all. It verifies that
  they hold exactly what a fresh split would produce (per-table row count + SHA-256 of all rows)
  and prints `unchanged`; if they differ it refuses (exit 1).

Verification on every run: per-table count and digest source == output, the sum of rows before ==
the sum after (server + kanban.db), `PRAGMA foreign_key_check` empty in both, `integrity_check`
ok. Exit 0 = created or unchanged; 1 = failed/refused; 2 = usage.
"""
import argparse
import hashlib
import json
import os
import re
import sqlite3
import sys

HERMES_TABLES = [
    "tasks",
    "task_links",
    "task_comments",
    "task_events",
    "task_runs",
    "task_attachments",
    "kanban_notify_subs",
]
# The laptop bridge adds its own bookkeeping table to kanban.db (src/bridge.rs); it does not
# exist in a unified file and is ignored when verifying an existing output.
BRIDGE_TABLES = {"koherent_bridge"}

KNOWN_KOHERENT_TABLES = {
    "actors", "api_tokens", "orgs", "pillars", "goals", "contracts", "projects", "cases",
    "case_checklists", "case_deps", "documents", "document_deps", "events", "notifications",
    "calendar_events", "gcal_push_map", "auth_states", "web_sessions",
}


class SplitError(Exception):
    pass


def ro_connect(path):
    return sqlite3.connect(f"file:{os.path.abspath(path)}?mode=ro&immutable=1", uri=True)


def user_tables(conn):
    return [
        r[0]
        for r in conn.execute(
            "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name"
        )
    ]


def q(name):
    return '"' + name.replace('"', '""') + '"'


def table_digest(conn, table):
    """(row count, sha256 over every row in rowid order, type-tagged through JSON)."""
    try:
        cur = conn.execute(f"SELECT * FROM {q(table)} ORDER BY rowid")
    except sqlite3.OperationalError:  # WITHOUT ROWID
        cur = conn.execute(f"SELECT * FROM {q(table)} ORDER BY 1")
    h = hashlib.sha256()
    n = 0
    for row in cur:
        enc = [v.hex() if isinstance(v, bytes) else v for v in row]
        h.update(json.dumps(enc, ensure_ascii=False).encode())
        h.update(b"\n")
        n += 1
    return n, h.hexdigest()


def digests(conn, tables):
    return {t: table_digest(conn, t) for t in tables}


def strip_foreign_refs(ddl, keep_tables):
    """Drops column-level `REFERENCES <table>(...) [ON DELETE/UPDATE ...]` clauses that point at
    tables outside `keep_tables` (they live in the other database now)."""
    pat = re.compile(
        r"\s+REFERENCES\s+[\"`]?(\w+)[\"`]?\s*\([^)]*\)"
        r"(?:\s+ON\s+(?:DELETE|UPDATE)\s+(?:SET\s+NULL|SET\s+DEFAULT|CASCADE|RESTRICT|NO\s+ACTION))*",
        re.IGNORECASE,
    )
    return pat.sub(lambda m: m.group(0) if m.group(1) in keep_tables else "", ddl)


def fk_violations(conn):
    return conn.execute("PRAGMA foreign_key_check").fetchall()


def check_db(conn, label):
    (ok,) = conn.execute("PRAGMA integrity_check").fetchone()
    if ok != "ok":
        raise SplitError(f"{label}: integrity_check: {ok}")
    bad = fk_violations(conn)
    if bad:
        raise SplitError(f"{label}: PRAGMA foreign_key_check reports {len(bad)} rows, first: {bad[0]}")


def build_server(src_path, out_tmp, expected):
    src = ro_connect(src_path)
    dst = sqlite3.connect(out_tmp)
    try:
        src.backup(dst)
        dst.execute("PRAGMA foreign_keys=OFF")
        for t in HERMES_TABLES:
            dst.execute(f"DROP TABLE IF EXISTS {q(t)}")
        dst.commit()
        dst.execute("VACUUM")
    finally:
        dst.close()
        src.close()


def build_kanban(src_path, out_tmp, with_rows):
    src = ro_connect(src_path)
    dst = sqlite3.connect(out_tmp)
    try:
        dst.execute("PRAGMA foreign_keys=OFF")
        keep = set(HERMES_TABLES)
        for t in HERMES_TABLES:
            (ddl,) = src.execute(
                "SELECT sql FROM sqlite_master WHERE type='table' AND name=?", (t,)
            ).fetchone()
            dst.execute(strip_foreign_refs(ddl, keep))
        for (ddl,) in src.execute(
            "SELECT sql FROM sqlite_master WHERE type IN ('index','trigger') AND sql IS NOT NULL "
            "AND tbl_name IN (%s) ORDER BY name" % ",".join("?" * len(HERMES_TABLES)),
            HERMES_TABLES,
        ):
            dst.execute(ddl)
        if with_rows:
            for t in HERMES_TABLES:
                cols = [r[1] for r in src.execute(f"PRAGMA table_info({q(t)})")]
                col_list = ", ".join(q(c) for c in cols)
                try:
                    cur = src.execute(f"SELECT {col_list} FROM {q(t)} ORDER BY rowid")
                except sqlite3.OperationalError:
                    cur = src.execute(f"SELECT {col_list} FROM {q(t)}")
                dst.executemany(
                    f"INSERT INTO {q(t)} ({col_list}) VALUES ({', '.join('?' * len(cols))})", cur
                )
            # AUTOINCREMENT counters: keep ids monotonic across the split.
            has_seq = src.execute(
                "SELECT COUNT(*) FROM sqlite_master WHERE name='sqlite_sequence'"
            ).fetchone()[0]
            if has_seq:
                for name, seq in src.execute("SELECT name, seq FROM sqlite_sequence"):
                    if name in HERMES_TABLES:
                        dst.execute("DELETE FROM sqlite_sequence WHERE name=?", (name,))
                        dst.execute("INSERT INTO sqlite_sequence (name, seq) VALUES (?, ?)", (name, seq))
        (uv,) = src.execute("PRAGMA user_version").fetchone()
        dst.execute(f"PRAGMA user_version={int(uv)}")
        dst.commit()
    finally:
        dst.close()
        src.close()


def verify_output(path, want_tables, want_digests, label, ignore_extra=frozenset()):
    """Checks `path` holds exactly `want_tables` with `want_digests`; returns {table: count}."""
    conn = ro_connect(path)
    try:
        have = set(user_tables(conn)) - set(ignore_extra)
        if have != set(want_tables):
            extra, missing = sorted(have - set(want_tables)), sorted(set(want_tables) - have)
            raise SplitError(f"{label}: tables differ (extra {extra}, missing {missing})")
        got = digests(conn, sorted(have))
        for t in sorted(have):
            if got[t] != want_digests[t]:
                raise SplitError(
                    f"{label}: table {t} differs from the source "
                    f"(rows {got[t][0]} vs {want_digests[t][0]}, digest mismatch)"
                )
        check_db(conn, label)
        return {t: got[t][0] for t in sorted(have)}
    finally:
        conn.close()


def main(argv):
    ap = argparse.ArgumentParser(description="Split a unified koherent.db (E10c).")
    ap.add_argument("source")
    ap.add_argument("--server-out", required=True)
    ap.add_argument("--kanban-out", required=True)
    ap.add_argument("--empty-kanban-out", help="schema-only kanban.db for the laptop that starts empty")
    args = ap.parse_args(argv[1:])

    src_path = args.source
    if not os.path.isfile(src_path):
        print(f"error: source {src_path} not found", file=sys.stderr)
        return 2
    wal = src_path + "-wal"
    if os.path.exists(wal) and os.path.getsize(wal) > 0:
        print(
            f"error: {src_path} has a live WAL ({wal}); the source must be a `sqlite3 .backup` copy, "
            "never the live database",
            file=sys.stderr,
        )
        return 2
    outs = {"server": args.server_out, "kanban": args.kanban_out}
    if args.empty_kanban_out:
        outs["empty-kanban"] = args.empty_kanban_out
    paths = [os.path.abspath(p) for p in outs.values()] + [os.path.abspath(src_path)]
    if len(set(paths)) != len(paths):
        print("error: source and outputs must be different files", file=sys.stderr)
        return 2

    src = ro_connect(src_path)
    try:
        all_tables = user_tables(src)
        missing = [t for t in HERMES_TABLES if t not in all_tables]
        if missing:
            print(
                f"error: source lacks Hermes tables {missing}: is it already split? "
                "Use the original unified copy as the source.",
                file=sys.stderr,
            )
            return 2
        server_tables = [t for t in all_tables if t not in HERMES_TABLES]
        unknown = [t for t in server_tables if t not in KNOWN_KOHERENT_TABLES]
        if unknown:
            print(f"warning: tables not in the E10 table list go to the server: {unknown}", file=sys.stderr)
        check_db(src, "source")
        src_digests = digests(src, all_tables)
    except SplitError as e:
        print(f"error: {e}", file=sys.stderr)
        return 1
    finally:
        src.close()

    server_want = {t: src_digests[t] for t in server_tables}
    kanban_want = {t: src_digests[t] for t in HERMES_TABLES}
    empty_want = {t: (0, hashlib.sha256().hexdigest()) for t in HERMES_TABLES}
    total_before = sum(n for n, _ in src_digests.values())

    existing = {k: os.path.exists(p) for k, p in outs.items()}
    try:
        if any(existing.values()):
            if not all(existing.values()):
                raise SplitError(
                    "some outputs exist and some do not "
                    f"({', '.join(k for k, v in existing.items() if v)} exist): refusing to overwrite; "
                    "remove them all or none"
                )
            # Second run: write nothing, prove the outputs are what a fresh split gives.
            sc = verify_output(outs["server"], server_tables, server_want, "server-out")
            kc = verify_output(
                outs["kanban"], HERMES_TABLES, kanban_want, "kanban-out", ignore_extra=BRIDGE_TABLES
            )
            if "empty-kanban" in outs:
                verify_output(
                    outs["empty-kanban"], HERMES_TABLES, empty_want, "empty-kanban-out",
                    ignore_extra=BRIDGE_TABLES,
                )
            report(sc, kc, total_before, "unchanged")
            return 0

        tmps = {k: os.path.join(os.path.dirname(os.path.abspath(p)), f".{os.path.basename(p)}.tmp-{os.getpid()}")
                for k, p in outs.items()}
        try:
            for k, p in outs.items():
                os.makedirs(os.path.dirname(os.path.abspath(p)), exist_ok=True)
            build_server(src_path, tmps["server"], server_want)
            build_kanban(src_path, tmps["kanban"], True)
            if "empty-kanban" in tmps:
                build_kanban(src_path, tmps["empty-kanban"], False)
            sc = verify_output(tmps["server"], server_tables, server_want, "server-out")
            kc = verify_output(tmps["kanban"], HERMES_TABLES, kanban_want, "kanban-out")
            if "empty-kanban" in tmps:
                verify_output(tmps["empty-kanban"], HERMES_TABLES, empty_want, "empty-kanban-out")
            total_after = sum(sc.values()) + sum(kc.values())
            if total_after != total_before:
                raise SplitError(f"row sum changed: {total_before} before, {total_after} after")
            for k in outs:
                for ext in ("-wal", "-shm", "-journal"):
                    if os.path.exists(tmps[k] + ext):
                        os.remove(tmps[k] + ext)
            for k, p in outs.items():
                os.replace(tmps[k], p)
        finally:
            for t in tmps.values():
                for ext in ("", "-wal", "-shm", "-journal"):
                    if os.path.exists(t + ext):
                        os.remove(t + ext)
        report(sc, kc, total_before, "created")
        return 0
    except SplitError as e:
        print(f"error: {e}", file=sys.stderr)
        return 1


def report(server_counts, kanban_counts, total_before, result):
    for t, n in server_counts.items():
        print(f"server  {t}: {n}")
    for t, n in kanban_counts.items():
        print(f"kanban  {t}: {n}")
    total_after = sum(server_counts.values()) + sum(kanban_counts.values())
    print(f"rows before: {total_before}")
    print(f"rows after:  {total_after} (server {sum(server_counts.values())} + kanban {sum(kanban_counts.values())})")
    print("foreign_key_check: empty in both")
    print("integrity_check: ok in both")
    print(f"result: {result}")


if __name__ == "__main__":
    sys.exit(main(sys.argv))
