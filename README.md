# autotd (`td`)

One record of the work, shared by a person and their AI agents. The agents write the task list and pick up where the last session stopped; the person reviews it in plain words. `td` remembers by itself from your AI sessions (Claude Code, T3 Code, Antigravity) and git repositories, keeps GitHub PRs correlated with Jira for DORA hygiene, and writes the daily brief.

- **Terminal view** (`td`): read-first screen with Brief, Today, Open, Jira (+ DORA alerts & PRs), Projects, Activity, Memory, and Done. Refreshes live every two seconds. Press `?` for keys.
- **MCP server** (`td mcp`): tools for AI agents (`work_context`, `memory_search`, `todo_review`, `todo_list`, `todo_get`, `todo_add`, `todo_update`, `todo_log`, `todo_activity`, `project_list`, `project_set`, `brief_write`, `brief_get`, `todo_delete`, `jira_sync`, `dora_alerts`, `jira_fix_preview`, `jira_fix_apply`).
- **Commands**: `td init`, `td add`, `td ls [open|today|backlog|jira|done|all]`, `td show`, `td start|done|reopen`, `td today|unplan`, `td log`, `td review`, `td projects`, `td activity`, `td sync`, `td dora`, `td jira transitions|fix`, `td pr ls|link`, `td context`, `td memory`, `td recall`, `td watch`. Most accept an id or a Jira key.
- **Jira & DORA**: read-only by default, with interactive approve-to-fix (`td dora --fix`, `f` in the Jira tab) or opt-in automatic AI triage + multi-step workflow transitions (`dora_auto`).

## Model

A todo has a status (`todo`, `doing`, `done`), an optional project, optional notes, and a timeline. The timeline holds progress notes plus automatic events (created, status changes, planning), each with its author (`me`, `claude`, `jira`). "Planned for today" is a date: anything planned earlier and not finished shows as carried over.

## Memory

td builds its memory without being asked, from two places.

**AI sessions.** For every Claude Code, Antigravity and T3 Code session it keeps a state: what the session set out to do, what it finished, what was decided and why, what was found along the way (a measurement, the cause of a problem, where something lives in the code), and what is still open, linked to the repository, the branch and, when it is clear, the task. The state is brought up to date from the part of the transcript not read yet, so a long session is never reread from the start; a long backlog is read in parts, oldest first. Thinking, tool output, subagents and injected reminders are left out; what was asked, what was answered, the files edited, commits and task-list changes are kept.

**Git repositories.** For every repository where a session ran, and every repository under `repo_roots`, it keeps your own commits (on any branch, so they stay findable after the branch is gone), what git shows now (branches with commits that have not reached the default branch, edits not committed in any working tree), and a short written state: what the repository is for, what shipped, what is in flight, what is open. A linked working tree counts as its main repository.

Sessions in every folder are read. To leave some out of both the memory and the brief, name their folders or repository names: `td config set memory_skip "~/Documents/private,diary"`. The next refresh also removes what was already remembered of them: their session states, and the repository's own memory and commits.

On macOS the background watcher needs your permission to read repositories under protected folders such as Documents, and macOS asks again after every reinstall of td ("td would like to access files in your Documents folder"). Until you allow it the watcher leaves repositories out (session states are still written), tries again every ten minutes, and says so in `watch.log`, at the top of the Brief tab and in `td focus`. Commands you run in a terminal are not affected.

td's own model calls load none of your Claude Code settings, so your plugins and hooks do not run inside them; if a setup needs those settings to reach the model, the call is made once more with them.

Reading sessions and git involves no model. Writing a state runs `claude -p --model haiku` with no tools, once per session or repository that has news. The watcher does it when a work block ends, every 50 minutes of continuous work, before the first brief of a day, and every 10 minutes while you are away and a session is still working.

When you come back after ten minutes or more and agents worked meanwhile, the Brief tab opens with **While you were away**: what they did, what waits for you (a question, an approval, a decision they left to you), and the next step. `td recap --away` writes it on demand.

    td memory                  # repositories and the latest session states
    td memory --here           # only the repository of the current folder
    td memory --refresh        # read new activity now (--days 7 to go further back)
    td recall rounding discount   # search states, repository memory and commits

In the terminal view the Memory tab shows the same, with `R` to read new activity now and `/` to search.

## Picking work up: `td context`

    td context                 # inside a repository: where that repository stands
    td context --all           # across all work

It prints today's focus, what is remembered about the repository, the last session states in it, the open tasks of its project with the project's goal, recent commits, and the note from when you last stepped away. Agents get the same through the `work_context` tool, and the server's instructions tell them to call it first.

To give every new Claude Code session this context without relying on the agent to ask:

    td hook --install      # adds a session-start hook to ~/.claude/settings.json
    td hook                # is it in place?
    td hook --uninstall

The hook runs `td context` when a session starts, resumes, is cleared or is compacted, and Claude Code adds what it prints to the session's context. Everything else in the settings file is kept as it is, and the file as it was is saved once next to it as `settings.json.before-td`. The command only reads the database, so it is quick; inside td's own model calls it prints nothing.

## Goals

    td project "Search v2" --goal "Cut p95 query latency in half" --due 2026-12-15 --north-star

    td project "Search v2" --repo ~/Documents/projects/search-service

A project can carry the outcome it is for and a date, and repositories can be linked to it. td guesses the link from the sessions when it is clear; `--repo` settles it, and a link once set is kept. The brief ties the day's focus to it, `work_context` returns it with the project's tasks, and the Projects tab shows it.

## Verifying it: `td verify`

The readers and the storage are covered by `cargo test`. Whether the written memory is any good is measured on your own sessions:

    td verify              # the 8 most recent sessions and a brief
    td verify -n 20 --no-brief
    td verify -n 0         # only the brief

- **Resume questions.** Questions someone picking the work up would ask are written from a session's transcript, then answered twice: from the session state alone, and from what the brief saw of a session before states existed (requests cut to 300 characters and the last reply). The share answered correctly is the score, and the second number is the baseline.
- **Backed by the transcript.** Every item a state lists as done is checked against the transcript.
- **Search.** Each resume question is put to the memory search; the session it came from should come back.
- **Repository memory.** What is written about each recently active repository is checked against git both ways: every shipped item needs a commit and every in-flight item needs an unmerged branch, uncommitted edits or a session that left it open; and every commit of the last week should be accounted for.
- **A new agent** (`td verify --agent`). A fresh agent is started in the session's folder with td's tools and nothing else, told only that earlier work is kept in td, and asked the same questions. The score covers the whole agent side at once: tool descriptions, search and states. It also measures the session start: in each recently active repository a fresh agent is asked only where the work stands, and the check is whether it calls `work_context` first, whether what it says is backed by the memory, and whether the next step it names is one the memory lists as open.
- **Brief.** A brief is written from the current material, then checked for its format and for claims the material does not back. A claim that something shipped counts as backed only by a commit or a merge.

Every miss is listed in words, so a low score can be read, not only counted. A question the state cannot answer is counted apart from one it answers wrongly: a gap costs a lookup, a wrong answer misleads. The questions written for a session are kept in `verify-questions.json` and asked again in later runs, so two runs are compared on the same questions. Each run is appended to `verify.jsonl` in the data folder and the next run shows the one before it. The questions are written and marked by a model (Sonnet) on a small sample, and the marker does not know which answers came from which notes; the numbers show direction and catch regressions, they are not exact.

## Install & Quick Start

    cargo install --path .
    td init                                     # guided setup: Jira, board auto-discovery, GitHub DORA, hooks
    claude mcp add td --scope user -- td mcp

`td init` walks through Jira credentials, can inspect your Jira board URL (automatically detecting the project key, board filter labels, default issue type, required custom fields, and open epics), scopes GitHub DORA alerts to your work org(s), and sets up the Claude Code hook and background watcher.

## Jira & DORA

Manual configuration (if you prefer not to use `td init`):

    td config set jira_base_url https://<site>.atlassian.net
    td config set jira_email <you@company>
    td config set jira_api_token <token from id.atlassian.com/manage-profile/security/api-tokens>
    td sync

With a token set, the watcher (`td watch`) refreshes Jira and GitHub PRs every 20 minutes while you are working; `td sync` and `r` in the terminal view refresh on demand. If Jira answers with no issues at all while some are open here, the sync reports an error instead of "0 updated".

The default query is `assignee = currentUser() AND statusCategory != Done`; change it with `td config set jira_jql "<jql>"`. Environment variables `JIRA_BASE_URL`, `JIRA_EMAIL`, `JIRA_API_TOKEN`, `JIRA_JQL` override the file. Without a token, issues can be imported as JSON: `td sync --stdin`, or the `jira_sync` tool with `issues`.

### DORA alerts, approve-to-fix & AI triage

`td sync` (and `td watch`) pulls your open and recently merged GitHub PRs via `gh` and checks for Jira/DORA drift: unlinked PRs, merged PRs whose Jira issue is still open, open PRs whose Jira issue is still `To Do`, stale `In Progress` issues, WIP overload, PRs waiting for review or merge, and oversized PRs.

    td dora                        # list active DORA & Jira hygiene alerts
    td dora --fix                  # interactive approve-to-fix walkthrough
    td dora --triage               # dry-run AI triage (create / link / skip) without writing
    td dora --fresh                # start fresh from now (ignore older merged PRs)
    td jira transitions PROJ-123   # inspect live Jira transitions for an issue
    td jira fix PROJ-123 --pr #42 --stage review --tag-pr
    td pr ls                       # list tracked GitHub PRs and their Jira links

In the TUI's **Jira** tab, alerts appear above your issues: press `f` to preview live Jira transitions and approve the fix with `y`, `L` to pick another Jira key, or `d` to dismiss.

Opt-in automation (off by default — requires both `dora_orgs` and `jira_default_project` so personal side projects never touch Jira):

    td config set dora_orgs my-company
    td config set dora_auto true                 # AI triage (create / link / skip) + multi-step Jira transitions
    td config set dora_auto_trigger pushed_branch # pr | pushed_branch | worktree
    td config set dora_triage_lang en            # language for generated Jira titles & descriptions (en, es, ...)

## Data

SQLite at the platform data directory (`~/Library/Application Support/td/td.db` on macOS). Set `TD_HOME` to use another folder.

## Background watcher and return notes (macOS)

    td watch --install     # run in the background from login on
    td watch --status      # check watcher status
    td recap               # the latest "where you left off" note
    td watch --uninstall

The watcher reads keyboard/mouse idle time to detect work blocks, syncs Jira and GitHub PRs every 20 minutes (running DORA alerts and opt-in auto-triage), refreshes AI session memory, writes the morning brief, and writes a short "where you left off" / "while you were away" note when you step away and come back.

## Brief history

Every brief is kept. In the Brief tab, `[` and `]` move between days, `H` lists every brief written (enter opens one), and `v` steps through earlier versions of the day's brief: when a brief is rewritten, the text it replaces is saved. From the command line: `td brief --list` and `td brief <day> --version 1`.

## A fresh brief every day

td writes the brief by itself, signed `auto`, from the previous brief, the project goals, the task list and its log, the return notes, the memory (session states, repository memory, your commits and what git shows now) and the raw requests of the sessions since the previous brief. Repositories where a session ran are read without any setup; set `repo_roots` (`td config set repo_roots ~/Documents/projects`) to include repositories you work in by hand.

The brief has five sections. **Focus** comes first: the one thing to move today and why, tied to a project goal when there is one. **Since yesterday** has one line per project or thread, and says "shipped" only for work that is committed or merged. **In flight** lists work started and not finished, each line ending with its next step. **Today** is the plan in order. **Needs you** lists decisions only you can make and things stalled for days; it is left out when there are none. A draft over 250 words is tightened once before it is kept, so the brief fits one screen. `td brief --sources` prints the material without writing anything. It runs `claude -p --model sonnet` with no tools. Three things start it: the watcher at the first activity of a new day (after 05:00), opening td on a day with no brief, and `R` in the Brief tab or `td brief --refresh` on demand. The first two never replace a brief that exists; `R` does, and the replaced text stays as an earlier version. A Claude Code session can still write a better one with `brief_write`.
