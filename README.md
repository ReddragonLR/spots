# Spots

Spots is an open-source, self-hosted task tracker for you and your coding agents, and it integrates natively with [Orca](https://github.com/stablyai/orca). Your Orca projects become Spots projects. You track tasks against them, or across several at once, on a live board in your browser. Starting a task in Orca gives an agent its own worktree, and status follows both ways between the two boards. There are no limits, no accounts and no cloud. See it at [reddragonlr.github.io/spots](https://reddragonlr.github.io/spots/).

- **A board** with drag and drop, an issue panel, search, saved views, keyboard shortcuts and ⌘K, live as agents work.
- **A CLI built for agents.** It answers in [TOON](https://github.com/toon-format/toon), a compact line-per-row format, so agents spend fewer tokens reading lists.
- **One binary, one SQLite file.** It runs in the background like Orca's own daemon, or in Docker.
- **Orca, both ways:** projects sync in, Start in Orca launches an agent, and status, PRs and archiving follow.
- **A Claude plugin.** Claude Code and Claude Desktop can find, create and update issues for you, so you don't have to open the board.

## Install

On a Mac, with [Homebrew](https://brew.sh):

```sh
brew install reddragonlr/spots/spots
```

On Linux, or on a Mac without Homebrew:

```sh
curl -fsSL https://reddragonlr.github.io/spots/install.sh | sh
```

The [script](docs/install.sh) downloads the build for your machine (Apple silicon, Intel, x86_64 or arm64) from the latest release and checks it against the release's `SHA256SUMS`. It installs `spots` in `/usr/local/bin`, which is on the default PATH, so agents that Orca launches can run it too, and uses sudo only if it has to. To install somewhere else, set `SPOTS_INSTALL_DIR=~/.local/bin`; for a particular release, set `SPOTS_VERSION=v0.2.0`. On Windows, run it in WSL.

To build from source, you need Rust, Node and [just](https://github.com/casey/just). Run `just build`, and the binary is `target/release/spots`.

## Start

```sh
spots service install   # run in the background, now and at every login
spots open              # the board in your browser, signed in
```

The daemon listens on `http://127.0.0.1:7777` and keeps its database and access token in `~/.spots`. `spots service status` shows whether it's running and where the logs are. `spots service uninstall` stops and removes it but keeps your data. To run it in a terminal instead, use `spots serve`.

## Work with agents

`spots skill` prints a guide for agents. Put it, or a pointer to it, in your agent's instructions. Each agent names itself once per shell:

```sh
export SPOTS_ACTOR=claude
spots next --claim                                   # take the next ready issue
spots issue create "Add retry" --parent SHO-12       # split work into sub-issues
spots issue update SHO-12 --status in_review -d -    # hand it back, with a summary from stdin
```

```
$ spots issue list
issues[3]{id,title,status,priority,assignee,projects,labels,parent,blocked,orca,pr}:
  SHO-1,Fix checkout rounding,in_progress,urgent,claude,SHO,bug,null,false,live,null
  SHO-3,Add retry to webhook handler,in_review,medium,codex,SHO,"",null,false,live,42
  SPOT-1,Share money helpers between repos,todo,none,null,SHO|SPT,refactor,null,false,null,null
```

Add `--json` to any command for JSON instead.

## Use it from Claude

With the Spots plugin, Claude finds, creates and updates issues for you, so you can manage tasks by asking instead of opening the board. Install Spots first: the plugin runs `spots mcp`, which serves Spots's tools over MCP.

### Claude Code

```
/plugin install spots --marketplace ReddragonLR/spots
```

Claude Code before 2.1.275 needs two steps: `/plugin marketplace add ReddragonLR/spots`, then `/plugin install spots@spots`. The plugin also works in the Code tab of Claude Desktop, and it brings the Spots skill, so agents that Orca launches know the loop.

### Claude Desktop

In Settings → Developer → Edit Config, add Spots to `claude_desktop_config.json`, then quit and reopen Claude:

```json
{
  "mcpServers": {
    "spots": {
      "command": "/usr/local/bin/spots",
      "args": ["mcp"],
      "env": { "SPOTS_ACTOR": "claude" }
    }
  }
}
```

If the file already lists other servers, add the `spots` entry next to them. If you installed Spots with Homebrew on Apple silicon, the command is `/opt/homebrew/bin/spots`; `which spots` prints the path. For a Spots on a server, add `SPOTS_URL` and `SPOTS_TOKEN` to `env`; that file isn't encrypted, so keep it to yourself.

Then ask, for example, *"Add an urgent task to fix checkout rounding in shop"*, *"What's in review?"* or *"Move SHO-3 to done."* Claude can list, show, create and update issues, take the next ready one, record blockers, create projects and start an issue in Orca. It can't delete anything. It acts as `claude`, so you can see which changes were its. Any other MCP client works the same way: run `spots mcp`.

## Orca

If Orca runs on the same machine, there is nothing to set up:
- **Projects.** Your Orca projects appear in Spots, with the colours you picked in Orca.
- **Start in Orca.** Press **Start in Orca** on an issue, or run `spots start SHO-12 [--agent codex]`. Orca makes a worktree named after the issue and launches the agent with a brief. The brief holds the issue, its sub-issues and blockers, and how to report back.
- **Status, both ways.** Moving a card moves the worktree on Orca's board, and the reverse. Backlog and canceled have no Orca column, so they stay in Spots.

  | Spots | todo | in_progress | in_review | done |
  |---|---|---|---|---|
  | **Orca** | todo | in-progress | in-review | completed |
- **Pull requests and archiving.** Linked PRs show on the card. Archiving or removing the worktree in Orca marks the card *Orca archived* and leaves its status alone.
- **`spots current`.** Inside a worktree, this tells the agent which issue it is on.

## Run it on a server

Spots never goes on the internet without TLS in front of it. There are two ways to run it on EC2 or any Linux server.

### With a domain: Docker and Caddy

On an Ubuntu 24.04 instance:
- The security group allows 80 and 443 from anywhere, and 22 from your address.
- A DNS A record (say `spots.example.com`) points at the instance's Elastic IP.

```sh
sudo apt-get update && sudo apt-get install -y docker.io docker-compose-v2
mkdir spots && cd spots
curl -fsSLO https://raw.githubusercontent.com/ReddragonLR/spots/main/compose.yaml
printf 'SPOTS_DOMAIN=spots.example.com\nSPOTS_TOKEN=%s\n' "$(openssl rand -hex 32)" > .env
chmod 600 .env
sudo docker compose up -d
grep SPOTS_TOKEN .env   # you sign in with this
```

Open `https://spots.example.com` and sign in with the token. Caddy gets the certificate and is the only way in; Spots itself publishes no port.

- **Upgrade:** `sudo docker compose pull && sudo docker compose up -d`.
- **Back up:** `sudo docker compose stop spots && sudo docker compose cp spots:/data ./backup && sudo docker compose start spots`.

### Private: Tailscale

There's no domain and no open ports; only devices on your tailnet can reach it. First turn on MagicDNS and HTTPS certificates for your tailnet (admin console, DNS page). Then, on the instance, install Spots (see [Install](#install)) and [Tailscale](https://tailscale.com/download/linux), and run:

```sh
sudo tailscale up
sudo apt-get install -y jq
name=$(tailscale status --json | jq -r '.Self.DNSName | rtrimstr(".")')
sudo loginctl enable-linger "$USER"        # keep your services running after you log out
spots service install --public-host "$name"
sudo tailscale serve --bg 7777             # HTTPS at https://$name
cat ~/.spots/token                         # you sign in with this
```

### Use it from your laptop

The CLI and your agents talk to the server once you set:

```sh
export SPOTS_URL=https://spots.example.com SPOTS_TOKEN=<the token>
spots open     # the board, signed in
spots bridge   # keep this running to connect this laptop's Orca to the server
```

Put the two exports in your shell profile so agents that Orca launches inherit them. Without `spots bridge`, the board says *Orca not connected* and the Orca features wait for it.

## Configuration

Flags and environment variables; there is no config file.

| Variable | Default | |
|---|---|---|
| `SPOTS_HOME` | `~/.spots` | Database, token, and (on macOS) the service log |
| `SPOTS_URL` | `http://127.0.0.1:7777` | The daemon the CLI talks to |
| `SPOTS_TOKEN` | contents of `$SPOTS_HOME/token` | Access token; at least 32 characters when listening beyond loopback |
| `SPOTS_PORT` | `7777` | Port for `serve` and `service install` |
| `SPOTS_BIND` | `127.0.0.1` | Listen address; the Docker image uses `0.0.0.0` |
| `SPOTS_PUBLIC_HOST` | | Hostname to accept besides localhost, e.g. `spots.example.com` |
| `SPOTS_ACTOR` | `me` | Who the CLI acts as: creator, and assignee for `next --claim` |
| `SPOTS_ORCA_BIN` | `orca` | Orca's CLI |

## Security

- The daemon listens on loopback only, and every request needs the token: a bearer header for the CLI, an `HttpOnly`, `SameSite=Strict` cookie for the board (also `Secure` behind HTTPS).
- The token is 256 random bits in `~/.spots/token`, readable only by you. Service files never contain it.
- A Host allowlist (localhost plus `SPOTS_PUBLIC_HOST`) blocks DNS rebinding.
- Agents write issue descriptions, so the board treats them as untrusted. Markdown is sanitised, and a strict Content Security Policy blocks scripts and outside calls.

## Development

`just` lists the recipes:
- `just up` starts the daemon on :7778 and the board on :5173, so they don't clash with an installed Spots.
- `just seed` fills it with demo data.
- `just lint test e2e` is what CI runs.
- `just docker-test` checks the image in a browser.
- `just site` previews the website in `docs/`, which GitHub Pages publishes from `main`. The e2e tests check it too.

[PLAN.md](PLAN.md) has the design and its reasoning.

## License

[MIT](LICENSE)
