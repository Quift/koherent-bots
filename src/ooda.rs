use crate::db::{Database, DbError, now_iso};
use crate::models::{
    Actor, Document, EventRecord, FreshnessState, OodaFinding, OodaScanReport, Task,
};
use anyhow::{Context, Result, bail};
use chrono::{DateTime, Utc};
use rusqlite::{OptionalExtension, params};
use std::path::{Path, PathBuf};
use std::str::FromStr;

/// Prefix of the document paths the laptop stores in `documents.file_path` (normally the laptop
/// home, so a vault file reads `$KOHERENT_VAULT_DIR/Documents/...`).
pub const ENV_VAULT_DIR: &str = "KOHERENT_VAULT_DIR";
/// Root of the nightly NAS mirror of the laptop's `Documents` tree (read-only on the server).
pub const ENV_VAULT_MIRROR: &str = "KOHERENT_VAULT_MIRROR";

/// A verification computed where the file actually is (the laptop), posted to the server so it
/// never has to read a filesystem it cannot see.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentVerification {
    pub blake3_hash: String,
    pub size_bytes: i64,
    pub last_modified_at: String,
}

#[derive(Debug, Clone)]
pub struct NewDocument {
    pub id: Option<String>,
    pub project_id: Option<String>,
    pub case_id: Option<String>,
    pub title: String,
    pub file_path: String,
    pub doc_kind: String,
    pub required: bool,
    pub max_age_days: Option<i64>,
    pub default_assignee_id: String,
    pub workflow_ref: Option<String>,
}

fn hash_file(path: &Path) -> Result<Option<(String, i64, String)>> {
    if !path.exists() || !path.is_file() {
        return Ok(None);
    }
    let bytes = std::fs::read(path)
        .with_context(|| format!("failed reading document file {}", path.display()))?;
    let hash = blake3::hash(&bytes).to_hex().to_string();
    let size = i64::try_from(bytes.len()).unwrap_or(i64::MAX);
    let meta = std::fs::metadata(path)?;
    let mtime = meta
        .modified()
        .ok()
        .map(|st| DateTime::<Utc>::from(st).to_rfc3339())
        .unwrap_or_else(now_iso);
    Ok(Some((hash, size, mtime)))
}

/// Maps a laptop `file_path` onto its copy in the nightly NAS mirror.
///
/// `vault_dir` is the prefix those paths are stored with on the laptop (so a vault file is
/// `<vault_dir>/Documents/<rel>`) and `mirror_root` is the mounted mirror. The nightly rsync
/// keeps `personal/` and `professional/` at the mirror root and archives every other top-level
/// folder (`planning/`, `sync/`, …) under `_archive/vault-mirror/`.
fn mirror_target(mirror_root: &Path, vault_dir: &Path, file_path: &str) -> Option<PathBuf> {
    let rel = Path::new(file_path)
        .strip_prefix(vault_dir.join("Documents"))
        .ok()?;
    if rel.as_os_str().is_empty() {
        return None;
    }
    let mut target = mirror_root.to_path_buf();
    match rel.iter().next().and_then(|s| s.to_str()) {
        Some("personal") | Some("professional") => target.push(rel),
        _ => {
            target.push("_archive/vault-mirror");
            target.push(rel);
        }
    }
    Some(target)
}

/// The mirror copy of `file_path`, when this host is configured for the fallback.
fn nas_mirror_path(file_path: &str) -> Option<PathBuf> {
    let read_env = |key: &str| std::env::var(key).ok().filter(|v| !v.trim().is_empty());
    let mirror = read_env(ENV_VAULT_MIRROR)?;
    let vault = read_env(ENV_VAULT_DIR)?;
    mirror_target(Path::new(&mirror), Path::new(&vault), file_path)
}

impl Database {
    fn map_doc_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Document> {
        let req_i: i64 = row.get(6)?;
        let fresh_s: String = row.get(7)?;
        Ok(Document {
            id: row.get(0)?,
            project_id: row.get(1)?,
            case_id: row.get(2)?,
            title: row.get(3)?,
            file_path: row.get(4)?,
            doc_kind: row.get(5)?,
            required: req_i != 0,
            freshness_state: FreshnessState::from_str(&fresh_s).unwrap_or(FreshnessState::Missing),
            blake3_hash: row.get(8)?,
            size_bytes: row.get(9)?,
            max_age_days: row.get(10)?,
            default_assignee_id: row.get(11)?,
            workflow_ref: row.get(12)?,
            last_verified_at: row.get(13)?,
            last_modified_at: row.get(14)?,
        })
    }

    const DOC_SELECT: &'static str = "
        SELECT id, project_id, case_id, title, file_path, doc_kind, required,
               freshness_state, blake3_hash, size_bytes, max_age_days,
               default_assignee_id, workflow_ref, last_verified_at, last_modified_at
        FROM documents
    ";

    pub fn register_document(&self, actor: &Actor, input: NewDocument) -> Result<Document> {
        let id = input
            .id
            .unwrap_or_else(|| format!("doc_{}", crate::db::slugify(&input.title)));
        let project_id = self.existing_id("projects", input.project_id.as_deref())?;
        let case_id = self.existing_id("cases", input.case_id.as_deref())?;
        let ts = now_iso();

        let (state, hash, size, verified, modified) = match hash_file(Path::new(&input.file_path))?
        {
            Some((h, sz, mtime)) => (
                FreshnessState::Fresh,
                Some(h),
                Some(sz),
                Some(ts),
                Some(mtime),
            ),
            None => (FreshnessState::Missing, None, None, None, None),
        };

        self.conn.execute(
            "INSERT INTO documents (
                id, project_id, case_id, title, file_path, doc_kind, required,
                freshness_state, blake3_hash, size_bytes, max_age_days,
                default_assignee_id, workflow_ref, last_verified_at, last_modified_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
             ON CONFLICT(file_path) DO UPDATE SET
                project_id = COALESCE(excluded.project_id, documents.project_id),
                case_id = COALESCE(excluded.case_id, documents.case_id),
                title = excluded.title,
                doc_kind = excluded.doc_kind,
                required = excluded.required,
                max_age_days = COALESCE(excluded.max_age_days, documents.max_age_days),
                default_assignee_id = excluded.default_assignee_id,
                workflow_ref = COALESCE(excluded.workflow_ref, documents.workflow_ref)",
            params![
                id,
                project_id,
                case_id,
                input.title,
                input.file_path,
                input.doc_kind,
                i64::from(input.required),
                state.as_str(),
                hash,
                size,
                input.max_age_days,
                input.default_assignee_id,
                input.workflow_ref,
                verified,
                modified
            ],
        )?;

        let doc = self.get_document_by_path(&input.file_path)?;
        let _ = self.record_event(
            &actor.id,
            "document.registered",
            "document",
            &doc.id,
            serde_json::json!({ "file_path": doc.file_path, "state": doc.freshness_state }),
        )?;
        Ok(doc)
    }

    pub fn get_document(&self, doc_id: &str) -> Result<Document> {
        let sql = format!("{} WHERE id = ?1", Self::DOC_SELECT);
        self.conn
            .query_row(&sql, params![doc_id], Self::map_doc_row)
            .optional()?
            .ok_or_else(|| anyhow::Error::new(DbError::NotFound(format!("document '{doc_id}'"))))
    }

    pub fn get_document_by_path(&self, file_path: &str) -> Result<Document> {
        let sql = format!("{} WHERE file_path = ?1", Self::DOC_SELECT);
        self.conn
            .query_row(&sql, params![file_path], Self::map_doc_row)
            .optional()?
            .ok_or_else(|| {
                anyhow::Error::new(DbError::NotFound(format!("document path '{file_path}'")))
            })
    }

    pub fn list_documents(&self, project_id: Option<&str>) -> Result<Vec<Document>> {
        let mut stmt = self
            .conn
            .prepare(&format!("{} ORDER BY title ASC", Self::DOC_SELECT))?;
        let rows = stmt.query_map([], Self::map_doc_row)?;
        let mut out = Vec::new();
        for r in rows {
            let d = r?;
            if let Some(pid) = project_id
                && d.project_id.as_deref() != Some(pid)
            {
                continue;
            }
            out.push(d);
        }
        Ok(out)
    }

    /// Declares that `doc_id` depends on `upstream_doc_id` (if upstream hash changes, `doc_id` turns stale).
    pub fn add_document_dependency(&self, doc_id: &str, upstream_doc_id: &str) -> Result<()> {
        if doc_id == upstream_doc_id {
            bail!(DbError::Conflict(
                "document cannot depend on itself".to_string()
            ));
        }
        let _ = self.get_document(doc_id)?;
        let upstream = self.get_document(upstream_doc_id)?;
        self.conn.execute(
            "INSERT INTO document_deps (doc_id, upstream_doc_id, recorded_upstream_hash)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(doc_id, upstream_doc_id) DO UPDATE SET
                recorded_upstream_hash = excluded.recorded_upstream_hash",
            params![doc_id, upstream_doc_id, upstream.blake3_hash],
        )?;
        Ok(())
    }

    /// Marks `doc_id` fresh from its current file contents and snapshots all upstream BLAKE3 hashes,
    /// closing any open OODA tasks generated for this document.
    ///
    /// With `KOHERENT_VAULT_DIR`/`KOHERENT_VAULT_MIRROR` set, a vault path is hashed from the
    /// nightly NAS mirror instead of the (usually invisible) laptop path.
    pub fn verify_document(&self, actor: &Actor, doc_id: &str) -> Result<(Document, EventRecord)> {
        let doc = self.get_document(doc_id)?;
        let (probe, mirrored) = match nas_mirror_path(&doc.file_path) {
            Some(mirror_copy) => (mirror_copy, true),
            None => (PathBuf::from(&doc.file_path), false),
        };
        let Some((hash, size, mtime)) = hash_file(&probe)? else {
            if mirrored {
                bail!(DbError::Conflict(
                    "file is not in the NAS mirror yet".to_string()
                ));
            }
            bail!(DbError::Conflict(format!(
                "cannot verify missing file '{}'",
                doc.file_path
            )));
        };
        self.apply_verification(actor, doc_id, hash, size, mtime)
    }

    /// Marks `doc_id` fresh with a hash/size/mtime computed by the caller (the laptop that can
    /// read the file). No file-system access on this host.
    pub fn verify_document_with_payload(
        &self,
        actor: &Actor,
        doc_id: &str,
        posted: DocumentVerification,
    ) -> Result<(Document, EventRecord)> {
        self.apply_verification(
            actor,
            doc_id,
            posted.blake3_hash,
            posted.size_bytes,
            posted.last_modified_at,
        )
    }

    fn apply_verification(
        &self,
        actor: &Actor,
        doc_id: &str,
        hash: String,
        size: i64,
        mtime: String,
    ) -> Result<(Document, EventRecord)> {
        // The row must exist before anything is written (a bad id is a 404, not a silent no-op).
        self.get_document(doc_id)?;
        let ts = now_iso();
        self.conn.execute(
            "UPDATE documents
             SET freshness_state = 'fresh',
                 blake3_hash = ?1,
                 size_bytes = ?2,
                 last_verified_at = ?3,
                 last_modified_at = ?4
             WHERE id = ?5",
            params![hash, size, ts, mtime, doc_id],
        )?;

        // Snapshot current upstream hashes so upstream alignment is recorded.
        self.conn.execute(
            "UPDATE document_deps
             SET recorded_upstream_hash = (
                 SELECT u.blake3_hash FROM documents u WHERE u.id = document_deps.upstream_doc_id
             )
             WHERE doc_id = ?1",
            params![doc_id],
        )?;

        // Auto-complete any open OODA checklist item AND native Hermes 1.0 kanban card for this document.
        self.conn.execute(
            "UPDATE case_checklists
             SET done = 1, completed_at = ?1, updated_at = ?1
             WHERE ooda_doc_id = ?2 AND done = 0",
            params![ts, doc_id],
        )?;
        if self.has_hermes_tables() {
            self.conn.execute(
                "UPDATE tasks
                 SET status = 'done', completed_at = ?1, result = 'BLAKE3 verified fresh'
                 WHERE ooda_doc_id = ?2 AND status NOT IN ('done', 'cancelled', 'archived')",
                params![Utc::now().timestamp(), doc_id],
            )?;
        }

        let updated = self.get_document(doc_id)?;
        let ev = self.record_event(
            &actor.id,
            "document.verified",
            "document",
            doc_id,
            serde_json::json!({ "file_path": updated.file_path, "blake3": updated.blake3_hash }),
        )?;
        Ok((updated, ev))
    }

    fn resolve_doc_org_id(&self, doc: &Document) -> Option<String> {
        let direct: Option<String> = self
            .conn
            .query_row(
                "SELECT org_id FROM documents WHERE id = ?1",
                params![doc.id],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten()
            .flatten();
        if direct.is_some() {
            return direct;
        }
        if let Some(ref pid) = doc.project_id {
            return self
                .conn
                .query_row(
                    "SELECT org_id FROM projects WHERE id = ?1",
                    params![pid],
                    |r| r.get(0),
                )
                .optional()
                .ok()
                .flatten()
                .flatten();
        }
        None
    }

    /// Runs the OODA Document Loop (Observe disk hashes -> Orient dependencies/age -> Decide & emit tasks).
    /// Automatically skips documents belonging to `status: inactive` organizations (0 tokens / 0 disk I/O).
    pub fn scan_documents(&self, actor: &Actor) -> Result<(OodaScanReport, Option<EventRecord>)> {
        let initial_docs: Vec<Document> = self
            .list_documents(None)?
            .into_iter()
            .filter(|d| self.is_org_active(self.resolve_doc_org_id(d).as_deref()))
            .collect();
        let ts = now_iso();

        // Pass 1: Observe current disk hashes & file sizes.
        for doc in &initial_docs {
            match hash_file(Path::new(&doc.file_path))? {
                Some((hash, size, mtime)) => {
                    self.conn.execute(
                        "UPDATE documents
                         SET blake3_hash = ?1,
                             size_bytes = ?2,
                             last_modified_at = ?3
                         WHERE id = ?4",
                        params![hash, size, mtime, doc.id],
                    )?;
                }
                None => {
                    self.conn.execute(
                        "UPDATE documents
                         SET blake3_hash = NULL,
                             size_bytes = NULL,
                             freshness_state = 'missing'
                         WHERE id = ?1",
                        params![doc.id],
                    )?;
                }
            }
        }

        // Pass 2: Orient & Decide (check missing, upstream BLAKE3 drift, and max_age_days).
        let docs: Vec<Document> = self
            .list_documents(None)?
            .into_iter()
            .filter(|d| self.is_org_active(self.resolve_doc_org_id(d).as_deref()))
            .collect();
        let mut findings = Vec::new();
        let mut fresh_count = 0usize;
        let mut stale_count = 0usize;
        let mut missing_count = 0usize;
        let mut tasks_created_or_open = 0usize;

        for doc in &docs {
            let mut target_state = FreshnessState::Fresh;
            let mut issue_reason: Option<String> = None;

            if doc.blake3_hash.is_none() {
                if doc.required {
                    target_state = FreshnessState::Missing;
                    issue_reason = Some(format!(
                        "Required document '{}' is missing at {}",
                        doc.title, doc.file_path
                    ));
                }
            } else {
                // Check upstream dependencies.
                let mut stmt = self.conn.prepare(
                    "SELECT d.upstream_doc_id, d.recorded_upstream_hash, u.title, u.blake3_hash
                     FROM document_deps d
                     JOIN documents u ON u.id = d.upstream_doc_id
                     WHERE d.doc_id = ?1",
                )?;
                let deps = stmt.query_map(params![doc.id], |row| {
                    let up_id: String = row.get(0)?;
                    let rec_hash: Option<String> = row.get(1)?;
                    let up_title: String = row.get(2)?;
                    let up_hash: Option<String> = row.get(3)?;
                    Ok((up_id, rec_hash, up_title, up_hash))
                })?;

                for dep in deps {
                    let (_up_id, rec_hash, up_title, up_hash) = dep?;
                    match (rec_hash, up_hash) {
                        (_, None) => {
                            target_state = FreshnessState::Stale;
                            issue_reason = Some(format!(
                                "Upstream dependency '{}' is missing on disk",
                                up_title
                            ));
                            break;
                        }
                        (None, Some(_)) => {
                            target_state = FreshnessState::Stale;
                            issue_reason = Some(format!(
                                "Document has never been verified against upstream '{}'",
                                up_title
                            ));
                            break;
                        }
                        (Some(rec), Some(curr)) if rec != curr => {
                            target_state = FreshnessState::Stale;
                            issue_reason = Some(format!(
                                "Upstream document '{}' changed (BLAKE3 {} -> {})",
                                up_title,
                                &rec[..8.min(rec.len())],
                                &curr[..8.min(curr.len())]
                            ));
                            break;
                        }
                        _ => {}
                    }
                }

                // Check max_age_days if still fresh.
                if target_state == FreshnessState::Fresh
                    && let Some(max_days) = doc.max_age_days
                {
                    let expired = match doc.last_verified_at.as_deref() {
                        None => true,
                        Some(v_str) => DateTime::parse_from_rfc3339(v_str)
                            .map(|dt| (Utc::now() - dt.with_timezone(&Utc)).num_days() > max_days)
                            .unwrap_or(false),
                    };
                    if expired {
                        target_state = FreshnessState::Stale;
                        issue_reason = Some(format!(
                            "Document '{}' exceeds freshness window ({max_days} days)",
                            doc.title
                        ));
                    }
                }
            }

            self.conn.execute(
                "UPDATE documents
                 SET freshness_state = ?1,
                     last_verified_at = CASE
                         WHEN ?1 = 'fresh' AND last_verified_at IS NULL THEN ?2
                         ELSE last_verified_at
                     END
                 WHERE id = ?3",
                params![target_state.as_str(), ts, doc.id],
            )?;

            match target_state {
                FreshnessState::Fresh => {
                    fresh_count += 1;
                    // Close any previously open missing-file OODA checklist item & Hermes card if no drift remains.
                    self.conn.execute(
                        "UPDATE case_checklists SET done = 1, completed_at = ?1, updated_at = ?1
                         WHERE ooda_doc_id = ?2 AND done = 0",
                        params![ts, doc.id],
                    )?;
                    if self.has_hermes_tables() {
                        self.conn.execute(
                            "UPDATE tasks SET status = 'done', completed_at = ?1
                             WHERE ooda_doc_id = ?2 AND status NOT IN ('done', 'cancelled', 'archived')",
                            params![Utc::now().timestamp(), doc.id],
                        )?;
                    }
                }
                FreshnessState::Missing | FreshnessState::Stale => {
                    if target_state == FreshnessState::Missing {
                        missing_count += 1;
                    } else {
                        stale_count += 1;
                    }
                    let reason = issue_reason.unwrap_or_else(|| "OODA drift detected".to_string());
                    let task_id = self.ensure_ooda_task(doc, target_state, &reason)?;
                    tasks_created_or_open += 1;
                    findings.push(OodaFinding {
                        doc_id: doc.id.clone(),
                        title: doc.title.clone(),
                        file_path: doc.file_path.clone(),
                        state: target_state,
                        reason,
                        generated_task_id: Some(task_id),
                        assignee_id: doc.default_assignee_id.clone(),
                    });
                }
            }
        }

        let report = OodaScanReport {
            scanned_total: docs.len(),
            fresh_count,
            stale_count,
            missing_count,
            tasks_created_or_open,
            findings,
        };

        let ev = if report.stale_count > 0 || report.missing_count > 0 {
            Some(self.record_event(
                &actor.id,
                "ooda.issues_detected",
                "ooda",
                "scan",
                serde_json::json!({
                    "stale": report.stale_count,
                    "missing": report.missing_count,
                    "tasks": report.tasks_created_or_open
                }),
            )?)
        } else {
            None
        };

        let _ = self.write_bar_snapshots();
        Ok((report, ev))
    }

    fn ensure_ooda_task(
        &self,
        doc: &Document,
        state: FreshnessState,
        reason: &str,
    ) -> Result<String> {
        let existing_open: Option<String> = self
            .conn
            .query_row(
                "SELECT id FROM case_checklists WHERE ooda_doc_id = ?1 AND done = 0 LIMIT 1",
                params![doc.id],
                |r| r.get(0),
            )
            .optional()?;

        let action_verb = if state == FreshnessState::Missing {
            "Create missing document"
        } else {
            "Refresh stale document"
        };
        let title = format!("[OODA] {action_verb}: {} ({reason})", doc.title);
        let ts = now_iso();
        let org_id = self.resolve_doc_org_id(doc);
        let hermes_persona = if doc.default_assignee_id == "hermes" {
            if doc.doc_kind == "spec"
                || doc.file_path.ends_with(".rs")
                || doc.file_path.ends_with(".qml")
            {
                "builder"
            } else {
                "writer"
            }
        } else {
            doc.default_assignee_id.as_str()
        };

        // Ensure a corresponding native Hermes 1.0 refresh card exists in `tasks` inside the unified koherent.db!
        // E10c: a server database has no Hermes tables (cards live in each laptop's kanban.db);
        // the Koherent checklist item below is still created, only the card is skipped.
        let has_cards = self.has_hermes_tables();
        let idem_key = format!("ooda:{}", doc.id);
        let existing_hermes: Option<String> = if has_cards {
            self.conn
                .query_row(
                    "SELECT id FROM tasks WHERE idempotency_key = ?1 AND status NOT IN ('done', 'cancelled', 'archived') LIMIT 1",
                    params![idem_key],
                    |r| r.get(0),
                )
                .optional()?
        } else {
            None
        };
        let is_git_doc = Path::new(&doc.file_path)
            .ancestors()
            .any(|a| a.join(".git").exists());
        let gate_line = if is_git_doc {
            "Gate: required"
        } else {
            "Gate: none"
        };
        let card_body = format!(
            "Reviews: critic\n{gate_line}\nOODA Document ID: `{}`\nFile Path: `{}`\nReason: {}\n\nAfter updating the file on disk, run `koherent --actor hermes doc verify {}`.",
            doc.id, doc.file_path, reason, doc.id
        );
        if !has_cards {
            // no kanban table on this host
        } else if let Some(hid) = existing_hermes {
            let _ = self.conn.execute(
                "UPDATE tasks SET title = ?1, body = ?2, assignee = ?3 WHERE id = ?4",
                params![title, card_body, hermes_persona, hid],
            );
        } else {
            let hid = format!("t_ooda_{}", doc.id.chars().take(18).collect::<String>());
            let _ = self.conn.execute(
                "INSERT OR REPLACE INTO tasks (
                    id, title, body, assignee, status, priority, created_by, created_at,
                    workspace_kind, project_id, tenant, idempotency_key, skills, goal_mode,
                    case_id, ooda_doc_id
                 ) VALUES (?1, ?2, ?3, ?4, 'ready', 20, 'system', ?5, 'scratch', ?6, ?7, ?8, '[\"koherent\"]', 1, ?9, ?10)",
                params![
                    hid,
                    title,
                    card_body,
                    hermes_persona,
                    Utc::now().timestamp(),
                    doc.project_id,
                    org_id,
                    idem_key,
                    doc.case_id,
                    doc.id
                ],
            );
        }

        if let Some(tid) = existing_open {
            self.conn.execute(
                "UPDATE case_checklists SET title = ?1, assignee_id = ?2, updated_at = ?3 WHERE id = ?4",
                params![title, doc.default_assignee_id, ts, tid],
            )?;
            return Ok(tid);
        }

        let task_id = format!(
            "ooda_{}_{}",
            doc.id,
            Utc::now().timestamp_millis() % 1_000_000
        );
        let task = Task {
            id: task_id.clone(),
            case_id: doc.case_id.clone(),
            project_id: doc.project_id.clone(),
            title,
            done: false,
            assignee_id: doc.default_assignee_id.clone(),
            is_now: false,
            planned_start: None,
            planned_end: None,
            due_at: None,
            completed_at: None,
            sort_order: 0,
            ooda_doc_id: Some(doc.id.clone()),
            created_at: ts.clone(),
            updated_at: ts,
        };
        self.upsert_task(&task)?;
        Ok(task_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mirror_target_follows_the_backup_layout() {
        let mirror = Path::new("/mnt/nas/Documents");
        let vault = Path::new("/home/pierre-emil");
        let map = |p: &str| mirror_target(mirror, vault, p);

        assert_eq!(
            map("/home/pierre-emil/Documents/personal/journals/dag.md"),
            Some(PathBuf::from("/mnt/nas/Documents/personal/journals/dag.md"))
        );
        assert_eq!(
            map("/home/pierre-emil/Documents/professional/acme/brief.md"),
            Some(PathBuf::from(
                "/mnt/nas/Documents/professional/acme/brief.md"
            ))
        );
        assert_eq!(
            map("/home/pierre-emil/Documents/planning/contracts/records/elavtal-vattenfall.md"),
            Some(PathBuf::from(
                "/mnt/nas/Documents/_archive/vault-mirror/planning/contracts/records/elavtal-vattenfall.md"
            ))
        );
        // Source repos live under ~/src, not under Documents: not a vault path, no translation.
        assert_eq!(map("/home/pierre-emil/src/koherent/README.md"), None);
        // The Documents root itself has no mirror copy.
        assert_eq!(map("/home/pierre-emil/Documents"), None);
    }

    #[test]
    fn posted_verification_writes_without_reading_the_file() {
        let tmp = tempfile::TempDir::new().unwrap();
        let db = Database::open(&tmp.path().join("koherent.db")).unwrap();
        db.ensure_actor("pierre-emil", "human", "Pierre-Emil")
            .unwrap();
        let actor = db.get_actor("pierre-emil").unwrap().unwrap();

        let absent = tmp.path().join("laptop/never-created.md");
        let doc = db
            .register_document(
                &actor,
                NewDocument {
                    id: None,
                    project_id: None,
                    case_id: None,
                    title: "Bara pa datorn".to_string(),
                    file_path: absent.to_string_lossy().to_string(),
                    doc_kind: "deliverable".to_string(),
                    required: true,
                    max_age_days: None,
                    default_assignee_id: "hermes".to_string(),
                    workflow_ref: None,
                },
            )
            .unwrap();
        assert_eq!(doc.freshness_state, FreshnessState::Missing);
        assert!(!absent.exists());

        let hash = "c".repeat(64);
        let (verified, _) = db
            .verify_document_with_payload(
                &actor,
                &doc.id,
                DocumentVerification {
                    blake3_hash: hash.clone(),
                    size_bytes: 42,
                    last_modified_at: "2026-12-20T09:00:00Z".to_string(),
                },
            )
            .unwrap();
        assert_eq!(verified.freshness_state, FreshnessState::Fresh);
        assert_eq!(verified.blake3_hash.as_deref(), Some(hash.as_str()));
        assert_eq!(verified.size_bytes, Some(42));
        assert_eq!(
            verified.last_modified_at.as_deref(),
            Some("2026-12-20T09:00:00Z")
        );
        assert!(verified.last_verified_at.is_some());
        assert!(!absent.exists(), "the posted path must never be read");
    }
}
