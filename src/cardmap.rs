//! E12a — `koherent map <kort>`: kortlänkskaskaden, kartans rendering och kanalerna
//! (lokalt läge, REST-klient) (`contracts/e12-kontextkarta.md` §3, §4).
//!
//! Kortets fakta läses ur en `kanban.db` **skrivskyddat** (C2: ingen init, inga migreringar, ingen
//! fil skapas). Kedjan kommer ur [`crate::context::build_context`], lokalt eller över
//! `GET /api/v1/cases/{id}/context`. Kartan skrivs aldrig någonstans: den går till stdout.
//!
//! Rad → källa (§3.2 regel 10):
//!
//! | Rad                         | Källa                                                              |
//! |-----------------------------|--------------------------------------------------------------------|
//! | huvud                       | `tasks.id/assignee`, tenant (`tasks.tenant`), betraktaren, dagens datum |
//! | Org                         | `orgs` (via kontexten)                                            |
//! | Pelare/Mål/Kontrakt/Projekt/Ärende | FK-kedjan i `pillars/goals/contracts/projects/cases` (kontexten) |
//! | Kort                        | `tasks.*`, raderna `Gate:`/`Reviews:`/`Repo:` i bodyn, `task_links` |
//! | KLART NÄR                   | `cases.body_md` (kontexten)                                       |
//! | MATERIAL spec/docs          | `cases.body_md` + `documents` (kontexten)                         |
//! | MATERIAL läs/repo/produkt   | kortets `## Läs först`, `Repo:`, `projects.products_dir`          |
//! | GRANNAR                     | `task_links` (kort) + `Beror på`/syskonärenden (kontexten)        |
//! | STAKET                      | kortets `Repo:`, produktroten, arbetsytan (information, inget tvång) |
//! | FÄRSKHET                    | `text_heads` + `documents.freshness_state` (kontexten)            |

use crate::client::RemoteConfig;
use crate::context::{
    Anchor, CAP, CtxError, MAX_MATERIAL_PATHS, MAX_NEIGHBOURS, build_context, cap, looks_like_path,
    path_allowed,
};
use crate::db::Database;
use crate::models::Actor;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Exitkoder (§4.1).
pub const EXIT_ARGS: u8 = 2;
pub const EXIT_CARD_NOT_FOUND: u8 = 3;
pub const EXIT_DENIED: u8 = 4;
pub const EXIT_UNREACHABLE: u8 = 5;
pub const EXIT_NO_TENANT: u8 = 6;

/// Ett fel som bär sin exitkod.
#[derive(Debug)]
pub struct MapError {
    pub code: u8,
    pub msg: String,
}

impl MapError {
    pub fn new(code: u8, msg: impl Into<String>) -> Self {
        Self {
            code,
            msg: msg.into(),
        }
    }
    fn other(e: impl std::fmt::Display) -> Self {
        Self::new(1, e.to_string())
    }
    fn denied(tenant: &str) -> Self {
        Self::new(EXIT_DENIED, format!("Åtkomst nekad för tenant {tenant}"))
    }
}

impl std::fmt::Display for MapError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.msg)
    }
}

impl std::error::Error for MapError {}

// ---------------------------------------------------------------------------------------------
// Kortet (kanban.db, skrivskyddat)
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct Card {
    pub id: String,
    pub title: String,
    pub assignee: Option<String>,
    pub status: String,
    pub tenant: Option<String>,
    pub workspace_kind: Option<String>,
    pub workspace_path: Option<String>,
    pub branch: Option<String>,
    pub body: String,
    pub idempotency_key: Option<String>,
    pub case_id: Option<String>,
    pub created_at: i64,
}

/// Sökvägsordning (C2): `--kanban-db`, `KOHERENT_HERMES_KANBAN_DB`, `HERMES_KANBAN_DB`,
/// `~/.hermes/kanban.db`. Deduplicerad.
pub fn kanban_candidates(explicit: Option<&Path>) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut push = |p: PathBuf| {
        if !p.as_os_str().is_empty() && !out.contains(&p) {
            out.push(p);
        }
    };
    if let Some(p) = explicit {
        push(p.to_path_buf());
    }
    for var in ["KOHERENT_HERMES_KANBAN_DB", "HERMES_KANBAN_DB"] {
        if let Ok(v) = std::env::var(var)
            && !v.trim().is_empty()
        {
            push(PathBuf::from(v));
        }
    }
    if let Some(h) = std::env::var_os("HOME") {
        push(PathBuf::from(h).join(".hermes/kanban.db"));
    }
    out
}

/// Öppnar en kanban-databas skrivskyddat. `None` när filen saknas eller inte går att öppna.
pub fn open_kanban_ro(path: &Path) -> Option<Connection> {
    if !path.is_file() {
        return None;
    }
    let c = crate::db::open_ro_connection(path).ok()?;
    c.busy_timeout(std::time::Duration::from_secs(5)).ok()?;
    Some(c)
}

fn columns(conn: &Connection, table: &str) -> HashSet<String> {
    let Ok(mut stmt) = conn.prepare(&format!("PRAGMA table_info({table})")) else {
        return HashSet::new();
    };
    stmt.query_map([], |r| r.get::<_, String>(1))
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default()
}

const CARD_COLS: [&str; 12] = [
    "id",
    "title",
    "body",
    "assignee",
    "status",
    "tenant",
    "workspace_kind",
    "workspace_path",
    "branch_name",
    "idempotency_key",
    "case_id",
    "created_at",
];

fn card_select(conn: &Connection) -> Option<String> {
    let cols = columns(conn, "tasks");
    if !cols.contains("id") {
        return None;
    }
    let list: Vec<String> = CARD_COLS
        .iter()
        .map(|c| {
            if cols.contains(*c) {
                (*c).to_string()
            } else {
                format!("NULL AS {c}")
            }
        })
        .collect();
    Some(format!("SELECT {} FROM tasks", list.join(", ")))
}

fn card_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Card> {
    let nz = |s: Option<String>| s.filter(|x| !x.trim().is_empty());
    Ok(Card {
        id: r.get(0)?,
        title: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
        body: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
        assignee: nz(r.get(3)?),
        status: r.get::<_, Option<String>>(4)?.unwrap_or_default(),
        tenant: nz(r.get(5)?),
        workspace_kind: nz(r.get(6)?),
        workspace_path: nz(r.get(7)?),
        branch: nz(r.get(8)?),
        idempotency_key: nz(r.get(9)?),
        case_id: nz(r.get(10)?),
        created_at: r.get::<_, Option<i64>>(11)?.unwrap_or(0),
    })
}

/// Alla kort i en kanban-databas (skannern).
pub fn all_cards(conn: &Connection) -> rusqlite::Result<Vec<Card>> {
    let Some(sel) = card_select(conn) else {
        return Ok(Vec::new());
    };
    let mut stmt = conn.prepare(&format!("{sel} ORDER BY created_at, id"))?;
    let rows = stmt.query_map([], card_from_row)?;
    rows.collect()
}

fn card_by_id(conn: &Connection, id: &str) -> Option<Card> {
    let sel = card_select(conn)?;
    conn.query_row(&format!("{sel} WHERE id = ?1"), params![id], card_from_row)
        .ok()
}

/// Direkta föräldrar (äldst först) respektive barn (äldst först) via `task_links`.
pub fn linked_cards(conn: &Connection, id: &str, parents: bool) -> Vec<Card> {
    let (sel, other) = if parents {
        ("parent_id", "child_id")
    } else {
        ("child_id", "parent_id")
    };
    if columns(conn, "task_links").is_empty() {
        return Vec::new();
    }
    let Ok(mut stmt) = conn.prepare(&format!("SELECT {sel} FROM task_links WHERE {other} = ?1"))
    else {
        return Vec::new();
    };
    let ids: Vec<String> = stmt
        .query_map(params![id], |r| r.get::<_, String>(0))
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default();
    let mut cards: Vec<Card> = ids.iter().filter_map(|i| card_by_id(conn, i)).collect();
    cards.sort_by(|a, b| a.created_at.cmp(&b.created_at).then(a.id.cmp(&b.id)));
    cards
}

/// Letar kortet i kandidaterna i ordning; första träffen gäller.
pub fn find_card(cands: &[PathBuf], id: &str) -> Result<(Card, Vec<Card>, Vec<Card>), MapError> {
    for p in cands {
        let Some(conn) = open_kanban_ro(p) else {
            continue;
        };
        if let Some(card) = card_by_id(&conn, id) {
            let parents = linked_cards(&conn, id, true);
            let children = linked_cards(&conn, id, false);
            return Ok((card, parents, children));
        }
    }
    let searched: Vec<String> = cands.iter().map(|p| p.display().to_string()).collect();
    Err(MapError::new(
        EXIT_CARD_NOT_FOUND,
        format!(
            "kortet {id} finns inte i någon kanban.db (sökte: {})",
            searched.join(", ")
        ),
    ))
}

// ---------------------------------------------------------------------------------------------
// Rader ur kortets body
// ---------------------------------------------------------------------------------------------

/// Värdet efter `Nyckel:` på den första raden som börjar med nyckeln (versaler/gemener och
/// inledande blanksteg spelar ingen roll).
pub fn body_line(body: &str, key: &str) -> Option<String> {
    for l in body.lines() {
        let t = l.trim_start();
        let n = key.chars().count();
        let head: String = t.chars().take(n).collect();
        if head.eq_ignore_ascii_case(key)
            && let Some(rest) = t
                .chars()
                .skip(n)
                .collect::<String>()
                .trim_start()
                .strip_prefix(':')
        {
            return Some(rest.trim().to_string());
        }
    }
    None
}

fn first_word(s: &str) -> Option<String> {
    s.split_whitespace()
        .next()
        .map(|w| w.trim_matches(|c: char| c == ',' || c == ';').to_string())
        .filter(|w| !w.is_empty())
}

/// `Case: <id>` → id (första ordet).
pub fn case_line(body: &str) -> Option<String> {
    body_line(body, "case").and_then(|v| first_word(&v))
}

/// `Projekt: <id>` → id.
pub fn project_line(body: &str) -> Option<String> {
    body_line(body, "projekt").and_then(|v| first_word(&v))
}

/// `Repo:`-värdet (första ordet; resten av raden är kommentar).
pub fn repo_line(body: &str) -> Option<String> {
    body_line(body, "repo").and_then(|v| first_word(&v))
}

/// Vägar under `## Läs först` (backticks, annars vägliknande ord).
pub fn read_first(body: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut inside = false;
    for l in body.lines() {
        let t = l.trim_start();
        if t.starts_with('#') {
            inside = t
                .trim_start_matches('#')
                .trim()
                .eq_ignore_ascii_case("läs först");
            continue;
        }
        if !inside {
            continue;
        }
        let mut found = crate::context::backticked(l)
            .into_iter()
            .filter(|p| looks_like_path(p))
            .collect::<Vec<_>>();
        if found.is_empty() {
            found = l
                .split(|c: char| c.is_whitespace() || c == ',')
                .map(|w| {
                    w.trim_matches(|c: char| "`()[]*;:".contains(c))
                        .trim_end_matches('.')
                        .to_string()
                })
                .filter(|w| looks_like_path(w))
                .collect();
        }
        for p in found {
            if !out.contains(&p) {
                out.push(p);
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Kortlänkskaskaden (§3.1)
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Via {
    CaseId,
    CaseLine,
    IdempotencyKey,
    ParentCard,
    ProjectLine,
    None,
}

impl Via {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CaseId => "case_id",
            Self::CaseLine => "case_line",
            Self::IdempotencyKey => "idempotency_key",
            Self::ParentCard => "parent_card",
            Self::ProjectLine => "project_line",
            Self::None => "none",
        }
    }
}

/// Ärende-id:n ur `koherent:<id>`-nyckeln. Nyckeln får ha ett suffix (`koherent:<id>:<jobb>`):
/// hela resten provas först, därefter delen före första `:`.
fn idempotency_ids(key: &str) -> Vec<String> {
    let Some(rest) = key.trim().strip_prefix("koherent:") else {
        return Vec::new();
    };
    let mut out = vec![rest.to_string()];
    if let Some((head, _)) = rest.split_once(':')
        && !head.is_empty()
    {
        out.push(head.to_string());
    }
    out
}

fn own_steps(card: &Card, via_line: Via, via_key: Via, via_id: Via) -> Vec<(Via, String)> {
    let mut v: Vec<(Via, String)> = Vec::new();
    if let Some(id) = &card.case_id {
        v.push((via_id, id.clone()));
    }
    if let Some(id) = case_line(&card.body) {
        v.push((via_line, id));
    }
    if let Some(k) = &card.idempotency_key {
        for id in idempotency_ids(k) {
            v.push((via_key, id));
        }
    }
    v
}

/// Kandidaterna för steg 1–4 i ordning; ett id som redan finns tidigare i listan hoppas över.
/// Föräldrakorten (steg 4) räknas en nivå djupt, äldst först.
pub fn case_candidates(card: &Card, parents: &[Card]) -> Vec<(Via, String)> {
    let mut all = own_steps(card, Via::CaseLine, Via::IdempotencyKey, Via::CaseId);
    for p in parents {
        all.extend(own_steps(
            p,
            Via::ParentCard,
            Via::ParentCard,
            Via::ParentCard,
        ));
    }
    let mut seen: HashSet<String> = HashSet::new();
    all.retain(|(_, id)| seen.insert(id.clone()));
    all
}

// ---------------------------------------------------------------------------------------------
// Källor till kedjan: lokal databas eller server
// ---------------------------------------------------------------------------------------------

pub enum Outcome {
    Hit(Value),
    /// 404: finns inte eller tillhör inte tenanten.
    Miss,
    /// 403.
    Denied,
    /// 400.
    Bad(String),
}

pub trait Source {
    fn viewer(&self) -> Result<String, MapError>;
    fn context(&self, anchor: Anchor<'_>, tenant: &str, full: bool) -> Result<Outcome, MapError>;
}

/// Lokalt läge (P52 före cutover): samma byggfunktion som REST-handlern.
pub struct LocalSource<'a> {
    pub db: &'a Database,
    pub viewer: &'a Actor,
}

impl Source for LocalSource<'_> {
    fn viewer(&self) -> Result<String, MapError> {
        Ok(self.viewer.id.clone())
    }

    fn context(&self, anchor: Anchor<'_>, tenant: &str, full: bool) -> Result<Outcome, MapError> {
        match build_context(self.db, self.viewer, anchor, tenant, full) {
            Ok(v) => Ok(Outcome::Hit(v)),
            Err(CtxError::NotFound) => Ok(Outcome::Miss),
            Err(CtxError::Forbidden) => Ok(Outcome::Denied),
            Err(CtxError::BadRequest(m)) => Ok(Outcome::Bad(m)),
            Err(CtxError::Internal(e)) => Err(MapError::other(format!("{e:#}"))),
        }
    }
}

/// Klientläge: kedjan hämtas från servern med tokenens person.
pub struct RemoteSource<'a> {
    pub cfg: &'a RemoteConfig,
}

fn unreachable_err(e: &crate::client::ClientError) -> MapError {
    MapError::new(EXIT_UNREACHABLE, format!("servern onåbar: {e}"))
}

impl Source for RemoteSource<'_> {
    fn viewer(&self) -> Result<String, MapError> {
        crate::watch::resolve_actor(self.cfg).map_err(|e| {
            match e.downcast_ref::<crate::client::ClientError>() {
                Some(ce @ crate::client::ClientError::Network(_)) => unreachable_err(ce),
                _ => MapError::other(format!("{e:#}")),
            }
        })
    }

    fn context(&self, anchor: Anchor<'_>, tenant: &str, full: bool) -> Result<Outcome, MapError> {
        let q = |extra: &[(&str, &str)]| {
            let mut pairs: Vec<(&str, &str)> = vec![("tenant", tenant)];
            pairs.extend_from_slice(extra);
            if full {
                pairs.push(("full", "1"));
            }
            serde_urlencoded::to_string(&pairs).unwrap_or_default()
        };
        let path = match anchor {
            Anchor::Case(id) => format!(
                "/api/v1/cases/{}/context?{}",
                crate::client::seg(id),
                q(&[])
            ),
            Anchor::Project(id) => format!("/api/v1/context?{}", q(&[("project", id)])),
            Anchor::OrgOnly => format!("/api/v1/context?{}", q(&[])),
        };
        let resp = self
            .cfg
            .request("GET", &path, None)
            .map_err(|e| unreachable_err(&e))?;
        let parsed: Option<Value> = serde_json::from_slice(&resp.body).ok();
        let err_text = || {
            parsed
                .as_ref()
                .and_then(|v| v.get("error"))
                .and_then(Value::as_str)
                .unwrap_or("okänt fel")
                .to_string()
        };
        match resp.status {
            200..=299 => match parsed.as_ref().and_then(|v| v.get("context")) {
                Some(c) => Ok(Outcome::Hit(c.clone())),
                None => Err(MapError::other("servern svarade utan kontext")),
            },
            400 => Ok(Outcome::Bad(err_text())),
            401 => Err(MapError::other(format!(
                "servern avvisade tokenen: {}",
                err_text()
            ))),
            403 => Ok(Outcome::Denied),
            404 => Ok(Outcome::Miss),
            s => Err(MapError::other(format!(
                "servern svarade HTTP {s}: {}",
                err_text()
            ))),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Bygget
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct MapOpts {
    pub task: String,
    pub full: bool,
    pub tenant: Option<String>,
    pub kanban_db: Option<PathBuf>,
    pub vault_dir: Option<PathBuf>,
}

/// Ett färdigt svar: JSON (§2.2) och markdown (§3.2).
pub struct MapOutput {
    pub json: Value,
    pub markdown: String,
}

fn home() -> Option<String> {
    std::env::var("HOME").ok().filter(|h| !h.is_empty())
}

fn vault_root(opts: &MapOpts) -> Option<String> {
    opts.vault_dir
        .as_ref()
        .map(|p| p.display().to_string())
        .or_else(|| {
            std::env::var("KOHERENT_VAULT_DIR")
                .ok()
                .filter(|v| !v.is_empty())
        })
        .or_else(|| home().map(|h| format!("{h}/Documents/Pierre-Emil")))
}

/// C7: valv-relativt, annars `~/` för hemmappen.
fn display_path(p: &str, vault: Option<&str>) -> String {
    let p = p.trim();
    if let Some(v) = vault {
        let v = v.trim_end_matches('/');
        if let Some(rest) = p.strip_prefix(&format!("{v}/")) {
            return rest.to_string();
        }
    }
    if let Some(h) = home() {
        let h = h.trim_end_matches('/');
        if p == h {
            return "~".into();
        }
        if let Some(rest) = p.strip_prefix(&format!("{h}/")) {
            return format!("~/{rest}");
        }
    }
    p.to_string()
}

fn strings(v: &Value, key: &str) -> Vec<String> {
    v.get(key)
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn chain_entry<'a>(ctx: &'a Value, level: &str) -> Option<&'a Value> {
    ctx.get("chain")?
        .as_array()?
        .iter()
        .find(|e| e["level"] == level)
}

/// Bygger kartan för ett kort ur kortets fakta (`kanban.db`) och en källa till kedjan.
pub fn make_map(opts: &MapOpts, src: &dyn Source) -> Result<MapOutput, MapError> {
    let cands = kanban_candidates(opts.kanban_db.as_deref());
    let (card, parents, children) = find_card(&cands, &opts.task)?;
    let tenant = opts
        .tenant
        .clone()
        .filter(|t| !t.trim().is_empty())
        .or_else(|| card.tenant.clone())
        .ok_or_else(|| {
            MapError::new(
                EXIT_NO_TENANT,
                format!(
                    "kortet {} saknar tenant (tasks.tenant är tomt; --tenant <org> åsidosätter)",
                    card.id
                ),
            )
        })?;
    let viewer = src.viewer()?;

    let mut via = Via::None;
    let mut link_case: Option<String> = None;
    let mut ctx: Option<Value> = None;
    let handle = |o: Outcome| -> Result<Option<Value>, MapError> {
        match o {
            Outcome::Hit(v) => Ok(Some(v)),
            Outcome::Miss => Ok(None),
            Outcome::Denied => Err(MapError::denied(&tenant)),
            Outcome::Bad(m) => Err(MapError::new(EXIT_ARGS, format!("ogiltig tenant: {m}"))),
        }
    };
    for (v, id) in case_candidates(&card, &parents) {
        if let Some(c) = handle(src.context(Anchor::Case(&id), &tenant, opts.full)?)? {
            via = v;
            link_case = Some(id);
            ctx = Some(c);
            break;
        }
    }
    if ctx.is_none()
        && let Some(pid) = project_line(&card.body)
        && let Some(c) = handle(src.context(Anchor::Project(&pid), &tenant, opts.full)?)?
    {
        via = Via::ProjectLine;
        ctx = Some(c);
    }
    let ctx = match ctx {
        Some(c) => c,
        None => handle(src.context(Anchor::OrgOnly, &tenant, opts.full)?)?
            .ok_or_else(|| MapError::other("tenanten gick inte att läsa"))?,
    };

    let json = compose(
        opts, &card, &parents, &children, via, link_case, ctx, &viewer,
    );
    let markdown = render(&json, opts.full, &opts.task);
    Ok(MapOutput { json, markdown })
}

#[allow(clippy::too_many_arguments)]
fn compose(
    opts: &MapOpts,
    card: &Card,
    parents: &[Card],
    children: &[Card],
    via: Via,
    link_case: Option<String>,
    ctx: Value,
    viewer: &str,
) -> Value {
    let full = opts.full;
    let vault = vault_root(opts);
    let tenant = ctx["tenant"].as_str().unwrap_or_default().to_string();
    // D5/E12a-09: a card link never carries another tenant's card title/status into this map.
    let same_tenant = |c: &&Card| c.tenant.as_deref().unwrap_or_default() == tenant;
    let parents: Vec<Card> = parents.iter().filter(same_tenant).cloned().collect();
    let children: Vec<Card> = children.iter().filter(same_tenant).cloned().collect();
    let (parents, children) = (&parents[..], &children[..]);
    let allowed = |p: &String| path_allowed(p, &tenant);
    let disp = |p: &String| display_path(p, vault.as_deref());

    let project = chain_entry(&ctx, "project");
    let repo = repo_line(&card.body)
        .or_else(|| {
            project
                .and_then(|p| p["repo_dir"].as_str())
                .map(str::to_string)
        })
        .filter(allowed)
        .map(|p| disp(&p));
    let org = chain_entry(&ctx, "org");
    let product = project
        .and_then(|p| p["products_dir"].as_str())
        .or_else(|| org.and_then(|o| o["root_dir"].as_str()))
        .map(str::to_string)
        .unwrap_or_else(|| format!("products/{tenant}"));
    let product = Some(product).filter(allowed).map(|p| disp(&p));
    let workspace = card
        .workspace_path
        .as_ref()
        .filter(|p| allowed(p))
        .map(&disp);

    // --- material: spec + docs ur kontexten, läs/repo/produkt ur kortet ---------------------
    let mut spec: Vec<String> = Vec::new();
    let mut spec_warn: Vec<String> = Vec::new();
    let mut docs = json!({ "kind": "docs", "fresh": 0, "stale": [], "missing": [] });
    for m in ctx["material"].as_array().into_iter().flatten() {
        match m["kind"].as_str() {
            Some("spec") => {
                spec = strings(m, "paths").iter().map(&disp).collect();
                spec_warn = strings(m, "warn").iter().map(&disp).collect();
            }
            Some("docs") => docs = m.clone(),
            _ => {}
        }
    }
    let read: Vec<String> = read_first(&card.body)
        .iter()
        .filter(|p| allowed(p))
        .map(&disp)
        .collect();
    let singles = usize::from(repo.is_some()) + usize::from(product.is_some());
    let mut budget = if full {
        usize::MAX
    } else {
        MAX_MATERIAL_PATHS.saturating_sub(singles)
    };
    let spec_show = spec.len().min(budget);
    budget = budget.saturating_sub(spec_show);
    let read_show = read.len().min(budget);
    let truncated_material = (spec.len() - spec_show) + (read.len() - read_show);
    let mut material: Vec<Value> = Vec::new();
    if !spec.is_empty() {
        let shown: Vec<&String> = spec.iter().take(spec_show).collect();
        let warn: Vec<&String> = spec_warn.iter().filter(|w| shown.contains(w)).collect();
        material.push(json!({ "kind": "spec", "paths": shown, "warn": warn }));
    }
    if !read.is_empty() {
        material.push(
            json!({ "kind": "read", "paths": read.iter().take(read_show).collect::<Vec<_>>() }),
        );
    }
    if let Some(r) = &repo {
        material.push(json!({ "kind": "repo", "paths": [r] }));
    }
    if let Some(p) = &product {
        material.push(json!({ "kind": "product", "paths": [p] }));
    }
    material.push(docs);

    // --- grannar: kort först (förälder, barn), därefter ärendegrannar ur kontexten ---------------
    let card_n = |relation: &str, c: &Card| {
        json!({
            "relation": relation,
            "id": c.id,
            "title": c.title,
            "status": c.status,
            "assignee": c.assignee,
        })
    };
    let mut neighbours: Vec<Value> = parents.iter().map(|c| card_n("parent", c)).collect();
    neighbours.extend(children.iter().map(|c| card_n("child", c)));
    neighbours.extend(ctx["neighbours"].as_array().cloned().unwrap_or_default());
    let mut truncated_neighbours = ctx["truncated"]["neighbours"].as_u64().unwrap_or(0) as usize;
    if !full && neighbours.len() > MAX_NEIGHBOURS {
        truncated_neighbours += neighbours.len() - MAX_NEIGHBOURS;
        neighbours.truncate(MAX_NEIGHBOURS);
    }

    // --- staket (§5.3): information, inget tvång ---------------------------------------------
    let mut allow: Vec<String> = Vec::new();
    if let Some(r) = &repo {
        allow.push(format!("{}/**", r.trim_end_matches('/')));
    }
    if let Some(p) = &product {
        allow.push(format!("{}/**", p.trim_end_matches('/')));
    }
    if let Some(w) = &workspace {
        allow.push(w.clone());
    }
    let fence = json!({
        "allow": allow,
        "shared": ["library/", "_system/", "skills"],
        "closed_rule": [
            "övriga products/<org>/",
            "planning/ + journaling/ + people/ som filer (läs via koherent record get / koherent search)",
        ],
    });

    let gate = body_line(&card.body, "gate").filter(|g| !g.is_empty());
    let reviews = body_line(&card.body, "reviews").filter(|g| !g.is_empty());
    let mut link = json!({ "via": via.as_str() });
    if let Some(c) = link_case {
        link["case_id"] = json!(c);
    }
    json!({
        "ok": true,
        "tenant": tenant,
        "viewer": viewer,
        "card": {
            "id": card.id,
            "assignee": card.assignee,
            "status": card.status,
            "workspace_kind": card.workspace_kind,
            "branch": card.branch,
            "gate": gate,
            "reviews": reviews,
            "repo": repo,
        },
        "link": link,
        "chain": ctx["chain"],
        "done_when": ctx["done_when"],
        "material": material,
        "neighbours": neighbours,
        "fence": fence,
        "freshness": ctx["freshness"],
        "truncated": { "material": truncated_material, "neighbours": truncated_neighbours },
        "card_links": {
            "after": parents.iter().map(|c| json!({"id": c.id, "status": c.status})).collect::<Vec<_>>(),
            "review": children.iter().map(|c| json!({"id": c.id, "assignee": c.assignee, "status": c.status})).collect::<Vec<_>>(),
        },
    })
}

// ---------------------------------------------------------------------------------------------
// Markdown (§3.2)
// ---------------------------------------------------------------------------------------------

fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default()
}

fn row(label: &str, value: &str) -> String {
    format!(" {label:<9}{value}")
}

const CONT: &str = "          ";

fn level_text(level: &str) -> &'static str {
    match level {
        "pillar" => "pelare",
        "goal" => "mål",
        "contract" => "kontrakt",
        "project" => "projekt",
        _ => "ärende",
    }
}

fn level_label(level: &str) -> &'static str {
    match level {
        "pillar" => "Pelare",
        "goal" => "Mål",
        "contract" => "Kontrakt",
        "project" => "Projekt",
        _ => "Ärende",
    }
}

fn non_ok_value(e: &Value) -> Option<String> {
    let level = s(e, "level");
    match s(e, "state") {
        "closed" => Some(format!(
            "⚠ {} ej tillgänglig för tenanten",
            level_text(level)
        )),
        "missing" => Some(format!("⚠ saknas ({})", s(e, "reason"))),
        "ok" => None,
        _ => Some("—".to_string()),
    }
}

fn dated(parts: &mut Vec<String>, label: &str, e: &Value) {
    if let Some(d) = e["date"].as_str() {
        parts.push(format!("{label} {d}"));
    }
}

/// Renderar kartan ur den sammansatta JSON:en. Allt som skrivs står i `json`, så att markdown och
/// JSON alltid är samma sanning.
pub fn render(v: &Value, full: bool, task: &str) -> String {
    let c = |t: &str| cap(t, full);
    let tenant = s(v, "tenant");
    let card = &v["card"];
    let mut out: Vec<String> = Vec::new();
    out.push(format!(
        "KONTEXTKARTA  kort {} · {} · tenant {tenant}",
        s(card, "id"),
        card["assignee"].as_str().unwrap_or("–"),
    ));
    out.push(format!(
        "för {} · {} · staket: org_id = {tenant}",
        s(v, "viewer"),
        chrono::Local::now().format("%Y-%m-%d"),
    ));
    out.push(String::new());
    out.push("KEDJAN".into());

    let chain = v["chain"].as_array().cloned().unwrap_or_default();
    let get = |level: &str| chain.iter().find(|e| e["level"] == level);
    if let Some(o) = get("org") {
        let members = strings(o, "members").join(", ");
        out.push(row(
            "Org",
            &format!(
                "{} ({}/{} · medlemmar: {members})",
                s(o, "id"),
                s(o, "bucket"),
                s(o, "kind")
            ),
        ));
    }
    let no_case = v["link"]["via"] == "none";
    let has_case_ok = get("case").is_some_and(|e| s(e, "state") == "ok");
    let case_id = v["link"]["case_id"].as_str();
    if no_case {
        out.push(" Kortet saknar ärende".into());
        out.push(format!(
            "   tenant {tenant} · Repo: {}",
            card["repo"].as_str().unwrap_or("–")
        ));
        out.push("   förslag: lägg \"Case: <ärende-id>\" överst i kortets body".into());
    } else {
        for level in ["pillar", "goal", "contract", "project", "case"] {
            let Some(e) = get(level) else { continue };
            let label = level_label(level);
            if let Some(t) = non_ok_value(e) {
                out.push(row(label, &t));
                continue;
            }
            let title = c(s(e, "title"));
            let id = s(e, "id");
            match level {
                "pillar" => out.push(row(label, &format!("{title}   [{id}]"))),
                "goal" => {
                    let mut p = vec![title, s(e, "status").to_string()];
                    dated(&mut p, "mål", e);
                    out.push(row(label, &p.join(" · ")));
                }
                "contract" => {
                    let mut p = vec![
                        format!("{title} ({})", s(e, "contract_type")),
                        s(e, "status").to_string(),
                    ];
                    dated(&mut p, "deadline", e);
                    out.push(row(label, &p.join(" · ")));
                }
                "project" => out.push(row(
                    label,
                    &format!(
                        "{title} · {} · {}  [{id}]",
                        s(e, "status"),
                        s(e, "priority")
                    ),
                )),
                _ => {
                    out.push(row(
                        label,
                        &format!(
                            "{title} · {}/{} · {}",
                            s(e, "status"),
                            s(e, "agent_state"),
                            s(e, "priority")
                        ),
                    ));
                    out.push(format!("{CONT}[{id}]"));
                }
            }
        }
    }
    // Kort
    let mut kort = vec![
        s(card, "id").to_string(),
        card["assignee"].as_str().unwrap_or("–").to_string(),
    ];
    let ws = [card["workspace_kind"].as_str(), card["branch"].as_str()]
        .iter()
        .flatten()
        .copied()
        .collect::<Vec<_>>()
        .join(" ");
    if !ws.is_empty() {
        kort.push(ws);
    }
    kort.push(format!("Gate: {}", card["gate"].as_str().unwrap_or("–")));
    kort.push(format!(
        "Reviews: {}",
        card["reviews"].as_str().unwrap_or("–")
    ));
    out.push(row("Kort", &kort.join(" · ")));
    let mut links: Vec<String> = Vec::new();
    let after: Vec<String> = v["card_links"]["after"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|p| format!("{} ({})", s(p, "id"), s(p, "status")))
        .collect();
    if !after.is_empty() {
        links.push(format!("efter: {}", after.join(", ")));
    }
    let (mut reviewers, mut next) = (Vec::new(), Vec::new());
    for ch in v["card_links"]["review"].as_array().into_iter().flatten() {
        let t = format!(
            "{} ({}, {})",
            s(ch, "id"),
            ch["assignee"].as_str().unwrap_or("–"),
            s(ch, "status")
        );
        if ch["assignee"] == "critic" {
            reviewers.push(t);
        } else {
            next.push(t);
        }
    }
    if !reviewers.is_empty() {
        links.push(format!("granskas av: {}", reviewers.join(", ")));
    }
    if !next.is_empty() {
        links.push(format!("följs av: {}", next.join(", ")));
    }
    if !links.is_empty() {
        out.push(format!("{CONT}{}", links.join(" · ")));
    }

    // KLART NÄR
    out.push(String::new());
    out.push("KLART NÄR (ärendets brief)".into());
    let done = strings(v, "done_when");
    if !has_case_ok {
        out.push(" —".into());
    } else if done.is_empty() {
        out.push(" ⚠ saknas (ärendets brief har ingen \"Klart när\")".into());
    } else {
        out.extend(done.iter().map(|d| format!(" {}", c(d))));
    }

    // MATERIAL
    out.push(String::new());
    out.push("MATERIAL".into());
    let project_ok = get("project").is_some_and(|e| s(e, "state") == "ok");
    for m in v["material"].as_array().into_iter().flatten() {
        let kind = s(m, "kind");
        let paths = strings(m, "paths");
        match kind {
            "spec" => {
                let warn = strings(m, "warn");
                let mut t = c(&paths.join(" · "));
                if !warn.is_empty() {
                    if warn.len() == paths.len() {
                        t.push_str("        ⚠ saknar documents-rad");
                    } else {
                        t.push_str(&format!(
                            "        ⚠ saknar documents-rad: {}",
                            warn.join(" · ")
                        ));
                    }
                }
                out.push(row("spec", &t));
            }
            "read" => out.push(row("läs", &c(&paths.join(" · ")))),
            "repo" => out.push(row("repo", &c(&paths.join(" · ")))),
            "product" => out.push(row("produkt", &c(&paths.join(" · ")))),
            "docs" => {
                if !project_ok {
                    out.push(row("docs", "—"));
                    continue;
                }
                let mut t = format!("{} fresh", m["fresh"].as_u64().unwrap_or(0));
                let stale = strings(m, "stale");
                if !stale.is_empty() {
                    t.push_str(&format!(" · ⚠ stale: {}", stale.join(", ")));
                }
                let missing = strings(m, "missing");
                if !missing.is_empty() {
                    t.push_str(&format!(" · ⚠ missing: {}", missing.join(", ")));
                }
                out.push(row("docs", &c(&t)));
            }
            _ => {}
        }
    }
    let tm = v["truncated"]["material"].as_u64().unwrap_or(0);
    if tm > 0 {
        out.push(format!("{CONT}+{tm} till: koherent map {task} --full"));
    }

    // GRANNAR
    out.push(String::new());
    out.push("GRANNAR".into());
    let neighbours = v["neighbours"].as_array().cloned().unwrap_or_default();
    if neighbours.is_empty() {
        out.push(" —".into());
    }
    for n in &neighbours {
        let id = s(n, "id");
        let title = s(n, "title");
        let mut parts = vec![id.to_string()];
        if !title.is_empty() && title != id {
            parts.push(c(title));
        }
        parts.push(s(n, "status").to_string());
        out.push(format!(" {:<11}{}", s(n, "relation"), parts.join(" · ")));
    }
    let tn = v["truncated"]["neighbours"].as_u64().unwrap_or(0);
    if tn > 0 {
        out.push(format!("{CONT}+{tn} till: koherent map {task} --full"));
    }

    // STAKET
    out.push(String::new());
    let fence = &v["fence"];
    let allow = strings(fence, "allow").join(" · ");
    out.push(format!("STAKET   tillåtet: {allow}"));
    out.push(format!(
        "         gemensamt: {}",
        strings(fence, "shared").join(" · ")
    ));
    let rule = strings(fence, "closed_rule").join(" · ");
    out.push(format!("         stängt: {rule}"));

    // FÄRSKHET
    out.push(String::new());
    let mut heads: Vec<String> = Vec::new();
    for h in v["freshness"]["heads"].as_array().into_iter().flatten() {
        let t = match (h["version"].as_i64(), h["hash12"].as_str()) {
            (Some(n), Some(x)) => format!("v{n} {x}"),
            (Some(n), None) => format!("v{n} –"),
            _ => "v–".to_string(),
        };
        heads.push(format!("{} {t}", level_text(s(h, "level"))));
    }
    let heads_text = if heads.is_empty() {
        "–".to_string()
    } else {
        heads.join(" · ")
    };
    out.push(format!("FÄRSKHET indata: {heads_text}"));
    let d = &v["freshness"]["documents"];
    if project_ok {
        out.push(format!(
            "         dokument: {} fresh · {} stale · {} missing",
            d["fresh"].as_u64().unwrap_or(0),
            d["stale"].as_u64().unwrap_or(0),
            d["missing"].as_u64().unwrap_or(0)
        ));
    }

    // MER
    let mut mer: Vec<String> = Vec::new();
    if let Some(id) = case_id {
        mer.push(format!("koherent show {id}"));
        mer.push(format!("koherent record get case {id}"));
    }
    mer.push(format!("koherent map {task} --full"));
    out.push(format!("MER      {}", mer.join(" · ")));
    let _ = CAP;
    let mut text = out.join("\n");
    text.push('\n');
    text
}

/// Lokalt läge utan att skriva: öppnar `db_path` skrivskyddat. Betraktaren är `actor_id`; en okänd
/// actor behandlas som människa utan medlemskap (fail closed).
pub fn run_local(db_path: &Path, actor_id: &str, opts: &MapOpts) -> Result<MapOutput, MapError> {
    let db = Database::open_readonly(db_path).map_err(|e| MapError::other(format!("{e:#}")))?;
    let viewer = db
        .get_actor(actor_id)
        .map_err(MapError::other)?
        .unwrap_or_else(|| Actor {
            id: actor_id.to_string(),
            kind: "human".to_string(),
            display_name: actor_id.to_string(),
            oidc_sub: None,
            created_at: String::new(),
        });
    make_map(
        opts,
        &LocalSource {
            db: &db,
            viewer: &viewer,
        },
    )
}

/// Klientläge: kedjan kommer från servern.
pub fn run_remote(cfg: &RemoteConfig, opts: &MapOpts) -> Result<MapOutput, MapError> {
    make_map(opts, &RemoteSource { cfg })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(id: &str, body: &str, idem: Option<&str>, case_id: Option<&str>) -> Card {
        Card {
            id: id.into(),
            title: id.into(),
            assignee: None,
            status: "ready".into(),
            tenant: Some("koherent".into()),
            workspace_kind: None,
            workspace_path: None,
            branch: None,
            body: body.into(),
            idempotency_key: idem.map(str::to_string),
            case_id: case_id.map(str::to_string),
            created_at: 0,
        }
    }

    #[test]
    fn cascade_order_and_dedupe() {
        let parent = card("p", "Case: from-parent", None, None);
        let c = card(
            "c",
            "  case: from-line\n",
            Some("koherent:from-key:e9c"),
            Some("from-id"),
        );
        let got: Vec<(Via, String)> = case_candidates(&c, &[parent]);
        let ids: Vec<&str> = got.iter().map(|(_, i)| i.as_str()).collect();
        assert_eq!(
            ids,
            [
                "from-id",
                "from-line",
                "from-key:e9c",
                "from-key",
                "from-parent"
            ]
        );
        assert_eq!(got[0].0, Via::CaseId);
        assert_eq!(got[1].0, Via::CaseLine);
        assert_eq!(got[2].0, Via::IdempotencyKey);
        assert_eq!(got[4].0, Via::ParentCard);
        // No prefix, no hit.
        let c = card("c", "x", Some("e11-vault-to-db-2026-12-11"), None);
        assert!(case_candidates(&c, &[]).is_empty());
    }

    #[test]
    fn body_lines() {
        let b = "Tenant: koherent\nGate: required\nRepo: /home/x/src/koherent (Quift), grenen wt/a\n\n## Läs först\n- `contracts/e1.md` §4\n- src/a.rs, src/b.rs\n- inget\n\n## Annat\n- `x/y.md`\n";
        assert_eq!(body_line(b, "gate").as_deref(), Some("required"));
        assert_eq!(repo_line(b).as_deref(), Some("/home/x/src/koherent"));
        assert_eq!(read_first(b), ["contracts/e1.md", "src/a.rs", "src/b.rs"]);
        assert_eq!(project_line("Projekt: p1\n").as_deref(), Some("p1"));
        assert_eq!(case_line("Casey: no\n"), None);
    }
}
