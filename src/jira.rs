//! Jira Cloud integration: automatic read-only mirror plus explicit, user-approved fix actions
//! (transitions, PR remote links, comments, issue creation). Background sync never writes to Jira.

use crate::db::{data_dir, Db, JiraIssue};
use anyhow::{bail, Context, Result};
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const DEFAULT_JQL: &str = "assignee = currentUser() AND statusCategory != Done ORDER BY updated DESC";

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Config {
    pub jira_base_url: Option<String>,
    pub jira_email: Option<String>,
    pub jira_api_token: Option<String>,
    pub jira_jql: Option<String>,
    /// Default Jira project key when creating an issue from an unlinked PR (e.g. PROJ).
    pub jira_default_project: Option<String>,
    /// Optional parent Epic key for newly created Jira tasks (e.g. PROJ-10).
    pub jira_default_epic: Option<String>,
    /// Optional JSON object of extra fields merged into newly created Jira issues (e.g. required custom fields or board labels).
    pub jira_create_fields: Option<Value>,
    /// Folders whose git repositories the brief reads (commits and uncommitted changes), comma-separated.
    pub repo_roots: Option<String>,
    /// Folders (or repository names) whose AI sessions are never read: not into the memory, not into the brief. Comma-separated.
    pub memory_skip: Option<String>,
    /// DORA alert thresholds & scope (optional; sensible defaults apply when unset).
    /// Only check merged PRs after this RFC 3339 timestamp ("start fresh" baseline).
    pub dora_since: Option<String>,
    /// Comma-separated GitHub orgs/owners to scope DORA alerts to (e.g. "my-company").
    pub dora_orgs: Option<String>,
    /// Opt-in: automatically triage/create Jira tickets, link PRs, and advance Jira on PR open/merge.
    pub dora_auto: Option<bool>,
    /// Legacy split flags kept for backwards-compatible deserialization of older config files.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dora_auto_create: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dora_auto_transition: Option<bool>,
    /// When `dora_auto` starts a ticket: "pr" (default) | "pushed_branch" | "worktree".
    pub dora_auto_trigger: Option<String>,
    /// Language for AI-triaged Jira titles & descriptions: "en" (default), "es", etc.
    pub dora_triage_lang: Option<String>,
    /// Allow AI triage to link new PRs to recently closed (`Done`) Jira tickets.
    /// Defaults to false (open tickets only) so new work on another day gets its own ticket for DORA metrics.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dora_triage_link_done: Option<bool>,
    /// Claude CLI model alias or ID used for `td report` (default: "sonnet").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report_model: Option<String>,
    /// Automatically check and install new GitHub Releases in the background when opening `td` (default: true).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_update: Option<bool>,
    pub dora_stale_wip_hours: Option<u64>,
    pub dora_pr_review_hours: Option<u64>,
    pub dora_max_wip: Option<usize>,
    pub dora_max_pr_lines: Option<i64>,
}

impl Config {
    /// Environment variables (JIRA_BASE_URL, JIRA_EMAIL, JIRA_API_TOKEN, JIRA_JQL) win over config.json.
    pub fn load() -> Config {
        let mut c: Config = std::fs::read_to_string(data_dir().join("config.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        c.jira_base_url = env("JIRA_BASE_URL").or(c.jira_base_url);
        c.jira_email = env("JIRA_EMAIL").or(c.jira_email);
        c.jira_api_token = env("JIRA_API_TOKEN").or(c.jira_api_token);
        c.jira_jql = env("JIRA_JQL").or(c.jira_jql);
        c
    }

    pub fn set(key: &str, value: &str) -> Result<()> {
        let path = data_dir().join("config.json");
        let mut c: Config = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        let v = Some(value.trim().to_string()).filter(|v| !v.is_empty());
        match key {
            "jira_base_url" => c.jira_base_url = v.map(|v| v.trim_end_matches('/').to_string()),
            "jira_email" => c.jira_email = v,
            "jira_api_token" => c.jira_api_token = v,
            "jira_jql" => c.jira_jql = v,
            "jira_default_project" => c.jira_default_project = v.map(|s| s.to_uppercase()),
            "jira_default_epic" => c.jira_default_epic = v.map(|s| s.to_uppercase()),
            "jira_create_fields" => {
                c.jira_create_fields = match v {
                    Some(raw) => Some(serde_json::from_str(&raw).context("jira_create_fields must be valid JSON object")?),
                    None => None,
                };
            }
            "repo_roots" => c.repo_roots = v,
            "memory_skip" => c.memory_skip = v,
            "dora_since" => c.dora_since = v,
            "dora_orgs" => c.dora_orgs = v,
            "dora_auto" => {
                c.dora_auto = v.map(|s| parse_bool(&s)).transpose()?;
                c.dora_auto_create = None;
                c.dora_auto_transition = None;
            }
            "dora_auto_trigger" => {
                c.dora_auto_trigger = match v {
                    Some(raw) => {
                        let norm = raw.trim().to_lowercase();
                        if !matches!(norm.as_str(), "pr" | "pushed_branch" | "worktree") {
                            bail!("dora_auto_trigger must be 'pr', 'pushed_branch', or 'worktree'");
                        }
                        Some(norm)
                    }
                    None => None,
                };
            }
            "dora_triage_lang" => {
                c.dora_triage_lang = v.map(|raw| raw.trim().to_lowercase());
            }
            "dora_triage_link_done" => {
                c.dora_triage_link_done = v.map(|s| parse_bool(&s)).transpose()?;
            }
            "report_model" => {
                c.report_model = v;
            }
            "auto_update" => {
                c.auto_update = v.map(|s| parse_bool(&s)).transpose()?;
            }
            "dora_stale_wip_hours" => c.dora_stale_wip_hours = v.map(|s| s.parse()).transpose().context("must be an integer (hours)")?,
            "dora_pr_review_hours" => c.dora_pr_review_hours = v.map(|s| s.parse()).transpose().context("must be an integer (hours)")?,
            "dora_max_wip" => c.dora_max_wip = v.map(|s| s.parse()).transpose().context("must be an integer")?,
            "dora_max_pr_lines" => c.dora_max_pr_lines = v.map(|s| s.parse()).transpose().context("must be an integer (lines)")?,
            other => bail!("unknown key '{other}' (jira_base_url, jira_email, jira_api_token, jira_jql, jira_default_project, jira_default_epic, jira_create_fields, repo_roots, memory_skip, dora_since, dora_orgs, dora_auto, dora_auto_trigger, dora_triage_lang, dora_triage_link_done, report_model, auto_update, dora_stale_wip_hours, dora_pr_review_hours, dora_max_wip, dora_max_pr_lines)"),
        }
        std::fs::create_dir_all(data_dir())?;
        std::fs::write(&path, serde_json::to_string_pretty(&c)?)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        }
        Ok(())
    }

    pub fn ready(&self) -> bool {
        self.jira_base_url.is_some() && self.jira_email.is_some() && self.jira_api_token.is_some()
    }

    pub fn dora_auto_enabled(&self) -> bool {
        self.dora_auto
            .unwrap_or_else(|| self.dora_auto_create.unwrap_or(false) || self.dora_auto_transition.unwrap_or(false))
    }

    pub fn dora_triage_link_done_enabled(&self) -> bool {
        self.dora_triage_link_done.unwrap_or(false)
    }

    pub fn auto_update_enabled(&self) -> bool {
        self.auto_update.unwrap_or(true)
    }
}

fn parse_bool(s: &str) -> Result<bool> {
    match s.trim().to_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Ok(true),
        "false" | "0" | "no" | "off" => Ok(false),
        other => bail!("'{other}' is not true/false"),
    }
}

#[derive(Debug, Default, Serialize)]
pub struct SyncReport {
    pub new: usize,
    pub updated: usize,
    pub closed: usize,
}

impl std::fmt::Display for SyncReport {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "Jira: {} new, {} updated, {} closed", self.new, self.updated, self.closed)
    }
}

fn auth_header(cfg: &Config) -> Result<(String, String)> {
    if !cfg.ready() {
        bail!("Jira is not configured. Run: td config set jira_base_url https://<site>.atlassian.net ; td config set jira_email <you> ; td config set jira_api_token <token>");
    }
    let base = cfg.jira_base_url.as_deref().unwrap().trim_end_matches('/').to_string();
    let auth = base64::engine::general_purpose::STANDARD.encode(format!(
        "{}:{}",
        cfg.jira_email.as_deref().unwrap(),
        cfg.jira_api_token.as_deref().unwrap()
    ));
    Ok((base, format!("Basic {auth}")))
}

fn search(cfg: &Config, jql: &str) -> Result<Vec<JiraIssue>> {
    let (base, auth) = auth_header(cfg)?;
    let mut out = Vec::new();
    let mut next: Option<String> = None;
    loop {
        let mut body = json!({
            "jql": jql,
            "fields": ["summary", "status", "project", "statuscategorychangedate", "updated"],
            "maxResults": 100
        });
        if let Some(t) = &next {
            body["nextPageToken"] = json!(t);
        }
        let mut resp = ureq::post(&format!("{base}/rest/api/3/search/jql"))
            .header("Authorization", &auth)
            .header("Accept", "application/json")
            .send_json(&body)
            .context("Jira search request failed")?;
        let v: Value = resp.body_mut().read_json().context("Jira returned something that is not JSON")?;
        for i in v["issues"].as_array().map(Vec::as_slice).unwrap_or_default() {
            let Some(key) = i["key"].as_str() else { continue };
            let f = &i["fields"];
            let cat = f["status"]["statusCategory"]["key"].as_str().map(String::from);
            out.push(JiraIssue {
                key: key.to_string(),
                summary: f["summary"].as_str().unwrap_or("(no summary)").to_string(),
                status: f["status"]["name"].as_str().unwrap_or("").to_string(),
                done: cat.as_deref() == Some("done"),
                status_category: cat,
                status_since: f["statuscategorychangedate"].as_str().map(normalize_jira_ts),
                updated_at: f["updated"].as_str().map(normalize_jira_ts),
                url: Some(format!("{base}/browse/{key}")),
                project: f["project"]["key"].as_str().map(String::from),
            });
        }
        next = v["nextPageToken"].as_str().map(String::from);
        if next.is_none() || out.len() >= 1000 {
            return Ok(out);
        }
    }
}

/// Jira Cloud timestamps often look like `2026-12-21T14:06:35.123-0300` (no colon in TZ offset).
/// Normalize to RFC 3339 (`-03:00`) so `chrono::DateTime::parse_from_rfc3339` always succeeds.
pub fn normalize_jira_ts(raw: &str) -> String {
    let s = raw.trim();
    if s.len() >= 5 {
        let tail = &s[s.len() - 5..];
        if (tail.starts_with('+') || tail.starts_with('-')) && tail[1..].bytes().all(|b| b.is_ascii_digit()) {
            return format!("{}{}:{}", &s[..s.len() - 5], &tail[..3], &tail[3..]);
        }
    }
    s.to_string()
}

/// One live workflow transition available for a Jira issue right now.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JiraTransition {
    pub id: String,
    pub name: String,
    pub to_name: String,
    /// new | indeterminate | done
    pub to_category: String,
}

/// High-level DORA workflow target, resolved dynamically against an issue's real Jira transitions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Todo,
    Start,
    Review,
    Done,
}

impl Stage {
    pub fn parse(s: &str) -> Result<Stage> {
        Ok(match s.trim().to_lowercase().as_str() {
            "todo" | "backlog" | "pause" => Stage::Todo,
            "start" | "doing" | "in_progress" | "in-progress" | "progress" => Stage::Start,
            "review" | "in_review" | "in-review" | "qa" => Stage::Review,
            "done" | "close" | "complete" => Stage::Done,
            other => bail!("unknown stage '{other}' (todo, start, review, done)"),
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            Stage::Todo => "To Do",
            Stage::Start => "In Progress",
            Stage::Review => "Review",
            Stage::Done => "Done",
        }
    }
}

fn is_cancelled(name: &str) -> bool {
    let l = name.to_lowercase();
    ["wont do", "won't do", "icebox", "cancel", "historial", "reject", "duplicate"].iter().any(|k| l.contains(k))
}

fn is_blocked(name: &str) -> bool {
    let l = name.to_lowercase();
    l.contains("block") || l.contains("bloquead")
}

pub fn is_review_status(name: &str) -> bool {
    let l = name.to_lowercase();
    ["review", "revisión", "revision", "qa", "espera instal"].iter().any(|k| l.contains(k)) && !l.contains("qa done")
}

fn is_in_progress_status(name: &str, cat: &str) -> bool {
    let l = name.to_lowercase();
    cat == "indeterminate" && !is_review_status(name) && !is_blocked(name) && !l.contains("backlog")
}

fn is_done_status(name: &str, cat: &str) -> bool {
    cat == "done" && !is_cancelled(name)
}

fn is_todo_status(name: &str, cat: &str) -> bool {
    let l = name.to_lowercase();
    (cat == "new" || l.contains("backlog")) && !is_review_status(name)
}

fn is_todo_like_name(name: &str) -> bool {
    let l = name.trim().to_lowercase();
    l.is_empty() || matches!(l.as_str(), "to do" | "todo" | "backlog" | "open" | "selected for development" | "new")
}

/// Pick the best available Jira transition for `stage`.
/// Returns `(transition, is_intermediate)` — `is_intermediate` is true when the Jira workflow
/// cannot jump directly to `stage` OR when DORA hygiene requires stepping through `In Progress`
/// before moving a `To Do` / `Backlog` ticket straight to `Done` (or `Review`).
pub fn pick_transition(available: &[JiraTransition], current_status: &str, stage: Stage) -> Option<(JiraTransition, bool)> {
    let not_same = |t: &&JiraTransition| !t.to_name.eq_ignore_ascii_case(current_status);
    let find_start = || {
        available
            .iter()
            .filter(not_same)
            .find(|t| t.to_name.eq_ignore_ascii_case("in progress"))
            .or_else(|| available.iter().filter(not_same).find(|t| is_in_progress_status(&t.to_name, &t.to_category)))
            .cloned()
    };
    let find_review = || {
        // Only consider review statuses in the 'indeterminate' category so a 'new'-category QA bucket
        // does not reset Jira Cycle Time back to To Do.
        let is_indet = |t: &&JiraTransition| t.to_category == "indeterminate";
        for pref in ["espera de review", "code review", "in review", "en review", "espera instalación", "qa"] {
            if let Some(t) = available.iter().filter(not_same).filter(is_indet).find(|t| t.to_name.eq_ignore_ascii_case(pref)) {
                return Some(t.clone());
            }
        }
        available.iter().filter(not_same).filter(is_indet).find(|t| is_review_status(&t.to_name)).cloned()
    };
    let find_done = || {
        for pref in ["done", "qa done"] {
            if let Some(t) = available.iter().filter(not_same).find(|t| t.to_name.eq_ignore_ascii_case(pref)) {
                return Some(t.clone());
            }
        }
        available.iter().filter(not_same).find(|t| is_done_status(&t.to_name, &t.to_category)).cloned()
    };
    let find_todo = || {
        for pref in ["to do", "selected for development", "backlog"] {
            if let Some(t) = available.iter().filter(not_same).find(|t| t.to_name.eq_ignore_ascii_case(pref)) {
                return Some(t.clone());
            }
        }
        available.iter().filter(not_same).find(|t| is_todo_status(&t.to_name, &t.to_category)).cloned()
    };

    let from_todo = is_todo_like_name(current_status);
    match stage {
        Stage::Start => find_start().map(|t| (t, false)),
        Stage::Review => {
            if from_todo && let Some(s) = find_start() {
                return Some((s, true));
            }
            find_review().map(|t| (t, false)).or_else(|| find_start().map(|t| (t, true)))
        }
        Stage::Done => {
            // Never jump straight To Do -> Done in a Jira-only DORA tool: touch In Progress first so
            // Jira's changelog records a valid In Progress timestamp for Cycle Time.
            if from_todo && let Some(s) = find_start() {
                return Some((s, true));
            }
            find_done()
                .map(|t| (t, false))
                .or_else(|| find_review().map(|t| (t, true)))
                .or_else(|| find_start().map(|t| (t, true)))
        }
        Stage::Todo => find_todo().map(|t| (t, false)),
    }
}

/// Fetch live available transitions for one Jira issue.
pub fn transitions(cfg: &Config, key: &str) -> Result<Vec<JiraTransition>> {
    let (base, auth) = auth_header(cfg)?;
    let mut resp = ureq::get(&format!("{base}/rest/api/3/issue/{key}/transitions"))
        .header("Authorization", &auth)
        .header("Accept", "application/json")
        .call()
        .with_context(|| format!("fetching Jira transitions for {key}"))?;
    let v: Value = resp.body_mut().read_json().context("Jira transitions response was not JSON")?;
    let mut out = Vec::new();
    for t in v["transitions"].as_array().map(Vec::as_slice).unwrap_or_default() {
        let Some(id) = t["id"].as_str() else { continue };
        out.push(JiraTransition {
            id: id.to_string(),
            name: t["name"].as_str().unwrap_or("").to_string(),
            to_name: t["to"]["name"].as_str().unwrap_or("").to_string(),
            to_category: t["to"]["statusCategory"]["key"].as_str().unwrap_or("").to_string(),
        });
    }
    Ok(out)
}

/// Apply an approved transition on a Jira issue.
pub fn apply_transition(cfg: &Config, key: &str, transition_id: &str) -> Result<()> {
    let (base, auth) = auth_header(cfg)?;
    ureq::post(&format!("{base}/rest/api/3/issue/{key}/transitions"))
        .header("Authorization", &auth)
        .header("Accept", "application/json")
        .send_json(json!({ "transition": { "id": transition_id } }))
        .with_context(|| format!("transitioning {key} via transition {transition_id}"))?;
    Ok(())
}

/// Attach a GitHub PR as a clean Remote Web Link on a Jira issue (idempotent per PR URL).
pub fn add_remote_link(cfg: &Config, key: &str, url: &str, title: &str) -> Result<()> {
    let (base, auth) = auth_header(cfg)?;
    let body = json!({
        "globalId": format!("github-pr:{url}"),
        "application": { "type": "com.github", "name": "GitHub" },
        "relationship": "implemented by",
        "object": {
            "url": url,
            "title": title,
            "icon": {
                "url16x16": "https://github.githubassets.com/favicons/favicon.png",
                "title": "GitHub Pull Request"
            }
        }
    });
    ureq::post(&format!("{base}/rest/api/3/issue/{key}/remotelink"))
        .header("Authorization", &auth)
        .header("Accept", "application/json")
        .send_json(&body)
        .with_context(|| format!("adding remote link on {key}"))?;
    Ok(())
}

/// Post a short plain-text comment on a Jira issue (ADF v1).
pub fn add_comment(cfg: &Config, key: &str, text: &str) -> Result<()> {
    let (base, auth) = auth_header(cfg)?;
    let body = json!({
        "body": {
            "type": "doc",
            "version": 1,
            "content": [{
                "type": "paragraph",
                "content": [{ "type": "text", "text": text }]
            }]
        }
    });
    ureq::post(&format!("{base}/rest/api/3/issue/{key}/comment"))
        .header("Authorization", &auth)
        .header("Accept", "application/json")
        .send_json(&body)
        .with_context(|| format!("adding comment on {key}"))?;
    Ok(())
}

/// Fetch the current Jira user's accountId so newly created issues can be assigned to them.
fn myself_account_id(cfg: &Config) -> Option<String> {
    let (base, auth) = auth_header(cfg).ok()?;
    let mut resp = ureq::get(&format!("{base}/rest/api/3/myself"))
        .header("Authorization", &auth)
        .header("Accept", "application/json")
        .call()
        .ok()?;
    let v: Value = resp.body_mut().read_json().ok()?;
    v["accountId"].as_str().map(String::from)
}

/// Verify Jira credentials and return `(displayName, accountId)`.
pub fn verify_auth(cfg: &Config) -> Result<(String, String)> {
    let (base, auth) = auth_header(cfg)?;
    let mut resp = ureq::get(&format!("{base}/rest/api/3/myself"))
        .header("Authorization", &auth)
        .header("Accept", "application/json")
        .call()
        .context("Jira authentication check failed")?;
    let v: Value = resp.body_mut().read_json().context("Jira /myself response was not JSON")?;
    Ok((
        v["displayName"].as_str().unwrap_or("(unknown)").to_string(),
        v["accountId"].as_str().unwrap_or("").to_string(),
    ))
}

/// What `discover_board` learned from a Jira Agile board URL or ID.
#[derive(Debug, Clone, Serialize)]
pub struct BoardDiscovery {
    pub board_id: String,
    pub board_name: String,
    pub filter_jql: Option<String>,
    pub project_key: Option<String>,
    pub labels: Vec<String>,
    pub issue_type: Option<String>,
    pub open_epics: Vec<(String, String)>,
    pub create_fields: serde_json::Map<String, Value>,
}

/// Parse a Jira board ID or board URL into `(board_id, optional_project_key)`.
/// Accepts `"1310"` or `"https://site.atlassian.net/jira/software/projects/PROJ/boards/1310?..."`.
pub fn parse_board_ref(input: &str) -> Option<(String, Option<String>)> {
    let s = input.trim();
    if s.is_empty() {
        return None;
    }
    if s.bytes().all(|b| b.is_ascii_digit()) {
        return Some((s.to_string(), None));
    }
    let clean = s.split(['?', '#']).next().unwrap_or(s);
    let segs: Vec<&str> = clean.split('/').filter(|p| !p.is_empty()).collect();
    let board_id = segs
        .windows(2)
        .find(|w| w[0].eq_ignore_ascii_case("boards"))
        .map(|w| w[1])
        .filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))?
        .to_string();
    let proj = segs
        .windows(2)
        .find(|w| w[0].eq_ignore_ascii_case("projects"))
        .map(|w| w[1].to_uppercase());
    Some((board_id, proj))
}

/// Extract required labels from a Jira board filter JQL (e.g. `labels in (Exploration)` or `labels = "team-a"`).
pub fn extract_jql_labels(jql: &str) -> Vec<String> {
    let low = jql.to_lowercase();
    let mut out = Vec::new();
    let mut pos = 0;
    while let Some(rel) = low[pos..].find("labels") {
        let idx = pos + rel + 6;
        pos = idx;
        let rest = jql[idx..].trim_start();
        let rest_low = rest.to_lowercase();
        if let Some(after) = rest_low.strip_prefix("in") {
            let off = rest.len() - after.len();
            let tail = rest[off..].trim_start();
            if let Some(inner) = tail.strip_prefix('(').and_then(|t| t.split(')').next()) {
                for tok in inner.split(',') {
                    let clean = tok.trim().trim_matches('"').trim_matches('\'');
                    if !clean.is_empty() && !out.iter().any(|x: &String| x.eq_ignore_ascii_case(clean)) {
                        out.push(clean.to_string());
                    }
                }
            }
        } else if let Some(after) = rest.strip_prefix('=') {
            let tok = after
                .trim_start()
                .split(|c: char| c.is_whitespace() || c == ')')
                .next()
                .unwrap_or("")
                .trim_matches('"')
                .trim_matches('\'');
            if !tok.is_empty() && !out.iter().any(|x: &String| x.eq_ignore_ascii_case(tok)) {
                out.push(tok.to_string());
            }
        }
    }
    out
}

/// Slim a sampled Jira field value down to the minimal write shape accepted by POST /rest/api/3/issue.
fn compact_field_value(v: &Value) -> Option<Value> {
    let obj = v.as_object()?;
    if let Some(id) = obj.get("id").and_then(Value::as_str) {
        if let Some(child_id) = obj.get("child").and_then(|c| c.get("id")).and_then(Value::as_str) {
            return Some(json!({ "id": id, "child": { "id": child_id } }));
        }
        return Some(json!({ "id": id }));
    }
    if let Some(name) = obj.get("name").and_then(Value::as_str) {
        return Some(json!({ "name": name }));
    }
    None
}

/// Inspect a Jira Agile board (by URL or ID) to auto-detect project, board labels, issue type,
/// open epics, and required custom fields so `td init` needs zero manual JSON editing.
pub fn discover_board(cfg: &Config, board_ref: &str) -> Result<BoardDiscovery> {
    let (board_id, url_proj) = parse_board_ref(board_ref)
        .context("could not parse board ID (pass a number like 42 or a Jira board URL containing /boards/42)")?;
    let (base, auth) = auth_header(cfg)?;
    let get = |path: &str| -> Result<Value> {
        let mut resp = ureq::get(&format!("{base}{path}"))
            .header("Authorization", &auth)
            .header("Accept", "application/json")
            .call()
            .with_context(|| format!("Jira GET {path} failed"))?;
        resp.body_mut().read_json().context("Jira response was not JSON")
    };

    let bcfg = get(&format!("/rest/agile/1.0/board/{board_id}/configuration"))?;
    let board_name = bcfg["name"].as_str().unwrap_or("(unnamed board)").to_string();
    let filter_jql = bcfg["filter"]["id"]
        .as_str()
        .and_then(|fid| get(&format!("/rest/api/3/filter/{fid}")).ok())
        .and_then(|f| f["jql"].as_str().map(String::from));
    let labels = filter_jql.as_deref().map(extract_jql_labels).unwrap_or_default();

    // Sample recently updated open issues on the board to detect project key, active epics, and required custom field values
    let sample = get(&format!(
        "/rest/agile/1.0/board/{board_id}/issue?jql=statusCategory%20!%3D%20Done%20ORDER%20BY%20updated%20DESC&maxResults=30"
    ))
    .or_else(|_| get(&format!("/rest/agile/1.0/board/{board_id}/issue?maxResults=25")))
    .unwrap_or_else(|_| json!({ "issues": [] }));
    let issues = sample["issues"].as_array().map(Vec::as_slice).unwrap_or_default();

    let project_key = url_proj.or_else(|| {
        issues
            .iter()
            .find_map(|i| i["fields"]["project"]["key"].as_str().map(|s| s.to_uppercase()))
    });

    let mut open_epics = Vec::new();
    for iss in issues {
        let Some(key) = iss["key"].as_str() else { continue };
        let f = &iss["fields"];
        let is_done = f["status"]["statusCategory"]["key"].as_str() == Some("done");
        let level = f["issuetype"]["hierarchyLevel"].as_i64().unwrap_or(0);
        let tname = f["issuetype"]["name"].as_str().unwrap_or("").to_lowercase();
        let is_epic = level >= 1 || tname.contains("epic") || tname.contains("épica") || tname.contains("epica");
        if is_epic && !is_done {
            let summary = f["summary"].as_str().unwrap_or("").to_string();
            open_epics.push((key.to_string(), summary));
        }
    }

    let mut create_fields = serde_json::Map::new();
    if !labels.is_empty() {
        create_fields.insert("labels".into(), json!(labels));
    }

    let mut issue_type = None;
    if let Some(proj) = &project_key {
        let itype = resolve_issue_type(cfg, proj, None);
        issue_type = Some(itype.clone());
        // Check required fields for this issue type via createmeta and sample defaults from board issues
        if let Ok(meta_types) = get(&format!("/rest/api/3/issue/createmeta/{proj}/issuetypes")) {
            let type_id = meta_types["issueTypes"]
                .as_array()
                .or_else(|| meta_types["values"].as_array())
                .and_then(|arr| arr.iter().find(|t| t["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(&itype))))
                .and_then(|t| t["id"].as_str());
            if let Some(tid) = type_id
                && let Ok(fmeta) = get(&format!("/rest/api/3/issue/createmeta/{proj}/issuetypes/{tid}"))
            {
                let fields = fmeta["fields"]
                    .as_array()
                    .or_else(|| fmeta["values"].as_array())
                    .map(Vec::as_slice)
                    .unwrap_or_default();
                for fd in fields {
                    if fd["required"].as_bool() != Some(true) {
                        continue;
                    }
                    let Some(fid) = fd["fieldId"].as_str() else { continue };
                    if matches!(fid, "project" | "issuetype" | "summary" | "description" | "reporter" | "assignee") {
                        continue;
                    }
                    // Sample the value from an existing issue on this board
                    if let Some(val) = issues
                        .iter()
                        .filter_map(|i| i["fields"].get(fid))
                        .find_map(compact_field_value)
                    {
                        create_fields.insert(fid.to_string(), val);
                    }
                }
            }
        }
    }

    Ok(BoardDiscovery {
        board_id,
        board_name,
        filter_jql,
        project_key,
        labels,
        issue_type,
        open_epics,
        create_fields,
    })
}

/// Resolve a valid non-subtask issue type name for `project_key` when the caller did not pass one.
fn resolve_issue_type(cfg: &Config, project_key: &str, requested: Option<&str>) -> String {
    if let Some(r) = requested.map(str::trim).filter(|s| !s.is_empty()) {
        return r.to_string();
    }
    let Ok((base, auth)) = auth_header(cfg) else { return "Task".into() };
    let Ok(mut resp) = ureq::get(&format!("{base}/rest/api/3/issue/createmeta/{project_key}/issuetypes"))
        .header("Authorization", &auth)
        .header("Accept", "application/json")
        .call()
    else {
        return "Task".into();
    };
    let Ok(v) = resp.body_mut().read_json::<Value>() else { return "Task".into() };
    let types: Vec<String> = v["issueTypes"]
        .as_array()
        .or_else(|| v["values"].as_array())
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter(|t| t["subtask"].as_bool() != Some(true))
        .filter_map(|t| t["name"].as_str().map(String::from))
        .collect();
    for pref in ["Task", "Ingeniería: Tarea Técnica", "Producto: Tarea", "Story", "Producto: Historia de Usuario"] {
        if let Some(found) = types.iter().find(|t| t.eq_ignore_ascii_case(pref)) {
            return found.clone();
        }
    }
    types.into_iter().next().unwrap_or_else(|| "Task".into())
}

/// Create a Jira issue (e.g. for an unlinked PR), assigned to the current user when possible.
/// Merges any extra fields configured in `jira_create_fields` (e.g. required custom fields).
/// `parent_epic` overrides `cfg.jira_default_epic` when provided.
pub fn create_issue(
    cfg: &Config,
    project_key: &str,
    summary: &str,
    description: &str,
    issue_type: Option<&str>,
    parent_epic: Option<&str>,
) -> Result<String> {
    let (base, auth) = auth_header(cfg)?;
    let proj = project_key.trim().to_uppercase();
    let itype = resolve_issue_type(cfg, &proj, issue_type);
    // Split description paragraphs by blank lines / newlines into clean ADF paragraphs
    let paragraphs: Vec<Value> = description
        .trim()
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| json!({ "type": "paragraph", "content": [{ "type": "text", "text": l }] }))
        .collect();
    let content = if paragraphs.is_empty() {
        vec![json!({ "type": "paragraph", "content": [{ "type": "text", "text": summary.trim() }] })]
    } else {
        paragraphs
    };
    let mut fields = json!({
        "project": { "key": proj },
        "summary": summary.trim(),
        "issuetype": { "name": itype },
        "description": {
            "type": "doc",
            "version": 1,
            "content": content
        }
    });
    if let Some(extra) = cfg.jira_create_fields.as_ref().and_then(Value::as_object)
        && let Some(obj) = fields.as_object_mut()
    {
        for (k, v) in extra {
            obj.entry(k.clone()).or_insert_with(|| v.clone());
        }
    }
    let epic = parent_epic
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| cfg.jira_default_epic.as_deref().map(str::trim).filter(|s| !s.is_empty()));
    if let Some(epic) = epic
        && epic.split('-').next().is_some_and(|p| p.eq_ignore_ascii_case(&proj))
    {
        fields["parent"] = json!({ "key": epic.to_uppercase() });
    }
    if let Some(aid) = myself_account_id(cfg) {
        fields["assignee"] = json!({ "accountId": aid });
    }
    let mut resp = ureq::post(&format!("{base}/rest/api/3/issue"))
        .header("Authorization", &auth)
        .header("Accept", "application/json")
        .send_json(json!({ "fields": fields }))
        .with_context(|| format!("creating Jira issue in project {proj}"))?;
    let v: Value = resp.body_mut().read_json().context("Jira create response was not JSON")?;
    v["key"].as_str().map(String::from).context("Jira did not return an issue key")
}

/// Refresh one specific Jira issue into the local mirror (e.g. immediately after applying a fix).
pub fn refresh_one(db: &Db, key: &str) -> Result<Option<JiraIssue>> {
    let cfg = Config::load();
    let found = search(&cfg, &format!("key = \"{key}\""))?;
    if let Some(issue) = found.first() {
        db.upsert_jira(issue)?;
        return Ok(Some(issue.clone()));
    }
    Ok(None)
}

/// Feed a batch of issues into the mirror.
pub fn import(db: &Db, issues: &[JiraIssue]) -> Result<SyncReport> {
    let mut r = SyncReport::default();
    for i in issues {
        let was_open = db.open_jira_keys()?.contains(&i.key);
        if db.upsert_jira(i)? {
            r.new += 1;
        } else if i.done && was_open {
            r.closed += 1;
        } else {
            r.updated += 1;
        }
    }
    Ok(r)
}

/// Pull the configured JQL, then refresh local issues that dropped out of it
/// (finished or reassigned) so they do not linger as open.
pub fn sync(db: &Db) -> Result<SyncReport> {
    let cfg = Config::load();
    if !cfg.ready() {
        bail!("Jira is not configured. Run: td config set jira_base_url https://<site>.atlassian.net ; td config set jira_email <you> ; td config set jira_api_token <token>");
    }
    let before = db.open_jira_keys()?;
    let issues = search(&cfg, cfg.jira_jql.as_deref().unwrap_or(DEFAULT_JQL))?;
    let mut report = import(db, &issues)?;
    let missing: Vec<&String> = before.iter().filter(|k| !issues.iter().any(|i| &i.key == *k)).collect();
    let mut found = issues.len();
    for chunk in missing.chunks(50) {
        let keys = chunk.iter().map(|k| format!("\"{k}\"")).collect::<Vec<_>>().join(",");
        let gone = search(&cfg, &format!("key in ({keys})"))?;
        found += gone.len();
        let r = import(db, &gone)?;
        report.updated += r.updated;
        report.closed += r.closed;
    }
    // Jira answering with nothing at all, not even for issues known here, is not "no changes"
    if found == 0 && !before.is_empty() {
        bail!(
            "Jira returned no issues, although {} are open here. Nothing was changed; try again in a minute",
            before.len()
        );
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tr(id: &str, name: &str, to_name: &str, to_category: &str) -> JiraTransition {
        JiraTransition { id: id.into(), name: name.into(), to_name: to_name.into(), to_category: to_category.into() }
    }

    #[test]
    fn normalizes_jira_timestamps_without_offset_colon() {
        assert_eq!(normalize_jira_ts("2026-12-21T14:06:35.123-0300"), "2026-12-21T14:06:35.123-03:00");
        assert_eq!(normalize_jira_ts("2026-12-21T14:06:35Z"), "2026-12-21T14:06:35Z");
        assert_eq!(normalize_jira_ts("2026-12-21T14:06:35+00:00"), "2026-12-21T14:06:35+00:00");
    }

    #[test]
    fn picks_step_by_step_workflow_transitions_and_avoids_cancelled_done_states() {
        let strict_backlog = vec![
            tr("31", "Backlog", "Backlog", "new"),
            tr("41", "Selected for Development", "Selected for Development", "new"),
            tr("61", "Wont Do", "Wont Do", "done"),
            tr("81", "Icebox", "Icebox", "done"),
            tr("2", "Start", "In Progress", "indeterminate"),
        ];
        // From Backlog, asking for Start picks In Progress directly; asking for Done steps to In Progress (NOT Wont Do/Icebox)
        let (t, inter) = pick_transition(&strict_backlog, "Backlog", Stage::Start).unwrap();
        assert_eq!(t.to_name, "In Progress");
        assert!(!inter);
        let (t, inter) = pick_transition(&strict_backlog, "Backlog", Stage::Done).unwrap();
        assert_eq!(t.to_name, "In Progress");
        assert!(inter);

        let strict_in_progress = vec![
            tr("31", "Backlog", "Backlog", "new"),
            tr("61", "Wont Do", "Wont Do", "done"),
            tr("81", "Icebox", "Icebox", "done"),
            tr("4", "A revisión", "Espera de Review", "indeterminate"),
            tr("5", "Revisión de código", "Code Review", "indeterminate"),
            tr("17", "Bloqueado", "Blocked", "indeterminate"),
        ];
        let (t, inter) = pick_transition(&strict_in_progress, "In Progress", Stage::Review).unwrap();
        assert_eq!(t.to_name, "Espera de Review");
        assert!(!inter);
        // Done isn't reachable directly from In Progress, so it steps into Espera de Review
        let (t, inter) = pick_transition(&strict_in_progress, "In Progress", Stage::Done).unwrap();
        assert_eq!(t.to_name, "Espera de Review");
        assert!(inter);
    }

    #[test]
    fn picks_flexible_transitions_and_steps_through_in_progress_from_todo() {
        let flex_todo = vec![
            tr("8", "Backlog", "Backlog", "indeterminate"),
            tr("10", "Done", "Done", "done"),
            tr("11", "To Do", "To Do", "new"),
            tr("21", "In Progress", "In Progress", "indeterminate"),
            tr("22", "QA", "QA", "new"),
        ];
        // From To Do, Start is direct, while Review/Done step through In Progress first for Jira DORA Cycle Time
        let (t, inter) = pick_transition(&flex_todo, "To Do", Stage::Start).unwrap();
        assert_eq!(t.to_name, "In Progress");
        assert!(!inter);
        let (t, inter) = pick_transition(&flex_todo, "To Do", Stage::Done).unwrap();
        assert_eq!(t.to_name, "In Progress");
        assert!(inter);
        let (t, inter) = pick_transition(&flex_todo, "To Do", Stage::Review).unwrap();
        assert_eq!(t.to_name, "In Progress");
        assert!(inter);

        // Once in In Progress, Done is reached directly; QA (category=new) is NOT treated as indeterminate Review
        let (t, inter) = pick_transition(&flex_todo, "In Progress", Stage::Done).unwrap();
        assert_eq!(t.to_name, "Done");
        assert!(!inter);
        assert!(pick_transition(&flex_todo, "In Progress", Stage::Review).is_none());
    }

    #[test]
    fn parses_board_urls_and_jql_labels() {
        assert_eq!(parse_board_ref("42"), Some(("42".into(), None)));
        assert_eq!(
            parse_board_ref("https://acme.atlassian.net/jira/software/projects/ENG/boards/1310?filter=assignee"),
            Some(("1310".into(), Some("ENG".into())))
        );
        assert_eq!(parse_board_ref("not-a-board"), None);

        assert_eq!(
            extract_jql_labels("project in (10001) AND labels in (Exploration, \"Team A\") ORDER BY Rank ASC"),
            vec!["Exploration".to_string(), "Team A".to_string()]
        );
        assert_eq!(extract_jql_labels("project = ENG AND labels = backend"), vec!["backend".to_string()]);
    }
}
