# Spots: one entry point for local development. Run `just` to list recipes.

default:
    @just --list

# Start the whole stack: daemon on :7778 (so an installed Spots can keep :7777) and the board dev server on :5173
up: web-deps
    #!/usr/bin/env bash
    set -euo pipefail
    trap 'kill 0' EXIT
    SPOTS_HOME=.dev SPOTS_TOKEN=dev-token cargo run -- serve --port 7778 &
    npm --prefix web run dev -- --strictPort &
    echo "board: http://localhost:5173/auth?token=dev-token"
    wait

alias dev := up

# Demo projects and issues for a fresh dev stack (`just up` running; `rm -rf .dev` to reset)
seed:
    #!/usr/bin/env bash
    set -euo pipefail
    cargo build -q
    export SPOTS_URL=http://127.0.0.1:7778 SPOTS_TOKEN=dev-token SPOTS_ACTOR=me
    s() { target/debug/spots "$@" > /dev/null; }
    s project create "Spots" --key SPT
    s project create "Shop" --key SHO
    s issue create "Board view with drag and drop" -p SPT --priority high -l board
    s issue create "Live updates over SSE" -p SPT --priority high -l board
    s issue create "Keyboard shortcuts and command palette" -p SPT --priority medium -l board
    s issue block SPT-3 --by SPT-1
    s issue create "Write the EC2 guide" -p SPT --status backlog -l docs
    s issue create "Fix checkout rounding" -p SHO --priority urgent -l bug --assignee claude --status in_progress
    s issue create "Round per line item" --parent SHO-1 --status done --assignee claude
    s issue create "Add retry to webhook handler" -p SHO --priority medium --assignee codex --status in_review
    s issue create "Share money helpers between repos" -p SPT -p SHO -l refactor
    s view save "Board work" --label board
    echo "seeded: http://localhost:5173/auth?token=dev-token"

# Preview the website (docs/, published by GitHub Pages) at http://127.0.0.1:8000
site:
    python3 -m http.server 8000 --bind 127.0.0.1 --directory docs

# Rust tests, and the install script and Homebrew formula against a fake release
test:
    cargo test
    sh tests/install.sh

# Formatting, lints and type checks
lint: web-deps
    cargo fmt --check
    cargo clippy --all-targets -- -D warnings
    npm --prefix web run typecheck
    shellcheck docs/install.sh .github/formula.sh tests/install.sh
    @! grep -rnE '\b(fetch|EventSource)\b' web/src --exclude=api.ts || (echo 'Only web/src/api.ts may talk to the daemon (PLAN.md §7)'; exit 1)

# Playwright tests against a fresh daemon serving the built board
e2e: build-web
    rm -rf .e2e
    cd web && npx playwright test

# Build the Docker image, run the browser smoke tests against a container, and check it keeps data and stops on time
docker-test: web-deps
    #!/usr/bin/env bash
    set -euo pipefail
    docker build -t spots:test .
    token=$(openssl rand -hex 32)
    url=http://127.0.0.1:7789
    id=$(docker run -d --rm -p 127.0.0.1:7789:7777 -e SPOTS_TOKEN="$token" spots:test)
    trap 'docker stop "$id" > /dev/null' EXIT
    up() { for _ in $(seq 50); do curl -fs "$url/healthz" > /dev/null && return; sleep 0.2; done; docker logs "$id"; exit 1; }
    up
    (cd web && SPOTS_E2E_URL=$url SPOTS_E2E_TOKEN=$token npx playwright test smoke.spec.ts)
    api=(-fs -H "authorization: Bearer $token" -H 'content-type: application/json')
    curl "${api[@]}" -d '{"name": "Kept", "key": "KPT"}' "$url/api/projects" > /dev/null
    start=$SECONDS
    docker restart "$id" > /dev/null
    (( SECONDS - start < 5 )) || { echo "the container took $((SECONDS - start)) s to stop; is SIGTERM handled?"; exit 1; }
    up
    curl "${api[@]}" "$url/api/projects" | grep -q '"KPT"' || { echo "data didn't survive a restart"; exit 1; }
    echo "docker image ok"

# Release binary with the board embedded
build: build-web
    cargo build --release

# Build the board into web/dist
build-web: web-deps
    npm --prefix web run build

web-deps:
    @[ -d web/node_modules ] || npm --prefix web ci
