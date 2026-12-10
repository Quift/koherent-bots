#!/usr/bin/env bash
# Gate script for Kanban cards with `Gate: required` in the koherent repo.
#
# Runs the project's checks on the current commit and writes the gate record
#   <git-common-dir>/kanban-gate/<HEAD-sha>.json   {sha, status, decision, checks[]}
# that the kanban-empowered guard reads. The record lives inside git's own directory,
# so it never dirties the worktree. It is only honest if the checks really ran:
# status is "pass" only when every check exits 0, otherwise "fail".
#
# Checks:
#   1. cargo test --offline                      (Rust crate)
#   2. python3 -m unittest discover -s tests/relationsradar   (E9c relationsradar)
#   3. same for any other tests/<dir> that holds Python unittest files (auto-discovered)
#
# decision is always "reviewer": a human/critic approves, never the gate alone.
# Refuses to run on a dirty tracked tree (the record would not describe the commit).
set -u
cd "$(git rev-parse --show-toplevel)"

if [ -n "$(git status --porcelain --untracked-files=no)" ]; then
  echo "kanban-gate: tracked changes present; commit first." >&2
  exit 2
fi

sha="$(git rev-parse HEAD)"
common="$(cd "$(git rev-parse --git-common-dir)" && pwd)"
outdir="$common/kanban-gate"
mkdir -p "$outdir"

results="$(mktemp)"
trap 'rm -f "$results"' EXIT
overall=pass

run_check() {
  local name="$1"; shift
  echo "== $name: $*"
  if "$@"; then
    printf '%s\tpass\n' "$name" >>"$results"
  else
    printf '%s\tfail\n' "$name" >>"$results"
    overall=fail
  fi
}

if [ -f Cargo.toml ]; then
  run_check cargo-test cargo test --offline
fi

for d in tests/*/; do
  d="${d%/}"
  if ls "$d"/test_*.py >/dev/null 2>&1; then
    run_check "py-$(basename "$d")" python3 -m unittest discover -s "$d" -v
  fi
done

if [ ! -s "$results" ]; then
  overall=empty
fi

python3 - "$sha" "$overall" "$results" "$outdir/$sha.json" <<'PY'
import json, sys
sha, status, results, out = sys.argv[1:5]
checks = []
with open(results, encoding="utf-8") as fh:
    for line in fh:
        name, res = line.rstrip("\n").split("\t")
        checks.append({"name": name, "status": res})
with open(out, "w", encoding="utf-8") as fh:
    json.dump({"sha": sha, "status": status, "decision": "reviewer", "checks": checks}, fh, indent=2)
    fh.write("\n")
print(f"kanban-gate: {status} for {sha[:7]} -> {out}")
PY

[ "$overall" = fail ] && exit 1
exit 0
