//! E11 — vault documents as database records (`contracts/e11-vault-to-db.md`).
//!
//! State and logs that used to live as markdown in the Obsidian vault become rows here:
//! books/chapters (the library), briefings, journal entries, and the text of the planning
//! tables (`cases`, `pillars`, `goals`, `projects`, `contracts`).
//!
//! * **Versions.** Every text lives in its table (`body_md`) and has one row in `text_heads`
//!   (current version number, the raw frontmatter prefix, who wrote it). A database trigger
//!   moves the superseded text to `text_versions` whenever `body_md` changes, so *every* write
//!   path is covered (CLI, REST, MCP, the old `import-vault`). `front_md + body_md` is
//!   byte-identical to the file the text was imported from.
//! * **Search.** FTS5 indexes are kept in step by triggers (external content for the three new
//!   tables, keyed on an explicit integer primary key so `VACUUM` cannot detach them).
//! * **Visibility.** Everything goes through [`Database::can_view_in_org`]: a `private` journal
//!   entry or personal pillar is visible to its owner (and `system`), nobody else.

use crate::db::{Database, DbError, now_iso};
use crate::models::{Actor, Visibility};
use anyhow::{Result, bail};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

/// Kinds of text record, in the order `search` reports them.
pub const RECORD_KINDS: [&str; 8] = [
    "chapter", "briefing", "journal", "case", "pillar", "goal", "project", "contract",
];
/// The five kinds whose entity rows already existed before E11 (the database was already their
/// source for everything but the long text).
pub const PLANNING_KINDS: [&str; 5] = ["case", "pillar", "goal", "project", "contract"];

const FTS_TOKENIZER: &str = "tokenize='unicode61 remove_diacritics 2'";

/// `(kind, table, title column is `title`)`.
pub fn kind_table(kind: &str) -> Result<&'static str> {
    Ok(match kind {
        "chapter" => "chapters",
        "briefing" => "briefings",
        "journal" => "journal_entries",
        "case" => "cases",
        "pillar" => "pillars",
        "goal" => "goals",
        "project" => "projects",
        "contract" => "contracts",
        other => bail!(
            "unknown record kind '{other}' (expected one of: {})",
            RECORD_KINDS.join(", ")
        ),
    })
}

/// Splits a document into its raw frontmatter prefix and the body. `prefix + body == raw`
/// always (so the original file can be rebuilt byte for byte), also when there is no
/// frontmatter (`prefix` is empty) or the file starts with a BOM.
pub fn split_front(raw: &str) -> (&str, &str) {
    let normalized = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    if let Some(rest) = normalized.strip_prefix("---\n")
        && let Some(end_idx) = rest.find("\n---")
    {
        let after = &rest[end_idx + 4..];
        let body = after.strip_prefix('\n').unwrap_or(after);
        return (&raw[..raw.len() - body.len()], body);
    }
    (&raw[..raw.len() - normalized.len()], normalized)
}

pub fn content_hash(text: &str) -> String {
    blake3::hash(text.as_bytes()).to_hex().to_string()
}

/// What `koherent` needs to know about a record to decide who may see it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordMeta {
    pub kind: String,
    pub id: String,
    pub title: String,
    pub owner_id: String,
    pub visibility: String,
    pub assignee_id: Option<String>,
    pub org_id: Option<String>,
    pub updated_at: String,
}

/// A record with its full text.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordView {
    pub kind: String,
    pub id: String,
    pub title: String,
    pub owner_id: String,
    pub visibility: String,
    pub org_id: Option<String>,
    /// Version shown (the current one unless a past version was asked for).
    pub version: i64,
    pub current_version: i64,
    pub source: String,
    pub updated_at: String,
    pub source_path: Option<String>,
    pub front_md: String,
    pub body_md: String,
    /// `front_md + body_md`: what the original file contained.
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VersionInfo {
    /// 0 for a vault snapshot that never became the current text (`state = "vault-diverged"`).
    pub version: i64,
    /// `current`, `superseded` or `vault-diverged`.
    pub state: String,
    pub actor_id: String,
    pub source: String,
    pub created_at: String,
    pub bytes: usize,
    pub content_hash: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchHit {
    pub kind: String,
    pub id: String,
    pub title: String,
    pub snippet: String,
    /// bm25 (lower is better); only comparable within one search.
    pub rank: f64,
    pub owner_id: String,
    pub visibility: String,
    /// Book + author for a chapter, date for a briefing/journal entry.
    pub context: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BookSummary {
    pub id: String,
    pub author: String,
    pub title: String,
    pub year: Option<i64>,
    pub dir_name: String,
    pub chapter_count: i64,
    pub bytes: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChapterSummary {
    pub id: String,
    pub ord: i64,
    pub stem: String,
    pub number: Option<i64>,
    pub title: String,
    pub pages: String,
    pub topics: String,
    pub bytes: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BookDetail {
    #[serde(flatten)]
    pub book: BookSummary,
    pub chapters: Vec<ChapterSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordListItem {
    pub kind: String,
    pub id: String,
    pub title: String,
    pub owner_id: String,
    pub visibility: String,
    pub entry_date: Option<String>,
    pub bytes: i64,
}

/// Turns free text into an FTS5 query: every word is quoted (so punctuation and operators in
/// the text cannot break the syntax), words are AND-ed, and a trailing `*` makes a prefix.
pub fn fts_query(q: &str, raw: bool) -> Result<String> {
    if raw {
        if q.trim().is_empty() {
            bail!("empty search query");
        }
        return Ok(q.to_string());
    }
    let mut parts = Vec::new();
    for tok in q.split_whitespace() {
        let prefix = tok.ends_with('*');
        let cleaned: String = tok.chars().filter(|c| *c != '"' && *c != '*').collect();
        if cleaned.is_empty() {
            continue;
        }
        parts.push(format!("\"{cleaned}\"{}", if prefix { "*" } else { "" }));
    }
    if parts.is_empty() {
        bail!("empty search query");
    }
    Ok(parts.join(" "))
}

fn first_heading(body: &str) -> Option<String> {
    body.lines()
        .map(str::trim)
        .find(|l| l.starts_with('#'))
        .map(|l| l.trim_start_matches('#').trim().to_string())
        .filter(|t| !t.is_empty())
}

pub fn title_of(body: &str, fallback: &str) -> String {
    first_heading(body).unwrap_or_else(|| fallback.to_string())
}

/// The mutable head of a text: version, frontmatter prefix, writer, source, source path, stamp.
pub(crate) type HeadRow = (i64, String, String, String, Option<String>, String);

impl Database {
    pub fn has_fts5(&self) -> bool {
        self.conn
            .query_row("SELECT sqlite_compileoption_used('ENABLE_FTS5')", [], |r| {
                r.get::<_, i64>(0)
            })
            .map(|v| v == 1)
            .unwrap_or(false)
    }

    /// Creates the E11 tables, FTS indexes and triggers. Additive and idempotent.
    pub(crate) fn init_records(&self) -> Result<()> {
        self.conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS books (
                id TEXT PRIMARY KEY,
                author TEXT NOT NULL DEFAULT '',
                title TEXT NOT NULL,
                year INTEGER,
                dir_name TEXT NOT NULL UNIQUE,
                owner_id TEXT NOT NULL DEFAULT 'pierre-emil',
                visibility TEXT NOT NULL DEFAULT 'shared' CHECK(visibility IN ('private','shared')),
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS chapters (
                seq INTEGER PRIMARY KEY,
                id TEXT NOT NULL UNIQUE,
                book_id TEXT NOT NULL REFERENCES books(id) ON DELETE CASCADE,
                ord INTEGER NOT NULL,
                stem TEXT NOT NULL,
                number INTEGER,
                title TEXT NOT NULL,
                pages TEXT NOT NULL DEFAULT '',
                topics TEXT NOT NULL DEFAULT '',
                book_title TEXT NOT NULL DEFAULT '',
                author TEXT NOT NULL DEFAULT '',
                body_md TEXT NOT NULL,
                source_rel TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                UNIQUE(book_id, stem)
            );
            CREATE INDEX IF NOT EXISTS idx_chapters_book ON chapters(book_id, ord);
            CREATE TABLE IF NOT EXISTS briefings (
                seq INTEGER PRIMARY KEY,
                id TEXT NOT NULL UNIQUE,
                owner_id TEXT NOT NULL,
                entry_date TEXT NOT NULL,
                title TEXT NOT NULL DEFAULT '',
                visibility TEXT NOT NULL DEFAULT 'private' CHECK(visibility IN ('private','shared')),
                body_md TEXT NOT NULL,
                source_rel TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                UNIQUE(owner_id, entry_date)
            );
            CREATE TABLE IF NOT EXISTS journal_entries (
                seq INTEGER PRIMARY KEY,
                id TEXT NOT NULL UNIQUE,
                owner_id TEXT NOT NULL,
                kind TEXT NOT NULL,
                entry_date TEXT,
                title TEXT NOT NULL DEFAULT '',
                tags TEXT NOT NULL DEFAULT '',
                visibility TEXT NOT NULL DEFAULT 'private' CHECK(visibility IN ('private','shared')),
                body_md TEXT NOT NULL,
                source_rel TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_journal_owner_date ON journal_entries(owner_id, entry_date);

            -- One row per text: current version, the raw frontmatter prefix of the file it came
            -- from and who wrote the current text.
            CREATE TABLE IF NOT EXISTS text_heads (
                kind TEXT NOT NULL,
                entity_id TEXT NOT NULL,
                version INTEGER NOT NULL DEFAULT 1,
                front_md TEXT NOT NULL DEFAULT '',
                content_hash TEXT,
                actor_id TEXT NOT NULL DEFAULT 'system',
                source TEXT NOT NULL DEFAULT 'db',
                source_path TEXT,
                updated_at TEXT NOT NULL,
                PRIMARY KEY (kind, entity_id)
            );
            -- Superseded texts (replaces Syncthing's `.stversions`). `version = 0` is a vault
            -- snapshot that was never current (the database already held a different text).
            CREATE TABLE IF NOT EXISTS text_versions (
                seq INTEGER PRIMARY KEY AUTOINCREMENT,
                kind TEXT NOT NULL,
                entity_id TEXT NOT NULL,
                version INTEGER NOT NULL,
                front_md TEXT NOT NULL DEFAULT '',
                body_md TEXT NOT NULL,
                content_hash TEXT,
                actor_id TEXT NOT NULL DEFAULT 'system',
                source TEXT NOT NULL DEFAULT 'db',
                created_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_text_versions_entity ON text_versions(kind, entity_id, version);
            -- Who is writing right now (read by the version triggers; set by put_record/import).
            CREATE TABLE IF NOT EXISTS text_ctx (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                actor_id TEXT NOT NULL,
                source TEXT NOT NULL
            );
            ",
        )?;

        for kind in RECORD_KINDS {
            let t = kind_table(kind)?;
            // Archive the superseded text, then bump the head. Fires for every writer.
            self.conn.execute_batch(&format!(
                "
                CREATE TRIGGER IF NOT EXISTS tv_{t}_upd AFTER UPDATE OF body_md ON {t}
                WHEN old.body_md IS NOT new.body_md
                BEGIN
                    INSERT OR IGNORE INTO text_heads(kind, entity_id, version, front_md, actor_id, source, updated_at)
                    VALUES ('{kind}', old.id, 1, '', 'system', 'db', strftime('%Y-%m-%dT%H:%M:%SZ','now'));
                    INSERT INTO text_versions(kind, entity_id, version, front_md, body_md, content_hash, actor_id, source, created_at)
                    SELECT '{kind}', old.id, h.version, h.front_md, old.body_md, h.content_hash, h.actor_id, h.source, h.updated_at
                    FROM text_heads h WHERE h.kind = '{kind}' AND h.entity_id = old.id;
                    UPDATE text_heads SET
                        version = version + 1,
                        content_hash = NULL,
                        actor_id = COALESCE((SELECT actor_id FROM text_ctx WHERE id = 1), 'system'),
                        source = COALESCE((SELECT source FROM text_ctx WHERE id = 1), 'db'),
                        updated_at = strftime('%Y-%m-%dT%H:%M:%SZ','now')
                    WHERE kind = '{kind}' AND entity_id = old.id;
                END;
                CREATE TRIGGER IF NOT EXISTS tv_{t}_del AFTER DELETE ON {t}
                BEGIN
                    DELETE FROM text_heads WHERE kind = '{kind}' AND entity_id = old.id;
                    DELETE FROM text_versions WHERE kind = '{kind}' AND entity_id = old.id;
                END;
                "
            ))?;
        }

        if !self.has_fts5() {
            return Ok(());
        }
        let fresh_chapters = !self.has_table("fts_chapters")?;
        let fresh_briefings = !self.has_table("fts_briefings")?;
        let fresh_journal = !self.has_table("fts_journal")?;
        let fresh_planning = !self.has_table("fts_planning")?;
        self.conn.execute_batch(&format!(
            "
            CREATE VIRTUAL TABLE IF NOT EXISTS fts_chapters USING fts5(
                title, topics, book_title, author, body_md,
                content='chapters', content_rowid='seq', {FTS_TOKENIZER});
            CREATE VIRTUAL TABLE IF NOT EXISTS fts_briefings USING fts5(
                title, body_md, content='briefings', content_rowid='seq', {FTS_TOKENIZER});
            CREATE VIRTUAL TABLE IF NOT EXISTS fts_journal USING fts5(
                title, tags, body_md, content='journal_entries', content_rowid='seq', {FTS_TOKENIZER});
            CREATE VIRTUAL TABLE IF NOT EXISTS fts_planning USING fts5(
                kind UNINDEXED, entity_id UNINDEXED, title, body_md, {FTS_TOKENIZER});

            CREATE TRIGGER IF NOT EXISTS fts_chapters_ai AFTER INSERT ON chapters BEGIN
                INSERT INTO fts_chapters(rowid, title, topics, book_title, author, body_md)
                VALUES (new.seq, new.title, new.topics, new.book_title, new.author, new.body_md);
            END;
            CREATE TRIGGER IF NOT EXISTS fts_chapters_ad AFTER DELETE ON chapters BEGIN
                INSERT INTO fts_chapters(fts_chapters, rowid, title, topics, book_title, author, body_md)
                VALUES ('delete', old.seq, old.title, old.topics, old.book_title, old.author, old.body_md);
            END;
            CREATE TRIGGER IF NOT EXISTS fts_chapters_au AFTER UPDATE ON chapters BEGIN
                INSERT INTO fts_chapters(fts_chapters, rowid, title, topics, book_title, author, body_md)
                VALUES ('delete', old.seq, old.title, old.topics, old.book_title, old.author, old.body_md);
                INSERT INTO fts_chapters(rowid, title, topics, book_title, author, body_md)
                VALUES (new.seq, new.title, new.topics, new.book_title, new.author, new.body_md);
            END;

            CREATE TRIGGER IF NOT EXISTS fts_briefings_ai AFTER INSERT ON briefings BEGIN
                INSERT INTO fts_briefings(rowid, title, body_md) VALUES (new.seq, new.title, new.body_md);
            END;
            CREATE TRIGGER IF NOT EXISTS fts_briefings_ad AFTER DELETE ON briefings BEGIN
                INSERT INTO fts_briefings(fts_briefings, rowid, title, body_md)
                VALUES ('delete', old.seq, old.title, old.body_md);
            END;
            CREATE TRIGGER IF NOT EXISTS fts_briefings_au AFTER UPDATE ON briefings BEGIN
                INSERT INTO fts_briefings(fts_briefings, rowid, title, body_md)
                VALUES ('delete', old.seq, old.title, old.body_md);
                INSERT INTO fts_briefings(rowid, title, body_md) VALUES (new.seq, new.title, new.body_md);
            END;

            CREATE TRIGGER IF NOT EXISTS fts_journal_ai AFTER INSERT ON journal_entries BEGIN
                INSERT INTO fts_journal(rowid, title, tags, body_md) VALUES (new.seq, new.title, new.tags, new.body_md);
            END;
            CREATE TRIGGER IF NOT EXISTS fts_journal_ad AFTER DELETE ON journal_entries BEGIN
                INSERT INTO fts_journal(fts_journal, rowid, title, tags, body_md)
                VALUES ('delete', old.seq, old.title, old.tags, old.body_md);
            END;
            CREATE TRIGGER IF NOT EXISTS fts_journal_au AFTER UPDATE ON journal_entries BEGIN
                INSERT INTO fts_journal(fts_journal, rowid, title, tags, body_md)
                VALUES ('delete', old.seq, old.title, old.tags, old.body_md);
                INSERT INTO fts_journal(rowid, title, tags, body_md) VALUES (new.seq, new.title, new.tags, new.body_md);
            END;
            "
        ))?;
        for kind in PLANNING_KINDS {
            let t = kind_table(kind)?;
            self.conn.execute_batch(&format!(
                "
                CREATE TRIGGER IF NOT EXISTS fts_{t}_ai AFTER INSERT ON {t} BEGIN
                    INSERT INTO fts_planning(kind, entity_id, title, body_md)
                    VALUES ('{kind}', new.id, new.title, new.body_md);
                END;
                CREATE TRIGGER IF NOT EXISTS fts_{t}_au AFTER UPDATE OF title, body_md ON {t}
                WHEN old.title IS NOT new.title OR old.body_md IS NOT new.body_md BEGIN
                    DELETE FROM fts_planning WHERE kind = '{kind}' AND entity_id = old.id;
                    INSERT INTO fts_planning(kind, entity_id, title, body_md)
                    VALUES ('{kind}', new.id, new.title, new.body_md);
                END;
                CREATE TRIGGER IF NOT EXISTS fts_{t}_ad AFTER DELETE ON {t} BEGIN
                    DELETE FROM fts_planning WHERE kind = '{kind}' AND entity_id = old.id;
                END;
                "
            ))?;
        }
        // First time on an existing database: index what is already there.
        if fresh_chapters {
            self.conn.execute(
                "INSERT INTO fts_chapters(fts_chapters) VALUES ('rebuild')",
                [],
            )?;
        }
        if fresh_briefings {
            self.conn.execute(
                "INSERT INTO fts_briefings(fts_briefings) VALUES ('rebuild')",
                [],
            )?;
        }
        if fresh_journal {
            self.conn.execute(
                "INSERT INTO fts_journal(fts_journal) VALUES ('rebuild')",
                [],
            )?;
        }
        if fresh_planning {
            for kind in PLANNING_KINDS {
                let t = kind_table(kind)?;
                self.conn.execute_batch(&format!(
                    "INSERT INTO fts_planning(kind, entity_id, title, body_md)
                     SELECT '{kind}', id, title, body_md FROM {t};"
                ))?;
            }
        }
        Ok(())
    }

    // ---------------------------------------------------------------- metadata & access

    /// Owner/visibility of a record, whether or not `viewer` may see it.
    pub fn record_meta(&self, kind: &str, id: &str) -> Result<Option<RecordMeta>> {
        let sql = match kind {
            "chapter" => {
                "SELECT c.id, c.title, b.owner_id, b.visibility, NULL, NULL, c.updated_at
                 FROM chapters c JOIN books b ON b.id = c.book_id WHERE c.id = ?1"
            }
            "briefing" => {
                "SELECT id, title, owner_id, visibility, NULL, NULL, updated_at FROM briefings WHERE id = ?1"
            }
            "journal" => {
                "SELECT id, title, owner_id, visibility, NULL, NULL, updated_at FROM journal_entries WHERE id = ?1"
            }
            "case" => {
                "SELECT id, title, owner_id, visibility, assignee_id, org_id, updated_at FROM cases WHERE id = ?1"
            }
            "pillar" => {
                "SELECT id, title, owner_id, visibility, NULL, org_id, updated_at FROM pillars WHERE id = ?1"
            }
            "goal" => {
                "SELECT id, title, owner_id, visibility, NULL, org_id, updated_at FROM goals WHERE id = ?1"
            }
            "project" => {
                "SELECT id, title, owner_id, visibility, NULL, org_id, updated_at FROM projects WHERE id = ?1"
            }
            "contract" => {
                "SELECT id, title, owner_id, visibility, NULL, org_id, updated_at FROM contracts WHERE id = ?1"
            }
            other => bail!(
                "unknown record kind '{other}' (expected one of: {})",
                RECORD_KINDS.join(", ")
            ),
        };
        Ok(self
            .conn
            .query_row(sql, params![id], |r| {
                Ok(RecordMeta {
                    kind: kind.to_string(),
                    id: r.get(0)?,
                    title: r.get(1)?,
                    owner_id: r.get(2)?,
                    visibility: r.get(3)?,
                    assignee_id: r.get(4)?,
                    org_id: r.get(5)?,
                    updated_at: r.get(6)?,
                })
            })
            .optional()?)
    }

    pub fn record_visible_to(&self, viewer: &Actor, m: &RecordMeta) -> bool {
        let vis = if m.visibility == "private" {
            Visibility::Private
        } else {
            Visibility::Shared
        };
        self.can_view_in_org(
            viewer,
            &m.owner_id,
            vis,
            m.assignee_id.as_deref(),
            m.org_id.as_deref(),
        )
    }

    /// `briefing 2026-12-09` means the viewer's own briefing of that day.
    fn resolve_record_id(&self, viewer: &Actor, kind: &str, id: &str) -> String {
        if kind == "briefing" && !id.contains(':') {
            return format!("{}:{id}", viewer.id);
        }
        id.to_string()
    }

    /// The record's metadata if `viewer` may see it: `NotFound` when it does not exist,
    /// `Forbidden` when it exists but is not theirs to see.
    pub fn record_access(&self, viewer: &Actor, kind: &str, id: &str) -> Result<RecordMeta> {
        let id = self.resolve_record_id(viewer, kind, id);
        let Some(m) = self.record_meta(kind, &id)? else {
            return Err(DbError::NotFound(format!("{kind} '{id}'")).into());
        };
        if !self.record_visible_to(viewer, &m) {
            return Err(DbError::Forbidden(format!("{kind} '{id}' is private")).into());
        }
        Ok(m)
    }

    pub(crate) fn head(&self, kind: &str, id: &str) -> Result<Option<HeadRow>> {
        Ok(self
            .conn
            .query_row(
                "SELECT version, front_md, actor_id, source, source_path, updated_at
                 FROM text_heads WHERE kind = ?1 AND entity_id = ?2",
                params![kind, id],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                    ))
                },
            )
            .optional()?)
    }

    pub(crate) fn current_body(&self, kind: &str, id: &str) -> Result<String> {
        let t = kind_table(kind)?;
        Ok(self.conn.query_row(
            &format!("SELECT body_md FROM {t} WHERE id = ?1"),
            params![id],
            |r| r.get(0),
        )?)
    }

    // ---------------------------------------------------------------- read

    /// One text, optionally a past version (`version`).
    pub fn get_record(
        &self,
        viewer: &Actor,
        kind: &str,
        id: &str,
        version: Option<i64>,
    ) -> Result<RecordView> {
        let m = self.record_access(viewer, kind, id)?;
        let org_id = m.org_id.clone();
        let body = self.current_body(kind, &m.id)?;
        let (cur_version, front, _actor, source, source_path, updated_at) =
            self.head(kind, &m.id)?.unwrap_or((
                1,
                String::new(),
                "system".into(),
                "db".into(),
                None,
                m.updated_at.clone(),
            ));
        let (version, front_md, body_md, source, updated_at) = match version {
            None => (cur_version, front, body, source, updated_at),
            Some(v) if v == cur_version => (cur_version, front, body, source, updated_at),
            Some(v) => {
                let row: Option<(String, String, String, String)> = self
                    .conn
                    .query_row(
                        "SELECT front_md, body_md, source, created_at FROM text_versions
                         WHERE kind = ?1 AND entity_id = ?2 AND version = ?3 AND version > 0
                         ORDER BY seq DESC LIMIT 1",
                        params![kind, m.id, v],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                    )
                    .optional()?;
                let Some((f, b, s, at)) = row else {
                    return Err(DbError::NotFound(format!(
                        "{kind} '{}' version {v} (current is {cur_version})",
                        m.id
                    ))
                    .into());
                };
                (v, f, b, s, at)
            }
        };
        Ok(RecordView {
            kind: kind.to_string(),
            id: m.id,
            title: m.title,
            owner_id: m.owner_id,
            visibility: m.visibility,
            org_id,
            version,
            current_version: cur_version,
            source,
            updated_at,
            source_path,
            text: format!("{front_md}{body_md}"),
            front_md,
            body_md,
        })
    }

    /// Current state first, then superseded versions (newest first), then vault snapshots that
    /// never became current.
    pub fn record_history(&self, viewer: &Actor, kind: &str, id: &str) -> Result<Vec<VersionInfo>> {
        let m = self.record_access(viewer, kind, id)?;
        let body = self.current_body(kind, &m.id)?;
        let (cur_version, front, actor, source, _p, updated_at) =
            self.head(kind, &m.id)?.unwrap_or((
                1,
                String::new(),
                "system".into(),
                "db".into(),
                None,
                m.updated_at.clone(),
            ));
        let hash = self
            .conn
            .query_row(
                "SELECT content_hash FROM text_heads WHERE kind = ?1 AND entity_id = ?2",
                params![kind, m.id],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten();
        let mut out = vec![VersionInfo {
            version: cur_version,
            state: "current".into(),
            actor_id: actor,
            source,
            created_at: updated_at,
            bytes: front.len() + body.len(),
            content_hash: hash,
        }];
        let mut stmt = self.conn.prepare(
            "SELECT version, actor_id, source, created_at, length(CAST(front_md || body_md AS BLOB)), content_hash
             FROM text_versions WHERE kind = ?1 AND entity_id = ?2
             ORDER BY (version = 0), version DESC, seq DESC",
        )?;
        let rows = stmt.query_map(params![kind, m.id], |r| {
            let version: i64 = r.get(0)?;
            Ok(VersionInfo {
                version,
                state: if version == 0 {
                    "vault-diverged".into()
                } else {
                    "superseded".into()
                },
                actor_id: r.get(1)?,
                source: r.get(2)?,
                created_at: r.get(3)?,
                bytes: r.get::<_, i64>(4)? as usize,
                content_hash: r.get(5)?,
            })
        })?;
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    // ---------------------------------------------------------------- write

    /// Replaces the text of a record (`body_md`; the frontmatter prefix of the original file is
    /// kept). The previous text goes to `text_versions` (trigger). A briefing or journal entry
    /// that does not exist yet is created for the actor. Returns the record after the write.
    pub fn put_record(
        &self,
        actor: &Actor,
        kind: &str,
        id: &str,
        new_body: &str,
        source: &str,
    ) -> Result<RecordView> {
        let id = self.resolve_record_id(actor, kind, id);
        if self.record_meta(kind, &id)?.is_none() {
            return self.create_record(actor, kind, &id, new_body, source);
        }
        let m = self.record_access(actor, kind, &id)?;
        let before = self.current_body(kind, &m.id)?;
        if before == new_body {
            return self.get_record(actor, kind, &m.id, None);
        }
        let t = kind_table(kind)?;
        self.with_text_ctx(&actor.id, source, || {
            self.conn.execute(
                &format!("UPDATE {t} SET body_md = ?1, updated_at = ?2 WHERE id = ?3"),
                params![new_body, now_iso(), m.id],
            )?;
            Ok(())
        })?;
        let v = self.get_record(actor, kind, &m.id, None)?;
        let _ = self.record_event(
            &actor.id,
            "record.updated",
            kind,
            &m.id,
            serde_json::json!({ "version": v.version, "bytes": v.text.len(), "source": source }),
        );
        Ok(v)
    }

    fn create_record(
        &self,
        actor: &Actor,
        kind: &str,
        id: &str,
        body: &str,
        source: &str,
    ) -> Result<RecordView> {
        let ts = now_iso();
        let owner_of = |prefix: &str| -> Result<()> {
            if prefix != actor.id && actor.kind != "system" {
                return Err(DbError::Forbidden(format!(
                    "{kind}s of '{prefix}' can only be written by them"
                ))
                .into());
            }
            Ok(())
        };
        match kind {
            "briefing" => {
                let Some((owner, date)) = id.split_once(':') else {
                    bail!("a new briefing needs a date (YYYY-MM-DD)");
                };
                owner_of(owner)?;
                if crate::queue::parse_ymd(date).is_none() {
                    bail!("'{date}' is not a date (YYYY-MM-DD)");
                }
                self.with_text_ctx(&actor.id, source, || {
                    self.conn.execute(
                        "INSERT INTO briefings (id, owner_id, entry_date, title, visibility, body_md, source_rel, created_at, updated_at)
                         VALUES (?1, ?2, ?3, ?4, 'private', ?5, NULL, ?6, ?6)",
                        params![id, owner, date, title_of(body, date), body, ts],
                    )?;
                    self.set_head(kind, id, 1, "", &actor.id, source, None)?;
                    Ok(())
                })?;
            }
            "journal" => {
                // <owner>:<kind>:<period>
                let mut it = id.splitn(3, ':');
                let (Some(owner), Some(jkind), Some(period)) = (it.next(), it.next(), it.next())
                else {
                    bail!(
                        "a new journal entry needs an id <owner>:<kind>:<period>, e.g. pierre-emil:daily:2026-12-11"
                    );
                };
                owner_of(owner)?;
                let date = period
                    .get(..10)
                    .filter(|d| crate::queue::parse_ymd(d).is_some());
                self.with_text_ctx(&actor.id, source, || {
                    self.conn.execute(
                        "INSERT INTO journal_entries (id, owner_id, kind, entry_date, title, tags, visibility, body_md, source_rel, created_at, updated_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, '', 'private', ?6, NULL, ?7, ?7)",
                        params![id, owner, jkind, date, title_of(body, period), body, ts],
                    )?;
                    self.set_head(kind, id, 1, "", &actor.id, source, None)?;
                    Ok(())
                })?;
            }
            _ => return Err(DbError::NotFound(format!("{kind} '{id}'")).into()),
        }
        let v = self.get_record(actor, kind, id, None)?;
        let _ = self.record_event(
            &actor.id,
            "record.created",
            kind,
            id,
            serde_json::json!({ "version": 1, "bytes": v.text.len(), "source": source }),
        );
        Ok(v)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn set_head(
        &self,
        kind: &str,
        id: &str,
        version: i64,
        front_md: &str,
        actor_id: &str,
        source: &str,
        source_path: Option<&str>,
    ) -> Result<()> {
        let body = self.current_body(kind, id)?;
        self.conn.execute(
            "INSERT INTO text_heads (kind, entity_id, version, front_md, content_hash, actor_id, source, source_path, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(kind, entity_id) DO UPDATE SET
                version = excluded.version, front_md = excluded.front_md,
                content_hash = excluded.content_hash, actor_id = excluded.actor_id,
                source = excluded.source, source_path = excluded.source_path,
                updated_at = excluded.updated_at",
            params![
                kind,
                id,
                version,
                front_md,
                content_hash(&format!("{front_md}{body}")),
                actor_id,
                source,
                source_path,
                now_iso()
            ],
        )?;
        Ok(())
    }

    /// Runs `f` with the version triggers told who is writing.
    pub(crate) fn with_text_ctx<T>(
        &self,
        actor_id: &str,
        source: &str,
        f: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        self.conn.execute(
            "INSERT OR REPLACE INTO text_ctx (id, actor_id, source) VALUES (1, ?1, ?2)",
            params![actor_id, source],
        )?;
        let out = f();
        let _ = self.conn.execute("DELETE FROM text_ctx", []);
        out
    }

    // ---------------------------------------------------------------- books

    fn book_summary_sql() -> &'static str {
        "SELECT b.id, b.author, b.title, b.year, b.dir_name,
                (SELECT COUNT(*) FROM chapters c WHERE c.book_id = b.id),
                (SELECT COALESCE(SUM(length(CAST(c.body_md AS BLOB))), 0) FROM chapters c WHERE c.book_id = b.id)
         FROM books b"
    }

    fn book_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<BookSummary> {
        Ok(BookSummary {
            id: r.get(0)?,
            author: r.get(1)?,
            title: r.get(2)?,
            year: r.get(3)?,
            dir_name: r.get(4)?,
            chapter_count: r.get(5)?,
            bytes: r.get(6)?,
        })
    }

    fn book_visible(&self, viewer: &Actor, book_id: &str) -> bool {
        self.conn
            .query_row(
                "SELECT owner_id, visibility FROM books WHERE id = ?1",
                params![book_id],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()
            .ok()
            .flatten()
            .is_some_and(|(owner, vis)| {
                Self::can_view(
                    viewer,
                    &owner,
                    if vis == "private" {
                        Visibility::Private
                    } else {
                        Visibility::Shared
                    },
                    None,
                )
            })
    }

    pub fn list_books(&self, viewer: &Actor) -> Result<Vec<BookSummary>> {
        let mut stmt = self.conn.prepare(&format!(
            "{} ORDER BY b.author, b.title",
            Self::book_summary_sql()
        ))?;
        let rows = stmt.query_map([], Self::book_from_row)?;
        let mut out = Vec::new();
        for r in rows {
            let b = r?;
            if self.book_visible(viewer, &b.id) {
                out.push(b);
            }
        }
        Ok(out)
    }

    /// A book by exact id, or by a word that matches exactly one book (id, title or author).
    pub fn resolve_book(&self, viewer: &Actor, q: &str) -> Result<String> {
        let books = self.list_books(viewer)?;
        if let Some(b) = books.iter().find(|b| b.id == q) {
            return Ok(b.id.clone());
        }
        let needle = crate::db::slugify(q);
        let hits: Vec<&BookSummary> = books
            .iter()
            .filter(|b| !needle.is_empty() && b.id.contains(&needle))
            .collect();
        match hits.as_slice() {
            [one] => Ok(one.id.clone()),
            [] => Err(DbError::NotFound(format!("book '{q}'")).into()),
            many => Err(DbError::Conflict(format!(
                "'{q}' matches {} books: {}",
                many.len(),
                many.iter()
                    .take(8)
                    .map(|b| b.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
            .into()),
        }
    }

    pub fn get_book(&self, viewer: &Actor, q: &str) -> Result<BookDetail> {
        let id = self.resolve_book(viewer, q)?;
        let book = self.conn.query_row(
            &format!("{} WHERE b.id = ?1", Self::book_summary_sql()),
            params![id],
            Self::book_from_row,
        )?;
        let mut stmt = self.conn.prepare(
            "SELECT id, ord, stem, number, title, pages, topics, length(CAST(body_md AS BLOB))
             FROM chapters WHERE book_id = ?1 ORDER BY ord",
        )?;
        let chapters = stmt
            .query_map(params![book.id], |r| {
                Ok(ChapterSummary {
                    id: r.get(0)?,
                    ord: r.get(1)?,
                    stem: r.get(2)?,
                    number: r.get(3)?,
                    title: r.get(4)?,
                    pages: r.get(5)?,
                    topics: r.get(6)?,
                    bytes: r.get(7)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(BookDetail { book, chapters })
    }

    /// A chapter of a book: by stem (`chapter-03`), by chapter number (`3`) or by full id.
    pub fn get_chapter(
        &self,
        viewer: &Actor,
        book: &str,
        chapter: &str,
        version: Option<i64>,
    ) -> Result<RecordView> {
        let book_id = self.resolve_book(viewer, book)?;
        let by_stem: Option<String> = self
            .conn
            .query_row(
                "SELECT id FROM chapters WHERE book_id = ?1 AND (stem = ?2 OR id = ?2)",
                params![book_id, chapter],
                |r| r.get(0),
            )
            .optional()?;
        let id = match by_stem {
            Some(id) => id,
            None => {
                let n: i64 = chapter.parse().map_err(|_| {
                    DbError::NotFound(format!("chapter '{chapter}' in book '{book_id}'"))
                })?;
                let mut stmt = self.conn.prepare(
                    "SELECT id FROM chapters WHERE book_id = ?1 AND number = ?2 ORDER BY ord",
                )?;
                let ids: Vec<String> = stmt
                    .query_map(params![book_id, n], |r| r.get(0))?
                    .collect::<rusqlite::Result<_>>()?;
                match ids.as_slice() {
                    [one] => one.clone(),
                    [] => {
                        return Err(
                            DbError::NotFound(format!("chapter {n} in book '{book_id}'")).into(),
                        );
                    }
                    many => {
                        return Err(DbError::Conflict(format!(
                            "chapter {n} of '{book_id}' is ambiguous: {}",
                            many.join(", ")
                        ))
                        .into());
                    }
                }
            }
        };
        self.get_record(viewer, "chapter", &id, version)
    }

    // ---------------------------------------------------------------- lists

    /// Briefings, journal entries (newest first) the viewer may see.
    pub fn list_records(
        &self,
        viewer: &Actor,
        kind: &str,
        owner: Option<&str>,
        limit: usize,
    ) -> Result<Vec<RecordListItem>> {
        let sql = match kind {
            "briefing" => {
                "SELECT id, title, owner_id, visibility, entry_date, length(CAST(body_md AS BLOB))
                 FROM briefings ORDER BY entry_date DESC, id"
            }
            "journal" => {
                "SELECT id, title, owner_id, visibility, entry_date, length(CAST(body_md AS BLOB))
                 FROM journal_entries ORDER BY COALESCE(entry_date, '') DESC, id"
            }
            other => bail!("'{other}' cannot be listed (expected briefing or journal)"),
        };
        let mut stmt = self.conn.prepare(sql)?;
        let rows = stmt.query_map([], |r| {
            Ok(RecordListItem {
                kind: kind.to_string(),
                id: r.get(0)?,
                title: r.get(1)?,
                owner_id: r.get(2)?,
                visibility: r.get(3)?,
                entry_date: r.get(4)?,
                bytes: r.get(5)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            let it = r?;
            if owner.is_some_and(|o| o != it.owner_id) {
                continue;
            }
            let meta = RecordMeta {
                kind: kind.to_string(),
                id: it.id.clone(),
                title: it.title.clone(),
                owner_id: it.owner_id.clone(),
                visibility: it.visibility.clone(),
                assignee_id: None,
                org_id: None,
                updated_at: String::new(),
            };
            if self.record_visible_to(viewer, &meta) {
                out.push(it);
                if out.len() >= limit {
                    break;
                }
            }
        }
        Ok(out)
    }

    // ---------------------------------------------------------------- search

    /// Full-text search over books, briefings, journal and planning texts, restricted to what
    /// `viewer` may see. `kinds` empty = everything; accepts `book` (= chapter) and `planning`.
    pub fn search_records(
        &self,
        viewer: &Actor,
        query: &str,
        kinds: &[String],
        limit: usize,
        raw: bool,
    ) -> Result<Vec<SearchHit>> {
        if !self.has_fts5() || !self.has_table("fts_planning")? {
            bail!("full-text search needs SQLite with FTS5");
        }
        let q = fts_query(query, raw)?;
        let mut want: Vec<&str> = Vec::new();
        for k in kinds {
            match k.as_str() {
                "all" | "" => want.extend(RECORD_KINDS),
                "book" | "books" | "chapter" => want.push("chapter"),
                "planning" => want.extend(PLANNING_KINDS),
                "briefings" => want.push("briefing"),
                "cases" => want.push("case"),
                "journal" | "journals" => want.push("journal"),
                other if RECORD_KINDS.contains(&other) => want
                    .push(RECORD_KINDS[RECORD_KINDS.iter().position(|x| *x == other).unwrap_or(0)]),
                other => bail!(
                    "unknown kind '{other}' (expected: book, briefing, journal, planning, {})",
                    RECORD_KINDS.join(", ")
                ),
            }
        }
        if want.is_empty() {
            want.extend(RECORD_KINDS);
        }
        let cap = (limit.max(1) * 12).max(120) as i64;
        let mut hits: Vec<SearchHit> = Vec::new();
        let mut push =
            |this: &Self, kind: &str, id: String, snippet: String, rank: f64, ctx: String| {
                let Ok(Some(m)) = this.record_meta(kind, &id) else {
                    return;
                };
                if !this.record_visible_to(viewer, &m) {
                    return;
                }
                hits.push(SearchHit {
                    kind: kind.to_string(),
                    id,
                    title: m.title,
                    snippet,
                    rank,
                    owner_id: m.owner_id,
                    visibility: m.visibility,
                    context: ctx,
                });
            };

        if want.contains(&"chapter") {
            let mut stmt = self.conn.prepare(
                "SELECT c.id, snippet(fts_chapters, -1, '«', '»', ' … ', 18), bm25(fts_chapters),
                        c.book_title || ' — ' || c.author
                 FROM fts_chapters JOIN chapters c ON c.seq = fts_chapters.rowid
                 WHERE fts_chapters MATCH ?1 ORDER BY bm25(fts_chapters) LIMIT ?2",
            )?;
            let rows = stmt
                .query_map(params![q, cap], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, f64>(2)?,
                        r.get::<_, String>(3)?,
                    ))
                })
                .map_err(fts_err)?;
            for r in rows {
                let (id, sn, rank, ctx) = r.map_err(fts_err)?;
                push(self, "chapter", id, sn, rank, ctx);
            }
        }
        if want.contains(&"briefing") {
            let mut stmt = self.conn.prepare(
                "SELECT b.id, snippet(fts_briefings, -1, '«', '»', ' … ', 18), bm25(fts_briefings), b.entry_date
                 FROM fts_briefings JOIN briefings b ON b.seq = fts_briefings.rowid
                 WHERE fts_briefings MATCH ?1 ORDER BY bm25(fts_briefings) LIMIT ?2",
            )?;
            let rows = stmt
                .query_map(params![q, cap], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, f64>(2)?,
                        r.get::<_, String>(3)?,
                    ))
                })
                .map_err(fts_err)?;
            for r in rows {
                let (id, sn, rank, ctx) = r.map_err(fts_err)?;
                push(self, "briefing", id, sn, rank, ctx);
            }
        }
        if want.contains(&"journal") {
            let mut stmt = self.conn.prepare(
                "SELECT j.id, snippet(fts_journal, -1, '«', '»', ' … ', 18), bm25(fts_journal),
                        j.kind || ' ' || COALESCE(j.entry_date, '')
                 FROM fts_journal JOIN journal_entries j ON j.seq = fts_journal.rowid
                 WHERE fts_journal MATCH ?1 ORDER BY bm25(fts_journal) LIMIT ?2",
            )?;
            let rows = stmt
                .query_map(params![q, cap], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, f64>(2)?,
                        r.get::<_, String>(3)?,
                    ))
                })
                .map_err(fts_err)?;
            for r in rows {
                let (id, sn, rank, ctx) = r.map_err(fts_err)?;
                push(self, "journal", id, sn, rank, ctx);
            }
        }
        let planning: Vec<&str> = want
            .iter()
            .copied()
            .filter(|k| PLANNING_KINDS.contains(k))
            .collect();
        if !planning.is_empty() {
            let mut stmt = self.conn.prepare(
                "SELECT kind, entity_id, snippet(fts_planning, -1, '«', '»', ' … ', 18), bm25(fts_planning)
                 FROM fts_planning WHERE fts_planning MATCH ?1 ORDER BY bm25(fts_planning) LIMIT ?2",
            )?;
            let rows = stmt
                .query_map(params![q, cap * 2], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, f64>(3)?,
                    ))
                })
                .map_err(fts_err)?;
            for r in rows {
                let (kind, id, sn, rank) = r.map_err(fts_err)?;
                if planning.contains(&kind.as_str()) {
                    push(self, &kind, id, sn, rank, String::new());
                }
            }
        }
        hits.sort_by(|a, b| {
            a.rank
                .partial_cmp(&b.rank)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        hits.truncate(limit.max(1));
        Ok(hits)
    }

    /// Row counts, for `import-records` reports and tests.
    pub fn records_counts(&self) -> Result<serde_json::Value> {
        let n = |sql: &str| -> i64 { self.conn.query_row(sql, [], |r| r.get(0)).unwrap_or(0) };
        Ok(serde_json::json!({
            "books": n("SELECT COUNT(*) FROM books"),
            "chapters": n("SELECT COUNT(*) FROM chapters"),
            "briefings": n("SELECT COUNT(*) FROM briefings"),
            "journal_entries": n("SELECT COUNT(*) FROM journal_entries"),
            "cases": n("SELECT COUNT(*) FROM cases"),
            "pillars": n("SELECT COUNT(*) FROM pillars"),
            "goals": n("SELECT COUNT(*) FROM goals"),
            "projects": n("SELECT COUNT(*) FROM projects"),
            "contracts": n("SELECT COUNT(*) FROM contracts"),
            "text_heads": n("SELECT COUNT(*) FROM text_heads"),
            "text_versions": n("SELECT COUNT(*) FROM text_versions"),
        }))
    }

    /// True once `import-records planning` has registered planning texts: from then on the
    /// database is their source and the old `import-vault` must not overwrite them.
    pub fn planning_is_db_sourced(&self) -> bool {
        self.conn
            .query_row(
                "SELECT COUNT(*) FROM text_heads WHERE kind IN ('case','pillar','goal','project','contract') AND source_path IS NOT NULL",
                [],
                |r| r.get::<_, i64>(0),
            )
            .map(|n| n > 0)
            .unwrap_or(false)
    }
}

fn fts_err(e: rusqlite::Error) -> anyhow::Error {
    anyhow::anyhow!("search failed: {e} (use plain words, or --raw for FTS5 syntax)")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_front_rebuilds_the_file() {
        for raw in [
            "---\ntitle: x\n---\n\n# Hej\nbody",
            "---\ntitle: x\n---\nbody",
            "no frontmatter\n",
            "\u{feff}---\na: b\n---\nbody",
            "---\nunterminated\nbody",
            "",
        ] {
            let (f, b) = split_front(raw);
            assert_eq!(format!("{f}{b}"), raw, "{raw:?}");
        }
        let (f, b) = split_front("---\ntitle: x\n---\n\n# Hej");
        assert_eq!(f, "---\ntitle: x\n---\n");
        assert_eq!(b, "\n# Hej");
    }

    #[test]
    fn fts_query_quotes_words() {
        assert_eq!(
            fts_query("sense of coherence", false).unwrap(),
            "\"sense\" \"of\" \"coherence\""
        );
        assert_eq!(fts_query("salut*", false).unwrap(), "\"salut\"*");
        assert_eq!(
            fts_query("a\"b OR c", false).unwrap(),
            "\"ab\" \"OR\" \"c\""
        );
        assert!(fts_query("  ", false).is_err());
    }
}
