# autotd (`td`)

**Work memory and Jira/DORA autopilot for engineers who build with AI agents.**

When you ship fast across Claude Code, T3 Code, and multiple repositories, two things break immediately:

1. **Context vanishes between sessions.** Every fresh AI session starts cold and forgets what you decided, tried, or left half-finished an hour ago.
2. **Jira falls behind GitHub.** PRs merge while Jira tickets stay stale or unlinked — distorting DORA Cycle Time and making real engineering work look invisible.

`autotd` fixes both with one local-first CLI, terminal UI, and MCP server.

---

## Why engineers use it

- **Automatic memory across agents and repos** — Silently digests your Claude Code, T3 Code, and Antigravity sessions alongside your git commits, unmerged branches, and working trees. Every new session starts with fresh context automatically, and past decisions stay searchable from the terminal or MCP.
- **Jira & DORA hygiene without living in Jira** — Tracks your open and merged GitHub PRs, correlates them to Jira issues, and flags real DORA drift: unlinked PRs, merged PRs whose ticket is still open, stale `In Progress` WIP, and PRs waiting on review.
- **Approve-to-fix or full autopilot** — Start safe with one-keystroke previews built from live Jira workflow transitions (supporting multi-step boards and never skipping `In Progress` before `Done`). When ready, turn on opt-in AI triage to link PRs and Jira tickets many-to-many (grouping related PRs across repos under one ticket, or linking one PR to multiple tickets), create clean tickets for genuinely new work, and skip noise like Dependabot bumps.
- **Side-project safe** — Scoped to your work GitHub organization(s) so personal repos and local scratch branches never leak into company Jira.
- **Team & product impact reports (`td report`)** — Generates copy-paste-ready daily standups and weekly impact digests grouped by delivered outcomes (not raw commits), backed by real merged PRs, Jira deliverables, and DORA flow metrics.
- **Daily brief & return notes** — Generates a concise, one-screen morning brief and "while you were away" summaries from real git and session activity — grounded in commits, not guesses.
- **Local-first** — Single SQLite database on your machine. No SaaS account, no cloud sync required.

---

## Quick start

Prebuilt binaries for **macOS, Linux, and Windows** (no Rust or extra database libraries needed — SQLite is bundled):

**macOS & Linux**
```bash
curl -fsSL https://raw.githubusercontent.com/Benjacho/autotd/main/install.sh | sh
td init
```

**Windows (PowerShell)**
```powershell
irm https://raw.githubusercontent.com/Benjacho/autotd/main/install.ps1 | iex
td init
```

<details>
<summary>Alternative: install from source with Cargo, or install GitHub CLI (`gh`)</summary>

```bash
cargo install --git https://github.com/Benjacho/autotd
```

For GitHub PR tracking and `[KEY]` title tagging, install and log in to GitHub CLI (`gh`):
- **macOS:** `brew install gh && gh auth login`
- **Linux (Ubuntu/Debian):** `sudo apt-get update && sudo apt-get install -y gh && gh auth login`
- **Windows:** `winget install GitHub.cli && gh auth login`

</details>

`td` checks for new GitHub Releases in the background automatically when you open it (disable with `td config set auto_update false`), or you can run `td update` anytime.

`td init` handles everything interactively in ~60 seconds:
- Connects to Jira Cloud and **auto-discovers your board** from a pasted board URL (project key, board labels, issue type, required custom fields, and open epics).
- Scopes GitHub PR tracking to your work org(s) and starts from a clean baseline so old PRs don't flood your alerts.
- Registers the Claude Code MCP server, installs the session-start context hook, optionally sets up the background watcher, and runs your first sync.

Then open the UI:

```bash
td
```

---

## Everyday workflow

```bash
td                          # open the terminal UI (press 4 for Jira + DORA, ? for keys)
td sync                     # refresh Jira issues and GitHub PRs
td dora                     # see active DORA and Jira hygiene alerts
td dora --fix               # interactive approve-to-fix (transitions, PR links, [KEY] tags)
td dora --triage            # dry-run AI triage decisions without writing anything
td report --standup --copy  # team/product standup copied to clipboard (uses Sonnet)
td report --week --copy     # weekly impact & deliverables digest copied to clipboard
td context                  # resume context for the current repository
td recall "auth timeout"    # search past session decisions, findings, and commits
td brief                    # read today's brief (--refresh to rewrite, --open for browser view)
td update                   # check and self-update to the latest GitHub Release
```

In the **Jira** tab of `td` (keyboard and mouse supported — click tabs/rows, double-click to open or fix, scroll any pane):
- `f` previews live Jira transitions and proposed actions — press `y` to apply.
- `L` links an alert or PR to any Jira key.
- `d` dismisses an alert; `o` opens the PR or ticket in your browser; `r` syncs Jira and GitHub.

---

## Opt-in Jira autopilot

By default, background sync is **read-only** — nothing mutates Jira or GitHub until you approve it.

If you want `td` to keep Jira updated automatically while you code:

```bash
td config set dora_orgs my-company            # required guardrail: only these GitHub orgs
td config set dora_auto true                  # enable AI triage + automatic workflow transitions
td config set dora_auto_trigger pushed_branch # pr | pushed_branch | worktree
td config set dora_triage_lang en             # language for generated tickets (en, es, ...)
```

How `pushed_branch` works:
1. Local-only scratch worktrees are ignored.
2. Push a branch to `origin` → `td` triages it, creates or links a Jira ticket, and moves it to **In Progress**.
3. Open a PR → `td` reuses the same ticket (or links related PRs across repos to an existing ticket covering the same work), prefixes `[KEY-123]` on the PR, attaches the link, and moves Jira to **Review**.
4. Merge the PR → once all linked PRs for that ticket have merged, `td` advances Jira through your workflow to **Done**.

---

## Requirements & platform support

- **GitHub CLI** (`gh`, authenticated) for PR tracking and `[KEY]` title tagging.
- **Claude CLI** (`claude`, optional) for AI session memory, daily briefs, team/product reports, and Jira triage. Task management, Jira sync, PR linking, and DORA alerts work without it.
- **OS:** **macOS, Linux, and Windows.** Prebuilt binaries via `install.sh` / `install.ps1` with built-in auto-updates (`td update`). The background watcher (`td watch --install`) uses LaunchAgent on macOS, a `systemd --user` service on Linux, and Task Scheduler on Windows.

## License

MIT
