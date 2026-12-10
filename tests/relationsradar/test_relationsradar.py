"""Tester för scripts/koherent_relationsradar.py (E9c).

Kör:  python3 -m unittest discover -s tests/relationsradar -v
Fixturerna ligger i tests/relationsradar/fixtures/people. "Idag" är fast: 2026-12-10.
"""
import hashlib
import importlib.util
import json
import re
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
SCRIPT = ROOT / "scripts" / "koherent_relationsradar.py"
FIXTURES = HERE / "fixtures" / "people"
TODAY = "2026-12-10"

spec = importlib.util.spec_from_file_location("koherent_relationsradar", SCRIPT)
radar = importlib.util.module_from_spec(spec)
sys.modules["koherent_relationsradar"] = radar
spec.loader.exec_module(radar)


def tree_hash(root: Path) -> dict:
    out = {}
    for p in sorted(root.rglob("*")):
        if p.is_file():
            st = p.stat()
            out[str(p.relative_to(root))] = (hashlib.sha256(p.read_bytes()).hexdigest(), st.st_mtime_ns)
    return out


class RadarCase(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="relationsradar-test-"))
        self.addCleanup(shutil.rmtree, self.tmp, ignore_errors=True)
        self.people = self.tmp / "people"
        shutil.copytree(FIXTURES, self.people)
        self.db = self.tmp / "koherent.db"
        conn = sqlite3.connect(self.db)
        conn.execute("CREATE TABLE cases (id TEXT PRIMARY KEY, title TEXT, status TEXT, status_detail TEXT)")
        conn.executemany("INSERT INTO cases VALUES (?,?,?,?)", [
            ("2026-11-01-testoffert", "Testoffert", "waiting", "offert skickad, väntar på svar från Anna Alund"),
            ("2026-11-02-aktivt", "Aktivt", "active", "Klara Klient nämns men ärendet är active"),
        ])
        conn.commit()
        conn.close()
        self.state = self.tmp / "state.json"

    def run_cli(self, today=TODAY, extra=(), db=None, expect_json=True):
        cmd = [sys.executable, str(SCRIPT), "--people-dir", str(self.people),
               "--db", str(db or self.db), "--state", str(self.state), "--today", today, *extra]
        proc = subprocess.run(cmd, capture_output=True, text=True, check=True)
        return json.loads(proc.stdout) if expect_json else proc.stdout

    def slugs(self, result, key):
        return [r["slug"] for r in result.get(key, [])]


class OverdueTests(RadarCase):
    def setUp(self):
        super().setUp()
        self.res = self.run_cli(extra=["--dry-run", "--max-forfallna", "99", "--max-tradar", "99"])
        self.by = {r["slug"]: r for r in self.res["forfallna"]}

    def test_default_cadence_per_relation(self):
        r = self.by["client-overdue"]
        self.assertEqual(r["senaste_kontakt"], "2026-10-01")  # senaste av två rader
        self.assertEqual((r["kadens_dagar"], r["kadens_kalla"]), (21, "standard"))
        self.assertEqual(r["dagar_sedan"], 70)
        self.assertEqual(r["forfallen_dagar"], 49)
        self.assertNotIn("client-fresh", self.by)

    def test_frontmatter_cadence_beats_default(self):
        r = self.by["friend-cadence-override"]
        self.assertEqual((r["kadens_dagar"], r["kadens_kalla"], r["forfallen_dagar"]), (14, "frontmatter", 6))
        self.assertNotIn("friend-default-ok", self.by)  # 20 dagar = standard 30d (gränsfallet är inte förfallet)

    def test_next_touch_beats_cadence(self):
        self.assertNotIn("nexttouch-future", self.by)  # kadensen är överskriden men next-touch ligger framåt
        r = self.by["nexttouch-past"]  # nyligen kontaktad men next-touch passerat
        self.assertEqual((r["kadens_kalla"], r["next_touch"], r["forfallen_dagar"]), ("next-touch", "2026-12-05", 5))

    def test_updated_fallback(self):
        r = self.by["updated-fallback"]
        self.assertEqual((r["kalla"], r["senaste_kontakt"], r["forfallen_dagar"]), ("updated", "2026-09-01", 40))

    def test_bold_date_lines_and_future_dates(self):
        self.assertEqual(self.by["bold-dates"]["senaste_kontakt"], "2026-09-15")
        self.assertEqual(self.by["bold-dates"]["kalla"], "interactions")
        # 2027-01-10 ligger i framtiden och ska ignoreras; 2026-09-01 är senaste faktiska kontakt
        r = self.by["future-interaction"]
        self.assertEqual((r["senaste_kontakt"], r["kalla"]), ("2026-09-01", "interactions"))

    def test_shortest_cadence_wins_for_multiple_relations(self):
        r = self.by["multi-relation"]  # "client, colleague" = 21 d respektive 45 d
        self.assertEqual(r["senaste_kontakt"], "2026-11-10")
        self.assertEqual((r["kadens_dagar"], r["forfallen_dagar"]), (21, 9))

    def test_compound_relation_uses_known_part(self):
        r = self.by["compound"]
        self.assertEqual(r["kadens_dagar"], 30)
        self.assertEqual(r["forfallen_dagar"], 51 - 30)

    def test_skipped_people(self):
        for slug in ("inactive", "archived", "pet", "adversary", "no-relation",
                     "cadence-off", "unknown-relation"):
            self.assertNotIn(slug, self.by, slug)

    def test_invalid_values_fall_back_with_warning(self):
        r = self.by["bad-values"]
        self.assertEqual((r["kadens_dagar"], r["kadens_kalla"]), (21, "standard"))
        joined = "\n".join(self.res["varningar"])
        self.assertIn("bad-values: ogiltig cadence", joined)
        self.assertIn("bad-values: ogiltigt next-touch", joined)
        self.assertIn("unknown-relation", joined)

    def test_sorted_by_days_over_cadence_then_slug(self):
        keys = [(-r["forfallen_dagar"], r["slug"]) for r in self.res["forfallna"]]
        self.assertEqual(keys, sorted(keys))
        self.assertEqual(self.res["forfallna"][0]["slug"], "future-interaction")  # 100 - 21 = 79 dagar över


class OpenThreadTests(RadarCase):
    def setUp(self):
        super().setUp()
        res = self.run_cli(extra=["--dry-run", "--max-tradar", "99"])
        self.by = {r["slug"]: r for r in res["oppna_tradar"]}

    def test_waiting_case_matches_name_ignoring_diacritics(self):
        sig = self.by["waiting-person"]["signaler"]
        self.assertEqual(sig[0]["typ"], "waiting_arende")
        self.assertEqual(sig[0]["arende"], "2026-11-01-testoffert")

    def test_name_match_respects_word_boundaries(self):
        # status_detail säger "väntar på svar från Anna Alund". Båda namnen nedan är delsträngar av det,
        # men bara hela ord ska matcha.
        self.assertIn("waiting-person", self.by)  # kontroll: Anna Alund matchar fortfarande
        self.assertNotIn("name-prefix-of-waiting", self.by)  # "Anna Al" + "und": ordet fortsätter efter namnet
        self.assertNotIn("name-suffix-of-waiting", self.by)  # "a" + "nna Alund": ordet börjar före namnet

    def test_non_waiting_case_does_not_match(self):
        self.assertNotIn("client-overdue", self.by)

    def test_invoice_text_in_context(self):
        sig = self.by["invoice-person"]["signaler"]
        self.assertEqual([s["typ"] for s in sig], ["text"])
        self.assertEqual(sig[0]["avsnitt"], "Context")

    def test_header_block_and_case_link_titles_are_not_threads(self):
        self.assertNotIn("header-only", self.by)  # "fakturering och offert" bara i Role-raden
        self.assertEqual(sorted(self.by), ["invoice-person", "waiting-person"])  # offert i ärendelänkens filnamn räknas inte

    def test_person_file_linking_waiting_case(self):
        p = self.people / "linked.md"
        p.write_text("---\nname: Lena Länk\nrelation: client\nstatus: active\nupdated: 2026-12-09\n---\n"
                     "# Lena\n\n## Active Cases & Projects\n- [[planning/cases/2026-11-01-testoffert|Testoffert]]\n"
                     "\n## Interactions\n- 2026-12-09: hej\n", encoding="utf-8")
        res = self.run_cli(extra=["--dry-run"])
        row = next(r for r in res["oppna_tradar"] if r["slug"] == "linked")
        self.assertEqual(row["signaler"][0]["typ"], "waiting_arende_lank")

    def test_missing_db_warns_but_text_signals_still_work(self):
        res = self.run_cli(extra=["--dry-run"], db=self.tmp / "finns-inte.db")
        self.assertTrue(any("koherent.db saknas" in w for w in res["varningar"]))
        self.assertIn("invoice-person", self.slugs(res, "oppna_tradar"))
        self.assertNotIn("waiting-person", self.slugs(res, "oppna_tradar"))


class PulseLogTests(RadarCase):
    def setUp(self):
        super().setUp()
        # gränsfallet (exakt 30 dagar) blir förfallet dagen efter och stör tidsresetesterna
        (self.people / "friend-default-ok.md").unlink()

    def test_nothing_new_is_exact_wake_false(self):
        empty = self.tmp / "empty-people"
        empty.mkdir()
        self.people = empty
        out = self.run_cli(expect_json=False)
        self.assertEqual(out, '{"wakeAgent": false}\n')

    def test_suppressed_for_seven_days_then_returns(self):
        big = ["--max-forfallna", "99", "--max-tradar", "99"]
        first = self.run_cli(extra=big)
        self.assertTrue(first["wakeAgent"])
        logged = json.loads(self.state.read_text())["surfaced"]
        self.assertEqual(set(logged), set(self.slugs(first, "forfallna")) | set(self.slugs(first, "oppna_tradar")))
        self.assertEqual(set(logged.values()), {TODAY})
        self.assertEqual(self.run_cli(today="2026-12-11", extra=big), {"wakeAgent": False})
        self.assertEqual(self.run_cli(today="2026-12-16", extra=big), {"wakeAgent": False})  # dag 6
        again = self.run_cli(today="2026-12-17", extra=big)  # dag 7
        self.assertTrue(again["wakeAgent"])
        self.assertIn("client-overdue", self.slugs(again, "forfallna"))

    def test_only_unlogged_people_wake_agent(self):
        big = ["--max-forfallna", "99", "--max-tradar", "99"]
        self.run_cli(extra=big)
        (self.people / "nykomling.md").write_text(
            "---\nname: Nina Ny\nrelation: client\nstatus: active\nupdated: 2026-10-01\n---\n# Nina\n", encoding="utf-8")
        res = self.run_cli(today="2026-12-11", extra=big)
        self.assertEqual(self.slugs(res, "forfallna"), ["nykomling"])
        self.assertEqual(self.slugs(res, "oppna_tradar"), [])

    def test_cap_defers_the_rest_to_next_run(self):
        first = self.run_cli(extra=["--max-forfallna", "2", "--max-tradar", "0"])
        self.assertEqual(len(first["forfallna"]), 2)
        self.assertGreater(first["kvar_till_nasta_korning"]["forfallna"], 0)
        second = self.run_cli(today="2026-12-11", extra=["--max-forfallna", "2", "--max-tradar", "0"])
        self.assertFalse(set(self.slugs(first, "forfallna")) & set(self.slugs(second, "forfallna")))

    def test_dry_run_does_not_write_state(self):
        self.run_cli(extra=["--dry-run"])
        self.assertFalse(self.state.exists())

    def test_corrupt_state_is_tolerated(self):
        self.state.write_text("{inte json", encoding="utf-8")
        res = self.run_cli(extra=["--dry-run"])
        self.assertTrue(res["wakeAgent"])
        self.assertTrue(any("pulsloggen" in w for w in res["varningar"]))

    def test_output_is_deterministic(self):
        a = self.run_cli(extra=["--dry-run"], expect_json=False)
        b = self.run_cli(extra=["--dry-run"], expect_json=False)
        self.assertEqual(a, b)


class ReadOnlyTests(RadarCase):
    def test_person_files_and_db_untouched(self):
        before = tree_hash(self.people)
        db_before = (hashlib.sha256(self.db.read_bytes()).hexdigest(), self.db.stat().st_mtime_ns)
        self.run_cli()  # utan --dry-run: bara pulsloggen får skrivas
        self.assertEqual(tree_hash(self.people), before)
        self.assertEqual((hashlib.sha256(self.db.read_bytes()).hexdigest(), self.db.stat().st_mtime_ns), db_before)
        self.assertTrue(self.state.exists())

    def test_fixtures_in_repo_untouched(self):
        before = tree_hash(FIXTURES)
        self.run_cli()
        self.assertEqual(tree_hash(FIXTURES), before)

    def test_script_never_opens_files_for_writing_except_state(self):
        src = SCRIPT.read_text(encoding="utf-8")
        self.assertNotIn("write_text", src)
        self.assertEqual(len(re.findall(r"open\([^)]*[\"']w", src)), 1)  # bara save_state


class DefaultsFileTests(unittest.TestCase):
    def test_defaults_match_spec(self):
        d = radar.load_defaults(ROOT / "scripts" / "relationsradar-defaults.json")
        r = d["relations"]
        self.assertEqual([r[k] for k in ("client", "samarbetspartner", "professional", "colleague",
                                         "contact", "friend", "family", "vendor")],
                         [21, 30, 30, 45, 60, 30, 21, 90])
        self.assertEqual(d["excluded"], {"adversary", "pet"})
        self.assertEqual(d["suppress_days"], 7)


if __name__ == "__main__":
    unittest.main()
