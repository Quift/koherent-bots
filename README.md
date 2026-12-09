# Koherent (`work.koherent.se`)

Local-first human & agentic Life OS engine (SQLite WAL + OODA Document Loop + HTTP/SSE + CLI) built in Rust for Omarchy desktops and GrapheneOS Pixel 11s.

## Quick Commands

```bash
# Import existing Life OS Vault non-destructively
cargo run -- import-vault ~/Documents/Pierre-Emil

# View your active "Now" focus, human gates, agent runs & doc freshness
cargo run -- summary

# List open cases (add --json for agents)
cargo run -- cases
cargo run -- --actor solveig cases

# Set active "Now" focus item for the Omarchy Bar
cargo run -- now 2026-12-09-koherent-bots-e1-core-db-cli-ooda

# Register project documents & run OODA freshness scan
cargo run -- doc register \
  --project 2026-12-09-koherent-bots \
  --title "E1 Core Technical Specification" \
  --kind spec \
  --path ~/src/koherent/contracts/e1-core-db-cli-ooda.md

cargo run -- ooda scan

# Create a Bearer API token for Omarchy Bar or Hermes
cargo run -- token create --for-actor hermes --label "hermes-worker"

# Run the HTTP + SSE daemon
cargo run -- serve --bind 127.0.0.1:8787
```

## Specifications

- `contracts/e1-core-db-cli-ooda.md` — Etapp E1 Core Daemon, SQLite, CLI & OODA Manifest
