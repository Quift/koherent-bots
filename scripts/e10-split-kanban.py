#!/usr/bin/env python3
"""E10 cutover step 3b: copy the Hermes kanban tables out of a koherent.db backup into a fresh kanban.db.

    scripts/e10-split-kanban.py <koherent.db backup> <new kanban.db>

* Reads the source read-only (use a `.backup` copy, never the live file).
* Refuses to overwrite an existing destination.
* Copies the Hermes kernel tables (tasks, task_links, task_comments, task_events, task_runs,
  task_attachments, kanban_notify_subs) with their original DDL (tables, indexes, triggers)
  and all rows, then verifies row counts and PRAGMA integrity_check.
* Does not touch the Koherent tables: those stay in koherent.db on the server (contracts/e10-server-backend.md §E10c.2).

Exit code 0 = copied and verified; non-zero = nothing usable was written (the destination is removed).
"""
import os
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


def main(argv: list[str]) -> int:
    if len(argv) != 3:
        print(__doc__, file=sys.stderr)
        return 2
    src_path, dst_path = argv[1], argv[2]
    if not os.path.isfile(src_path):
        print(f"error: source {src_path} not found", file=sys.stderr)
        return 2
    if os.path.exists(dst_path):
        print(f"error: {dst_path} exists; refusing to overwrite", file=sys.stderr)
        return 2

    src = sqlite3.connect(f"file:{os.path.abspath(src_path)}?mode=ro", uri=True)
    try:
        dst = sqlite3.connect(dst_path)
        try:
            dst.execute("PRAGMA foreign_keys=OFF")
            present = [
                r[0]
                for r in src.execute("SELECT name FROM sqlite_master WHERE type='table'")
            ]
            missing = [t for t in HERMES_TABLES if t not in present]
            if missing:
                raise RuntimeError(f"source lacks Hermes tables: {', '.join(missing)}")
            # DDL: tables first, then the indexes/triggers that belong to them.
            for t in HERMES_TABLES:
                (ddl,) = src.execute(
                    "SELECT sql FROM sqlite_master WHERE type='table' AND name=?", (t,)
                ).fetchone()
                dst.execute(ddl)
            for (ddl,) in src.execute(
                "SELECT sql FROM sqlite_master WHERE type IN ('index','trigger') "
                "AND sql IS NOT NULL AND tbl_name IN (%s)" % ",".join("?" * len(HERMES_TABLES)),
                HERMES_TABLES,
            ):
                dst.execute(ddl)
            counts = {}
            for t in HERMES_TABLES:
                cols = [r[1] for r in src.execute(f"PRAGMA table_info({t})")]
                col_list = ", ".join(f'"{c}"' for c in cols)
                rows = src.execute(f"SELECT {col_list} FROM {t}").fetchall()
                dst.executemany(
                    f"INSERT INTO {t} ({col_list}) VALUES ({', '.join('?' * len(cols))})", rows
                )
                counts[t] = len(rows)
            dst.commit()
            for t, n in counts.items():
                (got,) = dst.execute(f"SELECT count(*) FROM {t}").fetchone()
                if got != n:
                    raise RuntimeError(f"{t}: copied {got} rows, expected {n}")
            (ok,) = dst.execute("PRAGMA integrity_check").fetchone()
            if ok != "ok":
                raise RuntimeError(f"integrity_check: {ok}")
            dst.execute("PRAGMA journal_mode=WAL")
            for t, n in counts.items():
                print(f"{t}: {n}")
            print(f"ok: {dst_path}")
        finally:
            dst.close()
    except Exception as e:  # noqa: BLE001 - report and clean up
        for p in (dst_path, dst_path + "-wal", dst_path + "-shm"):
            if os.path.exists(p):
                os.remove(p)
        print(f"error: {e}", file=sys.stderr)
        return 1
    finally:
        src.close()
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
