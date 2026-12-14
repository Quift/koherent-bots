//! E11 — idempotent import of vault documents into the database records
//! (`contracts/e11-vault-to-db.md` §3). Reads the vault, never writes to it.
//!
//! Four categories: `books` (`knowledge/books/<Author> - <Title>/*.md`), `briefings`
//! (`vault/briefings/YYYY-MM-DD.md`), `journal` (`journaling/**`), `planning` (the texts of
//! `planning/{pillars,goals,contracts,projects,cases}`).

use crate::db::{Database, now_iso, slugify};
use crate::records::{content_hash, split_front, title_of};
use crate::vault::{
    clean_stem, import_case_file, import_contract_file, import_goal_file, import_pillar_file,
    import_project_file, parse_frontmatter_and_body,
};
use anyhow::{Context, Result};
use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

pub const CATEGORIES: [&str; 4] = ["books", "briefings", "journal", "planning"];

#[derive(Debug, Clone, Default)]
pub struct ImportOptions {
    /// Subset of [`CATEGORIES`]; empty = all.
    pub only: Vec<String>,
    /// Do everything, then roll the transaction back.
    pub dry_run: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct CatStats {
    pub files: usize,
    pub created: usize,
    pub updated: usize,
    pub unchanged: usize,
    /// The database already held a different text: it was kept and the file's text saved in the
    /// history (`version 0`).
    pub diverged: usize,
    pub skipped: usize,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct RecordsImportStats {
    pub dry_run: bool,
    pub books: usize,
    pub chapters: CatStats,
    pub briefings: CatStats,
    pub journal: CatStats,
    pub planning: BTreeMap<String, CatStats>,
    /// Planning entities that did not exist in the database and were created from their file.
    pub planning_entities_created: BTreeMap<String, usize>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reg {
    Created,
    Updated,
    Unchanged,
    Diverged,
}

impl CatStats {
    fn add(&mut self, r: Reg) {
        self.files += 1;
        match r {
            Reg::Created => self.created += 1,
            Reg::Updated => self.updated += 1,
            Reg::Unchanged => self.unchanged += 1,
            Reg::Diverged => self.diverged += 1,
        }
    }
}

/// Directories that are never part of the vault's documents (same list as the control counts).
const SKIP_DIRS: [&str; 5] = [".git", "node_modules", ".claude", ".obsidian", ".stfolder"];

pub fn is_skipped_dir(name: &str) -> bool {
    SKIP_DIRS.contains(&name)
}

/// Every `*.md` below `dir`, sorted, without `.git`/`node_modules`/`.claude`/`.obsidian`.
/// Symlinked directories are not followed.
pub fn walk_md(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            let Ok(ft) = e.file_type() else { continue };
            let name = e.file_name().to_string_lossy().to_string();
            if ft.is_dir() {
                if !is_skipped_dir(&name) {
                    stack.push(p);
                }
            } else if ft.is_file() && name.ends_with(".md") {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}

pub fn rel_path(vault: &Path, p: &Path) -> String {
    p.strip_prefix(vault)
        .unwrap_or(p)
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_string())
        .collect::<Vec<_>>()
        .join("/")
}

fn read_text(p: &Path) -> std::result::Result<String, String> {
    let bytes = std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()))?;
    String::from_utf8(bytes).map_err(|_| format!("{}: not valid UTF-8, skipped", p.display()))
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum NatPart {
    Num(u64),
    Txt(String),
}

fn natural_key(s: &str) -> Vec<NatPart> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut digits = false;
    let flush = |cur: &mut String, digits: bool, out: &mut Vec<NatPart>| {
        if cur.is_empty() {
            return;
        }
        if digits {
            out.push(NatPart::Num(cur.parse().unwrap_or(u64::MAX)));
        } else {
            out.push(NatPart::Txt(cur.to_lowercase()));
        }
        cur.clear();
    };
    for ch in s.chars() {
        let d = ch.is_ascii_digit();
        if !cur.is_empty() && d != digits {
            flush(&mut cur, digits, &mut out);
        }
        digits = d;
        cur.push(ch);
    }
    flush(&mut cur, digits, &mut out);
    out
}

fn stem_number(stem: &str) -> Option<i64> {
    let lower = stem.to_lowercase();
    for pre in ["chapter", "part", "kapitel", "chapitre"] {
        if let Some(rest) = lower.strip_prefix(pre) {
            let digits: String = rest
                .trim_start_matches(['-', '_', ' '])
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            if !digits.is_empty() {
                return digits.parse().ok();
            }
        }
    }
    let digits: String = lower.chars().take_while(|c| c.is_ascii_digit()).collect();
    (!digits.is_empty() && lower[digits.len()..].starts_with(['_', '-', ' ']))
        .then(|| digits.parse().ok())
        .flatten()
}

/// Date prefix `YYYY-MM-DD` of a file stem.
fn stem_date(stem: &str) -> Option<String> {
    let d = stem.get(..10)?;
    crate::queue::parse_ymd(d).map(|_| d.to_string())
}

fn unique_id(taken: &mut HashSet<String>, base: String) -> String {
    let mut id = base.clone();
    let mut n = 2;
    while !taken.insert(id.clone()) {
        id = format!("{base}-{n}");
        n += 1;
    }
    id
}

/// Who a briefing is for: `owner:`/`author:` frontmatter, else the person the text addresses.
/// Vault briefings carry no frontmatter and are written to Solveig ("Questions pour toi,
/// Solveig"); a text that names nobody belongs to the vault owner.
pub fn briefing_owner(fm: &std::collections::HashMap<String, String>, body: &str) -> String {
    for key in ["owner", "author"] {
        if let Some(v) = fm.get(key).map(|v| v.to_lowercase())
            && matches!(v.as_str(), "solveig" | "pierre-emil")
        {
            return v;
        }
    }
    if body.contains("Solveig") && !body.contains("Pierre-Emil") {
        "solveig".into()
    } else {
        "pierre-emil".into()
    }
}

/// Owner of a journal file from its path (`…/<person>/…`), frontmatter or file name.
pub fn journal_owner(
    rel_in_journal: &str,
    fm: &std::collections::HashMap<String, String>,
) -> String {
    for seg in rel_in_journal.split('/') {
        if matches!(seg, "solveig" | "pierre-emil") {
            return seg.to_string();
        }
    }
    for key in ["owner", "author"] {
        if let Some(v) = fm.get(key).map(|v| v.to_lowercase())
            && matches!(v.as_str(), "solveig" | "pierre-emil")
        {
            return v;
        }
    }
    let lower = rel_in_journal.to_lowercase();
    if lower.contains("solveig") {
        "solveig".into()
    } else {
        "pierre-emil".into()
    }
}

fn journal_kind(rel_in_journal: &str) -> String {
    match rel_in_journal.split('/').next() {
        Some(d) if rel_in_journal.contains('/') => match d {
            "daily" => "daily".into(),
            "weekly" => "weekly".into(),
            "monthly" => "monthly".into(),
            "quarterly" => "quarterly".into(),
            "reviews" => "review".into(),
            "chapters" => "chapter".into(),
            other => slugify(other),
        },
        _ => "note".into(),
    }
}

impl Database {
    /// Registers the file text `raw` as the text of `kind`/`id` (whose entity row already holds
    /// a body). See contract §4 for the rules.
    pub(crate) fn register_text(&self, kind: &str, id: &str, raw: &str, rel: &str) -> Result<Reg> {
        let (front, body) = split_front(raw);
        let hash = content_hash(raw);
        let cur = self.current_body(kind, id)?;
        match self.head(kind, id)? {
            None => {
                if cur == body {
                    self.set_head(kind, id, 1, front, "system", "vault", Some(rel))?;
                    Ok(Reg::Created)
                } else {
                    // The database already has its own text for this entity (it was the
                    // source before E11): keep it, save the file's text in the history.
                    self.set_head(kind, id, 1, front, "system", "db", Some(rel))?;
                    self.snapshot_vault_text(kind, id, front, body, &hash)?;
                    Ok(Reg::Diverged)
                }
            }
            Some((_ver, hfront, _actor, hsource, hpath, _upd)) => {
                if format!("{hfront}{cur}") == raw {
                    if hpath.as_deref() != Some(rel) {
                        self.conn.execute(
                            "UPDATE text_heads SET source_path = ?1 WHERE kind = ?2 AND entity_id = ?3",
                            params![rel, kind, id],
                        )?;
                    }
                    return Ok(Reg::Unchanged);
                }
                if hsource != "vault" {
                    // Edited in the database since the first import: the database wins.
                    return if self.snapshot_vault_text(kind, id, front, body, &hash)? {
                        Ok(Reg::Diverged)
                    } else {
                        Ok(Reg::Unchanged)
                    };
                }
                let t = crate::records::kind_table(kind)?;
                if cur != body {
                    self.with_text_ctx("system", "vault", || {
                        self.conn.execute(
                            &format!("UPDATE {t} SET body_md = ?1, updated_at = ?2 WHERE id = ?3"),
                            params![body, now_iso(), id],
                        )?;
                        Ok(())
                    })?;
                }
                self.conn.execute(
                    "UPDATE text_heads SET front_md = ?1, content_hash = ?2, source_path = ?3
                     WHERE kind = ?4 AND entity_id = ?5",
                    params![front, hash, rel, kind, id],
                )?;
                Ok(Reg::Updated)
            }
        }
    }

    /// Saves a vault text that is not the current one. Returns false when the history already
    /// holds exactly this text (nothing added).
    fn snapshot_vault_text(
        &self,
        kind: &str,
        id: &str,
        front: &str,
        body: &str,
        hash: &str,
    ) -> Result<bool> {
        let known: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM text_versions WHERE kind = ?1 AND entity_id = ?2 AND front_md = ?3 AND body_md = ?4",
            params![kind, id, front, body],
            |r| r.get(0),
        )?;
        if known > 0 {
            return Ok(false);
        }
        self.conn.execute(
            "INSERT INTO text_versions (kind, entity_id, version, front_md, body_md, content_hash, actor_id, source, created_at)
             VALUES (?1, ?2, 0, ?3, ?4, ?5, 'system', 'vault-diverged', ?6)",
            params![kind, id, front, body, hash, now_iso()],
        )?;
        Ok(true)
    }

    /// True when the exact file text `raw` is held by the database for `kind`/`id`: as the
    /// current text, a superseded version or a saved vault snapshot. This is what makes a
    /// vault file safe to remove.
    pub fn holds_exact_text(&self, kind: &str, id: &str, raw: &str) -> bool {
        let (front, body) = split_front(raw);
        let Ok(cur) = self.current_body(kind, id) else {
            return false;
        };
        if let Ok(Some((_v, hfront, ..))) = self.head(kind, id)
            && format!("{hfront}{cur}") == raw
        {
            return true;
        }
        self.conn
            .query_row(
                "SELECT COUNT(*) FROM text_versions WHERE kind = ?1 AND entity_id = ?2 AND front_md = ?3 AND body_md = ?4",
                params![kind, id, front, body],
                |r| r.get::<_, i64>(0),
            )
            .map(|n| n > 0)
            .unwrap_or(false)
    }
}

pub fn import_records(
    db: &Database,
    vault: &Path,
    opts: &ImportOptions,
) -> Result<RecordsImportStats> {
    for c in &opts.only {
        if !CATEGORIES.contains(&c.as_str()) {
            anyhow::bail!(
                "unknown category '{c}' (expected one of: {})",
                CATEGORIES.join(", ")
            );
        }
    }
    let want = |c: &str| opts.only.is_empty() || opts.only.iter().any(|o| o == c);
    let mut stats = RecordsImportStats {
        dry_run: opts.dry_run,
        ..Default::default()
    };
    db.conn.execute_batch("BEGIN IMMEDIATE")?;
    let res = (|| -> Result<()> {
        if want("planning") {
            import_planning(db, vault, &mut stats)?;
        }
        if want("books") {
            import_books(db, vault, &mut stats)?;
        }
        if want("briefings") {
            import_briefings(db, vault, &mut stats)?;
        }
        if want("journal") {
            import_journal(db, vault, &mut stats)?;
        }
        Ok(())
    })();
    match res {
        Ok(()) if !opts.dry_run => {
            db.conn.execute_batch("COMMIT")?;
            let _ = db.record_event(
                "system",
                "records.imported",
                "vault",
                &vault.display().to_string(),
                serde_json::to_value(&stats)?,
            );
        }
        Ok(()) => db.conn.execute_batch("ROLLBACK")?,
        Err(e) => {
            let _ = db.conn.execute_batch("ROLLBACK");
            return Err(e);
        }
    }
    Ok(stats)
}

// ------------------------------------------------------------------ books

fn import_books(db: &Database, vault: &Path, stats: &mut RecordsImportStats) -> Result<()> {
    let root = vault.join("knowledge/books");
    let Ok(rd) = std::fs::read_dir(&root) else {
        stats
            .warnings
            .push(format!("{}: not found, books skipped", root.display()));
        return Ok(());
    };
    let mut dirs: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    let ts = now_iso();
    let mut taken_books: HashSet<String> = HashSet::new();
    for dir in dirs {
        let Some(dir_name) = dir.file_name().map(|n| n.to_string_lossy().to_string()) else {
            continue;
        };
        let files = walk_md(&dir);
        if files.is_empty() {
            continue;
        }
        let (author, title) = match dir_name.split_once(" - ") {
            Some((a, t)) => (a.trim().to_string(), t.trim().to_string()),
            None => (String::new(), dir_name.clone()),
        };
        // Stable id: reuse the id the directory already has in the database.
        let existing: Option<String> = db
            .conn
            .query_row(
                "SELECT id FROM books WHERE dir_name = ?1",
                params![dir_name],
                |r| r.get(0),
            )
            .ok();
        let book_id = match existing {
            Some(id) => {
                taken_books.insert(id.clone());
                id
            }
            None => {
                let mut base = slugify(&dir_name);
                if base.is_empty() {
                    base = "bok".into();
                }
                // Avoid colliding with another directory's id already in the database.
                let mut id = unique_id(&mut taken_books, base);
                while db
                    .conn
                    .query_row(
                        "SELECT COUNT(*) FROM books WHERE id = ?1",
                        params![id],
                        |r| r.get::<_, i64>(0),
                    )
                    .unwrap_or(0)
                    > 0
                {
                    id = unique_id(&mut taken_books, format!("{id}-x"));
                }
                id
            }
        };

        struct Ch {
            path: PathBuf,
            stem: String,
            raw: String,
        }
        let mut chapters: Vec<Ch> = Vec::new();
        for f in files {
            let rel_in_book = rel_path(&dir, &f);
            let stem = rel_in_book.trim_end_matches(".md").to_string();
            match read_text(&f) {
                Ok(raw) => chapters.push(Ch { path: f, stem, raw }),
                Err(w) => {
                    stats.chapters.skipped += 1;
                    stats.warnings.push(w);
                }
            }
        }
        chapters.sort_by_key(|c| natural_key(&c.stem));
        let year = chapters.iter().find_map(|c| {
            parse_frontmatter_and_body(&c.raw)
                .0
                .get("year")
                .and_then(|y| y.parse::<i64>().ok())
        });
        db.conn.execute(
            "INSERT INTO books (id, author, title, year, dir_name, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)
             ON CONFLICT(id) DO UPDATE SET author = excluded.author, title = excluded.title,
                year = excluded.year, updated_at = excluded.updated_at
             WHERE books.author IS NOT excluded.author OR books.title IS NOT excluded.title
                OR books.year IS NOT excluded.year",
            params![book_id, author, title, year, dir_name, ts],
        )?;
        stats.books += 1;

        let mut taken: HashSet<String> = HashSet::new();
        for (ord, ch) in chapters.iter().enumerate() {
            let (fm, body) = parse_frontmatter_and_body(&ch.raw);
            let slug = {
                let s = slugify(&ch.stem);
                if s.is_empty() {
                    format!("kapitel-{ord}")
                } else {
                    s
                }
            };
            let id = format!("{book_id}:{}", unique_id(&mut taken, slug));
            let ctitle = fm
                .get("title")
                .filter(|t| !t.is_empty())
                .cloned()
                .unwrap_or_else(|| title_of(body, &ch.stem));
            let number = fm
                .get("chapter")
                .and_then(|n| n.trim().parse::<i64>().ok())
                .or_else(|| stem_number(&ch.stem));
            let pages = fm.get("pages").cloned().unwrap_or_default();
            let topics = fm
                .get("topics")
                .map(|t| t.trim_matches(['[', ']']).replace(',', " "))
                .unwrap_or_default();
            let rel = rel_path(vault, &ch.path);
            db.conn.execute(
                "INSERT INTO chapters (id, book_id, ord, stem, number, title, pages, topics, book_title, author, body_md, source_rel, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?13)
                 ON CONFLICT(id) DO UPDATE SET ord = excluded.ord, stem = excluded.stem,
                    number = excluded.number, title = excluded.title, pages = excluded.pages,
                    topics = excluded.topics, book_title = excluded.book_title,
                    author = excluded.author, source_rel = excluded.source_rel
                 WHERE chapters.ord IS NOT excluded.ord OR chapters.stem IS NOT excluded.stem
                    OR chapters.number IS NOT excluded.number OR chapters.title IS NOT excluded.title
                    OR chapters.pages IS NOT excluded.pages OR chapters.topics IS NOT excluded.topics
                    OR chapters.book_title IS NOT excluded.book_title OR chapters.author IS NOT excluded.author
                    OR chapters.source_rel IS NOT excluded.source_rel",
                params![
                    id, book_id, ord as i64, ch.stem, number, ctitle, pages, topics, title, author,
                    body, rel, ts
                ],
            )?;
            let r = db.register_text("chapter", &id, &ch.raw, &rel)?;
            stats.chapters.add(r);
        }
    }
    Ok(())
}

// ------------------------------------------------------------------ briefings

fn import_briefings(db: &Database, vault: &Path, stats: &mut RecordsImportStats) -> Result<()> {
    let dir = vault.join("vault/briefings");
    let ts = now_iso();
    for f in walk_md(&dir) {
        let Some(stem) = clean_stem(&f) else { continue };
        let Some(date) = stem_date(&stem).filter(|d| d.len() == stem.len()) else {
            stats.briefings.skipped += 1;
            stats.warnings.push(format!(
                "{}: file name is not YYYY-MM-DD, skipped",
                f.display()
            ));
            continue;
        };
        let raw = match read_text(&f) {
            Ok(r) => r,
            Err(w) => {
                stats.briefings.skipped += 1;
                stats.warnings.push(w);
                continue;
            }
        };
        let (fm, body) = parse_frontmatter_and_body(&raw);
        let owner = briefing_owner(&fm, body);
        let id = format!("{owner}:{date}");
        let rel = rel_path(vault, &f);
        db.conn.execute(
            "INSERT INTO briefings (id, owner_id, entry_date, title, visibility, body_md, source_rel, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, 'private', ?5, ?6, ?7, ?7)
             ON CONFLICT(id) DO UPDATE SET title = excluded.title, source_rel = excluded.source_rel
             WHERE briefings.title IS NOT excluded.title OR briefings.source_rel IS NOT excluded.source_rel",
            params![id, owner, date, title_of(body, &date), body, rel, ts],
        )?;
        let r = db.register_text("briefing", &id, &raw, &rel)?;
        stats.briefings.add(r);
    }
    Ok(())
}

// ------------------------------------------------------------------ journal

fn import_journal(db: &Database, vault: &Path, stats: &mut RecordsImportStats) -> Result<()> {
    let dir = vault.join("journaling");
    let ts = now_iso();
    let mut taken: HashSet<String> = HashSet::new();
    for f in walk_md(&dir) {
        let rel_in = rel_path(&dir, &f);
        let raw = match read_text(&f) {
            Ok(r) => r,
            Err(w) => {
                stats.journal.skipped += 1;
                stats.warnings.push(w);
                continue;
            }
        };
        let (fm, body) = parse_frontmatter_and_body(&raw);
        let owner = journal_owner(&rel_in, &fm);
        let kind = journal_kind(&rel_in);
        let stem = clean_stem(&f).unwrap_or_default();
        let entry_date = fm
            .get("date")
            .and_then(|d| d.get(..10))
            .filter(|d| crate::queue::parse_ymd(d).is_some())
            .map(str::to_string)
            .or_else(|| stem_date(&stem));
        let mut slug = slugify(&stem);
        if slug.is_empty() {
            slug = "anteckning".into();
        }
        // Stable across runs: the id the file already has wins.
        let rel = rel_path(vault, &f);
        let existing: Option<String> = db
            .conn
            .query_row(
                "SELECT id FROM journal_entries WHERE source_rel = ?1",
                params![rel],
                |r| r.get(0),
            )
            .ok();
        let id = match existing {
            Some(id) => {
                taken.insert(id.clone());
                id
            }
            None => unique_id(&mut taken, format!("{owner}:{kind}:{slug}")),
        };
        let tags = fm
            .get("tags")
            .map(|t| t.trim_matches(['[', ']']).replace(',', " "))
            .unwrap_or_default();
        db.conn.execute(
            "INSERT INTO journal_entries (id, owner_id, kind, entry_date, title, tags, visibility, body_md, source_rel, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'private', ?7, ?8, ?9, ?9)
             ON CONFLICT(id) DO UPDATE SET kind = excluded.kind, entry_date = excluded.entry_date,
                title = excluded.title, tags = excluded.tags, source_rel = excluded.source_rel
             WHERE journal_entries.kind IS NOT excluded.kind
                OR journal_entries.entry_date IS NOT excluded.entry_date
                OR journal_entries.title IS NOT excluded.title
                OR journal_entries.tags IS NOT excluded.tags
                OR journal_entries.source_rel IS NOT excluded.source_rel",
            params![
                id,
                owner,
                kind,
                entry_date,
                title_of(body, &stem),
                tags,
                body,
                rel,
                ts
            ],
        )?;
        let r = db.register_text("journal", &id, &raw, &rel)?;
        stats.journal.add(r);
    }
    Ok(())
}

// ------------------------------------------------------------------ planning

/// `(kind, table, vault sub-directory, recursive)` in dependency order.
const PLANNING_SETS: [(&str, &str, &str, bool); 5] = [
    ("pillar", "pillars", "pillars", false),
    ("goal", "goals", "goals", false),
    ("contract", "contracts", "contracts", false),
    ("project", "projects", "projects", false),
    ("case", "cases", "cases", true),
];

/// The planning files the importer owns (everything the purge list may map to a record).
pub fn planning_files(vault: &Path, subdir: &str, recursive: bool) -> Vec<PathBuf> {
    let dir = vault.join("planning").join(subdir);
    let files = if recursive {
        walk_md(&dir)
    } else {
        std::fs::read_dir(&dir)
            .map(|rd| {
                let mut v: Vec<PathBuf> = rd
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.is_file() && p.extension().is_some_and(|x| x == "md"))
                    .collect();
                v.sort();
                v
            })
            .unwrap_or_default()
    };
    files
        .into_iter()
        .filter(|p| {
            !p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n == "inbox.md" || n.contains("sync-conflict"))
        })
        .collect()
}

fn entity_exists(db: &Database, table: &str, id: &str) -> bool {
    db.conn
        .query_row(
            &format!("SELECT COUNT(*) FROM {table} WHERE id = ?1"),
            params![id],
            |r| r.get::<_, i64>(0),
        )
        .map(|n| n > 0)
        .unwrap_or(false)
}

fn import_planning(db: &Database, vault: &Path, stats: &mut RecordsImportStats) -> Result<()> {
    let ts = now_iso();
    let mut pending_after: Vec<(String, Vec<String>)> = Vec::new();
    let mut work: Vec<(&str, &str, PathBuf)> = Vec::new();
    for (kind, table, sub, recursive) in PLANNING_SETS {
        for p in planning_files(vault, sub, recursive) {
            work.push((kind, table, p));
        }
    }
    let f0 = vault.join("ai/f0-coherent-work.md");
    if f0.is_file() {
        work.insert(0, ("pillar", "pillars", f0));
    }
    for (kind, table, path) in work {
        let Some(stem) = clean_stem(&path) else {
            continue;
        };
        let cat = stats.planning.entry(kind.to_string()).or_default();
        let raw = match read_text(&path) {
            Ok(r) => r,
            Err(w) => {
                cat.skipped += 1;
                stats.warnings.push(w);
                continue;
            }
        };
        if !entity_exists(db, table, &stem) {
            let created = match kind {
                "pillar" => import_pillar_file(db, &path, &stem, &ts),
                "goal" => import_goal_file(db, &path, &stem, &ts),
                "contract" => import_contract_file(db, &path, &stem, &ts),
                "project" => import_project_file(db, vault, &path, &stem, None, &ts),
                _ => import_case_file(
                    db,
                    &path,
                    &stem,
                    None,
                    &ts,
                    &mut pending_after,
                    &mut stats.warnings,
                )
                .map(|_| ()),
            };
            match created {
                Ok(()) => {
                    *stats
                        .planning_entities_created
                        .entry(kind.to_string())
                        .or_default() += 1
                }
                Err(e) => {
                    let cat = stats.planning.entry(kind.to_string()).or_default();
                    cat.skipped += 1;
                    stats
                        .warnings
                        .push(format!("{kind} {}: {e:#}", path.display()));
                    continue;
                }
            }
        }
        let rel = rel_path(vault, &path);
        let r = db
            .register_text(kind, &stem, &raw, &rel)
            .with_context(|| format!("registering {kind} {stem}"))?;
        stats.planning.entry(kind.to_string()).or_default().add(r);
    }
    for (case_id, after) in &pending_after {
        stats
            .warnings
            .extend(db.apply_imported_after(case_id, after)?);
    }
    Ok(())
}

// ------------------------------------------------------------------ purge list (§8)

/// The class `purge-records` assigns to a vault file. Deletion is never performed by the tool;
/// the list is a proposal a human approves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum PurgeClass {
    /// The file's exact text is held by a record (current, superseded or diverged snapshot).
    #[serde(rename = "record")]
    Record,
    /// A skill cites the file as its source (or carries the same name): the skill is the truth.
    #[serde(rename = "skill-duplicate")]
    SkillDuplicate,
    /// In an imported category, but the exact text is not held by any record: a human reviews it.
    #[serde(rename = "review")]
    Review,
    /// Outside the imported categories: stays in the vault.
    #[serde(rename = "keep")]
    Keep,
    /// Proposal only (D4): `sync/hermes` moves out of the Obsidian vault to its own folder.
    #[serde(rename = "move-out")]
    MoveOut,
}

#[derive(Debug, Clone, Serialize)]
pub struct PurgeEntry {
    /// Vault-relative path (forward slashes).
    pub path: String,
    pub class: PurgeClass,
    /// Record id (`chapter <id>` …), `skill <name>` or the review reason.
    pub detail: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct PurgeList {
    pub vault: String,
    pub entries: Vec<PurgeEntry>,
    pub total_md: usize,
    pub record: usize,
    pub skill_duplicate: usize,
    pub review: usize,
    pub keep: usize,
    pub move_out: usize,
    /// `keep + review`: the md files left in the vault after approval (move-out counts as left,
    /// since the move is a separate proposal).
    pub remaining_after: usize,
    pub warnings: Vec<String>,
}

/// Where a file's exact text is preserved, for the `record` detail string.
fn holds_where(db: &Database, kind: &str, id: &str, raw: &str) -> Option<&'static str> {
    let (front, body) = split_front(raw);
    let cur = db.current_body(kind, id).ok()?;
    if let Ok(Some((_v, hfront, ..))) = db.head(kind, id)
        && format!("{hfront}{cur}") == raw
    {
        return Some("aktuell text");
    }
    let in_versions: i64 = db
        .conn
        .query_row(
            "SELECT COUNT(*) FROM text_versions WHERE kind = ?1 AND entity_id = ?2 AND front_md = ?3 AND body_md = ?4",
            params![kind, id, front, body],
            |r| r.get(0),
        )
        .unwrap_or(0);
    if in_versions > 0 {
        let diverged: i64 = db
            .conn
            .query_row(
                "SELECT COUNT(*) FROM text_versions WHERE kind = ?1 AND entity_id = ?2 AND version = 0 AND front_md = ?3 AND body_md = ?4",
                params![kind, id, front, body],
                |r| r.get(0),
            )
            .unwrap_or(0);
        return Some(if diverged > 0 {
            "divergent ögonblicksbild (databasens text är nyare)"
        } else {
            "ersatt version"
        });
    }
    None
}

/// Name and md text of every skill (`sync/hermes/skills/<kat>/<namn>/`), used to find files a
/// skill already owns (`skill-duplicate`).
fn skill_sources(vault: &Path) -> Vec<(String, String)> {
    let root = vault.join("sync/hermes/skills");
    let mut out = Vec::new();
    let Ok(cats) = std::fs::read_dir(&root) else {
        return out;
    };
    for cat in cats.flatten().map(|e| e.path()) {
        let Ok(names) = std::fs::read_dir(&cat) else {
            continue;
        };
        for dir in names.flatten().map(|e| e.path()) {
            if !dir.is_dir() {
                continue;
            }
            let Some(name) = dir.file_name().map(|n| n.to_string_lossy().to_string()) else {
                continue;
            };
            let mut text = String::new();
            for f in walk_md(&dir) {
                if let Ok(t) = std::fs::read_to_string(&f) {
                    text.push_str(&t);
                    text.push('\n');
                }
            }
            out.push((name, text));
        }
    }
    out
}

/// Builds the purge proposal: walks the whole vault and classifies every md-file. Read-only.
pub fn purge_list(db: &Database, vault: &Path) -> Result<PurgeList> {
    let mut out = PurgeList {
        vault: vault.display().to_string(),
        ..Default::default()
    };
    let skills = skill_sources(vault);

    // Category membership, same traversal rules as the import.
    let register = |out: &mut PurgeList, class: PurgeClass, entry: PurgeEntry| {
        match class {
            PurgeClass::Record => out.record += 1,
            PurgeClass::SkillDuplicate => out.skill_duplicate += 1,
            PurgeClass::Review => out.review += 1,
            PurgeClass::Keep => out.keep += 1,
            PurgeClass::MoveOut => out.move_out += 1,
        }
        out.entries.push(entry);
    };

    for f in walk_md(vault) {
        let rel = rel_path(vault, &f);
        out.total_md += 1;
        let file_name = f
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        if file_name == "inbox.md" || file_name.contains("sync-conflict") {
            register(
                &mut out,
                PurgeClass::Keep,
                PurgeEntry {
                    path: rel,
                    class: PurgeClass::Keep,
                    detail: "undantagen (inbox/sync-conflict)".into(),
                },
            );
            continue;
        }
        let raw = match read_text(&f) {
            Ok(r) => r,
            Err(w) => {
                out.warnings.push(w);
                register(
                    &mut out,
                    PurgeClass::Review,
                    PurgeEntry {
                        path: rel,
                        class: PurgeClass::Review,
                        detail: "kunde inte läsas som UTF-8".into(),
                    },
                );
                continue;
            }
        };

        // sync/hermes: never records (D4) — proposal to move out of Obsidian.
        if rel.starts_with("sync/hermes/") {
            register(
                &mut out,
                PurgeClass::MoveOut,
                PurgeEntry {
                    path: rel,
                    class: PurgeClass::MoveOut,
                    detail: "förslag: egen Syncthing-mapp utanför valvet (D4)".into(),
                },
            );
            continue;
        }

        // Books: chapters/<dir>/<stem> -> chapter id via books.dir_name + chapters.stem.
        if let Some(rest) = rel.strip_prefix("knowledge/books/") {
            let dir_name = rest.split('/').next().unwrap_or("");
            let stem = rest.trim_end_matches(".md")[dir_name.len() + 1..].to_string();
            let id: Option<String> = db
                .conn
                .query_row(
                    "SELECT c.id FROM chapters c JOIN books b ON b.id = c.book_id
                     WHERE b.dir_name = ?1 AND c.stem = ?2",
                    params![dir_name, stem],
                    |r| r.get(0),
                )
                .optional()?;
            let entry = match id
                .as_deref()
                .and_then(|i| holds_where(db, "chapter", i, &raw).map(|w| (i, w)))
            {
                Some((id, w)) => PurgeEntry {
                    path: rel,
                    class: PurgeClass::Record,
                    detail: format!("chapter {id} ({w})"),
                },
                None => PurgeEntry {
                    path: rel,
                    class: PurgeClass::Review,
                    detail: "inga exakt matchande kapitelposter".into(),
                },
            };
            let class = entry.class;
            register(&mut out, class, entry);
            continue;
        }

        // Briefings.
        if let Some(stem) = rel
            .strip_prefix("vault/briefings/")
            .and_then(|s| s.strip_suffix(".md"))
        {
            let (fm, body) = parse_frontmatter_and_body(&raw);
            let entry = match stem_date(stem).filter(|d| d.len() == stem.len()) {
                Some(date) => {
                    let id = format!("{}:{date}", briefing_owner(&fm, body));
                    match holds_where(db, "briefing", &id, &raw) {
                        Some(w) => PurgeEntry {
                            path: rel,
                            class: PurgeClass::Record,
                            detail: format!("briefing {id} ({w})"),
                        },
                        None => PurgeEntry {
                            path: rel,
                            class: PurgeClass::Review,
                            detail: format!("briefing {id}: texten matchar inte posten"),
                        },
                    }
                }
                None => PurgeEntry {
                    path: rel,
                    class: PurgeClass::Review,
                    detail: "filnamnet är inte YYYY-MM-DD".into(),
                },
            };
            let class = entry.class;
            register(&mut out, class, entry);
            continue;
        }

        // Journal.
        if rel.starts_with("journaling/") {
            let id: Option<String> = db
                .conn
                .query_row(
                    "SELECT id FROM journal_entries WHERE source_rel = ?1",
                    params![rel],
                    |r| r.get(0),
                )
                .optional()?;
            let entry = match id
                .as_deref()
                .and_then(|i| holds_where(db, "journal", i, &raw).map(|w| (i, w)))
            {
                Some((id, w)) => PurgeEntry {
                    path: rel,
                    class: PurgeClass::Record,
                    detail: format!("journal {id} ({w})"),
                },
                None => PurgeEntry {
                    path: rel,
                    class: PurgeClass::Review,
                    detail: "ingen exakt matchande journalpost".into(),
                },
            };
            let class = entry.class;
            register(&mut out, class, entry);
            continue;
        }

        // Planning (+ ai/f0-coherent-work.md as a pillar).
        let planning_kind = if rel == "ai/f0-coherent-work.md" {
            Some("pillar")
        } else {
            PLANNING_SETS.iter().find_map(|(kind, _t, sub, recursive)| {
                let prefix = format!("planning/{sub}/");
                let rest = rel.strip_prefix(&prefix)?;
                if !rest.ends_with(".md") {
                    return None;
                }
                if !recursive && rest.contains('/') {
                    return None;
                }
                Some(*kind)
            })
        };
        if let Some(kind) = planning_kind {
            let stem = rel
                .rsplit('/')
                .next()
                .unwrap_or("")
                .trim_end_matches(".md")
                .to_string();
            let entry = match holds_where(db, kind, &stem, &raw) {
                Some(w) => PurgeEntry {
                    path: rel,
                    class: PurgeClass::Record,
                    detail: format!("{kind} {stem} ({w})"),
                },
                None => PurgeEntry {
                    path: rel,
                    class: PurgeClass::Review,
                    detail: format!("{kind} {stem}: texten matchar inte posten"),
                },
            };
            let class = entry.class;
            register(&mut out, class, entry);
            continue;
        }

        // ai/ och ai-fr/: dubblett när en skill citerar filen eller bär samma namn.
        if rel.starts_with("ai/") || rel.starts_with("ai-fr/") {
            let stem_slug = slugify(file_name.trim_end_matches(".md"));
            let parent_slug = f
                .parent()
                .and_then(|p| p.file_name())
                .map(|n| slugify(&n.to_string_lossy()))
                .unwrap_or_default();
            let cited = skills.iter().find(|(_n, text)| text.contains(&rel));
            let named = skills
                .iter()
                .find(|(n, _)| *n == stem_slug)
                .or_else(|| skills.iter().find(|(n, _)| *n == parent_slug));
            let entry = match (cited, named) {
                (Some((name, _)), _) => PurgeEntry {
                    path: rel,
                    class: PurgeClass::SkillDuplicate,
                    detail: format!("dubblett av skill {name} (skillen citerar filen)"),
                },
                (None, Some((name, _))) => PurgeEntry {
                    path: rel,
                    class: PurgeClass::SkillDuplicate,
                    detail: format!("dubblett av skill {name} (samma namn)"),
                },
                (None, None) => PurgeEntry {
                    path: rel,
                    class: PurgeClass::Review,
                    detail: "ingen skill citerar eller namnmatchar".into(),
                },
            };
            let class = entry.class;
            register(&mut out, class, entry);
            continue;
        }

        register(
            &mut out,
            PurgeClass::Keep,
            PurgeEntry {
                path: rel,
                class: PurgeClass::Keep,
                detail: "utanför de importerade kategorierna".into(),
            },
        );
    }
    out.remaining_after = out.keep + out.review;
    Ok(out)
}

/// Renders the purge list as markdown (the approval document, contract §8).
pub fn purge_list_markdown(list: &PurgeList) -> String {
    use std::fmt::Write as _;
    let mut s = String::new();
    let _ = writeln!(s, "# Utrensning av valvet — förslag (E11, kontrakt §8)\n");
    let _ = writeln!(s, "Valv: `{}`\n", list.vault);
    let _ = writeln!(s, "| Klass | Antal | Vad som händer efter godkännande |");
    let _ = writeln!(s, "|---|---|---|");
    let _ = writeln!(
        s,
        "| `record` | {} | filens exakta text finns som post — tas bort ur valvet |",
        list.record
    );
    let _ = writeln!(
        s,
        "| `skill-duplicate` | {} | skillen är sanningen — tas bort |",
        list.skill_duplicate
    );
    let _ = writeln!(
        s,
        "| `move-out` (förslag) | {} | `sync/hermes` flyttas till egen Syncthing-mapp |",
        list.move_out
    );
    let _ = writeln!(
        s,
        "| `review` | {} | granskas en och en av människan (ligger kvar tills dess) |",
        list.review
    );
    let _ = writeln!(
        s,
        "| `keep` | {} | utanför kategorierna — ligger kvar |",
        list.keep
    );
    let _ = writeln!(
        s,
        "\n**md-filer totalt: {} — kvar i valvet efter godkännande: {}** (keep + review)\n",
        list.total_md, list.remaining_after
    );
    if !list.warnings.is_empty() {
        let _ = writeln!(s, "## Varningar\n");
        for w in &list.warnings {
            let _ = writeln!(s, "- {w}");
        }
        let _ = writeln!(s);
    }
    for (class, title) in [
        (PurgeClass::Review, "review — granskas en och en"),
        (
            PurgeClass::Record,
            "record — tas bort (texten finns som post)",
        ),
        (
            PurgeClass::SkillDuplicate,
            "skill-duplicate — tas bort (skillen är sanningen)",
        ),
        (
            PurgeClass::MoveOut,
            "move-out — förslag, utförs inte av E11",
        ),
        (PurgeClass::Keep, "keep — ligger kvar"),
    ] {
        let _ = writeln!(s, "## {title}\n");
        let _ = writeln!(s, "| Fil | Detalj |\n|---|---|");
        for e in list.entries.iter().filter(|e| e.class == class) {
            let _ = writeln!(s, "| `{}` | {} |", e.path, e.detail);
        }
        let _ = writeln!(s);
    }
    s
}
