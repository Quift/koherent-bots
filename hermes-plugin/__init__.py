"""Koherent Life OS native Hermes 1.0 ('Olympus') plugin.

Unified Architecture (koherent.db = HERMES_KANBAN_DB):
- Pins ``HERMES_KANBAN_DB`` to ``~/.local/share/koherent/koherent.db`` so Hermes 1.0 and
  Koherent (Rust) share one physical SQLite WAL database with zero dual-DB drift.
- Provides ``koherent_notify`` (multi-device Omarchy desktop + GrapheneOS notification tool)
  and ``koherent_sync`` (explicit reconciliation tool).
- Wires ``on_kanban_worker_exited`` -> ``koherent hermes on-exit`` (deterministic ``archivist``
  BLAKE3 verification, parent case closure, and 1:1 ``blocked_on_human`` Omarchy Bar bridge).
"""
from __future__ import annotations

import logging
import os
import shutil
import subprocess
import time
from pathlib import Path
from typing import Any

log = logging.getLogger(__name__)

_DEFAULT_UNIFIED_DB = str(Path.home() / ".local" / "share" / "koherent" / "koherent.db")
os.environ.setdefault("HERMES_KANBAN_DB", _DEFAULT_UNIFIED_DB)

_LAST_TICK_SYNC_MONOTONIC: float = 0.0

_NOTIFY_PARAMETERS: dict[str, Any] = {
    "type": "object",
    "required": ["title"],
    "properties": {
        "title": {
            "type": "string",
            "description": "Concise notification headline shown in the Omarchy toast and Tasks Alerts tab.",
        },
        "body": {
            "type": "string",
            "description": "Optional detail message or human-wait question.",
        },
        "recipient": {
            "type": "string",
            "enum": ["pierre-emil", "solveig", "both"],
            "description": "Target human recipient (default: pierre-emil).",
        },
        "urgency": {
            "type": "string",
            "enum": ["low", "normal", "critical"],
            "description": "Omarchy notification urgency level (default: normal).",
        },
        "glyph": {
            "type": "string",
            "description": "Optional single Nerd Font glyph icon displayed in the Omarchy notification banner.",
        },
        "sticky": {
            "type": "boolean",
            "description": "Keep the desktop banner pinned until dismissed or acted on.",
        },
        "case_id": {
            "type": "string",
            "description": "Optional Koherent case ID associated with this notification.",
        },
        "action_kind": {
            "type": "string",
            "enum": ["open_panel", "approve_gate"],
            "description": "Interactive button preset attached to the Omarchy desktop notification.",
        },
        "replace_key": {
            "type": "string",
            "description": "Stable key to update an existing unread notification in-place for progress reporting.",
        },
    },
}

_SYNC_PARAMETERS: dict[str, Any] = {
    "type": "object",
    "properties": {
        "profile": {
            "type": "string",
            "description": "Default Hermes profile for newly pushed Koherent cases (default: builder).",
        }
    },
}


def _resolve_koherent_bin(plugin_cfg: dict[str, Any]) -> str:
    configured = str(plugin_cfg.get("koherent_bin") or "").strip()
    if configured and os.path.isfile(configured) and os.access(configured, os.X_OK):
        return configured
    default_local = Path.home() / ".local" / "bin" / "koherent"
    if default_local.is_file() and os.access(default_local, os.X_OK):
        return str(default_local)
    found = shutil.which("koherent")
    return found or str(default_local)


def _run_koherent(plugin_cfg: dict[str, Any], argv_tail: list[str], timeout: float = 10.0) -> tuple[int, str, str]:
    binary = _resolve_koherent_bin(plugin_cfg)
    cmd = [binary, "--actor", "hermes", "--json", *argv_tail]
    proc = subprocess.run(
        cmd,
        capture_output=True,
        text=True,
        timeout=timeout,
        check=False,
    )
    return proc.returncode, (proc.stdout or "").strip(), (proc.stderr or "").strip()


def _make_notify_handler(plugin_cfg: dict[str, Any]):
    def koherent_notify(args: dict[str, Any], **_: Any) -> str:
        if not isinstance(args, dict):
            return "Error: arguments must be an object."
        title = str(args.get("title") or "").strip()
        if not title:
            return "Error: 'title' is required."

        recipient = str(args.get("recipient") or "pierre-emil").strip() or "pierre-emil"
        urgency = str(args.get("urgency") or "normal").strip() or "normal"
        body = str(args.get("body") or "").strip()

        tail = [
            "notify",
            title,
            body,
            "--to",
            recipient,
            "--urgency",
            urgency,
        ]
        if glyph := str(args.get("glyph") or "").strip():
            tail.extend(["--glyph", glyph])
        if bool(args.get("sticky", False)):
            tail.append("--sticky")
        if case_id := str(args.get("case_id") or "").strip():
            tail.extend(["--case", case_id])
        if action_kind := str(args.get("action_kind") or "").strip():
            tail.extend(["--action", action_kind])
        if replace_key := str(args.get("replace_key") or "").strip():
            tail.extend(["--replace-key", replace_key])

        try:
            rc, out, err = _run_koherent(plugin_cfg, tail)
        except Exception as exc:
            return f"Error invoking koherent notify: {exc}"
        if rc != 0:
            return f"Error from koherent notify (exit {rc}): {err or out}"
        return out or '{"ok": true}'

    return koherent_notify


def _make_sync_handler(plugin_cfg: dict[str, Any]):
    def koherent_sync(args: dict[str, Any], **_: Any) -> str:
        profile = "builder"
        if isinstance(args, dict) and args.get("profile"):
            profile = str(args["profile"]).strip() or "builder"
        try:
            rc, out, err = _run_koherent(plugin_cfg, ["hermes", "sync", "--profile", profile])
        except Exception as exc:
            return f"Error invoking koherent hermes sync: {exc}"
        if rc != 0:
            return f"Error from koherent hermes sync (exit {rc}): {err or out}"
        return out or '{"ok": true}'

    return koherent_sync


def register(ctx) -> None:
    """Register Koherent tools, unified DB pin, and archivist/gate hooks with Hermes 1.0."""
    raw_cfg = getattr(ctx, "plugin_config", None)
    plugin_cfg: dict[str, Any] = dict(raw_cfg) if isinstance(raw_cfg, dict) else {}
    unified_db = str(plugin_cfg.get("unified_db") or _DEFAULT_UNIFIED_DB).strip()
    if unified_db:
        os.environ.setdefault("HERMES_KANBAN_DB", unified_db)

    try:
        min_interval = max(2, int(plugin_cfg.get("sync_interval_seconds", 15)))
    except Exception:
        min_interval = 15

    notify_desc = (
        "Send a desktop & mobile notification to Pierre-Emil, Solveig, or both via Koherent Life OS "
        "(supports Omarchy sticky banners, Nerd Font glyphs, action buttons, and in-place progress updates via replace_key)."
    )
    ctx.register_tool(
        name="koherent_notify",
        toolset="koherent",
        schema={
            "name": "koherent_notify",
            "description": notify_desc,
            "parameters": _NOTIFY_PARAMETERS,
        },
        handler=_make_notify_handler(plugin_cfg),
        description=notify_desc,
        emoji="\U0001f514",
    )

    sync_desc = (
        "Run an immediate reconciliation and snapshot refresh on the unified Koherent/Hermes 1.0 koherent.db."
    )
    ctx.register_tool(
        name="koherent_sync",
        toolset="koherent",
        schema={
            "name": "koherent_sync",
            "description": sync_desc,
            "parameters": _SYNC_PARAMETERS,
        },
        handler=_make_sync_handler(plugin_cfg),
        description=sync_desc,
        emoji="\U0001f504",
    )

    def on_dispatch_tick(board=None, dry_run: bool = False, result=None, **_: Any) -> None:
        global _LAST_TICK_SYNC_MONOTONIC
        if dry_run:
            return
        now = time.monotonic()
        if now - _LAST_TICK_SYNC_MONOTONIC < min_interval:
            return
        _LAST_TICK_SYNC_MONOTONIC = now
        try:
            _run_koherent(plugin_cfg, ["hermes", "sync"], timeout=8.0)
        except Exception:
            log.debug("koherent: tick sync skipped", exc_info=True)

    def on_worker_exited(task_id: str | None = None, **kw: Any) -> None:
        global _LAST_TICK_SYNC_MONOTONIC
        _LAST_TICK_SYNC_MONOTONIC = time.monotonic()
        tid = task_id or kw.get("id")
        argv = ["hermes", "on-exit"]
        if tid:
            argv.extend(["--task-id", str(tid)])
        try:
            _run_koherent(plugin_cfg, argv, timeout=10.0)
        except Exception:
            log.debug("koherent: archivist on-exit hook skipped", exc_info=True)

    ctx.register_hook("on_kanban_dispatch_tick", on_dispatch_tick)
    ctx.register_hook("on_kanban_worker_exited", on_worker_exited)
