# Checks to run before a commit, and ways to run Mayfly.
#
#   make format   rewrite files so `make check` passes
#   make check    formatting, lints, and the structure check (deslop-please)
#   make test     unit tests and the headless flows
#   make pr       check + test: the full gate
#
#   make run      the app on this machine
#   make shots    the gallery and the home screen on a real macOS window, written to out/*.png
#   make daemon   the host on this machine: what `make run` connects to
#   make agent-test   the daemon against a real agent in a throwaway repository (a little usage)
#   make iphone   a signed build on a real iPhone: PHONE=<name or UDID> SIGN=<identity> PROFILE=<file>

CARGO := cargo

# The Claude Code adapter the spikes installed. With no agent named, the host here uses it if
# it is there; otherwise it looks on the path, and stands in for an agent if it finds none.
ADAPTER := $(CURDIR)/spikes/s2-agents/adapters/node_modules/@agentclientprotocol/claude-agent-acp/dist/index.js
ifeq ($(MAYFLY_AGENT),)
ifneq ($(wildcard $(ADAPTER)),)
export MAYFLY_AGENT := node $(ADAPTER)
endif
endif

.PHONY: help format check check-format lint structure test pr run shots daemon agent-test iphone

help:
	@sed -n '3,13p' Makefile | sed 's/^# *//'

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

run:
	$(CARGO) run

shots:
	bash tests/shots.sh

daemon:
	$(CARGO) run -p mayflyd -- serve

agent-test:
	$(CARGO) test -p mayflyd --test real_agent -- --ignored --nocapture

# PHONE is the phone as `xcrun devicectl list devices` names it, SIGN a code signing identity as
# `security find-identity -v -p codesigning` lists it (its name or its hash), and PROFILE a
# provisioning profile that covers app.capyvibe.mayfly and that phone: a team's wildcard
# development profile does.
iphone:
	@test -n "$(PHONE)" -a -n "$(SIGN)" -a -n "$(PROFILE)" || \
		{ echo "usage: make iphone PHONE=<name or UDID> SIGN=<identity> PROFILE=<file.mobileprovision>"; exit 2; }
	@# nsh package reuses the program it built before, however the code has changed since.
	rm -f target/aarch64-apple-ios/release/nsh-app-nsh-app-mayfly-rust-ios
	nsh package --target ios --sign "$(SIGN)" --profile "$(PROFILE)" --out .nsh/out/ios-device
	xcrun devicectl device install app --device "$(PHONE)" .nsh/out/ios-device/Mayfly.ipa
	@# A locked phone takes the app and refuses to open it: that is no failure of the build.
	-xcrun devicectl device process launch --terminate-existing --device "$(PHONE)" app.capyvibe.mayfly
