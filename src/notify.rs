use crate::db::{Database, DbError, now_iso};
use crate::models::{Actor, EventRecord, NewNotification, NotificationRecord};
use anyhow::{Result, bail};
use rand::RngCore;
use rand::rngs::OsRng;
use rusqlite::{OptionalExtension, params};

fn normalize_urgency(raw: &str) -> Result<&'static str> {
    match raw.trim().to_lowercase().as_str() {
        "low" => Ok("low"),
        "normal" | "" => Ok("normal"),
        "critical" | "urgent" | "high" => Ok("critical"),
        other => bail!("invalid urgency '{other}' (expected low|normal|critical)"),
    }
}

fn map_notif_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<NotificationRecord> {
    let sticky_i: i64 = row.get(7)?;
    Ok(NotificationRecord {
        id: row.get(0)?,
        sender_id: row.get(1)?,
        recipient_id: row.get(2)?,
        urgency: row.get(3)?,
        title: row.get(4)?,
        body: row.get(5)?,
        glyph: row.get(6)?,
        sticky: sticky_i != 0,
        case_id: row.get(8)?,
        action_kind: row.get(9)?,
        replace_key: row.get(10)?,
        read_at: row.get(11)?,
        delivered_desktop_at: row.get(12)?,
        created_at: row.get(13)?,
    })
}

const NOTIF_SELECT: &str = "
    SELECT id, sender_id, recipient_id, urgency, title, body, glyph, sticky,
           case_id, action_kind, replace_key, read_at, delivered_desktop_at, created_at
    FROM notifications
";

impl Database {
    /// Sends a multi-device notification (`pierre-emil`, `solveig`, or `both`), supporting
    /// in-place replacement via `replace_key`, Omarchy desktop `--sticky`/`--action` metadata,
    /// and optional GrapheneOS Pixel 11 `KOHERENT_NTFY_URL` push forwarding.
    pub fn send_notification(
        &self,
        sender: &Actor,
        input: NewNotification,
    ) -> Result<(NotificationRecord, EventRecord)> {
        if input.title.trim().is_empty() {
            bail!("notification title cannot be empty");
        }
        let urgency = normalize_urgency(&input.urgency)?;
        let recipient = input.recipient_id.trim().to_lowercase();
        let case_id = self.existing_id("cases", input.case_id.as_deref())?;
        let ts = now_iso();

        let existing_id: Option<String> = if let Some(ref rk) = input.replace_key
            && !rk.trim().is_empty()
        {
            self.conn
                .query_row(
                    "SELECT id FROM notifications WHERE recipient_id = ?1 AND replace_key = ?2 AND read_at IS NULL LIMIT 1",
                    params![recipient, rk.trim()],
                    |r| r.get(0),
                )
                .optional()?
        } else {
            None
        };

        let notif_id = if let Some(id) = existing_id {
            self.conn.execute(
                "UPDATE notifications
                 SET sender_id = ?1, urgency = ?2, title = ?3, body = ?4, glyph = ?5,
                     sticky = ?6, case_id = ?7, action_kind = ?8,
                     delivered_desktop_at = NULL, created_at = ?9
                 WHERE id = ?10",
                params![
                    sender.id,
                    urgency,
                    input.title.trim(),
                    input.body.trim(),
                    input.glyph,
                    i64::from(input.sticky),
                    case_id,
                    input.action_kind,
                    ts,
                    id
                ],
            )?;
            id
        } else {
            let mut rnd = [0u8; 6];
            OsRng.fill_bytes(&mut rnd);
            let id = format!(
                "ntf_{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
                rnd[0], rnd[1], rnd[2], rnd[3], rnd[4], rnd[5]
            );
            self.conn.execute(
                "INSERT INTO notifications (
                    id, sender_id, recipient_id, urgency, title, body, glyph, sticky,
                    case_id, action_kind, replace_key, created_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                params![
                    id,
                    sender.id,
                    recipient,
                    urgency,
                    input.title.trim(),
                    input.body.trim(),
                    input.glyph,
                    i64::from(input.sticky),
                    case_id,
                    input.action_kind,
                    input.replace_key,
                    ts
                ],
            )?;
            id
        };

        let notif = self.get_notification(&notif_id)?;

        // Forward normal/critical alerts to GrapheneOS Pixel 11 ntfy / UnifiedPush if configured.
        if urgency != "low"
            && let Ok(ntfy_url) = std::env::var("KOHERENT_NTFY_URL")
            && !ntfy_url.trim().is_empty()
        {
            let prio = if urgency == "critical" { "5" } else { "3" };
            let title_hdr = format!("Title: {}", notif.title.replace(['\r', '\n'], " "));
            let prio_hdr = format!("Priority: {prio}");
            let body = if notif.body.is_empty() {
                notif.title.clone()
            } else {
                notif.body.clone()
            };
            let _ = std::process::Command::new("curl")
                .args([
                    "--silent",
                    "--max-time",
                    "5",
                    "-X",
                    "POST",
                    "-H",
                    &title_hdr,
                    "-H",
                    &prio_hdr,
                    "--data-raw",
                    &body,
                    ntfy_url.trim(),
                ])
                .spawn();
        }

        let ev = self.record_event(
            &sender.id,
            "notification.sent",
            "notification",
            &notif.id,
            serde_json::to_value(&notif)?,
        )?;
        Ok((notif, ev))
    }

    pub fn get_notification(&self, id: &str) -> Result<NotificationRecord> {
        let sql = format!("{NOTIF_SELECT} WHERE id = ?1");
        self.conn
            .query_row(&sql, params![id], map_notif_row)
            .optional()?
            .ok_or_else(|| anyhow::Error::new(DbError::NotFound(format!("notification '{id}'"))))
    }

    pub fn list_unread_notifications(&self, viewer: &Actor) -> Result<Vec<NotificationRecord>> {
        let sql = format!(
            "{NOTIF_SELECT}
             WHERE read_at IS NULL AND (recipient_id = ?1 OR recipient_id = 'both' OR recipient_id = 'all')
             ORDER BY CASE urgency WHEN 'critical' THEN 0 WHEN 'normal' THEN 1 ELSE 2 END, created_at DESC
             LIMIT 25"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(params![viewer.id], map_notif_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    pub fn ack_notification_desktop(&self, notif_id: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE notifications SET delivered_desktop_at = ?1 WHERE id = ?2 AND delivered_desktop_at IS NULL",
            params![now_iso(), notif_id],
        )?;
        let _ = self.write_bar_snapshots();
        Ok(())
    }

    pub fn dismiss_notification(&self, actor: &Actor, id_or_all: &str) -> Result<EventRecord> {
        let ts = now_iso();
        if id_or_all == "all" {
            self.conn.execute(
                "UPDATE notifications SET read_at = ?1
                 WHERE read_at IS NULL AND (recipient_id = ?2 OR recipient_id = 'both' OR recipient_id = 'all')",
                params![ts, actor.id],
            )?;
        } else {
            self.conn.execute(
                "UPDATE notifications SET read_at = ?1 WHERE id = ?2",
                params![ts, id_or_all],
            )?;
        }
        self.record_event(
            &actor.id,
            "notification.dismissed",
            "notification",
            id_or_all,
            serde_json::json!({ "dismissed_by": actor.id }),
        )
    }
}
