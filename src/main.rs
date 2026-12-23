mod db;
mod dora;
mod focus;
mod hook;
mod init;
mod jira;
mod mcp;
mod memory;
mod page;
mod report;
mod review;
mod tui;
mod update;
mod verify;

use anyhow::Result;
use clap::{Parser, Subcommand};
use db::{Db, View};
use std::io::{Read, Write};

const ME: &str = "me";

#[derive(Parser)]
#[command(name = "td", version, about = "Personal todo list with a daily review, a Jira mirror and an MCP server.\nRun with no command to open the terminal view.")]
struct Cli {
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Add an internal todo
    Add {
        title: Vec<String>,
        #[arg(short, long, default_value = "")]
        notes: String,
        #[arg(short, long)]
        project: Option<String>,
        /// Plan it for today
        #[arg(short, long)]
        today: bool,
        /// Plan it for a day: today, tomorrow or YYYY-MM-DD
        #[arg(long = "for")]
        plan_for: Option<String>,
    },
    /// List todos
    #[command(alias = "ls")]
    List {
        /// open | today | backlog | jira | done | all
        #[arg(default_value = "open")]
        view: String,
        #[arg(short, long)]
        project: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Show one todo with notes and timeline (id or Jira key)
    Show {
        reference: String,
        #[arg(long)]
        json: bool,
    },
    /// Mark as in progress
    Start { reference: String },
    /// Mark as done
    Done { reference: String },
    /// Reopen
    Reopen { reference: String },
    /// Plan for today
    Today { reference: String },
    /// Plan for a day: td plan 12 tomorrow
    Plan { reference: String, when: String },
    /// Send back to unplanned
    Unplan { reference: String },
    /// Change title, notes or project
    Edit {
        reference: String,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        notes: Option<String>,
        #[arg(long)]
        meta: Option<String>,
        #[arg(long)]
        project: Option<String>,
    },
    /// Append a progress note
    Log { reference: String, text: Vec<String> },
    /// Delete a todo and its timeline
    Rm { reference: String },
    /// Daily review
    Review {
        #[arg(long)]
        json: bool,
    },
    /// Show the written brief for a day (default today), or store one from stdin with --set
    Brief {
        #[arg(default_value = "today")]
        day: String,
        #[arg(long)]
        set: bool,
        /// Open the brief as a web page, with diagrams and progress
        #[arg(long)]
        open: bool,
        /// List every day that has a brief, newest first
        #[arg(long)]
        list: bool,
        /// Write today's brief now, from what happened since the previous one
        #[arg(long)]
        refresh: bool,
        /// With --refresh: do nothing if today already has a brief
        #[arg(long)]
        if_missing: bool,
        /// Print the material a fresh brief would be written from, without writing one
        #[arg(long)]
        sources: bool,
        /// Show an earlier version of the day's brief (1 = the one before the current)
        #[arg(long, value_name = "N")]
        version: Option<usize>,
    },
    /// Run background sync & memory watcher (macOS)
    Watch {
        /// Run it in the background from now on, starting at login
        #[arg(long)]
        install: bool,
        /// Stop it and remove the background entry
        #[arg(long)]
        uninstall: bool,
        /// Show whether the background watcher is running
        #[arg(long)]
        status: bool,
    },
    /// What a project is for: td project "Search v2" --goal "Cut review time in half" --due 2026-12-15 --north-star
    Project {
        name: String,
        /// Its work counts toward the north star
        #[arg(long)]
        north_star: bool,
        /// Its work does not count toward the north star
        #[arg(long)]
        other: bool,
        /// The outcome this project is for; the brief ties the day's focus to it. An empty text clears it
        #[arg(long)]
        goal: Option<String>,
        /// When the goal is due: today, tomorrow or YYYY-MM-DD. An empty text clears it
        #[arg(long)]
        due: Option<String>,
        /// A repository that belongs to this project (a name or a path), so its context shows the project's goal and tasks
        #[arg(long)]
        repo: Option<String>,
    },
    /// What td remembers from your AI sessions and repositories
    Memory {
        /// Read new session and repository activity now (the watcher does this by itself)
        #[arg(long)]
        refresh: bool,
        /// With --refresh: how many days back to look for sessions
        #[arg(long, default_value_t = 1)]
        days: i64,
        /// Only this repository: a name or a path
        #[arg(long)]
        repo: Option<String>,
        /// Only the repository of the current folder
        #[arg(long)]
        here: bool,
        /// How many sessions to show
        #[arg(short = 'n', long, default_value_t = 8)]
        limit: usize,
        #[arg(long)]
        json: bool,
    },
    /// Search the memory: td recall rounding discount
    Recall {
        query: Vec<String>,
        /// Only this repository: a name or a path
        #[arg(long)]
        repo: Option<String>,
        /// Only the repository of the current folder
        #[arg(long)]
        here: bool,
        #[arg(short = 'n', long, default_value_t = 8)]
        limit: usize,
        #[arg(long)]
        json: bool,
    },
    /// Start every new Claude Code session with `td context`: shows whether the hook is in place
    Hook {
        /// Add the hook to ~/.claude/settings.json
        #[arg(long)]
        install: bool,
        /// Take it out again
        #[arg(long)]
        uninstall: bool,
    },
    /// Measure how good the memory and the brief are, on your own recent sessions
    #[command(hide = true)]
    Verify {
        /// How many recent sessions to check; 0 checks only the brief
        #[arg(short = 'n', long, default_value_t = 8)]
        sessions: usize,
        /// Leave the brief out
        #[arg(long)]
        no_brief: bool,
        /// Also start a fresh agent with td's tools per session and ask it the same questions (slower)
        #[arg(long)]
        agent: bool,
        #[arg(long)]
        json: bool,
    },
    /// Where things stand, to resume work: for the repository of the current folder, or across all work outside one
    Context {
        /// A repository by name or path, instead of the current folder
        #[arg(long)]
        repo: Option<String>,
        /// Across all work, even inside a repository
        #[arg(long)]
        all: bool,
        #[arg(long)]
        json: bool,
    },
    /// The latest "where you left off" note; --now writes one for the latest block
    Recap {
        #[arg(long)]
        now: bool,
        /// Write the note for coming back: what the agents did since you were last at the desk
        #[arg(long)]
        away: bool,
    },
    /// Counts per project
    Projects,
    /// Recent notes and events across all todos
    Activity {
        #[arg(default_value_t = 30)]
        limit: usize,
    },
    /// Pull from Jira and GitHub PRs (read-only on both sides)
    Sync {
        /// Import a JSON array of {key, summary, status, done, url, project} from stdin instead of calling Jira
        #[arg(long)]
        stdin: bool,
        /// Skip syncing GitHub pull requests via `gh`
        #[arg(long)]
        no_prs: bool,
    },
    /// DORA & Jira hygiene alerts (unlinked PRs, stale WIP, status drift) with interactive approve-to-fix
    #[command(alias = "alerts")]
    Dora {
        /// Refresh Jira and GitHub PRs first
        #[arg(long)]
        sync: bool,
        /// Interactively review and approve fixes for each alert (transitions, PR links, PR title tags)
        #[arg(long)]
        fix: bool,
        /// Run opt-in automatic DORA reconciliation now (requires dora_auto_create and/or dora_auto_transition)
        #[arg(long)]
        auto: bool,
        /// Dry-run the AI Jira triage agent on pending unlinked PRs (shows create/link/skip decisions without writing)
        #[arg(long)]
        triage: bool,
        /// Start fresh from now: ignore historical PRs merged before now (combine with --dismiss-all for a zero-alert slate)
        #[arg(long)]
        fresh: bool,
        /// Dismiss all currently active alerts so only brand-new alerts appear going forward
        #[arg(long)]
        dismiss_all: bool,
        /// Restore previously dismissed alerts
        #[arg(long)]
        clear_dismissed: bool,
        /// With --fix: do not retitle GitHub PRs (only attach Jira remote link + transition)
        #[arg(long)]
        no_tag: bool,
        #[arg(long)]
        json: bool,
    },
    /// Inspect live Jira workflow transitions or run an approve-to-fix update on one issue
    Jira {
        #[command(subcommand)]
        action: JiraCmd,
    },
    /// Tracked GitHub pull requests and Jira linking
    Pr {
        #[command(subcommand)]
        action: Option<PrCmd>,
    },
    /// Generate a team & product-ready standup or weekly impact report from real PRs & Jira deliverables
    Report {
        /// Daily standup (last 24h; 72h on Mondays)
        #[arg(long)]
        standup: bool,
        /// Weekly impact report (last 7 days; default when neither --standup nor --week is set)
        #[arg(long)]
        week: bool,
        /// Custom lookback window in days
        #[arg(long)]
        days: Option<i64>,
        /// Refresh Jira and GitHub PRs before generating the report
        #[arg(long)]
        sync: bool,
        /// Copy the generated report directly to the system clipboard
        #[arg(long)]
        copy: bool,
        /// Instant deterministic report without calling Claude CLI
        #[arg(long)]
        raw: bool,
        /// Claude CLI model alias or ID (defaults to `report_model` config or `sonnet`)
        #[arg(long)]
        model: Option<String>,
        /// Output language (defaults to `dora_triage_lang` config or `en`)
        #[arg(long)]
        lang: Option<String>,
        /// Show previously saved reports from the local ledger
        #[arg(long)]
        history: bool,
        #[arg(long)]
        json: bool,
    },
    /// Guided setup wizard: Jira auth, board auto-discovery, GitHub DORA scope, and hooks
    Init {
        /// Jira board URL or ID to auto-discover project, labels, required fields, and epics
        #[arg(long)]
        board: Option<String>,
        /// With --board: print what would be discovered without writing config
        #[arg(long)]
        dry_run: bool,
    },
    /// Check for updates and self-update `td` from GitHub Releases
    Update {
        /// Only check if a newer version is available without installing
        #[arg(long)]
        check: bool,
        /// Reinstall the latest release even if already on the same version
        #[arg(long)]
        force: bool,
        #[arg(long, hide = true)]
        background: bool,
    },
    /// Show configuration, or set a value: td config set jira_base_url https://x.atlassian.net
    Config {
        #[command(subcommand)]
        action: Option<ConfigCmd>,
    },
    /// Run as an MCP server on stdio
    Mcp,
}

#[derive(Subcommand)]
enum JiraCmd {
    /// Show live workflow transitions currently available for a Jira issue
    Transitions {
        /// Jira issue key (e.g. PROJ-123)
        key: String,
        #[arg(long)]
        json: bool,
    },
    /// Preview and approve a fix on a Jira issue (transition, attach PR link, tag PR title, comment)
    Fix {
        /// Jira issue key (e.g. PROJ-123)
        key: String,
        /// GitHub PR reference (URL, repo#123, or #123)
        #[arg(long)]
        pr: Option<String>,
        /// Target stage: todo | start | review | done (resolved against live Jira transitions)
        #[arg(long)]
        stage: Option<String>,
        /// Exact Jira transition id or name from `td jira transitions`
        #[arg(long)]
        transition: Option<String>,
        /// Also prefix the GitHub PR title with [KEY]
        #[arg(long)]
        tag_pr: bool,
        /// Optional short comment to post on the Jira issue
        #[arg(long)]
        comment: Option<String>,
        /// Apply without interactive confirmation prompt
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Subcommand)]
enum PrCmd {
    /// List tracked GitHub pull requests
    #[command(alias = "ls")]
    List {
        /// Filter by state: open | merged | closed
        #[arg(long)]
        state: Option<String>,
        #[arg(long)]
        repo: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Link a PR to a Jira key (locally, and optionally tag PR title + attach Jira remote link)
    Link {
        /// PR reference: URL, repo#123, or #123
        pr: String,
        /// Jira issue key (e.g. PROJ-123)
        jira_key: String,
        /// Also prefix the GitHub PR title with [JIRA-KEY]
        #[arg(long)]
        tag_pr: bool,
        /// Also attach the PR as a Remote Web Link on the Jira issue
        #[arg(long)]
        remote_link: bool,
    },
}

#[derive(Subcommand)]
enum ConfigCmd {
    Set { key: String, value: String },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    if matches!(cli.cmd, Some(Cmd::Mcp)) {
        return mcp::serve();
    }
    if let Some(Cmd::Update { check, force, background }) = cli.cmd {
        if background {
            update::run_background_update();
            return Ok(());
        }
        println!("{}", update::run_update(check, force)?);
        return Ok(());
    }
    if !matches!(cli.cmd, Some(Cmd::Context { .. } | Cmd::Watch { .. })) {
        update::maybe_spawn_background_update();
    }
    let db = Db::open()?;
    let Some(cmd) = cli.cmd else { return tui::start(db) };
    let changed = |t: db::Todo| println!("{}", review::line(&t));
    match cmd {
        Cmd::Add { title, notes, project, today, plan_for } => {
            let t = db.add(&title.join(" "), &notes, project.as_deref(), today, ME)?;
            changed(match plan_for {
                Some(d) => db.plan_on(t.id, Some(&db::parse_day(&d)?), ME)?,
                None => t,
            })
        }
        Cmd::List { view, project, json } => {
            let items = db.list(View::parse(&view)?, project.as_deref())?;
            if json {
                println!("{}", serde_json::to_string_pretty(&items)?);
            } else if items.is_empty() {
                println!("Nothing in '{view}'.");
            } else {
                items.iter().for_each(|t| println!("{}", review::line(t)));
            }
        }
        Cmd::Show { reference, json } => {
            let t = db.resolve(&reference)?;
            let logs = db.logs(t.id)?;
            if json {
                let mut v = serde_json::to_value(&t)?;
                v["log"] = serde_json::to_value(&logs)?;
                println!("{}", serde_json::to_string_pretty(&v)?);
            } else {
                println!("{}", review::line(&t));
                if let Some(u) = &t.jira_url {
                    println!("    {u}");
                }
                if !t.notes.is_empty() {
                    println!("\n{}", t.notes);
                }
                if !t.meta.is_empty() {
                    println!("\n[assistant context]\n{}", t.meta);
                }
                for l in logs {
                    println!("  {} {}: {}", l.at[..16].replace('T', " "), l.author, l.text);
                }
            }
        }
        Cmd::Start { reference } => changed(db.set_status(db.resolve(&reference)?.id, "doing", ME)?),
        Cmd::Done { reference } => changed(db.set_status(db.resolve(&reference)?.id, "done", ME)?),
        Cmd::Reopen { reference } => changed(db.set_status(db.resolve(&reference)?.id, "todo", ME)?),
        Cmd::Today { reference } => changed(db.plan(db.resolve(&reference)?.id, true, ME)?),
        Cmd::Plan { reference, when } => changed(db.plan_on(db.resolve(&reference)?.id, Some(&db::parse_day(&when)?), ME)?),
        Cmd::Unplan { reference } => changed(db.plan(db.resolve(&reference)?.id, false, ME)?),
        Cmd::Edit { reference, title, notes, meta, project } => {
            let id = db.resolve(&reference)?.id;
            if let Some(v) = title {
                db.set_title(id, &v)?;
            }
            if let Some(v) = notes {
                db.set_notes(id, &v)?;
            }
            if let Some(v) = meta {
                db.set_meta(id, &v)?;
            }
            if let Some(v) = project {
                db.set_project(id, Some(&v))?;
            }
            changed(db.get(id)?)
        }
        Cmd::Log { reference, text } => {
            let t = db.resolve(&reference)?;
            db.add_log(t.id, ME, &text.join(" "))?;
            changed(t)
        }
        Cmd::Rm { reference } => {
            let t = db.resolve(&reference)?;
            db.delete(t.id)?;
            println!("Deleted #{} {}", t.id, t.title);
        }
        Cmd::Review { json } => {
            if json {
                println!("{}", serde_json::to_string_pretty(&review::json(&db)?)?);
            } else {
                print!("{}", review::text(&db)?);
            }
        }
        Cmd::Brief { day, set, open, list, version, refresh, if_missing, sources } => {
            // writing needs an exact day; reading may say "friday"
            let day = if set { db::parse_day(&day)? } else { db::parse_past_day(&day)? };
            if sources {
                println!("{}", focus::gather_brief(&db, chrono::Local::now())?);
            } else if refresh {
                match focus::write_brief(&db, !if_missing)? {
                    Some(b) => println!("{}", b.text),
                    None if focus::brief_in_progress() => println!("A brief is already being written."),
                    None => println!("Today already has a brief. Use --refresh without --if-missing to rewrite it."),
                }
            } else if list {
                let all = db.brief_index()?;
                if all.is_empty() {
                    println!("No briefs written yet.");
                }
                for b in all {
                    let more = match b.earlier_versions {
                        0 => String::new(),
                        1 => "  (1 earlier version)".into(),
                        n => format!("  ({n} earlier versions)"),
                    };
                    println!("{}  written {}  {}{}", b.day, b.updated_at[..16].replace('T', " "), b.headline, more);
                }
            } else if let Some(n) = version {
                let versions = db.brief_versions(&day)?;
                match n.checked_sub(1).and_then(|i| versions.get(i)) {
                    Some(b) => println!("Earlier version {n} of {} · written {}\n\n{}", versions.len(), b.updated_at[..16].replace('T', " "), b.text),
                    None => println!("{day} has {} earlier version(s).", versions.len()),
                }
            } else if open {
                let path = page::write(&db, &day)?;
                tui::open_url(&path.to_string_lossy())?;
                println!("Opened {}", path.display());
            } else if set {
                let mut s = String::new();
                std::io::stdin().read_to_string(&mut s)?;
                db.set_brief(&day, &s, None, ME)?;
                println!("Saved the brief for {day}");
            } else {
                match db.brief(&day)? {
                    Some(b) => println!("{}", b.text),
                    None => println!("No brief for {day}."),
                }
            }
        }
        Cmd::Watch { install, uninstall, status } => {
            if install {
                println!("{}", focus::install()?);
            } else if uninstall {
                println!("{}", focus::uninstall()?);
            } else if status {
                println!("Background watcher: {}", if focus::running() { "running" } else { "not running (td watch --install)" });
                if let Some(why) = focus::watcher_blocked() {
                    println!("{why}");
                }
                if let Some(s) = focus::session_idle_secs() {
                    println!("Last Claude session activity: {} ago", focus::hm(s as i64));
                }
            } else {
                focus::watch()?;
            }
        }
        Cmd::Project { name, north_star, other, goal, due, repo } => {
            if north_star != other {
                db.set_north_star(&name, north_star)?;
            }
            if let Some(r) = repo {
                let r = memory::resolve_repo(&r);
                db.set_repo_project(&r, &name)?;
                println!("The repository {r} belongs to {name}.");
            }
            if goal.is_some() || due.is_some() {
                let due = match due.as_deref().map(str::trim) {
                    Some("") => Some(String::new()),
                    Some(d) => Some(db::parse_day(d)?),
                    None => None,
                };
                db.set_goal(&name, goal.as_deref(), due.as_deref())?;
            }
            println!("{name}: {}", if db.is_north_star(&name)? { "counts toward the north star" } else { "other work" });
            match db.project_goals()?.into_iter().find(|g| g.0.eq_ignore_ascii_case(&name)) {
                Some((_, _, Some(goal), due)) => println!("  Goal: {goal}{}", due.map(|d| format!(" (due {d})")).unwrap_or_default()),
                _ => println!("  No goal written. Add one with --goal \"...\""),
            }
        }
        Cmd::Memory { refresh, days, repo, here, limit, json } => {
            if refresh {
                match memory::refresh(&db, chrono::Local::now() - chrono::Duration::days(days.max(1)))? {
                    Some(r) => println!("{r}"),
                    None => println!("The memory is already being brought up to date."),
                }
                return Ok(());
            }
            let repo = the_repo(repo, here);
            let repos: Vec<db::RepoState> = db.repos()?.into_iter().filter(|r| repo.as_deref().is_none_or(|n| r.name.eq_ignore_ascii_case(n))).collect();
            let sessions = db.sessions(repo.as_deref(), None, None, limit)?;
            if json {
                let v = serde_json::json!({
                    "repositories": repos.iter().map(memory::repo_json).collect::<Vec<_>>(),
                    "sessions": sessions.iter().map(|s| memory::session_json(&db, s)).collect::<Vec<_>>(),
                });
                println!("{}", serde_json::to_string_pretty(&v)?);
            } else if repos.is_empty() && sessions.is_empty() {
                println!("Nothing remembered yet. Run: td memory --refresh");
            } else {
                // the full memory of one repository, or one line each when listing them all
                if !repos.is_empty() {
                    println!("REPOSITORIES");
                }
                for r in &repos {
                    if repo.is_some() {
                        print!("{}", memory::repo_text(r));
                    } else {
                        let summary = if r.summary.is_empty() { memory::items(&r.facts).join("; ") } else { r.summary.clone() };
                        println!("  {:<22} {}", r.name, summary);
                    }
                }
                if !sessions.is_empty() {
                    println!("\nSESSIONS");
                }
                for s in &sessions {
                    println!("{}", memory::session_text(&db, s));
                }
            }
        }
        Cmd::Recall { query, repo, here, limit, json } => {
            let hits = db.search(&query.join(" "), the_repo(repo, here).as_deref(), limit)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&hits)?);
            } else if hits.is_empty() {
                println!("Nothing in the memory matches.");
            }
            for h in hits.iter().filter(|_| !json) {
                println!("{:<8} {}  {} · {}", h.kind, h.at.get(..16).unwrap_or("").replace('T', " "), h.repo, h.title);
                if h.kind != "commit" {
                    for line in memory::items(&h.text).iter().take(6) {
                        println!("           {line}");
                    }
                }
            }
        }
        Cmd::Hook { install, uninstall } => {
            let path = hook::settings_path();
            if install {
                hook::install_at(&path, &hook::command()?)?;
                println!("Every new Claude Code session now starts with `td context`. Added to {}; undo with: td hook --uninstall", path.display());
            } else if uninstall {
                match hook::uninstall_at(&path)? {
                    true => println!("Removed the session-start hook from {}.", path.display()),
                    false => println!("The session-start hook was not in {}.", path.display()),
                }
            } else if hook::installed_at(&path) {
                println!("The session-start hook is in place: new Claude Code sessions start with `td context`. Remove it with: td hook --uninstall");
            } else {
                println!("The session-start hook is not in place: agents get the context only when they call the work_context tool. Add it with: td hook --install");
            }
        }
        Cmd::Verify { sessions, no_brief, agent, json } => {
            eprintln!("Checking {sessions} sessions{}; this asks the model several times per session and takes a few minutes.", if no_brief { "" } else { " and the brief" });
            let card = verify::run(&db, sessions, !no_brief, agent)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&card)?);
            } else {
                print!("{card}");
                if let Some(p) = verify::previous() {
                    let share = |part: &serde_json::Value, whole: &serde_json::Value| match (part.as_f64(), whole.as_f64()) {
                        (Some(a), Some(b)) if b > 0.0 => format!("{:.0}%", a * 100.0 / b),
                        _ => "n/a".into(),
                    };
                    println!(
                        "\nThe run before this one ({}): {} from the state, {} from before, search in the first three {}",
                        p["at"].as_str().and_then(|a| a.get(..16)).unwrap_or("").replace('T', " "),
                        share(&p["from_state"], &p["questions"]),
                        share(&p["from_before"], &p["questions"]),
                        share(&p["search_top3"], &p["questions"]),
                    );
                }
            }
        }
        Cmd::Context { repo, all, json } => {
            // run from a session-start hook inside one of td's own model calls: add nothing to that prompt
            if std::env::var_os("TD_INSIDE").is_some() {
                return Ok(());
            }
            // inside a repository the context is that repository's; anywhere else it is all work
            let repo = match (all, repo) {
                (true, _) => None,
                (false, Some(r)) => Some(memory::resolve_repo(&r)),
                (false, None) => std::env::current_dir().ok().and_then(|d| memory::main_tree(&d)).map(|(name, _)| name),
            };
            let c = memory::WorkContext::load(&db, repo.as_deref())?;
            if json {
                println!("{}", serde_json::to_string_pretty(&c.json(&db))?);
            } else {
                print!("{}", c.text(&db));
            }
        }
        Cmd::Recap { now, away } => {
            if away {
                // the memory first, so the note is written from what the agents have done up to now
                if let Some(r) = memory::refresh(&db, focus::last_seen(&db)? - chrono::Duration::hours(1))? {
                    eprintln!("{r}");
                }
                match focus::away_note(&db, focus::last_seen(&db)?, chrono::Local::now())? {
                    Some(text) => println!("{text}"),
                    None => println!("No AI session was active since you were last at the desk."),
                }
            } else if now {
                let (since, until) = focus::latest_block(&db)?;
                println!("{}", focus::make_recap(&db, since, until)?);
            } else {
                match db.latest_recap()? {
                    Some(r) => println!("Away since {}

{}", r.until[..16].replace('T', " "), r.text),
                    None => println!("No return note yet."),
                }
            }
        }
        Cmd::Projects => {
            for p in db.projects()? {
                println!("{:>3} to do {:>3} doing {:>3} done  {}", p.todo, p.doing, p.done, p.name.as_deref().unwrap_or("(none)"));
            }
        }
        Cmd::Activity { limit } => {
            for (l, title, _) in db.activity(limit)? {
                println!("{} {:<7} {}  · #{} {}", l.at[..16].replace('T', " "), l.author, l.text, l.todo_id, title);
            }
        }
        Cmd::Sync { stdin, no_prs } => {
            let report = if stdin {
                let mut s = String::new();
                std::io::stdin().read_to_string(&mut s)?;
                jira::import(&db, &serde_json::from_str::<Vec<db::JiraIssue>>(&s)?)?
            } else {
                jira::sync(&db)?
            };
            println!("{report}");
            if !no_prs {
                match dora::sync_prs(&db) {
                    Ok(pr_rep) => println!("{pr_rep}"),
                    Err(e) => eprintln!("GitHub PR sync skipped: {e:#}"),
                }
            }
            let alerts = dora::evaluate(&db)?;
            if !alerts.is_empty() {
                let high = alerts.iter().filter(|a| a.severity == dora::Severity::High).count();
                println!("DORA alerts: {} active ({high} high). Run `td dora --fix` to review & approve fixes.", alerts.len());
            }
        }
        Cmd::Dora { sync, fix, auto, triage, fresh, dismiss_all, clear_dismissed, no_tag, json } => {
            if clear_dismissed {
                let n = db.dora_clear_dismissed()?;
                println!("Restored {n} dismissed DORA alert(s).");
            }
            if fresh {
                let (since, dismissed) = dora::start_fresh(&db, dismiss_all)?;
                println!("DORA baseline set to {since} (ignoring PRs merged before now).");
                if dismissed > 0 {
                    println!("Dismissed {dismissed} existing alert(s).");
                }
            } else if dismiss_all {
                let alerts = dora::evaluate(&db)?;
                for a in &alerts {
                    db.dora_dismiss(&a.id)?;
                }
                println!("Dismissed {} active DORA alert(s).", alerts.len());
                return Ok(());
            }
            if sync {
                if jira::Config::load().ready() {
                    println!("{}", jira::sync(&db)?);
                }
                match dora::sync_prs(&db) {
                    Ok(r) => println!("{r}"),
                    Err(e) => eprintln!("GitHub PR sync skipped: {e:#}"),
                }
            }
            if triage {
                let decisions = dora::triage_pending(&db)?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&decisions)?);
                } else if decisions.is_empty() {
                    println!("No pending unlinked PRs to triage.");
                } else {
                    for d in &decisions {
                        let act = match d.action {
                            dora::TriageAction::Create => format!(
                                "CREATE in {}{}",
                                d.project.as_deref().unwrap_or("?"),
                                d.parent_epic.as_deref().map(|e| format!(" (parent {e})")).unwrap_or_default()
                            ),
                            dora::TriageAction::Link => {
                                let keys = if d.jira_keys.is_empty() {
                                    d.jira_key.clone().unwrap_or_else(|| "?".into())
                                } else {
                                    d.jira_keys.join(", ")
                                };
                                format!("LINK -> {keys}")
                            }
                            dora::TriageAction::Skip => "SKIP".into(),
                        };
                        println!("[{act}]  {}", d.target);
                        println!("  Why: {}", d.reason);
                        if let Some(s) = &d.summary {
                            println!("  Title: {s}");
                        }
                        if let Some(desc) = &d.description {
                            println!("  Desc:  {desc}");
                        }
                    }
                }
                return Ok(());
            }
            if auto {
                let done = dora::auto_reconcile(&db)?;
                if done.is_empty() {
                    println!("No automatic actions ran (check `td config` for dora_auto / jira_default_project / dora_orgs).");
                } else {
                    for l in &done {
                        println!("  ✓ {l}");
                    }
                }
            }
            let alerts = dora::evaluate(&db)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&alerts)?);
            } else if alerts.is_empty() {
                println!("No DORA alerts. Jira and GitHub PRs look healthy.");
            } else if fix {
                run_interactive_dora_fix(&db, &alerts, !no_tag)?;
            } else {
                for a in &alerts {
                    println!("[{:>4}] {:<20} {}", a.severity.label(), a.metric, a.headline);
                    println!("       {}", a.detail);
                    if let Some(u) = &a.pr_url {
                        println!("       PR: {u}");
                    }
                }
                println!("\nRun `td dora --fix` to approve fixes, or `td dora --fresh` to ignore historical merged PRs.");
            }
        }
        Cmd::Jira { action } => match action {
            JiraCmd::Transitions { key, json } => {
                let key = key.trim().to_uppercase();
                let cfg = jira::Config::load();
                let current = db.resolve(&key).ok().and_then(|t| t.jira_status);
                let ts = jira::transitions(&cfg, &key)?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&serde_json::json!({ "key": key, "current_status": current, "transitions": ts }))?);
                } else {
                    println!("{key} (current: {}):", current.as_deref().unwrap_or("unknown"));
                    for t in &ts {
                        println!("  id={:<4} {:<26} -> {} ({})", t.id, t.name, t.to_name, t.to_category);
                    }
                }
            }
            JiraCmd::Fix { key, pr, stage, transition, tag_pr, comment, yes } => {
                let stage = stage.as_deref().map(jira::Stage::parse).transpose()?;
                let plan = dora::plan_direct_fix(&db, &key, pr.as_deref(), stage, transition.as_deref(), tag_pr, comment.as_deref())?;
                if plan.steps.is_empty() {
                    println!("Nothing to apply for {key}.");
                    for n in &plan.notes {
                        println!("  Note: {n}");
                    }
                    return Ok(());
                }
                println!("Proposed actions for {}:", plan.jira_key.as_deref().unwrap_or(&key));
                for (i, s) in plan.steps.iter().enumerate() {
                    println!("  {}. {}", i + 1, s.describe());
                }
                for n in &plan.notes {
                    println!("  Note: {n}");
                }
                if yes || prompt_yes("Apply these changes? [y/N] ")? {
                    for line in dora::apply_fix(&db, &plan)? {
                        println!("  ✓ {line}");
                    }
                } else {
                    println!("Cancelled; nothing was changed.");
                }
            }
        },
        Cmd::Pr { action } => match action.unwrap_or(PrCmd::List { state: None, repo: None, json: false }) {
            PrCmd::List { state, repo, json } => {
                let prs = db.prs(state.as_deref(), repo.as_deref(), 40)?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&prs)?);
                } else if prs.is_empty() {
                    println!("No tracked PRs yet. Run `td sync`.");
                } else {
                    for p in &prs {
                        let st = if p.state == "OPEN" && p.is_draft { "DRAFT" } else { p.state.as_str() };
                        let jira = p.jira_keys_label().unwrap_or_else(|| "UNLINKED".into());
                        let review = p.review_decision.as_deref().unwrap_or(if p.review_count > 0 { "REVIEWED" } else { "-" });
                        println!(
                            "[{:<6}] {:<10} {}#{}  +{} -{}  [{}]  {}",
                            st, jira, p.repo, p.number, p.additions, p.deletions, review, p.title
                        );
                    }
                }
            }
            PrCmd::Link { pr, jira_key, tag_pr, remote_link } => {
                let p = db.resolve_pr(&pr)?;
                let key = jira_key.trim().to_uppercase();
                db.link_pr_jira(&p.url, Some(&key))?;
                println!("Linked {}#{} -> {key} in td", p.repo, p.number);
                if tag_pr && !p.title.to_uppercase().contains(&key) {
                    let new_title = format!("[{key}] {}", p.title);
                    dora::tag_github_pr(&p.repo_full, p.number, &new_title)?;
                    db.update_pr_title(&p.url, &new_title, Some(&key))?;
                    println!("Retitled GitHub PR -> \"{new_title}\"");
                }
                if remote_link {
                    let cfg = jira::Config::load();
                    jira::add_remote_link(&cfg, &key, &p.url, &format!("PR #{}: {}", p.number, p.title))?;
                    println!("Attached PR web link on Jira {key}");
                }
            }
        },
        Cmd::Report { standup, week, days, sync, copy, raw, model, lang, history, json } => {
            let kind = if standup && !week {
                report::ReportKind::Standup
            } else {
                report::ReportKind::Week
            };
            if history {
                let filter = if standup {
                    Some("standup")
                } else if week {
                    Some("week")
                } else {
                    None
                };
                let rows = db.reports(filter, 10)?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&rows)?);
                } else if rows.is_empty() {
                    println!("No saved reports yet. Run `td report --standup` or `td report --week`.");
                } else {
                    for r in rows {
                        let start_d = r.period_start.get(..10).unwrap_or(&r.period_start);
                        let end_d = r.period_end.get(..10).unwrap_or(&r.period_end);
                        let first_line = r.text.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
                        println!("#{:<3} [{}] {}..{} ({}) — {}", r.id, r.kind, start_d, end_d, r.model, first_line);
                    }
                }
                return Ok(());
            }
            if sync {
                let _ = jira::sync(&db);
                let _ = dora::sync_prs(&db);
            }
            let out = report::generate(
                &db,
                &report::ReportOptions { kind: Some(kind), days, model, lang, raw, save: true },
            )?;
            if json {
                println!("{}", serde_json::to_string_pretty(&out)?);
            } else {
                println!("{}", out.text);
                if copy {
                    report::copy_to_clipboard(&out.text)?;
                    eprintln!("\n(Copied {} report to clipboard)", out.kind.as_str());
                }
            }
        }
        Cmd::Init { board, dry_run } => init::run(&db, board.as_deref(), dry_run)?,
        Cmd::Update { .. } => unreachable!(),
        Cmd::Config { action } => match action {
            Some(ConfigCmd::Set { key, value }) => {
                jira::Config::set(&key, &value)?;
                println!("Saved {key}");
            }
            None => {
                let c = jira::Config::load();
                let shown = |v: &Option<String>| v.clone().unwrap_or_else(|| "(not set)".into());
                println!("data dir              {}", db::data_dir().display());
                println!("jira_base_url         {}", shown(&c.jira_base_url));
                println!("jira_email            {}", shown(&c.jira_email));
                println!("jira_api_token        {}", if c.jira_api_token.is_some() { "(set)" } else { "(not set)" });
                println!("jira_jql              {}", c.jira_jql.as_deref().unwrap_or(jira::DEFAULT_JQL));
                println!("jira_default_project  {}", shown(&c.jira_default_project));
                println!("jira_default_epic     {}", shown(&c.jira_default_epic));
                println!("jira_create_fields    {}", c.jira_create_fields.as_ref().map(|v| v.to_string()).unwrap_or_else(|| "(not set)".into()));
                println!("repo_roots            {}", c.repo_roots.as_deref().unwrap_or("(not set: only repositories where an AI session ran are remembered)"));
                println!("memory_skip           {}", c.memory_skip.as_deref().unwrap_or("(not set: sessions in every folder are read)"));
                println!("dora_since            {}", shown(&c.dora_since));
                println!("dora_orgs             {}", c.dora_orgs.as_deref().unwrap_or("(all GitHub orgs)"));
                println!("dora_auto             {}", c.dora_auto_enabled());
                println!("dora_auto_trigger     {}", c.dora_auto_trigger.as_deref().unwrap_or("pr"));
                println!("dora_triage_lang      {}", c.dora_triage_lang.as_deref().unwrap_or("en"));
                println!("dora_triage_link_done {}", c.dora_triage_link_done_enabled());
                println!("report_model          {}", c.report_model.as_deref().unwrap_or("sonnet"));
                println!("auto_update           {}", c.auto_update_enabled());
                if c.dora_stale_wip_hours.is_some()
                    || c.dora_pr_review_hours.is_some()
                    || c.dora_max_wip.is_some()
                    || c.dora_max_pr_lines.is_some()
                {
                    println!(
                        "dora_thresholds       stale_wip={}h review={}h max_wip={} max_pr_lines={}",
                        c.dora_stale_wip_hours.unwrap_or(48),
                        c.dora_pr_review_hours.unwrap_or(24),
                        c.dora_max_wip.unwrap_or(2),
                        c.dora_max_pr_lines.unwrap_or(500),
                    );
                }
            }
        },
        Cmd::Mcp => unreachable!(),
    }
    Ok(())
}

/// The repository a command is about: one named or given as a path, or the current folder's.
fn the_repo(repo: Option<String>, here: bool) -> Option<String> {
    match repo {
        Some(r) => Some(memory::resolve_repo(&r)),
        None if here => Some(memory::resolve_repo(".")),
        None => None,
    }
}

fn prompt_line(prompt: &str) -> Result<String> {
    print!("{prompt}");
    std::io::stdout().flush()?;
    let mut s = String::new();
    std::io::stdin().read_line(&mut s)?;
    Ok(s.trim().to_string())
}

fn prompt_yes(prompt: &str) -> Result<bool> {
    let ans = prompt_line(prompt)?.to_lowercase();
    Ok(matches!(ans.as_str(), "y" | "yes"))
}

fn run_interactive_dora_fix(db: &Db, alerts: &[dora::Alert], default_tag_pr: bool) -> Result<()> {
    let open_jira = db.list(View::Jira, None)?;
    let fixable: Vec<&dora::Alert> = alerts.iter().filter(|a| a.fixable).collect();
    if fixable.is_empty() {
        println!("No auto-fixable alerts right now.");
        return Ok(());
    }
    println!("Found {} fixable DORA alert(s). Nothing changes until you approve each item.\n", fixable.len());
    let cfg = jira::Config::load();
    for (idx, alert) in fixable.iter().enumerate() {
        println!("━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━");
        println!("[{}/{}] [{} · {}] {}", idx + 1, fixable.len(), alert.severity.label(), alert.metric, alert.headline);
        println!("  {}", alert.detail);
        if let Some(u) = &alert.pr_url {
            println!("  PR: {u}");
        }
        let mut chosen_key = alert.jira_key.clone().or_else(|| alert.suggested_jira_key.clone());
        let mut tag_pr = default_tag_pr;

        loop {
            let plan = dora::plan_fix(db, alert, chosen_key.as_deref(), tag_pr)?;
            if plan.steps.is_empty() {
                println!("\n  No steps ready yet.");
            } else {
                println!("\n  Proposed actions:");
                for (i, st) in plan.steps.iter().enumerate() {
                    println!("    {}. {}", i + 1, st.describe());
                }
            }
            for n in &plan.notes {
                println!("  Note: {n}");
            }
            let menu = if alert.kind == dora::AlertKind::UnlinkedPr {
                "\n  [y] approve  [k] choose Jira key  [c] create Jira ticket  [t] toggle PR title tag  [d] dismiss  [s] skip  [q] quit: "
            } else {
                "\n  [y] approve  [m] pick Jira transition  [d] dismiss  [s] skip  [q] quit: "
            };
            match prompt_line(menu)?.to_lowercase().as_str() {
                "y" | "yes" => {
                    if plan.steps.is_empty() {
                        println!("  Nothing to apply — press [k] to pick a Jira key or [c] to create one.");
                        continue;
                    }
                    match dora::apply_fix(db, &plan) {
                        Ok(done) => {
                            for l in done {
                                println!("  ✓ {l}");
                            }
                        }
                        Err(e) => println!("  ✗ Fix failed: {e:#}"),
                    }
                    break;
                }
                "k" if alert.kind == dora::AlertKind::UnlinkedPr => {
                    if !open_jira.is_empty() {
                        println!("  Open Jira issues:");
                        for t in open_jira.iter().take(12) {
                            println!("    {:<12} [{}] {}", t.jira_key.as_deref().unwrap_or(""), t.jira_status.as_deref().unwrap_or(""), t.title);
                        }
                    }
                    let k = prompt_line("  Enter Jira key (e.g. PROJ-123): ")?;
                    if !k.is_empty() {
                        chosen_key = Some(k.to_uppercase());
                    }
                }
                "t" if alert.kind == dora::AlertKind::UnlinkedPr => {
                    tag_pr = !tag_pr;
                    println!("  GitHub PR title tagging is now {}", if tag_pr { "ON" } else { "OFF" });
                }
                "c" if alert.kind == dora::AlertKind::UnlinkedPr => {
                    let Some(url) = &alert.pr_url else { break };
                    let pr = db.resolve_pr(url)?;
                    let default_proj = cfg.jira_default_project.as_deref().unwrap_or("");
                    let proj_prompt = if default_proj.is_empty() {
                        "  Jira project key (e.g. PROJ): ".to_string()
                    } else {
                        format!("  Jira project key [{default_proj}]: ")
                    };
                    let proj = prompt_line(&proj_prompt)?;
                    let proj = if proj.is_empty() { default_proj.to_string() } else { proj.to_uppercase() };
                    if proj.is_empty() {
                        println!("  Project key is required (or set one with `td init`).");
                        continue;
                    }
                    let summary = prompt_line(&format!("  Summary [{}]: ", pr.title))?;
                    let itype = prompt_line("  Issue type [Task]: ")?;
                    let itype = if itype.is_empty() { None } else { Some(itype) };
                    if prompt_yes(&format!("  Create Jira issue in {proj} and link {}#{}? [y/N] ", pr.repo, pr.number))? {
                        let draft = dora::TicketDraft {
                            project: &proj,
                            summary: (!summary.is_empty()).then_some(summary.as_str()),
                            description: None,
                            issue_type: itype.as_deref(),
                            parent_epic: None,
                        };
                        match dora::create_ticket_for_pr(db, &pr, &draft, tag_pr) {
                            Ok((key, done)) => {
                                println!("  ✓ Created {key}");
                                for l in done {
                                    println!("  ✓ {l}");
                                }
                            }
                            Err(e) => println!("  ✗ Create failed: {e:#}"),
                        }
                        break;
                    }
                }
                "m" if !plan.available_transitions.is_empty() => {
                    println!("  Available Jira transitions:");
                    for t in &plan.available_transitions {
                        println!("    id={:<4} {:<24} -> {} ({})", t.id, t.name, t.to_name, t.to_category);
                    }
                    let tid = prompt_line("  Transition id or name: ")?;
                    if !tid.is_empty()
                        && let Some(key) = &plan.jira_key
                    {
                        match dora::plan_direct_fix(db, key, alert.pr_url.as_deref(), None, Some(&tid), tag_pr, None) {
                            Ok(custom) => {
                                for (i, st) in custom.steps.iter().enumerate() {
                                    println!("    {}. {}", i + 1, st.describe());
                                }
                                if prompt_yes("  Apply this custom transition? [y/N] ")? {
                                    for l in dora::apply_fix(db, &custom)? {
                                        println!("  ✓ {l}");
                                    }
                                    break;
                                }
                            }
                            Err(e) => println!("  ✗ {e:#}"),
                        }
                    }
                }
                "d" | "dismiss" => {
                    db.dora_dismiss(&alert.id)?;
                    println!("  Dismissed this alert.");
                    break;
                }
                "q" | "quit" => return Ok(()),
                _ => break,
            }
        }
        println!();
    }
    Ok(())
}
