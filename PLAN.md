# Spots — Project Plan

Spots is a self-hosted, Linear-style task tracker for one developer and their agents. It syncs Orca projects, tracks tasks against them (or across them), starts Orca worktrees and agents from a task, and keeps task status in step with Orca.

It ships as one Rust binary. That binary is the daemon, the CLI, and the web board. Data lives in SQLite. The CLI speaks TOON so agents can use it cheaply.

## 1. Decisions

| Topic | Decision |
|---|---|
| Users | Solo + agents. Humans and agents are named actors (`me`, `claude`, `codex`). There is no account system; a bearer token protects the API. |
| Language | Rust for the daemon and CLI. The board is React + Vite + TS, compiled into the binary. |
| v1 scope | Core tracker, plus sub-issues, blocking relations, full-text search, and saved filter views. |
| Not in v1 | Comments and activity log, cycles, multi-user. |
| Orca | Two-way sync through Orca's public CLI. No fork, and no reading Orca's private files. |
| License | MIT, same as Orca. The name `spots` is free on crates.io as of 2026-12-10. |

## 2. What Orca offers, and the integration it implies

Findings from Orca v1.4.301, from the source at github.com/stablyai/orca and the installed CLI:

- **Projects.** `orca project list --json` returns stable ids keyed on the git remote, e.g. `github:owner/repo`. It also returns `displayName`, `badgeColor`, and `repoIcon`. Spots projects use this id directly.
- **Worktrees.** `orca worktree list --json` returns `identity.key` (stable, e.g. `wt2:local:<uuid>`), `projectId`, `workspaceStatus`, `linkedPR`, and `isArchived`. The plain `id` changes when a worktree moves, so Spots always keys on `identity.key`.
- **Orca has its own workspace board.** Its statuses are `todo | in-progress | in-review | completed`, set with `orca worktree set --worktree identity:<key> --workspace-status <id>`. Spots mirrors status into it, so both boards agree.
- **Start work.** `orca worktree create --project <id> --name <n> --agent <id> --prompt <text> --comment <text> --json` creates a checkout and launches an agent in one call.
- **Current worktree.** `orca worktree current --json` tells an agent which worktree it is in. Spots uses this to work out which task the agent is on.
- **Gaps:**
  - Orca's issue providers are a closed union (`github | gitlab | linear | jira`). `orca reference add` rejects unknown URLs. Plugin `contributes.taskSources` is reserved but not yet defined.
  - Agent lifecycle events (`working/blocked/waiting/done`) reach only Orca plugins. There are no outbound webhooks.
  - Orca's CLI has no TOON output. Spots adds its own.

Orca's own orchestration tasks (`orchestration.db`) are short-lived dispatch units for agents, not a backlog. Spots does not overlap with them.

**Strategy.** The Orca bridge shells out to `orca … --json` and polls worktrees. It covers project sync, start-from-task, and status sync in both directions. An Orca plugin can later add live agent events and a board panel inside Orca (§10).

## 3. Architecture

```
                 ┌──────────────────── spots (one binary) ─────────────────────┐
  browser ─────▶ │ axum :7777   /api/* (JSON)   /api/events (SSE)   /* board   │
  agents/you ──▶ │ CLI (clap) ──HTTP──▶ daemon            output: TOON | --json│
                 │ orca bridge ──spawn──▶ `orca … --json`  (poll + push)       │
                 │ SQLite: rusqlite (bundled), WAL, FTS5   $SPOTS_HOME/spots.db│
                 └─────────────────────────────────────────────────────────────┘
```

- **The CLI always goes through the daemon's HTTP API.** It never opens the DB directly. This gives three things:
  - One writer.
  - Every change is broadcast over SSE, so the board updates live when an agent runs `spots issue update`.
  - The same CLI works against a remote daemon by setting `SPOTS_URL` and `SPOTS_TOKEN`.
- **The bridge runs where Orca runs.** By default it runs inside the local daemon. If Spots runs on EC2 while Orca runs on the laptop, `spots bridge` runs the same code on the laptop against the remote `SPOTS_URL`. If Orca also runs on EC2 (`orca serve`), the daemon's built-in bridge just works.
- **Configuration is env vars and flags only**, with no config file: `SPOTS_HOME` (default `~/.spots`), `SPOTS_URL`, `SPOTS_TOKEN`, `SPOTS_PORT` (7777), and `SPOTS_ORCA_BIN` (default `orca`; tests point it at a fake).
- **Daemon lifecycle mirrors `orca serve`.** `spots serve` runs in the foreground and stops cleanly on Ctrl-C or SIGTERM (`docker stop`, launchd, systemd).
  - `spots service install` writes a launchd agent (`~/Library/LaunchAgents/local.spots.plist`, log in `$SPOTS_HOME/spots.log`) or a systemd user unit (`~/.config/systemd/user/spots.service`, log in the journal). It then starts the daemon and waits until it answers.
  - The unit records `SPOTS_HOME` and the installing shell's `PATH`, because services start with a bare PATH and the bridge has to find `orca`. It never records the token: unit files are readable by anyone on the machine, so the daemon reads `$SPOTS_HOME/token`.
  - On Linux, install warns if the user doesn't linger, since a user service stops at logout otherwise.

### Crates
`tokio`, `axum`, `rusqlite` (bundled, FTS5), `serde`/`serde_json` (`preserve_order`, so TOON columns keep struct order), `serde_urlencoded` (filters as query strings), `clap` (derive), `toon-format` (official TOON implementation, `default-features = false`: its defaults pull in a whole terminal UI stack), `rust-embed` (board assets), `ureq` (blocking HTTP client for the CLI), `getrandom` (token). M2 adds `futures-util` (already in axum's tree; it turns a broadcast channel into the SSE stream).

### Security
Security is deliberately not minimal:
- Bind to `127.0.0.1` by default.
- A random token is created at `$SPOTS_HOME/token` (mode 0600) on first start. Every API call needs `Authorization: Bearer` or the session cookie.
- `spots open` opens `/auth?token=…`, which sets an `HttpOnly; SameSite=Strict` cookie and redirects to the board. A remote board shows a one-time token form instead. Behind a TLS proxy (`X-Forwarded-Proto: https`) the cookie is also `Secure`; it can't be by default because Safari drops `Secure` cookies on `http://localhost`.
- A Host-header allowlist blocks DNS rebinding: localhost, plus `--public-host` when set.
- `--bind 0.0.0.0` is for Docker or EC2 only, and it refuses tokens shorter than 32 characters. The README requires TLS in front of it (`compose.yaml` puts Caddy there) or a Tailscale-only setup.
- Issue descriptions are written by agents, so the board treats them as untrusted. Markdown goes through DOMPurify before it is shown, and the board is served with a strict CSP (`default-src 'self'`, no inline scripts, no framing) in case anything slips through.

## 4. Data model

```sql
-- migrations/0001_init.sql; applied in order and tracked with PRAGMA user_version
create table projects (
  id          text primary key,          -- orca project id 'github:owner/repo', or 'local:<random hex>'
  key         text not null unique,      -- 'SHO', derived from the name and editable
  name        text not null,
  color       text, icon_url text,       -- from Orca badgeColor / repoIcon
  from_orca   integer not null default 0,
  archived_at integer,                   -- set when the project disappears from Orca; never deleted
  created_at  integer not null
);
create table issues (
  id          integer primary key,
  key         text not null,             -- project key, or 'SPOT' for cross-project / no project
  number      integer not null,          -- per-key counter; 'SHO-12' never changes once given
  title       text not null,
  description text not null default '',  -- markdown
  status      text not null default 'todo'
              check (status in ('backlog','todo','in_progress','in_review','done','canceled')),
  priority    integer not null default 0 check (priority between 0 and 4), -- 0 none, 1 urgent … 4 low
  assignee    text,                      -- free-text actor
  parent_id   integer references issues(id) on delete set null,
  position    real not null,             -- manual order within a column (fractional)
  created_by  text,
  created_at  integer not null, updated_at integer not null, completed_at integer,
  unique (key, number)
);
create table counters (key text primary key, last integer not null); -- last number per key; never reused
create table issue_projects (issue_id integer references issues(id) on delete cascade,
                             project_id text references projects(id),
                             primary key (issue_id, project_id));
create table labels       (id integer primary key, name text not null unique, color text not null);
create table issue_labels (issue_id integer references issues(id) on delete cascade,
                           label_id integer references labels(id) on delete cascade,
                           primary key (issue_id, label_id));
create table blocks       (blocker_id integer references issues(id) on delete cascade,
                           blocked_id integer references issues(id) on delete cascade,
                           primary key (blocker_id, blocked_id), check (blocker_id <> blocked_id));
create table orca_links (
  issue_id     integer references issues(id) on delete cascade,
  worktree_key text not null,            -- Orca identity.key
  project_id   text not null,
  orca_status  text,                     -- last workspaceStatus pushed or seen (stops sync loops)
  pr_number    integer,
  archived     integer not null default 0,
  primary key (issue_id, worktree_key)
);
create table views (id integer primary key, name text not null unique, filter text not null); -- JSON filter
create virtual table issues_fts using fts5(title, description, content='issues', content_rowid='id');
-- + insert/update/delete triggers to keep issues_fts in sync
```

Rules:
- **Identifiers.** A task created with exactly one project gets that project's key (`SHO-12`). A task with no project, or with several, gets `SPOT-n`. A sub-issue with no project of its own takes its parent's. Numbers come from `counters`, so a deleted `SHO-5` is never reissued. Changing a project's key only affects new tasks; old identifiers still resolve. The API and CLI accept identifiers only, case-insensitively.
- **Cross-project tasks** are tasks with more than one row in `issue_projects`.
- **Cycles.** Blocking and parent relations reject cycles, checked with a recursive CTE on insert.
- **Ready** means: status is `todo`, every blocker is `done` or `canceled`, and the task has no open sub-issues. `spots next` returns the ready task with the highest priority, then the lowest board position (creation order unless someone reordered the column).
- **Claiming.** `spots next --claim` picks, assigns to the caller and sets `in_progress` in one locked step, skipping tasks assigned to someone else. Two agents asking at once never get the same task.
- **Lists** hide `done` and `canceled` unless `--status` names them (`--status all` for everything). Order: in progress, in review, todo, backlog, done, canceled; then priority, then position.
- **Labels** match case-insensitively and are created on first use with a colour from a fixed palette.
- **One filter type everywhere.** CLI flags, API query params, and saved views all deserialize into a single `Filter` struct: status, project, assignee, label, priority, `q` (FTS), parent, and `ready`.
- **DB access.** There is one `rusqlite::Connection` behind a `Mutex`. `// ponytail: single connection; add a pool only if lock contention is ever measured.`

## 5. CLI (agent-first)

The default output is TOON; `--json` switches to JSON. Errors go to stderr as `error: …` with a non-zero exit code. Global flags, each with an env var: `--url` (`SPOTS_URL`), `--token` (`SPOTS_TOKEN`), `--as` (`SPOTS_ACTOR`, default `me`: recorded as creator and used by `--claim`), `--home` (`SPOTS_HOME`), `--json`, `--orca-bin` (`SPOTS_ORCA_BIN`).

```
spots serve [--port 7777] [--bind 127.0.0.1] [--public-host h]
spots open                                   # board in the browser, already signed in
spots skill                                  # print SKILL.md (embedded) for agents

spots project list | create NAME --key KEY | set KEY [--key NEW] [--name N]
spots issue create "title" [-p KEY]... [--parent ID] [--priority P] [-l LABEL]... [--assignee A]
                   [--status S] [-d TEXT | -d -]            # `-d -` reads stdin
spots issue list   [--status S|all] [-p KEY] [--assignee A|none] [--label L] [--priority P]
                   [-q TEXT] [--parent ID] [--ready] [--view NAME]
spots issue show ID
spots issue update ID [--title T] [--status S] [--priority P] [--assignee A|none] [--parent ID|none]
                      [--add-label L] [--remove-label L] [--add-project K] [--remove-project K] [-d ..]
spots issue block ID --by ID  |  unblock ID --by ID  |  delete ID
spots next [-p KEY] [--assignee A] [--label L] [--claim]
spots labels
spots view list | save NAME [filter flags] | delete NAME

spots project sync                # bring in Orca's projects now (the daemon also does it every 5 min)
spots start ID [--agent claude]   # a worktree with an agent in Orca; waits until Orca has made it
spots current                     # the issue for the Orca worktree you are in
spots bridge                      # this machine's Orca, for a Spots daemon at SPOTS_URL elsewhere
spots mcp                         # Spots's tools over MCP (stdio), for Claude Code, Claude Desktop and other clients

spots service install [--port] [--bind] [--public-host]   # background daemon: launchd or systemd
spots service uninstall | status
```

Real output from `just seed`, the reason TOON is worth it:

```
$ spots issue list
issues[7]{id,title,status,priority,assignee,projects,labels,parent,blocked,orca,pr}:
  SHO-1,Fix checkout rounding,in_progress,urgent,claude,SHO,bug,null,false,null,null
  SHO-3,Add retry to webhook handler,in_review,medium,codex,SHO,"",null,false,null,null
  SPT-1,Board view with drag and drop,todo,high,null,SPT,board,null,false,null,null
  SPT-2,Live updates over SSE,todo,high,null,SPT,board,null,false,null,null
  SPT-3,Keyboard shortcuts and command palette,todo,medium,null,SPT,board,null,true,null,null
  SPOT-1,Share money helpers between repos,todo,none,null,SHO|SPT,refactor,null,false,null,null
  SPT-4,Write the EC2 guide,backlog,none,null,SPT,docs,null,false,null,null
```

Inside a table, lists print as `a|b` and nested objects (a view's filter) as `k=v k=v`, so every row stays one line.

`skills/spots/SKILL.md` ships in the repo and is embedded in the binary. It tells agents how to pick up work (`spots next`, `spots current`), split it into sub-issues, report blockers, and move a task to `in_review` when done.

## 6. HTTP API

JSON only; the CLI does the TOON conversion.

```
GET/POST        /api/projects                     PATCH /api/projects/{key}
GET/POST        /api/issues?<Filter>[&order=board] GET/PATCH/DELETE /api/issues/{id}
PUT/DELETE      /api/issues/{id}/blocked-by/{other}
GET             /api/next?<Filter>                (peek)
POST            /api/next?<Filter>  {"actor"}     (claim: assign + in_progress, atomically)
GET             /api/labels                       (labels are created on first use)
GET             /api/views                        PUT/DELETE /api/views/{name}
GET             /api/session                      (204 when signed in)
GET             /api/events                       (SSE: `changed` after every write that changed data)
GET             /auth?token=…, POST /auth         (sets cookie)       GET /healthz

GET             /api/orca                         (bridge connected?, problem, agents, last failure)
POST            /api/issues/{id}/start  {"agent"} (202: queued for the bridge)
GET             /api/worktrees/{key}              (the issue an Orca worktree works on)
POST            /api/worktrees/{key}/activate     (202: queued for the bridge)
POST            /api/orca/sync, /api/orca/report  (the bridge's side, §8)
```

- `{id}` is an identifier such as `SHO-12`, case-insensitive.
- Lists come wrapped (`{"issues": […]}`); one issue comes bare, with `description`, timestamps, `children`, `blocked_by` and `blocking`.
- Errors are `{"error": "…"}` with 400 (invalid), 404 (not found), 503 (no Orca bridge connected) or 500.
- `order=board` lists issues in their manual board order instead of status, then priority, then position.
- A PATCH can carry `after` and `before` (neighbouring issue ids) for drag and drop. The server puts the issue halfway between them.
- Events are deliberately coarse: one `changed` signal, and the board refetches. Per-issue events can come later if lists get big. The streams end when the daemon stops, so shutdown never hangs.

## 7. Board (the Linear-like part)

React + Vite + TS in `web/`. It is built into `web/dist` and embedded with `rust-embed`.

Dependencies:
- `react`.
- `marked` + `dompurify`, because agent-written markdown is untrusted.
- `@fontsource-variable/atkinson-hyperlegible-next`, self-hosted so the CSP can stay `'self'`.

Drag and drop is native HTML5, and the command palette is a native `<dialog>` around an ARIA combobox (about 100 lines). Both replace the planned `@dnd-kit` and `cmdk`. Nothing else until a need is real.

- **Look.** Slate and chalk.
  - Amber always means *you*: your spot, your focus ring, your primary action.
  - Circles are people and agents, each with one fixed colour everywhere. Squares are projects and labels.
  - When someone else changes an issue, its card's spot pulses once. That is the only motion nobody asked for, and it honours reduced motion.
- **Sidebar.** All issues, My issues, Projects (Orca's projects come in with the colour picked in Orca; their icons are stored but not shown yet), Cross-project (`SPOT`), Saved views, People and agents (who holds how many open issues), and whether Orca is connected (hover for why not).
- **Board view.** One column per status, with canceled hidden. Cards show the identifier, title, priority, labels, and assignee, plus *Blocked*, *In Orca* or *Orca archived*, and *PR #n* badges. Dragging a card between columns changes its status, and the bridge pushes that to Orca. Dragging within a column reorders it.
- **List view.** Compact rows grouped by status, the same as Linear's default.
- **Issue panel.**
  - Editable title and markdown description.
  - Pickers for status, priority, assignee, labels, and projects.
  - Parent, sub-issues (with progress), blocked by, and blocking.
  - **Orca section:** linked worktrees with their Orca status and PR, **Open in Orca** (`orca worktree activate`), and **Start in Orca** with an agent dropdown fed by `orca agent installed`. When Start can't work it says why (no bridge, Orca down, not in an Orca project), and Orca's refusals show here.
- **Filters bar.** Same `Filter` model as the CLI, with *Save as view*.
- **Search.** `/` focuses search (FTS5).
- **Keyboard.** `C` new · `/` search · `J/K` move · `Enter` open · `Esc` close · `S` status · `P` priority · `A` assignee · `L` labels · `⌘K` command palette (commands, pickers, and quick open for any issue).
- **Live.** The board subscribes to `/api/events` and refetches what changed. An agent's CLI update appears without a reload.
- Dark theme by default.
- **One data layer.** Every request and the live-update subscription go through `web/src/api.ts`, and nothing else calls `fetch` or `EventSource`. In the browser it uses HTTP and SSE. Inside the Orca plugin panel, which has no network, the same board swaps in `plugin.request` and the worker's `panels.post` messages (§10). Keeping this seam from the start is what makes the panel cheap. `just lint` fails if `fetch` or `EventSource` appears anywhere else in `web/src`.

## 8. Orca bridge (two-way)

**The daemon decides, the bridge executes.** The bridge only runs `orca … --json` and calls the API. Every rule lives daemon-side in `src/orca.rs` (`sync`, `report`, `start`), so the built-in bridge and `spots bridge` are the same code, and the rules are unit-tested without Orca. One round:
1. **Look.** `orca worktree list --limit 100000` every round. On the first round and every 5 minutes, also `orca project list` and `orca agent installed`.
2. **Sync.** `POST /api/orca/sync` with what it saw. The daemon applies Orca's changes in one transaction and answers with actions: status pushes, plus queued starts and "open in Orca".
3. **Act and report.** The bridge runs the actions and `POST`s `/api/orca/report` with what happened.

Rounds run every 10 seconds, and 150 ms after any change in Spots (the bridge listens to `/api/events`). `// ponytail: polls every 10 s, plus a nudge on every write; Orca plugin events can replace polling.`

**Inbound (Orca → Spots):**
- **Projects** upsert by Orca id. Orca owns the name and colour. `badgeColor` is kept only if it is `#hex` and not Orca's untouched default grey (`#737373`, which every project has until someone picks a colour; Spots' own colours tell those apart). `repoIcon` is kept only if it is `https:`. A new project's key comes from its name (`shop` → `SHO`, then `SHO2`…), skipping keys ever used for issue ids. Projects that leave Orca are archived, never deleted.
- **Worktrees.** For each live link:
  - If `workspaceStatus` differs from the recorded `orca_status`, someone changed it in Orca. Spots records it and applies the mapped status. A custom Orca status is only recorded.
  - `linkedPR` (a number, or `{number, …}` in newer Orca) is copied to `pr_number`.
  - `isArchived`, or a worktree missing from a complete list, archives the link. The issue's status is left alone. A list Orca cut short (`truncated`) archives nothing. `// ponytail: archiving is one-way; relink if people un-archive in Orca.`
- **Quiet when idle.** An idle round writes nothing, and `/api/events` fires only when a write changed data, so the bridge never wakes itself.

**Outbound (Spots → Orca):**
- **`spots start SHO-12` (or Start in Orca)** queues one `orca worktree create --project <id> --name sho-12-<slug> --agent <a> --prompt <brief> --comment "spots SHO-12 <board url>"` for each of the issue's Orca projects that has no live worktree yet.
  - The agent defaults to Orca's default agent.
  - The report links each worktree, sets the issue to `in_progress`, and assigns the agent if nobody holds the issue.
  - Queued actions expire after 60 s if no bridge collects them. Orca's refusals show in the panel and in `spots start` for 5 minutes.
- **Status.** Each round, every live link whose recorded Orca status differs from its issue's mapped status gets `orca worktree set --worktree identity:<key> --workspace-status <mapped>`, and the report records it. Pushes are compared with what was recorded, so there is no loop. Backlog, canceled, and links with a custom Orca status are not pushed.
- **The agent brief** is the issue's title, description, sub-issues, and blockers, plus: "`spots skill` explains how to work with Spots … when you're done run `spots issue update SHO-12 --status in_review`." Agents report their own progress through the CLI. That is how "agent finished → in review" works without Orca plugin events.

**Stale looks.** `spots project sync` or a second bridge can run a round while another is in flight. Applying a look taken before a start could archive the new worktree, and one taken before a push could undo it. So the daemon keeps a generation number in memory and bumps it whenever a sync or report changes Orca's side of the database. Each look carries the generation it began at. An older one is turned away (`{"stale": true}`), and the bridge looks again up to eight times.

**Orca missing or down.** A machine with no `orca` at all (a server) reports nothing, so a `spots bridge` on the laptop speaks for Orca without the two flapping. Otherwise a failing `orca` call becomes the bridge's problem. The board says *Orca not connected* and gives the reason, start returns 503, and the bridge logs it once. A bridge not heard from for 30 s counts as gone.

| Spots | Orca `workspaceStatus` |
|---|---|
| backlog | — (not pushed) |
| todo | todo |
| in_progress | in-progress |
| in_review | in-review |
| done | completed |
| canceled | — (not pushed) |

`// ponytail: last change wins per link; cross-project issues with diverging worktree statuses take the latest.`

Orca's CLI JSON is the contract. The bridge reads only the fields it needs and ignores the rest. Worktrees without an `identity` (legacy rows) are skipped. There is no version check; `tests/fake-orca` mirrors the Orca 1.4.301 shapes the bridge relies on.

## 9. Local development and testing

This section follows the workspace CLAUDE.md policies: one `justfile`, the whole stack started locally, Playwright for the web UI. There is no mobile app, so Maestro does not apply.

The `justfile` is the source of truth; `just` lists its recipes:
- `up` (alias `dev`): the daemon on :7778, so it doesn't clash with an installed Spots on :7777 (`SPOTS_HOME=.dev`, token `dev-token`), and the Vite dev server on :5173, which forwards `/api` and `/auth` to the daemon. Sign in at `http://localhost:5173/auth?token=dev-token`.
- `test`: Rust unit tests.
- `lint`: `cargo fmt --check`, `clippy -D warnings`, and the TypeScript check.
- `e2e`: Playwright against a fresh daemon (`SPOTS_HOME=.e2e`) serving the built board.
- `build`: the board, then the release binary with the board embedded.
- `build-web`: just the board.
- `docker-test`: builds the image, runs the Playwright smoke spec against a container (`SPOTS_E2E_URL`), and checks that data survives a restart and the container stops within 5 s.
- `seed`: demo projects and issues in a fresh dev stack, created through the CLI (`rm -rf .dev` to reset).

`just test` also runs `tests/cli.rs`, which starts a real daemon on a free port and drives the `spots` binary as a person and two agents.

`just up` uses your real Orca if it is installed. Its projects sync in read-only; nothing is created in Orca until you press Start in Orca. To use the fake instead: `SPOTS_ORCA_BIN=tests/fake-orca FAKE_ORCA_STATE=.dev/orca.json just up`. `just e2e` and `tests/cli.rs` always use the fake.

CI runs `just lint test e2e` and, in a second job, `just docker-test`. Pushing a `v*` tag runs `.github/workflows/release.yml`, which publishes:
- static binaries for macOS (arm64, x64) and Linux (musl; arm64, x64), with `SHA256SUMS`;
- a multi-arch image at `ghcr.io/reddragonlr/spots` (the repo is `github.com/ReddragonLR/spots`).

- **Rust unit tests** live in `#[cfg(test)]` next to the code. They cover the parts that can quietly go wrong:
  - identifier allocation
  - the ready/`next` rules and cycle rejection
  - the FTS triggers
  - Orca sync: project upsert and key choice, both status directions without a loop, custom statuses, PRs, archiving (and not on a cut-short list), idle rounds writing nothing, lenient JSON reading
  - TOON output shape
- **Playwright e2e** (`web/e2e/`) covers:
  - signing in with the token, the Host check, and page fallback
  - creating an issue from a column
  - dragging a card within a column and into another
  - **live update** (an agent claims an issue with the CLI; the board changes without a reload)
  - search and saved views
  - the issue panel: edits, blockers and the blocked badge, and agent markdown rendered safely
  - the keyboard: J/K, the status picker, Enter, Esc, and ⌘K
  - Start in Orca: what the fake was asked for, the panel and card badges, a status push after a drag, and a change made in Orca coming back
- Each e2e test makes its own project, so the specs run in parallel against one daemon.
- **`tests/fake-orca`** is a small Node script on `SPOTS_ORCA_BIN`. It answers in Orca 1.4.301's JSON shapes from a state file (`FAKE_ORCA_STATE`) and logs every call. `fake edit` and `fake state` let tests act as someone using Orca. Tests never touch your real Orca.
- **Real-Orca smoke (manual).** It creates a real worktree and launches an agent, so it is run by hand, ideally in a throwaway repo (`git init` with one commit, then `orca repo add --path …`; remove it afterwards with `orca project setup-delete --setup <id> --force`):
  1. `just up`. The sidebar says *Orca connected*, and your Orca projects appear with their colours.
  2. Make an issue in one of them and press **Start in Orca**. A worktree `<id>-<slug>` appears in Orca with the agent working on the brief, and the card moves to In progress.
  3. Drag the card to In review. Orca's workspace board follows within a second.
  4. In the worktree's terminal, `spots current` prints the issue.
  5. Mark the worktree completed in Orca. The card moves to Done within 10 seconds.
  6. Archive or remove the worktree in Orca. The card shows *Orca archived* and keeps its status.
- **CI** (GitHub Actions, `.github/workflows/ci.yml`): `just lint test`, then `just e2e`.

## 10. Milestones

Each milestone ends with something testable.

| # | Milestone | Done when |
|---|---|---|
| M0 ✅ | **Foundations.** Crate, migrations, `spots serve`, token auth + `spots open`, Host check, empty board shell, justfile, CI. | `just up` serves the shell and the Playwright smoke test passes. |
| M1 ✅ | **Tracker core (CLI-first).** Manual projects, task CRUD, statuses, priority, labels, assignee, sub-issues, blocking, `next`, FTS, saved views, TOON/`--json`, SKILL.md. | An agent can run the whole loop from the CLI alone. |
| M2 ✅ | **Board.** Board and list views, issue panel, drag and drop, SSE live updates, keyboard shortcuts + ⌘K, filters and views, all through the swappable `api.ts` data layer (§7). | Playwright suite green; no `fetch`/`EventSource` outside `api.ts`. |
| M3 ✅ | **Orca bridge.** Project sync, `spots start` / Start in Orca, two-way status sync, PR and archive tracking, `spots current`, `spots bridge` remote mode. | Fake-orca e2e green; manual smoke against real Orca (§9) passed on Orca 1.4.301. |
| M4 ✅ | **Ship.** `spots service install`, Dockerfile (Node build → musl Rust build → distroless; `/data` volume), release binaries for macOS and Linux (arm64/x64) + GHCR image, README and EC2 guide (Docker + Caddy TLS, or Tailscale), website on GitHub Pages. | Fresh install on macOS and on EC2, following only the README. v0.1.0 released: binaries checksum and run, the image pulls without login for amd64 and arm64, CI is green, and the website is live. Service install, Docker + Caddy and the systemd unit were checked locally; the README-only fresh installs on a clean Mac and on EC2 have not been run yet. |
| M5 ✅ | **Claude plugin.** `spots mcp`: MCP over stdio, written to the spec with no SDK. Each tool is a CLI command run through the same parser and API call, answers in TOON, and has no delete. `.claude-plugin/` makes the repo its own marketplace; the plugin bundles the skill and the server. README and website sections for Claude Code and Claude Desktop. | MCP round trip through the real server green (`tests/cli.rs`); `claude plugin validate . --strict` passes; manual: installed in Claude Code and in Claude Desktop, an issue created by asking Claude shows on the board. Shipped in v0.2.0. Claude Desktop created issues in a real Orca project and the board showed them; the Claude Code plugin installed with `/plugin install spots --marketplace ReddragonLR/spots` and its tools answered. |
| M6 | **One-line install.** `brew install reddragonlr/spots/spots` on macOS, from a tap (`homebrew-spots`) that the release workflow updates once Homebrew has installed and tested the new formula. `curl -fsSL https://reddragonlr.github.io/spots/install.sh \| sh` for Linux and Macs without Homebrew: it picks the build, checks it against `SHA256SUMS`, and uses sudo only when it has to. No Windows build; WSL or Docker. | `tests/install.sh` green: the script under sh, dash and bash, piped, pinned, and refusing a tampered build, and the formula's URLs and checksums. The release's Homebrew job passes. Manual: both one-liners on a clean Mac and on EC2. Shipped in v0.2.0: the Homebrew job passed, and `brew install` worked on a real Mac that had no Spots before. The `install.sh` line has not been run on EC2 or a clean Mac yet. |

**Later, not in v1:**
- **Orca plugin (`spots-orca`).** This needs **no changes to Orca**. Orca ≥ 1.4.276 already provides everything below, checked against Orca's plugin docs.
  - **Manifest:** `execution: "trusted-worker"` with a Node worker (`main`). It asks for `workspace:read`, `workspace:create`, `agent:read`, `agent:launch`, `settings:own` (Spots URL) and `secrets:own` (token).
  - **Events:**
    - `agent.status.changed` (`working | blocked | waiting | done`, plus an outcome) gives live "needs you" and "agent finished → in_review" signals.
    - `workspace.created` and `workspace.removed` keep links current.
    - The worker forwards these to the Spots API.
  - **Start work:** `workspace.create` with `agent` and `prompt`, the same as `spots start`, from inside Orca.
  - **UI:**
    - A sidebar panel (`ui: "html"`, `whenHidden: "keep"`) showing a compact board or list.
    - A status-bar item (e.g. "3 in review").
    - A command with `replaces: "view.tasks"`, so Orca's Tasks shortcut opens Spots.
    - The full board stays in the browser.
  - **The panel has no network.** The panel calls `plugin.request`, the worker calls the Spots API, and live updates come back through `orca.panels.post`. The board's `api.ts` seam (§7) is what plugs in here.
  - **Agents:** `contributes.mcpServers` with `url: http://localhost:7777/mcp` offers Spots to every agent Orca launches. This needs a Spots MCP endpoint first.
  - **Install** from a Git URL or a folder (`orca plugin install … --approve`); no catalog needed. Plugin ids starting `orca-` are reserved for Orca's own, hence `spots-orca`.
  - **Mapping:** plugin workspace ids may differ from the CLI's `identity.key`. Match on the worktree `path`, which both expose.
- **Needs upstream Orca changes** (not plugin work):
  - Spots in Orca's Tasks page and new-workspace composer, where Linear and Jira appear. This waits on Orca defining `contributes.taskSources`, which is reserved for exactly this. Worth opening an upstream discussion early; Spots could be its first user.
  - Spots links in a worktree's linked items. Orca's reference parser accepts only known providers.
  - PR opened/merged events for plugins. Until then the bridge polls `linkedPR`.
- Comments and activity log, cycles, multi-user accounts, a Spots MCP endpoint.

## 11. Repo layout

```
spots/
├── Cargo.toml
├── src/
│   ├── main.rs      clap entry; maps each client command to one API call
│   ├── client.rs    the CLI's HTTP client
│   ├── server.rs    axum routes, auth, SSE, embedded board
│   ├── db.rs        migrations, queries, Filter
│   ├── orca.rs      bridge: project sync, worktree poll, start, status push
│   ├── service.rs   `spots service`: launchd agent / systemd user unit
│   ├── mcp.rs       `spots mcp`: the MCP server; its tools are CLI commands
│   └── output.rs    TOON / JSON rendering
├── migrations/0001_init.sql
├── tests/cli.rs     acceptance: the whole loop through the real CLI, and the bridge against the fake
├── tests/fake-orca  stand-in for Orca's CLI, for tests
├── tests/install.sh install.sh and the formula against a fake release
├── web/             Vite + React board; the repo's only package.json
│   └── e2e/         Playwright specs
├── skills/spots/SKILL.md
├── .claude-plugin/  plugin.json (skill + `spots mcp`), marketplace.json (this repo is the marketplace), icon
├── Dockerfile       board → static musl binary → distroless; data in /data
├── compose.yaml     Spots behind Caddy (automatic HTTPS) for a server
├── docs/            the website (one static page) and install.sh, published by GitHub Pages from main
├── .github/         workflows/ci.yml, workflows/release.yml; formula.sh writes the Homebrew formula for a release
├── justfile
├── README.md  PLAN.md  LICENSE
```

The crate is a single crate, not a workspace, and builds one binary. Split it only when a module becomes painful.

## 12. Risks

- **Orca moves fast** (v1.4.x, frequent releases). The bridge relies only on documented CLI JSON, keys on `identity.key`, reads only the fields it needs, and the fake mirrors those shapes.
- **Spots links can't show up in Orca's reference list.** Orca rejects non-provider URLs. Until task sources exist, the link lives in the worktree `--comment` and the `sho-12-…` name.
- **Poll latency** for changes made in Orca is up to 10 seconds. The plugin event path replaces polling if that matters.
- **Remote daemon with a local Orca** needs `spots bridge` running on the laptop. The README should say this clearly.
