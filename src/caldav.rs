use crate::db::Database;
use crate::models::{Actor, CaseFilter, Priority, Status};
use anyhow::Result;
use chrono::{DateTime, Duration, NaiveDate, Utc};

fn escape_ics(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 8);
    for ch in input.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            ';' => out.push_str("\\;"),
            ',' => out.push_str("\\,"),
            '\n' => out.push_str("\\n"),
            '\r' => {}
            other => out.push(other),
        }
    }
    out
}

fn format_ical_dt(raw: &str) -> Option<(String, bool)> {
    let trimmed = raw.trim();
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        let utc = dt.with_timezone(&Utc);
        return Some((utc.format("%Y%m%dT%H%M%SZ").to_string(), false));
    }
    if trimmed.len() >= 10
        && let Ok(date) = NaiveDate::parse_from_str(&trimmed[..10], "%Y-%m-%d")
    {
        return Some((date.format("%Y%m%d").to_string(), true));
    }
    None
}

fn rfc5545_priority(p: Priority) -> u8 {
    match p {
        Priority::Critical => 1,
        Priority::High => 3,
        Priority::Medium => 5,
        Priority::Low => 9,
    }
}

/// Generates an RFC 5545 compliant `VCALENDAR` (`VEVENT` time-blocks + completed history + `VTODO` tasks)
/// scoped strictly to what `viewer` is authorized to see.
pub fn build_icalendar_feed(db: &Database, viewer: &Actor) -> Result<String> {
    let cases = db.list_cases(
        viewer,
        &CaseFilter {
            include_closed: true,
            ..CaseFilter::default()
        },
    )?;

    let dtstamp = Utc::now().format("%Y%m%dT%H%M%SZ").to_string();
    let mut lines = vec![
        "BEGIN:VCALENDAR".to_string(),
        "VERSION:2.0".to_string(),
        "PRODID:-//Koherent Life OS//work.koherent.se//EN".to_string(),
        "CALSCALE:GREGORIAN".to_string(),
        "METHOD:PUBLISH".to_string(),
        format!(
            "X-WR-CALNAME:Koherent ({})",
            escape_ics(&viewer.display_name)
        ),
    ];

    for c in &cases {
        // 1. Planned work block -> VEVENT
        if let Some(ref start_raw) = c.planned_start
            && let Some((dtstart, is_date_only)) = format_ical_dt(start_raw)
        {
            lines.push("BEGIN:VEVENT".to_string());
            lines.push(format!("UID:plan-{}@work.koherent.se", c.id));
            lines.push(format!("DTSTAMP:{dtstamp}"));
            if is_date_only {
                lines.push(format!("DTSTART;VALUE=DATE:{dtstart}"));
                let dtend_date = c
                    .planned_end
                    .as_deref()
                    .and_then(|e| {
                        (e.trim().len() >= 10)
                            .then(|| NaiveDate::parse_from_str(&e.trim()[..10], "%Y-%m-%d").ok())
                            .flatten()
                    })
                    .map(|d| (d + Duration::days(1)).format("%Y%m%d").to_string())
                    .or_else(|| {
                        NaiveDate::parse_from_str(&start_raw.trim()[..10], "%Y-%m-%d")
                            .ok()
                            .map(|d| (d + Duration::days(1)).format("%Y%m%d").to_string())
                    });
                if let Some(end_str) = dtend_date {
                    lines.push(format!("DTEND;VALUE=DATE:{end_str}"));
                }
            } else {
                lines.push(format!("DTSTART:{dtstart}"));
                let dtend = c
                    .planned_end
                    .as_deref()
                    .and_then(format_ical_dt)
                    .map(|(s, _)| s)
                    .unwrap_or_else(|| {
                        let mins = c.estimated_minutes.unwrap_or(60).max(15);
                        DateTime::parse_from_rfc3339(start_raw)
                            .map(|dt| {
                                (dt.with_timezone(&Utc) + Duration::minutes(mins))
                                    .format("%Y%m%dT%H%M%SZ")
                                    .to_string()
                            })
                            .unwrap_or_else(|_| dtstart.clone())
                    });
                lines.push(format!("DTEND:{dtend}"));
            }
            let prefix = if c.status == Status::Closed {
                "[DONE] "
            } else if c.is_now {
                "[NOW] "
            } else {
                ""
            };
            lines.push(format!("SUMMARY:{}{}", prefix, escape_ics(&c.title)));
            lines.push(format!(
                "DESCRIPTION:Assignee: @{}\\nStatus: {}",
                escape_ics(&c.assignee_id),
                c.status
            ));
            lines.push("END:VEVENT".to_string());
        } else if c.status == Status::Closed
            && let Some(ref done_raw) = c.completed_at
            && let Some((dtdone, is_date_only)) = format_ical_dt(done_raw)
        {
            // 2. Completed case without a prior planned_start still logs a [DONE] timeline entry!
            lines.push("BEGIN:VEVENT".to_string());
            lines.push(format!("UID:done-{}@work.koherent.se", c.id));
            lines.push(format!("DTSTAMP:{dtstamp}"));
            if is_date_only {
                lines.push(format!("DTSTART;VALUE=DATE:{dtdone}"));
                if let Ok(d) = NaiveDate::parse_from_str(&done_raw.trim()[..10], "%Y-%m-%d") {
                    lines.push(format!(
                        "DTEND;VALUE=DATE:{}",
                        (d + Duration::days(1)).format("%Y%m%d")
                    ));
                }
            } else {
                lines.push(format!("DTSTART:{dtdone}"));
                lines.push(format!("DTEND:{dtdone}"));
            }
            lines.push(format!("SUMMARY:[DONE] {}", escape_ics(&c.title)));
            lines.push("END:VEVENT".to_string());
        }

        // 3. Deadlines without a specific planned_start -> emit all-day [DUE] VEVENT so Intemporel renders day dots!
        if c.planned_start.is_none()
            && c.status != Status::Closed
            && c.status != Status::Parked
            && let Some(ref due_raw) = c.due_at
            && due_raw.trim().len() >= 10
            && let Ok(due_date) = NaiveDate::parse_from_str(&due_raw.trim()[..10], "%Y-%m-%d")
        {
            let next_date = due_date + Duration::days(1);
            lines.push("BEGIN:VEVENT".to_string());
            lines.push(format!("UID:due-{}@work.koherent.se", c.id));
            lines.push(format!("DTSTAMP:{dtstamp}"));
            lines.push(format!("DTSTART;VALUE=DATE:{}", due_date.format("%Y%m%d")));
            lines.push(format!("DTEND;VALUE=DATE:{}", next_date.format("%Y%m%d")));
            lines.push(format!("SUMMARY:[DUE] {}", escape_ics(&c.title)));
            lines.push("END:VEVENT".to_string());
        }

        // 4. Open cases -> VTODO (synced by DAVx5 / Thunderbird Tasks / OpenTasks on GrapheneOS)
        if c.status != Status::Closed && c.status != Status::Parked {
            lines.push("BEGIN:VTODO".to_string());
            lines.push(format!("UID:todo-{}@work.koherent.se", c.id));
            lines.push(format!("DTSTAMP:{dtstamp}"));
            lines.push(format!("SUMMARY:{}", escape_ics(&c.title)));
            lines.push(format!("PRIORITY:{}", rfc5545_priority(c.priority)));
            let ical_status = if c.is_now {
                "IN-PROCESS"
            } else {
                "NEEDS-ACTION"
            };
            lines.push(format!("STATUS:{ical_status}"));
            if let Some(ref due_raw) = c.due_at
                && let Some((dtdue, is_date)) = format_ical_dt(due_raw)
            {
                if is_date {
                    lines.push(format!("DUE;VALUE=DATE:{dtdue}"));
                } else {
                    lines.push(format!("DUE:{dtdue}"));
                }
            }
            lines.push("END:VTODO".to_string());
        }
    }

    // 5. External synced calendar events (e.g. Google Calendar meetings) -> VEVENT
    if let Ok(ext_events) = db.list_calendar_events(&viewer.id) {
        for ev in &ext_events {
            // Skip events that mirror our own pushed Koherent cases (already emitted above)
            if ev.koherent_case_id.is_some() {
                continue;
            }
            if let Some((dtstart, is_date_only)) = format_ical_dt(&ev.start_at) {
                lines.push("BEGIN:VEVENT".to_string());
                lines.push(format!(
                    "UID:{}-{}@work.koherent.se",
                    ev.source,
                    escape_ics(&ev.external_id)
                ));
                lines.push(format!("DTSTAMP:{dtstamp}"));
                if ev.all_day || is_date_only {
                    lines.push(format!("DTSTART;VALUE=DATE:{dtstart}"));
                    if let Some((dtend, _)) = format_ical_dt(&ev.end_at) {
                        lines.push(format!("DTEND;VALUE=DATE:{dtend}"));
                    }
                } else {
                    lines.push(format!("DTSTART:{dtstart}"));
                    let dtend = format_ical_dt(&ev.end_at)
                        .map(|(s, _)| s)
                        .unwrap_or_else(|| dtstart.clone());
                    lines.push(format!("DTEND:{dtend}"));
                }
                lines.push(format!("SUMMARY:{}", escape_ics(&ev.title)));
                if !ev.location.trim().is_empty() {
                    lines.push(format!("LOCATION:{}", escape_ics(&ev.location)));
                }
                if !ev.description.trim().is_empty() {
                    lines.push(format!("DESCRIPTION:{}", escape_ics(&ev.description)));
                }
                lines.push("END:VEVENT".to_string());
            }
        }
    }

    lines.push("END:VCALENDAR".to_string());
    // RFC 5545 requires CRLF line endings.
    Ok(format!("{}\r\n", lines.join("\r\n")))
}

/// Generates a minimal WebDAV/CalDAV `207 Multi-Status` XML response so CalDAV clients (DAVx5, Thunderbird)
/// discover the user's calendar collection cleanly.
pub fn build_caldav_multistatus_xml(actor_id: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">
  <d:response>
    <d:href>/caldav/{actor_id}/</d:href>
    <d:propstat>
      <d:prop>
        <d:displayname>Koherent ({actor_id})</d:displayname>
        <d:resourcetype>
          <d:collection/>
          <c:calendar/>
        </d:resourcetype>
        <c:calendar-home-set>
          <d:href>/caldav/{actor_id}/</d:href>
        </c:calendar-home-set>
      </d:prop>
      <d:status>HTTP/1.1 200 OK</d:status>
    </d:propstat>
  </d:response>
  <d:response>
    <d:href>/caldav/{actor_id}/calendar.ics</d:href>
    <d:propstat>
      <d:prop>
        <d:displayname>Koherent Tasks &amp; Timeblocks</d:displayname>
        <d:getcontenttype>text/calendar; charset=utf-8</d:getcontenttype>
      </d:prop>
      <d:status>HTTP/1.1 200 OK</d:status>
    </d:propstat>
  </d:response>
</d:multistatus>"#
    )
}

/// Decodes standard Base64 (`Authorization: Basic <b64>`) to `"username:password"` for CalDAV clients (`DAVx⁵`).
pub fn decode_basic_auth_password(b64: &str) -> Option<(String, String)> {
    fn val(b: u8) -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' | b'-' => Some(62),
            b'/' | b'_' => Some(63),
            _ => None,
        }
    }
    let clean: Vec<u8> = b64
        .trim()
        .bytes()
        .filter(|&b| b != b'=' && !b.is_ascii_whitespace())
        .collect();
    let mut out = Vec::with_capacity(clean.len() * 3 / 4);
    let mut i = 0;
    while i < clean.len() {
        let a = val(clean[i])?;
        let b = val(*clean.get(i + 1)?)?;
        out.push((a << 2) | (b >> 4));
        if let Some(&c_byte) = clean.get(i + 2) {
            let c = val(c_byte)?;
            out.push((b << 4) | (c >> 2));
            if let Some(&d_byte) = clean.get(i + 3) {
                let d = val(d_byte)?;
                out.push((c << 6) | d);
            }
        }
        i += 4;
    }
    let decoded = String::from_utf8(out).ok()?;
    let (user, pass) = decoded.split_once(':')?;
    Some((user.to_string(), pass.to_string()))
}
