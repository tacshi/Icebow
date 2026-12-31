CARGO := cargo

ifeq ($(ICEBOW_AGENT),)
ifneq ($(shell command -v claude-agent-acp),)
export ICEBOW_AGENT := claude-agent-acp
endif
endif

define HELP
make format   rewrite files so `make check` passes
make check    formatting, lints, and the structure check (deslop-please)
make lint-phones   lints for Android, and for iPhone on a Mac
make test     unit tests and the headless flows
make pr       check + test: the full gate

make run      the app on this machine
make daemon   the host on this machine in this terminal: what `make run` connects to, or else starts
make agent-test   the daemon against a real agent in a throwaway repository (a little usage)

Builds of each platform are scripts, each with --help: scripts/build-macos.sh debug|release,
scripts/build-windows.ps1 debug|release, scripts/run-ios.sh, scripts/run-simulator.sh,
scripts/run-apk.sh, and scripts/build-web.sh for browsers.
endef
export HELP

.PHONY: help format check check-format lint lint-phones structure test pr run daemon agent-test

help:
	@echo "$$HELP"

format:
	$(CARGO) fmt --all

check: check-format lint structure

check-format:
	$(CARGO) fmt --all --check

lint:
	$(CARGO) clippy --workspace --all-targets -- -D warnings

lint-phones:
	scripts/lint-phones.sh

structure:
	deslop-please

test:
	$(CARGO) test --workspace
	node --test services/push/test.mjs
	node --test services/auth/test.mjs
	node --test services/hooks/test.mjs
	@if [ -d services/hooks/node_modules ]; then node --test services/hooks/workerd.test.mjs; fi
	node --test plugins/mobile-ota.test.mjs
	node --test plugins/speech-server.test.mjs

pr: check test

run:
	$(CARGO) build -p icebowd
	$(CARGO) run

daemon:
	$(CARGO) run -p icebowd -- serve

agent-test:
	$(CARGO) test -p icebowd --test real_agent -- --ignored --nocapture
