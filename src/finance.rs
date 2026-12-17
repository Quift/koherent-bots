//! E14 — Koherent Ledger & Finance (`contracts/e14-ledger-finance.md`).
//!
//! Multi-entity, multi-currency double-entry accounting, Swedish BAS 2026 + BFL
//! immutability + SIE 4E/4I + SKV 4700 VAT + household rolling 25->24 receipt
//! tracking + consulting time & Cool Company invoicing inside `koherent.db`.

use crate::db::{Database, slugify};
use crate::models::Actor;
use crate::sie::{
    SieAccount, SieBalance, SieDocument, SieTrans, SieVoucher, parse_sie4, render_sie4e_pc8,
    render_sie4e_utf8,
};
use anyhow::{Context, Result, anyhow, bail};
use chrono::{Datelike, NaiveDate, Utc};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

fn now_iso() -> String {
    Utc::now().to_rfc3339()
}

pub const FINANCE_SCHEMA_DDL: &str = "
CREATE TABLE IF NOT EXISTS fin_books (
    id                   TEXT PRIMARY KEY,
    org_id               TEXT NOT NULL REFERENCES orgs(id) ON DELETE CASCADE,
    name                 TEXT NOT NULL,
    entity_type          TEXT NOT NULL CHECK(entity_type IN ('ab','ef','inc','household','personal','consulting')),
    org_number           TEXT NOT NULL DEFAULT '',
    chart_standard       TEXT NOT NULL CHECK(chart_standard IN ('bas2026','us_gaap','household','consulting')),
    currency             TEXT NOT NULL DEFAULT 'SEK',
    accounting_method    TEXT NOT NULL DEFAULT 'accrual' CHECK(accounting_method IN ('accrual','cash','household')),
    budget_cycle_day     INTEGER NOT NULL DEFAULT 1 CHECK(budget_cycle_day BETWEEN 1 AND 28),
    monthly_budget_minor INTEGER,
    notes_md             TEXT NOT NULL DEFAULT '',
    created_at           TEXT NOT NULL,
    updated_at           TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS fin_fiscal_years (
    id          TEXT PRIMARY KEY,
    book_id     TEXT NOT NULL REFERENCES fin_books(id) ON DELETE CASCADE,
    year_index  INTEGER NOT NULL DEFAULT 0,
    label       TEXT NOT NULL,
    start_date  TEXT NOT NULL,
    end_date    TEXT NOT NULL,
    status      TEXT NOT NULL DEFAULT 'open' CHECK(status IN ('open','locked')),
    locked_at   TEXT,
    created_at  TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS fin_accounts (
    book_id       TEXT NOT NULL REFERENCES fin_books(id) ON DELETE CASCADE,
    code          TEXT NOT NULL,
    name          TEXT NOT NULL,
    account_class TEXT NOT NULL CHECK(account_class IN ('asset','liability','equity','revenue','expense')),
    vat_code      TEXT NOT NULL DEFAULT '',
    sru_code      TEXT NOT NULL DEFAULT '',
    tags_json     TEXT NOT NULL DEFAULT '[]',
    active        INTEGER NOT NULL DEFAULT 1,
    PRIMARY KEY (book_id, code)
);

CREATE TABLE IF NOT EXISTS fin_opening_balances (
    fiscal_year_id TEXT NOT NULL REFERENCES fin_fiscal_years(id) ON DELETE CASCADE,
    book_id        TEXT NOT NULL,
    account_code   TEXT NOT NULL,
    balance_minor  INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (fiscal_year_id, account_code),
    FOREIGN KEY (book_id, account_code) REFERENCES fin_accounts(book_id, code)
);

CREATE TABLE IF NOT EXISTS fin_vouchers (
    id                  TEXT PRIMARY KEY,
    book_id             TEXT NOT NULL REFERENCES fin_books(id) ON DELETE CASCADE,
    fiscal_year_id      TEXT NOT NULL REFERENCES fin_fiscal_years(id),
    series              TEXT NOT NULL DEFAULT 'A',
    voucher_number      INTEGER,
    voucher_date        TEXT NOT NULL,
    description         TEXT NOT NULL,
    counterparty        TEXT NOT NULL DEFAULT '',
    status              TEXT NOT NULL DEFAULT 'draft' CHECK(status IN ('draft','posted')),
    posted_at           TEXT,
    posted_by           TEXT REFERENCES actors(id),
    reverses_voucher_id TEXT REFERENCES fin_vouchers(id),
    document_id         TEXT REFERENCES documents(id) ON DELETE SET NULL,
    attachment_path     TEXT NOT NULL DEFAULT '',
    project_id          TEXT REFERENCES projects(id) ON DELETE SET NULL,
    case_id             TEXT REFERENCES cases(id) ON DELETE SET NULL,
    tags_json           TEXT NOT NULL DEFAULT '[]',
    notes_md            TEXT NOT NULL DEFAULT '',
    created_by          TEXT NOT NULL REFERENCES actors(id),
    created_at          TEXT NOT NULL,
    updated_at          TEXT NOT NULL,
    UNIQUE(book_id, fiscal_year_id, series, voucher_number)
);

CREATE TABLE IF NOT EXISTS fin_voucher_lines (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    voucher_id    TEXT NOT NULL REFERENCES fin_vouchers(id) ON DELETE CASCADE,
    book_id       TEXT NOT NULL,
    account_code  TEXT NOT NULL,
    debit_minor   INTEGER NOT NULL DEFAULT 0 CHECK(debit_minor >= 0),
    credit_minor  INTEGER NOT NULL DEFAULT 0 CHECK(credit_minor >= 0),
    currency      TEXT NOT NULL DEFAULT 'SEK',
    fx_rate       REAL NOT NULL DEFAULT 1.0,
    foreign_minor INTEGER,
    vat_code      TEXT NOT NULL DEFAULT '',
    project_id    TEXT REFERENCES projects(id) ON DELETE SET NULL,
    memo          TEXT NOT NULL DEFAULT '',
    FOREIGN KEY (book_id, account_code) REFERENCES fin_accounts(book_id, code)
);

CREATE TABLE IF NOT EXISTS fin_bank_accounts (
    id                  TEXT PRIMARY KEY,
    book_id             TEXT NOT NULL REFERENCES fin_books(id) ON DELETE CASCADE,
    name                TEXT NOT NULL,
    bank_name           TEXT NOT NULL DEFAULT '',
    account_number      TEXT NOT NULL DEFAULT '',
    iban                TEXT NOT NULL DEFAULT '',
    currency            TEXT NOT NULL DEFAULT 'SEK',
    ledger_account_code TEXT NOT NULL DEFAULT '1930',
    created_at          TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS fin_invoices (
    id                TEXT PRIMARY KEY,
    book_id           TEXT NOT NULL REFERENCES fin_books(id) ON DELETE CASCADE,
    org_id            TEXT NOT NULL REFERENCES orgs(id) ON DELETE CASCADE,
    direction         TEXT NOT NULL CHECK(direction IN ('outgoing','incoming')),
    channel           TEXT NOT NULL DEFAULT 'direct' CHECK(channel IN ('direct','cool_company','peppol','supplier','receipt')),
    invoice_number    TEXT NOT NULL DEFAULT '',
    counterparty_name TEXT NOT NULL,
    crm_account_id    TEXT REFERENCES crm_accounts(id) ON DELETE SET NULL,
    crm_deal_id       TEXT REFERENCES crm_deals(id) ON DELETE SET NULL,
    contract_id       TEXT REFERENCES contracts(id) ON DELETE SET NULL,
    project_id        TEXT REFERENCES projects(id) ON DELETE SET NULL,
    issue_date        TEXT NOT NULL,
    due_date          TEXT NOT NULL DEFAULT '',
    paid_date         TEXT,
    period_start      TEXT NOT NULL DEFAULT '',
    period_end        TEXT NOT NULL DEFAULT '',
    hours_billed      REAL,
    net_minor         INTEGER NOT NULL,
    vat_minor         INTEGER NOT NULL DEFAULT 0,
    gross_minor       INTEGER NOT NULL,
    net_payout_minor  INTEGER,
    currency          TEXT NOT NULL DEFAULT 'SEK',
    status            TEXT NOT NULL DEFAULT 'draft' CHECK(status IN ('draft','sent','paid','overdue','cancelled')),
    voucher_id        TEXT REFERENCES fin_vouchers(id) ON DELETE SET NULL,
    document_id       TEXT REFERENCES documents(id) ON DELETE SET NULL,
    notes_md          TEXT NOT NULL DEFAULT '',
    created_at        TEXT NOT NULL,
    updated_at        TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS fin_bank_transactions (
    id                     TEXT PRIMARY KEY,
    book_id                TEXT NOT NULL REFERENCES fin_books(id) ON DELETE CASCADE,
    bank_account_id        TEXT NOT NULL REFERENCES fin_bank_accounts(id) ON DELETE CASCADE,
    tx_date                TEXT NOT NULL,
    value_date             TEXT NOT NULL DEFAULT '',
    description            TEXT NOT NULL,
    counterparty           TEXT NOT NULL DEFAULT '',
    reference              TEXT NOT NULL DEFAULT '',
    amount_minor           INTEGER NOT NULL,
    balance_minor          INTEGER,
    currency               TEXT NOT NULL DEFAULT 'SEK',
    dedup_hash             TEXT NOT NULL UNIQUE,
    status                 TEXT NOT NULL DEFAULT 'unmatched' CHECK(status IN ('unmatched','draft_matched','reconciled','ignored')),
    voucher_id             TEXT REFERENCES fin_vouchers(id) ON DELETE SET NULL,
    invoice_id             TEXT REFERENCES fin_invoices(id) ON DELETE SET NULL,
    suggested_account_code TEXT NOT NULL DEFAULT '',
    source_file            TEXT NOT NULL DEFAULT '',
    tags_json              TEXT NOT NULL DEFAULT '[]',
    created_at             TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS fin_receipt_items (
    id                INTEGER PRIMARY KEY AUTOINCREMENT,
    book_id           TEXT NOT NULL REFERENCES fin_books(id) ON DELETE CASCADE,
    voucher_id        TEXT REFERENCES fin_vouchers(id) ON DELETE CASCADE,
    receipt_date      TEXT NOT NULL,
    budget_period     TEXT NOT NULL,
    store             TEXT NOT NULL,
    category          TEXT NOT NULL,
    product           TEXT NOT NULL,
    quantity_text     TEXT NOT NULL DEFAULT '',
    amount_minor      INTEGER NOT NULL,
    is_discount       INTEGER NOT NULL DEFAULT 0,
    is_grocery_budget INTEGER NOT NULL DEFAULT 1,
    created_at        TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS fin_time_entries (
    id                TEXT PRIMARY KEY,
    book_id           TEXT NOT NULL REFERENCES fin_books(id) ON DELETE CASCADE,
    org_id            TEXT NOT NULL REFERENCES orgs(id) ON DELETE CASCADE,
    project_id        TEXT REFERENCES projects(id) ON DELETE SET NULL,
    case_id           TEXT REFERENCES cases(id) ON DELETE SET NULL,
    contract_id       TEXT REFERENCES contracts(id) ON DELETE SET NULL,
    crm_deal_id       TEXT REFERENCES crm_deals(id) ON DELETE SET NULL,
    actor_id          TEXT NOT NULL REFERENCES actors(id),
    work_date         TEXT NOT NULL,
    hours             REAL NOT NULL CHECK(hours > 0),
    hourly_rate_minor INTEGER NOT NULL DEFAULT 85000,
    billable          INTEGER NOT NULL DEFAULT 1,
    description       TEXT NOT NULL,
    status            TEXT NOT NULL DEFAULT 'logged' CHECK(status IN ('logged','approved','invoiced','written_off')),
    invoice_id        TEXT REFERENCES fin_invoices(id) ON DELETE SET NULL,
    created_at        TEXT NOT NULL,
    updated_at        TEXT NOT NULL
);

-- BFL Immutability Triggers: posted vouchers and their lines cannot be altered or deleted.
CREATE TRIGGER IF NOT EXISTS trg_fin_vouchers_no_delete_posted
BEFORE DELETE ON fin_vouchers
WHEN OLD.status = 'posted'
BEGIN
    SELECT RAISE(ABORT, 'BFL: posted vouchers cannot be deleted; create a reversal voucher');
END;

CREATE TRIGGER IF NOT EXISTS trg_fin_vouchers_no_mutate_posted
BEFORE UPDATE ON fin_vouchers
WHEN OLD.status = 'posted' AND (
    NEW.status != OLD.status
    OR NEW.book_id != OLD.book_id
    OR NEW.fiscal_year_id != OLD.fiscal_year_id
    OR NEW.series != OLD.series
    OR IFNULL(NEW.voucher_number, -1) != IFNULL(OLD.voucher_number, -1)
    OR NEW.voucher_date != OLD.voucher_date
    OR NEW.description != OLD.description
)
BEGIN
    SELECT RAISE(ABORT, 'BFL: posted vouchers are immutable; create a reversal voucher');
END;

CREATE TRIGGER IF NOT EXISTS trg_fin_voucher_lines_no_insert_posted
BEFORE INSERT ON fin_voucher_lines
WHEN (SELECT status FROM fin_vouchers WHERE id = NEW.voucher_id) = 'posted'
BEGIN
    SELECT RAISE(ABORT, 'BFL: cannot add lines to a posted voucher');
END;

CREATE TRIGGER IF NOT EXISTS trg_fin_voucher_lines_no_update_posted
BEFORE UPDATE ON fin_voucher_lines
WHEN (SELECT status FROM fin_vouchers WHERE id = OLD.voucher_id) = 'posted'
BEGIN
    SELECT RAISE(ABORT, 'BFL: cannot edit lines of a posted voucher');
END;

CREATE TRIGGER IF NOT EXISTS trg_fin_voucher_lines_no_delete_posted
BEFORE DELETE ON fin_voucher_lines
WHEN (SELECT status FROM fin_vouchers WHERE id = OLD.voucher_id) = 'posted'
BEGIN
    SELECT RAISE(ABORT, 'BFL: cannot delete lines of a posted voucher');
END;

CREATE INDEX IF NOT EXISTS idx_fin_books_org ON fin_books(org_id);
CREATE INDEX IF NOT EXISTS idx_fin_fy_book ON fin_fiscal_years(book_id, start_date);
CREATE INDEX IF NOT EXISTS idx_fin_vouchers_book_date ON fin_vouchers(book_id, fiscal_year_id, voucher_date);
CREATE INDEX IF NOT EXISTS idx_fin_vouchers_status ON fin_vouchers(book_id, status);
CREATE INDEX IF NOT EXISTS idx_fin_lines_voucher ON fin_voucher_lines(voucher_id);
CREATE INDEX IF NOT EXISTS idx_fin_lines_account ON fin_voucher_lines(book_id, account_code);
CREATE INDEX IF NOT EXISTS idx_fin_bank_tx_book ON fin_bank_transactions(book_id, tx_date);
CREATE INDEX IF NOT EXISTS idx_fin_bank_tx_status ON fin_bank_transactions(book_id, status);
CREATE INDEX IF NOT EXISTS idx_fin_receipts_period ON fin_receipt_items(book_id, budget_period, store);
CREATE INDEX IF NOT EXISTS idx_fin_invoices_book ON fin_invoices(book_id, direction, status);
CREATE INDEX IF NOT EXISTS idx_fin_time_book ON fin_time_entries(book_id, status, work_date);
";

// ============================================================================
// Data Models
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FinBook {
    pub id: String,
    pub org_id: String,
    pub name: String,
    pub entity_type: String,
    pub org_number: String,
    pub chart_standard: String,
    pub currency: String,
    pub accounting_method: String,
    pub budget_cycle_day: i64,
    pub monthly_budget_minor: Option<i64>,
    pub notes_md: String,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default)]
    pub voucher_count: i64,
    #[serde(default)]
    pub draft_voucher_count: i64,
    #[serde(default)]
    pub unmatched_tx_count: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NewFinBook {
    pub id: Option<String>,
    pub org_id: String,
    pub name: String,
    #[serde(default = "default_entity_type")]
    pub entity_type: String,
    #[serde(default)]
    pub org_number: String,
    #[serde(default = "default_chart_standard")]
    pub chart_standard: String,
    #[serde(default = "default_currency")]
    pub currency: String,
    #[serde(default = "default_method")]
    pub accounting_method: String,
    #[serde(default = "default_cycle_day")]
    pub budget_cycle_day: i64,
    pub monthly_budget_minor: Option<i64>,
    #[serde(default)]
    pub notes_md: String,
    /// If provided (e.g. `2025` or `2026`), auto-creates calendar fiscal year.
    pub initial_fiscal_year: Option<i32>,
}

fn default_entity_type() -> String {
    "ab".to_string()
}
fn default_chart_standard() -> String {
    "bas2026".to_string()
}
fn default_currency() -> String {
    "SEK".to_string()
}
fn default_method() -> String {
    "accrual".to_string()
}
fn default_cycle_day() -> i64 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FinFiscalYear {
    pub id: String,
    pub book_id: String,
    pub year_index: i32,
    pub label: String,
    pub start_date: String,
    pub end_date: String,
    pub status: String,
    pub locked_at: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewFinFiscalYear {
    pub id: Option<String>,
    pub book_id: String,
    #[serde(default)]
    pub year_index: i32,
    pub label: String,
    pub start_date: String,
    pub end_date: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FinAccount {
    pub book_id: String,
    pub code: String,
    pub name: String,
    pub account_class: String,
    pub vat_code: String,
    pub sru_code: String,
    pub tags: Vec<String>,
    pub active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewFinAccount {
    pub book_id: String,
    pub code: String,
    pub name: String,
    pub account_class: String,
    #[serde(default)]
    pub vat_code: String,
    #[serde(default)]
    pub sru_code: String,
    #[serde(default)]
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FinVoucherLine {
    pub id: i64,
    pub voucher_id: String,
    pub book_id: String,
    pub account_code: String,
    #[serde(default)]
    pub account_name: String,
    pub debit_minor: i64,
    pub credit_minor: i64,
    pub currency: String,
    pub fx_rate: f64,
    pub foreign_minor: Option<i64>,
    pub vat_code: String,
    pub project_id: Option<String>,
    pub memo: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NewFinVoucherLine {
    pub account_code: String,
    #[serde(default)]
    pub debit_minor: i64,
    #[serde(default)]
    pub credit_minor: i64,
    pub currency: Option<String>,
    pub fx_rate: Option<f64>,
    pub foreign_minor: Option<i64>,
    #[serde(default)]
    pub vat_code: String,
    pub project_id: Option<String>,
    #[serde(default)]
    pub memo: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FinVoucher {
    pub id: String,
    pub book_id: String,
    pub fiscal_year_id: String,
    pub series: String,
    pub voucher_number: Option<i64>,
    pub voucher_date: String,
    pub description: String,
    pub counterparty: String,
    pub status: String,
    pub posted_at: Option<String>,
    pub posted_by: Option<String>,
    pub reverses_voucher_id: Option<String>,
    pub document_id: Option<String>,
    pub attachment_path: String,
    pub project_id: Option<String>,
    pub case_id: Option<String>,
    pub tags: Vec<String>,
    pub notes_md: String,
    pub created_by: String,
    pub created_at: String,
    pub updated_at: String,
    pub total_debit_minor: i64,
    pub total_credit_minor: i64,
    pub lines: Vec<FinVoucherLine>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NewFinVoucher {
    pub id: Option<String>,
    pub book_id: String,
    pub fiscal_year_id: Option<String>,
    #[serde(default = "default_series")]
    pub series: String,
    pub voucher_date: String,
    pub description: String,
    #[serde(default)]
    pub counterparty: String,
    pub document_id: Option<String>,
    #[serde(default)]
    pub attachment_path: String,
    pub project_id: Option<String>,
    pub case_id: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub notes_md: String,
    #[serde(default)]
    pub auto_post: bool,
    pub lines: Vec<NewFinVoucherLine>,
}

fn default_series() -> String {
    "A".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FinBankAccount {
    pub id: String,
    pub book_id: String,
    pub name: String,
    pub bank_name: String,
    pub account_number: String,
    pub iban: String,
    pub currency: String,
    pub ledger_account_code: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NewFinBankAccount {
    pub id: Option<String>,
    pub book_id: String,
    pub name: String,
    #[serde(default)]
    pub bank_name: String,
    #[serde(default)]
    pub account_number: String,
    #[serde(default)]
    pub iban: String,
    #[serde(default = "default_currency")]
    pub currency: String,
    #[serde(default = "default_bank_ledger")]
    pub ledger_account_code: String,
}

fn default_bank_ledger() -> String {
    "1930".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FinBankTransaction {
    pub id: String,
    pub book_id: String,
    pub bank_account_id: String,
    pub tx_date: String,
    pub value_date: String,
    pub description: String,
    pub counterparty: String,
    pub reference: String,
    pub amount_minor: i64,
    pub balance_minor: Option<i64>,
    pub currency: String,
    pub status: String,
    pub voucher_id: Option<String>,
    pub invoice_id: Option<String>,
    pub suggested_account_code: String,
    pub source_file: String,
    pub tags: Vec<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NewFinBankTransaction {
    pub tx_date: String,
    #[serde(default)]
    pub value_date: String,
    pub description: String,
    #[serde(default)]
    pub counterparty: String,
    #[serde(default)]
    pub reference: String,
    pub amount_minor: i64,
    pub balance_minor: Option<i64>,
    pub currency: Option<String>,
    #[serde(default)]
    pub suggested_account_code: String,
    #[serde(default)]
    pub source_file: String,
    #[serde(default)]
    pub tags: Vec<String>,
    /// Optional disambiguator when identical transactions happen on the same day.
    #[serde(default)]
    pub seq_hint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BankImportResult {
    pub imported: usize,
    pub skipped_duplicates: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReconcileBankTxRequest {
    /// Link to an existing voucher instead of creating a new one.
    pub voucher_id: Option<String>,
    /// Or create a 2-line voucher between the bank's ledger account and `contra_account_code`.
    pub contra_account_code: Option<String>,
    /// Optional VAT line (e.g. `2641` ingående moms or `2611` utgående moms).
    pub vat_account_code: Option<String>,
    pub vat_minor: Option<i64>,
    pub description: Option<String>,
    #[serde(default)]
    pub auto_post: bool,
    pub invoice_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FinReceiptItem {
    pub id: i64,
    pub book_id: String,
    pub voucher_id: Option<String>,
    pub receipt_date: String,
    pub budget_period: String,
    pub store: String,
    pub category: String,
    pub product: String,
    pub quantity_text: String,
    pub amount_minor: i64,
    pub is_discount: bool,
    pub is_grocery_budget: bool,
    pub created_at: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NewFinReceiptItem {
    pub receipt_date: String,
    pub store: String,
    pub category: String,
    pub product: String,
    #[serde(default)]
    pub quantity_text: String,
    pub amount_minor: i64,
    #[serde(default)]
    pub is_discount: bool,
    #[serde(default = "default_true")]
    pub is_grocery_budget: bool,
    pub voucher_id: Option<String>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HouseholdPeriodSummary {
    pub budget_period: String,
    pub grocery_total_minor: i64,
    pub non_grocery_total_minor: i64,
    pub grand_total_minor: i64,
    pub budget_target_minor: i64,
    pub remaining_minor: i64,
    pub item_count: i64,
    pub receipt_count: i64,
    pub by_category: Vec<(String, i64)>,
    pub by_store: Vec<(String, i64)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HouseholdBudgetReport {
    pub book_id: String,
    pub budget_cycle_day: i64,
    pub monthly_budget_minor: i64,
    pub cumulative_grocery_minor: i64,
    pub cumulative_non_grocery_minor: i64,
    pub cumulative_total_minor: i64,
    pub cumulative_by_category: Vec<(String, i64)>,
    pub periods: Vec<HouseholdPeriodSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FinInvoice {
    pub id: String,
    pub book_id: String,
    pub org_id: String,
    pub direction: String,
    pub channel: String,
    pub invoice_number: String,
    pub counterparty_name: String,
    pub crm_account_id: Option<String>,
    pub crm_deal_id: Option<String>,
    pub contract_id: Option<String>,
    pub project_id: Option<String>,
    pub issue_date: String,
    pub due_date: String,
    pub paid_date: Option<String>,
    pub period_start: String,
    pub period_end: String,
    pub hours_billed: Option<f64>,
    pub net_minor: i64,
    pub vat_minor: i64,
    pub gross_minor: i64,
    pub net_payout_minor: Option<i64>,
    pub currency: String,
    pub status: String,
    pub voucher_id: Option<String>,
    pub document_id: Option<String>,
    pub notes_md: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NewFinInvoice {
    pub id: Option<String>,
    pub book_id: String,
    pub org_id: Option<String>,
    #[serde(default = "default_outgoing")]
    pub direction: String,
    #[serde(default = "default_channel")]
    pub channel: String,
    #[serde(default)]
    pub invoice_number: String,
    pub counterparty_name: String,
    pub crm_account_id: Option<String>,
    pub crm_deal_id: Option<String>,
    pub contract_id: Option<String>,
    pub project_id: Option<String>,
    pub issue_date: String,
    #[serde(default)]
    pub due_date: String,
    pub paid_date: Option<String>,
    #[serde(default)]
    pub period_start: String,
    #[serde(default)]
    pub period_end: String,
    pub hours_billed: Option<f64>,
    pub net_minor: i64,
    #[serde(default)]
    pub vat_minor: i64,
    pub gross_minor: Option<i64>,
    pub net_payout_minor: Option<i64>,
    #[serde(default = "default_currency")]
    pub currency: String,
    #[serde(default = "default_invoice_status")]
    pub status: String,
    pub voucher_id: Option<String>,
    pub document_id: Option<String>,
    #[serde(default)]
    pub notes_md: String,
    #[serde(default)]
    pub time_entry_ids: Vec<String>,
}

fn default_outgoing() -> String {
    "outgoing".to_string()
}
fn default_channel() -> String {
    "cool_company".to_string()
}
fn default_invoice_status() -> String {
    "draft".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FinTimeEntry {
    pub id: String,
    pub book_id: String,
    pub org_id: String,
    pub project_id: Option<String>,
    pub case_id: Option<String>,
    pub contract_id: Option<String>,
    pub crm_deal_id: Option<String>,
    pub actor_id: String,
    pub work_date: String,
    pub hours: f64,
    pub hourly_rate_minor: i64,
    pub amount_minor: i64,
    pub billable: bool,
    pub description: String,
    pub status: String,
    pub invoice_id: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NewFinTimeEntry {
    pub id: Option<String>,
    pub book_id: String,
    pub org_id: Option<String>,
    pub project_id: Option<String>,
    pub case_id: Option<String>,
    pub contract_id: Option<String>,
    pub crm_deal_id: Option<String>,
    pub work_date: String,
    pub hours: f64,
    #[serde(default = "default_rate")]
    pub hourly_rate_minor: i64,
    #[serde(default = "default_true")]
    pub billable: bool,
    pub description: String,
}

fn default_rate() -> i64 {
    85_000
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConsultingClientRollup {
    pub org_id: String,
    pub unbilled_hours: f64,
    pub unbilled_minor: i64,
    pub invoiced_hours: f64,
    pub invoiced_net_minor: i64,
    pub paid_net_minor: i64,
    pub outstanding_net_minor: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConsultingSummary {
    pub book_id: String,
    pub total_unbilled_hours: f64,
    pub total_unbilled_minor: i64,
    pub total_invoiced_net_minor: i64,
    pub total_paid_net_minor: i64,
    pub total_outstanding_net_minor: i64,
    pub total_net_payout_minor: i64,
    pub clients: Vec<ConsultingClientRollup>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrialBalanceRow {
    pub code: String,
    pub name: String,
    pub account_class: String,
    pub vat_code: String,
    pub sru_code: String,
    pub opening_minor: i64,
    pub period_debit_minor: i64,
    pub period_credit_minor: i64,
    pub period_net_minor: i64,
    pub closing_minor: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VatReportSkv4700 {
    pub book_id: String,
    pub from_date: String,
    pub to_date: String,
    /// Ruta 05: Momspliktig försäljning exkl. moms
    pub box05_sales_se_minor: i64,
    /// Ruta 10: Utgående moms 25 %
    pub box10_vat_out_25_minor: i64,
    /// Ruta 11: Utgående moms 12 %
    pub box11_vat_out_12_minor: i64,
    /// Ruta 12: Utgående moms 6 %
    pub box12_vat_out_6_minor: i64,
    /// Ruta 48: Ingående moms att dra av
    pub box48_vat_in_minor: i64,
    /// Ruta 49: Moms att betala (+) eller få tillbaka (-)
    pub box49_vat_to_pay_minor: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FinancialReport {
    pub book_id: String,
    pub book_name: String,
    pub currency: String,
    pub fiscal_year_id: String,
    pub fiscal_year_label: String,
    pub include_drafts: bool,
    pub total_assets_minor: i64,
    pub total_liabilities_minor: i64,
    pub total_equity_minor: i64,
    pub total_revenue_minor: i64,
    pub total_expenses_minor: i64,
    pub net_result_minor: i64,
    pub rows: Vec<TrialBalanceRow>,
    pub vat: VatReportSkv4700,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SieImportResult {
    pub accounts_upserted: usize,
    pub opening_balances_set: usize,
    pub vouchers_imported: usize,
}

// ============================================================================
// Pure helpers & Chart Presets
// ============================================================================

/// Compute rolling budget period string `YYYY-MM-DD..YYYY-MM-DD` (e.g. Solveig's `25->24`).
pub fn budget_period_for_date(iso_date: &str, cycle_day: i64) -> String {
    let day_u32 = cycle_day.clamp(1, 28) as u32;
    let Ok(d) = NaiveDate::parse_from_str(iso_date.trim(), "%Y-%m-%d") else {
        return iso_date.to_string();
    };
    if day_u32 == 1 {
        let start = NaiveDate::from_ymd_opt(d.year(), d.month(), 1).unwrap_or(d);
        let (ny, nm) = if d.month() == 12 {
            (d.year() + 1, 1)
        } else {
            (d.year(), d.month() + 1)
        };
        let next_start = NaiveDate::from_ymd_opt(ny, nm, 1).unwrap_or(d);
        let end = next_start.pred_opt().unwrap_or(d);
        return format!("{}..{}", start.format("%Y-%m-%d"), end.format("%Y-%m-%d"));
    }
    let (sy, sm) = if d.day() >= day_u32 {
        (d.year(), d.month())
    } else if d.month() == 1 {
        (d.year() - 1, 12)
    } else {
        (d.year(), d.month() - 1)
    };
    let start = NaiveDate::from_ymd_opt(sy, sm, day_u32).unwrap_or(d);
    let (ey, em) = if sm == 12 { (sy + 1, 1) } else { (sy, sm + 1) };
    let next_start = NaiveDate::from_ymd_opt(ey, em, day_u32).unwrap_or(d);
    let end = next_start.pred_opt().unwrap_or(d);
    format!("{}..{}", start.format("%Y-%m-%d"), end.format("%Y-%m-%d"))
}

pub fn infer_account_class(code: &str, standard: &str) -> &'static str {
    let first = code.chars().next().unwrap_or('5');
    match standard {
        "bas2026" => match first {
            '1' => "asset",
            '2' => {
                if code.starts_with("20") {
                    "equity"
                } else {
                    "liability"
                }
            }
            '3' => "revenue",
            '8' if code.starts_with("80")
                || code.starts_with("81")
                || code.starts_with("82")
                || code.starts_with("83") =>
            {
                "revenue"
            }
            _ => "expense",
        },
        "us_gaap" => match first {
            '1' => "asset",
            '2' => "liability",
            '3' => "equity",
            '4' => "revenue",
            _ => "expense",
        },
        _ => match first {
            '1' => "asset",
            '2' => "liability",
            '3' => "revenue",
            _ => "expense",
        },
    }
}

/// Core chart presets: `(code, name, account_class, vat_code, sru_code)`.
pub fn preset_chart_accounts(
    standard: &str,
) -> Vec<(&'static str, &'static str, &'static str, &'static str, &'static str)> {
    match standard {
        "bas2026" => vec![
            // Tillgångar (1xxx)
            ("1220", "Inventarier och verktyg", "asset", "", "7215"),
            ("1510", "Kundfordringar", "asset", "", "7251"),
            ("1630", "Avräkning för skatter och avgifter (skattekonto)", "asset", "", "7261"),
            ("1650", "Momsfordran", "asset", "", "7261"),
            ("1710", "Förutbetalda hyreskostnader", "asset", "", "7263"),
            ("1790", "Övriga förutbetalda kostnader och upplupna intäkter", "asset", "", "7263"),
            ("1910", "Kassa", "asset", "", "7281"),
            ("1920", "PlusGiro", "asset", "", "7281"),
            ("1930", "Företagskonto / Checkkonto", "asset", "", "7281"),
            ("1940", "Övriga bankkonton (Sparkonto)", "asset", "", "7281"),
            // Eget kapital (20xx)
            ("2081", "Aktiekapital", "equity", "", "7301"),
            ("2091", "Balanserad vinst eller förlust", "equity", "", "7302"),
            ("2098", "Vinst eller förlust från föregående år", "equity", "", "7302"),
            ("2099", "Årets resultat", "equity", "", "7302"),
            // Skulder (23xx–29xx)
            ("2393", "Lån från närstående personer (långfristigt)", "liability", "", "7354"),
            ("2440", "Leverantörsskulder", "liability", "", "7365"),
            ("2510", "Skatteskulder", "liability", "", "7367"),
            ("2512", "Beräknad inkomstskatt", "liability", "", "7367"),
            ("2611", "Utgående moms på försäljning inom Sverige, 25 %", "liability", "U1", "7368"),
            ("2621", "Utgående moms på försäljning inom Sverige, 12 %", "liability", "U2", "7368"),
            ("2631", "Utgående moms på försäljning inom Sverige, 6 %", "liability", "U3", "7368"),
            ("2641", "Debiterad ingående moms", "asset", "I", "7368"),
            ("2645", "Beräknad ingående moms på förvärv från utlandet", "asset", "I", "7368"),
            ("2650", "Redovisningskonto för moms", "liability", "", "7368"),
            ("2710", "Personalskatt", "liability", "", "7368"),
            ("2731", "Avräkning lagstadgade sociala avgifter", "liability", "", "7368"),
            ("2893", "Skulder till närstående personer (aktieägarlån)", "liability", "", "7369"),
            ("2990", "Övriga upplupna kostnader och förutbetalda intäkter", "liability", "", "7369"),
            // Intäkter (3xxx)
            ("3001", "Försäljning inom Sverige, 25 % moms", "revenue", "MP1", "7410"),
            ("3002", "Försäljning inom Sverige, 12 % moms", "revenue", "MP2", "7410"),
            ("3003", "Försäljning inom Sverige, 6 % moms", "revenue", "MP3", "7410"),
            ("3004", "Försäljning inom Sverige, momsfri", "revenue", "", "7410"),
            ("3041", "Försäljning tjänster inom Sverige, 25 % moms", "revenue", "MP1", "7410"),
            ("3305", "Försäljning tjänster till land utanför EU", "revenue", "", "7410"),
            ("3308", "Försäljning tjänster till annat EU-land", "revenue", "", "7410"),
            ("3740", "Öres- och kronutjämning", "revenue", "", "7410"),
            ("3990", "Övriga ersättningar och intäkter", "revenue", "", "7413"),
            // Kostnader (4xxx–7xxx)
            ("4010", "Inköp material och varor", "expense", "", "7511"),
            ("4531", "Import av tjänster från land utanför EU, 25 % moms", "expense", "", "7511"),
            ("4535", "Inköp av tjänster från annat EU-land, 25 % moms", "expense", "", "7511"),
            ("5010", "Lokalhyra", "expense", "", "7513"),
            ("5410", "Förbrukningsinventarier", "expense", "", "7513"),
            ("5420", "Programvaror och SaaS-licenser", "expense", "", "7513"),
            ("5460", "Förbrukningsmaterial", "expense", "", "7513"),
            ("5800", "Resekostnader", "expense", "", "7513"),
            ("5910", "Annonsering och marknadsföring", "expense", "", "7513"),
            ("6071", "Representation, avdragsgill", "expense", "", "7513"),
            ("6072", "Representation, ej avdragsgill", "expense", "", "7513"),
            ("6110", "Kontorsmaterial", "expense", "", "7513"),
            ("6212", "Mobiltelefon", "expense", "", "7513"),
            ("6230", "Datakommunikation / Internet", "expense", "", "7513"),
            ("6250", "Postbefordran", "expense", "", "7513"),
            ("6310", "Företagsförsäkringar", "expense", "", "7513"),
            ("6530", "Redovisningstjänster", "expense", "", "7513"),
            ("6540", "IT-tjänster, domäner och molndrift", "expense", "", "7513"),
            ("6550", "Konsultarvoden", "expense", "", "7513"),
            ("6570", "Bankkostnader", "expense", "", "7513"),
            ("6580", "Advokat- och rättegångskostnader", "expense", "", "7513"),
            ("6970", "Tidningar, tidskrifter och facklitteratur", "expense", "", "7513"),
            ("6991", "Övriga externa kostnader, avdragsgilla", "expense", "", "7513"),
            ("6992", "Övriga externa kostnader, ej avdragsgilla", "expense", "", "7513"),
            ("6993", "Lämnade bidrag och gåvor (ej avdragsgilla)", "expense", "", "7513"),
            ("7010", "Löner till kollektivanställda / tjänstemän", "expense", "", "7514"),
            ("7210", "Löner till tjänstemän", "expense", "", "7514"),
            ("7510", "Arbetsgivaravgifter 31,42 %", "expense", "", "7514"),
            ("7690", "Övriga personalkostnader", "expense", "", "7514"),
            // Finansiella poster & skatt (8xxx)
            ("8310", "Ränteintäkter från omsättningstillgångar", "revenue", "", "7416"),
            ("8410", "Räntekostnader för långfristiga skulder", "expense", "", "7524"),
            ("8420", "Räntekostnader för kortfristiga skulder", "expense", "", "7524"),
            ("8423", "Kostnadsränta för skatter och avgifter (ej avdragsgill)", "expense", "", "7524"),
            ("8910", "Skatt på årets resultat", "expense", "", "7528"),
            ("8999", "Årets resultat", "expense", "", "7529"),
        ],
        "us_gaap" => vec![
            ("1010", "Operating Checking Account (Mercury/Relay/USD)", "asset", "", ""),
            ("1020", "Stripe / Payment Processor Clearing", "asset", "", ""),
            ("1030", "EUR Multi-Currency Account", "asset", "", ""),
            ("1200", "Accounts Receivable", "asset", "", ""),
            ("2000", "Accounts Payable", "liability", "", ""),
            ("2100", "Delaware Franchise & Federal Tax Payable", "liability", "", ""),
            ("2300", "Shareholder Loan Payable", "liability", "", ""),
            ("3000", "Common Stock / Paid-in Capital", "equity", "", ""),
            ("3200", "Retained Earnings", "equity", "", ""),
            ("4000", "Course & Digital Product Sales", "revenue", "", ""),
            ("4100", "Coaching & Membership Revenue", "revenue", "", ""),
            ("4200", "Affiliate & Podcast Partnership Revenue", "revenue", "", ""),
            ("5000", "Stripe & Payment Processing Fees", "expense", "", ""),
            ("5100", "Affiliate Commissions Paid (Podcast Partners)", "expense", "", ""),
            ("6100", "Software, Hosting & AI Subscriptions", "expense", "", ""),
            ("6200", "Marketing, Ads & Podcast Production", "expense", "", ""),
            ("6300", "Legal, Registered Agent & Delaware Filings", "expense", "", ""),
            ("6400", "Accounting & CPA Tax Preparation", "expense", "", ""),
            ("6500", "Contractors & Freelancers", "expense", "", ""),
            ("6900", "Bank & Foreign Exchange Fees", "expense", "", ""),
        ],
        "household" => vec![
            ("1910", "SEB Lönekonto / Vardagskonto", "asset", "", ""),
            ("1920", "SEB Gemensamt sparkonto (Epargne commun)", "asset", "", ""),
            ("1930", "SEB Pierre-Emil sparkonto", "asset", "", ""),
            ("1940", "SEB Solveig sparkonto", "asset", "", ""),
            ("2400", "Kreditkort & Kortfristiga skulder", "liability", "", ""),
            ("3010", "Nettolön / Cool Company utbetalning", "revenue", "", ""),
            ("3020", "Barnbidrag & Försäkringskassan", "revenue", "", ""),
            ("3030", "Merlinstruction / Övriga intäkter", "revenue", "", ""),
            ("3090", "Överföringar & Övriga inkomster", "revenue", "", ""),
            ("5010", "Courses — Épicerie", "expense", "", ""),
            ("5020", "Courses — Viande, poisson & charcuterie", "expense", "", ""),
            ("5030", "Courses — Produits laitiers & œufs", "expense", "", ""),
            ("5040", "Courses — Fruits & légumes", "expense", "", ""),
            ("5050", "Courses — Entretien & maison", "expense", "", ""),
            ("5060", "Courses — Hygiène & santé / soins", "expense", "", ""),
            ("5070", "Courses — Divers (supermarché)", "expense", "", ""),
            ("5110", "Boende & Hyra (Örbyhus)", "expense", "", ""),
            ("5120", "El & Värme (Vattenfall)", "expense", "", ""),
            ("5130", "Internet & Telefoni (Tre)", "expense", "", ""),
            ("5140", "Försäkringar (Folksam hem & trafik)", "expense", "", ""),
            ("5210", "Bil, Bränsle & Verkstad", "expense", "", ""),
            ("5220", "Barn & Förskola (Tierps kommun)", "expense", "", ""),
            ("5230", "Kläder (Vêtements)", "expense", "", ""),
            ("5240", "Apotek & Kosttillskott (Compléments/bien-être)", "expense", "", ""),
            ("5250", "Fritid, Böcker & Resor (Enfants/loisirs)", "expense", "", ""),
            ("5260", "Vin & Restaurang", "expense", "", ""),
            ("5290", "Övriga hushållsutgifter", "expense", "", ""),
        ],
        "consulting" => vec![
            ("1510", "Kundfordringar (Cool Company)", "asset", "", ""),
            ("1930", "Cool Company — Utbetald nettolön", "asset", "", ""),
            ("3010", "Konsultarvode löpande timmar", "revenue", "MP1", ""),
            ("3020", "Konsultarvode fast ram / offert", "revenue", "MP1", ""),
            ("7010", "Cool Company avgift, arbetsgivaravgift & preliminärskatt", "expense", "", ""),
            ("7020", "Nettolön överförd till privatkonto", "expense", "", ""),
        ],
        _ => vec![],
    }
}

// ============================================================================
// Database Methods
// ============================================================================

impl Database {
    pub fn init_finance(&self) -> Result<()> {
        self.conn
            .execute_batch(FINANCE_SCHEMA_DDL)
            .context("init finance schema")?;
        Ok(())
    }

    fn fin_visible_org_set(&self, actor: &Actor) -> Result<HashSet<String>> {
        let orgs = self.list_orgs(actor)?;
        Ok(orgs.into_iter().map(|o| o.id).collect())
    }

    fn fin_assert_org_access(&self, actor: &Actor, org_id: &str) -> Result<()> {
        let visible = self.fin_visible_org_set(actor)?;
        if !visible.contains(org_id) {
            bail!("access denied for org '{org_id}'");
        }
        Ok(())
    }

    fn fin_assert_book_access(&self, actor: &Actor, book_id: &str) -> Result<FinBook> {
        let book = self
            .fin_get_book_raw(book_id)?
            .ok_or_else(|| anyhow!("finance book not found: {book_id}"))?;
        self.fin_assert_org_access(actor, &book.org_id)?;
        Ok(book)
    }

    fn fin_get_book_raw(&self, book_id: &str) -> Result<Option<FinBook>> {
        self.conn
            .query_row(
                "SELECT b.id, b.org_id, b.name, b.entity_type, b.org_number, b.chart_standard,
                        b.currency, b.accounting_method, b.budget_cycle_day, b.monthly_budget_minor,
                        b.notes_md, b.created_at, b.updated_at,
                        (SELECT COUNT(*) FROM fin_vouchers v WHERE v.book_id = b.id),
                        (SELECT COUNT(*) FROM fin_vouchers v WHERE v.book_id = b.id AND v.status = 'draft'),
                        (SELECT COUNT(*) FROM fin_bank_transactions t WHERE t.book_id = b.id AND t.status = 'unmatched')
                 FROM fin_books b WHERE b.id = ?1",
                params![book_id],
                |r| {
                    Ok(FinBook {
                        id: r.get(0)?,
                        org_id: r.get(1)?,
                        name: r.get(2)?,
                        entity_type: r.get(3)?,
                        org_number: r.get(4)?,
                        chart_standard: r.get(5)?,
                        currency: r.get(6)?,
                        accounting_method: r.get(7)?,
                        budget_cycle_day: r.get(8)?,
                        monthly_budget_minor: r.get(9)?,
                        notes_md: r.get(10)?,
                        created_at: r.get(11)?,
                        updated_at: r.get(12)?,
                        voucher_count: r.get(13)?,
                        draft_voucher_count: r.get(14)?,
                        unmatched_tx_count: r.get(15)?,
                    })
                },
            )
            .optional()
            .context("query fin_book")
    }

    pub fn fin_list_books(&self, actor: &Actor, org_id: Option<&str>) -> Result<Vec<FinBook>> {
        let visible = self.fin_visible_org_set(actor)?;
        let mut stmt = self.conn.prepare(
            "SELECT b.id, b.org_id, b.name, b.entity_type, b.org_number, b.chart_standard,
                    b.currency, b.accounting_method, b.budget_cycle_day, b.monthly_budget_minor,
                    b.notes_md, b.created_at, b.updated_at,
                    (SELECT COUNT(*) FROM fin_vouchers v WHERE v.book_id = b.id),
                    (SELECT COUNT(*) FROM fin_vouchers v WHERE v.book_id = b.id AND v.status = 'draft'),
                    (SELECT COUNT(*) FROM fin_bank_transactions t WHERE t.book_id = b.id AND t.status = 'unmatched')
             FROM fin_books b
             ORDER BY b.name ASC",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok(FinBook {
                    id: r.get(0)?,
                    org_id: r.get(1)?,
                    name: r.get(2)?,
                    entity_type: r.get(3)?,
                    org_number: r.get(4)?,
                    chart_standard: r.get(5)?,
                    currency: r.get(6)?,
                    accounting_method: r.get(7)?,
                    budget_cycle_day: r.get(8)?,
                    monthly_budget_minor: r.get(9)?,
                    notes_md: r.get(10)?,
                    created_at: r.get(11)?,
                    updated_at: r.get(12)?,
                    voucher_count: r.get(13)?,
                    draft_voucher_count: r.get(14)?,
                    unmatched_tx_count: r.get(15)?,
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows
            .into_iter()
            .filter(|b| visible.contains(&b.org_id))
            .filter(|b| org_id.is_none_or(|o| b.org_id == o))
            .collect())
    }

    pub fn fin_get_book(&self, actor: &Actor, book_id: &str) -> Result<FinBook> {
        self.fin_assert_book_access(actor, book_id)
    }

    pub fn fin_create_book(&self, actor: &Actor, req: NewFinBook) -> Result<FinBook> {
        self.fin_assert_org_access(actor, &req.org_id)?;
        let now = now_iso();
        let id = req
            .id
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("book-{}", slugify(&req.name)));
        let entity_type = if req.entity_type.trim().is_empty() { "ab" } else { req.entity_type.trim() };
        let chart_standard = if req.chart_standard.trim().is_empty() { "bas2026" } else { req.chart_standard.trim() };
        let currency = if req.currency.trim().is_empty() { "SEK" } else { req.currency.trim() };
        let accounting_method = if req.accounting_method.trim().is_empty() {
            if entity_type == "household" || entity_type == "personal" { "household" } else { "accrual" }
        } else {
            req.accounting_method.trim()
        };
        let cycle_day = if req.budget_cycle_day <= 0 { 1 } else { req.budget_cycle_day.clamp(1, 28) };
        self.conn.execute(
            "INSERT INTO fin_books (
                id, org_id, name, entity_type, org_number, chart_standard, currency,
                accounting_method, budget_cycle_day, monthly_budget_minor, notes_md,
                created_at, updated_at
             ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)
             ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                org_number = excluded.org_number,
                budget_cycle_day = excluded.budget_cycle_day,
                monthly_budget_minor = excluded.monthly_budget_minor,
                notes_md = excluded.notes_md,
                updated_at = excluded.updated_at",
            params![
                id,
                req.org_id,
                req.name,
                entity_type,
                req.org_number,
                chart_standard,
                currency,
                accounting_method,
                cycle_day,
                req.monthly_budget_minor,
                req.notes_md,
                now,
                now,
            ],
        )?;

        // Seed preset chart of accounts idempotently
        for (code, name, cls, vat, sru) in preset_chart_accounts(chart_standard) {
            self.conn.execute(
                "INSERT OR IGNORE INTO fin_accounts (book_id, code, name, account_class, vat_code, sru_code, tags_json, active)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, '[]', 1)",
                params![id, code, name, cls, vat, sru],
            )?;
        }

        // Seed default fiscal year if requested
        if let Some(yr) = req.initial_fiscal_year {
            let fy_id = format!("fy-{}-{}", slugify(&id), yr);
            self.conn.execute(
                "INSERT OR IGNORE INTO fin_fiscal_years (id, book_id, year_index, label, start_date, end_date, status, created_at)
                 VALUES (?1, ?2, 0, ?3, ?4, ?5, 'open', ?6)",
                params![
                    fy_id,
                    id,
                    yr.to_string(),
                    format!("{yr}-01-01"),
                    format!("{yr}-12-31"),
                    now,
                ],
            )?;
        }

        self.fin_get_book(actor, &id)
    }

    // ---- Accounts & Fiscal Years ----

    pub fn fin_list_accounts(&self, actor: &Actor, book_id: &str) -> Result<Vec<FinAccount>> {
        self.fin_assert_book_access(actor, book_id)?;
        let mut stmt = self.conn.prepare(
            "SELECT book_id, code, name, account_class, vat_code, sru_code, tags_json, active
             FROM fin_accounts WHERE book_id = ?1 ORDER BY code ASC",
        )?;
        let rows = stmt
            .query_map(params![book_id], |r| {
                let tags_str: String = r.get(6)?;
                let tags: Vec<String> = serde_json::from_str(&tags_str).unwrap_or_default();
                Ok(FinAccount {
                    book_id: r.get(0)?,
                    code: r.get(1)?,
                    name: r.get(2)?,
                    account_class: r.get(3)?,
                    vat_code: r.get(4)?,
                    sru_code: r.get(5)?,
                    tags,
                    active: r.get::<_, i64>(7)? != 0,
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn fin_upsert_account(&self, actor: &Actor, req: NewFinAccount) -> Result<FinAccount> {
        self.fin_assert_book_access(actor, &req.book_id)?;
        let tags_json = serde_json::to_string(&req.tags)?;
        self.conn.execute(
            "INSERT INTO fin_accounts (book_id, code, name, account_class, vat_code, sru_code, tags_json, active)
             VALUES (?1,?2,?3,?4,?5,?6,?7,1)
             ON CONFLICT(book_id, code) DO UPDATE SET
                name = excluded.name,
                account_class = excluded.account_class,
                vat_code = excluded.vat_code,
                sru_code = excluded.sru_code,
                tags_json = excluded.tags_json",
            params![
                req.book_id,
                req.code,
                req.name,
                req.account_class,
                req.vat_code,
                req.sru_code,
                tags_json,
            ],
        )?;
        Ok(FinAccount {
            book_id: req.book_id,
            code: req.code,
            name: req.name,
            account_class: req.account_class,
            vat_code: req.vat_code,
            sru_code: req.sru_code,
            tags: req.tags,
            active: true,
        })
    }

    pub fn fin_list_fiscal_years(&self, actor: &Actor, book_id: &str) -> Result<Vec<FinFiscalYear>> {
        self.fin_assert_book_access(actor, book_id)?;
        let mut stmt = self.conn.prepare(
            "SELECT id, book_id, year_index, label, start_date, end_date, status, locked_at, created_at
             FROM fin_fiscal_years WHERE book_id = ?1 ORDER BY start_date DESC",
        )?;
        let rows = stmt
            .query_map(params![book_id], |r| {
                Ok(FinFiscalYear {
                    id: r.get(0)?,
                    book_id: r.get(1)?,
                    year_index: r.get(2)?,
                    label: r.get(3)?,
                    start_date: r.get(4)?,
                    end_date: r.get(5)?,
                    status: r.get(6)?,
                    locked_at: r.get(7)?,
                    created_at: r.get(8)?,
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn fin_create_fiscal_year(
        &self,
        actor: &Actor,
        req: NewFinFiscalYear,
    ) -> Result<FinFiscalYear> {
        self.fin_assert_book_access(actor, &req.book_id)?;
        let now = now_iso();
        let id = req
            .id
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("fy-{}-{}", slugify(&req.book_id), slugify(&req.label)));
        self.conn.execute(
            "INSERT INTO fin_fiscal_years (id, book_id, year_index, label, start_date, end_date, status, created_at)
             VALUES (?1,?2,?3,?4,?5,?6,'open',?7)
             ON CONFLICT(id) DO UPDATE SET label = excluded.label, start_date = excluded.start_date, end_date = excluded.end_date",
            params![id, req.book_id, req.year_index, req.label, req.start_date, req.end_date, now],
        )?;
        let fys = self.fin_list_fiscal_years(actor, &req.book_id)?;
        fys.into_iter()
            .find(|f| f.id == id)
            .ok_or_else(|| anyhow!("failed to reload fiscal year {id}"))
    }

    pub fn fin_lock_fiscal_year(
        &self,
        actor: &Actor,
        fiscal_year_id: &str,
    ) -> Result<FinFiscalYear> {
        let book_id: String = self
            .conn
            .query_row(
                "SELECT book_id FROM fin_fiscal_years WHERE id = ?1",
                params![fiscal_year_id],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| anyhow!("fiscal year not found: {fiscal_year_id}"))?;
        self.fin_assert_book_access(actor, &book_id)?;
        // Reject locking if draft vouchers remain
        let drafts: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM fin_vouchers WHERE fiscal_year_id = ?1 AND status = 'draft'",
            params![fiscal_year_id],
            |r| r.get(0),
        )?;
        if drafts > 0 {
            bail!("cannot lock fiscal year {fiscal_year_id}: {drafts} draft voucher(s) still open");
        }
        let now = now_iso();
        self.conn.execute(
            "UPDATE fin_fiscal_years SET status = 'locked', locked_at = ?1 WHERE id = ?2",
            params![now, fiscal_year_id],
        )?;
        let fys = self.fin_list_fiscal_years(actor, &book_id)?;
        fys.into_iter()
            .find(|f| f.id == fiscal_year_id)
            .ok_or_else(|| anyhow!("fiscal year not found"))
    }

    pub fn fin_set_opening_balance(
        &self,
        actor: &Actor,
        fiscal_year_id: &str,
        account_code: &str,
        balance_minor: i64,
    ) -> Result<()> {
        let (book_id, status): (String, String) = self
            .conn
            .query_row(
                "SELECT book_id, status FROM fin_fiscal_years WHERE id = ?1",
                params![fiscal_year_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .ok_or_else(|| anyhow!("fiscal year not found: {fiscal_year_id}"))?;
        self.fin_assert_book_access(actor, &book_id)?;
        if status == "locked" {
            bail!("cannot modify opening balance of locked fiscal year {fiscal_year_id}");
        }
        self.conn.execute(
            "INSERT INTO fin_opening_balances (fiscal_year_id, book_id, account_code, balance_minor)
             VALUES (?1,?2,?3,?4)
             ON CONFLICT(fiscal_year_id, account_code) DO UPDATE SET balance_minor = excluded.balance_minor",
            params![fiscal_year_id, book_id, account_code, balance_minor],
        )?;
        Ok(())
    }

    fn resolve_fiscal_year_for_date(&self, book_id: &str, iso_date: &str) -> Result<String> {
        if let Some(fy_id) = self
            .conn
            .query_row(
                "SELECT id FROM fin_fiscal_years WHERE book_id = ?1 AND start_date <= ?2 AND end_date >= ?2 ORDER BY start_date DESC LIMIT 1",
                params![book_id, iso_date],
                |r| r.get::<_, String>(0),
            )
            .optional()?
        {
            return Ok(fy_id);
        }
        // Auto-create calendar fiscal year matching iso_date's year if none exists yet
        let yr = iso_date
            .get(0..4)
            .and_then(|s| s.parse::<i32>().ok())
            .unwrap_or_else(|| Utc::now().year());
        let fy_id = format!("fy-{}-{}", slugify(book_id), yr);
        let now = now_iso();
        self.conn.execute(
            "INSERT OR IGNORE INTO fin_fiscal_years (id, book_id, year_index, label, start_date, end_date, status, created_at)
             VALUES (?1,?2,0,?3,?4,?5,'open',?6)",
            params![
                fy_id,
                book_id,
                yr.to_string(),
                format!("{yr}-01-01"),
                format!("{yr}-12-31"),
                now
            ],
        )?;
        Ok(fy_id)
    }

    // ---- Vouchers (BFL Double-Entry Core) ----

    fn load_voucher_lines(&self, voucher_id: &str) -> Result<Vec<FinVoucherLine>> {
        let mut stmt = self.conn.prepare(
            "SELECT l.id, l.voucher_id, l.book_id, l.account_code, COALESCE(a.name, ''),
                    l.debit_minor, l.credit_minor, l.currency, l.fx_rate, l.foreign_minor,
                    l.vat_code, l.project_id, l.memo
             FROM fin_voucher_lines l
             LEFT JOIN fin_accounts a ON a.book_id = l.book_id AND a.code = l.account_code
             WHERE l.voucher_id = ?1
             ORDER BY l.id ASC",
        )?;
        let rows = stmt
            .query_map(params![voucher_id], |r| {
                Ok(FinVoucherLine {
                    id: r.get(0)?,
                    voucher_id: r.get(1)?,
                    book_id: r.get(2)?,
                    account_code: r.get(3)?,
                    account_name: r.get(4)?,
                    debit_minor: r.get(5)?,
                    credit_minor: r.get(6)?,
                    currency: r.get(7)?,
                    fx_rate: r.get(8)?,
                    foreign_minor: r.get(9)?,
                    vat_code: r.get(10)?,
                    project_id: r.get(11)?,
                    memo: r.get(12)?,
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn fin_get_voucher(&self, actor: &Actor, voucher_id: &str) -> Result<FinVoucher> {
        let v_opt = self
            .conn
            .query_row(
                "SELECT id, book_id, fiscal_year_id, series, voucher_number, voucher_date,
                        description, counterparty, status, posted_at, posted_by,
                        reverses_voucher_id, document_id, attachment_path, project_id, case_id,
                        tags_json, notes_md, created_by, created_at, updated_at
                 FROM fin_vouchers WHERE id = ?1",
                params![voucher_id],
                |r| {
                    let tags_str: String = r.get(16)?;
                    Ok(FinVoucher {
                        id: r.get(0)?,
                        book_id: r.get(1)?,
                        fiscal_year_id: r.get(2)?,
                        series: r.get(3)?,
                        voucher_number: r.get(4)?,
                        voucher_date: r.get(5)?,
                        description: r.get(6)?,
                        counterparty: r.get(7)?,
                        status: r.get(8)?,
                        posted_at: r.get(9)?,
                        posted_by: r.get(10)?,
                        reverses_voucher_id: r.get(11)?,
                        document_id: r.get(12)?,
                        attachment_path: r.get(13)?,
                        project_id: r.get(14)?,
                        case_id: r.get(15)?,
                        tags: serde_json::from_str(&tags_str).unwrap_or_default(),
                        notes_md: r.get(17)?,
                        created_by: r.get(18)?,
                        created_at: r.get(19)?,
                        updated_at: r.get(20)?,
                        total_debit_minor: 0,
                        total_credit_minor: 0,
                        lines: Vec::new(),
                    })
                },
            )
            .optional()?;
        let mut v = v_opt.ok_or_else(|| anyhow!("voucher not found: {voucher_id}"))?;
        self.fin_assert_book_access(actor, &v.book_id)?;
        let lines = self.load_voucher_lines(&v.id)?;
        v.total_debit_minor = lines.iter().map(|l| l.debit_minor).sum();
        v.total_credit_minor = lines.iter().map(|l| l.credit_minor).sum();
        v.lines = lines;
        Ok(v)
    }

    pub fn fin_list_vouchers(
        &self,
        actor: &Actor,
        book_id: &str,
        fiscal_year_id: Option<&str>,
        status: Option<&str>,
        limit: usize,
    ) -> Result<Vec<FinVoucher>> {
        self.fin_assert_book_access(actor, book_id)?;
        let lim = limit.clamp(1, 2000) as i64;
        let mut stmt = self.conn.prepare(
            "SELECT id FROM fin_vouchers
             WHERE book_id = ?1
               AND (?2 IS NULL OR fiscal_year_id = ?2)
               AND (?3 IS NULL OR status = ?3)
             ORDER BY voucher_date DESC, COALESCE(voucher_number, 999999999) DESC, created_at DESC
             LIMIT ?4",
        )?;
        let ids: Vec<String> = stmt
            .query_map(params![book_id, fiscal_year_id, status, lim], |r| r.get(0))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            out.push(self.fin_get_voucher(actor, &id)?);
        }
        Ok(out)
    }

    pub fn fin_create_voucher(&self, actor: &Actor, req: NewFinVoucher) -> Result<FinVoucher> {
        let book = self.fin_assert_book_access(actor, &req.book_id)?;
        if req.lines.len() < 2 {
            bail!("voucher requires at least 2 double-entry lines");
        }
        let fy_id = match req.fiscal_year_id {
            Some(ref f) if !f.trim().is_empty() => f.clone(),
            _ => self.resolve_fiscal_year_for_date(&req.book_id, &req.voucher_date)?,
        };
        let fy_status: String = self
            .conn
            .query_row(
                "SELECT status FROM fin_fiscal_years WHERE id = ?1 AND book_id = ?2",
                params![fy_id, req.book_id],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| anyhow!("fiscal year {fy_id} not found for book {}", req.book_id))?;
        if fy_status == "locked" {
            bail!("fiscal year {fy_id} is locked; cannot create voucher");
        }

        for line in &req.lines {
            if line.debit_minor < 0 || line.credit_minor < 0 {
                bail!("negative debit/credit not allowed");
            }
            if line.debit_minor > 0 && line.credit_minor > 0 {
                bail!("a single voucher line cannot have both debit and credit");
            }
            if line.debit_minor == 0 && line.credit_minor == 0 {
                bail!("voucher line must have non-zero debit or credit");
            }
        }

        let now = now_iso();
        let id = req.id.filter(|s| !s.trim().is_empty()).unwrap_or_else(|| {
            let rand_tag = &blake3::hash(format!("{}:{}:{}", req.book_id, now, req.description).as_bytes())
                .to_hex()[0..8];
            format!("vch-{}-{rand_tag}", req.voucher_date)
        });
        let tags_json = serde_json::to_string(&req.tags)?;
        let series = if req.series.trim().is_empty() {
            "A".to_string()
        } else {
            req.series.trim().to_uppercase()
        };

        self.conn.execute(
            "INSERT INTO fin_vouchers (
                id, book_id, fiscal_year_id, series, voucher_number, voucher_date,
                description, counterparty, status, document_id, attachment_path,
                project_id, case_id, tags_json, notes_md, created_by, created_at, updated_at
             ) VALUES (?1,?2,?3,?4,NULL,?5,?6,?7,'draft',?8,?9,?10,?11,?12,?13,?14,?15,?16)",
            params![
                id,
                req.book_id,
                fy_id,
                series,
                req.voucher_date,
                req.description,
                req.counterparty,
                req.document_id,
                req.attachment_path,
                req.project_id,
                req.case_id,
                tags_json,
                req.notes_md,
                actor.id,
                now,
                now,
            ],
        )?;

        for line in &req.lines {
            let cur = line
                .currency
                .clone()
                .unwrap_or_else(|| book.currency.clone());
            let fx = line.fx_rate.unwrap_or(1.0);
            self.conn.execute(
                "INSERT INTO fin_voucher_lines (
                    voucher_id, book_id, account_code, debit_minor, credit_minor,
                    currency, fx_rate, foreign_minor, vat_code, project_id, memo
                 ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
                params![
                    id,
                    req.book_id,
                    line.account_code,
                    line.debit_minor,
                    line.credit_minor,
                    cur,
                    fx,
                    line.foreign_minor,
                    line.vat_code,
                    line.project_id,
                    line.memo,
                ],
            )?;
        }

        if req.auto_post {
            self.fin_post_voucher(actor, &id)
        } else {
            self.fin_get_voucher(actor, &id)
        }
    }

    pub fn fin_post_voucher(&self, actor: &Actor, voucher_id: &str) -> Result<FinVoucher> {
        let v = self.fin_get_voucher(actor, voucher_id)?;
        if v.status == "posted" {
            return Ok(v);
        }
        let fy_status: String = self.conn.query_row(
            "SELECT status FROM fin_fiscal_years WHERE id = ?1",
            params![v.fiscal_year_id],
            |r| r.get(0),
        )?;
        if fy_status == "locked" {
            bail!("BFL: cannot post voucher into locked fiscal year {}", v.fiscal_year_id);
        }
        if v.lines.len() < 2 {
            bail!("BFL: voucher must have at least 2 lines before posting");
        }
        if v.total_debit_minor <= 0 || v.total_debit_minor != v.total_credit_minor {
            bail!(
                "BFL: voucher does not balance (debit {} != credit {})",
                v.total_debit_minor,
                v.total_credit_minor
            );
        }
        let next_num: i64 = self.conn.query_row(
            "SELECT COALESCE(MAX(voucher_number), 0) + 1
             FROM fin_vouchers
             WHERE book_id = ?1 AND fiscal_year_id = ?2 AND series = ?3",
            params![v.book_id, v.fiscal_year_id, v.series],
            |r| r.get(0),
        )?;
        let now = now_iso();
        self.conn.execute(
            "UPDATE fin_vouchers
             SET status = 'posted', voucher_number = ?1, posted_at = ?2, posted_by = ?3, updated_at = ?4
             WHERE id = ?5 AND status = 'draft'",
            params![next_num, now, actor.id, now, voucher_id],
        )?;
        // Mark any linked bank transactions as reconciled
        self.conn.execute(
            "UPDATE fin_bank_transactions SET status = 'reconciled' WHERE voucher_id = ?1",
            params![voucher_id],
        )?;
        self.fin_get_voucher(actor, voucher_id)
    }

    /// Create and immediately post an exact BFL reversal voucher (`rättelseverifikat`).
    pub fn fin_reverse_voucher(
        &self,
        actor: &Actor,
        voucher_id: &str,
        reversal_date: Option<&str>,
        reason: Option<&str>,
    ) -> Result<FinVoucher> {
        let orig = self.fin_get_voucher(actor, voucher_id)?;
        if orig.status != "posted" {
            bail!("only posted vouchers can be reversed (delete draft instead)");
        }
        let date = reversal_date
            .filter(|s| !s.trim().is_empty())
            .map(String::from)
            .unwrap_or_else(|| Utc::now().format("%Y-%m-%d").to_string());
        let desc = match reason.filter(|s| !s.trim().is_empty()) {
            Some(r) => format!(
                "Rättelse av {}{} ({}): {}",
                orig.series,
                orig.voucher_number.unwrap_or(0),
                orig.description,
                r
            ),
            None => format!(
                "Rättelse av {}{}: {}",
                orig.series,
                orig.voucher_number.unwrap_or(0),
                orig.description
            ),
        };
        let rev_lines: Vec<NewFinVoucherLine> = orig
            .lines
            .iter()
            .map(|l| NewFinVoucherLine {
                account_code: l.account_code.clone(),
                debit_minor: l.credit_minor,
                credit_minor: l.debit_minor,
                currency: Some(l.currency.clone()),
                fx_rate: Some(l.fx_rate),
                foreign_minor: l.foreign_minor.map(|m| -m),
                vat_code: l.vat_code.clone(),
                project_id: l.project_id.clone(),
                memo: format!("Reversal: {}", l.memo),
            })
            .collect();
        let created = self.fin_create_voucher(
            actor,
            NewFinVoucher {
                id: None,
                book_id: orig.book_id.clone(),
                fiscal_year_id: Some(orig.fiscal_year_id.clone()),
                series: orig.series.clone(),
                voucher_date: date,
                description: desc,
                counterparty: orig.counterparty.clone(),
                document_id: orig.document_id.clone(),
                attachment_path: orig.attachment_path.clone(),
                project_id: orig.project_id.clone(),
                case_id: orig.case_id.clone(),
                tags: vec!["reversal".to_string()],
                notes_md: format!("Reverses voucher {}", orig.id),
                auto_post: false,
                lines: rev_lines,
            },
        )?;
        self.conn.execute(
            "UPDATE fin_vouchers SET reverses_voucher_id = ?1 WHERE id = ?2",
            params![orig.id, created.id],
        )?;
        self.fin_post_voucher(actor, &created.id)
    }

    pub fn fin_delete_draft_voucher(&self, actor: &Actor, voucher_id: &str) -> Result<()> {
        let v = self.fin_get_voucher(actor, voucher_id)?;
        if v.status == "posted" {
            bail!("BFL: posted vouchers cannot be deleted; create a reversal voucher");
        }
        self.conn.execute(
            "UPDATE fin_bank_transactions SET status = 'unmatched', voucher_id = NULL WHERE voucher_id = ?1",
            params![voucher_id],
        )?;
        self.conn
            .execute("DELETE FROM fin_vouchers WHERE id = ?1", params![voucher_id])?;
        Ok(())
    }

    // ---- Bank Accounts & Idempotent Transaction Feed ----

    pub fn fin_list_bank_accounts(
        &self,
        actor: &Actor,
        book_id: &str,
    ) -> Result<Vec<FinBankAccount>> {
        self.fin_assert_book_access(actor, book_id)?;
        let mut stmt = self.conn.prepare(
            "SELECT id, book_id, name, bank_name, account_number, iban, currency, ledger_account_code, created_at
             FROM fin_bank_accounts WHERE book_id = ?1 ORDER BY name ASC",
        )?;
        let rows = stmt
            .query_map(params![book_id], |r| {
                Ok(FinBankAccount {
                    id: r.get(0)?,
                    book_id: r.get(1)?,
                    name: r.get(2)?,
                    bank_name: r.get(3)?,
                    account_number: r.get(4)?,
                    iban: r.get(5)?,
                    currency: r.get(6)?,
                    ledger_account_code: r.get(7)?,
                    created_at: r.get(8)?,
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn fin_upsert_bank_account(
        &self,
        actor: &Actor,
        req: NewFinBankAccount,
    ) -> Result<FinBankAccount> {
        self.fin_assert_book_access(actor, &req.book_id)?;
        let now = now_iso();
        let id = req
            .id
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("bank-{}-{}", slugify(&req.book_id), slugify(&req.name)));
        let currency = if req.currency.trim().is_empty() { "SEK" } else { req.currency.trim() };
        let ledger_acc = if req.ledger_account_code.trim().is_empty() { "1930" } else { req.ledger_account_code.trim() };
        self.conn.execute(
            "INSERT INTO fin_bank_accounts (id, book_id, name, bank_name, account_number, iban, currency, ledger_account_code, created_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)
             ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                bank_name = excluded.bank_name,
                account_number = excluded.account_number,
                iban = excluded.iban,
                ledger_account_code = excluded.ledger_account_code",
            params![
                id,
                req.book_id,
                req.name,
                req.bank_name,
                req.account_number,
                req.iban,
                currency,
                ledger_acc,
                now,
            ],
        )?;
        let list = self.fin_list_bank_accounts(actor, &req.book_id)?;
        list.into_iter()
            .find(|b| b.id == id)
            .ok_or_else(|| anyhow!("bank account not found after upsert"))
    }

    pub fn fin_import_bank_transactions(
        &self,
        actor: &Actor,
        bank_account_id: &str,
        txs: Vec<NewFinBankTransaction>,
    ) -> Result<BankImportResult> {
        let (book_id, default_cur): (String, String) = self
            .conn
            .query_row(
                "SELECT book_id, currency FROM fin_bank_accounts WHERE id = ?1",
                params![bank_account_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .ok_or_else(|| anyhow!("bank account not found: {bank_account_id}"))?;
        self.fin_assert_book_access(actor, &book_id)?;

        let now = now_iso();
        let mut imported = 0usize;
        let mut skipped = 0usize;
        for tx in txs {
            let bal_part = tx
                .balance_minor
                .map(|b| b.to_string())
                .unwrap_or_else(|| tx.seq_hint.clone());
            let hash_input = format!(
                "{}|{}|{}|{}|{}",
                bank_account_id,
                tx.tx_date.trim(),
                tx.amount_minor,
                tx.description.trim(),
                bal_part
            );
            let dedup_hash = blake3::hash(hash_input.as_bytes()).to_hex().to_string();
            let id = format!("tx-{}", &dedup_hash[0..14]);
            let cur = tx.currency.unwrap_or_else(|| default_cur.clone());
            let tags_json = serde_json::to_string(&tx.tags)?;
            let changed = self.conn.execute(
                "INSERT OR IGNORE INTO fin_bank_transactions (
                    id, book_id, bank_account_id, tx_date, value_date, description,
                    counterparty, reference, amount_minor, balance_minor, currency,
                    dedup_hash, status, suggested_account_code, source_file, tags_json, created_at
                 ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,'unmatched',?13,?14,?15,?16)",
                params![
                    id,
                    book_id,
                    bank_account_id,
                    tx.tx_date,
                    tx.value_date,
                    tx.description,
                    tx.counterparty,
                    tx.reference,
                    tx.amount_minor,
                    tx.balance_minor,
                    cur,
                    dedup_hash,
                    tx.suggested_account_code,
                    tx.source_file,
                    tags_json,
                    now,
                ],
            )?;
            if changed > 0 {
                imported += 1;
            } else {
                skipped += 1;
            }
        }
        Ok(BankImportResult {
            imported,
            skipped_duplicates: skipped,
        })
    }

    pub fn fin_list_bank_transactions(
        &self,
        actor: &Actor,
        book_id: &str,
        status: Option<&str>,
        bank_account_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<FinBankTransaction>> {
        self.fin_assert_book_access(actor, book_id)?;
        let lim = limit.clamp(1, 2000) as i64;
        let mut stmt = self.conn.prepare(
            "SELECT id, book_id, bank_account_id, tx_date, value_date, description,
                    counterparty, reference, amount_minor, balance_minor, currency,
                    status, voucher_id, invoice_id, suggested_account_code, source_file,
                    tags_json, created_at
             FROM fin_bank_transactions
             WHERE book_id = ?1
               AND (?2 IS NULL OR status = ?2)
               AND (?3 IS NULL OR bank_account_id = ?3)
             ORDER BY tx_date DESC, id DESC
             LIMIT ?4",
        )?;
        let rows = stmt
            .query_map(params![book_id, status, bank_account_id, lim], |r| {
                let tags_str: String = r.get(16)?;
                Ok(FinBankTransaction {
                    id: r.get(0)?,
                    book_id: r.get(1)?,
                    bank_account_id: r.get(2)?,
                    tx_date: r.get(3)?,
                    value_date: r.get(4)?,
                    description: r.get(5)?,
                    counterparty: r.get(6)?,
                    reference: r.get(7)?,
                    amount_minor: r.get(8)?,
                    balance_minor: r.get(9)?,
                    currency: r.get(10)?,
                    status: r.get(11)?,
                    voucher_id: r.get(12)?,
                    invoice_id: r.get(13)?,
                    suggested_account_code: r.get(14)?,
                    source_file: r.get(15)?,
                    tags: serde_json::from_str(&tags_str).unwrap_or_default(),
                    created_at: r.get(17)?,
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn fin_reconcile_bank_tx(
        &self,
        actor: &Actor,
        tx_id: &str,
        req: ReconcileBankTxRequest,
    ) -> Result<FinBankTransaction> {
        let tx = self
            .conn
            .query_row(
                "SELECT id, book_id, bank_account_id, tx_date, description, counterparty, amount_minor, currency
                 FROM fin_bank_transactions WHERE id = ?1",
                params![tx_id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, i64>(6)?,
                        r.get::<_, String>(7)?,
                    ))
                },
            )
            .optional()?
            .ok_or_else(|| anyhow!("bank transaction not found: {tx_id}"))?;
        let (_, book_id, bank_account_id, tx_date, desc, counterparty, amount_minor, currency) = tx;
        self.fin_assert_book_access(actor, &book_id)?;

        let (voucher_id, new_status) = if let Some(vid) = req.voucher_id {
            let v = self.fin_get_voucher(actor, &vid)?;
            let st = if v.status == "posted" {
                "reconciled"
            } else {
                "draft_matched"
            };
            (vid, st)
        } else if let Some(contra) = req.contra_account_code {
            let ledger_acc: String = self.conn.query_row(
                "SELECT ledger_account_code FROM fin_bank_accounts WHERE id = ?1",
                params![bank_account_id],
                |r| r.get(0),
            )?;
            let abs_amt = amount_minor.abs();
            if abs_amt == 0 {
                bail!("cannot create voucher for 0-amount transaction");
            }
            let vat_amt = req.vat_minor.unwrap_or(0).abs();
            if vat_amt >= abs_amt {
                bail!("VAT amount must be less than gross transaction amount");
            }
            let net_amt = abs_amt - vat_amt;
            let mut lines = Vec::new();
            if amount_minor > 0 {
                // Money IN: debit bank, credit contra (+ optional outgoing VAT)
                lines.push(NewFinVoucherLine {
                    account_code: ledger_acc,
                    debit_minor: abs_amt,
                    credit_minor: 0,
                    currency: Some(currency.clone()),
                    memo: desc.clone(),
                    ..Default::default()
                });
                lines.push(NewFinVoucherLine {
                    account_code: contra,
                    debit_minor: 0,
                    credit_minor: net_amt,
                    currency: Some(currency.clone()),
                    memo: desc.clone(),
                    ..Default::default()
                });
                if vat_amt > 0 {
                    lines.push(NewFinVoucherLine {
                        account_code: req.vat_account_code.unwrap_or_else(|| "2611".to_string()),
                        debit_minor: 0,
                        credit_minor: vat_amt,
                        currency: Some(currency.clone()),
                        memo: "Utgående moms".to_string(),
                        ..Default::default()
                    });
                }
            } else {
                // Money OUT: credit bank, debit contra (+ optional incoming VAT)
                lines.push(NewFinVoucherLine {
                    account_code: contra,
                    debit_minor: net_amt,
                    credit_minor: 0,
                    currency: Some(currency.clone()),
                    memo: desc.clone(),
                    ..Default::default()
                });
                if vat_amt > 0 {
                    lines.push(NewFinVoucherLine {
                        account_code: req.vat_account_code.unwrap_or_else(|| "2641".to_string()),
                        debit_minor: vat_amt,
                        credit_minor: 0,
                        currency: Some(currency.clone()),
                        memo: "Ingående moms".to_string(),
                        ..Default::default()
                    });
                }
                lines.push(NewFinVoucherLine {
                    account_code: ledger_acc,
                    debit_minor: 0,
                    credit_minor: abs_amt,
                    currency: Some(currency.clone()),
                    memo: desc.clone(),
                    ..Default::default()
                });
            }
            let v = self.fin_create_voucher(
                actor,
                NewFinVoucher {
                    book_id: book_id.to_string(),
                    series: "B".to_string(),
                    voucher_date: tx_date,
                    description: req.description.unwrap_or(desc),
                    counterparty,
                    auto_post: req.auto_post,
                    lines,
                    ..Default::default()
                },
            )?;
            let st = if v.status == "posted" {
                "reconciled"
            } else {
                "draft_matched"
            };
            (v.id, st)
        } else {
            bail!("provide either voucher_id or contra_account_code");
        };

        self.conn.execute(
            "UPDATE fin_bank_transactions
             SET status = ?1, voucher_id = ?2, invoice_id = COALESCE(?3, invoice_id)
             WHERE id = ?4",
            params![new_status, voucher_id, req.invoice_id, tx_id],
        )?;

        let list = self.fin_list_bank_transactions(actor, &book_id, None, None, 2000)?;
        list.into_iter()
            .find(|t| t.id == tx_id)
            .ok_or_else(|| anyhow!("bank transaction reload failed"))
    }

    // ---- Household Receipts & Rolling 25->24 Budget ----

    pub fn fin_add_receipt_items(
        &self,
        actor: &Actor,
        book_id: &str,
        items: Vec<NewFinReceiptItem>,
    ) -> Result<usize> {
        let book = self.fin_assert_book_access(actor, book_id)?;
        let now = now_iso();
        let mut inserted = 0usize;
        for item in items {
            let period = budget_period_for_date(&item.receipt_date, book.budget_cycle_day);
            self.conn.execute(
                "INSERT INTO fin_receipt_items (
                    book_id, voucher_id, receipt_date, budget_period, store, category,
                    product, quantity_text, amount_minor, is_discount, is_grocery_budget, created_at
                 ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
                params![
                    book_id,
                    item.voucher_id,
                    item.receipt_date,
                    period,
                    item.store,
                    item.category,
                    item.product,
                    item.quantity_text,
                    item.amount_minor,
                    if item.is_discount { 1 } else { 0 },
                    if item.is_grocery_budget { 1 } else { 0 },
                    now,
                ],
            )?;
            inserted += 1;
        }
        Ok(inserted)
    }

    pub fn fin_list_receipt_items(
        &self,
        actor: &Actor,
        book_id: &str,
        budget_period: Option<&str>,
        store: Option<&str>,
        category: Option<&str>,
        limit: usize,
    ) -> Result<Vec<FinReceiptItem>> {
        self.fin_assert_book_access(actor, book_id)?;
        let lim = limit.clamp(1, 5000) as i64;
        let mut stmt = self.conn.prepare(
            "SELECT id, book_id, voucher_id, receipt_date, budget_period, store, category,
                    product, quantity_text, amount_minor, is_discount, is_grocery_budget, created_at
             FROM fin_receipt_items
             WHERE book_id = ?1
               AND (?2 IS NULL OR budget_period = ?2)
               AND (?3 IS NULL OR store = ?3)
               AND (?4 IS NULL OR category = ?4)
             ORDER BY receipt_date DESC, id DESC
             LIMIT ?5",
        )?;
        let rows = stmt
            .query_map(params![book_id, budget_period, store, category, lim], |r| {
                Ok(FinReceiptItem {
                    id: r.get(0)?,
                    book_id: r.get(1)?,
                    voucher_id: r.get(2)?,
                    receipt_date: r.get(3)?,
                    budget_period: r.get(4)?,
                    store: r.get(5)?,
                    category: r.get(6)?,
                    product: r.get(7)?,
                    quantity_text: r.get(8)?,
                    amount_minor: r.get(9)?,
                    is_discount: r.get::<_, i64>(10)? != 0,
                    is_grocery_budget: r.get::<_, i64>(11)? != 0,
                    created_at: r.get(12)?,
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn fin_household_budget_report(
        &self,
        actor: &Actor,
        book_id: &str,
    ) -> Result<HouseholdBudgetReport> {
        let book = self.fin_assert_book_access(actor, book_id)?;
        let target = book.monthly_budget_minor.unwrap_or(1_200_000);
        let items = self.fin_list_receipt_items(actor, book_id, None, None, None, 5000)?;

        let mut cum_grocery = 0i64;
        let mut cum_non_grocery = 0i64;
        let mut cum_cats: HashMap<String, i64> = HashMap::new();

        struct Acc {
            grocery: i64,
            non_grocery: i64,
            items: i64,
            receipts: HashSet<(String, String)>,
            cats: HashMap<String, i64>,
            stores: HashMap<String, i64>,
        }
        let mut by_period: BTreeMap<String, Acc> = BTreeMap::new();

        for it in &items {
            if it.is_grocery_budget {
                cum_grocery += it.amount_minor;
            } else {
                cum_non_grocery += it.amount_minor;
            }
            *cum_cats.entry(it.category.clone()).or_default() += it.amount_minor;

            let p = by_period.entry(it.budget_period.clone()).or_insert_with(|| Acc {
                grocery: 0,
                non_grocery: 0,
                items: 0,
                receipts: HashSet::new(),
                cats: HashMap::new(),
                stores: HashMap::new(),
            });
            if it.is_grocery_budget {
                p.grocery += it.amount_minor;
            } else {
                p.non_grocery += it.amount_minor;
            }
            p.items += 1;
            p.receipts.insert((it.receipt_date.clone(), it.store.clone()));
            *p.cats.entry(it.category.clone()).or_default() += it.amount_minor;
            *p.stores.entry(it.store.clone()).or_default() += it.amount_minor;
        }

        let mut cum_by_cat: Vec<(String, i64)> = cum_cats.into_iter().collect();
        cum_by_cat.sort_by_key(|a| std::cmp::Reverse(a.1));

        let mut periods: Vec<HouseholdPeriodSummary> = by_period
            .into_iter()
            .map(|(period, a)| {
                let mut cats: Vec<(String, i64)> = a.cats.into_iter().collect();
                cats.sort_by_key(|x| std::cmp::Reverse(x.1));
                let mut stores: Vec<(String, i64)> = a.stores.into_iter().collect();
                stores.sort_by_key(|x| std::cmp::Reverse(x.1));
                HouseholdPeriodSummary {
                    budget_period: period,
                    grocery_total_minor: a.grocery,
                    non_grocery_total_minor: a.non_grocery,
                    grand_total_minor: a.grocery + a.non_grocery,
                    budget_target_minor: target,
                    remaining_minor: target - a.grocery,
                    item_count: a.items,
                    receipt_count: a.receipts.len() as i64,
                    by_category: cats,
                    by_store: stores,
                }
            })
            .collect();
        periods.reverse(); // newest period first

        Ok(HouseholdBudgetReport {
            book_id: book_id.to_string(),
            budget_cycle_day: book.budget_cycle_day,
            monthly_budget_minor: target,
            cumulative_grocery_minor: cum_grocery,
            cumulative_non_grocery_minor: cum_non_grocery,
            cumulative_total_minor: cum_grocery + cum_non_grocery,
            cumulative_by_category: cum_by_cat,
            periods,
        })
    }

    // ---- Consulting Time & Invoices (Cool Company + Suppliers) ----

    pub fn fin_log_time(&self, actor: &Actor, req: NewFinTimeEntry) -> Result<FinTimeEntry> {
        let book = self.fin_assert_book_access(actor, &req.book_id)?;
        if req.hours <= 0.0 {
            bail!("hours must be positive");
        }
        let org_id = req.org_id.unwrap_or(book.org_id);
        self.fin_assert_org_access(actor, &org_id)?;
        let now = now_iso();
        let id = req.id.filter(|s| !s.trim().is_empty()).unwrap_or_else(|| {
            let h = &blake3::hash(format!("{}:{}:{}:{}", req.book_id, req.work_date, now, req.description).as_bytes()).to_hex()[0..8];
            format!("time-{}-{h}", req.work_date)
        });
        self.conn.execute(
            "INSERT INTO fin_time_entries (
                id, book_id, org_id, project_id, case_id, contract_id, crm_deal_id,
                actor_id, work_date, hours, hourly_rate_minor, billable, description,
                status, created_at, updated_at
             ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,'logged',?14,?15)",
            params![
                id,
                req.book_id,
                org_id,
                req.project_id,
                req.case_id,
                req.contract_id,
                req.crm_deal_id,
                actor.id,
                req.work_date,
                req.hours,
                req.hourly_rate_minor,
                if req.billable { 1 } else { 0 },
                req.description,
                now,
                now,
            ],
        )?;
        let entries = self.fin_list_time_entries(actor, &req.book_id, None, None)?;
        entries
            .into_iter()
            .find(|e| e.id == id)
            .ok_or_else(|| anyhow!("failed to reload time entry"))
    }

    pub fn fin_list_time_entries(
        &self,
        actor: &Actor,
        book_id: &str,
        org_id: Option<&str>,
        status: Option<&str>,
    ) -> Result<Vec<FinTimeEntry>> {
        self.fin_assert_book_access(actor, book_id)?;
        let mut stmt = self.conn.prepare(
            "SELECT id, book_id, org_id, project_id, case_id, contract_id, crm_deal_id,
                    actor_id, work_date, hours, hourly_rate_minor, billable, description,
                    status, invoice_id, created_at, updated_at
             FROM fin_time_entries
             WHERE book_id = ?1
               AND (?2 IS NULL OR org_id = ?2)
               AND (?3 IS NULL OR status = ?3)
             ORDER BY work_date DESC, created_at DESC",
        )?;
        let rows = stmt
            .query_map(params![book_id, org_id, status], |r| {
                let hours: f64 = r.get(9)?;
                let rate: i64 = r.get(10)?;
                let billable = r.get::<_, i64>(11)? != 0;
                let amount_minor = if billable {
                    (hours * rate as f64).round() as i64
                } else {
                    0
                };
                Ok(FinTimeEntry {
                    id: r.get(0)?,
                    book_id: r.get(1)?,
                    org_id: r.get(2)?,
                    project_id: r.get(3)?,
                    case_id: r.get(4)?,
                    contract_id: r.get(5)?,
                    crm_deal_id: r.get(6)?,
                    actor_id: r.get(7)?,
                    work_date: r.get(8)?,
                    hours,
                    hourly_rate_minor: rate,
                    amount_minor,
                    billable,
                    description: r.get(12)?,
                    status: r.get(13)?,
                    invoice_id: r.get(14)?,
                    created_at: r.get(15)?,
                    updated_at: r.get(16)?,
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn fin_create_invoice(&self, actor: &Actor, req: NewFinInvoice) -> Result<FinInvoice> {
        let book = self.fin_assert_book_access(actor, &req.book_id)?;
        let org_id = req.org_id.unwrap_or(book.org_id);
        self.fin_assert_org_access(actor, &org_id)?;
        let now = now_iso();
        let id = req.id.filter(|s| !s.trim().is_empty()).unwrap_or_else(|| {
            let slug = if !req.invoice_number.trim().is_empty() {
                slugify(&req.invoice_number)
            } else {
                slugify(&req.counterparty_name)
            };
            let h = &blake3::hash(format!("{}:{}:{}:{}", req.book_id, req.issue_date, slug, now).as_bytes()).to_hex()[0..6];
            format!("inv-{}-{slug}-{h}", req.issue_date)
        });
        let direction = if req.direction.trim().is_empty() { "outgoing" } else { req.direction.trim() };
        let channel = if req.channel.trim().is_empty() { "cool_company" } else { req.channel.trim() };
        let currency = if req.currency.trim().is_empty() { "SEK" } else { req.currency.trim() };
        let status = if req.status.trim().is_empty() { "draft" } else { req.status.trim() };
        let gross = req.gross_minor.unwrap_or(req.net_minor + req.vat_minor);
        self.conn.execute(
            "INSERT INTO fin_invoices (
                id, book_id, org_id, direction, channel, invoice_number, counterparty_name,
                crm_account_id, crm_deal_id, contract_id, project_id, issue_date, due_date,
                paid_date, period_start, period_end, hours_billed, net_minor, vat_minor,
                gross_minor, net_payout_minor, currency, status, voucher_id, document_id,
                notes_md, created_at, updated_at
             ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,?25,?26,?27,?28)
             ON CONFLICT(id) DO UPDATE SET
                invoice_number = excluded.invoice_number,
                status = excluded.status,
                paid_date = excluded.paid_date,
                net_payout_minor = excluded.net_payout_minor,
                notes_md = excluded.notes_md,
                updated_at = excluded.updated_at",
            params![
                id,
                req.book_id,
                org_id,
                direction,
                channel,
                req.invoice_number,
                req.counterparty_name,
                req.crm_account_id,
                req.crm_deal_id,
                req.contract_id,
                req.project_id,
                req.issue_date,
                req.due_date,
                req.paid_date,
                req.period_start,
                req.period_end,
                req.hours_billed,
                req.net_minor,
                req.vat_minor,
                gross,
                req.net_payout_minor,
                currency,
                status,
                req.voucher_id,
                req.document_id,
                req.notes_md,
                now,
                now,
            ],
        )?;
        for te_id in &req.time_entry_ids {
            self.conn.execute(
                "UPDATE fin_time_entries SET status = 'invoiced', invoice_id = ?1, updated_at = ?2
                 WHERE id = ?3 AND book_id = ?4",
                params![id, now, te_id, req.book_id],
            )?;
        }
        let invs = self.fin_list_invoices(actor, &req.book_id, None, None)?;
        invs.into_iter()
            .find(|i| i.id == id)
            .ok_or_else(|| anyhow!("failed to reload invoice"))
    }

    pub fn fin_list_invoices(
        &self,
        actor: &Actor,
        book_id: &str,
        direction: Option<&str>,
        status: Option<&str>,
    ) -> Result<Vec<FinInvoice>> {
        self.fin_assert_book_access(actor, book_id)?;
        let mut stmt = self.conn.prepare(
            "SELECT id, book_id, org_id, direction, channel, invoice_number, counterparty_name,
                    crm_account_id, crm_deal_id, contract_id, project_id, issue_date, due_date,
                    paid_date, period_start, period_end, hours_billed, net_minor, vat_minor,
                    gross_minor, net_payout_minor, currency, status, voucher_id, document_id,
                    notes_md, created_at, updated_at
             FROM fin_invoices
             WHERE book_id = ?1
               AND (?2 IS NULL OR direction = ?2)
               AND (?3 IS NULL OR status = ?3)
             ORDER BY issue_date DESC, created_at DESC",
        )?;
        let rows = stmt
            .query_map(params![book_id, direction, status], |r| {
                Ok(FinInvoice {
                    id: r.get(0)?,
                    book_id: r.get(1)?,
                    org_id: r.get(2)?,
                    direction: r.get(3)?,
                    channel: r.get(4)?,
                    invoice_number: r.get(5)?,
                    counterparty_name: r.get(6)?,
                    crm_account_id: r.get(7)?,
                    crm_deal_id: r.get(8)?,
                    contract_id: r.get(9)?,
                    project_id: r.get(10)?,
                    issue_date: r.get(11)?,
                    due_date: r.get(12)?,
                    paid_date: r.get(13)?,
                    period_start: r.get(14)?,
                    period_end: r.get(15)?,
                    hours_billed: r.get(16)?,
                    net_minor: r.get(17)?,
                    vat_minor: r.get(18)?,
                    gross_minor: r.get(19)?,
                    net_payout_minor: r.get(20)?,
                    currency: r.get(21)?,
                    status: r.get(22)?,
                    voucher_id: r.get(23)?,
                    document_id: r.get(24)?,
                    notes_md: r.get(25)?,
                    created_at: r.get(26)?,
                    updated_at: r.get(27)?,
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn fin_update_invoice_status(
        &self,
        actor: &Actor,
        invoice_id: &str,
        status: &str,
        paid_date: Option<&str>,
        net_payout_minor: Option<i64>,
    ) -> Result<FinInvoice> {
        let book_id: String = self
            .conn
            .query_row(
                "SELECT book_id FROM fin_invoices WHERE id = ?1",
                params![invoice_id],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| anyhow!("invoice not found: {invoice_id}"))?;
        self.fin_assert_book_access(actor, &book_id)?;
        let now = now_iso();
        self.conn.execute(
            "UPDATE fin_invoices
             SET status = ?1,
                 paid_date = COALESCE(?2, paid_date),
                 net_payout_minor = COALESCE(?3, net_payout_minor),
                 updated_at = ?4
             WHERE id = ?5",
            params![status, paid_date, net_payout_minor, now, invoice_id],
        )?;
        let invs = self.fin_list_invoices(actor, &book_id, None, None)?;
        invs.into_iter()
            .find(|i| i.id == invoice_id)
            .ok_or_else(|| anyhow!("invoice reload failed"))
    }

    pub fn fin_consulting_summary(
        &self,
        actor: &Actor,
        book_id: &str,
    ) -> Result<ConsultingSummary> {
        self.fin_assert_book_access(actor, book_id)?;
        let times = self.fin_list_time_entries(actor, book_id, None, None)?;
        let invoices = self.fin_list_invoices(actor, book_id, Some("outgoing"), None)?;

        let mut clients: BTreeMap<String, ConsultingClientRollup> = BTreeMap::new();
        let mut total_unbilled_hours = 0.0;
        let mut total_unbilled_minor = 0i64;
        for t in &times {
            if t.billable && (t.status == "logged" || t.status == "approved") {
                total_unbilled_hours += t.hours;
                total_unbilled_minor += t.amount_minor;
                let entry = clients.entry(t.org_id.clone()).or_insert(ConsultingClientRollup {
                    org_id: t.org_id.clone(),
                    unbilled_hours: 0.0,
                    unbilled_minor: 0,
                    invoiced_hours: 0.0,
                    invoiced_net_minor: 0,
                    paid_net_minor: 0,
                    outstanding_net_minor: 0,
                });
                entry.unbilled_hours += t.hours;
                entry.unbilled_minor += t.amount_minor;
            }
        }

        let mut total_invoiced_net_minor = 0i64;
        let mut total_paid_net_minor = 0i64;
        let mut total_outstanding_net_minor = 0i64;
        let mut total_net_payout_minor = 0i64;

        for inv in &invoices {
            if inv.status == "cancelled" {
                continue;
            }
            let entry = clients.entry(inv.org_id.clone()).or_insert(ConsultingClientRollup {
                org_id: inv.org_id.clone(),
                unbilled_hours: 0.0,
                unbilled_minor: 0,
                invoiced_hours: 0.0,
                invoiced_net_minor: 0,
                paid_net_minor: 0,
                outstanding_net_minor: 0,
            });
            entry.invoiced_hours += inv.hours_billed.unwrap_or(0.0);
            entry.invoiced_net_minor += inv.net_minor;
            total_invoiced_net_minor += inv.net_minor;
            if inv.status == "paid" {
                entry.paid_net_minor += inv.net_minor;
                total_paid_net_minor += inv.net_minor;
                total_net_payout_minor += inv.net_payout_minor.unwrap_or(0);
            } else if inv.status == "sent" || inv.status == "overdue" {
                entry.outstanding_net_minor += inv.net_minor;
                total_outstanding_net_minor += inv.net_minor;
            }
        }

        Ok(ConsultingSummary {
            book_id: book_id.to_string(),
            total_unbilled_hours,
            total_unbilled_minor,
            total_invoiced_net_minor,
            total_paid_net_minor,
            total_outstanding_net_minor,
            total_net_payout_minor,
            clients: clients.into_values().collect(),
        })
    }

    // ---- Financial Reports (Trial Balance, P&L, Balance Sheet, SKV 4700 VAT) ----

    pub fn fin_report(
        &self,
        actor: &Actor,
        book_id: &str,
        fiscal_year_id: Option<&str>,
        include_drafts: bool,
    ) -> Result<FinancialReport> {
        let book = self.fin_assert_book_access(actor, book_id)?;
        let fys = self.fin_list_fiscal_years(actor, book_id)?;
        let fy = match fiscal_year_id {
            Some(fid) => fys
                .into_iter()
                .find(|f| f.id == fid)
                .ok_or_else(|| anyhow!("fiscal year not found: {fid}"))?,
            None => fys
                .into_iter()
                .next()
                .ok_or_else(|| anyhow!("no fiscal year found for book {book_id}"))?,
        };

        let accounts = self.fin_list_accounts(actor, book_id)?;
        let mut opening_map: HashMap<String, i64> = HashMap::new();
        {
            let mut stmt = self.conn.prepare(
                "SELECT account_code, balance_minor FROM fin_opening_balances WHERE fiscal_year_id = ?1",
            )?;
            let obs = stmt
                .query_map(params![fy.id], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
                })?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            for (c, b) in obs {
                opening_map.insert(c, b);
            }
        }

        let mut period_map: HashMap<String, (i64, i64)> = HashMap::new();
        {
            let sql = if include_drafts {
                "SELECT l.account_code, SUM(l.debit_minor), SUM(l.credit_minor)
                 FROM fin_voucher_lines l
                 JOIN fin_vouchers v ON v.id = l.voucher_id
                 WHERE v.book_id = ?1 AND v.fiscal_year_id = ?2
                 GROUP BY l.account_code"
            } else {
                "SELECT l.account_code, SUM(l.debit_minor), SUM(l.credit_minor)
                 FROM fin_voucher_lines l
                 JOIN fin_vouchers v ON v.id = l.voucher_id
                 WHERE v.book_id = ?1 AND v.fiscal_year_id = ?2 AND v.status = 'posted'
                 GROUP BY l.account_code"
            };
            let mut stmt = self.conn.prepare(sql)?;
            let sums = stmt
                .query_map(params![book_id, fy.id], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, i64>(2)?,
                    ))
                })?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            for (code, deb, cred) in sums {
                period_map.insert(code, (deb, cred));
            }
        }

        let mut rows = Vec::new();
        let mut total_assets = 0i64;
        let mut total_liabilities = 0i64;
        let mut total_equity = 0i64;
        let mut total_revenue = 0i64;
        let mut total_expenses = 0i64;

        let mut box05 = 0i64;
        let mut box10 = 0i64;
        let mut box11 = 0i64;
        let mut box12 = 0i64;
        let mut box48 = 0i64;

        for acc in accounts {
            let ob = *opening_map.get(&acc.code).unwrap_or(&0);
            let (deb, cred) = *period_map.get(&acc.code).unwrap_or(&(0, 0));
            if ob == 0 && deb == 0 && cred == 0 {
                continue;
            }
            let period_net = deb - cred;
            let closing = ob + period_net;
            match acc.account_class.as_str() {
                "asset" => total_assets += closing,
                "liability" => total_liabilities += -closing,
                "equity" => total_equity += -closing,
                "revenue" => total_revenue += -period_net,
                "expense" => total_expenses += period_net,
                _ => {}
            }
            match acc.vat_code.as_str() {
                "MP1" | "MP2" | "MP3" => box05 += -period_net,
                "U1" => box10 += -period_net,
                "U2" => box11 += -period_net,
                "U3" => box12 += -period_net,
                "I" => box48 += period_net,
                _ => {}
            }
            rows.push(TrialBalanceRow {
                code: acc.code,
                name: acc.name,
                account_class: acc.account_class,
                vat_code: acc.vat_code,
                sru_code: acc.sru_code,
                opening_minor: ob,
                period_debit_minor: deb,
                period_credit_minor: cred,
                period_net_minor: period_net,
                closing_minor: closing,
            });
        }

        let box49 = (box10 + box11 + box12) - box48;
        let net_result = total_revenue - total_expenses;

        Ok(FinancialReport {
            book_id: book.id,
            book_name: book.name,
            currency: book.currency,
            fiscal_year_id: fy.id,
            fiscal_year_label: fy.label,
            include_drafts,
            total_assets_minor: total_assets,
            total_liabilities_minor: total_liabilities,
            total_equity_minor: total_equity,
            total_revenue_minor: total_revenue,
            total_expenses_minor: total_expenses,
            net_result_minor: net_result,
            rows,
            vat: VatReportSkv4700 {
                book_id: book_id.to_string(),
                from_date: fy.start_date,
                to_date: fy.end_date,
                box05_sales_se_minor: box05,
                box10_vat_out_25_minor: box10,
                box11_vat_out_12_minor: box11,
                box12_vat_out_6_minor: box12,
                box48_vat_in_minor: box48,
                box49_vat_to_pay_minor: box49,
            },
        })
    }

    // ---- SIE 4E Export & SIE 4I Import ----

    pub fn fin_build_sie_document(
        &self,
        actor: &Actor,
        book_id: &str,
        fiscal_year_id: Option<&str>,
        include_drafts: bool,
    ) -> Result<SieDocument> {
        let book = self.fin_assert_book_access(actor, book_id)?;
        let report = self.fin_report(actor, book_id, fiscal_year_id, include_drafts)?;
        let fy = self
            .fin_list_fiscal_years(actor, book_id)?
            .into_iter()
            .find(|f| f.id == report.fiscal_year_id)
            .ok_or_else(|| anyhow!("fiscal year missing"))?;

        let all_accounts = self.fin_list_accounts(actor, book_id)?;
        let active_codes: HashSet<&str> = report.rows.iter().map(|r| r.code.as_str()).collect();
        let accounts: Vec<SieAccount> = all_accounts
            .into_iter()
            .filter(|a| active_codes.contains(a.code.as_str()))
            .map(|a| SieAccount {
                code: a.code,
                name: a.name,
                sru_code: a.sru_code,
            })
            .collect();

        let mut opening_balances = Vec::new();
        let mut closing_balances = Vec::new();
        let mut result_balances = Vec::new();
        for r in &report.rows {
            let is_bs = matches!(r.account_class.as_str(), "asset" | "liability" | "equity");
            if is_bs {
                if r.opening_minor != 0 {
                    opening_balances.push(SieBalance {
                        year_index: 0,
                        account_code: r.code.clone(),
                        amount_minor: r.opening_minor,
                    });
                }
                if r.closing_minor != 0 {
                    closing_balances.push(SieBalance {
                        year_index: 0,
                        account_code: r.code.clone(),
                        amount_minor: r.closing_minor,
                    });
                }
            } else if r.period_net_minor != 0 {
                result_balances.push(SieBalance {
                    year_index: 0,
                    account_code: r.code.clone(),
                    amount_minor: r.period_net_minor,
                });
            }
        }

        let status_filter = if include_drafts { None } else { Some("posted") };
        let mut vouchers =
            self.fin_list_vouchers(actor, book_id, Some(&fy.id), status_filter, 2000)?;
        vouchers.sort_by_key(|v| (v.series.clone(), v.voucher_number.unwrap_or(0), v.voucher_date.clone()));

        let mut draft_seq = 1i64;
        let sie_vouchers: Vec<SieVoucher> = vouchers
            .into_iter()
            .map(|v| {
                let num = v.voucher_number.unwrap_or_else(|| {
                    let n = draft_seq;
                    draft_seq += 1;
                    n
                });
                let transactions = v
                    .lines
                    .into_iter()
                    .map(|l| SieTrans {
                        account_code: l.account_code,
                        amount_minor: l.debit_minor - l.credit_minor,
                        trans_date: Some(v.voucher_date.clone()),
                        text: l.memo,
                    })
                    .collect();
                SieVoucher {
                    series: v.series,
                    number: num,
                    date: v.voucher_date,
                    text: v.description,
                    reg_date: v.posted_at.and_then(|s| s.get(0..10).map(String::from)),
                    transactions,
                }
            })
            .collect();

        Ok(SieDocument {
            company_name: book.name,
            org_number: book.org_number,
            currency: book.currency,
            chart_type: book.chart_standard,
            fy_start: fy.start_date,
            fy_end: fy.end_date,
            accounts,
            opening_balances,
            closing_balances,
            result_balances,
            vouchers: sie_vouchers,
        })
    }

    pub fn fin_export_sie4e_pc8(
        &self,
        actor: &Actor,
        book_id: &str,
        fiscal_year_id: Option<&str>,
        include_drafts: bool,
    ) -> Result<Vec<u8>> {
        let doc = self.fin_build_sie_document(actor, book_id, fiscal_year_id, include_drafts)?;
        Ok(render_sie4e_pc8(&doc))
    }

    pub fn fin_export_sie4e_utf8(
        &self,
        actor: &Actor,
        book_id: &str,
        fiscal_year_id: Option<&str>,
        include_drafts: bool,
    ) -> Result<String> {
        let doc = self.fin_build_sie_document(actor, book_id, fiscal_year_id, include_drafts)?;
        Ok(render_sie4e_utf8(&doc))
    }

    pub fn fin_import_sie4(
        &self,
        actor: &Actor,
        book_id: &str,
        raw_bytes: &[u8],
        auto_post: bool,
    ) -> Result<SieImportResult> {
        let book = self.fin_assert_book_access(actor, book_id)?;
        let doc = parse_sie4(raw_bytes)?;

        let fy_start = if doc.fy_start.is_empty() {
            format!("{}-01-01", Utc::now().year())
        } else {
            doc.fy_start.clone()
        };
        let fy_end = if doc.fy_end.is_empty() {
            format!("{}-12-31", Utc::now().year())
        } else {
            doc.fy_end.clone()
        };
        let label = fy_start.get(0..4).unwrap_or("2025").to_string();
        let fy = self.fin_create_fiscal_year(
            actor,
            NewFinFiscalYear {
                id: None,
                book_id: book_id.to_string(),
                year_index: 0,
                label,
                start_date: fy_start,
                end_date: fy_end,
            },
        )?;

        let mut accounts_upserted = 0usize;
        for acc in &doc.accounts {
            self.fin_upsert_account(
                actor,
                NewFinAccount {
                    book_id: book_id.to_string(),
                    code: acc.code.clone(),
                    name: acc.name.clone(),
                    account_class: infer_account_class(&acc.code, &book.chart_standard).to_string(),
                    vat_code: String::new(),
                    sru_code: acc.sru_code.clone(),
                    tags: Vec::new(),
                },
            )?;
            accounts_upserted += 1;
        }

        let mut opening_balances_set = 0usize;
        for ib in &doc.opening_balances {
            self.fin_set_opening_balance(actor, &fy.id, &ib.account_code, ib.amount_minor)?;
            opening_balances_set += 1;
        }

        let mut vouchers_imported = 0usize;
        for sv in &doc.vouchers {
            if sv.transactions.len() < 2 {
                continue;
            }
            let lines: Vec<NewFinVoucherLine> = sv
                .transactions
                .iter()
                .filter(|t| t.amount_minor != 0)
                .map(|t| NewFinVoucherLine {
                    account_code: t.account_code.clone(),
                    debit_minor: if t.amount_minor > 0 { t.amount_minor } else { 0 },
                    credit_minor: if t.amount_minor < 0 { -t.amount_minor } else { 0 },
                    memo: t.text.clone(),
                    ..Default::default()
                })
                .collect();
            if lines.len() < 2 {
                continue;
            }
            // Ensure any referenced account exists
            for l in &lines {
                let exists: i64 = self.conn.query_row(
                    "SELECT COUNT(*) FROM fin_accounts WHERE book_id = ?1 AND code = ?2",
                    params![book_id, l.account_code],
                    |r| r.get(0),
                )?;
                if exists == 0 {
                    self.fin_upsert_account(
                        actor,
                        NewFinAccount {
                            book_id: book_id.to_string(),
                            code: l.account_code.clone(),
                            name: format!("Konto {}", l.account_code),
                            account_class: infer_account_class(&l.account_code, &book.chart_standard)
                                .to_string(),
                            vat_code: String::new(),
                            sru_code: String::new(),
                            tags: Vec::new(),
                        },
                    )?;
                }
            }
            self.fin_create_voucher(
                actor,
                NewFinVoucher {
                    book_id: book_id.to_string(),
                    fiscal_year_id: Some(fy.id.clone()),
                    series: sv.series.clone(),
                    voucher_date: sv.date.clone(),
                    description: sv.text.clone(),
                    auto_post,
                    lines,
                    ..Default::default()
                },
            )?;
            vouchers_imported += 1;
        }

        Ok(SieImportResult {
            accounts_upserted,
            opening_balances_set,
            vouchers_imported,
        })
    }
}
