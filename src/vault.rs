use crate::db::{Database, now_iso};
use crate::models::{
    AgentState, Case, Contract, Goal, Pillar, Priority, Project, Status, Task, VaultImportStats,
    Visibility,
};
use anyhow::{Context, Result};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Non-destructively imports `planning/` (Pillars, Goals, Contracts, Projects, Cases, and Task checkboxes)
/// from an Obsidian Life OS Vault into SQLite. Never writes to or alters any Vault file.
pub fn import_vault(db: &Database, vault_dir: &Path) -> Result<VaultImportStats> {
    let mut stats = VaultImportStats::default();
    let ts = now_iso();

    // 1. Import Meta-Pillar F0 + planning/pillars/*.md
    let f0_path = vault_dir.join("ai/f0-coherent-work.md");
    if f0_path.is_file() {
        import_pillar_file(db, &f0_path, "f0-coherent-work", &ts)?;
        stats.pillars_imported += 1;
    }
    for path in sorted_md_files(&vault_dir.join("planning/pillars")) {
        let Some(stem) = clean_stem(&path) else {
            continue;
        };
        if let Err(e) = import_pillar_file(db, &path, &stem, &ts) {
            stats
                .warnings
                .push(format!("pillar {}: {e}", path.display()));
        } else {
            stats.pillars_imported += 1;
        }
    }

    // 2. Import planning/goals/*.md
    for path in sorted_md_files(&vault_dir.join("planning/goals")) {
        let Some(stem) = clean_stem(&path) else {
            continue;
        };
        if let Err(e) = import_goal_file(db, &path, &stem, &ts) {
            stats.warnings.push(format!("goal {}: {e}", path.display()));
        } else {
            stats.goals_imported += 1;
        }
    }

    // 3. Import planning/contracts/*.md (excludes records/ subfolder automatically since sorted_md_files is flat)
    for path in sorted_md_files(&vault_dir.join("planning/contracts")) {
        let Some(stem) = clean_stem(&path) else {
            continue;
        };
        if let Err(e) = import_contract_file(db, &path, &stem, &ts) {
            stats
                .warnings
                .push(format!("contract {}: {e}", path.display()));
        } else {
            stats.contracts_imported += 1;
        }
    }

    // 4. Import planning/projects/*.md
    for path in sorted_md_files(&vault_dir.join("planning/projects")) {
        let Some(stem) = clean_stem(&path) else {
            continue;
        };
        if let Err(e) = import_project_file(db, vault_dir, &path, &stem, &ts) {
            stats
                .warnings
                .push(format!("project {}: {e}", path.display()));
        } else {
            stats.projects_imported += 1;
        }
    }

    // 5. Import planning/cases/*.md + embedded checkboxes
    for path in sorted_md_files(&vault_dir.join("planning/cases")) {
        let Some(stem) = clean_stem(&path) else {
            continue;
        };
        match import_case_file(db, &path, &stem, &ts) {
            Ok(task_cnt) => {
                stats.cases_imported += 1;
                stats.tasks_imported += task_cnt;
            }
            Err(e) => {
                stats.warnings.push(format!("case {}: {e}", path.display()));
            }
        }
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

fn clean_stem(path: &Path) -> Option<String> {
    path.file_stem()
        .and_then(|s| s.to_str())
        .map(|s| s.to_string())
}

fn parse_frontmatter_and_body(content: &str) -> (HashMap<String, String>, &str) {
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
    let end = tail.find(|c| c == ']' || c == '|' || c == '#' || c == '\\')?;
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

fn import_pillar_file(db: &Database, path: &Path, stem: &str, ts: &str) -> Result<()> {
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

fn import_goal_file(db: &Database, path: &Path, stem: &str, ts: &str) -> Result<()> {
    let raw =
        std::fs::read_to_string(path).with_context(|| format!("reading goal {}", path.display()))?;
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
    let visibility = if pillar_id
        .as_deref()
        .is_some_and(is_personal_pillar_slug)
    {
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

fn import_contract_file(db: &Database, path: &Path, stem: &str, ts: &str) -> Result<()> {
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
        return Some(vault_dir.join("products").join(dir_rel).display().to_string());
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

fn import_project_file(
    db: &Database,
    vault_dir: &Path,
    path: &Path,
    stem: &str,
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
        products_dir: extract_products_dir(vault_dir, body),
        storage_tier: "hot".to_string(),
        vault_path: Some(path.display().to_string()),
        created_at: fm
            .get("created")
            .filter(|s| !s.is_empty())
            .cloned()
            .unwrap_or_else(|| ts.to_string()),
        updated_at: ts.to_string(),
    };
    db.upsert_project(&project, body)
}

fn import_case_file(db: &Database, path: &Path, stem: &str, ts: &str) -> Result<usize> {
    let raw =
        std::fs::read_to_string(path).with_context(|| format!("reading case {}", path.display()))?;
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
        created_at,
        updated_at,
    };
    db.upsert_imported_case(&case)?;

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

        if rest.is_empty() || rest.starts_with('[') && rest.ends_with(']') && rest.contains("Steg ") {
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
