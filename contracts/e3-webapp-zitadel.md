# Technical Specification: E3 work.koherent.se Webapp, Zitadel OIDC & GrapheneOS PWA

- **Frame Contract:** `~/Documents/Pierre-Emil/planning/contracts/2026-12-09-koherent-bots-ramkontrakt.md`
- **Etapp Case:** `~/Documents/Pierre-Emil/planning/cases/2026-12-09-koherent-bots-e3-webapp-zitadel-pwa.md`

---

## 1. Dual Authentication Architecture

`koherentd` supports two parallel authentication mechanisms without forcing agents or local CLI/bar tools through expiring browser flows:

1. **Zitadel OIDC + Passkeys (Browser & GrapheneOS PWA on `work.koherent.se`):**
   - Configured via env/CLI flags:
     - `KOHERENT_OIDC_ISSUER` (e.g. `https://auth.koherent.se` or local Zitadel issuer URL)
     - `KOHERENT_OIDC_CLIENT_ID`
     - `KOHERENT_OIDC_REDIRECT_URI` (e.g. `https://work.koherent.se/auth/callback`)
     - Optional `KOHERENT_OIDC_CLIENT_SECRET` (supports public PKCE S256 clients as recommended by Zitadel!)
   - Endpoints:
     - `GET /auth/login` — Generates cryptographic `state` + PKCE `code_verifier` (`S256`), stores pending auth session in SQLite `auth_states`, redirects to Zitadel's `/oauth/v2/authorize` (or discovered `authorization_endpoint`).
     - `GET /auth/callback` — Verifies `state`, exchanges `code` + `code_verifier` at Zitadel's token/userinfo endpoint, maps `sub` / `email` / `preferred_username` to `actors` (`pierre-emil` or `solveig`), creates an `HttpOnly; SameSite=Lax; Path=/` session cookie (`koherent_session`) backed by SQLite `web_sessions`, and redirects to `/`.
     - `POST /auth/logout` — Revokes `web_sessions` row and clears cookie.
     - `GET /api/v1/auth/me` — Returns current authenticated `Actor` + auth method (`oidc`, `bearer`, or `local_dev`).
   - When OIDC is not configured and `--allow-local-dev` is NOT enabled, `/auth/login` also supports pasting a personal Bearer API token (`POST /auth/token-session`) so local testing works immediately without lowering security!

2. **Bearer API Tokens (Omarchy Bar, CLI, Hermes Cron):**
   - `Authorization: Bearer koh_...` header (BLAKE3-hashed in `api_tokens`).

---

## 2. Webapp & GrapheneOS Pixel 11 PWA

Served directly from the single `koherent` binary (compiled in via `include_str!` — zero external static-file deployment drift):
- `GET /` — Omarchy-styled, keyboard- and mobile-friendly responsive Webapp (`375px` Pixel 11 portrait up to `4K` desktop/living-room TV):
  - **Now & Today View:** Active NOW focus card, interactive `[ ] / [x]` task checklist, Today's planned time-blocks & deadlines, one-click "Set as NOW" or "Hand to Hermes".
  - **Human Gates Banner:** Prominent urgent card whenever an agent case is `blocked_on_human`, with inline decision input + Approve button.
  - **Projects, Cases & Storage Badges:** Filterable by status/project/assignee, showing storage tier badges (`HOT NVMe`, `SERVER`, `COLD NAS`) and OODA Document Manifest health (`fresh` / `stale` / `missing`) with one-click `OODA Scan` & `Hydrate / Offload`.
  - **Quick Capture / Inbox:** Fast keyboard (`n`) & mobile bottom-bar capture for creating cases/tasks with optional time-block & assignee (`pierre-emil`, `solveig`, `hermes`).
  - **Live SSE Updates:** Subscribes to `/api/v1/events/stream` so changes from CLI, Hermes, or Solveig's laptop update the browser/PWA immediately without manual refresh.
- `GET /manifest.webmanifest` + `GET /sw.js` + `GET /icon.svg` — Standards-compliant PWA manifest & minimal service worker so GrapheneOS Vanadium offers **"Add to Home screen"** as a standalone full-screen app on both Pixel 11s.

---

## 3. Acceptance Gate ("Klart när")

- `cargo test` verifies:
  - Cookie session auth (`web_sessions`), token-login exchange, PKCE S256 verifier challenge generation, OIDC callback state validation against a local mock OIDC server, and strict multi-user isolation (`pierre-emil` vs `solveig` sessions).
  - `GET /`, `/manifest.webmanifest`, `/icon.svg`, and `/sw.js` return valid `200 OK` assets with strict CSP / security headers.
