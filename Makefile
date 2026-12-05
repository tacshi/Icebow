CARGO := cargo

ifeq ($(ALTON_AGENT),)
ifneq ($(shell command -v claude-agent-acp),)
export ALTON_AGENT := claude-agent-acp
endif
endif

define HELP
make format   rewrite files so `make check` passes
make check    formatting, lints, and the structure check (deslop-please)
make test     unit tests and the headless flows
make pr       check + test: the full gate

make run      the app on this machine
make shots    the home screen, sessions, devices and settings on a real macOS window, to out/*.png
make daemon   the host on this machine in this terminal: what `make run` connects to, or else starts
make agent-test   the daemon against a real agent in a throwaway repository (a little usage)

Builds of each platform are scripts, each with --help: scripts/build-macos.sh debug|release,
scripts/build-windows.ps1 debug|release, scripts/run-ios.sh, scripts/run-simulator.sh
and scripts/run-apk.sh.
endef
export HELP

.PHONY: help format check check-format lint structure test pr run shots daemon agent-test

help:
	@echo "$$HELP"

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
	node --test services/push/test.mjs

pr: check test

run:
	$(CARGO) build -p altond
	$(CARGO) run

shots:
	bash tests/shots.sh

daemon:
	$(CARGO) run -p altond -- serve

agent-test:
	$(CARGO) test -p altond --test real_agent -- --ignored --nocapture
