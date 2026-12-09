# Koherent Bots (`work.koherent.se`)

Local-first human & agentic Life OS engine built in Rust + QML/Qt6 Quick for **Omarchy** desktops (Pierre-Emil & Solveig), **Bedroom Lenovo Server + Zyxel NAS**, and **GrapheneOS Pixel 11** phones.

---

## Architecture (Etapps E1–E6)

| Component | Path | Role |
|---|---|---|
| **Core Engine, CLI, HTTP/SSE, MCP & CalDAV** | `src/` (`koherent`) | Single static Rust binary over SQLite WAL: Life OS hierarchy (`Pillar → Goal → Contract → Project → Case → Task`), `BLAKE3` OODA Document Manifests, Zitadel OIDC + PKCE `S256` & Bearer tokens, JSON-RPC MCP server, RFC 5545 CalDAV/iCal, and 3-tier NAS storage tiering |
| **Omarchy Bar Plugin** | `omarchy-plugin/pierre-emil.koherent/` | Event-driven Quickshell QML widget (`FileView` zero-polling) showing active **Now** focus, `[x]` checkoffs in `PopupCard`, and urgent `blocked_on_human` agent gate alerts |
| **Native Omarchy Desktop App** | `desktop-app/` (`koherent-app`) | Keyboard-first C++/Qt6 Quick window (`Super + Space`), live Omarchy `colors.toml` theme & Hyprland corner rounding, `en`/`da`/`sv`/`fr` translations |
| **`work.koherent.se` Webapp & PWA** | `src/webapp.rs` | Responsive desktop/TV/mobile Webapp & installable GrapheneOS Pixel 11 PWA with Zitadel OIDC (Passkeys) + SSE real-time updates |
| **Hermes Worker Skill** | `hermes-skill/SKILL.md` | Atomic job claiming (`koherent --actor hermes next`), `BLAKE3` document verification, and human gate handoff |
| **Bedroom Server Deploy Bundle** | `deploy/` | `systemd` services & timers (`koherentd`, 30m OODA + 7d cold media sweep, hourly Zyxel NAS backup) + `Caddyfile` for `work.koherent.se` |

---

## CLI Quick Reference

```bash
# Non-destructively import Obsidian Life OS Vault into SQLite
koherent import-vault ~/Documents/Pierre-Emil

# View active Now focus, human gates, active agent runs & OODA doc freshness
koherent summary
koherent --actor solveig summary

# Set active Now task (instantly updates Omarchy Bar & Native App)
koherent now <case_id>

# Register project deliverable/spec & run BLAKE3 OODA freshness inspection
koherent doc register --project <proj_id> --title "Spec" --kind spec --path /path/to/spec.md
koherent doc depend <downstream_doc_id> --on <upstream_doc_id>
koherent ooda scan

# Hermes atomic queue claim / human decision gate / completion
koherent --actor hermes --json next --session hermes-1
koherent --actor hermes gate <case_id> --prompt "Approve section 3 pricing?" --human pierre-emil
koherent resolve-gate <case_id> --decision "Approved" --next-assignee hermes

# Issue Bearer token for DAVx5 (GrapheneOS CalDAV), PWA, or Hermes
koherent token create --for-actor pierre-emil --label "pixel11-davx5"

# Hot/Cold Media Tiering (BLAKE3 verify-before-evict, .md/<10MB kept local) & NAS Backups
koherent storage offload <project_id> --dry-run
koherent storage offload <project_id>
koherent storage hydrate <project_id>
koherent storage sweep --grace-days 7
koherent storage backup --watch ~/Documents/Pierre-Emil/products

# Run HTTP/Webapp/CalDAV/SSE daemon or stdio MCP server
koherent serve --bind 127.0.0.1:8787
koherent --actor hermes mcp
```

---

## GrapheneOS Pixel 11 Integration

1. **Webapp PWA:** Open `https://work.koherent.se` in Vanadium → sign in with Zitadel Passkey (or personal token) → **Add to Home screen**.
2. **CalDAV Calendar & Tasks (`DAVx⁵`):**
   - Base URL: `https://work.koherent.se/.well-known/caldav`
   - Username: `pierre-emil` (or `solveig`)
   - Password: `<token from 'koherent token create'>`

---

## Technical Specifications (`contracts/`)

- `contracts/e1-core-db-cli-ooda.md`
- `contracts/e2-omarchy-bar.md`
- `contracts/e3-webapp-zitadel.md`
- `contracts/e4-hermes-caldav.md`
- `contracts/e5-storage-tiering.md`
- `contracts/e6-desktop-deploy.md`
