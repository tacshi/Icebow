# Checks to run before a commit, and ways to run Tern.
#
#   make format   rewrite files so `make check` passes
#   make check    formatting, lints, and the structure check (deslop-please)
#   make test     unit tests and the headless flows
#   make pr       check + test: the full gate
#
#   make run      the app on this machine
#   make shots    the gallery and the home screen on a real macOS window, written to out/*.png
#   make daemon   the host on this machine in this terminal: what `make run` connects to, or else starts
#   make agent-test   the daemon against a real agent in a throwaway repository (a little usage)
#
# Builds of each platform are scripts, each with --help: scripts/build-macos.sh debug|release,
# scripts/build-windows.ps1 debug|release, scripts/run-ios.sh and scripts/run-simulator.sh.

CARGO := cargo

# With no agent named, a real agent's test takes Claude Code's adapter from the path if it is
# there. The host looks there too, and stands in for an agent if it finds none.
ifeq ($(TERN_AGENT),)
ifneq ($(shell command -v claude-agent-acp),)
export TERN_AGENT := claude-agent-acp
endif
endif

.PHONY: help format check check-format lint structure test pr run shots daemon agent-test

help:
	@sed -n '3,15p' Makefile | sed -e 's/^#   //' -e 's/^# //' -e 's/^#$$//'

format:
	$(CARGO) fmt --all

check: check-format lint structure

check-format:
	$(CARGO) fmt --all --check

lint:
	$(CARGO) clippy --workspace --all-targets -- -D warnings

structure:
	deslop-please

test:
	$(CARGO) test --workspace

pr: check test

# The app starts its host when it finds none: built first, so that it has one to start.
run:
	$(CARGO) build -p ternd
	$(CARGO) run

shots:
	bash tests/shots.sh

daemon:
	$(CARGO) run -p ternd -- serve

agent-test:
	$(CARGO) test -p ternd --test real_agent -- --ignored --nocapture
