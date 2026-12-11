//! E10a — per-person visibility for the REST surface (`contracts/e10-server-backend.md` §1.3).
//!
//! The CLI already filters cases, queue and summary through [`Database::can_view_in_org`]. The
//! REST server additionally has to filter two things that the CLI never returned across a person
//! boundary: documents and the SSE event stream.

use crate::db::Database;
use crate::models::{Actor, Document, EventRecord};
use anyhow::Result;
use rusqlite::{OptionalExtension, params};

impl Database {
    /// True when `viewer` may see the case `case_id`. A case that no longer exists is "not visible".
    pub(crate) fn case_visible_to(&self, viewer: &Actor, case_id: &str) -> bool {
        match self.get_case_unchecked(case_id) {
            Ok(c) => self.can_view_in_org(
                viewer,
                &c.owner_id,
                c.visibility,
                Some(&c.assignee_id),
                c.org_id.as_deref(),
            ),
            Err(_) => false,
        }
    }

    fn project_visible_to(&self, viewer: &Actor, project_id: &str) -> bool {
        self.list_projects(viewer)
            .map(|ps| ps.iter().any(|p| p.id == project_id))
            .unwrap_or(false)
    }

    /// Whether a document may be shown to `viewer`: it follows its case, else its project.
    /// Documents with neither link are shared.
    pub fn document_visible_to(&self, viewer: &Actor, doc: &Document) -> bool {
        if viewer.kind == "system" {
            return true;
        }
        if let Some(ref cid) = doc.case_id {
            return self.case_visible_to(viewer, cid);
        }
        if let Some(ref pid) = doc.project_id {
            return self.project_visible_to(viewer, pid);
        }
        true
    }

    /// `list_documents` restricted to what `viewer` may see.
    pub fn list_documents_for(
        &self,
        viewer: &Actor,
        project_id: Option<&str>,
    ) -> Result<Vec<Document>> {
        Ok(self
            .list_documents(project_id)?
            .into_iter()
            .filter(|d| self.document_visible_to(viewer, d))
            .collect())
    }

    /// Whether notification `id` is addressed to `viewer` (own, `both` or `all`).
    pub fn notification_addressed_to(&self, viewer: &Actor, id: &str) -> Result<bool> {
        let recipient: Option<String> = self
            .conn
            .query_row(
                "SELECT recipient_id FROM notifications WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(match recipient {
            Some(r) => r == viewer.id || r == "both" || r == "all" || viewer.kind == "system",
            None => false,
        })
    }

    /// Whether an SSE event may be delivered to `viewer`.
    ///
    /// * `case` / `task` / `document` events follow the visibility of the case/document.
    /// * `notification` events go to the recipient only.
    /// * `vault` events (import counters) go to everyone.
    /// * everything else (`actor`, `auth`, …) only to the person who caused it.
    pub fn event_visible_to(&self, viewer: &Actor, ev: &EventRecord) -> bool {
        if viewer.kind == "system" {
            return true;
        }
        let own = ev.actor_id == viewer.id;
        // A case that no longer exists has nothing left to protect: only its actor hears of it.
        let case_event = |case_id: &str| match self.get_case_unchecked(case_id) {
            Ok(c) => self.can_view_in_org(
                viewer,
                &c.owner_id,
                c.visibility,
                Some(&c.assignee_id),
                c.org_id.as_deref(),
            ),
            Err(_) => own,
        };
        match ev.entity_type.as_str() {
            "case" => case_event(&ev.entity_id),
            "task" => {
                let case_id: Option<Option<String>> = self
                    .conn
                    .query_row(
                        "SELECT case_id FROM case_checklists WHERE id = ?1",
                        params![ev.entity_id],
                        |r| r.get(0),
                    )
                    .optional()
                    .ok()
                    .flatten();
                match case_id {
                    Some(Some(cid)) => case_event(&cid),
                    Some(None) => true,
                    None => own,
                }
            }
            "document" => match self.get_document(&ev.entity_id) {
                Ok(d) => self.document_visible_to(viewer, &d),
                Err(_) => own,
            },
            "notification" => {
                if ev.entity_id == "all" {
                    // `dismiss all` only concerns the person who dismissed.
                    own
                } else {
                    self.notification_addressed_to(viewer, &ev.entity_id)
                        .unwrap_or(false)
                }
            }
            "vault" => true,
            _ => own,
        }
    }

    /// Returns `ev` with every reference to something `viewer` may not see removed from the
    /// payload. The event as a whole is already known to be visible (see
    /// [`Self::event_visible_to`]); this strips the *secondary* ids it mentions:
    ///
    /// * `case.dependency_added|removed` — the `depends_on*` target (a case that only the
    ///   actor may see).
    /// * `case.ranked|project.ranked` — `renumbered` entries for hidden cases/projects.
    pub fn scrub_event_for(&self, viewer: &Actor, ev: &EventRecord) -> EventRecord {
        let mut out = ev.clone();
        if viewer.kind == "system" {
            return out;
        }
        let Some(obj) = out.payload.as_object_mut() else {
            return out;
        };
        match ev.event_kind.as_str() {
            "case.dependency_added" => {
                let hidden = obj
                    .get("depends_on")
                    .and_then(|v| v.as_str())
                    .is_some_and(|id| !self.case_visible_to(viewer, id));
                if hidden {
                    for k in ["depends_on", "depends_on_title", "depends_on_status"] {
                        obj.remove(k);
                    }
                }
            }
            "case.dependency_removed" => match obj.get("depends_on").cloned() {
                Some(serde_json::Value::String(id)) if !self.case_visible_to(viewer, &id) => {
                    obj.remove("depends_on");
                }
                Some(serde_json::Value::Array(ids)) => {
                    let keep: Vec<serde_json::Value> = ids
                        .into_iter()
                        .filter(|v| {
                            v.as_str()
                                .is_some_and(|id| self.case_visible_to(viewer, id))
                        })
                        .collect();
                    obj.insert("depends_on".into(), serde_json::Value::Array(keep));
                }
                _ => {}
            },
            "case.ranked" | "project.ranked" => {
                let is_case = ev.event_kind == "case.ranked";
                if let Some(serde_json::Value::Array(rows)) = obj.get("renumbered").cloned() {
                    let keep: Vec<serde_json::Value> = rows
                        .into_iter()
                        .filter(|r| {
                            r.get("id").and_then(|v| v.as_str()).is_some_and(|id| {
                                if is_case {
                                    self.case_visible_to(viewer, id)
                                } else {
                                    self.project_visible_to(viewer, id)
                                }
                            })
                        })
                        .collect();
                    obj.insert("renumbered".into(), serde_json::Value::Array(keep));
                }
            }
            _ => {}
        }
        out
    }
}
