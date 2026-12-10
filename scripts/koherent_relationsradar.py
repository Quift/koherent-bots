#!/usr/bin/env python3
"""E9c Relationsradar — sensor utan språkmodell: när är det dags att höra av sig?

Läser personfilerna i vaulten (`people/*.md`, bara läsning) och skriver
deterministisk JSON på stdout:

    {"wakeAgent": true, "forfallna": [...], "oppna_tradar": [...]}

eller exakt `{"wakeAgent": false}` när inget nytt finns att ta upp.

Regler (se contracts/e9-prio-queue.md, avsnittet "E9c Relationsradar"):
  * Senaste kontakt = senaste datumet (<= idag) i `## Interactions`
    (rader `- YYYY-MM-DD: …`), annars frontmatterns `updated`.
  * `next-touch: YYYY-MM-DD` i frontmattern går före kadensen.
  * Kadens = frontmatterns `cadence: 14d` annars standard per relation
    (scripts/relationsradar-defaults.json).
  * Öppna trådar: personen nämns i status_detail på ett ärende med status
    `waiting` (koherent.db, öppnas skrivskyddat), personfilen länkar ett
    sådant ärende, eller filen har text om fakturering/offert.
  * Inaktiva (`status: inactive|archived|deceased`), adversary och pet hoppas över.
  * Pulslogg: en person som tagits upp tas inte upp igen inom 7 dagar.

Skriver aldrig i personfilerna. Enda skrivningen är pulsloggen
(`~/.local/share/koherent/relationsradar-state.json`), och den kan stängas av
med `--dry-run`. Endast stdlib.
"""
from __future__ import annotations

import argparse
import json
import os
import re
import sqlite3
import sys
import unicodedata
from datetime import date, datetime
from pathlib import Path

SCRIPT_DIR = Path(__file__).resolve().parent
DEFAULT_PEOPLE_DIR = Path.home() / "Documents" / "Pierre-Emil" / "people"
DEFAULT_DB = Path.home() / ".local" / "share" / "koherent" / "koherent.db"
DEFAULT_STATE = Path.home() / ".local" / "share" / "koherent" / "relationsradar-state.json"
DEFAULT_DEFAULTS = SCRIPT_DIR / "relationsradar-defaults.json"

DATE_RE = re.compile(r"^\d{4}-\d{2}-\d{2}$")
INTERACTION_RE = re.compile(r"^\s*[-*]\s+\**\s*(\d{4}-\d{2}-\d{2})\b")
CADENCE_RE = re.compile(r"^(\d+)\s*([dwm])$", re.IGNORECASE)
CASE_LINK_RE = re.compile(r"\[\[planning/cases/([^\]|#\\]+)")
HEADING_RE = re.compile(r"^(#{1,6})\s+(.*?)\s*$")
CADENCE_OFF = {"off", "none", "never", "nej"}


# --------------------------------------------------------------------------
# Hjälpare
# --------------------------------------------------------------------------
def fold(text: str) -> str:
    """Gemener utan diakritiska tecken ("Hübel" -> "hubel") för namnmatchning."""
    nfkd = unicodedata.normalize("NFKD", text)
    return "".join(c for c in nfkd if not unicodedata.combining(c)).lower()


def parse_date(value: str) -> date | None:
    value = (value or "").strip().strip("'\"")
    if not DATE_RE.match(value):
        return None
    try:
        return datetime.strptime(value, "%Y-%m-%d").date()
    except ValueError:
        return None


def parse_cadence(value: str) -> int | None:
    m = CADENCE_RE.match((value or "").strip().strip("'\""))
    if not m:
        return None
    n, unit = int(m.group(1)), m.group(2).lower()
    return n * {"d": 1, "w": 7, "m": 30}[unit]


def split_frontmatter(text: str) -> tuple[dict[str, str], str]:
    lines = text.splitlines()
    if not lines or lines[0].strip() != "---":
        return {}, text
    fm: dict[str, str] = {}
    for i in range(1, len(lines)):
        line = lines[i]
        if line.strip() == "---":
            return fm, "\n".join(lines[i + 1:])
        if ":" in line and not line.startswith((" ", "\t", "#")):
            key, _, val = line.partition(":")
            fm[key.strip().lower()] = val.strip().strip("'\"")
    return {}, text  # aldrig stängd frontmatter: behandla som ingen


def sections(body: str) -> list[tuple[int, str, list[str]]]:
    """Delar brödtexten i (nivå, rubrik, rader). Text före första rubriken har nivå 0."""
    out: list[tuple[int, str, list[str]]] = [(0, "", [])]
    for line in body.splitlines():
        m = HEADING_RE.match(line)
        if m:
            out.append((len(m.group(1)), m.group(2).strip(), []))
        else:
            out[-1][2].append(line)
    return out


def load_defaults(path: Path) -> dict:
    with open(path, encoding="utf-8") as fh:
        raw = json.load(fh)
    relations = {}
    for key, val in raw.get("relations", {}).items():
        days = parse_cadence(val)
        if days is None:
            raise ValueError(f"ogiltig standardkadens {key}: {val!r}")
        relations[fold(key)] = days
    return {
        "relations": relations,
        "excluded": {fold(r) for r in raw.get("excluded_relations", [])},
        "skip_status": {fold(s) for s in raw.get("skip_status", ["inactive", "archived"])},
        "suppress_days": int(raw.get("suppress_days", 7)),
        "keywords": [fold(k) for k in raw.get("open_thread_keywords", ["faktur", "offert"])],
    }


def load_waiting_cases(db_path: Path, warnings: list[str]) -> list[dict]:
    """Ärenden med status waiting. Öppnas skrivskyddat; saknad databas är inget fel."""
    if not db_path.exists():
        warnings.append(f"koherent.db saknas ({db_path}); inga waiting-ärenden kontrollerade")
        return []
    try:
        uri = f"file:{db_path}?mode=ro"
        conn = sqlite3.connect(uri, uri=True, timeout=5)
        try:
            rows = conn.execute(
                "SELECT id, title, status_detail FROM cases WHERE status = 'waiting' ORDER BY id"
            ).fetchall()
        finally:
            conn.close()
    except sqlite3.Error as exc:
        warnings.append(f"kunde inte läsa waiting-ärenden: {exc}")
        return []
    return [{"id": r[0], "title": r[1] or "", "detail": r[2] or ""} for r in rows]


def load_state(path: Path, warnings: list[str]) -> dict[str, str]:
    if not path.exists():
        return {}
    try:
        with open(path, encoding="utf-8") as fh:
            data = json.load(fh)
        surfaced = data.get("surfaced", {})
        return {str(k): str(v) for k, v in surfaced.items()}
    except (OSError, ValueError, AttributeError) as exc:
        warnings.append(f"pulsloggen kunde inte läsas ({exc}); behandlas som tom")
        return {}


def save_state(path: Path, surfaced: dict[str, str]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_name(path.name + ".tmp")
    payload = {"version": 1, "surfaced": dict(sorted(surfaced.items()))}
    with open(tmp, "w", encoding="utf-8") as fh:
        json.dump(payload, fh, ensure_ascii=False, indent=2)
        fh.write("\n")
    os.replace(tmp, path)


# --------------------------------------------------------------------------
# Kärnan
# --------------------------------------------------------------------------
def read_person(path: Path, people_dir: Path) -> dict | None:
    """Läser en personfil. Returnerar None om filen saknar frontmatter."""
    text = path.read_text(encoding="utf-8", errors="replace")
    fm, body = split_frontmatter(text)
    if not fm:
        return None
    slug = path.relative_to(people_dir).with_suffix("").as_posix()
    secs = sections(body)
    interactions: list[date] = []
    for _level, title, lines in secs:
        if title.lower() == "interactions":
            for line in lines:
                m = INTERACTION_RE.match(line)
                d = parse_date(m.group(1)) if m else None
                if d:
                    interactions.append(d)
    return {
        "slug": slug,
        "path": str(path),
        "fm": fm,
        "name": fm.get("name") or path.stem,
        "interactions": interactions,
        "sections": secs,
        "body": body,
    }


def relation_cadence(relation: str, defaults: dict) -> tuple[int | None, bool]:
    """(kadens i dagar, exkluderad?) för ett relationsfält som kan vara sammansatt."""
    parts = [fold(p.strip()) for p in re.split(r"[,/;]", relation) if p.strip()]
    if parts and all(p in defaults["excluded"] for p in parts):
        return None, True
    known = [defaults["relations"][p] for p in parts if p in defaults["relations"]]
    return (min(known) if known else None), False


def text_signals(person: dict, keywords: list[str]) -> list[dict]:
    """Rader om fakturering/offert i Context-, Interactions- och Notes-avsnitten.

    Hoppar över rubrikblocket under H1 (Role/Relation: beskrivningar som "tar sälj
    och fakturering" är ingen öppen tråd) och "Active Cases & Projects" (där står
    bara ärendelänkar vars filnamn kan innehålla "offert"; de täcks av
    waiting_arende_lank).
    """
    hits = []
    for level, title, lines in person["sections"]:
        if level < 2 or title.lower().startswith("active cases"):
            continue
        for line in lines:
            stripped = line.strip()
            if not stripped:
                continue
            folded = fold(stripped)
            for kw in keywords:
                if kw in folded:
                    hits.append({"typ": "text", "ord": kw, "avsnitt": title, "rad": stripped[:200]})
                    break
    return hits


def name_in(text: str, name: str) -> bool:
    return bool(re.search(r"(?<!\w)" + re.escape(fold(name)) + r"(?!\w)", fold(text)))


def analyse(people_dir: Path, today: date, defaults: dict, waiting: list[dict],
            warnings: list[str]) -> tuple[list[dict], list[dict]]:
    overdue: list[dict] = []
    threads: list[dict] = []
    waiting_ids = {c["id"]: c for c in waiting}

    for path in sorted(people_dir.rglob("*.md")):
        person = read_person(path, people_dir)
        if person is None:
            continue
        fm = person["fm"]
        relation = fm.get("relation", "").strip()
        if not relation:
            continue  # ägarfiler (pierre-emil, solveig) m.fl. utan relationstyp
        if fold(fm.get("status", "")) in defaults["skip_status"]:
            continue
        default_days, excluded = relation_cadence(relation, defaults)
        if excluded:
            continue

        # Senaste kontakt
        past = [d for d in person["interactions"] if d <= today]
        last, source = None, ""
        if past:
            last, source = max(past), "interactions"
        else:
            upd = parse_date(fm.get("updated", ""))
            if upd and upd <= today:
                last, source = upd, "updated"

        base = {
            "slug": person["slug"],
            "namn": person["name"],
            "relation": relation,
            "organisation": fm.get("organization", ""),
            "senaste_kontakt": last.isoformat() if last else None,
            "kalla": source or None,
            "dagar_sedan": (today - last).days if last else None,
            "fil": person["path"],
        }

        # Förfallen? next-touch > cadence > standard
        due = None
        next_touch_raw = fm.get("next-touch", "")
        next_touch = parse_date(next_touch_raw)
        if next_touch_raw and next_touch is None:
            warnings.append(f"{person['slug']}: ogiltigt next-touch {next_touch_raw!r} ignoreras")
        cadence_raw = fm.get("cadence", "")
        if next_touch is not None:
            if next_touch <= today:
                due = {"kadens_dagar": None, "kadens_kalla": "next-touch",
                       "next_touch": next_touch.isoformat(),
                       "forfallen_dagar": (today - next_touch).days}
        elif cadence_raw.strip().lower() in CADENCE_OFF:
            pass
        else:
            days, ksrc = parse_cadence(cadence_raw), "frontmatter"
            if cadence_raw and days is None:
                warnings.append(f"{person['slug']}: ogiltig cadence {cadence_raw!r}, använder standard")
            if days is None:
                days, ksrc = default_days, "standard"
            if days is None:
                warnings.append(f"{person['slug']}: relationen {relation!r} saknar standardkadens")
            elif last is None:
                warnings.append(f"{person['slug']}: inget kontaktdatum alls, kan inte bedöma kadens")
            elif (today - last).days > days:
                due = {"kadens_dagar": days, "kadens_kalla": ksrc, "next_touch": None,
                       "forfallen_dagar": (today - last).days - days}
        if due is not None:
            overdue.append({**base, **due})

        # Öppna trådar
        signals: list[dict] = []
        for case in waiting:
            if name_in(case["detail"], person["name"]):
                signals.append({"typ": "waiting_arende", "arende": case["id"],
                                "status_detail": case["detail"]})
        linked = sorted({m for m in CASE_LINK_RE.findall(person["body"]) if m in waiting_ids})
        for cid in linked:
            if not any(s["typ"] == "waiting_arende" and s["arende"] == cid for s in signals):
                signals.append({"typ": "waiting_arende_lank", "arende": cid,
                                "status_detail": waiting_ids[cid]["detail"]})
        signals.extend(text_signals(person, defaults["keywords"]))
        if signals:
            threads.append({**base, "signaler": signals})

    overdue.sort(key=lambda r: (-r["forfallen_dagar"], r["slug"]))
    threads.sort(key=lambda r: (-(r["dagar_sedan"] if r["dagar_sedan"] is not None else -1), r["slug"]))
    return overdue, threads


def run(args: argparse.Namespace) -> dict:
    today = parse_date(args.today) if args.today else date.today()
    if today is None:
        raise SystemExit(f"--today måste vara YYYY-MM-DD, fick {args.today!r}")
    defaults = load_defaults(Path(args.defaults))
    warnings: list[str] = []
    people_dir = Path(args.people_dir)
    if not people_dir.is_dir():
        raise SystemExit(f"personmappen finns inte: {people_dir}")

    waiting = load_waiting_cases(Path(args.db), warnings)
    overdue, threads = analyse(people_dir, today, defaults, waiting, warnings)

    state_path = Path(args.state)
    surfaced = load_state(state_path, warnings)
    gap = defaults["suppress_days"]

    def fresh(slug: str) -> bool:
        seen = parse_date(surfaced.get(slug, ""))
        return seen is None or (today - seen).days >= gap

    overdue = [r for r in overdue if fresh(r["slug"])]
    threads = [r for r in threads if fresh(r["slug"])]
    # Tak per körning: bara de som tas upp loggas, resten kommer nästa körning.
    kvar = {"forfallna": max(0, len(overdue) - args.max_forfallna),
            "oppna_tradar": max(0, len(threads) - args.max_tradar)}
    overdue = overdue[:args.max_forfallna]
    threads = threads[:args.max_tradar]

    if not overdue and not threads:
        return {"wakeAgent": False}

    if not args.dry_run:
        for slug in {r["slug"] for r in overdue} | {r["slug"] for r in threads}:
            surfaced[slug] = today.isoformat()
        save_state(state_path, surfaced)

    result = {
        "wakeAgent": True,
        "forfallna": overdue,
        "oppna_tradar": threads,
    }
    if kvar["forfallna"] or kvar["oppna_tradar"]:
        result["kvar_till_nasta_korning"] = kvar
    if warnings:
        result["varningar"] = sorted(set(warnings))
    return result


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description="E9c Relationsradar (skrivskyddad sensor)")
    ap.add_argument("--people-dir", default=str(DEFAULT_PEOPLE_DIR))
    ap.add_argument("--db", default=str(DEFAULT_DB), help="koherent.db (öppnas skrivskyddat)")
    ap.add_argument("--state", default=str(DEFAULT_STATE), help="pulslogg (JSON)")
    ap.add_argument("--defaults", default=str(DEFAULT_DEFAULTS))
    ap.add_argument("--today", help="YYYY-MM-DD (för tester och reproducerbara prov)")
    ap.add_argument("--max-forfallna", type=int, default=5,
                    help="högst så många förfallna per körning (default 5)")
    ap.add_argument("--max-tradar", type=int, default=5,
                    help="högst så många öppna trådar per körning (default 5)")
    ap.add_argument("--dry-run", action="store_true", help="skriv inte pulsloggen")
    args = ap.parse_args(argv)
    result = run(args)
    if result == {"wakeAgent": False}:
        sys.stdout.write('{"wakeAgent": false}\n')
    else:
        json.dump(result, sys.stdout, ensure_ascii=False, indent=2)
        sys.stdout.write("\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
