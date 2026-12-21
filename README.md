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
- **Approve-to-fix or full autopilot** — Start safe with one-keystroke previews built from live Jira workflow transitions (supporting multi-step boards and never skipping `In Progress` before `Done`). When ready, turn on opt-in AI triage to automatically link follow-up PRs, create clean tickets with human titles and descriptions, and skip noise like Dependabot bumps.
- **Side-project safe** — Scoped to your work GitHub organization(s) so personal repos and local scratch branches never leak into company Jira.
- **Daily brief & return notes** — Generates a concise, one-screen morning brief and "while you were away" summaries from real git and session activity — grounded in commits, not guesses.
- **Local-first** — Single SQLite database on your machine. No SaaS account, no cloud sync required.

---

## Quick start

```bash
git clone https://github.com/Benjacho/autotd.git
cd autotd
cargo install --path .
td init
```

`td init` walks you through setup in about a minute:
- Connects to Jira Cloud and **auto-discovers your board configuration** from a pasted board URL (project key, board filter labels, issue type, required custom fields, and active epics).
- Scopes GitHub PR tracking to your work org(s) and sets a fresh baseline so historical PRs don't flood your alerts.
- Optionally installs the Claude Code session-start hook and macOS background watcher.

To give Claude Code (or any MCP client) direct access to your tasks, memory, and DORA alerts:

```bash
claude mcp add td --scope user -- td mcp
```

---

## Everyday workflow

```bash
td                          # open the terminal UI (press 4 for Jira + DORA, ? for keys)
td sync                     # refresh Jira issues and GitHub PRs
td dora                     # see active DORA and Jira hygiene alerts
td dora --fix               # interactive approve-to-fix (transitions, PR links, [KEY] tags)
td dora --triage            # dry-run AI triage decisions without writing anything
td context                  # resume context for the current repository
td recall "auth timeout"    # search past session decisions, findings, and commits
td brief                    # read today's brief (--refresh to rewrite, --open for browser view)
```

In the **Jira** tab of `td`:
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
3. Open a PR → `td` reuses the same ticket (no duplicates), prefixes `[KEY-123]` on the PR, attaches the link, and moves Jira to **Review**.
4. Merge the PR → `td` advances Jira through your workflow to **Done**.

---

## Requirements & platform support

- **Rust** (`cargo`) to build and install.
- **GitHub CLI** (`gh`, authenticated) for PR tracking and `[KEY]` title tagging.
- **Claude CLI** (`claude`, optional) for AI session memory, daily briefs, and Jira triage. Task management, Jira sync, PR linking, and DORA alerts work without it.
- **OS:** CLI, TUI, MCP server, Jira, and GitHub DORA run on **macOS and Linux**. The background watcher (`td watch --install`) and desktop notifications are macOS-only.

## License

MIT
