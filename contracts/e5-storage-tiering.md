# Technical Specification: E5 Hot/Cold Media Tiering (BLAKE3) & Hourly NAS Backup

- **Frame Contract:** `~/Documents/Pierre-Emil/planning/contracts/2026-12-09-koherent-bots-ramkontrakt.md`
- **Etapp Case:** `~/Documents/Pierre-Emil/planning/cases/2026-12-09-koherent-bots-e5-hot-cold-media-nas-backup.md`

---

## 1. 3-Tier Storage Safety Invariants

1. **Lightweight Files Stay Everywhere (`< 10 MB` & Text/Docs):**
   - Files smaller than `heavy_threshold_bytes` (default `10 * 1024 * 1024` = 10 MB, configurable for tests) AND all `.md`, `.toml`, `.yaml`, `.json`, `.txt` files are **never** evicted from local folders, keeping search, Obsidian, and AI agents instant.
2. **Verify-Before-Evict (`BLAKE3` Hard Invariant):**
   - Before any heavy file (`.mp4`, `.mov`, `.mkv`, `.wav`, `.dump`, `.zip`, DaVinci media, etc.) is removed from a hot workstation/server project directory during `offload`:
     1. Compute `local_blake3` and `local_size` of the hot file.
     2. Copy file atomically (via temporary `.part` file + `fs::rename`) to `<nas_cold_root>/<project_id>/<relative_path>` if not already present on the NAS mount.
     3. Re-read the destination file **from the NAS path** and compute `nas_blake3` and `nas_size`.
     4. **Abort immediately without deleting the local file** if `nas_blake3 != local_blake3` or `nas_size != local_size`!
     5. Write/update `<project_products_dir>/.koherent-cold.json` recording every offloaded file's relative path, byte size, `blake3` hash, and cold NAS path, then remove the local heavy blob and update `projects.storage_tier = 'cold_nas'`.
3. **Grace Window (`evict_after_closed_days`, default 7 days):**
   - Automatic policy scans (`koherent storage sweep`) only offload `closed` or `parked` projects whose `updated_at` is older than `grace_days` (default `7`), unless `--force` ("Free SSD Space Now") is explicitly requested on a specific project.
   - Supports `--dry-run` to report exact reclaimable bytes without touching disk.
4. **One-Command Re-Hydration (`koherent storage hydrate <project_id>`):**
   - Reads `.koherent-cold.json`, copies every cold asset back from the NAS root into the local `products_dir`, verifies `BLAKE3` integrity on arrival, removes `.koherent-cold.json` once 100% verified, and flips `projects.storage_tier = 'hot'`.

---

## 2. Hourly Online SQLite + Incremental Backup (`koherent storage backup`)

1. Performs an online, lock-safe SQLite snapshot via `VACUUM INTO '<backup_staging>/koherent-YYYYMMDD-HHMMSS.db'` (and latest `koherent-latest.db`).
2. If `restic` is available and `KOHERENT_RESTIC_REPO` is configured, executes `restic backup` over the DB snapshot + `products/` + Vault; otherwise performs an atomic verified snapshot copy into `<nas_backup_root>/snapshots/` with `BLAKE3` manifest verification so backups work out-of-the-box even before `restic init` is run on the Zyxel NAS.

---

## 2b. Canonical Zyxel NAS326 Directory Layout (Decision 2026-12-16)

All three hosts (`vardagsrum`, Pierre-Emil's ThinkPad P52, Solveig's ThinkPad P50) mount the Zyxel NAS326 `Documents` share (`/mnt/nas/Documents` on `vardagsrum` and Solveig; `/mnt/nas` on P52) with a 1-to-1 mirror of the Koherent two-bucket architecture (`personal/` + `professional/`):

```text
/mnt/nas/Documents/
├── personal/
│   ├── pierre-emil/           # Private cold files, CV, medical, tax, archives
│   ├── solveig/               # Solveig's private cold files & records
│   └── famille/               # Shared family media & records (Photos, Films, Musique, Enfants, Economie, Santé)
├── professional/
│   ├── merlinstruction/       # Merlinstruction cold project media (masterclass, formation, gazette) + Brand/Film/Ads/records
│   ├── publierai/             # PublierAI product media, releases, archives (incl. legacy positronic / narrative-campaign-tracker)
│   ├── maietik/               # Solveig's podcast (Maïëtik)
│   ├── koherent/              # Koherent AB / internal brand, templates, corporate records
│   ├── koherent-bots/         # Koherent Bots product docs, architecture & cold assets (separate from koherent/)
│   └── consulting/            # Client projects on cold storage: publix/, digiplant/, embrace-safety/, sverigedemokraterna/, rassemblement-national/, learner/, ...
├── library/                   # Timeless media library (calibre-bibliotek/, audiobooks, PDF archives)
└── _archive/                  # Frozen legacy archives (Arkiv 2024-05-23/, etc.)
```

- Automated hourly SQLite + BLAKE3 database backups stay separated on `/mnt/nas/admin/koherent/backups/`.
- Offloaded project media lands directly under `/mnt/nas/Documents/<bucket>/<org>/<project_id>/` (or `/mnt/nas/Documents/professional/consulting/<client>/<project_id>/` for consulting clients), with `.koherent-cold.json` kept locally beside the lightweight `.md`/text files.

---

## 3. Acceptance Gate ("Klart när")

- `cargo test` proves against real temporary workstation/server/NAS directories:
  - `.md` and `< threshold` files stay local during `offload`, while heavy media files move to NAS, write `.koherent-cold.json`, and free local disk space.
  - Simulated NAS corruption / mismatch **aborts eviction** and leaves the local original 100% intact.
  - `hydrate` restores every heavy file byte-for-byte, verifies `BLAKE3`, and restores `storage_tier = 'hot'`.
  - `storage sweep` respects the 7-day grace window on recently closed projects.
  - Online `SQLite VACUUM INTO` snapshot produces a valid, queryable backup database on the NAS target.
