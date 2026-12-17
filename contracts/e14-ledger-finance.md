# E14 — Koherent Ledger & Finance (Multi-Entity Accounting, SIE 4, Household Budget & Consulting Billing)

**Status:** Implementing  
**Owner:** Pierre-Emil Chantereau (`pierre-emil`)  
**Database:** Additive tables inside `koherent.db` (SQLite WAL), strict `org_id` tenant fencing

---

## 1. Purpose & Scope

Unify four financial workflows in one local-first, AI-native, audit-safe engine inside Koherent:

1. **Household & Personal Economy (`famille`, `pierre-emil`, `solveig`)** — bank transactions, itemized grocery & store receipts (rolling `25→24` monthly budget cycle, 12 000 kr target), fixed household contracts, cashflow overview.
2. **Consulting Time & Cool Company Billing (`koherent`, `publix`, `digiplant`, `embrace-safety`)** — billable time entries linked to `projects`, `cases`, `contracts`, and E13 `crm_deals` → Cool Company invoices (`NXXXXXX`) → frame burn tracking → net payout to personal account.
3. **Swedish AB Bookkeeping (`koherent` / Koherent Affärsutveckling AB `559290-3784`, and future `publierai`)** — full double-entry bookkeeping on **BAS 2026**, BFL-compliant immutability (sequential voucher numbers, no delete/edit on posted vouchers, reversal vouchers, period locks, BLAKE3 document hashes), **SKV 4700** VAT report, P&L, Balance Sheet, and **SIE 4E/4I** export & import.
4. **International Entity Prep (`merlinstruction` Inc, Delaware C-Corp)** — multi-currency (`USD`/`EUR`) double-entry book with US GAAP / IRS chart of accounts, shared with Solveig via `org_id = 'merlinstruction'`.

---

## 2. Hard Invariants

1. **Integer minor units only (`i64`)** — all monetary amounts stored in ören/cents (1 SEK = `100`). Zero floating-point arithmetic in accounting balances.
2. **Double-entry balance** — every posted voucher MUST satisfy `SUM(debit_minor) == SUM(credit_minor)` and `SUM(debit_minor) > 0` with at least 2 lines.
3. **BFL Immutability** — SQLite triggers (`BEFORE UPDATE`, `BEFORE DELETE` on `fin_vouchers` and `fin_voucher_lines`) enforce that once `status = 'posted'`, financial fields and lines cannot be mutated or deleted. Corrections MUST be booked via a reversal voucher (`reverses_voucher_id`).
4. **Sequential voucher numbering** — `voucher_number` is assigned monotonically (`1, 2, 3...`) per `(book_id, fiscal_year_id, series)` at posting time, never while in `draft`.
5. **Period lock** — no voucher may be posted into a `locked` fiscal year.
6. **Tenant fencing** — every finance read/write enforces `visible_org_set(actor)` via `fin_books.org_id` (Solveig sees `famille`, `solveig`, `merlinstruction`, `maietik`; Pierre-Emil sees his private + shared orgs; neither crosses boundaries).
7. **Idempotent bank ingestion** — `fin_bank_transactions.dedup_hash` (BLAKE3) guarantees re-importing overlapping SEB CSV/PDF statements never duplicates rows.
8. **Zero vendor lock-in** — any Swedish book exports valid **SIE 4E** (`PC8`/CP437, CRLF, `#KONTO`, `#SRU`, `#IB`, `#UB`, `#RES`, `#VER`, `#TRANS`) directly importable into Fortnox, Bokio, Accounted, or auditor software.

---

## 3. Data Model (9 Additive Tables)

- `fin_books` — entity/book metadata, chart standard (`bas2026 | us_gaap | household | consulting`), currency, `budget_cycle_day`, `monthly_budget_minor`.
- `fin_fiscal_years` — fiscal year ranges, `year_index` (0, -1), `open | locked`.
- `fin_accounts` — chart of accounts per book (`code`, `name`, `account_class`, `vat_code`, `sru_code`).
- `fin_opening_balances` — opening balance (`IB`) per `(fiscal_year_id, account_code)`.
- `fin_vouchers` — journal headers (`draft | posted`, series, sequential `voucher_number`, BFL triggers, `reverses_voucher_id`, `document_id`, `project_id`, `case_id`).
- `fin_voucher_lines` — debit/credit postings in minor units.
- `fin_bank_accounts` & `fin_bank_transactions` — imported bank accounts & raw transaction feed with reconciliation status (`unmatched | draft_matched | reconciled | ignored`).
- `fin_receipt_items` — itemized store receipt lines (`store`, `budget_period`, `category`, `product`, `amount_minor`, `is_discount`, `is_grocery_budget`).
- `fin_invoices` & `fin_time_entries` — outgoing/incoming invoices (Cool Company, direct, supplier) and billable time logs linked to `projects`, `cases`, `contracts`, and `crm_deals`.

---

## 4. Surfaces

- **Core:** `src/finance.rs` + `src/sie.rs` hooked into `Database::init_finance()` in `src/db.rs`.
- **REST API:** `/api/v1/finance/...` (books, accounts, fiscal years, vouchers, post/reverse, bank accounts & tx import/reconcile, receipts & 25→24 budget report, time entries, invoices, trial balance / P&L / balance sheet, VAT SKV 4700, SIE 4E export & SIE 4I import).
- **CLI:** `koherent fin book|account|voucher|bank|receipt|time|invoice|report|sie ...` (local & remote via `KOHERENT_URL`).
- **MCP:** 8 tools for Hermes agents (`koherent_fin_books`, `koherent_fin_vouchers`, `koherent_fin_draft_voucher`, `koherent_fin_bank_tx`, `koherent_fin_log_time`, `koherent_fin_invoices`, `koherent_fin_report`, `koherent_fin_household_budget`).
- **Web UI:** New **`Ekonomi & Bokföring`** tab in `src/webapp.rs` with book switcher, KPI summary cards, sub-views (Översikt & Rapporter, Verifikat & Godkännande, Bankavstämning, Tid & Cool Company, Familjens Mat & Budget, SIE 4 Export).
