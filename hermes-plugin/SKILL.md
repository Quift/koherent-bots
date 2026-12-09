---
name: koherent
description: Work on Koherent Life OS cases, send desktop/mobile notifications via koherent_notify, and synchronize kanban cards with work.koherent.se.
---

# Koherent Life OS — Hermes 1.0 Skill

When working on a Koherent case or running inside Pierre-Emil's & Solveig's workspace:

1. **Notifications (`koherent_notify` tool):**
   - Call `koherent_notify` whenever you finish an important deliverable, need a human decision, or want to update live progress on the Omarchy bar:
     - `recipient`: `"pierre-emil"`, `"solveig"`, or `"both"`
     - `urgency`: `"low"`, `"normal"`, or `"critical"`
     - `sticky`: `true` for decisions or alerts that stay on screen until acted on
     - `replace_key`: pass a stable key (e.g. `"export-mod4"`) to update an existing banner in place instead of spamming multiple toasts
     - `action_kind`: `"approve_gate"` (attaches an Approve button when `case_id` is set) or `"open_panel"` (attaches an Open Tasks button)

2. **Two-Way Kanban Sync (`koherent_sync` tool):**
   - Dispatched cards carry `idempotency_key = koherent:<case_id>`.
   - Moving a card to `blocked` or `review` with a clear structured ask automatically opens a human gate on the Omarchy `Tasks` panel and sends a critical sticky notification.
   - Moving a card to `done` with a concise `result` automatically closes the Koherent case and notifies the owner.
   - Call `koherent_sync` at any point to trigger an immediate reconciliation between `~/.hermes/kanban.db` and `~/.local/share/koherent/koherent.db`.

3. **OODA Document Freshness:**
   - When modifying tracked product/contract documents, run `/home/pierre-emil/.local/bin/koherent --actor hermes ooda scan` to verify BLAKE3 freshness across downstream artifacts.
