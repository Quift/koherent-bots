---
name: koherent
description: >
  Claim, execute, and close queued OODA tasks and cases from the Koherent Life OS database,
  verify updated products/ document BLAKE3 hashes, and hand human decision gates back to the
  Omarchy Bar and work.koherent.se.
---

# Koherent Agent Skill (Hermes Worker Loop)

`koherent` (`~/.local/bin/koherent`) is the transactional task, OODA document, and calendar engine for Life OS.

## 1. Claiming Queued Work (Zero-Waste Cron Polling)

Run `koherent` as `hermes` with `--json`:

```bash
~/.local/bin/koherent --actor hermes --json next --session "hermes-$(date +%s)"
```

- If `"job": null` is returned, **stop immediately** — there is nothing queued for Hermes.
- If `"job_kind": "case"` is returned, you hold an atomic lock (`lock_session`) on that case. Read its `body_md`, `tasks`, and `documents`.
- If `"job_kind": "ooda_task"` is returned, a required document in `products/` (or `contracts/`) is `missing` or `stale` (an upstream dependency changed its `BLAKE3` hash).

## 2. Executing & Verifying Documents

1. Perform the requested workflow or update the target file in `products/`.
2. If you created or refreshed a registered document, verify its `BLAKE3` hash (which automatically closes the open OODA task):
   ```bash
   ~/.local/bin/koherent --actor hermes --json doc verify <doc_id>
   ```
3. Toggle completed sub-tasks:
   ```bash
   ~/.local/bin/koherent --actor hermes --json task toggle <task_id>
   ```

## 3. Human Gates vs Closing

- **Need a human decision, approval, or credential?** Do NOT guess. Open a human gate — this immediately lights up Pierre-Emil's or Solveig's Omarchy Bar and `work.koherent.se`:
  ```bash
  ~/.local/bin/koherent --actor hermes --json gate <case_id> \
    --prompt "Explain the exact decision needed in 1-2 sentences" \
    --human pierre-emil
  ```
- **Work verified and complete?** Close the case with a concise outcome:
  ```bash
  ~/.local/bin/koherent --actor hermes --json close <case_id> \
    --outcome "Summary of deliverable + verification proof"
  ```

## 4. MCP Server Mode

Any MCP-capable host (Hermes, Claude Code, Gemini) can also connect over stdio:

```bash
~/.local/bin/koherent --actor hermes mcp
```
