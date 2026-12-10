use crate::db::{CalendarEvent, Database, GcalPushMapping};
use crate::models::{Actor, Case, CaseFilter, Status};
use anyhow::{Context, Result, anyhow};
use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;

const GCAL_API_BASE: &str = "https://www.googleapis.com/calendar/v3";
const KOHERENT_SUBCAL_SUMMARY: &str = "Koherent";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct GoogleCredFile {
    token: String,
    refresh_token: String,
    token_uri: String,
    client_id: String,
    client_secret: String,
    #[serde(default)]
    scopes: Vec<String>,
    #[serde(default)]
    expiry: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct GcalSyncReport {
    pub account: String,
    pub actor_id: String,
    pub pulled_upserted: usize,
    pub pulled_pruned: usize,
    pub pushed_created: usize,
    pub pushed_updated: usize,
    pub pushed_unchanged: usize,
    pub pushed_deleted: usize,
    pub koherent_calendar_id: Option<String>,
    pub dry_run: bool,
}

pub fn default_credentials_path() -> PathBuf {
    if let Ok(env_path) = std::env::var("KOHERENT_GCAL_CREDENTIALS")
        && !env_path.trim().is_empty()
    {
        return PathBuf::from(env_path);
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/home/pierre-emil".to_string());
    PathBuf::from(home)
        .join(".google_workspace_mcp")
        .join("credentials")
        .join("pierre-emil@koherent.se.json")
}

pub fn parse_expiry_utc(raw: &str) -> Option<DateTime<Utc>> {
    let s = raw.trim();
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return Some(dt.with_timezone(&Utc));
    }
    if let Ok(naive) = NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f") {
        return Some(DateTime::from_naive_utc_and_offset(naive, Utc));
    }
    if let Ok(naive) = NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S") {
        return Some(DateTime::from_naive_utc_and_offset(naive, Utc));
    }
    None
}

fn curl_json(
    method: &str,
    url: &str,
    bearer: Option<&str>,
    json_body: Option<&Value>,
    form_fields: Option<&[(&str, &str)]>,
) -> Result<(u16, String)> {
    let mut cmd = Command::new("curl");
    cmd.arg("-sS")
        .arg("-X")
        .arg(method)
        .arg("-w")
        .arg("\n%{http_code}")
        .arg("--max-time")
        .arg("30");

    if let Some(tok) = bearer {
        cmd.arg("-H").arg(format!("Authorization: Bearer {tok}"));
    }
    if let Some(body) = json_body {
        cmd.arg("-H")
            .arg("Content-Type: application/json")
            .arg("--data")
            .arg(body.to_string());
    }
    if let Some(fields) = form_fields {
        for (k, v) in fields {
            cmd.arg("--data-urlencode").arg(format!("{k}={v}"));
        }
    }
    cmd.arg(url);

    let out = cmd
        .output()
        .with_context(|| format!("Failed to execute curl for {method} {url}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(anyhow!("curl failed ({method} {url}): {stderr}"));
    }
    let raw = String::from_utf8_lossy(&out.stdout).to_string();
    let (body, code_str) = raw
        .rsplit_once('\n')
        .ok_or_else(|| anyhow!("Unexpected curl response format from {url}"))?;
    let status: u16 = code_str.trim().parse().unwrap_or(0);
    Ok((status, body.to_string()))
}

/// Atomically replace the credentials file, never widening permissions beyond 0600.
fn persist_credentials_0600(cred_path: &Path, value: &Value) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let tmp = cred_path.with_extension("json.koherent-tmp");
    let _ = std::fs::remove_file(&tmp);
    {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)
            .with_context(|| format!("Could not create {}", tmp.display()))?;
        f.write_all(serde_json::to_string_pretty(value)?.as_bytes())?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, cred_path)?;
    Ok(())
}

fn load_and_refresh_token(cred_path: &Path) -> Result<(String, String)> {
    let raw = std::fs::read_to_string(cred_path).with_context(|| {
        format!(
            "Could not read Google credentials at {}",
            cred_path.display()
        )
    })?;
    let mut creds: GoogleCredFile = serde_json::from_str(&raw)
        .with_context(|| format!("Invalid Google credentials JSON at {}", cred_path.display()))?;

    let account = cred_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("google")
        .to_string();

    let needs_refresh = match creds.expiry.as_deref().and_then(parse_expiry_utc) {
        Some(exp) => exp <= Utc::now() + Duration::minutes(5),
        None => true,
    };

    if needs_refresh {
        let (status, body) = curl_json(
            "POST",
            &creds.token_uri,
            None,
            None,
            Some(&[
                ("client_id", &creds.client_id),
                ("client_secret", &creds.client_secret),
                ("refresh_token", &creds.refresh_token),
                ("grant_type", "refresh_token"),
            ]),
        )?;
        if !(200..300).contains(&status) {
            return Err(anyhow!(
                "Google OAuth token refresh failed (HTTP {status}): {body}"
            ));
        }
        let resp: Value = serde_json::from_str(&body)?;
        let new_token = resp
            .get("access_token")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("OAuth refresh response missing access_token"))?
            .to_string();
        let expires_in = resp
            .get("expires_in")
            .and_then(|v| v.as_i64())
            .unwrap_or(3599);
        creds.token = new_token;
        // workspace-mcp writes naive UTC isoformat (Python `datetime.isoformat()`); keep that shape.
        let new_expiry = (Utc::now() + Duration::seconds(expires_in))
            .naive_utc()
            .format("%Y-%m-%dT%H:%M:%S%.6f")
            .to_string();
        creds.expiry = Some(new_expiry.clone());

        // Persist refreshed token so workspace-mcp and koherent share fresh tokens.
        // Patch only token/expiry in the original JSON so unknown fields survive.
        if let Ok(mut original) = serde_json::from_str::<Value>(&raw) {
            original["token"] = json!(creds.token);
            original["expiry"] = json!(new_expiry);
            let _ = persist_credentials_0600(cred_path, &original);
        }
    }

    Ok((account, creds.token))
}

fn find_or_create_koherent_calendar(token: &str, dry_run: bool) -> Result<Option<String>> {
    let url = format!("{GCAL_API_BASE}/users/me/calendarList?maxResults=100");
    let (status, body) = curl_json("GET", &url, Some(token), None, None)?;
    if !(200..300).contains(&status) {
        return Err(anyhow!(
            "Failed to list Google calendars (HTTP {status}): {body}"
        ));
    }
    let parsed: Value = serde_json::from_str(&body)?;
    if let Some(items) = parsed.get("items").and_then(|v| v.as_array()) {
        for item in items {
            if item.get("summary").and_then(|v| v.as_str()) == Some(KOHERENT_SUBCAL_SUMMARY)
                && let Some(id) = item.get("id").and_then(|v| v.as_str())
            {
                return Ok(Some(id.to_string()));
            }
        }
    }
    if dry_run {
        return Ok(None);
    }

    let create_url = format!("{GCAL_API_BASE}/calendars");
    let payload = json!({
        "summary": KOHERENT_SUBCAL_SUMMARY,
        "description": "Two-way synced tasks, deadlines, and time-blocks from Koherent Life OS"
    });
    let (c_status, c_body) = curl_json("POST", &create_url, Some(token), Some(&payload), None)?;
    if !(200..300).contains(&c_status) {
        return Err(anyhow!(
            "Failed to create '{KOHERENT_SUBCAL_SUMMARY}' Google sub-calendar (HTTP {c_status}): {c_body}"
        ));
    }
    let created: Value = serde_json::from_str(&c_body)?;
    Ok(created
        .get("id")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string()))
}

pub fn build_google_event_payload(c: &Case) -> Option<Value> {
    if c.status == Status::Parked {
        return None;
    }

    let prefix = if c.status == Status::Closed {
        "[DONE] "
    } else if c.is_now {
        "[NOW] "
    } else if c.planned_start.is_none() {
        "[DUE] "
    } else {
        ""
    };
    let summary = format!("{prefix}{}", c.title);
    let description = format!(
        "Koherent Case: {}\nAssignee: @{}\nStatus: {}\nPriority: {}",
        c.id, c.assignee_id, c.status, c.priority
    );

    let (start_obj, end_obj) = if let Some(ref start_raw) = c.planned_start {
        let s = start_raw.trim();
        if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
            let end_str = c
                .planned_end
                .as_deref()
                .and_then(|e| DateTime::parse_from_rfc3339(e.trim()).ok())
                .map(|d| d.to_rfc3339())
                .unwrap_or_else(|| {
                    let mins = c.estimated_minutes.unwrap_or(60).max(15);
                    (dt + Duration::minutes(mins)).to_rfc3339()
                });
            (
                json!({ "dateTime": dt.to_rfc3339() }),
                json!({ "dateTime": end_str }),
            )
        } else if s.len() >= 10
            && let Ok(date) = NaiveDate::parse_from_str(&s[..10], "%Y-%m-%d")
        {
            let end_date = c
                .planned_end
                .as_deref()
                .and_then(|e| {
                    (e.trim().len() >= 10)
                        .then(|| NaiveDate::parse_from_str(&e.trim()[..10], "%Y-%m-%d").ok())
                        .flatten()
                })
                .map(|d| d + Duration::days(1))
                .unwrap_or_else(|| date + Duration::days(1));
            (
                json!({ "date": date.format("%Y-%m-%d").to_string() }),
                json!({ "date": end_date.format("%Y-%m-%d").to_string() }),
            )
        } else {
            return None;
        }
    } else if c.status != Status::Closed
        && let Some(ref due_raw) = c.due_at
        && due_raw.trim().len() >= 10
        && let Ok(date) = NaiveDate::parse_from_str(&due_raw.trim()[..10], "%Y-%m-%d")
    {
        let next = date + Duration::days(1);
        (
            json!({ "date": date.format("%Y-%m-%d").to_string() }),
            json!({ "date": next.format("%Y-%m-%d").to_string() }),
        )
    } else {
        return None;
    };

    Some(json!({
        "summary": summary,
        "description": description,
        "start": start_obj,
        "end": end_obj,
        "extendedProperties": {
            "private": {
                "koherent_case_id": c.id
            }
        }
    }))
}

fn urlencode_segment(s: &str) -> String {
    serde_urlencoded::to_string([("x", s)])
        .map(|q| q.strip_prefix("x=").unwrap_or(&q).to_string())
        .unwrap_or_else(|_| s.to_string())
}

pub fn run_gcal_sync(
    db: &Database,
    actor: &Actor,
    cred_path: &Path,
    dry_run: bool,
    no_push: bool,
) -> Result<GcalSyncReport> {
    let (account, token) = load_and_refresh_token(cred_path)?;
    let now = Utc::now();
    let window_start = (now - Duration::days(14)).to_rfc3339();
    let window_end = (now + Duration::days(90)).to_rfc3339();

    // 1. Pull primary calendar events into koherent.db (paginated: pruning below
    //    assumes `keep_ids` covers the WHOLE window, so every page must be fetched).
    let mut items: Vec<Value> = Vec::new();
    let mut page_token: Option<String> = None;
    loop {
        let mut params: Vec<(&str, &str)> = vec![
            ("singleEvents", "true"),
            ("orderBy", "startTime"),
            ("maxResults", "250"),
            ("timeMin", &window_start),
            ("timeMax", &window_end),
        ];
        if let Some(ref tok) = page_token {
            params.push(("pageToken", tok));
        }
        let query = serde_urlencoded::to_string(&params)?;
        let pull_url = format!("{GCAL_API_BASE}/calendars/primary/events?{query}");
        let (p_status, p_body) = curl_json("GET", &pull_url, Some(&token), None, None)?;
        if !(200..300).contains(&p_status) {
            return Err(anyhow!(
                "Failed to pull Google Calendar events (HTTP {p_status}): {p_body}"
            ));
        }
        let parsed: Value = serde_json::from_str(&p_body)?;
        if let Some(arr) = parsed.get("items").and_then(|v| v.as_array()) {
            items.extend(arr.iter().cloned());
        }
        page_token = parsed
            .get("nextPageToken")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        if page_token.is_none() {
            break;
        }
    }

    let mut pulled_upserted = 0usize;
    let mut keep_ids: Vec<String> = Vec::new();
    for item in &items {
        let status = item
            .get("status")
            .and_then(|v| v.as_str())
            .unwrap_or("confirmed");
        if status == "cancelled" {
            continue;
        }
        let Some(ext_id) = item.get("id").and_then(|v| v.as_str()) else {
            continue;
        };
        let start_node = item.get("start");
        let end_node = item.get("end");
        let (start_at, all_day) = match (
            start_node
                .and_then(|n| n.get("dateTime"))
                .and_then(|v| v.as_str()),
            start_node
                .and_then(|n| n.get("date"))
                .and_then(|v| v.as_str()),
        ) {
            (Some(dt), _) => (dt.to_string(), false),
            (None, Some(d)) => (d.to_string(), true),
            _ => continue,
        };
        let end_at = match (
            end_node
                .and_then(|n| n.get("dateTime"))
                .and_then(|v| v.as_str()),
            end_node
                .and_then(|n| n.get("date"))
                .and_then(|v| v.as_str()),
        ) {
            (Some(dt), _) => dt.to_string(),
            (None, Some(d)) => d.to_string(),
            _ => start_at.clone(),
        };

        let title = item
            .get("summary")
            .and_then(|v| v.as_str())
            .unwrap_or("(No title)")
            .to_string();
        let description = item
            .get("description")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let location = item
            .get("location")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let html_link = item
            .get("htmlLink")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let koherent_case_id = item
            .get("extendedProperties")
            .and_then(|ep| ep.get("private"))
            .and_then(|pr| pr.get("koherent_case_id"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());

        keep_ids.push(ext_id.to_string());
        let ev = CalendarEvent {
            id: format!("gcal:{account}:primary:{ext_id}"),
            actor_id: actor.id.clone(),
            source: "gcal".to_string(),
            account: account.clone(),
            calendar_id: "primary".to_string(),
            external_id: ext_id.to_string(),
            koherent_case_id,
            title,
            description,
            location,
            start_at,
            end_at,
            all_day,
            status: status.to_string(),
            html_link,
            updated_at: now.to_rfc3339(),
        };
        if !dry_run {
            db.upsert_calendar_event(&ev)?;
        }
        pulled_upserted += 1;
    }

    let pulled_pruned = if !dry_run {
        db.prune_calendar_events_in_window(
            &actor.id,
            &account,
            "primary",
            &window_start,
            &window_end,
            &keep_ids,
        )?
    } else {
        0
    };

    // 2. Push scheduled Koherent cases -> dedicated "Koherent" sub-calendar
    let mut pushed_created = 0usize;
    let mut pushed_updated = 0usize;
    let mut pushed_unchanged = 0usize;
    let mut pushed_deleted = 0usize;
    let mut koherent_calendar_id = None;

    if !no_push {
        koherent_calendar_id = find_or_create_koherent_calendar(&token, dry_run)?;
        let cases = db.list_cases(
            actor,
            &CaseFilter {
                include_closed: true,
                ..CaseFilter::default()
            },
        )?;
        let existing_maps: HashMap<String, GcalPushMapping> = db
            .list_gcal_push_mappings(&account)?
            .into_iter()
            .map(|m| (m.case_id.clone(), m))
            .collect();

        let mut desired_case_ids: HashSet<String> = HashSet::new();
        for c in &cases {
            let Some(payload) = build_google_event_payload(c) else {
                continue;
            };
            desired_case_ids.insert(c.id.clone());
            let hash = blake3::hash(payload.to_string().as_bytes())
                .to_hex()
                .to_string();

            if let Some(prev) = existing_maps.get(&c.id) {
                if prev.content_hash == hash {
                    pushed_unchanged += 1;
                    continue;
                }
                if dry_run {
                    pushed_updated += 1;
                    continue;
                }
                if let Some(ref cal_id) = koherent_calendar_id {
                    let cal_enc = urlencode_segment(cal_id);
                    let ev_enc = urlencode_segment(&prev.google_event_id);
                    let patch_url = format!("{GCAL_API_BASE}/calendars/{cal_enc}/events/{ev_enc}");
                    let (st, _resp) =
                        curl_json("PATCH", &patch_url, Some(&token), Some(&payload), None)?;
                    if (200..300).contains(&st) {
                        db.upsert_gcal_push_mapping(&GcalPushMapping {
                            case_id: c.id.clone(),
                            account: account.clone(),
                            calendar_id: cal_id.clone(),
                            google_event_id: prev.google_event_id.clone(),
                            content_hash: hash,
                            updated_at: Utc::now().to_rfc3339(),
                        })?;
                        pushed_updated += 1;
                    } else if st == 404 || st == 410 {
                        // Deleted on Google side -> recreate cleanly
                        let post_url = format!("{GCAL_API_BASE}/calendars/{cal_enc}/events");
                        let (pst, pbody) =
                            curl_json("POST", &post_url, Some(&token), Some(&payload), None)?;
                        if (200..300).contains(&pst) {
                            let created: Value = serde_json::from_str(&pbody)?;
                            if let Some(new_id) = created.get("id").and_then(|v| v.as_str()) {
                                db.upsert_gcal_push_mapping(&GcalPushMapping {
                                    case_id: c.id.clone(),
                                    account: account.clone(),
                                    calendar_id: cal_id.clone(),
                                    google_event_id: new_id.to_string(),
                                    content_hash: hash,
                                    updated_at: Utc::now().to_rfc3339(),
                                })?;
                                pushed_created += 1;
                            }
                        }
                    }
                }
            } else {
                if dry_run {
                    pushed_created += 1;
                    continue;
                }
                if let Some(ref cal_id) = koherent_calendar_id {
                    let cal_enc = urlencode_segment(cal_id);
                    let post_url = format!("{GCAL_API_BASE}/calendars/{cal_enc}/events");
                    let (pst, pbody) =
                        curl_json("POST", &post_url, Some(&token), Some(&payload), None)?;
                    if (200..300).contains(&pst) {
                        let created: Value = serde_json::from_str(&pbody)?;
                        if let Some(new_id) = created.get("id").and_then(|v| v.as_str()) {
                            db.upsert_gcal_push_mapping(&GcalPushMapping {
                                case_id: c.id.clone(),
                                account: account.clone(),
                                calendar_id: cal_id.clone(),
                                google_event_id: new_id.to_string(),
                                content_hash: hash,
                                updated_at: Utc::now().to_rfc3339(),
                            })?;
                            pushed_created += 1;
                        }
                    }
                }
            }
        }

        // Remove pushed events for cases that are now parked/deleted/closed-unscheduled
        for (case_id, prev) in &existing_maps {
            if !desired_case_ids.contains(case_id) {
                if !dry_run {
                    let cal_enc = urlencode_segment(&prev.calendar_id);
                    let ev_enc = urlencode_segment(&prev.google_event_id);
                    let del_url = format!("{GCAL_API_BASE}/calendars/{cal_enc}/events/{ev_enc}");
                    let _ = curl_json("DELETE", &del_url, Some(&token), None, None);
                    db.delete_gcal_push_mapping(case_id, &account)?;
                }
                pushed_deleted += 1;
            }
        }
    }

    if !dry_run {
        db.write_bar_snapshots()?;
    }

    Ok(GcalSyncReport {
        account,
        actor_id: actor.id.clone(),
        pulled_upserted,
        pulled_pruned,
        pushed_created,
        pushed_updated,
        pushed_unchanged,
        pushed_deleted,
        koherent_calendar_id,
        dry_run,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::caldav::build_icalendar_feed;
    use crate::models::{NewCase, Priority, Visibility};

    #[test]
    fn meeting_window_compares_instants_not_strings() {
        use crate::db::{CalendarEvent, local_day_window};
        use chrono::DateTime;
        let ev = |start: &str, end: &str, all_day: bool| CalendarEvent {
            id: format!("gcal:t:primary:{start}"),
            actor_id: "pierre-emil".into(),
            source: "gcal".into(),
            account: "t".into(),
            calendar_id: "primary".into(),
            external_id: start.into(),
            koherent_case_id: None,
            title: start.into(),
            description: String::new(),
            location: String::new(),
            start_at: start.into(),
            end_at: end.into(),
            all_day,
            status: "confirmed".into(),
            html_link: None,
            updated_at: "2026-12-10T00:00:00Z".into(),
        };
        let from = DateTime::parse_from_rfc3339("2026-12-11T00:00:00+01:00").unwrap();
        let to = DateTime::parse_from_rfc3339("2026-12-13T00:00:00+01:00").unwrap();

        // Starts "2026-12-10..." as text, but is 00:30 CET on the 11th -> inside.
        assert!(
            ev(
                "2026-12-10T18:30:00-05:00",
                "2026-12-10T19:30:00-05:00",
                false
            )
            .overlaps(from, to)
        );
        // Text "2026-12-12T23:30Z" sorts before "2026-12-13", but it is 00:30 CET on the 13th -> outside.
        assert!(!ev("2026-12-12T23:30:00Z", "2026-12-13T00:30:00Z", false).overlaps(from, to));
        // Ordinary in-window and out-of-window meetings.
        assert!(
            ev(
                "2026-12-11T09:30:00+01:00",
                "2026-12-11T10:00:00+01:00",
                false
            )
            .overlaps(from, to)
        );
        assert!(
            !ev(
                "2026-12-15T10:00:00+01:00",
                "2026-12-15T10:30:00+01:00",
                false
            )
            .overlaps(from, to)
        );
        // Multi-day event that started before the window and is still running.
        assert!(
            ev(
                "2026-12-09T08:00:00+01:00",
                "2026-12-11T12:00:00+01:00",
                false
            )
            .overlaps(from, to)
        );

        // All-day events use local dates with an exclusive end date.
        let now = chrono::Local::now();
        let (lf, lt) = local_day_window(now, 2);
        let today = now.date_naive();
        let d = |n: i64| {
            (today + chrono::Duration::days(n))
                .format("%Y-%m-%d")
                .to_string()
        };
        assert!(
            ev(&d(0), &d(1), true).overlaps(lf, lt),
            "today's all-day event"
        );
        assert!(
            ev(&d(1), &d(2), true).overlaps(lf, lt),
            "tomorrow's all-day event"
        );
        assert!(
            !ev(&d(-1), &d(0), true).overlaps(lf, lt),
            "yesterday's (end exclusive)"
        );
        assert!(
            !ev(&d(2), &d(3), true).overlaps(lf, lt),
            "day after tomorrow"
        );
    }

    #[test]
    fn summary_includes_upcoming_meetings_but_not_case_mirrors() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(&dir.path().join("koherent.db")).unwrap();
        let pe = db.get_actor("pierre-emil").unwrap().unwrap();
        let soon = (chrono::Local::now() + Duration::minutes(5)).fixed_offset();
        let mk = |ext: &str, title: &str, case: Option<&str>| CalendarEvent {
            id: format!("gcal:t:primary:{ext}"),
            actor_id: pe.id.clone(),
            source: "gcal".into(),
            account: "t".into(),
            calendar_id: "primary".into(),
            external_id: ext.into(),
            koherent_case_id: case.map(|s| s.to_string()),
            title: title.into(),
            description: String::new(),
            location: String::new(),
            start_at: soon.to_rfc3339(),
            end_at: (soon + Duration::minutes(1)).to_rfc3339(),
            all_day: false,
            status: "confirmed".into(),
            html_link: None,
            updated_at: soon.to_rfc3339(),
        };
        db.upsert_calendar_event(&mk("a", "Real meeting", None))
            .unwrap();
        db.upsert_calendar_event(&mk("b", "Mirror", Some("case-1")))
            .unwrap();
        let s = db.build_summary(&pe).unwrap();
        let titles: Vec<_> = s
            .upcoming_meetings
            .iter()
            .map(|e| e.title.as_str())
            .collect();
        assert_eq!(titles, vec!["Real meeting"]);
    }

    #[test]
    fn credentials_persist_is_0600_and_keeps_unknown_fields() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("acct.json");
        std::fs::write(&p, r#"{"token":"old","extra_field":42}"#).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
        let mut v: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        v["token"] = json!("new");
        persist_credentials_0600(&p, &v).unwrap();
        let mode = std::fs::metadata(&p).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            mode, 0o600,
            "credentials must never become group/world readable"
        );
        let back: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(back["token"], "new");
        assert_eq!(back["extra_field"], 42);
    }

    #[test]
    fn expiry_parser_handles_rfc3339_and_naive_python_utc() {
        assert!(parse_expiry_utc("2026-12-10T10:30:00Z").is_some());
        assert!(parse_expiry_utc("2026-12-10T10:30:00.123456").is_some());
        assert!(parse_expiry_utc("2026-12-10T10:30:00").is_some());
        assert!(parse_expiry_utc("not-a-date").is_none());
    }

    #[test]
    fn synced_gcal_events_appear_in_ical_feed_without_duplicates() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(&dir.path().join("koherent.db")).unwrap();
        let pe = db.get_actor("pierre-emil").unwrap().unwrap();

        db.upsert_calendar_event(&CalendarEvent {
            id: "gcal:test:primary:ev1".to_string(),
            actor_id: pe.id.clone(),
            source: "gcal".to_string(),
            account: "test".to_string(),
            calendar_id: "primary".to_string(),
            external_id: "ev1".to_string(),
            koherent_case_id: None,
            title: "Client Sync Call".to_string(),
            description: "Weekly check-in".to_string(),
            location: "Google Meet".to_string(),
            start_at: "2026-12-11T09:00:00Z".to_string(),
            end_at: "2026-12-11T10:00:00Z".to_string(),
            all_day: false,
            status: "confirmed".to_string(),
            html_link: None,
            updated_at: "2026-12-10T10:00:00Z".to_string(),
        })
        .unwrap();

        // Mirrors a pushed Koherent case -> must be skipped in ICS to avoid double-rendering
        db.upsert_calendar_event(&CalendarEvent {
            id: "gcal:test:primary:ev2".to_string(),
            actor_id: pe.id.clone(),
            source: "gcal".to_string(),
            account: "test".to_string(),
            calendar_id: "primary".to_string(),
            external_id: "ev2".to_string(),
            koherent_case_id: Some("case-123".to_string()),
            title: "Duplicate Mirror".to_string(),
            description: String::new(),
            location: String::new(),
            start_at: "2026-12-11T11:00:00Z".to_string(),
            end_at: "2026-12-11T12:00:00Z".to_string(),
            all_day: false,
            status: "confirmed".to_string(),
            html_link: None,
            updated_at: "2026-12-10T10:00:00Z".to_string(),
        })
        .unwrap();

        let ics = build_icalendar_feed(&db, &pe).unwrap();
        assert!(ics.contains("SUMMARY:Client Sync Call"));
        assert!(ics.contains("LOCATION:Google Meet"));
        assert!(!ics.contains("SUMMARY:Duplicate Mirror"));

        // Verify prune removes events outside keep list
        let pruned = db
            .prune_calendar_events_in_window(
                &pe.id,
                "test",
                "primary",
                "2026-12-01T00:00:00Z",
                "2026-12-31T23:59:59Z",
                &["ev2".to_string()],
            )
            .unwrap();
        assert_eq!(pruned, 1);
    }

    #[test]
    fn google_event_payload_formats_timed_and_due_cases() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(&dir.path().join("koherent.db")).unwrap();
        let pe = db.get_actor("pierre-emil").unwrap().unwrap();

        let (created, _) = db
            .create_case(
                &pe,
                NewCase {
                    id: None,
                    project_id: None,
                    pillar_id: None,
                    title: "Ship Koherent Sync".to_string(),
                    status: Status::Active,
                    status_detail: String::new(),
                    priority: Priority::High,
                    owner_id: "pierre-emil".to_string(),
                    assignee_id: "pierre-emil".to_string(),
                    visibility: Visibility::Private,
                    workflow_ref: None,
                    planned_start: Some("2026-12-11T13:00:00+01:00".to_string()),
                    planned_end: None,
                    due_at: None,
                    estimated_minutes: Some(45),
                    body_md: String::new(),
                },
            )
            .unwrap();
        db.set_now_case(&pe, &created.id).unwrap();
        let refreshed = db.get_case(&pe, &created.id).unwrap();

        let payload = build_google_event_payload(&refreshed).unwrap();
        assert_eq!(payload["summary"], "[NOW] Ship Koherent Sync");
        assert_eq!(
            payload["extendedProperties"]["private"]["koherent_case_id"],
            created.id
        );
        assert!(payload["start"]["dateTime"].is_string());
        assert!(payload["end"]["dateTime"].is_string());
    }
}
