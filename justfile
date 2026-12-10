# Spots: one entry point for local development. Run `just` to list recipes.

default:
    @just --list

# Start the whole stack: daemon on :7777 and the board dev server on :5173
up: web-deps
    #!/usr/bin/env bash
    set -euo pipefail
    trap 'kill 0' EXIT
    SPOTS_HOME=.dev SPOTS_TOKEN=dev-token cargo run -- serve &
    npm --prefix web run dev -- --strictPort &
    echo "board: http://localhost:5173/auth?token=dev-token"
    wait

alias dev := up

# Rust unit tests
test:
    cargo test

# Formatting, lints and type checks
lint: web-deps
    cargo fmt --check
    cargo clippy --all-targets -- -D warnings
    npm --prefix web run typecheck

# Playwright tests against a fresh daemon serving the built board
e2e: build-web
    rm -rf .e2e
    cd web && npx playwright test

# Release binary with the board embedded
build: build-web
    cargo build --release

# Build the board into web/dist
build-web: web-deps
    npm --prefix web run build

web-deps:
    @[ -d web/node_modules ] || npm --prefix web ci
