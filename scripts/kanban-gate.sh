#!/usr/bin/env bash
# Gate script for kanban cards marked `Gate: required` (kanban-empowered plugin).
# Runs the real checks on the CURRENT COMMIT and records the verdict in
#   <git-common-dir>/kanban-gate/<sha>.json   ({"sha","status","decision",...})
# The record lives inside git's own directory, so it never dirties the worktree, and the
# plugin only honours it for this exact commit on a clean tree.
#
# Checks: cargo build --release, cargo test, cargo clippy --all-targets -- -D warnings,
# and (when the directories exist) the stdlib tests of the E9b puls sensor (tests/puls) and the
# E9c relationsradar (tests/relationsradar).
# `decision` is always "reviewer": a green gate allows asking for review, it never auto-completes.
# Exit code: 0 = pass, 1 = fail, 2 = unusable tree.
set -uo pipefail

cd "$(git rev-parse --show-toplevel)"
SHA=$(git rev-parse HEAD)
if [ -n "$(git status --porcelain --untracked-files=no)" ]; then
  echo "gate: tracked files are modified — commit first, the record must describe HEAD ($SHA)" >&2
  exit 2
fi
COMMON=$(git rev-parse --git-common-dir)
case "$COMMON" in /*) ;; *) COMMON="$PWD/$COMMON" ;; esac
OUT="$COMMON/kanban-gate"
mkdir -p "$OUT"
LOG=$(mktemp "${TMPDIR:-/tmp}/kanban-gate.XXXXXX.log")

status=pass
results=""
run_check() {
  local name=$1; shift
  echo "== gate: $name" | tee -a "$LOG"
  if "$@" >>"$LOG" 2>&1; then
    results="$results{\"check\":\"$name\",\"status\":\"pass\"},"
    echo "   pass"
  else
    results="$results{\"check\":\"$name\",\"status\":\"fail\"},"
    echo "   FAIL (see $LOG)"
    status=fail
  fi
}

run_check "cargo build --release" cargo build --release --offline
run_check "cargo test" cargo test --offline
run_check "cargo clippy --all-targets -D warnings" cargo clippy --offline --all-targets -- -D warnings
if [ -d tests/puls ]; then
  run_check "puls sensor tests" env PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s tests/puls
fi
if [ -d tests/relationsradar ]; then
  run_check "relationsradar tests" env PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s tests/relationsradar
fi

printf '{"sha":"%s","status":"%s","decision":"reviewer","ran_at":"%s","checks":[%s],"log":"%s"}\n' \
  "$SHA" "$status" "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "${results%,}" "$LOG" >"$OUT/$SHA.json"
echo "gate: $status for $SHA -> $OUT/$SHA.json"
[ "$status" = pass ]
