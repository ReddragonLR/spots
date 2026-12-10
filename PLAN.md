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
- **Daemon lifecycle mirrors `orca serve`.** `spots serve` runs in the foreground. `spots service install|uninstall|status` writes a launchd plist on macOS or a systemd user unit on Linux.

### Crates
`tokio`, `axum`, `rusqlite` (bundled, FTS5), `serde`/`serde_json` (`preserve_order`, so TOON columns keep struct order), `serde_urlencoded` (filters as query strings), `clap` (derive), `toon-format` (official TOON implementation, `default-features = false`: its defaults pull in a whole terminal UI stack), `rust-embed` (board assets), `ureq` (blocking HTTP client for the CLI), `getrandom` (token). M2 adds `futures-util` (already in axum's tree; it turns a broadcast channel into the SSE stream).

### Security
Security is deliberately not minimal:
- Bind to `127.0.0.1` by default.
- A random token is created at `$SPOTS_HOME/token` (mode 0600) on first start. Every API call needs `Authorization: Bearer` or the session cookie.
- `spots open` opens `/auth?token=…`, which sets an `HttpOnly; SameSite=Strict` cookie and redirects to the board. A remote board shows a one-time token form instead.
- A Host-header allowlist blocks DNS rebinding: localhost, plus `--public-host` when set.
- `--bind 0.0.0.0` is for Docker or EC2 only. The docs require TLS in front of it (Caddy) or a Tailscale-only setup.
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

The default output is TOON; `--json` switches to JSON. Errors go to stderr as `error: …` with a non-zero exit code. Global flags, each with an env var: `--url` (`SPOTS_URL`), `--token` (`SPOTS_TOKEN`), `--as` (`SPOTS_ACTOR`, default `me`: recorded as creator and used by `--claim`), `--home` (`SPOTS_HOME`), `--json`.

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

# later milestones
spots project sync  |  spots current  |  spots start ID [--agent claude]   (M3, Orca)
spots bridge                                                               (M3, remote mode)
spots service install|uninstall|status                                     (M4)
```

Real output from `just seed`, the reason TOON is worth it:

```
$ spots issue list
issues[7]{id,title,status,priority,assignee,projects,labels,parent,blocked}:
  SHO-1,Fix checkout rounding,in_progress,urgent,claude,SHO,bug,null,false
  SHO-3,Add retry to webhook handler,in_review,medium,codex,SHO,"",null,false
  SPT-1,Board view with drag and drop,todo,high,null,SPT,board,null,false
  SPT-2,Live updates over SSE,todo,high,null,SPT,board,null,false
  SPT-3,Keyboard shortcuts and command palette,todo,medium,null,SPT,board,null,true
  SPOT-1,Share money helpers between repos,todo,none,null,SHO|SPT,refactor,null,false
  SPT-4,Write the EC2 guide,backlog,none,null,SPT,docs,null,false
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
GET             /api/events                       (SSE: `changed` after every successful write)
GET             /auth?token=…, POST /auth         (sets cookie)       GET /healthz

later: POST /api/projects/sync, POST /api/issues/{id}/start (M3)
```

- `{id}` is an identifier such as `SHO-12`, case-insensitive.
- Lists come wrapped (`{"issues": […]}`); one issue comes bare, with `description`, timestamps, `children`, `blocked_by` and `blocking`.
- Errors are `{"error": "…"}` with 400 (invalid), 404 (not found) or 500.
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
- **Sidebar.** All issues, My issues, Projects (synced from Orca with Orca's colours and icons in M3), Cross-project (`SPOT`), Saved views, and People and agents (who holds how many open issues).
- **Board view.** One column per status, with canceled hidden. Cards show the identifier, title, priority, labels, and assignee, plus a *blocked* badge. M3 adds an *Orca worktree* indicator (live or archived, PR #). Dragging a card between columns changes its status, and M3 pushes that to Orca. Dragging within a column reorders it.
- **List view.** Compact rows grouped by status, the same as Linear's default.
- **Issue panel.**
  - Editable title and markdown description.
  - Pickers for status, priority, assignee, labels, and projects.
  - Parent, sub-issues (with progress), blocked by, and blocking.
  - **Orca section (M3):** linked worktrees with their status and PR, **Start in Orca** (with an agent dropdown fed by `orca agent installed`), and **Open in Orca** (`orca worktree activate`).
- **Filters bar.** Same `Filter` model as the CLI, with *Save as view*.
- **Search.** `/` focuses search (FTS5).
- **Keyboard.** `C` new · `/` search · `J/K` move · `Enter` open · `Esc` close · `S` status · `P` priority · `A` assignee · `L` labels · `⌘K` command palette (commands, pickers, and quick open for any issue).
- **Live.** The board subscribes to `/api/events` and refetches what changed. An agent's CLI update appears without a reload.
- Dark theme by default.
- **One data layer.** Every request and the live-update subscription go through `web/src/api.ts`, and nothing else calls `fetch` or `EventSource`. In the browser it uses HTTP and SSE. Inside the Orca plugin panel, which has no network, the same board swaps in `plugin.request` and the worker's `panels.post` messages (§10). Keeping this seam from the start is what makes the panel cheap. `just lint` fails if `fetch` or `EventSource` appears anywhere else in `web/src`.

## 8. Orca bridge (two-way)

**Inbound (Orca → Spots):**
- **Project sync.** Runs at startup, every 5 minutes, and on `spots project sync`. It upserts from `orca project list --json` by id and archives projects that are gone.
- **Worktree poll.** Every 10 seconds it reads `orca worktree list --json` and, for each linked `identity.key`:
  - If `workspaceStatus` differs from `orca_links.orca_status`, someone changed it in Orca. Spots applies the mapped status to the task and records it.
  - `linkedPR` is copied to `pr_number`.
  - `isArchived` (or a worktree that has vanished) marks the link archived. The task status is not changed.
- **Orca not running.** If `orca status` says the runtime is down, the bridge idles and logs it once.

**Outbound (Spots → Orca):**
- **`spots start SHO-12` (or the board's Start in Orca):**
  1. Runs `orca worktree create --project <id> --name sho-12-<slug> --agent <a> --prompt <brief> --comment "spots SHO-12 <url>" --json`.
  2. Stores the returned `identity.key` in `orca_links`.
  3. Sets the task to `in_progress`.
  - For a cross-project task, it creates one worktree per linked project.
- **Status changes in Spots** run `orca worktree set --worktree identity:<key> --workspace-status <mapped>` on each live link, then update `orca_status`. Because the poll ignores any value it already recorded, there is no sync loop.
- **The agent brief** is the task title, description, sub-issues, and blockers, plus: "When done, run `spots issue update SHO-12 --status in_review`; see `spots skill`." Agents report their own progress through the CLI. That is how "agent finished → in review" works without Orca plugin events.

| Spots | Orca `workspaceStatus` |
|---|---|
| backlog | — (not pushed) |
| todo | todo |
| in_progress | in-progress |
| in_review | in-review |
| done | completed |
| canceled | — (not pushed) |

Unknown or custom Orca statuses are ignored. `// ponytail: last change wins per link; cross-project tasks with diverging worktree statuses just take the latest. Add per-link status display if that confuses.`

Orca's CLI JSON is the contract. The bridge checks `orca --version` at startup and ignores unknown fields; that is serde's default. Tests use fixtures captured from real output.

## 9. Local development and testing

This section follows the workspace CLAUDE.md policies: one `justfile`, the whole stack started locally, Playwright for the web UI. There is no mobile app, so Maestro does not apply.

The `justfile` is the source of truth; `just` lists its recipes:
- `up` (alias `dev`): the daemon on :7777 (`SPOTS_HOME=.dev`, token `dev-token`) and the Vite dev server on :5173, which forwards `/api` and `/auth` to the daemon. Sign in at `http://localhost:5173/auth?token=dev-token`.
- `test`: Rust unit tests.
- `lint`: `cargo fmt --check`, `clippy -D warnings`, and the TypeScript check.
- `e2e`: Playwright against a fresh daemon (`SPOTS_HOME=.e2e`) serving the built board.
- `build`: the board, then the release binary with the board embedded.
- `build-web`: just the board.
- `seed`: demo projects and issues in a fresh dev stack, created through the CLI (`rm -rf .dev` to reset).

`just test` also runs `tests/cli.rs`, which starts a real daemon on a free port and drives the `spots` binary as a person and two agents.

Later milestones add `SPOTS_ORCA_BIN=web/e2e/fake-orca` for e2e (M3) and `docker` (M4).

- **Rust unit tests** live in `#[cfg(test)]` next to the code. They cover the parts that can quietly go wrong:
  - identifier allocation
  - the ready/`next` rules and cycle rejection
  - the FTS triggers
  - the status mapping and the sync-loop guard
  - TOON output shape
- **Playwright e2e** (`web/e2e/`) covers:
  - signing in with the token, the Host check, and page fallback
  - creating an issue from a column
  - dragging a card within a column and into another
  - **live update** (an agent claims an issue with the CLI; the board changes without a reload)
  - search and saved views
  - the issue panel: edits, blockers and the blocked badge, and agent markdown rendered safely
  - the keyboard: J/K, the status picker, Enter, Esc, and ⌘K
  - Start in Orca (M3, checked against what the fake was called with)
- Each e2e test makes its own project, so the specs run in parallel against one daemon.
- **`web/e2e/fake-orca`** is a small script on `SPOTS_ORCA_BIN`. It returns fixture JSON and logs its calls, so tests never create real worktrees in your Orca.
- **A manual smoke checklist** in the README covers the real-Orca path: sync, start, status round-trip.
- **CI** (GitHub Actions, `.github/workflows/ci.yml`): `just lint test`, then `just e2e`.

## 10. Milestones

Each milestone ends with something testable.

| # | Milestone | Done when |
|---|---|---|
| M0 ✅ | **Foundations.** Crate, migrations, `spots serve`, token auth + `spots open`, Host check, empty board shell, justfile, CI. | `just up` serves the shell and the Playwright smoke test passes. |
| M1 ✅ | **Tracker core (CLI-first).** Manual projects, task CRUD, statuses, priority, labels, assignee, sub-issues, blocking, `next`, FTS, saved views, TOON/`--json`, SKILL.md. | An agent can run the whole loop from the CLI alone. |
| M2 ✅ | **Board.** Board and list views, issue panel, drag and drop, SSE live updates, keyboard shortcuts + ⌘K, filters and views, all through the swappable `api.ts` data layer (§7). | Playwright suite green; no `fetch`/`EventSource` outside `api.ts`. |
| M3 | **Orca bridge.** Project sync, `spots start` / Start in Orca, two-way status sync, PR and archive tracking, `spots current`, `spots bridge` remote mode. | Fake-orca e2e green; manual smoke against real Orca passes. |
| M4 | **Ship.** `spots service install`, Dockerfile (Node build → musl Rust build → distroless; `/data` volume), release binaries for macOS and Linux (arm64/x64) + GHCR image, README and EC2 guide (Docker + Caddy TLS, or Tailscale). | Fresh install on macOS and on EC2, following only the README. |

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
│   └── output.rs    TOON / JSON rendering
├── migrations/0001_init.sql
├── tests/cli.rs     acceptance: people and agents run the whole loop through the real CLI
├── web/             Vite + React board; the repo's only package.json
│   └── e2e/         Playwright specs (later: fake-orca, fixtures)
├── skills/spots/SKILL.md
├── Dockerfile
├── justfile
├── README.md  PLAN.md  LICENSE
```

The crate is a single crate, not a workspace, and builds one binary. Split it only when a module becomes painful.

## 12. Risks

- **Orca moves fast** (v1.4.x, frequent releases). The bridge relies only on documented CLI JSON, keys on `identity.key`, checks the version, and keeps fixture tests.
- **Spots links can't show up in Orca's reference list.** Orca rejects non-provider URLs. Until task sources exist, the link lives in the worktree `--comment` and the `sho-12-…` name.
- **Poll latency** for changes made in Orca is up to 10 seconds. The plugin event path replaces polling if that matters.
- **Remote daemon with a local Orca** needs `spots bridge` running on the laptop. The README should say this clearly.
