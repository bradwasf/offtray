# Offtray: the one front door for building, checking and trying the project.
#
#   make help       list the targets
#   make setup      once per checkout
#   make check      everything CI checks
#   make demo       try the server on synthetic data, nothing real touched
#
# Plain POSIX make; no GNU extensions. Run it from a checkout whose path has
# no spaces. Needs: Rust (pinned by
# rust-toolchain.toml, installed by rustup on first use), Node (see
# .node-version) with corepack, and for `make check` / `make audit`
# cargo-deny (cargo install cargo-deny --locked). The desktop app needs an
# Apple Silicon Mac with the Xcode command line tools.

PNPM = corepack pnpm
.DEFAULT_GOAL := help
CARGO ?= cargo

# Where Cargo puts build output (honours CARGO_TARGET_DIR).
TARGET_DIR = $(or $(CARGO_TARGET_DIR),target)
SERVER_DEBUG = $(TARGET_DIR)/debug/offtray-server
# Release builds go through scripts/build-release.sh (path-remapped, verified).
SERVER_RELEASE = target/release-dist/release/offtray-server

# package.json scripts call a bare `pnpm`. `corepack pnpm` alone does not put
# one on PATH, so a clean checkout gets a pnpm shim (pinned by package.json)
# in the git-ignored target/ directory instead of requiring a global `corepack enable`.
PNPM_SHIM = target/.pnpm-shim
export PATH := $(CURDIR)/$(PNPM_SHIM):$(PATH)

$(PNPM_SHIM)/pnpm:
	mkdir -p $(PNPM_SHIM)
	corepack enable --install-directory $(PNPM_SHIM) pnpm

# `make demo` keeps everything in a throwaway directory under the target
# directory. Override the port with `make demo DEMO_PORT=8585`.
DEMO_DIR = $(TARGET_DIR)/demo
DEMO_PORT ?= 8484

# Path prefix for `make website`: `/` for a domain root, `/<repo>/` for a
# GitHub Pages project site.
WEBSITE_BASE ?= /

.PHONY: help setup check check-rust check-ts check-desktop test test-rust test-ts \
	fmt web server demo desktop desktop-dev audit secrets deny pnpm-audit notices notices-check \
	links e2e e2e-server contracts clean-demo website website-e2e

help: ## List the targets
	@echo "Offtray make targets:"
	@echo
	@awk -F ':.*## ' '/^[a-zA-Z0-9_-]+:.*## / { printf "  %-16s %s\n", $$1, $$2 }' $(MAKEFILE_LIST)

setup: $(PNPM_SHIM)/pnpm ## Install the pinned pnpm (via corepack) and all JavaScript dependencies
	@echo "setup: node $$(node --version) (wanted: $$(cat .node-version).x)"
	$(PNPM) install --frozen-lockfile
	@$(CARGO) deny --version >/dev/null 2>&1 || echo "setup: cargo-deny is not installed (needed by 'make check' and 'make audit'): cargo install cargo-deny --locked"

check: check-rust check-ts ## Everything CI checks: Rust fmt, clippy, tests, cargo-deny; TypeScript typecheck, lint, format, tests

check-rust: ## Rust: fmt, clippy -D warnings, tests, cargo-deny
	$(CARGO) fmt --all --check
	$(CARGO) clippy --workspace --all-targets -- -D warnings
	$(CARGO) test --workspace
	$(MAKE) deny

check-ts: $(PNPM_SHIM)/pnpm ## TypeScript: typecheck, eslint, prettier check, unit tests
	$(PNPM) check

check-desktop: $(PNPM_SHIM)/pnpm ## Desktop app: Rust fmt, clippy, tests and setup-UI tests (macOS)
	apps/desktop/scripts/test-rust.sh
	$(PNPM) --filter @offtray/desktop typecheck
	$(PNPM) --filter @offtray/desktop test

test: test-rust test-ts ## Run all Rust and TypeScript tests

test-rust:
	$(CARGO) test --workspace

test-ts: $(PNPM_SHIM)/pnpm
	$(PNPM) test

fmt: $(PNPM_SHIM)/pnpm ## Format Rust and TypeScript sources
	$(CARGO) fmt --all
	$(PNPM) format

e2e: $(PNPM_SHIM)/pnpm ## Playwright end-to-end tests of the web UI (Chromium and WebKit)
	$(PNPM) e2e:web

e2e-server: $(PNPM_SHIM)/pnpm ## Playwright end-to-end tests against the real offtray-server binary
	$(PNPM) e2e:server

contracts: $(PNPM_SHIM)/pnpm ## Verify the generated API contract files are up to date
	$(PNPM) openapi:check

web: $(PNPM_SHIM)/pnpm ## Build the web UI into apps/web/dist
	$(PNPM) build:web

website: $(PNPM_SHIM)/pnpm ## Build and check the static product website into apps/website/dist (WEBSITE_BASE=/repo/ for a project site)
	$(PNPM) --filter @offtray/website build --base "$(WEBSITE_BASE)"

website-e2e: $(PNPM_SHIM)/pnpm ## Playwright smoke test of the website (Chromium and WebKit, phone and desktop, both themes)
	$(PNPM) --filter @offtray/website test:e2e

server: $(PNPM_SHIM)/pnpm ## Build the web UI, then offtray-server (release, build paths remapped and verified)
	scripts/build-release.sh
	@echo "server: $(SERVER_RELEASE)"

demo: $(PNPM_SHIM)/pnpm ## Run the server on synthetic demo data in a throwaway directory (Ctrl-C stops it)
	scripts/build-release.sh --debug --no-verify --target-dir $(TARGET_DIR) > /dev/null
	@echo "demo: throwaway directory $(DEMO_DIR); recreated on every run, deleted by 'make clean-demo'"
	@echo "demo: two synthetic mail accounts, no provider, no network; keys are plain files next to the data (--key-files), never the Keychain"
	rm -rf $(DEMO_DIR)
	mkdir -p $(DEMO_DIR)
	$(SERVER_DEBUG) init --data-dir $(DEMO_DIR)/data --key-files --demo --listen 127.0.0.1:$(DEMO_PORT)
	@echo "demo: starting on http://127.0.0.1:$(DEMO_PORT); the owner setup code is printed below"
	exec $(SERVER_DEBUG) run --data-dir $(DEMO_DIR)/data --demo

clean-demo: ## Delete the demo directory
	rm -rf $(DEMO_DIR)

desktop: server ## Build the macOS app and DMG around the freshly built server (Apple Silicon)
	apps/desktop/scripts/build.sh --server $(SERVER_RELEASE)

desktop-dev: $(PNPM_SHIM)/pnpm ## Run the desktop app in development (tauri dev) around a debug real server with the web UI
	apps/desktop/scripts/dev.sh

audit: $(PNPM_SHIM)/pnpm ## Secret and personal-data audit, cargo-deny, pnpm audit (runs all, fails if any fails)
	@status=0; \
	bash scripts/secret-audit.sh || status=1; \
	$(CARGO) deny check || status=1; \
	$(PNPM) audit --prod --audit-level high || status=1; \
	exit $$status

secrets: ## Secret and personal-data audit only
	bash scripts/secret-audit.sh

deny: ## cargo-deny: advisories, licenses, bans, sources
	@$(CARGO) deny --version >/dev/null 2>&1 || { echo "cargo-deny is not installed: cargo install cargo-deny --locked" >&2; exit 1; }
	$(CARGO) deny check

pnpm-audit: $(PNPM_SHIM)/pnpm ## pnpm audit of production dependencies (fails on high or critical)
	$(PNPM) audit --prod --audit-level high

notices: ## Regenerate THIRD_PARTY_NOTICES.md (fails on a license outside deny.toml)
	node scripts/third-party-notices.mjs

notices-check: ## Fail if THIRD_PARTY_NOTICES.md is out of date
	node scripts/third-party-notices.mjs --check

links: ## Check relative links and anchors in all Markdown files
	node scripts/check-links.mjs
