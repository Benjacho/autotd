//! Minimal MCP server over stdio (newline-delimited JSON-RPC 2.0), so an AI
//! assistant can read and update the same list the terminal UI shows.

use crate::db::{today, Db, JiraIssue, Todo, View};
use crate::{dora, jira, memory, report, review};
use anyhow::{anyhow, Result};
use serde_json::{json, Value};
use std::io::{BufRead, Write};

const AUTHOR: &str = "claude";

fn tools() -> Value {
    let s = |desc: &str| json!({ "type": "string", "description": desc });
    let reference = s("Todo id (\"12\") or Jira key (\"PROJ-123\")");
    json!([
        { "name": "work_context",
          "description": "Where things stand, to resume work. Call it first in a session, with `repo` set to the folder you are working in. Returns today's focus from the brief, what is remembered about the repository (what it is for, what shipped, what is in flight, what is open, what git shows now), the states of the last AI sessions in it (what each set out to do, finished, decided and left open), the open tasks of its project with the project's goal, recent commits, and the note written when the user last stepped away. Without `repo` it covers all work. The memory is built by td from session transcripts and git; you do not write to it.",
          "inputSchema": { "type": "object", "properties": { "repo": s("The folder you are working in (absolute path) or a repository name. Omit for all work.") } } },
        { "name": "memory_search",
          "description": "Search what td remembers: AI session states (what was done, decided, found and left open), repository memory and the user's commits. Use it before redoing or re-deciding something: 'what did we decide about X', 'was Y already tried', 'why did Z fail'. Any of the words may match, best matches first. The best matching session comes in full; the others show only the lines that match. Pass `id` instead of `query` to read another session's full state. For where a repository stands now, use work_context.",
          "inputSchema": { "type": "object", "properties": {
              "query": s("Words to look for: the names and terms an answer would contain"),
              "id": s("A session id from an earlier result: returns that session's full state"),
              "repo": s("Only this repository: an absolute path or a name. When nothing matches there, all repositories are searched."),
              "limit": { "type": "integer", "description": "Default 6" } } } },
        { "name": "todo_review",
          "description": "Daily review: what carried over from earlier days, what is planned for today, what was finished today, today's progress notes, and open counts per project. Start here.",
          "inputSchema": { "type": "object", "properties": {} } },
        { "name": "brief_write",
          "description": "Write the day's brief: the first screen the user reads to recover context and pick a focus, also given to their AI agents at the start of a session. Compose it from work_context, todo_review, todo_activity and what was worked on. Plain, 160-240 words so it fits one screen, each bullet one sentence, no ids, paths or jargon. Use these sections, each a line starting with '# ': 'Focus' (one or two sentences: the single most important thing to move today and why, tied to a project goal when there is one), 'Since yesterday' (one bullet per project or thread: what moved; say 'shipped' only for committed or merged work, 'in progress' otherwise), 'In flight' (work started and not finished, each ending with its next step after ' → '), 'Today' (the plan, in order), and optionally 'Needs you' (decisions only the user can make, things stalled for days, a goal at risk). Lines starting with '- ' are bullets. Write tomorrow's brief at the end of a working day and refresh today's when the day starts. Replaces any brief already stored for that day (the replaced text is kept as an earlier version). td also writes one by itself each morning, signed 'auto', from the task list and the Claude Code sessions; replace it when you can write a better one.",
          "inputSchema": { "type": "object", "properties": {
              "day": s("today (default), tomorrow or YYYY-MM-DD"),
              "text": s("The brief, plain version (shown in the terminal)"),
              "html": s("Optional richer version for the web page (the user opens it with `o`): an HTML fragment with the same narrative plus graphics where a picture explains faster than words, e.g. an inline SVG showing how the day's tasks depend on each other, or a small chart of a result. Use <h2> for sections, <p>, <ul>, and <figure><svg viewBox=...>...</svg><figcaption>...</figcaption></figure>. In SVG use the page's CSS variables so it works in light and dark: var(--fg), var(--muted), var(--line), var(--accent), var(--done), var(--doing), var(--card). At most two figures; each must carry information, not decoration. No scripts, no external resources.") }, "required": ["text"] } },
        { "name": "brief_get",
          "description": "Read the stored brief for a day (default today), plus history and earlier versions.",
          "inputSchema": { "type": "object", "properties": { "day": s("today, tomorrow or YYYY-MM-DD") } } },
        { "name": "project_set",
          "description": "Record what a project is for. `goal` is the outcome it should reach, in the user's words (the brief ties the day's focus to it); `due` is when; `north_star` marks whether its work counts toward the product's north star (direct value). Only the fields given change. Only on the user's say-so.",
          "inputSchema": { "type": "object", "properties": {
              "project": s("Project name"),
              "goal": s("The outcome the project is for; empty string clears it"),
              "due": s("today, tomorrow or YYYY-MM-DD; empty string clears it"),
              "repo": s("A repository that belongs to this project (absolute path or name), so work_context for it returns the project's goal and tasks"),
              "north_star": { "type": "boolean" } }, "required": ["project"] } },
        { "name": "todo_list",
          "description": "List todos. Views: open (everything not done), today (planned + finished today), backlog (internal, unplanned), jira (open mirrored Jira issues), done, all.",
          "inputSchema": { "type": "object", "properties": {
              "view": { "type": "string", "enum": ["today", "open", "backlog", "jira", "done", "all"], "description": "Default: open (everything not done, grouped by project)" },
              "project": s("Only this project") } } },
        { "name": "todo_get",
          "description": "One todo with its notes, its full progress log, and the states of the AI sessions that worked on it.",
          "inputSchema": { "type": "object", "properties": { "ref": reference }, "required": ["ref"] } },
        { "name": "todo_add",
          "description": "Create an internal todo (work not tracked in Jira).",
          "inputSchema": { "type": "object", "properties": {
              "title": s("Short, concrete outcome in plain words"),
              "notes": s("Short plain description for the user (1-3 sentences, no paths or jargon)."),
              "meta": s("Working context for the assistant: file paths, queries, technical detail."),
              "project": s("Project name to group under"),
              "plan_for": s("Plan it for a day: today, tomorrow or YYYY-MM-DD"),
              "before": s("Place it directly before this todo (id or Jira key)"),
              "today": { "type": "boolean", "description": "Plan it for today" } },
            "required": ["title"] } },
        { "name": "todo_activity",
          "description": "Recent timeline across all todos, newest first: progress notes and automatic events (created, status changes, planning), each with its author.",
          "inputSchema": { "type": "object", "properties": { "limit": { "type": "integer", "description": "Default 40" } } } },
        { "name": "project_list",
          "description": "Projects with todo / doing / done counts, last activity, and each project's goal, due date and whether it serves the north star.",
          "inputSchema": { "type": "object", "properties": {} } },
        { "name": "todo_update",
          "description": "Change a todo. Only the fields given are changed. status: todo | doing | done. today: true plans it for today, false sends it back to the backlog. Never writes to Jira.",
          "inputSchema": { "type": "object", "properties": {
              "ref": reference,
              "title": s("New title"),
              "notes": s("Replaces the description. Description for the user, who reads this list to review work: one to three short plain sentences on what this is and why it matters. No paths, queries or jargon."),
              "meta": s("Replaces the meta. Your own working context, hidden from the user by default: file paths, queries, numbers, technical detail, how to resume."),
              "project": s("Project name; empty string clears it"),
              "status": { "type": "string", "enum": ["todo", "doing", "done"] },
              "plan_for": s("today, tomorrow or YYYY-MM-DD"),
              "before": s("Reorder: place it directly before this todo (id or Jira key)"),
              "today": { "type": "boolean" } },
            "required": ["ref"] } },
        { "name": "todo_log",
          "description": "Append a dated progress note to a todo: what was done, what was decided, what is blocking, what comes next. Use it as work advances so the daily review shows how things moved.",
          "inputSchema": { "type": "object", "properties": { "ref": reference, "text": s("The note") }, "required": ["ref", "text"] } },
        { "name": "todo_delete",
          "description": "Delete a todo and its log permanently. Only when the user asks for it.",
          "inputSchema": { "type": "object", "properties": { "ref": reference }, "required": ["ref"] } },
        { "name": "jira_sync",
          "description": "Refresh the Jira mirror (read-only on the Jira side) and GitHub PRs. With no arguments, pulls using the configured API token and gh CLI. With `issues`, imports that list instead, e.g. issues fetched through another Jira connector.",
          "inputSchema": { "type": "object", "properties": {
              "issues": { "type": "array", "items": { "type": "object", "properties": {
                  "key": s("Issue key"), "summary": s("Issue title"), "status": s("Jira status name"),
                  "done": { "type": "boolean", "description": "True when the Jira status category is Done" },
                  "url": s("Browse URL"), "project": s("Project to group under") },
                "required": ["key", "summary"] } } } } },
        { "name": "dora_alerts",
          "description": "Check DORA & Jira hygiene alerts (unlinked PRs, merged PRs with open Jira, stale WIP, review wait). Read-only unless `sync` is true.",
          "inputSchema": { "type": "object", "properties": {
              "sync": { "type": "boolean", "description": "Pull latest Jira issues and GitHub PRs first (default false)" } } } },
        { "name": "jira_fix_preview",
          "description": "Preview an approve-to-fix plan for a DORA alert or Jira issue + PR without mutating Jira or GitHub. Returns exact steps AND live available Jira transitions. Always show this preview and get user approval before calling jira_fix_apply.",
          "inputSchema": { "type": "object", "properties": {
              "alert_id": s("An alert `id` from dora_alerts"),
              "jira_key": s("Jira issue key"),
              "pr": s("GitHub PR reference (URL, repo#123, or #123)"),
              "stage": { "type": "string", "enum": ["todo", "start", "review", "done"], "description": "Target Jira stage (resolved against live workflow transitions)" },
              "transition_id": s("Exact Jira transition ID or name"),
              "tag_pr": { "type": "boolean", "description": "Also prefix the GitHub PR title with [JIRA-KEY] (default true)" },
              "comment": s("Optional short Jira comment to post") } } },
        { "name": "jira_fix_apply",
          "description": "Execute a user-approved Jira/PR fix (transition Jira issue, attach PR remote link, retitle PR with [JIRA-KEY], or create a Jira ticket for an unlinked PR). NEVER call without explicit user approval of the preview from jira_fix_preview.",
          "inputSchema": { "type": "object", "properties": {
              "alert_id": s("An alert `id` from dora_alerts"),
              "jira_key": s("Jira issue key to link/update"),
              "pr": s("GitHub PR reference (URL, repo#123, or #123)"),
              "stage": { "type": "string", "enum": ["todo", "start", "review", "done"] },
              "transition_id": s("Exact Jira transition ID or name"),
              "tag_pr": { "type": "boolean", "description": "Retitle the GitHub PR to prefix [JIRA-KEY] (default true)" },
              "comment": s("Optional short Jira comment to post"),
              "create_project": s("Create a new Jira ticket in this project key (e.g. PROJ) for `pr` instead of linking an existing key"),
              "create_summary": s("Optional summary when creating a new Jira ticket (defaults to PR title)"),
              "create_type": s("Optional Jira issue type when creating (default Task)") } } },
        { "name": "work_report",
          "description": "Generate a team & product-ready standup or weekly impact report from real merged PRs, Jira deliverables, and DORA flow metrics.",
          "inputSchema": { "type": "object", "properties": {
              "kind": { "type": "string", "enum": ["standup", "week"], "description": "Default: week" },
              "days": { "type": "integer", "description": "Optional custom lookback window in days" },
              "raw": { "type": "boolean", "description": "Return fast deterministic summary without calling Claude CLI (default false)" },
              "lang": s("Optional language code (e.g. en, es)") } } }
    ])
}

fn with_log(db: &Db, t: &Todo) -> Result<Value> {
    let mut v = serde_json::to_value(t)?;
    v["log"] = serde_json::to_value(db.logs(t.id)?)?;
    Ok(v)
}

/// A repository given by an agent, as a path or a name → its name.
fn repo_arg(a: &Value) -> Option<String> {
    a.get("repo").and_then(Value::as_str).map(str::trim).filter(|r| !r.is_empty()).map(memory::resolve_repo)
}

fn call(db: &Db, name: &str, a: &Value) -> Result<Value> {
    let str_arg = |k: &str| a.get(k).and_then(Value::as_str);
    let target = || -> Result<Todo> { db.resolve(str_arg("ref").ok_or_else(|| anyhow!("missing 'ref'"))?) };
    Ok(match name {
        "work_context" => memory::WorkContext::load(db, repo_arg(a).as_deref())?.json(db),
        "memory_search" => {
            if let Some(id) = str_arg("id").map(str::trim).filter(|i| !i.is_empty()) {
                let s = db.session(id)?.ok_or_else(|| anyhow!("no session '{id}' in the memory"))?;
                return Ok(memory::session_json(db, &s));
            }
            let query = str_arg("query").ok_or_else(|| anyhow!("give 'query' (words to look for) or 'id' (a session to read in full)"))?;
            let limit = a.get("limit").and_then(Value::as_u64).unwrap_or(6).clamp(1, 20) as usize;
            let repo = repo_arg(a);
            let mut hits = db.search(query, repo.as_deref(), limit + 12)?;
            // an agent in the wrong folder, or asking about work done elsewhere, still gets an answer
            let elsewhere = repo.is_some() && !hits.iter().any(|h| h.kind != "commit");
            if elsewhere {
                hits = db.search(query, None, limit + 12)?;
            }
            // states and repositories carry the answers; a few commits follow as evidence
            let (commits, states): (Vec<_>, Vec<_>) = hits.iter().partition(|h| h.kind == "commit");
            let mut matches: Vec<Value> = states.into_iter().take(limit).chain(commits.into_iter().take(3)).map(|h| memory::hit_json(db, h, query)).collect();
            // the best matching session is most often the answer: give its whole state, so the
            // lines around the ones that matched are there too. The rest stay short.
            if let Some(best) = hits.iter().find(|h| h.kind == "session").and_then(|h| db.session(&h.id).ok().flatten())
                && let Some(m) = matches.iter_mut().find(|m| m["kind"] == "session" && m["id"] == best.id.as_str())
            {
                let mut full = memory::session_json(db, &best);
                full["kind"] = json!("session");
                full["shown"] = json!("in full");
                *m = full;
            }
            let mut v = json!({ "matches": matches, "to_read_more": "the first session is shown in full; for another, memory_search with its `id`" });
            if elsewhere {
                v["note"] = json!("Nothing matched in that repository; these are from all repositories.");
            }
            v
        }
        "todo_review" => review::json(db)?,
        "project_set" => {
            let p = str_arg("project").ok_or_else(|| anyhow!("missing 'project'"))?;
            if let Some(yes) = a.get("north_star").and_then(Value::as_bool) {
                db.set_north_star(p, yes)?;
            }
            if let Some(r) = repo_arg(a) {
                db.set_repo_project(&r, p)?;
            }
            if str_arg("goal").is_some() || str_arg("due").is_some() {
                let due = match str_arg("due").map(str::trim) {
                    Some("") => Some(String::new()),
                    Some(d) => Some(crate::db::parse_day(d)?),
                    None => None,
                };
                db.set_goal(p, str_arg("goal"), due.as_deref())?;
            }
            let goal = db.project_goals()?.into_iter().find(|g| g.0.eq_ignore_ascii_case(p));
            json!({ "project": p, "north_star": db.is_north_star(p)?, "goal": goal.as_ref().and_then(|g| g.2.clone()), "due": goal.and_then(|g| g.3) })
        }
        "brief_write" => {
            let day = crate::db::parse_day(str_arg("day").unwrap_or("today"))?;
            serde_json::to_value(db.set_brief(&day, str_arg("text").ok_or_else(|| anyhow!("missing 'text'"))?, str_arg("html"), AUTHOR)?)?
        }
        "brief_get" => {
            let day = crate::db::parse_past_day(str_arg("day").unwrap_or("today"))?;
            json!({ "day": day, "brief": db.brief(&day)?, "earlier_versions": db.brief_versions(&day)?, "history": db.brief_index()? })
        }
        "todo_list" => {
            let view = View::parse(str_arg("view").unwrap_or("open"))?;
            json!({ "date": today(), "todos": db.list(view, str_arg("project"))? })
        }
        "todo_get" => {
            let t = target()?;
            let mut v = with_log(db, &t)?;
            v["sessions"] = db.sessions(None, None, Some(t.id), 5)?.iter().map(|s| memory::session_json(db, s)).collect();
            v
        }
        "todo_add" => {
            let title = str_arg("title").ok_or_else(|| anyhow!("missing 'title'"))?;
            let today = a.get("today").and_then(Value::as_bool).unwrap_or(false);
            let mut t = db.add(title, str_arg("notes").unwrap_or(""), str_arg("project"), today, AUTHOR)?;
            if let Some(m) = str_arg("meta") {
                t = db.set_meta(t.id, m)?;
            }
            if let Some(b) = str_arg("before") {
                db.move_before(t.id, db.resolve(b)?.id)?;
            }
            match str_arg("plan_for") {
                Some(d) => serde_json::to_value(db.plan_on(t.id, Some(&crate::db::parse_day(d)?), AUTHOR)?)?,
                None => serde_json::to_value(db.get(t.id)?)?,
            }
        }
        "todo_activity" => {
            let limit = a.get("limit").and_then(Value::as_u64).unwrap_or(40) as usize;
            let rows: Vec<Value> = db
                .activity(limit)?
                .into_iter()
                .map(|(l, title, project)| json!({ "at": l.at, "author": l.author, "kind": l.kind, "text": l.text, "todo_id": l.todo_id, "todo": title, "project": project }))
                .collect();
            json!({ "activity": rows })
        }
        "project_list" => serde_json::to_value(db.projects()?)?,
        "todo_update" => {
            let id = target()?.id;
            if let Some(v) = str_arg("title") {
                db.set_title(id, v)?;
            }
            if let Some(v) = str_arg("notes") {
                db.set_notes(id, v)?;
            }
            if let Some(v) = str_arg("meta") {
                db.set_meta(id, v)?;
            }
            if let Some(v) = str_arg("project") {
                db.set_project(id, Some(v))?;
            }
            if let Some(v) = str_arg("status") {
                db.set_status(id, v, AUTHOR)?;
            }
            if let Some(d) = str_arg("plan_for") {
                db.plan_on(id, Some(&crate::db::parse_day(d)?), AUTHOR)?;
            }
            if let Some(b) = str_arg("before") {
                db.move_before(id, db.resolve(b)?.id)?;
            }
            if let Some(v) = a.get("today").and_then(Value::as_bool) {
                db.plan(id, v, AUTHOR)?;
            }
            with_log(db, &db.get(id)?)?
        }
        "todo_log" => {
            let id = target()?.id;
            db.add_log(id, AUTHOR, str_arg("text").ok_or_else(|| anyhow!("missing 'text'"))?)?;
            with_log(db, &db.get(id)?)?
        }
        "todo_delete" => {
            let t = target()?;
            db.delete(t.id)?;
            json!({ "deleted": t.id, "title": t.title })
        }
        "jira_sync" => match a.get("issues") {
            Some(list) => {
                let issues: Vec<JiraIssue> = serde_json::from_value(list.clone())?;
                serde_json::to_value(jira::import(db, &issues)?)?
            }
            None => {
                let jira_rep = jira::sync(db)?;
                let pr_rep = dora::sync_prs(db).ok();
                let alerts = dora::evaluate(db).unwrap_or_default();
                json!({ "jira": jira_rep, "prs": pr_rep, "dora_alerts": alerts.len() })
            }
        },
        "dora_alerts" => {
            if a.get("sync").and_then(Value::as_bool).unwrap_or(false) {
                let _ = jira::sync(db);
                let _ = dora::sync_prs(db);
            }
            let alerts = dora::evaluate(db)?;
            let prs = db.prs(None, None, 20)?;
            json!({ "alerts": alerts, "pull_requests": prs })
        }
        "jira_fix_preview" => {
            let tag_pr = a.get("tag_pr").and_then(Value::as_bool).unwrap_or(true);
            let plan = build_mcp_plan(db, a, tag_pr)?;
            serde_json::to_value(plan)?
        }
        "jira_fix_apply" => {
            let tag_pr = a.get("tag_pr").and_then(Value::as_bool).unwrap_or(true);
            if let Some(proj) = str_arg("create_project").map(str::trim).filter(|s| !s.is_empty()) {
                let pr_ref = str_arg("pr").ok_or_else(|| anyhow!("'pr' is required when creating a Jira ticket for a PR"))?;
                let pr = db.resolve_pr(pr_ref)?;
                let draft = dora::TicketDraft {
                    project: proj,
                    summary: str_arg("create_summary"),
                    description: None,
                    issue_type: str_arg("create_type"),
                    parent_epic: None,
                };
                let (key, log) = dora::create_ticket_for_pr(db, &pr, &draft, tag_pr)?;
                json!({ "created_key": key, "applied": log })
            } else {
                let plan = build_mcp_plan(db, a, tag_pr)?;
                let applied = dora::apply_fix(db, &plan)?;
                json!({ "plan": plan, "applied": applied })
            }
        }
        "work_report" => {
            let kind = str_arg("kind").map(report::ReportKind::parse).transpose()?.unwrap_or(report::ReportKind::Week);
            let days = a.get("days").and_then(Value::as_i64);
            let raw = a.get("raw").and_then(Value::as_bool).unwrap_or(false);
            let lang = str_arg("lang").map(String::from);
            let out = report::generate(
                db,
                &report::ReportOptions { kind: Some(kind), days, model: None, lang, raw, save: false },
            )?;
            serde_json::to_value(out)?
        }
        other => return Err(anyhow!("unknown tool '{other}'")),
    })
}

fn build_mcp_plan(db: &Db, a: &Value, tag_pr: bool) -> Result<dora::FixPlan> {
    let str_arg = |k: &str| a.get(k).and_then(Value::as_str);
    if let Some(aid) = str_arg("alert_id").map(str::trim).filter(|s| !s.is_empty()) {
        let alerts = dora::evaluate(db)?;
        let alert = alerts.into_iter().find(|x| x.id == aid).ok_or_else(|| anyhow!("no active alert with id '{aid}'"))?;
        return dora::plan_fix(db, &alert, str_arg("jira_key"), tag_pr);
    }
    let key = str_arg("jira_key").ok_or_else(|| anyhow!("provide either 'alert_id' or 'jira_key'"))?;
    let stage = str_arg("stage").map(jira::Stage::parse).transpose()?;
    dora::plan_direct_fix(db, key, str_arg("pr"), stage, str_arg("transition_id"), tag_pr, str_arg("comment"))
}

pub fn serve() -> Result<()> {
    let db = Db::open()?;
    let stdin = std::io::stdin();
    let mut out = std::io::stdout();
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
        let Some(id) = msg.get("id").cloned() else { continue }; // notifications need no reply
        let method = msg["method"].as_str().unwrap_or("");
        let params = &msg["params"];
        let result = match method {
            "initialize" => Ok(json!({
                "protocolVersion": params["protocolVersion"].as_str().unwrap_or("2024-11-05"),
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "td", "version": env!("CARGO_PKG_VERSION") },
                "instructions": "td is the user's personal work memory, task list, and Jira/GitHub DORA companion. Write titles and `notes` in plain words for the user; keep file paths and technical detail in `meta`. At session start call work_context with `repo` set to the current folder: it returns recent session states, git status, open tasks (with Jira keys), pull requests, DORA alerts, and today's focus. Before opening a GitHub PR, check open Jira tasks so the branch/PR title includes `[JIRA-KEY]`. Never call jira_fix_apply without first showing jira_fix_preview to the user and getting explicit approval. Check memory_search before re-deciding past work. Log progress with todo_log and mark tasks done only when finished."
            })),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": tools() })),
            "tools/call" => {
                let name = params["name"].as_str().unwrap_or("");
                let empty = json!({});
                let args = params.get("arguments").unwrap_or(&empty);
                Ok(match call(&db, name, args) {
                    Ok(v) => json!({ "content": [{ "type": "text", "text": serde_json::to_string_pretty(&v)? }] }),
                    Err(e) => json!({ "content": [{ "type": "text", "text": format!("Error: {e:#}") }], "isError": true }),
                })
            }
            _ => Err(json!({ "code": -32601, "message": format!("method not found: {method}") })),
        };
        let reply = match result {
            Ok(r) => json!({ "jsonrpc": "2.0", "id": id, "result": r }),
            Err(e) => json!({ "jsonrpc": "2.0", "id": id, "error": e }),
        };
        writeln!(out, "{reply}")?;
        out.flush()?;
    }
    Ok(())
}
