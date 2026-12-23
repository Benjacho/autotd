//! Full-screen terminal view (ratatui + crossterm). Built for reading first:
//! the list is mostly written through the MCP server, and this is where it is
//! reviewed. It refreshes on its own, so changes made elsewhere show up live.

use crate::db::{today, Brief, BriefEntry, Commit, Db, Focus, LogEntry, Project, PullRequest, Recap, RepoState, SessionState, Todo, View};
use crate::{dora, jira, memory};
use anyhow::Result;
use chrono::{DateTime, Local, NaiveDate};
use ratatui::crossterm::event::{self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::crossterm::execute;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, List, ListItem, ListState, Padding, Paragraph, Wrap};
use ratatui::{DefaultTerminal, Frame};
use std::time::{Duration, Instant};

const ME: &str = "me";
const DIM: Color = Color::DarkGray;
const ACCENT: Color = Color::Cyan;

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Brief,
    Today,
    Open,
    Jira,
    Projects,
    Activity,
    Memory,
    Done,
}
const TABS: [(Tab, &str); 8] = [
    (Tab::Brief, "Brief"),
    (Tab::Today, "Today"),
    (Tab::Open, "Open"),
    (Tab::Jira, "Jira"),
    (Tab::Projects, "Projects"),
    (Tab::Activity, "Activity"),
    (Tab::Memory, "Memory"),
    (Tab::Done, "Done"),
];

enum Row {
    /// Level 0 is a time section ("Today", a day); level 1 is a project.
    Header(String, u8),
    Item(Todo),
    Alert(dora::Alert),
    Pr(PullRequest),
    Project(Project),
    Act(LogEntry, String),
    Session(SessionState),
    Repo(RepoState),
}

impl Row {
    /// Identity that survives a reload, so the cursor stays on the same thing.
    fn key(&self) -> Option<String> {
        match self {
            Row::Header(..) => None,
            Row::Item(t) => Some(format!("t{}", t.id)),
            Row::Alert(a) => Some(format!("a{}", a.id)),
            Row::Pr(p) => Some(format!("pr{}", p.url)),
            Row::Project(p) => Some(format!("p{}", p.name.as_deref().unwrap_or(""))),
            Row::Act(l, ..) => Some(format!("l{}", l.id)),
            Row::Session(s) => Some(format!("s{}", s.id)),
            Row::Repo(r) => Some(format!("r{}", r.name)),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Input {
    Search,
    Add,
    Title,
    Notes,
    Log,
    Project,
    LinkJiraKey,
}

enum Mode {
    Normal,
    Input(Input, String),
    ConfirmDelete,
    /// Approve-to-fix preview modal for a DORA alert or Jira/PR action.
    ConfirmFix(dora::FixPlan),
    Help,
    /// The list of all briefs, with the selected row.
    BriefHistory(usize),
}

enum Detail {
    None,
    /// A todo, its timeline, the AI sessions that worked on it, and linked GitHub PRs.
    Todo(Todo, Vec<LogEntry>, Vec<SessionState>, Vec<PullRequest>),
    Alert(dora::Alert, Option<PullRequest>, Option<Todo>),
    Pr(PullRequest, Vec<(String, Option<Todo>)>),
    Project(Project, Vec<Todo>),
    /// A session state, with the task it worked on.
    Session(SessionState, Option<Todo>),
    /// What is remembered about a repository, with its latest commits.
    Repo(RepoState, Vec<Commit>),
}

/// Clickable/scrollable regions recorded on each draw so mouse hit-testing stays exact.
#[derive(Default, Clone)]
struct LayoutHit {
    tabs_y: u16,
    tabs: Vec<(u16, u16, usize)>,
    list_inner: Rect,
    detail_area: Rect,
    brief_area: Rect,
}

fn rect_contains(r: Rect, col: u16, row: u16) -> bool {
    col >= r.x && col < r.x.saturating_add(r.width) && row >= r.y && row < r.y.saturating_add(r.height)
}

struct App {
    db: Db,
    tab: usize,
    rows: Vec<Row>,
    sel: usize,
    state: ListState,
    detail: Detail,
    detail_scroll: u16,
    search: String,
    project: Option<String>,
    counts: [usize; 3],
    dora_alerts: Vec<dora::Alert>,
    dora_high: usize,
    brief: Option<Brief>,
    recap: Option<Recap>,
    focus: Vec<Focus>,
    brief_day: String,
    brief_days: Vec<String>,
    brief_index: Vec<BriefEntry>,
    /// Earlier versions of the shown day's brief, newest first.
    brief_versions: Vec<Brief>,
    /// 0 = the current brief, n = the n-th earlier version.
    brief_version: usize,
    brief_scroll: u16,
    show_meta: bool,
    mode: Mode,
    message: String,
    hit: LayoutHit,
    last_click: Option<(usize, Instant)>,
}

fn project_label(p: &Option<String>) -> String {
    p.clone().unwrap_or_else(|| "No project".into())
}

/// "now", "12m", "3h", "5d" since an RFC 3339 timestamp.
fn ago(ts: &str) -> String {
    let Ok(t) = DateTime::parse_from_rfc3339(ts) else { return String::new() };
    let mins = (Local::now().fixed_offset() - t).num_minutes().max(0);
    match mins {
        0 => "now".into(),
        1..=59 => format!("{mins}m"),
        60..=1439 => format!("{}h", mins / 60),
        _ => format!("{}d", mins / 1440),
    }
}

fn day_label(day: &str) -> String {
    let now = Local::now().date_naive();
    match NaiveDate::parse_from_str(day, "%Y-%m-%d") {
        Ok(d) if d == now => "Today".into(),
        Ok(d) if (now - d).num_days() == 1 => "Yesterday".into(),
        Ok(d) if (now - d).num_days() == -1 => "Tomorrow".into(),
        Ok(d) => d.format("%a %-d %b").to_string(),
        Err(_) => day.to_string(),
    }
}

fn weekday(day: &str) -> String {
    NaiveDate::parse_from_str(day, "%Y-%m-%d").map(|d| d.format("%a %-d %b").to_string()).unwrap_or_default()
}

/// Sort key that keeps a project's todos together, with "No project" last.
fn by_project(t: &Todo) -> (bool, String) {
    (t.project.is_none(), t.project.clone().unwrap_or_default().to_lowercase())
}

fn pos(t: &Todo) -> i64 {
    (t.ord * 1_000_000.0) as i64
}

/// When something was written, as a day and an hour: "today 07:14", "Fri 20 Nov 07:14".
fn written(ts: &str) -> String {
    let day = ts.get(..10).unwrap_or("");
    let label = match day_label(day).as_str() {
        "Today" => "today".to_string(),
        "Yesterday" => "yesterday".to_string(),
        other => other.to_string(),
    };
    format!("{label} {}", clock(ts))
}

fn clock(ts: &str) -> String {
    ts.get(11..16).unwrap_or("").to_string()
}

impl App {
    fn tab(&self) -> Tab {
        TABS[self.tab].0
    }

    fn matches(&self, hay: &[&str]) -> bool {
        let q = self.search.to_lowercase();
        q.is_empty() || hay.iter().any(|h| h.to_lowercase().contains(&q))
    }

    fn todo_matches(&self, t: &Todo) -> bool {
        self.matches(&[&t.title, &t.notes, t.project.as_deref().unwrap_or(""), t.jira_key.as_deref().unwrap_or("")])
    }

    /// Rows with a heading whenever the section (a day) or the group (a project) changes.
    /// The todos must already be sorted by section, then group.
    fn sectioned(
        &self,
        todos: Vec<Todo>,
        section: impl Fn(&Todo) -> Option<String>,
        group: impl Fn(&Todo) -> Option<String>,
    ) -> Vec<Row> {
        let mut rows = Vec::new();
        let (mut last_s, mut last_g): (Option<String>, Option<String>) = (None, None);
        for t in todos.into_iter().filter(|t| self.todo_matches(t)) {
            let (sec, grp) = (section(&t), group(&t));
            if sec.is_some() && sec != last_s {
                rows.push(Row::Header(sec.clone().unwrap(), 0));
                last_g = None;
            }
            if grp.is_some() && grp != last_g {
                rows.push(Row::Header(grp.clone().unwrap(), 1));
            }
            last_s = sec;
            last_g = grp;
            rows.push(Row::Item(t));
        }
        rows
    }

    fn build_rows(&self) -> Result<Vec<Row>> {
        let day = today();
        let project = self.project.as_deref();
        Ok(match self.tab() {
            Tab::Brief => vec![],
            Tab::Today => {
                let mut todos = self.db.list(View::Today, project)?;
                let rank = |t: &Todo| match (t.status.as_str(), t.planned_for.as_deref()) {
                    ("done", _) => 3,
                    (_, Some(d)) if d < day.as_str() => 0,
                    ("doing", _) => 1,
                    _ => 2,
                };
                todos.sort_by_key(|t| (by_project(t), rank(t), pos(t)));
                let head = format!("Today · {}", Local::now().format("%a %-d %b"));
                let mut rows = self.sectioned(todos, |_| Some(head.clone()), |t| Some(project_label(&t.project)));
                let mut next = self.db.upcoming(project)?;
                next.sort_by_key(|t| (t.planned_for.clone(), by_project(t), pos(t)));
                rows.extend(self.sectioned(
                    next,
                    |t| {
                        let d = t.planned_for.as_deref().unwrap_or("");
                        Some(match day_label(d).as_str() {
                            "Tomorrow" => format!("Tomorrow · {}", weekday(d)),
                            other => other.to_string(),
                        })
                    },
                    |t| Some(project_label(&t.project)),
                ));
                rows
            }
            Tab::Open => self.sectioned(self.db.list(View::Open, project)?, |_| None, |t| Some(project_label(&t.project))),
            Tab::Jira => {
                let mut rows = Vec::new();
                let alerts: Vec<dora::Alert> = self
                    .dora_alerts
                    .iter()
                    .filter(|a| self.matches(&[&a.headline, &a.metric, &a.detail, a.jira_key.as_deref().unwrap_or("")]))
                    .cloned()
                    .collect();
                if !alerts.is_empty() {
                    rows.push(Row::Header(format!("DORA alerts ({})", alerts.len()), 0));
                    rows.extend(alerts.into_iter().map(Row::Alert));
                }
                let mut todos = self.db.list(View::Jira, project)?;
                todos.sort_by_key(|t| (by_project(t), pos(t)));
                if !todos.is_empty() {
                    rows.push(Row::Header("Jira issues".into(), 0));
                    rows.extend(self.sectioned(todos, |_| None, |t| Some(project_label(&t.project))));
                }
                let prs: Vec<PullRequest> = self
                    .db
                    .prs(None, None, 20)?
                    .into_iter()
                    .filter(|p| {
                        let jira_label = p.jira_keys_label().unwrap_or_default();
                        self.matches(&[&p.title, &p.repo, &p.branch, &jira_label])
                    })
                    .collect();
                if !prs.is_empty() {
                    rows.push(Row::Header("GitHub pull requests".into(), 0));
                    rows.extend(prs.into_iter().map(Row::Pr));
                }
                rows
            }
            Tab::Done => self.sectioned(
                self.db.list(View::Done, project)?,
                |t| Some(day_label(t.done_at.as_deref().and_then(|d| d.get(..10)).unwrap_or(""))),
                |_| None,
            ),
            Tab::Projects => self
                .db
                .projects()?
                .into_iter()
                .filter(|p| self.matches(&[&project_label(&p.name)]))
                .map(Row::Project)
                .collect(),
            Tab::Memory => {
                let in_project = |p: &Option<String>| match project {
                    None => true,
                    Some("(none)") => p.is_none(),
                    Some(x) => p.as_deref().is_some_and(|y| y.eq_ignore_ascii_case(x)),
                };
                let mut rows = Vec::new();
                // the repositories worked in lately; a search looks through all of them
                let repos: Vec<RepoState> = self
                    .db
                    .repos()?
                    .into_iter()
                    .filter(|r| in_project(&r.project) && self.matches(&[&r.name, &r.summary, &r.shipped, &r.in_flight, &r.open, &r.facts]))
                    .take(if self.search.is_empty() { 12 } else { 100 })
                    .collect();
                if !repos.is_empty() {
                    rows.push(Row::Header("Repositories".into(), 0));
                    rows.extend(repos.into_iter().map(Row::Repo));
                }
                let mut last = String::new();
                for s in self.db.sessions(None, None, None, 120)? {
                    if !in_project(&s.project) || !self.matches(&[&s.title, &s.intent, &s.repo, &s.done, &s.decisions, &s.findings, &s.open]) {
                        continue;
                    }
                    let d = s.last_at.get(..10).unwrap_or("").to_string();
                    if d != last {
                        rows.push(Row::Header(format!("Sessions · {}", day_label(&d)), 0));
                        last = d;
                    }
                    rows.push(Row::Session(s));
                }
                rows
            }
            Tab::Activity => {
                let mut rows = Vec::new();
                let mut last = String::new();
                for (l, title, proj) in self.db.activity(400)? {
                    let in_project = match project {
                        None => true,
                        Some("(none)") => proj.is_none(),
                        Some(p) => proj.as_deref().is_some_and(|x| x.eq_ignore_ascii_case(p)),
                    };
                    let housekeeping = l.kind == "event" && !l.text.contains('→');
                    if !in_project || (housekeeping && !self.show_meta) || !self.matches(&[&l.text, &title, &l.author]) {
                        continue;
                    }
                    let d = l.at.get(..10).unwrap_or("").to_string();
                    if d != last {
                        rows.push(Row::Header(day_label(&d), 0));
                        last = d;
                    }
                    rows.push(Row::Act(l, title));
                }
                rows
            }
        })
    }

    fn reload(&mut self) -> Result<()> {
        self.dora_alerts = dora::evaluate(&self.db).unwrap_or_default();
        self.dora_high = self.dora_alerts.iter().filter(|a| a.severity == dora::Severity::High).count();
        let keep = self.rows.get(self.sel).and_then(Row::key);
        self.rows = self.build_rows()?;
        let found = keep.and_then(|k| self.rows.iter().position(|r| r.key().as_deref() == Some(&k)));
        self.sel = found.unwrap_or(self.sel).min(self.rows.len().saturating_sub(1));
        if matches!(self.rows.get(self.sel), Some(Row::Header(..)) | None) {
            self.sel = self.nearest(self.sel);
        }
        self.detail = match self.rows.get(self.sel) {
            Some(Row::Item(t)) => {
                let prs = t.jira_key.as_deref().map(|k| self.db.prs_for_jira(k).unwrap_or_default()).unwrap_or_default();
                Detail::Todo(t.clone(), self.db.logs(t.id)?, self.db.sessions(None, None, Some(t.id), 4)?, prs)
            }
            Some(Row::Alert(a)) => {
                let pr = a.pr_url.as_deref().and_then(|u| self.db.resolve_pr(u).ok());
                let key = a.jira_key.as_deref().or(a.suggested_jira_key.as_deref());
                let todo = key.and_then(|k| self.db.resolve(k).ok());
                Detail::Alert(a.clone(), pr, todo)
            }
            Some(Row::Pr(p)) => {
                let todos = p
                    .all_jira_keys()
                    .into_iter()
                    .map(|k| {
                        let t = self.db.resolve(&k).ok();
                        (k, t)
                    })
                    .collect();
                Detail::Pr(p.clone(), todos)
            }
            Some(Row::Act(l, ..)) => match self.db.get(l.todo_id) {
                Ok(t) => {
                    let prs = t.jira_key.as_deref().map(|k| self.db.prs_for_jira(k).unwrap_or_default()).unwrap_or_default();
                    Detail::Todo(t, self.db.logs(l.todo_id)?, self.db.sessions(None, None, Some(l.todo_id), 4)?, prs)
                }
                Err(_) => Detail::None,
            },
            Some(Row::Project(p)) => {
                let name = p.name.clone().unwrap_or_else(|| "(none)".into());
                Detail::Project(p.clone(), self.db.list(View::Open, Some(&name))?)
            }
            Some(Row::Session(s)) => Detail::Session(s.clone(), s.todo_id.and_then(|id| self.db.get(id).ok())),
            Some(Row::Repo(r)) => Detail::Repo(r.clone(), self.db.commits(Some(&r.name), "", 12)?),
            _ => Detail::None,
        };
        self.brief_days = self.db.brief_days()?;
        if self.brief_day.is_empty() {
            // always open on today: if it has no brief yet, one is written in the background
            self.brief_day = today();
            if self.db.brief(&self.brief_day)?.is_none() && !crate::focus::brief_in_progress() {
                let _ = crate::focus::spawn_brief(false);
            }
        }
        self.brief = self.db.brief(&self.brief_day)?;
        self.brief_index = self.db.brief_index()?;
        self.brief_versions = self.db.brief_versions(&self.brief_day)?;
        self.brief_version = self.brief_version.min(self.brief_versions.len());
        self.recap = self.db.latest_recap()?.filter(|r| r.until.starts_with(&today()));
        self.focus = self.db.focus_on(&today())?;
        let open_today = self.db.list(View::Today, None)?.iter().filter(|t| t.status != "done").count();
        self.counts = [open_today, self.db.list(View::Open, None)?.len(), self.db.list(View::Jira, None)?.len()];
        if self.message.is_empty()
            && let Some(notice) = crate::update::take_updated_notice()
        {
            self.message = notice;
        }
        Ok(())
    }

    fn selectable(&self, i: usize) -> bool {
        matches!(self.rows.get(i), Some(r) if !matches!(r, Row::Header(..)))
    }

    fn nearest(&self, from: usize) -> usize {
        (from..self.rows.len())
            .chain((0..from).rev())
            .find(|&i| self.selectable(i))
            .unwrap_or(0)
    }

    fn step(&mut self, delta: isize) {
        let mut i = self.sel as isize;
        let mut left = delta.unsigned_abs();
        let dir = delta.signum();
        while left > 0 {
            let mut n = i + dir;
            while n >= 0 && (n as usize) < self.rows.len() && !self.selectable(n as usize) {
                n += dir;
            }
            if n < 0 || n as usize >= self.rows.len() {
                break;
            }
            i = n;
            left -= 1;
        }
        if i as usize != self.sel {
            self.sel = i as usize;
            self.detail_scroll = 0;
        }
    }

    fn set_tab(&mut self, t: usize) {
        self.tab = t % TABS.len();
        self.sel = 0;
        self.rows.clear();
        self.detail_scroll = 0;
        self.state = ListState::default();
    }

    /// Move to the previous or next day that has a brief (today is always reachable).
    fn shift_brief(&mut self, delta: isize) {
        let mut days = self.brief_days.clone();
        let t = today();
        if !days.contains(&t) {
            days.push(t);
        }
        if !days.contains(&self.brief_day) {
            days.push(self.brief_day.clone());
        }
        days.sort();
        let i = days.iter().position(|d| d == &self.brief_day).unwrap_or(0) as isize + delta;
        self.brief_day = days[i.clamp(0, days.len() as isize - 1) as usize].clone();
        self.brief_version = 0;
        self.brief_scroll = 0;
    }

    fn current_todo(&self) -> Option<Todo> {
        match &self.detail {
            Detail::Todo(t, ..) => Some(t.clone()),
            _ => None,
        }
    }

    fn act(&mut self, f: impl FnOnce(&Db, &Todo) -> Result<String>) {
        if let Some(t) = self.current_todo() {
            self.message = f(&self.db, &t).unwrap_or_else(|e| format!("Error: {e:#}"));
        }
    }

    fn submit(&mut self, kind: Input, text: String) {
        let text = text.trim().to_string();
        let res: Result<String> = (|| {
            match kind {
                Input::Search => {
                    self.search = text;
                    self.sel = 0;
                    return Ok(String::new());
                }
                Input::Add => {
                    if text.is_empty() {
                        return Ok(String::new());
                    }
                    let project = self.project.clone().filter(|p| p != "(none)");
                    let t = self.db.add(&text, "", project.as_deref(), self.tab() == Tab::Today, ME)?;
                    if !matches!(self.tab(), Tab::Today | Tab::Open) {
                        self.set_tab(2);
                    }
                    return Ok(format!("Added #{}", t.id));
                }
                Input::LinkJiraKey => {
                    if text.is_empty() {
                        return Ok(String::new());
                    }
                    let key = text.to_uppercase();
                    match &self.detail {
                        Detail::Alert(a, _, _) => {
                            let plan = dora::plan_fix(&self.db, a, Some(&key), true)?;
                            self.mode = Mode::ConfirmFix(plan);
                            return Ok(String::new());
                        }
                        Detail::Pr(p, _) => {
                            let stage = if p.state == "MERGED" {
                                Some(jira::Stage::Done)
                            } else if p.is_draft {
                                Some(jira::Stage::Start)
                            } else {
                                Some(jira::Stage::Review)
                            };
                            let plan = dora::plan_direct_fix(&self.db, &key, Some(&p.url), stage, None, true, None)?;
                            self.mode = Mode::ConfirmFix(plan);
                            return Ok(String::new());
                        }
                        _ => return Ok(String::new()),
                    }
                }
                _ => {}
            }
            let Some(t) = self.current_todo() else { return Ok(String::new()) };
            Ok(match kind {
                Input::Title => {
                    self.db.set_title(t.id, &text)?;
                    "Title updated".into()
                }
                Input::Notes => {
                    self.db.set_notes(t.id, &text)?;
                    "Notes updated".into()
                }
                Input::Log if text.is_empty() => String::new(),
                Input::Log => {
                    self.db.add_log(t.id, ME, &text)?;
                    "Note added".into()
                }
                Input::Project => {
                    self.db.set_project(t.id, Some(&text))?;
                    "Project updated".into()
                }
                Input::Search | Input::Add | Input::LinkJiraKey => unreachable!(),
            })
        })();
        self.message = res.unwrap_or_else(|e| format!("Error: {e:#}"));
    }

    /// Returns false to quit.
    fn open_fix_preview(&mut self) {
        match &self.detail {
            Detail::Alert(a, _, _) if a.fixable => {
                if a.kind == dora::AlertKind::UnlinkedPr && a.jira_key.is_none() && a.suggested_jira_key.is_none() {
                    self.mode = Mode::Input(Input::LinkJiraKey, String::new());
                } else {
                    match dora::plan_fix(&self.db, a, None, true) {
                        Ok(plan) => self.mode = Mode::ConfirmFix(plan),
                        Err(e) => self.message = format!("Fix preview failed: {e:#}"),
                    }
                }
            }
            Detail::Pr(p, _) => {
                let prefill = p.jira_key.clone().unwrap_or_default();
                self.mode = Mode::Input(Input::LinkJiraKey, prefill);
            }
            Detail::Todo(t, _, _, prs) if t.jira_key.is_some() => {
                let key = t.jira_key.as_deref().unwrap();
                let has_open = prs.iter().any(|p| p.state == "OPEN");
                let stage = if (!has_open && prs.iter().any(|p| p.state == "MERGED")) || t.status == "done" {
                    Some(jira::Stage::Done)
                } else if prs.iter().any(|p| p.state == "OPEN" && !p.is_draft) {
                    Some(jira::Stage::Review)
                } else {
                    Some(jira::Stage::Start)
                };
                let pr_url = prs.first().map(|p| p.url.as_str());
                match dora::plan_direct_fix(&self.db, key, pr_url, stage, None, true, None) {
                    Ok(plan) => self.mode = Mode::ConfirmFix(plan),
                    Err(e) => self.message = format!("Fix preview failed: {e:#}"),
                }
            }
            _ => self.message = "Select a DORA alert, PR, or Jira issue to fix".into(),
        }
    }

    /// Handle a mouse click or scroll event. Returns true when state changed and needs a redraw.
    fn mouse(&mut self, m: MouseEvent) -> bool {
        let (col, row) = (m.column, m.row);
        match &mut self.mode {
            Mode::Help => {
                if matches!(m.kind, MouseEventKind::Down(_)) {
                    self.mode = Mode::Normal;
                    return true;
                }
                return false;
            }
            Mode::BriefHistory(sel) => match m.kind {
                MouseEventKind::ScrollUp => {
                    *sel = sel.saturating_sub(1);
                    return true;
                }
                MouseEventKind::ScrollDown => {
                    if !self.brief_index.is_empty() {
                        *sel = (*sel + 1).min(self.brief_index.len() - 1);
                    }
                    return true;
                }
                MouseEventKind::Down(MouseButton::Right) => {
                    self.mode = Mode::Normal;
                    return true;
                }
                _ => return false,
            },
            Mode::ConfirmDelete | Mode::ConfirmFix(_) | Mode::Input(..) => {
                if matches!(m.kind, MouseEventKind::Down(MouseButton::Right)) {
                    self.mode = Mode::Normal;
                    return true;
                }
                return false;
            }
            Mode::Normal => {}
        }

        match m.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                self.message.clear();
                // 1. Click a tab on the top bar
                if row == self.hit.tabs_y {
                    for &(x0, x1, idx) in &self.hit.tabs {
                        if col >= x0 && col < x1 {
                            if idx != self.tab {
                                self.set_tab(idx);
                            }
                            return true;
                        }
                    }
                }
                // 2. Click a row in the list (double-click opens/previews safe action)
                if self.tab() != Tab::Brief && rect_contains(self.hit.list_inner, col, row) {
                    let idx = self.state.offset() + (row - self.hit.list_inner.y) as usize;
                    if self.selectable(idx) {
                        let now = Instant::now();
                        let is_double = self
                            .last_click
                            .is_some_and(|(prev, t)| prev == idx && now.duration_since(t) <= Duration::from_millis(450));
                        self.last_click = Some((idx, now));
                        if idx != self.sel {
                            self.sel = idx;
                            self.detail_scroll = 0;
                        } else if is_double {
                            self.last_click = None;
                            match &self.detail {
                                Detail::Project(p, _) => {
                                    self.project = Some(p.name.clone().unwrap_or_else(|| "(none)".into()));
                                    self.set_tab(2);
                                }
                                Detail::Alert(..) | Detail::Pr(..) => self.open_fix_preview(),
                                Detail::Todo(t, ..) if t.jira_url.is_some() => {
                                    let url = t.jira_url.clone().unwrap();
                                    self.message = open_url(&url).map(|_| format!("Opened {url}")).unwrap_or_else(|e| format!("Error: {e:#}"));
                                }
                                _ => {}
                            }
                        }
                        return true;
                    }
                }
                false
            }
            MouseEventKind::ScrollUp => {
                if self.tab() == Tab::Brief {
                    self.brief_scroll = self.brief_scroll.saturating_sub(3);
                } else if rect_contains(self.hit.detail_area, col, row) {
                    self.detail_scroll = self.detail_scroll.saturating_sub(3);
                } else {
                    self.step(-1);
                }
                true
            }
            MouseEventKind::ScrollDown => {
                if self.tab() == Tab::Brief {
                    self.brief_scroll = self.brief_scroll.saturating_add(3);
                } else if rect_contains(self.hit.detail_area, col, row) {
                    self.detail_scroll = self.detail_scroll.saturating_add(3);
                } else {
                    self.step(1);
                }
                true
            }
            _ => false,
        }
    }

    fn key(&mut self, k: KeyEvent) -> bool {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        match std::mem::replace(&mut self.mode, Mode::Normal) {
            Mode::Help => {}
            Mode::BriefHistory(i) => {
                let last = self.brief_index.len().saturating_sub(1);
                match k.code {
                    KeyCode::Char('j') | KeyCode::Down => self.mode = Mode::BriefHistory((i + 1).min(last)),
                    KeyCode::Char('k') | KeyCode::Up => self.mode = Mode::BriefHistory(i.saturating_sub(1)),
                    KeyCode::Enter => {
                        if let Some(b) = self.brief_index.get(i) {
                            self.brief_day = b.day.clone();
                            self.brief_version = 0;
                            self.brief_scroll = 0;
                        }
                    }
                    _ => {}
                }
            }
            Mode::Input(kind, mut buf) => match k.code {
                KeyCode::Enter => self.submit(kind, buf),
                KeyCode::Esc => {}
                KeyCode::Backspace => {
                    buf.pop();
                    self.mode = Mode::Input(kind, buf);
                }
                KeyCode::Char('u') if ctrl => self.mode = Mode::Input(kind, String::new()),
                KeyCode::Char(c) if !ctrl => {
                    buf.push(c);
                    self.mode = Mode::Input(kind, buf);
                }
                _ => self.mode = Mode::Input(kind, buf),
            },
            Mode::ConfirmDelete => {
                if k.code == KeyCode::Char('y') {
                    self.act(|db, t| db.delete(t.id).map(|_| format!("Deleted #{}", t.id)));
                }
            }
            Mode::ConfirmFix(plan) => {
                if k.code == KeyCode::Char('y') {
                    self.message = match dora::apply_fix(&self.db, &plan) {
                        Ok(done) if done.is_empty() => "Nothing to apply".into(),
                        Ok(done) => done.join(" · "),
                        Err(e) => format!("Fix failed: {e:#}"),
                    };
                }
            }
            Mode::Normal => {
                self.message.clear();
                if self.tab() == Tab::Brief {
                    match k.code {
                        KeyCode::Char('j') | KeyCode::Down => self.brief_scroll = self.brief_scroll.saturating_add(1),
                        KeyCode::Char('k') | KeyCode::Up => self.brief_scroll = self.brief_scroll.saturating_sub(1),
                        KeyCode::PageDown => self.brief_scroll = self.brief_scroll.saturating_add(8),
                        KeyCode::PageUp => self.brief_scroll = self.brief_scroll.saturating_sub(8),
                        KeyCode::Char('[') => self.shift_brief(-1),
                        KeyCode::Char(']') => self.shift_brief(1),
                        KeyCode::Char('R') => {
                            self.message = if crate::focus::brief_in_progress() {
                                "A brief is already being written".into()
                            } else {
                                self.brief_day = today();
                                self.brief_version = 0;
                                crate::focus::spawn_brief(true)
                                    .map(|_| "Writing a fresh brief for today, about half a minute".to_string())
                                    .unwrap_or_else(|e| format!("Error: {e:#}"))
                            };
                            return true;
                        }
                        KeyCode::Char('H') => {
                            let at = self.brief_index.iter().position(|b| b.day == self.brief_day).unwrap_or(0);
                            self.mode = Mode::BriefHistory(at);
                            return true;
                        }
                        KeyCode::Char('v') => {
                            self.brief_version = (self.brief_version + 1) % (self.brief_versions.len() + 1);
                            self.brief_scroll = 0;
                            if self.brief_versions.is_empty() {
                                self.message = "This brief has no earlier versions".into();
                            }
                            return true;
                        }
                        KeyCode::Char('o') | KeyCode::Enter => {
                            self.message = crate::page::write(&self.db, &self.brief_day)
                                .and_then(|p| open_url(&p.to_string_lossy()))
                                .map(|_| "Opened the brief in the browser".to_string())
                                .unwrap_or_else(|e| format!("Error: {e:#}"));
                            return true;
                        }
                        _ => {}
                    }
                }
                if self.tab() == Tab::Memory && k.code == KeyCode::Char('R') {
                    self.message = if memory::in_progress() {
                        "The memory is already being brought up to date".into()
                    } else {
                        memory::spawn_refresh()
                            .map(|_| "Reading your recent sessions and repositories; states show up here as they are written".to_string())
                            .unwrap_or_else(|e| format!("Error: {e:#}"))
                    };
                    return true;
                }
                let has_todo = self.current_todo().is_some();
                match k.code {
                    KeyCode::Char('q') => return false,
                    KeyCode::Char('c') if ctrl => return false,
                    KeyCode::Esc => {
                        if !self.search.is_empty() {
                            self.search.clear();
                        } else {
                            self.project = None;
                        }
                    }
                    KeyCode::Char('?') => self.mode = Mode::Help,
                    KeyCode::Char('m') => self.show_meta = !self.show_meta,
                    KeyCode::Char('d') if ctrl => self.detail_scroll = self.detail_scroll.saturating_add(8),
                    KeyCode::Char('u') if ctrl => self.detail_scroll = self.detail_scroll.saturating_sub(8),
                    KeyCode::PageDown | KeyCode::Char('J') => self.detail_scroll = self.detail_scroll.saturating_add(4),
                    KeyCode::PageUp | KeyCode::Char('K') => self.detail_scroll = self.detail_scroll.saturating_sub(4),
                    KeyCode::Char('j') | KeyCode::Down => self.step(1),
                    KeyCode::Char('k') | KeyCode::Up => self.step(-1),
                    KeyCode::Char('g') | KeyCode::Home => self.step(-100_000),
                    KeyCode::Char('G') | KeyCode::End => self.step(100_000),
                    KeyCode::Tab | KeyCode::Right | KeyCode::Char('l') => self.set_tab(self.tab + 1),
                    KeyCode::BackTab | KeyCode::Left | KeyCode::Char('h') => self.set_tab(self.tab + TABS.len() - 1),
                    KeyCode::Char(c @ '1'..='8') => self.set_tab(c as usize - '1' as usize),
                    KeyCode::Char('/') => self.mode = Mode::Input(Input::Search, self.search.clone()),
                    KeyCode::Enter => {
                        if let Detail::Project(p, _) = &self.detail {
                            self.project = Some(p.name.clone().unwrap_or_else(|| "(none)".into()));
                            self.set_tab(2);
                        }
                    }
                    KeyCode::Char('a') => self.mode = Mode::Input(Input::Add, String::new()),
                    KeyCode::Char('e') if has_todo => {
                        self.mode = Mode::Input(Input::Title, self.current_todo().map(|t| t.title).unwrap_or_default())
                    }
                    KeyCode::Char('N') if has_todo => {
                        self.mode = Mode::Input(Input::Notes, self.current_todo().map(|t| t.notes).unwrap_or_default())
                    }
                    KeyCode::Char('p') if has_todo => {
                        self.mode =
                            Mode::Input(Input::Project, self.current_todo().and_then(|t| t.project).unwrap_or_default())
                    }
                    KeyCode::Char('n') if has_todo => self.mode = Mode::Input(Input::Log, String::new()),
                    KeyCode::Char(' ') | KeyCode::Char('x') => self.act(|db, t| {
                        let to = if t.status == "done" { "todo" } else { "done" };
                        db.set_status(t.id, to, ME).map(|_| format!("#{} is now {to}", t.id))
                    }),
                    KeyCode::Char('s') => self.act(|db, t| {
                        let to = if t.status == "doing" { "todo" } else { "doing" };
                        db.set_status(t.id, to, ME).map(|_| format!("#{} is now {to}", t.id))
                    }),
                    KeyCode::Char('t') => self.act(|db, t| {
                        let plan = t.planned_for.as_deref() != Some(today().as_str());
                        db.plan(t.id, plan, ME)
                            .map(|_| format!("#{} {}", t.id, if plan { "planned for today" } else { "moved back to unplanned" }))
                    }),
                    KeyCode::Char('d') if matches!(self.detail, Detail::Alert(..)) => {
                        if let Detail::Alert(a, _, _) = &self.detail {
                            self.message = match self.db.dora_dismiss(&a.id) {
                                Ok(()) => "Dismissed DORA alert".into(),
                                Err(e) => format!("Error: {e:#}"),
                            };
                        }
                    }
                    KeyCode::Char('D') if has_todo => self.mode = Mode::ConfirmDelete,
                    KeyCode::Char('f') => {
                        self.open_fix_preview();
                    }
                    KeyCode::Char('L') if matches!(self.detail, Detail::Alert(..) | Detail::Pr(..)) => {
                        let prefill = match &self.detail {
                            Detail::Alert(a, _, _) => a.jira_key.clone().or_else(|| a.suggested_jira_key.clone()).unwrap_or_default(),
                            Detail::Pr(p, _) => p.jira_key.clone().unwrap_or_default(),
                            _ => String::new(),
                        };
                        self.mode = Mode::Input(Input::LinkJiraKey, prefill);
                    }
                    KeyCode::Char('o') => match &self.detail {
                        Detail::Alert(a, _, todo) => {
                            let url = a.pr_url.as_deref().or_else(|| todo.as_ref().and_then(|t| t.jira_url.as_deref()));
                            self.message = match url {
                                Some(u) => open_url(u).map(|_| format!("Opened {u}")).unwrap_or_else(|e| format!("Error: {e:#}")),
                                None => "No link on this alert".into(),
                            };
                        }
                        Detail::Pr(p, _) => {
                            self.message = open_url(&p.url).map(|_| format!("Opened {}", p.url)).unwrap_or_else(|e| format!("Error: {e:#}"));
                        }
                        _ => self.act(|_, t| match &t.jira_url {
                            Some(url) => open_url(url).map(|_| format!("Opened {url}")),
                            None => Ok("No Jira link on this item".into()),
                        }),
                    },
                    KeyCode::Char('r') => {
                        let mut parts = Vec::new();
                        match jira::sync(&self.db) {
                            Ok(r) => parts.push(r.to_string()),
                            Err(e) => parts.push(format!("Jira failed: {e:#}")),
                        }
                        match dora::sync_prs(&self.db) {
                            Ok(r) => parts.push(r.to_string()),
                            Err(e) => parts.push(format!("PRs skipped: {e:#}")),
                        }
                        self.message = parts.join(" · ");
                    }
                    _ => {}
                }
            }
        }
        true
    }
}

pub fn open_url(url: &str) -> Result<()> {
    let mut cmd = if cfg!(target_os = "macos") {
        std::process::Command::new("open")
    } else if cfg!(target_os = "windows") {
        let mut c = std::process::Command::new("cmd");
        c.args(["/C", "start", ""]);
        c
    } else {
        std::process::Command::new("xdg-open")
    };
    cmd.arg(url).spawn()?;
    Ok(())
}

fn status_glyph(status: &str) -> Span<'static> {
    match status {
        "done" => Span::styled("✓ ", Style::new().fg(Color::Green)),
        "doing" => Span::styled("◐ ", Style::new().fg(Color::Yellow)),
        _ => Span::styled("○ ", Style::new().fg(DIM)),
    }
}

fn author_style(author: &str) -> Style {
    match author {
        "claude" => Style::new().fg(Color::Rgb(217, 119, 87)),
        "jira" => Style::new().fg(Color::Blue),
        _ => Style::new().fg(ACCENT),
    }
}

/// Left spans, then `right` pushed to the edge of a `width`-wide row.
fn justified<'a>(mut left: Vec<Span<'a>>, right: Span<'a>, width: usize) -> Line<'a> {
    let used: usize = left.iter().map(|s| s.content.chars().count()).sum();
    let r = right.content.chars().count();
    if used + r + 1 < width {
        left.push(Span::raw(" ".repeat(width - used - r)));
        left.push(right);
    }
    Line::from(left)
}

/// Cut to `max` characters, ending in an ellipsis when something was dropped.
fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Word-wrap to `width`, so wrapped lines can keep an indent.
fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut out = Vec::new();
    for para in text.lines() {
        let mut line = String::new();
        for word in para.split_whitespace() {
            if !line.is_empty() && line.chars().count() + 1 + word.chars().count() > width {
                out.push(std::mem::take(&mut line));
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
        }
        out.push(line);
    }
    out
}

fn since(ts: &str) -> String {
    match ago(ts).as_str() {
        "now" | "" => "just now".into(),
        a => format!("{a} ago"),
    }
}

fn bar(done: i64, total: i64, width: usize) -> (String, String) {
    let filled = if total > 0 { ((done as f64 / total as f64) * width as f64).round() as usize } else { 0 };
    ("━".repeat(filled), "━".repeat(width - filled))
}

fn list_row<'a>(row: &'a Row, tab: Tab, day: &str, width: usize) -> ListItem<'a> {
    match row {
        Row::Header(name, 0) => ListItem::new(Line::from(Span::styled(
            name.to_uppercase(),
            Style::new().fg(ACCENT).add_modifier(Modifier::BOLD),
        ))),
        Row::Header(name, _) => ListItem::new(Line::from(Span::styled(
            format!(" {name}"),
            Style::new().fg(Color::Magenta).add_modifier(Modifier::BOLD),
        ))),
        Row::Item(t) => {
            let title_style = match t.status.as_str() {
                "done" => Style::new().fg(DIM),
                "doing" => Style::new().add_modifier(Modifier::BOLD),
                _ => Style::new(),
            };
            let nested = matches!(tab, Tab::Today | Tab::Open | Tab::Jira);
            let mut s = vec![Span::raw(if nested { "   " } else { " " }), status_glyph(&t.status), Span::raw("")];
            if let Some(k) = &t.jira_key {
                s.push(Span::styled(format!("  {k}"), Style::new().fg(Color::Blue)));
                if let (Tab::Jira, Some(js)) = (tab, t.jira_status.as_deref().filter(|x| !x.is_empty())) {
                    s.push(Span::styled(format!(" · {js}"), Style::new().fg(DIM)));
                }
            }
            if !nested
                && let Some(p) = &t.project {
                    s.push(Span::styled(format!("  {p}"), Style::new().fg(Color::Magenta)));
                }
            if t.status != "done" {
                match t.planned_for.as_deref() {
                    Some(d) if d < day => s.push(Span::styled(format!("  since {}", day_label(d)), Style::new().fg(Color::Red))),
                    Some(d) if d > day && tab != Tab::Today => {
                        s.push(Span::styled(format!("  {}", day_label(d).to_lowercase()), Style::new().fg(Color::Green)))
                    }
                    Some(d) if d == day && tab != Tab::Today => s.push(Span::styled("  today", Style::new().fg(Color::Green))),
                    _ => {}
                }
            }
            let fixed: usize = s.iter().map(|x| x.content.chars().count()).sum::<usize>() + 1;
            s[2] = Span::styled(clip(&t.title, width.saturating_sub(fixed).max(12)), title_style);
            ListItem::new(Line::from(s))
        }
        Row::Alert(a) => {
            let sev_style = match a.severity {
                dora::Severity::High => Style::new().fg(Color::Red).add_modifier(Modifier::BOLD),
                dora::Severity::Medium => Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD),
                dora::Severity::Low => Style::new().fg(DIM),
            };
            let badge = format!(" {:<4} ", a.severity.label());
            let metric = format!("[{}] ", a.metric);
            let used = badge.chars().count() + metric.chars().count() + 1;
            ListItem::new(Line::from(vec![
                Span::styled(badge, sev_style),
                Span::styled(metric, Style::new().fg(DIM)),
                Span::raw(clip(&a.headline, width.saturating_sub(used).max(12))),
            ]))
        }
        Row::Pr(p) => {
            let (st_label, st_color) = if p.state == "MERGED" {
                ("MERGED", Color::Magenta)
            } else if p.is_draft {
                ("DRAFT ", DIM)
            } else if p.review_decision.as_deref() == Some("APPROVED") {
                ("APPRV ", Color::Green)
            } else {
                ("OPEN  ", Color::Yellow)
            };
            let jira_span = match p.jira_keys_label() {
                Some(ks) => Span::styled(format!("{ks}  "), Style::new().fg(Color::Blue)),
                None => Span::styled("UNLINKED  ", Style::new().fg(Color::Red)),
            };
            let head = format!(" {}  {}#{}  ", st_label, p.repo, p.number);
            let used = head.chars().count() + jira_span.content.chars().count() + 1;
            ListItem::new(Line::from(vec![
                Span::styled(format!(" {st_label}  "), Style::new().fg(st_color)),
                jira_span,
                Span::styled(format!("{}#{}  ", p.repo, p.number), Style::new().fg(DIM)),
                Span::raw(clip(&p.title, width.saturating_sub(used).max(12))),
            ]))
        }
        Row::Project(p) => {
            let total = p.todo + p.doing + p.done;
            let (full, rest) = bar(p.done, total, 16);
            let name = format!(" {:<22}", project_label(&p.name).chars().take(22).collect::<String>());
            let s = vec![
                Span::styled(name, Style::new().add_modifier(Modifier::BOLD)),
                Span::styled(full, Style::new().fg(Color::Green)),
                Span::styled(rest, Style::new().fg(DIM)),
                Span::raw(format!("  {}/{total} done", p.done)),
                Span::styled(format!("  {} doing", p.doing), Style::new().fg(if p.doing > 0 { Color::Yellow } else { DIM })),
                Span::styled(format!("  {} to do", p.todo), Style::new().fg(DIM)),
            ];
            ListItem::new(justified(s, Span::styled(ago(&p.last_activity), Style::new().fg(DIM)), width))
        }
        Row::Act(l, title) => {
            let note = l.kind == "note";
            let room = width.saturating_sub(17);
            let flat = l.text.replace('\n', " ");
            let tail = clip(title, room.saturating_sub(flat.chars().count().min(room * 2 / 3) + 4).max(12));
            let text = clip(&flat, room.saturating_sub(tail.chars().count() + 4).max(12));
            let s = vec![
                Span::styled(format!(" {}  ", clock(&l.at)), Style::new().fg(DIM)),
                Span::styled(format!("{:<8}", l.author), author_style(&l.author)),
                Span::styled(text, if note { Style::new() } else { Style::new().fg(DIM) }),
                Span::styled(format!("  · {tail}"), Style::new().fg(DIM)),
            ];
            ListItem::new(Line::from(s))
        }
        Row::Repo(r) => {
            // what is written about it, or what git shows when nothing is written yet
            let text = if r.summary.is_empty() { memory::items(&r.facts).join("; ") } else { r.summary.clone() };
            let when = ago(&r.last_at);
            let room = width.saturating_sub(23 + when.chars().count() + 2).max(12);
            let s = vec![
                Span::styled(format!(" {:<22}", clip(&r.name, 21)), Style::new().add_modifier(Modifier::BOLD)),
                Span::styled(clip(&text, room), Style::new().fg(DIM)),
            ];
            ListItem::new(justified(s, Span::styled(when, Style::new().fg(DIM)), width))
        }
        Row::Session(st) => {
            let open = memory::items(&st.open).len();
            let right = if open > 0 { format!("{open} open") } else { String::new() };
            let room = width.saturating_sub(8 + 16 + right.chars().count() + 2).max(12);
            let s = vec![
                Span::styled(format!(" {}  ", clock(&st.last_at)), Style::new().fg(DIM)),
                Span::styled(format!("{:<16}", clip(&st.repo, 15)), Style::new().fg(Color::Magenta)),
                Span::raw(clip(&st.title, room)),
            ];
            ListItem::new(justified(s, Span::styled(right, Style::new().fg(Color::Yellow)), width))
        }
    }
}

/// A titled list in a detail panel: one wrapped bullet per stored line.
fn bulleted(lines: &mut Vec<Line<'static>>, title: &str, text: &str, width: usize, glyph: &'static str, color: Color) {
    if text.trim().is_empty() {
        return;
    }
    lines.push(Line::raw(""));
    lines.push(section(title));
    for item in memory::items(text) {
        for (i, w) in wrap(item, width.saturating_sub(2).max(20)).into_iter().enumerate() {
            let lead = if i == 0 { Span::styled(glyph, Style::new().fg(color)) } else { Span::raw("  ") };
            lines.push(Line::from(vec![lead, Span::raw(w)]));
        }
    }
}

fn session_detail(s: &SessionState, task: &Option<Todo>, width: usize) -> Vec<Line<'static>> {
    let dim = Style::new().fg(DIM);
    let mut lines = vec![Line::from(Span::styled(s.title.clone(), Style::new().add_modifier(Modifier::BOLD))), Line::raw("")];
    lines.extend(wrap(&s.intent, width.max(20)).into_iter().map(Line::raw));
    lines.push(Line::raw(""));
    let mut meta = vec![Span::styled(s.repo.clone(), Style::new().fg(Color::Magenta))];
    if let Some(b) = &s.branch {
        meta.push(Span::styled(format!(" · {b}"), dim));
    }
    meta.push(Span::styled(format!(" · {} · last active {}", memory::source_label(&s.source), since(&s.last_at)), dim));
    lines.push(Line::from(meta));
    match task {
        Some(t) => lines.push(Line::from(vec![status_glyph(&t.status), Span::raw(t.title.clone())])),
        None => {
            if let Some(p) = &s.project {
                lines.push(Line::styled(format!("Project {p} · no task linked"), dim));
            }
        }
    }
    bulleted(&mut lines, "Open", &s.open, width, "○ ", Color::Yellow);
    bulleted(&mut lines, "Decided", &s.decisions, width, "• ", ACCENT);
    bulleted(&mut lines, "Found", &s.findings, width, "• ", Color::Magenta);
    bulleted(&mut lines, "Done", &s.done, width, "✓ ", Color::Green);
    lines
}

fn repo_detail(r: &RepoState, commits: &[Commit], width: usize) -> Vec<Line<'static>> {
    let dim = Style::new().fg(DIM);
    let mut lines = vec![Line::from(Span::styled(r.name.clone(), Style::new().add_modifier(Modifier::BOLD))), Line::raw("")];
    if r.summary.is_empty() {
        lines.push(Line::styled("Nothing written about it yet; below is what git shows. Press R to write it now.", dim));
    } else {
        lines.extend(wrap(&r.summary, width.max(20)).into_iter().map(Line::raw));
    }
    lines.push(Line::raw(""));
    let project = r.project.as_deref().map(|p| format!("Project {p} · ")).unwrap_or_default();
    lines.push(Line::styled(format!("{project}last activity {}", since(&r.last_at)), dim));
    bulleted(&mut lines, "In flight", &r.in_flight, width, "◐ ", Color::Yellow);
    bulleted(&mut lines, "Open", &r.open, width, "○ ", Color::Yellow);
    bulleted(&mut lines, "Git shows now", &r.facts, width, "• ", ACCENT);
    bulleted(&mut lines, "Shipped", &r.shipped, width, "✓ ", Color::Green);
    if !commits.is_empty() {
        lines.push(Line::raw(""));
        lines.push(section("Latest commits"));
        for c in commits {
            let when = format!("{} {}  ", day_label(c.at.get(..10).unwrap_or("")), clock(&c.at));
            let room = width.saturating_sub(when.chars().count()).max(20);
            lines.push(Line::from(vec![Span::styled(when, dim), Span::raw(clip(&c.subject, room))]));
        }
    }
    lines
}

/// Minimal formatting for briefs: "# " headings, "- " bullets, wrapped paragraphs.
fn render_text(text: &str, width: usize) -> Vec<Line<'static>> {
    let mut out: Vec<Line<'static>> = Vec::new();
    for raw in text.lines() {
        let line = raw.trim_end();
        if let Some(h) = line.strip_prefix("# ") {
            if out.last().is_some_and(|l| !l.spans.is_empty()) {
                out.push(Line::raw(""));
            }
            out.push(section(h));
            out.push(Line::raw(""));
        } else if let Some(b) = line.strip_prefix("- ") {
            for (i, w) in wrap(b, width.saturating_sub(2).max(10)).into_iter().enumerate() {
                let lead = if i == 0 { Span::styled("• ", Style::new().fg(ACCENT)) } else { Span::raw("  ") };
                out.push(Line::from(vec![lead, Span::raw(w)]));
            }
        } else if line.is_empty() {
            out.push(Line::raw(""));
        } else {
            out.extend(wrap(line, width.max(10)).into_iter().map(Line::raw));
        }
    }
    out
}

fn draw_brief(f: &mut Frame, app: &mut App, area: Rect) {
    let block = Block::bordered().border_style(Style::new().fg(DIM));
    let inner = block.inner(area);
    f.render_widget(block, area);
    let width = inner.width.saturating_sub(6).min(74);
    let col = Rect {
        x: inner.x + (inner.width - width) / 2,
        y: inner.y + 1,
        width,
        height: inner.height.saturating_sub(1),
    };
    let dim = Style::new().fg(DIM);
    let heading = match day_label(&app.brief_day).as_str() {
        l @ ("Today" | "Tomorrow" | "Yesterday") => format!("{l} · {}", weekday(&app.brief_day)),
        other => other.to_string(),
    };
    let mut lines = Vec::new();
    if let Some(why) = crate::focus::watcher_blocked() {
        lines.extend(wrap(&why, width as usize).into_iter().map(|l| Line::styled(l, Style::new().fg(Color::Red))));
        lines.push(Line::raw(""));
    }
    if app.brief_day == today()
        && let Some(r) = &app.recap {
            lines.push(Line::from(vec![
                // a note on what the agents did meanwhile is told apart from the one written on leaving
                Span::styled(
                    if r.text.starts_with("# While you were away") { " WHILE YOU WERE AWAY " } else { " BACK AT YOUR DESK " },
                    Style::new().fg(Color::Black).bg(Color::Yellow).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    if r.text.starts_with("# While you were away") {
                        format!("  {} to {}", clock(&r.since), clock(&r.until))
                    } else {
                        format!("  you stepped away at {}", clock(&r.until))
                    },
                    dim,
                ),
            ]));
            lines.push(Line::raw(""));
            lines.extend(render_text(&r.text, width as usize));
            lines.push(Line::raw(""));
            lines.push(Line::styled("─".repeat(width as usize), dim));
            lines.push(Line::raw(""));
        }
    lines.push(Line::from(Span::styled(heading, Style::new().add_modifier(Modifier::BOLD))));
    let writing = app.brief_day == today() && crate::focus::brief_in_progress();
    if writing {
        lines.push(Line::styled("Writing a fresh brief from your recent work…", Style::new().fg(Color::Yellow)));
    }
    if app.brief_day == today()
        && let Some(f) = crate::focus::summary(&app.focus) {
            lines.push(Line::styled(format!("Today so far: {f}"), dim));
        }
    let earlier = app.brief_versions.len();
    let shown = match app.brief_version {
        0 => app.brief.as_ref(),
        n => app.brief_versions.get(n - 1),
    };
    match shown {
        Some(b) if app.brief_version > 0 => {
            lines.push(Line::styled(
                format!("Earlier version {} of {earlier} · written {} · v for the next", app.brief_version, written(&b.updated_at)),
                Style::new().fg(Color::Yellow),
            ));
            lines.push(Line::raw(""));
            lines.extend(render_text(&b.text, width as usize));
        }
        Some(b) => {
            let more = match earlier {
                0 => String::new(),
                1 => " · 1 earlier version (v)".into(),
                n => format!(" · {n} earlier versions (v)"),
            };
            lines.push(Line::styled(format!("Written {} by {}{more}", written(&b.updated_at), b.author), dim));
            lines.push(Line::raw(""));
            lines.extend(render_text(&b.text, width as usize));
        }
        None => {
            lines.push(Line::raw(""));
            if app.brief_day != today() {
                lines.push(Line::styled("No brief was written for this day.", dim));
            } else if !writing {
                match crate::focus::brief_error() {
                    Some(e) => {
                        lines.push(Line::styled("The brief could not be written. Press R to try again.", Style::new().fg(Color::Red)));
                        lines.extend(wrap(&e, width as usize).into_iter().take(4).map(|l| Line::styled(l, dim)));
                    }
                    None => lines.push(Line::styled("No brief for today yet. Press R to write it.", dim)),
                }
            }
        }
    }
    let max = (lines.len() as u16).saturating_sub(col.height / 2);
    app.brief_scroll = app.brief_scroll.min(max);
    f.render_widget(Paragraph::new(lines).scroll((app.brief_scroll, 0)), col);
}

fn section(name: &str) -> Line<'static> {
    Line::from(Span::styled(name.to_uppercase(), Style::new().fg(ACCENT).add_modifier(Modifier::BOLD)))
}

fn todo_detail<'a>(t: &'a Todo, logs: &'a [LogEntry], sessions: &'a [SessionState], prs: &'a [PullRequest], day: &str, width: usize, show_meta: bool) -> Vec<Line<'a>> {
    let dim = Style::new().fg(DIM);
    let mut lines = vec![Line::from(Span::styled(t.title.as_str(), Style::new().add_modifier(Modifier::BOLD))), Line::raw("")];
    if !t.notes.is_empty() {
        lines.extend(wrap(&t.notes, width.max(20)).into_iter().map(Line::raw));
        lines.push(Line::raw(""));
    }
    let status_word = match t.status.as_str() {
        "doing" => "In progress",
        "done" => "Done",
        _ => "To do",
    };
    let mut meta = vec![status_glyph(&t.status), Span::raw(status_word)];
    if let Some(p) = &t.project {
        meta.push(Span::styled(format!("   {p}"), Style::new().fg(Color::Magenta)));
    }
    match t.planned_for.as_deref() {
        Some(d) if t.status != "done" && d < day => {
            meta.push(Span::styled(format!("   carried over since {}", day_label(d)), Style::new().fg(Color::Red)))
        }
        Some(d) if t.status != "done" => {
            meta.push(Span::styled(format!("   planned for {}", day_label(d).to_lowercase()), Style::new().fg(Color::Green)))
        }
        _ => {}
    }
    lines.push(Line::from(meta));
    if let Some(k) = &t.jira_key {
        lines.push(Line::from(vec![
            Span::styled(format!("{k}  "), Style::new().fg(Color::Blue)),
            Span::raw(t.jira_status.clone().unwrap_or_default()),
        ]));
        if let Some(u) = &t.jira_url {
            lines.push(Line::styled(u.as_str(), dim));
        }
    }
    if !prs.is_empty() {
        lines.push(Line::raw(""));
        lines.push(section("GitHub pull requests"));
        for p in prs {
            let st = if p.state == "OPEN" && p.is_draft { "DRAFT" } else { p.state.as_str() };
            lines.push(Line::from(vec![
                Span::styled(format!("[{st}] "), Style::new().fg(if p.state == "MERGED" { Color::Magenta } else { Color::Yellow })),
                Span::raw(format!("{}#{} {}", p.repo, p.number, clip(&p.title, width.saturating_sub(24).max(16)))),
            ]));
            lines.push(Line::styled(format!("  {}", p.url), dim));
        }
    }
    if let Some(d) = t.done_at.as_deref().filter(|_| !show_meta) {
        lines.push(Line::styled(format!("Done {}", day_label(&d[..10]).to_lowercase()), dim));
    }
    if show_meta {
        let mut dates = format!("#{} · created {}", t.id, day_label(&t.created_at[..10]).to_lowercase());
        if let Some(d) = &t.done_at {
            dates.push_str(&format!(" · done {}", day_label(&d[..10]).to_lowercase()));
        }
        lines.push(Line::styled(dates, dim));
    }

    if !t.meta.is_empty() {
        lines.push(Line::raw(""));
        if show_meta {
            lines.push(section("Assistant context"));
            lines.extend(wrap(&t.meta, width.max(20)).into_iter().map(|x| Line::styled(x, dim)));
        }
    }
    // where the AI sessions that worked on it stopped: the first thing each left open
    if !sessions.is_empty() {
        lines.push(Line::raw(""));
        lines.push(section("AI sessions"));
        for s in sessions {
            let when = format!("{} {}", day_label(s.last_at.get(..10).unwrap_or("")), clock(&s.last_at));
            lines.push(Line::from(vec![Span::styled(format!("{when}  "), dim), Span::raw(s.title.as_str())]));
            if let Some(open) = memory::items(&s.open).first() {
                for (i, w) in wrap(open, width.saturating_sub(4).max(20)).into_iter().enumerate() {
                    let lead = if i == 0 { Span::styled("  ○ ", Style::new().fg(Color::Yellow)) } else { Span::raw("    ") };
                    lines.push(Line::from(vec![lead, Span::styled(w, dim)]));
                }
            }
        }
    }
    // by default only what someone wrote; automatic events come with the detailed mode
    let shown: Vec<&LogEntry> = logs.iter().rev().filter(|l| show_meta || l.kind == "note").collect();
    if !shown.is_empty() {
        lines.push(Line::raw(""));
        lines.push(section(if show_meta { "Timeline" } else { "Progress" }));
        let mut last_day = "";
        for l in shown {
            let d = l.at.get(..10).unwrap_or("");
            if d != last_day {
                lines.push(Line::styled(day_label(d), dim));
                last_day = d;
            }
            let head = vec![Span::styled(format!("  {}  ", clock(&l.at)), dim), Span::styled(l.author.as_str(), author_style(&l.author))];
            if l.kind == "note" {
                lines.push(Line::from(head));
                lines.extend(wrap(&l.text, width.saturating_sub(9).max(20)).into_iter().map(|x| Line::raw(format!("         {x}"))));
                lines.push(Line::raw(""));
            } else {
                let mut h = head;
                h.push(Span::styled(format!("  {}", l.text), dim));
                lines.push(Line::from(h));
            }
        }
    }
    lines
}

fn alert_detail<'a>(a: &'a dora::Alert, pr: &'a Option<PullRequest>, todo: &'a Option<Todo>, width: usize) -> Vec<Line<'a>> {
    let dim = Style::new().fg(DIM);
    let sev_color = match a.severity {
        dora::Severity::High => Color::Red,
        dora::Severity::Medium => Color::Yellow,
        dora::Severity::Low => DIM,
    };
    let mut lines = vec![
        Line::from(vec![
            Span::styled(format!("[{}] ", a.severity.label()), Style::new().fg(sev_color).add_modifier(Modifier::BOLD)),
            Span::styled(a.metric.as_str(), Style::new().fg(ACCENT).add_modifier(Modifier::BOLD)),
        ]),
        Line::raw(""),
    ];
    lines.extend(wrap(&a.headline, width.max(20)).into_iter().map(|l| Line::from(Span::styled(l, Style::new().add_modifier(Modifier::BOLD)))));
    lines.push(Line::raw(""));
    lines.extend(wrap(&a.detail, width.max(20)).into_iter().map(Line::raw));
    if let Some(p) = pr {
        lines.push(Line::raw(""));
        lines.push(section("GitHub PR"));
        lines.push(Line::raw(format!("{}#{} [{}] {}", p.repo, p.number, p.state, p.title)));
        lines.push(Line::styled(format!("branch: {} · +{} -{}", p.branch, p.additions, p.deletions), dim));
        lines.push(Line::styled(p.url.as_str(), dim));
    }
    if let Some(t) = todo {
        lines.push(Line::raw(""));
        lines.push(section(if a.jira_key.is_some() { "Jira issue" } else { "Suggested Jira issue" }));
        lines.push(Line::from(vec![
            Span::styled(format!("{}  ", t.jira_key.as_deref().unwrap_or("")), Style::new().fg(Color::Blue)),
            Span::raw(t.jira_status.clone().unwrap_or_default()),
        ]));
        lines.extend(wrap(&t.title, width.max(20)).into_iter().map(Line::raw));
    }
    lines.push(Line::raw(""));
    if a.fixable {
        lines.push(Line::styled("Press f to preview & approve fix · L pick Jira key · d dismiss · o open URL", Style::new().fg(Color::Green)));
    } else {
        lines.push(Line::styled("Informational DORA hygiene signal · d dismiss · o open URL", dim));
    }
    lines
}

fn pr_detail<'a>(p: &'a PullRequest, todos: &'a [(String, Option<Todo>)], width: usize) -> Vec<Line<'a>> {
    let dim = Style::new().fg(DIM);
    let mut lines = vec![Line::from(Span::styled(p.title.as_str(), Style::new().add_modifier(Modifier::BOLD))), Line::raw("")];
    let st = if p.state == "OPEN" && p.is_draft { "DRAFT" } else { p.state.as_str() };
    lines.push(Line::styled(format!("{}#{} · {st} · +{} -{}", p.repo_full, p.number, p.additions, p.deletions), dim));
    lines.push(Line::styled(format!("branch: {}", p.branch), dim));
    if let Some(rd) = &p.review_decision {
        lines.push(Line::styled(format!("review: {rd}"), dim));
    }
    lines.push(Line::styled(p.url.as_str(), dim));
    lines.push(Line::raw(""));
    if todos.is_empty() {
        lines.push(Line::styled("Not linked to any Jira issue (invisible to Jira DORA metrics).", Style::new().fg(Color::Red)));
    } else {
        lines.push(section(if todos.len() == 1 { "Linked Jira issue" } else { "Linked Jira issues" }));
        for (k, todo) in todos {
            match todo {
                Some(t) => {
                    lines.push(Line::from(vec![
                        Span::styled(format!("{k}  "), Style::new().fg(Color::Blue)),
                        Span::raw(t.jira_status.clone().unwrap_or_default()),
                    ]));
                    lines.extend(wrap(&t.title, width.max(20)).into_iter().map(Line::raw));
                }
                None => {
                    lines.push(Line::styled(format!("{k} (not in local mirror)"), dim));
                }
            }
        }
    }
    lines.push(Line::raw(""));
    lines.push(Line::styled("Press f to link/update Jira (approve-to-fix) · o to open in browser", Style::new().fg(Color::Green)));
    lines
}

fn project_detail<'a>(p: &'a Project, open: &'a [Todo]) -> Vec<Line<'a>> {
    let total = p.todo + p.doing + p.done;
    let (full, rest) = bar(p.done, total, 24);
    let mut lines = vec![
        Line::from(Span::styled(project_label(&p.name), Style::new().add_modifier(Modifier::BOLD))),
        Line::raw(""),
        Line::from(vec![
            Span::styled(full, Style::new().fg(Color::Green)),
            Span::styled(rest, Style::new().fg(DIM)),
            Span::raw(format!("  {}/{total} done", p.done)),
        ]),
        Line::styled(format!("{} in progress · {} to do · last activity {}", p.doing, p.todo, since(&p.last_activity)), Style::new().fg(DIM)),
        Line::raw(""),
    ];
    if p.goal.is_some() || p.north_star {
        lines.push(section(if p.north_star { "Goal · ★ north star" } else { "Goal" }));
        let due = p.due.as_deref().map(|d| format!(" (due {})", day_label(d).to_lowercase())).unwrap_or_default();
        lines.push(Line::raw(format!("{}{due}", p.goal.as_deref().unwrap_or("No goal written yet."))));
        lines.push(Line::raw(""));
    }
    lines.push(section("Open work"));
    if open.is_empty() {
        lines.push(Line::styled("Nothing open.", Style::new().fg(DIM)));
    }
    for t in open {
        lines.push(Line::from(vec![status_glyph(&t.status), Span::raw(t.title.as_str())]));
    }
    lines.push(Line::raw(""));
    lines.push(Line::styled("Enter shows only this project", Style::new().fg(DIM)));
    lines
}

fn help() -> Vec<Line<'static>> {
    let k = |keys: &str, what: &str| {
        Line::from(vec![Span::styled(format!("  {keys:<16}"), Style::new().fg(ACCENT)), Span::raw(what.to_string())])
    };
    vec![
        section("Look around"),
        k("↑ ↓  j k", "move"),
        k("← →  tab  1-8", "switch view"),
        k("mouse click", "switch tabs, select row (double-click to open/fix)"),
        k("mouse scroll", "scroll list, detail pane, or brief"),
        k("R", "in Memory: read new session and repository activity now"),
        k("[  ]", "in Brief: previous / next day"),
        k("R", "in Brief: write a fresh brief for today now"),
        k("H", "in Brief: list every brief written, enter opens one"),
        k("v", "in Brief: earlier versions of this day's brief"),
        k("o", "in Brief: open as a web page with graphics"),
        k("PgUp PgDn  J K", "scroll the detail panel"),
        k("/", "search in the current view"),
        k("enter", "on a project: show only that project"),
        k("esc", "clear search, then the project filter"),
        k("m", "more detail: full timeline and the assistant's context"),
        k("o", "open the Jira issue or PR in the browser"),
        k("r", "pull from Jira and GitHub PRs"),
        k("f", "in Jira: preview & approve a DORA/Jira fix"),
        k("L", "on a DORA alert or PR: pick a Jira key to link"),
        k("d", "on a DORA alert: dismiss it"),
        Line::raw(""),
        section("Change"),
        k("a", "add a todo"),
        k("space", "done / not done"),
        k("s", "in progress / not"),
        k("t", "plan for today / unplan"),
        k("n", "add a progress note"),
        k("e  N  p", "edit title, description, project"),
        k("D", "delete"),
        Line::raw(""),
        k("q", "quit"),
    ]
}

fn draw(f: &mut Frame, app: &mut App) {
    let day = today();
    let tab = app.tab();
    let [top, body, bottom] =
        Layout::vertical([Constraint::Length(2), Constraint::Min(4), Constraint::Length(1)]).areas(f.area());
    let wide = body.width >= 110;
    let [list_area, detail_area] = if wide {
        Layout::horizontal([Constraint::Percentage(56), Constraint::Percentage(44)]).areas(body)
    } else {
        Layout::vertical([Constraint::Percentage(55), Constraint::Percentage(45)]).areas(body)
    };

    // tabs, with live counts on the ones worth watching (and record hit regions for mouse clicks)
    app.hit.tabs.clear();
    app.hit.tabs_y = top.y;
    let mut cursor_x = top.x + 1;
    let mut spans = vec![Span::raw(" ")];
    for (i, (_, name)) in TABS.iter().enumerate() {
        let label = match i {
            1 | 2 => format!(" {name} {} ", app.counts[i - 1]),
            3 if app.dora_high > 0 => format!(" {name} {} !{} ", app.counts[2], app.dora_high),
            3 => format!(" {name} {} ", app.counts[2]),
            _ => format!(" {name} "),
        };
        let w = label.chars().count() as u16;
        app.hit.tabs.push((cursor_x, cursor_x.saturating_add(w), i));
        cursor_x = cursor_x.saturating_add(w + 1);
        spans.push(if i == app.tab {
            Span::styled(label, Style::new().fg(Color::Black).bg(ACCENT).add_modifier(Modifier::BOLD))
        } else {
            Span::styled(label, Style::new().fg(DIM))
        });
        spans.push(Span::raw(" "));
    }
    let mut right = Vec::new();
    if !app.search.is_empty() {
        right.push(Span::styled(format!(" /{} ", app.search), Style::new().fg(Color::Black).bg(Color::Yellow)));
        right.push(Span::raw(" "));
    }
    if let Some(p) = &app.project {
        let name = if p == "(none)" { "No project" } else { p.as_str() };
        right.push(Span::styled(format!(" {name} "), Style::new().fg(Color::Black).bg(Color::Magenta)));
        right.push(Span::raw(" "));
    }
    right.push(Span::styled(Local::now().format("%a %-d %b ").to_string(), Style::new().fg(DIM)));
    let right_w: u16 = right.iter().map(|s| s.content.chars().count() as u16).sum();
    let [tabs_area, right_area] = Layout::horizontal([Constraint::Min(10), Constraint::Length(right_w)]).areas(top);
    f.render_widget(Paragraph::new(Line::from(spans)), tabs_area);
    f.render_widget(Paragraph::new(Line::from(right)), right_area);

    if tab == Tab::Brief {
        app.hit.brief_area = body;
        app.hit.list_inner = Rect::default();
        app.hit.detail_area = Rect::default();
        draw_brief(f, app, body);
    } else {
    // list
    let block = Block::bordered().border_style(Style::new().fg(DIM)).padding(Padding::horizontal(1));
    app.hit.list_inner = block.inner(list_area);
    app.hit.detail_area = detail_area;
    app.hit.brief_area = Rect::default();
    let inner_w = app.hit.list_inner.width as usize;
    let items: Vec<ListItem> = app.rows.iter().map(|r| list_row(r, tab, &day, inner_w.saturating_sub(2))).collect();
    let empty = items.is_empty();
    let first = app.nearest(0);
    let mut state = app.state;
    state.select((!empty).then_some(app.sel));
    if app.sel <= first {
        *state.offset_mut() = 0; // keep the first group heading on screen
    }
    let list = List::new(items)
        .block(block)
        .highlight_style(Style::new().bg(Color::Rgb(38, 42, 51)))
        .highlight_symbol("▌ ");
    f.render_stateful_widget(list, list_area, &mut state);
    app.state = state;
    if empty {
        let hint = if !app.search.is_empty() || app.project.is_some() {
            "Nothing matches. Esc clears the search and the project filter."
        } else {
            match tab {
                Tab::Brief => "",
                Tab::Memory => "Nothing remembered yet. Press R to read your recent AI sessions and repositories.",
                Tab::Today => "Nothing planned for today. Press t on an item in Open or Jira to plan it.",
                Tab::Jira => "No Jira issues mirrored yet. Press r to pull them.",
                Tab::Activity => "No activity yet. Notes and status changes will show up here.",
                Tab::Projects => "No projects yet. Todos get grouped here once they have a project.",
                Tab::Done => "Nothing finished yet.",
                Tab::Open => "Nothing open.",
            }
        };
        let r = Rect { x: list_area.x + 3, y: list_area.y + 2, width: list_area.width.saturating_sub(6), height: 3.min(list_area.height.saturating_sub(3)) };
        f.render_widget(Paragraph::new(hint).fg(DIM).wrap(Wrap { trim: true }), r);
    }

    // detail
    let block = Block::bordered().border_style(Style::new().fg(DIM)).padding(Padding::new(2, 2, 1, 0));
    let lines = match &app.detail {
        Detail::Todo(t, logs, sessions, prs) => todo_detail(t, logs, sessions, prs, &day, block.inner(detail_area).width as usize, app.show_meta),
        Detail::Alert(a, pr, todo) => alert_detail(a, pr, todo, block.inner(detail_area).width as usize),
        Detail::Pr(p, todo) => pr_detail(p, todo, block.inner(detail_area).width as usize),
        Detail::Project(p, open) => project_detail(p, open),
        Detail::Session(s, task) => session_detail(s, task, block.inner(detail_area).width as usize),
        Detail::Repo(r, commits) => repo_detail(r, commits, block.inner(detail_area).width as usize),
        Detail::None => vec![],
    };
    let max_scroll = (lines.len() as u16).saturating_sub(block.inner(detail_area).height / 2);
    app.detail_scroll = app.detail_scroll.min(max_scroll);
    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }).scroll((app.detail_scroll, 0)).block(block), detail_area);

    }

    // bottom line
    match &app.mode {
        Mode::Input(kind, buf) => {
            let label = match kind {
                Input::Search => " Search: ",
                Input::Add => " New todo: ",
                Input::Title => " Title: ",
                Input::Notes => " Description: ",
                Input::Log => " Progress note: ",
                Input::Project => " Project: ",
                Input::LinkJiraKey => " Jira key (e.g. PROJ-123): ",
            };
            let room = (bottom.width as usize).saturating_sub(label.chars().count() + 1);
            let chars: Vec<char> = buf.chars().collect();
            let shown: String = chars[chars.len().saturating_sub(room)..].iter().collect();
            let x = bottom.x + (label.chars().count() + shown.chars().count()) as u16;
            f.render_widget(Paragraph::new(Line::from(vec![Span::styled(label, Style::new().fg(ACCENT)), Span::raw(shown)])), bottom);
            f.set_cursor_position((x, bottom.y));
        }
        Mode::ConfirmDelete => {
            f.render_widget(Paragraph::new(" Delete this todo and its timeline? y confirms, any other key cancels").red(), bottom)
        }
        Mode::ConfirmFix(_) => {
            f.render_widget(Paragraph::new(" Approve these Jira/GitHub actions? Press y to apply, any other key cancels").yellow(), bottom)
        }
        _ if !app.message.is_empty() => f.render_widget(Paragraph::new(format!(" {}", app.message)).green(), bottom),
        _ if tab == Tab::Jira => f.render_widget(
            Paragraph::new(" f fix/approve   L pick Jira key   d dismiss alert   r sync Jira+PRs   o open   ? keys   q quit").fg(DIM),
            bottom,
        ),
        _ if tab == Tab::Brief => f.render_widget(
            Paragraph::new(" R refresh   o open as a page   [ ] other days   H history   v versions   ←→ views   ? keys   q quit").fg(DIM),
            bottom,
        ),
        _ if tab == Tab::Memory => f.render_widget(
            Paragraph::new(if memory::in_progress() {
                " Reading your recent sessions and repositories…   ↑↓ move   / search   ←→ views   q quit"
            } else {
                " R read new activity now   ↑↓ move   / search   ←→ views   ? keys   q quit"
            })
            .fg(DIM),
            bottom,
        ),
        _ => f.render_widget(
            Paragraph::new(" ↑↓ move   ←→ views   / search   m more detail   ? keys   q quit").fg(DIM),
            bottom,
        ),
    }

    if let Mode::BriefHistory(sel) = app.mode {
        let area = f.area();
        let (w, h) = (84.min(area.width), (app.brief_index.len() as u16 + 6).min(area.height));
        let r = Rect { x: (area.width - w) / 2, y: (area.height - h) / 2, width: w, height: h };
        let room = (w as usize).saturating_sub(4 + 22);
        let rows = (h as usize).saturating_sub(6).max(1);
        let first = sel.saturating_sub(rows - 1);
        let mut lines: Vec<Line> = Vec::new();
        if app.brief_index.is_empty() {
            lines.push(Line::styled("No briefs written yet.", Style::new().fg(DIM)));
        }
        for (i, b) in app.brief_index.iter().enumerate().skip(first).take(rows) {
            let day = match day_label(&b.day).as_str() {
                l @ ("Today" | "Tomorrow" | "Yesterday") => l.to_string(),
                other => other.to_string(),
            };
            let versions = if b.earlier_versions > 0 { format!(" +{}", b.earlier_versions) } else { String::new() };
            let at = format!(" {}", clock(&b.updated_at));
            let head: String = b.headline.chars().take(room.saturating_sub(versions.chars().count() + 6)).collect();
            let style = if i == sel { Style::new().fg(Color::Black).bg(ACCENT) } else { Style::new() };
            lines.push(Line::from(vec![
                Span::styled(format!(" {day:<11}"), style.add_modifier(Modifier::BOLD)),
                Span::styled(at, if i == sel { style } else { Style::new().fg(DIM) }),
                Span::styled(format!(" {head}"), style),
                Span::styled(versions, if i == sel { style } else { Style::new().fg(DIM) }),
            ]));
        }
        lines.push(Line::raw(""));
        lines.push(Line::styled(" ↑↓ move   enter open   hour: when written   +n: earlier versions   esc close", Style::new().fg(DIM)));
        f.render_widget(Clear, r);
        f.render_widget(
            Paragraph::new(lines).block(Block::bordered().title(" Briefs written ").border_style(Style::new().fg(ACCENT)).padding(Padding::uniform(1))),
            r,
        );
    }

    if let Mode::ConfirmFix(plan) = &app.mode {
        let mut lines: Vec<Line> = vec![
            Line::from(Span::styled(plan.summary.clone(), Style::new().add_modifier(Modifier::BOLD))),
            Line::raw(""),
            section("Proposed actions (nothing changes until you press y)"),
        ];
        if plan.steps.is_empty() {
            lines.push(Line::styled("  (no steps available — check notes below)", Style::new().fg(DIM)));
        }
        for (i, st) in plan.steps.iter().enumerate() {
            lines.push(Line::from(vec![
                Span::styled(format!("  {}. ", i + 1), Style::new().fg(ACCENT)),
                Span::raw(st.describe()),
            ]));
        }
        for n in &plan.notes {
            lines.push(Line::raw(""));
            lines.push(Line::styled(format!("  Note: {n}"), Style::new().fg(Color::Yellow)));
        }
        lines.push(Line::raw(""));
        lines.push(Line::styled("  y apply now   any other key cancel", Style::new().fg(Color::Green)));
        let (w, h) = (86.min(f.area().width), (lines.len() as u16 + 5).min(f.area().height));
        let r = Rect { x: (f.area().width - w) / 2, y: (f.area().height - h) / 2, width: w, height: h };
        f.render_widget(Clear, r);
        f.render_widget(
            Paragraph::new(lines)
                .wrap(Wrap { trim: false })
                .block(Block::bordered().title(" Approve Fix ").border_style(Style::new().fg(Color::Yellow)).padding(Padding::uniform(1))),
            r,
        );
    }

    if matches!(app.mode, Mode::Help) {
        let lines = help();
        let (w, h) = (64.min(f.area().width), (lines.len() as u16 + 4).min(f.area().height));
        let r = Rect { x: (f.area().width - w) / 2, y: (f.area().height - h) / 2, width: w, height: h };
        f.render_widget(Clear, r);
        f.render_widget(
            Paragraph::new(lines).block(Block::bordered().title(" Keys ").border_style(Style::new().fg(ACCENT)).padding(Padding::uniform(1))),
            r,
        );
    }
}

fn run(terminal: &mut DefaultTerminal, app: &mut App) -> Result<()> {
    let mut needs_refresh = true;
    loop {
        if needs_refresh {
            app.reload()?; // also picks up changes made through the CLI or MCP
            terminal.draw(|f| draw(f, app))?;
            needs_refresh = false;
        }
        if event::poll(Duration::from_secs(2))? {
            match event::read()? {
                Event::Key(k) if k.kind == KeyEventKind::Press => {
                    if !app.key(k) {
                        return Ok(());
                    }
                    needs_refresh = true;
                }
                Event::Mouse(m) => {
                    if app.mouse(m) {
                        needs_refresh = true;
                    }
                }
                Event::Resize(..) => {
                    needs_refresh = true;
                }
                _ => {}
            }
        } else {
            needs_refresh = true;
        }
    }
}

struct MouseGuard;
impl Drop for MouseGuard {
    fn drop(&mut self) {
        let _ = execute!(std::io::stdout(), DisableMouseCapture);
    }
}

pub fn start(db: Db) -> Result<()> {
    let mut app = App {
        db,
        tab: 0,
        rows: vec![],
        sel: 0,
        state: ListState::default(),
        detail: Detail::None,
        detail_scroll: 0,
        search: String::new(),
        project: None,
        counts: [0; 3],
        dora_alerts: vec![],
        dora_high: 0,
        brief: None,
        recap: None,
        focus: vec![],
        brief_day: String::new(),
        brief_days: vec![],
        brief_index: vec![],
        brief_versions: vec![],
        brief_version: 0,
        brief_scroll: 0,
        show_meta: false,
        mode: Mode::Normal,
        message: String::new(),
        hit: LayoutHit::default(),
        last_click: None,
    };
    let mut terminal = ratatui::init();
    let _ = execute!(std::io::stdout(), EnableMouseCapture);
    let _mouse = MouseGuard;
    let result = run(&mut terminal, &mut app);
    drop(_mouse);
    ratatui::restore();
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_app(tag: &str) -> (App, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("td-test-{}-tui-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let db = Db::open_at(&dir).unwrap();
        let app = App {
            db,
            tab: 2,
            rows: vec![],
            sel: 0,
            state: ListState::default(),
            detail: Detail::None,
            detail_scroll: 0,
            search: String::new(),
            project: None,
            counts: [0; 3],
            dora_alerts: vec![],
            dora_high: 0,
            brief: None,
            recap: None,
            focus: vec![],
            brief_day: String::new(),
            brief_days: vec![],
            brief_index: vec![],
            brief_versions: vec![],
            brief_version: 0,
            brief_scroll: 0,
            show_meta: false,
            mode: Mode::Normal,
            message: String::new(),
            hit: LayoutHit::default(),
            last_click: None,
        };
        (app, dir)
    }

    fn mouse_ev(kind: MouseEventKind, column: u16, row: u16) -> MouseEvent {
        MouseEvent { kind, column, row, modifiers: KeyModifiers::NONE }
    }

    #[test]
    fn mouse_clicks_tabs_rows_and_scrolls_panes() {
        let (mut app, dir) = test_app("mouse");
        app.db.add("First task", "", Some("alpha"), false, "me").unwrap();
        app.db.add("Second task", "", Some("alpha"), false, "me").unwrap();
        app.reload().unwrap();
        app.hit = LayoutHit {
            tabs_y: 0,
            tabs: vec![(1, 8, 0), (9, 18, 1), (19, 28, 2), (29, 38, 3)],
            list_inner: Rect::new(2, 3, 50, 20),
            detail_area: Rect::new(54, 2, 46, 22),
            brief_area: Rect::default(),
        };

        // Clicking a row selects it
        let second_item_idx = app.rows.iter().rposition(|r| matches!(r, Row::Item(_))).unwrap();
        assert!(app.mouse(mouse_ev(MouseEventKind::Down(MouseButton::Left), 5, 3 + second_item_idx as u16)));
        assert_eq!(app.sel, second_item_idx);

        // Scrolling inside the detail pane adjusts detail_scroll without changing selection
        assert!(app.mouse(mouse_ev(MouseEventKind::ScrollDown, 60, 10)));
        assert_eq!(app.detail_scroll, 3);
        assert_eq!(app.sel, second_item_idx);
        assert!(app.mouse(mouse_ev(MouseEventKind::ScrollUp, 60, 10)));
        assert_eq!(app.detail_scroll, 0);

        // Scrolling inside the list moves selection up
        assert!(app.mouse(mouse_ev(MouseEventKind::ScrollUp, 10, 5)));
        assert!(app.sel < second_item_idx);

        // Clicking the Jira tab switches to tab 3
        assert!(app.mouse(mouse_ev(MouseEventKind::Down(MouseButton::Left), 31, 0)));
        assert_eq!(app.tab, 3);

        // Clicking Brief tab and scrolling adjusts brief_scroll
        assert!(app.mouse(mouse_ev(MouseEventKind::Down(MouseButton::Left), 3, 0)));
        assert_eq!(app.tab, 0);
        assert!(app.mouse(mouse_ev(MouseEventKind::ScrollDown, 20, 10)));
        assert_eq!(app.brief_scroll, 3);

        // Mouse movement is ignored (no wasted reload/redraw)
        assert!(!app.mouse(mouse_ev(MouseEventKind::Moved, 20, 10)));

        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
