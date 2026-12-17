//! E12a — `koherent tidy scan --jobs org-backfill,case-link`: den skrivskyddade städskannern
//! (`contracts/e12-kontextkarta.md` §6).
//!
//! Skannern **läser** `koherent.db` (öppnad `SQLITE_OPEN_READ_ONLY`) och `kanban.db` (skrivskyddat,
//! C2-ordningen) och skriver förslagslistor som filer i `--out`. Det är den enda skrivningen.
//! Ingenting tillämpas, ingen tabell ändras och ingenting raderas; tillämpning, godkännande och
//! `tidy_proposals` är E12b.
//!
//! Utdata är deterministisk: sorterad på tabell + id, **inga tidsstämplar**, och `findings_hash`
//! (BLAKE3 över de sorterade fynden) så att E12b kan svara `wakeAgent:false` när inget är nytt.

use crate::cardmap::{
    EXIT_CARD_NOT_FOUND, case_candidates, kanban_candidates, linked_cards, open_kanban_ro,
    project_line, repo_line,
};
use crate::db::Database;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

pub const JOB_ORG_BACKFILL: &str = "org-backfill";
pub const JOB_CASE_LINK: &str = "case-link";
pub const JOBS: [&str; 2] = [JOB_ORG_BACKFILL, JOB_CASE_LINK];

/// Exitkod för ett okänt jobb eller felaktiga argument.
pub const EXIT_ARGS: u8 = 2;

#[derive(Debug)]
pub struct ScanError {
    pub code: u8,
    pub msg: String,
}

impl ScanError {
    fn new(code: u8, msg: impl Into<String>) -> Self {
        Self {
            code,
            msg: msg.into(),
        }
    }
    fn other(e: impl std::fmt::Display) -> Self {
        Self::new(1, format!("{e:#}"))
    }
}

impl std::fmt::Display for ScanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.msg)
    }
}

impl std::error::Error for ScanError {}

#[derive(Debug, Clone, Default)]
pub struct ScanOpts {
    pub jobs: Vec<String>,
    pub out: Option<PathBuf>,
    pub kanban_db: Option<PathBuf>,
}

/// `~/.local/share/koherent/tidy/` (eller `$XDG_DATA_HOME/koherent/tidy/`).
pub fn default_out_dir() -> PathBuf {
    let base = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("koherent/tidy")
}

/// Validerar `--jobs` (utan att röra något). Dubbletter slås ihop; ordningen är fast.
pub fn parse_jobs(jobs: &[String]) -> Result<Vec<&'static str>, ScanError> {
    let mut want: HashSet<&str> = HashSet::new();
    for j in jobs {
        let j = j.trim();
        if j.is_empty() {
            continue;
        }
        match JOBS.iter().find(|k| **k == j) {
            Some(k) => {
                want.insert(k);
            }
            None => {
                return Err(ScanError::new(
                    EXIT_ARGS,
                    format!(
                        "okänt jobb '{j}' (giltiga: {})",
                        JOBS.join(", ")
                    ),
                ));
            }
        }
    }
    if want.is_empty() {
        return Err(ScanError::new(
            EXIT_ARGS,
            format!("--jobs saknar jobb (giltiga: {})", JOBS.join(", ")),
        ));
    }
    Ok(JOBS.iter().copied().filter(|j| want.contains(j)).collect())
}

/// Ett jobbs resultat: JSON-filen, markdown-filen och en sammanfattningsrad för stdout.
struct JobOutput {
    name: &'static str,
    json: Value,
    markdown: String,
    summary: Vec<String>,
}

/// Kör jobben och skriver filerna i `--out`. Returnerar texten för stdout.
pub fn run_scan(db_path: &Path, opts: &ScanOpts) -> Result<String, ScanError> {
    let jobs = parse_jobs(&opts.jobs)?;
    let db = Database::open_readonly(db_path).map_err(ScanError::other)?;
    let mut outputs: Vec<JobOutput> = Vec::new();
    for job in &jobs {
        outputs.push(match *job {
            JOB_ORG_BACKFILL => org_backfill(&db).map_err(ScanError::other)?,
            _ => case_link(&db, opts.kanban_db.as_deref())?,
        });
    }
    let out_dir = opts.out.clone().unwrap_or_else(default_out_dir);
    std::fs::create_dir_all(&out_dir).map_err(|e| {
        ScanError::other(format!("kan inte skapa {}: {e}", out_dir.display()))
    })?;
    let mut text = String::from("tidy scan (skrivskyddad; inget tillämpas)\n");
    let mut files: Vec<String> = Vec::new();
    for o in &outputs {
        let json_path = out_dir.join(format!("{}.json", o.name));
        let md_path = out_dir.join(format!("{}.md", o.name));
        let mut body = serde_json::to_string_pretty(&o.json).map_err(ScanError::other)?;
        body.push('\n');
        std::fs::write(&json_path, body).map_err(ScanError::other)?;
        std::fs::write(&md_path, &o.markdown).map_err(ScanError::other)?;
        for l in &o.summary {
            text.push_str(l);
            text.push('\n');
        }
        files.push(json_path.display().to_string());
        files.push(md_path.display().to_string());
    }
    text.push_str(&format!("filer: {}\n", files.join(", ")));
    Ok(text)
}

// ---------------------------------------------------------------------------------------------
// findings_hash och rendering
// ---------------------------------------------------------------------------------------------

fn findings_hash(job: &str, findings: &Value) -> String {
    let canonical = json!({ "job": job, "fynd": findings });
    blake3::hash(&serde_json::to_vec(&canonical).unwrap_or_default())
        .to_hex()
        .to_string()
}

fn cell(v: &Value, key: &str) -> String {
    match &v[key] {
        Value::String(s) => s.replace('|', "\\|"),
        Value::Null => "–".into(),
        other => other.to_string(),
    }
}

// ---------------------------------------------------------------------------------------------
// M1 org-backfill (§6.2)
// ---------------------------------------------------------------------------------------------

const TABLES: [&str; 6] = [
    "pillars",
    "goals",
    "contracts",
    "projects",
    "cases",
    "documents",
];
const CONFIDENCES: [&str; 3] = ["säker", "ärvd", "osäker"];

/// Pelar-id:ts prefix före första `-` → org.
fn prefix_org(pillar_id: &str) -> Option<&'static str> {
    match pillar_id.split('-').next()? {
        "merlinstruction" => Some("merlinstruction"),
        "pierre" => Some("pierre-emil"),
        "solveig" => Some("solveig"),
        "koherent" => Some("koherent"),
        "publierai" => Some("publierai"),
        "famille" => Some("famille"),
        _ => None,
    }
}

/// Org-id:n som förekommer som helt ord i titeln (en bokstavs- eller siffergräns på båda sidor).
fn orgs_in_title(title: &str, orgs: &[String]) -> Vec<String> {
    let t = title.to_lowercase();
    let chars: Vec<char> = t.chars().collect();
    let mut hits: Vec<String> = Vec::new();
    for o in orgs {
        let oc: Vec<char> = o.to_lowercase().chars().collect();
        if oc.is_empty() || chars.len() < oc.len() {
            continue;
        }
        let found = (0..=chars.len() - oc.len()).any(|i| {
            chars[i..i + oc.len()] == oc[..]
                && (i == 0 || !chars[i - 1].is_alphanumeric())
                && chars
                    .get(i + oc.len())
                    .is_none_or(|c| !c.is_alphanumeric())
        });
        if found {
            hits.push(o.clone());
        }
    }
    hits
}

struct Row {
    id: String,
    org: Option<String>,
    /// Främmande nycklar i den ordning de provas.
    parents: Vec<(&'static str, String)>,
    title: String,
    shadow: bool,
}

fn rows(db: &Database, sql: &str, parent_tables: &[&'static str]) -> anyhow::Result<Vec<Row>> {
    let mut stmt = db.conn.prepare(sql)?;
    let n = parent_tables.len();
    let out = stmt
        .query_map([], |r| {
            let mut parents = Vec::new();
            for (i, t) in parent_tables.iter().enumerate() {
                if let Some(p) = r.get::<_, Option<String>>(2 + i)? {
                    parents.push((*t, p));
                }
            }
            let hermes: Option<String> = r.get(3 + n)?;
            Ok(Row {
                id: r.get(0)?,
                org: r.get(1)?,
                parents,
                title: r.get::<_, Option<String>>(2 + n)?.unwrap_or_default(),
                shadow: hermes.is_some_and(|h| h.starts_with("hermes-t_")),
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(out)
}

fn org_backfill(db: &Database) -> anyhow::Result<JobOutput> {
    let org_ids: Vec<String> = {
        let mut stmt = db.conn.prepare("SELECT id FROM orgs ORDER BY id")?;
        stmt.query_map([], |r| r.get::<_, String>(0))?
            .collect::<Result<_, _>>()?
    };
    let known: HashSet<&str> = org_ids.iter().map(String::as_str).collect();

    // (table → rows). Columns: id, org_id, <parent keys…>, title, hermes_task_id.
    let mut data: BTreeMap<&str, Vec<Row>> = BTreeMap::new();
    data.insert(
        "pillars",
        rows(
            db,
            "SELECT id, org_id, title, NULL FROM pillars ORDER BY id",
            &[],
        )?,
    );
    data.insert(
        "goals",
        rows(
            db,
            "SELECT id, org_id, pillar_id, title, NULL FROM goals ORDER BY id",
            &["pillars"],
        )?,
    );
    data.insert(
        "contracts",
        rows(
            db,
            "SELECT id, org_id, goal_id, title, NULL FROM contracts ORDER BY id",
            &["goals"],
        )?,
    );
    data.insert(
        "projects",
        rows(
            db,
            "SELECT id, org_id, contract_id, goal_id, title, NULL FROM projects ORDER BY id",
            &["contracts", "goals"],
        )?,
    );
    data.insert(
        "cases",
        rows(
            db,
            "SELECT id, org_id, project_id, pillar_id, title, hermes_task_id FROM cases ORDER BY id",
            &["projects", "pillars"],
        )?,
    );
    data.insert(
        "documents",
        rows(
            db,
            "SELECT id, org_id, project_id, case_id, title, NULL FROM documents ORDER BY id",
            &["projects", "cases"],
        )?,
    );

    // Befintlig org per (tabell, id) och förslag i samma körning.
    let mut existing: HashMap<(&str, String), String> = HashMap::new();
    for (t, rs) in &data {
        for r in rs {
            if let Some(o) = &r.org {
                existing.insert((t, r.id.clone()), o.clone());
            }
        }
    }
    let mut proposed: HashMap<(&str, String), String> = HashMap::new();
    let mut proposals: Vec<Value> = Vec::new();
    let mut without: Vec<Value> = Vec::new();
    let mut counts: BTreeMap<&str, BTreeMap<&str, usize>> = BTreeMap::new();

    for table in TABLES {
        for r in &data[table] {
            if r.org.is_some() || r.shadow {
                continue;
            }
            // (org, confidence, källa)
            let mut found: Option<(String, &str, String)> = None;
            let mut reason = String::new();
            if table == "pillars" {
                match prefix_org(&r.id) {
                    Some(o) if known.contains(o) => {
                        found = Some((o.to_string(), "säker", "pelarprefix".into()));
                    }
                    Some(o) => reason = format!("org '{o}' finns inte i orgs"),
                    None => reason = "okänt pelarprefix".into(),
                }
            } else {
                for (pt, pid) in &r.parents {
                    let key = (*pt, pid.clone());
                    if let Some(o) = existing.get(&key) {
                        found = Some((o.clone(), "säker", format!("{}:{pid}", singular(pt))));
                        break;
                    }
                    if let Some(o) = proposed.get(&key) {
                        found = Some((o.clone(), "ärvd", format!("{}:{pid}", singular(pt))));
                        break;
                    }
                }
                if found.is_none() {
                    if table == "cases" && r.parents.is_empty() {
                        let hits = orgs_in_title(&r.title, &org_ids);
                        if hits.len() == 1 {
                            found = Some((hits[0].clone(), "osäker", "titel".into()));
                        } else if hits.is_empty() {
                            reason = "ingen förälder och ingen org i titeln".into();
                        } else {
                            reason = "flera orgs i titeln".into();
                        }
                    } else if r.parents.is_empty() {
                        reason = "ingen förälder".into();
                    } else {
                        reason = "föräldern saknar org och förslag".into();
                    }
                }
            }
            match found {
                Some((org, conf, via)) => {
                    proposed.insert((table, r.id.clone()), org.clone());
                    *counts.entry(table).or_default().entry(conf).or_default() += 1;
                    proposals.push(json!({
                        "table": table,
                        "id": r.id,
                        "org_id": org,
                        "confidence": conf,
                        "källa": via,
                    }));
                }
                None => {
                    *counts.entry(table).or_default().entry("utan_förslag").or_default() += 1;
                    without.push(json!({ "table": table, "id": r.id, "skäl": reason }));
                }
            }
        }
    }
    sort_by_table_id(&mut proposals);
    sort_by_table_id(&mut without);
    let findings = json!({ "förslag": proposals, "utan_förslag": without });
    let hash = findings_hash(JOB_ORG_BACKFILL, &findings);

    let mut per_level = serde_json::Map::new();
    for table in TABLES {
        let c = counts.get(table).cloned().unwrap_or_default();
        let mut m = serde_json::Map::new();
        for k in CONFIDENCES {
            m.insert(k.into(), json!(c.get(k).copied().unwrap_or(0)));
        }
        m.insert("utan".into(), json!(c.get("utan_förslag").copied().unwrap_or(0)));
        per_level.insert(table.into(), Value::Object(m));
    }
    let json = json!({
        "job": JOB_ORG_BACKFILL,
        "findings_hash": hash,
        "förslag": findings["förslag"],
        "utan_förslag": findings["utan_förslag"],
        "antal": {
            "förslag": proposals.len(),
            "utan": without.len(),
            "per_nivå": per_level,
        },
    });

    let mut md = String::new();
    md.push_str("# org-backfill — förslag (inget tillämpat)\n\n");
    md.push_str("Förslag på `org_id` för rader där det är tomt. Att tillämpa dem flyttar staketet och är alltid en gate i E12b. Sanningen blir tabellen `tidy_proposals` i E12b; den här filen är en rendering.\n\n");
    md.push_str(&format!("findings_hash: `{hash}`\n\n"));
    md.push_str(&format!("## Förslag ({})\n\n", proposals.len()));
    md.push_str("| tabell | id | org_id | confidence | källa |\n|---|---|---|---|---|\n");
    for p in &proposals {
        md.push_str(&format!(
            "| {} | {} | {} | {} | {} |\n",
            cell(p, "table"),
            cell(p, "id"),
            cell(p, "org_id"),
            cell(p, "confidence"),
            cell(p, "källa")
        ));
    }
    md.push_str(&format!("\n## Utan förslag ({})\n\n", without.len()));
    md.push_str("| tabell | id | skäl |\n|---|---|---|\n");
    for w in &without {
        md.push_str(&format!(
            "| {} | {} | {} |\n",
            cell(w, "table"),
            cell(w, "id"),
            cell(w, "skäl")
        ));
    }

    let mut summary = vec![format!(
        "org-backfill: {} förslag, {} utan_förslag; findings_hash {hash}",
        proposals.len(),
        without.len()
    )];
    for table in TABLES {
        let c = counts.get(table).cloned().unwrap_or_default();
        let total: usize = c.values().sum();
        if total == 0 {
            continue;
        }
        summary.push(format!(
            "  {table}: säker {} · ärvd {} · osäker {} · utan_förslag {}",
            c.get("säker").copied().unwrap_or(0),
            c.get("ärvd").copied().unwrap_or(0),
            c.get("osäker").copied().unwrap_or(0),
            c.get("utan_förslag").copied().unwrap_or(0)
        ));
    }
    Ok(JobOutput {
        name: JOB_ORG_BACKFILL,
        json,
        markdown: md,
        summary,
    })
}

fn singular(table: &str) -> &str {
    match table {
        "pillars" => "pillar",
        "goals" => "goal",
        "contracts" => "contract",
        "projects" => "project",
        "cases" => "case",
        other => other,
    }
}

fn sort_by_table_id(v: &mut [Value]) {
    let order = |t: &str| TABLES.iter().position(|x| *x == t).unwrap_or(usize::MAX);
    v.sort_by(|a, b| {
        let ka = (order(a["table"].as_str().unwrap_or("")), a["id"].as_str().unwrap_or(""));
        let kb = (order(b["table"].as_str().unwrap_or("")), b["id"].as_str().unwrap_or(""));
        ka.cmp(&kb)
    });
}

// ---------------------------------------------------------------------------------------------
// M2 case-link (§6.3)
// ---------------------------------------------------------------------------------------------

fn case_link(db: &Database, kanban: Option<&Path>) -> Result<JobOutput, ScanError> {
    let cands = kanban_candidates(kanban);
    let mut found: Option<(rusqlite::Connection, Vec<crate::cardmap::Card>)> = None;
    for p in &cands {
        let Some(conn) = open_kanban_ro(p) else {
            continue;
        };
        let cards = crate::cardmap::all_cards(&conn).map_err(ScanError::other)?;
        if !cards.is_empty() {
            found = Some((conn, cards));
            break;
        }
    }
    let Some((conn, cards)) = found else {
        let searched: Vec<String> = cands.iter().map(|p| p.display().to_string()).collect();
        return Err(ScanError::new(
            EXIT_CARD_NOT_FOUND,
            format!(
                "ingen kanban.db med kort hittades (sökte: {})",
                searched.join(", ")
            ),
        ));
    };
    let case_ok = |id: &str| -> bool {
        db.conn
            .query_row(
                "SELECT hermes_task_id FROM cases WHERE id = ?1",
                params![id],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()
            .ok()
            .flatten()
            .is_some_and(|h| !h.unwrap_or_default().starts_with("hermes-t_"))
    };

    let mut proposals: Vec<Value> = Vec::new();
    let mut missing: Vec<Value> = Vec::new();
    let mut already = 0usize;
    for card in &cards {
        if card.case_id.is_some() {
            already += 1;
            continue;
        }
        let parents = linked_cards(&conn, &card.id, true);
        let hit = case_candidates(card, &parents)
            .into_iter()
            .find(|(_, id)| case_ok(id));
        if let Some((via, id)) = hit {
            proposals.push(json!({
                "card": card.id,
                "case_id": id,
                "via": via.as_str(),
            }));
        } else {
            let project = project_line(&card.body);
            missing.push(json!({
                "card": card.id,
                "tenant": card.tenant,
                "repo": repo_line(&card.body),
                "orsak": if project.is_some() { "bara projekt (Projekt:-raden)" } else { "inget ärende hittat" },
                "projekt": project,
            }));
        }
    }
    let by_card = |a: &Value, b: &Value| {
        a["card"]
            .as_str()
            .unwrap_or("")
            .cmp(b["card"].as_str().unwrap_or(""))
    };
    proposals.sort_by(by_card);
    missing.sort_by(by_card);
    let findings = json!({ "förslag": proposals, "saknar_ärende": missing });
    let hash = findings_hash(JOB_CASE_LINK, &findings);
    let json = json!({
        "job": JOB_CASE_LINK,
        "findings_hash": hash,
        "förslag": findings["förslag"],
        "saknar_ärende": findings["saknar_ärende"],
        "redan_länkat": already,
    });

    let mut md = String::new();
    md.push_str("# case-link — förslag (inget tillämpat)\n\n");
    md.push_str("Kort utan `tasks.case_id`, länkade med kortlänkskaskaden (steg 2–4). Att stämpla `case_id` görs i E12b/E12c.\n\n");
    md.push_str(&format!("findings_hash: `{hash}`\n\n"));
    md.push_str(&format!("redan länkade kort (räknas, listas inte): {already}\n\n"));
    md.push_str(&format!("## Förslag ({})\n\n", proposals.len()));
    md.push_str("| kort | case_id | via |\n|---|---|---|\n");
    for p in &proposals {
        md.push_str(&format!(
            "| {} | {} | {} |\n",
            cell(p, "card"),
            cell(p, "case_id"),
            cell(p, "via")
        ));
    }
    md.push_str(&format!("\n## Saknar ärende ({})\n\n", missing.len()));
    md.push_str("| kort | tenant | repo | orsak |\n|---|---|---|---|\n");
    for m in &missing {
        md.push_str(&format!(
            "| {} | {} | {} | {} |\n",
            cell(m, "card"),
            cell(m, "tenant"),
            cell(m, "repo"),
            cell(m, "orsak")
        ));
    }
    let summary = vec![format!(
        "case-link: {} förslag, {} saknar_ärende, {already} redan_länkat; findings_hash {hash}",
        proposals.len(),
        missing.len()
    )];
    Ok(JobOutput {
        name: JOB_CASE_LINK,
        json,
        markdown: md,
        summary,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jobs_are_validated_before_anything_runs() {
        assert!(parse_jobs(&["bogus".into()]).is_err_and(|e| e.code == 2));
        assert!(parse_jobs(&["org-backfill".into(), "bogus".into()]).is_err());
        assert!(parse_jobs(&[]).is_err());
        assert_eq!(
            parse_jobs(&["case-link".into(), "org-backfill".into()]).unwrap(),
            ["org-backfill", "case-link"]
        );
    }

    #[test]
    fn title_match_needs_whole_words() {
        let orgs = vec!["koherent".to_string(), "famille".to_string()];
        assert_eq!(orgs_in_title("Fixa baren i koherent nu", &orgs), ["koherent"]);
        assert!(orgs_in_title("koherentare", &orgs).is_empty());
        assert_eq!(orgs_in_title("Koherent-bots", &orgs), ["koherent"]);
        assert_eq!(orgs_in_title("famille och koherent", &orgs).len(), 2);
    }

    #[test]
    fn prefixes() {
        assert_eq!(prefix_org("pierre-halsa"), Some("pierre-emil"));
        assert_eq!(prefix_org("f0-okand"), None);
    }
}
