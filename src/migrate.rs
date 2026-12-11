use crate::db::{Database, now_iso, slugify};
use crate::models::{Actor, OrgRecord};
use crate::orgs::format_org_yaml;
use crate::storage::stream_blake3_and_size;
use crate::vault::import_vault;
use anyhow::{Context, Result, bail};
use chrono::Utc;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CutoverAction {
    pub kind: String,
    pub src: String,
    pub dst: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CutoverReport {
    pub dry_run: bool,
    pub vault_dir: String,
    pub archive_dir: String,
    pub backup_archive_path: Option<String>,
    pub backup_blake3: Option<String>,
    pub cases_imported: usize,
    pub files_moved: usize,
    pub docs_relinked: usize,
    pub planning_retired: bool,
    pub actions: Vec<CutoverAction>,
}

pub fn default_archive_dir() -> PathBuf {
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .unwrap_or_else(|| PathBuf::from("/home/pierre-emil/.local/share"));
    base.join("koherent/archive-pre-cutover")
}

/// Strips the legacy `<!-- ACTIVE-CASES:START --> ... <!-- ACTIVE-CASES:END -->` block
/// from operator profile markdown during cutover so task state lives strictly in `koherent.db`.
pub fn strip_active_cases_block(raw: &str) -> String {
    let start_marker = "<!-- ACTIVE-CASES:START -->";
    let end_marker = "<!-- ACTIVE-CASES:END -->";
    if let Some(s_idx) = raw.find(start_marker)
        && let Some(rel_e) = raw[s_idx..].find(end_marker)
    {
        let e_idx = s_idx + rel_e + end_marker.len();
        let before = raw[..s_idx].trim_end();
        let after = raw[e_idx..].trim_start();
        return format!(
            "{before}\n\n> *Active cases, tasks, and Focus live in `koherent.db` (`koherent summary` / Omarchy `Tasks` panel).*\n\n{after}\n"
        );
    }
    raw.to_string()
}

fn route_pillar_org(stem: &str) -> (&'static str, String) {
    let lower = stem.to_lowercase();
    if lower.starts_with("pierre-emil")
        || lower.starts_with("p1-")
        || lower.starts_with("p2-")
        || lower.starts_with("p3-")
        || lower.starts_with("p4-")
        || lower.starts_with("p5-")
        || lower.starts_with("p6-")
        || lower.starts_with("p7-")
        || lower.starts_with("p8-")
        || lower.starts_with("p9-")
    {
        return ("personal", "pierre-emil".to_string());
    }
    if lower.starts_with("solveig") {
        return ("personal", "solveig".to_string());
    }
    if lower.starts_with("famille") || lower.starts_with("family") {
        return ("personal", "famille".to_string());
    }
    if lower.starts_with("merlinstruction") {
        return ("professional", "merlinstruction".to_string());
    }
    if lower.starts_with("koherent") || lower == "f0-coherent-work" {
        return ("professional", "koherent".to_string());
    }
    // Client pillar pattern: `<client>-f1-...`
    if let Some((prefix, _)) = lower.split_once("-f") {
        let slug = slugify(prefix);
        if !slug.is_empty() {
            return ("professional", slug);
        }
    }
    ("professional", "koherent".to_string())
}

fn move_path_safely(src: &Path, dst: &Path) -> Result<()> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    if fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    // Cross-filesystem fallback: recursive copy then remove
    if src.is_dir() {
        copy_dir_recursive(src, dst)?;
        fs::remove_dir_all(src)?;
    } else {
        fs::copy(src, dst)?;
        fs::remove_file(src)?;
    }
    Ok(())
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let s = entry.path();
        let d = dst.join(entry.file_name());
        if s.is_dir() {
            copy_dir_recursive(&s, &d)?;
        } else {
            fs::copy(&s, &d)?;
        }
    }
    Ok(())
}

fn ensure_org_manifest(
    db: &Database,
    vault_dir: &Path,
    bucket: &str,
    org_id: &str,
    dry_run: bool,
) -> Result<()> {
    let org_root = vault_dir.join(bucket).join(org_id);
    let kind = match (bucket, org_id) {
        ("personal", "famille") => "household",
        ("personal", _) => "individual",
        ("professional", "merlinstruction" | "koherent") => "internal",
        _ => "client",
    };
    let members = match org_id {
        "solveig" => vec!["solveig".to_string()],
        "famille" | "merlinstruction" => vec!["pierre-emil".to_string(), "solveig".to_string()],
        _ => vec!["pierre-emil".to_string()],
    };
    let org = OrgRecord {
        id: org_id.to_string(),
        bucket: bucket.to_string(),
        kind: kind.to_string(),
        status: "active".to_string(),
        members,
        parent_org_id: (kind == "client").then(|| "koherent".to_string()),
        root_dir: Some(org_root.display().to_string()),
        updated_at: now_iso(),
    };
    if !dry_run {
        fs::create_dir_all(&org_root)?;
        let yaml_path = org_root.join("org.yaml");
        if !yaml_path.exists() {
            fs::write(&yaml_path, format_org_yaml(&org))?;
        }
        db.upsert_org(&org)?;
    }
    Ok(())
}

impl Database {
    /// Executes (or dry-runs) the Section 6.2 One-Time Vault Cutover Migration:
    /// 1. Pre-flight tar.gz backup with BLAKE3 digest in `archive_dir`.
    /// 2. Full `import_vault` into unified `koherent.db`.
    /// 3. Reorganizes `planning/pillars/`, `people/`, `journaling/`, `products/`, `planning/contracts/records/`,
    ///    `knowledge/`, and `ai/` into the clean Two-Bucket anatomy (`personal/` + `professional/` + `library/` + `_system/`).
    /// 4. Relinks `documents.file_path`, `projects.products_dir`/`vault_dir`, and `pillars.wiki_path` in `koherent.db`.
    /// 5. Retires `planning/` + obsolete scripts to `archive_dir`.
    pub fn migrate_vault_cutover(
        &self,
        actor: &Actor,
        vault_dir: &Path,
        archive_dir: &Path,
        dry_run: bool,
    ) -> Result<CutoverReport> {
        if !vault_dir.is_dir() {
            bail!("vault directory does not exist: {}", vault_dir.display());
        }
        let stamp = Utc::now().format("%Y%m%dT%H%M%SZ").to_string();
        let mut rep = CutoverReport {
            dry_run,
            vault_dir: vault_dir.display().to_string(),
            archive_dir: archive_dir.display().to_string(),
            ..CutoverReport::default()
        };

        // 1. Pre-flight backup BEFORE touching a single file!
        let backup_tar = archive_dir.join(format!("vault-backup-{stamp}.tar.gz"));
        if !dry_run {
            fs::create_dir_all(archive_dir)?;
            let parent = vault_dir.parent().unwrap_or_else(|| Path::new("/"));
            let leaf = vault_dir
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("vault");
            let status = Command::new("tar")
                .args([
                    "-czf",
                    &backup_tar.display().to_string(),
                    "-C",
                    &parent.display().to_string(),
                    leaf,
                ])
                .status()
                .context("failed spawning tar for pre-flight Vault backup")?;
            if !status.success() {
                bail!(
                    "pre-flight tar backup failed with status {status}; aborting cutover before touching any file"
                );
            }
            let (hash, _) = stream_blake3_and_size(&backup_tar)?;
            rep.backup_archive_path = Some(backup_tar.display().to_string());
            rep.backup_blake3 = Some(hash);
        } else {
            rep.backup_archive_path = Some(backup_tar.display().to_string());
        }

        // 2. Import all existing TMS state into `koherent.db` first!
        if !dry_run {
            let stats = import_vault(self, vault_dir)?;
            rep.cases_imported = stats.cases_imported;
        }

        // 3a. Extract timeless Vision/Roots prose from `planning/pillars/*.md`
        let pillars_src = vault_dir.join("planning/pillars");
        if pillars_src.is_dir() {
            let mut entries: Vec<PathBuf> = fs::read_dir(&pillars_src)?
                .filter_map(|e| e.ok().map(|de| de.path()))
                .filter(|p| p.is_file() && p.extension().and_then(|s| s.to_str()) == Some("md"))
                .collect();
            entries.sort();
            for src in entries {
                let Some(stem) = src.file_stem().and_then(|s| s.to_str()) else {
                    continue;
                };
                let (bucket, org_id) = route_pillar_org(stem);
                let dst = vault_dir
                    .join(bucket)
                    .join(&org_id)
                    .join("pillars")
                    .join(src.file_name().unwrap());
                ensure_org_manifest(self, vault_dir, bucket, &org_id, dry_run)?;
                rep.actions.push(CutoverAction {
                    kind: "pillar".to_string(),
                    src: src.display().to_string(),
                    dst: dst.display().to_string(),
                });
                if !dry_run {
                    move_path_safely(&src, &dst)?;
                    let _ = self.conn.execute(
                        "UPDATE pillars SET wiki_path = ?1, vault_path = ?1, org_id = ?2 WHERE id = ?3",
                        params![dst.display().to_string(), org_id, stem],
                    );
                }
                rep.files_moved += 1;
            }
        }

        // 3b. Reorganize `people/*.md` (operators -> personal/<user>/profile.md, contacts -> org/people/)
        let people_src = vault_dir.join("people");
        if people_src.is_dir() {
            let mut entries: Vec<PathBuf> = fs::read_dir(&people_src)?
                .filter_map(|e| e.ok().map(|de| de.path()))
                .filter(|p| p.is_file() && p.extension().and_then(|s| s.to_str()) == Some("md"))
                .collect();
            entries.sort();
            for src in entries {
                let Some(fname) = src.file_name().and_then(|s| s.to_str()) else {
                    continue;
                };
                let lower = fname.to_lowercase();
                let (bucket, org_id, dst, strip_active) = if lower == "pierre-emil.md" {
                    (
                        "personal",
                        "pierre-emil",
                        vault_dir.join("personal/pierre-emil/profile.md"),
                        true,
                    )
                } else if lower == "pierre-emil-cv.md" {
                    (
                        "personal",
                        "pierre-emil",
                        vault_dir.join("personal/pierre-emil/cv.md"),
                        false,
                    )
                } else if lower == "solveig.md" {
                    (
                        "personal",
                        "solveig",
                        vault_dir.join("personal/solveig/profile.md"),
                        true,
                    )
                } else if lower.contains("loup")
                    || lower.contains("maelle")
                    || lower.contains("etienne")
                    || lower.contains("sif")
                {
                    (
                        "personal",
                        "famille",
                        vault_dir.join("personal/famille/people").join(fname),
                        false,
                    )
                } else {
                    (
                        "professional",
                        "koherent",
                        vault_dir.join("professional/koherent/people").join(fname),
                        false,
                    )
                };
                ensure_org_manifest(self, vault_dir, bucket, org_id, dry_run)?;
                rep.actions.push(CutoverAction {
                    kind: if strip_active {
                        "profile_strip_active_cases"
                    } else {
                        "person"
                    }
                    .to_string(),
                    src: src.display().to_string(),
                    dst: dst.display().to_string(),
                });
                if !dry_run {
                    if strip_active {
                        let raw = fs::read_to_string(&src)?;
                        let cleaned = strip_active_cases_block(&raw);
                        if let Some(p) = dst.parent() {
                            fs::create_dir_all(p)?;
                        }
                        fs::write(&dst, cleaned)?;
                        fs::remove_file(&src)?;
                    } else {
                        move_path_safely(&src, &dst)?;
                    }
                }
                rep.files_moved += 1;
            }
        }

        // 3c. Move `journaling/` entries into `personal/{pierre-emil,solveig}/journal/`
        let journal_src = vault_dir.join("journaling");
        if journal_src.is_dir() {
            for entry in fs::read_dir(&journal_src)? {
                let entry = entry?;
                let src = entry.path();
                let name = entry.file_name();
                let lower = name.to_string_lossy().to_lowercase();
                let owner = if lower.contains("solveig") {
                    "solveig"
                } else {
                    "pierre-emil"
                };
                let dst = vault_dir
                    .join("personal")
                    .join(owner)
                    .join("journal")
                    .join(&name);
                ensure_org_manifest(self, vault_dir, "personal", owner, dry_run)?;
                rep.actions.push(CutoverAction {
                    kind: "journal".to_string(),
                    src: src.display().to_string(),
                    dst: dst.display().to_string(),
                });
                if !dry_run {
                    move_path_safely(&src, &dst)?;
                }
                rep.files_moved += 1;
            }
        }

        // 3d. Move `products/<org>/*` -> `{personal,professional}/<org>/deliverables/` & relink DB paths!
        let products_src = vault_dir.join("products");
        if products_src.is_dir() {
            let mut org_entries: Vec<PathBuf> = fs::read_dir(&products_src)?
                .filter_map(|e| e.ok().map(|de| de.path()))
                .filter(|p| p.is_dir())
                .collect();
            org_entries.sort();
            for org_dir in org_entries {
                let Some(raw_org) = org_dir.file_name().and_then(|s| s.to_str()) else {
                    continue;
                };
                let org_slug = slugify(raw_org);
                let bucket = if org_slug == "famille"
                    || org_slug == "pierre-emil"
                    || org_slug == "solveig"
                {
                    "personal"
                } else {
                    "professional"
                };
                let dst = vault_dir.join(bucket).join(&org_slug).join("deliverables");
                ensure_org_manifest(self, vault_dir, bucket, &org_slug, dry_run)?;
                rep.actions.push(CutoverAction {
                    kind: "deliverables".to_string(),
                    src: org_dir.display().to_string(),
                    dst: dst.display().to_string(),
                });
                if !dry_run {
                    move_path_safely(&org_dir, &dst)?;
                    let old_prefix = org_dir.display().to_string();
                    let new_prefix = dst.display().to_string();
                    // Update any tracked OODA documents whose file_path lived under `products/<org>/`
                    let doc_rows: Vec<(String, String)> = self
                        .conn
                        .prepare("SELECT id, file_path FROM documents WHERE file_path LIKE ?1")?
                        .query_map(params![format!("{old_prefix}%")], |r| {
                            Ok((r.get(0)?, r.get(1)?))
                        })?
                        .filter_map(|r| r.ok())
                        .collect();
                    for (did, old_path) in doc_rows {
                        let new_path = old_path.replacen(&old_prefix, &new_prefix, 1);
                        self.conn.execute(
                            "UPDATE documents SET file_path = ?1, org_id = ?2 WHERE id = ?3",
                            params![new_path, org_slug, did],
                        )?;
                        let _ = self.verify_document(actor, &did);
                        rep.docs_relinked += 1;
                    }
                    // Update projects.products_dir & vault_dir
                    let proj_rows: Vec<(String, String)> = self
                        .conn
                        .prepare(
                            "SELECT id, products_dir FROM projects WHERE products_dir LIKE ?1",
                        )?
                        .query_map(params![format!("{old_prefix}%")], |r| {
                            Ok((r.get(0)?, r.get(1)?))
                        })?
                        .filter_map(|r| r.ok())
                        .collect();
                    for (pid, old_pdir) in proj_rows {
                        let new_pdir = old_pdir.replacen(&old_prefix, &new_prefix, 1);
                        let org_vdir = vault_dir.join(bucket).join(&org_slug).display().to_string();
                        self.conn.execute(
                            "UPDATE projects SET products_dir = ?1, vault_dir = ?2, org_id = ?3 WHERE id = ?4",
                            params![new_pdir, org_vdir, org_slug, pid],
                        )?;
                    }
                }
                rep.files_moved += 1;
            }
        }

        // 3e. Move `planning/contracts/records/*` -> `professional/koherent/records/`
        let records_src = vault_dir.join("planning/contracts/records");
        if records_src.is_dir() {
            let dst = vault_dir.join("professional/koherent/records");
            ensure_org_manifest(self, vault_dir, "professional", "koherent", dry_run)?;
            rep.actions.push(CutoverAction {
                kind: "records".to_string(),
                src: records_src.display().to_string(),
                dst: dst.display().to_string(),
            });
            if !dry_run {
                move_path_safely(&records_src, &dst)?;
            }
            rep.files_moved += 1;
        }

        // 3f. Move universal `knowledge/` -> `library/`
        let knowledge_src = vault_dir.join("knowledge");
        if knowledge_src.is_dir() {
            let dst = vault_dir.join("library");
            rep.actions.push(CutoverAction {
                kind: "library".to_string(),
                src: knowledge_src.display().to_string(),
                dst: dst.display().to_string(),
            });
            if !dry_run {
                move_path_safely(&knowledge_src, &dst)?;
            }
            rep.files_moved += 1;
        }

        // 3g. Move `ai/` -> `_system/` (and retire obsolete TMS scripts)
        let ai_src = vault_dir.join("ai");
        if ai_src.is_dir() {
            let dst = vault_dir.join("_system");
            rep.actions.push(CutoverAction {
                kind: "system".to_string(),
                src: ai_src.display().to_string(),
                dst: dst.display().to_string(),
            });
            if !dry_run {
                move_path_safely(&ai_src, &dst)?;
                for obsolete in [
                    "scripts/generate-active-cases.py",
                    "scripts/health-check.sh",
                ] {
                    let s = dst.join(obsolete);
                    if s.is_file() {
                        let retired = archive_dir
                            .join("retired-scripts")
                            .join(s.file_name().unwrap());
                        let _ = move_path_safely(&s, &retired);
                    }
                }
            }
            rep.files_moved += 1;
        }

        // 4. Retire `planning/` out of the Obsidian Vault into `archive_dir`!
        let planning_src = vault_dir.join("planning");
        if planning_src.is_dir() {
            let retired_planning = archive_dir.join(format!("planning-retired-{stamp}"));
            rep.actions.push(CutoverAction {
                kind: "retire_planning".to_string(),
                src: planning_src.display().to_string(),
                dst: retired_planning.display().to_string(),
            });
            if !dry_run {
                move_path_safely(&planning_src, &retired_planning)?;
            }
            rep.planning_retired = true;
        }

        if !dry_run {
            let _ = self.record_event(
                &actor.id,
                "vault.cutover_completed",
                "vault",
                &vault_dir.display().to_string(),
                serde_json::to_value(&rep)?,
            )?;
        }

        Ok(rep)
    }
}
