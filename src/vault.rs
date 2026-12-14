use crate::db::{Database, now_iso, slugify};
use crate::models::{
    AgentState, Case, Contract, Goal, OrgRecord, Pillar, Priority, Project, Status, Task,
    VaultImportStats, Visibility,
};
use crate::orgs::parse_org_yaml;
use crate::queue::{ImportedQueueFields, parse_ymd};
use anyhow::{Context, Result};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Non-destructively imports both the Two-Bucket multi-tenant tree (`personal/<org>/` + `professional/<org>/`)
/// and top-level `planning/` (Pillars, Goals, Contracts, Projects, Cases, and Task checkboxes) into SQLite.
/// Automatically skips `status: inactive` organizations during scheduled imports.
pub fn import_vault(db: &Database, vault_dir: &Path) -> Result<VaultImportStats> {
    import_vault_with(db, vault_dir, false)
}

/// `allow_legacy_overwrite`: E11 moved the planning texts into the database (`import-records
/// planning`). From then on this importer would overwrite newer database text with the vault
/// files, so it refuses unless the caller explicitly asks for the old behaviour.
pub fn import_vault_with(
    db: &Database,
    vault_dir: &Path,
    allow_legacy_overwrite: bool,
) -> Result<VaultImportStats> {
    if !allow_legacy_overwrite && db.planning_is_db_sourced() {
        anyhow::bail!(
            "import-vault: planning texts are sourced from the database since E11 \
             (`import-records planning` has run); importing the vault files would overwrite \
             newer text. Use `koherent import-records <vault>` instead, or pass --legacy-overwrite \
             to force the old behaviour."
        );
    }
    let mut stats = VaultImportStats::default();
    let ts = now_iso();
    // E9a: `after:` edges are resolved once every case of every root has been imported.
    let mut pending_after: Vec<(String, Vec<String>)> = Vec::new();

    // 0. Discover Two-Bucket Multi-Tenant Organizations (`personal/<org>/` & `professional/<org>/`)
    for bucket in ["personal", "professional"] {
        let bucket_dir = vault_dir.join(bucket);
        let Ok(entries) = std::fs::read_dir(&bucket_dir) else {
            continue;
        };
        let mut org_dirs: Vec<PathBuf> = entries
            .filter_map(|e| e.ok().map(|de| de.path()))
            .filter(|p| p.is_dir())
            .collect();
        org_dirs.sort();

        for org_dir in org_dirs {
            let Some(raw_name) = org_dir.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let org_slug = slugify(raw_name);
            if org_slug.is_empty() {
                continue;
            }
            let fallback_kind = match (bucket, org_slug.as_str()) {
                ("personal", "famille") => "household",
                ("personal", _) => "individual",
                ("professional", "merlinstruction" | "koherent") => "internal",
                _ => "client",
            };
            let yaml_raw = std::fs::read_to_string(org_dir.join("org.yaml")).unwrap_or_default();
            let (parsed_bucket, kind, status, mut members, parent_org) =
                parse_org_yaml(&yaml_raw, bucket, fallback_kind);
            if yaml_raw.is_empty() && matches!(org_slug.as_str(), "famille" | "merlinstruction") {
                members = vec!["pierre-emil".to_string(), "solveig".to_string()];
            } else if yaml_raw.is_empty() && org_slug == "solveig" {
                members = vec!["solveig".to_string()];
            }
            let org = OrgRecord {
                id: org_slug.clone(),
                bucket: parsed_bucket,
                kind: kind.clone(),
                status: status.clone(),
                members,
                parent_org_id: parent_org
                    .or_else(|| (kind == "client").then(|| "koherent".to_string())),
                root_dir: Some(org_dir.display().to_string()),
                updated_at: ts.clone(),
            };
            db.upsert_org(&org)?;
            stats.orgs_imported += 1;

            if status == "inactive" {
                stats.orgs_skipped_inactive += 1;
                continue;
            }

            let planning_root = if org_dir.join("planning").is_dir() {
                org_dir.join("planning")
            } else {
                org_dir.clone()
            };
            import_planning_root(
                db,
                &org_dir,
                &planning_root,
                Some(&org_slug),
                &ts,
                &mut stats,
                &mut pending_after,
            )?;
        }
    }

    // 1. Import Meta-Pillar F0 + top-level `planning/` (backward-compatible Life OS v3.1 layout)
    let f0_path = vault_dir.join("ai/f0-coherent-work.md");
    if f0_path.is_file() {
        import_pillar_file(db, &f0_path, "f0-coherent-work", &ts)?;
        stats.pillars_imported += 1;
    }
    import_planning_root(
        db,
        vault_dir,
        &vault_dir.join("planning"),
        None,
        &ts,
        &mut stats,
        &mut pending_after,
    )?;

    for (case_id, after) in &pending_after {
        stats
            .warnings
            .extend(db.apply_imported_after(case_id, after)?);
    }

    let _ = db.record_event(
        "system",
        "vault.imported",
        "vault",
        &vault_dir.display().to_string(),
        serde_json::to_value(&stats)?,
    )?;

    Ok(stats)
}

fn import_planning_root(
    db: &Database,
    root_dir: &Path,
    planning_dir: &Path,
    explicit_org: Option<&str>,
    ts: &str,
    stats: &mut VaultImportStats,
    pending_after: &mut Vec<(String, Vec<String>)>,
) -> Result<()> {
    for path in sorted_md_files(&planning_dir.join("pillars")) {
        let Some(stem) = clean_stem(&path) else {
            continue;
        };
        if let Err(e) = import_pillar_file(db, &path, &stem, ts) {
            stats
                .warnings
                .push(format!("pillar {}: {e}", path.display()));
        } else {
            stats.pillars_imported += 1;
        }
    }

    for path in sorted_md_files(&planning_dir.join("goals")) {
        let Some(stem) = clean_stem(&path) else {
            continue;
        };
        if let Err(e) = import_goal_file(db, &path, &stem, ts) {
            stats.warnings.push(format!("goal {}: {e}", path.display()));
        } else {
            stats.goals_imported += 1;
        }
    }

    for path in sorted_md_files(&planning_dir.join("contracts")) {
        let Some(stem) = clean_stem(&path) else {
            continue;
        };
        if let Err(e) = import_contract_file(db, &path, &stem, ts) {
            stats
                .warnings
                .push(format!("contract {}: {e}", path.display()));
        } else {
            stats.contracts_imported += 1;
        }
    }

    for path in sorted_md_files(&planning_dir.join("projects")) {
        let Some(stem) = clean_stem(&path) else {
            continue;
        };
        if let Err(e) = import_project_file(db, root_dir, &path, &stem, explicit_org, ts) {
            stats
                .warnings
                .push(format!("project {}: {e}", path.display()));
        } else {
            stats.projects_imported += 1;
        }
    }

    for path in sorted_md_files(&planning_dir.join("cases")) {
        let Some(stem) = clean_stem(&path) else {
            continue;
        };
        match import_case_file(
            db,
            &path,
            &stem,
            explicit_org,
            ts,
            pending_after,
            &mut stats.warnings,
        ) {
            Ok(task_cnt) => {
                stats.cases_imported += 1;
                stats.tasks_imported += task_cnt;
            }
            Err(e) => {
                stats.warnings.push(format!("case {}: {e}", path.display()));
            }
        }
    }

    Ok(())
}

fn infer_org_id(
    fm: &HashMap<String, String>,
    stem: &str,
    owner_id: &str,
    pillar_id: Option<&str>,
    explicit_org: Option<&str>,
) -> Option<String> {
    if let Some(org) = explicit_org {
        return Some(org.to_string());
    }
    if let Some(fm_org) = fm.get("org").filter(|s| !s.is_empty()) {
        return Some(slugify(fm_org));
    }
    let lower = stem.to_lowercase();
    if lower.contains("merlinstruction")
        || lower.contains("elever")
        || lower.contains("couple-sain")
    {
        return Some("merlinstruction".to_string());
    }
    if lower.contains("famille")
        || lower.contains("enfants")
        || lower.contains("loup")
        || lower.contains("etienne")
    {
        return Some("famille".to_string());
    }
    if pillar_id.is_some_and(is_personal_pillar_slug) {
        return Some(owner_id.to_string());
    }
    if lower.contains("koherent") {
        return Some("koherent".to_string());
    }
    None
}

fn sorted_md_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|de| de.path()))
        .filter(|p| {
            p.is_file()
                && p.extension().and_then(|s| s.to_str()) == Some("md")
                && !p
                    .file_name()
                    .and_then(|s| s.to_str())
                    .is_some_and(|n| n == "inbox.md" || n.contains("sync-conflict"))
        })
        .collect();
    paths.sort();
    paths
}

pub(crate) fn clean_stem(path: &Path) -> Option<String> {
    path.file_stem()
        .and_then(|s| s.to_str())
        .map(|s| s.to_string())
}

pub(crate) fn parse_frontmatter_and_body(content: &str) -> (HashMap<String, String>, &str) {
    let mut map = HashMap::new();
    let normalized = content.strip_prefix('\u{feff}').unwrap_or(content);
    if let Some(rest) = normalized.strip_prefix("---\n")
        && let Some(end_idx) = rest.find("\n---")
    {
        let fm_block = &rest[..end_idx];
        for line in fm_block.lines() {
            if let Some((k, v)) = line.split_once(':') {
                let key = k.trim().to_lowercase();
                let val = v.trim().trim_matches('"').trim_matches('\'').to_string();
                if !key.is_empty() {
                    map.insert(key, val);
                }
            }
        }
        let after = &rest[end_idx + 4..];
        let body = after.strip_prefix('\n').unwrap_or(after);
        return (map, body);
    }
    (map, normalized)
}

/// Reads a list-valued frontmatter key (`key: [a, b]` or a `- item` block list).
/// Returns `None` when the key is absent. Items may be plain ids or `[[wikilinks]]`.
fn frontmatter_list(content: &str, key: &str) -> Option<Vec<String>> {
    let normalized = content.strip_prefix('\u{feff}').unwrap_or(content);
    let rest = normalized.strip_prefix("---\n")?;
    let end_idx = rest.find("\n---")?;
    let lines: Vec<&str> = rest[..end_idx].lines().collect();
    let clean = |raw: &str| -> Option<String> {
        let mut t = raw.trim().trim_matches('"').trim_matches('\'').trim();
        t = t.trim_start_matches("[[").trim_end_matches("]]");
        let t = t.split(['|', '#']).next().unwrap_or("").trim();
        let t = t.rsplit('/').next().unwrap_or("").trim();
        let t = t.strip_suffix(".md").unwrap_or(t);
        (!t.is_empty()).then(|| t.to_string())
    };
    for (i, line) in lines.iter().enumerate() {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        if !k.trim().eq_ignore_ascii_case(key) {
            continue;
        }
        let v = v.trim();
        let mut out = Vec::new();
        if v.is_empty() {
            for item in &lines[i + 1..] {
                let t = item.trim_start();
                let Some(entry) = t.strip_prefix("- ").or_else(|| t.strip_prefix('-')) else {
                    break;
                };
                out.extend(clean(entry));
            }
        } else {
            let inner = v.trim_start_matches('[').trim_end_matches(']');
            // `[[wikilink]]` items contain brackets; split on commas outside of them is enough
            // because ids never contain commas.
            out.extend(inner.split(',').filter_map(clean));
        }
        return Some(out);
    }
    None
}

fn extract_heading_title(body: &str, fallback: &str) -> String {
    for line in body.lines() {
        let trimmed = line.trim();
        if let Some(h1) = trimmed.strip_prefix("# ") {
            let clean = h1
                .trim()
                .strip_prefix("Ärende:")
                .or_else(|| h1.trim().strip_prefix("Projekt:"))
                .or_else(|| h1.trim().strip_prefix("Mål:"))
                .or_else(|| h1.trim().strip_prefix("Kontrakt:"))
                .unwrap_or(h1)
                .trim();
            if !clean.is_empty() {
                return clean.to_string();
            }
        }
    }
    fallback.to_string()
}

/// Extracts the first wiki-link target matching `prefix` (e.g. `planning/projects/`).
fn extract_wikilink_slug(text: &str, prefix: &str) -> Option<String> {
    let needle = format!("[[{prefix}");
    let start = text.find(&needle)? + needle.len();
    let tail = &text[start..];
    let end = tail.find([']', '|', '#', '\\'])?;
    let slug = tail[..end].trim().trim_end_matches(".md");
    if slug.is_empty() {
        None
    } else {
        Some(slug.to_string())
    }
}

fn resolve_actor_id(db: &Database, fm: &HashMap<String, String>, stem: &str) -> Result<String> {
    let raw = fm
        .get("owner")
        .filter(|s| !s.is_empty())
        .or_else(|| fm.get("assignee").filter(|s| !s.is_empty()))
        .map(|s| s.to_lowercase());

    let id = match raw.as_deref() {
        Some("solveig") => "solveig".to_string(),
        Some("pierre-emil") | Some("pe") | None => {
            if stem.starts_with("solveig-") {
                "solveig".to_string()
            } else {
                "pierre-emil".to_string()
            }
        }
        Some(other) => {
            let slug = crate::db::slugify(other);
            if slug.is_empty() {
                "pierre-emil".to_string()
            } else {
                db.ensure_actor(&slug, "human", other)?;
                slug
            }
        }
    };
    Ok(id)
}

fn is_personal_pillar_slug(slug: &str) -> bool {
    for n in 1..=9 {
        let tag = format!("-p{n}-");
        if slug.contains(&tag) || slug.ends_with(&format!("-p{n}")) {
            return true;
        }
    }
    false
}

pub(crate) fn import_pillar_file(db: &Database, path: &Path, stem: &str, ts: &str) -> Result<()> {
    let raw = std::fs::read_to_string(path)
        .with_context(|| format!("reading pillar {}", path.display()))?;
    let (fm, body) = parse_frontmatter_and_body(&raw);
    let owner_id = resolve_actor_id(db, &fm, stem)?;
    let title = extract_heading_title(body, stem);
    let personal = is_personal_pillar_slug(stem);
    let visibility = if personal {
        Visibility::Private
    } else {
        Visibility::Shared
    };
    let domain = if stem == "f0-coherent-work" {
        "system"
    } else if personal {
        "personal"
    } else {
        "business"
    };
    let code = title
        .split(':')
        .next()
        .map(str::trim)
        .filter(|c| c.len() <= 4 && c.chars().next().is_some_and(|ch| ch == 'P' || ch == 'F'))
        .map(str::to_string);

    let pillar = Pillar {
        id: stem.to_string(),
        code,
        title,
        domain: domain.to_string(),
        owner_id,
        visibility,
        vault_path: Some(path.display().to_string()),
        updated_at: ts.to_string(),
    };
    db.upsert_pillar(&pillar, body)
}

pub(crate) fn import_goal_file(db: &Database, path: &Path, stem: &str, ts: &str) -> Result<()> {
    let raw = std::fs::read_to_string(path)
        .with_context(|| format!("reading goal {}", path.display()))?;
    let (fm, body) = parse_frontmatter_and_body(&raw);
    let owner_id = resolve_actor_id(db, &fm, stem)?;
    let status = fm
        .get("status")
        .map(|s| Status::from_vault_token(s))
        .unwrap_or(Status::Active);
    let pillar_id = fm
        .get("pillar")
        .filter(|s| !s.is_empty())
        .cloned()
        .or_else(|| extract_wikilink_slug(body, "planning/pillars/"))
        .or_else(|| {
            if body.contains("[[ai/f0-coherent-work") {
                Some("f0-coherent-work".to_string())
            } else {
                None
            }
        });
    let visibility = if pillar_id.as_deref().is_some_and(is_personal_pillar_slug) {
        Visibility::Private
    } else {
        Visibility::Shared
    };

    let goal = Goal {
        id: stem.to_string(),
        pillar_id,
        title: extract_heading_title(body, stem),
        status,
        status_detail: fm.get("status-detail").cloned().unwrap_or_default(),
        owner_id,
        visibility,
        target_date: fm.get("target-date").filter(|s| !s.is_empty()).cloned(),
        vault_path: Some(path.display().to_string()),
        created_at: fm
            .get("created")
            .filter(|s| !s.is_empty())
            .cloned()
            .unwrap_or_else(|| ts.to_string()),
        updated_at: ts.to_string(),
    };
    db.upsert_goal(&goal, body)
}

pub(crate) fn import_contract_file(db: &Database, path: &Path, stem: &str, ts: &str) -> Result<()> {
    let raw = std::fs::read_to_string(path)
        .with_context(|| format!("reading contract {}", path.display()))?;
    let (fm, body) = parse_frontmatter_and_body(&raw);
    let owner_id = resolve_actor_id(db, &fm, stem)?;
    let status = fm
        .get("status")
        .map(|s| Status::from_vault_token(s))
        .unwrap_or(Status::Active);
    let ctype = match fm.get("contract-type").map(|s| s.as_str()) {
        Some("frame" | "self" | "external" | "formal") => fm["contract-type"].clone(),
        _ => "external".to_string(),
    };
    let goal_id = extract_wikilink_slug(body, "planning/goals/");

    let contract = Contract {
        id: stem.to_string(),
        goal_id,
        contract_type: ctype,
        title: extract_heading_title(body, stem),
        status,
        status_detail: fm.get("status-detail").cloned().unwrap_or_default(),
        owner_id,
        visibility: Visibility::Shared,
        deadline: fm.get("deadline").filter(|s| !s.is_empty()).cloned(),
        vault_path: Some(path.display().to_string()),
        created_at: fm
            .get("created")
            .filter(|s| !s.is_empty())
            .cloned()
            .unwrap_or_else(|| ts.to_string()),
        updated_at: ts.to_string(),
    };
    db.upsert_contract(&contract, body)
}

fn extract_products_dir(vault_dir: &Path, body: &str) -> Option<String> {
    if let Some(rel) = extract_wikilink_slug(body, "products/") {
        let dir_rel = rel.strip_suffix("/_index").unwrap_or(&rel);
        return Some(
            vault_dir
                .join("products")
                .join(dir_rel)
                .display()
                .to_string(),
        );
    }
    if let Some(idx) = body.find("`products/") {
        let tail = &body[idx + 1..];
        if let Some(end) = tail.find('`') {
            let rel = tail[..end].trim_end_matches('/');
            return Some(vault_dir.join(rel).display().to_string());
        }
    }
    None
}

pub(crate) fn import_project_file(
    db: &Database,
    vault_dir: &Path,
    path: &Path,
    stem: &str,
    explicit_org: Option<&str>,
    ts: &str,
) -> Result<()> {
    let raw = std::fs::read_to_string(path)
        .with_context(|| format!("reading project {}", path.display()))?;
    let (fm, body) = parse_frontmatter_and_body(&raw);
    let owner_id = resolve_actor_id(db, &fm, stem)?;
    let status = fm
        .get("status")
        .map(|s| Status::from_vault_token(s))
        .unwrap_or(Status::Active);
    let priority = fm
        .get("priority")
        .map(|s| Priority::from_vault_token(s))
        .unwrap_or(Priority::Medium);
    let contract_id = extract_wikilink_slug(body, "planning/contracts/");
    let goal_id = extract_wikilink_slug(body, "planning/goals/");
    let pillar_id = extract_wikilink_slug(body, "planning/pillars/");
    let visibility = if pillar_id.as_deref().is_some_and(is_personal_pillar_slug) {
        Visibility::Private
    } else {
        Visibility::Shared
    };
    let org_id = infer_org_id(&fm, stem, &owner_id, pillar_id.as_deref(), explicit_org);
    let products_dir = extract_products_dir(vault_dir, body).or_else(|| {
        explicit_org.and_then(|_| {
            let candidate = vault_dir.join("products");
            candidate.is_dir().then(|| candidate.display().to_string())
        })
    });

    let project = Project {
        id: stem.to_string(),
        contract_id,
        goal_id,
        pillar_id,
        title: extract_heading_title(body, stem),
        status,
        status_detail: fm.get("status-detail").cloned().unwrap_or_default(),
        priority,
        owner_id,
        visibility,
        deadline: fm.get("deadline").filter(|s| !s.is_empty()).cloned(),
        products_dir,
        storage_tier: "hot".to_string(),
        vault_path: Some(path.display().to_string()),
        org_id,
        created_at: fm
            .get("created")
            .filter(|s| !s.is_empty())
            .cloned()
            .unwrap_or_else(|| ts.to_string()),
        updated_at: ts.to_string(),
    };
    db.upsert_project(&project, body)
}

pub(crate) fn import_case_file(
    db: &Database,
    path: &Path,
    stem: &str,
    explicit_org: Option<&str>,
    ts: &str,
    pending_after: &mut Vec<(String, Vec<String>)>,
    warnings: &mut Vec<String>,
) -> Result<usize> {
    let raw = std::fs::read_to_string(path)
        .with_context(|| format!("reading case {}", path.display()))?;
    let (fm, body) = parse_frontmatter_and_body(&raw);
    let owner_id = resolve_actor_id(db, &fm, stem)?;
    let assignee_id = fm
        .get("assignee")
        .filter(|s| !s.is_empty())
        .map(|a| {
            let slug = crate::db::slugify(a);
            if slug.is_empty() {
                owner_id.clone()
            } else {
                let _ = db.ensure_actor(&slug, "human", a);
                slug
            }
        })
        .unwrap_or_else(|| owner_id.clone());

    let status = fm
        .get("status")
        .map(|s| Status::from_vault_token(s))
        .unwrap_or(Status::Active);
    let priority = fm
        .get("priority")
        .map(|s| Priority::from_vault_token(s))
        .unwrap_or(Priority::Medium);

    let project_id = extract_wikilink_slug(body, "planning/projects/");
    let pillar_id = extract_wikilink_slug(body, "planning/pillars/").or_else(|| {
        if body.contains("[[ai/f0-coherent-work") {
            Some("f0-coherent-work".to_string())
        } else {
            None
        }
    });
    let visibility = if pillar_id.as_deref().is_some_and(is_personal_pillar_slug) {
        Visibility::Private
    } else {
        Visibility::Shared
    };

    let created_at = fm
        .get("created")
        .filter(|s| !s.is_empty())
        .cloned()
        .unwrap_or_else(|| {
            if stem.len() >= 10 && stem.as_bytes()[4] == b'-' && stem.as_bytes()[7] == b'-' {
                stem[..10].to_string()
            } else {
                ts.to_string()
            }
        });
    let updated_at = fm
        .get("updated")
        .filter(|s| !s.is_empty())
        .cloned()
        .unwrap_or_else(|| ts.to_string());

    let latest_done_date = body
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            let idx = trimmed.rfind("(done ")?;
            if !trimmed.ends_with(')') {
                return None;
            }
            let d = trimmed[idx + 6..trimmed.len() - 1].trim();
            (d.len() >= 10 && d.as_bytes()[4] == b'-' && d.as_bytes()[7] == b'-')
                .then(|| d[..10].to_string())
        })
        .max();

    let completed_at = if status == Status::Closed {
        fm.get("closed")
            .or_else(|| fm.get("completed"))
            .or_else(|| fm.get("updated"))
            .filter(|s| !s.is_empty())
            .cloned()
            .or(latest_done_date)
            .or_else(|| Some(created_at.clone()))
    } else {
        None
    };

    let org_id = infer_org_id(&fm, stem, &owner_id, pillar_id.as_deref(), explicit_org);

    let case = Case {
        id: stem.to_string(),
        project_id: project_id.clone(),
        pillar_id,
        title: extract_heading_title(body, stem),
        status,
        status_detail: fm.get("status-detail").cloned().unwrap_or_default(),
        priority,
        owner_id,
        assignee_id: assignee_id.clone(),
        visibility,
        agent_state: if status == Status::Closed {
            AgentState::Done
        } else {
            AgentState::Idle
        },
        gate_prompt: None,
        workflow_ref: None,
        lock_session: None,
        lock_acquired_at: None,
        is_now: false,
        planned_start: None,
        planned_end: None,
        due_at: fm.get("deadline").filter(|s| !s.is_empty()).cloned(),
        completed_at,
        estimated_minutes: None,
        body_md: body.to_string(),
        vault_path: Some(path.display().to_string()),
        hermes_task_id: None,
        org_id,
        // E9a queue fields are never written by the upsert; see `apply_imported_queue_fields`.
        rank: None,
        not_before: None,
        waiting_on: None,
        waiting_since: None,
        created_at,
        updated_at,
    };
    db.upsert_imported_case(&case)?;

    // E9a: queue keys are read only when present. The database is the source of truth, so the
    // import fills empty values and never overwrites or clears anything (see contract §5).
    let mut queue_warnings: Vec<String> = Vec::new();
    let mut queue_fields = ImportedQueueFields::default();
    if let Some(raw_rank) = fm.get("rank").filter(|s| !s.is_empty()) {
        match raw_rank.parse::<i64>() {
            Ok(n) if n >= 1 => queue_fields.rank = Some(n),
            _ => queue_warnings.push(format!("rank: '{raw_rank}' is not an integer >= 1")),
        }
    }
    if let Some(raw_nb) = fm.get("not-before").filter(|s| !s.is_empty()) {
        match parse_ymd(raw_nb) {
            Some(d) => queue_fields.not_before = Some(d.format("%Y-%m-%d").to_string()),
            None => queue_warnings.push(format!("not-before: '{raw_nb}' is not YYYY-MM-DD")),
        }
    }
    if let Some(raw_who) = fm.get("waiting-on").filter(|s| !s.is_empty()) {
        let slug = slugify(raw_who);
        if !slug.is_empty() {
            queue_fields.waiting_on = Some(slug);
        }
    }
    db.apply_imported_queue_fields(stem, &queue_fields)?;
    if let Some(after) = frontmatter_list(&raw, "after")
        && !after.is_empty()
    {
        pending_after.push((stem.to_string(), after));
    }
    warnings.extend(
        queue_warnings
            .into_iter()
            .map(|w| format!("case {stem}: {w}")),
    );

    // Extract markdown task checkboxes (`- [ ] ...` and `- [x] ... (done YYYY-MM-DD)`).
    let mut task_idx = 0i64;
    for line in body.lines() {
        let trimmed = line.trim_start();
        let (done, rest) = if let Some(r) = trimmed.strip_prefix("- [ ] ") {
            (false, r.trim())
        } else if let Some(r) = trimmed
            .strip_prefix("- [x] ")
            .or_else(|| trimmed.strip_prefix("- [X] "))
        {
            (true, r.trim())
        } else {
            continue;
        };

        if rest.is_empty() || rest.starts_with('[') && rest.ends_with(']') && rest.contains("Steg ")
        {
            continue;
        }

        let (clean_title, completed_at) = split_done_stamp(rest, done, ts);
        task_idx += 1;
        let task_id = format!("{stem}::t{task_idx:02}");
        let task = Task {
            id: task_id,
            case_id: Some(stem.to_string()),
            project_id: None,
            title: clean_title,
            done,
            assignee_id: assignee_id.clone(),
            is_now: false,
            planned_start: None,
            planned_end: None,
            due_at: None,
            completed_at,
            sort_order: task_idx,
            ooda_doc_id: None,
            created_at: ts.to_string(),
            updated_at: ts.to_string(),
        };
        db.upsert_task(&task)?;
    }

    Ok(usize::try_from(task_idx).unwrap_or(0))
}

fn split_done_stamp(raw: &str, done: bool, fallback_ts: &str) -> (String, Option<String>) {
    if let Some(idx) = raw.rfind("(done ")
        && raw.ends_with(')')
    {
        let date_part = raw[idx + 6..raw.len() - 1].trim();
        let title_part = raw[..idx].trim();
        if !date_part.is_empty() {
            return (title_part.to_string(), Some(date_part.to_string()));
        }
    }
    let completed = if done {
        Some(fallback_ts.to_string())
    } else {
        None
    };
    (raw.to_string(), completed)
}
