//! E13 — AI-Native Sales & CRM Pipeline (`contracts/e13-ai-native-crm.md`).
//!
//! Six additive tables inside `koherent.db`:
//! - `crm_accounts`: target organizations / Universe (multi-tenant per `org_id`)
//! - `crm_contacts`: people & contact paths with KONTAKT_SPEC quality & source URL
//! - `crm_pipelines` + `crm_stages`: lightweight, customizable AI-native production+sales pipes
//! - `crm_deals`: accounts moving through stages, mass-creatable from Universe filters,
//!   tightly linked to Koherent `cases` (`active_case_id`) and `contracts` (`contract_id`)
//! - `crm_interactions`: chronological event timeline per deal / contact / account

use crate::db::{Database, slugify};
use crate::models::{Actor, AgentState, NewCase, Priority, Status, Visibility};
use anyhow::{Context, Result, anyhow, bail};
use chrono::Utc;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

fn now_iso() -> String {
    Utc::now().to_rfc3339()
}

pub const CRM_SCHEMA_DDL: &str = "
CREATE TABLE IF NOT EXISTS crm_accounts (
    id                  TEXT PRIMARY KEY,
    org_id              TEXT NOT NULL REFERENCES orgs(id) ON DELETE CASCADE,
    name                TEXT NOT NULL,
    segment             TEXT NOT NULL DEFAULT '',
    country             TEXT NOT NULL DEFAULT '',
    region              TEXT NOT NULL DEFAULT '',
    account_type        TEXT NOT NULL DEFAULT '',
    tier                TEXT NOT NULL DEFAULT 'B' CHECK(tier IN ('A','B','C','unscored')),
    website             TEXT NOT NULL DEFAULT '',
    size_signal         TEXT NOT NULL DEFAULT '',
    current_solution    TEXT NOT NULL DEFAULT '',
    why_now             TEXT NOT NULL DEFAULT '',
    decision_maker_role TEXT NOT NULL DEFAULT '',
    source_url          TEXT NOT NULL DEFAULT '',
    tags_json           TEXT NOT NULL DEFAULT '[]',
    metadata_json       TEXT NOT NULL DEFAULT '{}',
    notes_md            TEXT NOT NULL DEFAULT '',
    created_at          TEXT NOT NULL,
    updated_at          TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS crm_contacts (
    id                  TEXT PRIMARY KEY,
    org_id              TEXT NOT NULL REFERENCES orgs(id) ON DELETE CASCADE,
    account_id          TEXT REFERENCES crm_accounts(id) ON DELETE SET NULL,
    name                TEXT NOT NULL,
    role                TEXT NOT NULL DEFAULT '',
    email               TEXT NOT NULL DEFAULT '',
    phone               TEXT NOT NULL DEFAULT '',
    linkedin_url        TEXT NOT NULL DEFAULT '',
    contact_quality     TEXT NOT NULL DEFAULT '',
    source_url          TEXT NOT NULL DEFAULT '',
    relation            TEXT NOT NULL DEFAULT 'prospect' CHECK(relation IN ('prospect','client','partner','investor','media','personal')),
    cadence_days        INTEGER,
    last_contacted_at   TEXT,
    notes_md            TEXT NOT NULL DEFAULT '',
    created_at          TEXT NOT NULL,
    updated_at          TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS crm_pipelines (
    id                  TEXT PRIMARY KEY,
    org_id              TEXT NOT NULL REFERENCES orgs(id) ON DELETE CASCADE,
    name                TEXT NOT NULL,
    description         TEXT NOT NULL DEFAULT '',
    project_id          TEXT REFERENCES projects(id) ON DELETE SET NULL,
    contract_id         TEXT REFERENCES contracts(id) ON DELETE SET NULL,
    default_currency    TEXT NOT NULL DEFAULT 'SEK',
    status              TEXT NOT NULL DEFAULT 'active' CHECK(status IN ('active','archived')),
    created_at          TEXT NOT NULL,
    updated_at          TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS crm_stages (
    id                  TEXT PRIMARY KEY,
    pipeline_id         TEXT NOT NULL REFERENCES crm_pipelines(id) ON DELETE CASCADE,
    position            INTEGER NOT NULL,
    name                TEXT NOT NULL,
    stage_kind          TEXT NOT NULL DEFAULT 'agent' CHECK(stage_kind IN ('intake','agent','gate','outreach','human','won','lost','parked')),
    agent_profile       TEXT,
    skill_ref           TEXT,
    prompt_template     TEXT NOT NULL DEFAULT '',
    auto_create_case    INTEGER NOT NULL DEFAULT 0,
    expected_artifact   TEXT NOT NULL DEFAULT ''
);

CREATE TABLE IF NOT EXISTS crm_deals (
    id                  TEXT PRIMARY KEY,
    org_id              TEXT NOT NULL REFERENCES orgs(id) ON DELETE CASCADE,
    pipeline_id         TEXT NOT NULL REFERENCES crm_pipelines(id) ON DELETE CASCADE,
    stage_id            TEXT NOT NULL REFERENCES crm_stages(id),
    account_id          TEXT NOT NULL REFERENCES crm_accounts(id) ON DELETE CASCADE,
    primary_contact_id  TEXT REFERENCES crm_contacts(id) ON DELETE SET NULL,
    title               TEXT NOT NULL,
    owner_id            TEXT NOT NULL REFERENCES actors(id),
    priority            TEXT NOT NULL DEFAULT 'medium' CHECK(priority IN ('critical','high','medium','low')),
    value_amount        REAL,
    currency            TEXT NOT NULL DEFAULT 'SEK',
    status              TEXT NOT NULL DEFAULT 'open' CHECK(status IN ('open','won','lost','parked')),
    active_case_id      TEXT REFERENCES cases(id) ON DELETE SET NULL,
    contract_id         TEXT REFERENCES contracts(id) ON DELETE SET NULL,
    next_action_at      TEXT,
    artifacts_json      TEXT NOT NULL DEFAULT '[]',
    summary_md          TEXT NOT NULL DEFAULT '',
    stage_entered_at    TEXT NOT NULL,
    created_at          TEXT NOT NULL,
    updated_at          TEXT NOT NULL,
    UNIQUE(pipeline_id, account_id)
);

CREATE TABLE IF NOT EXISTS crm_interactions (
    id                  INTEGER PRIMARY KEY AUTOINCREMENT,
    org_id              TEXT NOT NULL REFERENCES orgs(id) ON DELETE CASCADE,
    deal_id             TEXT REFERENCES crm_deals(id) ON DELETE CASCADE,
    account_id          TEXT REFERENCES crm_accounts(id) ON DELETE CASCADE,
    contact_id          TEXT REFERENCES crm_contacts(id) ON DELETE SET NULL,
    actor_id            TEXT NOT NULL REFERENCES actors(id),
    kind                TEXT NOT NULL CHECK(kind IN ('stage_change','research','artifact','gate_approved','email_draft','email_sent','email_reply','call','meeting','note','won','lost')),
    summary             TEXT NOT NULL,
    detail_md           TEXT NOT NULL DEFAULT '',
    artifact_path       TEXT,
    created_at          TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS crm_deal_contacts (
    deal_id             TEXT NOT NULL REFERENCES crm_deals(id) ON DELETE CASCADE,
    contact_id          TEXT NOT NULL REFERENCES crm_contacts(id) ON DELETE CASCADE,
    deal_role           TEXT NOT NULL DEFAULT 'stakeholder' CHECK(deal_role IN ('decision_maker','champion','stakeholder','technical','billing','connector','referral')),
    is_primary          INTEGER NOT NULL DEFAULT 0,
    notes               TEXT NOT NULL DEFAULT '',
    created_at          TEXT NOT NULL,
    PRIMARY KEY (deal_id, contact_id)
);

CREATE INDEX IF NOT EXISTS idx_crm_accounts_filter ON crm_accounts(org_id, segment, country, tier);
CREATE INDEX IF NOT EXISTS idx_crm_contacts_account ON crm_contacts(account_id);
CREATE INDEX IF NOT EXISTS idx_crm_contacts_org ON crm_contacts(org_id);
CREATE INDEX IF NOT EXISTS idx_crm_stages_pipe ON crm_stages(pipeline_id, position);
CREATE INDEX IF NOT EXISTS idx_crm_deals_pipe_stage ON crm_deals(pipeline_id, stage_id);
CREATE INDEX IF NOT EXISTS idx_crm_deals_org ON crm_deals(org_id, status);
CREATE INDEX IF NOT EXISTS idx_crm_deal_contacts_contact ON crm_deal_contacts(contact_id);
CREATE INDEX IF NOT EXISTS idx_crm_interactions_deal ON crm_interactions(deal_id, created_at);
";

// ============================================================================
// Data models
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CrmAccount {
    pub id: String,
    pub org_id: String,
    pub name: String,
    pub segment: String,
    pub country: String,
    pub region: String,
    pub account_type: String,
    pub tier: String,
    pub website: String,
    pub size_signal: String,
    pub current_solution: String,
    pub why_now: String,
    pub decision_maker_role: String,
    pub source_url: String,
    pub tags: Vec<String>,
    pub metadata: serde_json::Value,
    pub notes_md: String,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default)]
    pub contact_count: i64,
    #[serde(default)]
    pub deal_count: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NewCrmAccount {
    pub id: Option<String>,
    pub org_id: String,
    pub name: String,
    #[serde(default)]
    pub segment: String,
    #[serde(default)]
    pub country: String,
    #[serde(default)]
    pub region: String,
    #[serde(default)]
    pub account_type: String,
    #[serde(default = "default_tier")]
    pub tier: String,
    #[serde(default)]
    pub website: String,
    #[serde(default)]
    pub size_signal: String,
    #[serde(default)]
    pub current_solution: String,
    #[serde(default)]
    pub why_now: String,
    #[serde(default)]
    pub decision_maker_role: String,
    #[serde(default)]
    pub source_url: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub metadata: Option<serde_json::Value>,
    #[serde(default)]
    pub notes_md: String,
}

fn default_tier() -> String {
    "B".to_string()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CrmAccountFilter {
    pub org_id: Option<String>,
    pub segment: Option<String>,
    pub country: Option<String>,
    pub tier: Option<String>,
    /// Comma-separated or single tag filter (all tags must match, case-insensitive).
    pub tag: Option<String>,
    pub q: Option<String>,
    pub has_contact: Option<bool>,
    pub exclude_pipeline_id: Option<String>,
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CrmAccountFacets {
    pub total: i64,
    pub segments: Vec<(String, i64)>,
    pub countries: Vec<(String, i64)>,
    pub tiers: Vec<(String, i64)>,
    pub tags: Vec<(String, i64)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CrmContact {
    pub id: String,
    pub org_id: String,
    pub account_id: Option<String>,
    pub name: String,
    pub role: String,
    pub email: String,
    pub phone: String,
    pub linkedin_url: String,
    pub contact_quality: String,
    pub source_url: String,
    pub relation: String,
    pub cadence_days: Option<i64>,
    pub last_contacted_at: Option<String>,
    pub notes_md: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NewCrmContact {
    pub id: Option<String>,
    pub org_id: String,
    pub account_id: Option<String>,
    pub name: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub phone: String,
    #[serde(default)]
    pub linkedin_url: String,
    #[serde(default)]
    pub contact_quality: String,
    #[serde(default)]
    pub source_url: String,
    #[serde(default = "default_relation")]
    pub relation: String,
    pub cadence_days: Option<i64>,
    #[serde(default)]
    pub notes_md: String,
}

fn default_relation() -> String {
    "prospect".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CrmPipeline {
    pub id: String,
    pub org_id: String,
    pub name: String,
    pub description: String,
    pub project_id: Option<String>,
    pub contract_id: Option<String>,
    pub default_currency: String,
    pub status: String,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default)]
    pub deal_count: i64,
    #[serde(default)]
    pub stage_count: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CrmStage {
    pub id: String,
    pub pipeline_id: String,
    pub position: i64,
    pub name: String,
    pub stage_kind: String,
    pub agent_profile: Option<String>,
    pub skill_ref: Option<String>,
    pub prompt_template: String,
    pub auto_create_case: bool,
    pub expected_artifact: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NewCrmStage {
    pub name: String,
    #[serde(default = "default_stage_kind")]
    pub stage_kind: String,
    pub position: Option<i64>,
    pub agent_profile: Option<String>,
    pub skill_ref: Option<String>,
    #[serde(default)]
    pub prompt_template: String,
    #[serde(default)]
    pub auto_create_case: bool,
    #[serde(default)]
    pub expected_artifact: String,
}

fn default_stage_kind() -> String {
    "agent".to_string()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NewCrmPipeline {
    pub id: Option<String>,
    pub org_id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub project_id: Option<String>,
    pub contract_id: Option<String>,
    #[serde(default = "default_currency")]
    pub default_currency: String,
    /// Optional preset name: `ai-native-b2b` (default if stages empty), `podcast`, `investor`, `consulting`
    pub preset: Option<String>,
    #[serde(default)]
    pub stages: Vec<NewCrmStage>,
}

fn default_currency() -> String {
    "SEK".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CrmArtifact {
    pub kind: String,
    pub title: String,
    pub path: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CrmDeal {
    pub id: String,
    pub org_id: String,
    pub pipeline_id: String,
    pub stage_id: String,
    pub account_id: String,
    pub primary_contact_id: Option<String>,
    pub title: String,
    pub owner_id: String,
    pub priority: String,
    pub value_amount: Option<f64>,
    pub currency: String,
    pub status: String,
    pub active_case_id: Option<String>,
    pub contract_id: Option<String>,
    pub next_action_at: Option<String>,
    pub artifacts: Vec<CrmArtifact>,
    pub summary_md: String,
    pub stage_entered_at: String,
    pub created_at: String,
    pub updated_at: String,
    // Denormalized view fields for fast Kanban rendering
    #[serde(default)]
    pub account_name: String,
    #[serde(default)]
    pub account_segment: String,
    #[serde(default)]
    pub account_country: String,
    #[serde(default)]
    pub account_tier: String,
    #[serde(default)]
    pub account_why_now: String,
    #[serde(default)]
    pub account_tags: Vec<String>,
    #[serde(default)]
    pub primary_contact_name: Option<String>,
    #[serde(default)]
    pub primary_contact_email: Option<String>,
    #[serde(default)]
    pub active_case_state: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BatchCreateDealsRequest {
    pub pipeline_id: String,
    pub stage_id: Option<String>,
    /// Explicit account IDs; if empty, uses `filter` against `crm_accounts`.
    #[serde(default)]
    pub account_ids: Vec<String>,
    #[serde(default)]
    pub filter: CrmAccountFilter,
    pub priority: Option<String>,
    pub value_amount: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchCreateDealsResult {
    pub pipeline_id: String,
    pub stage_id: String,
    pub created: Vec<CrmDeal>,
    pub skipped_existing: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CrmInteraction {
    pub id: i64,
    pub org_id: String,
    pub deal_id: Option<String>,
    pub account_id: Option<String>,
    pub contact_id: Option<String>,
    pub actor_id: String,
    pub kind: String,
    pub summary: String,
    pub detail_md: String,
    pub artifact_path: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NewCrmInteraction {
    pub deal_id: Option<String>,
    pub account_id: Option<String>,
    pub contact_id: Option<String>,
    pub kind: String,
    pub summary: String,
    #[serde(default)]
    pub detail_md: String,
    pub artifact_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CrmStageColumn {
    pub stage: CrmStage,
    pub deals: Vec<CrmDeal>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CrmPipelineBoard {
    pub pipeline: CrmPipeline,
    pub columns: Vec<CrmStageColumn>,
    pub total_deals: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CrmDealContact {
    pub deal_id: String,
    pub contact_id: String,
    pub deal_role: String,
    pub is_primary: bool,
    pub notes: String,
    pub created_at: String,
    pub contact: CrmContact,
    #[serde(default)]
    pub contact_account_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CrmDealDetail {
    pub deal: CrmDeal,
    pub pipeline: CrmPipeline,
    pub stage: CrmStage,
    pub stages: Vec<CrmStage>,
    pub account: CrmAccount,
    pub contacts: Vec<CrmContact>,
    #[serde(default)]
    pub deal_contacts: Vec<CrmDealContact>,
    pub interactions: Vec<CrmInteraction>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MoveDealResult {
    pub deal: CrmDeal,
    pub dispatched_case_id: Option<String>,
}

// ============================================================================
// Stage presets (AI-Native Sales templates)
// ============================================================================

pub fn preset_stages(preset: &str) -> Vec<NewCrmStage> {
    let mk = |name: &str,
              kind: &str,
              agent: Option<&str>,
              skill: Option<&str>,
              auto_case: bool,
              artifact: &str,
              prompt: &str| NewCrmStage {
        name: name.to_string(),
        stage_kind: kind.to_string(),
        position: None,
        agent_profile: agent.map(str::to_string),
        skill_ref: skill.map(str::to_string),
        prompt_template: prompt.to_string(),
        auto_create_case: auto_case,
        expected_artifact: artifact.to_string(),
    };

    match preset {
        "podcast" => vec![
            mk("Våg-urval", "intake", None, None, false, "", ""),
            mk(
                "Avsnittsanalys & krok",
                "agent",
                Some("scout"),
                Some("podcast-research"),
                true,
                "episode_angle",
                "Analysera poddens senaste avsnitt och ta fram en personlig krok som kopplar till familj/relation/utbildning.",
            ),
            mk(
                "Kontaktjakt värd",
                "agent",
                Some("scout"),
                Some("kontaktjakt"),
                true,
                "contact_verified",
                "Hitta verifierad yrkeskontakt (e-post/DM/kontaktformulär) till poddens värd eller producent enligt KONTAKT_SPEC.",
            ),
            mk(
                "Pitch-utkast",
                "agent",
                Some("writer"),
                None,
                true,
                "pitch_draft",
                "Skriv ett personligt, icke-säljigt pitchutkast på poddens språk med konkret ämnesförslag.",
            ),
            mk(
                "Godkänn utskick",
                "gate",
                Some("solveig"),
                None,
                true,
                "pitch_approved",
                "Granska pitchutkast och kontaktväg före utskick.",
            ),
            mk("Pitch skickad", "outreach", None, None, false, "", ""),
            mk("Inspelning bokad", "human", None, None, false, "", ""),
            mk("Publicerad", "won", None, None, false, "", ""),
            mk("Nej / Parkerad", "lost", None, None, false, "", ""),
        ],
        "investor" => vec![
            mk("Target-lista", "intake", None, None, false, "", ""),
            mk(
                "Tes & match-analys",
                "agent",
                Some("strategist"),
                None,
                true,
                "match_brief",
                "Kartlägg portfölj, investeringstes, tidigare affärer och varför Publierai passar just dem nu.",
            ),
            mk(
                "Skräddarsydd dragning (PDF)",
                "agent",
                Some("writer"),
                Some("prospekt-dragning"),
                true,
                "pitch_pdf",
                "Ta fram skräddarsydd dragning / partnerförslag (HTML+PDF) med deras portfölj/marknad i fokus.",
            ),
            mk(
                "Godkänn utskick",
                "gate",
                Some("pierre-emil"),
                None,
                true,
                "pitch_approved",
                "Granska PDF-dragning och intro-mejl innan utskick.",
            ),
            mk("Intro / Skickad", "outreach", None, None, false, "", ""),
            mk("Möte & fördjupning", "human", None, None, false, "", ""),
            mk("Partneravtal / Term sheet", "won", None, None, false, "", ""),
            mk("Avböjd", "lost", None, None, false, "", ""),
        ],
        "consulting" => vec![
            mk("Prospekt", "intake", None, None, false, "", ""),
            mk(
                "Data- & branschresearch",
                "agent",
                Some("scout"),
                None,
                true,
                "research_brief",
                "Samla offentlig register-/marknadsdata och identifiera konkret affärsmöjlighet.",
            ),
            mk(
                "Offert & underlag",
                "agent",
                Some("strategist"),
                None,
                true,
                "proposal_md",
                "Skriv konkret steg-för-steg-offert med fasta delramar, tidplan och leveransvillkor.",
            ),
            mk(
                "Godkänn offert",
                "gate",
                Some("pierre-emil"),
                None,
                true,
                "proposal_approved",
                "Granska pris, avgränsning och leveransdatum innan offerten skickas.",
            ),
            mk("Offert skickad", "outreach", None, None, false, "", ""),
            mk("Avstämning", "human", None, None, false, "", ""),
            mk("Aktivt uppdrag", "won", None, None, false, "", ""),
            mk("Förlorad", "lost", None, None, false, "", ""),
        ],
        _ => vec![
            // Default: "ai-native-b2b" (Publierai / Touch-modellen)
            mk("Urval (Universe)", "intake", None, None, false, "", ""),
            mk(
                "Kontaktjakt",
                "agent",
                Some("scout"),
                Some("kontaktjakt"),
                true,
                "contact_verified",
                "Hitta verifierad beslutsfattare, yrkesmejl och käll-URL enligt KONTAKT_SPEC.md.",
            ),
            mk(
                "Djupresearch & vinkel",
                "agent",
                Some("scout"),
                None,
                true,
                "research_brief",
                "Analysera organisationens nuläge, 'varför nu' och välj starkaste gåvo-vinkeln.",
            ),
            mk(
                "Bygg gåva / material",
                "agent",
                Some("builder"),
                Some("prospekt-dragning"),
                true,
                "gift_pdf",
                "Producera skräddarsydd gåva (prospekt-PDF, kalkyl, branschradar eller demotidning) + e-postutkast.",
            ),
            mk(
                "Godkänn utskick",
                "gate",
                Some("pierre-emil"),
                None,
                true,
                "email_draft",
                "Granska gåvan och utkastet innan utskick (människan trycker skicka).",
            ),
            mk("Gåva skickad", "outreach", None, None, false, "", ""),
            mk("Dialog / Möte", "human", None, None, false, "", ""),
            mk("Pilot / Offert", "human", None, None, false, "", ""),
            mk("Won", "won", None, None, false, "", ""),
            mk("Lost", "lost", None, None, false, "", ""),
        ],
    }
}

// ============================================================================
// Database implementation
// ============================================================================

impl Database {
    pub fn init_crm(&self) -> Result<()> {
        self.conn.execute_batch(CRM_SCHEMA_DDL)?;
        Ok(())
    }

    fn visible_org_set(&self, viewer: &Actor) -> Result<Vec<String>> {
        if viewer.kind == "system" {
            let mut stmt = self.conn.prepare("SELECT id FROM orgs")?;
            let rows = stmt
                .query_map([], |r| r.get::<_, String>(0))?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            return Ok(rows);
        }
        Ok(self
            .list_orgs(viewer)?
            .into_iter()
            .map(|o| o.id)
            .collect())
    }

    fn ensure_crm_org_visible(&self, viewer: &Actor, org_id: &str) -> Result<()> {
        let vis = self.visible_org_set(viewer)?;
        if !vis.iter().any(|o| o == org_id) {
            bail!("org '{}' not visible to actor '{}'", org_id, viewer.id);
        }
        Ok(())
    }

    // ---- Accounts (Universe) ----

    pub fn crm_upsert_account(&self, actor: &Actor, input: NewCrmAccount) -> Result<CrmAccount> {
        self.ensure_crm_org_visible(actor, &input.org_id)?;
        let name = input.name.trim();
        if name.is_empty() {
            bail!("account name cannot be empty");
        }
        let tier = match input.tier.trim() {
            "A" | "a" => "A",
            "B" | "b" | "" => "B",
            "C" | "c" => "C",
            "unscored" => "unscored",
            other => bail!("invalid tier '{}' (expected A|B|C|unscored)", other),
        };
        let id = input
            .id
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("{}:{}", input.org_id, slugify(name)));
        let ts = now_iso();
        let tags_json = serde_json::to_string(&input.tags)?;
        let meta_json = serde_json::to_string(
            &input
                .metadata
                .unwrap_or_else(|| serde_json::Value::Object(Default::default())),
        )?;

        self.conn.execute(
            "INSERT INTO crm_accounts
                (id, org_id, name, segment, country, region, account_type, tier, website,
                 size_signal, current_solution, why_now, decision_maker_role, source_url,
                 tags_json, metadata_json, notes_md, created_at, updated_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?18)
             ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                segment = CASE WHEN excluded.segment != '' THEN excluded.segment ELSE crm_accounts.segment END,
                country = CASE WHEN excluded.country != '' THEN excluded.country ELSE crm_accounts.country END,
                region = CASE WHEN excluded.region != '' THEN excluded.region ELSE crm_accounts.region END,
                account_type = CASE WHEN excluded.account_type != '' THEN excluded.account_type ELSE crm_accounts.account_type END,
                tier = excluded.tier,
                website = CASE WHEN excluded.website != '' THEN excluded.website ELSE crm_accounts.website END,
                size_signal = CASE WHEN excluded.size_signal != '' THEN excluded.size_signal ELSE crm_accounts.size_signal END,
                current_solution = CASE WHEN excluded.current_solution != '' THEN excluded.current_solution ELSE crm_accounts.current_solution END,
                why_now = CASE WHEN excluded.why_now != '' THEN excluded.why_now ELSE crm_accounts.why_now END,
                decision_maker_role = CASE WHEN excluded.decision_maker_role != '' THEN excluded.decision_maker_role ELSE crm_accounts.decision_maker_role END,
                source_url = CASE WHEN excluded.source_url != '' THEN excluded.source_url ELSE crm_accounts.source_url END,
                tags_json = excluded.tags_json,
                metadata_json = excluded.metadata_json,
                notes_md = CASE WHEN excluded.notes_md != '' THEN excluded.notes_md ELSE crm_accounts.notes_md END,
                updated_at = excluded.updated_at",
            params![
                id,
                input.org_id,
                name,
                input.segment.trim(),
                input.country.trim().to_uppercase(),
                input.region.trim(),
                input.account_type.trim(),
                tier,
                input.website.trim(),
                input.size_signal.trim(),
                input.current_solution.trim(),
                input.why_now.trim(),
                input.decision_maker_role.trim(),
                input.source_url.trim(),
                tags_json,
                meta_json,
                input.notes_md,
                ts,
            ],
        )?;
        self.crm_get_account(actor, &id)
    }

    pub fn crm_get_account(&self, viewer: &Actor, id: &str) -> Result<CrmAccount> {
        let acc = self
            .conn
            .query_row(
                "SELECT a.id, a.org_id, a.name, a.segment, a.country, a.region, a.account_type,
                        a.tier, a.website, a.size_signal, a.current_solution, a.why_now,
                        a.decision_maker_role, a.source_url, a.tags_json, a.metadata_json,
                        a.notes_md, a.created_at, a.updated_at,
                        (SELECT count(*) FROM crm_contacts c WHERE c.account_id = a.id),
                        (SELECT count(*) FROM crm_deals d WHERE d.account_id = a.id)
                 FROM crm_accounts a WHERE a.id = ?1",
                params![id],
                row_to_account,
            )
            .optional()?
            .ok_or_else(|| anyhow!("crm account '{}' not found", id))?;
        self.ensure_crm_org_visible(viewer, &acc.org_id)?;
        Ok(acc)
    }

    pub fn crm_list_accounts(
        &self,
        viewer: &Actor,
        filter: &CrmAccountFilter,
    ) -> Result<Vec<CrmAccount>> {
        let vis = self.visible_org_set(viewer)?;
        if vis.is_empty() {
            return Ok(vec![]);
        }
        let mut sql = String::from(
            "SELECT a.id, a.org_id, a.name, a.segment, a.country, a.region, a.account_type,
                    a.tier, a.website, a.size_signal, a.current_solution, a.why_now,
                    a.decision_maker_role, a.source_url, a.tags_json, a.metadata_json,
                    a.notes_md, a.created_at, a.updated_at,
                    (SELECT count(*) FROM crm_contacts c WHERE c.account_id = a.id) AS contact_cnt,
                    (SELECT count(*) FROM crm_deals d WHERE d.account_id = a.id) AS deal_cnt
             FROM crm_accounts a WHERE 1=1",
        );
        let mut boxed: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
        if let Some(ref oid) = filter.org_id {
            if !vis.iter().any(|v| v == oid) {
                return Ok(vec![]);
            }
            sql.push_str(" AND a.org_id = ?");
            boxed.push(Box::new(oid.clone()));
        } else {
            let placeholders = vec!["?"; vis.len()].join(",");
            sql.push_str(&format!(" AND a.org_id IN ({})", placeholders));
            for v in &vis {
                boxed.push(Box::new(v.clone()));
            }
        }
        if let Some(ref seg) = filter.segment
            && !seg.trim().is_empty()
        {
            sql.push_str(" AND lower(a.segment) = lower(?)");
            boxed.push(Box::new(seg.trim().to_string()));
        }
        if let Some(ref country) = filter.country
            && !country.trim().is_empty()
        {
            sql.push_str(" AND upper(a.country) = upper(?)");
            boxed.push(Box::new(country.trim().to_string()));
        }
        if let Some(ref tier) = filter.tier
            && !tier.trim().is_empty()
        {
            sql.push_str(" AND upper(a.tier) = upper(?)");
            boxed.push(Box::new(tier.trim().to_string()));
        }
        if let Some(ref tag_str) = filter.tag {
            for t in tag_str.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                sql.push_str(" AND EXISTS (SELECT 1 FROM json_each(a.tags_json) je WHERE lower(je.value) = lower(?))");
                boxed.push(Box::new(t.to_string()));
            }
        }
        if let Some(ref q) = filter.q
            && !q.trim().is_empty()
        {
            let like = format!("%{}%", q.trim().to_lowercase());
            sql.push_str(
                " AND (lower(a.name) LIKE ? OR lower(a.why_now) LIKE ? OR lower(a.region) LIKE ? OR lower(a.segment) LIKE ? OR lower(a.size_signal) LIKE ?)",
            );
            for _ in 0..5 {
                boxed.push(Box::new(like.clone()));
            }
        }
        if let Some(has_c) = filter.has_contact {
            if has_c {
                sql.push_str(" AND EXISTS (SELECT 1 FROM crm_contacts c WHERE c.account_id = a.id AND (c.email != '' OR c.phone != ''))");
            } else {
                sql.push_str(" AND NOT EXISTS (SELECT 1 FROM crm_contacts c WHERE c.account_id = a.id AND (c.email != '' OR c.phone != ''))");
            }
        }
        if let Some(ref excl_pipe) = filter.exclude_pipeline_id
            && !excl_pipe.trim().is_empty()
        {
            sql.push_str(" AND NOT EXISTS (SELECT 1 FROM crm_deals d WHERE d.account_id = a.id AND d.pipeline_id = ?)");
            boxed.push(Box::new(excl_pipe.trim().to_string()));
        }
        sql.push_str(" ORDER BY CASE a.tier WHEN 'A' THEN 0 WHEN 'B' THEN 1 WHEN 'C' THEN 2 ELSE 3 END, a.name ASC");
        if let Some(lim) = filter.limit {
            sql.push_str(&format!(" LIMIT {}", lim.min(2000)));
        }
        let param_refs: Vec<&dyn rusqlite::ToSql> = boxed.iter().map(|b| b.as_ref()).collect();
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt
            .query_map(param_refs.as_slice(), row_to_account)?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn crm_account_facets(
        &self,
        viewer: &Actor,
        org_id: Option<&str>,
    ) -> Result<CrmAccountFacets> {
        let vis = self.visible_org_set(viewer)?;
        let allowed: Vec<String> = match org_id {
            Some(o) if vis.iter().any(|v| v == o) => vec![o.to_string()],
            Some(_) => return Ok(CrmAccountFacets { total: 0, segments: vec![], countries: vec![], tiers: vec![], tags: vec![] }),
            None => vis,
        };
        if allowed.is_empty() {
            return Ok(CrmAccountFacets { total: 0, segments: vec![], countries: vec![], tiers: vec![], tags: vec![] });
        }
        let ph = vec!["?"; allowed.len()].join(",");
        let params_refs: Vec<&dyn rusqlite::ToSql> =
            allowed.iter().map(|s| s as &dyn rusqlite::ToSql).collect();

        let total: i64 = self.conn.query_row(
            &format!("SELECT count(*) FROM crm_accounts WHERE org_id IN ({})", ph),
            params_refs.as_slice(),
            |r| r.get(0),
        )?;

        let group = |col: &str| -> Result<Vec<(String, i64)>> {
            let mut st = self.conn.prepare(&format!(
                "SELECT {col}, count(*) FROM crm_accounts WHERE org_id IN ({ph}) AND {col} != '' GROUP BY {col} ORDER BY count(*) DESC, {col} ASC"
            ))?;
            let out = st
                .query_map(params_refs.as_slice(), |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            Ok(out)
        };

        let mut tag_stmt = self.conn.prepare(&format!(
            "SELECT lower(je.value) AS tag, count(DISTINCT a.id) AS cnt
             FROM crm_accounts a, json_each(a.tags_json) je
             WHERE a.org_id IN ({ph}) AND trim(je.value) != ''
             GROUP BY lower(je.value)
             ORDER BY cnt DESC, tag ASC"
        ))?;
        let tags = tag_stmt
            .query_map(params_refs.as_slice(), |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        Ok(CrmAccountFacets {
            total,
            segments: group("segment")?,
            countries: group("country")?,
            tiers: group("tier")?,
            tags,
        })
    }

    /// Add and/or remove tags on one account (case-normalized to lowercase, deduplicated, sorted).
    pub fn crm_update_account_tags(
        &self,
        actor: &Actor,
        account_id: &str,
        add: &[String],
        remove: &[String],
        replace: Option<&[String]>,
    ) -> Result<CrmAccount> {
        let acc = self.crm_get_account(actor, account_id)?;
        let mut set: std::collections::BTreeSet<String> = match replace {
            Some(list) => list
                .iter()
                .map(|s| s.trim().to_lowercase())
                .filter(|s| !s.is_empty())
                .collect(),
            None => acc
                .tags
                .into_iter()
                .map(|s| s.trim().to_lowercase())
                .filter(|s| !s.is_empty())
                .collect(),
        };
        for t in add {
            let clean = t.trim().to_lowercase();
            if !clean.is_empty() {
                set.insert(clean);
            }
        }
        for t in remove {
            let clean = t.trim().to_lowercase();
            set.remove(&clean);
        }
        let tags: Vec<String> = set.into_iter().collect();
        let json = serde_json::to_string(&tags)?;
        self.conn.execute(
            "UPDATE crm_accounts SET tags_json = ?1, updated_at = ?2 WHERE id = ?3",
            params![json, now_iso(), acc.id],
        )?;
        self.crm_get_account(actor, &acc.id)
    }

    pub fn crm_batch_tag_accounts(
        &self,
        actor: &Actor,
        account_ids: &[String],
        add: &[String],
        remove: &[String],
    ) -> Result<usize> {
        let mut updated = 0usize;
        for aid in account_ids {
            self.crm_update_account_tags(actor, aid, add, remove, None)?;
            updated += 1;
        }
        Ok(updated)
    }

    // ---- Contacts ----

    pub fn crm_upsert_contact(&self, actor: &Actor, input: NewCrmContact) -> Result<CrmContact> {
        self.ensure_crm_org_visible(actor, &input.org_id)?;
        let name = input.name.trim();
        if name.is_empty() {
            bail!("contact name cannot be empty");
        }
        let relation = match input.relation.trim() {
            "" => "prospect",
            r @ ("prospect" | "client" | "partner" | "investor" | "media" | "personal") => r,
            other => bail!("invalid relation '{}'", other),
        };
        let id = input.id.filter(|s| !s.trim().is_empty()).unwrap_or_else(|| {
            let scope = input
                .account_id
                .as_deref()
                .map(slugify)
                .unwrap_or_else(|| input.org_id.clone());
            format!("{}:{}", scope, slugify(name))
        });
        let ts = now_iso();
        self.conn.execute(
            "INSERT INTO crm_contacts
                (id, org_id, account_id, name, role, email, phone, linkedin_url,
                 contact_quality, source_url, relation, cadence_days, notes_md, created_at, updated_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?14)
             ON CONFLICT(id) DO UPDATE SET
                account_id = COALESCE(excluded.account_id, crm_contacts.account_id),
                name = excluded.name,
                role = CASE WHEN excluded.role != '' THEN excluded.role ELSE crm_contacts.role END,
                email = CASE WHEN excluded.email != '' THEN excluded.email ELSE crm_contacts.email END,
                phone = CASE WHEN excluded.phone != '' THEN excluded.phone ELSE crm_contacts.phone END,
                linkedin_url = CASE WHEN excluded.linkedin_url != '' THEN excluded.linkedin_url ELSE crm_contacts.linkedin_url END,
                contact_quality = CASE WHEN excluded.contact_quality != '' THEN excluded.contact_quality ELSE crm_contacts.contact_quality END,
                source_url = CASE WHEN excluded.source_url != '' THEN excluded.source_url ELSE crm_contacts.source_url END,
                relation = excluded.relation,
                cadence_days = COALESCE(excluded.cadence_days, crm_contacts.cadence_days),
                notes_md = CASE WHEN excluded.notes_md != '' THEN excluded.notes_md ELSE crm_contacts.notes_md END,
                updated_at = excluded.updated_at",
            params![
                id,
                input.org_id,
                input.account_id,
                name,
                input.role.trim(),
                input.email.trim(),
                input.phone.trim(),
                input.linkedin_url.trim(),
                input.contact_quality.trim(),
                input.source_url.trim(),
                relation,
                input.cadence_days,
                input.notes_md,
                ts,
            ],
        )?;
        self.conn
            .query_row(
                "SELECT id, org_id, account_id, name, role, email, phone, linkedin_url,
                        contact_quality, source_url, relation, cadence_days, last_contacted_at,
                        notes_md, created_at, updated_at
                 FROM crm_contacts WHERE id = ?1",
                params![id],
                row_to_contact,
            )
            .map_err(Into::into)
    }

    pub fn crm_list_contacts(
        &self,
        viewer: &Actor,
        org_id: Option<&str>,
        account_id: Option<&str>,
        q: Option<&str>,
        limit: Option<usize>,
    ) -> Result<Vec<CrmContact>> {
        let vis = self.visible_org_set(viewer)?;
        if vis.is_empty() {
            return Ok(vec![]);
        }
        let mut sql = String::from(
            "SELECT id, org_id, account_id, name, role, email, phone, linkedin_url,
                    contact_quality, source_url, relation, cadence_days, last_contacted_at,
                    notes_md, created_at, updated_at
             FROM crm_contacts WHERE 1=1",
        );
        let mut boxed: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
        if let Some(oid) = org_id {
            if !vis.iter().any(|v| v == oid) {
                return Ok(vec![]);
            }
            sql.push_str(" AND org_id = ?");
            boxed.push(Box::new(oid.to_string()));
        } else {
            let ph = vec!["?"; vis.len()].join(",");
            sql.push_str(&format!(" AND org_id IN ({})", ph));
            for v in &vis {
                boxed.push(Box::new(v.clone()));
            }
        }
        if let Some(aid) = account_id {
            sql.push_str(" AND account_id = ?");
            boxed.push(Box::new(aid.to_string()));
        }
        if let Some(qs) = q
            && !qs.trim().is_empty()
        {
            let like = format!("%{}%", qs.trim().to_lowercase());
            sql.push_str(" AND (lower(name) LIKE ? OR lower(email) LIKE ? OR lower(role) LIKE ?)");
            for _ in 0..3 {
                boxed.push(Box::new(like.clone()));
            }
        }
        sql.push_str(" ORDER BY name ASC");
        if let Some(lim) = limit {
            sql.push_str(&format!(" LIMIT {}", lim.min(2000)));
        }
        let refs: Vec<&dyn rusqlite::ToSql> = boxed.iter().map(|b| b.as_ref()).collect();
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt
            .query_map(refs.as_slice(), row_to_contact)?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    // ---- Pipelines & Stages ----

    pub fn crm_create_pipeline(
        &self,
        actor: &Actor,
        input: NewCrmPipeline,
    ) -> Result<CrmPipelineBoard> {
        self.ensure_crm_org_visible(actor, &input.org_id)?;
        let name = input.name.trim();
        if name.is_empty() {
            bail!("pipeline name cannot be empty");
        }
        let id = input
            .id
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| slugify(name));
        let ts = now_iso();
        let currency = if input.default_currency.trim().is_empty() {
            "SEK"
        } else {
            input.default_currency.trim()
        };

        self.conn.execute(
            "INSERT INTO crm_pipelines
                (id, org_id, name, description, project_id, contract_id, default_currency, status, created_at, updated_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,'active',?8,?8)",
            params![
                id,
                input.org_id,
                name,
                input.description.trim(),
                input.project_id,
                input.contract_id,
                currency,
                ts,
            ],
        )?;

        let stages = if input.stages.is_empty() {
            preset_stages(input.preset.as_deref().unwrap_or("ai-native-b2b"))
        } else {
            input.stages
        };

        for (idx, st) in stages.into_iter().enumerate() {
            let pos = st.position.unwrap_or((idx + 1) as i64);
            self.insert_stage_row(&id, pos, &st)?;
        }

        self.crm_get_pipeline_board(actor, &id)
    }

    fn insert_stage_row(&self, pipeline_id: &str, position: i64, st: &NewCrmStage) -> Result<CrmStage> {
        let stage_id = format!("{}:{}", pipeline_id, slugify(&st.name));
        self.conn.execute(
            "INSERT INTO crm_stages
                (id, pipeline_id, position, name, stage_kind, agent_profile, skill_ref,
                 prompt_template, auto_create_case, expected_artifact)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![
                stage_id,
                pipeline_id,
                position,
                st.name.trim(),
                st.stage_kind.trim(),
                st.agent_profile,
                st.skill_ref,
                st.prompt_template,
                if st.auto_create_case { 1 } else { 0 },
                st.expected_artifact.trim(),
            ],
        )?;
        self.get_stage(&stage_id)
    }

    pub fn crm_add_stage(
        &self,
        actor: &Actor,
        pipeline_id: &str,
        input: NewCrmStage,
    ) -> Result<CrmStage> {
        let pipe = self.get_pipeline_raw(pipeline_id)?;
        self.ensure_crm_org_visible(actor, &pipe.org_id)?;
        let next_pos: i64 = match input.position {
            Some(p) => p,
            None => self.conn.query_row(
                "SELECT COALESCE(MAX(position), 0) + 1 FROM crm_stages WHERE pipeline_id = ?1",
                params![pipeline_id],
                |r| r.get(0),
            )?,
        };
        self.insert_stage_row(pipeline_id, next_pos, &input)
    }

    fn get_pipeline_raw(&self, id: &str) -> Result<CrmPipeline> {
        self.conn
            .query_row(
                "SELECT p.id, p.org_id, p.name, p.description, p.project_id, p.contract_id,
                        p.default_currency, p.status, p.created_at, p.updated_at,
                        (SELECT count(*) FROM crm_deals d WHERE d.pipeline_id = p.id),
                        (SELECT count(*) FROM crm_stages s WHERE s.pipeline_id = p.id)
                 FROM crm_pipelines p WHERE p.id = ?1",
                params![id],
                row_to_pipeline,
            )
            .optional()?
            .ok_or_else(|| anyhow!("crm pipeline '{}' not found", id))
    }

    fn get_stage(&self, id: &str) -> Result<CrmStage> {
        self.conn
            .query_row(
                "SELECT id, pipeline_id, position, name, stage_kind, agent_profile, skill_ref,
                        prompt_template, auto_create_case, expected_artifact
                 FROM crm_stages WHERE id = ?1",
                params![id],
                row_to_stage,
            )
            .optional()?
            .ok_or_else(|| anyhow!("crm stage '{}' not found", id))
    }

    pub fn crm_list_stages(&self, pipeline_id: &str) -> Result<Vec<CrmStage>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, pipeline_id, position, name, stage_kind, agent_profile, skill_ref,
                    prompt_template, auto_create_case, expected_artifact
             FROM crm_stages WHERE pipeline_id = ?1 ORDER BY position ASC, id ASC",
        )?;
        let rows = stmt
            .query_map(params![pipeline_id], row_to_stage)?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn crm_list_pipelines(
        &self,
        viewer: &Actor,
        org_id: Option<&str>,
    ) -> Result<Vec<CrmPipeline>> {
        let vis = self.visible_org_set(viewer)?;
        if vis.is_empty() {
            return Ok(vec![]);
        }
        let mut sql = String::from(
            "SELECT p.id, p.org_id, p.name, p.description, p.project_id, p.contract_id,
                    p.default_currency, p.status, p.created_at, p.updated_at,
                    (SELECT count(*) FROM crm_deals d WHERE d.pipeline_id = p.id),
                    (SELECT count(*) FROM crm_stages s WHERE s.pipeline_id = p.id)
             FROM crm_pipelines p WHERE p.status = 'active'",
        );
        let mut boxed: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
        if let Some(oid) = org_id {
            if !vis.iter().any(|v| v == oid) {
                return Ok(vec![]);
            }
            sql.push_str(" AND p.org_id = ?");
            boxed.push(Box::new(oid.to_string()));
        } else {
            let ph = vec!["?"; vis.len()].join(",");
            sql.push_str(&format!(" AND p.org_id IN ({})", ph));
            for v in &vis {
                boxed.push(Box::new(v.clone()));
            }
        }
        sql.push_str(" ORDER BY p.org_id ASC, p.name ASC");
        let refs: Vec<&dyn rusqlite::ToSql> = boxed.iter().map(|b| b.as_ref()).collect();
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt
            .query_map(refs.as_slice(), row_to_pipeline)?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn crm_get_pipeline_board(
        &self,
        viewer: &Actor,
        pipeline_id: &str,
    ) -> Result<CrmPipelineBoard> {
        let pipeline = self.get_pipeline_raw(pipeline_id)?;
        self.ensure_crm_org_visible(viewer, &pipeline.org_id)?;
        let stages = self.crm_list_stages(pipeline_id)?;
        let deals = self.crm_list_deals(viewer, Some(pipeline_id), None, None)?;
        let total_deals = deals.len();
        let columns = stages
            .into_iter()
            .map(|stage| {
                let col_deals: Vec<CrmDeal> = deals
                    .iter()
                    .filter(|d| d.stage_id == stage.id)
                    .cloned()
                    .collect();
                CrmStageColumn {
                    stage,
                    deals: col_deals,
                }
            })
            .collect();
        Ok(CrmPipelineBoard {
            pipeline,
            columns,
            total_deals,
        })
    }

    // ---- Deals (mass-create, move, dispatch to cases, attach artifacts) ----

    pub fn crm_batch_create_deals(
        &self,
        actor: &Actor,
        req: BatchCreateDealsRequest,
    ) -> Result<BatchCreateDealsResult> {
        let pipe = self.get_pipeline_raw(&req.pipeline_id)?;
        self.ensure_crm_org_visible(actor, &pipe.org_id)?;
        let stages = self.crm_list_stages(&pipe.id)?;
        if stages.is_empty() {
            bail!("pipeline '{}' has no stages", pipe.id);
        }
        let target_stage = match req.stage_id {
            Some(ref sid) => self.resolve_stage(&pipe.id, sid)?,
            None => stages[0].clone(),
        };

        let accounts: Vec<CrmAccount> = if !req.account_ids.is_empty() {
            let mut out = Vec::with_capacity(req.account_ids.len());
            for aid in &req.account_ids {
                out.push(self.crm_get_account(actor, aid)?);
            }
            out
        } else {
            let mut f = req.filter.clone();
            if f.org_id.is_none() {
                f.org_id = Some(pipe.org_id.clone());
            }
            self.crm_list_accounts(actor, &f)?
        };

        let mut created = Vec::new();
        let mut skipped_existing = 0usize;
        let ts = now_iso();

        for acc in accounts {
            let exists: bool = self
                .conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM crm_deals WHERE pipeline_id = ?1 AND account_id = ?2)",
                    params![pipe.id, acc.id],
                    |r| r.get(0),
                )?;
            if exists {
                skipped_existing += 1;
                continue;
            }

            let primary_contact_id: Option<String> = self
                .conn
                .query_row(
                    "SELECT id FROM crm_contacts WHERE account_id = ?1
                     ORDER BY CASE WHEN email != '' THEN 0 ELSE 1 END, id ASC LIMIT 1",
                    params![acc.id],
                    |r| r.get(0),
                )
                .optional()?;

            let deal_id = format!("deal_{}_{}", slugify(&pipe.id), slugify(&acc.name));
            let priority = req.priority.clone().unwrap_or_else(|| match acc.tier.as_str() {
                "A" => "high".to_string(),
                "C" => "low".to_string(),
                _ => "medium".to_string(),
            });
            let status = stage_kind_to_deal_status(&target_stage.stage_kind);

            self.conn.execute(
                "INSERT INTO crm_deals
                    (id, org_id, pipeline_id, stage_id, account_id, primary_contact_id, title,
                     owner_id, priority, value_amount, currency, status, artifacts_json, summary_md,
                     stage_entered_at, created_at, updated_at)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,'[]',?13,?14,?14,?14)",
                params![
                    deal_id,
                    pipe.org_id,
                    pipe.id,
                    target_stage.id,
                    acc.id,
                    primary_contact_id,
                    acc.name,
                    actor.id,
                    priority,
                    req.value_amount,
                    pipe.default_currency,
                    status,
                    acc.why_now,
                    ts,
                ],
            )?;

            if let Some(ref pcid) = primary_contact_id {
                self.conn.execute(
                    "INSERT OR IGNORE INTO crm_deal_contacts (deal_id, contact_id, deal_role, is_primary, notes, created_at)
                     VALUES (?1, ?2, 'decision_maker', 1, '', ?3)",
                    params![deal_id, pcid, ts],
                )?;
            }

            self.conn.execute(
                "INSERT INTO crm_interactions
                    (org_id, deal_id, account_id, contact_id, actor_id, kind, summary, detail_md, created_at)
                 VALUES (?1,?2,?3,?4,?5,'stage_change',?6,'',?7)",
                params![
                    pipe.org_id,
                    deal_id,
                    acc.id,
                    primary_contact_id,
                    actor.id,
                    format!("Skapad i steg: {}", target_stage.name),
                    ts,
                ],
            )?;

            if target_stage.auto_create_case
                && matches!(target_stage.stage_kind.as_str(), "agent" | "gate")
            {
                let _ = self.dispatch_case_for_deal(actor, &deal_id, &pipe, &target_stage)?;
            }

            created.push(self.crm_get_deal(actor, &deal_id)?);
        }

        Ok(BatchCreateDealsResult {
            pipeline_id: pipe.id,
            stage_id: target_stage.id,
            created,
            skipped_existing,
        })
    }

    pub fn resolve_stage(&self, pipeline_id: &str, stage_ref: &str) -> Result<CrmStage> {
        let s = stage_ref.trim();
        if let Ok(st) = self.get_stage(s)
            && st.pipeline_id == pipeline_id
        {
            return Ok(st);
        }
        let prefixed = format!("{}:{}", pipeline_id, slugify(s));
        if let Ok(st) = self.get_stage(&prefixed) {
            return Ok(st);
        }
        let stages = self.crm_list_stages(pipeline_id)?;
        if let Ok(pos) = s.parse::<i64>()
            && let Some(st) = stages.iter().find(|st| st.position == pos)
        {
            return Ok(st.clone());
        }
        if let Some(st) = stages.iter().find(|st| st.name.eq_ignore_ascii_case(s)) {
            return Ok(st.clone());
        }
        bail!(
            "stage '{}' not found in pipeline '{}' (available: {})",
            stage_ref,
            pipeline_id,
            stages
                .iter()
                .map(|x| format!("{}={}", x.position, x.id))
                .collect::<Vec<_>>()
                .join(", ")
        )
    }

    pub fn crm_get_deal(&self, viewer: &Actor, deal_id: &str) -> Result<CrmDeal> {
        let deal = self
            .conn
            .query_row(
                "SELECT d.id, d.org_id, d.pipeline_id, d.stage_id, d.account_id, d.primary_contact_id,
                        d.title, d.owner_id, d.priority, d.value_amount, d.currency, d.status,
                        d.active_case_id, d.contract_id, d.next_action_at, d.artifacts_json,
                        d.summary_md, d.stage_entered_at, d.created_at, d.updated_at,
                        a.name, a.segment, a.country, a.tier, a.why_now, a.tags_json,
                        c.name, c.email,
                        k.agent_state
                 FROM crm_deals d
                 JOIN crm_accounts a ON a.id = d.account_id
                 LEFT JOIN crm_contacts c ON c.id = d.primary_contact_id
                 LEFT JOIN cases k ON k.id = d.active_case_id
                 WHERE d.id = ?1",
                params![deal_id],
                row_to_deal,
            )
            .optional()?
            .ok_or_else(|| anyhow!("crm deal '{}' not found", deal_id))?;
        self.ensure_crm_org_visible(viewer, &deal.org_id)?;
        Ok(deal)
    }

    pub fn crm_list_deals(
        &self,
        viewer: &Actor,
        pipeline_id: Option<&str>,
        stage_id: Option<&str>,
        org_id: Option<&str>,
    ) -> Result<Vec<CrmDeal>> {
        let vis = self.visible_org_set(viewer)?;
        if vis.is_empty() {
            return Ok(vec![]);
        }
        let mut sql = String::from(
            "SELECT d.id, d.org_id, d.pipeline_id, d.stage_id, d.account_id, d.primary_contact_id,
                    d.title, d.owner_id, d.priority, d.value_amount, d.currency, d.status,
                    d.active_case_id, d.contract_id, d.next_action_at, d.artifacts_json,
                    d.summary_md, d.stage_entered_at, d.created_at, d.updated_at,
                    a.name, a.segment, a.country, a.tier, a.why_now, a.tags_json,
                    c.name, c.email,
                    k.agent_state
             FROM crm_deals d
             JOIN crm_accounts a ON a.id = d.account_id
             LEFT JOIN crm_contacts c ON c.id = d.primary_contact_id
             LEFT JOIN cases k ON k.id = d.active_case_id
             WHERE 1=1",
        );
        let mut boxed: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
        if let Some(oid) = org_id {
            if !vis.iter().any(|v| v == oid) {
                return Ok(vec![]);
            }
            sql.push_str(" AND d.org_id = ?");
            boxed.push(Box::new(oid.to_string()));
        } else {
            let ph = vec!["?"; vis.len()].join(",");
            sql.push_str(&format!(" AND d.org_id IN ({})", ph));
            for v in &vis {
                boxed.push(Box::new(v.clone()));
            }
        }
        if let Some(pid) = pipeline_id {
            sql.push_str(" AND d.pipeline_id = ?");
            boxed.push(Box::new(pid.to_string()));
        }
        if let Some(sid) = stage_id {
            sql.push_str(" AND d.stage_id = ?");
            boxed.push(Box::new(sid.to_string()));
        }
        sql.push_str(
            " ORDER BY CASE d.priority WHEN 'critical' THEN 0 WHEN 'high' THEN 1 WHEN 'medium' THEN 2 ELSE 3 END, d.updated_at DESC",
        );
        let refs: Vec<&dyn rusqlite::ToSql> = boxed.iter().map(|b| b.as_ref()).collect();
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt
            .query_map(refs.as_slice(), row_to_deal)?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn crm_get_deal_detail(&self, viewer: &Actor, deal_id: &str) -> Result<CrmDealDetail> {
        let deal = self.crm_get_deal(viewer, deal_id)?;
        let pipeline = self.get_pipeline_raw(&deal.pipeline_id)?;
        let stages = self.crm_list_stages(&pipeline.id)?;
        let stage = self.get_stage(&deal.stage_id)?;
        let account = self.crm_get_account(viewer, &deal.account_id)?;
        let contacts =
            self.crm_list_contacts(viewer, Some(&deal.org_id), Some(&deal.account_id), None, None)?;
        let deal_contacts = self.crm_list_deal_contacts(viewer, deal_id)?;
        let interactions = self.crm_list_interactions(viewer, Some(deal_id), None, Some(100))?;
        Ok(CrmDealDetail {
            deal,
            pipeline,
            stage,
            stages,
            account,
            contacts,
            deal_contacts,
            interactions,
        })
    }

    pub fn crm_list_deal_contacts(
        &self,
        viewer: &Actor,
        deal_id: &str,
    ) -> Result<Vec<CrmDealContact>> {
        let _ = self.crm_get_deal(viewer, deal_id)?;
        let mut stmt = self.conn.prepare(
            "SELECT dc.deal_id, dc.contact_id, dc.deal_role, dc.is_primary, dc.notes, dc.created_at,
                    c.id, c.org_id, c.account_id, c.name, c.role, c.email, c.phone, c.linkedin_url,
                    c.contact_quality, c.source_url, c.relation, c.cadence_days, c.last_contacted_at,
                    c.notes_md, c.created_at, c.updated_at,
                    a.name
             FROM crm_deal_contacts dc
             JOIN crm_contacts c ON c.id = dc.contact_id
             LEFT JOIN crm_accounts a ON a.id = c.account_id
             WHERE dc.deal_id = ?1
             ORDER BY dc.is_primary DESC, dc.created_at ASC",
        )?;
        let rows = stmt
            .query_map(params![deal_id], |r| {
                let is_p: i64 = r.get(3)?;
                Ok(CrmDealContact {
                    deal_id: r.get(0)?,
                    contact_id: r.get(1)?,
                    deal_role: r.get(2)?,
                    is_primary: is_p != 0,
                    notes: r.get(4)?,
                    created_at: r.get(5)?,
                    contact: CrmContact {
                        id: r.get(6)?,
                        org_id: r.get(7)?,
                        account_id: r.get(8)?,
                        name: r.get(9)?,
                        role: r.get(10)?,
                        email: r.get(11)?,
                        phone: r.get(12)?,
                        linkedin_url: r.get(13)?,
                        contact_quality: r.get(14)?,
                        source_url: r.get(15)?,
                        relation: r.get(16)?,
                        cadence_days: r.get(17)?,
                        last_contacted_at: r.get(18)?,
                        notes_md: r.get(19)?,
                        created_at: r.get(20)?,
                        updated_at: r.get(21)?,
                    },
                    contact_account_name: r.get(22)?,
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Link an existing contact (from the same account OR an external org, e.g. referral/connector) to a deal.
    pub fn crm_link_deal_contact(
        &self,
        actor: &Actor,
        deal_id: &str,
        contact_id: &str,
        deal_role: &str,
        is_primary: bool,
        notes: &str,
    ) -> Result<Vec<CrmDealContact>> {
        let deal = self.crm_get_deal(actor, deal_id)?;
        let contact_org: String = self
            .conn
            .query_row(
                "SELECT org_id FROM crm_contacts WHERE id = ?1",
                params![contact_id],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| anyhow!("crm contact '{}' not found", contact_id))?;
        self.ensure_crm_org_visible(actor, &contact_org)?;

        let role = match deal_role.trim() {
            "" => "stakeholder",
            r @ ("decision_maker" | "champion" | "stakeholder" | "technical" | "billing"
            | "connector" | "referral") => r,
            other => bail!("invalid deal_role '{}'", other),
        };
        let ts = now_iso();
        if is_primary {
            self.conn.execute(
                "UPDATE crm_deal_contacts SET is_primary = 0 WHERE deal_id = ?1",
                params![deal.id],
            )?;
            self.conn.execute(
                "UPDATE crm_deals SET primary_contact_id = ?1, updated_at = ?2 WHERE id = ?3",
                params![contact_id, ts, deal.id],
            )?;
        }
        self.conn.execute(
            "INSERT INTO crm_deal_contacts (deal_id, contact_id, deal_role, is_primary, notes, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(deal_id, contact_id) DO UPDATE SET
                deal_role = excluded.deal_role,
                is_primary = CASE WHEN excluded.is_primary = 1 THEN 1 ELSE crm_deal_contacts.is_primary END,
                notes = CASE WHEN excluded.notes != '' THEN excluded.notes ELSE crm_deal_contacts.notes END",
            params![
                deal.id,
                contact_id,
                role,
                if is_primary { 1 } else { 0 },
                notes.trim(),
                ts,
            ],
        )?;
        // If deal had no primary_contact_id yet, set it.
        if deal.primary_contact_id.is_none() {
            self.conn.execute(
                "UPDATE crm_deals SET primary_contact_id = ?1, updated_at = ?2 WHERE id = ?3",
                params![contact_id, ts, deal.id],
            )?;
        }
        self.crm_list_deal_contacts(actor, &deal.id)
    }

    pub fn crm_unlink_deal_contact(
        &self,
        actor: &Actor,
        deal_id: &str,
        contact_id: &str,
    ) -> Result<Vec<CrmDealContact>> {
        let deal = self.crm_get_deal(actor, deal_id)?;
        self.conn.execute(
            "DELETE FROM crm_deal_contacts WHERE deal_id = ?1 AND contact_id = ?2",
            params![deal.id, contact_id],
        )?;
        if deal.primary_contact_id.as_deref() == Some(contact_id) {
            let next_pc: Option<String> = self
                .conn
                .query_row(
                    "SELECT contact_id FROM crm_deal_contacts WHERE deal_id = ?1 ORDER BY is_primary DESC, created_at ASC LIMIT 1",
                    params![deal.id],
                    |r| r.get(0),
                )
                .optional()?;
            self.conn.execute(
                "UPDATE crm_deals SET primary_contact_id = ?1, updated_at = ?2 WHERE id = ?3",
                params![next_pc, now_iso(), deal.id],
            )?;
        }
        self.crm_list_deal_contacts(actor, &deal.id)
    }

    /// Move a deal to another stage in its pipeline, optionally dispatching a linked Koherent case.
    pub fn crm_move_deal(
        &self,
        actor: &Actor,
        deal_id: &str,
        stage_ref: &str,
        dispatch_override: Option<bool>,
        note: Option<&str>,
    ) -> Result<MoveDealResult> {
        let deal = self.crm_get_deal(actor, deal_id)?;
        let pipe = self.get_pipeline_raw(&deal.pipeline_id)?;
        let target_stage = self.resolve_stage(&deal.pipeline_id, stage_ref)?;
        let ts = now_iso();
        let new_status = stage_kind_to_deal_status(&target_stage.stage_kind);

        self.conn.execute(
            "UPDATE crm_deals
             SET stage_id = ?1, status = ?2, stage_entered_at = ?3, updated_at = ?3
             WHERE id = ?4",
            params![target_stage.id, new_status, ts, deal.id],
        )?;

        let summary = match note.map(str::trim).filter(|s| !s.is_empty()) {
            Some(n) => format!("→ {} ({})", target_stage.name, n),
            None => format!("→ {}", target_stage.name),
        };
        let int_kind = match target_stage.stage_kind.as_str() {
            "won" => "won",
            "lost" => "lost",
            _ => "stage_change",
        };
        self.conn.execute(
            "INSERT INTO crm_interactions
                (org_id, deal_id, account_id, contact_id, actor_id, kind, summary, detail_md, created_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,'',?8)",
            params![
                deal.org_id,
                deal.id,
                deal.account_id,
                deal.primary_contact_id,
                actor.id,
                int_kind,
                summary,
                ts,
            ],
        )?;

        let should_dispatch = dispatch_override.unwrap_or(
            target_stage.auto_create_case
                && matches!(target_stage.stage_kind.as_str(), "agent" | "gate"),
        );

        let dispatched_case_id = if should_dispatch {
            Some(self.dispatch_case_for_deal(actor, &deal.id, &pipe, &target_stage)?)
        } else {
            None
        };

        let updated = self.crm_get_deal(actor, &deal.id)?;
        Ok(MoveDealResult {
            deal: updated,
            dispatched_case_id,
        })
    }

    pub fn crm_batch_move_deals(
        &self,
        actor: &Actor,
        pipeline_id: &str,
        from_stage_ref: Option<&str>,
        to_stage_ref: &str,
        deal_ids: Vec<String>,
        dispatch_override: Option<bool>,
    ) -> Result<Vec<MoveDealResult>> {
        let pipe = self.get_pipeline_raw(pipeline_id)?;
        self.ensure_crm_org_visible(actor, &pipe.org_id)?;
        let target_stage = self.resolve_stage(pipeline_id, to_stage_ref)?;
        let ids: Vec<String> = if !deal_ids.is_empty() {
            deal_ids
        } else if let Some(from_ref) = from_stage_ref {
            let from_stage = self.resolve_stage(pipeline_id, from_ref)?;
            self.crm_list_deals(actor, Some(pipeline_id), Some(&from_stage.id), None)?
                .into_iter()
                .map(|d| d.id)
                .collect()
        } else {
            bail!("provide either deal_ids or from_stage_id");
        };

        let mut results = Vec::with_capacity(ids.len());
        for did in ids {
            results.push(self.crm_move_deal(actor, &did, &target_stage.id, dispatch_override, None)?);
        }
        Ok(results)
    }

    fn dispatch_case_for_deal(
        &self,
        actor: &Actor,
        deal_id: &str,
        pipe: &CrmPipeline,
        stage: &CrmStage,
    ) -> Result<String> {
        let deal = self.crm_get_deal(actor, deal_id)?;
        let acc = self.crm_get_account(actor, &deal.account_id)?;
        let contacts =
            self.crm_list_contacts(actor, Some(&deal.org_id), Some(&deal.account_id), None, None)?;

        let assignee = stage
            .agent_profile
            .clone()
            .filter(|a| !a.trim().is_empty())
            .unwrap_or_else(|| {
                if stage.stage_kind == "gate" {
                    actor.id.clone()
                } else {
                    "scout".to_string()
                }
            });

        // Ensure assignee actor exists (fallback to actor.id if custom unknown profile).
        let assignee_ok: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM actors WHERE id = ?1)",
            params![assignee],
            |r| r.get(0),
        )?;
        let final_assignee = if assignee_ok { assignee } else { actor.id.clone() };

        let today = Utc::now().format("%Y-%m-%d").to_string();
        let case_id = format!(
            "{}-crm-{}-{}",
            today,
            slugify(&acc.name),
            slugify(&stage.name)
        );
        // Ensure unique case_id if re-entering the same stage on the same day.
        let exists: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM cases WHERE id = ?1)",
            params![case_id],
            |r| r.get(0),
        )?;
        let final_case_id = if exists {
            format!("{}-{}", case_id, Utc::now().timestamp() % 10000)
        } else {
            case_id
        };

        let contact_lines = if contacts.is_empty() {
            "- *(Ingen kontakt registrerad ännu)*".to_string()
        } else {
            contacts
                .iter()
                .map(|c| {
                    format!(
                        "- **{}** ({}) — {} {} [{}]",
                        c.name, c.role, c.email, c.phone, c.contact_quality
                    )
                })
                .collect::<Vec<_>>()
                .join("\n")
        };

        let artifact_lines = if deal.artifacts.is_empty() {
            "- *(Inga artefakter ännu)*".to_string()
        } else {
            deal.artifacts
                .iter()
                .map(|a| format!("- `[{}]` **{}** — `{}`", a.kind, a.title, a.path))
                .collect::<Vec<_>>()
                .join("\n")
        };

        let body_md = format!(
            "# CRM Steg: {stage_name} — {acc_name}\n\n\
             - **Pipeline:** `{pipe_id}` ({pipe_name})\n\
             - **Deal:** `{deal_id}` (Prio: {prio}, Tier: {tier})\n\
             - **Org / Segment / Land:** `{org}` · `{seg}` · `{country}`\n\
             - **Storlekssignal:** {size}\n\
             - **Varför nu:** {why_now}\n\
             - **Beslutsfattare (roll):** {dm_role}\n\
             - **Webb:** {web}\n\
             - **Förväntad artefakt:** `{exp}`\n\n\
             ## Kontakter\n{contacts}\n\n\
             ## Befintliga artefakter\n{artifacts}\n\n\
             ## Uppdrag för detta steg\n{prompt}\n\n\
             > När steget är klart: bifoga artefakt med `koherent crm deal attach {deal_id} --kind {exp_or_note} --title \"...\" --path \"...\"` och flytta dealen till nästa steg.\n",
            stage_name = stage.name,
            acc_name = acc.name,
            pipe_id = pipe.id,
            pipe_name = pipe.name,
            deal_id = deal.id,
            prio = deal.priority,
            tier = acc.tier,
            org = deal.org_id,
            seg = acc.segment,
            country = acc.country,
            size = acc.size_signal,
            why_now = acc.why_now,
            dm_role = acc.decision_maker_role,
            web = acc.website,
            exp = stage.expected_artifact,
            contacts = contact_lines,
            artifacts = artifact_lines,
            prompt = if stage.prompt_template.is_empty() {
                "Utför stegets leverans för målorganisationen."
            } else {
                &stage.prompt_template
            },
            exp_or_note = if stage.expected_artifact.is_empty() {
                "deliverable"
            } else {
                &stage.expected_artifact
            },
        );

        let prio_enum = match deal.priority.as_str() {
            "critical" => Priority::Critical,
            "high" => Priority::High,
            "low" => Priority::Low,
            _ => Priority::Medium,
        };

        let (created_case, _) = self
            .create_case(
                actor,
                NewCase {
                    id: Some(final_case_id.clone()),
                    project_id: pipe.project_id.clone(),
                    pillar_id: None,
                    title: format!("[CRM: {}] {} — {}", pipe.name, acc.name, stage.name),
                    status: Status::Active,
                    status_detail: format!("CRM deal {} i steg {}", deal.id, stage.name),
                    priority: prio_enum,
                    owner_id: deal.owner_id.clone(),
                    assignee_id: final_assignee.clone(),
                    visibility: Visibility::Shared,
                    workflow_ref: stage.skill_ref.clone(),
                    planned_start: None,
                    planned_end: None,
                    due_at: deal.next_action_at.clone(),
                    estimated_minutes: None,
                    body_md,
                },
            )
            .with_context(|| format!("failed to dispatch case for crm deal {}", deal.id))?;

        // Set org_id + agent_state appropriately on the dispatched case.
        let agent_state = if stage.stage_kind == "gate" {
            AgentState::BlockedOnHuman.as_str()
        } else {
            AgentState::Queued.as_str()
        };
        let gate_prompt: Option<String> = if stage.stage_kind == "gate" {
            Some(format!(
                "Godkänn CRM-steg '{}' för {} (pipeline '{}'): {}",
                stage.name,
                acc.name,
                pipe.name,
                if stage.prompt_template.is_empty() {
                    "Granska material och godkänn utskick."
                } else {
                    &stage.prompt_template
                }
            ))
        } else {
            None
        };
        self.conn.execute(
            "UPDATE cases SET org_id = ?1, agent_state = ?2, gate_prompt = ?3 WHERE id = ?4",
            params![deal.org_id, agent_state, gate_prompt, created_case.id],
        )?;

        self.conn.execute(
            "UPDATE crm_deals SET active_case_id = ?1, updated_at = ?2 WHERE id = ?3",
            params![created_case.id, now_iso(), deal.id],
        )?;

        Ok(created_case.id)
    }

    pub fn crm_attach_artifact(
        &self,
        actor: &Actor,
        deal_id: &str,
        kind: &str,
        title: &str,
        path: &str,
    ) -> Result<CrmDeal> {
        let mut deal = self.crm_get_deal(actor, deal_id)?;
        let ts = now_iso();
        deal.artifacts.push(CrmArtifact {
            kind: kind.trim().to_string(),
            title: title.trim().to_string(),
            path: path.trim().to_string(),
            created_at: ts.clone(),
        });
        let json = serde_json::to_string(&deal.artifacts)?;
        self.conn.execute(
            "UPDATE crm_deals SET artifacts_json = ?1, updated_at = ?2 WHERE id = ?3",
            params![json, ts, deal.id],
        )?;
        self.conn.execute(
            "INSERT INTO crm_interactions
                (org_id, deal_id, account_id, contact_id, actor_id, kind, summary, detail_md, artifact_path, created_at)
             VALUES (?1,?2,?3,?4,?5,'artifact',?6,'',?7,?8)",
            params![
                deal.org_id,
                deal.id,
                deal.account_id,
                deal.primary_contact_id,
                actor.id,
                format!("[{}] {}", kind.trim(), title.trim()),
                path.trim(),
                ts,
            ],
        )?;
        self.crm_get_deal(actor, &deal.id)
    }

    pub fn crm_log_interaction(
        &self,
        actor: &Actor,
        input: NewCrmInteraction,
    ) -> Result<CrmInteraction> {
        let (org_id, deal_id, account_id, contact_id) = if let Some(ref did) = input.deal_id {
            let d = self.crm_get_deal(actor, did)?;
            (
                d.org_id,
                Some(d.id),
                input.account_id.or(Some(d.account_id)),
                input.contact_id.or(d.primary_contact_id),
            )
        } else if let Some(ref aid) = input.account_id {
            let a = self.crm_get_account(actor, aid)?;
            (a.org_id, None, Some(a.id), input.contact_id)
        } else {
            bail!("interaction requires deal_id or account_id");
        };

        let ts = now_iso();
        self.conn.execute(
            "INSERT INTO crm_interactions
                (org_id, deal_id, account_id, contact_id, actor_id, kind, summary, detail_md, artifact_path, created_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![
                org_id,
                deal_id,
                account_id,
                contact_id,
                actor.id,
                input.kind.trim(),
                input.summary.trim(),
                input.detail_md,
                input.artifact_path,
                ts,
            ],
        )?;
        let id = self.conn.last_insert_rowid();

        if let Some(ref cid) = contact_id
            && matches!(
                input.kind.as_str(),
                "email_sent" | "email_reply" | "call" | "meeting"
            )
        {
            self.conn.execute(
                "UPDATE crm_contacts SET last_contacted_at = ?1, updated_at = ?1 WHERE id = ?2",
                params![ts, cid],
            )?;
        }

        if let Some(ref did) = deal_id {
            self.conn.execute(
                "UPDATE crm_deals SET updated_at = ?1 WHERE id = ?2",
                params![ts, did],
            )?;
        }

        self.conn
            .query_row(
                "SELECT id, org_id, deal_id, account_id, contact_id, actor_id, kind, summary, detail_md, artifact_path, created_at
                 FROM crm_interactions WHERE id = ?1",
                params![id],
                row_to_interaction,
            )
            .map_err(Into::into)
    }

    pub fn crm_list_interactions(
        &self,
        viewer: &Actor,
        deal_id: Option<&str>,
        account_id: Option<&str>,
        limit: Option<usize>,
    ) -> Result<Vec<CrmInteraction>> {
        let vis = self.visible_org_set(viewer)?;
        if vis.is_empty() {
            return Ok(vec![]);
        }
        let ph = vec!["?"; vis.len()].join(",");
        let mut sql = format!(
            "SELECT id, org_id, deal_id, account_id, contact_id, actor_id, kind, summary, detail_md, artifact_path, created_at
             FROM crm_interactions WHERE org_id IN ({})",
            ph
        );
        let mut boxed: Vec<Box<dyn rusqlite::ToSql>> =
            vis.into_iter().map(|v| Box::new(v) as Box<dyn rusqlite::ToSql>).collect();
        if let Some(did) = deal_id {
            sql.push_str(" AND deal_id = ?");
            boxed.push(Box::new(did.to_string()));
        }
        if let Some(aid) = account_id {
            sql.push_str(" AND account_id = ?");
            boxed.push(Box::new(aid.to_string()));
        }
        sql.push_str(" ORDER BY created_at DESC, id DESC");
        if let Some(lim) = limit {
            sql.push_str(&format!(" LIMIT {}", lim.min(500)));
        }
        let refs: Vec<&dyn rusqlite::ToSql> = boxed.iter().map(|b| b.as_ref()).collect();
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt
            .query_map(refs.as_slice(), row_to_interaction)?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }
}

fn stage_kind_to_deal_status(kind: &str) -> &'static str {
    match kind {
        "won" => "won",
        "lost" => "lost",
        "parked" => "parked",
        _ => "open",
    }
}

fn row_to_account(r: &rusqlite::Row<'_>) -> rusqlite::Result<CrmAccount> {
    let tags_str: String = r.get(14)?;
    let meta_str: String = r.get(15)?;
    Ok(CrmAccount {
        id: r.get(0)?,
        org_id: r.get(1)?,
        name: r.get(2)?,
        segment: r.get(3)?,
        country: r.get(4)?,
        region: r.get(5)?,
        account_type: r.get(6)?,
        tier: r.get(7)?,
        website: r.get(8)?,
        size_signal: r.get(9)?,
        current_solution: r.get(10)?,
        why_now: r.get(11)?,
        decision_maker_role: r.get(12)?,
        source_url: r.get(13)?,
        tags: serde_json::from_str(&tags_str).unwrap_or_default(),
        metadata: serde_json::from_str(&meta_str)
            .unwrap_or_else(|_| serde_json::Value::Object(Default::default())),
        notes_md: r.get(16)?,
        created_at: r.get(17)?,
        updated_at: r.get(18)?,
        contact_count: r.get(19)?,
        deal_count: r.get(20)?,
    })
}

fn row_to_contact(r: &rusqlite::Row<'_>) -> rusqlite::Result<CrmContact> {
    Ok(CrmContact {
        id: r.get(0)?,
        org_id: r.get(1)?,
        account_id: r.get(2)?,
        name: r.get(3)?,
        role: r.get(4)?,
        email: r.get(5)?,
        phone: r.get(6)?,
        linkedin_url: r.get(7)?,
        contact_quality: r.get(8)?,
        source_url: r.get(9)?,
        relation: r.get(10)?,
        cadence_days: r.get(11)?,
        last_contacted_at: r.get(12)?,
        notes_md: r.get(13)?,
        created_at: r.get(14)?,
        updated_at: r.get(15)?,
    })
}

fn row_to_pipeline(r: &rusqlite::Row<'_>) -> rusqlite::Result<CrmPipeline> {
    Ok(CrmPipeline {
        id: r.get(0)?,
        org_id: r.get(1)?,
        name: r.get(2)?,
        description: r.get(3)?,
        project_id: r.get(4)?,
        contract_id: r.get(5)?,
        default_currency: r.get(6)?,
        status: r.get(7)?,
        created_at: r.get(8)?,
        updated_at: r.get(9)?,
        deal_count: r.get(10)?,
        stage_count: r.get(11)?,
    })
}

fn row_to_stage(r: &rusqlite::Row<'_>) -> rusqlite::Result<CrmStage> {
    let auto_case: i64 = r.get(8)?;
    Ok(CrmStage {
        id: r.get(0)?,
        pipeline_id: r.get(1)?,
        position: r.get(2)?,
        name: r.get(3)?,
        stage_kind: r.get(4)?,
        agent_profile: r.get(5)?,
        skill_ref: r.get(6)?,
        prompt_template: r.get(7)?,
        auto_create_case: auto_case != 0,
        expected_artifact: r.get(9)?,
    })
}

fn row_to_deal(r: &rusqlite::Row<'_>) -> rusqlite::Result<CrmDeal> {
    let art_str: String = r.get(15)?;
    let tags_str: String = r.get(25)?;
    Ok(CrmDeal {
        id: r.get(0)?,
        org_id: r.get(1)?,
        pipeline_id: r.get(2)?,
        stage_id: r.get(3)?,
        account_id: r.get(4)?,
        primary_contact_id: r.get(5)?,
        title: r.get(6)?,
        owner_id: r.get(7)?,
        priority: r.get(8)?,
        value_amount: r.get(9)?,
        currency: r.get(10)?,
        status: r.get(11)?,
        active_case_id: r.get(12)?,
        contract_id: r.get(13)?,
        next_action_at: r.get(14)?,
        artifacts: serde_json::from_str(&art_str).unwrap_or_default(),
        summary_md: r.get(16)?,
        stage_entered_at: r.get(17)?,
        created_at: r.get(18)?,
        updated_at: r.get(19)?,
        account_name: r.get(20)?,
        account_segment: r.get(21)?,
        account_country: r.get(22)?,
        account_tier: r.get(23)?,
        account_why_now: r.get(24)?,
        account_tags: serde_json::from_str(&tags_str).unwrap_or_default(),
        primary_contact_name: r.get(26)?,
        primary_contact_email: r.get(27)?,
        active_case_state: r.get(28)?,
    })
}

fn row_to_interaction(r: &rusqlite::Row<'_>) -> rusqlite::Result<CrmInteraction> {
    Ok(CrmInteraction {
        id: r.get(0)?,
        org_id: r.get(1)?,
        deal_id: r.get(2)?,
        account_id: r.get(3)?,
        contact_id: r.get(4)?,
        actor_id: r.get(5)?,
        kind: r.get(6)?,
        summary: r.get(7)?,
        detail_md: r.get(8)?,
        artifact_path: r.get(9)?,
        created_at: r.get(10)?,
    })
}
