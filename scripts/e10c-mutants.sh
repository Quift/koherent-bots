#!/usr/bin/env bash
# E10c mutation check: each mutant breaks one guard of the bridge and must be caught by a named test.
# Works on the checked-out tree, restores every file afterwards (no git stash: safe in a worktree).
# Usage: scripts/e10c-mutants.sh
set -uo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
BK=$(mktemp -d); cp src/bridge.rs src/hermes1.rs "$BK"/
restore() { cp "$BK/bridge.rs" src/bridge.rs; cp "$BK/hermes1.rs" src/hermes1.rs; }
trap 'restore; rm -rf "$BK"' EXIT
fail=0
run() { # name expected-failing-test test-filter
  local out; out=$(cargo test --offline --test e10c_bridge 2>&1)
  if echo "$out" | grep -q "test $2 \.\.\. FAILED"; then echo "KILLED   $1  (by $2)"; else echo "SURVIVED $1  (expected $2 to fail)"; fail=1; fi
  restore
}
py() { python3 - "$@"; }
# M1: the bridge's own selection filter removed (takes every visible case).
py <<'EOF'
import re
s=open('src/bridge.rs').read()
s=re.sub(r"(pub fn selects_case\(me: &Actor, case: &Case\) -> bool \{).*?\n\}\n", r"\1\n    let _ = (me, case);\n    true\n}\n", s, count=1, flags=re.S)
open('src/bridge.rs','w').write(s)
EOF
run "M1 bridge selection filter removed" selection_rule_owner_or_own_hermes
# M2: the server's ownership check on hermes-link removed.
py <<'EOF'
import re
s=open('src/hermes1.rs').read()
s=re.sub(r"(pub fn bridge_may_run\(actor: &Actor, case: &Case\) -> bool \{).*?\n    \}\n", r"\1\n        let _ = (actor, case);\n        true\n    }\n", s, count=1, flags=re.S)
open('src/hermes1.rs','w').write(s)
EOF
run "M2 server hermes-link ownership check removed" server_refuses_to_link_a_case_that_is_not_the_callers
# M3: both layers removed -> the end-to-end two-laptop test must see the leak.
py <<'EOF'
import re
s=open('src/bridge.rs').read()
s=re.sub(r"(pub fn selects_case\(me: &Actor, case: &Case\) -> bool \{).*?\n\}\n", r"\1\n    let _ = (me, case);\n    true\n}\n", s, count=1, flags=re.S)
open('src/bridge.rs','w').write(s)
s=open('src/hermes1.rs').read()
s=re.sub(r"(pub fn bridge_may_run\(actor: &Actor, case: &Case\) -> bool \{).*?\n    \}\n", r"\1\n        let _ = (actor, case);\n        true\n    }\n", s, count=1, flags=re.S)
open('src/hermes1.rs','w').write(s)
EOF
run "M3 both filters removed" two_laptops_get_only_their_persons_cards
# M4: review opens a human gate again.
py <<'EOF'
s=open('src/bridge.rs').read()
s=s.replace('"review" => {','"review_off" => {',1).replace('"blocked" | "failed" => {','"blocked" | "failed" | "review" => {',1)
open('src/bridge.rs','w').write(s)
EOF
run "M4 review opens a gate" roundtrip_dispatch_blocked_review_reply_done
# M5: imported cards become shared instead of private.
py <<'EOF'
s=open('src/bridge.rs').read()
s=s.replace('"visibility": Visibility::Private','"visibility": Visibility::Shared',1)
open('src/bridge.rs','w').write(s)
EOF
run "M5 imported card case is shared" a_card_without_a_case_becomes_a_private_case_of_its_person
# M6: a closed case wakes its blocked card again (human cancel no longer settles the card).
py <<'EOF'
s=open('src/bridge.rs').read()
s=s.replace("if case.status == Status::Closed {\n                        self.cancel_card","if false {\n                        self.cancel_card",1)
open('src/bridge.rs','w').write(s)
EOF
run "M6 closed case wakes its blocked card" a_case_closed_by_the_human_does_not_wake_its_blocked_card
# M7: any answered gate wakes the card, also when the human took the case over.
py <<'EOF'
s=open('src/bridge.rs').read()
s=s.replace("} else if handed_back_to_agent(&self.me, &case) {","} else if true {",1)
open('src/bridge.rs','w').write(s)
EOF
run "M7 human takeover wakes the card" a_gate_answered_by_a_human_takeover_leaves_the_card_blocked
exit $fail
