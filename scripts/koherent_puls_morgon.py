#!/usr/bin/env python3
"""Cron entry point: `koherent_puls.py --brief morgon` (a cron `script` is a file, it takes no arguments)."""
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import koherent_puls  # noqa: E402

raise SystemExit(koherent_puls.main(["--brief", "morgon"]))
