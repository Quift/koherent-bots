use crate::db::{Database, DbError, now_iso, slugify};
use crate::models::{Actor, OrgRecord};
use crate::storage::DEFAULT_HEAVY_THRESHOLD_BYTES;
use anyhow::{Context, Result, bail};
use chrono::Utc;
use rand::RngCore;
use rand::rngs::OsRng;
use rusqlite::{OptionalExtension, params};
use std::path::Path;

pub const F_PILLARS: [(&str, &str); 9] = [
    ("F1", "Value Creation & Offer"),
    ("F2", "Market, Positioning & GEO"),
    ("F3", "Revenue, Sales & Retainers"),
    ("F4", "Delivery & Client Outcomes"),
    ("F5", "Operations & Automation"),
    ("F6", "Knowledge & IP Assets"),
    ("F7", "Systems, Tooling & Cadence"),
    ("F8", "People, Partners & Capacity"),
    ("F9", "Governance, Finance & Risk"),
];

pub fn parse_org_yaml(
    raw: &str,
    fallback_bucket: &str,
    fallback_kind: &str,
) -> (String, String, String, Vec<String>, Option<String>) {
    let mut bucket = fallback_bucket.to_string();
    let mut kind = fallback_kind.to_string();
    let mut status = "active".to_string();
    let mut members = Vec::new();
    let mut parent_org = None;

    for line in raw.lines() {
        let trimmed = line.split('#').next().unwrap_or("").trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some((k, v)) = trimmed.split_once(':') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim().trim_matches(|c| c == '"' || c == '\'');
        match key {
            "bucket" if matches!(val, "personal" | "professional") => bucket = val.to_string(),
            "kind" if matches!(val, "individual" | "household" | "internal" | "client") => {
                kind = val.to_string();
            }
            "status" if matches!(val, "active" | "inactive") => status = val.to_string(),
            "parent_org" if !val.is_empty() => parent_org = Some(val.to_string()),
            "members" => {
                let inner = val.trim_start_matches('[').trim_end_matches(']');
                members = inner
                    .split(',')
                    .map(|m| m.trim().trim_matches(|c| c == '"' || c == '\''))
                    .filter(|m| !m.is_empty())
                    .map(str::to_string)
                    .collect();
            }
            _ => {}
        }
    }
    if members.is_empty() {
        members.push("pierre-emil".to_string());
    }
    (bucket, kind, status, members, parent_org)
}

pub fn format_org_yaml(org: &OrgRecord) -> String {
    let members_str = org.members.join(", ");
    let mut out = format!(
        "bucket: {}\nkind: {}\nstatus: {}\nmembers: [{}]\n",
        org.bucket, org.kind, org.status, members_str
    );
    if let Some(ref parent) = org.parent_org_id
        && !parent.is_empty()
    {
        out.push_str(&format!("parent_org: {parent}\n"));
    }
    out
}

fn map_org_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<OrgRecord> {
    let members_raw: String = row.get(4)?;
    let members: Vec<String> =
        serde_json::from_str(&members_raw).unwrap_or_else(|_| vec!["pierre-emil".to_string()]);
    Ok(OrgRecord {
        id: row.get(0)?,
        bucket: row.get(1)?,
        kind: row.get(2)?,
        status: row.get(3)?,
        members,
        parent_org_id: row.get(5)?,
        root_dir: row.get(6)?,
        updated_at: row.get(7)?,
    })
}

impl Database {
    pub fn upsert_org(&self, org: &OrgRecord) -> Result<()> {
        if !matches!(org.bucket.as_str(), "personal" | "professional") {
            bail!(
                "invalid org bucket '{}' (expected personal|professional)",
                org.bucket
            );
        }
        if !matches!(
            org.kind.as_str(),
            "individual" | "household" | "internal" | "client"
        ) {
            bail!("invalid org kind '{}'", org.kind);
        }
        if !matches!(org.status.as_str(), "active" | "inactive") {
            bail!(
                "invalid org status '{}' (expected active|inactive)",
                org.status
            );
        }
        let parent_id = self.existing_id("orgs", org.parent_org_id.as_deref())?;
        let members_json = serde_json::to_string(&org.members)?;
        self.conn.execute(
            "INSERT INTO orgs (id, bucket, kind, status, members_json, parent_org_id, root_dir, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(id) DO UPDATE SET
                bucket = excluded.bucket,
                kind = excluded.kind,
                status = excluded.status,
                members_json = excluded.members_json,
                parent_org_id = COALESCE(excluded.parent_org_id, orgs.parent_org_id),
                root_dir = COALESCE(excluded.root_dir, orgs.root_dir),
                updated_at = excluded.updated_at",
            params![
                org.id,
                org.bucket,
                org.kind,
                org.status,
                members_json,
                parent_id,
                org.root_dir,
                org.updated_at
            ],
        )?;
        Ok(())
    }

    pub fn get_org(&self, org_id: &str) -> Result<Option<OrgRecord>> {
        self.conn
            .query_row(
                "SELECT id, bucket, kind, status, members_json, parent_org_id, root_dir, updated_at
                 FROM orgs WHERE id = ?1",
                params![org_id],
                map_org_row,
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn list_orgs(&self, viewer: &Actor) -> Result<Vec<OrgRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, bucket, kind, status, members_json, parent_org_id, root_dir, updated_at
             FROM orgs
             ORDER BY bucket ASC, CASE status WHEN 'active' THEN 0 ELSE 1 END, id ASC",
        )?;
        let rows = stmt.query_map([], map_org_row)?;
        let mut out = Vec::new();
        for r in rows {
            let org = r?;
            if viewer.kind != "human" || org.members.iter().any(|m| m == &viewer.id) {
                out.push(org);
            }
        }
        Ok(out)
    }

    pub fn is_org_active(&self, org_id: Option<&str>) -> bool {
        let Some(oid) = org_id else {
            return true;
        };
        self.get_org(oid)
            .ok()
            .flatten()
            .map(|o| o.status == "active")
            .unwrap_or(true)
    }

    /// Multi-tenant NDA & household fencing:
    /// - Agents/system can view operational records across active tenants (unless workspace-fenced by Hermes).
    /// - Human actors (`pierre-emil`, `solveig`) MUST be a member of `org_id` when `org_id` is set,
    ///   AND still obey `visibility == Private` owner/assignee isolation.
    pub fn can_view_in_org(
        &self,
        viewer: &Actor,
        owner_id: &str,
        visibility: crate::models::Visibility,
        assignee_id: Option<&str>,
        org_id: Option<&str>,
    ) -> bool {
        if viewer.kind == "human"
            && let Some(oid) = org_id
            && let Ok(Some(org)) = self.get_org(oid)
            && !org.members.iter().any(|m| m == &viewer.id)
        {
            return false;
        }
        Self::can_view(viewer, owner_id, visibility, assignee_id)
    }

    /// Flips an organization between `active` and `inactive`, enforcing all 4 automated blueprint behaviors:
    /// 1. Hermes Kanban freeze (`ready`/`triage`/`todo` -> `scheduled` hold on `inactive`; restored to `ready` on `active`).
    /// 2. Zero-token OODA & cron skip (`is_org_active` returns false).
    /// 3. Optional immediate E5 Hot/Cold media offload to Zyxel NAS (`nas_cold_dir`).
    /// 4. Persists updated `org.yaml` on disk if `root_dir` exists.
    pub fn set_org_status(
        &self,
        actor: &Actor,
        org_id: &str,
        new_status: &str,
        nas_cold_dir: Option<&Path>,
    ) -> Result<(OrgRecord, usize, usize)> {
        let normalized = new_status.trim().to_lowercase();
        if !matches!(normalized.as_str(), "active" | "inactive") {
            bail!("invalid status '{new_status}' (expected active|inactive)");
        }
        let mut org = self
            .get_org(org_id)?
            .ok_or_else(|| DbError::NotFound(format!("org '{org_id}'")))?;
        org.status = normalized.clone();
        org.updated_at = now_iso();
        self.upsert_org(&org)?;

        if let Some(ref rdir) = org.root_dir {
            let yaml_path = Path::new(rdir).join("org.yaml");
            if Path::new(rdir).is_dir() {
                let _ = std::fs::write(yaml_path, format_org_yaml(&org));
            }
        }

        let hold_until: i64 = 4_102_444_800; // 2100-01-01 freeze sentinel
        let frozen_or_resumed = if !self.has_hermes_tables() {
            // E10c: the server has no kanban table; laptops freeze their own cards.
            0
        } else if normalized == "inactive" {
            self.conn.execute(
                "UPDATE tasks
                 SET status = 'scheduled', scheduled_until = ?1
                 WHERE tenant = ?2 AND status IN ('ready', 'triage', 'todo')",
                params![hold_until, org_id],
            )?
        } else {
            self.conn.execute(
                "UPDATE tasks
                 SET status = 'ready', scheduled_until = NULL
                 WHERE tenant = ?1 AND status = 'scheduled' AND scheduled_until = ?2",
                params![org_id, hold_until],
            )?
        };

        let mut offloaded_files = 0usize;
        if normalized == "inactive"
            && let Some(cold_root) = nas_cold_dir
        {
            let mut stmt = self
                .conn
                .prepare("SELECT id FROM projects WHERE org_id = ?1")?;
            let pids: Vec<String> = stmt
                .query_map(params![org_id], |r| r.get(0))?
                .filter_map(|r| r.ok())
                .collect();
            for pid in pids {
                if let Ok(rep) = self.offload_project_media(
                    actor,
                    &pid,
                    cold_root,
                    DEFAULT_HEAVY_THRESHOLD_BYTES,
                    false,
                ) {
                    offloaded_files += rep.files_offloaded;
                }
            }
        }

        let _ = self.record_event(
            &actor.id,
            "org.status_changed",
            "org",
            org_id,
            serde_json::json!({
                "status": normalized,
                "kanban_cards_affected": frozen_or_resumed,
                "files_offloaded": offloaded_files
            }),
        )?;
        Ok((org, frozen_or_resumed, offloaded_files))
    }

    /// "Strategic Cadence as a Service" (`koherent org init-client <slug>`):
    /// Stamps out `<vault>/professional/<slug>/` (`org.yaml` + `pillars/` F1–F9 vision prose;
    /// `people/`, `wiki/`, `deliverables/`, `records/` are created lazily on first population)
    /// and inserts Card #1 into Hermes `tasks` (`tenant = <slug>`, `assignee = 'scout'`, `Reviews: strategist -> critic`).
    pub fn init_client_org(
        &self,
        actor: &Actor,
        vault_dir: &Path,
        raw_slug: &str,
    ) -> Result<(OrgRecord, String)> {
        let slug = slugify(raw_slug);
        if slug.is_empty() {
            bail!("client slug cannot be empty");
        }
        let client_root = vault_dir.join("professional").join(&slug);
        std::fs::create_dir_all(client_root.join("pillars"))
            .with_context(|| format!("creating {}", client_root.join("pillars").display()))?;

        let ts = now_iso();
        let org = OrgRecord {
            id: slug.clone(),
            bucket: "professional".to_string(),
            kind: "client".to_string(),
            status: "active".to_string(),
            members: vec!["pierre-emil".to_string()],
            parent_org_id: Some("koherent".to_string()),
            root_dir: Some(client_root.display().to_string()),
            updated_at: ts.clone(),
        };
        std::fs::write(client_root.join("org.yaml"), format_org_yaml(&org))?;
        self.upsert_org(&org)?;

        let today = Utc::now().format("%Y-%m-%d").to_string();
        for (code, title) in F_PILLARS {
            let pillar_slug = format!("{}-{}-{}", slug, code.to_lowercase(), slugify(title));
            let pillar_path = client_root
                .join("pillars")
                .join(format!("{pillar_slug}.md"));
            if !pillar_path.exists() {
                let content = format!(
                    "---\ntype: pillar\ncode: {code}\nowner: pierre-emil\norg: {slug}\ncreated: {today}\n---\n\n# {code} — {title} ({raw_slug})\n\n## Vision & Structural Integrity\n\n- (Populated by `scout` + `strategist` during Day-1 diagnostic; mutable tasks live exclusively in `koherent.db`.)\n"
                );
                std::fs::write(&pillar_path, content)?;
            }
            let _ = self.conn.execute(
                "INSERT OR IGNORE INTO pillars (id, code, title, domain, owner_id, visibility, vault_path, wiki_path, org_id, updated_at)
                 VALUES (?1, ?2, ?3, 'professional', 'pierre-emil', 'shared', ?4, ?4, ?5, ?6)",
                params![
                    pillar_slug,
                    code,
                    format!("{code} — {title} ({raw_slug})"),
                    pillar_path.display().to_string(),
                    slug,
                    ts
                ],
            );
        }

        // Insert Card #1 into Hermes `tasks` in the unified `koherent.db` WAL database!
        // E10c: a server database has no kanban table, so no card is created there (empty id).
        let has_cards = self.has_hermes_tables();
        let idem_key = format!("org-onboarding:{slug}");
        let existing_tid: Option<String> = if has_cards {
            self.conn
                .query_row(
                    "SELECT id FROM tasks WHERE idempotency_key = ?1 LIMIT 1",
                    params![idem_key],
                    |r| r.get(0),
                )
                .optional()?
        } else {
            None
        };

        let card_id = if !has_cards {
            String::new()
        } else if let Some(tid) = existing_tid {
            tid
        } else {
            let mut rnd = [0u8; 4];
            OsRng.fill_bytes(&mut rnd);
            let tid = format!("t_{:02x}{:02x}{:02x}{:02x}", rnd[0], rnd[1], rnd[2], rnd[3]);
            let epoch = Utc::now().timestamp();
            let body = format!(
                "Reviews: critic\nGate: none\nTenant: `{slug}`\nWorkspace: `{}`\n\n## Onboarding Brief — Strategic Cadence as a Service\n\n1. **`scout`**: Harvest `{raw_slug}`'s public website, positioning, team/offer footprint, and any kickoff notes in `{}/deliverables/` into a clean fact packet.\n2. **`strategist`**: Score initial `F1–F9` structural symmetry across `{}/pillars/`, identify missing feedback loops or unowned bottlenecks, and draft **10 high-leverage diagnostic questions** for Pierre-Emil's executive kickoff session.\n3. **`critic`**: Verify zero fabricated facts before marking complete.",
                client_root.display(),
                client_root.display(),
                client_root.display()
            );
            self.conn.execute(
                "INSERT INTO tasks (
                    id, title, body, assignee, status, priority, created_by, created_at,
                    workspace_kind, workspace_path, tenant, idempotency_key, skills, goal_mode
                 ) VALUES (?1, ?2, ?3, 'scout', 'ready', 20, ?4, ?5, 'dir', ?6, ?7, ?8, '[\"koherent\"]', 1)",
                params![
                    tid,
                    format!("Client Onboarding & F1–F9 Diagnostic: {raw_slug}"),
                    body,
                    actor.id,
                    epoch,
                    client_root.display().to_string(),
                    slug,
                    idem_key
                ],
            )?;
            self.conn.execute(
                "INSERT INTO task_events (task_id, kind, payload, created_at) VALUES (?1, 'created', ?2, ?3)",
                params![
                    tid,
                    serde_json::json!({ "source": "koherent.init_client", "tenant": slug }).to_string(),
                    epoch
                ],
            )?;
            tid
        };

        let _ = self.record_event(
            &actor.id,
            "org.client_initialized",
            "org",
            &slug,
            serde_json::json!({
                "root_dir": client_root.display().to_string(),
                "onboarding_task_id": card_id
            }),
        )?;
        Ok((org, card_id))
    }
}
