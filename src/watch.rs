//! E10b: `koherent watch` — keeps `bar-<actor>.json` and `calendar-<actor>.ics` current on a
//! laptop by following the server's event stream (contracts/e10-server-backend.md §E10b.3).
//!
//! The files are byte-for-byte what `Database::write_bar_snapshots` writes when the database is
//! local (same typed round trip through `SummaryPayload`, same pretty JSON), so the Omarchy bar
//! and Intemporel cannot tell the difference. Writes are atomic (temp file + rename) and skipped
//! when nothing changed, so file watchers are not woken needlessly.

use crate::client::{ClientError, EventStream, RemoteConfig, field, seg, whole};
use crate::models::SummaryPayload;
use anyhow::{Context, Result, anyhow, bail};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct WatchOptions {
    /// Directory that receives `bar-<actor>.json` and `calendar-<actor>.ics`.
    pub out_dir: PathBuf,
    /// Quiet time after the last event before the files are refreshed.
    pub debounce: Duration,
    /// Upper bound on how long a steady stream of events can postpone a refresh.
    pub max_debounce: Duration,
    /// Safety net: refresh at least this often even without events (changes made by other
    /// processes on the server, e.g. `gcal sync`, do not reach the in-process event stream).
    pub refresh: Duration,
    pub backoff_start: Duration,
    pub backoff_max: Duration,
    /// No bytes (not even a keep-alive) for this long means a dead connection → reconnect.
    pub stream_idle_timeout: Duration,
}

impl WatchOptions {
    pub fn new(out_dir: PathBuf) -> Self {
        Self {
            out_dir,
            debounce: Duration::from_millis(200),
            max_debounce: Duration::from_secs(1),
            refresh: Duration::from_secs(60),
            backoff_start: Duration::from_secs(1),
            backoff_max: Duration::from_secs(30),
            stream_idle_timeout: Duration::from_secs(45),
        }
    }
}

/// What one refresh changed on disk.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SyncReport {
    pub bar_changed: bool,
    pub ics_changed: bool,
}

/// An actor id is used in file names: accept only a conservative slug.
fn safe_actor_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

/// The actor the token belongs to (`GET /api/v1/auth/me`).
pub fn resolve_actor(cfg: &RemoteConfig) -> Result<String> {
    let me = cfg.get("/api/v1/auth/me")?;
    let id: String = {
        let actor = me
            .get("actor")
            .ok_or_else(|| anyhow!("ogiltigt svar från /auth/me"))?;
        field(actor, "id")?
    };
    if !safe_actor_id(&id) {
        bail!("servern returnerade ett ogiltigt actor-id; vägrar skriva filer");
    }
    Ok(id)
}

/// Writes `bytes` to `path` atomically; returns whether the content changed.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<bool> {
    if std::fs::read(path).is_ok_and(|old| old == bytes) {
        return Ok(false);
    }
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(dir).with_context(|| format!("kan inte skapa {}", dir.display()))?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tmp = dir.join(format!(".{name}.tmp{}", std::process::id()));
    std::fs::write(&tmp, bytes).with_context(|| format!("kan inte skriva {}", tmp.display()))?;
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e).with_context(|| format!("kan inte ersätta {}", path.display()));
    }
    Ok(true)
}

/// One full refresh: `GET /summary` → `bar-<actor>.json`, `GET /caldav/<actor>/calendar.ics` →
/// `calendar-<actor>.ics`. The summary is written first; a failing calendar request (HTTP error)
/// does not undo it, matching the local writer which ignores ICS errors.
pub fn sync_once(cfg: &RemoteConfig, actor: &str, out_dir: &Path) -> Result<SyncReport> {
    if !safe_actor_id(actor) {
        bail!("ogiltigt actor-id '{actor}'");
    }
    let raw = cfg.get("/api/v1/summary")?;
    let summary: SummaryPayload = whole(&raw)?;
    let json = serde_json::to_string_pretty(&summary)?;
    let bar_changed = write_atomic(&out_dir.join(format!("bar-{actor}.json")), json.as_bytes())?;

    let mut ics_changed = false;
    match cfg.get_text(&format!("/caldav/{}/calendar.ics", seg(actor))) {
        Ok(ics) => {
            ics_changed = write_atomic(
                &out_dir.join(format!("calendar-{actor}.ics")),
                ics.as_bytes(),
            )?;
        }
        Err(e) if e.downcast_ref::<ClientError>().is_some() => return Err(e),
        Err(e) => log(&format!("calendar-{actor}.ics ej uppdaterad: {e}")),
    }
    Ok(SyncReport {
        bar_changed,
        ics_changed,
    })
}

fn log(msg: &str) {
    eprintln!("koherent watch: {msg}");
}

enum Msg {
    Event,
    Closed(String),
}

/// Sleeps up to `d` but wakes early when `stop` is set. Returns true when stopped.
fn sleep_unless_stopped(d: Duration, stop: Option<&AtomicBool>) -> bool {
    let end = Instant::now() + d;
    loop {
        if stop.is_some_and(|s| s.load(Ordering::Relaxed)) {
            return true;
        }
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return false;
        }
        std::thread::sleep(left.min(Duration::from_millis(100)));
    }
}

/// Runs until `stop` is set (never, for the systemd service). Reconnects with exponential
/// backoff (`backoff_start` → `backoff_max`) and refreshes the files after every (re)connection.
pub fn run(cfg: &RemoteConfig, opts: &WatchOptions, stop: Option<Arc<AtomicBool>>) -> Result<()> {
    let stop_ref = stop.as_deref();
    let mut backoff = opts.backoff_start;
    log(&format!(
        "följer {} → {}",
        cfg.server(),
        opts.out_dir.display()
    ));
    loop {
        match session(cfg, opts, stop_ref, &mut backoff) {
            Ok(()) => return Ok(()), // stopped
            Err(e) => {
                log(&format!(
                    "{e:#}; ny anslutning om {} s",
                    backoff.as_secs_f32()
                ));
                if sleep_unless_stopped(backoff, stop_ref) {
                    return Ok(());
                }
                backoff = (backoff * 2).min(opts.backoff_max);
            }
        }
    }
}

/// One connection: subscribe first (so nothing is missed), then full refresh, then follow events.
fn session(
    cfg: &RemoteConfig,
    opts: &WatchOptions,
    stop: Option<&AtomicBool>,
    backoff: &mut Duration,
) -> Result<()> {
    let stream: EventStream = cfg.open_event_stream(opts.stream_idle_timeout)?;
    let closer = stream.closer()?;
    let result = follow(cfg, opts, stop, backoff, stream);
    let _ = closer.shutdown(std::net::Shutdown::Both);
    result
}

fn follow(
    cfg: &RemoteConfig,
    opts: &WatchOptions,
    stop: Option<&AtomicBool>,
    backoff: &mut Duration,
    mut stream: EventStream,
) -> Result<()> {
    let actor = resolve_actor(cfg)?;
    let rep = sync_once(cfg, &actor, &opts.out_dir)?;
    // Connected and in sync: the next failure starts from the short delay again.
    *backoff = opts.backoff_start;
    log(&format!(
        "ansluten som {actor} (bar {}, kalender {})",
        if rep.bar_changed {
            "skriven"
        } else {
            "oförändrad"
        },
        if rep.ics_changed {
            "skriven"
        } else {
            "oförändrad"
        }
    ));

    let (tx, rx) = mpsc::channel::<Msg>();
    std::thread::spawn(move || {
        loop {
            match stream.next_event() {
                Ok(Some(_)) => {
                    if tx.send(Msg::Event).is_err() {
                        break;
                    }
                }
                Ok(None) => {
                    let _ = tx.send(Msg::Closed("servern stängde strömmen".to_string()));
                    break;
                }
                Err(e) => {
                    let why = match e.kind() {
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => {
                            "inga data på för länge (död anslutning)".to_string()
                        }
                        _ => e.to_string(),
                    };
                    let _ = tx.send(Msg::Closed(why));
                    break;
                }
            }
        }
    });

    let mut dirty_since: Option<Instant> = None;
    let mut last_event = Instant::now();
    let mut last_sync = Instant::now();
    loop {
        if stop.is_some_and(|s| s.load(Ordering::Relaxed)) {
            return Ok(());
        }
        let now = Instant::now();
        let mut wait = (last_sync + opts.refresh).saturating_duration_since(now);
        if let Some(first) = dirty_since {
            let due = (last_event + opts.debounce).min(first + opts.max_debounce);
            wait = wait.min(due.saturating_duration_since(now));
        }
        // Wake regularly so a stop request is noticed.
        wait = wait.min(Duration::from_millis(250));
        match rx.recv_timeout(wait) {
            Ok(Msg::Event) => {
                let t = Instant::now();
                dirty_since.get_or_insert(t);
                last_event = t;
            }
            Ok(Msg::Closed(why)) => bail!("händelseströmmen avbröts: {why}"),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => bail!("händelseströmmen försvann"),
        }
        let now = Instant::now();
        let debounce_due = dirty_since.is_some_and(|first| {
            now >= last_event + opts.debounce || now >= first + opts.max_debounce
        });
        if debounce_due || now >= last_sync + opts.refresh {
            // Clear the flag first: an event arriving during the request re-arms it.
            dirty_since = None;
            sync_once(cfg, &actor, &opts.out_dir)?;
            last_sync = Instant::now();
        }
    }
}
