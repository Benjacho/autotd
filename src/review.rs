//! The daily review: one place that answers "where am I and what moves next".

use crate::db::{today, Db, Todo, View};
use anyhow::Result;
use serde_json::{json, Value};

pub struct Review {
    pub date: String,
    pub carried: Vec<Todo>,
    pub planned: Vec<Todo>,
    pub done_today: Vec<Todo>,
    pub backlog: usize,
    pub jira_unplanned: usize,
}

pub fn build(db: &Db) -> Result<Review> {
    let date = today();
    let (mut carried, mut planned, mut done_today) = (vec![], vec![], vec![]);
    for t in db.list(View::Today, None)? {
        if t.status == "done" {
            done_today.push(t);
        } else if t.planned_for.as_deref().is_some_and(|d| d < date.as_str()) {
            carried.push(t);
        } else {
            planned.push(t);
        }
    }
    let backlog = db.list(View::Backlog, None)?.len();
    let jira_unplanned = db.list(View::Jira, None)?.iter().filter(|t| t.planned_for.is_none()).count();
    Ok(Review { date, carried, planned, done_today, backlog, jira_unplanned })
}

pub fn json(db: &Db) -> Result<Value> {
    let r = build(db)?;
    let notes: Vec<Value> = db
        .logs_on(&r.date)?
        .into_iter()
        .map(|(l, title)| json!({ "todo_id": l.todo_id, "todo": title, "at": l.at, "author": l.author, "text": l.text }))
        .collect();
    let projects = db.projects()?;
    Ok(json!({
        "date": r.date,
        "brief": db.brief(&r.date)?,
        "focus_today": { "summary": crate::focus::summary(&db.focus_on(&r.date)?), "blocks": db.focus_on(&r.date)? },
        "latest_return_note": db.latest_recap()?,
        "carried_over": r.carried,
        "planned_today": r.planned,
        "done_today": r.done_today,
        "notes_today": notes,
        "upcoming": db.upcoming(None)?,
        "in_progress_elsewhere": db.list(View::Open, None)?.into_iter().filter(|t| t.status == "doing" && t.planned_for.is_none()).collect::<Vec<_>>(),
        "unplanned": { "backlog": r.backlog, "jira": r.jira_unplanned },
        "projects": projects,
    }))
}

pub fn line(t: &Todo) -> String {
    let mark = match t.status.as_str() {
        "done" => "[x]",
        "doing" => "[~]",
        _ => "[ ]",
    };
    let mut s = format!("{mark} #{} {}", t.id, t.title);
    if let Some(k) = &t.jira_key {
        s.push_str(&format!("  ({k}{})", t.jira_status.as_deref().map(|j| format!(": {j}")).unwrap_or_default()));
    }
    if let Some(p) = &t.project {
        s.push_str(&format!("  @{p}"));
    }
    s
}

pub fn text(db: &Db) -> Result<String> {
    let r = build(db)?;
    let mut out = format!("Review for {}\n", r.date);
    let mut section = |name: &str, items: &[Todo]| {
        if !items.is_empty() {
            out.push_str(&format!("\n{name} ({})\n", items.len()));
            for t in items {
                out.push_str(&format!("  {}\n", line(t)));
            }
        }
    };
    section("Carried over", &r.carried);
    section("Today", &r.planned);
    section("Done today", &r.done_today);
    if r.carried.is_empty() && r.planned.is_empty() && r.done_today.is_empty() {
        out.push_str("\nNothing planned for today.\n");
    }
    let upcoming = db.upcoming(None)?;
    if !upcoming.is_empty() {
        out.push_str(&format!("\nUpcoming ({})\n", upcoming.len()));
        for t in &upcoming {
            out.push_str(&format!("  {}  {}\n", t.planned_for.as_deref().unwrap_or(""), line(t)));
        }
    }
    let notes = db.logs_on(&r.date)?;
    if !notes.is_empty() {
        out.push_str(&format!("\nNotes today ({})\n", notes.len()));
        for (l, title) in notes {
            out.push_str(&format!("  #{} {} — {}: {}\n", l.todo_id, title, l.author, l.text));
        }
    }
    out.push_str(&format!("\nUnplanned: {} in backlog, {} Jira issues\n", r.backlog, r.jira_unplanned));
    Ok(out)
}
