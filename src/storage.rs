use crate::db::{Database, DbError, now_iso};
use crate::models::{Actor, Project, Status};
use anyhow::{Context, Result, bail};
use chrono::{DateTime, Utc};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

pub const DEFAULT_HEAVY_THRESHOLD_BYTES: u64 = 10 * 1024 * 1024; // 10 MiB

/// E10a: where cold media and DB backups go on the living room server. `/mnt/nas/admin` is the
/// real CIFS automount of the NAS326 `admin` share; override with `KOHERENT_NAS_COLD_DIR` /
/// `KOHERENT_NAS_BACKUP_DIR`.
pub const DEFAULT_NAS_COLD_DIR: &str = "/mnt/nas/admin/koherent/cold";
pub const DEFAULT_NAS_BACKUP_DIR: &str = "/mnt/nas/admin/koherent/backups";
/// Newest DB snapshots kept by `storage backup` (hourly timer, so 168 = one week).
pub const DEFAULT_BACKUP_KEEP: usize = 168;
pub const COLD_MANIFEST_FILENAME: &str = ".koherent-cold.json";

const ALWAYS_LOCAL_EXTENSIONS: &[&str] = &[
    "md", "toml", "yaml", "yml", "json", "txt", "csv", "qml", "rs", "sh",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ColdFileEntry {
    pub relative_path: String,
    pub size_bytes: u64,
    pub blake3_hash: String,
    pub nas_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ColdManifest {
    pub project_id: String,
    pub offloaded_at: String,
    pub entries: Vec<ColdFileEntry>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OffloadReport {
    pub project_id: String,
    pub dry_run: bool,
    pub files_offloaded: usize,
    pub files_kept_local: usize,
    pub bytes_reclaimed: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HydrateReport {
    pub project_id: String,
    pub files_restored: usize,
    pub bytes_restored: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SweepReport {
    pub projects_checked: usize,
    pub projects_offloaded: usize,
    pub projects_in_grace_window: usize,
    pub bytes_reclaimed: u64,
    pub reports: Vec<OffloadReport>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupReport {
    pub db_snapshot_path: String,
    pub db_blake3: String,
    pub files_synced: usize,
    pub used_restic: bool,
    pub timestamp: String,
}

pub fn stream_blake3_and_size(path: &Path) -> Result<(String, u64)> {
    let mut file =
        File::open(path).with_context(|| format!("failed opening file {}", path.display()))?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = [0u8; 65536];
    let mut total = 0u64;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total += n as u64;
    }
    Ok((hasher.finalize().to_hex().to_string(), total))
}

fn atomic_copy_and_verify(src: &Path, dst: &Path, expected_blake3: &str, expected_size: u64) -> Result<()> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed creating NAS directory {}", parent.display()))?;
    }

    // If destination already exists with matching BLAKE3 & size, skip copy and succeed.
    if dst.is_file()
        && let Ok((existing_hash, existing_sz)) = stream_blake3_and_size(dst)
        && existing_hash == expected_blake3
        && existing_sz == expected_size
    {
        return Ok(());
    }

    let part_path = dst.with_extension("koherent-part");
    {
        let mut reader = File::open(src)?;
        let mut writer = File::create(&part_path)
            .with_context(|| format!("failed creating staging file {}", part_path.display()))?;
        let mut buf = [0u8; 65536];
        loop {
            let n = reader.read(&mut buf)?;
            if n == 0 {
                break;
            }
            writer.write_all(&buf[..n])?;
        }
        writer.flush()?;
        writer.sync_all()?;
    }

    fs::rename(&part_path, dst).with_context(|| {
        format!(
            "failed atomic rename {} -> {}",
            part_path.display(),
            dst.display()
        )
    })?;

    // Hard Verify-Before-Evict check: re-read from destination path and check BLAKE3 + size!
    let (actual_hash, actual_size) = stream_blake3_and_size(dst)?;
    if actual_hash != expected_blake3 || actual_size != expected_size {
        let _ = fs::remove_file(dst);
        bail!(
            "BLAKE3 verification mismatch on {}: expected {} ({} B), got {} ({} B) — aborting eviction!",
            dst.display(),
            expected_blake3,
            expected_size,
            actual_hash,
            actual_size
        );
    }

    Ok(())
}

fn should_always_keep_local(path: &Path, size_bytes: u64, threshold_bytes: u64) -> bool {
    if path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n == COLD_MANIFEST_FILENAME || n.starts_with('.'))
    {
        return true;
    }
    if size_bytes < threshold_bytes {
        return true;
    }
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        let lower = ext.to_ascii_lowercase();
        if ALWAYS_LOCAL_EXTENSIONS.contains(&lower.as_str()) {
            return true;
        }
    }
    false
}

fn walk_files_recursively(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    if !dir.is_dir() {
        return Ok(());
    }
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)?
        .filter_map(|e| e.ok().map(|de| de.path()))
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            walk_files_recursively(&path, out)?;
        } else if path.is_file() {
            out.push(path);
        }
    }
    Ok(())
}

impl Database {
    pub fn get_project(&self, viewer: &Actor, project_id: &str) -> Result<Project> {
        self.list_projects(viewer)?
            .into_iter()
            .find(|p| p.id == project_id)
            .ok_or_else(|| anyhow::Error::new(DbError::NotFound(format!("project '{project_id}'"))))
    }

    pub fn set_project_products_dir(
        &self,
        project_id: &str,
        products_dir: &Path,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE projects SET products_dir = ?1, updated_at = ?2 WHERE id = ?3",
            params![products_dir.display().to_string(), now_iso(), project_id],
        )?;
        Ok(())
    }

    /// Offloads heavy files (`>= threshold_bytes`, excluding `.md`/config text files) from a project's
    /// local `products_dir` to `nas_cold_root/<project_id>/`, enforcing `BLAKE3` Verify-Before-Evict.
    pub fn offload_project_media(
        &self,
        actor: &Actor,
        project_id: &str,
        nas_cold_root: &Path,
        threshold_bytes: u64,
        dry_run: bool,
    ) -> Result<OffloadReport> {
        let project = self.get_project(actor, project_id)?;
        let Some(ref dir_str) = project.products_dir else {
            bail!(DbError::Conflict(format!(
                "project '{project_id}' has no products_dir configured"
            )));
        };
        let products_dir = Path::new(dir_str);
        if !products_dir.is_dir() {
            bail!(DbError::NotFound(format!(
                "products_dir '{}' does not exist",
                products_dir.display()
            )));
        }

        let mut all_files = Vec::new();
        walk_files_recursively(products_dir, &mut all_files)?;

        let manifest_path = products_dir.join(COLD_MANIFEST_FILENAME);
        let mut existing_entries: Vec<ColdFileEntry> = if manifest_path.is_file() {
            let raw = fs::read_to_string(&manifest_path)?;
            serde_json::from_str::<ColdManifest>(&raw)
                .map(|m| m.entries)
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        let mut report = OffloadReport {
            project_id: project_id.to_string(),
            dry_run,
            ..OffloadReport::default()
        };

        for file_path in all_files {
            if file_path == manifest_path {
                continue;
            }
            let meta = fs::metadata(&file_path)?;
            let sz = meta.len();
            if should_always_keep_local(&file_path, sz, threshold_bytes) {
                report.files_kept_local += 1;
                continue;
            }

            let rel = file_path
                .strip_prefix(products_dir)?
                .to_string_lossy()
                .replace('\\', "/");

            if dry_run {
                report.files_offloaded += 1;
                report.bytes_reclaimed += sz;
                continue;
            }

            let (local_hash, local_size) = stream_blake3_and_size(&file_path)?;
            let nas_dest = nas_cold_root.join(project_id).join(&rel);

            // Step 1 & 2: Copy and cryptographically verify destination on NAS BEFORE touching local file!
            atomic_copy_and_verify(&file_path, &nas_dest, &local_hash, local_size)?;

            // Step 3: Record in manifest on disk BEFORE removing local heavy blob!
            existing_entries.retain(|e| e.relative_path != rel);
            existing_entries.push(ColdFileEntry {
                relative_path: rel,
                size_bytes: local_size,
                blake3_hash: local_hash,
                nas_path: nas_dest.display().to_string(),
            });

            let manifest = ColdManifest {
                project_id: project_id.to_string(),
                offloaded_at: now_iso(),
                entries: existing_entries.clone(),
            };
            let manifest_tmp = products_dir.join(".koherent-cold.json.tmp");
            fs::write(&manifest_tmp, serde_json::to_string_pretty(&manifest)?)?;
            fs::rename(&manifest_tmp, &manifest_path)?;

            // Step 4: Only after NAS BLAKE3 verification AND manifest persistence succeed, evict local copy!
            fs::remove_file(&file_path)?;
            report.files_offloaded += 1;
            report.bytes_reclaimed += local_size;
        }

        if !dry_run && !existing_entries.is_empty() {
            self.conn.execute(
                "UPDATE projects SET storage_tier = 'cold_nas', updated_at = ?1 WHERE id = ?2",
                params![now_iso(), project_id],
            )?;
            let _ = self.record_event(
                &actor.id,
                "storage.offloaded",
                "project",
                project_id,
                serde_json::to_value(&report)?,
            )?;
        }

        Ok(report)
    }

    /// Re-hydrates all offloaded heavy media files for `project_id` from the NAS back onto local storage,
    /// verifying every `BLAKE3` hash on arrival before removing `.koherent-cold.json`.
    pub fn hydrate_project_media(
        &self,
        actor: &Actor,
        project_id: &str,
    ) -> Result<HydrateReport> {
        let project = self.get_project(actor, project_id)?;
        let Some(ref dir_str) = project.products_dir else {
            bail!(DbError::Conflict(format!(
                "project '{project_id}' has no products_dir configured"
            )));
        };
        let products_dir = Path::new(dir_str);
        let manifest_path = products_dir.join(COLD_MANIFEST_FILENAME);

        if !manifest_path.is_file() {
            self.conn.execute(
                "UPDATE projects SET storage_tier = 'hot', updated_at = ?1 WHERE id = ?2",
                params![now_iso(), project_id],
            )?;
            return Ok(HydrateReport {
                project_id: project_id.to_string(),
                files_restored: 0,
                bytes_restored: 0,
            });
        }

        let raw = fs::read_to_string(&manifest_path)?;
        let manifest: ColdManifest = serde_json::from_str(&raw)
            .context("invalid .koherent-cold.json manifest")?;

        let mut files_restored = 0usize;
        let mut bytes_restored = 0u64;

        for entry in &manifest.entries {
            let nas_src = Path::new(&entry.nas_path);
            if !nas_src.is_file() {
                bail!(
                    "cold NAS file missing at {} for project '{}'",
                    nas_src.display(),
                    project_id
                );
            }
            let local_dst = products_dir.join(&entry.relative_path);
            atomic_copy_and_verify(nas_src, &local_dst, &entry.blake3_hash, entry.size_bytes)?;
            files_restored += 1;
            bytes_restored += entry.size_bytes;
        }

        fs::remove_file(&manifest_path)?;
        self.conn.execute(
            "UPDATE projects SET storage_tier = 'hot', updated_at = ?1 WHERE id = ?2",
            params![now_iso(), project_id],
        )?;

        let report = HydrateReport {
            project_id: project_id.to_string(),
            files_restored,
            bytes_restored,
        };
        let _ = self.record_event(
            &actor.id,
            "storage.hydrated",
            "project",
            project_id,
            serde_json::to_value(&report)?,
        )?;
        Ok(report)
    }

    /// Automatically offloads closed/parked projects older than `grace_days` (default 7 days).
    pub fn sweep_inactive_project_media(
        &self,
        actor: &Actor,
        nas_cold_root: &Path,
        grace_days: i64,
        threshold_bytes: u64,
        dry_run: bool,
    ) -> Result<SweepReport> {
        let projects = self.list_projects(actor)?;
        let mut sweep = SweepReport::default();

        for proj in projects {
            let org_inactive = !self.is_org_active(proj.org_id.as_deref());
            if proj.status != Status::Closed && proj.status != Status::Parked && !org_inactive {
                continue;
            }
            if proj.products_dir.is_none() || proj.storage_tier == "cold_nas" {
                continue;
            }
            sweep.projects_checked += 1;

            let age_days = DateTime::parse_from_rfc3339(&proj.updated_at)
                .map(|dt| (Utc::now() - dt.with_timezone(&Utc)).num_days())
                .unwrap_or(grace_days + 1);

            if age_days < grace_days {
                sweep.projects_in_grace_window += 1;
                continue;
            }

            let rep = self.offload_project_media(
                actor,
                &proj.id,
                nas_cold_root,
                threshold_bytes,
                dry_run,
            )?;
            if rep.files_offloaded > 0 {
                sweep.projects_offloaded += 1;
                sweep.bytes_reclaimed += rep.bytes_reclaimed;
            }
            sweep.reports.push(rep);
        }

        Ok(sweep)
    }

    /// Runs an online, WAL-safe SQLite snapshot (`VACUUM INTO`) to `nas_backup_root/db/`,
    /// verifies its `BLAKE3` digest, and syncs changed files from `watched_dirs` (via `restic` if
    /// `KOHERENT_RESTIC_REPO` is configured, or BLAKE3-verified incremental mirror onto the NAS mount).
    pub fn run_hourly_nas_backup(
        &self,
        actor: &Actor,
        nas_backup_root: &Path,
        watched_dirs: &[PathBuf],
    ) -> Result<BackupReport> {
        self.run_nas_backup(actor, nas_backup_root, watched_dirs, DEFAULT_BACKUP_KEEP)
    }

    /// [`Self::run_hourly_nas_backup`] with an explicit retention: the newest `keep` timestamped
    /// snapshots (`koherent-YYYYMMDD-HHMMSS.db` + `.blake3`) stay, older ones are removed.
    /// `koherent-latest.db*` is never pruned. `keep == 0` disables pruning.
    ///
    /// E10a: the snapshot is first written to a local staging file (never `VACUUM INTO` straight
    /// onto a CIFS mount, where SQLite locking is unreliable) and then copied to the NAS with a
    /// BLAKE3 check. Each snapshot gets its own `.blake3` sidecar.
    pub fn run_nas_backup(
        &self,
        actor: &Actor,
        nas_backup_root: &Path,
        watched_dirs: &[PathBuf],
        keep: usize,
    ) -> Result<BackupReport> {
        let db_dir = nas_backup_root.join("db");
        fs::create_dir_all(&db_dir)?;

        let stamp = Utc::now().format("%Y%m%d-%H%M%S").to_string();
        let staging_dir = self
            .snapshot_dir
            .clone()
            .unwrap_or_else(std::env::temp_dir)
            .join("backup-staging");
        fs::create_dir_all(&staging_dir)?;
        let staged = staging_dir.join(format!("koherent-{stamp}.db"));
        if staged.exists() {
            fs::remove_file(&staged)?;
        }
        let escaped = staged.display().to_string().replace('\'', "''");
        self.conn
            .execute_batch(&format!("VACUUM INTO '{escaped}';"))
            .with_context(|| format!("SQLite VACUUM INTO failed for {}", staged.display()))?;

        let (db_blake3, db_size) = stream_blake3_and_size(&staged)?;
        let snap_path = db_dir.join(format!("koherent-{stamp}.db"));
        atomic_copy_and_verify(&staged, &snap_path, &db_blake3, db_size)?;
        fs::write(
            db_dir.join(format!("koherent-{stamp}.db.blake3")),
            format!("{db_blake3}  koherent-{stamp}.db\n"),
        )?;
        let latest_path = db_dir.join("koherent-latest.db");
        atomic_copy_and_verify(&staged, &latest_path, &db_blake3, db_size)?;
        fs::write(
            db_dir.join("koherent-latest.db.blake3"),
            format!("{db_blake3}  koherent-latest.db\n"),
        )?;
        let _ = fs::remove_file(&staged);
        if keep > 0 {
            prune_snapshots(&db_dir, keep)?;
        }

        let mut used_restic = false;
        let mut files_synced = 0usize;

        if let Ok(restic_repo) = std::env::var("KOHERENT_RESTIC_REPO")
            && !restic_repo.trim().is_empty()
        {
            let mut args = vec![
                "-r".to_string(),
                restic_repo,
                "backup".to_string(),
                latest_path.display().to_string(),
            ];
            for d in watched_dirs {
                if d.exists() {
                    args.push(d.display().to_string());
                }
            }
            let status = std::process::Command::new("restic").args(&args).status();
            if let Ok(st) = status
                && st.success()
            {
                used_restic = true;
            }
        }

        if !used_restic {
            let mirror_root = nas_backup_root.join("files");
            for dir in watched_dirs {
                if !dir.is_dir() {
                    continue;
                }
                let dir_name = dir
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("watched");
                let mut files = Vec::new();
                walk_files_recursively(dir, &mut files)?;
                for f in files {
                    let rel = f.strip_prefix(dir)?;
                    let dst = mirror_root.join(dir_name).join(rel);
                    let (h, sz) = stream_blake3_and_size(&f)?;
                    let needs_copy = if dst.is_file() {
                        stream_blake3_and_size(&dst)
                            .map(|(dh, dsz)| dh != h || dsz != sz)
                            .unwrap_or(true)
                    } else {
                        true
                    };
                    if needs_copy {
                        atomic_copy_and_verify(&f, &dst, &h, sz)?;
                        files_synced += 1;
                    }
                }
            }
        }

        let report = BackupReport {
            db_snapshot_path: snap_path.display().to_string(),
            db_blake3,
            files_synced,
            used_restic,
            timestamp: now_iso(),
        };
        let _ = self.record_event(
            &actor.id,
            "storage.backup_completed",
            "backup",
            &stamp,
            serde_json::to_value(&report)?,
        )?;
        Ok(report)
    }
}

/// `koherent-YYYYMMDD-HHMMSS.db` (and nothing else, in particular not `koherent-latest.db`).
fn is_timestamped_snapshot(name: &str) -> bool {
    let Some(stamp) = name
        .strip_prefix("koherent-")
        .and_then(|n| n.strip_suffix(".db"))
    else {
        return false;
    };
    let b = stamp.as_bytes();
    b.len() == 15
        && b[8] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| i == 8 || c.is_ascii_digit())
}

/// Keeps the newest `keep` timestamped snapshots in `db_dir`, deleting older ones and their
/// `.blake3` sidecars. Returns the names that were removed.
pub fn prune_snapshots(db_dir: &Path, keep: usize) -> Result<Vec<String>> {
    let mut names: Vec<String> = fs::read_dir(db_dir)?
        .filter_map(|e| e.ok())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| is_timestamped_snapshot(n))
        .collect();
    names.sort();
    names.reverse(); // newest first (the stamp sorts chronologically)
    let mut removed = Vec::new();
    for old in names.into_iter().skip(keep) {
        fs::remove_file(db_dir.join(&old))?;
        let _ = fs::remove_file(db_dir.join(format!("{old}.blake3")));
        removed.push(old);
    }
    Ok(removed)
}
