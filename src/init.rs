//! Interactive setup wizard (`td init`) so anyone can configure Jira, board auto-discovery,
//! GitHub DORA tracking, and AI session integrations in one guided pass.

use crate::db::Db;
use crate::{dora, focus, hook, jira};
use anyhow::Result;
use serde_json::Value;
use std::io::Write;
use std::process::Command;

fn ask(prompt: &str) -> Result<String> {
    print!("{prompt}");
    std::io::stdout().flush()?;
    let mut buf = String::new();
    std::io::stdin().read_line(&mut buf)?;
    Ok(buf.trim().to_string())
}

fn ask_default(label: &str, current: Option<&str>) -> Result<String> {
    let prompt = match current.filter(|s| !s.is_empty()) {
        Some(c) => format!("  {label} [{c}]: "),
        None => format!("  {label}: "),
    };
    let ans = ask(&prompt)?;
    if ans.is_empty() {
        Ok(current.unwrap_or("").to_string())
    } else {
        Ok(ans)
    }
}

fn ask_yes(label: &str, default_yes: bool) -> Result<bool> {
    let hint = if default_yes { "Y/n" } else { "y/N" };
    let ans = ask(&format!("  {label} [{hint}]: "))?.to_lowercase();
    if ans.is_empty() {
        return Ok(default_yes);
    }
    Ok(matches!(ans.as_str(), "y" | "yes" | "s" | "si" | "sí"))
}

/// Inspect a Jira board and print what was discovered (also used by `td init --board <url> --dry-run`).
pub fn preview_board(board_ref: &str) -> Result<jira::BoardDiscovery> {
    let cfg = jira::Config::load();
    let d = jira::discover_board(&cfg, board_ref)?;
    println!("  Board:        {} (id={})", d.board_name, d.board_id);
    if let Some(jql) = &d.filter_jql {
        println!("  Filter JQL:   {jql}");
    }
    if let Some(p) = &d.project_key {
        println!("  Project:      {p}");
    }
    if let Some(t) = &d.issue_type {
        println!("  Issue type:   {t}");
    }
    if !d.labels.is_empty() {
        println!("  Board labels: {}", d.labels.join(", "));
    }
    if !d.create_fields.is_empty() {
        println!("  Extra fields: {}", Value::Object(d.create_fields.clone()));
    }
    if !d.open_epics.is_empty() {
        println!("  Open epics:");
        for (i, (k, s)) in d.open_epics.iter().take(8).enumerate() {
            println!("    {}. {k} — {s}", i + 1);
        }
    }
    Ok(d)
}

pub fn run(db: &Db, board_arg: Option<&str>, dry_run: bool) -> Result<()> {
    if dry_run {
        let Some(b) = board_arg else {
            anyhow::bail!("--dry-run requires --board <BOARD_URL_OR_ID>");
        };
        println!("Discovering Jira board configuration (read-only)...");
        let _ = preview_board(b)?;
        return Ok(());
    }

    println!("td setup wizard — press Enter to keep any existing [default] value.\n");
    let mut cfg = jira::Config::load();

    // ── 1. Jira Cloud ────────────────────────────────────────────────────────
    println!("1/4  Jira Cloud (optional — leave URL blank to skip)");
    let base = ask_default("Jira site URL (e.g. https://acme.atlassian.net)", cfg.jira_base_url.as_deref())?;
    if !base.is_empty() {
        let email = ask_default("Jira email", cfg.jira_email.as_deref())?;
        let token_prompt = if cfg.jira_api_token.is_some() {
            "  Jira API token [(already set — Enter to keep, or paste new)]: "
        } else {
            "  Jira API token (from id.atlassian.com/manage-profile/security/api-tokens): "
        };
        let token_in = ask(token_prompt)?;
        jira::Config::set("jira_base_url", &base)?;
        if !email.is_empty() {
            jira::Config::set("jira_email", &email)?;
        }
        if !token_in.is_empty() {
            jira::Config::set("jira_api_token", &token_in)?;
        }
        cfg = jira::Config::load();
        if cfg.ready() {
            match jira::verify_auth(&cfg) {
                Ok((name, _)) => println!("  ✓ Connected to Jira as {name}\n"),
                Err(e) => println!("  ✗ Could not verify Jira credentials: {e:#}\n"),
            }

            // ── 2. Jira Board auto-discovery ─────────────────────────────────
            println!("2/4  Jira Board auto-discovery (auto-detects project, labels, required fields & epics)");
            let board_in = match board_arg {
                Some(b) => b.to_string(),
                None => ask("  Paste your Jira board URL or board ID (Enter to skip): ")?,
            };
            if !board_in.is_empty() {
                match preview_board(&board_in) {
                    Ok(d) => {
                        if ask_yes("Save these board settings for Jira ticket creation?", true)? {
                            if let Some(p) = &d.project_key {
                                jira::Config::set("jira_default_project", p)?;
                            }
                            if !d.create_fields.is_empty() {
                                jira::Config::set("jira_create_fields", &Value::Object(d.create_fields.clone()).to_string())?;
                            }
                            if !d.open_epics.is_empty() {
                                let pick = ask("  Default parent Epic number or key (Enter to skip): ")?;
                                if !pick.is_empty() {
                                    let chosen = pick
                                        .parse::<usize>()
                                        .ok()
                                        .and_then(|n| n.checked_sub(1))
                                        .and_then(|i| d.open_epics.get(i))
                                        .map(|(k, _)| k.clone())
                                        .unwrap_or_else(|| pick.to_uppercase());
                                    jira::Config::set("jira_default_epic", &chosen)?;
                                    println!("  ✓ Default parent Epic set to {chosen}");
                                }
                            }
                            println!("  ✓ Saved board settings\n");
                        }
                    }
                    Err(e) => println!("  ✗ Board discovery failed: {e:#}\n"),
                }
            } else {
                let proj = ask_default("Default Jira project key (optional, e.g. PROJ)", cfg.jira_default_project.as_deref())?;
                if !proj.is_empty() {
                    jira::Config::set("jira_default_project", &proj)?;
                }
                println!();
            }
        }
    } else {
        println!("  Skipped Jira.\n");
    }

    // ── 3. GitHub & DORA ─────────────────────────────────────────────────────
    println!("3/4  GitHub PRs & DORA hygiene");
    let gh_ok = Command::new("gh").args(["auth", "status"]).output().is_ok_and(|o| o.status.success());
    if gh_ok {
        println!("  ✓ GitHub CLI (`gh`) is authenticated");
    } else {
        println!("  ! GitHub CLI (`gh`) not authenticated yet (run `gh auth login` to enable PR sync)");
    }
    let orgs = ask_default("Work GitHub org(s), comma-separated (keeps side projects out of Jira)", cfg.dora_orgs.as_deref())?;
    if !orgs.is_empty() {
        jira::Config::set("dora_orgs", &orgs)?;
    }
    if cfg.dora_since.is_none() && ask_yes("Start fresh from now (ignore older already-merged PRs)?", true)? {
        let (since, _) = dora::start_fresh(db, false)?;
        println!("  ✓ DORA baseline set to {since}");
    }
    let auto_mode = ask_yes("Enable automatic Jira sync + AI triage (otherwise approve-to-fix only)?", cfg.dora_auto_enabled())?;
    jira::Config::set("dora_auto", if auto_mode { "true" } else { "false" })?;
    if auto_mode {
        let trig = ask_default("Auto-create trigger (pr | pushed_branch | worktree)", Some(cfg.dora_auto_trigger.as_deref().unwrap_or("pushed_branch")))?;
        if !trig.is_empty() {
            jira::Config::set("dora_auto_trigger", &trig)?;
        }
        let lang = ask_default("Language for AI-triaged Jira tickets (en | es | ...)", Some(cfg.dora_triage_lang.as_deref().unwrap_or("en")))?;
        if !lang.is_empty() {
            jira::Config::set("dora_triage_lang", &lang)?;
        }
    }
    println!();

    // ── 4. Local repos & AI integrations ─────────────────────────────────────
    println!("4/4  Local repositories & AI integrations");
    let roots = ask_default("Folder(s) containing your git repos", Some(cfg.repo_roots.as_deref().unwrap_or("~/Documents/projects")))?;
    if !roots.is_empty() {
        jira::Config::set("repo_roots", &roots)?;
    }
    let hook_path = hook::settings_path();
    if !hook::installed_at(&hook_path) && ask_yes("Install Claude Code session-start hook (`td context` on startup)?", true)? {
        hook::install_at(&hook_path, &hook::command()?)?;
        println!("  ✓ Installed Claude Code hook");
    }
    let has_claude = Command::new("claude").arg("--version").output().is_ok_and(|o| o.status.success());
    if has_claude && ask_yes("Register `td` as a user-wide MCP server in Claude Code?", true)? {
        let out = Command::new("claude").args(["mcp", "add", "td", "--scope", "user", "--", "td", "mcp"]).output();
        match out {
            Ok(o) if o.status.success() => println!("  ✓ Registered `td` MCP server in Claude Code"),
            Ok(o) => println!("  ! Could not register MCP automatically: {}", String::from_utf8_lossy(&o.stderr).trim()),
            Err(e) => println!("  ! Could not run `claude mcp add`: {e}"),
        }
    }
    if !focus::running() && ask_yes("Install background watcher (`td watch` at login)?", true)? {
        match focus::install() {
            Ok(msg) => println!("  ✓ {msg}"),
            Err(e) => println!("  ! Could not install background watcher: {e:#}"),
        }
    }

    // Initial sync
    cfg = jira::Config::load();
    if cfg.ready() {
        println!("\nRunning initial sync...");
        match jira::sync(db) {
            Ok(r) => println!("  {r}"),
            Err(e) => println!("  Jira sync skipped: {e:#}"),
        }
    }
    if gh_ok {
        match dora::sync_prs(db) {
            Ok(r) => println!("  {r}"),
            Err(e) => println!("  PR sync skipped: {e:#}"),
        }
    }

    println!("\nAll set! Run `td` to open the terminal UI (press 4 for Jira + DORA).");
    Ok(())
}
