use crate::db::Database;
use crate::models::{Actor, Case, Document, Task};
use crate::queue::Lane;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "job_kind", rename_all = "snake_case")]
pub enum AgentJob {
    Case {
        case: Case,
        tasks: Vec<Task>,
        documents: Vec<Document>,
    },
    OodaTask {
        task: Task,
        document: Option<Document>,
    },
}

impl Database {
    /// Atomically finds and claims the highest-priority open Case (or open OODA document task)
    /// assigned to `actor` (e.g. `hermes`). Returns `Ok(None)` when the queue is empty.
    pub fn claim_next_agent_job(
        &self,
        actor: &Actor,
        session_id: &str,
    ) -> Result<Option<AgentJob>> {
        self.claim_next_agent_job_in_lane(actor, session_id, None)
    }

    /// E9a: like [`Self::claim_next_agent_job`] but follows the priority queue. Only `redo`
    /// cases are claimable, in queue order (lane `arbete` then `liv`, or just `lane`).
    pub fn claim_next_agent_job_in_lane(
        &self,
        actor: &Actor,
        session_id: &str,
        lane: Option<Lane>,
    ) -> Result<Option<AgentJob>> {
        for case_id in self.claimable_case_ids(actor, lane)? {
            let candidate = self.get_case(actor, &case_id)?;
            if candidate.lock_session.is_some()
                && candidate.lock_session.as_deref() != Some(session_id)
            {
                continue;
            }
            if let Ok((claimed, _)) = self.claim_case(actor, &candidate.id, session_id) {
                let tasks = self.list_tasks_for_case(actor, &claimed.id)?;
                let all_docs = self.list_documents(claimed.project_id.as_deref())?;
                let documents = all_docs
                    .into_iter()
                    .filter(|d| {
                        d.case_id.as_deref() == Some(claimed.id.as_str())
                            || (claimed.project_id.is_some() && d.project_id == claimed.project_id)
                    })
                    .collect();
                return Ok(Some(AgentJob::Case {
                    case: claimed,
                    tasks,
                    documents,
                }));
            }
        }

        // Next check open OODA document tasks assigned to this agent.
        let ooda_tasks = self.list_open_ooda_tasks()?;
        if let Some(task) = ooda_tasks.into_iter().find(|t| t.assignee_id == actor.id) {
            let document = match task.ooda_doc_id.as_deref() {
                Some(doc_id) => self.get_document(doc_id).ok(),
                None => None,
            };
            return Ok(Some(AgentJob::OodaTask { task, document }));
        }

        Ok(None)
    }
}

/// Pure JSON-RPC 2.0 MCP request handler (used by both `koherent mcp` stdio loop and integration tests).
/// Returns `None` for JSON-RPC notifications (requests without `"id"`).
pub fn handle_mcp_request(
    db: &Database,
    actor: &Actor,
    req: &serde_json::Value,
) -> Option<serde_json::Value> {
    let method = req.get("method").and_then(|m| m.as_str()).unwrap_or("");
    let id = req.get("id").cloned();

    // JSON-RPC notifications have no `id` and expect no response.
    id.as_ref()?;
    let id_val = id.unwrap();

    let params = req
        .get("params")
        .cloned()
        .unwrap_or_else(|| serde_json::json!({}));

    match method {
        "initialize" => Some(jsonrpc_ok(
            id_val,
            serde_json::json!({
                "protocolVersion": "2024-11-05",
                "capabilities": {
                    "tools": {}
                },
                "serverInfo": {
                    "name": "koherent",
                    "version": env!("CARGO_PKG_VERSION")
                }
            }),
        )),
        "ping" => Some(jsonrpc_ok(id_val, serde_json::json!({}))),
        "tools/list" => Some(jsonrpc_ok(
            id_val,
            serde_json::json!({
                "tools": [
                    {
                        "name": "koherent_summary",
                        "description": "Get active Now focus, open human gates, running agent jobs, and OODA document freshness counts.",
                        "inputSchema": { "type": "object", "properties": {} }
                    },
                    {
                        "name": "koherent_next_agent_job",
                        "description": "Atomically claim the highest-priority queued case or OODA document task assigned to this agent.",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "session_id": { "type": "string", "description": "Unique agent session identifier for lock ownership" }
                            },
                            "required": ["session_id"]
                        }
                    },
                    {
                        "name": "koherent_open_gate",
                        "description": "Pause a case at a human decision gate (blocked_on_human), alerting the Omarchy Bar and work.koherent.se.",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "case_id": { "type": "string" },
                                "prompt": { "type": "string", "description": "Concrete question or approval needed from the human" },
                                "target_human": { "type": "string", "description": "Optional target human actor (pierre-emil or solveig)" }
                            },
                            "required": ["case_id", "prompt"]
                        }
                    },
                    {
                        "name": "koherent_complete_job",
                        "description": "Verify an updated OODA document (BLAKE3) and/or close a completed case with an audit outcome.",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "case_id": { "type": "string" },
                                "doc_id": { "type": "string" },
                                "outcome": { "type": "string" }
                            }
                        }
                    },
                    {
                        "name": "koherent_ooda_scan",
                        "description": "Scan all registered project documents for missing files or upstream BLAKE3 drift and generate OODA tasks.",
                        "inputSchema": { "type": "object", "properties": {} }
                    },
                    {
                        "name": "koherent_notify",
                        "description": "Send a multi-device notification to Pierre-Emil and/or Solveig across Omarchy desktops (supporting --sticky and clickable action buttons) and GrapheneOS Pixel 11s.",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "recipient": { "type": "string", "description": "pierre-emil, solveig, or both", "default": "pierre-emil" },
                                "urgency": { "type": "string", "enum": ["low", "normal", "critical"], "default": "normal" },
                                "title": { "type": "string" },
                                "body": { "type": "string" },
                                "glyph": { "type": "string", "description": "Optional Nerd Font icon glyph" },
                                "sticky": { "type": "boolean", "description": "Stay on Omarchy desktop until clicked/dismissed" },
                                "case_id": { "type": "string" },
                                "action_kind": { "type": "string", "enum": ["approve_gate", "focus_case", "open_panel"] },
                                "replace_key": { "type": "string", "description": "Optional dedup key to update a live progress toast in place" }
                            },
                            "required": ["title"]
                        }
                    },
                    {
                        "name": "koherent_search",
                        "description": "Full-text search (FTS5) over the vault records: books/chapters, briefings, journal entries and planning texts (cases, pillars, goals, projects, contracts). Only records the actor may see are searched, with BM25-ranked snippets.",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "query": { "type": "string", "description": "Plain words (quoted, AND-ed; trailing * makes a prefix) or raw FTS5 syntax with raw=true" },
                                "kinds": { "type": "array", "items": { "type": "string" }, "description": "Restrict to: book/chapter, briefing, journal, planning, case, pillar, goal, project, contract. Empty = all" },
                                "limit": { "type": "integer", "default": 10 },
                                "raw": { "type": "boolean", "default": false, "description": "Treat query as raw FTS5 syntax" }
                            },
                            "required": ["query"]
                        }
                    },
                    {
                        "name": "koherent_book_show",
                        "description": "Show a library book (chapter index) or one chapter's full text. Reads the database, not the vault files.",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "book": { "type": "string", "description": "Book id, or a word matching exactly one book (id/title/author)" },
                                "chapter": { "type": "string", "description": "Optional: chapter stem (chapter-03), number, or full id" },
                                "version": { "type": "integer", "description": "Optional past version of the chapter text" }
                            },
                            "required": ["book"]
                        }
                    },
                    {
                        "name": "koherent_map",
                        "description": "Context map for a Hermes kanban card: pillar → goal → contract → project → case → card, the done-when, material, neighbours and the tenant fence (fail closed). Returns the same markdown as `koherent map <task>`. Start every card with it.",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "task": { "type": "string", "description": "Kanban card id, e.g. $HERMES_KANBAN_TASK" },
                                "full": { "type": "boolean", "description": "Lift the 45-line budget (never the fence)" },
                                "tenant": { "type": "string", "description": "Debug override of the card's tenant; leave unset" },
                                "json": { "type": "boolean", "description": "Return the JSON form instead of markdown" }
                            },
                            "required": ["task"]
                        }
                    },
                    {
                        "name": "koherent_record_get",
                        "description": "Get one vault record's text (current or a past version; versions replace Syncthing's versioning). Kinds: chapter, briefing, journal, case, pillar, goal, project, contract.",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "kind": { "type": "string" },
                                "id": { "type": "string" },
                                "version": { "type": "integer" }
                            },
                            "required": ["kind", "id"]
                        }
                    },
                    {
                        "name": "koherent_record_list",
                        "description": "List briefings or journal entries (newest first), visibility-filtered for the actor.",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "kind": { "type": "string", "enum": ["briefing", "journal"] },
                                "owner": { "type": "string" },
                                "limit": { "type": "integer", "default": 20 }
                            },
                            "required": ["kind"]
                        }
                    },
                    {
                        "name": "koherent_record_history",
                        "description": "Version history of a record: current version first, then superseded versions, then diverged vault snapshots.",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "kind": { "type": "string" },
                                "id": { "type": "string" }
                            },
                            "required": ["kind", "id"]
                        }
                    },
                    {
                        "name": "koherent_crm_pipelines",
                        "description": "List AI-native sales CRM pipelines visible to this actor (optionally filtered by org_id).",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "org_id": { "type": "string" }
                            }
                        }
                    },
                    {
                        "name": "koherent_crm_board",
                        "description": "Get full Kanban board (stages + deals + active cases + artifacts) for a CRM pipeline.",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "pipeline_id": { "type": "string" }
                            },
                            "required": ["pipeline_id"]
                        }
                    },
                    {
                        "name": "koherent_crm_accounts",
                        "description": "Search/filter target orgs in the CRM Universe by org_id, segment, country, tier (A/B/C), tag (comma-separated), or query.",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "org_id": { "type": "string" },
                                "segment": { "type": "string" },
                                "country": { "type": "string" },
                                "tier": { "type": "string" },
                                "tag": { "type": "string" },
                                "q": { "type": "string" },
                                "limit": { "type": "integer", "default": 50 }
                            }
                        }
                    },
                    {
                        "name": "koherent_crm_batch_create_deals",
                        "description": "Mass-create deals in a pipeline from a Universe filter or explicit account_ids (idempotent).",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "pipeline_id": { "type": "string" },
                                "stage_id": { "type": "string" },
                                "org_id": { "type": "string" },
                                "segment": { "type": "string" },
                                "country": { "type": "string" },
                                "tier": { "type": "string" },
                                "limit": { "type": "integer" }
                            },
                            "required": ["pipeline_id"]
                        }
                    },
                    {
                        "name": "koherent_crm_deal_move",
                        "description": "Move a CRM deal to another stage (by stage_id, slug, or 1-based position). Optionally dispatches a linked Koherent case.",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "deal_id": { "type": "string" },
                                "stage": { "type": "string" },
                                "dispatch": { "type": "boolean" },
                                "note": { "type": "string" }
                            },
                            "required": ["deal_id", "stage"]
                        }
                    },
                    {
                        "name": "koherent_crm_deal_attach",
                        "description": "Attach a generated artifact (research brief, gift PDF, email draft, demo URL) to a CRM deal.",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "deal_id": { "type": "string" },
                                "kind": { "type": "string" },
                                "title": { "type": "string" },
                                "path": { "type": "string" }
                            },
                            "required": ["deal_id", "kind", "title", "path"]
                        }
                    },
                    {
                        "name": "koherent_fin_books",
                        "description": "List accounting & finance books visible to the actor (household, AB, consulting, Delaware Inc, Publierai).",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "org_id": { "type": "string" }
                            }
                        }
                    },
                    {
                        "name": "koherent_fin_vouchers",
                        "description": "List journal vouchers (verifikat) for a finance book.",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "book_id": { "type": "string" },
                                "status": { "type": "string", "enum": ["draft", "posted"] },
                                "limit": { "type": "integer" }
                            },
                            "required": ["book_id"]
                        }
                    },
                    {
                        "name": "koherent_fin_create_voucher",
                        "description": "Create a double-entry voucher (draft by default for human approval; sums of debit_minor and credit_minor in minor units/ören must match to post).",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "book_id": { "type": "string" },
                                "voucher_date": { "type": "string" },
                                "description": { "type": "string" },
                                "counterparty": { "type": "string" },
                                "series": { "type": "string" },
                                "auto_post": { "type": "boolean" },
                                "lines": {
                                    "type": "array",
                                    "items": {
                                        "type": "object",
                                        "properties": {
                                            "account_code": { "type": "string" },
                                            "debit_minor": { "type": "integer" },
                                            "credit_minor": { "type": "integer" },
                                            "memo": { "type": "string" }
                                        },
                                        "required": ["account_code"]
                                    }
                                }
                            },
                            "required": ["book_id", "voucher_date", "description", "lines"]
                        }
                    },
                    {
                        "name": "koherent_fin_bank_tx",
                        "description": "List bank transactions for a finance book (filterable by status: unmatched, draft_matched, reconciled).",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "book_id": { "type": "string" },
                                "status": { "type": "string" },
                                "limit": { "type": "integer" }
                            },
                            "required": ["book_id"]
                        }
                    },
                    {
                        "name": "koherent_fin_log_time",
                        "description": "Log billable consulting hours linked to a project, case, contract, or CRM deal.",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "book_id": { "type": "string" },
                                "org_id": { "type": "string" },
                                "project_id": { "type": "string" },
                                "case_id": { "type": "string" },
                                "contract_id": { "type": "string" },
                                "work_date": { "type": "string" },
                                "hours": { "type": "number" },
                                "hourly_rate_minor": { "type": "integer" },
                                "description": { "type": "string" }
                            },
                            "required": ["book_id", "work_date", "hours", "description"]
                        }
                    },
                    {
                        "name": "koherent_fin_invoices",
                        "description": "List invoices (Cool Company outgoing or incoming supplier bills) and consulting unbilled summary for a book.",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "book_id": { "type": "string" },
                                "direction": { "type": "string", "enum": ["outgoing", "incoming"] },
                                "status": { "type": "string" }
                            },
                            "required": ["book_id"]
                        }
                    },
                    {
                        "name": "koherent_fin_report",
                        "description": "Generate Trial Balance, P&L, Balance Sheet, and SKV 4700 VAT report for a book.",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "book_id": { "type": "string" },
                                "fiscal_year_id": { "type": "string" },
                                "include_drafts": { "type": "boolean" }
                            },
                            "required": ["book_id"]
                        }
                    },
                    {
                        "name": "koherent_fin_household_budget",
                        "description": "Get family rolling 25->24 grocery & household budget summary by period, store, and category.",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "book_id": { "type": "string" }
                            },
                            "required": ["book_id"]
                        }
                    },
                    {
                        "name": "koherent_crm_upsert_contact",
                        "description": "Create or update a CRM contact (with KONTAKT_SPEC quality & source_url) and optionally link it to a deal with a buying role.",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "org_id": { "type": "string" },
                                "account_id": { "type": "string" },
                                "name": { "type": "string" },
                                "role": { "type": "string" },
                                "email": { "type": "string" },
                                "phone": { "type": "string" },
                                "linkedin_url": { "type": "string" },
                                "contact_quality": { "type": "string" },
                                "source_url": { "type": "string" },
                                "deal_id": { "type": "string" },
                                "deal_role": { "type": "string" },
                                "is_primary": { "type": "boolean" }
                            },
                            "required": ["org_id", "name"]
                        }
                    },
                    {
                        "name": "koherent_crm_account_tag",
                        "description": "Add or remove tags on a CRM account (e.g. har-kontakt, tier-a, aeo-audit-klar).",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "account_id": { "type": "string" },
                                "add": { "type": "array", "items": { "type": "string" } },
                                "remove": { "type": "array", "items": { "type": "string" } }
                            },
                            "required": ["account_id"]
                        }
                    },
                    {
                        "name": "koherent_crm_log_interaction",
                        "description": "Log an interaction (research, email_draft, email_sent, email_reply, call, meeting, note) on a CRM deal/account.",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "deal_id": { "type": "string" },
                                "account_id": { "type": "string" },
                                "contact_id": { "type": "string" },
                                "kind": { "type": "string" },
                                "summary": { "type": "string" },
                                "detail_md": { "type": "string" },
                                "artifact_path": { "type": "string" }
                            },
                            "required": ["kind", "summary"]
                        }
                    },
                    {
                        "name": "koherent_fin_add_receipts",
                        "description": "Insert itemized store receipt lines into a household book (auto-computes rolling 25->24 budget period).",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "book_id": { "type": "string" },
                                "items": {
                                    "type": "array",
                                    "items": {
                                        "type": "object",
                                        "properties": {
                                            "receipt_date": { "type": "string" },
                                            "store": { "type": "string" },
                                            "category": { "type": "string" },
                                            "product": { "type": "string" },
                                            "amount_minor": { "type": "integer" },
                                            "is_discount": { "type": "boolean" },
                                            "is_grocery_budget": { "type": "boolean" }
                                        },
                                        "required": ["receipt_date", "store", "category", "product", "amount_minor"]
                                    }
                                }
                            },
                            "required": ["book_id", "items"]
                        }
                    },
                    {
                        "name": "koherent_fin_reconcile_bank_tx",
                        "description": "Prepare a draft double-entry voucher from an unmatched bank transaction (keep auto_post=false for human BFL approval).",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "tx_id": { "type": "string" },
                                "contra_account_code": { "type": "string" },
                                "vat_account_code": { "type": "string" },
                                "vat_minor": { "type": "integer" },
                                "description": { "type": "string" },
                                "auto_post": { "type": "boolean" }
                            },
                            "required": ["tx_id", "contra_account_code"]
                        }
                    }
                ]
            }),
        )),
        "tools/call" => {
            let tool_name = params.get("name").and_then(|n| n.as_str()).unwrap_or("");
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| serde_json::json!({}));

            match dispatch_tool_call(db, actor, tool_name, &args) {
                Ok(val) => {
                    // `koherent_map` answers in markdown; everything else is pretty JSON.
                    let text = match &val {
                        serde_json::Value::String(s) => s.clone(),
                        other => serde_json::to_string_pretty(other).unwrap_or_default(),
                    };
                    Some(jsonrpc_ok(
                        id_val,
                        serde_json::json!({
                            "content": [{
                                "type": "text",
                                "text": text
                            }],
                            "isError": false
                        }),
                    ))
                }
                Err(err) => Some(jsonrpc_ok(
                    id_val,
                    serde_json::json!({
                        "content": [{
                            "type": "text",
                            "text": format!("error: {err}")
                        }],
                        "isError": true
                    }),
                )),
            }
        }
        other => Some(serde_json::json!({
            "jsonrpc": "2.0",
            "id": id_val,
            "error": {
                "code": -32601,
                "message": format!("method not found: {other}")
            }
        })),
    }
}

fn dispatch_tool_call(
    db: &Database,
    actor: &Actor,
    tool_name: &str,
    args: &serde_json::Value,
) -> Result<serde_json::Value> {
    match tool_name {
        "koherent_summary" => {
            let s = db.build_summary(actor)?;
            Ok(serde_json::to_value(s)?)
        }
        "koherent_next_agent_job" => {
            let session_id = args
                .get("session_id")
                .and_then(|s| s.as_str())
                .unwrap_or("mcp-agent");
            let job = db.claim_next_agent_job(actor, session_id)?;
            Ok(serde_json::json!({ "job": job }))
        }
        "koherent_open_gate" => {
            let case_id = args
                .get("case_id")
                .and_then(|s| s.as_str())
                .ok_or_else(|| anyhow::anyhow!("missing case_id"))?;
            let prompt = args
                .get("prompt")
                .and_then(|s| s.as_str())
                .ok_or_else(|| anyhow::anyhow!("missing prompt"))?;
            let target_human = args.get("target_human").and_then(|s| s.as_str());
            let (case, _) = db.open_human_gate(actor, case_id, prompt, target_human)?;
            Ok(serde_json::to_value(case)?)
        }
        "koherent_complete_job" => {
            let mut result = serde_json::Map::new();
            if let Some(doc_id) = args.get("doc_id").and_then(|s| s.as_str()) {
                let (doc, _) = db.verify_document(actor, doc_id)?;
                result.insert("verified_document".to_string(), serde_json::to_value(doc)?);
            }
            if let Some(case_id) = args.get("case_id").and_then(|s| s.as_str()) {
                let outcome = args
                    .get("outcome")
                    .and_then(|s| s.as_str())
                    .unwrap_or("Completed by MCP agent");
                let (case, _) = db.close_case(actor, case_id, outcome)?;
                result.insert("closed_case".to_string(), serde_json::to_value(case)?);
            }
            Ok(serde_json::Value::Object(result))
        }
        "koherent_ooda_scan" => {
            let (report, _) = db.scan_documents(actor)?;
            Ok(serde_json::to_value(report)?)
        }
        "koherent_notify" => {
            let title = args
                .get("title")
                .and_then(|s| s.as_str())
                .ok_or_else(|| anyhow::anyhow!("missing title"))?
                .to_string();
            let recipient_id = args
                .get("recipient")
                .and_then(|s| s.as_str())
                .unwrap_or("pierre-emil")
                .to_string();
            let urgency = args
                .get("urgency")
                .and_then(|s| s.as_str())
                .unwrap_or("normal")
                .to_string();
            let body = args
                .get("body")
                .and_then(|s| s.as_str())
                .unwrap_or("")
                .to_string();
            let glyph = args
                .get("glyph")
                .and_then(|s| s.as_str())
                .map(str::to_string);
            let sticky = args
                .get("sticky")
                .and_then(|b| b.as_bool())
                .unwrap_or(false);
            let case_id = args
                .get("case_id")
                .and_then(|s| s.as_str())
                .map(str::to_string);
            let action_kind = args
                .get("action_kind")
                .and_then(|s| s.as_str())
                .map(str::to_string);
            let replace_key = args
                .get("replace_key")
                .and_then(|s| s.as_str())
                .map(str::to_string);

            let (notif, _) = db.send_notification(
                actor,
                crate::models::NewNotification {
                    recipient_id,
                    urgency,
                    title,
                    body,
                    glyph,
                    sticky,
                    case_id,
                    action_kind,
                    replace_key,
                },
            )?;
            Ok(serde_json::to_value(notif)?)
        }
        "koherent_search" => {
            let query = args
                .get("query")
                .and_then(|s| s.as_str())
                .ok_or_else(|| anyhow::anyhow!("missing query"))?;
            let kinds: Vec<String> = args
                .get("kinds")
                .and_then(|k| k.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            let limit = args
                .get("limit")
                .and_then(|l| l.as_u64())
                .unwrap_or(10)
                .clamp(1, 100) as usize;
            let raw = args.get("raw").and_then(|b| b.as_bool()).unwrap_or(false);
            let hits = db.search_records(actor, query, &kinds, limit, raw)?;
            Ok(serde_json::json!({ "hits": hits }))
        }
        "koherent_book_show" => {
            let book = args
                .get("book")
                .and_then(|s| s.as_str())
                .ok_or_else(|| anyhow::anyhow!("missing book"))?;
            let chapter = args.get("chapter").and_then(|s| s.as_str());
            let version = args.get("version").and_then(|v| v.as_i64());
            match chapter {
                None => {
                    let d = db.get_book(actor, book)?;
                    Ok(serde_json::to_value(d)?)
                }
                Some(ch) => {
                    let rec = db.get_chapter(actor, book, ch, version)?;
                    Ok(serde_json::to_value(rec)?)
                }
            }
        }
        "koherent_record_get" => {
            let kind = args
                .get("kind")
                .and_then(|s| s.as_str())
                .ok_or_else(|| anyhow::anyhow!("missing kind"))?;
            let id = args
                .get("id")
                .and_then(|s| s.as_str())
                .ok_or_else(|| anyhow::anyhow!("missing id"))?;
            let version = args.get("version").and_then(|v| v.as_i64());
            let rec = db.get_record(actor, kind, id, version)?;
            Ok(serde_json::to_value(rec)?)
        }
        "koherent_record_list" => {
            let kind = args
                .get("kind")
                .and_then(|s| s.as_str())
                .ok_or_else(|| anyhow::anyhow!("missing kind"))?;
            let owner = args.get("owner").and_then(|s| s.as_str());
            let limit = args
                .get("limit")
                .and_then(|l| l.as_u64())
                .unwrap_or(20)
                .clamp(1, 200) as usize;
            let list = db.list_records(actor, kind, owner, limit)?;
            Ok(serde_json::json!({ "records": list }))
        }
        "koherent_record_history" => {
            let kind = args
                .get("kind")
                .and_then(|s| s.as_str())
                .ok_or_else(|| anyhow::anyhow!("missing kind"))?;
            let id = args
                .get("id")
                .and_then(|s| s.as_str())
                .ok_or_else(|| anyhow::anyhow!("missing id"))?;
            let history = db.record_history(actor, kind, id)?;
            Ok(serde_json::json!({ "history": history }))
        }
        "koherent_map" => {
            let task = args
                .get("task")
                .and_then(|s| s.as_str())
                .ok_or_else(|| anyhow::anyhow!("missing task"))?;
            let opts = crate::cardmap::MapOpts {
                task: task.to_string(),
                full: args.get("full").and_then(|b| b.as_bool()).unwrap_or(false),
                tenant: args
                    .get("tenant")
                    .and_then(|s| s.as_str())
                    .map(str::to_string),
                kanban_db: None,
                vault_dir: None,
            };
            let out = crate::cardmap::make_map(&opts, &crate::cardmap::LocalSource { db, viewer: actor })
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            if args.get("json").and_then(|b| b.as_bool()).unwrap_or(false) {
                Ok(serde_json::json!({ "map": out.json }))
            } else {
                Ok(serde_json::Value::String(out.markdown))
            }
        }
        "koherent_crm_pipelines" => {
            let org_id = args.get("org_id").and_then(|v| v.as_str());
            let pipes = db.crm_list_pipelines(actor, org_id)?;
            Ok(serde_json::json!({ "pipelines": pipes }))
        }
        "koherent_crm_board" => {
            let pid = args
                .get("pipeline_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("pipeline_id required"))?;
            let board = db.crm_get_pipeline_board(actor, pid)?;
            Ok(serde_json::json!({ "board": board }))
        }
        "koherent_crm_accounts" => {
            let filter = crate::crm::CrmAccountFilter {
                org_id: args.get("org_id").and_then(|v| v.as_str()).map(str::to_string),
                segment: args.get("segment").and_then(|v| v.as_str()).map(str::to_string),
                country: args.get("country").and_then(|v| v.as_str()).map(str::to_string),
                tier: args.get("tier").and_then(|v| v.as_str()).map(str::to_string),
                tag: args.get("tag").and_then(|v| v.as_str()).map(str::to_string),
                q: args.get("q").and_then(|v| v.as_str()).map(str::to_string),
                limit: args
                    .get("limit")
                    .and_then(|v| v.as_u64())
                    .map(|n| n as usize)
                    .or(Some(50)),
                ..Default::default()
            };
            let accounts = db.crm_list_accounts(actor, &filter)?;
            Ok(serde_json::json!({ "accounts": accounts }))
        }
        "koherent_crm_batch_create_deals" => {
            let req = crate::crm::BatchCreateDealsRequest {
                pipeline_id: args
                    .get("pipeline_id")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow::anyhow!("pipeline_id required"))?
                    .to_string(),
                stage_id: args.get("stage_id").and_then(|v| v.as_str()).map(str::to_string),
                filter: crate::crm::CrmAccountFilter {
                    org_id: args.get("org_id").and_then(|v| v.as_str()).map(str::to_string),
                    segment: args.get("segment").and_then(|v| v.as_str()).map(str::to_string),
                    country: args.get("country").and_then(|v| v.as_str()).map(str::to_string),
                    tier: args.get("tier").and_then(|v| v.as_str()).map(str::to_string),
                    limit: args.get("limit").and_then(|v| v.as_u64()).map(|n| n as usize),
                    ..Default::default()
                },
                ..Default::default()
            };
            let res = db.crm_batch_create_deals(actor, req)?;
            Ok(serde_json::json!({ "result": res }))
        }
        "koherent_crm_deal_move" => {
            let did = args
                .get("deal_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("deal_id required"))?;
            let stage = args
                .get("stage")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("stage required"))?;
            let dispatch = args.get("dispatch").and_then(|v| v.as_bool());
            let note = args.get("note").and_then(|v| v.as_str());
            let moved = db.crm_move_deal(actor, did, stage, dispatch, note)?;
            Ok(serde_json::json!({ "moved": moved }))
        }
        "koherent_crm_deal_attach" => {
            let did = args
                .get("deal_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("deal_id required"))?;
            let kind = args
                .get("kind")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("kind required"))?;
            let title = args
                .get("title")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("title required"))?;
            let path = args
                .get("path")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("path required"))?;
            let deal = db.crm_attach_artifact(actor, did, kind, title, path)?;
            Ok(serde_json::json!({ "deal": deal }))
        }
        "koherent_fin_books" => {
            let org_id = args.get("org_id").and_then(|v| v.as_str());
            let books = db.fin_list_books(actor, org_id)?;
            Ok(serde_json::json!({ "books": books }))
        }
        "koherent_fin_vouchers" => {
            let book_id = args
                .get("book_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("book_id required"))?;
            let status = args.get("status").and_then(|v| v.as_str());
            let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(100) as usize;
            let vouchers = db.fin_list_vouchers(actor, book_id, None, status, limit)?;
            Ok(serde_json::json!({ "vouchers": vouchers }))
        }
        "koherent_fin_create_voucher" => {
            let req: crate::finance::NewFinVoucher = serde_json::from_value(args.clone())?;
            let voucher = db.fin_create_voucher(actor, req)?;
            Ok(serde_json::json!({ "voucher": voucher }))
        }
        "koherent_fin_bank_tx" => {
            let book_id = args
                .get("book_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("book_id required"))?;
            let status = args.get("status").and_then(|v| v.as_str());
            let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(200) as usize;
            let txs = db.fin_list_bank_transactions(actor, book_id, status, None, limit)?;
            Ok(serde_json::json!({ "transactions": txs }))
        }
        "koherent_fin_log_time" => {
            let req: crate::finance::NewFinTimeEntry = serde_json::from_value(args.clone())?;
            let entry = db.fin_log_time(actor, req)?;
            Ok(serde_json::json!({ "entry": entry }))
        }
        "koherent_fin_invoices" => {
            let book_id = args
                .get("book_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("book_id required"))?;
            let direction = args.get("direction").and_then(|v| v.as_str());
            let status = args.get("status").and_then(|v| v.as_str());
            let invoices = db.fin_list_invoices(actor, book_id, direction, status)?;
            let summary = db.fin_consulting_summary(actor, book_id)?;
            Ok(serde_json::json!({ "invoices": invoices, "consulting_summary": summary }))
        }
        "koherent_fin_report" => {
            let book_id = args
                .get("book_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("book_id required"))?;
            let fy = args.get("fiscal_year_id").and_then(|v| v.as_str());
            let include_drafts = args
                .get("include_drafts")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let report = db.fin_report(actor, book_id, fy, include_drafts)?;
            Ok(serde_json::json!({ "report": report }))
        }
        "koherent_fin_household_budget" => {
            let book_id = args
                .get("book_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("book_id required"))?;
            let report = db.fin_household_budget_report(actor, book_id)?;
            Ok(serde_json::json!({ "report": report }))
        }
        "koherent_crm_upsert_contact" => {
            let req = crate::crm::NewCrmContact {
                org_id: args
                    .get("org_id")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow::anyhow!("org_id required"))?
                    .to_string(),
                account_id: args.get("account_id").and_then(|v| v.as_str()).map(str::to_string),
                name: args
                    .get("name")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow::anyhow!("name required"))?
                    .to_string(),
                role: args.get("role").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                email: args.get("email").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                phone: args.get("phone").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                linkedin_url: args.get("linkedin_url").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                contact_quality: args.get("contact_quality").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                source_url: args.get("source_url").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                relation: "prospect".to_string(),
                ..Default::default()
            };
            let contact = db.crm_upsert_contact(actor, req)?;
            if let Some(deal_id) = args.get("deal_id").and_then(|v| v.as_str()) {
                let role = args
                    .get("deal_role")
                    .and_then(|v| v.as_str())
                    .unwrap_or("decision_maker");
                let is_primary = args
                    .get("is_primary")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                let _ = db.crm_link_deal_contact(actor, deal_id, &contact.id, role, is_primary, "")?;
            }
            Ok(serde_json::json!({ "contact": contact }))
        }
        "koherent_crm_account_tag" => {
            let aid = args
                .get("account_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("account_id required"))?;
            let add: Vec<String> = args
                .get("add")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();
            let remove: Vec<String> = args
                .get("remove")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();
            let account = db.crm_update_account_tags(actor, aid, &add, &remove, None)?;
            Ok(serde_json::json!({ "account": account }))
        }
        "koherent_crm_log_interaction" => {
            let req: crate::crm::NewCrmInteraction = serde_json::from_value(args.clone())?;
            let interaction = db.crm_log_interaction(actor, req)?;
            Ok(serde_json::json!({ "interaction": interaction }))
        }
        "koherent_fin_add_receipts" => {
            let book_id = args
                .get("book_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("book_id required"))?;
            let items: Vec<crate::finance::NewFinReceiptItem> = serde_json::from_value(
                args.get("items")
                    .cloned()
                    .ok_or_else(|| anyhow::anyhow!("items required"))?,
            )?;
            let inserted = db.fin_add_receipt_items(actor, book_id, items)?;
            Ok(serde_json::json!({ "inserted": inserted }))
        }
        "koherent_fin_reconcile_bank_tx" => {
            let tx_id = args
                .get("tx_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("tx_id required"))?;
            let req = crate::finance::ReconcileBankTxRequest {
                voucher_id: None,
                contra_account_code: args
                    .get("contra_account_code")
                    .and_then(|v| v.as_str())
                    .map(str::to_string),
                vat_account_code: args
                    .get("vat_account_code")
                    .and_then(|v| v.as_str())
                    .map(str::to_string),
                vat_minor: args.get("vat_minor").and_then(|v| v.as_i64()),
                description: args
                    .get("description")
                    .and_then(|v| v.as_str())
                    .map(str::to_string),
                auto_post: args
                    .get("auto_post")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
                invoice_id: None,
            };
            let tx = db.fin_reconcile_bank_tx(actor, tx_id, req)?;
            Ok(serde_json::json!({ "transaction": tx }))
        }
        other => anyhow::bail!("unknown tool '{other}'"),
    }
}

fn jsonrpc_ok(id: serde_json::Value, result: serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result
    })
}

/// Runs the line-delimited JSON-RPC 2.0 MCP server on stdin/stdout.
pub async fn run_mcp_stdio(db_path: &std::path::Path, actor_id: &str) -> Result<()> {
    let stdin = tokio::io::stdin();
    let mut stdout = tokio::io::stdout();
    let mut lines = BufReader::new(stdin).lines();

    while let Some(line) = lines.next_line().await? {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let req: serde_json::Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                let err_resp = serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": null,
                    "error": { "code": -32700, "message": format!("parse error: {e}") }
                });
                let mut s = serde_json::to_string(&err_resp)?;
                s.push('\n');
                stdout.write_all(s.as_bytes()).await?;
                stdout.flush().await?;
                continue;
            }
        };

        let db = Database::open(db_path)?;
        db.ensure_actor(actor_id, "agent", actor_id)?;
        let actor = db
            .get_actor(actor_id)?
            .ok_or_else(|| anyhow::anyhow!("missing actor {actor_id}"))?;

        if let Some(resp) = handle_mcp_request(&db, &actor, &req) {
            let mut s = serde_json::to_string(&resp)?;
            s.push('\n');
            stdout.write_all(s.as_bytes()).await?;
            stdout.flush().await?;
        }
    }

    Ok(())
}

/// Runs the line-delimited JSON-RPC 2.0 MCP server on stdin/stdout by forwarding
/// each request over authenticated HTTP to `POST /api/v1/mcp` on `koherentd`.
pub async fn run_mcp_stdio_remote(cfg: &crate::client::RemoteConfig) -> Result<()> {
    let stdin = tokio::io::stdin();
    let mut stdout = tokio::io::stdout();
    let mut lines = BufReader::new(stdin).lines();

    while let Some(line) = lines.next_line().await? {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let req: serde_json::Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                let err_resp = serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": null,
                    "error": { "code": -32700, "message": format!("parse error: {e}") }
                });
                let mut s = serde_json::to_string(&err_resp)?;
                s.push('\n');
                stdout.write_all(s.as_bytes()).await?;
                stdout.flush().await?;
                continue;
            }
        };

        let cfg_clone = cfg.clone();
        let req_clone = req.clone();
        let res = tokio::task::spawn_blocking(move || cfg_clone.post("/api/v1/mcp", &req_clone))
            .await?;

        match res {
            Ok(v) => {
                if let Some(resp) = v.get("response").filter(|r| !r.is_null()) {
                    let mut s = serde_json::to_string(resp)?;
                    s.push('\n');
                    stdout.write_all(s.as_bytes()).await?;
                    stdout.flush().await?;
                }
            }
            Err(e) => {
                if let Some(id) = req.get("id").cloned() {
                    let err_resp = serde_json::json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": { "code": -32000, "message": format!("remote koherent MCP error: {e}") }
                    });
                    let mut s = serde_json::to_string(&err_resp)?;
                    s.push('\n');
                    stdout.write_all(s.as_bytes()).await?;
                    stdout.flush().await?;
                }
            }
        }
    }

    Ok(())
}
