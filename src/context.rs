//! E12a — kontextkartan, serverdelen (`contracts/e12-kontextkarta.md` §2–§5).
//!
//! [`build_context`] bygger kedjan pelare → mål → kontrakt → projekt → ärende för ett ärende (eller
//! ett projekt) som JSON, **redan filtrerad** för betraktaren och tenanten. Samma funktion används av
//! REST-rutten `GET /api/v1/cases/{id}/context` och av lokalt läge i `koherent map`, så att
//! utdatat är identiskt (E12a-24).
//!
//! Fail closed (§5.2): en post visas bara om `org_id = tenant` **och** betraktaren får se den
//! (`can_view_in_org`). `org_id IS NULL` är stängt. Ett stängt hopp förmedlar ingen väg vidare: alla
//! andra nivåer i kedjan blir `—` utan id, titel eller orgnamn, och ärendets brief, grannar och
//! dokument lämnas bort. `parent_org_id` används aldrig för att vidga staketet (D5).
//!
//! Känd gräns (§5.2): servern ser inte korten (D1) och kan inte verifiera att `tenant` är kortets
//! tenant. En token som skickar fel `tenant` får den tenantens karta (lager 1 stoppar bara en
//! mänsklig betraktare som inte är medlem). Bindningen kort ↔ token hör till E12c/E12d.
//!
//! Modulen läser bara. Den skriver ingenting och startar ingen transaktion.

use crate::db::Database;
use crate::models::{Actor, Visibility};
use anyhow::Result;
use rusqlite::{OptionalExtension, params};
use serde_json::{Map, Value, json};
use std::str::FromStr;

/// Högsta antal tecken i ett värde i kartan (C4). `--full` lyfter taket.
pub const CAP: usize = 100;
/// Högsta antal grannar utan `--full`.
pub const MAX_NEIGHBOURS: usize = 4;
/// Högsta antal materialvägar utan `--full`.
pub const MAX_MATERIAL_PATHS: usize = 8;
/// Högsta antal klart-när-rader (alltid, även med `--full`).
pub const MAX_DONE_WHEN: usize = 3;

/// Utfallet av ett misslyckat bygge. REST mappar dem till 400/403/404/500.
#[derive(Debug)]
pub enum CtxError {
    /// Saknad eller okänd `tenant` (400).
    BadRequest(String),
    /// Betraktaren får inte se tenanten eller ärendet (403, generiskt).
    Forbidden,
    /// Ärendet finns inte **eller** tillhör inte tenanten (404, samma svar i båda fallen).
    NotFound,
    Internal(anyhow::Error),
}

impl From<anyhow::Error> for CtxError {
    fn from(e: anyhow::Error) -> Self {
        Self::Internal(e)
    }
}

impl From<rusqlite::Error> for CtxError {
    fn from(e: rusqlite::Error) -> Self {
        Self::Internal(e.into())
    }
}

/// Vad kartan ankras i.
#[derive(Debug, Clone, Copy)]
pub enum Anchor<'a> {
    /// Ett ärende (kortlänkskaskadens steg 1–4).
    Case(&'a str),
    /// Bara ett projekt (steg 5, `Projekt:`-raden): kedjan till och med projektet.
    Project(&'a str),
    /// Inget ärende (steg 6): bara orgraden.
    OrgOnly,
}

// ---------------------------------------------------------------------------------------------
// Text: rader ur ärendets brief (ren text, ingen databas)
// ---------------------------------------------------------------------------------------------

/// En rad som börjar med en etikett (`Klart när`, `Specifikation`, `Beror på`, …).
struct Labelled {
    /// Texten efter etiketten (för en tabellrad: andra cellen).
    rest: String,
    /// Raden är en rubrik (`## Klart när`): innehållet står på raderna under.
    heading: bool,
}

const LEAD: [char; 6] = ['|', '#', '*', '_', ' ', '\t'];

/// Känner igen `Etikett: text`, `**Etikett:** text`, `| **Etikett** | text |` och `## Etikett`.
/// `labels` är gemener. Gemener/versaler och inledande tecken spelar ingen roll.
fn labelled(line: &str, labels: &[&str]) -> Option<Labelled> {
    let trimmed = line.trim_start();
    let heading = trimmed.starts_with('#');
    let mut t = trimmed.trim_start_matches(LEAD);
    if let Some(r) = t.strip_prefix("- ") {
        t = r.trim_start_matches(LEAD);
    }
    let chars: Vec<char> = t.chars().collect();
    for label in labels {
        let n = label.chars().count();
        if chars.len() < n {
            continue;
        }
        let head: String = chars[..n].iter().collect::<String>().to_lowercase();
        if head != *label || chars.get(n).is_some_and(|c| c.is_alphanumeric()) {
            continue;
        }
        let rest: String = chars[n..].iter().collect();
        let mut r = rest.trim_start_matches(['*', '_', ' ', '\t']).to_string();
        if let Some(x) = r.strip_prefix(':') {
            r = x.trim_start_matches(['*', '_', ' ', '\t']).to_string();
        }
        if let Some(x) = r.strip_prefix('|') {
            r = first_cell(x).trim().trim_matches('*').trim().to_string();
        }
        return Some(Labelled {
            rest: r.trim().to_string(),
            heading,
        });
    }
    None
}

/// Innehållet i den första tabellcellen av `s` (efter etikettcellen) — fram till nästa `|` som
/// inte står inuti en `[[…]]`-wikilänk (en aliasad länk innehåller `|`).
fn first_cell(s: &str) -> &str {
    let mut depth = 0usize;
    for (i, c) in s.char_indices() {
        match c {
            '[' if s[i..].starts_with("[[") => depth += 1,
            ']' if s[i..].starts_with("]]") => depth = depth.saturating_sub(1),
            '|' if depth == 0 => return &s[..i],
            _ => {}
        }
    }
    s
}

/// Raderna under en etikettrad: hoppar över inledande tomrader och stannar vid tom rad, rubrik
/// eller tabellrad.
fn following<'a>(lines: &[&'a str], i: usize) -> Vec<&'a str> {
    let mut j = i + 1;
    while j < lines.len() && lines[j].trim().is_empty() {
        j += 1;
    }
    let mut out = Vec::new();
    while j < lines.len() {
        let l = lines[j];
        let t = l.trim_start();
        if t.is_empty() || t.starts_with('#') || t.starts_with('|') {
            break;
        }
        out.push(l);
        j += 1;
    }
    out
}

fn is_bullet(line: &str) -> bool {
    let t = line.trim_start();
    t.starts_with("- ") || t.starts_with("* ") || t.starts_with("• ") || numbered(t).is_some()
}

fn numbered(t: &str) -> Option<&str> {
    let digits = t.chars().take_while(char::is_ascii_digit).count();
    if digits == 0 {
        return None;
    }
    let rest = &t[digits..];
    rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") "))
}

/// Tar bort listmarkör och kryssruta: `- [ ] text` → `text`.
fn strip_bullet(line: &str) -> String {
    let mut t = line.trim();
    if let Some(r) = numbered(t) {
        t = r.trim_start();
    }
    for p in ["- [ ] ", "- [x] ", "- [X] ", "- ", "* ", "• "] {
        if let Some(r) = t.strip_prefix(p) {
            t = r.trim_start();
            break;
        }
    }
    t.to_string()
}

/// Ärendets klart-när (högst [`MAX_DONE_WHEN`] rader). Tre skrivsätt: rubrik/etikett följd av en
/// lista, `Klart när: text` på en rad, och tabellraden `| **Klart när** | a; b; c |` (cellen delas
/// vid `;`).
pub fn done_when(body: &str) -> Vec<String> {
    let lines: Vec<&str> = body.lines().collect();
    for (i, l) in lines.iter().enumerate() {
        let Some(lb) = labelled(l, &["klart när"]) else {
            continue;
        };
        let table = l.trim_start().starts_with('|');
        let mut items: Vec<String> = Vec::new();
        if table {
            items.extend(lb.rest.split(';').map(|s| s.trim().to_string()));
        } else if lb.heading || lb.rest.is_empty() {
            items.extend(following(&lines, i).into_iter().map(strip_bullet));
        } else {
            items.push(lb.rest.clone());
            items.extend(
                lines[i + 1..]
                    .iter()
                    .take_while(|n| is_bullet(n))
                    .map(|n| strip_bullet(n)),
            );
        }
        items.retain(|s| !s.is_empty());
        items.truncate(MAX_DONE_WHEN);
        return items;
    }
    Vec::new()
}

/// Delsträngar mellan backticks.
pub fn backticked(text: &str) -> Vec<String> {
    text.split('`')
        .skip(1)
        .step_by(2)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// En väg: innehåller `/` eller slutar på `.md`/`.rs`/`.toml` (…).
pub fn looks_like_path(s: &str) -> bool {
    let s = s.trim();
    !s.is_empty()
        && !s.contains(char::is_whitespace)
        && (s.contains('/')
            || [".md", ".rs", ".toml", ".sh", ".py", ".json"]
                .iter()
                .any(|e| s.ends_with(e)))
}

/// Bakåtciterade vägar i ärendets rad/rubrik `Specifikation`.
pub fn spec_paths(body: &str) -> Vec<String> {
    let lines: Vec<&str> = body.lines().collect();
    for (i, l) in lines.iter().enumerate() {
        let Some(lb) = labelled(l, &["specifikation"]) else {
            continue;
        };
        let texts: Vec<&str> = if lb.heading || lb.rest.is_empty() {
            following(&lines, i)
        } else {
            vec![l]
        };
        let mut out: Vec<String> = Vec::new();
        for t in texts {
            for p in backticked(t) {
                if looks_like_path(&p) && !out.contains(&p) {
                    out.push(p);
                }
            }
        }
        return out;
    }
    Vec::new()
}

/// Ärende-id:n på raden `Beror på:` (vanliga id:n, `` `id` `` eller `[[planning/cases/id|alias]]`).
/// Bara kandidater; databasen avgör vilka som finns och tillhör tenanten.
pub fn depends_ids(body: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for l in body.lines() {
        let Some(lb) = labelled(l, &["beror på", "beror pa"]) else {
            continue;
        };
        let mut rest = lb.rest;
        while let Some(a) = rest.find("[[") {
            let Some(b) = rest[a..].find("]]") else { break };
            let inner = rest[a + 2..a + b].to_string();
            let target = inner.split('|').next().unwrap_or("");
            if let Some(id) = target.rsplit('/').next() {
                let id = id.trim().to_string();
                if !id.is_empty() && !out.contains(&id) {
                    out.push(id);
                }
            }
            rest.replace_range(a..a + b + 2, " ");
        }
        for tok in rest.split(|c: char| c == ',' || c == ';' || c.is_whitespace()) {
            let tok = tok.trim_matches(|c: char| "`()[].*".contains(c));
            let ok = !tok.is_empty()
                && tok
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
            if ok && !out.contains(&tok.to_string()) {
                out.push(tok.to_string());
            }
        }
        break;
    }
    out
}

/// Org-agnostiskt filter (§3.2 regel 4): en väg som innehåller `products/<x>/`, `professional/<x>/`
/// eller `personal/<x>/` med `<x>` ≠ tenant tas bort.
pub fn path_allowed(path: &str, tenant: &str) -> bool {
    let comps: Vec<&str> = path.split('/').collect();
    for (i, c) in comps.iter().enumerate() {
        if matches!(*c, "products" | "professional" | "personal")
            && let Some(next) = comps.get(i + 1)
            && !next.is_empty()
            && *next != tenant
        {
            return false;
        }
    }
    true
}

/// Kapar ett värde vid [`CAP`] tecken med `…` (det kapade värdet är högst [`CAP`] tecken).
pub fn cap(s: &str, full: bool) -> String {
    if full || s.chars().count() <= CAP {
        return s.to_string();
    }
    let mut out: String = s.chars().take(CAP - 1).collect();
    out.push('…');
    out
}

fn norm_path(p: &str) -> String {
    let mut s = p.trim().trim_start_matches("./");
    if let Some(r) = s.strip_prefix("~/") {
        s = r;
    } else if let Some(r) = s.strip_prefix("/home/") {
        s = r.split_once('/').map_or(r, |(_, rest)| rest);
    }
    s.trim_matches('/').to_string()
}

fn same_path(a: &str, b: &str) -> bool {
    let (a, b) = (norm_path(a), norm_path(b));
    !a.is_empty()
        && !b.is_empty()
        && (a == b || a.ends_with(&format!("/{b}")) || b.ends_with(&format!("/{a}")))
}

// ---------------------------------------------------------------------------------------------
// Rader ur databasen
// ---------------------------------------------------------------------------------------------

struct Meta {
    org: Option<String>,
    owner: String,
    vis: Visibility,
    assignee: Option<String>,
}

fn vis(s: &str) -> Visibility {
    // Okänt värde = privat (fail closed).
    Visibility::from_str(s).unwrap_or(Visibility::Private)
}

struct PillarRow {
    id: String,
    title: String,
    meta: Meta,
}

struct GoalRow {
    id: String,
    pillar_id: Option<String>,
    title: String,
    status: String,
    date: Option<String>,
    meta: Meta,
}

struct ContractRow {
    id: String,
    goal_id: Option<String>,
    ctype: String,
    title: String,
    status: String,
    date: Option<String>,
    meta: Meta,
}

struct ProjectRow {
    id: String,
    contract_id: Option<String>,
    goal_id: Option<String>,
    pillar_id: Option<String>,
    title: String,
    status: String,
    priority: String,
    products_dir: Option<String>,
    repo_dir: Option<String>,
    meta: Meta,
}

struct CaseRow {
    id: String,
    project_id: Option<String>,
    pillar_id: Option<String>,
    title: String,
    status: String,
    priority: String,
    agent_state: String,
    body: String,
    hermes: Option<String>,
    created: String,
    meta: Meta,
}

fn load_pillar(db: &Database, id: &str) -> Result<Option<PillarRow>> {
    Ok(db
        .conn
        .query_row(
            "SELECT id, title, owner_id, visibility, org_id FROM pillars WHERE id = ?1",
            params![id],
            |r| {
                Ok(PillarRow {
                    id: r.get(0)?,
                    title: r.get(1)?,
                    meta: Meta {
                        owner: r.get(2)?,
                        vis: vis(&r.get::<_, String>(3)?),
                        org: r.get(4)?,
                        assignee: None,
                    },
                })
            },
        )
        .optional()?)
}

fn load_goal(db: &Database, id: &str) -> Result<Option<GoalRow>> {
    Ok(db
        .conn
        .query_row(
            "SELECT id, pillar_id, title, status, target_date, owner_id, visibility, org_id
             FROM goals WHERE id = ?1",
            params![id],
            |r| {
                Ok(GoalRow {
                    id: r.get(0)?,
                    pillar_id: r.get(1)?,
                    title: r.get(2)?,
                    status: r.get(3)?,
                    date: r.get(4)?,
                    meta: Meta {
                        owner: r.get(5)?,
                        vis: vis(&r.get::<_, String>(6)?),
                        org: r.get(7)?,
                        assignee: None,
                    },
                })
            },
        )
        .optional()?)
}

fn load_contract(db: &Database, id: &str) -> Result<Option<ContractRow>> {
    Ok(db
        .conn
        .query_row(
            "SELECT id, goal_id, contract_type, title, status, deadline, owner_id, visibility, org_id
             FROM contracts WHERE id = ?1",
            params![id],
            |r| {
                Ok(ContractRow {
                    id: r.get(0)?,
                    goal_id: r.get(1)?,
                    ctype: r.get(2)?,
                    title: r.get(3)?,
                    status: r.get(4)?,
                    date: r.get(5)?,
                    meta: Meta {
                        owner: r.get(6)?,
                        vis: vis(&r.get::<_, String>(7)?),
                        org: r.get(8)?,
                        assignee: None,
                    },
                })
            },
        )
        .optional()?)
}

fn load_project(db: &Database, id: &str) -> Result<Option<ProjectRow>> {
    Ok(db
        .conn
        .query_row(
            "SELECT id, contract_id, goal_id, pillar_id, title, status, priority, products_dir,
                    repo_dir, owner_id, visibility, org_id
             FROM projects WHERE id = ?1",
            params![id],
            |r| {
                Ok(ProjectRow {
                    id: r.get(0)?,
                    contract_id: r.get(1)?,
                    goal_id: r.get(2)?,
                    pillar_id: r.get(3)?,
                    title: r.get(4)?,
                    status: r.get(5)?,
                    priority: r.get(6)?,
                    products_dir: r.get(7)?,
                    repo_dir: r.get(8)?,
                    meta: Meta {
                        owner: r.get(9)?,
                        vis: vis(&r.get::<_, String>(10)?),
                        org: r.get(11)?,
                        assignee: None,
                    },
                })
            },
        )
        .optional()?)
}

const CASE_COLS: &str = "id, project_id, pillar_id, title, status, priority, agent_state, body_md,
                         hermes_task_id, created_at, owner_id, assignee_id, visibility, org_id";

fn case_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<CaseRow> {
    Ok(CaseRow {
        id: r.get(0)?,
        project_id: r.get(1)?,
        pillar_id: r.get(2)?,
        title: r.get(3)?,
        status: r.get(4)?,
        priority: r.get(5)?,
        agent_state: r.get(6)?,
        body: r.get(7)?,
        hermes: r.get(8)?,
        created: r.get(9)?,
        meta: Meta {
            owner: r.get(10)?,
            assignee: r.get(11)?,
            vis: vis(&r.get::<_, String>(12)?),
            org: r.get(13)?,
        },
    })
}

fn load_case(db: &Database, id: &str) -> Result<Option<CaseRow>> {
    Ok(db
        .conn
        .query_row(
            &format!("SELECT {CASE_COLS} FROM cases WHERE id = ?1"),
            params![id],
            case_from_row,
        )
        .optional()?)
}

fn is_shadow(hermes: Option<&str>) -> bool {
    hermes.is_some_and(|h| h.starts_with("hermes-t_"))
}

/// En nivå i kedjan.
enum Lv<T> {
    Ok(T),
    /// Ingen nyckel/rad att följa: `⚠ saknas (skäl)`.
    NoKey(String),
    /// Raden finns men tillhör inte tenanten eller får inte ses: `⚠ <nivå> ej tillgänglig…`.
    Closed,
    /// Ovanför ett stängt hopp (kan inte nås).
    Unreach,
}

struct Fence<'a> {
    db: &'a Database,
    viewer: &'a Actor,
    tenant: &'a str,
}

impl Fence<'_> {
    /// `org_id = tenant` **och** betraktaren får se raden. `org_id IS NULL` är stängt.
    fn shown(&self, m: &Meta) -> bool {
        m.org.as_deref() == Some(self.tenant)
            && self.db.can_view_in_org(
                self.viewer,
                &m.owner,
                m.vis,
                m.assignee.as_deref(),
                m.org.as_deref(),
            )
    }

    fn pillar(&self, key: Option<&str>, reason: &str) -> Result<Lv<PillarRow>> {
        let Some(k) = key else {
            return Ok(Lv::NoKey(reason.into()));
        };
        Ok(match load_pillar(self.db, k)? {
            None => Lv::NoKey(reason.into()),
            Some(p) if self.shown(&p.meta) => Lv::Ok(p),
            Some(_) => Lv::Closed,
        })
    }

    fn goal(&self, key: Option<&str>, reason: &str) -> Result<Lv<GoalRow>> {
        let Some(k) = key else {
            return Ok(Lv::NoKey(reason.into()));
        };
        Ok(match load_goal(self.db, k)? {
            None => Lv::NoKey(reason.into()),
            Some(g) if self.shown(&g.meta) => Lv::Ok(g),
            Some(_) => Lv::Closed,
        })
    }

    fn contract(&self, key: Option<&str>, reason: &str) -> Result<Lv<ContractRow>> {
        let Some(k) = key else {
            return Ok(Lv::NoKey(reason.into()));
        };
        Ok(match load_contract(self.db, k)? {
            None => Lv::NoKey(reason.into()),
            Some(c) if self.shown(&c.meta) => Lv::Ok(c),
            Some(_) => Lv::Closed,
        })
    }

    fn project(&self, key: Option<&str>, reason: &str) -> Result<Lv<ProjectRow>> {
        let Some(k) = key else {
            return Ok(Lv::NoKey(reason.into()));
        };
        Ok(match load_project(self.db, k)? {
            None => Lv::NoKey(reason.into()),
            Some(p) if self.shown(&p.meta) => Lv::Ok(p),
            Some(_) => Lv::Closed,
        })
    }

    /// Ett annat ärende (granne): i tenanten, synligt och inte ett skuggärende.
    fn case_visible(&self, c: &CaseRow) -> bool {
        !is_shadow(c.hermes.as_deref()) && self.shown(&c.meta)
    }
}

// ---------------------------------------------------------------------------------------------
// JSON för kedjan
// ---------------------------------------------------------------------------------------------

fn entry(level: &str, state: &str, open: bool) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("level".into(), json!(level));
    m.insert("state".into(), json!(state));
    m.insert("open".into(), json!(open));
    m
}

fn put(m: &mut Map<String, Value>, k: &str, v: Option<&str>) {
    if let Some(v) = v {
        m.insert(k.into(), json!(v));
    }
}

fn hidden<T>(level: &str, lv: &Lv<T>, any_closed: bool) -> Option<Value> {
    match lv {
        Lv::Closed => Some(Value::Object(entry(level, "closed", false))),
        Lv::NoKey(reason) if !any_closed => {
            let mut e = entry(level, "missing", true);
            e.insert("reason".into(), json!(reason));
            Some(Value::Object(e))
        }
        Lv::Ok(_) if !any_closed => None,
        _ => Some(Value::Object(entry(level, "blank", false))),
    }
}

fn is_closed<T>(lv: &Lv<T>) -> bool {
    matches!(lv, Lv::Closed)
}

fn org_entry(org: &crate::models::OrgRecord) -> Value {
    let mut e = entry("org", "ok", true);
    e.insert("id".into(), json!(org.id));
    e.insert("bucket".into(), json!(org.bucket));
    e.insert("kind".into(), json!(org.kind));
    e.insert("status".into(), json!(org.status));
    e.insert("members".into(), json!(org.members));
    put(&mut e, "root_dir", org.root_dir.as_deref());
    Value::Object(e)
}

fn head(db: &Database, kind: &str, id: &str, level: &str) -> Value {
    let row: Option<(i64, Option<String>)> = if db.has_table("text_heads").unwrap_or(false) {
        db.conn
            .query_row(
                "SELECT version, content_hash FROM text_heads WHERE kind = ?1 AND entity_id = ?2",
                params![kind, id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .ok()
            .flatten()
    } else {
        None
    };
    match row {
        Some((v, h)) => {
            let hash12: Option<String> = h.map(|h| h.chars().take(12).collect());
            json!({ "level": level, "version": v, "hash12": hash12 })
        }
        None => json!({ "level": level, "version": null, "hash12": null }),
    }
}

// ---------------------------------------------------------------------------------------------
// Bygget
// ---------------------------------------------------------------------------------------------

/// Bygger kontextens serverdel (`chain`, `done_when`, `material` (spec + docs), `neighbours`,
/// `freshness`, `truncated`). `full` lyfter bara grannarnas tak, aldrig staketet.
pub fn build_context(
    db: &Database,
    viewer: &Actor,
    anchor: Anchor<'_>,
    tenant: &str,
    full: bool,
) -> Result<Value, CtxError> {
    let tenant = tenant.trim();
    if tenant.is_empty() {
        return Err(CtxError::BadRequest("tenant saknas".into()));
    }
    let org = db
        .get_org(tenant)?
        .ok_or_else(|| CtxError::BadRequest("okänd tenant".into()))?;
    // Lager 1 (person): en människa som inte är medlem får nej innan någon post läses.
    if viewer.kind == "human" && !org.members.iter().any(|m| m == &viewer.id) {
        return Err(CtxError::Forbidden);
    }
    let fence = Fence { db, viewer, tenant };

    // Ankaret måste finnas, höra till tenanten och få ses (samma 404 för "finns inte" och "annan org").
    let mut case: Option<CaseRow> = None;
    let mut anchor_project: Option<ProjectRow> = None;
    match anchor {
        Anchor::Case(id) => {
            let c = load_case(db, id)?.ok_or(CtxError::NotFound)?;
            if is_shadow(c.hermes.as_deref()) || c.meta.org.as_deref() != Some(tenant) {
                return Err(CtxError::NotFound);
            }
            if !fence.shown(&c.meta) {
                return Err(CtxError::Forbidden);
            }
            case = Some(c);
        }
        Anchor::Project(id) => {
            let p = load_project(db, id)?.ok_or(CtxError::NotFound)?;
            if p.meta.org.as_deref() != Some(tenant) {
                return Err(CtxError::NotFound);
            }
            if !fence.shown(&p.meta) {
                return Err(CtxError::Forbidden);
            }
            anchor_project = Some(p);
        }
        Anchor::OrgOnly => {}
    }

    let mut chain: Vec<Value> = vec![org_entry(&org)];
    let mut done: Vec<String> = Vec::new();
    let mut spec: Vec<String> = Vec::new();
    let mut neighbours: Vec<Value> = Vec::new();
    let mut heads: Vec<Value> = Vec::new();
    let mut counts = (0usize, 0usize, 0usize);
    let mut stale: Vec<String> = Vec::new();
    let mut missing: Vec<String> = Vec::new();
    let mut warn_spec: Vec<String> = Vec::new();

    if !matches!(anchor, Anchor::OrgOnly) {
        // Nedifrån och upp (§2.1): ärende → projekt → kontrakt → mål → pelare.
        let project_lv: Lv<ProjectRow> = match (&case, anchor_project) {
            (_, Some(p)) => Lv::Ok(p),
            (Some(c), None) => fence.project(c.project_id.as_deref(), "ärende utan projekt")?,
            (None, None) => Lv::NoKey("projekt saknas".into()),
        };
        let contract_lv: Lv<ContractRow> = match &project_lv {
            Lv::Ok(p) => fence.contract(p.contract_id.as_deref(), "projekt utan kontrakt")?,
            Lv::NoKey(_) => Lv::NoKey("projekt saknas".into()),
            _ => Lv::Unreach,
        };
        let goal_lv: Lv<GoalRow> = match (&contract_lv, &project_lv) {
            (Lv::Ok(c), Lv::Ok(p)) => fence.goal(
                c.goal_id.as_deref().or(p.goal_id.as_deref()),
                "kontrakt utan mål",
            )?,
            (Lv::NoKey(_), Lv::Ok(p)) => fence.goal(p.goal_id.as_deref(), "projekt utan mål")?,
            (Lv::NoKey(_), _) => Lv::NoKey("projekt saknas".into()),
            _ => Lv::Unreach,
        };
        let case_pillar = case.as_ref().and_then(|c| c.pillar_id.as_deref());
        let project_pillar = match &project_lv {
            Lv::Ok(p) => p.pillar_id.as_deref(),
            _ => None,
        };
        let pillar_lv: Lv<PillarRow> = match &goal_lv {
            Lv::Ok(g) => fence.pillar(
                g.pillar_id
                    .as_deref()
                    .or(case_pillar)
                    .or(project_pillar),
                "mål utan pelare",
            )?,
            Lv::NoKey(_) => fence.pillar(case_pillar.or(project_pillar), "mål saknas")?,
            _ => Lv::Unreach,
        };

        let any_closed = is_closed(&pillar_lv)
            || is_closed(&goal_lv)
            || is_closed(&contract_lv)
            || is_closed(&project_lv);

        // --- chain -------------------------------------------------------------------------
        match &pillar_lv {
            Lv::Ok(p) if !any_closed => {
                let mut e = entry("pillar", "ok", true);
                e.insert("id".into(), json!(p.id));
                e.insert("title".into(), json!(p.title));
                chain.push(Value::Object(e));
                heads.push(head(db, "pillar", &p.id, "pillar"));
            }
            other => chain.push(hidden("pillar", other, any_closed).unwrap_or(Value::Null)),
        }
        match &goal_lv {
            Lv::Ok(g) if !any_closed => {
                let mut e = entry("goal", "ok", true);
                e.insert("id".into(), json!(g.id));
                e.insert("title".into(), json!(g.title));
                e.insert("status".into(), json!(g.status));
                put(&mut e, "date", g.date.as_deref());
                chain.push(Value::Object(e));
                heads.push(head(db, "goal", &g.id, "goal"));
            }
            other => chain.push(hidden("goal", other, any_closed).unwrap_or(Value::Null)),
        }
        match &contract_lv {
            Lv::Ok(c) if !any_closed => {
                let mut e = entry("contract", "ok", true);
                e.insert("id".into(), json!(c.id));
                e.insert("title".into(), json!(c.title));
                e.insert("contract_type".into(), json!(c.ctype));
                e.insert("status".into(), json!(c.status));
                put(&mut e, "date", c.date.as_deref());
                chain.push(Value::Object(e));
                heads.push(head(db, "contract", &c.id, "contract"));
            }
            other => chain.push(hidden("contract", other, any_closed).unwrap_or(Value::Null)),
        }
        match &project_lv {
            Lv::Ok(p) if !any_closed => {
                let mut e = entry("project", "ok", true);
                e.insert("id".into(), json!(p.id));
                e.insert("title".into(), json!(p.title));
                e.insert("status".into(), json!(p.status));
                e.insert("priority".into(), json!(p.priority));
                put(&mut e, "products_dir", p.products_dir.as_deref());
                put(&mut e, "repo_dir", p.repo_dir.as_deref());
                chain.push(Value::Object(e));
                heads.push(head(db, "project", &p.id, "project"));
            }
            other => chain.push(hidden("project", other, any_closed).unwrap_or(Value::Null)),
        }
        match (&case, any_closed) {
            (Some(c), false) => {
                let mut e = entry("case", "ok", true);
                e.insert("id".into(), json!(c.id));
                e.insert("title".into(), json!(c.title));
                e.insert("status".into(), json!(c.status));
                e.insert("agent_state".into(), json!(c.agent_state));
                e.insert("priority".into(), json!(c.priority));
                chain.push(Value::Object(e));
                heads.push(head(db, "case", &c.id, "case"));
            }
            (Some(_), true) => chain.push(Value::Object(entry("case", "blank", false))),
            (None, _) => {
                let mut e = entry("case", "missing", true);
                e.insert("reason".into(), json!("kortet saknar ärende"));
                chain.push(Value::Object(e));
            }
        }

        // --- det som hänger på ett öppet ärende/projekt ---------------------------------------
        if !any_closed {
            if let Some(c) = &case {
                done = done_when(&c.body);
                spec = spec_paths(&c.body)
                    .into_iter()
                    .filter(|p| path_allowed(p, tenant))
                    .collect();
            }
            // Dokument: bara tenantens, och bara de som ärendet (om det finns) får ses.
            let tenant_docs = tenant_documents(&fence)?;
            for p in &spec {
                if !tenant_docs.iter().any(|(path, _, _)| same_path(path, p)) {
                    warn_spec.push(p.clone());
                }
            }
            if let Lv::Ok(p) = &project_lv {
                for (path, state, _) in tenant_docs
                    .iter()
                    .filter(|(_, _, pid)| pid.as_deref() == Some(p.id.as_str()))
                {
                    match state.as_str() {
                        "fresh" => counts.0 += 1,
                        "stale" => {
                            counts.1 += 1;
                            stale.push(path.clone());
                        }
                        _ => {
                            counts.2 += 1;
                            missing.push(path.clone());
                        }
                    }
                }
            }
            neighbours = case_neighbours(&fence, case.as_ref(), &project_lv)?;
        }
    }

    let total_neighbours = neighbours.len();
    let mut truncated_neighbours = 0usize;
    if !full && total_neighbours > MAX_NEIGHBOURS {
        truncated_neighbours = total_neighbours - MAX_NEIGHBOURS;
        neighbours.truncate(MAX_NEIGHBOURS);
    }

    let mut material: Vec<Value> = Vec::new();
    if !spec.is_empty() {
        material.push(json!({ "kind": "spec", "paths": spec, "warn": warn_spec }));
    }
    material.push(json!({
        "kind": "docs",
        "fresh": counts.0,
        "stale": stale,
        "missing": missing,
    }));

    Ok(json!({
        "tenant": tenant,
        "viewer": viewer.id,
        "chain": chain,
        "done_when": done,
        "material": material,
        "neighbours": neighbours,
        "freshness": {
            "heads": heads,
            "documents": { "fresh": counts.0, "stale": counts.1, "missing": counts.2 },
        },
        "truncated": { "material": 0, "neighbours": truncated_neighbours },
    }))
}

/// `(file_path, freshness_state, project_id)` för tenantens synliga dokument, sorterade på väg.
fn tenant_documents(f: &Fence<'_>) -> Result<Vec<(String, String, Option<String>)>> {
    let mut stmt = f.db.conn.prepare(
        "SELECT file_path, freshness_state, project_id, case_id FROM documents
         WHERE org_id = ?1 ORDER BY file_path, id",
    )?;
    let rows = stmt.query_map(params![f.tenant], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, Option<String>>(2)?,
            r.get::<_, Option<String>>(3)?,
        ))
    })?;
    let mut out = Vec::new();
    for r in rows {
        let (path, state, project, case_id) = r?;
        if let Some(cid) = case_id {
            // Ett dokument följer sitt ärende: ärendet måste finnas, höra till tenanten och synas.
            match load_case(f.db, &cid)? {
                Some(c) if f.case_visible(&c) => {}
                _ => continue,
            }
        }
        out.push((path, state, project));
    }
    Ok(out)
}

/// Ärende-grannar (§3.2 regel 5): `depends_on` (raden `Beror på:`), därefter `sibling` (samma
/// projekt och org; aktiva före stängda, senast skapade först). Skuggärenden räknas inte.
fn case_neighbours(
    f: &Fence<'_>,
    case: Option<&CaseRow>,
    project: &Lv<ProjectRow>,
) -> Result<Vec<Value>> {
    let Some(case) = case else {
        return Ok(Vec::new());
    };
    let mut out: Vec<Value> = Vec::new();
    let mut seen: Vec<String> = vec![case.id.clone()];
    for dep in depends_ids(&case.body) {
        if seen.contains(&dep) {
            continue;
        }
        if let Some(c) = load_case(f.db, &dep)?
            && f.case_visible(&c)
        {
            out.push(json!({
                "relation": "depends_on",
                "id": c.id,
                "title": c.title,
                "status": c.status,
            }));
            seen.push(c.id);
        }
    }
    if let Lv::Ok(p) = project {
        let mut stmt = f.db.conn.prepare(&format!(
            "SELECT {CASE_COLS} FROM cases WHERE project_id = ?1 AND org_id = ?2"
        ))?;
        let rows = stmt.query_map(params![p.id, f.tenant], case_from_row)?;
        let mut sib: Vec<CaseRow> = Vec::new();
        for r in rows {
            let c = r?;
            if !seen.contains(&c.id) && f.case_visible(&c) {
                sib.push(c);
            }
        }
        sib.sort_by(|a, b| {
            let (ac, bc) = (a.status == "closed", b.status == "closed");
            ac.cmp(&bc)
                .then_with(|| b.created.cmp(&a.created))
                .then_with(|| a.id.cmp(&b.id))
        });
        for c in sib {
            out.push(json!({
                "relation": "sibling",
                "id": c.id,
                "title": c.title,
                "status": c.status,
            }));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn done_when_heading_list_label_and_table() {
        let b = "Intro\n\n## Klart när\n- [ ] Ett\n- Två\n- Tre\n- Fyra\n\nBeror på: x\n";
        assert_eq!(done_when(b), ["Ett", "Två", "Tre"]);
        let b = "klart när:\n- A\n- B\n";
        assert_eq!(done_when(b), ["A", "B"]);
        let b = "Klart när: Allt\n- mer\n";
        assert_eq!(done_when(b), ["Allt", "mer"]);
        let b = "| **Klart när** | a; b; c; d |\n| **Roll** | x |\n";
        assert_eq!(done_when(b), ["a", "b", "c"]);
        assert!(done_when("Bara text").is_empty());
    }

    #[test]
    fn spec_and_depends_in_both_notations() {
        let b = "Specifikation: `contracts/e1.md` · `src/a.rs`\n";
        assert_eq!(spec_paths(b), ["contracts/e1.md", "src/a.rs"]);
        let b = "| **Specifikation** | `~/src/koherent/contracts/e11.md` (skrivs först) |\n";
        assert_eq!(spec_paths(b), ["~/src/koherent/contracts/e11.md"]);
        let b = "## Specifikation\n- `a/b.md`\n\nannat `x/y.md`\n";
        assert_eq!(spec_paths(b), ["a/b.md"]);
        assert_eq!(depends_ids("Beror på: a-1, b-2"), ["a-1", "b-2"]);
        assert_eq!(
            depends_ids("| **Beror på** | [[planning/cases/c-3|C3]] |"),
            ["c-3"]
        );
    }

    #[test]
    fn org_filter_and_cap() {
        assert!(path_allowed("products/koherent/x.md", "koherent"));
        assert!(!path_allowed("~/Documents/Pierre-Emil/products/acme/x.md", "koherent"));
        assert!(!path_allowed("personal/solveig/dagbok.md", "koherent"));
        assert!(path_allowed("contracts/e12.md", "koherent"));
        let long = "x".repeat(300);
        let c = cap(&long, false);
        assert_eq!(c.chars().count(), CAP);
        assert!(c.ends_with('…'));
        assert_eq!(cap(&long, true).len(), 300);
    }
}
