SHELL := /bin/bash
.DEFAULT_GOAL := help

PREFIX ?= $(HOME)/.local
BINDIR ?= $(PREFIX)/bin
CARGO_TARGET_DIR ?= target
BIN := $(CARGO_TARGET_DIR)/release/mad-together
ALIASES := togetherlink tlink tclaude tcodex topencode tpi

.PHONY: help fmt lint test build release skills-update skills-check upstream-sync install sync-cursor-plugin check

help:
	@echo "mad-together targets:"
	@echo "  fmt                 = cargo fmt --all"
	@echo "  lint                = cargo fmt --check && cargo clippy --all-targets --locked -- -D warnings"
	@echo "  test                = cargo test --locked (includes all 62 upstream routing evals)"
	@echo "  build               = cargo build --locked"
	@echo "  release             = cargo build --release --locked"
	@echo "  skills-update       = fast-forward vendor/together-skills submodule to upstream main"
	@echo "  skills-check        = run pure-Rust validator + upstream Python validators when available"
	@echo "  upstream-sync       = fetch Nutlope/togetherlink main for review/merge"
	@echo "  install             = install release binary + aliases to $(BINDIR) and stage skills/MCP"
	@echo "  sync-cursor-plugin  = stage Cursor plugin tree to CURSOR_PLUGIN_DEST=<dir>"
	@echo "  check               = lint + test + skills-check"

fmt:
	cargo fmt --all

lint:
	cargo fmt --all --check
	cargo clippy --all-targets --locked -- -D warnings

test:
	cargo test --locked

build:
	cargo build --locked

release:
	cargo build --release --locked

skills-update:
	git submodule update --init --remote --merge vendor/together-skills
	@echo "vendor/together-skills @ $$(git -C vendor/together-skills rev-parse --short HEAD)"

skills-check:
	cargo run --locked -- skills validate --dir vendor/together-skills/skills/together-ai
	@if command -v python3 >/dev/null 2>&1; then \
	  python3 vendor/together-skills/scripts/quick_validate.py vendor/together-skills/skills/together-ai; \
	  python3 vendor/together-skills/scripts/quality_check.py vendor/together-skills/skills/together-ai; \
	fi

upstream-sync:
	@git remote get-url upstream >/dev/null 2>&1 || git remote add upstream https://github.com/Nutlope/togetherlink.git
	git fetch upstream main
	@echo "upstream/main @ $$(git rev-parse --short upstream/main) (review with: git log HEAD..upstream/main --oneline)"

install: release
	install -d -m 0755 "$(BINDIR)"
	install -m 0755 "$(BIN)" "$(BINDIR)/mad-together"
	@for name in $(ALIASES); do ln -sfn mad-together "$(BINDIR)/$$name"; done
	"$(BINDIR)/mad-together" skills install --target all --mcp-bin "$(BINDIR)/mad-together"
	"$(BINDIR)/mad-together" --version

sync-cursor-plugin: release
	@test -n "$(CURSOR_PLUGIN_DEST)" || { echo "error: pass CURSOR_PLUGIN_DEST=/path/to/plugins/together-ai" >&2; exit 1; }
	"$(BIN)" skills sync-cursor-plugin --dest "$(CURSOR_PLUGIN_DEST)"

check: lint test skills-check
