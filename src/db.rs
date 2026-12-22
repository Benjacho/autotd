//! SQLite storage: todos, their progress log, and the Jira mirror.

use anyhow::{bail, Context, Result};
use chrono::Local;
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::Serialize;
use std::path::PathBuf;

pub const STATUSES: [&str; 3] = ["todo", "doing", "done"];

#[derive(Debug, Clone, Serialize)]
pub struct Todo {
    pub id: i64,
    pub title: String,
    /// Description for the person reviewing the list: short and plain.
    pub notes: String,
    /// Working context for the assistant: paths, queries, technical detail. Hidden by default in the view.
    pub meta: String,
    /// todo | doing | done
    pub status: String,
    pub project: Option<String>,
    /// internal | jira
    pub source: String,
    pub jira_key: Option<String>,
    pub jira_status: Option<String>,
    /// new | indeterminate | done
    pub jira_status_category: Option<String>,
    /// When the issue entered its current Jira status category (for DORA cycle time).
    pub jira_status_since: Option<String>,
    pub jira_updated_at: Option<String>,
    pub jira_url: Option<String>,
    /// YYYY-MM-DD the item was planned for; before today and not done = carried over.
    pub planned_for: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub done_at: Option<String>,
    /// Position within the list; lower comes first. Defaults to the id.
    pub ord: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct LogEntry {
    pub id: i64,
    pub todo_id: i64,
    pub at: String,
    pub author: String,
    /// note (written by someone) | event (recorded automatically)
    pub kind: String,
    pub text: String,
}

/// The written brief for one day: a short narrative recap and focus, composed by the assistant.
#[derive(Debug, Clone, Serialize)]
pub struct Brief {
    pub day: String,
    /// Plain version, shown in the terminal.
    pub text: String,
    /// Optional richer version for the web page: an HTML fragment, may hold inline SVG.
    pub html: Option<String>,
    pub author: String,
    pub updated_at: String,
}

/// One line of the brief history.
#[derive(Debug, Clone, Serialize)]
pub struct BriefEntry {
    pub day: String,
    pub headline: String,
    pub updated_at: String,
    pub earlier_versions: i64,
}

/// First sentence of a brief's body, skipping headings.
fn headline(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with('#')).unwrap_or("");
    let line = line.trim_start_matches("- ");
    match line.find(". ") {
        Some(i) => line[..=i].to_string(),
        None => line.to_string(),
    }
}

/// One stretch of continuous work, as seen by `td watch`.
#[derive(Debug, Clone, Serialize)]
pub struct Focus {
    pub start: String,
    pub end: String,
}

/// A note written when a work block ended, to read on coming back.
#[derive(Debug, Clone, Serialize)]
pub struct Recap {
    pub since: String,
    pub until: String,
    pub text: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Project {
    pub name: Option<String>,
    pub todo: i64,
    pub doing: i64,
    pub done: i64,
    pub last_activity: String,
    /// The outcome this project is for, in the person's words.
    pub goal: Option<String>,
    /// YYYY-MM-DD the goal is due, when it has a date.
    pub due: Option<String>,
    pub north_star: bool,
}

/// What a project is for: (name, serves the north star, goal, due).
pub type ProjectGoal = (String, bool, Option<String>, Option<String>);

/// What one AI coding session set out to do and where it stands, kept up to date as the session goes.
/// `done`, `decisions`, `findings` and `open` hold one item per line.
#[derive(Debug, Clone, Default, Serialize)]
pub struct SessionState {
    pub id: String,
    /// claude | agy
    pub source: String,
    pub cwd: String,
    /// Folder name of the repository the session ran in.
    pub repo: String,
    pub branch: Option<String>,
    pub started_at: String,
    /// The last request or reply that was read into this state.
    pub last_at: String,
    pub todo_id: Option<i64>,
    pub project: Option<String>,
    pub title: String,
    pub intent: String,
    pub done: String,
    pub decisions: String,
    /// Facts learned along the way that someone continuing would otherwise have to rediscover.
    pub findings: String,
    pub open: String,
    pub updated_at: String,
}

/// What is remembered about one git repository. `shipped`, `in_flight`, `open` and `facts` hold one item per line.
#[derive(Debug, Clone, Default, Serialize)]
pub struct RepoState {
    pub name: String,
    pub path: String,
    pub project: Option<String>,
    pub summary: String,
    pub shipped: String,
    pub in_flight: String,
    pub open: String,
    /// Read from git at the last scan, no model involved: branches not merged, edits not committed.
    pub facts: String,
    /// Origin remote URL read during repo scan (no git subprocess needed later).
    pub remote_url: String,
    /// Newest commit or edit seen.
    pub last_at: String,
    /// When the written memory (summary, shipped, in flight, open) was last brought up to date.
    pub digested_at: String,
    pub updated_at: String,
}

/// One of the person's own commits, kept so the work stays searchable after the branch is gone.
#[derive(Debug, Clone, Serialize)]
pub struct Commit {
    pub repo: String,
    pub sha: String,
    pub at: String,
    pub branch: String,
    pub subject: String,
    pub files: i64,
    pub added: i64,
    pub removed: i64,
}

/// One search result from the memory.
#[derive(Debug, Clone, Serialize)]
pub struct Hit {
    /// session | repo | commit
    pub kind: String,
    pub id: String,
    pub repo: String,
    pub at: String,
    pub title: String,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    Today,
    Backlog,
    /// Everything not done, grouped by project.
    Open,
    Jira,
    Done,
    All,
}

impl View {
    pub fn parse(s: &str) -> Result<View> {
        Ok(match s {
            "today" => View::Today,
            "backlog" => View::Backlog,
            "open" => View::Open,
            "jira" => View::Jira,
            "done" => View::Done,
            "all" => View::All,
            other => bail!("unknown view '{other}' (today, open, backlog, jira, done, all)"),
        })
    }
}

/// A Jira issue as fed to the mirror, from the REST API or from stdin/MCP.
#[derive(Debug, Clone, serde::Deserialize)]
pub struct JiraIssue {
    pub key: String,
    pub summary: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub status_category: Option<String>,
    #[serde(default)]
    pub status_since: Option<String>,
    #[serde(default)]
    pub updated_at: Option<String>,
    #[serde(default)]
    pub done: bool,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub project: Option<String>,
}

/// A GitHub pull request authored by the user, tracked for DORA hygiene and Jira correlation.
#[derive(Debug, Clone, Serialize, serde::Deserialize)]
pub struct PullRequest {
    pub url: String,
    pub repo: String,
    pub repo_full: String,
    pub number: i64,
    pub title: String,
    /// OPEN | MERGED | CLOSED
    pub state: String,
    pub is_draft: bool,
    pub branch: String,
    #[serde(default)]
    pub body: String,
    pub created_at: String,
    pub updated_at: String,
    pub merged_at: Option<String>,
    pub first_commit_at: Option<String>,
    pub review_decision: Option<String>,
    pub review_count: i64,
    pub additions: i64,
    pub deletions: i64,
    pub jira_key: Option<String>,
    #[serde(default)]
    pub jira_keys: Vec<String>,
    pub linked_manually: bool,
    pub synced_at: String,
}

impl PullRequest {
    /// All distinct uppercase Jira keys linked to this PR (preserving order).
    pub fn all_jira_keys(&self) -> Vec<String> {
        let mut out = Vec::new();
        for k in &self.jira_keys {
            let up = k.trim().to_uppercase();
            if !up.is_empty() && !out.contains(&up) {
                out.push(up);
            }
        }
        if let Some(k) = &self.jira_key {
            let up = k.trim().to_uppercase();
            if !up.is_empty() && !out.contains(&up) {
                out.push(up);
            }
        }
        out
    }

    pub fn is_linked_to(&self, key: &str) -> bool {
        let up = key.trim().to_uppercase();
        self.all_jira_keys().iter().any(|k| k == &up)
    }

    pub fn jira_keys_label(&self) -> Option<String> {
        let keys = self.all_jira_keys();
        if keys.is_empty() { None } else { Some(keys.join(", ")) }
    }
}

/// A persisted team/product standup or weekly impact report stored in the local ledger.
#[derive(Debug, Clone, Serialize)]
pub struct ReportRecord {
    pub id: i64,
    /// standup | week
    pub kind: String,
    pub period_start: String,
    pub period_end: String,
    pub model: String,
    pub text: String,
    pub created_at: String,
}

pub struct Db {
    conn: Connection,
}

/// "today", "tomorrow" or YYYY-MM-DD → YYYY-MM-DD.
pub fn parse_day(s: &str) -> Result<String> {
    let now = Local::now().date_naive();
    Ok(match s.trim().to_lowercase().as_str() {
        "today" => now,
        "tomorrow" => now + chrono::Days::new(1),
        "yesterday" => now - chrono::Days::new(1),
        other => chrono::NaiveDate::parse_from_str(other, "%Y-%m-%d")
            .with_context(|| format!("'{other}' is not today, tomorrow, yesterday or YYYY-MM-DD"))?,
    }
    .format("%Y-%m-%d")
    .to_string())
}

/// Like `parse_day`, for looking back: a weekday name means the most recent one before today.
pub fn parse_past_day(s: &str) -> Result<String> {
    let now = Local::now().date_naive();
    match s.trim().to_lowercase().parse::<chrono::Weekday>() {
        Ok(wd) => Ok((1..=7u64)
            .map(|n| now - chrono::Days::new(n))
            .find(|d| chrono::Datelike::weekday(d) == wd)
            .expect("one in seven")
            .format("%Y-%m-%d")
            .to_string()),
        Err(_) => parse_day(s),
    }
}

pub fn today() -> String {
    Local::now().format("%Y-%m-%d").to_string()
}

fn now() -> String {
    Local::now().format("%Y-%m-%dT%H:%M:%S%:z").to_string()
}

pub fn data_dir() -> PathBuf {
    if let Ok(p) = std::env::var("TD_HOME") {
        return PathBuf::from(p);
    }
    dirs::data_dir().unwrap_or_else(|| PathBuf::from(".")).join("td")
}

const COLS: &str = "id,title,notes,status,project,source,jira_key,jira_status,jira_url,planned_for,created_at,updated_at,done_at,meta,COALESCE(ord,id),jira_status_category,jira_status_since,jira_updated_at";

fn row_to_todo(r: &Row) -> rusqlite::Result<Todo> {
    Ok(Todo {
        id: r.get(0)?,
        title: r.get(1)?,
        notes: r.get(2)?,
        status: r.get(3)?,
        project: r.get(4)?,
        source: r.get(5)?,
        jira_key: r.get(6)?,
        jira_status: r.get(7)?,
        jira_url: r.get(8)?,
        planned_for: r.get(9)?,
        created_at: r.get(10)?,
        updated_at: r.get(11)?,
        done_at: r.get(12)?,
        meta: r.get(13)?,
        ord: r.get(14)?,
        jira_status_category: r.get(15)?,
        jira_status_since: r.get(16)?,
        jira_updated_at: r.get(17)?,
    })
}

impl Db {
    pub fn open() -> Result<Db> {
        Db::open_at(&data_dir())
    }

    /// Open (and create or upgrade) the database in `dir`.
    pub fn open_at(dir: &std::path::Path) -> Result<Db> {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        let conn = Connection::open(dir.join("td.db"))?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             CREATE TABLE IF NOT EXISTS todos(
               id INTEGER PRIMARY KEY AUTOINCREMENT,
               title TEXT NOT NULL,
               notes TEXT NOT NULL DEFAULT '',
               status TEXT NOT NULL DEFAULT 'todo',
               project TEXT,
               source TEXT NOT NULL DEFAULT 'internal',
               jira_key TEXT UNIQUE,
               jira_status TEXT,
               jira_url TEXT,
               planned_for TEXT,
               created_at TEXT NOT NULL,
               updated_at TEXT NOT NULL,
               done_at TEXT);
             CREATE TABLE IF NOT EXISTS log(
               id INTEGER PRIMARY KEY AUTOINCREMENT,
               todo_id INTEGER NOT NULL REFERENCES todos(id) ON DELETE CASCADE,
               at TEXT NOT NULL,
               author TEXT NOT NULL,
               kind TEXT NOT NULL DEFAULT 'note',
               text TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS focus(
               id INTEGER PRIMARY KEY AUTOINCREMENT,
               start TEXT NOT NULL,
               end TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS sample(
               at TEXT NOT NULL,
               app TEXT NOT NULL,
               todo_id INTEGER,
               secs INTEGER NOT NULL);
             CREATE INDEX IF NOT EXISTS sample_at ON sample(at);
             CREATE TABLE IF NOT EXISTS project_meta(
               name TEXT PRIMARY KEY COLLATE NOCASE,
               north_star INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE IF NOT EXISTS recap(
               id INTEGER PRIMARY KEY AUTOINCREMENT,
               since TEXT NOT NULL,
               until TEXT NOT NULL,
               text TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS brief(
               day TEXT PRIMARY KEY,
               text TEXT NOT NULL,
               author TEXT NOT NULL,
               updated_at TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS brief_version(
               id INTEGER PRIMARY KEY AUTOINCREMENT,
               day TEXT NOT NULL,
               text TEXT NOT NULL,
               html TEXT,
               author TEXT NOT NULL,
               updated_at TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS session(
               id TEXT PRIMARY KEY,
               source TEXT NOT NULL,
               cwd TEXT NOT NULL DEFAULT '',
               repo TEXT NOT NULL DEFAULT '',
               branch TEXT,
               started_at TEXT NOT NULL,
               last_at TEXT NOT NULL,
               todo_id INTEGER,
               project TEXT,
               title TEXT NOT NULL DEFAULT '',
               intent TEXT NOT NULL DEFAULT '',
               done TEXT NOT NULL DEFAULT '',
               decisions TEXT NOT NULL DEFAULT '',
               open TEXT NOT NULL DEFAULT '',
               updated_at TEXT NOT NULL,
               findings TEXT NOT NULL DEFAULT '');
             CREATE INDEX IF NOT EXISTS session_last ON session(last_at);
             CREATE TABLE IF NOT EXISTS repo(
               name TEXT PRIMARY KEY COLLATE NOCASE,
               path TEXT NOT NULL,
               project TEXT,
               summary TEXT NOT NULL DEFAULT '',
               shipped TEXT NOT NULL DEFAULT '',
               in_flight TEXT NOT NULL DEFAULT '',
               open TEXT NOT NULL DEFAULT '',
               facts TEXT NOT NULL DEFAULT '',
               last_at TEXT NOT NULL DEFAULT '',
               digested_at TEXT NOT NULL DEFAULT '',
               updated_at TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS commit_log(
               repo TEXT NOT NULL COLLATE NOCASE,
               sha TEXT NOT NULL,
               at TEXT NOT NULL,
               branch TEXT NOT NULL DEFAULT '',
               subject TEXT NOT NULL,
               files INTEGER NOT NULL DEFAULT 0,
               added INTEGER NOT NULL DEFAULT 0,
               removed INTEGER NOT NULL DEFAULT 0,
               seen_at TEXT NOT NULL DEFAULT '',
               PRIMARY KEY(repo, sha));
             CREATE INDEX IF NOT EXISTS commit_at ON commit_log(at);
             CREATE VIRTUAL TABLE IF NOT EXISTS memory_fts USING fts5(
               kind UNINDEXED, ref UNINDEXED, repo, at UNINDEXED, title, body,
               tokenize='unicode61 remove_diacritics 2');
             CREATE TABLE IF NOT EXISTS pull_request(
               url TEXT PRIMARY KEY,
               repo TEXT NOT NULL COLLATE NOCASE,
               repo_full TEXT NOT NULL,
               number INTEGER NOT NULL,
               title TEXT NOT NULL,
               state TEXT NOT NULL,
               is_draft INTEGER NOT NULL DEFAULT 0,
               branch TEXT NOT NULL DEFAULT '',
               created_at TEXT NOT NULL,
               updated_at TEXT NOT NULL,
               merged_at TEXT,
               first_commit_at TEXT,
               review_decision TEXT,
               review_count INTEGER NOT NULL DEFAULT 0,
               additions INTEGER NOT NULL DEFAULT 0,
               deletions INTEGER NOT NULL DEFAULT 0,
               jira_key TEXT,
               linked_manually INTEGER NOT NULL DEFAULT 0,
               synced_at TEXT NOT NULL);
             CREATE INDEX IF NOT EXISTS pr_updated ON pull_request(updated_at);
             CREATE INDEX IF NOT EXISTS pr_jira ON pull_request(jira_key);
             CREATE TABLE IF NOT EXISTS pr_jira_link(
               pr_url TEXT NOT NULL,
               jira_key TEXT NOT NULL COLLATE NOCASE,
               linked_manually INTEGER NOT NULL DEFAULT 0,
               linked_at TEXT NOT NULL,
               PRIMARY KEY(pr_url, jira_key));
             CREATE INDEX IF NOT EXISTS pr_jira_link_key ON pr_jira_link(jira_key);
             CREATE TABLE IF NOT EXISTS dora_notified(
               alert_key TEXT NOT NULL,
               day TEXT NOT NULL,
               notified_at TEXT NOT NULL,
               PRIMARY KEY(alert_key, day));
             CREATE TABLE IF NOT EXISTS dora_dismissed(
               alert_key TEXT PRIMARY KEY,
               dismissed_at TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS dora_auto_created(
               pr_url TEXT PRIMARY KEY,
               jira_key TEXT NOT NULL,
               created_at TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS dora_branch_jira(
               repo TEXT NOT NULL COLLATE NOCASE,
               branch TEXT NOT NULL COLLATE NOCASE,
               jira_key TEXT NOT NULL,
               created_at TEXT NOT NULL,
               PRIMARY KEY(repo, branch));
             CREATE TABLE IF NOT EXISTS dora_remote_linked(
               pr_url TEXT NOT NULL,
               jira_key TEXT NOT NULL COLLATE NOCASE,
               linked_at TEXT NOT NULL,
               PRIMARY KEY(pr_url, jira_key));
             CREATE TABLE IF NOT EXISTS report_log(
               id INTEGER PRIMARY KEY AUTOINCREMENT,
               kind TEXT NOT NULL,
               period_start TEXT NOT NULL,
               period_end TEXT NOT NULL,
               model TEXT NOT NULL,
               text TEXT NOT NULL,
               created_at TEXT NOT NULL);
             PRAGMA foreign_keys=ON;",
        )?;
        let has_meta = conn.prepare("SELECT 1 FROM pragma_table_info('todos') WHERE name='meta'")?.exists([])?;
        let has_ord = conn.prepare("SELECT 1 FROM pragma_table_info('todos') WHERE name='ord'")?.exists([])?;
        if !has_ord {
            conn.execute("ALTER TABLE todos ADD COLUMN ord REAL", [])?;
        }
        let sample_label = conn.prepare("SELECT 1 FROM pragma_table_info('sample') WHERE name='label'")?.exists([])?;
        if !sample_label {
            // set when the time was labelled from session context instead of a task in progress
            conn.execute_batch("ALTER TABLE sample ADD COLUMN project TEXT; ALTER TABLE sample ADD COLUMN label TEXT;")?;
        }
        let brief_html = conn.prepare("SELECT 1 FROM pragma_table_info('brief') WHERE name='html'")?.exists([])?;
        if !brief_html {
            conn.execute("ALTER TABLE brief ADD COLUMN html TEXT", [])?;
        }
        if !has_meta {
            conn.execute("ALTER TABLE todos ADD COLUMN meta TEXT NOT NULL DEFAULT ''", [])?;
        }
        let session_findings = conn.prepare("SELECT 1 FROM pragma_table_info('session') WHERE name='findings'")?.exists([])?;
        if !session_findings {
            conn.execute("ALTER TABLE session ADD COLUMN findings TEXT NOT NULL DEFAULT ''", [])?;
        }
        let project_goal = conn.prepare("SELECT 1 FROM pragma_table_info('project_meta') WHERE name='goal'")?.exists([])?;
        if !project_goal {
            conn.execute_batch("ALTER TABLE project_meta ADD COLUMN goal TEXT; ALTER TABLE project_meta ADD COLUMN due TEXT;")?;
        }
        let has_jira_cat = conn.prepare("SELECT 1 FROM pragma_table_info('todos') WHERE name='jira_status_category'")?.exists([])?;
        if !has_jira_cat {
            conn.execute_batch(
                "ALTER TABLE todos ADD COLUMN jira_status_category TEXT;
                 ALTER TABLE todos ADD COLUMN jira_status_since TEXT;
                 ALTER TABLE todos ADD COLUMN jira_updated_at TEXT;",
            )?;
        }
        let has_remote_url = conn.prepare("SELECT 1 FROM pragma_table_info('repo') WHERE name='remote_url'")?.exists([])?;
        if !has_remote_url {
            conn.execute("ALTER TABLE repo ADD COLUMN remote_url TEXT NOT NULL DEFAULT ''", [])?;
        }
        let has_pr_body = conn.prepare("SELECT 1 FROM pragma_table_info('pull_request') WHERE name='body'")?.exists([])?;
        if !has_pr_body {
            conn.execute("ALTER TABLE pull_request ADD COLUMN body TEXT NOT NULL DEFAULT ''", [])?;
        }
        // Backfill legacy single-key pull_request.jira_key links into the N:N pr_jira_link table
        conn.execute(
            "INSERT OR IGNORE INTO pr_jira_link(pr_url, jira_key, linked_manually, linked_at)
             SELECT url, UPPER(jira_key), linked_manually, synced_at
             FROM pull_request
             WHERE jira_key IS NOT NULL AND TRIM(jira_key) != ''",
            [],
        )?;
        Ok(Db { conn })
    }

    pub fn get(&self, id: i64) -> Result<Todo> {
        self.conn
            .query_row(&format!("SELECT {COLS} FROM todos WHERE id=?1"), [id], row_to_todo)
            .optional()?
            .with_context(|| format!("no todo #{id}"))
    }

    /// Accepts a numeric id ("12", "#12") or a Jira key ("PROJ-123").
    pub fn resolve(&self, reference: &str) -> Result<Todo> {
        let r = reference.trim().trim_start_matches('#');
        if let Ok(id) = r.parse::<i64>() {
            return self.get(id);
        }
        self.conn
            .query_row(
                &format!("SELECT {COLS} FROM todos WHERE jira_key=?1 COLLATE NOCASE"),
                [r],
                row_to_todo,
            )
            .optional()?
            .with_context(|| format!("no todo matching '{reference}'"))
    }

    pub fn add(&self, title: &str, notes: &str, project: Option<&str>, plan_today: bool, author: &str) -> Result<Todo> {
        let title = title.trim();
        if title.is_empty() {
            bail!("title is empty");
        }
        let n = now();
        let planned = plan_today.then(today);
        self.conn.execute(
            "INSERT INTO todos(title,notes,project,planned_for,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,?5)",
            params![title, notes, clean(project), planned, n],
        )?;
        let id = self.conn.last_insert_rowid();
        self.event(id, author, if plan_today { "created, planned for today" } else { "created" })?;
        self.get(id)
    }

    pub fn list(&self, view: View, project: Option<&str>) -> Result<Vec<Todo>> {
        let t = today();
        let (filter, order) = match view {
            // carried over first, then today's open items, then what was finished today
            View::Today => (
                "(status!='done' AND planned_for IS NOT NULL AND planned_for<=?1) OR (status='done' AND substr(done_at,1,10)=?1)",
                "status='done', planned_for, status!='doing', COALESCE(ord,id)",
            ),
            View::Backlog => (
                "status!='done' AND planned_for IS NULL AND source='internal' AND ?1=?1",
                "status!='doing', COALESCE(project,'~'), COALESCE(ord,id)",
            ),
            View::Open => ("status!='done' AND ?1=?1", "COALESCE(project,'~') COLLATE NOCASE, COALESCE(ord,id)"),
            View::Jira => (
                "status!='done' AND source='jira' AND ?1=?1",
                "status!='doing', jira_key",
            ),
            View::Done => ("status='done' AND ?1=?1", "done_at DESC"),
            View::All => ("?1=?1", "status='done', status!='doing', COALESCE(ord,id)"),
        };
        let sql = format!(
            "SELECT {COLS} FROM todos WHERE ({filter}) AND (?2 IS NULL OR project=?2 COLLATE NOCASE OR (?2='(none)' AND project IS NULL)) ORDER BY {order} LIMIT 500"
        );
        let mut st = self.conn.prepare(&sql)?;
        let rows = st.query_map(params![t, clean(project)], row_to_todo)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn set_status(&self, id: i64, status: &str, author: &str) -> Result<Todo> {
        if !STATUSES.contains(&status) {
            bail!("unknown status '{status}' (todo, doing, done)");
        }
        let before = self.get(id)?;
        if before.status == status {
            return Ok(before);
        }
        self.event(id, author, &format!("{} → {status}", before.status))?;
        let n = now();
        let done_at = (status == "done").then(|| n.clone());
        self.conn.execute(
            "UPDATE todos SET status=?1, done_at=?2, updated_at=?3 WHERE id=?4",
            params![status, done_at, n, id],
        )?;
        self.get(id)
    }

    pub fn set_title(&self, id: i64, title: &str) -> Result<Todo> {
        if title.trim().is_empty() {
            bail!("title is empty");
        }
        self.conn.execute("UPDATE todos SET title=?1, updated_at=?2 WHERE id=?3", params![title.trim(), now(), id])?;
        self.get(id)
    }

    pub fn set_notes(&self, id: i64, notes: &str) -> Result<Todo> {
        self.conn.execute("UPDATE todos SET notes=?1, updated_at=?2 WHERE id=?3", params![notes.trim(), now(), id])?;
        self.get(id)
    }

    pub fn set_meta(&self, id: i64, meta: &str) -> Result<Todo> {
        self.conn.execute("UPDATE todos SET meta=?1, updated_at=?2 WHERE id=?3", params![meta.trim(), now(), id])?;
        self.get(id)
    }

    /// Mark whether work on a project counts toward the north star.
    pub fn set_north_star(&self, project: &str, yes: bool) -> Result<()> {
        self.conn.execute(
            "INSERT INTO project_meta(name,north_star) VALUES(?1,?2) ON CONFLICT(name) DO UPDATE SET north_star=?2",
            params![project.trim(), yes],
        )?;
        Ok(())
    }

    pub fn is_north_star(&self, project: &str) -> Result<bool> {
        Ok(self
            .conn
            .query_row("SELECT north_star FROM project_meta WHERE name=?1", [project], |r| r.get::<_, bool>(0))
            .optional()?
            .unwrap_or(false))
    }

    pub fn focus_start(&self, at: &str) -> Result<i64> {
        self.conn.execute("INSERT INTO focus(start,end) VALUES(?1,?1)", [at])?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn focus_touch(&self, id: i64, end: &str) -> Result<()> {
        self.conn.execute("UPDATE focus SET end=?1 WHERE id=?2 AND ?1>=start", params![end, id])?;
        Ok(())
    }

    pub fn focus_end(&self, id: i64) -> Result<Option<String>> {
        Ok(self.conn.query_row("SELECT end FROM focus WHERE id=?1", [id], |r| r.get(0)).optional()?)
    }

    /// Work blocks that started on `day`, oldest first.
    pub fn focus_on(&self, day: &str) -> Result<Vec<Focus>> {
        let mut st = self.conn.prepare("SELECT start,end FROM focus WHERE substr(start,1,10)=?1 ORDER BY id")?;
        let rows = st.query_map([day], |r| Ok(Focus { start: r.get(0)?, end: r.get(1)? }))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn add_recap(&self, since: &str, until: &str, text: &str) -> Result<()> {
        self.conn.execute("INSERT INTO recap(since,until,text) VALUES(?1,?2,?3)", params![since, until, text.trim()])?;
        Ok(())
    }

    /// Return notes for blocks that ended at or after `since`, oldest first.
    pub fn recaps_since(&self, since: &str) -> Result<Vec<Recap>> {
        let mut st = self.conn.prepare("SELECT since,until,text FROM recap WHERE until>=?1 ORDER BY id")?;
        let rows = st.query_map([since], |r| Ok(Recap { since: r.get(0)?, until: r.get(1)?, text: r.get(2)? }))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// The most recent brief for a day before `day`.
    pub fn brief_before(&self, day: &str) -> Result<Option<Brief>> {
        Ok(self
            .conn
            .query_row("SELECT day,text,html,author,updated_at FROM brief WHERE day<?1 ORDER BY day DESC LIMIT 1", [day], |r| {
                Ok(Brief { day: r.get(0)?, text: r.get(1)?, html: r.get(2)?, author: r.get(3)?, updated_at: r.get(4)? })
            })
            .optional()?)
    }

    pub fn latest_recap(&self) -> Result<Option<Recap>> {
        Ok(self
            .conn
            .query_row("SELECT since,until,text FROM recap ORDER BY id DESC LIMIT 1", [], |r| {
                Ok(Recap { since: r.get(0)?, until: r.get(1)?, text: r.get(2)? })
            })
            .optional()?)
    }

    pub fn set_brief(&self, day: &str, text: &str, html: Option<&str>, author: &str) -> Result<Brief> {
        if text.trim().is_empty() {
            bail!("brief text is empty");
        }
        if html.is_some_and(|h| h.to_lowercase().contains("<script")) {
            bail!("scripts are not allowed in a brief");
        }
        let html = html.map(str::trim).filter(|h| !h.is_empty());
        // keep what is about to be replaced, so earlier versions stay readable
        if let Some(old) = self.brief(day)?
            && (old.text != text.trim() || old.html.as_deref() != html) {
                self.conn.execute(
                    "INSERT INTO brief_version(day,text,html,author,updated_at) VALUES(?1,?2,?3,?4,?5)",
                    params![old.day, old.text, old.html, old.author, old.updated_at],
                )?;
            }
        self.conn.execute(
            "INSERT INTO brief(day,text,html,author,updated_at) VALUES(?1,?2,?3,?4,?5)
             ON CONFLICT(day) DO UPDATE SET text=?2, html=?3, author=?4, updated_at=?5",
            params![day, text.trim(), html, author, now()],
        )?;
        Ok(self.brief(day)?.expect("just written"))
    }

    pub fn brief(&self, day: &str) -> Result<Option<Brief>> {
        Ok(self
            .conn
            .query_row("SELECT day,text,html,author,updated_at FROM brief WHERE day=?1", [day], |r| {
                Ok(Brief { day: r.get(0)?, text: r.get(1)?, html: r.get(2)?, author: r.get(3)?, updated_at: r.get(4)? })
            })
            .optional()?)
    }

    /// Days that have a brief, oldest first.
    pub fn brief_days(&self) -> Result<Vec<String>> {
        let mut st = self.conn.prepare("SELECT day FROM brief ORDER BY day")?;
        let rows = st.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Earlier versions of a day's brief (replaced by a rewrite), newest first.
    pub fn brief_versions(&self, day: &str) -> Result<Vec<Brief>> {
        let mut st = self
            .conn
            .prepare("SELECT day,text,html,author,updated_at FROM brief_version WHERE day=?1 ORDER BY id DESC")?;
        let rows = st.query_map([day], |r| {
            Ok(Brief { day: r.get(0)?, text: r.get(1)?, html: r.get(2)?, author: r.get(3)?, updated_at: r.get(4)? })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Every day with a brief, newest first, with its first sentence and how many earlier versions exist.
    pub fn brief_index(&self) -> Result<Vec<BriefEntry>> {
        let mut st = self.conn.prepare(
            "SELECT b.day, b.text, b.updated_at, (SELECT COUNT(*) FROM brief_version v WHERE v.day=b.day)
             FROM brief b ORDER BY b.day DESC",
        )?;
        let rows = st.query_map([], |r| {
            let text: String = r.get(1)?;
            Ok(BriefEntry { day: r.get(0)?, headline: headline(&text), updated_at: r.get(2)?, earlier_versions: r.get(3)? })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Reorder: place `id` directly before `target` in the list.
    pub fn move_before(&self, id: i64, target: i64) -> Result<Todo> {
        let t = self.get(target)?.ord;
        let prev: Option<f64> = self.conn.query_row(
            "SELECT MAX(COALESCE(ord,id)) FROM todos WHERE COALESCE(ord,id) < ?1 AND id != ?2",
            params![t, id],
            |r| r.get(0),
        )?;
        let ord = (prev.unwrap_or(t - 1.0) + t) / 2.0;
        self.conn.execute("UPDATE todos SET ord=?1, updated_at=?2 WHERE id=?3", params![ord, now(), id])?;
        self.get(id)
    }

    pub fn set_project(&self, id: i64, project: Option<&str>) -> Result<Todo> {
        self.conn.execute("UPDATE todos SET project=?1, updated_at=?2 WHERE id=?3", params![clean(project), now(), id])?;
        self.get(id)
    }

    /// Plan for today (`true`) or send back to the backlog (`false`).
    pub fn plan(&self, id: i64, for_today: bool, author: &str) -> Result<Todo> {
        self.plan_on(id, for_today.then(today).as_deref(), author)
    }

    /// Open items planned for a day after today, soonest first.
    pub fn upcoming(&self, project: Option<&str>) -> Result<Vec<Todo>> {
        let t = today();
        let mut v: Vec<Todo> = self
            .list(View::Open, project)?
            .into_iter()
            .filter(|x| x.planned_for.as_deref().is_some_and(|d| d > t.as_str()))
            .collect();
        v.sort_by(|a, b| (&a.planned_for, a.ord).partial_cmp(&(&b.planned_for, b.ord)).unwrap());
        Ok(v)
    }

    /// Plan for a given day (YYYY-MM-DD), or None to unplan.
    pub fn plan_on(&self, id: i64, day: Option<&str>, author: &str) -> Result<Todo> {
        let planned = day.map(String::from);
        if self.get(id)?.planned_for != planned {
            let text = match day {
                Some(d) if d == today() => "planned for today".to_string(),
                Some(d) => format!("planned for {d}"),
                None => "moved back to unplanned".to_string(),
            };
            self.event(id, author, &text)?;
        }
        self.conn.execute("UPDATE todos SET planned_for=?1, updated_at=?2 WHERE id=?3", params![planned, now(), id])?;
        self.get(id)
    }

    pub fn delete(&self, id: i64) -> Result<()> {
        self.get(id)?;
        self.conn.execute("DELETE FROM log WHERE todo_id=?1", [id])?;
        self.conn.execute("DELETE FROM todos WHERE id=?1", [id])?;
        Ok(())
    }

    pub fn add_log(&self, id: i64, author: &str, text: &str) -> Result<LogEntry> {
        self.get(id)?;
        if text.trim().is_empty() {
            bail!("log text is empty");
        }
        let n = now();
        self.conn.execute(
            "INSERT INTO log(todo_id,at,author,text) VALUES(?1,?2,?3,?4)",
            params![id, n, author, text.trim()],
        )?;
        self.conn.execute("UPDATE todos SET updated_at=?1 WHERE id=?2", params![n, id])?;
        Ok(LogEntry { id: self.conn.last_insert_rowid(), todo_id: id, at: n, author: author.into(), kind: "note".into(), text: text.trim().into() })
    }

    fn event(&self, id: i64, author: &str, text: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO log(todo_id,at,author,kind,text) VALUES(?1,?2,?3,'event',?4)",
            params![id, now(), author, text],
        )?;
        Ok(())
    }

    /// Latest notes and events across every todo, newest first, with title and project.
    pub fn activity(&self, limit: usize) -> Result<Vec<(LogEntry, String, Option<String>)>> {
        let mut st = self.conn.prepare(
            "SELECT l.id,l.todo_id,l.at,l.author,l.kind,l.text,t.title,t.project FROM log l JOIN todos t ON t.id=l.todo_id
             ORDER BY l.id DESC LIMIT ?1",
        )?;
        let rows = st.query_map([limit as i64], |r| {
            Ok((LogEntry { id: r.get(0)?, todo_id: r.get(1)?, at: r.get(2)?, author: r.get(3)?, kind: r.get(4)?, text: r.get(5)? }, r.get(6)?, r.get(7)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn logs(&self, id: i64) -> Result<Vec<LogEntry>> {
        let mut st = self.conn.prepare("SELECT id,todo_id,at,author,kind,text FROM log WHERE todo_id=?1 ORDER BY id")?;
        let rows = st.query_map([id], |r| {
            Ok(LogEntry { id: r.get(0)?, todo_id: r.get(1)?, at: r.get(2)?, author: r.get(3)?, kind: r.get(4)?, text: r.get(5)? })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Notes written on `day` (YYYY-MM-DD), with the todo they belong to.
    pub fn logs_on(&self, day: &str) -> Result<Vec<(LogEntry, String)>> {
        let mut st = self.conn.prepare(
            "SELECT l.id,l.todo_id,l.at,l.author,l.kind,l.text,t.title FROM log l JOIN todos t ON t.id=l.todo_id
             WHERE substr(l.at,1,10)=?1 AND l.kind='note' ORDER BY l.id",
        )?;
        let rows = st.query_map([day], |r| {
            Ok((LogEntry { id: r.get(0)?, todo_id: r.get(1)?, at: r.get(2)?, author: r.get(3)?, kind: r.get(4)?, text: r.get(5)? }, r.get(6)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Per-project counts and last activity, most open work first. `name` is None for todos without a project.
    pub fn projects(&self) -> Result<Vec<Project>> {
        let mut st = self.conn.prepare(
            "SELECT t.project, SUM(t.status='todo'), SUM(t.status='doing'), SUM(t.status='done'), MAX(t.updated_at),
                    MAX(m.goal), MAX(m.due), COALESCE(MAX(m.north_star),0)
             FROM todos t LEFT JOIN project_meta m ON m.name=t.project
             GROUP BY t.project COLLATE NOCASE ORDER BY SUM(t.status!='done') DESC, t.project",
        )?;
        let rows = st.query_map([], |r| {
            Ok(Project {
                name: r.get(0)?,
                todo: r.get(1)?,
                doing: r.get(2)?,
                done: r.get(3)?,
                last_activity: r.get(4)?,
                goal: r.get(5)?,
                due: r.get(6)?,
                north_star: r.get(7)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Set or clear what a project is for and when it is due. `None` leaves a field as it is; an empty string clears it.
    pub fn set_goal(&self, project: &str, goal: Option<&str>, due: Option<&str>) -> Result<()> {
        let name = project.trim();
        if name.is_empty() {
            bail!("project name is empty");
        }
        self.conn.execute("INSERT INTO project_meta(name) VALUES(?1) ON CONFLICT(name) DO NOTHING", [name])?;
        if let Some(g) = goal {
            self.conn.execute("UPDATE project_meta SET goal=?2 WHERE name=?1", params![name, clean(Some(g))])?;
        }
        if let Some(d) = due {
            self.conn.execute("UPDATE project_meta SET due=?2 WHERE name=?1", params![name, clean(Some(d))])?;
        }
        Ok(())
    }

    /// Projects that have a goal or serve the north star.
    pub fn project_goals(&self) -> Result<Vec<ProjectGoal>> {
        let mut st = self
            .conn
            .prepare("SELECT name, north_star, goal, due FROM project_meta WHERE north_star=1 OR goal IS NOT NULL ORDER BY north_star DESC, name")?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Replace what the search index holds for one remembered thing.
    fn index(&self, kind: &str, id: &str, repo: &str, at: &str, title: &str, body: &str) -> Result<()> {
        self.conn.execute("DELETE FROM memory_fts WHERE kind=?1 AND ref=?2", params![kind, id])?;
        self.conn.execute(
            "INSERT INTO memory_fts(kind,ref,repo,at,title,body) VALUES(?1,?2,?3,?4,?5,?6)",
            params![kind, id, repo, at, title, body],
        )?;
        Ok(())
    }

    pub fn session(&self, id: &str) -> Result<Option<SessionState>> {
        Ok(self.conn.query_row(&format!("SELECT {SESSION_COLS} FROM session WHERE id=?1"), [id], row_to_session).optional()?)
    }

    /// Insert or replace the state of one session, and keep it searchable.
    pub fn put_session(&self, s: &SessionState) -> Result<()> {
        self.conn.execute(
            &format!(
                "INSERT INTO session({SESSION_COLS}) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16)
                 ON CONFLICT(id) DO UPDATE SET source=?2, cwd=?3, repo=?4, branch=?5, started_at=?6, last_at=?7, todo_id=?8,
                   project=?9, title=?10, intent=?11, done=?12, decisions=?13, open=?14, updated_at=?15, findings=?16"
            ),
            params![
                s.id, s.source, s.cwd, s.repo, s.branch, s.started_at, s.last_at, s.todo_id, s.project, s.title, s.intent, s.done,
                s.decisions, s.open, s.updated_at, s.findings
            ],
        )?;
        let body = [s.intent.as_str(), s.done.as_str(), s.decisions.as_str(), s.findings.as_str(), s.open.as_str()].join("\n");
        self.index("session", &s.id, &s.repo, &s.last_at, &s.title, &body)
    }

    /// Forget one session: its state and what the search holds of it.
    pub fn delete_session(&self, id: &str) -> Result<()> {
        self.conn.execute("DELETE FROM session WHERE id=?1", [id])?;
        self.conn.execute("DELETE FROM memory_fts WHERE kind='session' AND ref=?1", [id])?;
        Ok(())
    }

    /// Forget one repository: what is written about it, its commits, and what the search holds of both.
    pub fn delete_repo(&self, name: &str) -> Result<()> {
        self.conn.execute("DELETE FROM repo WHERE name=?1", [name])?;
        self.conn.execute("DELETE FROM commit_log WHERE repo=?1", [name])?;
        self.conn.execute("DELETE FROM memory_fts WHERE kind IN ('repo','commit') AND repo=?1 COLLATE NOCASE", [name])?;
        Ok(())
    }

    /// Session states, most recently active first. Every filter is optional.
    pub fn sessions(&self, repo: Option<&str>, since: Option<&str>, todo: Option<i64>, limit: usize) -> Result<Vec<SessionState>> {
        let mut st = self.conn.prepare(&format!(
            "SELECT {SESSION_COLS} FROM session
             WHERE (?1 IS NULL OR repo=?1 COLLATE NOCASE) AND (?2 IS NULL OR last_at>=?2) AND (?3 IS NULL OR todo_id=?3)
             ORDER BY last_at DESC LIMIT ?4"
        ))?;
        let rows = st.query_map(params![repo, since, todo, limit as i64], row_to_session)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// How far each known session has been read: session id → `last_at`.
    pub fn session_cursors(&self) -> Result<Vec<(String, String)>> {
        let mut st = self.conn.prepare("SELECT id,last_at FROM session")?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn repo_state(&self, name: &str) -> Result<Option<RepoState>> {
        Ok(self.conn.query_row(&format!("SELECT {REPO_COLS} FROM repo WHERE name=?1"), [name], row_to_repo).optional()?)
    }

    /// Insert or replace what is remembered about a repository, and keep it searchable.
    pub fn put_repo(&self, r: &RepoState) -> Result<()> {
        self.conn.execute(
            &format!(
                "INSERT INTO repo({REPO_COLS}) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)
                 ON CONFLICT(name) DO UPDATE SET path=?2, project=?3, summary=?4, shipped=?5, in_flight=?6, open=?7, facts=?8,
                   last_at=?9, digested_at=?10, updated_at=?11, remote_url=?12"
            ),
            params![r.name, r.path, r.project, r.summary, r.shipped, r.in_flight, r.open, r.facts, r.last_at, r.digested_at, r.updated_at, r.remote_url],
        )?;
        let body = [r.summary.as_str(), r.shipped.as_str(), r.in_flight.as_str(), r.open.as_str()].join("\n");
        self.index("repo", &r.name, &r.name, &r.last_at, &r.name, &body)
    }

    /// Say which task-list project a repository belongs to; an empty project removes the link.
    /// A link set here is kept: the written memory never replaces it with its own guess.
    pub fn set_repo_project(&self, repo: &str, project: &str) -> Result<()> {
        let name = repo.trim();
        if name.is_empty() {
            bail!("repository name is empty");
        }
        self.conn.execute(
            "INSERT INTO repo(name,path,project,updated_at) VALUES(?1,'',?2,?3) ON CONFLICT(name) DO UPDATE SET project=?2, updated_at=?3",
            params![name, clean(Some(project)), now()],
        )?;
        Ok(())
    }

    /// Remembered repositories, most recently active first.
    pub fn repos(&self) -> Result<Vec<RepoState>> {
        let mut st = self.conn.prepare(&format!("SELECT {REPO_COLS} FROM repo ORDER BY last_at DESC, name"))?;
        let rows = st.query_map([], row_to_repo)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Remember a commit. Returns false when it is already known: the same commit, or the same
    /// change under a new id after a rebase or an amend (same repository, time and subject).
    pub fn add_commit(&self, c: &Commit) -> Result<bool> {
        let n = self.conn.execute(
            "INSERT INTO commit_log(repo,sha,at,branch,subject,files,added,removed,seen_at)
             SELECT ?1,?2,?3,?4,?5,?6,?7,?8,?9
             WHERE NOT EXISTS (SELECT 1 FROM commit_log WHERE repo=?1 AND (sha=?2 OR (at=?3 AND subject=?5)))",
            params![c.repo, c.sha, c.at, c.branch, c.subject, c.files, c.added, c.removed, now()],
        )?;
        if n > 0 {
            self.index("commit", &c.sha, &c.repo, &c.at, &c.subject, &c.branch)?;
        }
        Ok(n > 0)
    }

    /// Remembered commits made at or after `since`, newest first. An empty `since` means from the start.
    pub fn commits(&self, repo: Option<&str>, since: &str, limit: usize) -> Result<Vec<Commit>> {
        self.commits_where("at>=?2", repo, since, limit)
    }

    /// Commits first seen here at or after `since`, whenever they were made: what is new to the memory.
    pub fn commits_seen_since(&self, repo: &str, since: &str, limit: usize) -> Result<Vec<Commit>> {
        self.commits_where("seen_at>=?2", Some(repo), since, limit)
    }

    fn commits_where(&self, filter: &str, repo: Option<&str>, since: &str, limit: usize) -> Result<Vec<Commit>> {
        let mut st = self.conn.prepare(&format!(
            "SELECT repo,sha,at,branch,subject,files,added,removed FROM commit_log
             WHERE (?1 IS NULL OR repo=?1) AND {filter} ORDER BY at DESC LIMIT ?3"
        ))?;
        let rows = st.query_map(params![repo, since, limit as i64], |r| {
            Ok(Commit {
                repo: r.get(0)?,
                sha: r.get(1)?,
                at: r.get(2)?,
                branch: r.get(3)?,
                subject: r.get(4)?,
                files: r.get(5)?,
                added: r.get(6)?,
                removed: r.get(7)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Search session states, repository memory and commits. Any of the words may match; the best matches come first.
    pub fn search(&self, query: &str, repo: Option<&str>, limit: usize) -> Result<Vec<Hit>> {
        let Some(q) = fts_query(query) else { return Ok(vec![]) };
        let mut st = self.conn.prepare(
            "SELECT kind,ref,repo,at,title,body FROM memory_fts
             WHERE memory_fts MATCH ?1 AND (?2 IS NULL OR repo=?2 COLLATE NOCASE) ORDER BY rank LIMIT ?3",
        )?;
        let rows = st.query_map(params![q, repo, limit as i64], |r| {
            Ok(Hit { kind: r.get(0)?, id: r.get(1)?, repo: r.get(2)?, at: r.get(3)?, title: r.get(4)?, text: r.get(5)? })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Insert or refresh the mirror of one Jira issue. Returns true when it is new.
    /// Jira owns title, Jira status and "done"; local status, plan, notes and log stay yours.
    pub fn upsert_jira(&self, i: &JiraIssue) -> Result<bool> {
        let n = now();
        let existing: Option<(i64, String)> = self
            .conn
            .query_row("SELECT id,status FROM todos WHERE jira_key=?1", [&i.key], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        match existing {
            None => {
                let (status, done_at) = if i.done { ("done", Some(n.clone())) } else { ("todo", None) };
                self.conn.execute(
                    "INSERT INTO todos(title,status,project,source,jira_key,jira_status,jira_status_category,jira_status_since,jira_updated_at,jira_url,created_at,updated_at,done_at)
                     VALUES(?1,?2,?3,'jira',?4,?5,?6,?7,?8,?9,?10,?10,?11)",
                    params![
                        i.summary,
                        status,
                        clean(i.project.as_deref()),
                        i.key,
                        i.status,
                        i.status_category,
                        i.status_since,
                        i.updated_at,
                        i.url,
                        n,
                        done_at
                    ],
                )?;
                Ok(true)
            }
            Some((id, status)) => {
                self.conn.execute(
                    "UPDATE todos
                     SET title=?1, jira_status=?2,
                         jira_status_category=COALESCE(?3, jira_status_category),
                         jira_status_since=COALESCE(?4, jira_status_since),
                         jira_updated_at=COALESCE(?5, jira_updated_at),
                         jira_url=COALESCE(?6, jira_url),
                         updated_at=?7
                     WHERE id=?8",
                    params![i.summary, i.status, i.status_category, i.status_since, i.updated_at, i.url, n, id],
                )?;
                if i.done && status != "done" {
                    self.set_status(id, "done", "jira")?;
                }
                Ok(false)
            }
        }
    }

    /// Jira keys still open locally.
    pub fn open_jira_keys(&self) -> Result<Vec<String>> {
        let mut st = self.conn.prepare("SELECT jira_key FROM todos WHERE source='jira' AND status!='done'")?;
        let rows = st.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// All Jira-mirrored todos (open and done), newest updated first.
    pub fn jira_todos(&self, limit: usize) -> Result<Vec<Todo>> {
        let mut st = self.conn.prepare(&format!(
            "SELECT {COLS} FROM todos WHERE source='jira' ORDER BY status='done', updated_at DESC LIMIT ?1"
        ))?;
        let rows = st.query_map([limit as i64], row_to_todo)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Insert or update a GitHub pull request with N:N Jira links.
    /// Preserves all manually linked Jira keys across re-syncs while merging newly extracted keys.
    pub fn upsert_pr(&self, pr: &PullRequest) -> Result<bool> {
        let existed: bool = self
            .conn
            .query_row("SELECT 1 FROM pull_request WHERE url=?1", [&pr.url], |_| Ok(true))
            .optional()?
            .unwrap_or(false);
        let manual_keys: Vec<String> = {
            let mut st = self
                .conn
                .prepare("SELECT jira_key FROM pr_jira_link WHERE pr_url=?1 AND linked_manually=1 ORDER BY linked_at ASC")?;
            let rows = st.query_map([&pr.url], |r| r.get::<_, String>(0))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let mut combined: Vec<String> = Vec::new();
        for k in pr.all_jira_keys() {
            if !combined.contains(&k) {
                combined.push(k);
            }
        }
        for k in &manual_keys {
            let up = k.trim().to_uppercase();
            if !up.is_empty() && !combined.contains(&up) {
                combined.push(up);
            }
        }
        let primary_key = combined.first().cloned();
        let has_manual = pr.linked_manually || !manual_keys.is_empty();
        let n = now();
        self.conn.execute(
            "INSERT INTO pull_request(url,repo,repo_full,number,title,state,is_draft,branch,body,created_at,updated_at,merged_at,first_commit_at,review_decision,review_count,additions,deletions,jira_key,linked_manually,synced_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20)
             ON CONFLICT(url) DO UPDATE SET
               repo=?2, repo_full=?3, number=?4, title=?5, state=?6, is_draft=?7, branch=?8, body=?9,
               created_at=?10, updated_at=?11, merged_at=?12, first_commit_at=COALESCE(?13, first_commit_at),
               review_decision=?14, review_count=?15, additions=?16, deletions=?17,
               jira_key=?18, linked_manually=?19, synced_at=?20",
            params![
                pr.url,
                pr.repo,
                pr.repo_full,
                pr.number,
                pr.title,
                pr.state,
                pr.is_draft,
                pr.branch,
                pr.body,
                pr.created_at,
                pr.updated_at,
                pr.merged_at,
                pr.first_commit_at,
                pr.review_decision,
                pr.review_count,
                pr.additions,
                pr.deletions,
                primary_key,
                has_manual,
                n
            ],
        )?;
        // Refresh auto-extracted links while keeping manually added links intact
        self.conn.execute("DELETE FROM pr_jira_link WHERE pr_url=?1 AND linked_manually=0", [&pr.url])?;
        for k in pr.all_jira_keys() {
            self.conn.execute(
                "INSERT INTO pr_jira_link(pr_url, jira_key, linked_manually, linked_at)
                 VALUES(?1, ?2, ?3, ?4)
                 ON CONFLICT(pr_url, jira_key) DO UPDATE SET linked_manually=MAX(linked_manually, ?3)",
                params![pr.url, k, pr.linked_manually, n],
            )?;
        }
        Ok(!existed)
    }

    fn attach_jira_keys(&self, mut prs: Vec<PullRequest>) -> Result<Vec<PullRequest>> {
        if prs.is_empty() {
            return Ok(prs);
        }
        let mut by_url: std::collections::HashMap<String, Vec<String>> = std::collections::HashMap::new();
        let mut st = self
            .conn
            .prepare("SELECT pr_url, jira_key FROM pr_jira_link ORDER BY linked_at ASC, jira_key ASC")?;
        let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        for row in rows {
            let (url, key) = row?;
            let up = key.trim().to_uppercase();
            if !up.is_empty() {
                let entry = by_url.entry(url).or_default();
                if !entry.contains(&up) {
                    entry.push(up);
                }
            }
        }
        for pr in &mut prs {
            let mut keys = by_url.remove(&pr.url).unwrap_or_default();
            if let Some(k) = &pr.jira_key {
                let up = k.trim().to_uppercase();
                if !up.is_empty() && !keys.contains(&up) {
                    keys.push(up);
                }
            }
            pr.jira_key = keys.first().cloned();
            pr.jira_keys = keys;
        }
        Ok(prs)
    }

    /// Tracked pull requests, newest updated first. Filters are optional.
    pub fn prs(&self, state: Option<&str>, repo: Option<&str>, limit: usize) -> Result<Vec<PullRequest>> {
        let mut st = self.conn.prepare(&format!(
            "SELECT {PR_COLS} FROM pull_request
             WHERE (?1 IS NULL OR state=?1 COLLATE NOCASE) AND (?2 IS NULL OR repo=?2 COLLATE NOCASE OR repo_full=?2 COLLATE NOCASE)
             ORDER BY state!='OPEN', updated_at DESC LIMIT ?3"
        ))?;
        let rows = st.query_map(params![state, repo, limit as i64], row_to_pr)?;
        let prs = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        self.attach_jira_keys(prs)
    }

    /// Pull requests linked to a Jira key (via N:N `pr_jira_link` or legacy `jira_key`).
    pub fn prs_for_jira(&self, jira_key: &str) -> Result<Vec<PullRequest>> {
        let mut st = self.conn.prepare(&format!(
            "SELECT DISTINCT {PR_COLS_QUAL} FROM pull_request p
             LEFT JOIN pr_jira_link l ON l.pr_url = p.url
             WHERE l.jira_key=?1 COLLATE NOCASE OR p.jira_key=?1 COLLATE NOCASE
             ORDER BY p.state!='OPEN', p.updated_at DESC"
        ))?;
        let rows = st.query_map([jira_key], row_to_pr)?;
        let prs = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        self.attach_jira_keys(prs)
    }

    /// Resolve a PR by full URL, `repo#123`, `#123`, or `123`.
    pub fn resolve_pr(&self, reference: &str) -> Result<PullRequest> {
        let r = reference.trim();
        if let Some(pr) = self
            .conn
            .query_row(&format!("SELECT {PR_COLS} FROM pull_request WHERE url=?1"), [r], row_to_pr)
            .optional()?
        {
            return Ok(self.attach_jira_keys(vec![pr])?.into_iter().next().unwrap());
        }
        if let Some((repo, num)) = r.split_once('#')
            && !repo.is_empty()
            && let Ok(n) = num.parse::<i64>()
            && let Some(pr) = self
                .conn
                .query_row(
                    &format!("SELECT {PR_COLS} FROM pull_request WHERE (repo=?1 COLLATE NOCASE OR repo_full=?1 COLLATE NOCASE) AND number=?2"),
                    params![repo, n],
                    row_to_pr,
                )
                .optional()?
            {
                return Ok(self.attach_jira_keys(vec![pr])?.into_iter().next().unwrap());
            }
        if let Ok(n) = r.trim_start_matches('#').parse::<i64>() {
            let mut st = self.conn.prepare(&format!("SELECT {PR_COLS} FROM pull_request WHERE number=?1 ORDER BY updated_at DESC"))?;
            let found: Vec<PullRequest> = st.query_map([n], row_to_pr)?.collect::<rusqlite::Result<Vec<_>>>()?;
            if found.len() == 1 {
                return Ok(self.attach_jira_keys(found)?.into_iter().next().unwrap());
            } else if found.len() > 1 {
                let names: Vec<String> = found.iter().map(|p| format!("{}#{}", p.repo, p.number)).collect();
                bail!("PR #{n} matches multiple repositories ({}); pass repo#{n} or the URL", names.join(", "));
            }
        }
        bail!("no tracked PR matching '{reference}' (run `td sync` first)")
    }

    /// Manually add one or more Jira keys (comma-separated) to a PR (N:N), or clear all links with None.
    pub fn link_pr_jira(&self, url: &str, jira_key: Option<&str>) -> Result<PullRequest> {
        let n = now();
        match clean(jira_key) {
            Some(raw) => {
                let keys: Vec<String> = raw
                    .split([',', ' '])
                    .map(|s| s.trim().to_uppercase())
                    .filter(|s| !s.is_empty())
                    .collect();
                for k in &keys {
                    self.conn.execute(
                        "INSERT INTO pr_jira_link(pr_url, jira_key, linked_manually, linked_at)
                         VALUES(?1, ?2, 1, ?3)
                         ON CONFLICT(pr_url, jira_key) DO UPDATE SET linked_manually=1",
                        params![url, k, n],
                    )?;
                }
                if let Some(first) = keys.first() {
                    self.conn.execute(
                        "UPDATE pull_request SET jira_key=COALESCE(jira_key, ?1), linked_manually=1, synced_at=?2 WHERE url=?3",
                        params![first, n, url],
                    )?;
                }
            }
            None => {
                self.conn.execute("DELETE FROM pr_jira_link WHERE pr_url=?1", [url])?;
                self.conn.execute(
                    "UPDATE pull_request SET jira_key=NULL, linked_manually=0, synced_at=?1 WHERE url=?2",
                    params![n, url],
                )?;
            }
        }
        self.resolve_pr(url)
    }

    /// Remove a single Jira key link from a PR while preserving any other linked keys.
    #[allow(dead_code)]
    pub fn unlink_pr_jira(&self, url: &str, jira_key: &str) -> Result<PullRequest> {
        let key = jira_key.trim().to_uppercase();
        self.conn.execute(
            "DELETE FROM pr_jira_link WHERE pr_url=?1 AND jira_key=?2 COLLATE NOCASE",
            params![url, key],
        )?;
        let next_primary: Option<String> = self
            .conn
            .query_row(
                "SELECT jira_key FROM pr_jira_link WHERE pr_url=?1 ORDER BY linked_at ASC LIMIT 1",
                [url],
                |r| r.get(0),
            )
            .optional()?;
        self.conn.execute(
            "UPDATE pull_request SET jira_key=?1, synced_at=?2 WHERE url=?3",
            params![next_primary, now(), url],
        )?;
        self.resolve_pr(url)
    }

    pub fn update_pr_title(&self, url: &str, title: &str, jira_key: Option<&str>) -> Result<()> {
        let n = now();
        let key = clean(jira_key).map(|k| k.to_uppercase());
        if let Some(k) = &key {
            self.conn.execute(
                "INSERT INTO pr_jira_link(pr_url, jira_key, linked_manually, linked_at)
                 VALUES(?1, ?2, 1, ?3)
                 ON CONFLICT(pr_url, jira_key) DO UPDATE SET linked_manually=1",
                params![url, k, n],
            )?;
        }
        self.conn.execute(
            "UPDATE pull_request SET title=?1, jira_key=COALESCE(jira_key, ?2), linked_manually=CASE WHEN ?2 IS NOT NULL THEN 1 ELSE linked_manually END, synced_at=?3 WHERE url=?4",
            params![title, key, n, url],
        )?;
        Ok(())
    }

    pub fn dora_was_notified(&self, alert_key: &str, day: &str) -> Result<bool> {
        Ok(self
            .conn
            .query_row("SELECT 1 FROM dora_notified WHERE alert_key=?1 AND day=?2", params![alert_key, day], |_| Ok(true))
            .optional()?
            .unwrap_or(false))
    }

    pub fn dora_mark_notified(&self, alert_key: &str, day: &str) -> Result<()> {
        self.conn.execute(
            "INSERT OR IGNORE INTO dora_notified(alert_key, day, notified_at) VALUES(?1, ?2, ?3)",
            params![alert_key, day, now()],
        )?;
        Ok(())
    }

    pub fn dora_dismiss(&self, alert_key: &str) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO dora_dismissed(alert_key, dismissed_at) VALUES(?1, ?2)",
            params![alert_key, now()],
        )?;
        Ok(())
    }

    pub fn dora_dismissed_keys(&self) -> Result<std::collections::HashSet<String>> {
        let mut st = self.conn.prepare("SELECT alert_key FROM dora_dismissed")?;
        let rows = st.query_map([], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<rusqlite::Result<std::collections::HashSet<_>>>()?)
    }

    pub fn dora_clear_dismissed(&self) -> Result<usize> {
        Ok(self.conn.execute("DELETE FROM dora_dismissed", [])?)
    }

    pub fn dora_auto_created_key(&self, pr_url: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT jira_key FROM dora_auto_created WHERE pr_url=?1", [pr_url], |r| r.get(0))
            .optional()?)
    }

    pub fn dora_record_auto_created(&self, pr_url: &str, jira_key: &str) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO dora_auto_created(pr_url, jira_key, created_at) VALUES(?1, ?2, ?3)",
            params![pr_url, jira_key, now()],
        )?;
        Ok(())
    }

    pub fn dora_branch_jira_keys(&self, repo: &str, branch: &str) -> Result<Vec<String>> {
        let raw: Option<String> = self
            .conn
            .query_row(
                "SELECT jira_key FROM dora_branch_jira WHERE repo=?1 COLLATE NOCASE AND branch=?2 COLLATE NOCASE",
                params![repo, branch],
                |r| r.get(0),
            )
            .optional()?;
        Ok(raw
            .unwrap_or_default()
            .split(',')
            .map(|s| s.trim().to_uppercase())
            .filter(|s| !s.is_empty())
            .collect())
    }

    pub fn dora_record_branch_jira(&self, repo: &str, branch: &str, jira_key: &str) -> Result<()> {
        let mut keys = self.dora_branch_jira_keys(repo, branch)?;
        let up = jira_key.trim().to_uppercase();
        if !up.is_empty() && !keys.contains(&up) {
            keys.push(up);
        }
        let joined = keys.join(",");
        self.conn.execute(
            "INSERT OR REPLACE INTO dora_branch_jira(repo, branch, jira_key, created_at) VALUES(?1, ?2, ?3, ?4)",
            params![repo, branch, joined, now()],
        )?;
        Ok(())
    }

    pub fn dora_is_remote_linked(&self, pr_url: &str, jira_key: &str) -> Result<bool> {
        Ok(self
            .conn
            .query_row(
                "SELECT 1 FROM dora_remote_linked WHERE pr_url=?1 AND jira_key=?2 COLLATE NOCASE",
                params![pr_url, jira_key],
                |_| Ok(true),
            )
            .optional()?
            .unwrap_or(false))
    }

    pub fn dora_mark_remote_linked(&self, pr_url: &str, jira_key: &str) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO dora_remote_linked(pr_url, jira_key, linked_at) VALUES(?1, ?2, ?3)",
            params![pr_url, jira_key.trim().to_uppercase(), now()],
        )?;
        Ok(())
    }

    /// Persist a generated standup or weekly report in the local impact ledger and index it for search.
    pub fn save_report(&self, kind: &str, period_start: &str, period_end: &str, model: &str, text: &str) -> Result<i64> {
        let n = now();
        self.conn.execute(
            "INSERT INTO report_log(kind, period_start, period_end, model, text, created_at) VALUES(?1, ?2, ?3, ?4, ?5, ?6)",
            params![kind, period_start, period_end, model, text, n],
        )?;
        let id = self.conn.last_insert_rowid();
        let title = format!("{kind} report ({}..{})", period_start.get(..10).unwrap_or(period_start), period_end.get(..10).unwrap_or(period_end));
        let _ = self.index("report", &id.to_string(), "", &n, &title, text);
        Ok(id)
    }

    /// Recent persisted reports, newest first.
    pub fn reports(&self, kind: Option<&str>, limit: usize) -> Result<Vec<ReportRecord>> {
        let mut st = self.conn.prepare(
            "SELECT id, kind, period_start, period_end, model, text, created_at
             FROM report_log
             WHERE (?1 IS NULL OR kind=?1 COLLATE NOCASE)
             ORDER BY created_at DESC, id DESC LIMIT ?2",
        )?;
        let rows = st.query_map(params![kind, limit as i64], |r| {
            Ok(ReportRecord {
                id: r.get(0)?,
                kind: r.get(1)?,
                period_start: r.get(2)?,
                period_end: r.get(3)?,
                model: r.get(4)?,
                text: r.get(5)?,
                created_at: r.get(6)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }
}

fn clean(s: Option<&str>) -> Option<String> {
    s.map(str::trim).filter(|s| !s.is_empty()).map(String::from)
}

const SESSION_COLS: &str = "id,source,cwd,repo,branch,started_at,last_at,todo_id,project,title,intent,done,decisions,open,updated_at,findings";
const REPO_COLS: &str = "name,path,project,summary,shipped,in_flight,open,facts,last_at,digested_at,updated_at,remote_url";
const PR_COLS: &str = "url,repo,repo_full,number,title,state,is_draft,branch,body,created_at,updated_at,merged_at,first_commit_at,review_decision,review_count,additions,deletions,jira_key,linked_manually,synced_at";
const PR_COLS_QUAL: &str = "p.url,p.repo,p.repo_full,p.number,p.title,p.state,p.is_draft,p.branch,p.body,p.created_at,p.updated_at,p.merged_at,p.first_commit_at,p.review_decision,p.review_count,p.additions,p.deletions,p.jira_key,p.linked_manually,p.synced_at";

fn row_to_pr(r: &Row) -> rusqlite::Result<PullRequest> {
    let jira_key: Option<String> = r.get(17)?;
    let jira_keys = jira_key.iter().cloned().collect();
    Ok(PullRequest {
        url: r.get(0)?,
        repo: r.get(1)?,
        repo_full: r.get(2)?,
        number: r.get(3)?,
        title: r.get(4)?,
        state: r.get(5)?,
        is_draft: r.get(6)?,
        branch: r.get(7)?,
        body: r.get(8)?,
        created_at: r.get(9)?,
        updated_at: r.get(10)?,
        merged_at: r.get(11)?,
        first_commit_at: r.get(12)?,
        review_decision: r.get(13)?,
        review_count: r.get(14)?,
        additions: r.get(15)?,
        deletions: r.get(16)?,
        jira_key,
        jira_keys,
        linked_manually: r.get(18)?,
        synced_at: r.get(19)?,
    })
}

fn row_to_session(r: &Row) -> rusqlite::Result<SessionState> {
    Ok(SessionState {
        id: r.get(0)?,
        source: r.get(1)?,
        cwd: r.get(2)?,
        repo: r.get(3)?,
        branch: r.get(4)?,
        started_at: r.get(5)?,
        last_at: r.get(6)?,
        todo_id: r.get(7)?,
        project: r.get(8)?,
        title: r.get(9)?,
        intent: r.get(10)?,
        done: r.get(11)?,
        decisions: r.get(12)?,
        open: r.get(13)?,
        updated_at: r.get(14)?,
        findings: r.get(15)?,
    })
}

fn row_to_repo(r: &Row) -> rusqlite::Result<RepoState> {
    Ok(RepoState {
        name: r.get(0)?,
        path: r.get(1)?,
        project: r.get(2)?,
        summary: r.get(3)?,
        shipped: r.get(4)?,
        in_flight: r.get(5)?,
        open: r.get(6)?,
        facts: r.get(7)?,
        last_at: r.get(8)?,
        digested_at: r.get(9)?,
        updated_at: r.get(10)?,
        remote_url: r.get(11)?,
    })
}

/// Free text → a full-text query that cannot be a syntax error: each word as a prefix, any of them may match.
fn fts_query(q: &str) -> Option<String> {
    let terms: Vec<String> = q
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 2)
        .map(|w| format!("\"{}\"*", w.to_lowercase()))
        .collect();
    (!terms.is_empty()).then(|| terms.join(" OR "))
}
